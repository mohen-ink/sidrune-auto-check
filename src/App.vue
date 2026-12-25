<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  Check,
  ChevronLeft,
  ChevronRight,
  Copy,
  Download,
  Minus,
  Plus,
  RefreshCw,
  Trash2,
  X,
} from "lucide-vue-next";
import ToggleSwitch from "./components/ToggleSwitch.vue";
import logoUrl from "./assets/logo.png";
import type {
  AccountView,
  AppSettings,
  AppStateDto,
  DailyCheckinRecord,
  LotteryActivityItem,
  LotteryHistoryItem,
  ProxyMode,
  ProxyTestResult,
  ResolvedProxyInfo,
  TaskActionResult,
  UpdateProgressState,
} from "./types";

type TabId = "overview" | "checkin" | "lottery" | "logs" | "settings";

const appWindow = getCurrentWindow();

const activeTab = ref<TabId>("overview");
const state = ref<AppStateDto | null>(null);
const selectedAccountId = ref<string>("");
const busyAction = ref<string | null>(null);

// Update & Proxy state
const updateState = ref<UpdateProgressState | null>(null);
const updateBannerDismissed = ref(false);
const resolvedProxy = ref<ResolvedProxyInfo | null>(null);
const customProxyDraft = ref("");
const proxyTesting = ref(false);
const proxyTestResult = ref<ProxyTestResult | null>(null);
let proxyTestSeq = 0;

// Manual credential fallback
const showImportBox = ref(false);
const importTokenInput = ref("");

// Log filter & copy state
const logFilter = ref<string>("all");
const copiedCode = ref<string | null>(null);

// Check-in calendar state (Beijing YYYY-MM)
const initNow = new Date();
const calendarYear = ref<number>(initNow.getFullYear());
const calendarMonth = ref<number>(initNow.getMonth() + 1);
const calendarLoading = ref<boolean>(false);
const selectedCalendarDate = ref<string | null>(null);
let calendarInitialized = false;

// Bottom-centered floating toast
const toast = ref<{ type: "success" | "error" | "info"; text: string } | null>(null);
let toastTimer: number | null = null;

function showToast(text: string, type: "success" | "error" | "info" = "info") {
  toast.value = { type, text };
  if (toastTimer) window.clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => {
    toast.value = null;
  }, 2800);
}

async function fetchState() {
  try {
    const res = await invoke<AppStateDto>("get_app_state");
    state.value = res;
    resolvedProxy.value = res.resolved_proxy;
    if (!customProxyDraft.value && res.settings.github_custom_proxy) {
      customProxyDraft.value = res.settings.github_custom_proxy;
    }
    if (res.accounts.length > 0) {
      const exists = res.accounts.some((a) => a.id === selectedAccountId.value);
      if (!exists) selectedAccountId.value = res.accounts[0].id;
    } else {
      selectedAccountId.value = "";
    }
    if (!calendarInitialized && res.beijing_today) {
      calendarInitialized = true;
      const [y, m] = res.beijing_today.split("-").map(Number);
      if (y && m) {
        calendarYear.value = y;
        calendarMonth.value = m;
      }
      selectedCalendarDate.value = res.beijing_today;
    }
    if (res.just_updated_banner) {
      showToast(res.just_updated_banner, "success");
      await invoke("consume_just_updated_banner");
    }
  } catch (e) {
    showToast(`加载失败：${String(e)}`, "error");
  }
}

async function refreshProxyStatus() {
  try {
    resolvedProxy.value = await invoke<ResolvedProxyInfo>("resolve_proxy_status");
  } catch {
    // ignore
  }
}

watch(activeTab, (tab) => {
  if (tab === "settings") {
    refreshProxyStatus();
    if (state.value) {
      customProxyDraft.value = state.value.settings.github_custom_proxy;
    }
  } else if (tab === "checkin") {
    loadCheckinMonth(false);
  }
});

watch(selectedAccountId, () => {
  if (activeTab.value === "checkin") {
    loadCheckinMonth(false);
  }
});

const currentAccount = computed<AccountView | null>(() => {
  if (!state.value || state.value.accounts.length === 0) return null;
  return (
    state.value.accounts.find((a) => a.id === selectedAccountId.value) ??
    state.value.accounts[0]
  );
});

const calendarMonthKey = computed(
  () => `${calendarYear.value}-${String(calendarMonth.value).padStart(2, "0")}`
);

const isCurrentBeijingMonth = computed(() => {
  const today = state.value?.beijing_today;
  if (!today) return true;
  return today.slice(0, 7) === calendarMonthKey.value;
});

interface CalendarCell {
  date: string | null;
  day: number | null;
  isToday: boolean;
  isFuture: boolean;
  record: DailyCheckinRecord | null;
}

const calendarCells = computed<CalendarCell[]>(() => {
  const y = calendarYear.value;
  const m = calendarMonth.value;
  const firstDay = new Date(y, m - 1, 1);
  // Monday-first offset: Mon=0 .. Sun=6
  const startOffset = (firstDay.getDay() + 6) % 7;
  const daysInMonth = new Date(y, m, 0).getDate();
  const records = currentAccount.value?.cached_checkin_records ?? {};
  const today = state.value?.beijing_today ?? "";

  const cells: CalendarCell[] = [];
  for (let i = 0; i < startOffset; i++) {
    cells.push({ date: null, day: null, isToday: false, isFuture: false, record: null });
  }
  for (let d = 1; d <= daysInMonth; d++) {
    const dateStr = `${y}-${String(m).padStart(2, "0")}-${String(d).padStart(2, "0")}`;
    cells.push({
      date: dateStr,
      day: d,
      isToday: dateStr === today,
      isFuture: today !== "" && dateStr > today,
      record: records[dateStr] ?? null,
    });
  }
  return cells;
});

const calendarMonthStats = computed(() => {
  const records = currentAccount.value?.cached_checkin_records ?? {};
  const prefix = calendarMonthKey.value;
  let days = 0;
  let total = 0;
  for (const [date, rec] of Object.entries(records)) {
    if (date.startsWith(prefix)) {
      days++;
      total += rec.reward_amount + rec.milestone_bonus;
    }
  }
  return { days, total };
});

const selectedCalendarRecord = computed<DailyCheckinRecord | null>(() => {
  const records = currentAccount.value?.cached_checkin_records ?? {};
  const prefix = calendarMonthKey.value;
  if (selectedCalendarDate.value && selectedCalendarDate.value.startsWith(prefix)) {
    const found = records[selectedCalendarDate.value];
    if (found) return found;
  }
  const monthDates = Object.keys(records)
    .filter((d) => d.startsWith(prefix))
    .sort();
  if (monthDates.length === 0) return null;
  return records[monthDates[monthDates.length - 1]] ?? null;
});

async function loadCheckinMonth(force = false) {
  const acc = currentAccount.value;
  if (!acc || acc.token_invalid) return;
  if (!force) {
    const today = state.value?.beijing_today ?? "";
    const monthKey = calendarMonthKey.value;
    const synced = acc.synced_checkin_months.includes(monthKey);
    const isPast = today !== "" && monthKey < today.slice(0, 7);
    const todayOk = !acc.checked_in_today_local || Boolean(acc.cached_checkin_records[today]);
    if (synced && (isPast || todayOk)) return;
  }
  calendarLoading.value = true;
  try {
    const res = await invoke<TaskActionResult>("sync_checkin_month", {
      accountId: acc.id,
      year: calendarYear.value,
      month: calendarMonth.value,
      force,
    });
    await fetchState();
    if (force) showToast(res.message, "success");
  } catch (e) {
    if (force) showToast(String(e), "error");
  } finally {
    calendarLoading.value = false;
  }
}

function shiftCalendarMonth(delta: number) {
  let y = calendarYear.value;
  let m = calendarMonth.value + delta;
  if (m < 1) {
    y -= 1;
    m = 12;
  } else if (m > 12) {
    y += 1;
    m = 1;
  }
  const today = state.value?.beijing_today;
  if (delta > 0 && today) {
    const targetKey = `${y}-${String(m).padStart(2, "0")}`;
    if (targetKey > today.slice(0, 7)) return;
  }
  calendarYear.value = y;
  calendarMonth.value = m;
  selectedCalendarDate.value = null;
  loadCheckinMonth(false);
}

function formatRecordDayLabel(dateStr: string): string {
  const parts = dateStr.split("-");
  if (parts.length !== 3) return dateStr;
  return `${Number(parts[1])} 月 ${Number(parts[2])} 日`;
}

const showStartupOnboarding = computed(() => {
  if (!state.value) return false;
  if (state.value.settings.onboarding_dismissed) return false;
  return !state.value.autostart_enabled || !state.value.settings.silent_start;
});

const pendingLotteryBadge = computed(() => {
  const acc = currentAccount.value;
  if (!acc) return 0;
  let count = 0;
  for (const a of acc.cached_activities) {
    if (a.round_status === "registering" && a.eligible && !a.registered) count++;
    if (a.my_winner_status === "won") count++;
  }
  for (const h of acc.cached_history) {
    if (h.my_winner_status === "won") count++;
  }
  return count;
});

const lotterySummaryText = computed(() => {
  const acc = currentAccount.value;
  if (!acc) return "—";
  let unclaimed = 0;
  let openToReg = 0;
  let registered = 0;
  for (const a of acc.cached_activities) {
    if (a.my_winner_status === "won") unclaimed++;
    if (a.round_status === "registering" && a.eligible && !a.registered) openToReg++;
    if (a.registered) registered++;
  }
  for (const h of acc.cached_history) {
    if (h.my_winner_status === "won") unclaimed++;
  }
  if (unclaimed > 0) return `${unclaimed} 个中奖待领取`;
  if (openToReg > 0) return `${openToReg} 个可报名`;
  if (registered > 0) return `已报名 ${registered} 个`;
  return acc.cached_activities.length > 0 ? "查看详情" : "暂无活动";
});

const filteredLogs = computed(() => {
  if (!state.value) return [];
  if (logFilter.value === "all") return state.value.logs;
  return state.value.logs.filter((l) => l.category === logFilter.value);
});

const streakProgress = computed(() => {
  const p = currentAccount.value?.cached_profile;
  if (!p || !p.cycle_days) return 0;
  return Math.min(100, Math.round((p.current_streak / p.cycle_days) * 100));
});

const isCheckedInToday = computed(() => {
  const acc = currentAccount.value;
  if (!acc) return false;
  return acc.checked_in_today_local || Boolean(acc.cached_profile?.checked_in_today);
});

const todayCheckinRewardText = computed(() => {
  const acc = currentAccount.value;
  const today = state.value?.beijing_today;
  if (!acc || !today) return null;
  const rec = acc.cached_checkin_records[today];
  if (!rec) return null;
  const total = rec.reward_amount + rec.milestone_bonus;
  if (total <= 0) return null;
  return `+$${total.toFixed(2)}`;
});

const hasUpdateAvailable = computed(() => updateState.value?.status === "available");

const showGlobalUpdateBanner = computed(() => {
  const s = updateState.value?.status;
  if (!s || s === "idle" || s === "up_to_date") return false;
  if (s === "available" && updateBannerDismissed.value) return false;
  return true;
});

async function runAction(key: string, fn: () => Promise<void>) {
  if (busyAction.value) return;
  busyAction.value = key;
  try {
    await fn();
  } catch (e) {
    showToast(String(e), "error");
  } finally {
    busyAction.value = null;
  }
}

async function handleMinimize() {
  await appWindow.minimize();
}

async function handleCloseWindow() {
  await appWindow.close();
}

async function handleOpenLogin() {
  await runAction("login", async () => {
    await invoke("open_login_window");
    showToast("请在打开的窗口中登录", "info");
  });
}

async function handleImportToken() {
  const token = importTokenInput.value.trim();
  if (!token) {
    showToast("请输入登录凭证", "error");
    return;
  }
  await runAction("import", async () => {
    const res = await invoke<TaskActionResult>("import_refresh_token", {
      refreshToken: token,
    });
    importTokenInput.value = "";
    showImportBox.value = false;
    await fetchState();
    showToast(res.message, "success");
  });
}

async function handleSyncStatus() {
  const acc = currentAccount.value;
  if (!acc) return;
  await runAction("sync", async () => {
    const res = await invoke<TaskActionResult>("sync_account_status", {
      accountId: acc.id,
    });
    await fetchState();
    showToast(res.message, "success");
  });
}

async function handleCheckinNow() {
  const acc = currentAccount.value;
  if (!acc) return;
  await runAction("checkin", async () => {
    const res = await invoke<TaskActionResult>("trigger_checkin", {
      accountId: acc.id,
    });
    await fetchState();
    showToast(res.message, res.ok ? "success" : "info");
  });
}

async function handleLotteryCheckNow() {
  const acc = currentAccount.value;
  if (!acc) return;
  await runAction("lottery", async () => {
    const res = await invoke<TaskActionResult>("trigger_lottery_check", {
      accountId: acc.id,
    });
    await fetchState();
    showToast(res.message, "success");
  });
}

async function handleManualRegister(item: LotteryActivityItem) {
  const acc = currentAccount.value;
  if (!acc || !item.round) return;
  await runAction(`reg-${item.round.id}`, async () => {
    const res = await invoke<TaskActionResult>("manual_register_lottery", {
      accountId: acc.id,
      roundId: item.round!.id,
    });
    await fetchState();
    showToast(res.message, "success");
  });
}

async function handleManualClaim(roundId: number) {
  const acc = currentAccount.value;
  if (!acc || !roundId) return;
  await runAction(`claim-${roundId}`, async () => {
    const res = await invoke<TaskActionResult>("manual_claim_lottery", {
      accountId: acc.id,
      roundId,
    });
    await fetchState();
    showToast(res.message, "success");
  });
}

async function handleManualRedeem(code: string) {
  const acc = currentAccount.value;
  if (!acc || !code) return;
  await runAction(`redeem-${code}`, async () => {
    const res = await invoke<TaskActionResult>("manual_redeem_code", {
      accountId: acc.id,
      code,
    });
    await fetchState();
    showToast(res.message, "success");
  });
}

async function handleSaveSettings(patch: Partial<AppSettings>, silentToast = false) {
  if (!state.value) return;
  const next: AppSettings = { ...state.value.settings, ...patch };
  try {
    const saved = await invoke<AppSettings>("update_settings", { settings: next });
    state.value.settings = saved;
    if ("github_proxy_mode" in patch || "github_custom_proxy" in patch) {
      await refreshProxyStatus();
    }
    if (!silentToast) showToast("已保存", "success");
  } catch (e) {
    showToast(`保存失败：${String(e)}`, "error");
  }
}

async function handleSelectProxyMode(mode: ProxyMode) {
  proxyTestSeq++;
  proxyTesting.value = false;
  proxyTestResult.value = null;
  await handleSaveSettings({ github_proxy_mode: mode }, true);
}

async function handleSaveCustomProxy() {
  proxyTestResult.value = null;
  await handleSaveSettings({ github_custom_proxy: customProxyDraft.value.trim() }, true);
}

async function handleTestProxy() {
  const seq = ++proxyTestSeq;
  proxyTesting.value = true;
  proxyTestResult.value = null;
  await refreshProxyStatus();
  try {
    const mode = state.value?.settings.github_proxy_mode ?? "auto";
    const customProxy =
      mode === "custom" ? customProxyDraft.value.trim() : state.value?.settings.github_custom_proxy ?? "";
    if (mode === "custom" && customProxy !== state.value?.settings.github_custom_proxy) {
      await handleSaveSettings({ github_custom_proxy: customProxy }, true);
    }
    const res = await invoke<ProxyTestResult>("test_proxy_connection", {
      mode,
      customProxy,
    });
    if (seq === proxyTestSeq) {
      proxyTestResult.value = res;
    }
  } catch (e) {
    if (seq === proxyTestSeq) {
      proxyTestResult.value = {
        ok: false,
        latency_ms: null,
        proxy_used: null,
        message: String(e),
      };
    }
  } finally {
    if (seq === proxyTestSeq) {
      proxyTesting.value = false;
    }
  }
}

async function handleCheckUpdates() {
  updateBannerDismissed.value = false;
  try {
    const res = await invoke<UpdateProgressState>("check_for_updates");
    updateState.value = res;
    if (res.status === "up_to_date") {
      showToast(`已是最新版本 (${res.current_version})`, "success");
    }
  } catch (e) {
    showToast(`检查更新失败：${String(e)}`, "error");
  }
}

async function handleInstallUpdate() {
  try {
    await invoke("install_app_update");
  } catch (e) {
    showToast(String(e), "error");
  }
}

async function handleCancelUpdate() {
  await invoke("cancel_app_update");
}

function goToProxySettings() {
  activeTab.value = "settings";
  refreshProxyStatus();
}

async function handleToggleAutostart(enabled: boolean) {
  await runAction("autostart", async () => {
    const actual = await invoke<boolean>("set_autostart", { enabled });
    if (state.value) state.value.autostart_enabled = actual;
    showToast(actual ? "已开启开机自启" : "已关闭开机自启", "success");
  });
}

async function handleEnableRecommendedStartup() {
  await runAction("recommended", async () => {
    const dto = await invoke<AppStateDto>("enable_recommended_startup");
    state.value = dto;
    showToast("已开启开机自启与静默运行", "success");
  });
}

async function handleDismissOnboarding() {
  await handleSaveSettings({ onboarding_dismissed: true }, true);
}

async function handleToggleAccount(accountId: string, enabled: boolean) {
  await invoke("toggle_account_enabled", { accountId, enabled });
  await fetchState();
}

async function handleRemoveAccount(accountId: string) {
  await invoke("remove_account", { accountId });
  await fetchState();
  showToast("账号已移除", "info");
}

async function handleClearLogs() {
  await invoke("clear_logs");
  await fetchState();
  showToast("已清空日志", "info");
}

async function copyText(code: string) {
  try {
    await navigator.clipboard.writeText(code);
    copiedCode.value = code;
    showToast("兑换码已复制", "success");
    window.setTimeout(() => {
      if (copiedCode.value === code) copiedCode.value = null;
    }, 1800);
  } catch {
    showToast("复制失败", "error");
  }
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function formatSpeed(bps: number): string {
  if (bps < 1024) return `${bps} B/s`;
  if (bps < 1024 * 1024) return `${(bps / 1024).toFixed(0)} KB/s`;
  return `${(bps / (1024 * 1024)).toFixed(2)} MB/s`;
}

function formatShortDateTime(iso: string | null | undefined): string {
  if (!iso) return "—";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function roundStatusLabel(item: LotteryActivityItem): { text: string; cls: string } {
  if (item.round_status === "drawn" || item.round_status === "closed") {
    return { text: "已开奖", cls: "bg-neutral-100 text-neutral-600" };
  }
  if (item.round_status === "registering") {
    return item.registered
      ? { text: "已报名", cls: "bg-neutral-100 text-neutral-600" }
      : { text: "可报名", cls: "bg-neutral-900 text-white" };
  }
  if (item.round_status === "drawable") {
    return { text: "待开奖", cls: "bg-neutral-100 text-neutral-600" };
  }
  return { text: "未开始", cls: "bg-neutral-100 text-neutral-500" };
}

function historyStatusBadge(item: LotteryHistoryItem): { text: string; cls: string } | null {
  if (item.my_winner_status === "won") {
    return { text: "中奖待领", cls: "bg-neutral-900 text-white" };
  }
  if (item.my_winner_status === "claimed") {
    return { text: `中奖 $${item.winner_amount}`, cls: "bg-emerald-50 text-emerald-700" };
  }
  if (item.my_winner_status === "expired") {
    return { text: "已过期", cls: "bg-neutral-100 text-neutral-400" };
  }
  if (item.participated) {
    return { text: "未中奖", cls: "bg-neutral-100 text-neutral-500" };
  }
  return null;
}

function categoryLabel(cat: string): string {
  switch (cat) {
    case "checkin":
      return "签到";
    case "lottery":
      return "抽奖";
    case "auth":
      return "账号";
    default:
      return "系统";
  }
}

let unlistenState: UnlistenFn | null = null;
let unlistenLogin: UnlistenFn | null = null;
let unlistenUpdate: UnlistenFn | null = null;

onMounted(async () => {
  await fetchState();
  try {
    updateState.value = await invoke<UpdateProgressState>("get_update_state");
  } catch {
    // ignore
  }

  unlistenState = await listen("state-updated", () => {
    fetchState();
  });

  unlistenLogin = await listen<{ ok: boolean; message: string }>(
    "login-capture-result",
    (event) => {
      fetchState();
      showToast(event.payload.message, event.payload.ok ? "success" : "error");
    }
  );

  unlistenUpdate = await listen<UpdateProgressState>("update-state-changed", (event) => {
    updateState.value = event.payload;
    if (event.payload.status === "available") {
      updateBannerDismissed.value = false;
    }
  });
});

onUnmounted(() => {
  if (unlistenState) unlistenState();
  if (unlistenLogin) unlistenLogin();
  if (unlistenUpdate) unlistenUpdate();
});
</script>

<template>
  <div
    class="relative flex h-screen w-screen flex-col overflow-hidden rounded-2xl border border-neutral-200/90 bg-[#F5F5F7] text-neutral-900"
  >
    <!-- Frameless Immersive Header -->
    <header
      data-tauri-drag-region
      class="flex h-11 shrink-0 items-center justify-between border-b border-neutral-200/70 bg-white px-3.5"
    >
      <div data-tauri-drag-region class="flex min-w-0 items-center gap-2">
        <img
          data-tauri-drag-region
          :src="logoUrl"
          alt="SidruneAutoSign"
          class="h-6 w-6 shrink-0 rounded-md border border-neutral-200/90"
        />
        <span
          data-tauri-drag-region
          class="truncate text-[13px] font-semibold tracking-tight text-neutral-900"
        >
          SidruneAutoSign
        </span>
        <button
          type="button"
          @click="activeTab = 'settings'"
          :title="hasUpdateAvailable ? '发现新版本' : '版本与更新'"
          class="inline-flex items-center gap-1 rounded-full bg-neutral-100 px-1.5 py-0.5 text-[10px] font-medium text-neutral-500 transition hover:bg-neutral-200/70 hover:text-neutral-800"
        >
          <span v-if="hasUpdateAvailable" class="h-1.5 w-1.5 rounded-full bg-emerald-500" />
          {{ state?.app_version ?? "v0.1.0" }}
        </button>
      </div>

      <div class="flex items-center gap-1">
        <select
          v-if="state && state.accounts.length > 1"
          v-model="selectedAccountId"
          class="mr-1 max-w-[96px] truncate rounded-lg border border-neutral-200 bg-neutral-50 px-1.5 py-0.5 text-[11px] font-medium text-neutral-700 focus:border-neutral-400 focus:outline-none"
        >
          <option v-for="acc in state.accounts" :key="acc.id" :value="acc.id">
            {{ acc.username || acc.email }}
          </option>
        </select>

        <button
          type="button"
          @click="handleMinimize"
          title="最小化"
          class="flex h-6.5 w-6.5 items-center justify-center rounded-lg text-neutral-400 transition hover:bg-neutral-100 hover:text-neutral-800"
        >
          <Minus class="h-3.5 w-3.5" />
        </button>
        <button
          type="button"
          @click="handleCloseWindow"
          :title="state?.settings.close_to_tray ? '隐藏到托盘' : '退出'"
          class="flex h-6.5 w-6.5 items-center justify-center rounded-lg text-neutral-400 transition hover:bg-neutral-100 hover:text-neutral-900"
        >
          <X class="h-3.5 w-3.5" />
        </button>
      </div>
    </header>

    <!-- Minimal Monochrome Tab Bar -->
    <div class="shrink-0 border-b border-neutral-200/70 bg-white px-3.5 py-2">
      <div class="grid grid-cols-5 gap-1 rounded-lg bg-neutral-100 p-0.5">
        <button
          type="button"
          @click="activeTab = 'overview'"
          :class="[
            'rounded-md py-1.5 text-xs font-medium transition',
            activeTab === 'overview'
              ? 'bg-white text-neutral-900 shadow-2xs'
              : 'text-neutral-500 hover:text-neutral-800',
          ]"
        >
          总览
        </button>

        <button
          type="button"
          @click="activeTab = 'checkin'"
          :class="[
            'rounded-md py-1.5 text-xs font-medium transition',
            activeTab === 'checkin'
              ? 'bg-white text-neutral-900 shadow-2xs'
              : 'text-neutral-500 hover:text-neutral-800',
          ]"
        >
          签到
        </button>

        <button
          type="button"
          @click="activeTab = 'lottery'"
          :class="[
            'flex items-center justify-center gap-1 rounded-md py-1.5 text-xs font-medium transition',
            activeTab === 'lottery'
              ? 'bg-white text-neutral-900 shadow-2xs'
              : 'text-neutral-500 hover:text-neutral-800',
          ]"
        >
          <span>抽奖</span>
          <span
            v-if="pendingLotteryBadge > 0"
            class="rounded-full bg-neutral-900 px-1.5 py-0.5 text-[9px] font-semibold leading-none text-white"
          >
            {{ pendingLotteryBadge }}
          </span>
        </button>

        <button
          type="button"
          @click="activeTab = 'logs'"
          :class="[
            'rounded-md py-1.5 text-xs font-medium transition',
            activeTab === 'logs'
              ? 'bg-white text-neutral-900 shadow-2xs'
              : 'text-neutral-500 hover:text-neutral-800',
          ]"
        >
          日志
        </button>

        <button
          type="button"
          @click="activeTab = 'settings'"
          :class="[
            'flex items-center justify-center gap-1 rounded-md py-1.5 text-xs font-medium transition',
            activeTab === 'settings'
              ? 'bg-white text-neutral-900 shadow-2xs'
              : 'text-neutral-500 hover:text-neutral-800',
          ]"
        >
          <span>设置</span>
          <span v-if="hasUpdateAvailable" class="h-1.5 w-1.5 rounded-full bg-emerald-500" />
        </button>
      </div>
    </div>

    <!-- Main Scrollable Viewport -->
    <main class="flex-1 overflow-y-auto px-3.5 py-3.5">
      <!-- Live Auto-Update Banner (Non-blocking, Monochrome) -->
      <div
        v-if="showGlobalUpdateBanner && updateState"
        class="mb-3 rounded-xl border border-neutral-200 bg-white p-3"
      >
        <div v-if="updateState.status === 'checking'" class="flex items-center gap-2 text-xs text-neutral-600">
          <RefreshCw class="h-3.5 w-3.5 animate-spin text-neutral-500" />
          <span>正在检查更新…</span>
        </div>

        <div v-else-if="updateState.status === 'available'" class="space-y-2">
          <div class="flex items-center justify-between gap-2">
            <div class="flex items-center gap-1.5 text-xs font-semibold text-neutral-900">
              <Download class="h-3.5 w-3.5" />
              <span>新版本 {{ updateState.target_version }}</span>
            </div>
            <div class="flex items-center gap-1.5">
              <button
                type="button"
                @click="updateBannerDismissed = true"
                class="rounded-md px-2 py-1 text-[11px] text-neutral-400 hover:bg-neutral-100 hover:text-neutral-700"
              >
                稍后
              </button>
              <button
                type="button"
                @click="handleInstallUpdate"
                class="rounded-md bg-neutral-900 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-neutral-800"
              >
                立即更新
              </button>
            </div>
          </div>
          <div
            v-if="updateState.notes"
            class="max-h-20 overflow-y-auto whitespace-pre-line rounded-lg bg-neutral-50 px-2.5 py-1.5 text-[11px] leading-relaxed text-neutral-600"
          >
            {{ updateState.notes }}
          </div>
        </div>

        <div v-else-if="updateState.status === 'downloading'" class="space-y-1.5">
          <div class="flex items-center justify-between text-xs">
            <span class="font-medium text-neutral-900">
              正在下载 {{ updateState.target_version }}
              <span v-if="updateState.percent != null" class="ml-1 font-mono text-neutral-500">
                {{ Math.round(updateState.percent) }}%
              </span>
            </span>
            <button
              type="button"
              @click="handleCancelUpdate"
              class="rounded px-1.5 py-0.5 text-[11px] text-neutral-500 hover:bg-neutral-100 hover:text-neutral-900"
            >
              取消
            </button>
          </div>
          <div class="h-1.5 w-full overflow-hidden rounded-full bg-neutral-100">
            <div
              class="h-full rounded-full bg-neutral-900 transition-all duration-150"
              :style="{ width: `${updateState.percent ?? 15}%` }"
            />
          </div>
          <div class="flex items-center justify-between font-mono text-[10px] text-neutral-400">
            <span>
              {{ formatBytes(updateState.downloaded_bytes) }}
              <template v-if="updateState.total_bytes">
                / {{ formatBytes(updateState.total_bytes) }}
              </template>
            </span>
            <span>{{ formatSpeed(updateState.speed_bps) }}</span>
          </div>
        </div>

        <div v-else-if="updateState.status === 'verifying'" class="flex items-center gap-2 text-xs text-neutral-700">
          <RefreshCw class="h-3.5 w-3.5 animate-spin" />
          <span>正在校验安装包…</span>
        </div>

        <div v-else-if="updateState.status === 'installing'" class="flex items-center gap-2 text-xs font-medium text-neutral-900">
          <RefreshCw class="h-3.5 w-3.5 animate-spin" />
          <span>正在安装更新，即将自动重启…</span>
        </div>

        <div v-else-if="updateState.status === 'error'" class="space-y-2">
          <div class="text-xs text-red-600">{{ updateState.error }}</div>
          <div class="flex items-center gap-2">
            <button
              type="button"
              @click="handleCheckUpdates"
              class="rounded-md bg-neutral-900 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-neutral-800"
            >
              重试
            </button>
            <button
              type="button"
              @click="goToProxySettings"
              class="rounded-md border border-neutral-200 bg-white px-2.5 py-1 text-[11px] font-medium text-neutral-600 hover:bg-neutral-50"
            >
              检查代理设置
            </button>
          </div>
        </div>
      </div>

      <!-- Concise Startup Onboarding Strip -->
      <div
        v-if="showStartupOnboarding && activeTab === 'overview'"
        class="mb-3 flex items-center justify-between gap-2 rounded-xl border border-neutral-200 bg-white px-3 py-2.5"
      >
        <span class="text-xs text-neutral-700">开启开机自启，平时静默驻留托盘</span>
        <div class="flex shrink-0 items-center gap-1.5">
          <button
            type="button"
            :disabled="busyAction === 'recommended'"
            @click="handleEnableRecommendedStartup"
            class="rounded-lg bg-neutral-900 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-neutral-800 disabled:opacity-50"
          >
            开启
          </button>
          <button
            type="button"
            @click="handleDismissOnboarding"
            class="rounded-md p-1 text-neutral-400 hover:bg-neutral-100 hover:text-neutral-600"
          >
            <X class="h-3.5 w-3.5" />
          </button>
        </div>
      </div>

      <!-- ================= TAB 1: OVERVIEW ================= -->
      <section v-if="activeTab === 'overview'" class="space-y-3">
        <!-- Empty State -->
        <div
          v-if="!currentAccount"
          class="rounded-2xl border border-neutral-200/80 bg-white px-5 py-8 text-center"
        >
          <img :src="logoUrl" alt="Logo" class="mx-auto h-13 w-13 rounded-2xl border border-neutral-200/90" />
          <h1 class="mt-3.5 text-sm font-semibold text-neutral-900">登录 Sidrune AI</h1>
          <p class="mt-1 text-xs text-neutral-500">
            登录一次后，后续自动完成每日签到与抽奖报名
          </p>

          <div class="mt-5 space-y-2">
            <button
              type="button"
              :disabled="busyAction === 'login'"
              @click="handleOpenLogin"
              class="w-full rounded-xl bg-neutral-900 py-2.5 text-xs font-medium text-white transition hover:bg-neutral-800 disabled:opacity-50"
            >
              登录账号
            </button>
            <button
              type="button"
              @click="showImportBox = !showImportBox"
              class="w-full rounded-xl border border-neutral-200 bg-white py-2 text-xs font-medium text-neutral-600 transition hover:bg-neutral-50"
            >
              手动导入凭证
            </button>
          </div>

          <div
            v-if="showImportBox"
            class="mt-3 flex gap-1.5 rounded-xl border border-neutral-200 bg-neutral-50 p-2.5"
          >
            <input
              v-model="importTokenInput"
              type="password"
              placeholder="粘贴 refresh_token"
              class="flex-1 rounded-lg border border-neutral-200 bg-white px-2.5 py-1.5 text-xs focus:border-neutral-400 focus:outline-none"
            />
            <button
              type="button"
              :disabled="busyAction === 'import'"
              @click="handleImportToken"
              class="rounded-lg bg-neutral-900 px-3 py-1.5 text-xs font-medium text-white hover:bg-neutral-800 disabled:opacity-50"
            >
              确定
            </button>
          </div>
        </div>

        <!-- Logged-in Overview -->
        <template v-else>
          <!-- Compact Account Row -->
          <div class="flex items-center justify-between gap-2 rounded-xl border border-neutral-200/80 bg-white px-3.5 py-2.5">
            <div class="min-w-0">
              <div class="flex items-center gap-2">
                <span class="truncate text-[13px] font-semibold text-neutral-900">
                  {{ currentAccount.username }}
                </span>
                <span
                  v-if="currentAccount.token_invalid"
                  class="text-[11px] font-medium text-red-600"
                >
                  登录已过期
                </span>
                <span
                  v-else
                  class="inline-flex items-center gap-1 text-[11px] text-neutral-400"
                >
                  <span class="h-1.5 w-1.5 rounded-full bg-emerald-500" />
                  已登录
                </span>
              </div>
              <div v-if="currentAccount.last_synced_at" class="mt-0.5 text-[11px] text-neutral-400">
                更新于 {{ currentAccount.last_synced_at.slice(11, 16) }}
              </div>
            </div>

            <div class="flex shrink-0 items-center gap-1.5">
              <button
                v-if="currentAccount.token_invalid"
                type="button"
                @click="handleOpenLogin"
                class="rounded-lg bg-neutral-900 px-2.5 py-1.5 text-[11px] font-medium text-white hover:bg-neutral-800"
              >
                重新登录
              </button>
              <button
                type="button"
                :disabled="Boolean(busyAction)"
                @click="handleSyncStatus"
                class="inline-flex items-center gap-1 rounded-lg border border-neutral-200 bg-white px-2.5 py-1.5 text-[11px] font-medium text-neutral-600 transition hover:bg-neutral-50 hover:text-neutral-900 disabled:opacity-50"
              >
                <RefreshCw :class="['h-3 w-3', busyAction === 'sync' ? 'animate-spin' : '']" />
                刷新
              </button>
            </div>
          </div>

          <!-- 2x2 Minimal Typography KPI Grid (No decorative rainbow icons) -->
          <div class="grid grid-cols-2 gap-2.5">
            <!-- Today Check-in -->
            <div
              @click="activeTab = 'checkin'"
              class="cursor-pointer rounded-xl border border-neutral-200/80 bg-white p-3.5 transition hover:border-neutral-300"
            >
              <div class="text-[11px] text-neutral-400">今日签到</div>
              <div class="mt-2 flex items-center gap-1.5">
                <span
                  :class="[
                    'h-2 w-2 rounded-full',
                    isCheckedInToday ? 'bg-emerald-500' : 'bg-neutral-300',
                  ]"
                />
                <span class="text-lg font-semibold leading-tight tracking-tight text-neutral-900">
                  {{ isCheckedInToday ? "已签到" : "未签到" }}
                </span>
              </div>
              <div v-if="!isCheckedInToday" class="mt-1 text-[11px] text-neutral-400">
                等待自动签到
              </div>
              <div
                v-else-if="todayCheckinRewardText"
                class="mt-1 font-mono text-[11px] text-neutral-400"
              >
                {{ todayCheckinRewardText }}
              </div>
            </div>

            <!-- Streak (Clickable -> Check-in Calendar) -->
            <div
              @click="activeTab = 'checkin'"
              class="cursor-pointer rounded-xl border border-neutral-200/80 bg-white p-3.5 transition hover:border-neutral-300"
            >
              <div class="text-[11px] text-neutral-400">连续签到</div>
              <div class="mt-2 flex items-baseline gap-1">
                <span class="text-lg font-semibold leading-tight tracking-tight text-neutral-900">
                  {{ currentAccount.cached_profile?.current_streak ?? 0 }}
                </span>
                <span class="text-[11px] text-neutral-400">
                  / {{ currentAccount.cached_profile?.cycle_days ?? 30 }} 天
                </span>
              </div>
              <div class="mt-2.5 h-1 w-full overflow-hidden rounded-full bg-neutral-100">
                <div
                  class="h-full rounded-full bg-neutral-900 transition-all duration-300"
                  :style="{ width: `${streakProgress}%` }"
                />
              </div>
            </div>

            <!-- Welfare Balance -->
            <div class="rounded-xl border border-neutral-200/80 bg-white p-3.5">
              <div class="text-[11px] text-neutral-400">福利余额</div>
              <div class="mt-2 text-lg font-semibold tracking-tight text-neutral-900">
                ${{ (currentAccount.cached_profile?.balance ?? 0).toFixed(2) }}
              </div>
              <div class="mt-1 truncate text-[11px] text-neutral-400">
                主余额 ${{ (currentAccount.cached_user?.balance ?? 0).toFixed(2) }}
              </div>
            </div>

            <!-- Lottery -->
            <div
              @click="activeTab = 'lottery'"
              class="cursor-pointer rounded-xl border border-neutral-200/80 bg-white p-3.5 transition hover:border-neutral-300"
            >
              <div class="text-[11px] text-neutral-400">抽奖活动</div>
              <div class="mt-2 flex items-baseline gap-1">
                <span class="text-lg font-semibold tracking-tight text-neutral-900">
                  {{ currentAccount.cached_activities.length }}
                </span>
                <span class="text-[11px] text-neutral-400">个进行中</span>
              </div>
              <div class="mt-1 truncate text-[11px] text-neutral-400">
                {{ lotterySummaryText }}
              </div>
            </div>
          </div>

          <!-- Action Row -->
          <div class="grid grid-cols-2 gap-2.5">
            <button
              type="button"
              :disabled="Boolean(busyAction)"
              @click="handleCheckinNow"
              :class="[
                'rounded-xl py-2.5 text-xs font-medium transition disabled:opacity-50',
                isCheckedInToday
                  ? 'border border-neutral-200/80 bg-neutral-100 text-neutral-500 hover:bg-neutral-200/60'
                  : 'bg-neutral-900 text-white hover:bg-neutral-800',
              ]"
            >
              {{ isCheckedInToday ? "今日已签到" : "立即签到" }}
            </button>
            <button
              type="button"
              :disabled="Boolean(busyAction)"
              @click="handleLotteryCheckNow"
              class="rounded-xl border border-neutral-200 bg-white py-2.5 text-xs font-medium text-neutral-800 transition hover:bg-neutral-50 disabled:opacity-50"
            >
              检查抽奖
            </button>
          </div>

          <!-- Active Lotteries -->
          <div
            v-if="currentAccount.cached_activities.length > 0"
            class="rounded-xl border border-neutral-200/80 bg-white p-3.5"
          >
            <div class="mb-2.5 flex items-center justify-between">
              <span class="text-xs font-medium text-neutral-700">进行中的抽奖</span>
              <button
                type="button"
                @click="activeTab = 'lottery'"
                class="text-[11px] text-neutral-400 transition hover:text-neutral-900"
              >
                全部 →
              </button>
            </div>
            <div class="space-y-2">
              <div
                v-for="item in currentAccount.cached_activities"
                :key="item.activity.id"
                class="flex items-center justify-between gap-2 rounded-lg bg-neutral-50 px-3 py-2"
              >
                <div class="min-w-0">
                  <div class="truncate text-xs font-medium text-neutral-900">
                    {{ item.activity.title }}
                  </div>
                  <div class="mt-0.5 text-[10px] text-neutral-400">
                    开奖 {{ formatShortDateTime(item.round?.draw_at) }} · {{ item.register_count }} 人
                  </div>
                </div>
                <span
                  :class="[
                    'shrink-0 rounded-full px-2 py-0.5 text-[10px] font-medium',
                    roundStatusLabel(item).cls,
                  ]"
                >
                  {{ roundStatusLabel(item).text }}
                </span>
              </div>
            </div>
          </div>
        </template>
      </section>

      <!-- ================= TAB 2: CHECK-IN CALENDAR ================= -->
      <section v-if="activeTab === 'checkin'" class="space-y-3">
        <div
          v-if="!currentAccount"
          class="rounded-xl border border-neutral-200/80 bg-white p-6 text-center text-xs text-neutral-400"
        >
          请先登录账号
        </div>

        <template v-else>
          <!-- Month Switcher & Summary -->
          <div class="flex items-center justify-between rounded-xl border border-neutral-200/80 bg-white px-3 py-2.5">
            <div class="flex items-center gap-1.5">
              <button
                type="button"
                @click="shiftCalendarMonth(-1)"
                class="flex h-7 w-7 items-center justify-center rounded-lg text-neutral-500 transition hover:bg-neutral-100 hover:text-neutral-900"
              >
                <ChevronLeft class="h-4 w-4" />
              </button>
              <span class="min-w-[92px] text-center text-xs font-semibold text-neutral-900">
                {{ calendarYear }} 年 {{ calendarMonth }} 月
              </span>
              <button
                type="button"
                :disabled="isCurrentBeijingMonth"
                @click="shiftCalendarMonth(1)"
                class="flex h-7 w-7 items-center justify-center rounded-lg text-neutral-500 transition hover:bg-neutral-100 hover:text-neutral-900 disabled:opacity-30 disabled:hover:bg-transparent"
              >
                <ChevronRight class="h-4 w-4" />
              </button>
            </div>

            <button
              type="button"
              :disabled="calendarLoading"
              @click="loadCheckinMonth(true)"
              class="inline-flex items-center gap-1 rounded-lg border border-neutral-200 bg-white px-2.5 py-1 text-[11px] font-medium text-neutral-600 transition hover:bg-neutral-50 hover:text-neutral-900 disabled:opacity-50"
            >
              <RefreshCw :class="['h-3 w-3', calendarLoading ? 'animate-spin' : '']" />
              刷新
            </button>
          </div>

          <!-- Monthly Stats -->
          <div class="grid grid-cols-2 gap-2.5">
            <div class="rounded-xl border border-neutral-200/80 bg-white px-3.5 py-2.5">
              <div class="text-[11px] text-neutral-400">本月已签</div>
              <div class="mt-1 text-base font-semibold tracking-tight text-neutral-900">
                {{ calendarMonthStats.days }} 天
              </div>
            </div>
            <div class="rounded-xl border border-neutral-200/80 bg-white px-3.5 py-2.5">
              <div class="text-[11px] text-neutral-400">本月获得</div>
              <div class="mt-1 font-mono text-base font-semibold tracking-tight text-neutral-900">
                +${{ calendarMonthStats.total.toFixed(2) }}
              </div>
            </div>
          </div>

          <!-- Calendar Grid -->
          <div class="rounded-xl border border-neutral-200/80 bg-white p-3">
            <div class="mb-2 grid grid-cols-7 text-center text-[10px] font-medium text-neutral-400">
              <span v-for="w in ['一', '二', '三', '四', '五', '六', '日']" :key="w">{{ w }}</span>
            </div>

            <div class="grid grid-cols-7 gap-1">
              <template v-for="(cell, idx) in calendarCells" :key="idx">
                <div v-if="!cell.date" class="h-12" />
                <button
                  v-else
                  type="button"
                  @click="cell.record && (selectedCalendarDate = cell.date)"
                  :class="[
                    'relative flex h-12 flex-col items-center justify-center rounded-lg px-0.5 transition',
                    cell.isToday && cell.record
                      ? 'bg-neutral-900 text-white'
                      : cell.record
                        ? 'bg-neutral-100/90 text-neutral-900 hover:bg-neutral-200/70'
                        : cell.isToday
                          ? 'border border-neutral-900 text-neutral-900'
                          : cell.isFuture
                            ? 'text-neutral-300'
                            : 'text-neutral-400',
                    selectedCalendarDate === cell.date && cell.record && !cell.isToday
                      ? 'ring-1 ring-neutral-900'
                      : '',
                    cell.record ? 'cursor-pointer' : 'cursor-default',
                  ]"
                >
                  <span class="text-[11px] font-medium leading-none">{{ cell.day }}</span>
                  <span
                    v-if="cell.record"
                    :class="[
                      'mt-1 font-mono text-[9px] font-medium leading-none',
                      cell.isToday ? 'text-neutral-200' : 'text-neutral-600',
                    ]"
                  >
                    +{{ (cell.record.reward_amount + cell.record.milestone_bonus).toFixed(2) }}
                  </span>
                  <span
                    v-if="cell.record && cell.record.milestone_bonus > 0"
                    :class="[
                      'absolute right-1 top-1 h-1 w-1 rounded-full',
                      cell.isToday ? 'bg-emerald-400' : 'bg-neutral-900',
                    ]"
                  />
                </button>
              </template>
            </div>
          </div>

          <!-- Selected Day Detail -->
          <div
            v-if="selectedCalendarRecord"
            class="flex items-center justify-between rounded-xl border border-neutral-200/80 bg-white px-3.5 py-2.5 text-xs"
          >
            <div class="flex items-center gap-2 text-neutral-700">
              <span class="font-medium text-neutral-900">
                {{ formatRecordDayLabel(selectedCalendarRecord.date) }}
              </span>
              <span v-if="selectedCalendarRecord.streak_day" class="text-[11px] text-neutral-400">
                连续第 {{ selectedCalendarRecord.streak_day }} 天
              </span>
            </div>
            <div class="font-mono text-xs font-medium text-neutral-900">
              +${{ selectedCalendarRecord.reward_amount.toFixed(2) }}
              <span
                v-if="selectedCalendarRecord.milestone_bonus > 0"
                class="ml-1 text-[11px] text-emerald-700"
              >
                + 礼包 ${{ selectedCalendarRecord.milestone_bonus.toFixed(2) }}
              </span>
            </div>
          </div>
        </template>
      </section>

      <!-- ================= TAB 3: LOTTERY ================= -->
      <section v-if="activeTab === 'lottery'" class="space-y-3">
        <div class="flex items-center justify-between">
          <div class="text-xs font-medium text-neutral-500">
            进行中 ({{ currentAccount?.cached_activities.length ?? 0 }})
          </div>
          <button
            v-if="currentAccount"
            type="button"
            :disabled="Boolean(busyAction)"
            @click="handleLotteryCheckNow"
            class="inline-flex items-center gap-1 rounded-lg bg-neutral-900 px-2.5 py-1.5 text-[11px] font-medium text-white hover:bg-neutral-800 disabled:opacity-50"
          >
            <RefreshCw :class="['h-3 w-3', busyAction === 'lottery' ? 'animate-spin' : '']" />
            检查活动
          </button>
        </div>

        <div
          v-if="!currentAccount"
          class="rounded-xl border border-neutral-200/80 bg-white p-6 text-center text-xs text-neutral-400"
        >
          请先登录账号
        </div>

        <template v-else>
          <!-- Active -->
          <div class="space-y-2">
            <div
              v-if="currentAccount.cached_activities.length === 0"
              class="rounded-xl border border-neutral-200/70 bg-white py-6 text-center text-xs text-neutral-400"
            >
              暂无进行中的抽奖活动
            </div>
            <div
              v-for="item in currentAccount.cached_activities"
              :key="item.activity.id"
              class="rounded-xl border border-neutral-200/80 bg-white p-3.5"
            >
              <div class="flex items-start justify-between gap-2">
                <div class="min-w-0">
                  <div class="text-xs font-semibold text-neutral-900">{{ item.activity.title }}</div>
                  <div class="mt-1 text-[11px] text-neutral-400">
                    开奖 {{ formatShortDateTime(item.round?.draw_at) }} · 截止
                    {{ formatShortDateTime(item.round?.register_deadline) }}
                  </div>
                  <div class="mt-0.5 text-[11px] text-neutral-400">
                    已报名 {{ item.register_count }} 人 · 门槛 ${{ item.min_recharge }}
                  </div>
                </div>
                <span
                  :class="[
                    'shrink-0 rounded-full px-2 py-0.5 text-[10px] font-medium',
                    roundStatusLabel(item).cls,
                  ]"
                >
                  {{ roundStatusLabel(item).text }}
                </span>
              </div>

              <div class="mt-2.5 flex flex-wrap gap-1">
                <span
                  v-for="(tier, idx) in item.activity.prize_tiers"
                  :key="idx"
                  class="rounded bg-neutral-100 px-1.5 py-0.5 text-[10px] text-neutral-600"
                >
                  {{ tier.label }} ${{ tier.amount }}×{{ tier.count }}
                </span>
              </div>

              <div
                v-if="
                  item.round &&
                  ((item.round_status === 'registering' && item.eligible && !item.registered) ||
                    item.my_winner_status === 'won')
                "
                class="mt-2.5 flex justify-end gap-2"
              >
                <button
                  v-if="item.round_status === 'registering' && item.eligible && !item.registered"
                  type="button"
                  :disabled="Boolean(busyAction)"
                  @click="handleManualRegister(item)"
                  class="rounded-lg bg-neutral-900 px-3 py-1 text-[11px] font-medium text-white hover:bg-neutral-800 disabled:opacity-50"
                >
                  立即报名
                </button>
                <button
                  v-if="item.my_winner_status === 'won'"
                  type="button"
                  :disabled="Boolean(busyAction)"
                  @click="handleManualClaim(item.round.id)"
                  class="rounded-lg bg-neutral-900 px-3 py-1 text-[11px] font-medium text-white hover:bg-neutral-800 disabled:opacity-50"
                >
                  领取奖品
                </button>
              </div>

              <div
                v-if="item.my_code"
                class="mt-2.5 flex items-center justify-between gap-2 rounded-lg bg-neutral-50 px-2.5 py-1.5"
              >
                <code class="selectable truncate font-mono text-[11px] font-medium text-neutral-800">
                  {{ item.my_code }}
                </code>
                <div class="flex shrink-0 items-center gap-1">
                  <button
                    type="button"
                    :disabled="Boolean(busyAction)"
                    @click="handleManualRedeem(item.my_code)"
                    class="rounded bg-neutral-900 px-2 py-0.5 text-[10px] font-medium text-white transition hover:bg-neutral-800 disabled:opacity-50"
                  >
                    兑换
                  </button>
                  <button
                    type="button"
                    @click="copyText(item.my_code)"
                    class="inline-flex items-center gap-1 rounded border border-neutral-200 bg-white px-2 py-0.5 text-[10px] font-medium text-neutral-700 hover:bg-neutral-100"
                  >
                    <Check v-if="copiedCode === item.my_code" class="h-3 w-3" />
                    <Copy v-else class="h-3 w-3" />
                    {{ copiedCode === item.my_code ? "已复制" : "复制" }}
                  </button>
                </div>
              </div>
            </div>
          </div>

          <!-- History -->
          <div class="space-y-2 pt-1">
            <div class="text-xs font-medium text-neutral-500">
              历史记录 ({{ currentAccount.cached_history.length }})
            </div>
            <div class="divide-y divide-neutral-100 rounded-xl border border-neutral-200/80 bg-white">
              <div
                v-if="currentAccount.cached_history.length === 0"
                class="p-5 text-center text-xs text-neutral-400"
              >
                暂无历史记录
              </div>
              <div
                v-for="h in currentAccount.cached_history"
                :key="`${h.id}-${h.round_id}`"
                class="space-y-1.5 px-3.5 py-2.5"
              >
                <div class="flex items-center justify-between gap-2">
                  <span class="truncate text-xs font-medium text-neutral-900">{{ h.title }}</span>
                  <span
                    v-if="historyStatusBadge(h)"
                    :class="[
                      'shrink-0 rounded-full px-2 py-0.5 text-[10px] font-medium',
                      historyStatusBadge(h)!.cls,
                    ]"
                  >
                    {{ historyStatusBadge(h)!.text }}
                  </span>
                </div>
                <div class="flex items-center justify-between text-[10px] text-neutral-400">
                  <span>{{ formatShortDateTime(h.draw_at) }} · 奖池 ${{ h.pool.toFixed(0) }}</span>
                  <button
                    v-if="h.my_winner_status === 'won' && h.round_id > 0"
                    type="button"
                    :disabled="Boolean(busyAction)"
                    @click="handleManualClaim(h.round_id)"
                    class="rounded-md bg-neutral-900 px-2 py-0.5 text-[10px] font-medium text-white hover:bg-neutral-800"
                  >
                    领奖
                  </button>
                </div>
                <div
                  v-if="h.my_code"
                  class="flex items-center justify-between gap-2 rounded-lg bg-neutral-50 px-2.5 py-1"
                >
                  <code class="selectable truncate font-mono text-[10px] text-neutral-700">{{ h.my_code }}</code>
                  <div class="flex shrink-0 items-center gap-1">
                    <button
                      type="button"
                      :disabled="Boolean(busyAction)"
                      @click="handleManualRedeem(h.my_code)"
                      class="rounded bg-neutral-900 px-2 py-0.5 text-[10px] font-medium text-white transition hover:bg-neutral-800 disabled:opacity-50"
                    >
                      兑换
                    </button>
                    <button
                      type="button"
                      @click="copyText(h.my_code)"
                      class="rounded p-0.5 text-neutral-400 hover:bg-white hover:text-neutral-900"
                      title="复制兑换码"
                    >
                      <Check v-if="copiedCode === h.my_code" class="h-3 w-3 text-emerald-600" />
                      <Copy v-else class="h-3 w-3" />
                    </button>
                  </div>
                </div>
              </div>
            </div>
          </div>
        </template>
      </section>

      <!-- ================= TAB 3: LOGS ================= -->
      <section v-if="activeTab === 'logs'" class="space-y-2.5">
        <div class="flex items-center justify-between gap-2">
          <div class="flex rounded-lg bg-neutral-200/70 p-0.5 text-[11px]">
            <button
              v-for="cat in [
                { id: 'all', label: '全部' },
                { id: 'checkin', label: '签到' },
                { id: 'lottery', label: '抽奖' },
                { id: 'auth', label: '账号' },
              ]"
              :key="cat.id"
              type="button"
              @click="logFilter = cat.id"
              :class="[
                'rounded-md px-2 py-0.5 font-medium transition',
                logFilter === cat.id
                  ? 'bg-white text-neutral-900 shadow-2xs'
                  : 'text-neutral-500 hover:text-neutral-800',
              ]"
            >
              {{ cat.label }}
            </button>
          </div>
          <button
            type="button"
            @click="handleClearLogs"
            class="inline-flex items-center gap-1 rounded-lg border border-neutral-200 bg-white px-2.5 py-1 text-[11px] text-neutral-500 hover:text-neutral-900"
          >
            <Trash2 class="h-3 w-3" />
            清空
          </button>
        </div>

        <div class="divide-y divide-neutral-100 rounded-xl border border-neutral-200/80 bg-white">
          <div v-if="filteredLogs.length === 0" class="p-6 text-center text-xs text-neutral-400">
            暂无记录
          </div>
          <div
            v-for="entry in filteredLogs"
            :key="entry.id"
            class="space-y-0.5 px-3.5 py-2.5 text-[11px]"
          >
            <div class="flex items-center justify-between gap-2">
              <div class="flex items-center gap-1.5">
                <span class="rounded bg-neutral-100 px-1.5 py-0.5 text-[10px] text-neutral-600">
                  {{ categoryLabel(entry.category) }}
                </span>
                <span v-if="entry.account" class="font-medium text-neutral-800">
                  {{ entry.account }}
                </span>
              </div>
              <span class="font-mono text-[10px] text-neutral-400">{{ entry.timestamp.slice(5, 16) }}</span>
            </div>
            <div
              :class="[
                'selectable leading-relaxed',
                entry.level === 'error' ? 'text-red-600' : 'text-neutral-600',
              ]"
            >
              {{ entry.message }}
            </div>
          </div>
        </div>
      </section>

      <!-- ================= TAB 4: SETTINGS ================= -->
      <section v-if="activeTab === 'settings' && state" class="space-y-3">
        <!-- 1. Automation -->
        <div class="rounded-xl border border-neutral-200/80 bg-white px-3.5 py-1">
          <div class="divide-y divide-neutral-100">
            <div class="py-2.5">
              <div class="flex items-center justify-between gap-2">
                <div>
                  <div class="text-xs font-medium text-neutral-900">每日自动签到</div>
                  <div class="text-[11px] text-neutral-400">每天自动完成签到</div>
                </div>
                <ToggleSwitch
                  :model-value="state.settings.auto_checkin"
                  @update:model-value="(v) => handleSaveSettings({ auto_checkin: v })"
                />
              </div>

              <div
                v-if="state.settings.auto_checkin"
                class="mt-2.5 ml-1 flex items-center justify-between gap-2 border-l-2 border-neutral-200 pl-3"
              >
                <div class="text-xs text-neutral-700">签到检查间隔</div>
                <select
                  :value="state.settings.checkin_check_interval_minutes"
                  @change="
                    (e) =>
                      handleSaveSettings({
                        checkin_check_interval_minutes: Number((e.target as HTMLSelectElement).value),
                      })
                  "
                  class="rounded-lg border border-neutral-200 bg-neutral-50 px-2 py-1 text-[11px] font-medium text-neutral-700 focus:border-neutral-400 focus:outline-none"
                >
                  <option :value="30">30 分钟</option>
                  <option :value="60">1 小时</option>
                  <option :value="120">2 小时</option>
                  <option :value="180">3 小时</option>
                  <option :value="360">6 小时</option>
                </select>
              </div>
            </div>

            <div class="flex items-center justify-between gap-2 py-2.5">
              <div>
                <div class="text-xs font-medium text-neutral-900">抽奖自动报名</div>
                <div class="text-[11px] text-neutral-400">发现新活动时自动参与</div>
              </div>
              <ToggleSwitch
                :model-value="state.settings.auto_lottery_register"
                @update:model-value="(v) => handleSaveSettings({ auto_lottery_register: v })"
              />
            </div>

            <div class="py-2.5">
              <div class="flex items-center justify-between gap-2">
                <div>
                  <div class="text-xs font-medium text-neutral-900">中奖自动领奖</div>
                  <div class="text-[11px] text-neutral-400">关闭后中奖仅提醒，需手动领码</div>
                </div>
                <ToggleSwitch
                  :model-value="state.settings.auto_lottery_claim"
                  @update:model-value="(v) => handleSaveSettings({ auto_lottery_claim: v })"
                />
              </div>

              <div
                v-if="state.settings.auto_lottery_claim"
                class="mt-2.5 ml-1 flex items-center justify-between gap-2 border-l-2 border-neutral-200 pl-3"
              >
                <div>
                  <div class="text-xs text-neutral-700">自动兑换到余额</div>
                  <div class="text-[11px] text-neutral-400">领码后立即自动兑换入账</div>
                </div>
                <ToggleSwitch
                  :model-value="state.settings.auto_lottery_redeem"
                  @update:model-value="(v) => handleSaveSettings({ auto_lottery_redeem: v })"
                />
              </div>
            </div>

            <div class="flex items-center justify-between gap-2 py-2.5">
              <div class="text-xs font-medium text-neutral-900">抽奖检查间隔</div>
              <select
                :value="state.settings.lottery_check_interval_minutes"
                @change="
                  (e) =>
                    handleSaveSettings({
                      lottery_check_interval_minutes: Number((e.target as HTMLSelectElement).value),
                    })
                "
                class="rounded-lg border border-neutral-200 bg-neutral-50 px-2 py-1 text-[11px] font-medium text-neutral-700 focus:border-neutral-400 focus:outline-none"
              >
                <option :value="30">30 分钟</option>
                <option :value="60">1 小时</option>
                <option :value="120">2 小时</option>
                <option :value="180">3 小时</option>
              </select>
            </div>
          </div>
        </div>

        <!-- 2. Startup & Tray -->
        <div class="rounded-xl border border-neutral-200/80 bg-white px-3.5 py-1">
          <div class="divide-y divide-neutral-100">
            <div class="py-2.5">
              <div class="flex items-center justify-between gap-2">
                <div class="text-xs font-medium text-neutral-900">开机自动启动</div>
                <ToggleSwitch
                  :model-value="state.autostart_enabled"
                  :disabled="busyAction === 'autostart'"
                  @update:model-value="handleToggleAutostart"
                />
              </div>

              <!-- Sub-option under Autostart: Silent Start on Boot -->
              <div
                v-if="state.autostart_enabled"
                class="mt-2.5 ml-1 flex items-center justify-between gap-2 border-l-2 border-neutral-200 pl-3"
              >
                <div>
                  <div class="text-xs text-neutral-700">开机静默启动</div>
                  <div class="text-[11px] text-neutral-400">开机时不弹出窗口，直接驻留托盘</div>
                </div>
                <ToggleSwitch
                  :model-value="state.settings.silent_start"
                  @update:model-value="(v) => handleSaveSettings({ silent_start: v })"
                />
              </div>
            </div>

            <div class="flex items-center justify-between gap-2 py-2.5">
              <div>
                <div class="text-xs font-medium text-neutral-900">关闭时最小化到托盘</div>
                <div class="text-[11px] text-neutral-400">关闭窗口后在后台继续运行</div>
              </div>
              <ToggleSwitch
                :model-value="state.settings.close_to_tray"
                @update:model-value="(v) => handleSaveSettings({ close_to_tray: v })"
              />
            </div>

            <div class="flex items-center justify-between gap-2 py-2.5">
              <div>
                <div class="text-xs font-medium text-neutral-900">系统通知</div>
                <div class="text-[11px] text-neutral-400">签到、中奖或登录过期时提醒</div>
              </div>
              <ToggleSwitch
                :model-value="state.settings.desktop_notifications"
                @update:model-value="(v) => handleSaveSettings({ desktop_notifications: v })"
              />
            </div>
          </div>
        </div>

        <!-- 3. Auto-Update & GitHub Proxy -->
        <div class="rounded-xl border border-neutral-200/80 bg-white px-3.5 py-1">
          <div class="divide-y divide-neutral-100">
            <!-- Update row -->
            <div class="flex items-center justify-between gap-2 py-2.5">
              <div>
                <div class="text-xs font-medium text-neutral-900">
                  软件更新
                  <span class="ml-1 font-mono text-[10px] font-normal text-neutral-400">
                    {{ state.app_version }}
                  </span>
                </div>
                <div class="text-[11px] text-neutral-400">
                  <template v-if="updateState?.status === 'available'">
                    发现新版本 {{ updateState.target_version }}
                  </template>
                  <template v-else-if="updateState?.status === 'up_to_date'">
                    已是最新版本
                  </template>
                  <template v-else>检查 GitHub 新版本</template>
                </div>
              </div>
              <div class="flex items-center gap-1.5">
                <button
                  v-if="updateState?.status === 'available'"
                  type="button"
                  @click="handleInstallUpdate"
                  class="rounded-lg bg-neutral-900 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-neutral-800"
                >
                  立即更新
                </button>
                <button
                  type="button"
                  :disabled="
                    updateState?.status === 'checking' ||
                    updateState?.status === 'downloading' ||
                    updateState?.status === 'installing'
                  "
                  @click="handleCheckUpdates"
                  class="inline-flex items-center gap-1 rounded-lg border border-neutral-200 bg-white px-2.5 py-1 text-[11px] font-medium text-neutral-700 hover:bg-neutral-50 disabled:opacity-50"
                >
                  <RefreshCw
                    :class="['h-3 w-3', updateState?.status === 'checking' ? 'animate-spin' : '']"
                  />
                  检查更新
                </button>
              </div>
            </div>

            <!-- Proxy row (Exact /github-release-workflow layout, monochrome) -->
            <div class="space-y-2 py-2.5">
              <div class="flex items-start justify-between gap-2">
                <div class="min-w-0 flex-1">
                  <div class="flex items-center gap-1.5">
                    <span class="text-xs font-medium text-neutral-900">代理</span>
                    <span class="text-[10px] text-neutral-400">仅更新使用</span>
                  </div>
                  <div
                    class="mt-0.5 truncate text-[10px] text-neutral-400"
                    :title="resolvedProxy?.subtitle"
                  >
                    {{ resolvedProxy?.subtitle ?? "正在读取系统代理…" }}
                  </div>
                </div>

                <div class="flex shrink-0 items-center gap-1.5">
                  <button
                    type="button"
                    :disabled="proxyTesting"
                    @click="handleTestProxy"
                    class="rounded-lg border border-neutral-200 bg-white px-2 py-1 text-[11px] font-medium text-neutral-700 transition hover:bg-neutral-50 disabled:opacity-50"
                  >
                    {{ proxyTesting ? "测试中" : "测试" }}
                  </button>

                  <div class="inline-flex rounded-lg bg-neutral-100 p-0.5 text-[11px]">
                    <button
                      v-for="opt in [
                        { id: 'auto' as ProxyMode, label: '自动' },
                        { id: 'off' as ProxyMode, label: '关闭' },
                        { id: 'custom' as ProxyMode, label: '自定义' },
                      ]"
                      :key="opt.id"
                      type="button"
                      @click="handleSelectProxyMode(opt.id)"
                      :class="[
                        'rounded-md px-2 py-0.5 font-medium transition',
                        state.settings.github_proxy_mode === opt.id
                          ? 'bg-white text-neutral-900 shadow-2xs'
                          : 'text-neutral-500 hover:text-neutral-800',
                      ]"
                    >
                      {{ opt.label }}
                    </button>
                  </div>
                </div>
              </div>

              <div v-if="state.settings.github_proxy_mode === 'custom'">
                <input
                  v-model="customProxyDraft"
                  type="text"
                  placeholder="http://127.0.0.1:7897 或 socks5://127.0.0.1:7898"
                  @blur="handleSaveCustomProxy"
                  @keyup.enter="handleSaveCustomProxy"
                  class="w-full rounded-lg border border-neutral-200 bg-neutral-50 px-2.5 py-1.5 font-mono text-[11px] text-neutral-800 focus:border-neutral-400 focus:bg-white focus:outline-none"
                />
              </div>

              <div
                v-if="proxyTestResult"
                :class="[
                  'rounded-lg px-2.5 py-1.5 text-[11px]',
                  proxyTestResult.ok
                    ? 'bg-emerald-50 text-emerald-700'
                    : 'bg-red-50 text-red-600',
                ]"
              >
                {{ proxyTestResult.message }}
              </div>
            </div>
          </div>
        </div>

        <!-- 4. Accounts -->
        <div class="rounded-xl border border-neutral-200/80 bg-white px-3.5 py-3">
          <div class="mb-2 flex items-center justify-between">
            <span class="text-xs font-medium text-neutral-900">
              账号管理
              <span class="ml-1 text-[11px] font-normal text-neutral-400">
                ({{ state.accounts.length }})
              </span>
            </span>
            <div class="flex items-center gap-1.5">
              <button
                type="button"
                @click="showImportBox = !showImportBox"
                class="rounded-lg border border-neutral-200 px-2 py-1 text-[10px] font-medium text-neutral-600 hover:bg-neutral-50"
              >
                导入凭证
              </button>
              <button
                type="button"
                @click="handleOpenLogin"
                class="inline-flex items-center gap-0.5 rounded-lg bg-neutral-900 px-2 py-1 text-[10px] font-medium text-white hover:bg-neutral-800"
              >
                <Plus class="h-3 w-3" />
                添加账号
              </button>
            </div>
          </div>

          <div
            v-if="showImportBox"
            class="mb-2.5 flex gap-1.5 rounded-lg border border-neutral-200 bg-neutral-50 p-2"
          >
            <input
              v-model="importTokenInput"
              type="password"
              placeholder="粘贴 refresh_token"
              class="flex-1 rounded-md border border-neutral-200 bg-white px-2 py-1 text-[11px] focus:border-neutral-400 focus:outline-none"
            />
            <button
              type="button"
              :disabled="busyAction === 'import'"
              @click="handleImportToken"
              class="rounded-md bg-neutral-900 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-neutral-800 disabled:opacity-50"
            >
              确定
            </button>
          </div>

          <div class="divide-y divide-neutral-100">
            <div
              v-if="state.accounts.length === 0"
              class="py-3 text-center text-[11px] text-neutral-400"
            >
              尚未添加账号
            </div>
            <div
              v-for="acc in state.accounts"
              :key="acc.id"
              class="flex items-center justify-between gap-2 py-2"
            >
              <div class="min-w-0">
                <div class="flex items-center gap-1.5">
                  <span class="truncate text-xs font-medium text-neutral-900">{{ acc.username }}</span>
                  <span v-if="acc.token_invalid" class="text-[10px] font-medium text-red-600">
                    已过期
                  </span>
                </div>
                <div class="truncate text-[10px] text-neutral-400">
                  {{ acc.last_checkin_date ? `上次签到 ${acc.last_checkin_date.slice(5)}` : "尚未签到" }}
                </div>
              </div>
              <div class="flex shrink-0 items-center gap-2">
                <ToggleSwitch
                  :model-value="acc.enabled"
                  @update:model-value="(v) => handleToggleAccount(acc.id, v)"
                />
                <button
                  type="button"
                  @click="handleRemoveAccount(acc.id)"
                  class="rounded-md p-1 text-neutral-400 transition hover:bg-neutral-100 hover:text-neutral-900"
                >
                  <Trash2 class="h-3.5 w-3.5" />
                </button>
              </div>
            </div>
          </div>
        </div>
      </section>
    </main>

    <!-- Bottom-Centered Monochrome Capsule Toast (Never obscures top content) -->
    <transition
      enter-active-class="transition duration-200 ease-out"
      enter-from-class="opacity-0 translate-y-2"
      enter-to-class="opacity-100 translate-y-0"
      leave-active-class="transition duration-150 ease-in"
      leave-from-class="opacity-100"
      leave-to-class="opacity-0"
    >
      <div
        v-if="toast"
        class="pointer-events-none fixed bottom-3.5 left-1/2 z-50 flex max-w-[360px] -translate-x-1/2 items-center gap-1.5 rounded-full bg-neutral-900/92 px-3.5 py-1.5 text-[11px] font-medium text-white shadow-lg backdrop-blur-md"
      >
        <span
          v-if="toast.type === 'success'"
          class="h-1.5 w-1.5 shrink-0 rounded-full bg-emerald-400"
        />
        <span
          v-else-if="toast.type === 'error'"
          class="h-1.5 w-1.5 shrink-0 rounded-full bg-red-400"
        />
        <span class="truncate">{{ toast.text }}</span>
      </div>
    </transition>
  </div>
</template>
