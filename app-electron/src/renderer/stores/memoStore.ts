/**
 * 随手便签的跨窗口共享状态（Batch 8 / Memo-1）。
 *
 * 备忘录条目既由工具箱的「随手便签」分页渲染，也要被 Launcher 主搜索命中并
 * 写入，两个窗口在 Electron 里是**独立渲染进程**，`localStorage` 不互通，所以
 * 这里只留一份内存镜像 + 订阅源：写者先落盘（daemon 的 `/api/tools/memo`），
 * 再广播一个 `StorageEvent` 让另一个窗口重新拉取，绝不复制第二份存储逻辑。
 */

import { daemonGetJson, daemonPostJson } from "../api/daemonBridge";

export interface MemoEntry {
  id: string;
  text: string;
  /** 自定义触发关键词：主搜索按它命中这条备忘录。 */
  keywords?: string[];
  tag?: string;
  images?: string[];
  ts?: number;
  /** 置顶条目在列表与搜索结果里排在前面。 */
  pinned?: boolean;
}

export const MEMO_LIST_ROUTE = "/api/tools/memo";
export const MEMO_UPSERT_ROUTE = "/api/tools/memo/upsert";
export const MEMO_DELETE_ROUTE = "/api/tools/memo/delete";
export const MEMO_CLEAR_ROUTE = "/api/tools/memo/clear";

/** Raised whenever any window writes, so the other surface re-reads the list. */
export const MEMO_STORAGE_EVENT = "lunac:memo";

function stringList(value: unknown): string[] | undefined {
  if (!Array.isArray(value)) {
    return undefined;
  }
  const items = value
    .filter((item): item is string => typeof item === "string")
    .map((item) => item.trim())
    .filter(Boolean);
  return items.length > 0 ? items : undefined;
}

/**
 * 自定义关键词：接受 `["a","b"]` 数组或 `"a, b"` 文本，去重后返回。
 * 空结果返回 `undefined`（调用方视为「没有关键词」）。
 */
export function parseMemoKeywords(raw: unknown): string[] | undefined {
  const source = typeof raw === "string" ? raw.split(/[,，;；\s]+/) : raw;
  return stringList(source);
}

/** `{ ok, entries: [...] }` -> a defensive entry list. */
export function normalizeMemoEntries(payload: unknown): MemoEntry[] {
  if (!Array.isArray(payload)) {
    return [];
  }
  const entries: MemoEntry[] = [];
  for (const raw of payload) {
    if (!raw || typeof raw !== "object") {
      continue;
    }
    const row = raw as Record<string, unknown>;
    const text = typeof row.text === "string" ? row.text : "";
    if (!text.trim()) {
      continue;
    }
    entries.push({
      id: typeof row.id === "string" && row.id ? row.id : `memo-${entries.length}-${Date.now()}`,
      text,
      keywords: parseMemoKeywords(row.keywords),
      tag: typeof row.tag === "string" ? row.tag : undefined,
      images: stringList(row.images),
      ts: typeof row.ts === "number" ? row.ts : undefined,
      pinned: row.pinned === true,
    });
  }
  return entries;
}

export async function loadMemoEntries(): Promise<MemoEntry[]> {
  try {
    const payload = await daemonGetJson<{ entries?: unknown }>(MEMO_LIST_ROUTE);
    return normalizeMemoEntries(payload?.entries);
  } catch {
    return [];
  }
}

async function postMemoJson<T>(route: string, body: Record<string, unknown>): Promise<T> {
  return daemonPostJson<T>(route, body);
}

/**
 * 通知同一窗口内的订阅者重新拉取列表。跨窗口不共享内存，两个窗口各自在
 * 挂载 / 重新可见时读一次 daemon，daemon 是唯一的真源。
 */
export function broadcastMemoChange(): void {
  if (typeof window === "undefined" || typeof window.dispatchEvent !== "function") {
    return;
  }
  window.dispatchEvent(new Event(MEMO_STORAGE_EVENT));
}

/** 订阅本窗口的备忘录变更；返回取消订阅函数。 */
export function subscribeMemoChange(callback: () => void): () => void {
  if (typeof window === "undefined" || typeof window.addEventListener !== "function") {
    return () => {};
  }
  window.addEventListener(MEMO_STORAGE_EVENT, callback);
  return () => window.removeEventListener(MEMO_STORAGE_EVENT, callback);
}

/** 新建一条便签（写入 daemon，失败只回报 `false`，绝不抛错）。 */
export async function createMemoEntry(input: {
  text: string;
  keywords?: string[];
  tag?: string;
  pinned?: boolean;
}): Promise<MemoEntry | null> {
  const text = input.text.trim();
  if (!text) {
    return null;
  }
  const entry: MemoEntry = {
    id: `memo-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
    text,
    keywords: parseMemoKeywords(input.keywords),
    tag: input.tag,
    ts: Date.now(),
    pinned: input.pinned === true,
  };
  try {
    await postMemoJson(MEMO_UPSERT_ROUTE, { ...entry });
    return entry;
  } catch {
    return null;
  }
}

/** 主搜索命中判定：关键词（标签）> 标题（首行）> 正文，返回命中权重与摘要。 */
export interface MemoMatch {
  entry: MemoEntry;
  score: number;
  hitField: "keyword" | "title" | "body";
}

export function memoTitle(entry: MemoEntry): string {
  const firstLine = entry.text.split(/\r?\n/).find((line) => line.trim()) ?? entry.text;
  const flat = firstLine.trim();
  return flat.length > 40 ? `${flat.slice(0, 40)}…` : flat || "（空便签）";
}

export function matchMemoEntries(entries: readonly MemoEntry[], query: string): MemoMatch[] {
  const needle = query.trim().toLowerCase();
  if (!needle) {
    return [];
  }
  const matches: MemoMatch[] = [];
  for (const entry of entries) {
    const title = memoTitle(entry).toLowerCase();
    const body = entry.text.toLowerCase();
    const keywords = (entry.keywords ?? []).map((word) => word.toLowerCase());
    if (keywords.some((word) => word === needle || word.includes(needle))) {
      matches.push({ entry, score: 420, hitField: "keyword" });
      continue;
    }
    if (title.includes(needle)) {
      matches.push({ entry, score: 360, hitField: "title" });
      continue;
    }
    if (body.includes(needle)) {
      matches.push({ entry, score: 320, hitField: "body" });
    }
  }
  return matches.sort((left, right) => {
    if ((left.entry.pinned ?? false) !== (right.entry.pinned ?? false)) {
      return left.entry.pinned ? -1 : 1;
    }
    if (right.score !== left.score) {
      return right.score - left.score;
    }
    return (right.entry.ts ?? 0) - (left.entry.ts ?? 0);
  });
}
