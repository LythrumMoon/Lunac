/**
 * Pure agent-event / history helpers lifted out of `WindowRouter.tsx`
 * (Slice M2, lossless structural split). `WindowRouter.tsx` re-exports every
 * symbol that used to be exported from there, so importers are unaffected.
 */

import {
  fileChangesFromTool,
  sortTimelineSteps,
  type AgentFileChange,
  type ChatSessionMeta,
  type TimelineStep,
} from "../../stores/chatStore";
import {
  isImageAttachment,
  normalizeLocalPath,
  type InputAttachment,
} from "../chat/ChatInputCard";
import {
  LEGACY_ATTACHMENT_HEADER,
  type ChatAction,
  type ChatTurn,
  type ChatTurnAttachment,
  type TurnTerminalReason,
} from "../chat/ChatStream";
import type { ChangedFile } from "../chat/TurnChangedFilesDrawer";
import { turnUsageFromHistory } from "../chat/usageTelemetry";
import type { PreviewAutoSurface } from "../preview/PreviewPanel";

/** 模块 5：内核切换提醒的总时长（胶囊 1.5s 脉冲 + 顶部 2.5s 轻提示）。 */
export const CORE_SWITCH_NOTICE_MS = 2500;

/** Local-only turn that echoes the outcome of a slash command. */
export function localNoteTurn(note: string): ChatTurn {
  return {
    id: `turn-${Date.now()}-note`,
    revision: 0,
    answer: note,
    completed: true,
  };
}

/** Frame types that always end the current turn. */
const TERMINAL_AGENT_EVENT_TYPES = new Set([
  "result",
  "turn_end",
  "turn_complete",
  "done",
  "error",
  "agent_stopped",
  "paused",
  "agent_paused",
  "process_exit",
  "agent_exit",
  "exited",
  "disconnect",
  "disconnected",
]);

/** `subtype` values that always end the current turn. */
const TERMINAL_AGENT_EVENT_SUBTYPES = new Set(["success", "error", "interrupted"]);

/**
 * Why one terminal frame ended the turn. The timeline folds identically for
 * every reason, but the summary keeps the user-visible wording honest:
 * `已暂停` / `已停止` / `已中断` / `执行出错` / `已工作`.
 */
export function terminalReasonFromAgentEvent(
  ev: Record<string, unknown>,
  hasError = false,
): TurnTerminalReason {
  const type = typeof ev.type === "string" ? ev.type : "";
  const subtype = typeof ev.subtype === "string" ? ev.subtype : "";
  if (type === "agent_stopped" || subtype === "interrupted" || subtype === "stopped") {
    return "stopped";
  }
  if (type === "paused" || type === "agent_paused" || subtype === "paused") {
    return "paused";
  }
  if (
    type === "process_exit" ||
    type === "agent_exit" ||
    type === "exited" ||
    type === "disconnect" ||
    type === "disconnected"
  ) {
    return "exited";
  }
  // Only a system-fatal failure (classified by errorClassification) may mark
  // the turn as `error`; tool errors and soft nudges stay non-fatal.
  if (hasError) {
    return "error";
  }
  return "completed";
}

/** System frames that are soft guidance and must render inside the timeline. */
const SOFT_NUDGE_SUBTYPES: ReadonlySet<string> = new Set([
  "same_error_loop",
  "tool_fail_circuit",
  "tool_fail_handback",
  "stall_guard_soft_nudge",
  "stall_guard_soft_reminder",
  "no_progress_drift",
  "no_edit_drift",
  "no_edit_converge",
  "ext_dep_probe_drift",
  "ext_dep_probe_handback",
  "stuck_detected",
  "intent_converge",
]);

/**
 * Human-readable note for a soft agent nudge/system side-note. Returns null
 * for every other frame. Callers append it as a collapsed timeline step_note,
 * never as `turn.error` and never as a ChatErrorCard.
 */
export function softNudgeNoteFromAgentEvent(event: Record<string, unknown>): string | null {
  if (event.type !== "system") {
    return null;
  }
  const subtype = typeof event.subtype === "string" ? event.subtype : "";
  if (!SOFT_NUDGE_SUBTYPES.has(subtype)) {
    return null;
  }
  for (const key of ["hint", "message", "text", "note"]) {
    const value = event[key];
    if (typeof value === "string" && value.trim()) {
      return value.trim();
    }
  }
  const rounds = typeof event.rounds === "number" ? `（第 ${event.rounds} 轮）` : "";
  switch (subtype) {
    case "same_error_loop":
    case "stall_guard_soft_nudge":
      return `连续遇到相同报错，已提示模型暂停盲目重试并检查报错上下文${rounds}`;
    case "tool_fail_circuit":
    case "tool_fail_handback":
      return `同一工具连续失败，已提示模型换方法或总结卡点${rounds}`;
    case "stall_guard_soft_reminder":
      return `连续只读多轮，已提示模型收束探索${rounds}`;
    default:
      return `已注入软提示${rounds}`;
  }
}

/** True when the value carries a `stop_reason` of `end_turn`. */
function hasEndTurnStopReason(record: Record<string, unknown> | null | undefined): boolean {
  if (!record) {
    return false;
  }
  const reason = record.stop_reason ?? record.stopReason;
  return reason === "end_turn";
}

/**
 * `true` for every frame that ends the current turn, whatever shape the
 * daemon chose to emit (`result`, `turn_end`, `error`, `assistant` with
 * `stop_reason: end_turn`, `stream_event` wrapping `message_stop`, ...).
 *
 * The session's `运行中` flag is cleared on exactly these frames; without it a
 * conversation stayed running forever whenever the daemon finished with one of
 * the alternative signals.
 */
export function isTerminalAgentEvent(ev: Record<string, unknown>): boolean {
  if (!ev || typeof ev !== "object") {
    return false;
  }
  const type = typeof ev.type === "string" ? ev.type : "";
  if (TERMINAL_AGENT_EVENT_TYPES.has(type)) {
    return true;
  }
  if (typeof ev.subtype === "string" && TERMINAL_AGENT_EVENT_SUBTYPES.has(ev.subtype)) {
    return true;
  }
  if (type === "assistant") {
    const message =
      ev.message && typeof ev.message === "object"
        ? (ev.message as Record<string, unknown>)
        : null;
    return hasEndTurnStopReason(ev) || hasEndTurnStopReason(message);
  }
  if (type === "stream_event") {
    const inner =
      ev.event && typeof ev.event === "object"
        ? (ev.event as Record<string, unknown>)
        : null;
    if (!inner || inner.type !== "message_stop") {
      return false;
    }
    // `message_stop` closes the message; the turn is over only when the stop
    // reason says the model is done (`tool_use` keeps the turn alive).
    return hasEndTurnStopReason(inner) || hasEndTurnStopReason(ev);
  }
  return false;
}

/**
 * Which preview surface a tool invocation needs, or null when it needs none.
 * `ComputerUse` / `WebBrowser` share the 计算机会话 view, `TerminalStart` the
 * terminal drawer, and a file tool (`Write` / `Edit` / `ApplyPatch`) the file
 * tree. One entry point so a tool name can never be spelled twice.
 */
export function previewSurfaceForTool(tool: unknown): PreviewAutoSurface | null {
  const name = typeof tool === "string" ? tool.trim().toLowerCase() : "";
  if (!name) {
    return null;
  }
  if (name === "computeruse" || name === "computer_use" || name === "webbrowser" || name === "web_browser") {
    return "computer-use";
  }
  if (name === "terminalstart" || name === "terminal_start" || name === "terminal") {
    return "terminal";
  }
  if (name === "write" || name === "edit" || name === "applypatch" || name === "apply_patch") {
    return "files";
  }
  return null;
}

/**
 * Every tool invocation name carried by one frame, from the same shapes
 * `fileChangesForTurn` reads (`assistant` blocks, `stream_event` stubs,
 * `tool_use` frames).
 */
export function toolNamesForTurn(ev: Record<string, unknown>): string[] {
  const blocks: Record<string, unknown>[] = [];
  const message =
    ev.message && typeof ev.message === "object"
      ? (ev.message as Record<string, unknown>)
      : null;
  if (message && Array.isArray(message.content)) {
    for (const block of message.content) {
      if (block && typeof block === "object") {
        blocks.push(block as Record<string, unknown>);
      }
    }
  }
  const inner =
    ev.event && typeof ev.event === "object" ? (ev.event as Record<string, unknown>) : null;
  const startBlock =
    inner && inner.content_block && typeof inner.content_block === "object"
      ? (inner.content_block as Record<string, unknown>)
      : null;
  if (startBlock) {
    blocks.push(startBlock);
  }
  if (ev.content_block && typeof ev.content_block === "object") {
    blocks.push(ev.content_block as Record<string, unknown>);
  }
  if (ev.type === "tool_use" && typeof ev.name === "string") {
    blocks.push(ev);
  }
  const names: string[] = [];
  for (const block of blocks) {
    if (block.type !== "tool_use" && block.type !== "server_tool_use") {
      continue;
    }
    if (typeof block.name === "string" && block.name.trim()) {
      names.push(block.name.trim());
    }
  }
  return names;
}

/**
 * `Write` / `Edit` / `ApplyPatch` invocations carried by one frame. Both the
 * `assistant` message blocks and the `stream_event` tool stubs are read, so a
 * write is recorded whichever shape the daemon emits first.
 */
export function fileChangesForTurn(ev: Record<string, unknown>): AgentFileChange[] {
  const blocks: Record<string, unknown>[] = [];
  const message =
    ev.message && typeof ev.message === "object"
      ? (ev.message as Record<string, unknown>)
      : null;
  if (message && Array.isArray(message.content)) {
    for (const block of message.content) {
      if (block && typeof block === "object") {
        blocks.push(block as Record<string, unknown>);
      }
    }
  }
  const inner =
    ev.event && typeof ev.event === "object" ? (ev.event as Record<string, unknown>) : null;
  const startBlock =
    inner && inner.content_block && typeof inner.content_block === "object"
      ? (inner.content_block as Record<string, unknown>)
      : null;
  if (startBlock) {
    blocks.push(startBlock);
  }
  if (ev.content_block && typeof ev.content_block === "object") {
    blocks.push(ev.content_block as Record<string, unknown>);
  }
  const changes: AgentFileChange[] = [];
  for (const block of blocks) {
    if (block.type !== "tool_use") {
      continue;
    }
    changes.push(...fileChangesFromTool(block.name, block.input));
  }
  return changes;
}

/** Merge new file rows into a turn's list, keeping one row per path. */
export function mergeChangedFiles(
  current: ChangedFile[] | undefined,
  incoming: readonly AgentFileChange[],
): ChangedFile[] {
  const rows: ChangedFile[] = [...(current ?? [])];
  for (const change of incoming) {
    const key = change.path.replace(/\\/g, "/").toLowerCase();
    const index = rows.findIndex(
      (row) => row.path.replace(/\\/g, "/").toLowerCase() === key,
    );
    if (index < 0) {
      rows.push({ ...change });
      continue;
    }
    const existing = rows[index];
    rows[index] = {
      ...existing,
      // A later edit of a freshly written file keeps the `A` badge.
      status: existing.status === "A" ? "A" : change.status,
      additions: Math.max(existing.additions, change.additions),
      deletions: Math.max(existing.deletions, change.deletions),
    };
  }
  return rows;
}

/** Prompt + completion tokens reported by a `result` / `usage` frame. */
export function tokenTotalsFromAgentEvent(ev: Record<string, unknown>): {
  totalTokens: number;
  outputTokens: number;
} {
  const candidates: Array<Record<string, unknown> | null> = [];
  for (const value of [ev.usage, ev.tokenUsage, (ev.message as Record<string, unknown> | undefined)?.usage]) {
    candidates.push(value && typeof value === "object" ? (value as Record<string, unknown>) : null);
  }
  let totalTokens = 0;
  let outputTokens = 0;
  for (const usage of candidates) {
    if (!usage) {
      continue;
    }
    const output = Number(usage.output_tokens ?? usage.outputTokens ?? 0) || 0;
    const input = Number(usage.input_tokens ?? usage.inputTokens ?? 0) || 0;
    const total = Number(usage.total_tokens ?? usage.totalTokens ?? 0) || 0;
    if (total > 0) {
      totalTokens = Math.max(totalTokens, total);
    } else if (output + input > 0) {
      totalTokens = Math.max(totalTokens, output + input);
    }
    outputTokens = Math.max(outputTokens, output);
  }
  return { totalTokens, outputTokens };
}

/**
 * Character counts of the prompt-side context a `system` / `init` frame
 * advertises (system prompt and tool schema). They are the only first-hand
 * evidence for two of the `上下文构成` buckets, so they are captured here and
 * converted to tokens later (see `usageTelemetry.ts`).
 */
export function contextCharsFromAgentEvent(ev: Record<string, unknown>): {
  systemPromptChars?: number;
  toolSchemaChars?: number;
} {
  const lengthOf = (value: unknown): number => {
    if (typeof value === "string") {
      return value.length;
    }
    if (Array.isArray(value)) {
      return value.reduce<number>((sum, item) => {
        if (typeof item === "string") {
          return sum + item.length;
        }
        try {
          return sum + JSON.stringify(item).length;
        } catch {
          return sum;
        }
      }, 0);
    }
    return 0;
  };
  const tools = ev.tools ?? ev.toolSchema ?? ev.tool_schema;
  const system = ev.systemPrompt ?? ev.system_prompt ?? ev.system;
  const systemPromptChars = lengthOf(system);
  let toolSchemaChars = lengthOf(tools);
  if (toolSchemaChars === 0 && Array.isArray(tools)) {
    toolSchemaChars = 0;
  }
  if (systemPromptChars === 0 && toolSchemaChars === 0) {
    return {};
  }
  return {
    systemPromptChars: systemPromptChars || undefined,
    toolSchemaChars: toolSchemaChars || undefined,
  };
}

/** Routing tier + top-level tool count advertised by a `system` / `init` frame. */
export interface ToolProfileInfo {
  toolProfile?: string;
  toolCount?: number;
}

/**
 * Reads the `system:init` routing tier (`clean_core` / `guided_core` /
 * `desktop_full`) and the size of the top-level tool array. Both are optional:
 * older agents do not send `tool_profile`, and the UI must keep rendering.
 */
export function toolProfileFromAgentEvent(
  ev: Record<string, unknown>,
): ToolProfileInfo | null {
  if (ev.type !== "system" || ev.subtype !== "init") {
    return null;
  }
  const profile =
    typeof ev.tool_profile === "string" ? ev.tool_profile.trim() : "";
  const toolCount = Array.isArray(ev.tools) ? ev.tools.length : undefined;
  if (!profile && toolCount === undefined) {
    return null;
  }
  return {
    toolProfile: profile || undefined,
    toolCount,
  };
}

/**
 * Rebuild the atomic timeline persisted on a `chat.db` turn. Unreadable rows
 * are dropped instead of aborting the whole restore; legacy turns written
 * before Wave 5.2 simply have no `timelineSteps` and fall back to the old
 * thinking / actions rendering.
 */
function timelineStepsFromHistory(value: unknown): TimelineStep[] | undefined {
  if (!Array.isArray(value)) {
    return undefined;
  }
  const steps: TimelineStep[] = [];
  for (const entry of value) {
    if (!entry || typeof entry !== "object") {
      continue;
    }
    const record = entry as Record<string, unknown>;
    const seq = Number(record.seq);
    if (!Number.isFinite(seq)) {
      continue;
    }
    if (record.kind === "thinking" && typeof record.text === "string" && record.text) {
      steps.push({
        kind: "thinking",
        seq,
        text: record.text,
        durationMs:
          typeof record.durationMs === "number" && Number.isFinite(record.durationMs)
            ? record.durationMs
            : undefined,
        collapsedDefault: true,
      });
      continue;
    }
    if (record.kind === "step_note" && typeof record.text === "string" && record.text.trim()) {
      steps.push({ kind: "step_note", seq, text: record.text });
      continue;
    }
    if (record.kind === "action" && record.action && typeof record.action === "object") {
      steps.push({ kind: "action", seq, action: record.action as ChatAction });
      continue;
    }
    if (record.kind === "file_change" && record.file && typeof record.file === "object") {
      const file = record.file as Record<string, unknown>;
      const path = typeof file.path === "string" ? file.path : "";
      if (!path) {
        continue;
      }
      steps.push({
        kind: "file_change",
        seq,
        file: {
          path,
          status: (["M", "A", "D"].includes(String(file.status))
            ? String(file.status)
            : "M") as ChangedFile["status"],
          additions: Number(file.additions ?? 0) || 0,
          deletions: Number(file.deletions ?? 0) || 0,
        },
      });
    }
  }
  return steps.length > 0 ? sortTimelineSteps(steps) : undefined;
}

/** Validated persisted terminal reason; unknown strings are ignored. */
function turnTerminalReasonFromHistory(value: unknown): TurnTerminalReason | undefined {
  return value === "completed" ||
    value === "paused" ||
    value === "stopped" ||
    value === "exited" ||
    value === "error"
    ? value
    : undefined;
}

/**
 * Maps a persisted daemon history payload back into chat turns.
 *
 * `GET /api/chat/history/:id` answers `{ ok, session }`, but `chat.db` rows come
 * in several historical shapes: `turns` (written by this renderer),
 * `messages[{role,content}]` (written by the daemon when a prompt is sent) and
 * the `steps` process snapshot. A restored session therefore has to merge all
 * three, otherwise a conversation that only ever reached `chat.db` through the
 * daemon looks empty.
 */
export function turnsFromHistoryResponse(response: unknown): ChatTurn[] {
  if (!response || typeof response !== "object") {
    return [];
  }
  const root = response as Record<string, unknown>;
  const session =
    root.session && typeof root.session === "object"
      ? (root.session as Record<string, unknown>)
      : root;
  // `turns` and `messages` are different shapes: a `messages[{role, content}]`
  // entry has neither `.user` nor `.answer`, so it can never become a turn
  // here. Only `turns` is mapped below; `messages` goes through
  // `turnsFromStoredMessages`.
  const rawTurns = Array.isArray(session.turns) ? session.turns : [];
  if (rawTurns.length === 0) {
    return turnsFromStoredMessages(session);
  }
  const turns: ChatTurn[] = [];
  for (const entry of rawTurns) {
    if (!entry || typeof entry !== "object") {
      continue;
    }
    const item = entry as Record<string, unknown>;
    const thinking = typeof item.thinking === "string" ? item.thinking : "";
    const answer = typeof item.answer === "string" ? item.answer : "";
    if (!item.user && !answer) {
      continue;
    }
    const restoredFiles: ChangedFile[] = Array.isArray(item.files)
      ? item.files
          .filter((file): file is Record<string, unknown> => Boolean(file) && typeof file === "object")
          .map((file) => ({
            path: String(file.path ?? ""),
            status: (["M", "A", "D"].includes(String(file.status))
              ? String(file.status)
              : "M") as ChangedFile["status"],
            additions: Number(file.additions ?? 0) || 0,
            deletions: Number(file.deletions ?? 0) || 0,
          }))
          .filter((file) => file.path.length > 0)
      : [];
    // Attachments, tool calls and background commands are persisted with the
    // turn; dropping them here is what made a restored session look empty.
    const restoredAttachments: ChatTurnAttachment[] = Array.isArray(item.attachments)
      ? item.attachments
          .map((attachment, index): ChatTurnAttachment | null => {
            if (typeof attachment === "string") {
              return { id: `att-restored-${index}`, path: attachment, name: attachment };
            }
            if (!attachment || typeof attachment !== "object") {
              return null;
            }
            const record = attachment as Record<string, unknown>;
            const path = typeof record.path === "string" ? record.path : "";
            const name = typeof record.name === "string" ? record.name : path;
            if (!path && !name) {
              return null;
            }
            return {
              id: typeof record.id === "string" ? record.id : `att-restored-${index}`,
              path: path || name,
              name: name || path,
              previewUrl:
                typeof record.previewUrl === "string" ? record.previewUrl : undefined,
              isImage: typeof record.isImage === "boolean" ? record.isImage : undefined,
            };
          })
          .filter((attachment): attachment is ChatTurnAttachment => attachment !== null)
      : [];
    const restoredActions = Array.isArray(item.actions)
      ? (item.actions.filter(
          (action) => Boolean(action) && typeof action === "object",
        ) as ChatAction[])
      : [];
    turns.push({
      id: typeof item.id === "string" ? item.id : `turn-restored-${turns.length}`,
      revision: 0,
      user: typeof item.user === "string" ? item.user : undefined,
      answer,
      attachments: restoredAttachments.length > 0 ? restoredAttachments : undefined,
      thinking: thinking || undefined,
      timelineSteps: timelineStepsFromHistory(item.timelineSteps),
      actions: restoredActions.length > 0 ? restoredActions : undefined,
      files: restoredFiles.length > 0 ? restoredFiles : undefined,
      todos: Array.isArray(item.todos) ? (item.todos as ChatTurn["todos"]) : undefined,
      processCount:
        typeof item.processCount === "number" && item.processCount > 0
          ? item.processCount
          : undefined,
      // The full usage breakdown travels with the turn, so a restored session
      // shows the same 输入/输出/推理/缓存/费用 rows as the live one.
      usage: turnUsageFromHistory(item.usage),
      toolOutputChars:
        typeof item.toolOutputChars === "number" && item.toolOutputChars > 0
          ? Math.trunc(item.toolOutputChars)
          : undefined,
      completed: true,
      terminalReason: turnTerminalReasonFromHistory(item.terminalReason),
    });
  }
  if (turns.length === 0) {
    // Every `turns` entry was unreadable for this shape; the daemon-written
    // `messages[]` list is still a usable restore.
    return turnsFromStoredMessages(session);
  }
  return turns;
}

/** Text of one stored `messages[]` entry (`content` may be blocks or a string). */
function storedMessageText(entry: Record<string, unknown>): string {
  const content = entry.content;
  if (typeof content === "string") {
    return content;
  }
  if (Array.isArray(content)) {
    return content
      .map((block) => {
        if (typeof block === "string") {
          return block;
        }
        if (block && typeof block === "object") {
          const record = block as Record<string, unknown>;
          return typeof record.text === "string" ? record.text : "";
        }
        return "";
      })
      .filter(Boolean)
      .join("\n");
  }
  return "";
}

/**
 * Last-resort restore for a session whose `chat.db` row only carries the
 * daemon-written `messages[{role, content}]` list and a `steps` snapshot: pair
 * every user message with the following assistant message.
 */
function turnsFromStoredMessages(session: Record<string, unknown>): ChatTurn[] {
  const raw = Array.isArray(session.messages) ? session.messages : [];
  const turns: ChatTurn[] = [];
  let pendingUser = "";
  for (const entry of raw) {
    if (!entry || typeof entry !== "object") {
      continue;
    }
    const message = entry as Record<string, unknown>;
    const text = storedMessageText(message).trim();
    if (!text) {
      continue;
    }
    const role = typeof message.role === "string" ? message.role : "user";
    if (role === "user") {
      if (pendingUser) {
        turns.push({
          id: `turn-restored-${turns.length}`,
          revision: 0,
          user: pendingUser,
          answer: "",
          completed: true,
        });
      }
      pendingUser = text;
      continue;
    }
    if (role === "assistant") {
      turns.push({
        id: `turn-restored-${turns.length}`,
        revision: 0,
        user: pendingUser || undefined,
        answer: text,
        completed: true,
      });
      pendingUser = "";
    }
  }
  if (pendingUser) {
    turns.push({
      id: `turn-restored-${turns.length}`,
      revision: 0,
      user: pendingUser,
      answer: "",
      completed: true,
    });
  }
  return turns;
}

/** One persisted `steps[]` entry (thinking text / tool card / compaction card). */
function stepFromStored(step: unknown): Record<string, unknown> | null {
  if (!step || typeof step !== "object") {
    return null;
  }
  const record = step as Record<string, unknown>;
  const out: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(record)) {
    if (value !== undefined && value !== null) {
      out[key] = value;
    }
  }
  return Object.keys(out).length > 0 ? out : null;
}

/**
 * Body for `POST /api/chat/history` — the exact shape `chat_history::upsert`
 * expects: a flat session object with `id` (required), `title`, `createdAt` /
 * `updatedAt`, `messages`, `steps`, `workspace`, `status` and `modifiedFiles`.
 *
 * `turns` (question / answer / thinking / tool calls / files / attachments) is
 * written alongside `messages` so restoring a session is lossless, while the
 * daemon (and the history list) keep reading the canonical fields.
 */
export function historySessionBody(
  meta: ChatSessionMeta,
  turns: readonly ChatTurn[],
  now = Date.now(),
): Record<string, unknown> {
  const messages: Array<{ role: string; content: string }> = [];
  const storedTurns: Record<string, unknown>[] = [];
  const steps: Record<string, unknown>[] = [];
  for (const turn of turns) {
    const question = (turn.user ?? "").trim();
    const answer = turn.answer ?? "";
    const thinking = (turn.thinking ?? "").trim();
    if (!question && !answer.trim() && !thinking) {
      continue;
    }
    if (question) {
      messages.push({ role: "user", content: question });
    }
    if (answer.trim()) {
      messages.push({ role: "assistant", content: answer });
    }
    if (thinking) {
      steps.push({ kind: "thinking", text: thinking });
    }
    for (const action of turn.actions ?? []) {
      steps.push(stepFromStored(action) ?? {});
    }
    storedTurns.push({
      id: turn.id,
      user: question || undefined,
      answer,
      thinking: thinking || undefined,
      timelineSteps:
        turn.timelineSteps && turn.timelineSteps.length > 0
          ? turn.timelineSteps
          : undefined,
      actions: turn.actions && turn.actions.length > 0 ? turn.actions : undefined,
      files: turn.files && turn.files.length > 0 ? turn.files : undefined,
      attachments:
        turn.attachments && turn.attachments.length > 0
          ? turn.attachments
              .filter((attachment) => attachment.path || attachment.name)
              .map((attachment) => ({
                id: attachment.id,
                path: attachment.path,
                name: attachment.name,
                isImage: attachment.isImage,
                previewUrl: storedAttachmentPreview(attachment),
              }))
          : undefined,
      todos: turn.todos && turn.todos.length > 0 ? turn.todos : undefined,
      processCount: turn.processCount,
      usage: turn.usage,
      toolOutputChars: turn.toolOutputChars,
      terminalReason: turn.terminalReason,
      completed: true,
    });
  }
  return {
    ...meta,
    id: meta.id,
    title: meta.title || "新对话",
    createdAt: meta.createdAt || now,
    updatedAt: now,
    workspace: meta.workspace ?? "",
    status: meta.status,
    modifiedFiles: meta.modifiedFiles ?? [],
    messages,
    turns: storedTurns,
    steps,
    messageCount: messages.length,
  };
}

/**
 * Composer attachments travel with the outgoing turn as a plain attachment
 * block, so dropped / pasted files reach the agent without a separate upload API.
 *
 * The EXACT normalized absolute path is always sent (`D:\Pictures\IMG_0044.JPG`),
 * never a bare filename: the model can then read the file in one step instead
 * of searching the whole disk for it.
 */
export function withAttachmentContext(
  text: string,
  attachments: readonly InputAttachment[],
): string {
  if (attachments.length === 0) {
    return text;
  }
  const lines = attachments.map((attachment) => {
    const path = normalizeLocalPath(attachment.path || "");
    const name = (attachment.name ?? "").trim() || path;
    return path && path !== name ? `- ${name} (${path})` : `- ${path || name}`;
  });
  return `${LEGACY_ATTACHMENT_HEADER}\n${lines.join("\n")}\n\n${text}`;
}

/** Longest inline `data:` preview kept in `chat.db` for one attachment. */
export const STORED_ATTACHMENT_PREVIEW_MAX = 512 * 1024;

/**
 * How often a streaming answer is flushed to `chat.db` mid-turn.
 *
 * Only a safety net: the terminal frame still writes the finished transcript.
 */
export const MID_TURN_SAVE_MS = 2500;

/**
 * Preview source worth persisting alongside a stored attachment.
 *
 * A screenshot pasted from the clipboard never touches the disk, so its data
 * URL is the ONLY way to draw the thumbnail again; dropping it is why a
 * restored session showed the file name but no image. Dropped files keep
 * nothing here -- the bridge re-reads the original bytes on demand -- and a
 * `blob:` URL must not be stored because it dies with the window that made it.
 */
export function storedAttachmentPreview(
  attachment: ChatTurnAttachment,
): string | undefined {
  const url = (attachment.previewUrl ?? "").trim();
  if (!url.startsWith("data:image/")) {
    return undefined;
  }
  return url.length <= STORED_ATTACHMENT_PREVIEW_MAX ? url : undefined;
}

/** Turn attachments built from the composer chips, absolute paths preserved. */
export function turnAttachmentsFromInput(
  attachments: readonly InputAttachment[],
): ChatTurnAttachment[] {
  return attachments.map((attachment, index) => {
    const path = normalizeLocalPath(attachment.path || "");
    const name = (attachment.name ?? "").trim() || attachment.path.split(/[\\/]/).pop() || path;
    return {
      id: attachment.id ?? `att-${index}-${path || name}`,
      path: path || attachment.path,
      name,
      previewUrl: attachment.src,
      isImage: isImageAttachment(attachment as InputAttachment),
    };
  });
}
