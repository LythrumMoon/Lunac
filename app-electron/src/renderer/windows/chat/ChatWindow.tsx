/**
 * Full AI window assembly (EM-11 / VP-08).
 *
 * Sidebar | chat stream | preview workspace, with the advisory pill in the
 * 40px header, the flush dock + input card at the bottom, and optional side
 * chat. Wave 2 Track 2A：右缘 36px 极细磁吸栏（`WorkstationRail`）取代了原先
 * 悬浮割裂的 `> 预览` 拉杆 —— 四个图标直达文件预览 / 上下文 / 知识空间 /
 * 长期记忆；文件预览按钮开关整个工作站，底部按钮只开关上下文标签页，图标高亮跟随工作站内真实激活的标签页。The preview split animates via
 * flex-basis for 200ms; the chat stream is never unmounted by a toggle, so its
 * exact scrollTop survives.
 */

import { useEffect, useMemo, useRef, useState, useSyncExternalStore, type CSSProperties, type ReactNode } from "react";

import {
  UniversalSearch,
  type UniversalSearchItem,
} from "../../components/UniversalSearch";
import { ThemedBackdrop, useBackdropSettings } from "../../components/ThemedBackdrop";
import type {
  AdvisorySeverity,
  AdvisorySnapshot,
  AdvisoryStore,
} from "../../stores/advisoryStore";
import {
  AdvisoryQuestionnaireOverlay,
  AdvisoryToast,
} from "./AdvisoryOverlay";
import { notificationDiagnosticMessage } from "./notificationDiagnostic";
import type { ChatSessionMeta, SessionActivity } from "../../stores/chatStore";
import { AdvisoryHeaderPill } from "./AdvisoryHeaderPill";
import { ApprovalDock, type ApprovalRequest } from "./ApprovalDock";
import {
  ChatInputCard,
  insertInlineReferenceAtCaret,
  inlineReferenceToken,
  type ChatInputCardProps,
  type InputAttachment,
  type QuoteChip,
} from "./ChatInputCard";
import {
  ChatStream,
  jumpToQuotePassage,
  type ChatSelection,
  type ChatTurn,
  type ResumableRunInfo,
  type TodoItem,
} from "./ChatStream";
import { DockedStatusStrip, type DockedStatusStripProps } from "./DockedStatusStrip";
import type { RunningCommandItem } from "./TaskStatusBar";
import { SessionSidebar, type SessionSidebarProps } from "./SessionSidebar";
import { FloatingDownloadCenter } from "../../components/FloatingDownloadCenter";
import { WindowHeader } from "../../components/WindowHeader";
import { ArenaComparePanel } from "./ArenaComparePanel";
import { MemoryBadge } from "./MemoryBadge";
import { KnowledgeSpaceDrawer, loadKnowledgeDocs } from "./KnowledgeSpaceDrawer";
import { WorkstationRail, type WorkstationRailTab } from "../preview/WorkstationRail";
import { DynamicWelcomeStrip } from "./DynamicWelcomeStrip";
import { QueuedMessagesBar, type QueuedMessage } from "./QueuedMessagesBar";

/** 队列空态常量：避免每次渲染都造一个新数组。 */
const EMPTY_QUEUED: readonly QueuedMessage[] = [];

export const CHAT_SPLIT_MS = 200;

/**
 * Batch 5 / UI-3：对话区与预览工作区的相对宽度比例（预览占整个 chat 窗口的
 * 百分比），持久化到 localStorage，下次打开自动恢复。
 */
const PREVIEW_SPLIT_STORAGE_KEY = "lunac.chat.previewSplitRatio";
/** 预览区最小宽度（px）+ 对话区最小宽度（px）：两侧都不会被拖扁。 */
const MIN_PREVIEW_WIDTH = 300;
const MIN_CHAT_WIDTH = 360;
/** 没有可用宽度时（未布局）的兜底比例，与原来固定的 44% 一致。 */
const DEFAULT_PREVIEW_RATIO = 44;

/** 左侧会话栏宽度：默认 220px，拖拽限制在 180～340px，持久化恢复。 */
const SIDEBAR_WIDTH_KEY = "lunac.chat.sidebarWidth";
export const SIDEBAR_WIDTH_DEFAULT = 220;
export const SIDEBAR_WIDTH_MIN = 180;
export const SIDEBAR_WIDTH_MAX = 340;

export function clampSidebarWidth(width: number): number {
  if (!Number.isFinite(width)) {
    return SIDEBAR_WIDTH_DEFAULT;
  }
  return Math.min(SIDEBAR_WIDTH_MAX, Math.max(SIDEBAR_WIDTH_MIN, Math.round(width)));
}

/** 读出持久化的会话栏宽度；缺失 / 损坏 / 越界时回到 220px。 */
export function readSidebarWidth(): number {
  try {
    const raw = window.localStorage?.getItem(SIDEBAR_WIDTH_KEY);
    const parsed = raw === null || raw === undefined ? NaN : Number(raw);
    return Number.isFinite(parsed) ? clampSidebarWidth(parsed) : SIDEBAR_WIDTH_DEFAULT;
  } catch {
    return SIDEBAR_WIDTH_DEFAULT;
  }
}

/** 读出持久化的比例；缺失 / 损坏 / 越界时回到 44%。 */
export function readPreviewSplitRatio(): number {
  try {
    const raw = window.localStorage?.getItem(PREVIEW_SPLIT_STORAGE_KEY);
    const parsed = raw === null || raw === undefined ? NaN : Number(raw);
    if (!Number.isFinite(parsed) || parsed <= 0 || parsed >= 100) {
      return DEFAULT_PREVIEW_RATIO;
    }
    return parsed;
  } catch {
    return DEFAULT_PREVIEW_RATIO;
  }
}

/** 把指针位置换算成预览区比例，并按两侧最小宽度夹住。 */
export function previewRatioFromPointer(
  clientX: number,
  workspace: { left: number; width: number } | null,
): number {
  if (!workspace || workspace.width <= 0) {
    return DEFAULT_PREVIEW_RATIO;
  }
  const previewWidth = workspace.left + workspace.width - clientX;
  const maxPreview = Math.max(0, workspace.width - MIN_CHAT_WIDTH);
  const clamped = Math.min(Math.max(previewWidth, MIN_PREVIEW_WIDTH), maxPreview);
  const ratio = (clamped / workspace.width) * 100;
  return Number.isFinite(ratio) ? Number(ratio.toFixed(2)) : DEFAULT_PREVIEW_RATIO;
}

const EMPTY_ADVISORY_SNAPSHOT: AdvisorySnapshot = {
  items: [],
  notificationsEnabled: true,
  mutedCategories: [],
  activeToast: null,
  toastPaused: false,
};

const noopSubscribe = () => () => undefined;
const emptyAdvisorySnapshot = () => EMPTY_ADVISORY_SNAPSHOT;

export const DEFAULT_PROMPT_CHIPS = [
  "分析当前工作区",
  "排查报错并修复",
  "总结最近改动",
] as const;

/**
 * One advisory id per pending approval. Closing its banner removes exactly that
 * item, so the header capsule badge counts pending approvals in real time.
 */
export function approvalAdvisoryId(request: ApprovalRequest): string {
  return `approval:${request.id}`;
}

export type ChatInputExtras = Omit<
  ChatInputCardProps,
  "value" | "onChange" | "onSend" | "onStop" | "running"
>;

export interface ChatWindowProps {
  sessionId: string;
  sessions?: ChatSessionMeta[];
  activeSessionId?: string | null;
  runningSessionIds?: readonly string[];
  activities?: Record<string, SessionActivity>;
  sidebarProps?: Omit<
    SessionSidebarProps,
    "sessions" | "activeSessionId" | "runningSessionIds" | "activities"
  >;

  turns: ChatTurn[];
  hasEarlier?: boolean;
  loadingEarlier?: boolean;
  onLoadEarlier?: () => void;
  onOpenFile?: (path: string) => void;
  onOpenUrl?: (url: string) => void;
  onOpenDiff?: (path: string, line?: number) => void;
  /** A non-image attachment bubble opens that file as a preview tab. */
  onOpenAttachmentFile?: (path: string) => void;
  /** Batch approval actions wired to the dock. */
  onAllowAll?: () => void;
  onDenyAll?: () => void;
  onAllowAlways?: (requestId: string) => void;
  onCopy?: (turn: ChatTurn) => void;
  onFork?: (turn: ChatTurn) => void;
  onRetryError?: () => void;
  /** 修复 2.1-A：更改文件卡片 `Review` 按钮 → 预览区 Review 标签页。 */
  /** F3：可选带 path —— 卡片文件行要求「进 Review 并定位该文件第一处改动」。 */
  onOpenReview?: (path?: string) => void;
  /** Unfinished turn the daemon can re-attach (`resumableRun`). */
  resumableRun?: ResumableRunInfo | null;
  onResumeRun?: (run: ResumableRunInfo) => void;
  onDismissResumableRun?: (run: ResumableRunInfo) => void;
  resumingRun?: boolean;

  /** Universal workspace search items; the trigger is hidden when omitted. */
  searchItems?: readonly UniversalSearchItem[];
  onSearchSelect?: (item: UniversalSearchItem) => void;
  searchOpen?: boolean;
  defaultSearchOpen?: boolean;
  onSearchOpenChange?: (open: boolean) => void;

  value: string;
  onChange: (value: string) => void;
  onSend?: (value: string) => void;
  onStop?: () => void;
  running?: boolean;
  inputProps?: ChatInputExtras;

  approvals?: ApprovalRequest[];
  onApproval?: (
    requestId: string,
    decision: "allow" | "deny",
    updatedInput?: Record<string, unknown>,
  ) => void;
  dockProps?: DockedStatusStripProps;
  convergedCard?: ReactNode;
  sideChat?: ReactNode;
  /** Compact task bar above the composer, fed from `TodoWrite` input. */
  todos?: readonly TodoItem[];
  onDismissTodos?: () => void;
  /** Host-owned sidebar visibility, e.g. opened by the `/sessions` command. */
  sidebarOpen?: boolean;
  onSidebarOpenChange?: (open: boolean) => void;

  advisoryStore?: AdvisoryStore;
  onOpenAdvisoryPanel?: () => void;
  onOpenAdvisorySeverity?: (severity: AdvisorySeverity) => void;
  /** `提问 AI` inside the advisory overlay pre-fills the main composer. */
  onAskAi?: (text: string) => void;

  /** 工作站内当前激活的标签页（宿主回报）；磁吸栏高亮以此为准。 */
  workstationActiveTab?: WorkstationRailTab | null;
  previewOpen?: boolean;
  defaultPreviewOpen?: boolean;
  onPreviewOpenChange?: (open: boolean) => void;
  preview?: ReactNode;
  previewTitle?: string;
  /**
   * Wave 2 Track 2A：右缘磁吸栏点「知识空间 / 长期记忆」时，优先请宿主在右侧
   * 工作站里打开对应特别标签页；不传则回退到 ChatWindow 自带的浮层抽屉。
   */
  onOpenWorkstationTab?: (tab: WorkstationRailTab) => void;
  /** Overrides the pull-tab file badge; defaults to the active session's modified files. */
  modifiedFileCount?: number;
  /** Overrides the pull-tab command status; defaults to the active session activity. */
  runningCommand?: string | null;
  /** 多条并行后台命令 / 持久终端（与 runningCommand 兼容并存）。 */
  runningCommands?: readonly RunningCommandItem[];
  /** Aborts the background command surfaced in the resident task bar. */
  onStopRunningCommand?: (id?: string) => void;

  title?: string;
  pinned?: boolean;
  onTogglePin?: () => void;
  onMinimize?: () => void;
  onClose?: () => void;
  /** Opens the directory picker that binds the active project workspace. */
  onAddProject?: () => void;
  /** Side chat lives in the Preview workspace now; kept for callers that still pass it. */
  onOpenSideChat?: () => void;
  sideChatOpen?: boolean;

  promptChips?: readonly string[];
  onSelectPrompt?: (prompt: string) => void;
  /**
   * Hands a passage selected in the stream to the side chat tab in the preview
   * workspace. Omitted means the capsule shows only `引用`.
   */
  onSideChatQuote?: (selection: ChatSelection) => void;
  visible?: boolean;
  /** Embedded full-area AI settings view; keeps the chat mounted underneath. */
  settingsView?: ReactNode;
  /**
   * 模块 5：内核切换提醒。`coreSwitchNotice` 是顶部 2.5s 自动消失的轻提示文案，
   * 配合对话流内的切换提示条一起展示。
   */
  coreSwitchNotice?: string;
}

export function ChatWindow({
  sessionId,
  sessions = [],
  activeSessionId = null,
  runningSessionIds = [],
  activities = {},
  sidebarProps,
  turns,
  hasEarlier = false,
  loadingEarlier = false,
  onLoadEarlier,
  onOpenFile,
  onOpenUrl,
  onOpenDiff,
  onOpenAttachmentFile,
  onAllowAll,
  onDenyAll,
  onAllowAlways,
  onCopy,
  onFork,
  onRetryError,
  onOpenReview,
  resumableRun = null,
  onResumeRun,
  onDismissResumableRun,
  resumingRun = false,
  searchItems,
  onSearchSelect,
  searchOpen,
  defaultSearchOpen = false,
  onSearchOpenChange,
  value,
  onChange,
  onSend,
  onStop,
  running = false,
  inputProps,
  approvals = [],
  onApproval,
  dockProps,
  convergedCard,
  sideChat,
  todos = [],
  // Kept on the props interface for callers that still reset the list; the
  // inline Todo card owns its own collapse state now.
  onDismissTodos: _onDismissTodos,
  sidebarOpen,
  onSidebarOpenChange,
  advisoryStore,
  onOpenAdvisoryPanel,
  onOpenAdvisorySeverity,
  onAskAi,
  previewOpen,
  workstationActiveTab,
  defaultPreviewOpen = false,
  onPreviewOpenChange,
  preview,
  previewTitle: _previewTitle = "预览",
  onOpenWorkstationTab,
  modifiedFileCount: _modifiedFileCount,
  runningCommand,
  runningCommands,
  onStopRunningCommand,
  title = "AI 助手",
  pinned = false,
  onTogglePin,
  onMinimize,
  onClose,
  onAddProject,
  onOpenSideChat,
  sideChatOpen: controlledSideChatOpen,
  promptChips = DEFAULT_PROMPT_CHIPS,
  onSelectPrompt,
  onSideChatQuote,
  visible = true,
  settingsView,
  coreSwitchNotice,
}: ChatWindowProps) {
  const [internalOpen, setInternalOpen] = useState(defaultPreviewOpen);
  const [arenaOpen, setArenaOpen] = useState(false);
  const [kbOpen, setKbOpen] = useState(false);
  const [memoryOpen, setMemoryOpen] = useState(false);
  /** 宿主未接回调时的本地兜底记录；正常路径由工作站回报真实激活标签页。 */
  const [localRailTab, setLocalRailTab] = useState<WorkstationRailTab | null>(null);
  const railTab = onOpenWorkstationTab ? (workstationActiveTab ?? null) : localRailTab;
  /** 知识空间已挂载资料数，驱动磁吸栏上那枚微光点。 */
  const [knowledgeCount, setKnowledgeCount] = useState<number>(
    () => loadKnowledgeDocs().filter((doc) => doc.mounted).length,
  );
  /** Batch 5 / UI-3：预览区占工作区的比例（拖拽分割线可调，持久化恢复）。 */
  const [splitRatio, setSplitRatio] = useState<number>(() => readPreviewSplitRatio());
  const [splitDragging, setSplitDragging] = useState(false);
  /**
   * 预览区的 `flex-basis` 百分比是相对**整个 flex 容器**（`.lunac-chat-window`）
   * 解析的，所以拖拽换算也必须量这一层，量内层会自己追自己、一路漂移。
   */
  const splitHostRef = useRef<HTMLElement | null>(null);
  /** 拖拽期间只写这个元素的 `--lunac-preview-ratio`，不走 React 重渲染。 */
  const previewPaneRef = useRef<HTMLElement | null>(null);
  /** 最新比例的事务外快照：拖拽中只改 ref，松手才 setState。 */
  const splitRatioRef = useRef<number>(splitRatio);
  splitRatioRef.current = splitRatio;
  const [internalSearchOpen, setInternalSearchOpen] = useState(defaultSearchOpen);
  const [internalSidebarHidden, setInternalSidebarHidden] = useState(false);
  /**
   * 并发对照（Arena Split）独占整屏：进入时临时隐藏左侧会话栏，退出时
   * `arenaOpen` 回到 false 自动恢复（不改写宿主传进来的 `sidebarOpen`）。
   */
  const sidebarHidden =
    (sidebarOpen === undefined ? internalSidebarHidden : !sidebarOpen) || arenaOpen;
  const [advisoryPanelOpen, setAdvisoryPanelOpen] = useState(false);
  const [advisorySeverity, setAdvisorySeverity] = useState<AdvisorySeverity | undefined>();
  const [fallbackPinned, setFallbackPinned] = useState(pinned);
  const [quotes, setQuotes] = useState<QuoteChip[]>([]);
  /** Batch 3 / Quote-1：引用「跳转」没命中时的轻提示。 */
  const [quoteJumpNotice, setQuoteJumpNotice] = useState<string | null>(null);
  const quoteJumpTimer = useRef<number | null>(null);
  /**
   * 切片 3：按 `sessionId` 隔离的待发送队列。当前会话正在流式输出时，用户敲下
   * 的消息不再打断回答，而是排进这里；回答结束回到空闲态后自动出队发送。
   */
  const [queuedBySession, setQueuedBySession] = useState<Record<string, QueuedMessage[]>>({});
  /** 已出队、正等待输入框 / 附件区落定再真正发出的那一条。 */
  const [pendingFlush, setPendingFlush] = useState<{
    sessionKey: string;
    message: QueuedMessage;
  } | null>(null);
  const queuedSeq = useRef(0);
  const queueKey = sessionId || activeSessionId || "main";
  const queuedMessages = queuedBySession[queueKey] ?? EMPTY_QUEUED;
  // Batch 11：三层背景 Layer 2（可读性护盾）只在真的设了壁纸时才铺。
  const backdropSettings = useBackdropSettings();
  const hasBackdropPicture = Boolean(backdropSettings.image);
  const streamWrapRef = useRef<HTMLDivElement | null>(null);
  const approvalAdvisoryIds = useRef<string[]>([]);
  const advisorySnapshot = useSyncExternalStore(
    advisoryStore?.subscribe ?? noopSubscribe,
    advisoryStore?.getSnapshot ?? emptyAdvisorySnapshot,
  );
  const advisoryItems = advisorySnapshot.items;
  void advisoryItems;
  void activities;
  void activeSessionId;
  void runningSessionIds;
  const open = previewOpen ?? internalOpen;
  const searchIsOpen = searchOpen ?? internalSearchOpen;
  // 左侧会话栏与预览工作区完全独立开关：预览打开不再自动收起会话栏。
  const sidebarVisible = !sidebarHidden;
  const [sidebarWidth, setSidebarWidth] = useState<number>(() => readSidebarWidth());
  const [sidebarDragging, setSidebarDragging] = useState(false);
  const sidebarHostRef = useRef<HTMLDivElement | null>(null);
  const sidebarWidthRef = useRef<number>(sidebarWidth);
  sidebarWidthRef.current = sidebarWidth;
  // While the Preview workspace is open, Ctrl+P covers only that pane.
  const searchScope = open && preview ? ("container" as const) : ("viewport" as const);
  const empty = turns.length === 0 && value.trim().length === 0;
  const pinActive = onTogglePin ? pinned : fallbackPinned;
  void onOpenSideChat;
  void controlledSideChatOpen;
  void inputProps?.sideChatOpen;

  useEffect(() => {
    setFallbackPinned(pinned);
  }, [pinned]);

  /**
   * Batch 5 / UI-3：拖拽分割线时实时改比例；松手（或组件卸载）才写
   * localStorage，避免拖拽过程里每帧都落盘。
   */
  useEffect(() => {
    if (!splitDragging) {
      return;
    }
    let frame = 0;
    let pendingX: number | null = null;
    let latest = splitRatioRef.current;
    const flush = () => {
      frame = 0;
      if (pendingX === null) {
        return;
      }
      const rect = splitHostRef.current?.getBoundingClientRect();
      latest = previewRatioFromPointer(
        pendingX,
        rect ? { left: rect.left, width: rect.width } : null,
      );
      pendingX = null;
      // 拖拽过程只写 CSS 变量：不触发 React 重渲染，避免 Monaco / iframe 每帧重排。
      previewPaneRef.current?.style.setProperty("--lunac-preview-ratio", `${latest}%`);
      splitRatioRef.current = latest;
    };
    const onMove = (event: MouseEvent) => {
      pendingX = event.clientX;
      if (frame === 0) {
        frame = window.requestAnimationFrame(flush);
      }
    };
    const onUp = () => {
      if (frame !== 0) {
        window.cancelAnimationFrame(frame);
        flush();
      }
      // 松手才一次性提交到 React + localStorage。
      setSplitRatio(latest);
      setSplitDragging(false);
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    return () => {
      if (frame !== 0) {
        window.cancelAnimationFrame(frame);
      }
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
  }, [splitDragging]);

  useEffect(() => {
    if (splitDragging) {
      return;
    }
    try {
      window.localStorage?.setItem(PREVIEW_SPLIT_STORAGE_KEY, String(splitRatio));
    } catch {
      // 存储被禁用时只是不持久化，当前会话的比例照旧生效。
    }
  }, [splitDragging, splitRatio]);

  /**
   * 会话栏拖拽：同样走 rAF 写 CSS 变量，松手才提交 state + 落盘，
   * 拖动时一帧也不触发左侧列表的重渲染。
   */
  useEffect(() => {
    if (!sidebarDragging) {
      return;
    }
    let frame = 0;
    let pendingX: number | null = null;
    let latest = sidebarWidthRef.current;
    const flush = () => {
      frame = 0;
      if (pendingX === null) {
        return;
      }
      const rect = sidebarHostRef.current?.getBoundingClientRect();
      if (rect) {
        latest = clampSidebarWidth(pendingX - rect.left);
      }
      pendingX = null;
      sidebarHostRef.current?.style.setProperty("--lunac-sidebar-width", `${latest}px`);
      sidebarWidthRef.current = latest;
    };
    const onMove = (event: MouseEvent) => {
      pendingX = event.clientX;
      if (frame === 0) {
        frame = window.requestAnimationFrame(flush);
      }
    };
    const onUp = () => {
      if (frame !== 0) {
        window.cancelAnimationFrame(frame);
        flush();
      }
      setSidebarWidth(latest);
      setSidebarDragging(false);
      try {
        window.localStorage?.setItem(SIDEBAR_WIDTH_KEY, String(latest));
      } catch {
        // 存不了也不影响本次会话。
      }
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    return () => {
      if (frame !== 0) {
        window.cancelAnimationFrame(frame);
      }
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
  }, [sidebarDragging]);

  /**
   * Command approval reminders ride the same iOS banner. Every resolved or
   * dismissed approval drops its advisory item so the header pill badge stays
   * in exact sync with what the user still sees.
   */
  useEffect(() => {
    if (!advisoryStore) {
      return;
    }
    const liveIds: string[] = [];
    for (const request of approvals) {
      const id = approvalAdvisoryId(request);
      liveIds.push(id);
      if (advisoryStore.getSnapshot().items.some((item) => item.id === id)) {
        continue;
      }
      advisoryStore.push({
        id,
        categoryKey: id,
        dedupKey: id,
        severity: "warning",
        title: request.title || "命令审批",
        detail:
          (request.kind === "tool" ? request.command : "") ||
          (request.kind === "tool" ? request.description : "") ||
          "",
        suggestion: "在下方审批卡片中允许或拒绝该命令",
      });
    }
    // An approval answered elsewhere (or withdrawn by the agent) clears its
    // banner without waiting for the user to close it.
    for (const id of approvalAdvisoryIds.current) {
      if (!liveIds.includes(id)) {
        advisoryStore.dismiss(id);
      }
    }
    approvalAdvisoryIds.current = liveIds;
  }, [advisoryStore, approvals]);

  // Switching conversations drops quotes that point at another session's turns.
  useEffect(() => {
    setQuotes([]);
  }, [sessionId]);

  /**
   * 2.5-A：划词「引用 Ctrl+L」不再往输入框上方堆一整行引用条，而是把引用
   * 以内联 `@` 芯片的形式直接插进正文**当前光标处**（`[[ref]]…[[/ref]]`
   * 令牌），与文字同行混排。同一个段落重复引用只留一份。
   */
  const addQuote = (selection: ChatSelection) => {
    const token = inlineReferenceToken(selection.excerpt);
    if (value.includes(token)) {
      return;
    }
    onChange(insertInlineReferenceAtCaret(value, token));
  };

  const removeQuote = (id: string) => {
    setQuotes((current) => current.filter((quote) => quote.id !== id));
  };

  const quoteToSideChat = (selection: ChatSelection) => {
    // The capsule hands the passage to the Preview 侧对话 tab, which prefills
    // its own input — the main composer stays untouched.
    onSideChatQuote?.(selection);
  };

  const sendWithQuotes = (message: string) => {
    // 任何一次真实发送都结束「待出队」暂存，避免残留的 pendingFlush 把队列卡住。
    setPendingFlush(null);
    onSend?.(message);
    setQuotes([]);
  };

  /** 附件区清空 / 回填：附件真身归宿主所有，这里只挪引用。 */
  const clearComposerAttachments = (attachments: readonly InputAttachment[]) => {
    for (const attachment of attachments) {
      inputProps?.onRemoveAttachment?.(attachment.id ?? attachment.path);
    }
  };

  const restoreComposerAttachments = (attachments: readonly InputAttachment[]) => {
    if (attachments.length > 0) {
      inputProps?.onAttachFiles?.(attachments.slice());
    }
  };

  const dropQueued = (key: string, id: string) => {
    setQueuedBySession((previous) => ({
      ...previous,
      [key]: (previous[key] ?? []).filter((item) => item.id !== id),
    }));
  };

  /**
   * 切片 3：流式输出中按 Enter / 点发送 → 入队并清空输入框与附件区，
   * 绝不打断当前回答。
   */
  const enqueueMessage = (message: string) => {
    const attachments = (inputProps?.attachments ?? []).slice();
    if (!message.trim() && attachments.length === 0) {
      return;
    }
    queuedSeq.current += 1;
    const entry: QueuedMessage = {
      id: `queued-${Date.now()}-${queuedSeq.current}`,
      text: message,
      attachments,
      createdAt: Date.now(),
    };
    setQueuedBySession((previous) => ({
      ...previous,
      [queueKey]: [...(previous[queueKey] ?? []), entry],
    }));
    onChange("");
    setQuotes([]);
    clearComposerAttachments(attachments);
  };

  /** 输入框提交：`/compact` 控制指令在对话进行中也可立即执行；其余消息忙 → 排队、闲 → 照常发送。 */
  const handleComposerSend = (message: string) => {
    const isCompactCmd = /^\/compact(\s|$)/i.test(message.trim());
    if (running && !isCompactCmd) {
      enqueueMessage(message);
      return;
    }
    sendWithQuotes(message);
  };

  /** 队列「立即发送」：中止当前回答，出队后立刻发。 */
  const sendQueuedNow = (id: string) => {
    const target = queuedMessages.find((item) => item.id === id);
    if (!target) {
      return;
    }
    dropQueued(queueKey, id);
    onStop?.();
    setPendingFlush({ sessionKey: queueKey, message: target });
    onChange(target.text);
    setQuotes([]);
    restoreComposerAttachments(target.attachments);
  };

  /** 队列「编辑」：出队并把文本与附件回填到输入框。 */
  const editQueued = (id: string) => {
    const target = queuedMessages.find((item) => item.id === id);
    if (!target) {
      return;
    }
    dropQueued(queueKey, id);
    onChange(target.text);
    setQuotes([]);
    restoreComposerAttachments(target.attachments);
  };

  /**
   * 切片 3：回答回到空闲态 → 自动出队队首，先把文本与附件回填，再由下面
   * 那条 effect 在提交后真正发出（宿主读的是提交后的附件快照）。
   */
  useEffect(() => {
    if (running || pendingFlush) {
      return;
    }
    const head = (queuedBySession[queueKey] ?? [])[0];
    if (!head) {
      return;
    }
    setQueuedBySession((previous) => ({
      ...previous,
      [queueKey]: (previous[queueKey] ?? []).slice(1),
    }));
    setPendingFlush({ sessionKey: queueKey, message: head });
    onChange(head.text);
    setQuotes([]);
    if (head.attachments.length > 0) {
      inputProps?.onAttachFiles?.(head.attachments.slice());
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [running, pendingFlush, queuedBySession, queueKey]);

  useEffect(() => {
    if (!pendingFlush || running) {
      return;
    }
    if (pendingFlush.sessionKey !== queueKey) {
      return;
    }
    if (value !== pendingFlush.message.text) {
      return;
    }
    const { text } = pendingFlush.message;
    setPendingFlush(null);
    sendWithQuotes(text);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pendingFlush, running, value, queueKey]);

  /**
   * Batch 3 / Quote-1：内联引用面板的「跳转」。在对话流里按去空白后的原文定位
   * 并短时高亮；找不到只给一句轻提示，不抛错、不自动重试。
   */
  const jumpToQuote = (excerpt: string) => {
    const root = streamWrapRef.current;
    const hit = root ? jumpToQuotePassage(root, excerpt) : false;
    if (quoteJumpTimer.current !== null) {
      window.clearTimeout(quoteJumpTimer.current);
      quoteJumpTimer.current = null;
    }
    if (hit) {
      setQuoteJumpNotice(null);
      return;
    }
    setQuoteJumpNotice("未在当前对话流找到原文");
    quoteJumpTimer.current = window.setTimeout(() => {
      setQuoteJumpNotice(null);
      quoteJumpTimer.current = null;
    }, 2500);
  };

  useEffect(
    () => () => {
      if (quoteJumpTimer.current !== null) {
        window.clearTimeout(quoteJumpTimer.current);
      }
    },
    [],
  );

  /**
   * The live `TodoWrite` list belongs to the assistant turn that is currently
   * streaming, so it is attached to that turn and travels with it into the
   * `chat.db` history. Finished turns keep their own snapshot untouched.
   */
  const turnsWithTodos = useMemo<ChatTurn[]>(() => {
    if (todos.length === 0 || turns.length === 0) {
      return turns;
    }
    const lastIndex = turns.length - 1;
    const last = turns[lastIndex];
    if (!last || last.completed) {
      return turns;
    }
    if (last.todos === todos) {
      return turns;
    }
    const next = [...turns];
    next[lastIndex] = { ...last, todos: [...todos] };
    return next;
  }, [turns, todos]);

  const changeSidebarHidden = (next: boolean | ((hidden: boolean) => boolean)) => {
    const resolved = typeof next === "function" ? next(sidebarHidden) : next;
    if (sidebarOpen === undefined) {
      setInternalSidebarHidden(resolved);
    }
    onSidebarOpenChange?.(!resolved);
  };

  const togglePin =
    onTogglePin ??
    (() => {
      const bridge = window.lunac;
      const kind = bridge?.windowKind ?? "chat";
      const request = bridge?.togglePinWindow?.(kind);
      if (request) {
        request.then((next) => setFallbackPinned(next)).catch(() => undefined);
      } else {
        setFallbackPinned((current) => !current);
      }
    });

  if (!visible) {
    return null;
  }

  /**
   * Wave 2 Track 2A：右缘磁吸栏的四个入口。
   * 第一个图标（文件预览）开关整个工作站；其余图标展开工作站并切到对应
   * 标签页，不会再折叠工作站；高亮来自工作站回报的真实激活标签页。
   * 宿主没接 `onOpenWorkstationTab` 时退回原来的浮层抽屉 / 本地记录。
   */
  const activateRailTab = (tab: WorkstationRailTab) => {
    if (tab === "files") {
      if (open) {
        setOpen(false);
        return;
      }
      setKbOpen(false);
      setMemoryOpen(false);
      setArenaOpen(false);
      if (onOpenWorkstationTab) {
        setOpen(true);
        onOpenWorkstationTab("files");
        return;
      }
      setLocalRailTab("files");
      setOpen(true);
      return;
    }
    if (onOpenWorkstationTab) {
      setKbOpen(false);
      setMemoryOpen(false);
      setArenaOpen(false);
      setOpen(true);
      onOpenWorkstationTab(tab);
      return;
    }
    if (tab === "context") {
      if (open && localRailTab === "context") {
        setLocalRailTab(null);
        return;
      }
      setLocalRailTab("context");
      setOpen(true);
      return;
    }
    if (tab === "knowledge") {
      setMemoryOpen(false);
      setArenaOpen(false);
      setKbOpen((v) => !v);
      return;
    }
    if (tab === "memory") {
      setKbOpen(false);
      setArenaOpen(false);
      setMemoryOpen((v) => !v);
      return;
    }
    setLocalRailTab(tab);
    setOpen(true);
  };

  /**
   * 磁吸栏底部按钮：只显示 / 隐藏工作站里的「上下文」标签页，
   * 不控制工作站的开启和关闭（非上下文页时切过去，已在前台时由工作站关闭该页）。
   */
  const toggleContextTab = () => {
    setKbOpen(false);
    setMemoryOpen(false);
    setArenaOpen(false);
    if (onOpenWorkstationTab) {
      if (!open) {
        setOpen(true);
      }
      onOpenWorkstationTab("context");
      return;
    }
    if (open && localRailTab === "context") {
      setLocalRailTab(null);
      return;
    }
    setLocalRailTab("context");
    setOpen(true);
  };

  /** `/kb`（知识空间胶囊）：优先工作站特别标签页，否则回退旧抽屉。 */
  const openKnowledgePanel = () => {
    setMemoryOpen(false);
    setArenaOpen(false);
    if (onOpenWorkstationTab) {
      setKbOpen(false);
      setOpen(true);
      onOpenWorkstationTab("knowledge");
      return;
    }
    setKbOpen((v) => !v);
  };

  /** `/memory`（长期记忆胶囊）：优先工作站特别标签页，否则回退旧抽屉。 */
  const openMemoryPanel = () => {
    setKbOpen(false);
    setArenaOpen(false);
    if (onOpenWorkstationTab) {
      setMemoryOpen(false);
      setOpen(true);
      onOpenWorkstationTab("memory");
      return;
    }
    setMemoryOpen((v) => !v);
  };

  const setOpen = (next: boolean) => {
    if (previewOpen === undefined) {
      setInternalOpen(next);
    }
    onPreviewOpenChange?.(next);
    /**
     * F2：切换预览工作区不再撑大 / 收回外层 BrowserWindow —— 窗口宽度由用户
     * 决定（拖过的大小原样保留），Chat | Preview 直接在当前窗口内按记忆的
     * 分栏比例切开，宽度不再来回跳。
     */
  };

  const setSearchOpen = (next: boolean) => {
    if (searchOpen === undefined) {
      setInternalSearchOpen(next);
    }
    onSearchOpenChange?.(next);
  };

  const headerLeading = (
    <div className="lunac-chat-window__leading">
      <button
        type="button"
        className="lunac-chat-window__sidebar-toggle"
        aria-label={sidebarVisible ? "隐藏会话栏" : "显示会话栏"}
        aria-pressed={!sidebarVisible}
        title={sidebarVisible ? "隐藏会话栏" : "显示会话栏"}
        onClick={() => changeSidebarHidden((hidden) => !hidden)}
      >
        <svg
          width="15"
          height="15"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.9"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <rect x="3" y="4" width="18" height="16" rx="2" />
          <path d="M9 4v16" />
          {sidebarVisible ? <path d="M15 9l-3 3l3 3" /> : <path d="M13 9l3 3l-3 3" />}
        </svg>
      </button>
      {advisoryStore ? (
        <AdvisoryHeaderPill
          store={advisoryStore}
          onOpenPanel={() => {
            setAdvisoryPanelOpen(true);
            onOpenAdvisoryPanel?.();
          }}
          onOpenSeverity={(severity) => {
            setAdvisorySeverity(severity);
            setAdvisoryPanelOpen(true);
            onOpenAdvisorySeverity?.(severity);
          }}
        />
      ) : (
        <span className="lunac-chat-window__ai-label">AI 助手</span>
      )}
    </div>
  );

  return (
    <section
      className="lunac-chat-window"
      ref={splitHostRef}
      data-preview-open={open ? "true" : "false"}
      data-preview-dragging={splitDragging ? "true" : "false"}
      data-settings-open={settingsView ? "true" : "false"}
    >
      <div className="lunac-chat-window__chat-column">
        <WindowHeader
          // The leading advisory pill already carries the `AI 助手` label; keep a
          // custom title but do not print the default twice.
          title={title === "AI 助手" ? "" : title}
          leading={headerLeading}
          actions={null}
          pinned={pinActive}
          onTogglePin={togglePin}
          onMinimize={onMinimize}
          onClose={onClose}
        />

        {/* Wave 2 Track 2A：iOS 风格顶部通知横幅直接锚定到对话列
            （`.lunac-chat-window__chat-column`），而不是只覆盖消息流的
            `__main` —— 无论会话侧栏 / 右侧工作站开合，横幅与问卷弹层都
            100% 铺满对话区全宽，底部不再露出透明黑边。 */}
        {advisoryStore ? (
          <div className="lunac-chat-window__advisories" data-testid="advisory-layer">
            <AdvisoryToast store={advisoryStore} />
            {advisoryPanelOpen ? (
              <div className="lunac-chat-window__advisory-modal">
                <AdvisoryQuestionnaireOverlay
                  key={advisorySeverity ?? "all"}
                  store={advisoryStore}
                  initialSeverity={advisorySeverity}
                  onAskAi={
                    onAskAi
                      ? (item) => {
                          // Track 2A-5：`提问 AI` 发的是**结构化通知诊断消息**
                          // （稳定标记 + JSON 载荷），而不是一段随意纯文本；对话流
                          // 的用户气泡会把它渲染成专属诊断卡片。
                          onAskAi(notificationDiagnosticMessage(item));
                          setAdvisoryPanelOpen(false);
                        }
                      : undefined
                  }
                  onClose={() => setAdvisoryPanelOpen(false)}
                />
                <button
                  type="button"
                  className="lunac-chat-window__advisory-scrim"
                  aria-label="关闭提醒"
                  onClick={() => setAdvisoryPanelOpen(false)}
                />
              </div>
            ) : null}
          </div>
        ) : null}

      <div className="lunac-chat-window__body">
      <div
        className="lunac-chat-window__sidebar-slot"
        ref={sidebarHostRef}
        data-dragging={sidebarDragging ? "true" : "false"}
        data-hidden={sidebarVisible ? "false" : "true"}
        style={
          {
            "--lunac-sidebar-width": `${sidebarWidth}px`,
            // 栏位本身也要收起：只隐藏 rail 会留下 220px 的空列。
            ...(sidebarVisible ? {} : { display: "none" }),
          } as CSSProperties
        }
      >
        <SessionSidebar
          {...sidebarProps}
          onAddProject={sidebarProps?.onAddProject ?? onAddProject}
          sessions={sessions}
          activeSessionId={activeSessionId}
          runningSessionIds={runningSessionIds}
          activities={activities}
          hidden={!sidebarVisible}
        />
        {sidebarVisible ? (
          <div
            className="lunac-chat-window__sidebar-resizer"
            data-testid="session-sidebar-resizer"
            data-dragging={sidebarDragging ? "true" : "false"}
            role="separator"
            aria-orientation="vertical"
            aria-label="调整会话栏宽度"
            aria-valuemin={SIDEBAR_WIDTH_MIN}
            aria-valuemax={SIDEBAR_WIDTH_MAX}
            aria-valuenow={sidebarWidth}
            aria-valuetext={`会话栏宽度 ${sidebarWidth} 像素`}
            tabIndex={0}
            title="拖动调整会话栏宽度"
            onMouseDown={(event) => {
              event.preventDefault();
              setSidebarDragging(true);
            }}
            onDoubleClick={() => setSidebarWidth(SIDEBAR_WIDTH_DEFAULT)}
            onKeyDown={(event) => {
              if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") {
                return;
              }
              event.preventDefault();
              setSidebarWidth((current) =>
                clampSidebarWidth(current + (event.key === "ArrowRight" ? 16 : -16)),
              );
            }}
          />
        ) : null}
      </div>

        <div className="lunac-chat-window__workspace">
          <div
            className="lunac-chat-window__split"
            data-preview-open={open ? "true" : "false"}
            data-dragging={splitDragging ? "true" : "false"}
            style={{ transitionDuration: `${CHAT_SPLIT_MS}ms` }}
          >
            <main className="lunac-chat-window__main">
              <div className="lunac-chat-window__stream-wrap" ref={streamWrapRef}>
                {coreSwitchNotice ? (
                  <div
                    className="lunac-chat-window__core-toast"
                    data-testid="core-switch-toast"
                    role="status"
                  >
                    {coreSwitchNotice}
                  </div>
                ) : null}
                {quoteJumpNotice ? (
                  <div
                    className="lunac-chat-window__core-toast"
                    data-testid="quote-jump-toast"
                    role="status"
                  >
                    {quoteJumpNotice}
                  </div>
                ) : null}
                <ThemedBackdrop
                  className="lunac-themed-backdrop--chat"
                  scope="chat"
                />
                {hasBackdropPicture ? (
                  // Layer 2：AI 聊天正文区的柔和磨砂暗底（仅在有壁纸时）。
                  <div
                    className="lunac-themed-scrim lunac-themed-scrim--chat"
                    data-testid="chat-stream-scrim"
                    aria-hidden="true"
                  />
                ) : null}
                <ChatStream
                  sessionId={sessionId}
                  turns={turnsWithTodos}
                  hasEarlier={hasEarlier}
                  loadingEarlier={loadingEarlier}
                  onLoadEarlier={onLoadEarlier}
                  onOpenFile={onOpenFile}
                  onOpenUrl={onOpenUrl}
                  onOpenDiff={onOpenDiff}
                  onOpenAttachmentFile={onOpenAttachmentFile}
                  onCopy={onCopy}
                  onFork={onFork}
                  onRetryError={onRetryError}
                  onOpenReview={onOpenReview}
                  resumableRun={resumableRun}
                  onResumeRun={onResumeRun}
                  onDismissResumableRun={onDismissResumableRun}
                  resumingRun={resumingRun}
                  onQuoteSelection={addQuote}
                  onSideChatSelection={onSideChatQuote ? quoteToSideChat : undefined}
                  runningCommands={
                    runningCommands && runningCommands.length > 0
                      ? runningCommands
                      : runningCommand
                        ? [{ id: "single", label: runningCommand, startedAt: Date.now(), kind: "command" as const }]
                        : undefined
                  }
                  onStopRunningCommand={onStopRunningCommand}
                />
                {arenaOpen ? (
                  <div className="lunac-arena-overlay" data-testid="arena-overlay">
                    <ArenaComparePanel
                      models={(inputProps?.models ?? []).map((m) => ({
                        id: m.id,
                        name: m.name,
                        model: m.id,
                      }))}
                      defaultModelAId={inputProps?.activeModelId}
                      initialPrompt={value}
                      onAdopt={(payload) => {
                        inputProps?.onSelectModel?.(payload.modelId);
                        setArenaOpen(false);
                        onChange(
                          `[已采纳 ${payload.modelLabel} 的对照回答，继续深入]\n原问题：${payload.prompt}\n\n请基于以上方案继续：`,
                        );
                      }}
                      onClose={() => setArenaOpen(false)}
                    />
                  </div>
                ) : null}
                <KnowledgeSpaceDrawer
                  open={kbOpen}
                  onClose={() => setKbOpen(false)}
                  onInjectDocs={(docs) => {
                    setKnowledgeCount(docs.length);
                    const list = docs.map((d) => `- ${d.name} (${d.path})`).join("\n");
                    const prefix = `[挂载本地知识空间]\n${list}\n\n`;
                    onChange(value ? `${prefix}${value}` : prefix);
                  }}
                />
                <MemoryBadge
                  open={memoryOpen}
                  onClose={() => setMemoryOpen(false)}
                  onCorrectMemory={(prompt) => {
                    setMemoryOpen(false);
                    onChange(prompt);
                  }}
                />
                {empty ? (
                  <div className="lunac-chat-window__welcome" data-testid="chat-welcome">
                    <div className="lunac-chat-window__welcome-title">今天想让我做点什么？</div>
                    <div className="lunac-chat-window__welcome-sub">
                      描述目标，或从一个快速提示开始。
                    </div>
                    <div className="lunac-chat-window__prompt-chips">
                      {promptChips.map((prompt) => (
                        <button
                          key={prompt}
                          type="button"
                          className="lunac-chat-window__prompt-chip"
                          onClick={() => {
                            if (onSelectPrompt) {
                              onSelectPrompt(prompt);
                            } else {
                              onChange(prompt);
                            }
                          }}
                        >
                          {prompt}
                        </button>
                      ))}
                    </div>
                    <DynamicWelcomeStrip
                      workspaceName={
                        sessions.find((s) => s.id === activeSessionId)?.workspace
                          ? sessions
                              .find((s) => s.id === activeSessionId)!
                              .workspace.split(/[\\/]/)
                              .filter(Boolean)
                              .pop()
                          : undefined
                      }
                      onSelectPrompt={(prompt) => {
                        if (onSelectPrompt) {
                          onSelectPrompt(prompt);
                        } else {
                          onChange(prompt);
                        }
                      }}
                    />
                    <div className="lunac-chat-window__welcome-hints">
                      <span>Ctrl+F 查找对话</span>
                      <span>·</span>
                      <span>点击 @剪贴板 / @最近下载 快速注入上下文</span>
                      <span>·</span>
                      <span>预览标签页可拖出独立窗</span>
                    </div>
                  </div>
                ) : null}
              </div>

              <div className="lunac-chat-window__bottom" data-docked={dockProps ? "true" : "false"}>
                <FloatingDownloadCenter />
                {convergedCard}
                {approvals.length > 0 ? (
                  <ApprovalDock
                    requests={approvals}
                    running={running}
                    onSubmit={onApproval}
                    onStop={onStop}
                    onAllowAll={onAllowAll}
                    onDenyAll={onDenyAll}
                    onAllowAlways={onAllowAlways}
                  />
                ) : null}
                {dockProps && (dockProps.backgroundCount ?? 0) > 0 ? (
                  <DockedStatusStrip
                    {...dockProps}
                    onStop={running ? onStop : undefined}
                  />
                ) : null}
                {approvals.length > 0 ? null : (
                  <>
                    <QueuedMessagesBar
                      items={queuedMessages}
                      onSendNow={sendQueuedNow}
                      onEdit={editQueued}
                      onDelete={(id) => dropQueued(queueKey, id)}
                    />
                    <ChatInputCard
                      {...inputProps}
                      contextTabActive={open && railTab === "context"}
                      value={value}
                      onChange={onChange}
                      onSend={handleComposerSend}
                      onStop={onStop}
                      running={running}
                      quotes={quotes}
                      onRemoveQuote={removeQuote}
                      onJumpToQuote={jumpToQuote}
                      onAddProject={onAddProject}
                      onOpenArena={() => {
                        setKbOpen(false);
                        setMemoryOpen(false);
                        setArenaOpen((v) => !v);
                      }}
                      onOpenKnowledge={openKnowledgePanel}
                      onOpenMemory={openMemoryPanel}
                    />
                  </>
                )}
              </div>

            </main>
          </div>
        </div>
      </div>
      </div>

      {open ? (
        <div
          className="lunac-chat-window__resizer"
          data-testid="chat-preview-resizer"
          data-dragging={splitDragging ? "true" : "false"}
          role="separator"
          aria-orientation="vertical"
          aria-label="调整对话区与预览区的宽度"
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={Math.round(splitRatio)}
          aria-valuetext={`预览区占 ${Math.round(splitRatio)}%`}
          tabIndex={0}
          title="拖动调整对话区与预览区的宽度"
          onMouseDown={(event) => {
            event.preventDefault();
            setSplitDragging(true);
          }}
          onDoubleClick={() => setSplitRatio(DEFAULT_PREVIEW_RATIO)}
          onKeyDown={(event) => {
            // 键盘也能调：左右各走 4%，方向与拖拽一致（左 = 预览变大）。
            if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") {
              return;
            }
            event.preventDefault();
            const rect = splitHostRef.current?.getBoundingClientRect();
            if (!rect || rect.width <= 0) {
              return;
            }
            const step = (event.key === "ArrowLeft" ? 4 : -4) / 100;
            const pointerX = rect.left + rect.width * (1 - splitRatio / 100 - step);
            setSplitRatio(previewRatioFromPointer(pointerX, { left: rect.left, width: rect.width }));
          }}
        />
      ) : null}

      <aside
        id="lunac-chat-preview"
        className="lunac-chat-window__preview"
        ref={previewPaneRef}
        aria-hidden={open ? "false" : "true"}
        data-testid="chat-preview"
        style={{ "--lunac-preview-ratio": `${splitRatio}%` } as CSSProperties}
      >
        <div className="lunac-chat-window__preview-body lunac-chat-window__preview-body--flush">
          {preview ?? (
            <div className="lunac-chat-window__preview-empty">
              AI 的产出物和修改文件会自动出现在这里
            </div>
          )}
        </div>
      </aside>

      {/* Wave 2 Track 2A · 方案 B：右缘 36px 极细磁吸栏，取代原来悬浮割裂的
          `> 预览` 拉杆；四个图标直达文件预览 / 上下文 / 知识空间 / 长期记忆。 */}
      <WorkstationRail
        open={open}
        activeTab={railTab}
        knowledgeCount={knowledgeCount}
        onSelectTab={activateRailTab}
        onOpenSearch={searchItems ? () => setSearchOpen(true) : undefined}
        onToggleContextTab={onOpenWorkstationTab ? toggleContextTab : undefined}
      />

      {sideChat}

      {searchItems ? (
        <UniversalSearch
          open={searchIsOpen}
          items={searchItems}
          scope={searchScope}
          onClose={() => setSearchOpen(false)}
          onSelect={(item) => onSearchSelect?.(item)}
        />
      ) : null}

      {settingsView ? (
        <div className="lunac-chat-window__settings-layer" role="dialog" aria-modal="true" aria-label="AI 设置">
          {settingsView}
        </div>
      ) : null}
    </section>
  );
}
