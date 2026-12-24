use crate::service::AppCore;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::Deserialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};
use url::Url;
use uuid::Uuid;

const LOGIN_WINDOW_LABEL: &str = "sidrune-login";
const CAPTURE_HOST: &str = "sidrune-autosign.invalid";

#[derive(Debug, Deserialize)]
struct CapturedPayload {
    access_token: Option<String>,
    refresh_token: String,
    token_expires_at: Option<i64>,
}

/// Opens a clean ephemeral (incognito) native WebView window to `https://sidrune.ai/login`.
/// Because it uses the system native WebView without WebDriver/Puppeteer flags, Tencent CAPTCHA
/// works naturally. Once the user completes login, the injected script detects `refresh_token`
/// in `localStorage` and hands it off via a cancelled `on_navigation` callback (zero network traffic,
/// immune to CSP, and no Tauri IPC exposed to the external page).
pub fn open_login_webview(app: AppHandle, core: Arc<AppCore>) -> Result<(), String> {
    if let Some(existing) = app.get_webview_window(LOGIN_WINDOW_LABEL) {
        let _ = existing.unminimize();
        let _ = existing.show();
        let _ = existing.set_focus();
        return Ok(());
    }

    let session_nonce = Uuid::new_v4().to_string();
    let captured_flag = Arc::new(AtomicBool::new(false));

    let init_script = format!(
        r#"(function() {{
  if (window.__sidruneCaptureInstalled) return;
  window.__sidruneCaptureInstalled = true;
  var sent = false;
  var nonce = "{session_nonce}";

  function b64url(str) {{
    var bytes = new TextEncoder().encode(str);
    var bin = "";
    for (var i = 0; i < bytes.length; i++) bin += String.fromCharCode(bytes[i]);
    return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  }}

  function checkTokens() {{
    if (sent) return;
    if (location.hostname !== "sidrune.ai" && !location.hostname.endsWith(".sidrune.ai")) return;
    try {{
      var rt = localStorage.getItem("refresh_token");
      var at = localStorage.getItem("auth_token");
      var expRaw = localStorage.getItem("token_expires_at");
      if (rt && rt.trim().length > 10) {{
        sent = true;
        var exp = Number(expRaw);
        var payload = JSON.stringify({{
          access_token: at || null,
          refresh_token: rt,
          token_expires_at: Number.isFinite(exp) && exp > 0 ? exp : null
        }});
        var encoded = b64url(payload);
        window.location.href = "https://{CAPTURE_HOST}/capture?nonce=" + encodeURIComponent(nonce) + "&payload=" + encodeURIComponent(encoded);
      }}
    }} catch (e) {{}}
  }}

  setInterval(checkTokens, 600);
  window.addEventListener("storage", checkTokens);
}})();"#,
    );

    let login_url = Url::parse("https://sidrune.ai/login?redirect=/welfare")
        .map_err(|e| format!("Invalid login URL: {e}"))?;

    let app_for_nav = app.clone();
    let core_for_nav = core.clone();
    let nonce_for_nav = session_nonce.clone();
    let flag_for_nav = captured_flag.clone();

    let builder = WebviewWindowBuilder::new(&app, LOGIN_WINDOW_LABEL, WebviewUrl::External(login_url))
        .title("登录 Sidrune AI")
        .inner_size(520.0, 720.0)
        .center()
        .resizable(true)
        .incognito(true)
        .initialization_script(&init_script)
        .on_navigation(move |url| {
            if url.host_str() == Some(CAPTURE_HOST) && url.path() == "/capture" {
                if flag_for_nav.swap(true, Ordering::SeqCst) {
                    return false;
                }

                let mut got_nonce: Option<String> = None;
                let mut got_payload: Option<String> = None;
                for (k, v) in url.query_pairs() {
                    if k == "nonce" {
                        got_nonce = Some(v.into_owned());
                    } else if k == "payload" {
                        got_payload = Some(v.into_owned());
                    }
                }

                if got_nonce.as_deref() == Some(nonce_for_nav.as_str()) {
                    if let Some(encoded) = got_payload {
                        if let Ok(bytes) = URL_SAFE_NO_PAD.decode(encoded.as_bytes()) {
                            if let Ok(parsed) = serde_json::from_slice::<CapturedPayload>(&bytes) {
                                let app_handle = app_for_nav.clone();
                                let core_handle = core_for_nav.clone();
                                tauri::async_runtime::spawn(async move {
                                    if let Some(win) = app_handle.get_webview_window(LOGIN_WINDOW_LABEL) {
                                        let _ = win.close();
                                    }
                                    match core_handle
                                        .upsert_account_from_tokens(
                                            &app_handle,
                                            parsed.access_token,
                                            parsed.refresh_token,
                                            parsed.token_expires_at,
                                        )
                                        .await
                                    {
                                        Ok(acc) => {
                                            let _ = app_handle.emit(
                                                "login-capture-result",
                                                serde_json::json!({
                                                    "ok": true,
                                                    "username": acc.username,
                                                    "message": format!("{} 登录成功", acc.username)
                                                }),
                                            );
                                        }
                                        Err(e) => {
                                            let _ = app_handle.emit(
                                                "login-capture-result",
                                                serde_json::json!({
                                                    "ok": false,
                                                    "message": e
                                                }),
                                            );
                                        }
                                    }
                                    if let Some(main_win) = app_handle.get_webview_window("main") {
                                        let _ = main_win.unminimize();
                                        let _ = main_win.show();
                                        let _ = main_win.set_focus();
                                    }
                                });
                            }
                        }
                    }
                }
                // Always cancel navigation so nothing touches the network
                return false;
            }
            true
        });

    let win = builder
        .build()
        .map_err(|e| format!("无法打开登录窗口: {e}"))?;
    let _ = win.show();
    let _ = win.set_focus();
    Ok(())
}
