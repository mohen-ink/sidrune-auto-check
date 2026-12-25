use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Generic wrapper returned by Sidrune AI REST API.
#[derive(Debug, Clone, Deserialize)]
pub struct ApiResponse<T> {
    pub code: i64,
    #[serde(default)]
    pub message: String,
    pub data: Option<T>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RefreshTokenData {
    pub access_token: String,
    pub refresh_token: String,
    #[serde(default = "default_expires_in")]
    pub expires_in: i64,
    #[serde(default)]
    pub token_type: String,
}

fn default_expires_in() -> i64 {
    86400
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct UserMe {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub balance: f64,
    #[serde(default)]
    pub total_recharged: f64,
    #[serde(default)]
    pub status: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct WelfareProfile {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub eligible: bool,
    #[serde(default)]
    pub balance: f64,
    #[serde(default)]
    pub lottery_chances: i64,
    #[serde(default)]
    pub current_streak: i64,
    #[serde(default)]
    pub cycle_days: i64,
    #[serde(default)]
    pub checked_in_today: bool,
    #[serde(default)]
    pub last_checkin_date: String,
    #[serde(default)]
    pub total_earned: f64,
    #[serde(default)]
    pub exchange_unlocked: bool,
    #[serde(default)]
    pub rules_text: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct PrizeTier {
    #[serde(default)]
    pub amount: f64,
    #[serde(default)]
    pub count: i64,
    #[serde(default)]
    pub label: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct LotteryActivity {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub prize_type: String,
    #[serde(default)]
    pub prize_tiers: Vec<PrizeTier>,
    #[serde(default)]
    pub min_recharge: f64,
    #[serde(default)]
    pub status: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct LotteryRound {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub activity_id: i64,
    #[serde(default)]
    pub round_no: i64,
    #[serde(default)]
    pub draw_at: String,
    #[serde(default)]
    pub register_start: String,
    #[serde(default)]
    pub register_deadline: String,
    #[serde(default)]
    pub prize_codes_total: i64,
    #[serde(default)]
    pub status: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct LotteryActivityItem {
    #[serde(default)]
    pub activity: LotteryActivity,
    pub round: Option<LotteryRound>,
    #[serde(default)]
    pub round_status: String,
    #[serde(default)]
    pub registered: bool,
    #[serde(default)]
    pub register_count: i64,
    #[serde(default)]
    pub min_recharge: f64,
    #[serde(default)]
    pub total_paid: f64,
    #[serde(default)]
    pub eligible: bool,
    #[serde(default)]
    pub my_winner_status: String,
    #[serde(default)]
    pub my_code: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct LotteryHistoryItem {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub prize_type: String,
    #[serde(default)]
    pub prize_tiers: Vec<PrizeTier>,
    #[serde(default)]
    pub draw_at: String,
    #[serde(default)]
    pub pool: f64,
    #[serde(default)]
    pub participated: bool,
    #[serde(default)]
    pub winner_amount: f64,
    #[serde(default)]
    pub my_winner_status: String,
    #[serde(default)]
    pub my_code: String,
    #[serde(default)]
    pub round_id: i64,
    #[serde(default)]
    pub has_active_round: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct LotteryRoundDetail {
    #[serde(default)]
    pub my_winner_status: String,
    #[serde(default)]
    pub my_code: String,
    #[serde(default)]
    pub register_count: i64,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct ClaimResult {
    #[serde(default)]
    pub code: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct RedeemResult {
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub value: f64,
    pub new_balance: Option<f64>,
    pub group_name: Option<String>,
    pub validity_days: Option<i64>,
    #[serde(default)]
    pub message: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct WelfareRecordItem {
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub amount: f64,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub meta: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct WelfareRecordsPagination {
    #[serde(default, alias = "Pages", alias = "pages")]
    pub pages: i64,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct WelfareRecordsPage {
    #[serde(default)]
    pub items: Vec<WelfareRecordItem>,
    #[serde(default)]
    pub pagination: Option<WelfareRecordsPagination>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct DailyCheckinRecord {
    pub date: String,
    #[serde(default)]
    pub reward_amount: f64,
    #[serde(default)]
    pub milestone_bonus: f64,
    #[serde(default)]
    pub streak_day: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub user_id: i64,
    pub username: String,
    pub email: String,
    pub access_token: String,
    pub refresh_token: String,
    pub token_expires_at: i64,
    pub enabled: bool,
    #[serde(default)]
    pub last_checkin_date: Option<String>,
    #[serde(default)]
    pub last_synced_at: Option<String>,
    #[serde(default)]
    pub token_invalid: bool,
    #[serde(default)]
    pub cached_user: Option<UserMe>,
    #[serde(default)]
    pub cached_profile: Option<WelfareProfile>,
    #[serde(default)]
    pub cached_activities: Vec<LotteryActivityItem>,
    #[serde(default)]
    pub cached_history: Vec<LotteryHistoryItem>,
    #[serde(default)]
    pub cached_checkin_records: BTreeMap<String, DailyCheckinRecord>,
    #[serde(default)]
    pub synced_checkin_months: Vec<String>,
    #[serde(default)]
    pub last_checkin_summary: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountView {
    pub id: String,
    pub user_id: i64,
    pub username: String,
    pub email: String,
    pub enabled: bool,
    pub token_expires_at: i64,
    pub token_invalid: bool,
    pub last_checkin_date: Option<String>,
    pub checked_in_today_local: bool,
    pub last_synced_at: Option<String>,
    pub last_checkin_summary: Option<String>,
    pub cached_user: Option<UserMe>,
    pub cached_profile: Option<WelfareProfile>,
    pub cached_activities: Vec<LotteryActivityItem>,
    pub cached_history: Vec<LotteryHistoryItem>,
    pub cached_checkin_records: BTreeMap<String, DailyCheckinRecord>,
    pub synced_checkin_months: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default = "default_true")]
    pub auto_checkin: bool,
    #[serde(default = "default_checkin_interval")]
    pub checkin_check_interval_minutes: u32,
    #[serde(default = "default_true")]
    pub auto_lottery_register: bool,
    #[serde(default = "default_true")]
    pub auto_lottery_claim: bool,
    #[serde(default = "default_true")]
    pub auto_lottery_redeem: bool,
    #[serde(default = "default_lottery_interval")]
    pub lottery_check_interval_minutes: u32,
    #[serde(default)]
    pub silent_start: bool,
    #[serde(default = "default_true")]
    pub close_to_tray: bool,
    #[serde(default = "default_true")]
    pub desktop_notifications: bool,
    #[serde(default)]
    pub onboarding_dismissed: bool,
    /// GitHub auto-update proxy mode: "auto" | "off" | "custom" (ONLY used for GitHub auto-update).
    #[serde(default = "default_proxy_mode")]
    pub github_proxy_mode: String,
    /// Custom proxy URL for GitHub auto-update (http://, https://, socks5://).
    #[serde(default)]
    pub github_custom_proxy: String,
    /// Stored right before an auto-update relaunch so the new version shows a confirmation toast.
    #[serde(default)]
    pub just_updated_from: Option<String>,
}

fn default_true() -> bool {
    true
}

fn default_lottery_interval() -> u32 {
    60
}

fn default_checkin_interval() -> u32 {
    60
}

fn default_proxy_mode() -> String {
    "auto".to_string()
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            auto_checkin: true,
            checkin_check_interval_minutes: 60,
            auto_lottery_register: true,
            auto_lottery_claim: true,
            auto_lottery_redeem: true,
            lottery_check_interval_minutes: 60,
            silent_start: false,
            close_to_tray: true,
            desktop_notifications: true,
            onboarding_dismissed: false,
            github_proxy_mode: default_proxy_mode(),
            github_custom_proxy: String::new(),
            just_updated_from: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntry {
    pub id: String,
    pub timestamp: String,
    pub level: String,
    pub category: String,
    pub account: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PersistedState {
    #[serde(default)]
    pub accounts: Vec<Account>,
    #[serde(default)]
    pub settings: AppSettings,
    #[serde(default)]
    pub logs: Vec<LogEntry>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResolvedProxyInfo {
    pub mode: String,
    pub effective_url: Option<String>,
    pub system_proxy_url: Option<String>,
    pub subtitle: String,
    pub is_direct: bool,
    pub valid: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProxyTestResult {
    pub ok: bool,
    pub latency_ms: Option<u64>,
    pub proxy_used: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateProgressState {
    pub status: String, // "idle" | "checking" | "up_to_date" | "available" | "downloading" | "verifying" | "installing" | "error"
    pub current_version: String,
    pub target_version: Option<String>,
    pub notes: Option<String>,
    pub pub_date: Option<String>,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub percent: Option<f64>,
    pub speed_bps: u64,
    pub error: Option<String>,
    pub proxy_used: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AppStateDto {
    pub accounts: Vec<AccountView>,
    pub settings: AppSettings,
    pub logs: Vec<LogEntry>,
    pub beijing_today: String,
    pub next_hourly_check_at: String,
    pub autostart_enabled: bool,
    pub app_version: String,
    pub resolved_proxy: ResolvedProxyInfo,
    pub just_updated_banner: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskActionResult {
    pub ok: bool,
    pub message: String,
    pub detail: Option<Value>,
}
