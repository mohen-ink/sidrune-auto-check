use crate::api::SidruneClient;
use crate::models::{Account, AppStateDto, DailyCheckinRecord, RedeemResult, TaskActionResult};
use crate::notifier::notify_if_enabled;
use crate::proxy::resolve_github_proxy;
use crate::storage::{beijing_timestamp, beijing_today, StateStore};
use crate::updater::normalize_v_prefix;
use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, Utc};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use tauri::{AppHandle, Emitter};
use tauri_plugin_autostart::ManagerExt;
use tokio::sync::Mutex;
use uuid::Uuid;

pub struct AppCore {
    pub store: Arc<StateStore>,
    pub api: Arc<SidruneClient>,
    /// Per-account lock to prevent concurrent manual and scheduled check-ins.
    checkin_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl AppCore {
    pub fn new(store: Arc<StateStore>, api: Arc<SidruneClient>) -> Self {
        Self {
            store,
            api,
            checkin_locks: Mutex::new(HashMap::new()),
        }
    }

    async fn checkin_lock(&self, account_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.checkin_locks.lock().await;
        map.entry(account_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub fn emit_state_updated(&self, app: &AppHandle) {
        let _ = app.emit("state-updated", ());
    }

    pub async fn get_state_dto(&self, app: &AppHandle) -> AppStateDto {
        let state = self.store.read_state().await;
        let accounts = state
            .accounts
            .iter()
            .map(StateStore::to_account_view)
            .collect();
        let autostart_enabled = app
            .autolaunch()
            .is_enabled()
            .unwrap_or(false);
        let app_version = normalize_v_prefix(&app.package_info().version.to_string());
        let resolved_proxy = resolve_github_proxy(&state.settings);
        let just_updated_banner = match (
            state.settings.just_updated_from.as_deref(),
            state.settings.just_updated_target.as_deref(),
        ) {
            (_, Some(target)) if target == app_version.as_str() => {
                Some(format!("已更新至 {app_version}"))
            }
            (Some(prev), None) if prev != app_version.as_str() => {
                Some(format!("已更新至 {app_version}"))
            }
            _ => None,
        };

        AppStateDto {
            accounts,
            settings: state.settings,
            logs: state.logs,
            beijing_today: beijing_today(),
            autostart_enabled,
            app_version,
            resolved_proxy,
            just_updated_banner,
        }
    }

    /// Saves or updates an account using freshly captured tokens (from WebView login or manual import).
    pub async fn upsert_account_from_tokens(
        &self,
        app: &AppHandle,
        access_token: Option<String>,
        refresh_token: String,
        token_expires_at: Option<i64>,
    ) -> Result<Account, String> {
        let refresh_token = refresh_token.trim().to_string();
        if refresh_token.is_empty() {
            return Err("登录凭证不能为空".into());
        }

        let (final_access, final_refresh, final_expires) = match access_token
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            Some(at) => {
                let exp = token_expires_at
                    .unwrap_or_else(|| Utc::now().timestamp_millis() + 86400 * 1000);
                // Verify access_token works; if expired, exchange refresh_token.
                if exp <= Utc::now().timestamp_millis() + 60_000 {
                    let refreshed = self
                        .api
                        .exchange_refresh_token(&refresh_token)
                        .await
                        .map_err(|e| e.to_string())?;
                    (
                        refreshed.access_token,
                        if refreshed.refresh_token.is_empty() {
                            refresh_token
                        } else {
                            refreshed.refresh_token
                        },
                        Utc::now().timestamp_millis() + refreshed.expires_in * 1000,
                    )
                } else {
                    (at, refresh_token, exp)
                }
            }
            None => {
                let refreshed = self
                    .api
                    .exchange_refresh_token(&refresh_token)
                    .await
                    .map_err(|e| e.to_string())?;
                (
                    refreshed.access_token,
                    if refreshed.refresh_token.is_empty() {
                        refresh_token
                    } else {
                        refreshed.refresh_token
                    },
                    Utc::now().timestamp_millis() + refreshed.expires_in * 1000,
                )
            }
        };

        let me = self
            .api
            .fetch_me_with_token(&final_access)
            .await
            .map_err(|e| format!("获取用户信息失败: {e}"))?;

        let saved = self
            .store
            .update_state(|state| {
                if let Some(existing) = state
                    .accounts
                    .iter_mut()
                    .find(|a| (me.id > 0 && a.user_id == me.id) || (!me.email.is_empty() && a.email == me.email))
                {
                    existing.username = if me.username.is_empty() {
                        me.email.clone()
                    } else {
                        me.username.clone()
                    };
                    existing.email = me.email.clone();
                    existing.access_token = final_access.clone();
                    existing.refresh_token = final_refresh.clone();
                    existing.token_expires_at = final_expires;
                    existing.token_invalid = false;
                    existing.cached_user = Some(me.clone());
                    existing.clone()
                } else {
                    let acc = Account {
                        id: Uuid::new_v4().to_string(),
                        user_id: me.id,
                        username: if me.username.is_empty() {
                            me.email.clone()
                        } else {
                            me.username.clone()
                        },
                        email: me.email.clone(),
                        access_token: final_access.clone(),
                        refresh_token: final_refresh.clone(),
                        token_expires_at: final_expires,
                        enabled: true,
                        last_checkin_date: None,
                        last_synced_at: None,
                        token_invalid: false,
                        cached_user: Some(me.clone()),
                        cached_profile: None,
                        cached_activities: vec![],
                        cached_history: vec![],
                        cached_checkin_records: BTreeMap::new(),
                        synced_checkin_months: vec![],
                        last_checkin_summary: None,
                    };
                    state.accounts.push(acc.clone());
                    acc
                }
            })
            .await?;

        self.store
            .add_log("success", "auth", Some(&saved.username), "账号已登录")
            .await;

        // Immediately sync full status so dashboard shows live data right away.
        let _ = self.sync_account_status(app, &saved.id).await;
        self.emit_state_updated(app);

        Ok(self
            .store
            .get_account(&saved.id)
            .await
            .unwrap_or(saved))
    }

    /// Syncs `/auth/me`, `/welfare/profile`, `/lottery/activities`, and `/lottery/history`.
    pub async fn sync_account_status(
        &self,
        app: &AppHandle,
        account_id: &str,
    ) -> Result<TaskActionResult, String> {
        let _account = self
            .store
            .get_account(account_id)
            .await
            .ok_or_else(|| "账号不存在".to_string())?;

        let me = self
            .api
            .get_me(&self.store, account_id)
            .await
            .map_err(|e| e.to_string())?;
        let profile_date = beijing_today();
        let profile = self
            .api
            .get_welfare_profile(&self.store, account_id)
            .await
            .map_err(|e| e.to_string())?;
        let mut activities = self
            .api
            .list_lottery_activities(&self.store, account_id)
            .await
            .unwrap_or_default();
        let history = self
            .api
            .list_lottery_history(&self.store, account_id)
            .await
            .unwrap_or_default();

        // Enrich drawn/closed active rounds with personal winner status.
        for item in &mut activities {
            if item.round_status == "drawn" || item.round_status == "closed" {
                if let Some(ref round) = item.round {
                    if let Ok(detail) = self
                        .api
                        .get_lottery_round(&self.store, account_id, round.id)
                        .await
                    {
                        item.my_winner_status = detail.my_winner_status;
                        item.my_code = detail.my_code;
                        item.register_count = detail.register_count;
                    }
                }
            }
        }

        let synced_at = beijing_timestamp();
        let resolved_checkin_date = if !profile.last_checkin_date.trim().is_empty() {
            Some(profile.last_checkin_date.trim().to_string())
        } else if profile.checked_in_today {
            Some(profile_date.clone())
        } else {
            None
        };

        self.store
            .update_state(|state| {
                if let Some(a) = state.accounts.iter_mut().find(|a| a.id == account_id) {
                    if !me.username.is_empty() {
                        a.username = me.username.clone();
                    }
                    if !me.email.is_empty() {
                        a.email = me.email.clone();
                    }
                    let profile_is_stale = match (&resolved_checkin_date, a.last_checkin_date.as_deref()) {
                        (Some(date), Some(existing)) => date.as_str() < existing,
                        (None, Some(_)) if !profile.checked_in_today => {
                            // A concurrent check-in may have already succeeded today while this sync was in flight.
                            a.last_checkin_date.as_deref() == Some(profile_date.as_str())
                        }
                        _ => false,
                    };
                    if !profile_is_stale {
                        if let Some(ref date) = resolved_checkin_date {
                            a.last_checkin_date = Some(date.clone());
                        }
                        a.cached_profile = Some(profile.clone());
                    }
                    a.cached_user = Some(me.clone());
                    a.cached_activities = activities.clone();
                    a.cached_history = history.clone();
                    a.last_synced_at = Some(synced_at);
                }
            })
            .await?;

        let msg = format!(
            "已刷新：{} · 连签 {} 天",
            if profile.checked_in_today {
                "今日已签到"
            } else {
                "今日未签到"
            },
            profile.current_streak
        );

        self.emit_state_updated(app);

        Ok(TaskActionResult {
            ok: true,
            message: msg,
            detail: None,
        })
    }

    /// Runs daily check-in for one account.
    /// If `respect_local_flag` is true and local `last_checkin_date == today`, skips completely without network I/O.
    pub async fn run_checkin_for_account(
        &self,
        app: &AppHandle,
        account_id: &str,
        respect_local_flag: bool,
        _reason: &str,
    ) -> Result<TaskActionResult, String> {
        let lock = self.checkin_lock(account_id).await;
        let _guard = lock.lock().await;

        let state_snapshot = self.store.read_state().await;
        let settings = state_snapshot.settings;
        let account = state_snapshot
            .accounts
            .into_iter()
            .find(|a| a.id == account_id)
            .ok_or_else(|| "账号不存在".to_string())?;

        let profile_date = beijing_today();
        if respect_local_flag {
            if !settings.auto_checkin || !account.enabled || account.token_invalid {
                return Ok(TaskActionResult {
                    ok: true,
                    message: "已跳过自动签到".into(),
                    detail: None,
                });
            }
            if account.last_checkin_date.as_deref() == Some(profile_date.as_str()) {
                return Ok(TaskActionResult {
                    ok: true,
                    message: "今日已签到".into(),
                    detail: None,
                });
            }
        }

        let profile = match self.api.get_welfare_profile(&self.store, account_id).await {
            Ok(p) => p,
            Err(err) => {
                let msg = format!("签到检查失败: {err}");
                if matches!(err, crate::api::ApiError::AuthExpired(_)) {
                    let is_invalid = self
                        .store
                        .get_account(account_id)
                        .await
                        .map(|a| a.token_invalid)
                        .unwrap_or(false);
                    if is_invalid {
                        notify_if_enabled(
                            app,
                            settings.desktop_notifications,
                            "Sidrune 登录态已失效",
                            &format!("账号 {} 需重新登录以恢复自动签到", account.username),
                        );
                    }
                } else {
                    self.store
                        .add_log("error", "checkin", Some(&account.username), &msg)
                        .await;
                }
                self.emit_state_updated(app);
                return Err(msg);
            }
        };

        if !profile.enabled {
            let msg = "福利中心当前未开启".to_string();
            self.store
                .add_log("warn", "checkin", Some(&account.username), &msg)
                .await;
            self.emit_state_updated(app);
            return Ok(TaskActionResult {
                ok: false,
                message: msg,
                detail: None,
            });
        }

        if profile.checked_in_today {
            let resolved_date = if !profile.last_checkin_date.trim().is_empty() {
                profile.last_checkin_date.trim().to_string()
            } else {
                profile_date
            };
            let _ = self
                .store
                .update_state(|state| {
                    if let Some(a) = state.accounts.iter_mut().find(|a| a.id == account_id) {
                        a.last_checkin_date = Some(resolved_date.clone());
                        a.cached_profile = Some(profile.clone());
                        a.last_synced_at = Some(beijing_timestamp());
                    }
                })
                .await;
            let msg = format!("今日已签到 · 已连续 {} 天", profile.current_streak);
            self.emit_state_updated(app);
            return Ok(TaskActionResult {
                ok: true,
                message: msg,
                detail: None,
            });
        }

        if !profile.eligible {
            let msg = "当前账号暂不满足签到资格（需在本站有过 API 调用）".to_string();
            self.store
                .add_log("warn", "checkin", Some(&account.username), &msg)
                .await;
            self.emit_state_updated(app);
            return Ok(TaskActionResult {
                ok: false,
                message: msg,
                detail: None,
            });
        }

        let checkin_date = beijing_today();
        if respect_local_flag {
            // Re-verify live settings/account state right before POST /welfare/checkin in case
            // the user toggled auto-checkin or disabled the account while profile was loading.
            let latest = self.store.read_state().await;
            let still_allowed = latest.settings.auto_checkin
                && latest
                    .accounts
                    .iter()
                    .find(|a| a.id == account_id)
                    .map(|a| {
                        a.enabled
                            && !a.token_invalid
                            && a.last_checkin_date.as_deref() != Some(checkin_date.as_str())
                    })
                    .unwrap_or(false);
            if !still_allowed {
                return Ok(TaskActionResult {
                    ok: true,
                    message: "已跳过自动签到".into(),
                    detail: None,
                });
            }
        }
        match self.api.checkin(&self.store, account_id).await {
            Ok(val) => {
                let (reward_amount, milestone_bonus, streak_day, reward_hint) =
                    parse_checkin_reward(&val);
                let _ = self
                    .store
                    .update_state(|state| {
                        if let Some(a) = state.accounts.iter_mut().find(|a| a.id == account_id) {
                            a.last_checkin_date = Some(checkin_date.clone());
                            a.last_checkin_summary = Some(reward_hint.clone());
                            if reward_amount > 0.0 || milestone_bonus > 0.0 {
                                a.cached_checkin_records.insert(
                                    checkin_date.clone(),
                                    DailyCheckinRecord {
                                        date: checkin_date.clone(),
                                        reward_amount,
                                        milestone_bonus,
                                        streak_day,
                                    },
                                );
                            }
                        }
                    })
                    .await;

                // Refresh profile to get updated balance, streak, and authoritative check-in date.
                if let Ok(updated_profile) = self.api.get_welfare_profile(&self.store, account_id).await {
                    let _ = self
                        .store
                        .update_state(|state| {
                            if let Some(a) = state.accounts.iter_mut().find(|a| a.id == account_id) {
                                if !updated_profile.last_checkin_date.trim().is_empty() {
                                    a.last_checkin_date =
                                        Some(updated_profile.last_checkin_date.trim().to_string());
                                }
                                a.cached_profile = Some(updated_profile);
                                a.last_synced_at = Some(beijing_timestamp());
                            }
                        })
                        .await;
                }

                let msg = format!("每日签到成功，{reward_hint}");
                self.store
                    .add_log("success", "checkin", Some(&account.username), &msg)
                    .await;
                notify_if_enabled(
                    app,
                    settings.desktop_notifications,
                    "Sidrune 每日签到成功",
                    &format!("账号 {} {}", account.username, reward_hint),
                );
                self.emit_state_updated(app);

                Ok(TaskActionResult {
                    ok: true,
                    message: msg,
                    detail: Some(val),
                })
            }
            Err(err) => {
                let msg = format!("每日签到失败: {err}");
                if matches!(err, crate::api::ApiError::AuthExpired(_)) {
                    let is_invalid = self
                        .store
                        .get_account(account_id)
                        .await
                        .map(|a| a.token_invalid)
                        .unwrap_or(false);
                    if is_invalid {
                        notify_if_enabled(
                            app,
                            settings.desktop_notifications,
                            "Sidrune 登录态已失效",
                            &format!("账号 {} 需重新登录以恢复自动签到", account.username),
                        );
                        self.store
                            .add_log("error", "checkin", Some(&account.username), &msg)
                            .await;
                    }
                } else {
                    self.store
                        .add_log("error", "checkin", Some(&account.username), &msg)
                        .await;
                }
                self.emit_state_updated(app);
                Err(msg)
            }
        }
    }

    /// Checks unscheduled lottery activities & history:
    /// 1) Auto-registers eligible `registering` rounds (when `allow_register` is true)
    /// 2) Checks won rounds, auto-claims codes (when `allow_claim` is true), and optionally
    ///    auto-redeems claimed codes into balance (when `allow_redeem` is true).
    pub async fn run_lottery_for_account(
        &self,
        app: &AppHandle,
        account_id: &str,
        allow_register: bool,
        allow_claim: bool,
        allow_redeem: bool,
        _reason: &str,
    ) -> Result<TaskActionResult, String> {
        let account = self
            .store
            .get_account(account_id)
            .await
            .ok_or_else(|| "账号不存在".to_string())?;
        let settings = self.store.read_state().await.settings;

        let mut activities = self
            .api
            .list_lottery_activities(&self.store, account_id)
            .await
            .map_err(|e| e.to_string())?;
        let mut history = self
            .api
            .list_lottery_history(&self.store, account_id)
            .await
            .map_err(|e| e.to_string())?;

        let mut registered_titles: Vec<String> = vec![];
        let mut claimed_items: Vec<(String, String)> = vec![];
        let mut redeemed_items: Vec<(String, String)> = vec![];
        let mut pending_claim_titles: Vec<String> = vec![];
        let mut processed_claim_rounds: HashSet<i64> = HashSet::new();
        let mut need_refresh_user = false;

        for item in &mut activities {
            let title = item.activity.title.clone();
            let Some(round) = item.round.clone() else {
                continue;
            };

            // 1. Auto-register when open & eligible & not yet registered
            if allow_register
                && item.round_status == "registering"
                && item.eligible
                && !item.registered
            {
                match self
                    .api
                    .register_lottery_round(&self.store, account_id, round.id)
                    .await
                {
                    Ok(_) => {
                        item.registered = true;
                        item.register_count += 1;
                        registered_titles.push(title.clone());
                        self.store
                            .add_log(
                                "success",
                                "lottery",
                                Some(&account.username),
                                format!("已自动报名抽奖：{title}"),
                            )
                            .await;
                    }
                    Err(e) => {
                        self.store
                            .add_log(
                                "error",
                                "lottery",
                                Some(&account.username),
                                format!("报名抽奖「{title}」失败：{e}"),
                            )
                            .await;
                    }
                }
            }

            // 2. Check winner status on drawn/closed active rounds
            if item.round_status == "drawn" || item.round_status == "closed" {
                if let Ok(detail) = self
                    .api
                    .get_lottery_round(&self.store, account_id, round.id)
                    .await
                {
                    item.my_winner_status = detail.my_winner_status.clone();
                    item.my_code = detail.my_code.clone();
                    item.register_count = detail.register_count;

                    if item.my_winner_status == "won" {
                        processed_claim_rounds.insert(round.id);
                        if allow_claim {
                            match self
                                .api
                                .claim_lottery_round(&self.store, account_id, round.id)
                                .await
                            {
                                Ok(res) => {
                                    item.my_winner_status = "claimed".into();
                                    item.my_code = res.code.clone();
                                    if allow_redeem && !res.code.trim().is_empty() {
                                        match self.api.redeem_code(&self.store, account_id, &res.code).await {
                                            Ok(redeemed) => {
                                                need_refresh_user = true;
                                                let desc = format_redeem_summary(&redeemed);
                                                redeemed_items.push((title.clone(), desc.clone()));
                                                self.store
                                                    .add_log(
                                                        "success",
                                                        "lottery",
                                                        Some(&account.username),
                                                        format!("中奖并已自动兑换：{title}（{desc}）"),
                                                    )
                                                    .await;
                                            }
                                            Err(re) => {
                                                claimed_items.push((title.clone(), res.code.clone()));
                                                self.store
                                                    .add_log(
                                                        "warn",
                                                        "lottery",
                                                        Some(&account.username),
                                                        format!(
                                                            "中奖已领码：{title}（兑换码 {}），自动兑换失败：{re}",
                                                            res.code
                                                        ),
                                                    )
                                                    .await;
                                            }
                                        }
                                    } else {
                                        claimed_items.push((title.clone(), res.code.clone()));
                                        self.store
                                            .add_log(
                                                "success",
                                                "lottery",
                                                Some(&account.username),
                                                format!("中奖已领码：{title}（兑换码 {}）", res.code),
                                            )
                                            .await;
                                    }
                                }
                                Err(e) => {
                                    self.store
                                        .add_log(
                                            "error",
                                            "lottery",
                                            Some(&account.username),
                                            format!("自动领奖「{title}」失败：{e}"),
                                        )
                                        .await;
                                }
                            }
                        } else {
                            pending_claim_titles.push(title.clone());
                            self.store
                                .add_log(
                                    "warn",
                                    "lottery",
                                    Some(&account.username),
                                    format!("中奖待领取：{title}"),
                                )
                                .await;
                        }
                    }
                }
            }
        }

        // 3. Check history for any won rounds not yet claimed
        for h in &mut history {
            if h.my_winner_status == "won" && h.round_id > 0 && !processed_claim_rounds.contains(&h.round_id) {
                processed_claim_rounds.insert(h.round_id);
                if allow_claim {
                    match self
                        .api
                        .claim_lottery_round(&self.store, account_id, h.round_id)
                        .await
                    {
                        Ok(res) => {
                            h.my_winner_status = "claimed".into();
                            h.my_code = res.code.clone();
                            if allow_redeem && !res.code.trim().is_empty() {
                                match self.api.redeem_code(&self.store, account_id, &res.code).await {
                                    Ok(redeemed) => {
                                        need_refresh_user = true;
                                        let desc = format_redeem_summary(&redeemed);
                                        redeemed_items.push((h.title.clone(), desc.clone()));
                                        self.store
                                            .add_log(
                                                "success",
                                                "lottery",
                                                Some(&account.username),
                                                format!("中奖并已自动兑换：{}（{desc}）", h.title),
                                            )
                                            .await;
                                    }
                                    Err(re) => {
                                        claimed_items.push((h.title.clone(), res.code.clone()));
                                        self.store
                                            .add_log(
                                                "warn",
                                                "lottery",
                                                Some(&account.username),
                                                format!(
                                                    "中奖已领码：{}（兑换码 {}），自动兑换失败：{re}",
                                                    h.title, res.code
                                                ),
                                            )
                                            .await;
                                    }
                                }
                            } else {
                                claimed_items.push((h.title.clone(), res.code.clone()));
                                self.store
                                    .add_log(
                                        "success",
                                        "lottery",
                                        Some(&account.username),
                                        format!("中奖已领码：{}（兑换码 {}）", h.title, res.code),
                                    )
                                    .await;
                            }
                        }
                        Err(e) => {
                            self.store
                                .add_log(
                                    "error",
                                    "lottery",
                                    Some(&account.username),
                                    format!("领取中奖「{}」失败：{e}", h.title),
                                )
                                .await;
                        }
                    }
                } else {
                    pending_claim_titles.push(h.title.clone());
                    self.store
                        .add_log(
                            "warn",
                            "lottery",
                            Some(&account.username),
                            format!("中奖待领取：{}", h.title),
                        )
                        .await;
                }
            }
        }

        // Refresh user balance if any code was redeemed
        let refreshed_user = if need_refresh_user {
            self.api.get_me(&self.store, account_id).await.ok()
        } else {
            None
        };

        // Persist updated caches
        let _ = self
            .store
            .update_state(|state| {
                if let Some(a) = state.accounts.iter_mut().find(|a| a.id == account_id) {
                    a.cached_activities = activities.clone();
                    a.cached_history = history.clone();
                    if let Some(me) = refreshed_user.clone() {
                        a.cached_user = Some(me);
                    }
                    a.last_synced_at = Some(beijing_timestamp());
                }
            })
            .await;

        // Send concise desktop notifications for meaningful events
        if !registered_titles.is_empty() {
            notify_if_enabled(
                app,
                settings.desktop_notifications,
                "Sidrune 抽奖报名成功",
                &format!(
                    "{} 已报名：{}",
                    account.username,
                    registered_titles.join("、")
                ),
            );
        }
        if !redeemed_items.is_empty() {
            let summary = redeemed_items
                .iter()
                .map(|(t, d)| format!("{t}（{d}）"))
                .collect::<Vec<_>>()
                .join("；");
            notify_if_enabled(
                app,
                settings.desktop_notifications,
                "Sidrune 抽奖中奖已入账",
                &format!("{}：{summary}", account.username),
            );
        }
        if !claimed_items.is_empty() {
            let summary = claimed_items
                .iter()
                .map(|(t, c)| format!("{t}（兑换码 {c}）"))
                .collect::<Vec<_>>()
                .join("；");
            notify_if_enabled(
                app,
                settings.desktop_notifications,
                "Sidrune 抽奖中奖已领码",
                &format!("{}：{summary}", account.username),
            );
        } else if redeemed_items.is_empty() && !pending_claim_titles.is_empty() {
            notify_if_enabled(
                app,
                settings.desktop_notifications,
                "Sidrune 抽奖中奖待领取",
                &format!(
                    "{} 中奖：{}，请打开应用手动领奖",
                    account.username,
                    pending_claim_titles.join("、")
                ),
            );
        }

        let summary = if !redeemed_items.is_empty() {
            format!("中奖并已自动兑换 {} 项", redeemed_items.len())
        } else if !registered_titles.is_empty() || !claimed_items.is_empty() {
            format!(
                "已报名 {} 个，领奖 {} 个",
                registered_titles.len(),
                claimed_items.len()
            )
        } else if !pending_claim_titles.is_empty() {
            format!("发现 {} 个中奖待领取", pending_claim_titles.len())
        } else {
            format!("已检查：进行中 {} 个活动", activities.len())
        };
        self.emit_state_updated(app);

        Ok(TaskActionResult {
            ok: true,
            message: summary,
            detail: None,
        })
    }

    pub async fn manual_register_round(
        &self,
        app: &AppHandle,
        account_id: &str,
        round_id: i64,
    ) -> Result<TaskActionResult, String> {
        let account = self
            .store
            .get_account(account_id)
            .await
            .ok_or_else(|| "账号不存在".to_string())?;
        self.api
            .register_lottery_round(&self.store, account_id, round_id)
            .await
            .map_err(|e| e.to_string())?;

        self.store
            .add_log(
                "success",
                "lottery",
                Some(&account.username),
                format!("手动报名抽奖场次 #{round_id} 成功"),
            )
            .await;
        let _ = self.sync_account_status(app, account_id).await;
        Ok(TaskActionResult {
            ok: true,
            message: "报名成功".into(),
            detail: None,
        })
    }

    pub async fn manual_claim_round(
        &self,
        app: &AppHandle,
        account_id: &str,
        round_id: i64,
    ) -> Result<TaskActionResult, String> {
        let account = self
            .store
            .get_account(account_id)
            .await
            .ok_or_else(|| "账号不存在".to_string())?;
        let settings = self.store.read_state().await.settings;
        let res = self
            .api
            .claim_lottery_round(&self.store, account_id, round_id)
            .await
            .map_err(|e| e.to_string())?;

        if settings.auto_lottery_redeem && !res.code.trim().is_empty() {
            match self.api.redeem_code(&self.store, account_id, &res.code).await {
                Ok(redeemed) => {
                    let desc = format_redeem_summary(&redeemed);
                    self.store
                        .add_log(
                            "success",
                            "lottery",
                            Some(&account.username),
                            format!("已领奖并兑换：{desc}"),
                        )
                        .await;
                    let _ = self.sync_account_status(app, account_id).await;
                    return Ok(TaskActionResult {
                        ok: true,
                        message: format!("领奖并兑换成功：{desc}"),
                        detail: Some(serde_json::json!({ "code": res.code, "redeemed": true })),
                    });
                }
                Err(e) => {
                    self.store
                        .add_log(
                            "warn",
                            "lottery",
                            Some(&account.username),
                            format!("已领码（{}），自动兑换失败：{e}", res.code),
                        )
                        .await;
                }
            }
        } else {
            self.store
                .add_log(
                    "success",
                    "lottery",
                    Some(&account.username),
                    format!("已领取兑换码：{}", res.code),
                )
                .await;
        }
        let _ = self.sync_account_status(app, account_id).await;
        Ok(TaskActionResult {
            ok: true,
            message: format!("领奖成功，兑换码：{}", res.code),
            detail: Some(serde_json::json!({ "code": res.code })),
        })
    }

    pub async fn manual_redeem_code(
        &self,
        app: &AppHandle,
        account_id: &str,
        code: &str,
    ) -> Result<TaskActionResult, String> {
        let account = self
            .store
            .get_account(account_id)
            .await
            .ok_or_else(|| "账号不存在".to_string())?;
        let trimmed = code.trim();
        if trimmed.is_empty() {
            return Err("兑换码不能为空".into());
        }
        let redeemed = self
            .api
            .redeem_code(&self.store, account_id, trimmed)
            .await
            .map_err(|e| e.to_string())?;
        let desc = format_redeem_summary(&redeemed);
        self.store
            .add_log(
                "success",
                "lottery",
                Some(&account.username),
                format!("兑换成功：{desc}"),
            )
            .await;
        let _ = self.sync_account_status(app, account_id).await;
        Ok(TaskActionResult {
            ok: true,
            message: format!("兑换成功：{desc}"),
            detail: Some(serde_json::to_value(&redeemed).unwrap_or(Value::Null)),
        })
    }

    /// Syncs a calendar month's check-in & milestone records into local cache.
    /// Past months are served straight from cache unless `force` is true.
    pub async fn sync_checkin_month(
        &self,
        app: &AppHandle,
        account_id: &str,
        year: i32,
        month: u32,
        force: bool,
    ) -> Result<TaskActionResult, String> {
        let account = self
            .store
            .get_account(account_id)
            .await
            .ok_or_else(|| "账号不存在".to_string())?;

        if !(1..=12).contains(&month) {
            return Err("无效月份".into());
        }

        let month_key = format!("{year:04}-{month:02}");
        let today = beijing_today();
        let current_month_key = &today[..7];
        let already_synced = account.synced_checkin_months.contains(&month_key);

        if !force && already_synced {
            let is_past_month = month_key.as_str() < current_month_key;
            let today_already_cached = !account
                .last_checkin_date
                .as_deref()
                .map(|d| d == today)
                .unwrap_or(false)
                || account.cached_checkin_records.contains_key(&today);
            if is_past_month || today_already_cached {
                return Ok(TaskActionResult {
                    ok: true,
                    message: "已加载".into(),
                    detail: None,
                });
            }
        }

        let start_date = format!("{year:04}-{month:02}-01");
        let last_day = last_day_of_month(year, month);
        let end_date = format!("{year:04}-{month:02}-{last_day:02}");

        let mut all_items = Vec::new();
        let mut page = 1_i64;
        loop {
            let res = self
                .api
                .list_welfare_records(
                    &self.store,
                    account_id,
                    page,
                    100,
                    "checkin,checkin_milestone",
                    Some(&start_date),
                    Some(&end_date),
                )
                .await
                .map_err(|e| e.to_string())?;
            let total_pages = res.pagination.map(|p| p.pages).unwrap_or(1).max(1);
            all_items.extend(res.items);
            if page >= total_pages || page >= 5 {
                break;
            }
            page += 1;
        }

        let mut month_map: BTreeMap<String, DailyCheckinRecord> = BTreeMap::new();
        let beijing_offset = FixedOffset::east_opt(8 * 3600).expect("valid UTC+8");

        for item in all_items {
            let date_str = parse_beijing_date(&item.created_at, beijing_offset);
            let Some(date) = date_str else { continue };
            if !date.starts_with(&month_key) {
                continue;
            }
            let entry = month_map
                .entry(date.clone())
                .or_insert_with(|| DailyCheckinRecord {
                    date,
                    reward_amount: 0.0,
                    milestone_bonus: 0.0,
                    streak_day: None,
                });

            if item.kind == "checkin_milestone" {
                entry.milestone_bonus += item.amount;
            } else {
                entry.reward_amount += item.amount;
                if let Some(ref meta_str) = item.meta {
                    if let Ok(v) = serde_json::from_str::<Value>(meta_str) {
                        if let Some(day) = v.get("streak_day").and_then(|d| d.as_i64()) {
                            entry.streak_day = Some(day);
                        }
                    }
                }
            }
        }

        let count = month_map.len();
        self.store
            .update_state(|state| {
                if let Some(a) = state.accounts.iter_mut().find(|a| a.id == account_id) {
                    // Replace records for this month cleanly so edits/corrections stay accurate
                    a.cached_checkin_records
                        .retain(|k, _| !k.starts_with(&month_key));
                    for (k, v) in month_map {
                        a.cached_checkin_records.insert(k, v);
                    }
                    if !a.synced_checkin_months.contains(&month_key) {
                        a.synced_checkin_months.push(month_key.clone());
                    }
                }
            })
            .await?;

        self.emit_state_updated(app);
        Ok(TaskActionResult {
            ok: true,
            message: format!("已更新 {month} 月记录（{count} 天）"),
            detail: None,
        })
    }
}

fn last_day_of_month(year: i32, month: u32) -> u32 {
    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    NaiveDate::from_ymd_opt(next_year, next_month, 1)
        .and_then(|d| d.pred_opt())
        .map(|d| d.day())
        .unwrap_or(28)
}

fn parse_beijing_date(created_at: &str, offset: FixedOffset) -> Option<String> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(created_at) {
        return Some(dt.with_timezone(&offset).format("%Y-%m-%d").to_string());
    }
    if created_at.len() >= 10 && created_at.as_bytes()[4] == b'-' && created_at.as_bytes()[7] == b'-' {
        return Some(created_at[..10].to_string());
    }
    None
}

fn format_redeem_summary(res: &RedeemResult) -> String {
    match res.kind.as_str() {
        "balance" => {
            if let Some(nb) = res.new_balance {
                format!("+${:.2}，当前余额 ${nb:.2}", res.value)
            } else {
                format!("+${:.2}", res.value)
            }
        }
        "concurrency" => format!("并发 +{}", res.value as i64),
        "subscription" => {
            let group = res.group_name.as_deref().unwrap_or("套餐");
            if let Some(days) = res.validity_days {
                format!("{group} ({days} 天)")
            } else {
                group.to_string()
            }
        }
        _ => {
            if !res.message.trim().is_empty() {
                res.message.clone()
            } else if res.value > 0.0 {
                format!("+${:.2}", res.value)
            } else {
                "已入账".to_string()
            }
        }
    }
}

fn parse_checkin_reward(val: &Value) -> (f64, f64, Option<i64>, String) {
    let reward = val
        .get("reward_amount")
        .or_else(|| val.get("amount"))
        .or_else(|| val.get("reward"))
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let bonus = val
        .get("milestone_bonus")
        .or_else(|| val.get("bonus"))
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let streak_day = val.get("streak_day").and_then(|v| v.as_i64());

    let summary = if reward > 0.0 && bonus > 0.0 {
        format!("+${reward:.2}（含连签礼包 +${bonus:.2}）")
    } else if reward > 0.0 {
        format!("+${reward:.2}")
    } else if bonus > 0.0 {
        format!("+${bonus:.2}")
    } else if let Some(msg) = val.get("message").and_then(|v| v.as_str()).filter(|m| !m.is_empty()) {
        msg.to_string()
    } else {
        "已完成今日签到".to_string()
    };

    (reward, bonus, streak_day, summary)
}
