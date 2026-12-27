use crate::service::AppCore;
use crate::storage::beijing_today;
use crate::updater::UpdateManager;
use chrono::{DateTime, Utc};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::AppHandle;
use tokio::sync::Mutex;

/// Progressive retry delays (in minutes) when an automatic check-in attempt fails
/// or the account is temporarily ineligible / welfare is disabled.
const CHECKIN_BACKOFF_MINUTES: [i64; 4] = [1, 5, 15, 30];

#[derive(Debug, Clone)]
struct CheckinBackoff {
    date: String,
    failures: u32,
    next_retry_at: DateTime<Utc>,
}

/// Starts background schedulers after a 60-second startup delay:
/// 1. Silent GitHub update check runs independently so it never blocks check-in or lottery.
/// 2. Daily check-in scheduler ticks every 15s (wake-aware):
///    - Already checked in today (Beijing YYYY-MM-DD) -> skipped immediately with zero network I/O.
///    - Not yet checked in today -> dispatches per-account check-ins concurrently (never blocked by
///      slow lottery sweeps or other accounts), with progressive wall-clock backoff
///      (1m -> 5m -> 15m -> 30m cap) on failure or temporary ineligibility.
/// 3. Lottery scheduler runs independently at the configured interval (default 60 min).
pub fn spawn_scheduler(app: AppHandle, core: Arc<AppCore>, updater: Arc<UpdateManager>) {
    tauri::async_runtime::spawn(async move {
        let mut last_seen_date = beijing_today();
        // Wait 60 seconds after software launch before initial automatic checks
        tokio::time::sleep(Duration::from_secs(60)).await;

        let after_sleep_date = beijing_today();
        if after_sleep_date != last_seen_date {
            last_seen_date = after_sleep_date;
            core.emit_state_updated(&app);
        }

        // 1. Quietly check GitHub Releases for app updates in background (non-blocking)
        {
            let app_u = app.clone();
            let core_u = core.clone();
            let updater_u = updater.clone();
            tauri::async_runtime::spawn(async move {
                let _ = updater_u.check_for_updates(&app_u, &core_u, true).await;
            });
        }

        // 2. Independent lottery scheduler (startup sweep + periodic polling)
        {
            let app_l = app.clone();
            let core_l = core.clone();
            tauri::async_runtime::spawn(async move {
                run_lottery_sweep(&app_l, &core_l, "启动检查").await;
                let mut last_lottery_run = Instant::now();
                let mut ticker = tokio::time::interval_at(
                    tokio::time::Instant::now() + Duration::from_secs(15),
                    Duration::from_secs(15),
                );
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

                loop {
                    ticker.tick().await;
                    let settings = core_l.store.read_state().await.settings;
                    let interval_mins = settings.lottery_check_interval_minutes.clamp(15, 720) as u64;
                    if (settings.auto_lottery_register || settings.auto_lottery_claim)
                        && last_lottery_run.elapsed() >= Duration::from_secs(interval_mins * 60)
                    {
                        last_lottery_run = Instant::now();
                        run_lottery_sweep(&app_l, &core_l, "定时轮询").await;
                    }
                }
            });
        }

        // 3. Dedicated daily check-in scheduler (startup dispatch + 15s wake-aware loop)
        let backoffs: Arc<Mutex<HashMap<String, CheckinBackoff>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let in_flight: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));

        dispatch_due_checkins(&app, &core, &backoffs, &in_flight, "自动签到").await;

        let mut ticker = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(15),
            Duration::from_secs(15),
        );
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            ticker.tick().await;
            let today = beijing_today();
            if today != last_seen_date {
                last_seen_date = today;
                // Refresh frontend state on Beijing day rollover even when automation toggles are off.
                core.emit_state_updated(&app);
            }
            dispatch_due_checkins(&app, &core, &backoffs, &in_flight, "定时检查").await;
        }
    });
}

async fn dispatch_due_checkins(
    app: &AppHandle,
    core: &Arc<AppCore>,
    backoffs: &Arc<Mutex<HashMap<String, CheckinBackoff>>>,
    in_flight: &Arc<Mutex<HashSet<String>>>,
    reason: &'static str,
) {
    let state = core.store.read_state().await;
    if !state.settings.auto_checkin {
        backoffs.lock().await.clear();
        return;
    }

    let today = beijing_today();
    let now_utc = Utc::now();

    let active_ids: HashSet<&str> = state.accounts.iter().map(|a| a.id.as_str()).collect();
    let mut due_ids: Vec<String> = Vec::new();

    {
        let mut backoff_guard = backoffs.lock().await;
        let mut in_flight_guard = in_flight.lock().await;

        backoff_guard.retain(|id, b| active_ids.contains(id.as_str()) && b.date == today);

        for acc in &state.accounts {
            if !acc.enabled || acc.token_invalid {
                backoff_guard.remove(&acc.id);
                continue;
            }
            if acc.last_checkin_date.as_deref() == Some(today.as_str()) {
                backoff_guard.remove(&acc.id);
                continue;
            }
            if in_flight_guard.contains(&acc.id) {
                continue;
            }
            if let Some(backoff) = backoff_guard.get(&acc.id) {
                if now_utc < backoff.next_retry_at {
                    continue;
                }
            }
            in_flight_guard.insert(acc.id.clone());
            due_ids.push(acc.id.clone());
        }
    }

    for account_id in due_ids {
        let app_c = app.clone();
        let core_c = core.clone();
        let backoffs_c = backoffs.clone();
        let in_flight_c = in_flight.clone();

        tauri::async_runtime::spawn(async move {
            let res = core_c
                .run_checkin_for_account(&app_c, &account_id, true, reason)
                .await;

            // Compute Beijing date after the attempt so midnight rollovers mid-batch
            // never stamp a fresh failure with yesterday's date.
            let record_today = beijing_today();
            let post_state = core_c.store.read_state().await;
            let account_opt = post_state.accounts.iter().find(|a| a.id == account_id);

            let should_clear_backoff = match res {
                Ok(r) if r.ok => true,
                _ => {
                    !post_state.settings.auto_checkin
                        || match account_opt {
                            None => true,
                            Some(acc) => {
                                !acc.enabled
                                    || acc.token_invalid
                                    || acc.last_checkin_date.as_deref()
                                        == Some(record_today.as_str())
                            }
                        }
                }
            };

            {
                let mut backoff_guard = backoffs_c.lock().await;
                if should_clear_backoff {
                    backoff_guard.remove(&account_id);
                } else {
                    let prev_failures = backoff_guard
                        .get(&account_id)
                        .filter(|b| b.date == record_today)
                        .map(|b| b.failures)
                        .unwrap_or(0);
                    let failures = prev_failures.saturating_add(1);
                    let delay_mins = backoff_delay_minutes(failures);
                    backoff_guard.insert(
                        account_id.clone(),
                        CheckinBackoff {
                            date: record_today,
                            failures,
                            next_retry_at: Utc::now() + chrono::Duration::minutes(delay_mins),
                        },
                    );
                }
            }

            in_flight_c.lock().await.remove(&account_id);
        });
    }
}

fn backoff_delay_minutes(failures: u32) -> i64 {
    let idx = (failures.saturating_sub(1) as usize).min(CHECKIN_BACKOFF_MINUTES.len() - 1);
    CHECKIN_BACKOFF_MINUTES[idx]
}

async fn run_lottery_sweep(app: &AppHandle, core: &Arc<AppCore>, reason: &str) {
    let state = core.store.read_state().await;
    let settings = state.settings;
    if !settings.auto_lottery_register && !settings.auto_lottery_claim {
        return;
    }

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
    core.emit_state_updated(app);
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
