/**
 * 主搜索「自定义启动」条目（批次 1）。
 *
 * 用户在搜索栏里输入「自定义启动」/ `zdyqd` / `zidingyiqidong` 命中内置条目，
 * 点开后在轻量面板里新增 / 启动 / 删除自定义启动项（名称 + 目标路径或命令 +
 * 可选参数）。启动项持久化到 `localStorage`，并直接参与主搜索匹配与一键启动。
 *
 * 这里没有主题色：`localStorage` 只存名称 / 路径 / 参数这类用户配置，不承载
 * AI 凭据（见 docs/forbidden.md §禁用 4 第 47 条）。
 */

import type { LauncherResult } from "./ResultList";

export const CUSTOM_LAUNCH_STORAGE_KEY = "lunac.launcher.customLaunches";
export const CUSTOM_LAUNCH_BUILTIN_ID = "builtin:custom-launch";
export const CUSTOM_LAUNCH_RESULT_PREFIX = "custom-launch:";

export interface CustomLaunchEntry {
  id: string;
  name: string;
  /** 目标程序、文件、目录或可执行命令。 */
  target: string;
  /** 可选参数，原样附在目标之后。 */
  args?: string;
  /** 触发关键词（主搜索里命中任意一个即可显示该启动项）。 */
  keywords?: string[];
  /** 启动前等待的毫秒数（0 / 缺省 = 立即启动）。 */
  delayMs?: number;
}

/** 内置「自定义启动」条目：中文、缩写与全拼都能命中。 */
export const CUSTOM_LAUNCH_BUILTIN: LauncherResult = {
  id: CUSTOM_LAUNCH_BUILTIN_ID,
  kind: "action",
  title: "自定义启动",
  subtitle: "打开自定义启动管理面板：新增 / 编辑 / 运行 / 删除",
  keywords: [
    "自定义启动",
    "自定义",
    "ziding",
    "zidingyi",
    "zdyqd",
    "zidingyiqidong",
    "custom",
    "launch",
  ],
  score: 320,
};

/** 关键词输入：逗号（中英文）、分号与换行都能分隔，去重去空。 */
export function parseCustomKeywords(text: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const raw of text.split(/[,，;；\n]/)) {
    const value = raw.trim();
    if (!value) {
      continue;
    }
    const key = value.toLowerCase();
    if (seen.has(key)) {
      continue;
    }
    seen.add(key);
    out.push(value);
  }
  return out;
}

/** 条目里存的关键词；名称与目标不重复塞进来，匹配时另算。 */
export function entryKeywords(entry: CustomLaunchEntry): string[] {
  return entry.keywords ?? [];
}

function safeStorage(): Storage | null {
  try {
    if (typeof localStorage === "undefined") {
      return null;
    }
    return localStorage;
  } catch {
    return null;
  }
}

function normalizeEntry(raw: unknown): CustomLaunchEntry | null {
  if (!raw || typeof raw !== "object") {
    return null;
  }
  const value = raw as Record<string, unknown>;
  const name = typeof value.name === "string" ? value.name.trim() : "";
  const target = typeof value.target === "string" ? value.target.trim() : "";
  if (!name || !target) {
    return null;
  }
  const args = typeof value.args === "string" ? value.args.trim() : "";
  const keywords = Array.isArray(value.keywords)
    ? parseCustomKeywords(
        value.keywords.filter((item): item is string => typeof item === "string").join(","),
      )
    : [];
  const delayRaw = typeof value.delayMs === "number" ? value.delayMs : Number(value.delayMs);
  const delayMs =
    Number.isFinite(delayRaw) && delayRaw > 0 ? Math.min(Math.round(delayRaw), 600_000) : 0;
  const id =
    typeof value.id === "string" && value.id.trim()
      ? value.id.trim()
      : `${CUSTOM_LAUNCH_RESULT_PREFIX}${target.toLowerCase()}`;
  const entry: CustomLaunchEntry = { id, name, target };
  if (args) {
    entry.args = args;
  }
  if (keywords.length > 0) {
    entry.keywords = keywords;
  }
  if (delayMs > 0) {
    entry.delayMs = delayMs;
  }
  return entry;
}

/** 读回全部自定义启动项；损坏的数据一律丢弃。 */
export function loadCustomLaunches(): CustomLaunchEntry[] {
  const storage = safeStorage();
  if (!storage) {
    return [];
  }
  let parsed: unknown = null;
  try {
    const raw = storage.getItem(CUSTOM_LAUNCH_STORAGE_KEY);
    parsed = raw ? JSON.parse(raw) : null;
  } catch {
    return [];
  }
  if (!Array.isArray(parsed)) {
    return [];
  }
  const out: CustomLaunchEntry[] = [];
  for (const item of parsed) {
    const entry = normalizeEntry(item);
    if (entry && !out.some((existing) => existing.id === entry.id)) {
      out.push(entry);
    }
  }
  return out;
}

export function saveCustomLaunches(entries: readonly CustomLaunchEntry[]): void {
  const storage = safeStorage();
  if (!storage) {
    return;
  }
  try {
    storage.setItem(CUSTOM_LAUNCH_STORAGE_KEY, JSON.stringify(entries));
  } catch {
    // 配额或隐私模式拒绝写入时，本次会话内的内存列表仍然可用。
  }
}

export function newCustomLaunchId(target: string): string {
  const slug = target.trim().toLowerCase().replace(/\s+/g, "-");
  return `${CUSTOM_LAUNCH_RESULT_PREFIX}${slug}`;
}

export interface CustomLaunchInput {
  name: string;
  target: string;
  args?: string;
  keywords?: string[];
  delayMs?: number;
}

/** 新增一条启动项；同名同目标视为同一条，不重复添加。 */
export function addCustomLaunch(
  entries: readonly CustomLaunchEntry[],
  input: CustomLaunchInput,
): { entries: CustomLaunchEntry[]; added: CustomLaunchEntry | null } {
  const normalized = normalizeEntry({
    id: newCustomLaunchId(input.target),
    name: input.name,
    target: input.target,
    args: input.args,
    keywords: input.keywords,
    delayMs: input.delayMs,
  });
  if (!normalized) {
    return { entries: [...entries], added: null };
  }
  if (entries.some((entry) => entry.id === normalized.id)) {
    return { entries: [...entries], added: null };
  }
  return { entries: [...entries, normalized], added: normalized };
}

/** 原地替换一条启动项；找不到 id 时原样返回（不新增、不丢数据）。 */
export function updateCustomLaunch(
  entries: readonly CustomLaunchEntry[],
  id: string,
  input: CustomLaunchInput,
): { entries: CustomLaunchEntry[]; updated: CustomLaunchEntry | null } {
  const normalized = normalizeEntry({ id, ...input });
  if (!normalized || !entries.some((entry) => entry.id === id)) {
    return { entries: [...entries], updated: null };
  }
  return {
    entries: entries.map((entry) => (entry.id === id ? normalized : entry)),
    updated: normalized,
  };
}

export function removeCustomLaunch(
  entries: readonly CustomLaunchEntry[],
  id: string,
): CustomLaunchEntry[] {
  return entries.filter((entry) => entry.id !== id);
}

/** 把启动项伪装成主搜索条目，使其直接参与匹配与一键启动。 */
export function customLaunchResult(entry: CustomLaunchEntry): LauncherResult {
  const subtitle = entry.args ? `${entry.target} ${entry.args}` : entry.target;
  return {
    id: entry.id,
    kind: "action",
    title: entry.name,
    subtitle,
    path: entry.target,
    keywords: [
      entry.name,
      entry.target,
      entry.args ?? "",
      ...(entry.keywords ?? []),
    ].filter(Boolean),
    score: 300,
  };
}

export function customLaunchResults(entries: readonly CustomLaunchEntry[]): LauncherResult[] {
  return entries.map(customLaunchResult);
}

/** `true` for rows created by a saved custom launch. */
export function isCustomLaunchResult(id: string): boolean {
  return id.startsWith(CUSTOM_LAUNCH_RESULT_PREFIX);
}
