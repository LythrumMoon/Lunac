/**
 * 1400px centered chat stream (EM-08).
 *
 * - completed turns are memoized by `turnId:revision`;
 * - the live tail is throttled to 60ms (~16fps) instead of a 60fps repaint;
 * - the stream only auto-loads earlier turns when the user scrolls upward to 0;
 * - hiding the stream or switching sessions unmounts the memoized list.
 */

import {
  memo,
  useCallback,
  useEffect,
  useRef,
  useState,
  type ReactNode,
  type UIEvent,
} from "react";

import { ChatMarkdown } from "./ChatMarkdown";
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
} from "../../stores/chatStore";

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
  /** Classified failure shown as a friendly, expandable card. */
  error?: ClassifiedChatError;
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

export interface ChatStreamProps {
  sessionId: string;
  visible?: boolean;
  turns: ChatTurn[];
  hasEarlier?: boolean;
  loadingEarlier?: boolean;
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
  onRetryError?: () => void;
  /** Text selected inside a turn, offered as a floating quote capsule. */
  onQuoteSelection?: (selection: ChatSelection) => void;
  /** Sends the same selection to the side chat inside the preview workspace. */
  onSideChatSelection?: (selection: ChatSelection) => void;
}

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

/**
 * `已更改 N 个文件` summary row with a chevron: expanding reveals one compact
 * `[图标 文件名 +N -M]` line per file, and clicking a line opens Preview.
 */
export function TurnChangedFiles({ files, onOpenFile }: TurnChangedFilesProps) {
  const [open, setOpen] = useState(false);
  if (files.length === 0) {
    return null;
  }
  return (
    <section
      className="lunac-chat-files"
      data-testid="turn-changed-files"
      data-open={open ? "true" : "false"}
      aria-label="更改的文件"
    >
      <button
        type="button"
        className="lunac-chat-files__head"
        aria-expanded={open}
        aria-label={`已更改 ${files.length} 个文件`}
        onClick={() => setOpen((value) => !value)}
      >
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
          <path d="M9 6l6 6l-6 6" />
        </svg>
        <span className="lunac-chat-files__title">{`已更改 ${files.length} 个文件`}</span>
      </button>
      {open ? (
        <ul className="lunac-chat-files__list" data-testid="turn-changed-files-list">
          {files.map((file, index) => {
            const name = attachmentFileName(file.path) || file.path;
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
                  {file.additions > 0 ? (
                    <span className="lunac-chat-files__add">{`+${file.additions}`}</span>
                  ) : null}
                  {file.deletions > 0 ? (
                    <span className="lunac-chat-files__del">{`-${file.deletions}`}</span>
                  ) : null}
                </button>
              </li>
            );
          })}
        </ul>
      ) : null}
    </section>
  );
}

interface TurnViewProps {
  turn: ChatTurn;
  sessionId: string;
  onOpenFile?: (path: string) => void;
  onOpenUrl?: (url: string) => void;
  onOpenDiff?: (path: string, line?: number) => void;
  onOpenCard?: (target: CardTarget) => void;
  onOpenAttachmentFile?: (path: string) => void;
  onCopy?: (turn: ChatTurn) => void;
  onFork?: (turn: ChatTurn) => void;
  onRetryError?: () => void;
}

export interface InStreamThinkingProps {
  thinking?: string;
  completed: boolean;
}

/**
 * Live reasoning block rendered INSIDE the active turn, under the user bubble
 * and above the actions: a `思考中...` line that stays one row until the user
 * expands it. Once the turn completes it retitles to `思考过程`.
 */
export function InStreamThinking({ thinking, completed }: InStreamThinkingProps) {
  const [open, setOpen] = useState(false);
  const text = thinking?.trim() ?? "";
  if (completed && !text) {
    return null;
  }
  const title = completed ? "思考过程" : "思考中...";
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

/** One command / tool block, reusing the compact action row styling. */
export const TimelineActionRow = memo(function TimelineActionRow({
  step,
  onOpenDiff,
  onOpenCard,
}: {
  step: TimelineActionStep;
  onOpenDiff?: (path: string, line?: number) => void;
  onOpenCard?: (target: CardTarget) => void;
}) {
  return (
    <div
      className="lunac-chat-timeline__action"
      data-testid="timeline-action"
      data-seq={step.seq}
    >
      <ActionStream
        actions={[step.action]}
        onOpenDiff={onOpenDiff}
        onOpenCard={onOpenCard}
      />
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
  onOpenFile?: (path: string) => void;
  onOpenDiff?: (path: string, line?: number) => void;
  onOpenCard?: (target: CardTarget) => void;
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

/**
 * Wave 5.2 interleaved transcript: every atomic step is rendered strictly in
 * `seq` order, so a reasoning burst, the commentary that follows it, the tool
 * call it triggered and the files that call changed stay adjacent.
 */
export function ChatTimeline({
  steps,
  running = false,
  onOpenFile,
  onOpenDiff,
  onOpenCard,
}: ChatTimelineProps) {
  const ordered = sortTimelineSteps(steps);
  if (ordered.length === 0) {
    return null;
  }
  return (
    <div className="lunac-chat-timeline" data-testid="chat-timeline">
      {ordered.map((step, index) => (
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
      ))}
    </div>
  );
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
          <span>引用</span>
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
            lunac?: { readFilePreview?: (path: string) => Promise<string | null> | string | null };
          }
        ).lunac?.readFilePreview;
  if (typeof bridge !== "function") {
    return null;
  }
  try {
    const result = await bridge(target);
    return typeof result === "string" && result.trim() ? result : null;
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
  onOpenFile,
  onOpenUrl,
  onOpenDiff,
  onOpenCard,
  onOpenAttachmentFile,
  onCopy,
  onFork,
  onRetryError,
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
      {attachments.length > 0 ? (
        <TurnAttachments
          attachments={attachments}
          onOpenImage={(attachment) => setLightbox(attachment)}
          onOpenFile={(path) => onOpenAttachmentFile?.(path)}
        />
      ) : null}
      {cleaned.text ? <div className="lunac-chat-turn__user">{cleaned.text}</div> : null}
      {lightbox ? (
        <ChatImageLightbox attachment={lightbox} onClose={() => setLightbox(null)} />
      ) : null}
      {hasTimeline ? null : (
        <InStreamThinking thinking={turn.thinking} completed={Boolean(turn.completed)} />
      )}
      {hasTimeline ? (
        <ChatTimeline
          steps={timelineSteps}
          running={!turn.completed}
          onOpenFile={openFileCard}
          onOpenDiff={openDiffCard}
          onOpenCard={onOpenCard}
        />
      ) : null}
      {turn.error ? <ChatErrorCard error={turn.error} onRetry={onRetryError} /> : null}
      {turn.processCount && turn.processCount > 0 ? (
        <TurnProcessCollapse count={turn.processCount}>{turn.process}</TurnProcessCollapse>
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
        <TurnChangedFiles files={turn.files} onOpenFile={openFileCard} />
      ) : null}
      {turn.completed ? (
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
    previous.turn.id === next.turn.id &&
    previous.turn.revision === next.turn.revision &&
    previous.sessionId === next.sessionId &&
    previous.onOpenDiff === next.onOpenDiff &&
    previous.onOpenCard === next.onOpenCard &&
    previous.onOpenAttachmentFile === next.onOpenAttachmentFile &&
    previous.onRetryError === next.onRetryError &&
    previous.turn.user === next.turn.user &&
    previous.turn.attachments === next.turn.attachments &&
    previous.turn.answer === next.turn.answer &&
    previous.turn.timelineSteps === next.turn.timelineSteps &&
    previous.turn.todos === next.turn.todos &&
    previous.turn.files === next.turn.files &&
    previous.turn.completed === next.turn.completed,
);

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
  onRetryError,
  onQuoteSelection,
  onSideChatSelection,
}: ChatStreamProps) {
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
        {turns.map((turn) =>
          turn.completed ? (
            <MemoizedTurn
              key={`${turn.id}:${turn.revision}`}
              turn={turn}
              sessionId={sessionId}
              onOpenFile={onOpenFile}
              onOpenUrl={onOpenUrl}
              onOpenDiff={onOpenDiff}
              onOpenCard={navigateCard}
              onOpenAttachmentFile={onOpenAttachmentFile}
              onCopy={onCopy}
              onFork={onFork}
              onRetryError={onRetryError}
            />
          ) : (
            <TurnView
              key={`${turn.id}:${turn.revision}`}
              turn={turn}
              sessionId={sessionId}
              onOpenFile={onOpenFile}
              onOpenUrl={onOpenUrl}
              onOpenDiff={onOpenDiff}
              onOpenCard={navigateCard}
              onOpenAttachmentFile={onOpenAttachmentFile}
              onCopy={onCopy}
              onFork={onFork}
              onRetryError={onRetryError}
            />
          ),
        )}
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
