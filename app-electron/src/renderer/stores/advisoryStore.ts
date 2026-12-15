/**
 * Isolated advisory center (EM-10), ported from `advisory_center.dart`.
 *
 * This store owns only its own advisory items. It has no reference to tool
 * approvals, approval decisions, the chat store or agent run state: approvals
 * and advisories can never leak into each other.
 */

export type AdvisorySeverity = "critical" | "warning" | "info";

export interface AdvisoryItem {
  id: string;
  categoryKey: string;
  severity: AdvisorySeverity;
  title: string;
  detail?: string;
  /** Actionable next step shown above the technical fold. */
  suggestion?: string;
  /** Raw command / stderr / response body, hidden behind "技术详情". */
  technicalDetails?: string;
  actionLabel?: string;
  onAction?: () => void;
  /** Stable dedup key; defaults to `categoryKey`. Dismissed keys never return. */
  dedupKey?: string;
  count: number;
  createdAt: number;
  turnIndex?: number;
}

export interface AdvisorySnapshot {
  items: AdvisoryItem[];
  notificationsEnabled: boolean;
  mutedCategories: string[];
  activeToast: AdvisoryItem | null;
  toastPaused: boolean;
}

export interface AdvisoryStoreOptions {
  toastDurationMs?: number;
  now?: () => number;
  load?: (key: string) => string | null;
  save?: (key: string, value: unknown) => void;
}

export const ADVISORY_NOTIFICATIONS_KEY = "advisory_notifications_enabled";
export const ADVISORY_MUTED_KEY = "advisory_muted_categories";
export const ADVISORY_DISMISSED_KEY = "advisory_dismissed_keys";
/** Bounded so a long-lived window never grows the persisted key set forever. */
export const ADVISORY_DISMISSED_LIMIT = 64;
export const ADVISORY_HOVER_BRIDGE_MS = 150;
export const ADVISORY_TOAST_MS = 3000;

export function advisoryRank(severity: AdvisorySeverity): number {
  switch (severity) {
    case "critical":
      return 0;
    case "warning":
      return 1;
    default:
      return 2;
  }
}

export function advisoryLabel(severity: AdvisorySeverity): string {
  switch (severity) {
    case "critical":
      return "严重警告";
    case "warning":
      return "一般提醒";
    default:
      return "建议提示";
  }
}

export function advisoryColorToken(severity: AdvisorySeverity): string {
  switch (severity) {
    case "critical":
      return "var(--lunac-danger)";
    case "warning":
      return "var(--lunac-warning)";
    default:
      return "var(--lunac-success)";
  }
}

/**
 * Stable dedup key for one advisory. Dismissing a key permanently silences that
 * exact notification, so the same popup can never reappear on the next turn.
 */
export function advisoryDedupKey(
  item: Pick<AdvisoryItem, "id" | "categoryKey"> & { dedupKey?: string },
): string {
  return (item.dedupKey ?? "").trim() || item.categoryKey || item.id;
}

export function mergeAdvisory(existing: AdvisoryItem, newer: AdvisoryItem): AdvisoryItem {
  return {
    id: existing.id,
    categoryKey: existing.categoryKey,
    severity: newer.severity,
    title: newer.title,
    detail: newer.detail,
    suggestion: newer.suggestion ?? existing.suggestion,
    technicalDetails: newer.technicalDetails ?? existing.technicalDetails,
    actionLabel: newer.actionLabel ?? existing.actionLabel,
    onAction: newer.onAction ?? existing.onAction,
    dedupKey: newer.dedupKey ?? existing.dedupKey,
    count: existing.count + 1,
    createdAt: existing.createdAt,
    turnIndex: newer.turnIndex ?? existing.turnIndex,
  };
}

/* -------------------------------------------------------------------------- */
/* 自举自更新提醒（本地源码已更新 → 一键热更新）                                 */
/* -------------------------------------------------------------------------- */

export const SELF_HOT_UPDATE_CATEGORY = "self_hot_update";
/** 一键热更新的进度 / 结果反馈（与上面那条提醒分开，互不覆盖）。 */
export const SELF_HOT_UPDATE_PROGRESS_CATEGORY = "self_hot_update_progress";

export interface SelfHotUpdateTiersView {
  renderer: boolean;
  daemon: boolean;
  main: boolean;
}

export interface SelfHotUpdateSnapshotView {
  found: boolean;
  sourceDir?: string | null;
  sourceCommit?: string | null;
  dirty?: boolean;
  hasUpdate: boolean;
  tiers: SelfHotUpdateTiersView;
  running?: boolean;
  phase?: string;
  lastError?: string | null;
}

export interface SelfHotUpdateRunOutcome {
  ok?: boolean;
  needsRestartForMain?: boolean;
  tiers?: SelfHotUpdateTiersView;
  lastError?: string | null;
}

/** 层级中文标签：前端热切 / 后端热换 / 含主进程改动。 */
export function selfHotUpdateTierLabels(tiers: SelfHotUpdateTiersView): string[] {
  const labels: string[] = [];
  if (tiers.renderer) {
    labels.push("前端热切");
  }
  if (tiers.daemon) {
    labels.push("后端热换");
  }
  if (tiers.main) {
    labels.push("含主进程改动");
  }
  return labels;
}

/**
 * 去重键：源码提交 + 工作树状态 + 变更层级。同一提交反复检查只会提醒一次。
 */
export function selfHotUpdateDedupKey(snapshot: SelfHotUpdateSnapshotView): string {
  const tiers = `${snapshot.tiers.renderer ? 1 : 0}${snapshot.tiers.daemon ? 1 : 0}${
    snapshot.tiers.main ? 1 : 0
  }`;
  return [
    SELF_HOT_UPDATE_CATEGORY,
    snapshot.sourceCommit ?? "unknown",
    snapshot.dirty ? "dirty" : "clean",
    tiers,
  ].join(":");
}

export type AdvisoryInput = Omit<AdvisoryItem, "count" | "createdAt"> &
  Partial<Pick<AdvisoryItem, "count" | "createdAt">>;

/** 从快照构造那条「检测到本地源码已更新」提醒；不该提醒时返回 `null`。 */
export function selfHotUpdateAdvisory(
  snapshot: SelfHotUpdateSnapshotView,
  onAction?: () => void,
): AdvisoryInput | null {
  if (!snapshot.hasUpdate || snapshot.running) {
    return null;
  }
  const labels = selfHotUpdateTierLabels(snapshot.tiers);
  const commit = snapshot.sourceCommit ? ` ${snapshot.sourceCommit}` : "";
  const dirty = snapshot.dirty ? "（含未提交改动）" : "";
  const detail = labels.length
    ? `本地源码已推进到${commit}${dirty}，受影响层级：${labels.join(" / ")}。`
    : `本地源码已推进到${commit}${dirty}。`;
  return {
    id: SELF_HOT_UPDATE_CATEGORY,
    categoryKey: SELF_HOT_UPDATE_CATEGORY,
    severity: "info",
    title: "检测到本地源码已更新",
    detail,
    suggestion: "点击下方按钮即可一键编译并热更新到当前运行态。",
    actionLabel: "一键热更新",
    onAction,
    dedupKey: selfHotUpdateDedupKey(snapshot),
  };
}

/**
 * 把快照推送进通知中心（带去重）。返回是否真的推送了新提醒。
 *
 * 去重口径：通知中心里已有的同类别条目 + 相同 `dedupKey` 视为同一提交，
 * 静默跳过，避免每轮 Agent 结束都弹一次。
 */
export function notifySelfHotUpdate(
  store: Pick<AdvisoryStore, "itemsView" | "push">,
  snapshot: SelfHotUpdateSnapshotView,
  trigger?: () => void,
): boolean {
  const item = selfHotUpdateAdvisory(snapshot, trigger);
  if (!item) {
    return false;
  }
  const key = advisoryDedupKey({
    id: item.id,
    categoryKey: item.categoryKey,
    dedupKey: item.dedupKey,
  });
  const existing = store.itemsView.find(
    (entry) => entry.categoryKey === SELF_HOT_UPDATE_CATEGORY,
  );
  if (existing && advisoryDedupKey(existing) === key) {
    return false;
  }
  store.push(item);
  // `push` 会静默跳过用户已忽略的 dedupKey；据此如实回答「有没有真的推一条」。
  const settled = store.itemsView.find(
    (entry) => entry.categoryKey === SELF_HOT_UPDATE_CATEGORY,
  );
  return Boolean(settled) && advisoryDedupKey(settled!) === key;
}

/** 一键热更新的进度 / 结果反馈（开始、完成、失败）。 */
export function selfHotUpdateProgressAdvisory(
  input: { stage: "running" | "done" | "failed"; outcome?: SelfHotUpdateRunOutcome | null },
): AdvisoryInput {
  const { stage, outcome } = input;
  if (stage === "running") {
    return {
      id: SELF_HOT_UPDATE_PROGRESS_CATEGORY,
      categoryKey: SELF_HOT_UPDATE_PROGRESS_CATEGORY,
      severity: "info",
      title: "正在编译并热更新本地源码",
      detail: "前端产物与后端二进制会在空闲时自动生效，不会打断当前对话。",
      dedupKey: `${SELF_HOT_UPDATE_PROGRESS_CATEGORY}:running`,
    };
  }
  if (stage === "failed") {
    const reason = outcome?.lastError ? `（${outcome.lastError}）` : "";
    return {
      id: SELF_HOT_UPDATE_PROGRESS_CATEGORY,
      categoryKey: SELF_HOT_UPDATE_PROGRESS_CATEGORY,
      severity: "warning",
      title: "一键热更新未完成",
      detail: `编译或推送失败${reason}，当前运行态未受影响。`,
      suggestion: "确认源码仓库可编译后重试，或查看自举页面的日志尾部。",
      dedupKey: `${SELF_HOT_UPDATE_PROGRESS_CATEGORY}:failed`,
    };
  }
  const labels = outcome?.tiers ? selfHotUpdateTierLabels(outcome.tiers) : [];
  const scope = labels.length ? labels.join(" / ") : "前端与后端";
  const restart = outcome?.needsRestartForMain
    ? "前端与后端已热切；主进程 / preload 改动需要重启 Lunac 覆盖 app.asar 才生效。"
    : "已推送到当前离线运行态，空闲时自动切换。";
  return {
    id: SELF_HOT_UPDATE_PROGRESS_CATEGORY,
    categoryKey: SELF_HOT_UPDATE_PROGRESS_CATEGORY,
    severity: "info",
    title: "一键热更新已完成",
    detail: `本次推送层级：${scope}。${restart}`,
    dedupKey: `${SELF_HOT_UPDATE_PROGRESS_CATEGORY}:done`,
  };
}

/**
 * 用户点击「一键热更新」后的完整流程：进度反馈 → 触发主进程 → 结果反馈。
 * `trigger` 由调用方注入（渲染层传 `window.lunac.triggerSelfHotUpdate`）。
 */
export async function runSelfHotUpdateFromAdvisory(
  store: Pick<AdvisoryStore, "push">,
  trigger: () => Promise<SelfHotUpdateRunOutcome | null>,
): Promise<SelfHotUpdateRunOutcome | null> {
  store.push(selfHotUpdateProgressAdvisory({ stage: "running" }));
  let outcome: SelfHotUpdateRunOutcome | null = null;
  try {
    outcome = await trigger();
  } catch (error) {
    store.push(
      selfHotUpdateProgressAdvisory({
        stage: "failed",
        outcome: { lastError: error instanceof Error ? error.message : String(error) },
      }),
    );
    return null;
  }
  if (outcome?.ok) {
    store.push(selfHotUpdateProgressAdvisory({ stage: "done", outcome }));
  } else {
    store.push(selfHotUpdateProgressAdvisory({ stage: "failed", outcome }));
  }
  return outcome;
}

export class AdvisoryStore {
  private readonly toastDurationMs: number;
  private readonly now: () => number;
  private readonly load?: (key: string) => string | null;
  private readonly save?: (key: string, value: unknown) => void;
  private readonly listeners = new Set<() => void>();
  private items: AdvisoryItem[] = [];
  private notificationsEnabled = true;
  private readonly muted = new Set<string>();
  /** Dedup keys the user already dismissed, oldest first. */
  private readonly dismissed: string[] = [];
  private toast: AdvisoryItem | null = null;
  private toastTimer: ReturnType<typeof setTimeout> | null = null;
  private toastLeftMs: number;
  private toastStartedAt = 0;
  private snapshot: AdvisorySnapshot;

  constructor(options: AdvisoryStoreOptions = {}) {
    this.toastDurationMs = options.toastDurationMs ?? ADVISORY_TOAST_MS;
    this.now = options.now ?? (() => Date.now());
    this.load = options.load;
    this.save = options.save;
    this.toastLeftMs = this.toastDurationMs;
    this.restore();
    this.snapshot = this.buildSnapshot();
  }

  getSnapshot = (): AdvisorySnapshot => this.snapshot;

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  get itemsView(): readonly AdvisoryItem[] {
    return this.items;
  }

  get mutedCategories(): ReadonlySet<string> {
    return this.muted;
  }

  /** Every dismissed dedup key; a key in here never pops up again. */
  get dismissedKeys(): readonly string[] {
    return this.dismissed;
  }

  isDismissed(key: string): boolean {
    return Boolean(key) && this.dismissed.includes(key);
  }

  get highestSeverity(): AdvisorySeverity | null {
    let highest: AdvisorySeverity | null = null;
    for (const item of this.items) {
      if (highest === null || advisoryRank(item.severity) < advisoryRank(highest)) {
        highest = item.severity;
      }
    }
    return highest;
  }

  countFor(severity: AdvisorySeverity): number {
    return this.items.filter((item) => item.severity === severity).length;
  }

  push(item: Omit<AdvisoryItem, "count" | "createdAt"> & Partial<Pick<AdvisoryItem, "count" | "createdAt">>): void {
    const incoming: AdvisoryItem = {
      ...item,
      count: item.count ?? 1,
      createdAt: item.createdAt ?? this.now(),
    };
    const dedupKey = advisoryDedupKey(incoming);
    // A dismissed notification stays silent: the same key never comes back.
    if (this.isDismissed(dedupKey)) {
      return;
    }
    // Muted categories still land in the history list (the pill badge and the
    // 全部提醒 table stay truthful); only the 3s toast is suppressed.
    const index = this.items.findIndex((existing) => existing.categoryKey === incoming.categoryKey);
    if (index >= 0) {
      this.items[index] = mergeAdvisory(this.items[index], incoming);
    } else {
      this.items.push(incoming);
    }
    this.sort();
    if (this.notificationsEnabled && !this.muted.has(incoming.categoryKey)) {
      this.startToast(this.firstOf(incoming.categoryKey));
    }
    this.commit();
  }

  muteCategory(categoryKey: string): void {
    if (!categoryKey || this.muted.has(categoryKey)) {
      return;
    }
    this.muted.add(categoryKey);
    this.persist(ADVISORY_MUTED_KEY, [...this.muted]);
    for (const item of this.items.filter((entry) => entry.categoryKey === categoryKey)) {
      this.rememberDismissed(advisoryDedupKey(item));
    }
    if (this.toast?.categoryKey === categoryKey) {
      this.clearToast();
    }
    this.commit();
  }

  unmuteCategory(categoryKey: string): void {
    if (!this.muted.delete(categoryKey)) {
      return;
    }
    this.persist(ADVISORY_MUTED_KEY, [...this.muted]);
    this.commit();
  }

  setNotificationsEnabled(enabled: boolean): void {
    if (this.notificationsEnabled === enabled) {
      return;
    }
    this.notificationsEnabled = enabled;
    this.persist(ADVISORY_NOTIFICATIONS_KEY, enabled);
    if (!enabled) {
      this.clearToast();
    }
    this.commit();
  }

  dismiss(id: string): void {
    const removed = this.items.filter((item) => item.id === id);
    if (removed.length === 0) {
      return;
    }
    this.items = this.items.filter((item) => item.id !== id);
    for (const item of removed) {
      this.rememberDismissed(advisoryDedupKey(item));
    }
    if (this.toast && removed.some((item) => item.id === this.toast!.id)) {
      this.clearToast();
    }
    this.commit();
  }

  /**
   * Removes the item matching `key` (dedup key, category key or id) so the
   * header pill badge drops in lockstep with the dismissed banner.
   */
  dismissKey(key: string): void {
    const target = key.trim();
    if (!target) {
      return;
    }
    const match = this.items.find(
      (item) =>
        item.id === target ||
        item.categoryKey === target ||
        advisoryDedupKey(item) === target,
    );
    if (!match) {
      this.rememberDismissed(target);
      this.commit();
      return;
    }
    this.dismiss(match.id);
  }

  dismissToast(): void {
    if (!this.toast) {
      return;
    }
    this.rememberDismissed(advisoryDedupKey(this.toast));
    this.clearToast();
    this.commit();
  }

  clearAll(): void {
    if (this.items.length === 0 && !this.toast) {
      return;
    }
    this.items = [];
    this.clearToast();
    this.commit();
  }

  pauseToastTimer(): void {
    if (!this.toast || !this.toastTimer) {
      return;
    }
    clearTimeout(this.toastTimer);
    this.toastTimer = null;
    const now = this.now();
    this.toastLeftMs = Math.max(0, this.toastLeftMs - (now - this.toastStartedAt));
    this.commit();
  }

  resumeToastTimer(): void {
    if (!this.toast || this.toastTimer) {
      return;
    }
    if (this.toastLeftMs <= 0) {
      this.toastLeftMs = 0;
      this.dismissToast();
      return;
    }
    this.toastStartedAt = this.now();
    this.toastTimer = setTimeout(() => this.dismissToast(), this.toastLeftMs);
    this.commit();
  }

  dispose(): void {
    this.clearToast();
    this.listeners.clear();
  }

  private firstOf(categoryKey: string): AdvisoryItem {
    return (
      this.items.find((item) => item.categoryKey === categoryKey) ??
      this.items[this.items.length - 1]
    );
  }

  private sort(): void {
    this.items.sort((left, right) => {
      const bySeverity = advisoryRank(left.severity) - advisoryRank(right.severity);
      return bySeverity !== 0 ? bySeverity : right.createdAt - left.createdAt;
    });
  }

  private rememberDismissed(key: string): void {
    if (!key || this.dismissed.includes(key)) {
      return;
    }
    this.dismissed.push(key);
    while (this.dismissed.length > ADVISORY_DISMISSED_LIMIT) {
      this.dismissed.shift();
    }
    this.persist(ADVISORY_DISMISSED_KEY, [...this.dismissed]);
  }

  private startToast(item: AdvisoryItem): void {
    if (this.toastTimer) {
      clearTimeout(this.toastTimer);
    }
    this.toast = item;
    this.toastLeftMs = this.toastDurationMs;
    this.toastStartedAt = this.now();
    this.toastTimer = setTimeout(() => this.dismissToast(), this.toastDurationMs);
  }

  private clearToast(): void {
    if (this.toastTimer) {
      clearTimeout(this.toastTimer);
      this.toastTimer = null;
    }
    this.toast = null;
    this.toastLeftMs = this.toastDurationMs;
  }

  private restore(): void {
    const rawEnabled = this.read(ADVISORY_NOTIFICATIONS_KEY);
    if (rawEnabled !== null) {
      this.notificationsEnabled = rawEnabled !== "false";
    }
    const rawDismissed = this.read(ADVISORY_DISMISSED_KEY);
    if (rawDismissed) {
      try {
        const decoded: unknown = JSON.parse(rawDismissed);
        if (Array.isArray(decoded)) {
          for (const entry of decoded) {
            if (typeof entry === "string" && entry && !this.dismissed.includes(entry)) {
              this.dismissed.push(entry);
            }
          }
          while (this.dismissed.length > ADVISORY_DISMISSED_LIMIT) {
            this.dismissed.shift();
          }
        }
      } catch {
        // Corrupt persistence must never block the panel.
      }
    }
    const rawMuted = this.read(ADVISORY_MUTED_KEY);
    if (rawMuted) {
      try {
        const decoded: unknown = JSON.parse(rawMuted);
        if (Array.isArray(decoded)) {
          for (const entry of decoded) {
            if (typeof entry === "string" && entry) {
              this.muted.add(entry);
            }
          }
        }
      } catch {
        // Corrupt persistence must never block the panel.
      }
    }
  }

  private read(key: string): string | null {
    return this.load ? this.load(key) : null;
  }

  private persist(key: string, value: unknown): void {
    this.save?.(key, value);
  }

  private commit(): void {
    this.snapshot = this.buildSnapshot();
    for (const listener of this.listeners) {
      listener();
    }
  }

  private buildSnapshot(): AdvisorySnapshot {
    return {
      items: [...this.items],
      notificationsEnabled: this.notificationsEnabled,
      mutedCategories: [...this.muted],
      activeToast: this.toast,
      toastPaused: this.toastTimer === null && this.toast !== null,
    };
  }
}
