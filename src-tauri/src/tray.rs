use crate::service::AppCore;
use std::sync::Arc;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};

pub fn show_main_window(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Regular);

    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

pub fn hide_main_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.hide();
    }

    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Accessory);
}

pub fn setup_tray(app: &AppHandle, core: Arc<AppCore>) -> Result<(), String> {
    let show_i = MenuItem::with_id(app, "show", "打开主界面", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let sep1 = PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?;
    let checkin_i = MenuItem::with_id(app, "checkin_all", "立即执行签到", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let lottery_i = MenuItem::with_id(app, "lottery_all", "立即检查抽奖", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let sync_i = MenuItem::with_id(app, "sync_all", "同步所有状态", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let sep2 = PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?;
    let quit_i = MenuItem::with_id(app, "quit", "退出 SidruneAutoSign", true, None::<&str>)
        .map_err(|e| e.to_string())?;

    let menu = Menu::with_items(
        app,
        &[&show_i, &sep1, &checkin_i, &lottery_i, &sync_i, &sep2, &quit_i],
    )
    .map_err(|e| e.to_string())?;

    let tray_icon = Image::from_bytes(include_bytes!("../icons/tray-icon.png"))
        .map_err(|e| format!("Failed to load tray icon: {e}"))?;

    let mut builder = TrayIconBuilder::with_id("main-tray")
        .tooltip("SidruneAutoSign - 每日签到与抽奖助手")
        .menu(&menu)
        .show_menu_on_left_click(false);

    #[cfg(target_os = "macos")]
    {
        builder = builder.icon_templated(tray_icon);
    }
    #[cfg(not(target_os = "macos"))]
    {
        builder = builder.icon(tray_icon);
    }

    let core_for_menu = core.clone();
    builder
        .on_menu_event(move |app, event| {
            let id = event.id.as_ref();
            match id {
                "show" => show_main_window(app),
                "checkin_all" => {
                    let app_h = app.clone();
                    let c = core_for_menu.clone();
                    tauri::async_runtime::spawn(async move {
                        let accounts = c.store.read_state().await.accounts;
                        for acc in accounts {
                            if acc.enabled && !acc.token_invalid {
                                let _ = c
                                    .run_checkin_for_account(&app_h, &acc.id, false, "托盘手动")
                                    .await;
                            }
                        }
                    });
                }
                "lottery_all" => {
                    let app_h = app.clone();
                    let c = core_for_menu.clone();
                    tauri::async_runtime::spawn(async move {
                        let state = c.store.read_state().await;
                        for acc in state.accounts {
                            if acc.enabled && !acc.token_invalid {
                                let _ = c
                                    .run_lottery_for_account(
                                        &app_h,
                                        &acc.id,
                                        state.settings.auto_lottery_register,
                                        state.settings.auto_lottery_claim,
                                        state.settings.auto_lottery_redeem,
                                        "托盘手动",
                                    )
                                    .await;
                            }
                        }
                    });
                }
                "sync_all" => {
                    let app_h = app.clone();
                    let c = core_for_menu.clone();
                    tauri::async_runtime::spawn(async move {
                        let accounts = c.store.read_state().await.accounts;
                        for acc in accounts {
                            if !acc.token_invalid {
                                let _ = c.sync_account_status(&app_h, &acc.id).await;
                            }
                        }
                    });
                }
                "quit" => {
                    app.exit(0);
                }
                _ => {}
            }
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        })
        .build(app)
        .map_err(|e| format!("Failed to build tray icon: {e}"))?;

    Ok(())
}
