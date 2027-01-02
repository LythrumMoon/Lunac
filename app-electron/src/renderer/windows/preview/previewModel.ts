/**
 * Pure preview-workspace model: tab bookkeeping (`visiblePreviewTabs`),
 * workspace path helpers, the persisted tab state codec and the tree-width
 * clamp. No React, no DOM.
 */

import type { ChangeReviewLine, UniversalSearchSideChat } from "../../components/UniversalSearch";
import { isPathInsideWorkspace } from "../chat/ChatStream";
import { computeLineDiff, diffHunkRanges } from "./MonacoDiffView";
import type { PreviewTab, PreviewTabKind } from "./TabBar";
import type { WorkstationRailTab } from "./WorkstationRail";
import {
  PREVIEW_TREE_WIDTH_KEY,
  TREE_DEFAULT_WIDTH,
  TREE_MAX_WIDTH,
  TREE_MIN_WIDTH,
  WORKSPACE_TAB,
  WORKTREE_TAB,
  previewTabKind,
  type PreviewTabState,
  type PreviewTerminalTab,
} from "./previewTypes";

/** 工作站内当前激活的标签页对应的磁吸栏入口；非磁吸栏标签（侧对话等）为 null。 */
export function workstationRailTabOf(
  tab: PreviewTab | null | undefined,
): WorkstationRailTab | null {
  if (!tab) {
    return null;
  }
  const kind = previewTabKind(tab);
  if (kind === "context" || kind === "knowledge" || kind === "memory") {
    return kind;
  }
  if (kind === "file" || kind === "url" || kind === "review" || kind === "workspace") {
    return "files";
  }
  return null;
}

const ALLOWED_KINDS: PreviewTabKind[] = ["workspace", "file", "app", "url", "computer-use"];

/** Open the single 并行 tab: reuse the existing one when present. */
export function withWorktreeTab(tabs: readonly PreviewTab[]): PreviewTab[] {
  if (tabs.some((tab) => tab.id === WORKTREE_TAB.id)) {
    return tabs.map((tab) => ({ ...tab }));
  }
  return [...tabs.map((tab) => ({ ...tab })), { ...WORKTREE_TAB }];
}

/**
 * The tab strip never shows the 工作区 placeholder next to real work: as soon as
 * one file / diff / terminal / computer-use tab exists it retires, and it comes
 * back the moment the strip would otherwise be empty.
 */
export function visiblePreviewTabs(tabs: readonly PreviewTab[]): PreviewTab[] {
  const real = tabs.filter((tab) => tab.kind !== "workspace").map((tab) => ({ ...tab }));
  return real.length > 0 ? real : [{ ...WORKSPACE_TAB }];
}

/* Stable store fallbacks for the optional side-chat controller: the tab strip
   subscribes to its running flag without re-creating a store each render. */
export const noopSubscribe = () => () => {};
export const sideChatRunningSnapshot = () => false;
/** Empty-store fallback for the active side-chat session id (stable, no allocation). */
export const noSideChatSessionSnapshot = () => "";
/** Empty session list for the no-side-chat store fallback (stable identity). */
export const sideChatSessionsSnapshot = () => EMPTY_SIDE_CHAT_SESSIONS;
const EMPTY_SIDE_CHAT_SESSIONS: readonly UniversalSearchSideChat[] = [];

/** Parent directory of a workspace path, used by the 新建文件 menu entry. */
export function parentDirectory(path: string): string {
  const normalized = path.replace(/\\/g, "/");
  const index = normalized.lastIndexOf("/");
  return index > 0 ? normalized.slice(0, index) : normalized;
}

/** Rebuild both sides of a change_review file from its numbered lines. */
export function reviewTexts(lines: readonly ChangeReviewLine[]): {
  original: string;
  modified: string;
} {
  const original: string[] = [];
  const modified: string[] = [];
  for (const line of lines) {
    if (typeof line.oldLine === "number") {
      original.push(line.text ?? "");
    }
    if (typeof line.newLine === "number") {
      modified.push(line.text ?? "");
    }
  }
  return { original: original.join("\n"), modified: modified.join("\n") };
}

/**
 * Trae-style hunk rejection: drop one changed block from `modified`, keeping the
 * original lines in its place. Returns null when the hunk index is out of range.
 */
export function rejectHunk(
  original: string,
  modified: string,
  index: number,
): string | null {
  const rows = computeLineDiff(original, modified);
  const range = diffHunkRanges(rows)[index];
  if (!range) {
    return null;
  }
  const next: string[] = [];
  rows.forEach((row, position) => {
    const inside = position >= range.start && position <= range.end;
    if (!inside) {
      const text = row.left ?? row.right;
      if (text !== undefined) {
        next.push(text);
      }
      return;
    }
    if (row.kind === "del" && row.left !== undefined) {
      next.push(row.left);
    }
  });
  return next.join("\n");
}

/** Deterministic tab id for one absolute file path. */
export function previewFileTabId(path: string): string {
  return `file:${path.replace(/\\/g, "/").toLowerCase()}`;
}

/**
 * Absolute, cross-drive path test. Out-of-workspace attachments arrive as
 * `D:\Pictures\IMG_0044.JPG`, so a workspace-relative check would reject them.
 */
export function isAbsoluteTarget(path: string): boolean {
  const value = (path ?? "").trim();
  return /^[a-zA-Z]:[\\/]/.test(value) || /^\\\\/.test(value) || value.startsWith("/");
}

/**
 * Whether `path` lives inside `root`. Used only for orientation (the tree is
 * never modified); an out-of-workspace file still opens as its own tab.
 */
export function isPathInsideRoot(path: string, root: string): boolean {
  return isPathInsideWorkspace(path, root);
}

/**
 * Resolve a worktree-relative conflict path against the active workspace. The
 * three-way merge reports paths with `/` separators, so they must become
 * absolute before the preview can open them.
 */
export function resolveWorkspaceRelativePath(path: string, root: string): string {
  const value = (path ?? "").trim();
  if (!value || isAbsoluteTarget(value)) {
    return value;
  }
  const base = (root ?? "").trim().replace(/[\\/]+$/, "");
  if (!base) {
    return value;
  }
  return `${base}/${value.replace(/^[\\/]+/, "")}`;
}

/**
 * Batch 1: a workspace-relative target (`app-electron/dist/main/petWindow.js`)
 * used to reach `isPathInsideWorkspace` unresolved and trigger a false
 * “不在当前工作区内” prompt. Relative, non-escaping targets are joined to the
 * root first; `..` escapes stay untouched so the prompt still fires.
 */
export function qualifiesAsWorkspaceRelative(target: string, root: string): boolean {
  const value = (target ?? "").trim();
  if (!value || !root.trim() || isAbsoluteTarget(value)) {
    return false;
  }
  const segments = value.split(/[\\/]+/);
  return !segments.includes("..");
}

/**
 * Folder handed to the OS "reveal in explorer" call: the file's parent, so
 * `打开文件目录` lands in the directory instead of selecting the file.
 */
export function revealDirectoryOf(path: string): string {
  const normalized = path.replace(/\\/g, "/").replace(/\/+$/, "");
  const index = normalized.lastIndexOf("/");
  if (index <= 0) {
    return normalized;
  }
  // Keep a Windows drive root (`D:`) usable after the split.
  return normalized.slice(0, index);
}

function isPreviewTab(value: unknown): value is PreviewTab {
  if (typeof value !== "object" || value === null) {
    return false;
  }
  const record = value as Record<string, unknown>;
  return (
    typeof record.id === "string" &&
    record.id.length > 0 &&
    typeof record.title === "string" &&
    typeof record.kind === "string" &&
    ALLOWED_KINDS.includes(record.kind as PreviewTabKind)
  );
}

/** Encode only rebuildable tabs; workspace is always present. */
export function encodePreviewState(tabs: readonly PreviewTab[], active: string): PreviewTabState {
  const persistable: PreviewTab[] = [];
  for (const tab of tabs) {
    if (!ALLOWED_KINDS.includes(tab.kind)) {
      continue;
    }
    // M9: the worktree monitor is live daemon state, never restored from disk.
    if (tab.kind === "app" && tab.target === WORKTREE_TAB.target) {
      continue;
    }
    persistable.push({
      id: tab.id,
      title: tab.title,
      kind: tab.kind,
      target: tab.target ?? "",
    });
  }
  if (!persistable.some((tab) => tab.kind === "workspace")) {
    persistable.unshift({ ...WORKSPACE_TAB });
  }
  const resolved = persistable.some((tab) => tab.id === active) ? active : persistable[0].id;
  return { tabs: persistable, active: resolved };
}

/** Decode saved state, dropping corrupt entries and restoring workspace. */
export function decodePreviewState(value: unknown): PreviewTabState {
  let raw: unknown = value;
  if (typeof value === "string") {
    try {
      raw = JSON.parse(value);
    } catch {
      return { tabs: [{ ...WORKSPACE_TAB }], active: WORKSPACE_TAB.id };
    }
  }
  if (typeof raw !== "object" || raw === null) {
    return { tabs: [{ ...WORKSPACE_TAB }], active: WORKSPACE_TAB.id };
  }
  const record = raw as { tabs?: unknown; active?: unknown };
  const tabs = Array.isArray(record.tabs)
    ? record.tabs
        .filter(isPreviewTab)
        // Legacy terminal tabs from an older workspace layout always open the
        // bottom drawer, never a file tab.
        .filter((tab) => !(tab.kind === "app" && tab.target === "terminal"))
        // M9 worktree monitor state is rebuilt from the daemon each mount.
        .filter((tab) => !(tab.kind === "app" && tab.target === WORKTREE_TAB.target))
    : [];
  if (tabs.length === 0) {
    return { tabs: [{ ...WORKSPACE_TAB }], active: WORKSPACE_TAB.id };
  }
  if (!tabs.some((tab) => tab.kind === "workspace")) {
    tabs.unshift({ ...WORKSPACE_TAB });
  }
  const active =
    typeof record.active === "string" && tabs.some((tab) => tab.id === record.active)
      ? record.active
      : tabs[0].id;
  return { tabs: tabs.map((tab) => ({ ...tab })), active };
}

export function loadStored(key: string): PreviewTabState | null {
  if (typeof window === "undefined") {
    return null;
  }
  try {
    const raw = window.localStorage.getItem(key);
    return raw ? decodePreviewState(raw) : null;
  } catch {
    return null;
  }
}

export function saveStored(key: string, state: PreviewTabState): void {
  if (typeof window === "undefined") {
    return;
  }
  try {
    window.localStorage.setItem(key, JSON.stringify(encodePreviewState(state.tabs, state.active)));
  } catch {
    // Storage may be disabled; the in-memory state still works.
  }
}

export function clampTreeWidth(value: unknown): number {
  const numeric = typeof value === "number" ? value : Number(value);
  if (!Number.isFinite(numeric)) {
    return TREE_DEFAULT_WIDTH;
  }
  return Math.min(TREE_MAX_WIDTH, Math.max(TREE_MIN_WIDTH, Math.round(numeric)));
}

export function readStoredTreeWidth(): number {
  if (typeof window === "undefined") {
    return TREE_DEFAULT_WIDTH;
  }
  try {
    const raw = window.localStorage.getItem(PREVIEW_TREE_WIDTH_KEY);
    return raw === null ? TREE_DEFAULT_WIDTH : clampTreeWidth(raw);
  } catch {
    return TREE_DEFAULT_WIDTH;
  }
}

export function nextTerminalTab(terminals: readonly PreviewTerminalTab[]): PreviewTerminalTab {
  const used = new Set(terminals.map((terminal) => terminal.label));
  let index = 1;
  while (used.has(`终端 ${index}`)) {
    index += 1;
  }
  return { id: `terminal-${index}`, label: `终端 ${index}` };
}

export function selectionExcerpt(selected: string = "", message: string = ""): string {
  const clean = (value: string) => value.replace(/[ \t]+$/gm, "").trim();
  const body = clean(selected) || clean(message);
  if (!body) {
    return "";
  }
  const head = body.length > 1200 ? `${body.slice(0, 1200)}…` : body;
  const lines = head.split(/\r?\n/).map((line) => (line ? `> ${line}` : ">"));
  return ["关于这段内容：", ...lines].join("\n");
}

