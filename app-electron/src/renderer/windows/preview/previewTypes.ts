/**
 * Preview workspace shared types and static tables: the menu groups, the
 * storage keys / tree width bounds and the prop contract of `PreviewPanel`.
 */

import type { ReactNode } from "react";

import type { BuiltinCommandId, ChangeReviewFile } from "../../components/UniversalSearch";
import type { CardTarget } from "../chat/ChatStream";
import type { SubagentWorktreeItem, WorktreeMetricsSnapshot } from "../../api/daemonClient";
import type { WorkspaceDirectoryEntry, WorkspaceProject } from "./WorkspaceTree";
import type { SideChatController, SideChatSender } from "../chat/SideChatDrawer";
import type { ComputerUseDataSource } from "./ComputerUsePanel";
import type { CompactContextResult, ContextTabData } from "./ContextTab";
import type { ReviewTurnGroup } from "./ReviewTab";
import type { PreviewTab, PreviewTabKind } from "./TabBar";
import type { WorkstationRailTab } from "./WorkstationRail";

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

/**
 * Wave 2 Track 2B: special workspace tabs hosted inside the preview panel
 * (`知识空间` / `长期记忆`). They reuse the shared tab strip, resize and
 * collapse behaviors. `PreviewTabKind` itself lives in `TabBar.tsx`, which is
 * outside this batch's file scope, so the two extra kinds are widened here
 * through `previewTabKind` and stay fully assignable to `PreviewTab`.
 */
export type SpecialPreviewTabKind = "knowledge" | "memory";

export type ExtendedPreviewTabKind = PreviewTabKind | SpecialPreviewTabKind;

export function previewTabKind(tab: PreviewTab): ExtendedPreviewTabKind {
  return tab.kind as ExtendedPreviewTabKind;
}

function specialTab(kind: SpecialPreviewTabKind, title: string): PreviewTab {
  return {
    id: kind,
    title,
    kind: kind as unknown as PreviewTabKind,
    target: "",
  };
}

export const KNOWLEDGE_TAB: PreviewTab = specialTab("knowledge", "知识空间");
export const MEMORY_TAB: PreviewTab = specialTab("memory", "长期记忆");

function withSpecialTab(
  tabs: readonly PreviewTab[],
  template: PreviewTab,
): PreviewTab[] {
  const existing = tabs.find((tab) => tab.kind === template.kind);
  if (existing) {
    if (existing.title === template.title && existing.target === template.target) {
      return [...tabs];
    }
    return tabs.map((tab) =>
      tab.kind === template.kind
        ? { ...tab, title: template.title, target: template.target }
        : { ...tab },
    );
  }
  return [...tabs.map((tab) => ({ ...tab })), { ...template }];
}

/** Open the single 知识空间 tab: reuse the existing one when present. */
export function withKnowledgeTab(tabs: readonly PreviewTab[]): PreviewTab[] {
  return withSpecialTab(tabs, KNOWLEDGE_TAB);
}

/** Open the single 长期记忆 tab: reuse the existing one when present. */
export function withMemoryTab(tabs: readonly PreviewTab[]): PreviewTab[] {
  return withSpecialTab(tabs, MEMORY_TAB);
}

export interface PreviewTerminalTab {
  id: string;
  label: string;
}

export interface PreviewTabState {
  tabs: PreviewTab[];
  active: string;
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
  /** Wave 2 Track 2B: host request to focus the 知识空间 special tab. */
  knowledgeTabRequest?: { nonce?: number };
  /** Wave 2 Track 2B: host request to focus the 长期记忆 special tab. */
  memoryTabRequest?: { nonce?: number };
  /** 磁吸栏请求：展开工作站并切到对应标签页（files / context / knowledge / memory）。 */
  workstationTabRequest?: { tab: WorkstationRailTab; nonce?: number } | null;
  /** 工作站内当前激活的标签页；磁吸栏与底部上下文胶囊据此高亮。 */
  onActiveTabChange?: (tab: WorkstationRailTab | null) => void;
  /** Wave 2 Track 2B: 长期记忆「修正」prefills the composer. */
  onCorrectMemory?: (prompt: string) => void;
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

