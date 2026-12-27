mod api;
mod login_window;
mod models;
mod notifier;
mod proxy;
mod scheduler;
mod service;
mod storage;
mod tray;
mod updater;

use crate::api::SidruneClient;
use crate::models::{
    AppSettings, AppStateDto, ProxyTestResult, ResolvedProxyInfo, TaskActionResult,
    UpdateProgressState,
};
use crate::proxy::{resolve_github_proxy, test_github_connectivity};
use crate::service::AppCore;
use crate::storage::StateStore;
use crate::updater::UpdateManager;
use std::sync::Arc;
use tauri::{AppHandle, Manager, State, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};

struct ManagedCore(Arc<AppCore>);
struct ManagedUpdater(Arc<UpdateManager>);

#[tauri::command]
async fn get_app_state(app: AppHandle, core: State<'_, ManagedCore>) -> Result<AppStateDto, String> {
    Ok(core.0.get_state_dto(&app).await)
}

#[tauri::command]
async fn consume_just_updated_banner(
    app: AppHandle,
    core: State<'_, ManagedCore>,
) -> Result<(), String> {
    core.0
        .store
        .update_state(|state| {
            state.settings.just_updated_from = None;
            state.settings.just_updated_target = None;
        })
        .await?;
    core.0.emit_state_updated(&app);
    Ok(())
}

#[tauri::command]
async fn resolve_proxy_status(core: State<'_, ManagedCore>) -> Result<ResolvedProxyInfo, String> {
    let settings = core.0.store.read_state().await.settings;
    Ok(resolve_github_proxy(&settings))
}

#[tauri::command]
async fn test_proxy_connection(
    core: State<'_, ManagedCore>,
    mode: Option<String>,
    custom_proxy: Option<String>,
) -> Result<ProxyTestResult, String> {
    let mut settings = core.0.store.read_state().await.settings;
    if let Some(m) = mode {
        settings.github_proxy_mode = m;
    }
    if let Some(c) = custom_proxy {
        settings.github_custom_proxy = c;
    }
    Ok(test_github_connectivity(&settings).await)
}

#[tauri::command]
async fn get_update_state(
    updater: State<'_, ManagedUpdater>,
) -> Result<UpdateProgressState, String> {
    Ok(updater.0.snapshot().await)
}

#[tauri::command]
async fn check_for_updates(
    app: AppHandle,
    core: State<'_, ManagedCore>,
    updater: State<'_, ManagedUpdater>,
) -> Result<UpdateProgressState, String> {
    Ok(updater.0.check_for_updates(&app, &core.0, false).await)
}

#[tauri::command]
async fn install_app_update(
    app: AppHandle,
    core: State<'_, ManagedCore>,
    updater: State<'_, ManagedUpdater>,
) -> Result<(), String> {
    updater.0.download_and_install(&app, &core.0).await
}

#[tauri::command]
async fn cancel_app_update(updater: State<'_, ManagedUpdater>) -> Result<(), String> {
    updater.0.cancel_download();
    Ok(())
}

#[tauri::command]
async fn open_login_window(app: AppHandle, core: State<'_, ManagedCore>) -> Result<(), String> {
    login_window::open_login_webview(app, core.0.clone())
}

#[tauri::command]
async fn import_refresh_token(
    app: AppHandle,
    core: State<'_, ManagedCore>,
    refresh_token: String,
) -> Result<TaskActionResult, String> {
    let acc = core
        .0
        .upsert_account_from_tokens(&app, None, refresh_token, None)
        .await?;
    Ok(TaskActionResult {
        ok: true,
        message: format!("账号 {} 导入并同步成功", acc.username),
        detail: None,
    })
}

#[tauri::command]
async fn remove_account(
    app: AppHandle,
    core: State<'_, ManagedCore>,
    account_id: String,
) -> Result<(), String> {
    let removed_name = core
        .0
        .store
        .update_state(|state| {
            let name = state
                .accounts
                .iter()
                .find(|a| a.id == account_id)
                .map(|a| a.username.clone());
            state.accounts.retain(|a| a.id != account_id);
            name
        })
        .await?;

    if let Some(name) = removed_name {
        core.0
            .store
            .add_log("info", "auth", Some(&name), "已移除账号")
            .await;
    }
    core.0.emit_state_updated(&app);
    Ok(())
}

#[tauri::command]
async fn toggle_account_enabled(
    app: AppHandle,
    core: State<'_, ManagedCore>,
    account_id: String,
    enabled: bool,
) -> Result<(), String> {
    core.0
        .store
        .update_state(|state| {
            if let Some(a) = state.accounts.iter_mut().find(|a| a.id == account_id) {
                a.enabled = enabled;
            }
        })
        .await?;
    core.0.emit_state_updated(&app);
    Ok(())
}

#[tauri::command]
async fn sync_account_status(
    app: AppHandle,
    core: State<'_, ManagedCore>,
    account_id: String,
) -> Result<TaskActionResult, String> {
    core.0.sync_account_status(&app, &account_id).await
}

#[tauri::command]
async fn trigger_checkin(
    app: AppHandle,
    core: State<'_, ManagedCore>,
    account_id: String,
) -> Result<TaskActionResult, String> {
    core.0
        .run_checkin_for_account(&app, &account_id, false, "手动签到")
        .await
}

#[tauri::command]
async fn trigger_lottery_check(
    app: AppHandle,
    core: State<'_, ManagedCore>,
    account_id: String,
) -> Result<TaskActionResult, String> {
    let settings = core.0.store.read_state().await.settings;
    core.0
        .run_lottery_for_account(
            &app,
            &account_id,
            settings.auto_lottery_register,
            settings.auto_lottery_claim,
            settings.auto_lottery_redeem,
            "手动检查",
        )
        .await
}

#[tauri::command]
async fn manual_register_lottery(
    app: AppHandle,
    core: State<'_, ManagedCore>,
    account_id: String,
    round_id: i64,
) -> Result<TaskActionResult, String> {
    core.0
        .manual_register_round(&app, &account_id, round_id)
        .await
}

#[tauri::command]
async fn manual_claim_lottery(
    app: AppHandle,
    core: State<'_, ManagedCore>,
    account_id: String,
    round_id: i64,
) -> Result<TaskActionResult, String> {
    core.0.manual_claim_round(&app, &account_id, round_id).await
}

#[tauri::command]
async fn manual_redeem_code(
    app: AppHandle,
    core: State<'_, ManagedCore>,
    account_id: String,
    code: String,
) -> Result<TaskActionResult, String> {
    core.0.manual_redeem_code(&app, &account_id, &code).await
}

#[tauri::command]
async fn sync_checkin_month(
    app: AppHandle,
    core: State<'_, ManagedCore>,
    account_id: String,
    year: i32,
    month: u32,
    force: Option<bool>,
) -> Result<TaskActionResult, String> {
    core.0
        .sync_checkin_month(&app, &account_id, year, month, force.unwrap_or(false))
        .await
}

#[tauri::command]
async fn update_settings(
    app: AppHandle,
    core: State<'_, ManagedCore>,
    settings: AppSettings,
) -> Result<AppSettings, String> {
    let mut normalized = settings;
    normalized.lottery_check_interval_minutes =
        normalized.lottery_check_interval_minutes.clamp(15, 720);
    let saved = core
        .0
        .store
        .update_state(|state| {
            // Keep backend-owned update markers intact so frontend snapshots never clobber them.
            normalized.just_updated_from = state.settings.just_updated_from.clone();
            normalized.just_updated_target = state.settings.just_updated_target.clone();
            state.settings = normalized;
            state.settings.clone()
        })
        .await?;
    core.0.emit_state_updated(&app);
    Ok(saved)
}

#[tauri::command]
async fn set_autostart(
    app: AppHandle,
    core: State<'_, ManagedCore>,
    enabled: bool,
) -> Result<bool, String> {
    let manager = app.autolaunch();
    if enabled {
        manager
            .enable()
            .map_err(|e| format!("开启开机自启失败: {e}"))?;
    } else {
        manager
            .disable()
            .map_err(|e| format!("关闭开机自启失败: {e}"))?;
    }
    let actual = manager.is_enabled().unwrap_or(enabled);
    core.0
        .store
        .add_log(
            "info",
            "system",
            None,
            if actual {
                "已开启开机自启"
            } else {
                "已关闭开机自启"
            },
        )
        .await;
    core.0.emit_state_updated(&app);
    Ok(actual)
}

#[tauri::command]
async fn enable_recommended_startup(
    app: AppHandle,
    core: State<'_, ManagedCore>,
) -> Result<AppStateDto, String> {
    let _ = app.autolaunch().enable();
    core.0
        .store
        .update_state(|state| {
            state.settings.silent_start = true;
            state.settings.close_to_tray = true;
            state.settings.onboarding_dismissed = true;
        })
        .await?;
    core.0
        .store
        .add_log("success", "system", None, "已开启开机自启与静默运行")
        .await;
    core.0.emit_state_updated(&app);
    Ok(core.0.get_state_dto(&app).await)
}

#[tauri::command]
async fn clear_logs(app: AppHandle, core: State<'_, ManagedCore>) -> Result<(), String> {
    core.0
        .store
        .update_state(|state| {
            state.logs.clear();
        })
        .await?;
    core.0.emit_state_updated(&app);
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            tray::show_main_window(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec!["--autostart"]),
        ))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let app_data_dir = app
                .path()
                .app_data_dir()
                .map_err(|e| format!("Failed to resolve app data dir: {e}"))?;

            let store = Arc::new(StateStore::new(&app_data_dir)?);
            let api = Arc::new(SidruneClient::new()?);
            let core = Arc::new(AppCore::new(store.clone(), api));
            let updater = Arc::new(UpdateManager::new(
                app.package_info().version.to_string(),
            ));

            app.manage(ManagedCore(core.clone()));
            app.manage(ManagedUpdater(updater.clone()));

            tray::setup_tray(app.handle(), core.clone())?;

            // Silent start only applies when launched via OS autostart (`--autostart` / `--silent`),
            // and never immediately after an in-app auto-update relaunch.
            let launched_by_autostart =
                std::env::args().any(|a| a == "--autostart" || a == "--silent");
            let app_version = updater::normalize_v_prefix(&app.package_info().version.to_string());
            let (silent_on_autostart, just_updated) = tauri::async_runtime::block_on(async {
                let state = store.read_state().await;
                let silent = state.settings.silent_start;
                let has_marker = state.settings.just_updated_from.is_some()
                    || state.settings.just_updated_target.is_some();
                let matched = match (
                    state.settings.just_updated_from.as_deref(),
                    state.settings.just_updated_target.as_deref(),
                ) {
                    (_, Some(target)) => target == app_version.as_str(),
                    (Some(prev), None) => prev != app_version.as_str(),
                    (None, None) => false,
                };
                if has_marker && !matched {
                    // Previous update did not land on the expected version; clear stale markers.
                    let _ = store
                        .update_state(|st| {
                            st.settings.just_updated_from = None;
                            st.settings.just_updated_target = None;
                        })
                        .await;
                }
                (silent, matched)
            });

            if launched_by_autostart && silent_on_autostart && !just_updated {
                tray::hide_main_window(app.handle());
            } else {
                tray::show_main_window(app.handle());
            }

            scheduler::spawn_scheduler(app.handle().clone(), core, updater);

            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    let close_to_tray = window
                        .app_handle()
                        .try_state::<ManagedCore>()
                        .map(|c| {
                            tauri::async_runtime::block_on(async {
                                c.0.store.read_state().await.settings.close_to_tray
                            })
                        })
                        .unwrap_or(true);

                    if close_to_tray {
                        api.prevent_close();
                        tray::hide_main_window(window.app_handle());
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_app_state,
            consume_just_updated_banner,
            resolve_proxy_status,
            test_proxy_connection,
            get_update_state,
            check_for_updates,
            install_app_update,
            cancel_app_update,
            open_login_window,
            import_refresh_token,
            remove_account,
            toggle_account_enabled,
            sync_account_status,
            trigger_checkin,
            trigger_lottery_check,
            manual_register_lottery,
            manual_claim_lottery,
            manual_redeem_code,
            sync_checkin_month,
            update_settings,
            set_autostart,
            enable_recommended_startup,
            clear_logs,
        ])
        .build(tauri::generate_context!())
        .expect("error while building SidruneAutoSign")
        .run(|_app_handle, _event| {
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen {
                has_visible_windows: false,
                ..
            } = _event
            {
                tray::show_main_window(_app_handle);
            }
        });
}
