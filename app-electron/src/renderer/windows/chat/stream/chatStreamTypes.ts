import { createContext, type ReactNode } from "react";
import { type TimelineStep, type TurnTerminalReason } from "../../../stores/chatStore";
import { type CoreModeEffective } from "../ChatInputCard";
import { type ChangedFile } from "../TurnChangedFilesDrawer";
import { type ClassifiedChatError } from "../errorClassification";
import { type TurnUsage } from "../usageTelemetry";
import { type TodoItem } from "./TodoWidgets";
import { type RunningCommandItem } from "../TaskStatusBar";
import { type ChatAction } from "./agentEventParsing";
import { type CardTarget } from "./cardTarget";

export const CHAT_READING_WIDTH = 1400;

export const ACTIVE_TAIL_THROTTLE_MS = 60;

/** 内容溢出的最小余量：只比可视区高出几像素时不算「可以滚动」。 */
const SCROLL_BOTTOM_OVERFLOW_SLACK = 24;

/** 用户离底部超过这个距离才提示回到底部。 */
const SCROLL_BOTTOM_DISTANCE = 80;

/**
 * 回到底部按钮的严格显示条件：
 * 必须已经有对话轮次、内容真正溢出可视区(超出 slack)、且用户已经离开底部。
 */
export function shouldShowScrollBottom(metrics: {
  hasTurns: boolean;
  scrollHeight: number;
  clientHeight: number;
  scrollTop: number;
}): boolean {
  const { hasTurns, scrollHeight, clientHeight, scrollTop } = metrics;
  if (!hasTurns) {
    return false;
  }
  if (!(scrollHeight > clientHeight + SCROLL_BOTTOM_OVERFLOW_SLACK)) {
    return false;
  }
  return scrollHeight - scrollTop - clientHeight > SCROLL_BOTTOM_DISTANCE;
}

export interface ChatTurn {
  id: string;
  revision: number;
  user?: string;
  answer: string;
  /**
   * Files the user attached to this question. Rendered as thumbnails / file
   * bubbles ABOVE the question bubble; the absolute disk path travels with the
   * turn so a thumbnail never has to guess where the file lives.
   */
  attachments?: ChatTurnAttachment[];
  /** Verbose reasoning, default-collapsed into one action line. */
  thinking?: string;
  /**
   * `seq`-ordered atomic steps for Wave 5.2. When present (new live turns and
   * restored turns that carry it) the transcript renders this strict timeline
   * instead of the legacy `thinking` + `actions` blocks; legacy turns without
   * it keep the old rendering untouched.
   */
  timelineSteps?: TimelineStep[];
  /** Structured tool actions, default-collapsed one-line summaries. */
  actions?: ChatAction[];
  process?: ReactNode;
  processCount?: number;
  files?: ChangedFile[];
  /**
   * `TodoWrite` list owned by this turn. It lives on the turn (and therefore in
   * the `chat.db` session history) instead of `mind.db`, so reloading a session
   * brings the inline step card back exactly as it was.
   */
  todos?: TodoItem[];
  tokens?: number;
  tokensPerSecond?: number;
  elapsedMs?: number;
  /** Wall clock when the user pressed send; never persisted. */
  startedAtMs?: number;
  /** `Date.now() - startedAtMs`, floored at 100ms, once the turn terminates. */
  durationMs?: number;
  /** Prompt + completion tokens reported by the final `result` frame. */
  totalTokens?: number;
  /** Output tokens per second, rounded to one decimal. */
  tokensPerSec?: number;
  /**
   * FULL usage breakdown of this turn (input / output / reasoning / cache read /
   * cache creation / cost / duration). Absolute counts, never deltas, so both
   * the composer capsule and the `上下文` tab read the same numbers.
   */
  usage?: TurnUsage;
  /** Characters of tool output this turn rendered; feeds 上下文构成 的工具输出. */
  toolOutputChars?: number;
  completed?: boolean;
  /**
   * Why the turn ended. A `completed` turn with no reason is treated as a
   * normal finish; pause / stop / crash / failure each get their own header
   * wording and all of them fold the timeline into one summary row.
   */
  terminalReason?: TurnTerminalReason;
  /** Classified failure shown as a friendly, expandable card. */
  error?: ClassifiedChatError;
  /**
   * 收到 `system/verify_reminder` 时若正文主回答已产出，锁定主回答不再降级进
   * 过程区，后续补跑核验命令产生的简短说明收进 `verificationNote`（收尾核验条）。
   */
  verificationLocked?: boolean;
  /** 收尾核验补跑轮的简短说明（紧凑折叠条展示在主回答正文下方）。 */
  verificationNote?: string;
  /**
   * 模块 5：本轮实际生效的内核（`CleanCore` / `HeavyCore`）与工具数量，
   * 来源是后端 `system:init` 下发的 `tool_profile`。
   */
  toolProfile?: CoreModeEffective;
  toolCount?: number;
  /**
   * 本轮生效内核与上一轮不同时记下上一档，用于在对话流顶部渲染模式切换提示条。
   */
  modeSwitchedFrom?: CoreModeEffective;
}

/** One attachment kept on a turn (image thumbnail or file bubble). */
export interface ChatTurnAttachment {
  id?: string;
  /** Exact absolute disk path, already normalized (no `\\?\` prefix). */
  path: string;
  name: string;
  /** Data URL for in-memory pasted images that carry no readable path. */
  previewUrl?: string;
  isImage?: boolean;
}

/** An unfinished turn the daemon can re-attach (`resumableRun`). */
export interface ResumableRunInfo {
  runId?: string;
  sessionId?: string;
  turn?: number;
  /** Summary of the command / tool that was cut off. */
  lastStep?: string;
  /** Epoch ms when the run was last touched. */
  interruptedAt?: number;
  status?: string;
}

export interface ChatStreamProps {
  sessionId: string;
  visible?: boolean;
  turns: ChatTurn[];
  hasEarlier?: boolean;
  loadingEarlier?: boolean;
  /**
   * An interrupted turn the daemon can re-attach (`resumableRun`). Renders the
   * compact resume bar under the stream: 「继续执行」re-attaches, 「忽略」hides it.
   */
  resumableRun?: ResumableRunInfo | null;
  /** Clicked 「继续执行」: re-attach the unfinished turn. */
  onResumeRun?: (run: ResumableRunInfo) => void;
  /** Clicked 「忽略」: hide the bar for this session. */
  onDismissResumableRun?: (run: ResumableRunInfo) => void;
  /** A resume request is in flight; the button reads 「正在继续…」. */
  resumingRun?: boolean;
  onLoadEarlier?: () => void;
  /** Active workspace root; lets cards classify in/out-of-workspace targets. */
  workspaceRoot?: string;
  /** Typed navigation handed to the Preview host (file / directory / ...). */
  onOpenCard?: (target: CardTarget) => void;
  /** `command` targets open the command inspector. */
  onOpenCommand?: (command: string) => void;
  /** Second argument is only present for typed directory targets. */
  onOpenFile?: (path: string, target?: CardTarget) => void;
  /** 流内双轨执行板：当前会话正在运行的后台命令列表。 */
  runningCommands?: readonly RunningCommandItem[];
  onStopRunningCommand?: (toolUseId?: string) => void;
  onOpenTerminal?: () => void;
  onOpenUrl?: (url: string) => void;
  onOpenDiff?: (path: string, line?: number) => void;
  /** A non-image attachment bubble: opens that file as a preview tab. */
  onOpenAttachmentFile?: (path: string) => void;
  onCopy?: (turn: ChatTurn) => void;
  onFork?: (turn: ChatTurn) => void;
  /**
   * M8 dual-snapshot history actions. The first argument is the 1-based turn
   * number the daemon expects. Omitted callbacks do not render their button.
   */
  onRewindTurn?: (turn: number, turnData: ChatTurn) => void;
  onForkTurn?: (turn: number, turnData: ChatTurn) => void;
  onRetryError?: () => void;
  /** 修复 2.1-A：更改文件卡片与过程内多文件折叠卡片共用。 */
  onOpenReview?: (path?: string) => void;
  /** Text selected inside a turn, offered as a floating quote capsule. */
  onQuoteSelection?: (selection: ChatSelection) => void;
  /** Sends the same selection to the side chat inside the preview workspace. */
  onSideChatSelection?: (selection: ChatSelection) => void;
  /**
   * Batch 2B: 侧对话专用。传了才在已完成且答案非空的 turn 底部渲染
   * 「引用到主对话」按钮，把该轮答案回灌主对话输入框；主对话不传，零影响。
   */
  onQuoteToMain?: (turn: ChatTurn) => void;
}

/**
 * Host-level history actions for the per-turn toolbar.
 *
 * `ChatWindow` forwards a fixed prop list to `ChatStream`, so the chat host
 * publishes these callbacks through context instead of threading two more
 * props through the assembly. The host leaves the value empty while the active
 * session is streaming, which hides the buttons during a live turn.
 */
export interface TurnHistoryActions {
  onRewindTurn?: (turn: number, turnData: ChatTurn) => void;
  onForkTurn?: (turn: number, turnData: ChatTurn) => void;
}

export const TurnHistoryActionsContext = createContext<TurnHistoryActions | null>(null);

/** A passage the user highlighted inside one turn of the stream. */
export interface ChatSelection {
  /** Stable id, also used as the composer quote-chip key. */
  id: string;
  turnId: string;
  /** 1-based position of the turn in the stream. */
  turnIndex: number;
  role: "user" | "assistant";
  /** Flattened excerpt, capped at `SELECTION_EXCERPT_MAX` characters. */
  excerpt: string;
}

/** Explicit tool actions only; live thinking gets its own in-stream block. */
export function turnActions(turn: ChatTurn): ChatAction[] {
  return [...(turn.actions ?? [])];
}

export interface ActionStreamProps {
  actions: readonly ChatAction[];
  onOpenDiff?: (path: string, line?: number) => void;
  /** Wave 5.3: a typed card target wins over the legacy diff callback. */
  onOpenCard?: (target: CardTarget) => void;
}

/** Backend marker for the read-only anti-spin gate (`[read-only-hard-gate]`). */
export const READ_ONLY_HARD_GATE_TAG = "[read-only-hard-gate]";

/** Calm one-line wording shown in place of the raw gate message. */
export const READ_ONLY_HARD_GATE_SUMMARY = "已触发只读防空转闸门，引导模型立即动手或汇报";

/** True when a tool output is the backend's read-only guard message. */
export function isReadOnlyHardGateOutput(output?: string): boolean {
  return (output ?? "").includes(READ_ONLY_HARD_GATE_TAG);
}
