/**
 * 1400px centered chat stream (EM-08).
 *
 * - completed turns are memoized by `turnId:revision`;
 * - the live tail is throttled to 60ms (~16fps) instead of a 60fps repaint;
 * - the stream only auto-loads earlier turns when the user scrolls upward to 0;
 * - hiding the stream or switching sessions unmounts the memoized list.
 */

import {
  createContext,
  memo,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
  type UIEvent,
} from "react";

import { ChatMarkdown } from "./ChatMarkdown";
import {
  QuoteRefIcon,
  inlineReferenceLabel,
  coreModeLabel,
  coreSwitchNotice,
  splitInlineReferences,
  restoreInlineReferences,
  type CoreModeEffective,
} from "./ChatInputCard";
import type { ApprovalRequest, QuestionApproval, ToolApproval } from "./ApprovalDock";
import type { ClassifiedChatError } from "./errorClassification";
import { type ChangedFile } from "./TurnChangedFilesDrawer";
import { TurnProcessCollapse } from "./TurnProcessCollapse";
import type { TurnUsage } from "./usageTelemetry";
import {
  sortTimelineSteps,
  type TimelineActionStep,
  type TimelineFileChangeStep,
  type TimelineStep,
  type TimelineStepNote,
  type TimelineThinkingStep,
  type TurnTerminalReason,
} from "../../stores/chatStore";

export type { TurnTerminalReason } from "../../stores/chatStore";

export const CHAT_READING_WIDTH = 1400;
export const ACTIVE_TAIL_THROTTLE_MS = 60;
const BOTTOM_BUTTON_DISTANCE = 120;

/* ------------------------------------------------------------------ */
/* Wave 5.3 P-UI-NAV-1: typed card navigation.                         */
/* ------------------------------------------------------------------ */

export type CardTargetType = "file" | "directory" | "symbol" | "command" | "url";

/** One clickable path / action surfaced by a chat card. */
export interface CardTarget {
  type: CardTargetType;
  target: string;
  /** 1-based line inside a file / symbol target. */
  line?: number;
}

/** Slash-normalized path without a trailing separator (Windows drive kept). */
export function normalizeCardPath(value: string): string {
  const flat = (value ?? "").replace(/\\/g, "/");
  if (/^[a-zA-Z]:\/$/.test(flat)) {
    return flat.toLowerCase();
  }
  return flat.replace(/\/+$/, "");
}

function isWindowsPath(value: string): boolean {
  return /^[a-zA-Z]:[\\/]/.test(value) || value.includes("\\");
}

/**
 * Path containment used by the out-of-workspace prompt. Normalizes slashes,
 * compares case-insensitively on Windows, and refuses any `..` traversal.
 */
export function isPathInsideWorkspace(targetPath: string, workspaceRoot: string): boolean {
  const rawTarget = (targetPath ?? "").trim();
  const rawRoot = (workspaceRoot ?? "").trim();
  if (!rawTarget || !rawRoot) {
    return false;
  }
  const target = normalizeCardPath(rawTarget);
  const root = normalizeCardPath(rawRoot);
  if (!target || !root) {
    return false;
  }
  if (target.split("/").some((segment) => segment === "..")) {
    return false;
  }
  const windows = isWindowsPath(rawTarget) || isWindowsPath(rawRoot);
  const compareTarget = windows ? target.toLowerCase() : target;
  const compareRoot = windows ? root.toLowerCase() : root;
  if (compareTarget === compareRoot) {
    return true;
  }
  return compareTarget.startsWith(`${compareRoot}/`);
}

/**
 * Ancestor directories from `root` down to `target`'s parent, both included.
 * The target folder itself is excluded: expanding its parents is what makes it
 * visible. Returns `[]` for a target outside the root.
 */
export function workspaceAncestorDirectories(targetPath: string, workspaceRoot: string): string[] {
  if (!isPathInsideWorkspace(targetPath, workspaceRoot)) {
    return [];
  }
  const root = normalizeCardPath(workspaceRoot);
  const target = normalizeCardPath(targetPath);
  const segments = target.slice(root.length).replace(/^\/+/, "").split("/").filter(Boolean);
  const ancestors = [root];
  let current = root;
  for (const segment of segments.slice(0, -1)) {
    current = `${current}/${segment}`;
    ancestors.push(current);
  }
  return ancestors;
}

function looksLikePath(value: string): boolean {
  const flat = value.replace(/\\/g, "/");
  return (
    /^[a-zA-Z]:\//.test(flat) ||
    flat.startsWith("/") ||
    flat.startsWith("./") ||
    flat.startsWith("../") ||
    flat.includes("/")
  );
}

/**
 * Best-effort type for a bare path emitted by markdown: a trailing separator or
 * an extension-less final segment reads as a directory, everything else as a
 * file. Callers that know the kind (changed files, file_change cards) must pass
 * an explicit `CardTarget` instead.
 */
export function inferCardTarget(targetPath: string, line?: number): CardTarget {
  const value = (targetPath ?? "").trim();
  const flat = value.replace(/\\/g, "/");
  const last = flat.split("/").filter(Boolean).pop() ?? "";
  const trailing = /[\\/]$/.test(value);
  const directory = trailing || (!last.includes(".") && looksLikePath(value));
  return { type: directory ? "directory" : "file", target: value, line };
}

export interface CardNavigationHandlers {
  workspaceRoot?: string;
  onOpenCard?: (target: CardTarget) => void;
  onOpenFile?: (path: string, target?: CardTarget) => void;
  onOpenDiff?: (path: string, line?: number) => void;
  onOpenUrl?: (url: string) => void;
  onOpenCommand?: (command: string) => void;
}

/**
 * Routes one typed target: a host that owns Preview (`onOpenCard`) always wins,
 * otherwise the legacy per-kind callbacks keep the old behaviour intact.
 */
export function dispatchCardTarget(
  target: CardTarget,
  handlers: CardNavigationHandlers,
): void {
  if (handlers.onOpenCard) {
    handlers.onOpenCard(target);
    return;
  }
  switch (target.type) {
    case "url":
      if (handlers.onOpenUrl) {
        handlers.onOpenUrl(target.target);
      } else {
        // A typed host (Preview) can still open the URL in its own tab.
        handlers.onOpenFile?.(target.target, target);
      }
      return;
    case "command":
      if (handlers.onOpenCommand) {
        handlers.onOpenCommand(target.target);
      } else {
        handlers.onOpenFile?.(target.target, target);
      }
      return;
    case "symbol":
      if (target.line !== undefined && handlers.onOpenDiff) {
        handlers.onOpenDiff(target.target, target.line);
      } else {
        handlers.onOpenFile?.(target.target);
      }
      return;
    case "directory":
      // The extra argument tells the Preview host this is a folder, not a file.
      handlers.onOpenFile?.(target.target, target);
      return;
    case "file":
    default:
      if (target.line !== undefined && handlers.onOpenDiff) {
        handlers.onOpenDiff(target.target, target.line);
      } else {
        handlers.onOpenFile?.(target.target);
      }
  }
}

/**
 * One compact action line. `raw` keeps the verbose tool / thinking text for
 * click-to-expand; `command` / `output` carry the real shell command and its
 * `tool_result` text so a run row never expands to `{}`.
 */
export type ChatActionKind = "analyze" | "edit" | "run" | "think";

export type ChatActionStatus = "running" | "done" | "error";

export interface ChatAction {
  id: string;
  kind: ChatActionKind;
  target: string;
  /** Tool name from the `tool_use` block (`Cmd`, `Read`, `TodoWrite` ...). */
  tool?: string;
  /** Human-readable verb fragment, e.g. `已发送通知` or `等待回答`. */
  label?: string;
  raw?: string;
  command?: string;
  output?: string;
  status?: ChatActionStatus;
  isError?: boolean;
  additions?: number;
  deletions?: number;
  diffPath?: string;
  diffLine?: number;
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
  onOpenReview?: () => void;
  /** Text selected inside a turn, offered as a floating quote capsule. */
  onQuoteSelection?: (selection: ChatSelection) => void;
  /** Sends the same selection to the side chat inside the preview workspace. */
  onSideChatSelection?: (selection: ChatSelection) => void;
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

/** Longest excerpt kept in a quote chip; the rest is dropped, not truncated mid-glyph. */
export const SELECTION_EXCERPT_MAX = 400;

/** Flat, single-spaced excerpt text for a raw DOM selection. */
export function normalizeSelectionText(text: string, max = SELECTION_EXCERPT_MAX): string {
  const flat = text.replace(/\s+/g, " ").trim();
  if (flat.length <= max) {
    return flat;
  }
  return flat.slice(0, max).trimEnd();
}

/** Clip for the chip label only; the full excerpt still travels with the message. */
export function clipExcerpt(text: string, max = 60): string {
  if (text.length <= max) {
    return text;
  }
  return `${text.slice(0, Math.max(0, max - 3)).trimEnd()}...`;
}

let selectionSequence = 0;

/** Build the quote payload for a live DOM selection; `null` when it is empty. */
export function selectionFromRange(
  range: Range,
  turnId: string,
  turnIndex: number,
  role: "user" | "assistant",
): ChatSelection | null {
  const excerpt = normalizeSelectionText(range.toString());
  if (!excerpt) {
    return null;
  }
  selectionSequence += 1;
  return {
    id: `quote-${turnId}-${selectionSequence}`,
    turnId,
    turnIndex,
    role,
    excerpt,
  };
}

/** Crisp one-line label for an action row. */
export function formatActionSummary(action: ChatAction): string {
  // 3.3-A：问完的 AskUserQuestion 不再念「等待回答」，而是「已回答 · 答案预览」。
  const answers = answeredQuestions(action);
  if (answers && answers.length > 0 && action.status !== "running") {
    return `已回答 · ${answeredPreview(answers)}`;
  }
  if (action.label) {
    const suffix = action.target && action.target !== action.tool ? ` ${action.target}` : "";
    return `${action.label}${suffix}`;
  }
  switch (action.kind) {
    case "analyze":
      return `已分析 ${action.target}`;
    case "edit": {
      const hasCounts = action.additions !== undefined || action.deletions !== undefined;
      const counts = hasCounts
        ? ` (+${Math.max(0, action.additions ?? 0)}/-${Math.max(0, action.deletions ?? 0)})`
        : "";
      return `已修改 ${action.target}${counts}`;
    }
    case "run":
      return `已运行 ${action.target}`;
    case "think":
      return `已思考 ${action.target}`;
    default:
      return action.target;
  }
}

/** First meaningful line of a thinking block, clipped for a single row. */
export function summarizeThinking(text: string, maxLength = 80): string {
  const first = text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .find((line) => line.length > 0);
  if (!first) {
    return "";
  }
  if (first.length <= maxLength) {
    return first;
  }
  return `${first.slice(0, Math.max(0, maxLength - 3)).trimEnd()}...`;
}

/** Explicit tool actions only; live thinking gets its own in-stream block. */
export function turnActions(turn: ChatTurn): ChatAction[] {
  return [...(turn.actions ?? [])];
}

function toolTarget(input: Record<string, unknown>): string {
  for (const key of ["file_path", "path", "command", "query", "url", "pattern"]) {
    const value = input[key];
    if (typeof value === "string" && value.trim()) {
      return cleanTarget(value);
    }
  }
  // Tools without a positional target (PushNotification, AskUserQuestion ...)
  // keep an empty target so the row stays short.
  return "";
}

/**
 * Single-row clip: a long command keeps its head and tail so the row still
 * says which command ran instead of an ellipsis soup. The full text stays in
 * the expanded body.
 */
export function cleanTarget(value: string, maxLength = 120): string {
  const flat = value.replace(/\s+/g, " ").trim();
  if (flat.length <= maxLength) {
    return flat;
  }
  const head = Math.ceil((maxLength - 3) * 0.65);
  const tail = Math.max(0, maxLength - 3 - head);
  return `${flat.slice(0, head)}...${tail > 0 ? flat.slice(-tail) : ""}`;
}

/** Tools rendered as a run row (never as a raw JSON blob). */
const RUN_TOOLS: ReadonlySet<string> = new Set([
  "cmd",
  "powershell",
  "bash",
  "shell",
  "sandboxexec",
  "terminal",
]);

/** Write / edit tools keep a jump-to-diff affordance. */
const EDIT_TOOLS: ReadonlySet<string> = new Set([
  "edit",
  "write",
  "applypatch",
  "multiedit",
  "notebookedit",
  "patch",
  "replace",
]);

const todoSinkDefault: (todos: readonly TodoItem[]) => void = () => {};
let chatTodoSink: (todos: readonly TodoItem[]) => void = todoSinkDefault;

/**
 * Lets the chat host receive `TodoWrite` payloads instead of printing them as
 * stream rows. Returns a dispose function.
 */
export function setChatTodoSink(sink: ((todos: readonly TodoItem[]) => void) | null): () => void {
  chatTodoSink = sink ?? todoSinkDefault;
  return () => {
    if (chatTodoSink === sink) {
      chatTodoSink = todoSinkDefault;
    }
  };
}

/**
 * UI verbs for tools whose plain name says nothing. `null` means "hide from
 * the stream" because a dedicated surface renders it (Todo bar / question dock).
 */
export function actionLabelForTool(name: string): string | null | undefined {
  switch (name) {
    case "PushNotification":
      return "已发送通知";
    case "AskUserQuestion":
      return "等待回答";
    case "TodoWrite":
      return null;
    case "WebSearch":
      return "已搜索";
    case "WebFetch":
      return "已读取网页";
    case "Glob":
      return "已查找文件";
    case "Grep":
      return "已检索内容";
    case "Read":
      return "已读取";
    case "Bash":
    case "Cmd":
    case "PowerShell":
    case "SandboxExec":
      return "已运行";
    case "Task":
      return "已分派子任务";
    default:
      return undefined;
  }
}

/** Command text for a run action, read from the tool input. */
export function commandFromInput(input: Record<string, unknown>): string {
  for (const key of ["command", "cmd", "script", "commandLine"]) {
    const value = input[key];
    if (typeof value === "string" && value.trim()) {
      return value.trim();
    }
  }
  return "";
}

/** Short single-line target for non-run tools, e.g. a path or a search query. */
function summaryTarget(input: Record<string, unknown>): string {
  for (const key of ["file_path", "path", "pattern", "query", "url", "prompt"]) {
    const value = input[key];
    if (typeof value === "string" && value.trim()) {
      return cleanTarget(value, 90);
    }
  }
  if (Array.isArray(input.todos)) {
    return `${input.todos.length} 项`;
  }
  return "";
}

/**
 * Build a `control_request` approval card from the agent payload. Returns
 * `null` when neither a tool name nor a question payload can be found.
 */
export function approvalRequestFromControl(
  event: Record<string, unknown>,
): ApprovalRequest | null {
  const request =
    event.request && typeof event.request === "object"
      ? (event.request as Record<string, unknown>)
      : event;
  const id =
    (typeof event.request_id === "string" && event.request_id) ||
    (typeof request.id === "string" && request.id) ||
    "";
  if (!id) {
    return null;
  }
  const input =
    request.input && typeof request.input === "object"
      ? (request.input as Record<string, unknown>)
      : {};
  const toolName =
    typeof request.tool_name === "string"
      ? request.tool_name
      : typeof request.tool === "string"
        ? request.tool
        : "";

  if (toolName === "AskUserQuestion" && Array.isArray(input.questions)) {
    const pages: QuestionApproval["pages"] = [];
    (input.questions as unknown[]).forEach((entry, index) => {
      if (!entry || typeof entry !== "object") {
        return;
      }
      const record = entry as Record<string, unknown>;
      const question = typeof record.question === "string" ? record.question : "";
      const header = typeof record.header === "string" && record.header ? record.header : question;
      const options = Array.isArray(record.options) ? record.options : [];
      pages.push({
        id: `question-${index}`,
        title: header || `问题 ${index + 1}`,
        multiple: Boolean(record.multiSelect),
        options: options
          .filter((option): option is Record<string, unknown> => Boolean(option && typeof option === "object"))
          .map((option, optionIndex) => ({
            id: typeof option.label === "string" && option.label ? option.label : `option-${optionIndex}`,
            label: typeof option.label === "string" ? option.label : `选项 ${optionIndex + 1}`,
            description: typeof option.description === "string" ? option.description : undefined,
          })),
      });
    });
    if (pages.length > 0) {
      return { id, kind: "question", title: "需要你确认", pages };
    }
  }

  const analysis =
    request.analysis && typeof request.analysis === "object"
      ? (request.analysis as Record<string, unknown>)
      : {};
  const command = commandFromInput(input) || undefined;
  const details: Array<{ label: string; value: string }> = [];
  const target = summaryTarget(input);
  if (target && !command) {
    details.push({ label: "目标", value: target });
  }
  if (!command && !target) {
    const json = JSON.stringify(input);
    if (json && json !== "{}") {
      details.push({ label: "参数", value: json.length > 600 ? `${json.slice(0, 600)}...` : json });
    }
  }
  const description =
    typeof analysis.reason === "string"
      ? analysis.reason
      : typeof request.description === "string"
        ? request.description
        : undefined;
  if (!toolName && !command && details.length === 0 && !description) {
    return null;
  }
  const approval: ToolApproval = {
    id,
    kind: "tool",
    title: toolName ? `请求执行 ${toolName}` : "请求执行工具",
    command,
    description,
    details: details.length > 0 ? details : undefined,
    dangerous: Boolean(analysis.dangerous),
    forceUserConfirmation:
      request.force_user_confirmation === true ||
      request.forceUserConfirmation === true,
  };
  return approval;
}

export type AgentEventKind =
  | "delta"
  | "thinking"
  | "tool"
  | "answer"
  | "result"
  | "done"
  | "unknown";

export interface AgentEventPatch {
  kind: AgentEventKind;
  /** Assistant text to append (streaming delta or a whole text block). */
  text?: string;
  /** Reasoning text to append. */
  thinking?: string;
  /** Final answer from a `result` frame, used only when nothing streamed. */
  result?: string;
  actions?: Array<Partial<ChatAction> & Pick<ChatAction, "id">>;
  /** True only for a `result` frame. */
  completed?: boolean;
  /** Terminal frame (`result` / `turn_end`) or an already complete answer. */
  done?: boolean;
  failed?: boolean;
}

/**
 * Translate ONE `core-agent` stream-json frame into a turn patch.
 *
 * Handled shapes:
 * - `stream_event` -> `content_block_delta` (`text_delta` / `thinking_delta`)
 *   and `content_block_start` (`tool_use` stub with `status: running`);
 * - `assistant` -> `text` / `thinking` blocks plus every `tool_use` with input;
 * - `user` -> `tool_result` blocks matched by `tool_use_id`;
 * - `result` -> final answer fallback + completion.
 */
export function agentEventPatch(event: Record<string, unknown>): AgentEventPatch | null {
  const type = typeof event.type === "string" ? event.type : "";

  if (type === "stream_event") {
    const inner =
      event.event && typeof event.event === "object"
        ? (event.event as Record<string, unknown>)
        : null;
    if (!inner) {
      return null;
    }
    if (inner.type === "content_block_delta") {
      const delta =
        inner.delta && typeof inner.delta === "object"
          ? (inner.delta as Record<string, unknown>)
          : null;
      if (!delta) {
        return null;
      }
      if (delta.type === "text_delta" && typeof delta.text === "string" && delta.text) {
        return { kind: "delta", text: delta.text };
      }
      if (
        delta.type === "thinking_delta" &&
        typeof delta.thinking === "string" &&
        delta.thinking
      ) {
        return { kind: "thinking", thinking: delta.thinking };
      }
      return null;
    }
    if (inner.type === "content_block_start") {
      const block =
        inner.content_block && typeof inner.content_block === "object"
          ? (inner.content_block as Record<string, unknown>)
          : null;
      if (block && block.type === "tool_use") {
        // The stub carries an empty input; `assistant` upgrades the same id.
        const stub: Record<string, unknown> = { content_block: block };
        return { kind: "tool", actions: actionsFromAgentEvent(stub) };
      }
      if (block && block.type === "text" && typeof block.text === "string" && block.text) {
        return { kind: "delta", text: block.text };
      }
      return null;
    }
    if (inner.type === "content_block_stop" || inner.type === "message_stop") {
      return { kind: "unknown" };
    }
    return null;
  }

  if (type === "assistant") {
    const message =
      event.message && typeof event.message === "object"
        ? (event.message as Record<string, unknown>)
        : null;
    const content = Array.isArray(message?.content) ? message!.content : [];
    let text = "";
    let thinking = "";
    for (const block of content) {
      if (!block || typeof block !== "object") {
        continue;
      }
      const record = block as Record<string, unknown>;
      if (record.type === "text" && typeof record.text === "string") {
        text += record.text;
      } else if (record.type === "thinking" && typeof record.thinking === "string") {
        thinking += record.thinking;
      }
    }
    const actions = actionsFromAgentEvent({ message: { content } });
    if (!text && !thinking && actions.length === 0) {
      return null;
    }
    return {
      kind: "answer",
      text: text || undefined,
      thinking: thinking || undefined,
      actions: actions.length > 0 ? actions : undefined,
    };
  }

  if (type === "user") {
    const actions = toolResultsFromAgentEvent(event);
    if (actions.length === 0) {
      return null;
    }
    return { kind: "tool", actions };
  }

  if (type === "result") {
    const result =
      typeof event.result === "string" && event.result.trim() ? event.result : undefined;
    const failed = typeof event.subtype === "string" && event.subtype !== "success";
    return { kind: "result", result, completed: true, done: true, failed };
  }

  if (type === "turn_end" || event.subtype === "success") {
    return { kind: "done", done: true };
  }

  return null;
}

/** Legacy `{delta}` / `{text}` frames that predate `stream_event`. */
export function legacyTextDelta(event: Record<string, unknown>): string {
  if (typeof event.delta === "string") {
    return event.delta;
  }
  if (typeof event.text === "string") {
    return event.text;
  }
  return "";
}

function blockIsToolUse(value: unknown): boolean {
  return Boolean(
    value &&
      typeof value === "object" &&
      (value as Record<string, unknown>).type === "tool_use",
  );
}

/**
 * True when a stream frame carries any `tool_use` block, even one whose action
 * row is hidden from the stream (e.g. `TodoWrite`). The answer buffer must be
 * demoted to a `step_note` for every tool call, not just visible ones.
 */
export function eventHasToolUse(event: Record<string, unknown>): boolean {
  if (event.type === "tool_use" || blockIsToolUse(event.content_block)) {
    return true;
  }
  const inner =
    event.event && typeof event.event === "object"
      ? (event.event as Record<string, unknown>)
      : null;
  if (inner && blockIsToolUse(inner.content_block)) {
    return true;
  }
  const message = event.message;
  if (message && typeof message === "object") {
    const content = (message as Record<string, unknown>).content;
    if (Array.isArray(content) && content.some(blockIsToolUse)) {
      return true;
    }
  }
  return false;
}

/**
 * Append a streamed fragment without glueing it onto a block that the
 * `assistant` frame already inserted (cumulative vs incremental emitters).
 */
export function appendStreamedText(current: string, fragment: string): string {
  if (!current) {
    return fragment;
  }
  if (current.endsWith(fragment)) {
    return current;
  }
  return current + fragment;
}

/** Flatten a `tool_result` content payload (string or block array) to text. */
export function flattenToolResultText(content: unknown): string {
  if (typeof content === "string") {
    return content;
  }
  if (!Array.isArray(content)) {
    if (content && typeof content === "object") {
      const record = content as Record<string, unknown>;
      if (typeof record.text === "string") {
        return record.text;
      }
      if (typeof record.output === "string") {
        return record.output;
      }
    }
    return "";
  }
  const parts: string[] = [];
  for (const block of content) {
    if (typeof block === "string") {
      parts.push(block);
      continue;
    }
    if (block && typeof block === "object") {
      const record = block as Record<string, unknown>;
      if (typeof record.text === "string") {
        parts.push(record.text);
      } else if (typeof record.content === "string") {
        parts.push(record.content);
      } else if (record.content !== undefined) {
        parts.push(flattenToolResultText(record.content));
      }
    }
  }
  return parts.filter((part) => part.length > 0).join("\n").trim();
}

export interface TodoItem {
  content: string;
  status: "pending" | "in_progress" | "completed";
  activeForm?: string;
}

/** Normalize `TodoWrite` input into the compact task bar model. */
export function todosFromToolInput(input: Record<string, unknown>): TodoItem[] {
  const source = Array.isArray(input.todos) ? input.todos : [];
  const todos: TodoItem[] = [];
  for (const entry of source) {
    if (!entry || typeof entry !== "object") {
      continue;
    }
    const record = entry as Record<string, unknown>;
    const content = typeof record.content === "string" ? record.content.trim() : "";
    if (!content) {
      continue;
    }
    const status =
      record.status === "completed" || record.status === "in_progress"
        ? record.status
        : "pending";
    todos.push({
      content,
      status,
      activeForm: typeof record.activeForm === "string" ? record.activeForm : undefined,
    });
  }
  return todos;
}

/**
 * Progress + current task for the compact todo bar header.
 */
export function todoProgress(todos: readonly TodoItem[]): {
  done: number;
  total: number;
  current: string;
} {
  let done = 0;
  let current = "";
  for (const todo of todos) {
    if (todo.status === "completed") {
      done += 1;
    } else if (todo.status === "in_progress" && !current) {
      current = todo.activeForm?.trim() || todo.content;
    }
  }
  if (!current) {
    const next = todos.find((todo) => todo.status === "pending");
    current = next ? next.content : done === todos.length ? "全部完成" : "";
  }
  return { done, total: todos.length, current };
}

export interface TodoBarProps {
  todos: readonly TodoItem[];
  open?: boolean;
  defaultOpen?: boolean;
  onOpenChange?: (open: boolean) => void;
  onDismiss?: () => void;
}

/**
 * Compact collapsible task bar docked above the composer. Status marks are
 * inline SVG; no emoji, no native select.
 */
export function TodoBar({ todos, open, defaultOpen = false, onOpenChange, onDismiss }: TodoBarProps) {
  const [internalOpen, setInternalOpen] = useState(defaultOpen);
  const expanded = open ?? internalOpen;
  if (todos.length === 0) {
    return null;
  }
  const progress = todoProgress(todos);
  const toggle = () => {
    const next = !expanded;
    if (open === undefined) {
      setInternalOpen(next);
    }
    onOpenChange?.(next);
  };
  return (
    <section
      className="lunac-todo-bar"
      data-testid="todo-bar"
      data-open={expanded ? "true" : "false"}
      aria-label="任务进度"
    >
      <div className="lunac-todo-bar__head">
        <span className="lunac-todo-bar__mark" aria-hidden="true">
          <svg
            width="12"
            height="12"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
          >
            <path d="M4 6h16" />
            <path d="M4 12h10" />
            <path d="M4 18h7" />
          </svg>
        </span>
        <button
          type="button"
          className="lunac-todo-bar__toggle"
          aria-expanded={expanded}
          aria-label={`任务进度 ${progress.done} / ${progress.total}`}
          onClick={toggle}
        >
          <span className="lunac-todo-bar__current" title={progress.current}>
            {progress.current || "任务"}
          </span>
          <span className="lunac-todo-bar__count">
            {progress.done} / {progress.total}
          </span>
          <svg
            className="lunac-todo-bar__chevron"
            width="10"
            height="10"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M6 9l6 6l6-6" />
          </svg>
        </button>
        {onDismiss ? (
          <button
            type="button"
            className="lunac-todo-bar__dismiss"
            aria-label="收起任务进度"
            onClick={onDismiss}
          >
            <svg
              width="11"
              height="11"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              aria-hidden="true"
            >
              <path d="M6 6l12 12" />
              <path d="M18 6L6 18" />
            </svg>
          </button>
        ) : null}
      </div>
      {expanded ? (
        <ul className="lunac-todo-bar__list">
          {todos.map((todo, position) => (
            <li
              key={`${position}:${todo.content}`}
              className="lunac-todo-bar__item"
              data-status={todo.status}
            >
              <span className="lunac-todo-bar__icon" aria-hidden="true">
                {todo.status === "completed" ? (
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
                    <path d="M4 12l5 5L20 6" />
                  </svg>
                ) : todo.status === "in_progress" ? (
                  <svg
                    width="12"
                    height="12"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="2"
                    strokeLinecap="round"
                  >
                    <circle cx="12" cy="12" r="8" strokeDasharray="3 3" />
                    <path d="M12 8v4l3 2" />
                  </svg>
                ) : (
                  <svg
                    width="12"
                    height="12"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="2"
                  >
                    <circle cx="12" cy="12" r="8" />
                  </svg>
                )}
              </span>
              <span className="lunac-todo-bar__text">{todo.content}</span>
            </li>
          ))}
        </ul>
      ) : null}
    </section>
  );
}

/** Inline checklist icon: filled tick, animated ring, or open ring. */
function InlineTodoIcon({ status }: { status: TodoItem["status"] }) {
  if (status === "completed") {
    return (
      <svg
        width="13"
        height="13"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="2.4"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
      >
        <circle cx="12" cy="12" r="9" />
        <path d="M8 12.5l2.5 2.5L16 9.5" />
      </svg>
    );
  }
  if (status === "in_progress") {
    return (
      <svg
        className="lunac-inline-todo__spinner"
        width="13"
        height="13"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="2.2"
        strokeLinecap="round"
        aria-hidden="true"
      >
        <circle cx="12" cy="12" r="9" opacity="0.28" />
        <path d="M21 12a9 9 0 0 0-9-9" />
      </svg>
    );
  }
  return (
    <svg
      width="13"
      height="13"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      aria-hidden="true"
    >
      <circle cx="12" cy="12" r="9" />
    </svg>
  );
}

export interface InlineTodoCardProps {
  todos: readonly TodoItem[];
  /** True while the owning turn is still streaming. */
  streaming?: boolean;
  /** Overrides the automatic expand/collapse decision (used for the toggle). */
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
}

/**
 * Antigravity-style step card rendered INLINE inside the assistant turn.
 *
 * Expanded by default while the turn streams (top capsule shows `n/m 步` with a
 * live spinner plus the full checklist); once the turn finishes it collapses to
 * a single compact capsule right in the conversation stream, and clicking that
 * capsule re-opens it to review the past steps.
 */
export function InlineTodoCard({ todos, streaming = false, open, onOpenChange }: InlineTodoCardProps) {
  const [internalOpen, setInternalOpen] = useState<boolean | null>(null);
  if (todos.length === 0) {
    return null;
  }
  const progress = todoProgress(todos);
  const expanded = open ?? internalOpen ?? streaming;
  const toggle = () => {
    const next = !expanded;
    if (open === undefined) {
      setInternalOpen(next);
    }
    onOpenChange?.(next);
  };
  const done = progress.done === progress.total;
  const capsule = streaming
    ? `${progress.done}/${progress.total} 步`
    : `已完成 ${progress.done}/${progress.total} 步`;
  return (
    <section
      className="lunac-inline-todo"
      data-testid="inline-todo"
      data-open={expanded ? "true" : "false"}
      data-streaming={streaming ? "true" : "false"}
      aria-label="任务步骤"
    >
      <button
        type="button"
        className="lunac-inline-todo__capsule"
        aria-expanded={expanded}
        aria-label={`${capsule}${progress.current ? ` · ${progress.current}` : ""}`}
        onClick={toggle}
      >
        <span className="lunac-inline-todo__capsule-icon" aria-hidden="true">
          {streaming && !done ? (
            <svg
              className="lunac-inline-todo__spinner"
              width="12"
              height="12"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2.4"
              strokeLinecap="round"
            >
              <circle cx="12" cy="12" r="9" opacity="0.28" />
              <path d="M21 12a9 9 0 0 0-9-9" />
            </svg>
          ) : (
            <svg
              width="12"
              height="12"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2.2"
              strokeLinecap="round"
              strokeLinejoin="round"
            >
              <path d="M4 12.5l5 5L20 6.5" />
            </svg>
          )}
        </span>
        <span className="lunac-inline-todo__capsule-count">{capsule}</span>
        <svg
          className="lunac-inline-todo__chevron"
          width="10"
          height="10"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <path d="M9 6l6 6l-6 6" />
        </svg>
      </button>
      {expanded ? (
        <ul className="lunac-inline-todo__list">
          {todos.map((todo, position) => (
            <li
              key={`${position}:${todo.content}`}
              className="lunac-inline-todo__item"
              data-status={todo.status}
            >
              <span className="lunac-inline-todo__icon" aria-hidden="true">
                <InlineTodoIcon status={todo.status} />
              </span>
              <span className="lunac-inline-todo__text">
                {todo.status === "in_progress" ? todo.activeForm?.trim() || todo.content : todo.content}
              </span>
            </li>
          ))}
        </ul>
      ) : null}
    </section>
  );
}

function actionKindForTool(name: string): ChatActionKind {
  const tool = name.toLowerCase();
  if (EDIT_TOOLS.has(tool)) {
    return "edit";
  }
  if (
    RUN_TOOLS.has(tool) ||
    tool.includes("bash") ||
    tool.includes("shell") ||
    tool.includes("terminal") ||
    tool === "run"
  ) {
    return "run";
  }
  return "analyze";
}

/**
 * Fold a stream-json `tool_use` block into an action. Accepts the raw event,
 * a `content_block`, or an assistant message carrying content blocks. A block
 * without `input` (from `content_block_start`) becomes a `running` stub that
 * the later `assistant` frame upgrades.
 */
export function actionsFromAgentEvent(event: Record<string, unknown>): ChatAction[] {
  const blocks: Record<string, unknown>[] = [];
  const contentBlock = event.content_block;
  if (contentBlock && typeof contentBlock === "object") {
    blocks.push(contentBlock as Record<string, unknown>);
  } else if (event.content && typeof event.content === "object" && !Array.isArray(event.content)) {
    blocks.push(event.content as Record<string, unknown>);
  }
  const message = event.message;
  if (message && typeof message === "object") {
    const content = (message as Record<string, unknown>).content;
    if (Array.isArray(content)) {
      for (const block of content) {
        if (block && typeof block === "object") {
          blocks.push(block as Record<string, unknown>);
        }
      }
    }
  }
  if (event.type === "tool_use") {
    blocks.push(event);
  }

  const actions: ChatAction[] = [];
  let visibleIndex = 0;
  blocks.forEach((block) => {
    if (block.type !== "tool_use") {
      return;
    }
    const name = typeof block.name === "string" ? block.name : "Tool";
    const input =
      block.input && typeof block.input === "object"
        ? (block.input as Record<string, unknown>)
        : {};
    const hasInput = Object.keys(input).length > 0;
    const label = actionLabelForTool(name);
    if (label === null) {
      // TodoWrite feeds the compact task bar; the stream stays clean.
      const todos = todosFromToolInput(input);
      if (todos.length > 0) {
        chatTodoSink(todos);
      }
      return;
    }
    const target = toolTarget(input);
    const kind = actionKindForTool(name);
    const id =
      typeof block.id === "string" && block.id
        ? block.id
        : `tool:${name}:${visibleIndex}`;
    visibleIndex += 1;
    const command = kind === "run" ? commandFromInput(input) : "";
    actions.push({
      id,
      kind,
      target: cleanTarget(command || target || name),
      tool: name,
      label: label || undefined,
      raw: hasInput ? JSON.stringify(input, null, 2) : undefined,
      command: command || undefined,
      status: "running",
      diffPath: kind === "edit" && typeof input.file_path === "string" ? input.file_path : undefined,
    });
  });
  return actions;
}

/**
 * `user` frames carry `tool_result` blocks whose `tool_use_id` matches the
 * action id emitted earlier. Returns the status/output patch per tool id.
 */
export function toolResultsFromAgentEvent(
  event: Record<string, unknown>,
): Array<Partial<ChatAction> & Pick<ChatAction, "id">> {
  const message = event.message;
  if (!message || typeof message !== "object") {
    return [];
  }
  const content = (message as Record<string, unknown>).content;
  if (!Array.isArray(content)) {
    return [];
  }
  const results: Array<Partial<ChatAction> & Pick<ChatAction, "id">> = [];
  for (const block of content) {
    if (!block || typeof block !== "object") {
      continue;
    }
    const record = block as Record<string, unknown>;
    if (record.type !== "tool_result") {
      continue;
    }
    const id = typeof record.tool_use_id === "string" ? record.tool_use_id : "";
    if (!id) {
      continue;
    }
    const isError = Boolean(record.is_error);
    const output = flattenToolResultText(record.content);
    results.push({
      id,
      output: output || (isError ? "（工具没有返回内容）" : ""),
      status: isError ? "error" : "done",
      isError,
    });
  }
  return results;
}

const UNDEFINED_KEYS: ReadonlySet<string> = new Set([
  "raw",
  "command",
  "output",
  "diffPath",
  "label",
  "tool",
  "additions",
  "deletions",
  "diffLine",
]);

/** Patch keys that only exist to satisfy the `ChatAction` shape. */
const STRUCTURAL_KEYS: ReadonlySet<string> = new Set(["id"]);

/**
 * Append actions, MERGING any incoming action that reuses an existing id.
 * The stream emits the same tool three times (`content_block_start` with an
 * empty input, the full `assistant` block, then the `user` tool_result), so an
 * id seen twice must update in place instead of being dropped.
 */
export function mergeChatActions(
  existing: readonly ChatAction[] | undefined,
  incoming: ReadonlyArray<Partial<ChatAction> & Pick<ChatAction, "id">>,
): ChatAction[] {
  const merged = [...(existing ?? [])];
  const index = new Map<string, number>();
  merged.forEach((action, position) => index.set(action.id, position));
  for (const action of incoming) {
    const position = index.get(action.id);
    if (position === undefined) {
      const created: ChatAction = { kind: "analyze", target: "", ...action };
      index.set(action.id, merged.length);
      merged.push(created);
      continue;
    }
    const previous = merged[position];
    const next: ChatAction = { ...previous };
    for (const [key, value] of Object.entries(action)) {
      if (STRUCTURAL_KEYS.has(key) || value === undefined) {
        continue;
      }
      if (UNDEFINED_KEYS.has(key) && !value) {
        continue;
      }
      (next as unknown as Record<string, unknown>)[key] = value;
    }
    merged[position] = next;
  }
  return merged;
}

export interface AnsweredQuestion {
  question: string;
  answer: string;
}

/**
 * 3.3-A：从 `AskUserQuestion` 的 `tool_use` 输入取回原问题，再把 `tool_result`
 * 里那句英文 `User has answered your questions: "question-0" = "..."` 拆成逐条
 * 问答。两边的编号对不上时退回 `question-N` 落单显示，绝不吞掉用户的答案。
 */
export function questionAnswerPairs(
  questions: readonly string[],
  output: string,
): AnsweredQuestion[] {
  const pairs: AnsweredQuestion[] = [];
  const pattern = /"([^"]+)"\s*=\s*"([^"]*)"/g;
  let match = pattern.exec(output);
  while (match) {
    const key = match[1] ?? "";
    const answer = (match[2] ?? "").trim();
    const numbered = /^question-(\d+)$/.exec(key);
    const byIndex = numbered ? questions[Number(numbered[1])] : undefined;
    const byText = questions.find((entry) => entry === key);
    if (answer) {
      pairs.push({ question: byIndex ?? byText ?? key, answer });
    }
    match = pattern.exec(output);
  }
  return pairs;
}

/** 解析一个已完成 `AskUserQuestion` 动作里的「原问题 → 用户答案」。 */
export function answeredQuestions(action: ChatAction): AnsweredQuestion[] {
  if (action.tool !== "AskUserQuestion") {
    return [];
  }
  const output = (action.output ?? "").trim();
  if (!output) {
    return [];
  }
  const questions: string[] = [];
  if (action.raw) {
    try {
      const parsed: unknown = JSON.parse(action.raw);
      const list = (parsed as { questions?: unknown })?.questions;
      if (Array.isArray(list)) {
        for (const entry of list) {
          const record = entry as { question?: unknown; header?: unknown };
          const text =
            typeof record?.question === "string" && record.question
              ? record.question
              : typeof record?.header === "string"
                ? record.header
                : "";
          questions.push(text);
        }
      }
    } catch {
      // 输入不是 JSON 时只按 `question-N` 编号兜底，不阻断渲染。
    }
  }
  return questionAnswerPairs(questions, output);
}

/** 折叠态那一行的答案预览（多题用分号串起来，再截断）。 */
export function answeredPreview(pairs: readonly AnsweredQuestion[], max = 42): string {
  return clipExcerpt(
    pairs
      .map((pair) => pair.answer)
      .filter((answer) => answer.length > 0)
      .join("；"),
    max,
  );
}

/**
 * 3.3-A：`AskUserQuestion` 问完后的极简折叠卡片。
 *
 * 常态一行 `已回答 · <答案预览>`；点开逐条列出原问题与用户答案。
 */
export function AnsweredQuestionCard({ action }: { action: ChatAction }) {
  const [open, setOpen] = useState(false);
  const pairs = answeredQuestions(action);
  if (pairs.length === 0) {
    return null;
  }
  return (
    <div
      className="lunac-answered-card"
      data-testid="answered-question-card"
      data-open={open ? "true" : "false"}
    >
      <button
        type="button"
        className="lunac-answered-card__summary"
        aria-expanded={open}
        aria-label={`已回答 ${pairs.length} 题${open ? "，收起" : "，展开"}`}
        onClick={() => setOpen((current) => !current)}
      >
        <svg
          className="lunac-answered-card__check"
          width="11"
          height="11"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2.4"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <path d="M4 12.5l5 5L20 6.5" />
        </svg>
        <span className="lunac-answered-card__label">已回答</span>
        <span className="lunac-answered-card__sep" aria-hidden="true">
          ·
        </span>
        <span className="lunac-answered-card__preview">{answeredPreview(pairs)}</span>
        <svg
          className="lunac-answered-card__chevron"
          width="10"
          height="10"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <path d="M9 6l6 6l-6 6" />
        </svg>
      </button>
      {open ? (
        <ul className="lunac-answered-card__list">
          {pairs.map((pair, index) => (
            <li key={`${pair.question}:${index}`} className="lunac-answered-card__item">
              <span className="lunac-answered-card__question">{pair.question}</span>
              <span className="lunac-answered-card__answer">{pair.answer}</span>
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}

export interface ActionStreamProps {
  actions: readonly ChatAction[];
  onOpenDiff?: (path: string, line?: number) => void;
  /** Wave 5.3: a typed card target wins over the legacy diff callback. */
  onOpenCard?: (target: CardTarget) => void;
}

/** Antigravity-style compact action stream: one line per action, click to expand. */
export function ActionStream({ actions, onOpenDiff, onOpenCard }: ActionStreamProps) {
  const [openIds, setOpenIds] = useState<ReadonlySet<string>>(() => new Set());
  if (actions.length === 0) {
    return null;
  }
  const toggle = (id: string) => {
    setOpenIds((current) => {
      const next = new Set(current);
      if (next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
      }
      return next;
    });
  };
  return (
    <div className="lunac-action-stream" data-testid="action-stream">
      {actions.map((action) => {
        // 3.3-A：问完的提问动作换成极简折叠卡片，不再念「等待回答」+ 英文结果。
        if (
          action.tool === "AskUserQuestion" &&
          action.status !== "running" &&
          answeredQuestions(action).length > 0
        ) {
          return <AnsweredQuestionCard key={action.id} action={action} />;
        }
        const open = openIds.has(action.id);
        // A run row always expands to the real command + its tool_result.
        const body = open
          ? action.kind === "run"
            ? action.command || action.output
              ? null
              : action.raw
            : action.raw
          : undefined;
        return (
          <div
            key={action.id}
            className="lunac-action-row"
            data-kind={action.kind}
            data-status={action.status ?? "done"}
            data-open={open ? "true" : "false"}
          >
            <button
              type="button"
              className="lunac-action-row__summary"
              aria-expanded={open}
              aria-label={`${formatActionSummary(action)}${open ? "，收起" : "，展开"}`}
              onClick={() => toggle(action.id)}
            >
              <span className="lunac-action-row__dot" aria-hidden="true" />
              <span className="lunac-action-row__text">{formatActionSummary(action)}</span>
              {action.status === "running" ? (
                <span className="lunac-action-row__status" aria-hidden="true">
                  执行中
                </span>
              ) : action.status === "error" ? (
                <span className="lunac-action-row__status" data-error="true">
                  失败
                </span>
              ) : null}
              <svg
                className="lunac-action-row__chevron"
                width="10"
                height="10"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <path d="M9 6l6 6l-6 6" />
              </svg>
            </button>
            {action.diffPath ? (
              <button
                type="button"
                className="lunac-action-row__diff"
                aria-label={`查看差异 ${action.target}`}
                data-card-type="file"
                onClick={() => {
                  const target: CardTarget = {
                    type: "file",
                    target: action.diffPath!,
                    line: action.diffLine,
                  };
                  if (onOpenCard) {
                    onOpenCard(target);
                  } else {
                    onOpenDiff?.(action.diffPath!, action.diffLine);
                  }
                }}
              >
                差异
              </button>
            ) : null}
            {action.kind === "run" && action.command && onOpenCard ? (
              <button
                type="button"
                className="lunac-action-row__command"
                aria-label={`查看命令 ${action.command}`}
                data-card-type="command"
                onClick={(event) => {
                  event.stopPropagation();
                  onOpenCard({ type: "command", target: action.command! });
                }}
              >
                命令
              </button>
            ) : null}
            {open && action.command ? (
              <CommandLine
                command={action.command}
                className="lunac-action-row__raw"
                testId={`action-command-${action.id}`}
                ariaLabel="完整命令"
              />
            ) : null}
            {open && action.output ? (
              <CommandLine
                command={action.output}
                className="lunac-action-row__raw lunac-action-row__output"
                testId={`action-output-${action.id}`}
                ariaLabel="执行输出"
                dataError={Boolean(action.isError)}
              />
            ) : null}
            {body ? (
              <pre className="lunac-action-row__raw" data-testid={`action-raw-${action.id}`}>
                {body}
              </pre>
            ) : null}
          </div>
        );
      })}
    </div>
  );
}

/**
 * Leading + interval throttle. While `enabled` (the active tail), text is
 * published at most once per `throttleMs`; completed turns bypass it entirely.
 */
export function useThrottledText(
  text: string,
  enabled: boolean,
  throttleMs = ACTIVE_TAIL_THROTTLE_MS,
): string {
  const [display, setDisplay] = useState(text);
  const latest = useRef(text);
  const lastFlush = useRef(0);
  /** Text last handed to `setDisplay`; keeps an idle tick from repainting. */
  const lastFlushedText = useRef(text);
  latest.current = text;

  useEffect(() => {
    if (!enabled) {
      lastFlushedText.current = text;
      setDisplay(text);
      return;
    }
    const timer = setInterval(() => {
      // Background window: the stream keeps arriving but nothing is visible, so
      // every pending repaint is pure CPU. The `visibilitychange` handler below
      // catches up the moment the window comes back.
      if (typeof document !== "undefined" && document.hidden) {
        return;
      }
      // Nothing new since the last flush: skip the render entirely.
      if (latest.current === lastFlushedText.current) {
        return;
      }
      lastFlush.current = Date.now();
      lastFlushedText.current = latest.current;
      setDisplay(latest.current);
    }, throttleMs);
    return () => clearInterval(timer);
  }, [enabled, throttleMs]);

  useEffect(() => {
    if (!enabled) {
      return;
    }
    // A hidden window repaints for nobody: let `visibilitychange` catch up.
    if (typeof document !== "undefined" && document.hidden) {
      return;
    }
    const now = Date.now();
    if (now - lastFlush.current >= throttleMs) {
      lastFlush.current = now;
      lastFlushedText.current = text;
      setDisplay(text);
    }
  }, [enabled, text, throttleMs]);

  // Returning to the foreground publishes whatever accumulated while hidden.
  useEffect(() => {
    if (!enabled || typeof document === "undefined") {
      return;
    }
    const onVisibilityChange = () => {
      if (document.hidden || latest.current === lastFlushedText.current) {
        return;
      }
      lastFlush.current = Date.now();
      lastFlushedText.current = latest.current;
      setDisplay(latest.current);
    };
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => document.removeEventListener("visibilitychange", onVisibilityChange);
  }, [enabled]);

  return enabled ? display : text;
}

/**
 * A failed turn frequently streams the raw failure text as its answer, so the
 * answer bubble and the error card print the exact same paragraph twice. Hide
 * the bubble when the answer is empty, equals the technical / explanation text,
 * or is wholly contained in the technical text.
 */
export function answerSuppressedByError(
  answer: string,
  error: ClassifiedChatError | undefined,
): boolean {
  const body = (answer ?? "").trim();
  if (!error) {
    return false;
  }
  if (!body) {
    return true;
  }
  const technical = (error.technical ?? "").trim();
  const explanation = (error.explanation ?? "").trim();
  if (body === technical || body === explanation) {
    return true;
  }
  return technical.length > 0 && technical.includes(body);
}

export function formatElapsed(ms: number | undefined): string {
  if (ms === undefined || !Number.isFinite(ms) || ms < 0) {
    return "";
  }
  if (ms < 60_000) {
    return `${(ms / 1000).toFixed(1)}s`;
  }
  const seconds = Math.floor(ms / 1000);
  return `${Math.floor(seconds / 60)}m ${String(seconds % 60).padStart(2, "0")}s`;
}

/** Compact token count for the answer toolbar: `850 tok` / `12.4k tok`. */
export function formatTokenCount(tokens: number | undefined): string {
  if (tokens === undefined || !Number.isFinite(tokens)) {
    return "";
  }
  const value = Math.max(0, Math.round(tokens));
  if (value < 1000) {
    return `${value} tok`;
  }
  return `${(value / 1000).toFixed(1)}k tok`;
}

/** One path-shaped token inside a command line (drive path or POSIX segment). */
const COMMAND_PATH_PATTERN =
  /(?:[A-Za-z]:[\\/][^\s"'`<>|]*|(?:\.{0,2}[\\/])?[\w.@-]+(?:[\\/][\w.@-]+)+\.[A-Za-z0-9]{1,8})/g;

/**
 * Split a command line into plain text and path runs so the renderer can color
 * paths semantically (`--lunac-path-yellow`) without touching the raw text.
 */
export function splitCommandPaths(
  command: string,
): Array<{ text: string; isPath: boolean }> {
  const source = command ?? "";
  const parts: Array<{ text: string; isPath: boolean }> = [];
  let cursor = 0;
  for (const match of source.matchAll(COMMAND_PATH_PATTERN)) {
    const start = match.index ?? 0;
    const value = match[0];
    if (start > cursor) {
      parts.push({ text: source.slice(cursor, start), isPath: false });
    }
    parts.push({ text: value, isPath: true });
    cursor = start + value.length;
  }
  if (cursor < source.length) {
    parts.push({ text: source.slice(cursor), isPath: false });
  }
  return parts;
}

export interface CommandLineProps {
  command: string;
  className?: string;
  testId?: string;
  ariaLabel?: string;
  dataError?: boolean;
}

/**
 * A read-only command / output block whose path tokens carry the semantic
 * yellow; every other character keeps the dim monospace styling.
 */
export function CommandLine({
  command,
  className,
  testId,
  ariaLabel,
  dataError,
}: CommandLineProps) {
  const parts = splitCommandPaths(command);
  return (
    <pre
      className={className ? `lunac-chat-action__cmd ${className}` : "lunac-chat-action__cmd"}
      data-testid={testId}
      data-error={dataError ? "true" : undefined}
      aria-label={ariaLabel}
    >
      {parts.map((part, index) =>
        part.isPath ? (
          <span key={index} className="lunac-path">
            {part.text}
          </span>
        ) : (
          <span key={index}>{part.text}</span>
        ),
      )}
    </pre>
  );
}

export interface ChatErrorCardProps {
  error: ClassifiedChatError;
  onRetry?: () => void;
}

/**
 * Friendly failure card: category + plain explanation + suggestion first, raw
 * stderr / HTTP body only inside the "技术详情" fold.
 */
export function ChatErrorCard({ error, onRetry }: ChatErrorCardProps) {
  const [detailsOpen, setDetailsOpen] = useState(false);
  return (
    <div className="lunac-chat-error" data-testid="chat-error-card" data-category={error.category}>
      <div className="lunac-chat-error__head">
        <span className="lunac-chat-error__icon" aria-hidden="true">
          <svg
            width="14"
            height="14"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
          >
            <path d="M12 3l9 17H3z" />
            <path d="M12 9v5" />
            <path d="M12 17h.01" />
          </svg>
        </span>
        <span className="lunac-chat-error__title">{error.title}</span>
        {onRetry ? (
          <button
            type="button"
            className="lunac-chat-error__retry"
            onClick={onRetry}
            aria-label="重试"
          >
            重试
          </button>
        ) : null}
      </div>
      <p className="lunac-chat-error__text">{error.explanation}</p>
      <p className="lunac-chat-error__suggestion">{error.suggestion}</p>
      {error.technical ? (
        <div className="lunac-chat-error__details">
          <button
            type="button"
            className="lunac-chat-error__details-toggle"
            aria-expanded={detailsOpen}
            onClick={() => setDetailsOpen((open) => !open)}
          >
            技术详情
            <svg
              width="10"
              height="10"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              aria-hidden="true"
            >
              <path d={detailsOpen ? "M6 15l6-6l6 6" : "M6 9l6 6l6-6"} />
            </svg>
          </button>
          {detailsOpen ? (
            <pre className="lunac-chat-error__technical">{error.technical}</pre>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

export interface TurnWorkSummaryProps {
  actions: readonly ChatAction[];
  /** True while the owning turn still streams (`正在工作…`). */
  running?: boolean;
  durationMs?: number;
  onOpenDiff?: (path: string, line?: number) => void;
  onOpenCard?: (target: CardTarget) => void;
}

/**
 * Antigravity-style work summary: one header row (`已工作 8.2s` / `正在工作…`)
 * that folds every tool / command line underneath. Completed turns start
 * collapsed and stay one row; clicking the header reveals the compact summary
 * lines with click-to-inspect command snippets.
 */
export function TurnWorkSummary({
  actions,
  running = false,
  durationMs,
  onOpenDiff,
  onOpenCard,
}: TurnWorkSummaryProps) {
  const [open, setOpen] = useState(false);
  if (actions.length === 0) {
    return null;
  }
  const elapsed = formatElapsed(durationMs);
  const title = running ? "正在工作…" : elapsed ? `已工作 ${elapsed}` : "已工作";
  return (
    <section
      className="lunac-chat-work"
      data-testid="turn-work-summary"
      data-open={open ? "true" : "false"}
      data-running={running ? "true" : "false"}
      aria-label="工作摘要"
    >
      <button
        type="button"
        className="lunac-chat-work__head"
        aria-expanded={open}
        aria-label={`${title}，共 ${actions.length} 项`}
        onClick={() => setOpen((value) => !value)}
      >
        <span className="lunac-chat-work__dot" aria-hidden="true" />
        <span className="lunac-chat-work__title">{title}</span>
        <svg
          className="lunac-chat-work__chevron"
          width="10"
          height="10"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <path d="M6 9l6 6l6-6" />
        </svg>
      </button>
      {open ? (
        <ActionStream actions={actions} onOpenDiff={onOpenDiff} onOpenCard={onOpenCard} />
      ) : null}
    </section>
  );
}

export interface TurnChangedFilesProps {
  files: readonly ChangedFile[];
  onOpenFile?: (path: string) => void;
  /** 修复 2.1-A：`Review` 按钮 → 打开/聚焦预览区 `Review` 标签页。 */
  onOpenReview?: () => void;
}

function changedFileKey(file: ChangedFile, index: number): string {
  return `${file.status}:${file.path}:${index}`;
}

/** File glyph for one changed-file row (AI / TS / JSON / markdown / generic). */
function ChangedFileGlyph({ name }: { name: string }) {
  const lower = name.toLowerCase();
  const isCode =
    /\.(ts|tsx|js|jsx|mjs|cjs|py|rs|go|java|kt|c|h|cpp|cs|rb|php|swift|lua|css|scss|html)$/.test(
      lower,
    );
  const isDoc = /\.(md|mdx|txt|pdf|docx?)$/.test(lower);
  return (
    <svg
      width="12"
      height="12"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.7"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z" />
      <path d="M14 3v5h5" />
      {isCode ? (
        <>
          <path d="M10 12.5l-2 2.5l2 2.5" />
          <path d="M14 12.5l2 2.5l-2 2.5" />
        </>
      ) : isDoc ? (
        <>
          <path d="M8.5 13h7" />
          <path d="M8.5 16.5h4.5" />
        </>
      ) : null}
    </svg>
  );
}

/** Relative parent folder of a changed file, weakened grey next to its name. */
function changedFileParent(path: string): string {
  const parts = path.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts.length > 1 ? `${parts.slice(0, -1).join("/")}/` : "";
}

/** `Review` card button glyph: a document under inspection. */
function ReviewGlyph() {
  return (
    <svg
      width="11"
      height="11"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.7"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h6" />
      <path d="M14 3v5h5" />
      <path d="M15.5 15.2a2.4 2.4 0 1 1 4.8 0a2.4 2.4 0 0 1-4.8 0z" />
      <path d="M20 17.4l1.4 1.4" />
    </svg>
  );
}

/**
 * 修复 2.1-A：Antigravity 风格末尾更改文件卡片。
 *
 * 圆角边框独立卡片：顶栏左 `N files changed +A -D`（可折叠），顶栏右 `Review`
 * 按钮。正文每行是 `[文件类型图标] 文件名` + 弱化灰色相对父目录 + 右对齐
 * `+A -D`；点文件行在预览区打开该文件，点 `Review` 聚焦预览区 Review 标签页。
 */
export function TurnChangedFiles({
  files,
  onOpenFile,
  onOpenReview,
}: TurnChangedFilesProps) {
  const [open, setOpen] = useState(true);
  if (files.length === 0) {
    return null;
  }
  const totalAdditions = files.reduce((sum, file) => sum + (file.additions ?? 0), 0);
  const totalDeletions = files.reduce((sum, file) => sum + (file.deletions ?? 0), 0);
  const filesLabel = files.length === 1 ? "1 file changed" : `${files.length} files changed`;
  return (
    <section
      className="lunac-chat-files"
      data-testid="turn-changed-files"
      data-open={open ? "true" : "false"}
      aria-label="更改的文件"
    >
      <header className="lunac-chat-files__bar">
        <button
          type="button"
          className="lunac-chat-files__head"
          aria-expanded={open}
          aria-label={`${filesLabel} +${totalAdditions} -${totalDeletions}`}
          onClick={() => setOpen((value) => !value)}
        >
          <span className="lunac-chat-files__title">{filesLabel}</span>
          {totalAdditions > 0 ? (
            <span className="lunac-chat-files__add">{`+${totalAdditions}`}</span>
          ) : null}
          {totalDeletions > 0 ? (
            <span className="lunac-chat-files__del">{`-${totalDeletions}`}</span>
          ) : null}
          <svg
            className="lunac-chat-files__chevron"
            width="10"
            height="10"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M6 9l6 6l6-6" />
          </svg>
        </button>
        {onOpenReview ? (
          <button
            type="button"
            className="lunac-chat-files__review"
            data-testid="turn-changed-files-review"
            aria-label="审阅更改的文件"
            title="审阅"
            onClick={() => onOpenReview()}
          >
            <ReviewGlyph />
            <span>Review</span>
          </button>
        ) : null}
      </header>
      {open ? (
        <ul className="lunac-chat-files__list" data-testid="turn-changed-files-list">
          {files.map((file, index) => {
            const name = attachmentFileName(file.path) || file.path;
            const parent = changedFileParent(file.path);
            return (
              <li key={changedFileKey(file, index)}>
                <button
                  type="button"
                  className="lunac-chat-files__row"
                  title={file.path}
                  aria-label={`打开文件 ${file.path}`}
                  onClick={() => onOpenFile?.(file.path)}
                >
                  <span className="lunac-chat-files__icon" aria-hidden="true">
                    <ChangedFileGlyph name={name} />
                  </span>
                  <span className="lunac-chat-files__name">{name}</span>
                  {parent ? (
                    <span className="lunac-chat-files__parent" title={parent}>
                      {parent}
                    </span>
                  ) : null}
                  <span className="lunac-chat-files__stat">
                    {(file.additions ?? 0) > 0 ? (
                      <span className="lunac-chat-files__add">{`+${file.additions}`}</span>
                    ) : null}
                    {(file.deletions ?? 0) > 0 ? (
                      <span className="lunac-chat-files__del">{`-${file.deletions}`}</span>
                    ) : null}
                  </span>
                </button>
              </li>
            );
          })}
        </ul>
      ) : null}
    </section>
  );
}

/**
 * 修复 2.1-A：过程内「修改文件 (N)」当 `N >= 2` 时折叠为紧凑子卡片：同款单行
 * `图标 + 文件名 + +A/-D`，超过 3 个默认折叠为 `展开其余 N-3 个文件`。
 */
export function TurnChangedFilesCompact({
  files,
  onOpenFile,
}: {
  files: readonly ChangedFile[];
  onOpenFile?: (path: string) => void;
}) {
  const [showAll, setShowAll] = useState(false);
  if (files.length === 0) {
    return null;
  }
  const visible = showAll ? files : files.slice(0, 3);
  const hidden = files.length - visible.length;
  return (
    <div className="lunac-chat-files-compact" data-testid="turn-changed-files-compact">
      {visible.map((file, index) => {
        const name = attachmentFileName(file.path) || file.path;
        return (
          <button
            key={changedFileKey(file, index)}
            type="button"
            className="lunac-chat-files-compact__row"
            title={file.path}
            aria-label={`打开文件 ${file.path}`}
            onClick={() => onOpenFile?.(file.path)}
          >
            <span className="lunac-chat-files__icon" aria-hidden="true">
              <ChangedFileGlyph name={name} />
            </span>
            <span className="lunac-chat-files__name">{name}</span>
            <span className="lunac-chat-files__stat">
              {(file.additions ?? 0) > 0 ? (
                <span className="lunac-chat-files__add">{`+${file.additions}`}</span>
              ) : null}
              {(file.deletions ?? 0) > 0 ? (
                <span className="lunac-chat-files__del">{`-${file.deletions}`}</span>
              ) : null}
            </span>
          </button>
        );
      })}
      {hidden > 0 ? (
        <button
          type="button"
          className="lunac-chat-files-compact__more"
          data-testid="turn-changed-files-more"
          aria-label={`展开其余 ${hidden} 个文件`}
          onClick={() => setShowAll(true)}
        >
          {`展开其余 ${hidden} 个文件`}
        </button>
      ) : null}
    </div>
  );
}

interface TurnViewProps {
  turn: ChatTurn;
  sessionId: string;
  /** 1-based turn number sent to the daemon rewind / fork routes. */
  turnNumber: number;
  onOpenFile?: (path: string) => void;
  onOpenUrl?: (url: string) => void;
  onOpenDiff?: (path: string, line?: number) => void;
  onOpenCard?: (target: CardTarget) => void;
  onOpenAttachmentFile?: (path: string) => void;
  onCopy?: (turn: ChatTurn) => void;
  onFork?: (turn: ChatTurn) => void;
  onRewindTurn?: (turn: number, turnData: ChatTurn) => void;
  onForkTurn?: (turn: number, turnData: ChatTurn) => void;
  onRetryError?: () => void;
  /** 修复 2.1-A：`Review` 按钮 → 预览区 `Review` 标签页。 */
  onOpenReview?: () => void;
}

export interface InStreamThinkingProps {
  thinking?: string;
  completed: boolean;
  /** 模块 5：本轮生效内核，渲染为头部极小的模式角标。 */
  toolProfile?: CoreModeEffective;
  /**
   * 修复 2.2-B：思考开始时刻。`!completed` 时挂轻量计时器实时显示
   * `思考中... 12.4s`；完成/停止时由 `elapsedMs` 定格，不归零。
   */
  startedAt?: number;
  /** 修复 2.2-B：已定格的总耗时（完成/停止后的值）。 */
  elapsedMs?: number;
}

/**
 * 模块 5：思考折叠栏头部的极小模式角标（`CleanCore` / `HeavyCore`）。
 */
function coreBadgeLabel(profile: CoreModeEffective | undefined): string {
  return profile ? coreModeLabel(profile) : "";
}

/**
 * 模块 5：本轮生效内核与上一轮不同时，在对话流顶部渲染的紧凑切换提示条。
 */
export function ModeSwitchNotice({
  mode,
  toolCount,
}: {
  mode: CoreModeEffective;
  toolCount?: number;
}) {
  return (
    <div
      className="lunac-turn-mode-switch"
      data-testid="turn-mode-switch"
      data-core={mode === "clean_core" ? "clean" : "heavy"}
      role="status"
    >
      <span className="lunac-turn-mode-switch__dot" aria-hidden="true" />
      <span className="lunac-turn-mode-switch__text">
        {coreSwitchNotice(mode, toolCount)}
      </span>
    </div>
  );
}

/**
 * Live reasoning block rendered INSIDE the active turn, under the user bubble
 * and above the actions: a `思考中...` line that stays one row until the user
 * expands it. Once the turn completes it retitles to `思考过程`.
 */
export function InStreamThinking({
  thinking,
  completed,
  toolProfile,
  startedAt,
  elapsedMs,
}: InStreamThinkingProps) {
  const [open, setOpen] = useState(false);
  const [tickMs, setTickMs] = useState(0);
  /**
   * 修复 2.2-B：只在 `!completed` 且拿到开始时刻时挂 100ms 轻量计时器。完成后
   * 立刻停表，显示值改由 `elapsedMs` 定格，所以既不会归零也不会继续涨。
   */
  useEffect(() => {
    if (completed || startedAt === undefined) {
      return;
    }
    setTickMs(Math.max(0, Date.now() - startedAt));
    const timer = window.setInterval(() => {
      setTickMs(Math.max(0, Date.now() - startedAt));
    }, 100);
    return () => window.clearInterval(timer);
  }, [completed, startedAt]);

  const text = thinking?.trim() ?? "";
  if (completed && !text) {
    return null;
  }
  const title = completed ? "思考过程" : "思考中...";
  const liveMs =
    completed || startedAt === undefined
      ? (elapsedMs ?? (startedAt === undefined ? undefined : tickMs))
      : tickMs;
  const elapsedLabel =
    liveMs !== undefined && Number.isFinite(liveMs) && liveMs > 0
      ? `${(liveMs / 1000).toFixed(1)}s`
      : "";
  const badge = coreBadgeLabel(toolProfile);
  return (
    <div
      className="lunac-turn-thinking"
      data-testid="turn-thinking"
      data-completed={completed ? "true" : "false"}
      data-open={open ? "true" : "false"}
    >
      <button
        type="button"
        className="lunac-turn-thinking__head"
        aria-expanded={open}
        aria-label={text ? `${title}，共 ${text.length} 字` : title}
        disabled={!text}
        onClick={() => setOpen((current) => !current)}
      >
        <span className="lunac-turn-thinking__pulse" aria-hidden="true" />
        <span className="lunac-turn-thinking__title">{title}</span>
        {elapsedLabel ? (
          <span className="lunac-turn-thinking__elapsed" data-testid="turn-thinking-elapsed">
            {elapsedLabel}
          </span>
        ) : null}
        {badge ? (
          <span
            className="lunac-turn-thinking__core"
            data-testid="turn-thinking-core"
            data-core={toolProfile === "clean_core" ? "clean" : "heavy"}
          >
            {badge}
          </span>
        ) : null}
        {text && !open ? (
          <span className="lunac-turn-thinking__preview">{summarizeThinking(text, 60)}</span>
        ) : null}
        {text ? (
          <svg
            className="lunac-turn-thinking__chevron"
            width="10"
            height="10"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M6 9l6 6l6-6" />
          </svg>
        ) : null}
      </button>
      {open && text ? (
        <pre className="lunac-turn-thinking__body" data-testid="turn-thinking-body">
          {text}
        </pre>
      ) : null}
    </div>
  );
}

export interface TimelineThinkingPillProps {
  step: TimelineThinkingStep;
  running?: boolean;
}

/**
 * Collapsed `思考了 Xs` pill for one reasoning burst. The body stays hidden by
 * default and only mounts after the user expands it.
 */
export const TimelineThinkingPill = memo(function TimelineThinkingPill({
  step,
  running = false,
}: TimelineThinkingPillProps) {
  const [open, setOpen] = useState(false);
  const text = step.text.trim();
  const elapsed = formatElapsed(step.durationMs);
  // `formatElapsed(0)` is a real string, so the pill used to claim `思考了 0.0s`
  // whenever a summary frame stamped a zero duration. Only a measured, positive
  // burst may be presented as timed.
  const timed = step.durationMs !== undefined && step.durationMs > 0 && Boolean(elapsed);
  const title = timed ? `思考了 ${elapsed}` : running ? "思考中..." : "思考过程";
  return (
    <div
      className="lunac-chat-timeline__thinking"
      data-testid="timeline-thinking"
      data-open={open ? "true" : "false"}
      data-running={running ? "true" : "false"}
    >
      <button
        type="button"
        className="lunac-chat-timeline__thinking-head"
        aria-expanded={open}
        aria-label={`${title}${text ? "，展开思考内容" : ""}`}
        disabled={!text}
        onClick={() => setOpen((value) => !value)}
      >
        <span className="lunac-chat-timeline__thinking-dot" aria-hidden="true" />
        <span className="lunac-chat-timeline__thinking-title">{title}</span>
        {text ? (
          <svg
            className="lunac-chat-timeline__thinking-chevron"
            width="10"
            height="10"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M6 9l6 6l6-6" />
          </svg>
        ) : null}
      </button>
      {open && text ? (
        <pre
          className="lunac-chat-timeline__thinking-body"
          data-testid="timeline-thinking-body"
        >
          {text}
        </pre>
      ) : null}
    </div>
  );
});

/** Compact muted narration between tool calls; never part of the final answer. */
export const TimelineStepNoteRow = memo(function TimelineStepNoteRow({
  step,
}: {
  step: TimelineStepNote;
}) {
  return (
    <div className="lunac-chat-step-note" data-testid="timeline-step-note" data-seq={step.seq}>
      {step.text}
    </div>
  );
});

/** Read the structured tool input kept in `ChatAction.raw` (JSON). */
function actionInput(action: ChatAction): Record<string, unknown> {
  if (!action.raw) {
    return {};
  }
  try {
    const parsed = JSON.parse(action.raw) as unknown;
    return parsed && typeof parsed === "object" ? (parsed as Record<string, unknown>) : {};
  } catch {
    return {};
  }
}

function inputString(record: Record<string, unknown>, keys: readonly string[]): string {
  for (const key of keys) {
    const value = record[key];
    if (typeof value === "string" && value.trim()) {
      return value.trim();
    }
  }
  return "";
}

function inputNumber(record: Record<string, unknown>, keys: readonly string[]): number | undefined {
  for (const key of keys) {
    const value = Number(record[key]);
    if (Number.isFinite(value) && value > 0) {
      return value;
    }
  }
  return undefined;
}

/**
 * Compress a shell command into a short, readable row title. Common read /
 * search / verify commands keep their intent; everything else keeps its head
 * and tail so the line never grows into a 200-character wall of script.
 */
export function summarizeTimelineCommand(command: string): string {
  const flat = command.replace(/\s+/g, " ").trim();
  if (!flat) {
    return "";
  }
  const lower = flat.toLowerCase();
  if (lower.includes("select-string")) {
    const match = flat.match(/-Pattern\s+(?:"([^"]+)"|'([^']+)'|([^\s|;]+))/i);
    const pattern = match ? match[1] || match[2] || match[3] : "";
    return pattern ? `搜索 ${cleanTarget(pattern, 48)}` : "检索文本";
  }
  if (lower.startsWith("get-content") || /(?:^|\s)(?:cat|type)\s/i.test(flat)) {
    const match =
      flat.match(/get-content\s+(?:-[A-Za-z]+\s+)*([^\s|;]+)/i) ??
      flat.match(/(?:cat|type)\s+([^\s|;]+)/i);
    const path = match?.[1]?.replace(/^["']|["']$/g, "") ?? "";
    return path ? `读取 ${attachmentFileName(path)}` : "读取文件";
  }
  if (/\b(?:vitest|jest|pytest)\b/.test(lower) || /\bnpm\s+(?:run\s+)?test\b/.test(lower)) {
    return "运行测试";
  }
  if (/\bcargo\s+test\b/.test(lower)) {
    return "运行 cargo test";
  }
  if (/\b(?:tsc|typecheck|type-check)\b/.test(lower) || /\bnpm\s+run\s+typecheck\b/.test(lower)) {
    return "类型检查";
  }
  if (/\bbuild\b/.test(lower)) {
    return "构建项目";
  }
  if (/\b(?:lint|eslint)\b/.test(lower)) {
    return "检查代码规范";
  }
  return cleanTarget(flat, 72);
}

/**
 * One high-readability row title for layer three. `Read` keeps the file name
 * plus its line span, `Grep` / `Glob` keep the query, and commands fall back to
 * `summarizeTimelineCommand`.
 */
export function timelineActionTitle(action: ChatAction): string {
  const tool = (action.tool ?? "").toLowerCase();
  const input = actionInput(action);
  if (tool === "read") {
    const path =
      inputString(input, ["file_path", "filePath", "path"]) || action.target || "";
    const name = path ? attachmentFileName(path) : "文件";
    const start = inputNumber(input, ["offset", "start_line", "startLine", "line"]);
    const limit = inputNumber(input, ["limit", "count", "lines"]);
    if (start !== undefined) {
      const end = limit !== undefined ? start + limit - 1 : undefined;
      return `${name} #L${start}${end !== undefined ? `-${end}` : ""}`;
    }
    return name;
  }
  if (tool === "grep" || tool === "search") {
    const pattern =
      inputString(input, ["pattern", "query", "regex"]) || action.target || "内容";
    const path = inputString(input, ["path", "file_path", "glob"]);
    const scope = path ? ` · ${attachmentFileName(path)}` : "";
    return `搜索 ${cleanTarget(pattern, 48)}${scope}`;
  }
  if (tool === "glob") {
    const pattern = inputString(input, ["pattern", "glob", "query"]) || action.target;
    return pattern ? `匹配 ${cleanTarget(pattern, 56)}` : "匹配文件";
  }
  if (action.kind === "run") {
    const command = action.command || action.target;
    return summarizeTimelineCommand(command) || "运行命令";
  }
  if (action.kind === "edit") {
    const path =
      inputString(input, ["file_path", "filePath", "path"]) || action.diffPath || action.target;
    const name = path ? attachmentFileName(path) : "文件";
    const counts =
      action.additions !== undefined || action.deletions !== undefined
        ? ` (+${Math.max(0, action.additions ?? 0)}/-${Math.max(0, action.deletions ?? 0)})`
        : "";
    return `修改 ${name}${counts}`;
  }
  return formatActionSummary(action);
}

export type TimelineGroupKind = "explore" | "edit" | "verify" | "think";

export interface TimelineGroup {
  id: string;
  kind: TimelineGroupKind;
  title: string;
  steps: TimelineStep[];
  failedCount: number;
}

export const TIMELINE_GROUP_TITLES: Record<TimelineGroupKind, string> = {
  explore: "探索代码、运行命令",
  edit: "修改文件",
  verify: "验证与构建",
  think: "思考过程",
};

/** Commands that mean "verify / build" instead of plain exploration. */
const VERIFY_COMMAND_PATTERN =
  /\b(?:test|tests|vitest|jest|pytest|cargo|tsc|typecheck|type-check|build|lint|eslint)\b/i;

function groupKindForAction(action: ChatAction): TimelineGroupKind {
  const tool = (action.tool ?? "").toLowerCase();
  if (EDIT_TOOLS.has(tool) || action.kind === "edit") {
    return "edit";
  }
  if (tool.includes("read") || tool.includes("grep") || tool.includes("glob")) {
    return "explore";
  }
  if (action.kind === "think") {
    return "think";
  }
  if (action.kind === "run" || RUN_TOOLS.has(tool)) {
    return VERIFY_COMMAND_PATTERN.test(`${action.command ?? ""} ${action.target ?? ""}`)
      ? "verify"
      : "explore";
  }
  return "explore";
}

function groupKindForStep(step: TimelineStep): TimelineGroupKind {
  if (step.kind === "thinking" || step.kind === "step_note") {
    return "think";
  }
  if (step.kind === "file_change") {
    return "edit";
  }
  return groupKindForAction(step.action);
}

function nextConcreteGroupKind(
  steps: readonly TimelineStep[],
  from: number,
): TimelineGroupKind | null {
  for (let index = from; index < steps.length; index += 1) {
    const step = steps[index];
    if (step.kind === "thinking" || step.kind === "step_note") {
      continue;
    }
    return groupKindForStep(step);
  }
  return null;
}

/**
 * Deterministically cluster continuous steps into readable intent groups.
 * A short thinking burst sandwiched between two steps of the same group stays
 * inside that group instead of shattering it; narration (`step_note`) always
 * belongs to the step it introduces.
 */
export function groupTimelineSteps(steps: readonly TimelineStep[]): TimelineGroup[] {
  const ordered = sortTimelineSteps(steps);
  const groups: TimelineGroup[] = [];
  let current: TimelineGroup | null = null;

  const append = (kind: TimelineGroupKind, step: TimelineStep) => {
    if (!current || current.kind !== kind) {
      current = {
        id: `${kind}-${step.seq}`,
        kind,
        title: TIMELINE_GROUP_TITLES[kind],
        steps: [],
        failedCount: 0,
      };
      groups.push(current);
    }
    current.steps.push(step);
  };

  ordered.forEach((step, index) => {
    if (step.kind === "step_note" && current) {
      current.steps.push(step);
      return;
    }
    if (step.kind === "thinking" && current) {
      const nextKind = nextConcreteGroupKind(ordered, index + 1);
      if (nextKind === current.kind) {
        current.steps.push(step);
        return;
      }
    }
    append(groupKindForStep(step), step);
  });

  for (const group of groups) {
    group.failedCount = group.steps.filter(
      (step) =>
        step.kind === "action" &&
        (step.action.status === "error" || Boolean(step.action.isError)),
    ).length;
  }
  return groups;
}

/** One command / tool block with a concise first line and a full-body fold. */
export const TimelineActionRow = memo(function TimelineActionRow({
  step,
  onOpenDiff,
  onOpenCard,
}: {
  step: TimelineActionStep;
  onOpenDiff?: (path: string, line?: number) => void;
  onOpenCard?: (target: CardTarget) => void;
}) {
  const [open, setOpen] = useState(false);
  const action = step.action;
  const title = timelineActionTitle(action);
  return (
    <div
      className="lunac-chat-timeline__action"
      data-testid="timeline-action"
      data-seq={step.seq}
    >
      <div
        className="lunac-chat-timeline__line"
        data-kind={action.kind}
        data-status={action.status ?? "done"}
        data-open={open ? "true" : "false"}
      >
        <button
          type="button"
          className="lunac-chat-timeline__line-head"
          aria-expanded={open}
          aria-label={`${title}${open ? "，收起" : "，展开"}`}
          onClick={() => setOpen((value) => !value)}
        >
          <span className="lunac-chat-timeline__line-dot" aria-hidden="true" />
          <span className="lunac-chat-timeline__line-text">{title}</span>
          {action.status === "running" ? (
            <span className="lunac-chat-timeline__line-state">执行中</span>
          ) : action.status === "error" ? (
            <span className="lunac-chat-timeline__line-state" data-error="true">
              失败
            </span>
          ) : null}
          <svg
            className="lunac-chat-timeline__line-chevron"
            width="10"
            height="10"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M9 6l6 6l-6 6" />
          </svg>
        </button>
        {open ? (
          <div className="lunac-chat-timeline__line-body">
            {action.command ? (
              <CommandLine
                command={action.command}
                className="lunac-chat-timeline__raw"
                testId={`timeline-command-${action.id}`}
                ariaLabel="完整命令"
              />
            ) : null}
            {action.command && action.output ? (
              <CommandLine
                command={action.output}
                className="lunac-chat-timeline__raw lunac-chat-timeline__output"
                testId={`timeline-output-${action.id}`}
                ariaLabel="执行输出"
                dataError={Boolean(action.isError)}
              />
            ) : !action.command && action.output ? (
              <pre
                className="lunac-chat-timeline__raw lunac-chat-timeline__output"
                data-testid={`timeline-output-${action.id}`}
              >
                {action.output}
              </pre>
            ) : null}
            {!action.command && !action.output && action.raw ? (
              <pre
                className="lunac-chat-timeline__raw"
                data-testid={`timeline-raw-${action.id}`}
              >
                {action.raw}
              </pre>
            ) : null}
            {action.diffPath ? (
              <button
                type="button"
                className="lunac-chat-timeline__jump"
                data-card-type="file"
                onClick={() => {
                  const target: CardTarget = {
                    type: "file",
                    target: action.diffPath!,
                    line: action.diffLine,
                  };
                  if (onOpenCard) {
                    onOpenCard(target);
                  } else {
                    onOpenDiff?.(action.diffPath!, action.diffLine);
                  }
                }}
              >
                查看差异
              </button>
            ) : null}
          </div>
        ) : null}
      </div>
    </div>
  );
});

/** `[icon name +add -del]` card for one modified file; click opens Preview. */
export const TimelineFileChangeCard = memo(function TimelineFileChangeCard({
  step,
  onOpenFile,
}: {
  step: TimelineFileChangeStep;
  onOpenFile?: (path: string) => void;
}) {
  const name = attachmentFileName(step.file.path) || step.file.path;
  return (
    <button
      type="button"
      className="lunac-chat-timeline__file"
      data-testid="timeline-file-change"
      data-seq={step.seq}
      data-status={step.file.status}
      title={step.file.path}
      aria-label={`打开文件 ${step.file.path}`}
      onClick={() => onOpenFile?.(step.file.path)}
    >
      <span className="lunac-chat-timeline__file-icon" aria-hidden="true">
        <ChangedFileGlyph name={name} />
      </span>
      <span className="lunac-chat-timeline__file-name">{name}</span>
      {step.file.additions > 0 ? (
        <span className="lunac-chat-timeline__file-add">{`+${step.file.additions}`}</span>
      ) : null}
      {step.file.deletions > 0 ? (
        <span className="lunac-chat-timeline__file-del">{`-${step.file.deletions}`}</span>
      ) : null}
    </button>
  );
});

export interface ChatTimelineProps {
  steps: readonly TimelineStep[];
  running?: boolean;
  /** Terminal flavour shown by the top summary; defaults to `completed`. */
  terminalReason?: TurnTerminalReason;
  /** Total elapsed time of the turn, shown next to the status word. */
  durationMs?: number;
  /**
   * Wave A E3.5: fold the whole timeline into one summary row when the turn is
   * terminal. Direct `<ChatTimeline>` callers keep the old always-visible body
   * (`false`) so the atomic-step contract stays stable; `TurnView` turns it on.
   */
  collapsible?: boolean;
  onOpenFile?: (path: string) => void;
  onOpenDiff?: (path: string, line?: number) => void;
  onOpenCard?: (target: CardTarget) => void;
  /** 模块 5：思考折叠栏头部附带的极小模式角标。 */
  toolProfile?: CoreModeEffective;
}

/**
 * The breathing dot marks the burst that is still being written: the turn must
 * still be running AND this must be the newest row of the timeline. Every
 * historical burst — and any burst already followed by a tool call, a note or
 * a file card — stays static, otherwise a long turn shows a column of blinking
 * dots that all claim to be live at once.
 */
export function timelineStepIsLive(
  ordered: readonly TimelineStep[],
  index: number,
  running: boolean,
): boolean {
  return running && index === ordered.length - 1 && ordered[index]?.kind === "thinking";
}

/** Status word of the top summary; every terminal state has its own wording. */
export function timelineStatusLabel(
  running: boolean,
  terminalReason?: TurnTerminalReason,
): string {
  if (running) {
    return "正在工作...";
  }
  switch (terminalReason ?? "completed") {
    case "paused":
      return "已暂停";
    case "stopped":
      return "已停止";
    case "exited":
      return "已中断";
    case "error":
      return "执行出错";
    case "completed":
    default:
      return "已工作";
  }
}

/** Full status line; a normal finish appends its elapsed time in the same span. */
export function timelineSummaryLabel(
  running: boolean,
  terminalReason: TurnTerminalReason | undefined,
  durationMs?: number,
): string {
  const status = timelineStatusLabel(running, terminalReason);
  if (!running && (terminalReason ?? "completed") === "completed") {
    const elapsed = formatElapsed(durationMs);
    return elapsed ? `${status} ${elapsed}` : status;
  }
  return status;
}

/**
 * Wave A E3.5 three-layer timeline:
 *
 * 1. one top summary row (`已工作 2m 14s · 12 步 · 3 文件`) that auto-folds as
 *    soon as the turn reaches any terminal state, unless the user reopened it;
 * 2. deterministic intent groups (`探索代码、运行命令 (6)` …);
 * 3. concise action rows (`WindowRouter.tsx #L1790-1855`, `运行测试`) that
 *    expand to the full command and output on click.
 *
 * Steps are still rendered in strict `seq` order inside their group, so the
 * legacy `.lunac-chat-timeline__step` contract (`data-seq` / `data-kind`) and
 * the `timeline-thinking` / `timeline-file-change` test ids stay intact.
 */
export function ChatTimeline({
  steps,
  running = false,
  terminalReason,
  durationMs,
  collapsible = false,
  onOpenFile,
  onOpenDiff,
  onOpenCard,
  toolProfile,
}: ChatTimelineProps) {
  const ordered = useMemo(() => sortTimelineSteps(steps), [steps]);
  const groups = useMemo(() => groupTimelineSteps(ordered), [ordered]);
  const indexBySeq = useMemo(
    () => new Map(ordered.map((step, index) => [step.seq, index])),
    [ordered],
  );
  const [expanded, setExpanded] = useState(() => !collapsible || running);
  const [userToggled, setUserToggled] = useState(false);
  const [groupToggles, setGroupToggles] = useState<Record<string, boolean>>({});
  const previousRunning = useRef(running);

  useEffect(() => {
    if (!collapsible) {
      return;
    }
    if (previousRunning.current === running) {
      return;
    }
    previousRunning.current = running;
    if (!userToggled) {
      setExpanded(running);
    }
  }, [collapsible, running, userToggled]);

  if (ordered.length === 0) {
    return null;
  }

  const showBody = !collapsible || expanded;
  const statusKey = running ? "running" : terminalReason ?? "completed";
  const summaryLabel = timelineSummaryLabel(running, terminalReason, durationMs);
  const elapsed = formatElapsed(durationMs);
  const showDuration =
    Boolean(elapsed) && (running || (terminalReason ?? "completed") !== "completed");
  const fileCount = ordered.filter((step) => step.kind === "file_change").length;
  const meta = `${ordered.length} 步${fileCount > 0 ? ` · ${fileCount} 文件` : ""}`;
  const toggleExpanded = () => {
    setUserToggled(true);
    setExpanded((value) => !value);
  };

  return (
    <div className="lunac-chat-timeline" data-testid="chat-timeline">
      <section
        className="lunac-chat-timeline__summary"
        data-testid="chat-timeline-summary"
        data-state={statusKey}
        data-running={running ? "true" : "false"}
        data-open={showBody ? "true" : "false"}
        aria-label="工作摘要"
        onClick={
          collapsible
            ? (event) => {
                // A direct click on the summary container (outside the inner
                // button) must toggle too; clicks on the button are handled
                // once by the button itself.
                if (event.target === event.currentTarget) {
                  toggleExpanded();
                }
              }
            : undefined
        }
      >
        <button
          type="button"
          className="lunac-chat-timeline__summary-head"
          aria-expanded={showBody}
          aria-label={`${summaryLabel}，${meta}${showBody ? "，收起" : "，展开"}`}
          onClick={collapsible ? toggleExpanded : undefined}
        >
          <span className="lunac-chat-timeline__summary-dot" aria-hidden="true" />
          <span className="lunac-chat-timeline__summary-status">{summaryLabel}</span>
          {toolProfile ? (
            <span
              className="lunac-turn-thinking__core"
              data-testid="timeline-core-badge"
              data-core={toolProfile === "clean_core" ? "clean" : "heavy"}
            >
              {coreModeLabel(toolProfile)}
            </span>
          ) : null}
          {showDuration ? (
            <span className="lunac-chat-timeline__summary-duration">{elapsed}</span>
          ) : null}
          <svg
            className="lunac-chat-timeline__summary-chevron"
            width="10"
            height="10"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M6 9l6 6l6-6" />
          </svg>
          <span className="lunac-chat-timeline__summary-meta">{meta}</span>
        </button>
        {showBody ? (
          <div className="lunac-chat-timeline__body">
            {groups.map((group, groupIndex) => {
              const defaultOpen =
                !collapsible || !running || groupIndex === groups.length - 1;
              const groupOpen = groupToggles[group.id] ?? defaultOpen;
              /**
               * 修复 2.1-A：过程内「修改文件 (N)」当 `N >= 2` 时折叠为紧凑子
               * 卡片（单行 `图标 + 文件名 + +A/-D`），不再铺开 N 张卡片。
               */
              const groupFiles = group.steps
                .filter(
                  (step): step is TimelineFileChangeStep => step.kind === "file_change",
                )
                .map((step) => step.file);
              const compactFiles = group.kind === "edit" && groupFiles.length >= 2;
              return (
                <div
                  key={group.id}
                  className="lunac-chat-timeline__group"
                  data-kind={group.kind}
                  data-open={groupOpen ? "true" : "false"}
                >
                  <button
                    type="button"
                    className="lunac-chat-timeline__group-head"
                    aria-expanded={groupOpen}
                    onClick={() =>
                      setGroupToggles((current) => ({
                        ...current,
                        [group.id]: !groupOpen,
                      }))
                    }
                  >
                    <span className="lunac-chat-timeline__group-title">
                      {group.kind === "think"
                        ? group.title
                        : `${group.title} (${group.steps.length})`}
                    </span>
                    {group.failedCount > 0 ? (
                      <span className="lunac-chat-timeline__group-fail">
                        {`${group.failedCount} 项失败`}
                      </span>
                    ) : null}
                    <svg
                      className="lunac-chat-timeline__group-chevron"
                      width="9"
                      height="9"
                      viewBox="0 0 24 24"
                      fill="none"
                      stroke="currentColor"
                      strokeWidth="2"
                      strokeLinecap="round"
                      strokeLinejoin="round"
                      aria-hidden="true"
                    >
                      <path d="M9 6l6 6l-6 6" />
                    </svg>
                  </button>
                  {groupOpen ? (
                    <div className="lunac-chat-timeline__group-body">
                      {compactFiles ? (
                        <TurnChangedFilesCompact
                          files={groupFiles}
                          onOpenFile={onOpenFile}
                        />
                      ) : null}
                      {group.steps.map((step) => {
                        if (compactFiles && step.kind === "file_change") {
                          return null;
                        }
                        const index = indexBySeq.get(step.seq) ?? 0;
                        return (
                          <div
                            key={step.seq}
                            className="lunac-chat-timeline__step"
                            data-kind={step.kind}
                            data-seq={step.seq}
                          >
                            {step.kind === "thinking" ? (
                              <TimelineThinkingPill
                                step={step}
                                running={timelineStepIsLive(ordered, index, running)}
                              />
                            ) : step.kind === "step_note" ? (
                              <TimelineStepNoteRow step={step} />
                            ) : step.kind === "action" ? (
                              <TimelineActionRow
                                step={step}
                                onOpenDiff={onOpenDiff}
                                onOpenCard={onOpenCard}
                              />
                            ) : (
                              <TimelineFileChangeCard step={step} onOpenFile={onOpenFile} />
                            )}
                          </div>
                        );
                      })}
                    </div>
                  ) : null}
                </div>
              );
            })}
          </div>
        ) : null}
      </section>
    </div>
  );
}

/**
 * 批次 1：用户消息气泡里的行内引用胶囊。引用段落按位置内嵌，左侧带引用
 * 类型 icon，悬浮在上方弹出暗色圆角气泡显示完整原文。
 */
export function UserMessageText({ text }: { text: string }) {
  const segments = splitInlineReferences(text);
  if (!segments.some((segment) => segment.kind === "ref")) {
    return <>{text}</>;
  }
  return (
    <>
      {segments.map((segment, index) =>
        segment.kind === "text" ? (
          <span key={`t${index}`}>{segment.text}</span>
        ) : (
          <span
            key={`r${index}`}
            className="lunac-inline-ref lunac-inline-ref--sent"
            data-testid="sent-inline-ref"
            // 批次 3 / Quote-1：完整原文挂在属性上，引用「跳转」才能按原文命中
            // 这条消息（气泡里只显示截断摘要）。
            data-ref-excerpt={segment.excerpt}
          >
            <span className="lunac-inline-ref__capsule" title={segment.excerpt}>
              {QuoteRefIcon}
              <span className="lunac-inline-ref__text">
                {inlineReferenceLabel(segment.excerpt)}
              </span>
            </span>
            <span className="lunac-inline-ref__bubble" role="tooltip">
              {segment.excerpt}
            </span>
          </span>
        ),
      )}
    </>
  );
}

/** 引用「跳转」时在对话流节点上挂的短时高亮 class（约 1.6s 脉冲）。 */
export const QUOTE_JUMP_HIGHLIGHT_CLASS = "lunac-quote-jump-highlight";
const QUOTE_JUMP_MS = 1600;

/** 该节点（含子树、含输入框里的 `@` 芯片原文）归一化后是否包含引用原文。 */
function containsPassage(element: HTMLElement, needle: string): boolean {
  const raw = [
    element.textContent ?? "",
    ...Array.from(element.querySelectorAll("[data-ref-excerpt]")).map(
      (node) => node.getAttribute("data-ref-excerpt") ?? "",
    ),
  ].join(" ");
  return raw.replace(/\s+/g, " ").includes(needle);
}

/** 向上找真正滚动的祖先容器（`.lunac-chat-stream` 本身）。 */
function scrollHostOf(element: HTMLElement): HTMLElement | null {
  let node: HTMLElement | null = element.parentElement;
  let fallback: HTMLElement | null = null;
  while (node) {
    const overflowY = window.getComputedStyle(node).overflowY;
    const scrollable = node.scrollHeight > node.clientHeight;
    if (
      scrollable &&
      (overflowY === "auto" || overflowY === "scroll" || overflowY === "overlay")
    ) {
      return node;
    }
    if (scrollable) {
      fallback = node;
    }
    node = node.parentElement;
  }
  return fallback;
}

/**
 * Batch 3 / Quote-1：在对话流里找到含该引用原文的节点并高亮跳转过去。
 *
 * 这里不走浏览器自带的整页滚动定位（它会把外层容器一起滚，抖掉用户正在读的
 * 位置），而是用滚动容器的 `scrollTop` + `getBoundingClientRect()` 自己算目标
 * 位置，把命中节点滚到容器视口约 1/3 处并挂 1.6s 高亮脉冲。找不到返回 `false`。
 */
export function jumpToQuotePassage(root: HTMLElement, excerpt: string): boolean {
  const needle = (excerpt ?? "").replace(/\s+/g, " ").trim();
  if (!needle) {
    return false;
  }
  // 命中的节点里取「最小的那个」：最贴近原文的那一段，而不是整个消息列表。
  let highlight: HTMLElement | null = null;
  let smallest = Number.POSITIVE_INFINITY;
  for (const element of Array.from(root.querySelectorAll<HTMLElement>("*"))) {
    if (!containsPassage(element, needle)) {
      continue;
    }
    const size = (element.textContent ?? "").length;
    if (size < smallest) {
      smallest = size;
      highlight = element;
    }
  }
  if (!highlight) {
    return false;
  }
  const scroller = scrollHostOf(highlight);
  if (!scroller) {
    return false;
  }
  const containerRect = scroller.getBoundingClientRect();
  const targetRect = highlight.getBoundingClientRect();
  const offsetInScroller = targetRect.top - containerRect.top + scroller.scrollTop;
  const maxTop = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
  const desired = Math.max(
    0,
    Math.min(offsetInScroller - scroller.clientHeight / 3, maxTop),
  );
  if (typeof scroller.scrollTo === "function") {
    scroller.scrollTo({ top: desired, behavior: "smooth" });
  } else {
    scroller.scrollTop = desired;
  }
  const target = highlight;
  target.classList.remove(QUOTE_JUMP_HIGHLIGHT_CLASS);
  // 强制回流，保证连续两次跳转同一段也能重新播放动画。
  void target.offsetWidth;
  target.classList.add(QUOTE_JUMP_HIGHLIGHT_CLASS);
  window.setTimeout(() => {
    target.classList.remove(QUOTE_JUMP_HIGHLIGHT_CLASS);
  }, QUOTE_JUMP_MS);
  return true;
}

export interface SelectionCapsuleProps {
  excerpt: string;
  rect: { top: number; left: number; width: number };
  onQuote?: () => void;
  onSideChat?: () => void;
  onDismiss: () => void;
}

/**
 * Dark floating capsule above a highlighted passage: `引用` drops a structured
 * quote chip into the composer, `侧对话` hands the passage to the side chat tab
 * in the preview workspace. Inline SVG only.
 */
export function SelectionCapsule({
  excerpt,
  rect,
  onQuote,
  onSideChat,
  onDismiss,
}: SelectionCapsuleProps) {
  const left = Math.max(8, rect.left + rect.width / 2);
  const top = Math.max(8, rect.top - 8);
  return (
    <div
      className="lunac-selection-capsule"
      data-testid="selection-capsule"
      style={{ top, left, transform: "translate(-50%, -100%)" }}
      role="toolbar"
      aria-label="选中文字操作"
    >
      {onQuote ? (
        <button
          type="button"
          className="lunac-selection-capsule__action"
          aria-label="引用这段文字"
          title={excerpt}
          onMouseDown={(event) => event.preventDefault()}
          onClick={onQuote}
        >
          <svg
            width="12"
            height="12"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M9 7H6a2 2 0 0 0-2 2v3a2 2 0 0 0 2 2h1v2a2 2 0 0 1-2 2" />
            <path d="M19 7h-3a2 2 0 0 0-2 2v3a2 2 0 0 0 2 2h1v2a2 2 0 0 1-2 2" />
          </svg>
          <span>引用 Ctrl+L</span>
        </button>
      ) : null}
      {onSideChat ? (
        <button
          type="button"
          className="lunac-selection-capsule__action"
          aria-label="在侧对话中继续"
          onMouseDown={(event) => event.preventDefault()}
          onClick={onSideChat}
        >
          <svg
            width="12"
            height="12"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <rect x="3" y="4" width="18" height="16" rx="2" />
            <path d="M12 4v16" />
            <path d="M16 9h2" />
            <path d="M16 13h2" />
          </svg>
          <span>侧对话</span>
        </button>
      ) : null}
      <button
        type="button"
        className="lunac-selection-capsule__close"
        aria-label="关闭选中操作"
        onMouseDown={(event) => event.preventDefault()}
        onClick={onDismiss}
      >
        <svg
          width="10"
          height="10"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          strokeLinecap="round"
          aria-hidden="true"
        >
          <path d="M6 6l12 12" />
          <path d="M18 6L6 18" />
        </svg>
      </button>
    </div>
  );
}

/** Prefix a legacy turn used to prepend when it carried attachments. */
export const LEGACY_ATTACHMENT_HEADER = "[附件]";

/** Image extensions used when a legacy attachment block carries no flag. */
const ATTACHMENT_IMAGE_EXTENSIONS: ReadonlySet<string> = new Set([
  ".png",
  ".jpg",
  ".jpeg",
  ".gif",
  ".bmp",
  ".webp",
  ".svg",
  ".ico",
  ".tif",
  ".tiff",
  ".heic",
  ".avif",
]);

function attachmentFileName(path: string): string {
  const parts = path.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

/** True when the path (or a data URL) looks like an image. */
export function isImageAttachmentPath(path: string): boolean {
  const value = path.trim().toLowerCase();
  if (!value) {
    return false;
  }
  if (value.startsWith("data:image/") || value.startsWith("blob:")) {
    return true;
  }
  const query = value.search(/[?#]/);
  const clean = query >= 0 ? value.slice(0, query) : value;
  const dot = clean.lastIndexOf(".");
  return dot >= 0 && ATTACHMENT_IMAGE_EXTENSIONS.has(clean.slice(dot));
}

/** Readable thumbnail source for a persisted attachment (path or data URL). */
function attachmentPreviewSource(attachment: ChatTurnAttachment): string {
  if (attachment.previewUrl && attachment.previewUrl.trim()) {
    return attachment.previewUrl;
  }
  if (/^(data|blob|https?|file):/i.test(attachment.path)) {
    return attachment.path;
  }
  return `file:///${encodeURI(attachment.path.replace(/\\/g, "/")).replace(/#/g, "%23")}`;
}

/**
 * Lazily read a zero-copy local image through the preload bridge so a
 * persisted attachment (`D:\Pictures\IMG_0044.JPG`, no data URL) shows its REAL
 * 42x42 thumbnail instead of a broken `file://` image. Returns `null` when the
 * file cannot be read; the caller keeps the path-derived fallback source.
 */
export async function readLocalImagePreview(path: string): Promise<string | null> {
  const target = path.trim();
  if (!target || /^(data|blob|https?):/i.test(target)) {
    return null;
  }
  const bridge =
    typeof window === "undefined"
      ? undefined
      : (
          window as unknown as {
            lunac?: { readFilePreview?: (path: string) => Promise<unknown> | unknown };
          }
        ).lunac?.readFilePreview;
  if (typeof bridge !== "function") {
    return null;
  }
  try {
    const result = await bridge(target);
    // Batch 1: the bridge resolves `{ kind, content, size }`. Accepting only
    // bare strings left every persisted local image blank.
    if (typeof result === "string") {
      return result.trim() ? result : null;
    }
    if (result && typeof result === "object") {
      const payload = result as { kind?: unknown; content?: unknown };
      if (payload.kind === "image" && typeof payload.content === "string") {
        return payload.content.trim() ? payload.content : null;
      }
    }
    return null;
  } catch {
    return null;
  }
}

/**
 * Real thumbnail for an attachment: the in-memory data URL first, otherwise a
 * lazy bridge read of the local file, and only then the `file://` fallback.
 */
export function useAttachmentThumbnail(attachment: ChatTurnAttachment): string {
  const immediate = attachmentPreviewSource(attachment);
  const needsBridge = !attachment.previewUrl || !attachment.previewUrl.trim();
  const [loaded, setLoaded] = useState<string | null>(null);
  useEffect(() => {
    if (!needsBridge) {
      setLoaded(null);
      return;
    }
    let alive = true;
    void readLocalImagePreview(attachment.path).then((value) => {
      if (alive && value) {
        setLoaded(value);
      }
    });
    return () => {
      alive = false;
    };
  }, [needsBridge, attachment.path]);
  return loaded ?? immediate;
}

/**
 * Strip a legacy `[附件]\n- ...\n\n` prefix from a stored question and recover
 * the attachments it described, so raw `[附件]` text never reaches the bubble.
 */
export function splitLegacyAttachmentPrefix(question: string): {
  text: string;
  attachments: ChatTurnAttachment[];
} {
  const source = question ?? "";
  const trimmedStart = source.replace(/^\s+/, "");
  if (!trimmedStart.startsWith(LEGACY_ATTACHMENT_HEADER)) {
    return { text: source, attachments: [] };
  }
  const afterHeader = trimmedStart.slice(LEGACY_ATTACHMENT_HEADER.length);
  // Single-line legacy shape: `[附件] - IMG_0044.JPG D:\Pictures\IMG_0044.JPG question`
  // (older persisted sessions wrote the whole block on one line, usually with
  // spaces instead of newlines). Header-dash tokens are attachment entries and
  // the first token that does not look like a file path starts the question.
  if (!/^\s*(\r?\n|$)/.test(afterHeader) && /^\s*-/.test(afterHeader)) {
    const tokens = afterHeader.split(/\s+/).filter(Boolean);
    const entries: string[] = [];
    let cursor = 0;
    for (; cursor < tokens.length; cursor += 1) {
      const token = tokens[cursor];
      if (token.startsWith("-")) {
        const entry = token.replace(/^-\s*/, "");
        if (entry) {
          entries.push(entry);
        }
        continue;
      }
      if (isAttachmentEntryToken(token)) {
        entries.push(token);
        continue;
      }
      break;
    }
    if (entries.length > 0) {
      return {
        text: tokens.slice(cursor).join(" ").trim(),
        attachments: legacyAttachmentsFromEntries(entries),
      };
    }
  }
  const lines = trimmedStart.split(/\r?\n/);
  // Line 0 is the header; every following `- ` line is an attachment entry.
  const entries: string[] = [];
  let cursor = 1;
  for (; cursor < lines.length; cursor += 1) {
    const line = lines[cursor].trim();
    if (!line) {
      cursor += 1;
      break;
    }
    if (!line.startsWith("-")) {
      break;
    }
    entries.push(line.replace(/^-\s*/, "").trim());
  }
  if (entries.length === 0) {
    return { text: source, attachments: [] };
  }
  return {
    text: lines.slice(cursor).join("\n").trim(),
    attachments: legacyAttachmentsFromEntries(entries),
  };
}

/** True for a token that reads like an attachment path or `name (path)` pair. */
function isAttachmentEntryToken(token: string): boolean {
  if (!token || token.startsWith("[") || token.includes("，") || token.includes("。")) {
    return false;
  }
  if (/^[A-Za-z]:[\\/]/.test(token) || token.startsWith("\\\\") || token.startsWith("/")) {
    return true;
  }
  if (/^\.{0,2}[\\/]/.test(token)) {
    return true;
  }
  return /\.[A-Za-z0-9]{1,6}[)"']?$/.test(token);
}

/** `name (absolute path)` is the shape `withAttachmentContext` writes. */
function legacyAttachmentsFromEntries(entries: readonly string[]): ChatTurnAttachment[] {
  return entries.map((entry, index) => {
    const match = /^(.*?)\s+\((.+)\)$/.exec(entry);
    const name = (match ? match[1] : entry).trim();
    const path = (match ? match[2] : entry).trim();
    return {
      id: `legacy-att-${index}`,
      path: path || name,
      name: attachmentFileName(name) || name,
      isImage: isImageAttachmentPath(path || name),
    };
  });
}

/** Turn attachments win; recovered legacy entries only fill the gap. */
export function mergeTurnAttachments(
  attachments: readonly ChatTurnAttachment[] | undefined,
  fallback: readonly ChatTurnAttachment[] = [],
): ChatTurnAttachment[] {
  const source = attachments && attachments.length > 0 ? attachments : fallback;
  const seen = new Set<string>();
  const merged: ChatTurnAttachment[] = [];
  for (const attachment of source) {
    const key = `${attachment.path}|${attachment.name}`.toLowerCase();
    if (seen.has(key)) {
      continue;
    }
    seen.add(key);
    merged.push({
      ...attachment,
      name: attachment.name || attachmentFileName(attachment.path),
      isImage: attachment.isImage ?? isImageAttachmentPath(attachment.previewUrl || attachment.path),
    });
  }
  return merged;
}

/** Compact file-type glyph for a non-image attachment bubble. */
function AttachmentFileGlyph({ name }: { name: string }) {
  const dot = name.lastIndexOf(".");
  const extension = dot >= 0 ? name.slice(dot + 1).toUpperCase().slice(0, 4) : "";
  return (
    <svg
      width="20"
      height="20"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.6"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z" />
      <path d="M14 3v5h5" />
      {extension ? (
        <text
          x="12"
          y="17.5"
          textAnchor="middle"
          fontSize="5.6"
          fontWeight="700"
          fill="currentColor"
          stroke="none"
        >
          {extension}
        </text>
      ) : (
        <>
          <path d="M8.5 14h7" />
          <path d="M8.5 17h4.5" />
        </>
      )}
    </svg>
  );
}

/** One `42x42` image thumbnail with its lazily loaded local-file preview. */
function AttachmentThumb({
  attachment,
  onOpen,
}: {
  attachment: ChatTurnAttachment;
  onOpen?: (attachment: ChatTurnAttachment) => void;
}) {
  const source = useAttachmentThumbnail(attachment);
  return (
    <button
      type="button"
      className="lunac-turn__att-thumb"
      data-testid="turn-attachment-thumb"
      aria-label={`预览图片 ${attachment.name}`}
      title={attachment.path || attachment.name}
      onClick={() => onOpen?.(attachment)}
    >
      <img src={source} alt={attachment.name} width={42} height={42} />
    </button>
  );
}

export interface TurnAttachmentsProps {
  attachments: readonly ChatTurnAttachment[];
  onOpenImage?: (attachment: ChatTurnAttachment) => void;
  onOpenFile?: (path: string) => void;
}

/**
 * Attachment strip ABOVE the question bubble: image thumbnails open the in-chat
 * lightbox, file bubbles open the file as a preview workspace tab.
 */
export function TurnAttachments({ attachments, onOpenImage, onOpenFile }: TurnAttachmentsProps) {
  if (attachments.length === 0) {
    return null;
  }
  return (
    <div className="lunac-turn__attachments" data-testid="turn-attachments" aria-label="附件">
      {attachments.map((attachment, index) => {
        const key = attachment.id ?? `${attachment.path}:${index}`;
        const title = attachment.path || attachment.name;
        if (attachment.isImage) {
          return <AttachmentThumb key={key} attachment={attachment} onOpen={onOpenImage} />;
        }
        return (
          <button
            key={key}
            type="button"
            className="lunac-turn__att-file"
            data-testid="turn-attachment-file"
            aria-label={`打开文件 ${attachment.name}`}
            title={title}
            onClick={() => onOpenFile?.(attachment.path)}
          >
            <span className="lunac-turn__att-file-icon" aria-hidden="true">
              <AttachmentFileGlyph name={attachment.name} />
            </span>
            <span className="lunac-turn__att-file-name">{attachment.name}</span>
          </button>
        );
      })}
    </div>
  );
}

export interface ChatImageLightboxProps {
  attachment: ChatTurnAttachment;
  onClose: () => void;
}

/** Floating image preview INSIDE the chat area; Esc or `×` closes it. */
export function ChatImageLightbox({ attachment, onClose }: ChatImageLightboxProps) {
  const source = useAttachmentThumbnail(attachment);
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onClose]);
  return (
    <div
      className="lunac-chat-lightbox"
      data-testid="chat-lightbox"
      role="dialog"
      aria-modal="false"
      aria-label={`图片预览 ${attachment.name}`}
      onClick={onClose}
    >
      <div className="lunac-chat-lightbox__panel" onClick={(event) => event.stopPropagation()}>
        <header className="lunac-chat-lightbox__head">
          <span className="lunac-chat-lightbox__name" title={attachment.path}>
            {attachment.name}
          </span>
          <button
            type="button"
            className="lunac-chat-lightbox__close"
            aria-label="关闭图片预览"
            onClick={onClose}
          >
            ×
          </button>
        </header>
        <div className="lunac-chat-lightbox__stage">
          <img src={source} alt={attachment.name} />
        </div>
        <div className="lunac-chat-lightbox__path" title={attachment.path}>
          {attachment.path}
        </div>
      </div>
    </div>
  );
}

function TurnView({
  turn,
  turnNumber,
  onOpenFile,
  onOpenUrl,
  onOpenDiff,
  onOpenCard,
  onOpenAttachmentFile,
  onCopy,
  onFork,
  onRewindTurn,
  onForkTurn,
  onRetryError,
  onOpenReview,
}: TurnViewProps) {
  const answer = useThrottledText(turn.answer, !turn.completed);
  const actions = turnActions(turn);
  /** Every file-shaped click becomes a typed `file` target when a host listens. */
  const openFileCard = useCallback(
    (path: string) => {
      if (onOpenCard) {
        onOpenCard({ type: "file", target: path });
        return;
      }
      onOpenFile?.(path);
    },
    [onOpenCard, onOpenFile],
  );
  /** Markdown paths infer directory vs file; explicit cards pass `file`. */
  const openInferredCard = useCallback(
    (path: string) => {
      if (onOpenCard) {
        onOpenCard(inferCardTarget(path));
        return;
      }
      onOpenFile?.(path);
    },
    [onOpenCard, onOpenFile],
  );
  const openDiffCard = useCallback(
    (path: string, line?: number) => {
      if (onOpenCard) {
        onOpenCard({ type: "file", target: path, line });
        return;
      }
      onOpenDiff?.(path, line);
    },
    [onOpenCard, onOpenDiff],
  );
  const cleaned = splitLegacyAttachmentPrefix(turn.user ?? "");
  // 批次 3 / Quote-1：历史里那份 `user` 可能已被展开成 `> [引用] 原文`（发给模型
  // 的口径），气泡侧补回 `@` 令牌，重开会话也还是芯片、也能「跳转」。
  const bubbleText = restoreInlineReferences(cleaned.text);
  const attachments = mergeTurnAttachments(turn.attachments, cleaned.attachments);
  const [lightbox, setLightbox] = useState<ChatTurnAttachment | null>(null);
  // Answer-toolbar stats: numbers + unit only, empty pills are omitted.
  const tokenText = formatTokenCount(turn.totalTokens ?? turn.tokens);
  const speedText =
    turn.tokensPerSec !== undefined && Number.isFinite(turn.tokensPerSec)
      ? `${turn.tokensPerSec.toFixed(1)} tok/s`
      : turn.tokensPerSecond !== undefined && Number.isFinite(turn.tokensPerSecond)
        ? `${turn.tokensPerSecond.toFixed(1)} tok/s`
        : "";
  const durationText = formatElapsed(turn.durationMs ?? turn.elapsedMs);
  const timelineSteps = turn.timelineSteps ?? [];
  const hasTimeline = timelineSteps.length > 0;
  /**
   * 修复 2.2-A：空暂停/中断回合不渲染底部操作栏（复制/回滚/分支/耗时），
   * 让视觉直接衔接下一条用户消息。判据是「没有任何实质产出」。
   */
  const emptyInterruptedTurn =
    (turn.terminalReason === "paused" ||
      turn.terminalReason === "stopped" ||
      turn.terminalReason === "exited") &&
    !turn.answer.trim() &&
    !(turn.actions?.length) &&
    !(turn.thinking ?? "").trim();
  // The answer bubble is suppressed when it would only repeat the failure card:
  // an empty body, or a body that IS the technical / explanation text.
  const showAnswer = !answerSuppressedByError(answer, turn.error);

  return (
    <article
      className="lunac-chat-turn"
      data-turn-id={turn.id}
      data-revision={turn.revision}
      data-completed={turn.completed ? "true" : "false"}
    >
      {turn.modeSwitchedFrom && turn.toolProfile ? (
        <ModeSwitchNotice mode={turn.toolProfile} toolCount={turn.toolCount} />
      ) : null}
      {attachments.length > 0 ? (
        <TurnAttachments
          attachments={attachments}
          onOpenImage={(attachment) => setLightbox(attachment)}
          onOpenFile={(path) => onOpenAttachmentFile?.(path)}
        />
      ) : null}
      {bubbleText ? (
        <div className="lunac-chat-turn__user">
          <UserMessageText text={bubbleText} />
        </div>
      ) : null}
      {lightbox ? (
        <ChatImageLightbox attachment={lightbox} onClose={() => setLightbox(null)} />
      ) : null}
      {hasTimeline ? null : (
        <InStreamThinking
          thinking={turn.thinking}
          completed={Boolean(turn.completed)}
          toolProfile={turn.toolProfile}
          // 修复 2.2-B：思考开始时刻 + 已定格耗时，实时秒数据此走。
          startedAt={turn.startedAtMs}
          elapsedMs={turn.durationMs ?? turn.elapsedMs}
        />
      )}
      {hasTimeline ? (
        <ChatTimeline
          steps={timelineSteps}
          running={!turn.completed}
          terminalReason={turn.terminalReason ?? (turn.error ? "error" : undefined)}
          durationMs={turn.durationMs ?? turn.elapsedMs}
          collapsible
          onOpenFile={openFileCard}
          onOpenDiff={openDiffCard}
          onOpenCard={onOpenCard}
          toolProfile={turn.toolProfile}
        />
      ) : null}
      {turn.error ? <ChatErrorCard error={turn.error} onRetry={onRetryError} /> : null}
      {turn.processCount && turn.processCount > 0 ? (
        <TurnProcessCollapse
          count={turn.processCount}
          coreBadge={turn.toolProfile ? coreModeLabel(turn.toolProfile) : undefined}
        >
          {turn.process}
        </TurnProcessCollapse>
      ) : null}
      {hasTimeline ? null : (
        <TurnWorkSummary
          actions={actions}
          running={!turn.completed}
          durationMs={turn.durationMs ?? turn.elapsedMs}
          onOpenDiff={openDiffCard}
          onOpenCard={onOpenCard}
        />
      )}
      {turn.todos && turn.todos.length > 0 ? (
        <InlineTodoCard todos={turn.todos} streaming={!turn.completed} />
      ) : null}
      {showAnswer ? (
        <div className="lunac-chat-turn__answer">
          <ChatMarkdown
            text={answer}
            onOpenFile={openInferredCard}
            onOpenUrl={(url) => {
              if (onOpenCard) {
                onOpenCard({ type: "url", target: url });
                return;
              }
              onOpenUrl?.(url);
            }}
          />
        </div>
      ) : null}
      {turn.files && turn.files.length > 0 ? (
        <TurnChangedFiles
          files={turn.files}
          onOpenFile={openFileCard}
          onOpenReview={onOpenReview}
        />
      ) : null}
      {turn.completed && !emptyInterruptedTurn ? (
        <footer className="lunac-chat-turn__toolbar" data-testid="turn-toolbar" role="toolbar" aria-label="回答操作">
          <button
            type="button"
            className="lunac-chat-turn__tool"
            aria-label="复制"
            title="复制"
            onClick={() => onCopy?.(turn)}
          >
            <svg
              width="13"
              height="13"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.8"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <rect x="9" y="9" width="11" height="11" rx="2" />
              <path d="M5 15V5a2 2 0 0 1 2-2h8" />
            </svg>
          </button>
          {onForkTurn ? null : (
            <button
              type="button"
              className="lunac-chat-turn__tool"
              aria-label="分支"
              title="分支"
              onClick={() => onFork?.(turn)}
            >
              <svg
                width="13"
                height="13"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="1.8"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <circle cx="6" cy="5" r="2.2" />
                <circle cx="6" cy="19" r="2.2" />
                <circle cx="18" cy="9" r="2.2" />
                <path d="M6 7.2v9.6" />
                <path d="M18 11.2c0 3-2.4 4.4-5.4 4.8" />
              </svg>
            </button>
          )}
          {onRewindTurn ? (
            <button
              type="button"
              className="lunac-chat-turn__tool lunac-chat-turn__tool--labeled"
              aria-label="回滚到此轮"
              title="回滚到此轮"
              data-testid="turn-rewind-btn"
              onClick={() => onRewindTurn(turnNumber, turn)}
            >
              <svg
                width="13"
                height="13"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="1.8"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <path d="M9 14L4 9l5-5" />
                <path d="M4 9h9.5a5.5 5.5 0 0 1 0 11H8" />
              </svg>
              <span>回滚</span>
            </button>
          ) : null}
          {onForkTurn ? (
            <button
              type="button"
              className="lunac-chat-turn__tool lunac-chat-turn__tool--labeled"
              aria-label="从此轮分支"
              title="从此轮分支"
              data-testid="turn-fork-btn"
              onClick={() => onForkTurn(turnNumber, turn)}
            >
              <svg
                width="13"
                height="13"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="1.8"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <circle cx="6" cy="5" r="2.2" />
                <circle cx="6" cy="19" r="2.2" />
                <circle cx="18" cy="9" r="2.2" />
                <path d="M6 7.2v9.6" />
                <path d="M18 11.2c0 3-2.4 4.4-5.4 4.8" />
              </svg>
              <span>分支</span>
            </button>
          ) : null}
          {tokenText ? (
            <span className="lunac-chat-turn__stat" data-testid="turn-stat-tokens">
              {tokenText}
            </span>
          ) : null}
          {speedText ? (
            <span className="lunac-chat-turn__stat" data-testid="turn-stat-speed">
              {speedText}
            </span>
          ) : null}
          {durationText ? (
            <span className="lunac-chat-turn__stat" data-testid="turn-stat-duration">
              {durationText}
            </span>
          ) : null}
        </footer>
      ) : null}
    </article>
  );
}

const MemoizedTurn = memo(
  TurnView,
  (previous, next) =>
    // Every revision produces a fresh turn object, so object identity already
    // covers answer / thinking / timeline / terminalReason / error changes.
    // Callbacks are compared too, otherwise a host re-render would render a
    // stale card. Keeping ONE component type here is what preserves the
    // timeline's user-opened state across the running → terminal transition.
    previous.turn === next.turn &&
    previous.sessionId === next.sessionId &&
    previous.turnNumber === next.turnNumber &&
    previous.onOpenFile === next.onOpenFile &&
    previous.onOpenUrl === next.onOpenUrl &&
    previous.onOpenDiff === next.onOpenDiff &&
    previous.onOpenCard === next.onOpenCard &&
    previous.onOpenAttachmentFile === next.onOpenAttachmentFile &&
    previous.onCopy === next.onCopy &&
    previous.onFork === next.onFork &&
    previous.onRewindTurn === next.onRewindTurn &&
    previous.onForkTurn === next.onForkTurn &&
    previous.onRetryError === next.onRetryError,
);

export interface InterruptedRunBarProps {
  run: ResumableRunInfo;
  resuming?: boolean;
  onResume: () => void;
  onDismiss: () => void;
}

/**
 * Compact resume bar for a turn the daemon lost mid-flight.
 *
 * The reported symptom: after a restart the newest conversation showed
 * 「已工作 · 2步」 over an empty answer with no way forward — the 400s command's
 * run id was gone and nothing offered to continue it. This bar is the entry
 * point: it names the step that was interrupted and re-attaches on one click.
 */
export function InterruptedRunBar({
  run,
  resuming = false,
  onResume,
  onDismiss,
}: InterruptedRunBarProps) {
  const step = run.lastStep?.trim() ?? "";
  return (
    <div className="lunac-interrupted-run" data-testid="interrupted-run-bar" role="status">
      <span className="lunac-interrupted-run__mark" aria-hidden="true" />
      <div className="lunac-interrupted-run__body">
        <div className="lunac-interrupted-run__title">检测到未完成的中断回合</div>
        <div className="lunac-interrupted-run__detail">
          {step ? `中断在：${step}` : "上一回合在执行途中被中断，可从这里继续。"}
        </div>
      </div>
      <div className="lunac-interrupted-run__actions">
        <button
          type="button"
          className="lunac-interrupted-run__action lunac-interrupted-run__action--primary"
          onClick={onResume}
          disabled={resuming}
        >
          {resuming ? "正在继续…" : "继续执行"}
        </button>
        <button
          type="button"
          className="lunac-interrupted-run__action"
          onClick={onDismiss}
          disabled={resuming}
        >
          忽略
        </button>
      </div>
    </div>
  );
}

export function ChatStream({
  sessionId,
  visible = true,
  turns,
  hasEarlier = false,
  loadingEarlier = false,
  onLoadEarlier,
  workspaceRoot = "",
  onOpenCard,
  onOpenCommand,
  onOpenFile,
  onOpenUrl,
  onOpenDiff,
  onOpenAttachmentFile,
  onCopy,
  onFork,
  onRewindTurn,
  onForkTurn,
  onRetryError,
  onOpenReview,
  onQuoteSelection,
  onSideChatSelection,
  resumableRun = null,
  onResumeRun,
  onDismissResumableRun,
  resumingRun = false,
}: ChatStreamProps) {
  const historyActions = useContext(TurnHistoryActionsContext);
  // Explicit props win (unit tests render the stream directly); the chat host
  // supplies the same callbacks through context, which `ChatWindow` does not
  // have to thread through its fixed prop list.
  const rewindTurn = onRewindTurn ?? historyActions?.onRewindTurn;
  const forkTurn = onForkTurn ?? historyActions?.onForkTurn;
  const scrollRef = useRef<HTMLDivElement>(null);
  const streamRef = useRef<HTMLDivElement>(null);
  const lastScrollTop = useRef(0);
  const [showBottom, setShowBottom] = useState(false);
  const [epoch, setEpoch] = useState(0);
  const [selection, setSelection] = useState<
    (ChatSelection & { rect: { top: number; left: number; width: number } }) | null
  >(null);
  const selectionEnabled = Boolean(onQuoteSelection || onSideChatSelection);

  useEffect(() => {
    // Switch/hide invalidates every memoized turn below this point.
    setEpoch((value) => value + 1);
  }, [sessionId, visible]);

  /**
   * Read the live selection, keep it only when it sits inside one `.lunac-chat-turn`,
   * and anchor the capsule just above its first line.
   */
  const readSelection = useCallback(() => {
    if (!selectionEnabled) {
      return;
    }
    const container = streamRef.current;
    const selectionObject = typeof window.getSelection === "function" ? window.getSelection() : null;
    if (!container || !selectionObject || selectionObject.isCollapsed) {
      setSelection(null);
      return;
    }
    const range = selectionObject.rangeCount > 0 ? selectionObject.getRangeAt(0) : null;
    const anchor = range?.commonAncestorContainer ?? null;
    if (!range || !anchor) {
      setSelection(null);
      return;
    }
    const anchorElement =
      anchor.nodeType === Node.ELEMENT_NODE ? (anchor as Element) : anchor.parentElement;
    const turnElement = anchorElement?.closest?.(".lunac-chat-turn") ?? null;
    if (!turnElement || !container.contains(turnElement)) {
      setSelection(null);
      return;
    }
    const turnId = turnElement.getAttribute("data-turn-id") ?? "";
    const position = turns.findIndex((turn) => turn.id === turnId);
    const turn = position >= 0 ? turns[position] : undefined;
    if (!turn) {
      setSelection(null);
      return;
    }
    const answerBody = turnElement.querySelector(".lunac-chat-turn__answer");
    const role: "user" | "assistant" =
      answerBody && answerBody.contains(range.commonAncestorContainer) ? "assistant" : "user";
    const next = selectionFromRange(range, turn.id, position + 1, role);
    if (!next) {
      setSelection(null);
      return;
    }
    const bounds = range.getBoundingClientRect?.();
    setSelection({
      ...next,
      rect: {
        top: bounds && Number.isFinite(bounds.top) ? bounds.top : 0,
        left: bounds && Number.isFinite(bounds.left) ? bounds.left : 0,
        width: bounds && Number.isFinite(bounds.width) ? bounds.width : 0,
      },
    });
  }, [selectionEnabled, turns]);

  // Live tracking: `selectionchange` covers keyboard/drag updates, `mouseup`
  // catches the release that ends a drag inside the stream.
  useEffect(() => {
    if (!selectionEnabled) {
      return;
    }
    const onMouseUp = () => readSelection();
    const ownerDocument = streamRef.current?.ownerDocument ?? (typeof document === "undefined" ? null : document);
    if (!ownerDocument) {
      return;
    }
    ownerDocument.addEventListener("mouseup", onMouseUp);
    ownerDocument.addEventListener("selectionchange", onMouseUp);
    return () => {
      ownerDocument.removeEventListener("mouseup", onMouseUp);
      ownerDocument.removeEventListener("selectionchange", onMouseUp);
    };
  }, [selectionEnabled, readSelection]);

  // Hide the capsule on Escape, on scroll, and on any outside mousedown.
  useEffect(() => {
    if (!selection) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setSelection(null);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [selection]);

  /**
   * 批次 1：Ctrl+L 对当前划词直接引用，不必先点胶囊。
   */
  useEffect(() => {
    if (!selectionEnabled || !onQuoteSelection) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (!(event.ctrlKey || event.metaKey) || event.altKey) {
        return;
      }
      if (event.key.toLowerCase() !== "l") {
        return;
      }
      readSelection();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [selectionEnabled, onQuoteSelection, readSelection]);

  /**
   * One router for every clickable card. A Preview host owns the final
   * file/directory/symbol/command/url routing; without one the legacy callbacks
   * keep working unchanged.
   */
  const navigateCard = useCallback(
    (target: CardTarget) => {
      dispatchCardTarget(target, {
        workspaceRoot,
        onOpenCard,
        onOpenFile,
        onOpenDiff,
        onOpenUrl,
        onOpenCommand,
      });
    },
    [workspaceRoot, onOpenCard, onOpenFile, onOpenDiff, onOpenUrl, onOpenCommand],
  );

  if (!visible) {
    return null;
  }

  const onScroll = (event: UIEvent<HTMLDivElement>) => {
    const element = event.currentTarget;
    const top = element.scrollTop;
    if (top <= 0 && top < lastScrollTop.current && hasEarlier && !loadingEarlier) {
      onLoadEarlier?.();
    }
    lastScrollTop.current = top;
    const distance = element.scrollHeight - top - element.clientHeight;
    setShowBottom(distance > BOTTOM_BUTTON_DISTANCE);
    // The caption's anchor rect is page-space; scrolling invalidates it.
    setSelection(null);
  };

  const scrollToBottom = () => {
    const element = scrollRef.current;
    if (!element) {
      return;
    }
    if (typeof element.scrollTo === "function") {
      element.scrollTo({ top: element.scrollHeight, behavior: "smooth" });
    } else {
      element.scrollTop = element.scrollHeight;
    }
    lastScrollTop.current = element.scrollHeight;
    setShowBottom(false);
  };

  return (
    <div
      className="lunac-chat-stream"
      data-session-id={sessionId}
      data-visible="true"
      ref={(node) => {
        scrollRef.current = node;
        streamRef.current = node;
      }}
      onScroll={onScroll}
      data-selection-capable={selectionEnabled ? "true" : "false"}
    >
      <div
        key={`${sessionId}:${epoch}`}
        className="lunac-chat-stream__inner"
        style={{ maxWidth: `${CHAT_READING_WIDTH}px` }}
      >
        {turns.map((turn, index) => (
          <MemoizedTurn
            // Key by turn id only: a revision bump (or the running → terminal
            // transition) is a prop refresh, not a new turn. Remounting would
            // throw away the timeline's user-opened state and force-fold it.
            key={turn.id}
            turn={turn}
            sessionId={sessionId}
            turnNumber={index + 1}
            onOpenFile={onOpenFile}
            onOpenUrl={onOpenUrl}
            onOpenDiff={onOpenDiff}
            onOpenCard={navigateCard}
            onOpenAttachmentFile={onOpenAttachmentFile}
            onCopy={onCopy}
            onFork={onFork}
            onRewindTurn={rewindTurn}
            onForkTurn={forkTurn}
            onRetryError={onRetryError}
            onOpenReview={onOpenReview}
          />
        ))}
        {/* Interrupted-turn resume entry point: docked under the last turn so it
            reads as part of the conversation that was cut off, not a toast. */}
        {resumableRun && (onResumeRun || onDismissResumableRun) ? (
          <InterruptedRunBar
            run={resumableRun}
            resuming={resumingRun}
            onResume={() => onResumeRun?.(resumableRun)}
            onDismiss={() => onDismissResumableRun?.(resumableRun)}
          />
        ) : null}
      </div>
      {selection && (onQuoteSelection || onSideChatSelection) ? (
        <SelectionCapsule
          excerpt={selection.excerpt}
          rect={selection.rect}
          onQuote={
            onQuoteSelection
              ? () => {
                  onQuoteSelection(selection);
                  setSelection(null);
                }
              : undefined
          }
          onSideChat={
            onSideChatSelection
              ? () => {
                  onSideChatSelection(selection);
                  setSelection(null);
                }
              : undefined
          }
          onDismiss={() => setSelection(null)}
        />
      ) : null}
      {showBottom ? (
        <div className="lunac-chat-stream__bottom">
          <button
            type="button"
            className="lunac-chat-stream__bottom-button"
            aria-label="Scroll to Bottom"
            onClick={scrollToBottom}
          >
            Scroll to Bottom
          </button>
        </div>
      ) : null}
    </div>
  );
}
