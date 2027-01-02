/**
 * Agent stream-json parsing: chat action shapes, tool_use / tool_result
 * folding, approval requests and action merging.
 *
 * Extracted verbatim from ChatStream.tsx (Slice M3) as a pure structural
 * split; the moved symbols keep their original names and bodies, except that
 * RUN_TOOLS / EDIT_TOOLS gained an export so the stream shares one copy.
 */

import { classifyChatError, isFatalChatError } from "../errorClassification";
import type { ApprovalRequest, QuestionApproval, ToolApproval } from "../ApprovalDock";
import { answeredPreview, answeredQuestions } from "./AnsweredQuestionCard";
import { todosFromToolInput, type TodoItem } from "./TodoWidgets";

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
export const RUN_TOOLS: ReadonlySet<string> = new Set([
  "cmd",
  "powershell",
  "bash",
  "shell",
  "sandboxexec",
  "terminal",
]);

/** Write / edit tools keep a jump-to-diff affordance. */
export const EDIT_TOOLS: ReadonlySet<string> = new Set([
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
 * Session-safe extractor for `TodoWrite` payloads inside an agent stream frame.
 * Callers bind the returned list to the owning `sessionId`'s active turn rather
 * than a window-global singleton, preventing cross-session todo bleed.
 */
export function todosFromAgentEvent(event: Record<string, unknown>): TodoItem[] | null {
  const blocks: Record<string, unknown>[] = [];
  if (event.type === "tool_use") {
    blocks.push(event);
  }
  const msg = event.message;
  if (msg && typeof msg === "object") {
    const content = (msg as Record<string, unknown>).content;
    if (Array.isArray(content)) {
      for (const b of content) {
        if (b && typeof b === "object" && (b as Record<string, unknown>).type === "tool_use") {
          blocks.push(b as Record<string, unknown>);
        }
      }
    }
  }
  let latest: TodoItem[] | null = null;
  for (const b of blocks) {
    if (b.name !== "TodoWrite") {
      continue;
    }
    const input = b.input && typeof b.input === "object" ? (b.input as Record<string, unknown>) : null;
    if (!input) {
      continue;
    }
    const parsed = todosFromToolInput(input);
    if (parsed.length > 0) {
      latest = parsed;
    }
  }
  return latest;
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
    outsideWorkspace:
      request.outside_workspace === true ||
      request.outsideWorkspace === true,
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
  /**
   * `assistant` 整包帧里位于最后一个 `tool_use` 之前的文本：只是工具调用前的
   * 过程旁白，不进回答气泡，由调用方降级为 `step_note`。
   */
  commentary?: string;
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

export interface AssistantTextParts {
  /** Text blocks before the last `tool_use`: process commentary, not the reply. */
  commentary: string;
  /** Text blocks after the last `tool_use` (all text when no tool is called). */
  answer: string;
}

/**
 * Split an `assistant` frame's text blocks by block order. Text that precedes
 * the last `tool_use` only narrates the next tool call; text that follows it
 * (or any text in a frame without a tool call) is the reply itself and must
 * stay in the answer bubble instead of being folded into the collapsed process.
 */
export function assistantTextParts(content: unknown): AssistantTextParts {
  if (!Array.isArray(content)) {
    return { commentary: "", answer: "" };
  }
  let lastToolIndex = -1;
  content.forEach((block, index) => {
    if (
      block &&
      typeof block === "object" &&
      (block as Record<string, unknown>).type === "tool_use"
    ) {
      lastToolIndex = index;
    }
  });
  let commentary = "";
  let answer = "";
  content.forEach((block, index) => {
    if (!block || typeof block !== "object") {
      return;
    }
    const record = block as Record<string, unknown>;
    if (record.type !== "text" || typeof record.text !== "string") {
      return;
    }
    if (lastToolIndex >= 0 && index < lastToolIndex) {
      commentary += record.text;
    } else {
      answer += record.text;
    }
  });
  return { commentary, answer };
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
    const { commentary, answer } = assistantTextParts(content);
    let thinking = "";
    for (const block of content) {
      if (!block || typeof block !== "object") {
        continue;
      }
      const record = block as Record<string, unknown>;
      if (record.type === "thinking" && typeof record.thinking === "string") {
        thinking += record.thinking;
      }
    }
    const actions = actionsFromAgentEvent({ message: { content } });
    if (!answer && !commentary && !thinking && actions.length === 0) {
      return null;
    }
    return {
      kind: "answer",
      text: answer || undefined,
      commentary: commentary || undefined,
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
    // Only system-fatal failures (network/model/process/unknown) may flag the
    // turn as failed. Tool/compile recoverable errors stay inside the timeline.
    const rawFailure =
      (typeof event.result === "string" && event.result.trim()) ||
      (typeof event.error === "string" && event.error.trim()) ||
      "请求未完成";
    const fatalFailed = failed && isFatalChatError(classifyChatError(rawFailure));
    return { kind: "result", result, completed: true, done: true, failed: fatalFailed };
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
