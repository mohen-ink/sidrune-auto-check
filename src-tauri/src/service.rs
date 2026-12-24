use crate::api::SidruneClient;
use crate::models::{Account, AppStateDto, RedeemResult, TaskActionResult};
use crate::notifier::notify_if_enabled;
use crate::proxy::resolve_github_proxy;
use crate::storage::{beijing_now, beijing_timestamp, beijing_today, StateStore};
use crate::updater::normalize_v_prefix;
use chrono::{Duration, Timelike, Utc};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;
use tauri::{AppHandle, Emitter};
use tauri_plugin_autostart::ManagerExt;
use uuid::Uuid;

pub struct AppCore {
    pub store: Arc<StateStore>,
    pub api: Arc<SidruneClient>,
}

impl AppCore {
    pub fn new(store: Arc<StateStore>, api: Arc<SidruneClient>) -> Self {
        Self { store, api }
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
        let just_updated_banner = state
            .settings
            .just_updated_from
            .as_ref()
            .filter(|prev| prev.as_str() != app_version.as_str())
            .map(|_| format!("已更新至 {app_version}"));

        AppStateDto {
            accounts,
            settings: state.settings,
            logs: state.logs,
            beijing_today: beijing_today(),
            next_hourly_check_at: compute_next_hour_string(),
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

        let today = beijing_today();
        let synced_at = beijing_timestamp();

        self.store
            .update_state(|state| {
                if let Some(a) = state.accounts.iter_mut().find(|a| a.id == account_id) {
                    if !me.username.is_empty() {
                        a.username = me.username.clone();
                    }
                    if !me.email.is_empty() {
                        a.email = me.email.clone();
                    }
                    if profile.checked_in_today {
                        a.last_checkin_date = Some(today.clone());
                    } else if !profile.last_checkin_date.is_empty() {
                        a.last_checkin_date = Some(profile.last_checkin_date.clone());
                    }
                    a.cached_user = Some(me.clone());
                    a.cached_profile = Some(profile.clone());
                    a.cached_activities = activities.clone();
                    a.cached_history = history.clone();
                    a.last_synced_at = Some(synced_at);
                    a.token_invalid = false;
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
        let account = self
            .store
            .get_account(account_id)
            .await
            .ok_or_else(|| "账号不存在".to_string())?;

        let today = beijing_today();
        if respect_local_flag && account.last_checkin_date.as_deref() == Some(today.as_str()) {
            return Ok(TaskActionResult {
                ok: true,
                message: "今日已签到".into(),
                detail: None,
            });
        }

        let settings = self.store.read_state().await.settings;
        let profile = self
            .api
            .get_welfare_profile(&self.store, account_id)
            .await
            .map_err(|e| {
                let err_str = e.to_string();
                err_str
            })?;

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
            let _ = self
                .store
                .update_state(|state| {
                    if let Some(a) = state.accounts.iter_mut().find(|a| a.id == account_id) {
                        a.last_checkin_date = Some(today.clone());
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

        match self.api.checkin(&self.store, account_id).await {
            Ok(val) => {
                let reward_hint = extract_checkin_reward(&val);
                let _ = self
                    .store
                    .update_state(|state| {
                        if let Some(a) = state.accounts.iter_mut().find(|a| a.id == account_id) {
                            a.last_checkin_date = Some(today.clone());
                            a.last_checkin_summary = Some(reward_hint.clone());
                        }
                    })
                    .await;

                // Refresh profile to get updated balance & streak.
                if let Ok(updated_profile) = self.api.get_welfare_profile(&self.store, account_id).await {
                    let _ = self
                        .store
                        .update_state(|state| {
                            if let Some(a) = state.accounts.iter_mut().find(|a| a.id == account_id) {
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
                self.store
                    .add_log("error", "checkin", Some(&account.username), &msg)
                    .await;
                if matches!(err, crate::api::ApiError::AuthExpired(_)) {
                    notify_if_enabled(
                        app,
                        settings.desktop_notifications,
                        "Sidrune 登录态已失效",
                        &format!("账号 {} 需重新登录以恢复自动签到", account.username),
                    );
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

fn extract_checkin_reward(val: &Value) -> String {
    if let Some(amount) = val.get("amount").and_then(|v| v.as_f64()) {
        if let Some(bonus) = val.get("bonus").and_then(|v| v.as_f64()).filter(|b| *b > 0.0) {
            return format!("获得 ${amount:.2}（含连签礼包 +${bonus:.2}）");
        }
        return format!("获得福利余额 ${amount:.2}");
    }
    if let Some(reward) = val.get("reward").and_then(|v| v.as_f64()) {
        return format!("获得福利余额 ${reward:.2}");
    }
    if let Some(msg) = val.get("message").and_then(|v| v.as_str()) {
        if !msg.is_empty() {
            return msg.to_string();
        }
    }
    "已完成今日签到".to_string()
}

pub fn compute_next_hour_string() -> String {
    let now = beijing_now();
    let next = (now + Duration::hours(1))
        .with_minute(0)
        .and_then(|t| t.with_second(0))
        .and_then(|t| t.with_nanosecond(0))
        .unwrap_or(now + Duration::hours(1));
    next.format("%H:%M").to_string()
}
