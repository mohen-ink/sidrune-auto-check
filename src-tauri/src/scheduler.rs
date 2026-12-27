use crate::service::AppCore;
use crate::storage::beijing_today;
use crate::updater::UpdateManager;
use chrono::{DateTime, Utc};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::AppHandle;

/// Progressive retry delays (in minutes) when an automatic check-in attempt fails
/// or the account is temporarily ineligible / welfare is disabled.
const CHECKIN_BACKOFF_MINUTES: [i64; 4] = [1, 5, 15, 30];

#[derive(Debug, Clone)]
struct CheckinBackoff {
    date: String,
    failures: u32,
    next_retry_at: DateTime<Utc>,
}

/// Starts the background scheduler:
/// 1. Waits 60 seconds after launch before running the initial automatic check
///    (and a silent GitHub update check).
///    - If an account already has today's local check-in date (Beijing YYYY-MM-DD),
///      check-in is skipped completely without any network I/O.
/// 2. Checks local check-in state at 1-minute responsiveness (15s wake-aware tick):
///    - Already checked in today -> skipped immediately with zero network requests.
///    - Not yet checked in today -> attempts check-in immediately on day rollover / wake / setup,
///      and on failure or temporary ineligibility backs off progressively (1m -> 5m -> 15m -> 30m cap)
///      using wall-clock time so sleep/wake is handled accurately.
/// 3. Polls unscheduled lottery activities & history at the configured interval (default 60 min).
pub fn spawn_scheduler(app: AppHandle, core: Arc<AppCore>, updater: Arc<UpdateManager>) {
    tauri::async_runtime::spawn(async move {
        // Wait 60 seconds after software launch before initial automatic check
        tokio::time::sleep(Duration::from_secs(60)).await;

        let mut checkin_backoffs: HashMap<String, CheckinBackoff> = HashMap::new();
        run_startup_check(&app, &core, &mut checkin_backoffs).await;

        // Quietly check GitHub Releases for app updates in background (non-blocking)
        let _ = updater.check_for_updates(&app, &core, true).await;

        let mut last_lottery_run = Instant::now();

        let mut ticker = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(15),
            Duration::from_secs(15),
        );
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            ticker.tick().await;

            let settings = core.store.read_state().await.settings;

            if settings.auto_checkin {
                run_scheduled_checkin(&app, &core, &mut checkin_backoffs).await;
            } else {
                checkin_backoffs.clear();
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

async fn run_startup_check(
    app: &AppHandle,
    core: &Arc<AppCore>,
    backoffs: &mut HashMap<String, CheckinBackoff>,
) {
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
            attempt_scheduled_checkin(app, core, &acc.id, &today, backoffs, "自动签到").await;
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

async fn run_scheduled_checkin(
    app: &AppHandle,
    core: &Arc<AppCore>,
    backoffs: &mut HashMap<String, CheckinBackoff>,
) {
    let state = core.store.read_state().await;
    let today = beijing_today();
    let now_utc = Utc::now();

    let active_ids: HashSet<&str> = state.accounts.iter().map(|a| a.id.as_str()).collect();
    backoffs.retain(|id, b| active_ids.contains(id.as_str()) && b.date == today);

    for acc in state.accounts {
        if !acc.enabled || acc.token_invalid {
            backoffs.remove(&acc.id);
            continue;
        }
        if acc.last_checkin_date.as_deref() == Some(today.as_str()) {
            backoffs.remove(&acc.id);
            continue;
        }
        if let Some(backoff) = backoffs.get(&acc.id) {
            if now_utc < backoff.next_retry_at {
                continue;
            }
        }

        attempt_scheduled_checkin(app, core, &acc.id, &today, backoffs, "定时检查").await;
    }
}

async fn attempt_scheduled_checkin(
    app: &AppHandle,
    core: &Arc<AppCore>,
    account_id: &str,
    today: &str,
    backoffs: &mut HashMap<String, CheckinBackoff>,
    reason: &str,
) {
    match core
        .run_checkin_for_account(app, account_id, true, reason)
        .await
    {
        Ok(res) if res.ok => {
            backoffs.remove(account_id);
        }
        _ => {
            if let Some(acc) = core.store.get_account(account_id).await {
                if acc.token_invalid || acc.last_checkin_date.as_deref() == Some(today) {
                    backoffs.remove(account_id);
                    return;
                }
            }
            let prev_failures = backoffs
                .get(account_id)
                .filter(|b| b.date == today)
                .map(|b| b.failures)
                .unwrap_or(0);
            let failures = prev_failures.saturating_add(1);
            let delay_mins = backoff_delay_minutes(failures);
            backoffs.insert(
                account_id.to_string(),
                CheckinBackoff {
                    date: today.to_string(),
                    failures,
                    next_retry_at: Utc::now() + chrono::Duration::minutes(delay_mins),
                },
            );
        }
    }
}

fn backoff_delay_minutes(failures: u32) -> i64 {
    let idx = (failures.saturating_sub(1) as usize).min(CHECKIN_BACKOFF_MINUTES.len() - 1);
    CHECKIN_BACKOFF_MINUTES[idx]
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_progression_caps_at_30_minutes() {
        assert_eq!(backoff_delay_minutes(1), 1);
        assert_eq!(backoff_delay_minutes(2), 5);
        assert_eq!(backoff_delay_minutes(3), 15);
        assert_eq!(backoff_delay_minutes(4), 30);
        assert_eq!(backoff_delay_minutes(5), 30);
        assert_eq!(backoff_delay_minutes(100), 30);
    }
}
