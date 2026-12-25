export interface UserMe {
  id: number;
  email: string;
  username: string;
  balance: number;
  total_recharged: number;
  status: string;
}

export interface WelfareProfile {
  enabled: boolean;
  eligible: boolean;
  balance: number;
  lottery_chances: number;
  current_streak: number;
  cycle_days: number;
  checked_in_today: boolean;
  last_checkin_date: string;
  total_earned: number;
  exchange_unlocked: boolean;
  rules_text: string;
}

export interface PrizeTier {
  amount: number;
  count: number;
  label: string;
}

export interface LotteryActivity {
  id: number;
  title: string;
  prize_type: string;
  prize_tiers: PrizeTier[];
  min_recharge: number;
  status: string;
}

export interface LotteryRound {
  id: number;
  activity_id: number;
  round_no: number;
  draw_at: string;
  register_start: string;
  register_deadline: string;
  prize_codes_total: number;
  status: string;
}

export interface LotteryActivityItem {
  activity: LotteryActivity;
  round: LotteryRound | null;
  round_status: string;
  registered: boolean;
  register_count: number;
  min_recharge: number;
  total_paid: number;
  eligible: boolean;
  my_winner_status: string;
  my_code: string;
}

export interface LotteryHistoryItem {
  id: number;
  title: string;
  prize_type: string;
  prize_tiers: PrizeTier[];
  draw_at: string;
  pool: number;
  participated: boolean;
  winner_amount: number;
  my_winner_status: string;
  my_code: string;
  round_id: number;
  has_active_round: boolean;
}

export interface DailyCheckinRecord {
  date: string;
  reward_amount: number;
  milestone_bonus: number;
  streak_day: number | null;
}

export interface AccountView {
  id: string;
  user_id: number;
  username: string;
  email: string;
  enabled: boolean;
  token_expires_at: number;
  token_invalid: boolean;
  last_checkin_date: string | null;
  checked_in_today_local: boolean;
  last_synced_at: string | null;
  last_checkin_summary: string | null;
  cached_user: UserMe | null;
  cached_profile: WelfareProfile | null;
  cached_activities: LotteryActivityItem[];
  cached_history: LotteryHistoryItem[];
  cached_checkin_records: Record<string, DailyCheckinRecord>;
  synced_checkin_months: string[];
}

export type ProxyMode = "auto" | "off" | "custom";

export interface AppSettings {
  auto_checkin: boolean;
  checkin_check_interval_minutes: number;
  auto_lottery_register: boolean;
  auto_lottery_claim: boolean;
  auto_lottery_redeem: boolean;
  lottery_check_interval_minutes: number;
  silent_start: boolean;
  close_to_tray: boolean;
  desktop_notifications: boolean;
  onboarding_dismissed: boolean;
  github_proxy_mode: ProxyMode;
  github_custom_proxy: string;
  just_updated_from: string | null;
}

export interface ResolvedProxyInfo {
  mode: ProxyMode | string;
  effective_url: string | null;
  system_proxy_url: string | null;
  subtitle: string;
  is_direct: boolean;
  valid: boolean;
}

export interface ProxyTestResult {
  ok: boolean;
  latency_ms: number | null;
  proxy_used: string | null;
  message: string;
}

export interface UpdateProgressState {
  status:
    | "idle"
    | "checking"
    | "up_to_date"
    | "available"
    | "downloading"
    | "verifying"
    | "installing"
    | "error"
    | string;
  current_version: string;
  target_version: string | null;
  notes: string | null;
  pub_date: string | null;
  downloaded_bytes: number;
  total_bytes: number | null;
  percent: number | null;
  speed_bps: number;
  error: string | null;
  proxy_used: string | null;
}

export interface LogEntry {
  id: string;
  timestamp: string;
  level: "info" | "success" | "warn" | "error" | string;
  category: "auth" | "checkin" | "lottery" | "scheduler" | "system" | string;
  account: string | null;
  message: string;
}

export interface AppStateDto {
  accounts: AccountView[];
  settings: AppSettings;
  logs: LogEntry[];
  beijing_today: string;
  next_hourly_check_at: string;
  autostart_enabled: boolean;
  app_version: string;
  resolved_proxy: ResolvedProxyInfo;
  just_updated_banner: string | null;
}

export interface TaskActionResult {
  ok: boolean;
  message: string;
  detail?: unknown;
}
