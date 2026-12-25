use crate::service::AppCore;
use crate::storage::{beijing_now, beijing_today};
use crate::updater::UpdateManager;
use chrono::Timelike;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::AppHandle;

/// Starts the background scheduler:
/// 1. Waits 60 seconds after launch before running the initial automatic check
///    (and a silent GitHub update check).
///    - On startup check, if an account already has today's local check-in flag, check-in is skipped completely.
/// 2. Checks daily check-in at the top of every hour (Beijing time `:00`), skipping immediately
///    whenever the local today-checked-in flag is already set (never triggers again that day).
/// 3. Polls unscheduled lottery activities & history at the configured interval (default 60 min).
pub fn spawn_scheduler(app: AppHandle, core: Arc<AppCore>, updater: Arc<UpdateManager>) {
    tauri::async_runtime::spawn(async move {
        // Wait 60 seconds after software launch before initial automatic check
        tokio::time::sleep(Duration::from_secs(60)).await;

        run_startup_check(&app, &core).await;

        // Quietly check GitHub Releases for app updates in background (non-blocking)
        let _ = updater.check_for_updates(&app, &core, true).await;

        let init_checkin_interval = core
            .store
            .read_state()
            .await
            .settings
            .checkin_check_interval_minutes
            .clamp(15, 720);
        let mut last_checkin_slot = current_checkin_slot_key(init_checkin_interval);
        let mut last_lottery_run = Instant::now();

        let mut ticker = tokio::time::interval(Duration::from_secs(15));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            ticker.tick().await;

            let state = core.store.read_state().await;
            let settings = state.settings;
            let checkin_interval = settings.checkin_check_interval_minutes.clamp(15, 720);
            let slot_key = current_checkin_slot_key(checkin_interval);

            if slot_key != last_checkin_slot {
                last_checkin_slot = slot_key;
                if settings.auto_checkin {
                    run_scheduled_checkin(&app, &core).await;
                }
            }

            let interval_mins = settings.lottery_check_interval_minutes.clamp(15, 720) as u64;
            if (settings.auto_lottery_register || settings.auto_lottery_claim)
                && last_lottery_run.elapsed() >= Duration::from_secs(interval_mins * 60)
            {
                last_lottery_run = Instant::now();
                run_lottery_sweep(&app, &core, "定时轮询").await;
            }
        }
    });
}

async fn run_startup_check(app: &AppHandle, core: &Arc<AppCore>) {
    let state = core.store.read_state().await;
    let settings = state.settings;
    let today = beijing_today();

    if state.accounts.is_empty() {
        return;
    }

    for acc in state.accounts {
        if !acc.enabled || acc.token_invalid {
            continue;
        }

        if settings.auto_checkin && acc.last_checkin_date.as_deref() != Some(today.as_str()) {
            let _ = core
                .run_checkin_for_account(app, &acc.id, true, "自动签到")
                .await;
        }

        if settings.auto_lottery_register || settings.auto_lottery_claim {
            let _ = core
                .run_lottery_for_account(
                    app,
                    &acc.id,
                    settings.auto_lottery_register,
                    settings.auto_lottery_claim,
                    settings.auto_lottery_redeem,
                    "启动检查",
                )
                .await;
        }
    }

    core.emit_state_updated(app);
}

fn current_checkin_slot_key(interval_minutes: u32) -> String {
    let now = beijing_now();
    let total_mins = now.hour() * 60 + now.minute();
    let slot = total_mins / interval_minutes.max(1);
    format!("{}#{interval_minutes}#{slot}", now.format("%Y-%m-%d"))
}

async fn run_scheduled_checkin(app: &AppHandle, core: &Arc<AppCore>) {
    let state = core.store.read_state().await;
    let today = beijing_today();

    for acc in state.accounts {
        if !acc.enabled || acc.token_invalid {
            continue;
        }
        if acc.last_checkin_date.as_deref() == Some(today.as_str()) {
            continue;
        }
        let _ = core
            .run_checkin_for_account(app, &acc.id, true, "定时检查")
            .await;
    }
}

async fn run_lottery_sweep(app: &AppHandle, core: &Arc<AppCore>, reason: &str) {
    let state = core.store.read_state().await;
    let settings = state.settings;

    for acc in state.accounts {
        if !acc.enabled || acc.token_invalid {
            continue;
        }
        let _ = core
            .run_lottery_for_account(
                app,
                &acc.id,
                settings.auto_lottery_register,
                settings.auto_lottery_claim,
                settings.auto_lottery_redeem,
                reason,
            )
            .await;
    }
}
