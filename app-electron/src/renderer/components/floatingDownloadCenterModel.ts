/** 统一下载中心的数据模型 / 归一化 / 合并（与渲染组件分开，避免巨石）。 */

export type DownloadSource = "browser" | "pet" | "market" | "agent";
export type DownloadState = "downloading" | "paused" | "completed" | "failed" | "cancelled";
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
    value === "completed" ||
    value === "failed" ||
    value === "cancelled"
    ? value
    : "downloading";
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
  const entry: UnifiedDownloadEntry = {
    id,
    filename: text(record.filename) || text(record.fileName) || fallbackFilename(url),
    url,
    savePath: text(record.savePath) || text(record.save_path),
    receivedBytes: num(record.receivedBytes ?? record.received_bytes ?? record.downloaded),
    totalBytes: num(record.totalBytes ?? record.total_bytes ?? record.total),
    speedBytesPerSec: num(record.speedBytesPerSec ?? record.speed_bytes_per_sec ?? record.speed),
    state: normalizeState(record.state),
    source: normalizeSource(record.source),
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
  return entry.state === "downloading" || entry.state === "paused";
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
    state === "downloading" ? 0 : state === "paused" ? 1 : 2;
  return merged.sort(
    (a, b) => rank(a.state) - rank(b.state) || b.updatedAt - a.updatedAt,
  );
}
