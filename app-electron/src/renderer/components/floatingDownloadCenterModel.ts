/** 统一下载中心的数据模型 / 归一化 / 合并（与渲染组件分开，避免巨石）。 */

export type DownloadSource = "browser" | "pet" | "market" | "agent";
/**
 * 分类隔离（Wave 5B）：每个下载条目归属唯一 `scope`，下载中心按它分标签，
 * AI 助手侧栏入口只看 `ai`，控制中心 / 独立窗口看全局。
 */
export type DownloadScope = "ai" | "pet" | "tuning" | "app" | "market";
export type DownloadScopeFilter = DownloadScope | "all";
export type DownloadState =
  | "downloading"
  | "queued"
  | "paused"
  | "completed"
  | "failed"
  | "cancelled";
export type DownloadAction =
  | "pause"
  | "resume"
  | "cancel"
  | "reveal"
  | "open"
  | "remove"
  | "clear_completed";

export interface UnifiedDownloadEntry {
  id: string;
  filename: string;
  url: string;
  savePath: string;
  receivedBytes: number;
  totalBytes: number;
  speedBytesPerSec: number;
  state: DownloadState;
  source: DownloadSource;
  scope: DownloadScope;
  createdAt: number;
  updatedAt: number;
  error?: string;
  origin: "electron" | "daemon";
}

export const SOURCE_LABELS: Record<DownloadSource, string> = {
  browser: "浏览器",
  pet: "桌宠",
  market: "插件",
  agent: "AI",
};

export const SCOPE_LABELS: Record<DownloadScope, string> = {
  ai: "AI 助手",
  pet: "桌宠",
  tuning: "调音",
  app: "应用更新",
  market: "市场",
};

/** 分类标签顺序（`全部` 由调用方额外加在最前）。 */
export const DOWNLOAD_SCOPES: readonly DownloadScope[] = [
  "ai",
  "pet",
  "tuning",
  "app",
  "market",
];

/** 独立「全局下载中心」窗口的窗口 kind（与 `windowRoutes` 对齐）。 */
export const DOWNLOAD_CENTER_WINDOW_KIND = "plugin:download-center";
/** 跨窗口一次性初始分类（AI 侧栏 → 独立窗口，同为 file:// 源共享 localStorage）。 */
export const DOWNLOAD_CENTER_SCOPE_HANDOFF_KEY = "lunac.downloadCenter.initialScope";

function num(value: unknown): number {
  const n = typeof value === "number" ? value : Number(value);
  return Number.isFinite(n) && n > 0 ? n : 0;
}

function text(value: unknown): string {
  return typeof value === "string" ? value : "";
}

function normalizeSource(value: unknown): DownloadSource {
  return value === "browser" || value === "pet" || value === "market" || value === "agent"
    ? value
    : "agent";
}

function normalizeState(value: unknown): DownloadState {
  return value === "paused" ||
    value === "queued" ||
    value === "completed" ||
    value === "failed" ||
    value === "cancelled"
    ? value
    : value === "error"
      ? "failed"
      : "downloading";
}

function isScope(value: unknown): value is DownloadScope {
  return (
    value === "ai" ||
    value === "pet" ||
    value === "tuning" ||
    value === "app" ||
    value === "market"
  );
}

/**
 * 分类归一化：后端显式带了合法 `scope` 就用它；否则按 `source` / `id` /
 * 文件名 / URL 里的关键词推断（历史条目全部向后兼容，不会掉进「无分类」）。
 */
export function inferDownloadScope(
  rawScope: unknown,
  source: DownloadSource,
  id: string,
  filename: string,
  url: string,
): DownloadScope {
  if (isScope(rawScope)) {
    return rawScope;
  }
  const haystack = `${id} ${filename} ${url}`.toLowerCase();
  if (source === "market" || /market|\.lpkg\b|plugin[-_ ]?install/.test(haystack)) {
    return "market";
  }
  if (source === "pet" || /\bpet\b|pet[-_ ]|live2d|voice[-_ ]?model/.test(haystack)) {
    return "pet";
  }
  if (/tuning|eapo|dsp|audio[-_ ]?engine|equalizer/.test(haystack)) {
    return "tuning";
  }
  if (/update|installer|lunac[-_ ]?\d|setup[-_ ]?x64/.test(haystack)) {
    return "app";
  }
  return "ai";
}

function fallbackFilename(url: string): string {
  try {
    const parsed = new URL(url);
    const last = parsed.pathname.split("/").filter(Boolean).pop();
    return last || "download.bin";
  } catch {
    return "download.bin";
  }
}

/** 接受主进程 camelCase 与 daemon 聚合接口字段（同时兼容 snake_case）。 */
export function normalizeDownloadEntry(
  raw: unknown,
  origin: "electron" | "daemon",
): UnifiedDownloadEntry | null {
  if (!raw || typeof raw !== "object") {
    return null;
  }
  const record = raw as Record<string, unknown>;
  const id = text(record.id).trim();
  if (!id) {
    return null;
  }
  const url = text(record.url);
  const now = Date.now();
  const filename =
    text(record.filename) || text(record.fileName) || fallbackFilename(url);
  const source = normalizeSource(record.source);
  const entry: UnifiedDownloadEntry = {
    id,
    filename,
    url,
    savePath: text(record.savePath) || text(record.save_path),
    receivedBytes: num(record.receivedBytes ?? record.received_bytes ?? record.downloaded),
    totalBytes: num(record.totalBytes ?? record.total_bytes ?? record.total),
    speedBytesPerSec: num(record.speedBytesPerSec ?? record.speed_bytes_per_sec ?? record.speed),
    state: normalizeState(record.state),
    source,
    scope: inferDownloadScope(record.scope, source, id, filename, url),
    createdAt: num(record.createdAt ?? record.created_at) || now,
    updatedAt: num(record.updatedAt ?? record.updated_at) || now,
    origin,
  };
  if (typeof record.error === "string" && record.error.trim()) {
    entry.error = record.error.trim();
  }
  return entry;
}

export function daemonList(payload: unknown): unknown[] {
  if (Array.isArray(payload)) {
    return payload;
  }
  if (payload && typeof payload === "object") {
    const record = payload as Record<string, unknown>;
    if (Array.isArray(record.downloads)) {
      return record.downloads;
    }
    if (Array.isArray(record.entries)) {
      return record.entries;
    }
  }
  return [];
}

export function isActive(entry: UnifiedDownloadEntry): boolean {
  return (
    entry.state === "downloading" || entry.state === "queued" || entry.state === "paused"
  );
}

/** 失败任务：需要在浮窗里提醒用户重试，因此算「有任务」。 */
export function isFailed(entry: UnifiedDownloadEntry): boolean {
  return entry.state === "failed";
}

/**
 * 右下角浮窗是否该出现：只有进行中（downloading / queued / paused）或失败
 * 任务存在时才显示，其余情况（空闲 / 仅已完成 / 仅已取消）彻底隐藏。
 */
export function hasLiveDownloads(entries: readonly UnifiedDownloadEntry[]): boolean {
  return entries.some((entry) => isActive(entry) || isFailed(entry));
}

export function filterDownloadsByScope(
  entries: readonly UnifiedDownloadEntry[],
  scope: DownloadScopeFilter,
): UnifiedDownloadEntry[] {
  return scope === "all" ? [...entries] : entries.filter((entry) => entry.scope === scope);
}

/** 读取并消费「AI 侧栏 → 独立下载中心」的一次性初始分类。 */
export function consumeDownloadCenterScopeHandoff(): DownloadScopeFilter | null {
  try {
    if (typeof window === "undefined" || !window.localStorage) {
      return null;
    }
    const raw = window.localStorage.getItem(DOWNLOAD_CENTER_SCOPE_HANDOFF_KEY);
    window.localStorage.removeItem(DOWNLOAD_CENTER_SCOPE_HANDOFF_KEY);
    if (raw === "all" || isScope(raw)) {
      return raw;
    }
  } catch {
    // 隐私模式 / 存储被禁用：退回默认分类。
  }
  return null;
}

/** 打开独立「全局下载中心」窗口（可选带上初始分类）。 */
export function openDownloadCenterWindow(scope: DownloadScopeFilter = "all"): void {
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      if (scope === "all") {
        window.localStorage.removeItem(DOWNLOAD_CENTER_SCOPE_HANDOFF_KEY);
      } else {
        window.localStorage.setItem(DOWNLOAD_CENTER_SCOPE_HANDOFF_KEY, scope);
      }
    }
  } catch {
    // 存储不可用时仍然开窗，只是回到「全部」。
  }
  void window.lunac?.openWindow?.(DOWNLOAD_CENTER_WINDOW_KIND)?.catch?.(() => undefined);
}

export function buildUnifiedDownloads(
  electron: readonly UnifiedDownloadEntry[],
  daemon: readonly UnifiedDownloadEntry[],
): UnifiedDownloadEntry[] {
  const seen = new Set<string>();
  const merged: UnifiedDownloadEntry[] = [];
  for (const entry of [...electron, ...daemon]) {
    const key = `${entry.origin}:${entry.id}`;
    if (seen.has(key)) {
      continue;
    }
    seen.add(key);
    merged.push(entry);
  }
  const rank = (state: DownloadState) =>
    state === "downloading" ? 0 : state === "queued" ? 1 : state === "paused" ? 2 : 3;
  return merged.sort(
    (a, b) => rank(a.state) - rank(b.state) || b.updatedAt - a.updatedAt,
  );
}
