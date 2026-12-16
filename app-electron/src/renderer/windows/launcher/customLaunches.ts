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
}

/** 内置「自定义启动」条目：中文、缩写与全拼都能命中。 */
export const CUSTOM_LAUNCH_BUILTIN: LauncherResult = {
  id: CUSTOM_LAUNCH_BUILTIN_ID,
  kind: "action",
  title: "自定义启动",
  subtitle: "新增 / 启动 / 删除自定义启动项",
  keywords: [
    "自定义启动",
    "自定义",
    "zdyqd",
    "zidingyiqidong",
    "custom",
    "launch",
  ],
  score: 320,
};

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
  const id =
    typeof value.id === "string" && value.id.trim()
      ? value.id.trim()
      : `${CUSTOM_LAUNCH_RESULT_PREFIX}${target.toLowerCase()}`;
  return args ? { id, name, target, args } : { id, name, target };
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

/** 新增一条启动项；同名同目标视为同一条，不重复添加。 */
export function addCustomLaunch(
  entries: readonly CustomLaunchEntry[],
  input: { name: string; target: string; args?: string },
): { entries: CustomLaunchEntry[]; added: CustomLaunchEntry | null } {
  const normalized = normalizeEntry({
    id: newCustomLaunchId(input.target),
    name: input.name,
    target: input.target,
    args: input.args,
  });
  if (!normalized) {
    return { entries: [...entries], added: null };
  }
  if (entries.some((entry) => entry.id === normalized.id)) {
    return { entries: [...entries], added: null };
  }
  return { entries: [...entries, normalized], added: normalized };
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
    keywords: [entry.name, entry.target, entry.args ?? ""].filter(Boolean),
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
