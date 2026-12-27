use crate::models::{
    ApiResponse, ClaimResult, LotteryActivityItem, LotteryHistoryItem, LotteryRoundDetail,
    RedeemResult, RefreshTokenData, UserMe, WelfareProfile, WelfareRecordsPage,
};
use crate::storage::StateStore;
use chrono::Utc;
use reqwest::{Client, Method, StatusCode};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tokio::sync::Mutex;

const BASE_URL: &str = "https://sidrune.ai/api/v1";
const TIMEZONE: &str = "Asia/Shanghai";
/// Proactively refresh when access_token expires within 10 minutes.
const REFRESH_BUFFER_MS: i64 = 10 * 60 * 1000;

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("网络请求失败: {0}")]
    Network(#[from] reqwest::Error),
    #[error("认证失效，请重新登录: {0}")]
    AuthExpired(String),
    #[error("接口返回错误 ({code}): {message}")]
    Business { code: i64, message: String },
    #[error("响应解析失败: {0}")]
    Decode(String),
    #[error("账号不存在")]
    AccountNotFound,
}

pub struct SidruneClient {
    http: Client,
    /// Per-account mutex to guarantee refresh_token rotation never races.
    refresh_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl SidruneClient {
    pub fn new() -> Result<Self, String> {
        let http = Client::builder()
            .timeout(Duration::from_secs(25))
            .user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
            .build()
            .map_err(|e| format!("Failed to build HTTP client: {e}"))?;

        Ok(Self {
            http,
            refresh_locks: Mutex::new(HashMap::new()),
        })
    }

    async fn account_lock(&self, account_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.refresh_locks.lock().await;
        map.entry(account_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// Directly exchanges a refresh_token for a new token pair (no account required).
    pub async fn exchange_refresh_token(&self, refresh_token: &str) -> Result<RefreshTokenData, ApiError> {
        let url = format!("{BASE_URL}/auth/refresh");
        let resp = self
            .http
            .post(&url)
            .header("Content-Type", "application/json")
            .header("Accept-Language", "zh")
            .json(&json!({ "refresh_token": refresh_token }))
            .send()
            .await?;

        let status = resp.status();
        let text = resp.text().await?;
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(ApiError::AuthExpired(extract_err_msg(&text, status)));
        }

        let parsed: ApiResponse<RefreshTokenData> = serde_json::from_str(&text)
            .map_err(|e| ApiError::Decode(format!("刷新凭证响应解析失败: {e}")))?;

        if parsed.code != 0 {
            if parsed.code == 401 || parsed.message.to_lowercase().contains("token") || parsed.message.to_lowercase().contains("expired") {
                return Err(ApiError::AuthExpired(parsed.message));
            }
            return Err(ApiError::Business {
                code: parsed.code,
                message: parsed.message,
            });
        }

        parsed
            .data
            .ok_or_else(|| ApiError::Decode("Missing data in refresh response".into()))
    }

    /// Fetches `/auth/me` using a raw access_token (used during onboarding/import).
    pub async fn fetch_me_with_token(&self, access_token: &str) -> Result<UserMe, ApiError> {
        let url = format!("{BASE_URL}/auth/me?timezone={TIMEZONE}");
        let resp = self
            .http
            .get(&url)
            .header("Authorization", format!("Bearer {access_token}"))
            .header("Accept-Language", "zh")
            .send()
            .await?;
        parse_api_response(resp).await
    }

    /// Ensures the account has a fresh access_token (refreshing & persisting under lock if needed).
    pub async fn ensure_fresh_token(
        &self,
        store: &StateStore,
        account_id: &str,
        force_refresh: bool,
    ) -> Result<String, ApiError> {
        let lock = self.account_lock(account_id).await;
        let _guard = lock.lock().await;

        let account = store
            .get_account(account_id)
            .await
            .ok_or(ApiError::AccountNotFound)?;

        let now_ms = Utc::now().timestamp_millis();
        let needs_refresh = force_refresh
            || account.access_token.trim().is_empty()
            || account.token_expires_at <= now_ms + REFRESH_BUFFER_MS;

        if !needs_refresh {
            return Ok(account.access_token);
        }

        let attempted_access = account.access_token.clone();
        let attempted_refresh = account.refresh_token.clone();

        if attempted_refresh.trim().is_empty() {
            let marked_username = store
                .update_state(|s| {
                    if let Some(a) = s.accounts.iter_mut().find(|a| a.id == account_id) {
                        if a.refresh_token == attempted_refresh
                            && a.access_token == attempted_access
                            && !a.token_invalid
                        {
                            a.token_invalid = true;
                            return Some(a.username.clone());
                        }
                    }
                    None
                })
                .await
                .ok()
                .flatten();
            if let Some(username) = marked_username {
                store
                    .add_log(
                        "error",
                        "auth",
                        Some(&username),
                        "登录状态已过期，请重新登录",
                    )
                    .await;
            }
            return Err(ApiError::AuthExpired("缺少 refresh_token".into()));
        }

        match self.exchange_refresh_token(&attempted_refresh).await {
            Ok(refreshed) => {
                let new_expires_at = Utc::now().timestamp_millis() + refreshed.expires_in * 1000;
                let fallback_access = refreshed.access_token.clone();
                let effective_access = store
                    .update_state(|s| {
                        if let Some(a) = s.accounts.iter_mut().find(|a| a.id == account_id) {
                            // Only apply refresh if credentials weren't concurrently replaced by a fresh login.
                            if a.refresh_token == attempted_refresh
                                && a.access_token == attempted_access
                            {
                                a.access_token = refreshed.access_token;
                                if !refreshed.refresh_token.trim().is_empty() {
                                    a.refresh_token = refreshed.refresh_token;
                                }
                                a.token_expires_at = new_expires_at;
                                a.token_invalid = false;
                            }
                            return a.access_token.clone();
                        }
                        fallback_access.clone()
                    })
                    .await
                    .unwrap_or(fallback_access);
                // Keep routine silent renewal quiet in user logs unless it fails.
                Ok(effective_access)
            }
            Err(err) => {
                if matches!(err, ApiError::AuthExpired(_)) {
                    let marked_invalid = store
                        .update_state(|s| {
                            if let Some(a) = s.accounts.iter_mut().find(|a| a.id == account_id) {
                                if a.refresh_token == attempted_refresh
                                    && a.access_token == attempted_access
                                {
                                    a.token_invalid = true;
                                    return true;
                                }
                            }
                            false
                        })
                        .await
                        .unwrap_or(false);
                    if marked_invalid {
                        store
                            .add_log(
                                "error",
                                "auth",
                                Some(&account.username),
                                "登录状态已过期，请重新登录",
                            )
                            .await;
                    }
                }
                Err(err)
            }
        }
    }

    async fn authed_request<T: DeserializeOwned>(
        &self,
        store: &StateStore,
        account_id: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<T, ApiError> {
        let mut access_token = self.ensure_fresh_token(store, account_id, false).await?;

        for attempt in 0..2 {
            let url = if path.contains('?') {
                format!("{BASE_URL}{path}&timezone={TIMEZONE}")
            } else {
                format!("{BASE_URL}{path}?timezone={TIMEZONE}")
            };

            let mut req = self
                .http
                .request(method.clone(), &url)
                .header("Authorization", format!("Bearer {access_token}"))
                .header("Accept-Language", "zh")
                .header("Referer", "https://sidrune.ai/welfare");

            if let Some(ref b) = body {
                req = req.json(b);
            }

            let resp = req.send().await?;
            if resp.status() == StatusCode::UNAUTHORIZED && attempt == 0 {
                access_token = self.ensure_fresh_token(store, account_id, true).await?;
                continue;
            }
            let parsed = parse_api_response(resp).await;
            if matches!(parsed, Err(ApiError::AuthExpired(_))) {
                let failed_access = access_token;
                let marked_username = store
                    .update_state(|s| {
                        if let Some(a) = s.accounts.iter_mut().find(|a| a.id == account_id) {
                            if a.access_token == failed_access && !a.token_invalid {
                                a.token_invalid = true;
                                return Some(a.username.clone());
                            }
                        }
                        None
                    })
                    .await
                    .ok()
                    .flatten();
                if let Some(username) = marked_username {
                    store
                        .add_log(
                            "error",
                            "auth",
                            Some(&username),
                            "登录状态已过期，请重新登录",
                        )
                        .await;
                }
            }
            return parsed;
        }

        Err(ApiError::AuthExpired("Token 刷新后仍返回 401".into()))
    }

    pub async fn get_me(&self, store: &StateStore, account_id: &str) -> Result<UserMe, ApiError> {
        self.authed_request(store, account_id, Method::GET, "/auth/me", None)
            .await
    }

    pub async fn get_welfare_profile(
        &self,
        store: &StateStore,
        account_id: &str,
    ) -> Result<WelfareProfile, ApiError> {
        self.authed_request(store, account_id, Method::GET, "/welfare/profile", None)
            .await
    }

    pub async fn checkin(&self, store: &StateStore, account_id: &str) -> Result<Value, ApiError> {
        self.authed_request(store, account_id, Method::POST, "/welfare/checkin", None)
            .await
    }

    pub async fn list_welfare_records(
        &self,
        store: &StateStore,
        account_id: &str,
        page: i64,
        page_size: i64,
        types: &str,
        start_date: Option<&str>,
        end_date: Option<&str>,
    ) -> Result<WelfareRecordsPage, ApiError> {
        let mut path = format!("/welfare/records?page={page}&page_size={page_size}");
        if !types.is_empty() {
            path.push_str(&format!("&type={types}"));
        }
        if let Some(sd) = start_date {
            path.push_str(&format!("&start_date={sd}"));
        }
        if let Some(ed) = end_date {
            path.push_str(&format!("&end_date={ed}"));
        }
        self.authed_request(store, account_id, Method::GET, &path, None)
            .await
    }

    pub async fn list_lottery_activities(
        &self,
        store: &StateStore,
        account_id: &str,
    ) -> Result<Vec<LotteryActivityItem>, ApiError> {
        let res: Result<Vec<LotteryActivityItem>, ApiError> = self
            .authed_request(store, account_id, Method::GET, "/lottery/activities", None)
            .await;
        match res {
            Ok(v) => Ok(v),
            Err(ApiError::Business { code, .. }) if code == 404 || code == 422 => Ok(vec![]),
            Err(e) => Err(e),
        }
    }

    pub async fn list_lottery_history(
        &self,
        store: &StateStore,
        account_id: &str,
    ) -> Result<Vec<LotteryHistoryItem>, ApiError> {
        let res: Result<Vec<LotteryHistoryItem>, ApiError> = self
            .authed_request(store, account_id, Method::GET, "/lottery/history", None)
            .await;
        match res {
            Ok(v) => Ok(v),
            Err(ApiError::Business { code, .. }) if code == 404 || code == 422 => Ok(vec![]),
            Err(e) => Err(e),
        }
    }

    pub async fn get_lottery_round(
        &self,
        store: &StateStore,
        account_id: &str,
        round_id: i64,
    ) -> Result<LotteryRoundDetail, ApiError> {
        let path = format!("/lottery/rounds/{round_id}");
        self.authed_request(store, account_id, Method::GET, &path, None)
            .await
    }

    pub async fn register_lottery_round(
        &self,
        store: &StateStore,
        account_id: &str,
        round_id: i64,
    ) -> Result<Value, ApiError> {
        let path = format!("/lottery/rounds/{round_id}/register");
        self.authed_request(store, account_id, Method::POST, &path, None)
            .await
    }

    pub async fn claim_lottery_round(
        &self,
        store: &StateStore,
        account_id: &str,
        round_id: i64,
    ) -> Result<ClaimResult, ApiError> {
        let path = format!("/lottery/rounds/{round_id}/claim");
        self.authed_request(store, account_id, Method::POST, &path, None)
            .await
    }

    pub async fn redeem_code(
        &self,
        store: &StateStore,
        account_id: &str,
        code: &str,
    ) -> Result<RedeemResult, ApiError> {
        self.authed_request(
            store,
            account_id,
            Method::POST,
            "/redeem",
            Some(json!({ "code": code.trim() })),
        )
        .await
    }
}

async fn parse_api_response<T: DeserializeOwned>(resp: reqwest::Response) -> Result<T, ApiError> {
    let status = resp.status();
    let text = resp.text().await?;

    if status == StatusCode::UNAUTHORIZED {
        return Err(ApiError::AuthExpired(extract_err_msg(&text, status)));
    }
    if !status.is_success() {
        return Err(ApiError::Business {
            code: status.as_u16() as i64,
            message: extract_err_msg(&text, status),
        });
    }

    let parsed: ApiResponse<Value> = serde_json::from_str(&text)
        .map_err(|e| ApiError::Decode(format!("{e}: {text}")))?;

    if parsed.code != 0 {
        return Err(ApiError::Business {
            code: parsed.code,
            message: parsed.message,
        });
    }

    let data_val = parsed.data.unwrap_or(Value::Null);
    serde_json::from_value(data_val)
        .map_err(|e| ApiError::Decode(format!("数据字段解析失败: {e}")))
}

fn extract_err_msg(text: &str, status: StatusCode) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        if let Some(m) = v.get("message").and_then(|x| x.as_str()) {
            if !m.is_empty() {
                return m.to_string();
            }
        }
    }
    if text.trim().is_empty() {
        format!("HTTP {}", status.as_u16())
    } else {
        text.chars().take(200).collect()
    }
}
