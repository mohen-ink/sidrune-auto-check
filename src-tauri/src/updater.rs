use crate::models::{ResolvedProxyInfo, UpdateProgressState};
use crate::proxy::resolve_github_proxy;
use crate::service::AppCore;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::{Mutex, RwLock};
use url::Url;

/// Abort download if no bytes arrive for 20 seconds (stall watchdog).
const STALL_TIMEOUT_SECS: u64 = 20;

pub struct UpdateManager {
    state: RwLock<UpdateProgressState>,
    pending_update: Mutex<Option<Update>>,
    /// Serializes check and download/install operations so silent checks never clobber active installs.
    op_lock: Mutex<()>,
    cancel_flag: Arc<AtomicBool>,
    before_exit_called: Arc<AtomicBool>,
}

impl UpdateManager {
    pub fn new(current_version: String) -> Self {
        Self {
            state: RwLock::new(UpdateProgressState {
                status: "idle".into(),
                current_version: normalize_v_prefix(&current_version),
                target_version: None,
                notes: None,
                pub_date: None,
                downloaded_bytes: 0,
                total_bytes: None,
                percent: None,
                speed_bps: 0,
                error: None,
                proxy_used: None,
            }),
            pending_update: Mutex::new(None),
            op_lock: Mutex::new(()),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            before_exit_called: Arc::new(AtomicBool::new(false)),
        }
    }

    pub async fn snapshot(&self) -> UpdateProgressState {
        self.state.read().await.clone()
    }

    async fn set_and_emit<F>(&self, app: &AppHandle, f: F) -> UpdateProgressState
    where
        F: FnOnce(&mut UpdateProgressState),
    {
        let snap = {
            let mut guard = self.state.write().await;
            f(&mut guard);
            guard.clone()
        };
        let _ = app.emit("update-state-changed", &snap);
        snap
    }

    pub fn cancel_download(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }

    /// Checks GitHub Releases (`latest.json`) using the exact resolved GitHub proxy.
    pub async fn check_for_updates(
        &self,
        app: &AppHandle,
        core: &Arc<AppCore>,
        silent: bool,
    ) -> UpdateProgressState {
        let Ok(_op_guard) = self.op_lock.try_lock() else {
            // Another check or download/install is already in progress; do not clobber it.
            return self.snapshot().await;
        };
        self.check_for_updates_unlocked(app, core, silent).await
    }

    async fn check_for_updates_unlocked(
        &self,
        app: &AppHandle,
        core: &Arc<AppCore>,
        silent: bool,
    ) -> UpdateProgressState {
        let settings = core.store.read_state().await.settings;
        let resolved: ResolvedProxyInfo = resolve_github_proxy(&settings);

        if !resolved.valid {
            if silent {
                return self.snapshot().await;
            }
            return self
                .set_and_emit(app, |s| {
                    s.status = "error".into();
                    s.error = Some(resolved.subtitle.clone());
                    s.proxy_used = None;
                })
                .await;
        }

        self.set_and_emit(app, |s| {
            s.status = "checking".into();
            s.error = None;
            s.proxy_used = resolved.effective_url.clone();
        })
        .await;

        let before_exit_flag = self.before_exit_called.clone();
        let app_for_exit = app.clone();
        let mut builder = app
            .updater_builder()
            .timeout(Duration::from_secs(20))
            .on_before_exit(move || {
                before_exit_flag.store(true, Ordering::SeqCst);
                app_for_exit.cleanup_before_exit();
            });

        if let Some(ref proxy_str) = resolved.effective_url {
            match Url::parse(proxy_str) {
                Ok(u) => {
                    builder = builder.proxy(u);
                }
                Err(e) => {
                    return self
                        .set_and_emit(app, |s| {
                            s.status = "error".into();
                            s.error = Some(format!("代理 URL 解析失败：{e}"));
                        })
                        .await;
                }
            }
        } else if resolved.is_direct {
            builder = builder.no_proxy();
        }

        let updater = match builder.build() {
            Ok(u) => u,
            Err(e) => {
                return self
                    .set_and_emit(app, |s| {
                        s.status = "error".into();
                        s.error = Some(format!("初始化更新器失败：{e}"));
                    })
                    .await;
            }
        };

        match updater.check().await {
            Ok(Some(update)) => {
                let target_ver = normalize_v_prefix(&update.version);
                let notes = update.body.clone();
                let pub_date = update.date.map(|d| d.to_string());
                *self.pending_update.lock().await = Some(update);

                core.store
                    .add_log(
                        "info",
                        "system",
                        None,
                        format!("发现新版本 {target_ver}"),
                    )
                    .await;
                core.emit_state_updated(app);

                self.set_and_emit(app, |s| {
                    s.status = "available".into();
                    s.target_version = Some(target_ver);
                    s.notes = notes;
                    s.pub_date = pub_date;
                    s.downloaded_bytes = 0;
                    s.total_bytes = None;
                    s.percent = None;
                    s.speed_bps = 0;
                    s.error = None;
                })
                .await
            }
            Ok(None) => {
                *self.pending_update.lock().await = None;
                self.set_and_emit(app, |s| {
                    s.status = if silent { "idle".into() } else { "up_to_date".into() };
                    s.target_version = None;
                    s.notes = None;
                    s.error = None;
                })
                .await
            }
            Err(e) => {
                let raw = e.to_string();
                let lower = raw.to_lowercase();
                let friendly = if lower.contains("404") || lower.contains("not found") {
                    if silent {
                        // Repo has no release yet; remain idle silently.
                        return self
                            .set_and_emit(app, |s| {
                                s.status = "idle".into();
                                s.error = None;
                            })
                            .await;
                    }
                    "GitHub 尚未发布可用更新包（404）".to_string()
                } else if lower.contains("timed out") || lower.contains("timeout") {
                    "检查更新超时，请检查网络或代理设置".to_string()
                } else if lower.contains("connection refused") || lower.contains("proxy") {
                    "代理连接失败，请检查代理设置".to_string()
                } else if lower.contains("403") || lower.contains("rate limit") {
                    "GitHub API 触发限流，请稍后重试或切换代理".to_string()
                } else {
                    format!("检查更新失败：{raw}")
                };

                if silent {
                    return self
                        .set_and_emit(app, |s| {
                            s.status = "idle".into();
                            s.error = None;
                        })
                        .await;
                }

                self.set_and_emit(app, |s| {
                    s.status = "error".into();
                    s.error = Some(friendly);
                })
                .await
            }
        }
    }

    /// True one-click update:
    /// Download (with live progress, speed, cancel, stall watchdog) -> Verify signature -> Silent Install -> Auto Relaunch.
    pub async fn download_and_install(
        &self,
        app: &AppHandle,
        core: &Arc<AppCore>,
    ) -> Result<(), String> {
        let Ok(_op_guard) = self.op_lock.try_lock() else {
            return Err("正在检查或安装更新，请稍候".into());
        };

        let update = {
            let mut guard = self.pending_update.lock().await;
            guard.take()
        };

        let update = match update {
            Some(u) => u,
            None => {
                // Re-check once in case pending_update was cleared
                let snap = self.check_for_updates_unlocked(app, core, false).await;
                if snap.status != "available" {
                    return Err(snap.error.unwrap_or_else(|| "当前已是最新版本".into()));
                }
                let retry = self.pending_update.lock().await.take();
                match retry {
                    Some(u) => u,
                    None => return Err("未找到可安装的更新包".into()),
                }
            }
        };

        self.cancel_flag.store(false, Ordering::SeqCst);
        let cancel_for_cb = self.cancel_flag.clone();
        let cancel_for_watch = self.cancel_flag.clone();

        let target_ver = normalize_v_prefix(&update.version);
        let current_ver = normalize_v_prefix(&app.package_info().version.to_string());

        self.set_and_emit(app, |s| {
            s.status = "downloading".into();
            s.target_version = Some(target_ver.clone());
            s.downloaded_bytes = 0;
            s.total_bytes = None;
            s.percent = Some(0.0);
            s.speed_bps = 0;
            s.error = None;
        })
        .await;

        let downloaded_total = Arc::new(AtomicU64::new(0));
        let last_chunk_epoch_ms = Arc::new(AtomicU64::new(now_ms()));
        let last_emit_ms = Arc::new(AtomicU64::new(0));
        let window_start_ms = Arc::new(AtomicU64::new(now_ms()));
        let window_bytes = Arc::new(AtomicU64::new(0));

        let app_cb = app.clone();
        let state_snapshot = self.snapshot().await;
        let dl_total_cb = downloaded_total.clone();
        let last_chunk_cb = last_chunk_epoch_ms.clone();
        let last_emit_cb = last_emit_ms.clone();
        let win_start_cb = window_start_ms.clone();
        let win_bytes_cb = window_bytes.clone();

        let download_fut = update.download(
            move |chunk_len, content_len| {
                if cancel_for_cb.load(Ordering::SeqCst) {
                    return;
                }
                let now = now_ms();
                last_chunk_cb.store(now, Ordering::SeqCst);

                let acc = dl_total_cb.fetch_add(chunk_len as u64, Ordering::SeqCst) + chunk_len as u64;
                let w_bytes = win_bytes_cb.fetch_add(chunk_len as u64, Ordering::SeqCst) + chunk_len as u64;

                let prev_emit = last_emit_cb.load(Ordering::SeqCst);
                if now.saturating_sub(prev_emit) >= 180 || content_len.map(|t| acc >= t).unwrap_or(false) {
                    last_emit_cb.store(now, Ordering::SeqCst);
                    let w_start = win_start_cb.load(Ordering::SeqCst);
                    let elapsed_ms = now.saturating_sub(w_start).max(1);
                    let speed = (w_bytes.saturating_mul(1000)) / elapsed_ms;

                    // Slide window every 1.2s for responsive, smooth transfer speed
                    if elapsed_ms >= 1200 {
                        win_start_cb.store(now, Ordering::SeqCst);
                        win_bytes_cb.store(0, Ordering::SeqCst);
                    }

                    let pct = content_len.and_then(|total| {
                        if total > 0 {
                            Some(((acc as f64 / total as f64) * 100.0).min(100.0))
                        } else {
                            None
                        }
                    });

                    let mut snap = state_snapshot.clone();
                    snap.status = "downloading".into();
                    snap.downloaded_bytes = acc;
                    snap.total_bytes = content_len;
                    snap.percent = pct;
                    snap.speed_bps = speed;
                    let _ = app_cb.emit("update-state-changed", &snap);
                }
            },
            || {},
        );

        let watchdog_last = last_chunk_epoch_ms.clone();
        let watchdog_fut = async move {
            let mut interval = tokio::time::interval(Duration::from_millis(400));
            let started = Instant::now();
            loop {
                interval.tick().await;
                if cancel_for_watch.load(Ordering::SeqCst) {
                    return Err::<(), &'static str>("CANCELLED");
                }
                let idle_ms = now_ms().saturating_sub(watchdog_last.load(Ordering::SeqCst));
                if idle_ms >= STALL_TIMEOUT_SECS * 1000 && started.elapsed() >= Duration::from_secs(STALL_TIMEOUT_SECS) {
                    return Err::<(), &'static str>("STALLED");
                }
            }
        };

        let bytes = tokio::select! {
            res = download_fut => {
                match res {
                    Ok(b) => b,
                    Err(e) => {
                        let msg = format!("下载或签名校验失败：{e}");
                        *self.pending_update.lock().await = Some(update);
                        self.set_and_emit(app, |s| {
                            s.status = "error".into();
                            s.error = Some(msg.clone());
                            s.speed_bps = 0;
                        }).await;
                        return Err(msg);
                    }
                }
            }
            reason = watchdog_fut => {
                match reason {
                    Err("CANCELLED") => {
                        *self.pending_update.lock().await = Some(update);
                        self.set_and_emit(app, |s| {
                            s.status = "available".into();
                            s.downloaded_bytes = 0;
                            s.percent = None;
                            s.speed_bps = 0;
                            s.error = None;
                        }).await;
                        return Ok(());
                    }
                    _ => {
                        let msg = format!("下载卡顿（连续 {STALL_TIMEOUT_SECS} 秒无数据），请重试或检查代理设置");
                        *self.pending_update.lock().await = Some(update);
                        self.set_and_emit(app, |s| {
                            s.status = "error".into();
                            s.error = Some(msg.clone());
                            s.speed_bps = 0;
                        }).await;
                        return Err(msg);
                    }
                }
            }
        };

        // Explicit verifying -> installing transitions so UI never appears frozen
        self.set_and_emit(app, |s| {
            s.status = "verifying".into();
            s.downloaded_bytes = bytes.len() as u64;
            s.percent = Some(100.0);
            s.speed_bps = 0;
        })
        .await;

        tokio::time::sleep(Duration::from_millis(250)).await;

        self.set_and_emit(app, |s| {
            s.status = "installing".into();
        })
        .await;

        // Record pre-update and target version so the relaunched app verifies the exact upgrade
        let _ = core
            .store
            .update_state(|st| {
                st.settings.just_updated_from = Some(current_ver.clone());
                st.settings.just_updated_target = Some(target_ver.clone());
            })
            .await;

        core.store
            .add_log(
                "success",
                "system",
                None,
                format!("更新包 {target_ver} 校验通过，正在静默安装并重启..."),
            )
            .await;

        // Capture macOS .app bundle path before `update.install` replaces it on disk.
        #[cfg(target_os = "macos")]
        let macos_bundle_root = resolve_macos_bundle_root(app);

        self.before_exit_called.store(false, Ordering::SeqCst);

        if let Err(e) = update.install(bytes) {
            let _ = core
                .store
                .update_state(|st| {
                    st.settings.just_updated_from = None;
                    st.settings.just_updated_target = None;
                })
                .await;
            let msg = format!("安装更新失败：{e}");
            core.store.add_log("error", "system", None, &msg).await;

            // On Windows, tauri-plugin-updater runs `on_before_exit` (which hides windows,
            // removes the tray, and releases the single-instance lock) before launching NSIS.
            // If launching the installer then fails, relaunch the current binary so the app
            // doesn't remain stuck as a headless zombie process.
            if self.before_exit_called.load(Ordering::SeqCst) {
                relaunch_current_binary_foreground(app);
            }

            self.set_and_emit(app, |s| {
                s.status = "error".into();
                s.error = Some(msg.clone());
            })
            .await;
            return Err(msg);
        }

        // Automatically relaunch into the newly installed version in the foreground.
        #[cfg(target_os = "macos")]
        relaunch_after_update(app, macos_bundle_root);

        #[cfg(not(target_os = "macos"))]
        app.restart();
    }
}

#[cfg(target_os = "macos")]
fn resolve_macos_bundle_root(app: &AppHandle) -> Option<std::path::PathBuf> {
    use std::ffi::OsStr;
    use std::path::Component;
    use tauri::Manager;

    let bin_path = tauri::process::current_binary(&app.env()).ok()?;
    let macos_dir = bin_path.parent()?;
    if macos_dir.components().next_back() != Some(Component::Normal(OsStr::new("MacOS"))) {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.components().next_back() != Some(Component::Normal(OsStr::new("Contents"))) {
        return None;
    }
    Some(contents_dir.parent()?.to_path_buf())
}

#[cfg(target_os = "macos")]
fn relaunch_after_update(app: &AppHandle, bundle_root: Option<std::path::PathBuf>) -> ! {
    use std::process::{Command, Stdio};

    if let Some(bundle_root) = bundle_root {
        // Release the single-instance Unix socket before spawning the updated app
        // so the new instance claims ownership instead of exiting immediately.
        tauri_plugin_single_instance::destroy(app);

        // Launch via LaunchServices without `-g` (bring to foreground) and without
        // forwarding inherited `--autostart` args from a previous silent boot launch.
        if let Ok(output) = Command::new("/usr/bin/open")
            .arg("-n")
            .arg(&bundle_root)
            .stdin(Stdio::null())
            .output()
        {
            if output.status.success() {
                std::process::exit(0);
            }
        }
    }

    // Fallback (e.g. dev binary outside a .app bundle)
    app.restart();
}

/// Relaunches the current executable directly without `--autostart` when
/// `cleanup_before_exit()` has already torn down windows/tray/single-instance lock.
fn relaunch_current_binary_foreground(app: &AppHandle) -> ! {
    use std::process::Command;
    use tauri::Manager;

    if let Ok(bin_path) = tauri::process::current_binary(&app.env()) {
        if Command::new(bin_path).spawn().is_ok() {
            std::process::exit(0);
        }
    }
    tauri::process::restart(&app.env());
}

pub fn normalize_v_prefix(ver: &str) -> String {
    let trimmed = ver.trim();
    if trimmed.starts_with('v') {
        trimmed.to_string()
    } else {
        format!("v{trimmed}")
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
