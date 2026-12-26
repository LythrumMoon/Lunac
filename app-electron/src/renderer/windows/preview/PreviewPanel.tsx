/**
 * Preview shell (EM-12 / BF-P2): header actions with a centered universal
 * search, a flush resizable file tree, browser-style tabs, a real Computer Use
 * session panel and an embedded multi-terminal bottom drawer.
 */

import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type ReactNode,
} from "react";

import { daemonGetJson, daemonPostJson } from "../../api/daemonBridge";
import {
  UniversalSearch,
  buildUniversalSearchItems,
  useUniversalSearchShortcut,
  type BuiltinCommandId,
  type ChangeReviewFile,
  type ChangeReviewLine,
  type UniversalSearchItem,
  type UniversalSearchSideChat,
} from "../../components/UniversalSearch";
import {
  TabBar,
  SIDE_CHAT_TAB,
  COMPUTER_USE_TAB,
  CONTEXT_TAB,
  REVIEW_TAB,
  reorderPreviewTabs,
  sideChatTabId,
  syncSideChatTabs,
  withSideChatSessionTab,
  withComputerUseTab,
  withContextTab,
  withReviewTab,
  tabTitleFromPath,
  type PreviewTab,
  type PreviewTabKind,
} from "./TabBar";
import {
  ContextTab,
  type CompactContextResult,
  type ContextTabData,
} from "./ContextTab";
import { ReviewTab, type ReviewTurnGroup } from "./ReviewTab";
import { WorktreePanel } from "./WorktreePanel";
import type {
  SubagentWorktreeItem,
  WorktreeMetricsSnapshot,
} from "../../api/daemonClient";
import {
  ComputerUsePanel,
  type ComputerUseDataSource,
} from "./ComputerUsePanel";
import {
  SideChatDrawer,
  type SideChatController,
  type SideChatSender,
} from "../chat/SideChatDrawer";
import {
  type WorkspaceDirectoryEntry,
  type WorkspaceProject,
  type WorkspaceTreeView,
} from "./WorkspaceTree";
import {
  isPathInsideWorkspace,
  type CardTarget,
  type CardTargetType,
} from "../chat/ChatStream";
import {
  MonacoDiffView,
  computeLineDiff,
  diffHunkRanges,
} from "./MonacoDiffView";
import { ImagePreview, isPreviewImagePath } from "./ImagePreview";
import { TextFilePreview } from "./TextFilePreview";
import {
  collectWorkspaceFiles,
  rankWorkspaceFiles,
  type WorkspaceFileEntry,
  WorkspacePathBar,
} from "./WorkspacePathBar";
import { UrlPreview, urlTabTitle } from "./UrlPreview";
import { FloatingWorkspaceDrawer } from "./FloatingWorkspaceDrawer";

export type PreviewAction =
  | "file"
  | "terminal"
  | "session"
  | "side-chat"
  | "context"
  | "worktrees";

/**
 * Preview surface a tool call pulls out. `files` means "show the file tree", the
 * other two switch to their own tab / drawer.
 */
export type PreviewAutoSurface = "computer-use" | "terminal" | "files";

/** The two top-left dropdown groups. Every action lives in exactly one of them. */
export type PreviewMenuGroup = "files" | "panels";

export const PREVIEW_MENU_LABELS: Record<PreviewMenuGroup, string> = {
  files: "文件",
  panels: "面板",
};

export const PREVIEW_MENU_ACTIONS: Record<PreviewMenuGroup, readonly PreviewAction[]> = {
  // 文件 = 纯文件操作；终端属于面板。
  files: [],
  panels: ["terminal", "session", "worktrees", "side-chat", "context"],
};

export const DEFAULT_PREVIEW_STORAGE_KEY = "lunac.preview.state";
export const PREVIEW_TREE_WIDTH_KEY = "lunac.preview.treeWidth";
export const TREE_MIN_WIDTH = 180;
export const TREE_MAX_WIDTH = 420;
export const TREE_DEFAULT_WIDTH = 240;
export const WORKSPACE_TAB: PreviewTab = {
  id: "workspace",
  title: "工作区",
  kind: "workspace",
  target: "",
};
/**
 * M9 monitor tab. It reuses the generic `app` kind so the tab strip needs no
 * new tab kind; the target distinguishes it from legacy terminal tabs. Live
 * daemon state is never persisted, so encode/decode below drop it.
 */
export const WORKTREE_TAB: PreviewTab = {
  id: "worktrees",
  title: "并行",
  kind: "app",
  target: "worktrees",
};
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
const noopSubscribe = () => () => {};
const sideChatRunningSnapshot = () => false;
/** Empty-store fallback for the active side-chat session id (stable, no allocation). */
const noSideChatSessionSnapshot = () => "";
/** Empty session list for the no-side-chat store fallback (stable identity). */
const sideChatSessionsSnapshot = () => EMPTY_SIDE_CHAT_SESSIONS;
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

export interface PreviewTerminalTab {
  id: string;
  label: string;
}

export interface PreviewTabState {
  tabs: PreviewTab[];
  active: string;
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

function loadStored(key: string): PreviewTabState | null {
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

function saveStored(key: string, state: PreviewTabState): void {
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

export interface PreviewPanelProps {
  projects?: WorkspaceProject[];
  projectRoot?: string;
  /** Bug 10: file an AI tool just wrote; opened as a tab when it changes. */
  focusPath?: string;
  /** Active workspace root; overrides `projectRoot` for containment checks. */
  activeWorkspace?: string;
  /**
   * Wave 5.3 typed navigation from a chat card. `file` opens a tab at `line`,
   * `directory` switches the tree to `全部文件` and expands its ancestors.
   */
  navigationTarget?: (CardTarget & { nonce?: number }) | null;
  /**
   * Absolute path of a chat attachment to open as a standalone tab. Pair it
   * with `externalRequestId` so the same path can be opened twice.
   */
  externalPath?: string;
  externalRequestId?: number;
  loadDirectory?: (path: string) => Promise<WorkspaceDirectoryEntry[]>;
  initialTabs?: PreviewTab[];
  initialActiveTabId?: string;
  storageKey?: string | null;
  visible?: boolean;
  defaultSidebarVisible?: boolean;
  onOpenFile?: (path: string) => void;
  onOpenPicker?: () => void;
  /** Tree header `更换工作区`: opens the workspace directory picker. */
  onSwitchWorkspace?: () => void;
  onOpenTerminal?: () => void;
  onOpenSession?: (sessionId: string) => void;
  /** Modified file line hunks (change_review) indexed by universal search. */
  searchHunks?: readonly ChangeReviewFile[];
  /** Hunk selection: jump straight to this line in the Monaco diff. */
  onOpenDiff?: (path: string, line?: number) => void;
  /** Delegates the top-bar search trigger to an outer shell overlay. */
  onOpenSearch?: () => void;
  onRunSearchCommand?: (command: BuiltinCommandId) => void;
  /** Ctrl+P binding (default on). */
  searchShortcut?: boolean;
  renderTab?: (tab: PreviewTab) => ReactNode;
  /** Mounts the real terminal inside the embedded bottom drawer. */
  renderTerminal?: (visible: boolean, terminalId: string) => ReactNode;
  /**
   * Closing a terminal tab is the ONLY thing that ends its shell. The daemon
   * keeps a session alive when a socket disconnects (re-mount / panel toggle
   * must re-attach to the same cmd.exe), so the tab close has to say so.
   */
  onCloseTerminal?: (terminalId: string) => void;
  /**
   * Side chat surface: `controller` comes from WindowRouter so the transcript
   * survives closings; the rest wires the composer and quoting.
   */
  sideChat?: PreviewSideChatBinding;
  /** Selection-capsule request: switch to 侧对话 with this excerpt prefilled. */
  sideChatRequest?: PreviewSideChatRequest;
  computerUse?: ComputerUseDataSource;
  /** Snapshot rendered by the 上下文 tab. */
  context?: ContextTabData;
  /** Bumped by the composer's right hover capsule to open 上下文. */
  contextTabRequest?: { nonce?: number };
  /** 修复 2.1-B：Review 标签页的按轮次分组的修改文件。 */
  reviewGroups?: readonly ReviewTurnGroup[];
  /** 修复 2.1-B：Review 标签页的整会话修改文件。 */
  reviewFiles?: readonly ReviewTurnGroup["files"][number][];
  /** 修复 2.1-B：读取文件当前内容（后端未给 diff 时兜底）。 */
  reviewReadFile?: (path: string) => Promise<string | null>;
  /** 修复 2.1-B：点击被审阅文件时在预览里打开。 */
  onOpenReviewFile?: (path: string, line?: number) => void;
  /** 修复 2.1-B：`Review` 卡片按钮请求聚焦该标签页。 */
  reviewTabRequest?: { nonce?: number };
  /** F3：聊天卡片 / 会话树请求「打开这个文件的这一行」并聚焦 Review。 */
  reviewFocusRequest?: { path: string; line?: number; nonce?: number } | null;
  /**
   * 宿主请求把一个外部路径挂进 `额外` 分类并展开（设置 → 源码目录 →
   * 在工作区预览）。`nonce` 变化即触发，重复路径由 `mountExternalItem` 去重。
   */
  externalMountRequest?: { path: string; nonce: number } | null;
  /**
   * 调用工具时自动拉出预览工作区: the surface a tool call needs, already
   * de-duplicated by the host's nonce. `files` also carries the written path.
   */
  autoOpen?: { surface: PreviewAutoSurface; path?: string; nonce: number } | null;
  /** M9: current session's subagent worktree rows and merge metrics. */
  worktrees?: readonly SubagentWorktreeItem[];
  worktreeMetrics?: WorktreeMetricsSnapshot | null;
  worktreeLoading?: boolean;
  worktreeError?: string;
  onRefreshWorktrees?: () => void;
  /** Hand a worktree conflict bundle to the main conversation. */
  onResolveWorktreeConflicts?: (item: SubagentWorktreeItem) => void;
  /** Host navigation for a conflict path; falls back to an in-panel file tab. */
  onOpenWorktreeDiff?: (path: string) => void;
  onCompactContext?: () => CompactContextResult | void | Promise<CompactContextResult | void>;
  onTrimToolOutputs?: () => void;
  onExportContext?: () => void;
  className?: string;
}

export interface PreviewSideChatRequest {
  text?: string;
  /** Bumps on every request so repeating the same excerpt still switches. */
  nonce?: number;
  /** Session the request targets; defaults to the controller's active one. */
  sessionId?: string;
}

export interface PreviewSideChatBinding {
  controller: SideChatController;
  onSend?: SideChatSender;
  onStop?: () => void;
  onSync?: () => boolean | void;
  /** Quote a side-chat answer back into the main composer. */
  onQuoteToMain?: (text: string) => void;
  /** Text prefilled into the drawer input from the selection capsule. */
  pending?: string | null;
  onPendingConsumed?: () => void;
  /** Models offered by the side chat's own model picker (same list as main). */
  models?: readonly { id: string; name: string }[];
  /** Main chat's active model id; the fallback label before the user picks. */
  defaultModelId?: string;
  /** Main session the side chat was opened from. */
  sourceSessionId?: string;
  sourceSessionTitle?: string;
  onJumpToSource?: (sessionId: string, quoteText?: string) => void;
  /** Token usage of the active side conversation (left usage segment). */
  usageTokens?: number;
  /** Context window limit of the side-chat model (right segment). */
  contextLimit?: number;
  /** 「用量」面板底部入口：跳到 AI 设置 → 用量与成本。 */
  onOpenUsageSettings?: () => void;
  /**
   * 「上下文」胶囊：直接切到预览区的 `上下文` 标签页。不传时由面板自己
   * 就地打开（`openContextTab`），所以侧对话的胶囊始终可点。
   */
  onOpenContextTab?: () => void;
}

/** Clipboard excerpt handed to the side chat: one quote block, capped. */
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

/** 文件操作子项图标键（与 PreviewAction 同源，但彼此不复用）。 */
export type PreviewFileIcon =
  | "new-file"
  | "save"
  | "refresh"
  | "locate"
  | "reveal";

type PreviewIconKey = PreviewAction | PreviewFileIcon;

/** 每个菜单项一枚专属语义图标；任意两项不得复用同一条 path。 */
function ActionIcon({ action }: { action: PreviewIconKey }) {
  const paths: Record<PreviewIconKey, ReactNode> = {
    file: (
      <>
        <path d="M3 7.5A1.5 1.5 0 0 1 4.5 6h4l1.8 2.2h8.7A1.5 1.5 0 0 1 20.5 9.7v8.3a1.5 1.5 0 0 1-1.5 1.5H4.5A1.5 1.5 0 0 1 3 18z" />
        <path d="M3 10.5h17.5" />
      </>
    ),
    terminal: (
      <>
        <rect x="3" y="4.5" width="18" height="15" rx="2" />
        <path d="M7.5 10l2.5 2.5L7.5 15" />
        <path d="M12.5 15h4.5" />
      </>
    ),
    session: (
      <>
        <rect x="2.5" y="4" width="19" height="12.5" rx="2" />
        <path d="M9 20.5h6" />
        <path d="M12 16.5v4" />
      </>
    ),
    "new-file": (
      <>
        <path d="M13.5 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h6" />
        <path d="M13.5 3L18 7.5h-3.5A1 1 0 0 1 13.5 3z" />
        <path d="M17.5 14.5v6M14.5 17.5h6" />
      </>
    ),
    save: (
      <>
        <path d="M5 4h11l3 3v13H5z" />
        <path d="M8.5 4v5h6V4" />
        <path d="M8.5 20v-5.5h7V20" />
      </>
    ),
    refresh: (
      <>
        <path d="M19.5 12a7.5 7.5 0 1 1-2.4-5.5" />
        <path d="M19.5 4.5V10h-5.2" />
      </>
    ),
    locate: (
      <>
        <circle cx="11" cy="11" r="6" />
        <path d="M11 8v6M8 11h6" />
        <path d="M15.6 15.6L20 20" />
      </>
    ),
    reveal: (
      <>
        <path d="M3 8.5V6.5A1.5 1.5 0 0 1 4.5 5h4l1.8 2.2h8.7A1.5 1.5 0 0 1 20.5 9v1.5" />
        <path d="M3 9.5h18l-1.6 8.2a1.5 1.5 0 0 1-1.5 1.3H6.1a1.5 1.5 0 0 1-1.5-1.3z" />
        <path d="M10 13.5h4" />
      </>
    ),
    "side-chat": (
      <>
        <rect x="2.5" y="4" width="19" height="16" rx="2" />
        <path d="M14 4v16" />
        <path d="M5.5 9.5h5M5.5 13h3.5" />
      </>
    ),
    context: (
      <>
        <path d="M4 5h16" />
        <path d="M4 10h10" />
        <path d="M4 15h13" />
        <path d="M4 20h7" />
      </>
    ),
    worktrees: (
      <>
        <circle cx="6" cy="6" r="2.2" />
        <circle cx="18" cy="6" r="2.2" />
        <circle cx="12" cy="18" r="2.2" />
        <path d="M8.2 6h7.6" />
        <path d="M7.1 8l3.7 7.8" />
        <path d="M16.9 8l-3.7 7.8" />
      </>
    ),
  };
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {paths[action]}
    </svg>
  );
}

const ACTION_LABELS: Record<PreviewAction, string> = {
  file: "文件树",
  terminal: "终端",
  session: "计算机使用",
  "side-chat": "侧对话",
  context: "上下文",
  worktrees: "并行",
};

/** Icon for a top-left dropdown group (SVG only, never an emoji). */
function MenuGroupIcon({ group }: { group: PreviewMenuGroup }) {
  const paths: Record<PreviewMenuGroup, ReactNode> = {
    files: (
      <>
        <path d="M3 7.5A1.5 1.5 0 0 1 4.5 6h4l1.8 2.2h8.7A1.5 1.5 0 0 1 20.5 9.7v8.3a1.5 1.5 0 0 1-1.5 1.5H4.5A1.5 1.5 0 0 1 3 18z" />
        <path d="M3 10.5h17.5" />
      </>
    ),
    panels: (
      <>
        <rect x="3" y="4.5" width="18" height="15" rx="2" />
        <path d="M3 9.5h18" />
        <path d="M10 9.5v10" />
      </>
    ),
  };
  return (
    <svg
      className="lunac-preview-menu__trigger-icon"
      width="14"
      height="14"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {paths[group]}
    </svg>
  );
}

/** Daemon POST for the file-operation menu, loopback handshake aware. */
async function postDaemon(route: string, body: Record<string, unknown>): Promise<void> {
  await daemonPostJson(route, body);
}

export async function copyTextToClipboard(text: string): Promise<void> {
  try {
    await navigator.clipboard?.writeText?.(text);
  } catch {
    // Clipboard access can be blocked; the menu item then simply does nothing.
  }
}
export function PreviewPanel({
  projects = [],
  projectRoot = "",
  focusPath = "",
  activeWorkspace = "",
  navigationTarget = null,
  externalPath = "",
  externalRequestId,
  loadDirectory,
  initialTabs,
  initialActiveTabId,
  storageKey = DEFAULT_PREVIEW_STORAGE_KEY,
  visible = true,
  defaultSidebarVisible = false,
  onOpenFile,
  onOpenPicker,
  onSwitchWorkspace,
  onOpenTerminal,
  onOpenSession,
  searchHunks,
  onOpenDiff,
  onOpenSearch,
  onRunSearchCommand,
  searchShortcut = true,
  renderTab,
  renderTerminal,
  onCloseTerminal,
  sideChat,
  sideChatRequest,
  computerUse,
  context,
  contextTabRequest,
  reviewGroups,
  reviewFiles,
  reviewReadFile,
  onOpenReviewFile,
  reviewTabRequest,
  reviewFocusRequest = null,
  externalMountRequest = null,
  autoOpen = null,
  worktrees = [],
  worktreeMetrics = null,
  worktreeLoading = false,
  worktreeError = "",
  onRefreshWorktrees,
  onResolveWorktreeConflicts,
  onOpenWorktreeDiff,
  onCompactContext,
  onTrimToolOutputs,
  onExportContext,
  className,
}: PreviewPanelProps) {
  const bootstrap = useRef<PreviewTabState | null>(null);
  if (bootstrap.current === null) {
    const stored = initialTabs ? null : storageKey ? loadStored(storageKey) : null;
    const base: PreviewTabState = initialTabs
      ? {
          tabs: initialTabs.some((tab) => tab.kind === "workspace")
            ? initialTabs.map((tab) => ({ ...tab }))
            : [{ ...WORKSPACE_TAB }, ...initialTabs.map((tab) => ({ ...tab }))],
          active: initialActiveTabId ?? WORKSPACE_TAB.id,
        }
      : stored ?? { tabs: [{ ...WORKSPACE_TAB }], active: WORKSPACE_TAB.id };
    // 侧对话 Slice 2：每条侧对话会话在标签条里占自己的标签（标题 = 总结标题）。
    // 旧版落盘的裸 `side-chat` 占位不自动展开；第一次打开会话时升级它。
    // 工作区 is only the empty-strip placeholder, so it never survives next to
    // real tabs.
    bootstrap.current = { tabs: visiblePreviewTabs(base.tabs), active: base.active };
    if (!bootstrap.current.tabs.some((tab) => tab.id === bootstrap.current!.active)) {
      bootstrap.current.active = bootstrap.current.tabs[0]?.id ?? WORKSPACE_TAB.id;
    }
  }

  const [tabs, setTabs] = useState<PreviewTab[]>(bootstrap.current.tabs);
  const [activeId, setActiveId] = useState(bootstrap.current.active);
  /** Which top-left group dropdown is open. One at a time, click again closes. */
  const [openMenu, setOpenMenu] = useState<PreviewMenuGroup | null>(null);
  const menuGroupRef = useRef<HTMLDivElement>(null);
  const [sidebarVisible, setSidebarVisible] = useState(defaultSidebarVisible);
  const [searchOpen, setSearchOpen] = useState(false);
  const [terminalOpen, setTerminalOpen] = useState(false);
  const [terminalTabs, setTerminalTabs] = useState<PreviewTerminalTab[]>([
    { id: "terminal-1", label: "终端 1" },
  ]);
  const [activeTerminalId, setActiveTerminalId] = useState("terminal-1");
  const [sideChatPending, setSideChatPending] = useState<string | null>(null);
  const [treeReloadToken, setTreeReloadToken] = useState(0);
  /**
   * 新建文件：内联输入条取代 `window.prompt`（Electron 渲染进程里它直接抛错）。
   * `parent` 是目标目录，空串表示工作区根。
   */
  const [newFilePrompt, setNewFilePrompt] = useState<{ parent: string } | null>(null);
  const [newFileName, setNewFileName] = useState("");
  /** 惰性工作区文件索引：整个会话只扫一次，`treeReloadToken` 变化后重扫。 */
  const workspaceFilesRef = useRef<{ root: string; token: number; files: WorkspaceFileEntry[] } | null>(
    null,
  );
  /** Local accept/reject results per reviewed file, keyed by absolute path. */
  const [reviewEdits, setReviewEdits] = useState<Record<string, string>>({});
  /** Wave 5.3: mounted out-of-workspace paths (`额外` is hidden while empty). */
  const [externalItems, setExternalItems] = useState<string[]>([]);
  const [externalPrompt, setExternalPrompt] = useState<
    { target: string; type: CardTargetType; line?: number } | null
  >(null);
  /** `command` targets: a read-only inspector instead of opening a fake tab. */
  const [commandInspector, setCommandInspector] = useState<string | null>(null);
  const [treeFocus, setTreeFocus] = useState<{ path: string; nonce: number }>({
    path: "",
    nonce: 0,
  });
  const [treeViewRequest, setTreeViewRequest] = useState<
    { view: WorkspaceTreeView; nonce: number } | null
  >(null);
  const navigationNonceRef = useRef(0);
  const treeRequestRef = useRef(0);
  const workspaceRoot = (activeWorkspace || projectRoot || "").trim();

  const openSearch = () => {
    if (onOpenSearch) {
      onOpenSearch();
    } else {
      setSearchOpen(true);
    }
  };
  useUniversalSearchShortcut(openSearch, searchShortcut && visible);

  const sideChatStore = sideChat?.controller;
  /**
   * Side-chat sessions are indexed by universal search (Batch 13), so the panel
   * re-renders whenever the list gains, renames or switches a session.
   */
  const sideChatSessions = useSyncExternalStore<readonly UniversalSearchSideChat[]>(
    sideChatStore ? sideChatStore.subscribe : noopSubscribe,
    sideChatStore
      ? () => sideChatStore.getSnapshot().sessions
      : sideChatSessionsSnapshot,
  );

  const searchItems = useMemo(
    () =>
      buildUniversalSearchItems({
        sideChats: sideChatSessions,
        sessions: projects.flatMap((project) =>
          project.sessions.map((session) => ({
            id: session.id,
            title: session.title,
            workspace: project.workspace,
          })),
        ),
        files: projects.flatMap((project) =>
          project.sessions.flatMap((session) =>
            session.files.map((file) => ({ path: file.path })),
          ),
        ),
        hunks: searchHunks,
      }),
    [projects, searchHunks, sideChatSessions],
  );

  /**
   * 悬浮文件树按钮的徽章数据：优先统计 Review 的按轮次分组（同一路径去重，
   * 后出现的 status 覆盖先前的），`reviewGroups` 为空时退回 `projects` 里
   * 各会话的 `files`。`deleted` / `removed` / `D` 计入删除，其余变更计入更改。
   */
  const { modifiedCount, deletedCount } = useMemo(() => {
    const byPath = new Map<string, string>();
    const isDeletedStatus = (status?: string) => {
      const normalized = (status ?? "").trim().toLowerCase();
      return normalized === "deleted" || normalized === "removed" || normalized === "d";
    };
    const record = (path: string, status?: string) => {
      const key = path.trim();
      if (key) {
        byPath.set(key, status ?? "");
      }
    };

    for (const group of reviewGroups ?? []) {
      for (const file of group.files ?? []) {
        record(file.path, file.status);
      }
    }
    if (byPath.size === 0) {
      for (const project of projects) {
        for (const session of project.sessions ?? []) {
          for (const file of session.files ?? []) {
            record(file.path, file.status);
          }
        }
      }
    }

    let modified = 0;
    let deleted = 0;
    for (const status of byPath.values()) {
      if (isDeletedStatus(status)) {
        deleted += 1;
      } else {
        modified += 1;
      }
    }
    return { modifiedCount: modified, deletedCount: deleted };
  }, [reviewGroups, projects]);

  useEffect(() => {
    if (storageKey) {
      saveStored(storageKey, { tabs, active: activeId });
    }
  }, [activeId, storageKey, tabs]);

  /**
   * 后台保活: Computer Use / URL tabs keep their tool mounted while the user
   * looks at another tab (`display:none` instead of unmounting), so switching to
   * 侧对话 or a file never kills a running session. These two hooks sit before
   * the `visible` early return so they always run in the same order.
   */
  const cacheableToolTabs = useMemo(
    () => tabs.filter((tab) => tab.kind === "computer-use" || tab.kind === "url"),
    [tabs],
  );

  /** Whether a Computer Use session is live on the desktop right now. */
  const [computerUseBusy, setComputerUseBusy] = useState(false);
  /** The side chat runs off its own controller, so subscribe for its turn flag. */
  const sideChatRunning = useSyncExternalStore(
    sideChatStore ? sideChatStore.subscribe : noopSubscribe,
    sideChatStore ? () => sideChatStore.getSnapshot().running : sideChatRunningSnapshot,
  );
  /** Active side-chat session id: the strip keys its tabs and running flag on it. */
  const sideChatActiveSession = useSyncExternalStore(
    sideChatStore ? sideChatStore.subscribe : noopSubscribe,
    sideChatStore ? () => sideChatStore.getSnapshot().activeSessionId : noSideChatSessionSnapshot,
  );

  /** Keep every side-chat tab's title in step with its session summary. */
  useEffect(() => {
    if (!sideChatStore) {
      return;
    }
    setTabs((current) => {
      const next = syncSideChatTabs(current, sideChatSessions);
      if (next.length === current.length && next.every((tab, i) => tab === current[i])) {
        return current;
      }
      return next.length > 0 ? next : current;
    });
  }, [sideChatStore, sideChatSessions]);

  if (!visible) {
    return null;
  }

  const terminalVisible = terminalOpen && terminalTabs.length > 0;
  const activeTab = tabs.find((tab) => tab.id === activeId) ?? tabs[0] ?? { ...WORKSPACE_TAB };

  /**
   * F3：`上下文` / `Review` 这类非文件标签是要**读**的版面（环形占用率、
   * 分类网格、差异行）。浮动文件树开着会正好压在它们上面，所以切到这些
   * 标签时自动收起抽屉 —— 只收起一次（`lastAutoHiddenRef` 记住已经收过哪
   * 个标签），用户若再次手动展开，停留在这个标签期间不会再被抢走。
   */
  const autoHideTreeFor = useMemo<ReadonlySet<string>>(
    () => new Set(["context", "review"]),
    [],
  );
  const lastAutoHiddenRef = useRef<string>("");
  const activeTabKind = activeTab.kind;
  const activeTabId = activeTab.id;
  useEffect(() => {
    if (!autoHideTreeFor.has(activeTabKind)) {
      // 离开这个标签就清掉记忆，下次再进来仍会重新收一次。
      lastAutoHiddenRef.current = "";
      return;
    }
    if (lastAutoHiddenRef.current === activeTabId) {
      return;
    }
    lastAutoHiddenRef.current = activeTabId;
    setSidebarVisible(false);
  }, [activeTabKind, activeTabId, autoHideTreeFor]);
  const sideChatOpen = Boolean(sideChat) && activeTab.kind === "side-chat";
  /** 标签页上这条侧对话标签对应的会话 id（`target` 里存的就是它）。 */
  const sideChatTabSessionId = sideChatOpen ? activeTab.target ?? "" : "";
  const computerUseActive = activeTab.kind === "computer-use";
  /**
   * Tabs whose work continues in the background. The strip only shows the
   * breathing indicator on tabs that are not currently on screen, so the active
   * tab's own status row never gets a duplicate marker.
   */
  const runningTabIds = [
    ...cacheableToolTabs
      .filter((tab) => tab.kind === "computer-use" && computerUseBusy)
      .map((tab) => tab.id),
    ...(sideChatRunning && sideChatActiveSession
      ? [sideChatTabId(sideChatActiveSession)]
      : []),
  ];
  /** The active tab is one of the cached tools: its body lives in the cache. */
  const activeCachedTool = cacheableToolTabs.some((tab) => tab.id === activeTab.id);
  const worktreeActive =
    activeTab.id === WORKTREE_TAB.id ||
    (activeTab.kind === "app" && activeTab.target === WORKTREE_TAB.target);
  const worktreeRunningCount = worktrees.filter(
    (item) => item.workspaceMode === "worktree" && item.mergeStatus === "running",
  ).length;
  const worktreeConflictCount = worktrees.filter(
    (item) => item.mergeStatus === "conflict" || item.conflicts.length > 0,
  ).length;
  const worktreeBadgeCount = worktreeRunningCount + worktreeConflictCount;
  /**
   * Images never reach Monaco: a `.png` or a ShareX `.bmp` screenshot would
   * only render binary gibberish. Workspace files and out-of-workspace
   * attachments both land on the same native viewer.
   */
  const activeImagePath =
    activeTab.kind === "file" && isPreviewImagePath(activeTab.target ?? "")
      ? (activeTab.target ?? "")
      : "";

  /** Modified-file review data for one tab, or null when it is not changed. */
  const reviewFor = (tab: PreviewTab) => {
    if (tab.kind !== "file" || !tab.target) {
      return null;
    }
    const target = tab.target.replace(/\\/g, "/").toLowerCase();
    const entry = searchHunks?.find(
      (file) => file.path.replace(/\\/g, "/").toLowerCase() === target,
    );
    if (!entry || !entry.lines || entry.lines.length === 0) {
      return null;
    }
    return reviewTexts(entry.lines);
  };
  const activeReview = reviewFor(activeTab);
  const activeReviewPath = activeTab.target ?? "";
  const activeReviewText = activeReview
    ? (reviewEdits[activeReviewPath] ?? activeReview.modified)
    : "";

  const openFile = (path: string, title?: string) => {
    const id = previewFileTabId(path);
    setTabs((current) => {
      if (current.some((tab) => tab.id === id)) {
        return visiblePreviewTabs(current);
      }
      return visiblePreviewTabs([
        ...current,
        { id, title: title ?? tabTitleFromPath(path), kind: "file", target: path },
      ]);
    });
    setActiveId(id);
    // An out-of-workspace attachment never touches the workspace tree: its tab
    // is standalone, so the tree is neither reloaded nor re-rooted.
    if (!projectRoot || isPathInsideRoot(path, projectRoot)) {
      onOpenFile?.(path);
    }
  };

  /**
   * 工作区文件检索：供预览路径栏的下拉框使用。
   *
   * `loadDirectory` 由宿主注入（daemon `/api/core/fs/list`）；没有注入时退回
   * 直接调同一个路由。扫描结果对整个会话做惰性缓存，只有树刷新（新建/删除
   * 文件）后才重扫，键入关键词只走内存里的排序。
   */
  const listWorkspaceDirectory = useCallback(
    async (directory: string): Promise<WorkspaceDirectoryEntry[]> => {
      if (loadDirectory) {
        return loadDirectory(directory);
      }
      const raw = await daemonGetJson<{
        ok?: boolean;
        entries?: Array<{ name?: string; path?: string; isDir?: boolean; size?: number }>;
      }>(`/api/core/fs/list?path=${encodeURIComponent(directory)}`);
      return (raw?.entries ?? [])
        .filter((entry) => typeof entry.path === "string")
        .map((entry) => ({
          name: entry.name ?? (entry.path as string),
          path: entry.path as string,
          isDir: Boolean(entry.isDir),
          size: typeof entry.size === "number" ? entry.size : undefined,
        }));
    },
    [loadDirectory],
  );

  const searchWorkspaceFiles = useCallback(
    async (query: string): Promise<WorkspaceFileEntry[]> => {
      const root = workspaceRoot;
      if (!root) {
        return [];
      }
      const cached = workspaceFilesRef.current;
      if (!cached || cached.root !== root || cached.token !== treeReloadToken) {
        const files = await collectWorkspaceFiles(root, listWorkspaceDirectory);
        workspaceFilesRef.current = { root, token: treeReloadToken, files };
        return rankWorkspaceFiles(files, query, root);
      }
      return rankWorkspaceFiles(cached.files, query, root);
    },
    [workspaceRoot, treeReloadToken, listWorkspaceDirectory],
  );

  /** 新建文件确认：写空文件、刷新树、顺手打开它。 */
  const createWorkspaceFile = (base: string, rawName: string) => {
    const clean = rawName.trim();
    if (!clean) {
      return;
    }
    const target = base ? `${base}/${clean}` : clean;
    void postDaemon("/api/core/fs/write", { path: target, content: "" })
      .catch(() => {})
      .then(() => {
        setTreeReloadToken((token) => token + 1);
        openFile(target);
      });
  };

  // Bug 10: an AI file write focuses that file in the workspace tab. The
  // effect keys off the path so re-renders with the same target are ignored.
  useEffect(() => {
    if (!focusPath.trim()) {
      return;
    }
    openFile(focusPath.trim());
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [focusPath]);

  /**
   * `onOpenAttachmentFile` from the chat stream lands here: the absolute path
   * opens as its own tab even when it sits outside the current workspace, and
   * the workspace folder tree is left untouched.
   */
  useEffect(() => {
    const target = externalPath.trim();
    if (!target) {
      return;
    }
    openFile(target);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [externalPath, externalRequestId]);

  /**
   * Opens the 侧对话 tab with the caller's excerpt prefilled. The request is
   * a copy of the selection (not a counter) so two identical picks still fire.
   */
  /**
   * Opens the 侧对话 tab of one session (default: the active one). The tab is
   * keyed by session id and titled after the session summary, so several side
   * conversations live side by side in the strip instead of one shared tab.
   */
  const openSideChat = (request?: { text?: string; nonce?: number; sessionId?: string }) => {
    const text = request?.text?.trim();
    if (text) {
      setSideChatPending(text);
    }
    const store = sideChat?.controller;
    if (request?.sessionId) {
      store?.selectSession(request.sessionId);
    }
    const sessionId = request?.sessionId || store?.getSnapshot().activeSessionId || "";
    if (!sessionId) {
      return;
    }
    const session = store?.getSnapshot().sessions.find((item) => item.id === sessionId) ?? {
      id: sessionId,
      title: SIDE_CHAT_TAB.title,
    };
    setTabs((current) =>
      visiblePreviewTabs(withSideChatSessionTab(current, session)),
    );
    setActiveId(sideChatTabId(sessionId));
  };

  /**
   * Computer Use always lives in its own dedicated tab: the same tab is reused
   * when it is already open, never duplicated.
   */
  const openComputerUse = () => {
    setTabs((current) => visiblePreviewTabs(withComputerUseTab(current)));
    setActiveId(COMPUTER_USE_TAB.id);
  };

  /**
   * The composer's right hover capsule asks for the 上下文 tab. The same tab is
   * reused, so repeated requests simply focus it again.
   */
  const openContextTab = () => {
    setTabs((current) => visiblePreviewTabs(withContextTab(current)));
    setActiveId(CONTEXT_TAB.id);
  };

  /**
   * The 并行 tab shows the current session's subagent worktrees. Opening it
   * also refreshes the daemon snapshot so the counters are never stale.
   */
  const openWorktreeTab = () => {
    setTabs((current) => visiblePreviewTabs(withWorktreeTab(current)));
    setActiveId(WORKTREE_TAB.id);
    onRefreshWorktrees?.();
  };

  /**
   * 修复 2.1-B：`Review` 卡片按钮要求聚焦 Review 标签页，同一个标签页复用。
   */
  const openReviewTab = () => {
    setTabs((current) => visiblePreviewTabs(withReviewTab(current)));
    setActiveId(REVIEW_TAB.id);
  };

  const contextRequestRef = useRef(0);
  useEffect(() => {
    const nonce = contextTabRequest?.nonce ?? 0;
    if (nonce <= contextRequestRef.current) {
      return;
    }
    contextRequestRef.current = nonce;
    openContextTab();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [contextTabRequest?.nonce]);

  const reviewRequestRef = useRef(0);
  useEffect(() => {
    const nonce = reviewTabRequest?.nonce ?? 0;
    if (nonce <= reviewRequestRef.current) {
      return;
    }
    reviewRequestRef.current = nonce;
    openReviewTab();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reviewTabRequest?.nonce]);

  /**
   * Clicking anywhere outside the group row folds the dropdown back up. The
   * trigger itself is inside the row, so its own click never double-fires this.
   */
  useEffect(() => {
    if (!openMenu) {
      return;
    }
    const onPointerDown = (event: Event) => {
      const row = menuGroupRef.current;
      if (row && event.target instanceof Node && row.contains(event.target)) {
        return;
      }
      setOpenMenu(null);
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onEscape);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onEscape);
    };
    function onEscape(event: KeyboardEvent) {
      if (event.key === "Escape") {
        setOpenMenu(null);
      }
    }
  }, [openMenu]);

  const openSideChatRef = useRef(openSideChat);
  openSideChatRef.current = openSideChat;

  useEffect(() => {
    if (!sideChatRequest) {
      return;
    }
    openSideChatRef.current(sideChatRequest);
  }, [sideChatRequest]);

  const ensureTerminalTab = (): PreviewTerminalTab => {
    if (terminalTabs.length > 0) {
      return terminalTabs.find((terminal) => terminal.id === activeTerminalId) ?? terminalTabs[0];
    }
    const created = nextTerminalTab(terminalTabs);
    setTerminalTabs([created]);
    setActiveTerminalId(created.id);
    return created;
  };

  const openTerminal = () => {
    const tab = ensureTerminalTab();
    setActiveTerminalId(tab.id);
    setTerminalOpen(true);
    onOpenTerminal?.();
  };

  const openUrlTab = (url: string) => {
    const id = `url:${url}`;
    setTabs((current) =>
      visiblePreviewTabs(
        current.some((tab) => tab.id === id)
          ? current
          : [...current, { id, title: `预览 ${urlTabTitle(url)}`, kind: "url", target: url }],
      ),
    );
    setActiveId(id);
  };

  /** 地址栏跳转：把 URL 标签页原地改成新地址，不留一串重复标签。 */
  const navigateUrlTab = (tabId: string, url: string) => {
    setTabs((current) =>
      current.map((tab) =>
        tab.id === tabId && tab.kind === "url" ? { ...tab, target: url } : tab,
      ),
    );
  };

  /**
   * F4: a detached preview window handing its tab back via「收回主窗口」.
   * Re-opens the tab inside this Preview Workspace (file path or url tab).
   */
  useEffect(() => {
    return window.lunac?.onReattachPreviewTab?.((payload) => {
      if (payload.kind === "url" || payload.url) {
        if (payload.url) {
          openUrlTab(payload.url);
        }
        return;
      }
      if (payload.path) {
        openFile(payload.path, payload.title);
      }
    });
    // Only re-bind when the workspace/openers actually change identity.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [projectRoot, workspaceRoot, onOpenFile]);

  /**
   * 调用工具时自动拉出预览工作区: the host asks for one surface per tool call.
   * `computer-use` focuses 计算机会话, `terminal` opens the terminal drawer and
   * `files` shows the file tree with the file the tool just wrote.
   */
  const autoOpenRef = useRef(0);
  useEffect(() => {
    const nonce = autoOpen?.nonce ?? 0;
    if (!autoOpen || nonce <= autoOpenRef.current) {
      return;
    }
    autoOpenRef.current = nonce;
    if (autoOpen.surface === "computer-use") {
      openComputerUse();
      return;
    }
    if (autoOpen.surface === "terminal") {
      openTerminal();
      return;
    }
    setSidebarVisible(true);
    if (autoOpen.path) {
      openFile(autoOpen.path);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [autoOpen?.nonce]);

  /**
   * Legacy sessions stored a bare file name (`petWindow.ts`) in `modifiedFiles`,
   * which can never be read on its own. When the direct read fails, match the
   * name against every path the workspace already knows — session files, the
   * loaded directory listing and the open tabs — and hand back the real one.
   */
  const resolveBareFileName = useCallback(
    async (bare: string): Promise<string | null> => {
      const name = bare.trim().replace(/\\/g, "/").split("/").pop() ?? "";
      if (!name || name.includes("/")) {
        return null;
      }
      const wanted = name.toLowerCase();
      const sameName = (candidate: string) =>
        (candidate.replace(/\\/g, "/").split("/").pop() ?? "").toLowerCase() === wanted;
      const known: string[] = [];
      for (const project of projects) {
        for (const session of project.sessions) {
          for (const file of session.files) {
            known.push(file.path);
          }
        }
      }
      // change_review rows always carry the real path; they are the sharpest
      // source for a bare name like `petWindow.ts`.
      for (const hunk of searchHunks ?? []) {
        known.push(hunk.path);
      }
      const hit = known.find(sameName);
      if (hit) {
        return hit;
      }
      // Nothing in the session list: walk the workspace root one level deep.
      if (loadDirectory && workspaceRoot) {
        try {
          const entries = await loadDirectory(workspaceRoot);
          const direct = entries.find((entry) => !entry.isDir && sameName(entry.path));
          if (direct) {
            return direct.path;
          }
        } catch {
          // A missing / unreadable root simply means no fallback is available.
        }
      }
      return null;
    },
    [projects, loadDirectory, workspaceRoot, searchHunks],
  );

  /**
   * Routes one typed card target. Directories stay inside the tree (expanded +
   * highlighted); files/symbols open a tab at the requested line; commands open
   * the terminal inspector; URLs open their preview tab.
   */
  const resolveNavigationPath = (raw: string): string => {
    const value = (raw ?? "").trim();
    if (!value || !workspaceRoot) {
      return value;
    }
    if (!qualifiesAsWorkspaceRelative(value, workspaceRoot)) {
      return value;
    }
    return resolveWorkspaceRelativePath(value, workspaceRoot);
  };

  const openNavigationTarget = (target: CardTarget) => {
    // P1.1: a URL is never a workspace path — resolving it against the root
    // would turn `https://…` into `<root>\https:\…`. Hand it straight on.
    if (target.type === "url") {
      const address = (target.target ?? "").trim();
      if (address) {
        openUrlTab(address);
      }
      return;
    }
    const value = resolveNavigationPath(target.target);
    if (!value) {
      return;
    }
    if (target.type === "directory") {
      setSidebarVisible(true);
      // The tree switches itself to `全部文件` for a directory target, so the
      // floating drawer's category pill has to be told to follow.
      treeRequestRef.current += 1;
      setTreeViewRequest({ view: "all", nonce: treeRequestRef.current });
      setTreeFocus((current) => ({ path: value, nonce: current.nonce + 1 }));
      return;
    }
    if (target.type === "command") {
      setCommandInspector(value);
      return;
    }
    openFile(value);
    if (target.line !== undefined) {
      onOpenDiff?.(value, target.line);
    }
  };

  const navigationNonce = navigationTarget?.nonce;
  useEffect(() => {
    if (!navigationTarget) {
      return;
    }
    // A URL never goes through workspace-path resolution (see openNavigationTarget).
    const value =
      navigationTarget.type === "url"
        ? (navigationTarget.target ?? "").trim()
        : resolveNavigationPath(navigationTarget.target);
    if (!value) {
      return;
    }
    // A missing nonce still fires once for the initial prop.
    const nonce = navigationTarget.nonce ?? navigationNonceRef.current + 1;
    if (nonce <= navigationNonceRef.current) {
      return;
    }
    navigationNonceRef.current = nonce;
    const outside =
      (navigationTarget.type === "file" || navigationTarget.type === "directory") &&
      Boolean(workspaceRoot) &&
      !isPathInsideWorkspace(value, workspaceRoot);
    if (outside) {
      setExternalPrompt({
        target: value,
        type: navigationTarget.type,
        line: navigationTarget.line,
      });
      return;
    }
    openNavigationTarget(navigationTarget);
    // The nonce is the request identity; the handlers are re-created per render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [navigationNonce]);

  useEffect(() => {
    if (!externalPrompt && commandInspector === null) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setExternalPrompt(null);
        setCommandInspector(null);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [externalPrompt, commandInspector]);

  const mountExternalItem = (path: string) => {
    const value = path.trim();
    if (!value) {
      return;
    }
    setExternalItems((current) => {
      const key = value.replace(/\\/g, "/").toLowerCase();
      if (current.some((item) => item.replace(/\\/g, "/").toLowerCase() === key)) {
        return current;
      }
      return [...current, value];
    });
    setSidebarVisible(true);
    treeRequestRef.current += 1;
    setTreeViewRequest({ view: "external", nonce: treeRequestRef.current });
  };

  /**
   * 宿主把路径挂进 `额外` 分类（`nonce` 去重）：挂载后自动切到 `external`
   * 视图，树侧再按新挂载项自动展开目录。
   */
  const externalMountRef = useRef(0);
  useEffect(() => {
    const nonce = externalMountRequest?.nonce ?? 0;
    if (!externalMountRequest || nonce <= externalMountRef.current) {
      return;
    }
    const target = externalMountRequest.path.trim();
    if (!target) {
      return;
    }
    externalMountRef.current = nonce;
    mountExternalItem(target);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [externalMountRequest?.nonce, externalMountRequest?.path]);

  /** `直接打开`: leave the workspace tree untouched and open the path standalone. */
  const openExternalDirect = () => {
    const pending = externalPrompt;
    setExternalPrompt(null);
    if (!pending) {
      return;
    }
    if (pending.type === "directory") {
      void postDaemon("/api/core/fs/reveal", { path: pending.target }).catch(() => {});
      return;
    }
    openFile(pending.target);
    if (pending.line !== undefined) {
      onOpenDiff?.(pending.target, pending.line);
    }
  };

  /** `挂载到额外分类`: mount the path and focus the hidden-from-empty tab. */
  const mountExternalPrompt = () => {
    const pending = externalPrompt;
    if (!pending) {
      return;
    }
    setExternalPrompt(null);
    mountExternalItem(pending.target);
  };

  const toggleTerminal = () => {
    if (terminalOpen) {
      setTerminalOpen(false);
      return;
    }
    openTerminal();
  };

  const addTerminal = () => {
    const created = nextTerminalTab(terminalTabs);
    setTerminalTabs((current) => [...current, created]);
    setActiveTerminalId(created.id);
    setTerminalOpen(true);
  };

  const closeTerminal = (id: string) => {
    const index = terminalTabs.findIndex((terminal) => terminal.id === id);
    const next = terminalTabs.filter((terminal) => terminal.id !== id);
    if (next.length === 0) {
      setTerminalOpen(false);
      setActiveTerminalId("");
    } else if (activeTerminalId === id) {
      const fallback = next[Math.max(0, index - 1)] ?? next[0];
      setActiveTerminalId(fallback.id);
    }
    setTerminalTabs(next);
    onCloseTerminal?.(id);
  };

  const closeTab = (id: string) => {
    const tab = tabs.find((entry) => entry.id === id);
    if (!tab || tab.kind === "workspace") {
      return;
    }
    const index = tabs.findIndex((entry) => entry.id === id);
    const next = visiblePreviewTabs(tabs.filter((entry) => entry.id !== id));
    setTabs(next);
    if (activeId === id) {
      setActiveId(next[Math.min(Math.max(0, index - 1), next.length - 1)]?.id ?? WORKSPACE_TAB.id);
    }
  };

  /** Keep `keep` and drop every other real tab; 工作区 returns when empty. */
  const closeOthers = (id: string) => {
    setTabs((current) => {
      const kept = current.filter((entry) => entry.id === id);
      const next = visiblePreviewTabs(kept);
      if (!next.some((entry) => entry.id === activeId)) {
        setActiveId(next[0]?.id ?? WORKSPACE_TAB.id);
      }
      return next;
    });
  };

  const closeToRight = (id: string) => {
    setTabs((current) => {
      const index = current.findIndex((entry) => entry.id === id);
      const next = visiblePreviewTabs(index < 0 ? current : current.slice(0, index + 1));
      if (!next.some((entry) => entry.id === activeId)) {
        setActiveId(next[0]?.id ?? WORKSPACE_TAB.id);
      }
      return next;
    });
  };

  const closeAll = () => {
    const next = visiblePreviewTabs([]);
    setTabs(next);
    setActiveId(next[0]?.id ?? WORKSPACE_TAB.id);
  };

  const tabPath = (id: string): string => {
    const tab = tabs.find((entry) => entry.id === id);
    return tab?.target || tab?.title || "";
  };

  const copyTabPath = (id: string) => {
    void copyTextToClipboard(tabPath(id));
  };

  const revealTab = (id: string) => {
    const target = tabPath(id);
    if (!target) {
      return;
    }
    void postDaemon("/api/core/fs/reveal", { path: target }).catch(() => {});
  };

  /** `打开文件目录`: reveal the containing folder of this tab's file. */
  const openTabDirectory = (id: string) => {
    const target = tabPath(id);
    if (!target) {
      return;
    }
    void postDaemon("/api/core/fs/reveal", { path: revealDirectoryOf(target) }).catch(() => {});
  };

  const reorder = (from: number, to: number) => {
    setTabs((current) => visiblePreviewTabs(reorderPreviewTabs(current, from, to)));
  };

  const handleSearchSelect = (item: UniversalSearchItem) => {
    if (item.source === "side-chat" && item.sideChatId) {
      openSideChat({ sessionId: item.sideChatId });
      return;
    }
    if (item.source === "session" && item.sessionId) {
      onOpenSession?.(item.sessionId);
      return;
    }
    if (item.source === "file" && item.path) {
      openFile(item.path);
      return;
    }
    if (item.source === "hunk" && item.path) {
      if (onOpenDiff) {
        onOpenDiff(item.path, item.line);
      } else {
        openFile(item.path);
      }
      return;
    }
    if (item.source !== "command" || !item.command) {
      return;
    }
    if (onRunSearchCommand) {
      onRunSearchCommand(item.command);
      return;
    }
    switch (item.command) {
      case "review":
        setTabs((current) =>
          current.some((tab) => tab.kind === "workspace")
            ? current
            : [{ ...WORKSPACE_TAB }, ...current.map((tab) => ({ ...tab }))],
        );
        setActiveId(WORKSPACE_TAB.id);
        break;
      case "open-file":
        onOpenPicker?.();
        break;
      case "terminal":
        openTerminal();
        break;
      case "browser": {
        const target = activeTab.target;
        if (!target) {
          break;
        }
        openUrlTab(target);
        break;
      }
      case "side-question":
        break;
      default:
        break;
    }
  };

  /**
   * One top-left dropdown group. The button and its panel are welded into one
   * shape: the button's bottom highlight line becomes the seam, the panel
   * carries `margin-top: -1px` and square top corners, so opening it never
   * covers the button itself (clicking the button again closes it).
   */
  const menuGroup = (group: PreviewMenuGroup) => {
    const actions = PREVIEW_MENU_ACTIONS[group].filter(
      (action) => action !== "side-chat" || Boolean(sideChat),
    );
    // 「文件」组不靠 actions 支撑：它的内容是 fileOpsPanel() 的纯文件操作。
    if (actions.length === 0 && group !== "files") {
      return null;
    }
    const open = openMenu === group;
    const label = PREVIEW_MENU_LABELS[group];
    return (
      <div
        className="lunac-preview-menu"
        data-group={group}
        data-open={open ? "true" : "false"}
        key={group}
      >
        <button
          type="button"
          className="lunac-preview-menu__trigger"
          aria-label={label}
          aria-haspopup="menu"
          aria-expanded={open}
          title={label}
          onClick={() => setOpenMenu((current) => (current === group ? null : group))}
        >
          <MenuGroupIcon group={group} />
          <span className="lunac-preview-menu__trigger-label">{label}</span>
          {group === "panels" && worktreeBadgeCount > 0 ? (
            <span
              className="lunac-preview-menu__badge"
              data-testid="worktree-badge"
              title={`${worktreeRunningCount} 个运行中 · ${worktreeConflictCount} 个冲突`}
            >
              {worktreeBadgeCount}
            </span>
          ) : null}
          <svg
            className="lunac-preview-menu__caret"
            width="10"
            height="10"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2.2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M6 9.5l6 6 6-6" />
          </svg>
        </button>
        {open ? (
          <div
            className="lunac-preview-menu__panel"
            role="menu"
            aria-label={label}
            data-testid={`preview-menu-${group}`}
          >
            {actions.map((action) => {
              const item = menuItem(action);
              return item ? (
                <div className="lunac-preview-menu__row" key={action}>
                  {item}
                </div>
              ) : null;
            })}
            {group === "files" ? fileOpsPanel() : null}
          </div>
        ) : null}
      </div>
    );
  };

  /**
   * 文件操作 sub-list, rendered inside the 文件 dropdown so it can never cover
   * the button that opened it. Each row acts and folds the menu back up.
   */
  const fileOpsPanel = () => (
    <div className="lunac-preview-menu__sublist" data-testid="preview-file-ops-menu">
      <button
        type="button"
        role="menuitem"
        className="lunac-preview-menu__item"
        onClick={() => {
          const base = parentDirectory(activeTab.target || projectRoot || "");
          setOpenMenu(null);
          setNewFileName("untitled.txt");
          setNewFilePrompt({ parent: base });
        }}
      >
        <span className="lunac-preview-menu__item-icon" aria-hidden="true">
          <ActionIcon action="new-file" />
        </span>
        <span className="lunac-preview-menu__item-label">新建文件</span>
      </button>
      <button
        type="button"
        role="menuitem"
        className="lunac-preview-menu__item"
        onClick={() => {
          setOpenMenu(null);
          openFile(activeTab.target || "");
        }}
      >
        <span className="lunac-preview-menu__item-icon" aria-hidden="true">
          <ActionIcon action="save" />
        </span>
        <span className="lunac-preview-menu__item-label">保存</span>
      </button>
      <button
        type="button"
        role="menuitem"
        className="lunac-preview-menu__item"
        onClick={() => {
          setOpenMenu(null);
          setTreeReloadToken((token) => token + 1);
        }}
      >
        <span className="lunac-preview-menu__item-icon" aria-hidden="true">
          <ActionIcon action="refresh" />
        </span>
        <span className="lunac-preview-menu__item-label">刷新</span>
      </button>
      <button
        type="button"
        role="menuitem"
        className="lunac-preview-menu__item"
        disabled={!activeTab.target}
        onClick={() => {
          setOpenMenu(null);
          openFile(activeTab.target || "");
        }}
      >
        <span className="lunac-preview-menu__item-icon" aria-hidden="true">
          <ActionIcon action="locate" />
        </span>
        <span className="lunac-preview-menu__item-label">定位当前文件</span>
      </button>
      <button
        type="button"
        role="menuitem"
        className="lunac-preview-menu__item"
        disabled={!activeTab.target}
        onClick={() => {
          setOpenMenu(null);
          revealPath(activeTab.target || "");
        }}
      >
        <span className="lunac-preview-menu__item-icon" aria-hidden="true">
          <ActionIcon action="reveal" />
        </span>
        <span className="lunac-preview-menu__item-label">在资源管理器中打开</span>
      </button>
    </div>
  );

  /**
   * One dropdown row: SVG icon + short label, plus an active indicator. Every
   * item performs its action and closes the menu — no state can stay stuck open
   * behind the button the user just pressed.
   */
  const menuItem = (action: PreviewAction) => {
    const active =
      action === "file"
        ? sidebarVisible
        : action === "terminal"
          ? terminalVisible
          : action === "session"
            ? computerUseActive
            : action === "worktrees"
              ? worktreeActive
              : action === "side-chat"
                ? sideChatOpen
                : activeTab.kind === "context";
    const close = () => setOpenMenu(null);
    const onSelect = () => {
      switch (action) {
        case "file":
          setSidebarVisible((value) => !value);
          break;
        case "terminal":
          toggleTerminal();
          break;
        case "session":
          openComputerUse();
          break;
        case "worktrees":
          openWorktreeTab();
          break;
        case "side-chat":
          if (sideChatOpen) {
            closeTab(activeTab.id);
          } else {
            openSideChat();
          }
          break;
        case "context":
          openContextTab();
          break;
      }
      close();
    };
    const badge =
      action === "worktrees" && worktreeBadgeCount > 0 ? (
        <span
          className="lunac-preview-menu__badge"
          data-testid="worktree-badge-item"
          title={`${worktreeRunningCount} 个运行中 · ${worktreeConflictCount} 个冲突`}
        >
          {worktreeBadgeCount}
        </span>
      ) : null;
    return (
      <button
        type="button"
        role="menuitem"
        className="lunac-preview-menu__item"
        aria-label={ACTION_LABELS[action]}
        aria-current={active ? "true" : undefined}
        data-active={active ? "true" : "false"}
        data-action={action}
        onClick={onSelect}
      >
        <span className="lunac-preview-menu__item-icon" aria-hidden="true">
          <ActionIcon action={action} />
        </span>
        <span className="lunac-preview-menu__item-label">{ACTION_LABELS[action]}</span>
        {badge}
        <span className="lunac-preview-menu__item-check" aria-hidden="true">
          {active ? (
            <svg
              width="12"
              height="12"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2.4"
              strokeLinecap="round"
              strokeLinejoin="round"
            >
              <path d="M5 12.5l4.5 4.5L19 7" />
            </svg>
          ) : null}
        </span>
      </button>
    );
  };

  const deletePath = (path: string) => {
    void postDaemon("/api/core/fs/delete", { path, paths: [path] })
      .catch(() => {})
      .then(() => setTreeReloadToken((token) => token + 1));
  };

  const revealPath = (path: string) => {
    if (!path) {
      return;
    }
    void postDaemon("/api/core/fs/reveal", { path }).catch(() => {});
  };

  const copyPath = (path: string) => {
    if (!path) {
      return;
    }
    void copyTextToClipboard(path);
  };

  const copyFile = (path: string) => {
    if (!path) {
      return;
    }
    void postDaemon("/api/core/fs/copy", {
      from: path,
      to: `${parentDirectory(path)}/${tabTitleFromPath(path)}`,
      paths: [path],
    })
      .catch(() => {})
      .then(() => setTreeReloadToken((token) => token + 1));
  };

  return (
    <section
      className={className ? `lunac-preview-panel ${className}` : "lunac-preview-panel"}
      data-sidebar={sidebarVisible ? "true" : "false"}
    >
      <header className="lunac-preview-panel__top">
        <div className="lunac-preview-panel__actions" ref={menuGroupRef}>
          {(["files", "panels"] as PreviewMenuGroup[]).map(menuGroup)}
        </div>
        <div className="lunac-preview-panel__top-tail" aria-hidden="true" />
      </header>

      <div className="lunac-preview-panel__body">
        {newFilePrompt ? (
          <form
            className="lunac-preview-newfile"
            data-testid="preview-new-file-bar"
            onSubmit={(event) => {
              event.preventDefault();
              const base = newFilePrompt.parent;
              const name = newFileName;
              setNewFilePrompt(null);
              setNewFileName("");
              createWorkspaceFile(base, name);
            }}
          >
            <span className="lunac-preview-newfile__label">新建文件</span>
            <input
              className="lunac-preview-newfile__input"
              data-testid="preview-new-file-input"
              type="text"
              value={newFileName}
              autoFocus
              spellCheck={false}
              autoComplete="off"
              placeholder="文件名（回车确认，Esc 取消）"
              aria-label="新文件名"
              onChange={(event) => setNewFileName(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Escape") {
                  event.preventDefault();
                  setNewFilePrompt(null);
                  setNewFileName("");
                }
              }}
            />
            <span className="lunac-preview-newfile__hint" aria-hidden="true">
              回车确认 · Esc 取消
            </span>
            <button
              type="submit"
              className="lunac-preview-newfile__button"
              data-testid="preview-new-file-confirm"
            >
              创建
            </button>
            <button
              type="button"
              className="lunac-preview-newfile__button"
              data-testid="preview-new-file-cancel"
              onClick={() => {
                setNewFilePrompt(null);
                setNewFileName("");
              }}
            >
              取消
            </button>
          </form>
        ) : null}
        <div className="lunac-preview-panel__main">
          <div className="lunac-preview-panel__tabstrip">
            <TabBar
              tabs={visiblePreviewTabs(tabs)}
              activeTabId={activeId}
              onSelect={(id) => {
                // 侧对话标签点开时同时把 controller 指向那条会话，标题/消息/模型跟着它。
                const picked = tabs.find((tab) => tab.id === id);
                if (picked?.kind === "side-chat" && picked.target) {
                  sideChat?.controller.selectSession(picked.target);
                }
                setActiveId(id);
              }}
              onClose={closeTab}
              onReorder={reorder}
              onCloseOthers={closeOthers}
              onCloseToRight={closeToRight}
              onCloseAll={closeAll}
              onCopyPath={copyTabPath}
              onRevealInExplorer={revealTab}
              onOpenDirectory={openTabDirectory}
              runningTabIds={runningTabIds}
            />
          </div>

          <div className="lunac-preview-panel__editor">
            {activeTab.kind !== "context" && activeTab.kind !== "review" ? (
              <FloatingWorkspaceDrawer
              projects={projects}
              projectRoot={projectRoot}
              workspaceRoot={workspaceRoot}
              loadDirectory={loadDirectory}
              onOpenFile={(path) => openFile(path)}
              onSelectSession={(sessionId) => onOpenSession?.(sessionId)}
              onChangeWorkspace={onSwitchWorkspace ?? onOpenPicker}
              onAddFile={onOpenPicker}
              onCreateFile={(parent) => {
                const base = parent || projectRoot || "";
                setNewFileName("untitled.txt");
                setNewFilePrompt({ parent: base });
              }}
              onRevealInExplorer={revealPath}
              onCopyPath={copyPath}
              onCopy={copyFile}
              onDelete={deletePath}
              externalItems={externalItems}
              onClearExternal={() => setExternalItems([])}
              onRemoveExternalItem={(path) => {
                setExternalItems((current) => current.filter((item) => item !== path));
              }}
              focusPath={treeFocus.path}
              focusNonce={treeFocus.nonce}
              viewRequest={treeViewRequest}
              onSearchWorkspaceFiles={searchWorkspaceFiles}
              modifiedCount={modifiedCount}
              deletedCount={deletedCount}
              open={sidebarVisible}
              onOpenChange={setSidebarVisible}
            />
            ) : null}
            <div
              className="lunac-preview-panel__content"
              data-side-chat={sideChatOpen && sideChat ? "true" : "false"}
              hidden={activeCachedTool}
            >
              {sideChatOpen && sideChat ? (
                <SideChatDrawer
                  /* key 绑到会话上：切标签即重挂草稿/引用/弹层，不会串会话。 */
                  key={sideChatTabSessionId || "side-chat"}
                  controller={sideChat.controller}
                  onSend={sideChat.onSend}
                  onStop={sideChat.onStop}
                  onSync={sideChat.onSync}
                  onQuoteToMain={sideChat.onQuoteToMain}
                  models={sideChat.models}
                  defaultModelId={sideChat.defaultModelId}
                  sourceSessionId={sideChat.sourceSessionId}
                  sourceSessionTitle={sideChat.sourceSessionTitle}
                  onJumpToSource={sideChat.onJumpToSource}
                  pending={sideChatPending ?? sideChat.pending ?? null}
                  onPendingConsumed={() => {
                    setSideChatPending(null);
                    sideChat.onPendingConsumed?.();
                  }}
                />
              ) : activeTab.kind === "context" ? (
                <ContextTab
                  data={context}
                  onCompact={onCompactContext}
                  onTrimToolOutputs={onTrimToolOutputs}
                  onExport={onExportContext}
                />
              ) : activeTab.kind === "review" ? (
                <ReviewTab
                  groups={reviewGroups ?? []}
                  sessionFiles={reviewFiles}
                  readFile={reviewReadFile}
                  onOpenFile={onOpenReviewFile}
                  requestNonce={reviewTabRequest?.nonce ?? 0}
                  workspaceRoot={workspaceRoot}
                  sessionId={context?.sessionId}
                  focusRequest={reviewFocusRequest}
                />
              ) : worktreeActive ? (
                <WorktreePanel
                  items={worktrees}
                  metrics={worktreeMetrics}
                  loading={worktreeLoading}
                  error={worktreeError}
                  onOpenDiff={(path) => {
                    const resolved = resolveWorkspaceRelativePath(path, workspaceRoot);
                    if (onOpenWorktreeDiff) {
                      onOpenWorktreeDiff(resolved);
                    } else {
                      openFile(resolved);
                    }
                  }}
                  onResolveConflicts={onResolveWorktreeConflicts}
                  onRefresh={onRefreshWorktrees}
                />
              ) : activeTab.kind === "workspace" ? (
                <div className="lunac-preview-panel__empty">
                  {/* 空态也露出路径搜索栏：展开预览即可直接输路径/搜文件打开。 */}
                  <WorkspacePathBar
                    path=""
                    workspaceRoot={workspaceRoot}
                    onOpenPath={(next) => {
                      const raw = (next ?? "").trim();
                      if (!raw) {
                        return;
                      }
                      const absolute = /^([a-zA-Z]:[\\/]|\\\\|\/)/.test(raw);
                      openFile(absolute || !workspaceRoot ? raw : `${workspaceRoot}/${raw}`);
                    }}
                    onSearchWorkspaceFiles={searchWorkspaceFiles}
                  />
                  <div className="lunac-preview-panel__empty-text">
                    AI 的产出物和修改文件会自动出现在这里
                  </div>
                  <div className="lunac-preview-panel__empty-actions">
                    <button
                      type="button"
                      className="lunac-preview-panel__quick"
                      onClick={() => {
                        onOpenPicker?.();
                      }}
                    >
                      打开文件
                    </button>
                    <button
                      type="button"
                      className="lunac-preview-panel__quick"
                      onClick={openTerminal}
                    >
                      打开终端
                    </button>
                  </div>
                </div>
              ) : renderTab ? (
                renderTab(activeTab)
              ) : activeImagePath ? (
                <ImagePreview path={activeImagePath} />
              ) : activeReview ? (
                <MonacoDiffView
                  path={activeTab.target || activeTab.title}
                  original={activeReview.original}
                  modified={activeReviewText}
                  onAcceptHunk={() => {
                    void postDaemon("/api/core/fs/write", {
                      path: activeTab.target,
                      content: activeReviewText,
                    }).catch(() => {});
                  }}
                  onRejectHunk={(index) => {
                    const next = rejectHunk(activeReview.original, activeReviewText, index);
                    if (next !== null) {
                      setReviewEdits((edits) => ({ ...edits, [activeReviewPath]: next }));
                    }
                  }}
                />
              ) : activeTab.kind === "file" && activeTab.target ? (
                <TextFilePreview
                  path={activeTab.target}
                  resolvePath={resolveBareFileName}
                  workspace={workspaceRoot}
                  workspaceRoot={workspaceRoot}
                  onOpenPath={(next) => {
                    const raw = (next ?? "").trim();
                    if (!raw) {
                      return;
                    }
                    // 绝对路径原样打开；相对路径按工作区根拼成绝对路径。
                    const absolute = /^([a-zA-Z]:[\\/]|\\\\|\/)/.test(raw);
                    openFile(absolute || !workspaceRoot ? raw : `${workspaceRoot}/${raw}`);
                  }}
                  onSearchWorkspaceFiles={searchWorkspaceFiles}
                  onResolved={(resolved) => {
                    // Repair the tab in place so the next open uses the real path.
                    setTabs((current) =>
                      current.map((tab) =>
                        tab.id === activeTab.id && tab.kind === "file"
                          ? {
                              ...tab,
                              id: previewFileTabId(resolved),
                              target: resolved,
                              title: tabTitleFromPath(resolved),
                            }
                          : tab,
                      ),
                    );
                    setActiveId(previewFileTabId(resolved));
                  }}
                />
              ) : (
                <div className="lunac-preview-panel__file-placeholder">
                  {activeTab.target || activeTab.title}
                </div>
              )}
            </div>

            {/* 后台保活: Computer Use / URL tabs stay mounted while the user looks
                at another tab. `display: none` keeps the session, its webview and
                any in-flight request alive; unmounting used to kill them. */}
            {cacheableToolTabs.map((toolTab) => (
              <div
                key={toolTab.id}
                className="lunac-preview-panel__content lunac-preview-panel__content--cached"
                data-cached-tool={toolTab.kind}
                data-tab-id={toolTab.id}
                hidden={toolTab.id !== activeTab.id}
                aria-hidden={toolTab.id !== activeTab.id ? "true" : undefined}
              >
                {toolTab.kind === "computer-use" ? (
                  <ComputerUsePanel
                    source={computerUse}
                    onBusyChange={setComputerUseBusy}
                  />
                ) : (
                  <UrlPreview
                    url={toolTab.target ?? ""}
                    onNavigate={(next) => navigateUrlTab(toolTab.id, next)}
                  />
                )}
              </div>
            ))}

            {terminalVisible ? (
              <section className="lunac-preview-terminal" aria-label="内嵌终端">
                <header className="lunac-preview-terminal__head">
                  <span className="lunac-preview-terminal__dot" aria-hidden="true" />
                  <div className="lunac-preview-terminal__tabs" role="tablist" aria-label="终端会话">
                    {terminalTabs.map((terminal) => (
                      <div
                        key={terminal.id}
                        className="lunac-preview-terminal__tab"
                        data-active={terminal.id === activeTerminalId ? "true" : "false"}
                      >
                        <button
                          type="button"
                          role="tab"
                          aria-label={terminal.label}
                          aria-selected={terminal.id === activeTerminalId}
                          className="lunac-preview-terminal__tab-label"
                          onClick={() => setActiveTerminalId(terminal.id)}
                        >
                          {terminal.label}
                        </button>
                        <button
                          type="button"
                          className="lunac-preview-terminal__tab-close"
                          aria-label={`关闭 ${terminal.label}`}
                          onClick={() => closeTerminal(terminal.id)}
                        >
                          ×
                        </button>
                      </div>
                    ))}
                    <button
                      type="button"
                      className="lunac-preview-terminal__tab-add"
                      aria-label="新建终端"
                      title="新建终端"
                      onClick={addTerminal}
                    >
                      +
                    </button>
                  </div>
                  <span className="lunac-preview-terminal__spacer" />
                  <button
                    type="button"
                    className="lunac-preview-terminal__action"
                    aria-label="关闭终端面板"
                    title="关闭终端面板"
                    onClick={() => setTerminalOpen(false)}
                  >
                    ×
                  </button>
                </header>
                <div className="lunac-preview-terminal__body">
                  {terminalTabs.map((terminal) => (
                    <div
                      key={terminal.id}
                      className="lunac-preview-terminal__pane"
                      data-testid={`terminal-pane-${terminal.id}`}
                      hidden={terminal.id !== activeTerminalId}
                    >
                      {renderTerminal ? (
                        renderTerminal(terminal.id === activeTerminalId, terminal.id)
                      ) : (
                        // No daemon handshake means no PTY can exist. Showing a
                        // fake prompt here is what made the pane look like a
                        // working terminal that ignored every keystroke.
                        <div className="lunac-preview-terminal__hint" role="status">
                          <span className="lunac-preview-terminal__prompt">
                            终端不可用：本地守护进程未连接
                          </span>
                          <span className="lunac-preview-terminal__cursor" aria-hidden="true" />
                        </div>
                      )}
                    </div>
                  ))}
                </div>
              </section>
            ) : null}
          </div>
        </div>
      </div>

      {/*
        Wave 5.3: clicking a path outside the active workspace never uses a
        native `confirm()`. This in-app dialog offers a direct open or mounting
        the path into the 额外 category.
      */}
      {externalPrompt ? (
        <div
          className="lunac-preview-modal"
          data-testid="external-path-modal"
          role="dialog"
          aria-modal="true"
          aria-label="工作区外路径"
        >
          <div className="lunac-preview-modal__panel">
            <div className="lunac-preview-modal__title">该路径不在当前工作区内</div>
            <div className="lunac-preview-modal__path" title={externalPrompt.target}>
              {externalPrompt.target}
            </div>
            <div className="lunac-preview-modal__hint">
              选择直接打开，或挂载到「额外」分类以便稍后回到这里。
            </div>
            <div className="lunac-preview-modal__actions">
              <button
                type="button"
                className="lunac-preview-modal__action"
                data-testid="external-path-direct"
                onClick={openExternalDirect}
              >
                直接打开
              </button>
              <button
                type="button"
                className="lunac-preview-modal__action"
                data-primary="true"
                data-testid="external-path-mount"
                onClick={mountExternalPrompt}
              >
                挂载到「额外」分类
              </button>
            </div>
          </div>
        </div>
      ) : null}

      {commandInspector ? (
        <div
          className="lunac-preview-modal"
          data-testid="command-inspector"
          role="dialog"
          aria-modal="true"
          aria-label="命令详情"
        >
          <div className="lunac-preview-modal__panel">
            <div className="lunac-preview-modal__title">命令</div>
            <pre className="lunac-preview-modal__code">{commandInspector}</pre>
            <div className="lunac-preview-modal__actions">
              <button
                type="button"
                className="lunac-preview-modal__action"
                onClick={() => setCommandInspector(null)}
              >
                关闭
              </button>
            </div>
          </div>
        </div>
      ) : null}

      {!onOpenSearch ? (
        <UniversalSearch
          open={searchOpen}
          items={searchItems}
          scope="container"
          onClose={() => setSearchOpen(false)}
          onSelect={handleSearchSelect}
        />
      ) : null}
    </section>
  );
}
