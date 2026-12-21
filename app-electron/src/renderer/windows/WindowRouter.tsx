/**
 * Renderer-side window router: mounts each surface and wires it to the live
 * `lunac-daemon` HTTP/WS client (VP-01). Keeps the benchmark stream hook intact.
 */

import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";

import { DaemonClient, agentWsUrl } from "../api/daemonClient";
import type {
  RewindSessionResult,
  SubagentWorktreeItem,
  WorktreeMetricsSnapshot,
} from "../api/daemonClient";
import type { AgentSendRequest, DaemonHandshake } from "../api/types";
import {
  buildUniversalSearchItems,
  type ChangeReviewFile,
  type ChangeReviewLine,
  type UniversalSearchItem,
} from "../components/UniversalSearch";
import {
  AdvisoryStore,
  notifySelfHotUpdate,
  runSelfHotUpdateFromAdvisory,
} from "../stores/advisoryStore";
import {
  appendTimelineFileChange,
  appendTimelineThinking,
  demoteFinalAnswerToStepNote,
  fileChangesFromTool,
  sortTimelineSteps,
  upsertTimelineAction,
} from "../stores/chatStore";
import type {
  AgentFileChange,
  ChatSessionMeta,
  TimelineStep,
} from "../stores/chatStore";
import {
  advisoryFromAgentEvent,
  type AdvisoryInput,
} from "./chat/agentAdvisories";
import { ChatWindow } from "./chat/ChatWindow";
import { AiSettingsHost } from "./settings/AiSettingsHost";
import { SelfUpdateRow } from "./settings/SelfUpdateRow";
import type { AiSettingsTab } from "./settings/AiSettingsWindow";
import type { ChangedFile } from "./chat/TurnChangedFilesDrawer";
import type { ApprovalRequest } from "./chat/ApprovalDock";
import {
  agentEventPatch,
  appendStreamedText,
  approvalRequestFromControl,
  eventHasToolUse,
  LEGACY_ATTACHMENT_HEADER,
  legacyTextDelta,
  mergeChatActions,
  setChatTodoSink,
  TurnHistoryActionsContext,
  type CardTarget,
  type ChatAction,
  type ChatActionStatus,
  type ChatSelection,
  type ChatTurn,
  type ChatTurnAttachment,
  type ResumableRunInfo,
  type TodoItem,
  type TurnTerminalReason,
} from "./chat/ChatStream";
import { TurnRewindModal } from "./chat/TurnRewindModal";
import {
  buildHelpTurn,
  resolveLocalSlashCommand,
  slashOutcomeNote,
} from "./chat/slashCommands";

/** 模块 5：内核切换提醒的总时长（胶囊 1.5s 脉冲 + 顶部 2.5s 轻提示）。 */
export const CORE_SWITCH_NOTICE_MS = 2500;

/** Local-only turn that echoes the outcome of a slash command. */
function localNoteTurn(note: string): ChatTurn {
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
  if (type === "error" || hasError) {
    return "error";
  }
  if (subtype && subtype !== "success" && subtype !== "paused" && subtype !== "interrupted") {
    return "error";
  }
  return "completed";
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
import {
  attachmentsFromPaths,
  coreModeFromToolProfile,
  coreSwitchNotice as coreSwitchNoticeText,
  parseThinkingEffort,
  thinkingEffortForModel,
  type CoreMode,
  type CoreModeEffective,
  type InputAttachment,
  type RunMode,
  type ThinkingEffort,
  type TokenUsage,
  contextUsagePercent,
  isImageAttachment,
  normalizeLocalPath,
  promptTextWithInlineReferences,
  toolProfileForCoreMode,
} from "./chat/ChatInputCard";
import { IDLE_TOKEN_USAGE, tokenUsageFromEvent } from "./chat/tokenUsage";
import {
  canonicalUsageEvent,
  mergeTurnUsage,
  providerLabelFor,
  sessionTelemetry,
  turnUsageFromHistory,
  usageBreakdownFromAgentEvent,
} from "./chat/usageTelemetry";
import { classifyChatError } from "./chat/errorClassification";
import {
  FilePickerModal,
  type FilePickerListing,
} from "./chat/FilePickerModal";
import { SideChatController } from "./chat/SideChatDrawer";
import {
  buildSessionTree,
  normalizeModelTitle,
  shouldSummarizeTitle,
} from "./chat/sessionSummary";
import {
  LauncherWindow,
  hideLauncherWindow,
  type LauncherDetailScope,
} from "./launcher/LauncherWindow";
import {
  buildEmptyQueryResults,
  type LauncherResult,
} from "./launcher/ResultList";
import type { CustomLaunchEntry } from "./launcher/customLaunches";
import type { ComputerUseDataSource, ComputerUseSession } from "./preview/ComputerUsePanel";
import type {
  PreviewAutoSurface,
  PreviewSideChatBinding,
  PreviewSideChatRequest,
} from "./preview/PreviewPanel";
import { worktreeConflictPrompt } from "./preview/WorktreePanel";
import type { ContextTabData } from "./preview/ContextTab";
import type { ReviewFileEntry, ReviewTurnGroup } from "./preview/ReviewTab";
import type { WorkspaceProject } from "./preview/WorkspaceTree";
import { normalizeModelsSnapshot, type ModelProfile } from "./settings/modelPresets";
import type { PersonaEntry } from "./settings/PersonasPane";
import { pluginIdOf, routeWindow } from "./windowRoutes";

/*
 * Code splitting (module 1): the entry chunk keeps only the launcher / chat
 * shells. Every heavy plugin window, settings surface and preview pane below is
 * a `lazy()` component, so each one ships as its own chunk and is requested the
 * first time the router (or the chat window) actually mounts it. Business code
 * is NOT split further than this: one chunk per window surface.
 */
const PetConsole = lazy(() =>
  import("./pet/PetConsole").then((m) => ({ default: m.PetConsole })),
);
const MarketWindow = lazy(() =>
  import("./plugins/MarketWindow").then((m) => ({ default: m.MarketWindow })),
);
const MusicWindow = lazy(() =>
  import("./plugins/MusicWindow").then((m) => ({ default: m.MusicWindow })),
);
const MusicQueueWindow = lazy(() =>
  import("./plugins/MusicQueueWindow").then((m) => ({ default: m.MusicQueueWindow })),
);
const PluginConsoleWindow = lazy(() =>
  import("./plugins/PluginConsoleWindow").then((m) => ({ default: m.PluginConsoleWindow })),
);
const ProxyWindow = lazy(() =>
  import("./plugins/ProxyWindow").then((m) => ({ default: m.ProxyWindow })),
);
const ToolboxWindow = lazy(() =>
  import("./plugins/ToolboxWindow").then((m) => ({ default: m.ToolboxWindow })),
);
const TuningWindow = lazy(() =>
  import("./plugins/TuningWindow").then((m) => ({ default: m.TuningWindow })),
);
const PreviewPanel = lazy(() =>
  import("./preview/PreviewPanel").then((m) => ({ default: m.PreviewPanel })),
);
const TerminalView = lazy(() =>
  import("./preview/TerminalView").then((m) => ({ default: m.TerminalView })),
);
const SettingsWindow = lazy(() =>
  import("./settings/SettingsWindow").then((m) => ({ default: m.SettingsWindow })),
);
const ThemeEditorWindow = lazy(() =>
  import("./settings/ThemeEditorWindow").then((m) => ({ default: m.ThemeEditorWindow })),
);

/*
 * Warm-up: the chat shell toggles its preview panel and terminal host on a
 * click. Pulling those two chunks in parallel with the chat shell keeps the
 * first click instant; separate windows (music / market / tuning ...) stay
 * strictly on demand. Failures are irrelevant: the route loads on demand.
 */
void import("./preview/PreviewPanel").catch(() => undefined);
void import("./preview/TerminalView").catch(() => undefined);

/** Live session patch pushed from the socket into the history sidebar. */
interface SessionSyncPatch {
  title?: string;
  status?: ChatSessionMeta["status"];
  workspace?: string;
  activity?: ChatSessionMeta["activity"];
  modifiedFiles?: string[];
  messageCount?: number;
}

type SessionSync = (
  sessionId: string,
  patch: SessionSyncPatch,
  reason: "turn" | "event",
) => void;

/** Dedicated agent slot name for a conversation; the daemon accepts any `chatN`. */
export const CHAT_SLOT_PATTERN = /^chat(\d+)$/;

/** Pseudo-session that owns the benchmark stream (it is not a chat slot). */
const BENCHMARK_SESSION_ID = "benchmark";

/**
 * Transcript warm-up after launch.
 *
 * `restoreSessionTurns` is one HTTP round-trip per conversation. Firing one per
 * history row at once flooded the daemon (and its SQLite reader) on accounts
 * with dozens of sessions, so the warm-up runs in a couple of lanes with a gap
 * between requests. Both numbers are small on purpose: the visible session is
 * still restored immediately, ahead of this queue.
 */
const RESTORE_LANES = 2;
const RESTORE_STAGGER_MS = 120;

/**
 * Lowest unused parallel chat slot. Slots already bound to a session or still
 * streaming are skipped, so `新建对话` never reuses `chat0` while it is running.
 */
export function allocateNextChatSlot(usedSlots: Iterable<string | null | undefined>): string {
  const taken = new Set<string>();
  for (const slot of usedSlots) {
    if (typeof slot === "string" && CHAT_SLOT_PATTERN.test(slot)) {
      taken.add(slot);
    }
  }
  let index = 0;
  while (taken.has(`chat${index}`)) {
    index += 1;
  }
  return `chat${index}`;
}

/**
 * Upserts the session the user is currently chatting in so the history sidebar
 * lists it from the first message instead of waiting for persisted history.
 */
function upsertSessionMeta(
  current: ChatSessionMeta[],
  patch: {
    id: string;
    workspace?: string;
    title?: string;
    status?: ChatSessionMeta["status"];
    activity?: ChatSessionMeta["activity"];
    modifiedFiles?: string[];
    messageCount?: number;
  },
  now = Date.now(),
): ChatSessionMeta[] {
  const index = current.findIndex((session) => session.id === patch.id);
  if (index < 0) {
    return [
      {
        id: patch.id,
        title: patch.title?.trim() || "新会话",
        slot: `chat${current.length}`,
        status: patch.status ?? "running",
        activity: patch.activity ?? "idle",
        createdAt: now,
        updatedAt: now,
        messageCount: patch.messageCount ?? (patch.title ? 1 : 0),
        workspace: patch.workspace ?? "",
        modifiedFiles: patch.modifiedFiles ?? [],
        interruptedPrompt: "",
        retryCount: 0,
      },
      ...current,
    ];
  }
  const existing = current[index];
  const copy = [...current];
  copy[index] = {
    ...existing,
    title: patch.title?.trim() ? patch.title.trim() : existing.title,
    status: patch.status ?? existing.status,
    activity: patch.activity ?? existing.activity,
    workspace: patch.workspace ?? existing.workspace,
    modifiedFiles: patch.modifiedFiles
      ? Array.from(new Set(patch.modifiedFiles.filter(Boolean)))
      : existing.modifiedFiles,
    messageCount: patch.messageCount ?? existing.messageCount,
    updatedAt: now,
  };
  return copy;
}

/**
 * Status a stored session may claim.
 *
 * `chat.db` keeps `status: "running"` when the app died mid-turn, and the
 * renderer's own save used to overwrite a finished row with a stale `running`.
 * A persisted `running` therefore only counts while this window really has the
 * session in `runningSessionIds`; otherwise the sidebar listed a finished
 * conversation as `运行中` until the next turn rewrote the row.
 */
export function sessionStatusFromHistory(
  rawStatus: unknown,
  liveRunning: boolean,
): ChatSessionMeta["status"] {
  if (rawStatus === "resumable") {
    return "resumable";
  }
  if (
    liveRunning &&
    (rawStatus === "running" || rawStatus === "waiting_approval")
  ) {
    return rawStatus;
  }
  return "completed";
}

/** Maps the daemon `/api/chat/history` payload onto sidebar session metadata. */
function sessionsFromHistoryList(
  raw: Array<Record<string, unknown>>,
  liveRunningIds: readonly string[] = [],
): ChatSessionMeta[] {
  return raw.map((item, idx) => ({
    id: String(item.id ?? `session-${idx}`),
    title: String(item.title ?? "未命名会话"),
    // The daemon stores the slot it actually ran on; the index is only a
    // fallback for rows written before `slot` existed.
    slot: typeof item.slot === "string" && item.slot ? item.slot : `chat${idx}`,
    status: sessionStatusFromHistory(
      item.status,
      liveRunningIds.includes(String(item.id ?? `session-${idx}`)),
    ),
    activity: "idle",
    createdAt: typeof item.createdAt === "number" ? item.createdAt : Date.now(),
    updatedAt: typeof item.updatedAt === "number" ? item.updatedAt : Date.now(),
    messageCount: typeof item.messageCount === "number" ? item.messageCount : 0,
    workspace: typeof item.workspace === "string" ? item.workspace : "",
    modifiedFiles: Array.isArray(item.modifiedFiles) ? item.modifiedFiles.map(String) : [],
    interruptedPrompt: typeof item.interruptedPrompt === "string" ? item.interruptedPrompt : "",
    retryCount: 0,
    ...resumableRunFromHistory(item),
  }));
}

/**
 * `resumableRun` straight off the daemon's history payload, or `undefined`.
 *
 * The daemon stamps it when the turn journal still holds an unfinished run for
 * the session (a restart killed the turn mid-command). Anything malformed is
 * treated as absent: the bar must never render on a healthy session.
 */
export function resumableRunFromHistory(
  item: Record<string, unknown>,
): { resumableRun?: ResumableRunInfo } {
  const raw = item.resumableRun;
  if (!raw || typeof raw !== "object") {
    return {};
  }
  const source = raw as Record<string, unknown>;
  const runId = typeof source.runId === "string" ? source.runId.trim() : "";
  const sessionId = typeof source.sessionId === "string" ? source.sessionId : "";
  const lastStep = typeof source.lastStep === "string" ? source.lastStep : "";
  const interruptedAt =
    typeof source.interruptedAt === "number" ? source.interruptedAt : undefined;
  if (!runId && !lastStep && interruptedAt === undefined) {
    return {};
  }
  return {
    resumableRun: {
      ...(runId ? { runId } : {}),
      ...(sessionId ? { sessionId } : {}),
      ...(typeof source.turn === "number" ? { turn: source.turn } : {}),
      ...(lastStep ? { lastStep } : {}),
      ...(interruptedAt !== undefined ? { interruptedAt } : {}),
      ...(typeof source.status === "string" ? { status: source.status } : {}),
    },
  };
}

const BUILTIN_PLUGINS: ReadonlyArray<LauncherResult & { windowTarget: string }> = [
  {
    id: "plugin:chat",
    kind: "plugin",
    title: "AI 助手",
    subtitle: "多会话代码智能体、预览工作区与 AI 设置",
    keywords: ["ai", "chat", "agent", "preview", "diff", "terminal", "助手", "对话", "预览", "终端", "zs"],
    score: 120,
    windowTarget: "chat",
  },
  {
    id: "plugin:pet",
    kind: "plugin",
    title: "桌面宠物",
    subtitle: "Live2D 桌宠控制台与人格同步",
    keywords: ["pet", "live2d", "桌宠", "宠物", "dp", "zhuochong", "zmcw"],
    score: 105,
    windowTarget: "pet-console",
  },
  {
    id: "plugin:music",
    kind: "plugin",
    title: "音乐",
    subtitle: "本地/在线播放器、Spotify 与音频调优 EQ",
    keywords: ["music", "spotify", "tuning", "eq", "audio", "音乐", "播放", "调优", "调频", "音频"],
    score: 100,
    windowTarget: "music",
  },
  {
    id: "plugin:proxy",
    kind: "plugin",
    title: "网络代理",
    subtitle: "代理规则、系统代理与流量日志",
    keywords: ["proxy", "vpn", "代理", "网络"],
    score: 95,
    windowTarget: "plugin:proxy",
  },
  {
    id: "plugin:toolbox",
    kind: "plugin",
    title: "效率工具箱",
    subtitle: "双轨文字识别 OCR、格式转换与随手便签",
    keywords: ["toolbox", "ocr", "convert", "memo", "note", "工具箱", "识别", "转换", "便签"],
    score: 90,
    iconKey: "plugin:ocr",
    windowTarget: "plugin:toolbox",
  },
];

function useDaemonConnection(): { handshake: DaemonHandshake | null; client: DaemonClient | null } {
  const [handshake, setHandshake] = useState<DaemonHandshake | null>(null);

  useEffect(() => {
    let active = true;
    const loader = window.lunac?.getDaemon;
    if (!loader) {
      return;
    }
    loader()
      .then((info) => {
        if (active && info && info.port > 0 && info.token) {
          setHandshake(info);
        }
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, []);

  const client = useMemo(() => {
    if (!handshake) {
      return null;
    }
    const sameOriginProxy =
      typeof window !== "undefined" &&
      window.location.protocol.startsWith("http") &&
      window.location.search.includes("daemonPort=");
    return new DaemonClient({
      handshake,
      baseUrl: sameOriginProxy ? "" : undefined,
    });
  }, [handshake]);

  return { handshake, client };
}

/** First entry per id wins; detailed search merges indexer and local results. */
export function dedupeById(results: readonly LauncherResult[]): LauncherResult[] {
  const seen = new Set<string>();
  const out: LauncherResult[] = [];
  for (const item of results) {
    if (seen.has(item.id)) {
      continue;
    }
    seen.add(item.id);
    out.push(item);
  }
  return out;
}

/**
 * Brief search (v2 parity): only built-in plugins, Start Menu `.lnk` / `.exe`
 * app hits (`kind === "app"`), and the web-search fallback row. System
 * catalog entries (`sys:*`) and general files belong to detailed search only.
 */
export function filterBriefSearchResults(
  dynamicResults: readonly LauncherResult[],
  builtinPlugins: readonly LauncherResult[],
): LauncherResult[] {
  return [
    ...builtinPlugins,
    ...dynamicResults.filter((item) => item.kind === "app" || item.kind === "web"),
  ];
}

function LauncherHost() {
  const { client } = useDaemonConnection();
  const [query, setQuery] = useState("");
  const [dynamicResults, setDynamicResults] = useState<LauncherResult[]>([]);
  const [fileResults, setFileResults] = useState<LauncherResult[]>([]);
  const [recentIds, setRecentIds] = useState<string[]>([]);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [detailedSearch, setDetailedSearch] = useState(false);
  const [detailScope, setDetailScope] = useState<LauncherDetailScope>("all");
  const [detailedRefresh, setDetailedRefresh] = useState(0);
  const [attachedFiles, setAttachedFiles] = useState<string[]>([]);
  /** 模块 5：交接预填后清空搜索栏与附件条（递增令牌，按键传给 LauncherWindow）。 */
  const [clearToken, setClearToken] = useState(0);
  const iconCache = useRef(new Map<string, string | null>());

  const clearLauncherQuery = useCallback(() => {
    setQuery("");
    setAttachedFiles([]);
    setClearToken((count) => count + 1);
  }, []);

  const loadRecency = useCallback(() => {
    if (!client) {
      return () => {};
    }
    let cancelled = false;
    client
      .coreRecency()
      .then((res) => {
        if (cancelled || !res.entries) {
          return;
        }
        const sorted = Object.entries(res.entries)
          .sort((a, b) => Number(b[1] ?? 0) - Number(a[1] ?? 0))
          .map(([id]) => id);
        setRecentIds(sorted);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [client]);

  useEffect(() => loadRecency(), [loadRecency]);

  useEffect(() => {
    if (!client) {
      return;
    }
    let cancelled = false;
    const timer = window.setTimeout(() => {
      client
        .coreSearch(query)
        .then((res) => {
          if (cancelled) {
            return;
          }
          const next: LauncherResult[] = [];
          for (const app of res.apps ?? []) {
            next.push({
              id: `app:${app.path}`,
              kind: "app",
              title: app.name,
              subtitle: app.path,
              path: app.path,
              icon: app.icon,
              score: 70,
            });
          }
          for (const item of res.system ?? []) {
            next.push({
              id: `sys:${item.id}`,
              kind: "action",
              title: item.titleZh || item.titleEn || item.id,
              subtitle: item.target || item.kind || "系统命令",
              path: item.target,
              keywords: item.keywords,
              score: 60,
            });
          }
          if (query.trim() && res.web?.url) {
            next.push({
              id: `web:${query.trim()}`,
              kind: "web",
              title: `使用 ${res.web.title ?? "默认搜索引擎"} 搜索「${query.trim()}」`,
              subtitle: res.web.url,
              path: res.web.url,
              score: 10,
            });
          }
          setDynamicResults(next);
        })
        .catch(() => {});
    }, 60);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [client, query]);

  // Bug 6: detailed search always queries the full file index. An empty query
  // returns the recent / indexed files instead of clearing the list.
  useEffect(() => {
    if (
      !client ||
      !detailedSearch ||
      detailScope === "apps" ||
      detailScope === "commands" ||
      detailScope === "web" ||
      detailScope === "settings"
    ) {
      setFileResults([]);
      return;
    }
    let cancelled = false;
    const limit = query.trim() ? 60 : 40;
    const timer = window.setTimeout(
      () => {
        client
          .getJson<{
            ok?: boolean;
            items?: Array<{
              title?: string;
              subtitle?: string;
              path?: string;
              fileKind?: string;
              modified?: number;
              mtime?: number;
            }>;
          }>(`/api/core/files?q=${encodeURIComponent(query.trim())}&limit=${limit}`)
          .then((res) => {
            if (cancelled) {
              return;
            }
            setFileResults(
              (res.items ?? [])
                .filter((item) => item.path || item.title)
                .map((item) => ({
                  id: `file:${item.path ?? item.title}`,
                  kind: "file" as const,
                  title: item.title ?? item.path ?? "",
                  subtitle: item.subtitle ?? item.path,
                  path: item.path,
                  keywords: item.fileKind ? [item.fileKind] : [],
                  modified: item.modified ?? item.mtime,
                  score: 40,
                })),
            );
          })
          .catch(() => {
            if (!cancelled) {
              setFileResults([]);
            }
          });
      },
      query.trim() ? 80 : 0,
    );
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [client, detailedSearch, detailScope, query, detailedRefresh]);

  const results = useMemo<LauncherResult[]>(() => {
    if (query.trim().length === 0) {
      return buildEmptyQueryResults(recentIds, dynamicResults, BUILTIN_PLUGINS);
    }
    let merged: LauncherResult[];
    if (detailedSearch) {
      if (detailScope === "files") {
        // Files scope shows the whole index, not just query matches.
        merged = dedupeById([
          ...dynamicResults.filter((item) => item.kind === "file"),
          ...fileResults,
        ]);
      } else if (detailScope === "apps") {
        merged = [...BUILTIN_PLUGINS, ...dynamicResults.filter((item) => item.kind === "app")];
      } else if (detailScope === "settings") {
        merged = [
          ...BUILTIN_PLUGINS.filter((item) => item.windowTarget === "settings"),
          ...dynamicResults.filter((item) => item.path?.startsWith("ms-settings:")),
        ];
      } else if (detailScope === "system") {
        merged = dynamicResults.filter(
          (item) =>
            item.id.startsWith("sys:") ||
            item.kind === "calculator" ||
            item.kind === "clipboard",
        );
      } else if (detailScope === "web") {
        merged = dynamicResults.filter((item) => item.kind === "web");
      } else if (detailScope === "commands") {
        merged = [
          ...BUILTIN_PLUGINS,
          ...dynamicResults.filter((item) => item.kind === "action" || item.kind === "web"),
        ];
      } else {
        merged = dedupeById([...BUILTIN_PLUGINS, ...dynamicResults, ...fileResults]);
      }
    } else {
      merged = filterBriefSearchResults(dynamicResults, BUILTIN_PLUGINS);
    }
    return merged;
  }, [detailScope, detailedSearch, dynamicResults, fileResults, query, recentIds]);

  const handleReadClipboard = useCallback(async () => {
    if (!client) {
      return null;
    }
    try {
      return await client.getJson<{ text?: string; files?: string[]; images?: string[] }>(
        "/api/core/clipboard",
      );
    } catch {
      return null;
    }
  }, [client]);

  /**
   * 修复 1.2：交接给 AI 插件的附件必须是真实落盘路径。剪贴板里的图片由宿主
   * 先落盘到 `cache/media/clipboard/`（`/api/core/clipboard` 的 `images`），
   * 这里只放行绝对路径；裸文件名（如 `image.png`）会让 AI 窗口读不到文件。
   */
  const realAttachmentPaths = useCallback((files: readonly string[]) => {
    const out: string[] = [];
    for (const raw of files) {
      const path = (raw ?? "").trim();
      if (!path) {
        continue;
      }
      const absolute = /^[a-zA-Z]:[\\/]/.test(path) || path.startsWith("\\\\") || path.startsWith("/");
      if (!absolute) {
        continue;
      }
      if (!out.includes(path)) {
        out.push(path);
      }
    }
    return out;
  }, []);

  /**
   * 修复 1.2：先把预填内容（含剪贴板落盘后的真实路径）交给 AI 窗口，**等 IPC
   * 落地**再开窗。原来 `handoffChatPrefill` 与 `openWindow("chat")` 并发发出，
   * 新窗口常常先挂载后收到数据，于是正文/附件整段丢失。
   */
  const handoffToChat = useCallback(
    async (payload: { text: string; files: string[] }) => {
      const files = realAttachmentPaths(payload.files);
      const text = payload.text.trim();
      if (typeof window !== "undefined" && typeof window.dispatchEvent === "function") {
        window.dispatchEvent(
          new CustomEvent("lunac:chat-prefill", { detail: { text, files } }),
        );
      }
      try {
        await window.lunac?.handoffChatPrefill?.({ text, files });
      } catch {
        // 主进程交接失败不该拦住开窗：窗口自身仍会拉取待处理预填。
      }
      return { text, files };
    },
    [realAttachmentPaths],
  );

  const handleLoadIcon = useCallback(
    async (path: string): Promise<string | null> => {
      if (iconCache.current.has(path)) {
        return iconCache.current.get(path) ?? null;
      }
      if (!client) {
        return null;
      }
      try {
        const res = await client.getJson<{ icon?: string | null }>(
          `/api/core/icon?path=${encodeURIComponent(path)}`,
        );
        const icon = res.icon ?? null;
        iconCache.current.set(path, icon);
        return icon;
      } catch {
        iconCache.current.set(path, null);
        return null;
      }
    },
    [client],
  );

  const handleActivate = useCallback(
    async (item: LauncherResult) => {
      // Bug 4 / Bug 8: smart attachment rows route into the right tool. The AI
      // row only pre-fills the composer and never auto-sends.
      if (item.id === "smart:ocr" || item.id === "smart:convert") {
        const tab = item.id === "smart:ocr" ? "ocr" : "convert";
        const files = attachedFiles.filter(Boolean);
        const text = query.trim();
        if (typeof window !== "undefined" && typeof window.dispatchEvent === "function") {
          window.dispatchEvent(
            new CustomEvent("lunac:toolbox", {
              detail: { tab, files, query: text },
            }),
          );
        }
        // 模块 5：工具箱是另一个 BrowserWindow，`CustomEvent` 跨不了窗口，必须
        // 经主进程直传（目标窗口已就绪会立即收到事件，否则由它挂载后拉取）。
        window.lunac?.handoffToolboxPrefill?.({ tab, query: text, files })?.catch?.(() => {});
        clearLauncherQuery();
        window.lunac?.openWindow("plugin:toolbox").catch(() => {});
        // Item 3: opening a plugin dismisses the launcher.
        hideLauncherWindow();
        return;
      }
      // Batch 8（Memo-1）：命中备忘录的结果卡片 → 打开随手便签继续编辑。
      if (item.id.startsWith("memo:")) {
        window.lunac?.openWindow("plugin:toolbox").catch(() => {});
        hideLauncherWindow();
        return;
      }
      if (item.id === "smart:ask-ai") {        const files = attachedFiles.filter(Boolean);
        const text = query.trim();
        clearLauncherQuery();
        // 修复 1.2：先等预填真正送达主进程，再开窗，消除 IPC 竞态。
        await handoffToChat({ text, files });
        await window.lunac?.openWindow("chat")?.catch(() => {});
        // Item 3: opening the AI plugin window dismisses the launcher.
        hideLauncherWindow();
        return;
      }
      const recencyId = item.id.startsWith("sys:")
        ? item.path?.startsWith("ms-settings:")
          ? `setting:${item.path}`
          : `action:${item.path ?? item.id.slice(4)}`
        : item.id;
      if (item.id === "fixed:web-search") {
        if (item.path && client) {
          client.coreLaunch(item.path, "web-home").catch(() => {});
          hideLauncherWindow();
        }
        return;
      }
      const builtin = BUILTIN_PLUGINS.find((entry) => entry.id === item.id);
      if (builtin) {
        if (builtin.windowTarget === "settings") {
          setSettingsOpen(true);
          return;
        }
        // 模块 5：内置「AI 助手」带文字或附件进入时，同样把内容预填到输入框
        // （只预填，绝不自动发送），并清空搜索栏。
        if (builtin.windowTarget === "chat") {
          const files = attachedFiles.filter(Boolean);
          const text = query.trim();
          if (text || files.length > 0) {
            clearLauncherQuery();
            // 修复 1.2：等预填落地后再开窗，附件路径先经真实落盘校验。
            await handoffToChat({ text, files });
          }
        }
        await window.lunac?.openWindow(builtin.windowTarget)?.catch(() => {});
        // Item 3: builtin plugin windows dismiss the launcher.
        hideLauncherWindow();
        return;
      }
      if (item.path && client) {
        client
          .coreLaunch(item.path, recencyId)
          .then(() => {
            loadRecency();
          })
          .catch(() => {})
          // Item 3: launching an app or opening a file dismisses the launcher.
          .finally(() => {
            hideLauncherWindow();
          });
      }
    },
    [client, loadRecency, attachedFiles, query, clearLauncherQuery, handoffToChat],
  );

  const handleReveal = useCallback(
    (item: LauncherResult) => {
      const target = item.path;
      if (!target || !client || /^https?:/i.test(target)) {
        return;
      }
      const slash = Math.max(target.lastIndexOf("\\"), target.lastIndexOf("/"));
      const directory = slash > 0 ? target.slice(0, slash) : target;
      client.coreLaunch(directory).catch(() => {});
    },
    [client],
  );

  const handleSendToAi = useCallback((item: LauncherResult) => {
    const payload = item.path ?? item.title;
    void navigator.clipboard?.writeText(payload).catch(() => {});
    window.lunac?.openWindow("chat").catch(() => {});
  }, []);

  /**
   * 批次 1：自定义启动项统一走宿主 `coreLaunch`（目标 + 可选参数拼成一条命令），
   * 启动成功后刷新 MRU 并收起启动器，和普通应用启动保持同一套收尾动作。
   */
  const handleLaunchCustom = useCallback(
    (command: string, entry: CustomLaunchEntry) => {
      if (!client || !command.trim()) {
        return;
      }
      client
        .coreLaunch(command, entry.id)
        .then(() => {
          loadRecency();
        })
        .catch(() => {})
        .finally(() => {
          hideLauncherWindow();
        });
    },
    [client, loadRecency],
  );

  const handleRemoveRecent = useCallback(
    (item: LauncherResult) => {
      setRecentIds((current) =>
        current.filter(
          (entry) =>
            entry !== item.id &&
            (!item.path || (entry !== `app:${item.path}` && entry !== `file:${item.path}`)),
        ),
      );
      client?.postJson("/api/core/recency/remove", { id: item.id }).catch(() => {});
    },
    [client],
  );

  return (
    <LauncherWindow
      results={results}
      recentIds={recentIds}
      query={query}
      onQueryChange={setQuery}
      onActivateResult={handleActivate}
      onReadClipboard={handleReadClipboard}
      onLoadIcon={handleLoadIcon}
      onRevealResult={handleReveal}
      onSendToAi={handleSendToAi}
      onRemoveRecent={handleRemoveRecent}
      onLaunchCustom={handleLaunchCustom}
      onDetailedSearchChange={(active, scope) => {
        setDetailedSearch(active);
        setDetailScope(scope);
      }}
      onRefreshDetailedSearch={() => setDetailedRefresh((count) => count + 1)}
      onOpenSettings={() => setSettingsOpen(true)}
      onOpenFile={(filePath) => {
        if (client && filePath) {
          client.coreLaunch(filePath).catch(() => {});
        }
      }}
      onAttachedFilesChange={setAttachedFiles}
      onClose={() => window.lunac?.closeWindow("launcher").catch(() => {})}
      settingsOpen={settingsOpen}
      onSettingsOpenChange={setSettingsOpen}
      clearToken={clearToken}
      settingsContent={<SettingsHost onClose={() => setSettingsOpen(false)} />}
    />
  );
}

function parsePersonas(raw: unknown): {
  personas: PersonaEntry[];
  activeAiId: string;
  activePetId: string;
} {
  const record =
    raw && typeof raw === "object" && !Array.isArray(raw)
      ? (raw as Record<string, unknown>)
      : {};
  const source = Array.isArray(record.personas) ? record.personas : [];
  const personas: PersonaEntry[] = [];
  for (const item of source) {
    if (!item || typeof item !== "object") {
      continue;
    }
    const entry = item as Record<string, unknown>;
    const id = typeof entry.id === "string" ? entry.id : "";
    if (!id || personas.some((persona) => persona.id === id)) {
      continue;
    }
    const scope =
      entry.scope === "pet" || entry.scope === "both" ? entry.scope : "ai";
    personas.push({
      id,
      name: typeof entry.name === "string" && entry.name ? entry.name : id,
      scope,
      prompt: typeof entry.prompt === "string" ? entry.prompt : "",
      role: typeof entry.role === "string" ? entry.role : "",
      builtin: Boolean(entry.builtin),
    });
  }
  return {
    personas,
    activeAiId: typeof record.activeAiId === "string" ? record.activeAiId : "",
    activePetId: typeof record.activePetId === "string" ? record.activePetId : "",
  };
}

/** 内核档位偏好的 localStorage 键（只是界面偏好，AI 配置仍然不落这里）。 */
export const CORE_MODE_STORAGE_KEY = "lunac.chat.coreMode";

/** 读取持久化的内核档位偏好；读不到或值不合法时回落到 `auto`。 */
export function readCoreModePref(): CoreMode {
  try {
    const raw =
      typeof localStorage === "undefined"
        ? null
        : localStorage.getItem(CORE_MODE_STORAGE_KEY);
    return raw === "clean_core" || raw === "heavy_core" || raw === "auto" ? raw : "auto";
  } catch {
    return "auto";
  }
}

function writeCoreModePref(mode: CoreMode): void {
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.setItem(CORE_MODE_STORAGE_KEY, mode);
    }
  } catch {
    // A renderer without storage keeps the in-memory preference.
  }
}

function ChatHost() {
  const { handshake, client } = useDaemonConnection();
  const [sessions, setSessions] = useState<ChatSessionMeta[]>([]);
  const [activeSessionId, setActiveSessionId] = useState<string>("main");
  /**
   * Live transcript per session. Keyed by session id so switching the sidebar
   * selection (or opening a brand-new session) never wipes the streaming turns
   * of another session that is still running.
   */
  const [turnsBySession, setTurnsBySession] = useState<Record<string, ChatTurn[]>>({});
  /**
   * Pending rewind preview: the turn the user asked to roll back to. `null`
   * means the dual-snapshot dialog is closed.
   */
  const [rewindTarget, setRewindTarget] = useState<{
    sessionId: string;
    turn: number;
  } | null>(null);
  const [value, setValue] = useState("");
  /**
   * Every session whose agent turn is still streaming. A plain boolean could
   * only describe one slot, so `新建对话` used to look like it stopped the
   * previous conversation.
   */
  const [runningSessionIds, setRunningSessionIds] = useState<string[]>([]);
  /**
   * Dedicated agents whose stream is bound to a conversation without being a
   * sidebar session (`benchmark` has its own IPC stream), so their events never
   * land in the active session.
   */
  const [auxRunningIds, setAuxRunningIds] = useState<string[]>([]);
  // `control_request` cards (tool approval + AskUserQuestion) and the pending
  // `TodoWrite` list rendered as the compact bar above the composer.
  const [approvalRequests, setApprovalRequests] = useState<ApprovalRequest[]>([]);
  /**
   * Same list, readable from a callback without re-creating it on every
   * approval change (the batch buttons resolve whatever is pending right now).
   */
  const approvalRequestsRef = useRef<ApprovalRequest[]>([]);
  approvalRequestsRef.current = approvalRequests;
  /** Tools / commands the user answered with `单个不再提醒`. */
  const approvalAllowlistRef = useRef<Set<string>>(new Set());
  const [todos, setTodos] = useState<TodoItem[]>([]);
  const [sidebarOpen, setSidebarOpen] = useState(true);
  // Events can arrive before React commits the optimistic turn, so text and
  // tool output are buffered per session and drained in order.
  /** Per-session ordered event queues (one streaming agent per slot). */
  const eventQueuesRef = useRef<Map<string, Record<string, unknown>[]>>(new Map());
  /**
   * Trailing-edge throttle for mid-turn transcript saves.
   *
   * The finished transcript is written on the terminal frame, but a plain POST
   * there is cancelled when the window closes right after (and a body over the
   * browser keepalive budget cannot use `keepalive` at all). Saving the growing
   * answer every couple of seconds means a quit loses at most the last chunk
   * instead of the whole reply, which is what made every session come back with
   * its questions and no answers.
   */
  const midTurnSaveRef = useRef<Map<string, ReturnType<typeof setTimeout>>>(new Map());
  /**
   * Wall-clock start of the open thinking burst per session. Each `thinking`
   * delta refreshes the step's `durationMs`, which is what the collapsed
   * `思考了 Xs` pill displays.
   */
  const thinkingStartedRef = useRef<Map<string, number>>(new Map());
  /**
   * One socket per chat slot (`chat0`, `chat1`, ...). A frame is routed to the
   * session bound to its slot, so `chat0` events can never leak into `chat1`.
   */
  const wsBySlotRef = useRef<Map<string, WebSocket>>(new Map());
  /** Runtime slot assignment; mirrors `ChatSessionMeta.slot` for fast reads. */
  const slotBySessionRef = useRef<Map<string, string>>(new Map());
  /** Reverse map of `slotBySessionRef`: which session a slot's frames belong to. */
  const sessionBySlotRef = useRef<Map<string, string>>(new Map());
  /**
   * Once a session owns a socket-bound slot, a history refresh must never
   * rebind that slot to another session (it would cross the streams).
   */
  const boundAnyRef = useRef(false);
  const sessionSeqRef = useRef(0);
  const activeSessionIdRef = useRef(activeSessionId);
  activeSessionIdRef.current = activeSessionId;
  const [advisoryStore] = useState(
    () =>
      new AdvisoryStore({
        load: (key) =>
          typeof localStorage === "undefined" ? null : localStorage.getItem(key),
        save: (key, item) => {
          if (typeof localStorage !== "undefined") {
            localStorage.setItem(key, JSON.stringify(item));
          }
        },
      }),
  );
  const [aiSettingsOpen, setAiSettingsOpen] = useState(false);
  /** Batch 5 / UI-2：从底栏「查看详细用量」进设置时的落点分页。 */
  const [aiSettingsTab, setAiSettingsTab] = useState<AiSettingsTab>("model");
  const [filePickerOpen, setFilePickerOpen] = useState(false);
  const [projectPickerOpen, setProjectPickerOpen] = useState(false);
  const [workspacePath, setWorkspacePath] = useState("");
  /** 自举自更新：哪些会话在本轮真的写过文件（决定结束后要不要探一次源码）。 */
  const turnFileTouchedRef = useRef<Set<string>>(new Set());
  /**
   * 自举自更新：静默探一次本地源码仓库，命中新改动就往通知中心推一条去重提醒。
   * 纯用户环境（没有源码仓库）主进程直接返回 `found:false`，这里什么都不做。
   */
  const selfUpdateCheckRef = useRef<() => void>(() => undefined);
  selfUpdateCheckRef.current = () => {
    const probe = window.lunac?.getSelfUpdateStatus;
    if (!probe) {
      return;
    }
    void Promise.resolve(probe(workspacePath || undefined))
      .then((snapshot) => {
        if (!snapshot?.found || snapshot.running) {
          return;
        }
        notifySelfHotUpdate(advisoryStore, snapshot, () => {
          void runSelfHotUpdateFromAdvisory(advisoryStore, async () => {
            const receipt = await window.lunac?.triggerSelfHotUpdate?.();
            return receipt ?? null;
          });
        });
      })
      .catch(() => undefined);
  };
  /** ChatHost 挂载时探一次（纯用户环境主进程直接回 found:false，零开销）。 */
  useEffect(() => {
    selfUpdateCheckRef.current();
  }, []);
  const [pinned, setPinned] = useState(false);
  const [tokenUsage, setTokenUsage] = useState<TokenUsage>(IDLE_TOKEN_USAGE);
  /**
   * Prompt-side character counts advertised by the agent's `system`/`init`
   * frame. They are the only first-hand split available for 系统前缀 /
   * 工具架构 in 上下文构成, so they are kept on the session across turns.
   */
  const [contextChars, setContextChars] = useState<{
    systemPromptChars?: number;
    toolSchemaChars?: number;
  }>({});
  /**
   * Routing tier + tool count from each session's newest `system:init` frame.
   * Keyed by session so switching conversations does not show another one's
   * profile. Purely informational (the host decides the route).
   */
  const [toolProfiles, setToolProfiles] = useState<Record<string, ToolProfileInfo>>({});
  const [attachments, setAttachments] = useState<InputAttachment[]>([]);
  const attachmentsRef = useRef<InputAttachment[]>([]);
  attachmentsRef.current = attachments;
  const [personas, setPersonas] = useState<PersonaEntry[]>([]);
  const [models, setModels] = useState<ModelProfile[]>([]);
  const [activePersonaId, setActivePersonaId] = useState("");
  const [activePetId, setActivePetId] = useState("");
  const [activeModelId, setActiveModelId] = useState("");
  const [thinkingEffort, setThinkingEffort] = useState<ThinkingEffort>("medium");
  const [runMode, setRunMode] = useState<RunMode>("allowlist");
  const runModeRef = useRef<RunMode>("allowlist");
  runModeRef.current = runMode;
  /**
   * 模块 5：内核档位偏好（持久化到 localStorage；`AI 配置`不落这里，见 §禁用 4.47，
   * 这里只是界面偏好）。实际生效内核永远以 `system:init` 的 `tool_profile` 为准。
   */
  const [coreMode, setCoreMode] = useState<CoreMode>(() => readCoreModePref());
  const coreModeRef = useRef<CoreMode>(coreMode);
  coreModeRef.current = coreMode;
  /** 切换提醒：胶囊 1.5s 脉冲 + 顶部 2.5s 轻提示。 */
  const [coreSwitched, setCoreSwitched] = useState(false);
  const [coreSwitchNotice, setCoreSwitchNotice] = useState("");
  const coreSwitchTimerRef = useRef<number | null>(null);
  /**
   * Stable handle for auto-approval inside `handleAgentEvent` (defined before
   * `respondToApproval`). R4 AskAlways requests are never auto-approved.
   */
  const respondToApprovalRef = useRef<
    | ((
        requestId: string,
        decision: "allow" | "deny",
        updatedInput?: Record<string, unknown>,
        slotOverride?: string,
      ) => void)
    | null
  >(null);
  const [sideChatOpen, setSideChatOpen] = useState(false);
  const [sideChatRequest, setSideChatRequest] = useState<PreviewSideChatRequest | undefined>(
    undefined,
  );
  const sideChatNonce = useRef(0);

  /**
   * Selection capsule 侧对话: expand the Preview workspace and open its
   * 侧对话 tab with the excerpt prefilled, instead of a floating drawer.
   */
  const openSideChatWithQuote = useCallback((text: string) => {
    sideChatNonce.current += 1;
    // Batch 13：从主对话引用时把「来源会话」记到当前侧对话会话上，
    // 引用芯片据此显示来源标题，并可一键跳回主会话。
    const sessionId = activeSessionIdRef.current;
    const sessionTitle =
      displaySessionsRef.current.find((session) => session.id === sessionId)?.title ?? "";
    const controller = sideControllerRef.current;
    if (controller) {
      // Slice 2：引用开一条新的侧对话——已经在框里的那条历史会话不被改写。
      const opened = controller.createSession({
        ...(sessionId ? { sourceSessionId: sessionId } : {}),
        ...(sessionTitle ? { sourceSessionTitle: sessionTitle } : {}),
      });
      setSideChatRequest({ text, nonce: sideChatNonce.current, sessionId: opened.id });
    } else {
      setSideChatRequest({ text, nonce: sideChatNonce.current });
    }
    setSideChatOpen(true);
    setPreviewOpen(true);
  }, []);

  // The side-question session owns its own controller/transcript; it only ever
  // reads a snapshot of the main turns and never writes back into them.
  const turnsBySessionRef = useRef(turnsBySession);
  turnsBySessionRef.current = turnsBySession;
  const sideControllerRef = useRef<SideChatController | null>(null);
  if (sideControllerRef.current === null) {
    sideControllerRef.current = new SideChatController({
      contextSnapshot: () => ({
        messages: (turnsBySessionRef.current[activeSessionIdRef.current] ?? [])
          .filter((turn) => typeof turn.user === "string" && turn.user.trim().length > 0)
          .map((turn) => ({ role: "user", content: turn.user as string })),
      }),
    });
  }
  const sideController = sideControllerRef.current;

  /**
   * Mirror of `runningSessionIds` readable from event callbacks without
   * re-subscribing the socket effect. Trailing frames consult it so a session
   * that already completed can never be flipped back to `运行中`.
   */
  const runningSessionIdsRef = useRef<string[]>(runningSessionIds);
  runningSessionIdsRef.current = runningSessionIds;
  /**
   * Sessions the user stopped. Frames already in flight must not reopen the
   * stream: without this the bubble kept appending text after 停止, because
   * `drainAgentEvents` runs before any running check and the ref above only
   * catches up on the next render.
   */
  const stoppedSessionIdsRef = useRef<Set<string>>(new Set());

  /**
   * Flips a session's `运行中` flag.
   *
   * The ref is updated FIRST and the state is derived from it, not the other way
   * round: a functional `setState` updater only runs during the next render, so
   * a handler that flips the flag and then persists / refreshes in the same tick
   * (the terminal frame does exactly that) still read the old `running` value
   * and wrote a finished conversation back to `chat.db` as `运行中`.
   */
  const setSessionRunning = useCallback((id: string, next: boolean) => {
    const current = runningSessionIdsRef.current;
    if (current.includes(id) === next) {
      return;
    }
    const updated = next ? [...current, id] : current.filter((item) => item !== id);
    runningSessionIdsRef.current = updated;
    setRunningSessionIds(updated);
  }, []);
  /**
   * The mount-time history load runs once (`[bindSessionSlot, client]`), so it
   * reaches the restore helper through a ref instead of a dependency — that
   * helper's identity changes with the running set.
   */
  /** Preview surface a tool call asks for; see `autoOpenPreview`. */
  const autoOpenPreviewRef = useRef<
    ((surface: PreviewAutoSurface, path?: string) => void) | null
  >(null);
  const restoreSessionTurnsRef = useRef<((id: string, onlyWhenEmpty: boolean) => void) | null>(null);
  /** Run ids whose resume bar the user dismissed in this window. */
  const [dismissedRunIds, setDismissedRunIds] = useState<string[]>([]);
  /** 修复 2.7-A：已经自动续跑过的 runId，同一个断点绝不自动续第二次。 */
  const autoResumedRunIdsRef = useRef(new Set<string>());
  /** A `resume-run` request is in flight. */
  const [resumingRun, setResumingRun] = useState(false);

  /** Binds a session to a slot in both directions and returns that slot. */
  const bindSessionSlot = useCallback((sessionId: string, slot: string) => {
    slotBySessionRef.current.set(sessionId, slot);
    sessionBySlotRef.current.set(slot, sessionId);
  }, []);

  /** Slot of a sidebar session, preferring the runtime map over stored meta. */
  const slotForSession = useCallback(
    (id: string): string =>
      slotBySessionRef.current.get(id) ??
      sessions.find((session) => session.id === id)?.slot ??
      "",
    [sessions],
  );

  /** Slot the active session sends / approves / stops on. */
  const activeSlot = slotForSession(activeSessionId);

  const setSessionTurns = useCallback(
    (id: string, patch: (current: ChatTurn[]) => ChatTurn[]) => {
      // The mirror is written HERE, not on the next render: the terminal stream
      // frame appends the answer and persists the session in the same handler,
      // so a render-lagged mirror wrote the pre-answer snapshot to `chat.db`
      // (every stored turn kept `answer: ""`, and a history click showed the
      // questions with no replies).
      // The mirror is written HERE, not on the next render: the daemon pushes
      // the last delta and the terminal frame back to back, so both land in one
      // React batch and the `turn` persist inside the terminal frame runs
      // before that batch renders. A render-lagged mirror therefore saved the
      // pre-answer snapshot (`answer: ""` for every turn in `chat.db`), which
      // is why a restored session showed questions with no replies.
      const current = turnsBySessionRef.current;
      const previous = current[id] ?? [];
      const scoped = patch(previous);
      if (scoped === previous) {
        return;
      }
      const next = { ...current, [id]: scoped };
      turnsBySessionRef.current = next;
      setTurnsBySession(next);
    },
    [],
  );

  /**
   * Closes the session's newest turn with an explicit terminal reason. Stop,
   * pause, process exit and socket disconnect all go through here, so the
   * timeline stops breathing immediately and folds into its one-line summary.
   * Already-completed turns are left untouched (the normal `result` path owns
   * their answer / usage fields).
   */
  const finalizeTurn = useCallback(
    (sessionId: string, reason: TurnTerminalReason) => {
      setSessionTurns(sessionId, (current) => {
        const last = current[current.length - 1];
        if (!last || last.completed) {
          return current;
        }
        return [
          ...current.slice(0, -1),
          {
            ...last,
            revision: last.revision + 1,
            completed: true,
            terminalReason: reason,
            durationMs:
              last.durationMs ??
              Math.max(100, Date.now() - (last.startedAtMs ?? Date.now())),
            actions: last.actions?.map((action) =>
              action.status === "running"
                ? { ...action, status: action.isError ? "error" : "done" }
                : action,
            ),
            timelineSteps: last.timelineSteps?.map((step) =>
              step.kind === "action"
                ? {
                    ...step,
                    action: {
                      ...step.action,
                      status: step.action.isError ? "error" : "done",
                    },
                  }
                : step,
            ),
          },
        ];
      });
    },
    [setSessionTurns],
  );

  /**
   * Whole-map transcript write that keeps the synchronous mirror in step, so a
   * restore / delete / clear queued in the same tick can never be clobbered by
   * the next `setSessionTurns` reads.
   */
  const writeTurns = useCallback(
    (patch: (current: Record<string, ChatTurn[]>) => Record<string, ChatTurn[]>) => {
      const next = patch(turnsBySessionRef.current);
      turnsBySessionRef.current = next;
      setTurnsBySession(next);
    },
    [],
  );

  const turns = turnsBySession[activeSessionId] ?? [];
  const running = runningSessionIds.includes(activeSessionId);

  const activeModelProfile = models.find((model) => model.id === activeModelId);
  /**
   * 模块 5：当前生效的内核。后端 `system:init` 的 `tool_profile` 优先，没有下发
   * 时回落到用户偏好（`auto` 在宿主选定之前先按 CleanCore 展示）。
   */
  const activeCoreMode: CoreModeEffective =
    coreModeFromToolProfile(toolProfiles[activeSessionId]?.toolProfile) ??
    (coreMode === "heavy_core" ? "heavy_core" : "clean_core");
  const activeSessionMeta = sessions.find((session) => session.id === activeSessionId);
  /**
   * One aggregate for every surface that shows tokens.
   *
   * The composer capsule, the left Token bar, the right Context bar and the
   * `上下文` tab all read from this object, which is why 本轮总消耗 (a SUM over
   * the turn) and 当前上下文窗口占用 (the largest observed prompt) can no longer
   * be mixed up. `providerLabelFor` also fills 提供商 from the endpoint host when
   * the profile has no provider name.
   */
  const telemetry = sessionTelemetry({
    turns,
    contextUsedTokens: tokenUsage.used,
    systemPromptChars: contextChars.systemPromptChars,
    toolSchemaChars: contextChars.toolSchemaChars,
  });
  const contextTabInfo: ContextTabData = {
    sessionId: activeSessionId,
    // 消息数 counts MESSAGES (user + assistant), never structured turns — the
    // 结构化轮次 row below is what shows the turn count.
    messageCount: telemetry.messageCount,
    provider: providerLabelFor(activeModelProfile),
    model: activeModelProfile?.model || activeModelProfile?.name,
    // Routing tier is host-decided; the tab only reports what `system:init` said.
    toolProfile: toolProfiles[activeSessionId]?.toolProfile,
    toolCount: toolProfiles[activeSessionId]?.toolCount,
    contextLimit: tokenUsage.limit,
    // 词元总数 is the context-window occupancy shown by the right Context bar,
    // so `使用率` above it always divides these same two numbers.
    totalTokens: telemetry.contextUsedTokens,
    usagePercent: contextUsagePercent(tokenUsage),
    inputTokens: telemetry.inputTokens,
    outputTokens: telemetry.outputTokens,
    reasoningTokens: telemetry.reasoningTokens,
    cacheReadTokens: telemetry.cacheReadTokens,
    userMessages: telemetry.userMessages,
    assistantMessages: telemetry.assistantMessages,
    cacheCreationTokens: telemetry.cacheCreationTokens,
    cacheHitRatio: telemetry.cacheHitRatio,
    estimatedCost: telemetry.estimatedCost,
    turnTotalTokens: telemetry.turnTotalTokens,
    systemPrefixTokens: telemetry.composition.systemPrefixTokens,
    toolSchemaTokens: telemetry.composition.toolSchemaTokens,
    historyTokens: telemetry.composition.historyTokens,
    toolOutputTokens: telemetry.composition.toolOutputTokens,
    createdAt: activeSessionMeta?.createdAt,
    lastActiveAt: activeSessionMeta?.updatedAt,
    turns: turns.map((turn) => ({
      id: turn.id,
      role: turn.user ? "user" : "assistant",
      summary: (turn.user || turn.answer).slice(0, 120),
      tokens: turn.usage?.totalTokens ?? turn.totalTokens ?? turn.tokens,
      durationMs: turn.durationMs,
    })),
  };

  /**
   * Stamps elapsed time and tok/s on the session's newest turn. Only the first
   * terminal frame of a turn may write it, so a duplicate `turn_end` cannot
   * restart the clock.
   */
  const stampTurnTelemetry = useCallback(
    (sessionId: string, ev: Record<string, unknown>) => {
      const { totalTokens, outputTokens } = tokenTotalsFromAgentEvent(ev);
      setSessionTurns(sessionId, (current) => {
        const last = current[current.length - 1];
        if (!last || last.durationMs !== undefined) {
          return current;
        }
        const startedAtMs = last.startedAtMs ?? Date.now();
        const durationMs = Math.max(100, Date.now() - startedAtMs);
        const tokens = totalTokens || last.totalTokens || last.tokens || 0;
        const perSecond = outputTokens || tokens;
        return [
          ...current.slice(0, -1),
          {
            ...last,
            revision: last.revision + 1,
            startedAtMs,
            durationMs,
            totalTokens: tokens || undefined,
            tokensPerSec:
              durationMs > 0 && perSecond > 0
                ? Number((perSecond / (durationMs / 1000)).toFixed(1))
                : last.tokensPerSec,
          },
        ];
      });
    },
    [setSessionTurns],
  );

  /**
   * Merges one frame's FULL usage breakdown into the session's newest turn.
   *
   * Runs on every `usage` / `usage_delta` / `result` frame rather than only the
   * terminal one: a `result` frame may omit fields the streaming frames already
   * reported (and vice versa), and the merge keeps the larger absolute count.
   * `toolOutputChars` is measured off the turn's own tool output, which is what
   * the 工具输出 bucket is made of.
   */
  const mergeTurnUsageIntoLatest = useCallback(
    (sessionId: string, ev: Record<string, unknown>) => {
      const breakdown = usageBreakdownFromAgentEvent(ev);
      if (!breakdown) {
        return;
      }
      setSessionTurns(sessionId, (current) => {
        const last = current[current.length - 1];
        if (!last) {
          return current;
        }
        const usage = mergeTurnUsage(last.usage, breakdown);
        const toolOutputChars = (last.actions ?? []).reduce(
          (sum, action) => sum + (action.output ?? "").length,
          0,
        );
        return [
          ...current.slice(0, -1),
          {
            ...last,
            revision: last.revision + 1,
            usage,
            totalTokens: usage.totalTokens || last.totalTokens,
            toolOutputChars: toolOutputChars > 0 ? toolOutputChars : last.toolOutputChars,
          },
        ];
      });
    },
    [setSessionTurns],
  );

  /**
   * Opens (once) the socket of a chat slot. Frames are routed by `slot`, so a
   * slot only ever writes into the session bound to it.
   */
  const openSlotSocket = useCallback(
    (slot: string): WebSocket | null => {
      if (!handshake || typeof WebSocket === "undefined" || !slot) {
        return null;
      }
      const existing = wsBySlotRef.current.get(slot);
      if (existing && existing.readyState !== 3) {
        return existing;
      }
      const ws = new WebSocket(agentWsUrl(handshake, slot));
      ws.onmessage = (event) => {
        try {
          const parsed = JSON.parse(String(event.data)) as Record<string, unknown>;
          const ev = (parsed.event as Record<string, unknown> | undefined) ?? parsed;
          handleAgentEventRef.current(slot, ev);
        } catch {
          // ignore malformed frame
        }
      };
      // A killed process / dropped link never sends a terminal frame. If the
      // session was still streaming, close the turn as `exited` so the
      // timeline stops breathing and folds to `已中断` immediately.
      const markSocketClosed = () => {
        if (wsBySlotRef.current.get(slot) !== ws) {
          return;
        }
        wsBySlotRef.current.delete(slot);
        const sessionId = sessionBySlotRef.current.get(slot);
        if (!sessionId || stoppedSessionIdsRef.current.has(sessionId)) {
          return;
        }
        if (!runningSessionIdsRef.current.includes(sessionId)) {
          return;
        }
        finalizeTurn(sessionId, "exited");
        setSessionRunning(sessionId, false);
      };
      ws.onclose = markSocketClosed;
      ws.onerror = markSocketClosed;
      wsBySlotRef.current.set(slot, ws);
      return ws;
    },
    [finalizeTurn, handshake, setSessionRunning],
  );

  // Every socket is closed on unmount so no slot leaks a live stream.
  useEffect(() => {
    const sockets = wsBySlotRef.current;
    return () => {
      for (const ws of sockets.values()) {
        ws.onmessage = null;
        ws.onclose = null;
        ws.onerror = null;
        ws.close();
      }
      sockets.clear();
    };
  }, []);

  const searchItems = useMemo(
    () =>
      buildUniversalSearchItems({
        sessions: sessions.map((session) => ({
          id: session.id,
          title: session.title,
          workspace: session.workspace,
        })),
      }),
    [sessions],
  );

  const activeModifiedFiles = useMemo(
    () => sessions.find((session) => session.id === activeSessionId)?.modifiedFiles ?? [],
    [sessions, activeSessionId],
  );

  /**
   * A bare file name can never be opened: `chat.db` used to store `petWindow.ts`
   * instead of the path the tool really wrote. When the same turn carries the
   * full path, rewrite the recorded name to it so the next click works and the
   * 会话 tree keeps showing the short label while `title` holds the full path.
   */
  const upgradeBareModifiedFiles = useCallback(
    (files: readonly string[], turnFiles: readonly ChangedFile[]): string[] => {
      if (files.length === 0 && turnFiles.length === 0) {
        return [];
      }
      const fullByBareName = new Map<string, string>();
      for (const file of turnFiles) {
        const path = file.path.trim();
        if (!path) {
          continue;
        }
        const bare = (path.replace(/\\/g, "/").split("/").pop() ?? "").toLowerCase();
        if (bare && !fullByBareName.has(bare)) {
          fullByBareName.set(bare, path);
        }
      }
      const resolved: string[] = [];
      for (const raw of files) {
        const value = raw.trim();
        if (!value) {
          continue;
        }
        const isBare = !/[\\/]/.test(value);
        const upgraded = isBare ? (fullByBareName.get(value.toLowerCase()) ?? value) : value;
        if (!resolved.some((item) => item.toLowerCase() === upgraded.toLowerCase())) {
          resolved.push(upgraded);
        }
      }
      for (const file of turnFiles) {
        const path = file.path.trim();
        if (path && !resolved.some((item) => item.toLowerCase() === path.toLowerCase())) {
          resolved.push(path);
        }
      }
      return resolved;
    },
    [],
  );

  /**
   * 2.4-A：模型给的真语义标题，按会话 id 记着。它只是覆盖本地规则的一层
   * 显示值——`titleLocked`（手动重命名）永远赢，离线时这张表是空的，
   * 界面自动回落到 `sessionSummary.ts` 的本地规则标题。
   */
  const [modelTitles, setModelTitles] = useState<Record<string, { title: string; turn: number }>>(
    {},
  );
  /** 每个会话上一次被模型总结时的轮数，避免同一轮反复打这个端点。 */
  const titleSummarizedTurns = useRef<Record<string, number>>({});

  /**
   * Whole-session titles: ONE derivation for both surfaces.
   *
   * `SessionSidebar` renders the rail rows and the Preview 会话 tree renders the
   * level-1 nodes; both read `title` out of the same map, so the two panels can
   * never show a different conversation name. The summariser reads every turn
   * (prompts + answers + written files) and recomputes whenever a turn lands.
   * A session the user renamed by hand carries `titleLocked`, and the summariser
   * returns its stored title unchanged for those.
   */
  const sessionGlobalTitles = useMemo<Record<string, string>>(() => {
    const titles = buildSessionTree(
      sessions.map((session) => ({
        id: session.id,
        title: session.title,
        titleLocked: session.titleLocked,
        workspace: session.workspace,
      })),
      activeSessionId,
      (sessionId) =>
        sessionId === activeSessionId
          ? turns
          : turnsBySessionRef.current[sessionId] ?? [],
    );
    const map: Record<string, string> = {};
    for (const node of titles) {
      map[node.id] = node.title;
    }
    for (const session of sessions) {
      const summary = modelTitles[session.id];
      if (summary && !session.titleLocked) {
        map[session.id] = summary.title;
      }
    }
    return map;
  }, [sessions, activeSessionId, turns, modelTitles]);

  /** Rail rows carry the summarised title; the lock and stored value stay put. */
  const displaySessions = useMemo<ChatSessionMeta[]>(
    () =>
      sessions.map((session) => {
        const title = sessionGlobalTitles[session.id];
        return title && title !== session.title ? { ...session, title } : session;
      }),
    [sessions, sessionGlobalTitles],
  );
  /**
   * Mirror of `displaySessions` for callbacks created before it (the
   * `openSideChatWithQuote` memo reads it to stamp the side chat's source).
   */
  const displaySessionsRef = useRef<ChatSessionMeta[]>([]);
  displaySessionsRef.current = displaySessions;
  const activeSessionTitle =
    displaySessions.find((session) => session.id === activeSessionId)?.title ?? "";

  /**
   * 2.4-A：首轮完成以及之后每 2 轮，非阻塞地问一次 `/api/chat/summarize-title`
   * 拿整段会话的语义标题。失败、离线、没配模型一律静默——界面继续用
   * `sessionSummary.ts` 的本地规则标题，用户看不出差别。
   */
  useEffect(() => {
    const session = sessions.find((item) => item.id === activeSessionId);
    if (!session || session.titleLocked || running) {
      return;
    }
    const turnCount = turns.length;
    const summarized = titleSummarizedTurns.current[activeSessionId] ?? 0;
    if (!shouldSummarizeTitle(turnCount, summarized)) {
      return;
    }
    if (!client) {
      return;
    }
    const sessionId = activeSessionId;
    titleSummarizedTurns.current[sessionId] = turnCount;
    const payload = {
      sessionId,
      turns: turns.slice(-6).map((turn) => ({
        user: turn.user ?? "",
        answer: turn.answer ?? "",
      })),
    };
    client
      .postJson("/api/chat/summarize-title", payload)
      .then((result: unknown) => {
        const record = result as { ok?: boolean; title?: string } | null;
        if (!record?.ok || !record.title) {
          return;
        }
        const title = normalizeModelTitle(record.title);
        if (!title) {
          return;
        }
        setModelTitles((current) => ({ ...current, [sessionId]: { title, turn: turnCount } }));
      })
      .catch(() => {
        // 离线 / 模型不可用：不打扰用户，本地规则标题继续顶着。
      });
  }, [activeSessionId, client, running, sessions, turns]);

  /**
   * Every session's `Write` / `Edit` / `ApplyPatch` files in the shape the
   * Preview `会话` tab renders, so the tab lists the real conversations instead
   * of an empty workspace stub.
   */
  const sessionProjects = useMemo<WorkspaceProject[]>(() => {
    const mappedSessions = sessions.map((session) => {
      const sessionTurns =
        session.id === activeSessionId
          ? turns
          : turnsBySessionRef.current[session.id] ?? [];
      const byKey = new Map<string, { path: string; status: "A" | "M" | "D"; additions: number; deletions: number }>();
      for (const turn of sessionTurns) {
        for (const file of turn.files ?? []) {
          const path = file.path.trim();
          if (!path) {
            continue;
          }
          // Windows paths are case-insensitive: `D:\a\B.ts` and `d:\a\b.ts` are
          // the same file and their line counts have to add up.
          const key = path.toLowerCase();
          const existing = byKey.get(key);
          if (!existing) {
            byKey.set(key, {
              path,
              status: file.status,
              additions: file.additions,
              deletions: file.deletions,
            });
            continue;
          }
          existing.status = file.status;
          existing.additions += file.additions;
          existing.deletions += file.deletions;
        }
      }
      // A session whose transcript has not been restored yet would otherwise
      // show up with no files at all, and the Preview `会话` tab filters exactly
      // those rows out — that is why the panel looked reset after every launch.
      // Fall back to the `modifiedFiles` column `chat.db` already carries.
      if (byKey.size === 0) {
        for (const raw of session.modifiedFiles ?? []) {
          const path = raw.trim();
          if (!path || byKey.has(path.toLowerCase())) {
            continue;
          }
          byKey.set(path.toLowerCase(), {
            path,
            status: "M",
            additions: 0,
            deletions: 0,
          });
        }
      }
      return {
        id: session.id,
        // The Preview 会话 tree shows the SAME whole-session title as the rail;
        // `sessionGlobalTitles` is the single source for both.
        title: sessionGlobalTitles[session.id] || session.title || "新对话",
        files: [...byKey.values()],
        // Level 2 of the Preview tree is per turn, so the real transcript goes
        // along instead of one lumped file row.
        turns: sessionTurns.map((turn) => ({
          id: turn.id,
          user: turn.user,
          answer: turn.answer,
          files: turn.files,
        })),
      };
    });
    const root = workspacePath || "";
    return [
      {
        id: root || "workspace",
        name: root.split(/[\\/]/).filter(Boolean).pop() || "工作区",
        workspace: root,
        sessions: mappedSessions,
      },
    ];
  }, [sessions, activeSessionId, turns, workspacePath, sessionGlobalTitles]);

  // Bug 10: an AI tool that touches a file (Write / Edit / ApplyPatch /
  // NotebookEdit) expands the Preview workspace and focuses that file.
  const [previewOpen, setPreviewOpen] = useState(false);
  /**
   * A tool the agent just ran asks the preview workspace to come out and show
   * one surface. `nonce` makes the same surface focusable twice in a row.
   */
  const [previewAutoOpen, setPreviewAutoOpen] = useState<{
    surface: PreviewAutoSurface;
    path?: string;
    nonce: number;
  } | null>(null);
  const previewAutoNonce = useRef(0);
  /**
   * The user folded the preview away by hand in THIS turn, so tool calls of the
   * same turn never pop it back up. A new prompt clears it.
   */
  const previewDismissedRef = useRef(false);
  const [previewFocusPath, setPreviewFocusPath] = useState("");
  /**
   * Chat attachment opened as a standalone preview tab. The nonce lets the same
   * path be opened again after the tab was closed.
   */
  const [previewAttachment, setPreviewAttachment] = useState<{
    path: string;
    nonce: number;
  }>({ path: "", nonce: 0 });
  /** Wave 5.3 typed card navigation handed to PreviewPanel. */
  const [previewNavigation, setPreviewNavigation] = useState<
    (CardTarget & { nonce: number }) | null
  >(null);
  const previewNavigationNonce = useRef(0);
  /** Bumped by the composer's right hover capsule to focus the 上下文 tab. */
  const [contextTabRequest, setContextTabRequest] = useState<{ nonce: number }>({ nonce: 0 });
  const openContextTabInPreview = useCallback(() => {
    setPreviewOpen(true);
    window.lunac?.expandChatWindow?.(true)?.catch?.(() => {});
    setContextTabRequest((current) => ({ nonce: current.nonce + 1 }));
  }, []);
  /**
   * 修复 2.1-A / 2.1-B：更改文件卡片的 `Review` 按钮 → 展开预览区并聚焦
   * `Review` 标签页。
   */
  const [reviewTabRequest, setReviewTabRequest] = useState<{ nonce: number }>({ nonce: 0 });
  const openReviewTabInPreview = useCallback(() => {
    setPreviewOpen(true);
    window.lunac?.expandChatWindow?.(true)?.catch?.(() => {});
    setReviewTabRequest((current) => ({ nonce: current.nonce + 1 }));
  }, []);
  /**
   * 修复 2.1-C：相对路径读取兜底。工具/历史里常记 `hello-lunac.md` 这样的
   * 相对路径，直接拿它去读一定 `文件不存在`。先用当前会话 `workspacePath`
   * 规范拼接成绝对路径，再交给预览区。
   */
  const resolveRelativePath = useCallback(
    (raw: string): string => {
      const path = normalizeLocalPath(raw);
      if (!path) {
        return "";
      }
      const root = normalizeLocalPath(workspacePath || activeSessionMeta?.workspace || "");
      if (!root) {
        return path;
      }
      const absolute =
        /^[a-zA-Z]:[\\/]/.test(path) || path.startsWith("\\\\") || path.startsWith("/");
      if (absolute) {
        return path;
      }
      const separator = root.includes("\\") ? "\\" : "/";
      const trimmedRoot = root.replace(/[\\/]+$/, "");
      const relative = path.replace(/^[\\/]+/, "").replace(/\//g, separator);
      return `${trimmedRoot}${separator}${relative}`;
    },
    [activeSessionMeta?.workspace, workspacePath],
  );

  const openAttachmentInPreview = useCallback(
    (path: string) => {
      const target = resolveRelativePath(path);
      if (!target) {
        return;
      }
      setPreviewOpen(true);
      // Opening a file from a bubble / blue path / changed-file row must work even
      // when the Electron chat window is only a halo: expand it first.
      window.lunac?.expandChatWindow?.(true)?.catch?.(() => {});
      setPreviewAttachment((current) => ({ path: target, nonce: current.nonce + 1 }));
    },
    [resolveRelativePath],
  );

  /**
   * 修复 2.1-B：预览区 `Review` 标签页的数据源。按轮次分组的修改文件直接取
   * 该轮的 `ChatTurn.files`（工具真改过的文件），整会话视图是各轮去重后的
   * 并集；两处都只读前端已有状态，不额外请求后端。
   */
  const reviewTurnGroups = useMemo<ReviewTurnGroup[]>(() => {
    const groups: ReviewTurnGroup[] = [];
    turns.forEach((turn, index) => {
      const files: ReviewFileEntry[] = (turn.files ?? []).map((file) => ({
        path: file.path,
        additions: file.additions,
        deletions: file.deletions,
        status: file.status,
      }));
      if (files.length === 0) {
        return;
      }
      const asked = (turn.user ?? "").replace(/\s+/g, " ").trim();
      groups.push({
        turn: index + 1,
        summary: asked
          ? asked.length > 18
            ? `${asked.slice(0, 18)}…`
            : asked
          : `第 ${index + 1} 轮`,
        files,
      });
    });
    return groups;
  }, [turns]);

  /** Whole-session view: the same files de-duplicated, newest stats win. */
  const reviewSessionFiles = useMemo<ReviewFileEntry[]>(() => {
    const byPath = new Map<string, ReviewFileEntry>();
    for (const group of reviewTurnGroups) {
      for (const file of group.files) {
        const key = file.path.trim().toLowerCase();
        if (!key) {
          continue;
        }
        byPath.set(key, file);
      }
    }
    return [...byPath.values()];
  }, [reviewTurnGroups]);

  /**
   * 修复 2.1-B：后端没给逐行 diff 时，`Review` 标签页用文件当前内容兜底对比。
   * 相对路径先按会话工作区拼成绝对路径，读不到就返回 `null`（界面显示 `—`）。
   */
  const readReviewFile = useCallback(
    async (path: string): Promise<string | null> => {
      const target = resolveRelativePath(path) || path.trim();
      if (!target) {
        return null;
      }
      const host = (
        window as unknown as {
          lunac?: {
            readFilePreview?: (
              p: string,
            ) =>
              | Promise<{ kind?: string; content?: string } | null>
              | { kind?: string; content?: string }
              | null;
          };
        }
      ).lunac;
      try {
        const preview = await host?.readFilePreview?.(target);
        if (!preview || typeof preview !== "object" || preview.kind === "image") {
          return null;
        }
        return typeof preview.content === "string" ? preview.content : null;
      } catch {
        return null;
      }
    },
    [resolveRelativePath],
  );

  /**
   * Chat card navigation. A typed directory (second argument) or a
   * command/url/symbol target travels through PreviewPanel; a bare path keeps
   * the legacy attachment-style open.
   */
  const openCardInPreview = useCallback(
    (path: string, target?: CardTarget) => {
      const typed: CardTarget | null =
        target ??
        (path.trim() ? { type: "file", target: normalizeLocalPath(path) } : null);
      if (!typed || !typed.target) {
        return;
      }
      // 修复 2.1-C：相对路径先规范拼成绝对路径，预览区才读得到内容。
      const resolvedTarget =
        typed.type === "file" ? resolveRelativePath(typed.target) || typed.target : typed.target;
      setPreviewOpen(true);
      window.lunac?.expandChatWindow?.(true)?.catch?.(() => {});
      previewNavigationNonce.current += 1;
      setPreviewNavigation({ ...typed, target: resolvedTarget, nonce: previewNavigationNonce.current });
    },
    [resolveRelativePath],
  );
  const previewSeenRef = useRef(new Set<string>());
  useEffect(() => {
    const fresh: string[] = [];
    for (const filePath of activeModifiedFiles) {
      const key = filePath.toLowerCase();
      if (!previewSeenRef.current.has(key)) {
        previewSeenRef.current.add(key);
        fresh.push(filePath);
      }
    }
    if (fresh.length === 0) {
      return;
    }
    // A turn where the user folded the preview away stays folded: this is the
    // same rule the tool-call auto-open follows.
    if (previewDismissedRef.current) {
      return;
    }
    setPreviewOpen(true);
    window.lunac?.expandChatWindow?.(true)?.catch?.(() => {});
    setPreviewFocusPath(fresh[fresh.length - 1]);
  }, [activeModifiedFiles]);

  /**
   * The user folded the preview away by hand. Remembered for the rest of this
   * turn so tool calls never fight the user's own choice.
   */
  const onPreviewOpenChange = useCallback((next: boolean) => {
    setPreviewOpen(next);
    if (!next) {
      previewDismissedRef.current = true;
    }
  }, []);

  /**
   * 调用工具时自动拉出预览工作区.
   *
   * `ComputerUse` / `WebBrowser` need the 计算机会话 surface, `TerminalStart`
   * the terminal drawer, and the first file edit needs the file itself. A turn
   * where the user already folded the preview away stays folded.
   */
  const autoOpenPreview = useCallback(
    (surface: PreviewAutoSurface, path?: string) => {
      if (previewDismissedRef.current) {
        return;
      }
      setPreviewOpen(true);
      window.lunac?.expandChatWindow?.(true)?.catch?.(() => {});
      previewAutoNonce.current += 1;
      setPreviewAutoOpen({ surface, path, nonce: previewAutoNonce.current });
      if (path) {
        setPreviewFocusPath(path);
      }
    },
    [],
  );
  autoOpenPreviewRef.current = autoOpenPreview;

  const onSearchSelect = useCallback((item: UniversalSearchItem) => {
    if (item.source === "session" && item.sessionId) {
      activeSessionIdRef.current = item.sessionId;
      setActiveSessionId(item.sessionId);
    }
  }, []);

  /**
   * Clicking a history session restores its persisted turns (modified files,
   * background commands and thinking steps included) from the daemon store.
   */
  const selectSession = useCallback(
    (id: string) => {
      // 同 `startNewSession`：先同步 ref，事件路由才会立刻按新会话归位。
      activeSessionIdRef.current = id;
      setActiveSessionId(id);
      restoreSessionTurnsRef.current?.(id, true);
    },
    [],
  );

  /**
   * Saves the full transcript (question / answer / thinking / tool cards /
   * modified files / attachments) of `id` so a restart can restore it.
   */
  const persistSessionTurns = useCallback(
    (id: string, next?: readonly ChatTurn[]) => {
      const staged = next ?? turnsBySessionRef.current[id] ?? [];
      if (!client || staged.length === 0) {
        return;
      }
      const meta = sessions.find((session) => session.id === id);
      // The status written to `chat.db` must be the LIVE one, never the one this
      // render closure saw: the terminal frame marks the session completed and
      // persists in the same handler, so `meta.status` was still `running` and
      // the finished conversation came back as `运行中` after the next refresh.
      const liveStatus: ChatSessionMeta["status"] = runningSessionIdsRef.current.includes(id)
        ? "running"
        : "completed";
      const body = historySessionBody(
        meta ?? {
          id,
          title: "新对话",
          slot: "",
          status: "completed",
          activity: "idle",
          createdAt: Date.now(),
          updatedAt: Date.now(),
          messageCount: 0,
          workspace: workspacePath ?? "",
          modifiedFiles: [],
          interruptedPrompt: "",
          retryCount: 0,
        },
        staged,
      );
      body.status = liveStatus;
      // A bare name from an old row must be upgraded to the full path the turn
      // really wrote, otherwise clicking it in the 会话 tree can never open.
      const stagedFiles = staged.flatMap((turn) => turn.files ?? []);
      body.modifiedFiles = upgradeBareModifiedFiles(
        Array.isArray(body.modifiedFiles) ? body.modifiedFiles.map(String) : [],
        stagedFiles,
      );
      // `keepalive` so a quit right after the turn's last frame does not cancel
      // the write. The client drops that flag again for a body over the
      // browser's keepalive budget (see `KEEPALIVE_BODY_MAX_BYTES`); the retry
      // below covers a rejection that slips through anyway, and the console
      // error is what makes a future loss visible instead of silent.
      client.postJsonKeepalive("/api/chat/history", body).catch((error: unknown) => {
        console.warn("[chat-history] keepalive write failed, retrying", error);
        client.postJson("/api/chat/history", body).catch((retryError: unknown) => {
          console.error(
            `[chat-history] transcript for ${id} was NOT persisted`,
            retryError,
          );
        });
      });
    },
    [client, sessions, upgradeBareModifiedFiles, workspacePath],
  );

  /**
   * Saves the in-flight transcript at most once per `MID_TURN_SAVE_MS`.
   *
   * The terminal frame's write is the authoritative one, but a window closed
   * right after it cancels a normal POST and the keepalive path cannot carry a
   * full session. Flushing the growing answer while it streams means a quit
   * costs the last couple of seconds of text instead of the entire reply.
   */
  const scheduleMidTurnSave = useCallback(
    (id: string) => {
      if (!client) {
        return;
      }
      if (midTurnSaveRef.current.has(id)) {
        return;
      }
      midTurnSaveRef.current.set(
        id,
        setTimeout(() => {
          midTurnSaveRef.current.delete(id);
          persistSessionTurns(id);
        }, MID_TURN_SAVE_MS),
      );
    },
    [client, persistSessionTurns],
  );

  /**
   * Pulls the persisted transcript of `id` back into the live store.
   *
   * `onlyWhenEmpty` is what keeps a click from clobbering a live transcript;
   * the mount path passes `false` because it restores a session that has no
   * in-memory turns yet (that is the whole reason a restart used to show an
   * empty window: the auto-selected session was never restored at all).
   */
  const restoreSessionTurns = useCallback(
    (id: string, onlyWhenEmpty: boolean) => {
      if (!client) {
        return;
      }
      // A session that is streaming right now owns its live transcript; every
      // other row (including one loaded after a restart) is fetched again so a
      // click always shows what `chat.db` actually holds.
      const streaming = runningSessionIds.includes(id);
      if (!streaming && onlyWhenEmpty && (turnsBySessionRef.current[id] ?? []).length > 0) {
        return;
      }
      const slot = slotForSession(id);
      if (slot) {
        boundAnyRef.current = true;
        openSlotSocket(slot);
      }
      // `GET /api/chat/history/:id` answers `{ ok, session }`, while a POST falls
      // through to the save path and returns nothing usable.
      client
        .getJson(`/api/chat/history/${encodeURIComponent(id)}`)
        .then((response) => {
          const restored = turnsFromHistoryResponse(response);
          if (restored.length === 0) {
            return;
          }
          writeTurns((current) => {
            // Never overwrite a transcript that grew while the request was in
            // flight (the socket can deliver the first turn during it).
            if ((current[id] ?? []).length > 0 || runningSessionIdsRef.current.includes(id)) {
              return current;
            }
            return { ...current, [id]: restored };
          });
        })
        .catch(() => {});
    },
    [client, openSlotSocket, runningSessionIds, slotForSession, writeTurns],
  );
  restoreSessionTurnsRef.current = restoreSessionTurns;

  /** `×` → 确认删除: drop the row in `chat.db`, then in the local transcript. */
  const deleteSession = useCallback(
    (id: string) => {
      const remaining = sessions.filter((session) => session.id !== id);
      setSessions(remaining);
      writeTurns((current) => {
        const next = { ...current };
        delete next[id];
        return next;
      });
      setRunningSessionIds((current) => current.filter((item) => item !== id));
      eventQueuesRef.current.delete(id);
      const slot = slotBySessionRef.current.get(id) ?? "";
      if (slot) {
        const ws = wsBySlotRef.current.get(slot);
        if (ws) {
          ws.onmessage = null;
          ws.close();
          wsBySlotRef.current.delete(slot);
        }
        if (sessionBySlotRef.current.get(slot) === id) {
          sessionBySlotRef.current.delete(slot);
        }
        slotBySessionRef.current.delete(id);
      }
      if (id === activeSessionIdRef.current) {
        const nextUp = remaining.find((session) => session.status !== "completed") ?? remaining[0];
        if (nextUp) {
          activeSessionIdRef.current = nextUp.id;
          setActiveSessionId(nextUp.id);
        } else {
          // Nothing left: open a fresh empty conversation so the window never
          // stays bound to the row that was just removed.
          const freshId = `session-${Date.now()}-${++sessionSeqRef.current}`;
          const freshSlot = allocateNextChatSlot([
            ...slotBySessionRef.current.values(),
            ...remaining.map((session) => session.slot),
          ]);
          bindSessionSlot(freshId, freshSlot);
          setSessions((current) => [
            {
              id: freshId,
              title: "新对话",
              slot: freshSlot,
              status: "idle",
              activity: "idle",
              createdAt: Date.now(),
              updatedAt: Date.now(),
              messageCount: 0,
              workspace: workspacePath ?? "",
              modifiedFiles: [],
              interruptedPrompt: "",
              retryCount: 0,
            },
            ...current,
          ]);
          writeTurns((current) => ({ ...current, [freshId]: [] }));
          activeSessionIdRef.current = freshId;
          setActiveSessionId(freshId);
          openSlotSocket(freshSlot);
        }
      }
      client?.deleteJson(`/api/chat/history/${encodeURIComponent(id)}`).catch(() => {});
    },
    [bindSessionSlot, client, openSlotSocket, sessions, workspacePath, writeTurns],
  );

  useEffect(() => {
    const bridge = window.lunac;
    if (!bridge?.isWindowPinned) {
      return;
    }
    let active = true;
    bridge
      .isWindowPinned(bridge.windowKind ?? "chat")
      .then((value) => {
        if (active) {
          setPinned(Boolean(value));
        }
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, []);

  const togglePinned = useCallback(() => {
    const bridge = window.lunac;
    const kind = bridge?.windowKind ?? "chat";
    const request = bridge?.togglePinWindow?.(kind);
    if (request) {
      request.then((next) => setPinned(Boolean(next))).catch(() => {});
    } else {
      setPinned((current) => !current);
    }
  }, []);

  /**
   * `新建对话` opens an independent agent slot. The previous conversation keeps
   * running untouched: its socket stays open, its turns stay in
   * `turnsBySession`, and no `agentStop` is ever issued here.
   */
  const startNewSession = useCallback(() => {
    const sessionId = `session-${Date.now()}-${++sessionSeqRef.current}`;
    const slot = allocateNextChatSlot([
      ...slotBySessionRef.current.values(),
      ...sessions.map((session) => session.slot),
    ]);
    bindSessionSlot(sessionId, slot);
    setSessions((current) => [
      {
        id: sessionId,
        title: "新对话",
        slot,
        status: "idle",
        activity: "idle",
        createdAt: Date.now(),
        updatedAt: Date.now(),
        messageCount: 0,
        workspace: workspacePath,
        modifiedFiles: [],
        interruptedPrompt: "",
        retryCount: 0,
      },
      ...current,
    ]);
    writeTurns((current) => ({ ...current, [sessionId]: [] }));
    // 同步 ref 再改 state：`openSlotSocket` 与事件路由都读 ref，慢一拍会把上一个
    // 会话的流式输出接到新会话上（双槽位输出必须严格隔离）。
    activeSessionIdRef.current = sessionId;
    setActiveSessionId(sessionId);
    // Only the composer of the new conversation is cleared.
    setValue("");
    setAttachments([]);
    setTokenUsage(IDLE_TOKEN_USAGE);
    setApprovalRequests([]);
    setTodos([]);
    openSlotSocket(slot);
  }, [bindSessionSlot, openSlotSocket, sessions, workspacePath, writeTurns]);

  const openAiSettings = useCallback(() => setAiSettingsOpen(true), []);

  const pushAdvisory = useCallback(
    (input: AdvisoryInput) => advisoryStore.push(input),
    [advisoryStore],
  );

  const pushClassifiedError = useCallback(
    (title: string, raw: unknown) => {
      const classified = classifyChatError(raw instanceof Error ? raw.message : String(raw));
      pushAdvisory({
        id: `chat:${title}`,
        categoryKey: `chat:${title}`,
        severity: "warning",
        title,
        detail: classified.explanation,
        suggestion: classified.suggestion,
        technicalDetails: classified.technical,
      });
    },
    [pushAdvisory],
  );

  const saveChatSetting = useCallback(
    (patch: Record<string, unknown>, title: string) => {
      client
        ?.postJson("/api/ai/chat-settings", patch)
        .then(() => {
          pushAdvisory({
            id: `settings:${title}`,
            categoryKey: `settings:${title}`,
            severity: "info",
            title: `${title}已保存`,
            detail: "新一轮对话会使用最新设置。",
          });
        })
        .catch((error) => pushClassifiedError(`${title}未保存`, error));
    },
    [client, pushAdvisory, pushClassifiedError],
  );

  const saveModelSetting = useCallback(
    (patch: Record<string, unknown>, title: string) => {
      client
        ?.postJson("/api/ai/models", patch)
        .then(() => {
          pushAdvisory({
            id: `settings:${title}`,
            categoryKey: `settings:${title}`,
            severity: "info",
            title: `${title}已保存`,
            detail: "下一次启动 agent 时会带上最新配置。",
          });
        })
        .catch((error) => pushClassifiedError(`${title}未保存`, error));
    },
    [client, pushAdvisory, pushClassifiedError],
  );

  const reloadModels = useCallback(async () => {
    if (!client) {
      return;
    }
    const response = await client.getJson<{ models?: unknown; config?: unknown }>("/api/ai/models");
    const snapshot = normalizeModelsSnapshot(response.models ?? response.config);
    setModels(snapshot.savedModels);
    setActiveModelId(snapshot.activeModelId);
  }, [client]);

  const persistModels = useCallback(
    async (next: ModelProfile[], activeId: string) => {
      // Optimistic: the list and composer update before the round-trip so the
      // save never looks like a no-op.
      setModels(next);
      setActiveModelId(activeId);
      if (!client) {
        return;
      }
      try {
        const response = await client.postJson<{ models?: unknown }>("/api/ai/models", {
          savedModels: next,
          activeModelId: activeId,
        });
        const snapshot = normalizeModelsSnapshot(
          response.models ?? { savedModels: next, activeModelId: activeId },
        );
        setModels(snapshot.savedModels);
        setActiveModelId(snapshot.activeModelId);
        pushAdvisory({
          id: "settings:model",
          categoryKey: "settings:model",
          severity: "info",
          title: "模型已保存",
          detail: "模型列表与输入框已同步，下一回合生效。",
        });
      } catch (error) {
        pushClassifiedError("模型未保存", error);
        await reloadModels().catch(() => undefined);
      }
    },
    [client, pushAdvisory, pushClassifiedError, reloadModels],
  );

  const reloadPersonas = useCallback(async () => {
    if (!client) {
      return;
    }
    const response = await client.aiPersonas();
    const snapshot = parsePersonas(response.personas);
    setPersonas(snapshot.personas);
    setActivePersonaId(snapshot.activeAiId);
    setActivePetId(snapshot.activePetId);
  }, [client]);

  const persistPersonas = useCallback(
    async (next: PersonaEntry[], activeAiId: string) => {
      setPersonas(next);
      if (activeAiId) {
        setActivePersonaId(activeAiId);
      }
      if (!client) {
        return;
      }
      try {
        const response = await client.postJson<{ personas?: unknown }>("/api/ai/personas", {
          personas: next.map((persona) => ({
            id: persona.id,
            name: persona.name,
            scope: persona.scope,
            role: persona.role ?? "",
            prompt: persona.prompt,
          })),
          ...(activeAiId ? { activeAiId } : {}),
        });
        const snapshot = parsePersonas(response.personas);
        setPersonas(snapshot.personas);
        setActivePersonaId(snapshot.activeAiId);
        setActivePetId(snapshot.activePetId);
        pushAdvisory({
          id: "settings:persona",
          categoryKey: "settings:persona",
          severity: "info",
          title: "人格已保存",
          detail: "下一次启动 agent 时会加载新人格。",
        });
      } catch (error) {
        pushClassifiedError("人格未保存", error);
        await reloadPersonas().catch(() => undefined);
      }
    },
    [client, pushAdvisory, pushClassifiedError, reloadPersonas],
  );

  const activatePersona = useCallback(
    async (scope: "ai" | "pet", id: string) => {
      if (scope === "ai") {
        setActivePersonaId(id);
      } else {
        setActivePetId(id);
      }
      if (!client) {
        return;
      }
      try {
        const response = await client.postJson<{ personas?: unknown }>(
          "/api/ai/personas/activate",
          { scope, id },
        );
        const snapshot = parsePersonas(response.personas);
        setPersonas(snapshot.personas);
        setActivePersonaId(snapshot.activeAiId);
        setActivePetId(snapshot.activePetId);
        pushAdvisory({
          id: "settings:persona",
          categoryKey: "settings:persona",
          severity: "info",
          title: "人格已切换",
          detail: "下一次启动 agent 时会加载新人格。",
        });
      } catch (error) {
        pushClassifiedError("人格未保存", error);
        await reloadPersonas().catch(() => undefined);
      }
    },
    [client, pushAdvisory, pushClassifiedError, reloadPersonas],
  );

  const handlePersona = useCallback(
    (id: string) => {
      void activatePersona("ai", id);
    },
    [activatePersona],
  );

  const handleModel = useCallback(
    (id: string) => {
      void persistModels(models, id);
      // Batch 5 / Model-1：切模型就把思考力度切到该模型自己那份。
      const next = models.find((model) => model.id === id);
      if (next) {
        setThinkingEffort(thinkingEffortForModel(next, thinkingEffort));
      }
    },
    [persistModels, models, thinkingEffort],
  );

  /**
   * Batch 5 / Model-1：思考力度按模型 `id` 独立落在 `savedModels[]` 里。
   * 只改目标模型那一条，其余模型原样带回去（列表整体提交是后端的校验口径）。
   */
  const handleModelThinkingEffort = useCallback(
    (modelId: string, effort: ThinkingEffort) => {
      if (!models.some((model) => model.id === modelId)) {
        return;
      }
      const next = models.map((model) =>
        model.id === modelId ? { ...model, thinkingEffort: effort } : model,
      );
      setThinkingEffort(effort);
      void persistModels(next, activeModelId || next[0]?.id || "");
    },
    [activeModelId, models, persistModels],
  );

  const handleEffort = useCallback(
    (effort: ThinkingEffort) => {
      setThinkingEffort(effort);
      // 当前模型的思考力度跟随这一份全局改动，重启后回落到同一档。
      const active = models.find((model) => model.id === activeModelId);
      if (active) {
        const next = models.map((model) =>
          model.id === active.id ? { ...model, thinkingEffort: effort } : model,
        );
        void persistModels(next, activeModelId);
        return;
      }
      saveModelSetting({ thinkingEffort: effort }, "思考力度");
    },
    [activeModelId, models, persistModels, saveModelSetting],
  );

  const handleRunMode = useCallback(
    (mode: RunMode) => {
      setRunMode(mode);
      saveChatSetting({ runMode: mode }, "审批方式");
    },
    [saveChatSetting],
  );

  /** 模块 5：内核档位偏好只落 localStorage（界面偏好，不是 AI 配置）。 */
  const handleCoreMode = useCallback((mode: CoreMode) => {
    setCoreMode(mode);
    writeCoreModePref(mode);
  }, []);

  useEffect(
    () => () => {
      if (coreSwitchTimerRef.current !== null) {
        window.clearTimeout(coreSwitchTimerRef.current);
      }
    },
    [],
  );

  /**
   * `单个不再提醒`: remember the approved tool / command for this session so the
   * same request is auto-approved next time. The allowlist lives in the run mode
   * setting, which the daemon re-reads for every approval.
   */
  const rememberApprovalPattern = useCallback((request: ApprovalRequest | undefined) => {
    if (!request || request.kind !== "tool") {
      return;
    }
    const pattern = request.command?.trim() || request.title.replace(/^请求执行\s*/, "").trim();
    if (!pattern) {
      return;
    }
    approvalAllowlistRef.current.add(pattern);
  }, []);

  const loadPickerEntries = useCallback(
    async (path: string): Promise<FilePickerListing> => {
      if (!client) {
        return { path, entries: [], quick: [] };
      }
      const res = await client.getJson<{
        ok?: boolean;
        path?: string;
        parent?: string | null;
        entries?: Array<{ name?: string; path?: string; isDir?: boolean; size?: number }>;
        quick?: Array<{ label?: string; path?: string }>;
      }>(`/api/core/fs/list?path=${encodeURIComponent(path)}`);
      return {
        path: res.path ?? path,
        parent: res.parent ?? null,
        entries: (res.entries ?? [])
          .filter((entry) => typeof entry.path === "string")
          .map((entry) => ({
            name: entry.name ?? entry.path!,
            path: entry.path!,
            isDir: Boolean(entry.isDir),
            size: typeof entry.size === "number" ? entry.size : undefined,
          })),
        quick: (res.quick ?? [])
          .filter((entry) => typeof entry.path === "string")
          .map((entry) => ({ label: entry.label ?? entry.path!, path: entry.path! })),
      };
    },
    [client],
  );

  const bindProject = useCallback(
    (path: string) => {
      const target = path.trim();
      if (!target) {
        return;
      }
      setWorkspacePath(target);
      if (!client) {
        return;
      }
      client
        .postJson("/api/sandbox/workspace", { path: target })
        .then(() => {
          pushAdvisory({
            id: "workspace:project",
            categoryKey: "workspace:project",
            severity: "info",
            title: "已添加项目",
            detail: `${target} 已绑定为当前会话工作区。`,
          });
        })
        .catch((error) => pushClassifiedError("添加项目失败", error));
    },
    [client, pushAdvisory, pushClassifiedError],
  );

  useEffect(() => {
    if (!client) {
      return;
    }
    let cancelled = false;
    Promise.all([
      client.aiSettings().catch(() => ({} as Record<string, unknown>)),
      client.coreWorkspace().catch(() => ({ path: "" })),
    ])
      .then(([snapshot, workspace]) => {
        if (cancelled) {
          return;
        }
        setWorkspacePath(typeof workspace.path === "string" ? workspace.path : "");
        const modelSnapshot = normalizeModelsSnapshot(snapshot.models);
        setModels(modelSnapshot.savedModels);
        setActiveModelId(modelSnapshot.activeModelId);
        const personaSnapshot = parsePersonas(snapshot.personas);
        setPersonas(personaSnapshot.personas);
        setActivePersonaId(personaSnapshot.activeAiId);
        setActivePetId(personaSnapshot.activePetId);
        const chat = (snapshot.chat ?? {}) as Record<string, unknown>;
        setRunMode(chat.runMode === "manual" || chat.runMode === "auto" ? chat.runMode : "allowlist");
        // Batch 5 / Model-1：先取当前模型自己的力度，没有再回落顶层全局默认值。
        const fallbackEffort = parseThinkingEffort(modelSnapshot.thinkingEffort) ?? "medium";
        const activeEntry = modelSnapshot.savedModels.find(
          (model) => model.id === modelSnapshot.activeModelId,
        );
        setThinkingEffort(thinkingEffortForModel(activeEntry, fallbackEffort));
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [client]);

  useEffect(() => {
    const refresh = () => {
      client?.postJson("/api/agent/chat0/network-refresh").catch(() => {});
    };
    const off = window.lunac?.onWindowVisibility?.((payload) => {
      if (payload.kind === "chat" && !payload.visible) {
        refresh();
      }
      // 窗口重新聚焦：静默探一次本地源码仓库（去重后最多弹一条提醒）。
      if (payload.kind === "chat" && payload.visible) {
        selfUpdateCheckRef.current();
      }
    });
    return () => {
      off?.();
      // Destroyed/hidden AI surface: let the agent rebuild HTTP clients and
      // re-resolve DNS on its next request instead of restarting all of Lunac.
      refresh();
    };
  }, [client]);

  /**
   * 模块 5：消费 Launcher 交接过来的预填内容（文字 + 附件）。
   *
   * 只预填、绝不自动发送：文字追加进 composer 输入框，路径转成 `InputAttachment`
   * （图片用 `readLocalImagePreview` 出缩略图）并去重后进附件条。
   */
  const applyChatPrefill = useCallback((payload: { text?: string; files?: string[] }) => {
    const text = typeof payload.text === "string" ? payload.text : "";
    const files = Array.isArray(payload.files)
      ? payload.files.filter((entry): entry is string => typeof entry === "string")
      : [];
    if (text.trim()) {
      setValue((current) => {
        const trimmed = text.trim();
        return current.trim() ? `${current}\n${trimmed}` : trimmed;
      });
    }
    if (files.length > 0) {
      void attachmentsFromPaths(files).then((added) => {
        if (added.length === 0) {
          return;
        }
        setAttachments((current) => {
          const seen = new Set(current.map((item) => item.path));
          return [...current, ...added.filter((item) => !seen.has(item.path))];
        });
      });
    }
  }, []);

  useEffect(() => {
    let cancelled = false;
    // 冷启动路径：Chat 窗口刚挂载时把主进程暂存的那一份拉取并消费一次。
    const pending = window.lunac?.consumeChatPrefill?.();
    if (pending && typeof pending.then === "function") {
      pending
        .then((payload) => {
          if (cancelled || !payload) {
            return;
          }
          applyChatPrefill(payload);
        })
        .catch(() => {});
    }
    // 热路径：Chat 窗口已存在时主进程直接 `webContents.send`。
    const off = window.lunac?.onChatPrefill?.((payload) => applyChatPrefill(payload));
    return () => {
      cancelled = true;
      off?.();
    };
  }, [applyChatPrefill]);

  useEffect(() => {
    if (!client) {
      return;
    }
    let cancelled = false;
    // The daemon is the only authority on what is actually live. A renderer    // reload while an agent keeps streaming left `runningSessionIds` empty, and
    // `sessionsFromHistoryList` (correctly) refuses to trust a stored `running`
    // — so the genuinely running conversation fell back to 静默中.
    const liveSlots = client
      .agentSlots()
      .then((res) =>
        new Set(
          (Array.isArray(res.slots) ? res.slots : [])
            .filter((item) => item && item.running)
            .map((item) => String(item.slot)),
        ),
      )
      .catch(() => new Set<string>());
    liveSlots
      .then(async (runningSlots) => ({
        runningSlots,
        res: await client.chatHistoryList(),
      }))
      .then(({ runningSlots, res }) => {
        if (cancelled || !Array.isArray(res.sessions)) {
          return;
        }
        const liveIds = res.sessions
          .filter((item) => runningSlots.has(String(item.slot ?? "")))
          .map((item, index) => String(item.id ?? `session-${index}`));
        if (liveIds.length > 0) {
          const merged = [
            ...runningSessionIdsRef.current,
            ...liveIds.filter((id) => !runningSessionIdsRef.current.includes(id)),
          ];
          runningSessionIdsRef.current = merged;
          setRunningSessionIds(merged);
        }
        const mapped: ChatSessionMeta[] = sessionsFromHistoryList(
          res.sessions as Array<Record<string, unknown>>,
          runningSessionIdsRef.current,
        );
        // The first history entry is auto-selected on mount only; after that the
        // user's own conversation owns the active slot.
        const firstId = !boundAnyRef.current ? (mapped[0]?.id ?? "") : "";
        for (const session of mapped) {
          const reserved = [...sessionBySlotRef.current.values()].includes(session.slot);
          if (slotBySessionRef.current.has(session.id) || reserved) {
            continue;
          }
          if (session.id === firstId) {
            bindSessionSlot(session.id, session.slot);
            boundAnyRef.current = true;
          } else {
            slotBySessionRef.current.set(session.id, session.slot);
          }
        }
        setSessions(mapped);
        if (mapped.length > 0) {
          // Opening a persisted session on `chat0` on mount is safe; once a
          // conversation is bound, the mapping above is authoritative.
          const first = mapped[0].id;
          setActiveSessionId((prev) => {
            if (prev !== "main") {
              return prev;
            }
            // 同步 ref：随后的事件路由按 ref 判定「是否当前会话」。
            activeSessionIdRef.current = first;
            return first;
          });
          // Selecting it is not enough: without this the newest conversation
          // opened on an empty transcript after every restart.
          restoreSessionTurnsRef.current?.(first, false);
          // Only the first session used to be rehydrated, so every other
          // conversation kept an empty transcript — and with it an empty file
          // list in the Preview `会话` tab. Warm the rest too, two at a time so
          // a long history cannot flood the daemon at launch.
          const pending = mapped.slice(1).map((session) => session.id);
          const pump = () => {
            const next = pending.shift();
            if (!next) {
              return;
            }
            restoreSessionTurnsRef.current?.(next, true);
            window.setTimeout(pump, RESTORE_STAGGER_MS);
          };
          for (let lane = 0; lane < RESTORE_LANES; lane += 1) {
            window.setTimeout(pump, RESTORE_STAGGER_MS * (lane + 1));
          }
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [bindSessionSlot, client]);

  useEffect(() => {
    let buffer = "";
    let timer: number | null = null;
    // The benchmark stream is its own agent, never the active conversation.
    const benchmarkId = BENCHMARK_SESSION_ID;
    const flush = () => {
      const delta = buffer;
      buffer = "";
      timer = null;
      if (!delta) {
        return;
      }
      setSessionTurns(benchmarkId, (current) => {
        const last = current[current.length - 1];
        if (last && !last.completed) {
          return [
            ...current.slice(0, -1),
            { ...last, revision: last.revision + 1, answer: last.answer + delta },
          ];
        }
        return [...current, { id: "benchmark", revision: 0, answer: delta }];
      });
    };
    const off = window.lunac?.onBenchmarkStream((delta) => {
      setAuxRunningIds((current) =>
        current.includes(benchmarkId) ? current : [...current, benchmarkId],
      );
      buffer += delta;
      if (timer === null) {
        timer = window.setTimeout(flush, 60);
      }
    });
    return () => {
      off?.();
      if (timer !== null) {
        window.clearTimeout(timer);
      }
      setAuxRunningIds((current) => current.filter((item) => item !== benchmarkId));
    };
  }, [setSessionTurns]);

  /**
   * Session bookkeeping hook for the socket effect: `touch` upserts the live
   * session, `turn` additionally refreshes the persisted `chat.db` history.
   */
  const sessionSyncRef = useRef<SessionSync | null>(null);
  const handleAgentEventRef = useRef<(slot: string, ev: Record<string, unknown>) => void>(
    () => {},
  );
  useEffect(() => {
    if (!handshake || typeof WebSocket === "undefined") {
      return;
    }
    // Reconnect every slot that is currently bound to a session.
    const bound = new Set<string>(slotBySessionRef.current.values());
    for (const id of [...runningSessionIds, activeSessionId]) {
      const slot = slotBySessionRef.current.get(id);
      if (slot) {
        bound.add(slot);
      }
    }
    for (const slot of bound) {
      openSlotSocket(slot);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [handshake, openSlotSocket]);

  /**
   * Applies one ordered event queue to the transcript of `sessionId`. The queue
   * is passed in so a slot's frames can never drain into another slot.
   */
  const drainAgentEvents = useCallback(
    (sessionId: string, queue: Record<string, unknown>[]) => {
      while (queue.length > 0) {
        const ev = queue.shift()!;
        const patch = agentEventPatch(ev);
        if (!patch) {
          continue;
        }
        setSessionTurns(sessionId, (current) => {
          const last = current[current.length - 1];
          if (patch.completed) {
            const note = legacyTextDelta(ev);
            const answersStreamed = Boolean(last && last.answer.trim());
            const failed =
              ev.type === "error" ||
              (Object.prototype.hasOwnProperty.call(ev, "subtype") &&
                ev.subtype !== "success" &&
                ev.subtype !== "paused" &&
                ev.subtype !== "interrupted");
            const classified = failed
              ? classifyChatError(
                  typeof ev.result === "string" && ev.result.trim()
                    ? ev.result
                    : typeof ev.error === "string" && ev.error.trim()
                      ? ev.error
                      : "请求未完成",
                )
              : undefined;
            const terminalReason = terminalReasonFromAgentEvent(ev, Boolean(classified));
            if (!last) {
              return current;
            }
            // `patch.text` also carries the answer when the daemon sends one
            // `assistant` frame that ends the turn: without it the terminal
            // branch overwrote the reply with `""` whenever nothing streamed.
            const answer = answersStreamed
              ? last.answer
              : (patch.text ?? patch.result ?? note ?? last.answer);
            thinkingStartedRef.current.delete(sessionId);
            return [
              ...current.slice(0, -1),
              {
                ...last,
                revision: last.revision + 1,
                answer,
                completed: true,
                terminalReason,
                actions: last.actions?.map((action) =>
                  action.status === "running"
                    ? { ...action, status: action.isError ? "error" : "done" }
                    : action,
                ),
                timelineSteps: last.timelineSteps?.map((step) =>
                  step.kind === "action"
                    ? {
                        ...step,
                        action: {
                          ...step.action,
                          status: step.action.isError ? "error" : "done",
                        },
                      }
                    : step,
                ),
                error: classified ?? last.error,
              },
            ];
          }
          if (!last) {
            return current;
          }
          const next: ChatTurn = { ...last, revision: last.revision + 1 };
          let timelineSteps = last.timelineSteps;
          if (patch.text) {
            next.answer = appendStreamedText(last.answer, patch.text);
          }
          if (patch.thinking) {
            next.thinking = (last.thinking ?? "") + patch.thinking;
            const startedAt = thinkingStartedRef.current.get(sessionId) ?? Date.now();
            thinkingStartedRef.current.set(sessionId, startedAt);
            // Only carry forward a positive duration when the tail step itself
            // is the open thinking burst; never leak an older burst's duration
            // across a tool action into a brand-new thinking burst.
            const tailStep = timelineSteps?.[timelineSteps.length - 1];
            const carriedDuration =
              tailStep && tailStep.kind === "thinking" && (tailStep.durationMs ?? 0) > 0
                ? tailStep.durationMs
                : undefined;
            timelineSteps = appendTimelineThinking(
              timelineSteps,
              patch.thinking,
              Math.max(carriedDuration ?? 0, Date.now() - startedAt),
            );
          }
          if (patch.result && !next.answer?.trim()) {
            next.answer = patch.result;
          }
          // A tool call closes the reasoning burst. Text accumulated BEFORE the
          // call is process commentary, never the final answer: demote it into
          // a `step_note` and clear the `final_answer` buffer.
          if (eventHasToolUse(ev)) {
            thinkingStartedRef.current.delete(sessionId);
            const demoted = demoteFinalAnswerToStepNote(timelineSteps, next.answer ?? "");
            timelineSteps = demoted.steps;
            next.answer = demoted.answer;
          }
          const incomingActions = patch.actions ?? [];
          if (incomingActions.length > 0) {
            next.actions = mergeChatActions(last.actions, incomingActions);
            for (const actionPatch of incomingActions) {
              const mergedAction = next.actions.find((action) => action.id === actionPatch.id);
              if (mergedAction) {
                timelineSteps = upsertTimelineAction(timelineSteps, mergedAction);
              }
            }
          }
          // `Write` / `Edit` / `ApplyPatch` land in the same `turn.files` the
          // transcript, the Preview `会话` tab and `chat.db` all read.
          const changes = fileChangesForTurn(ev);
          if (changes.length > 0) {
            turnFileTouchedRef.current.add(sessionId);
            next.files = mergeChangedFiles(last.files, changes);
            for (const change of changes) {
              const key = change.path.replace(/\\/g, "/").toLowerCase();
              const row = next.files.find(
                (file) => file.path.replace(/\\/g, "/").toLowerCase() === key,
              );
              timelineSteps = appendTimelineFileChange(timelineSteps, row ?? change);
            }
          }
          if (timelineSteps && timelineSteps.length > 0) {
            next.timelineSteps = timelineSteps;
          }
          if (patch.text || patch.thinking || (patch.actions?.length ?? 0) > 0) {
            scheduleMidTurnSave(sessionId);
          }
          return [...current.slice(0, -1), next];
        });
      }
    },
    [setSessionTurns, scheduleMidTurnSave],
  );

  /**
   * 模块 5：把 `system:init` 下发的生效内核写到该会话最新一回合上，并返回
   * 「本轮与上一轮不同」——只有真的换了档才提醒用户。
   *
   * 首轮没有可比基线时不算切档：新会话第一次 `system:init` 只是把偏好兑现，
   * 弹一条「已切换至 …」会让每次开新对话都刷一次噪音提示。
   */
  const applyCoreProfileToLatestTurn = useCallback(
    (
      sessionId: string,
      effective: CoreModeEffective,
      toolCount?: number,
    ): boolean => {
      let switched = false;
      setSessionTurns(sessionId, (current) => {
        const last = current[current.length - 1];
        if (!last) {
          return current;
        }
        // 上一轮实际生效的内核（跳过本轮自己）；没有基线就不提醒。
        let previous: CoreModeEffective | undefined;
        for (let position = current.length - 2; position >= 0; position -= 1) {
          if (current[position].toolProfile) {
            previous = current[position].toolProfile;
            break;
          }
        }
        const baseline = previous;
        switched = Boolean(baseline) && baseline !== effective;
        const next: ChatTurn = {
          ...last,
          toolProfile: effective,
          toolCount: toolCount ?? last.toolCount,
          modeSwitchedFrom: switched ? baseline : undefined,
        };
        return [...current.slice(0, -1), next];
      });
      return switched;
    },
    [setSessionTurns],
  );

  /**
   * 模块 5：切换提醒——独立胶囊 1.5s 柔和脉冲 + 顶部 2.5s 自动消失轻提示。
   * 计时器集中在这里，连续两轮切档时后一次提醒会重置前一次。
   */
  const flashCoreSwitch = useCallback(
    (effective: CoreModeEffective, toolCount?: number) => {
      setCoreSwitched(true);
      setCoreSwitchNotice(coreSwitchNoticeText(effective, toolCount));
      if (coreSwitchTimerRef.current !== null) {
        window.clearTimeout(coreSwitchTimerRef.current);
      }
      coreSwitchTimerRef.current = window.setTimeout(() => {
        setCoreSwitched(false);
        setCoreSwitchNotice("");
        coreSwitchTimerRef.current = null;
      }, CORE_SWITCH_NOTICE_MS);
    },
    [],
  );

  /**
   * Routes one frame of `slot` to the session bound to that slot. `chat0`
   * events therefore never touch `chat1`'s transcript, its running flag or its
   * approval dock.
   */
  handleAgentEventRef.current = (slot, ev) => {
    const sessionId =
      sessionBySlotRef.current.get(slot) ?? (slot === "chat0" ? activeSessionIdRef.current : "");
    if (!sessionId) {
      return;
    }
    // The user pressed 停止 for this conversation: everything still in flight is
    // a leftover. Dropping it here (before the transcript queue) is what makes
    // the stream actually stop; the terminal frame of a killed process never
    // arrives, so waiting for one left the bubble streaming forever.
    if (stoppedSessionIdsRef.current.has(sessionId)) {
      // Stays set until the user sends the next prompt: a late `result` frame
      // from the killed process must not reopen the stream either.
      return;
    }
    const isActive = sessionId === activeSessionIdRef.current;
    if (isActive) {
      // The backend's `usage_delta` uses the short `{in,out,read,create}` shape;
      // expand it before the generic token counter reads long field names.
      setTokenUsage((current) => tokenUsageFromEvent(canonicalUsageEvent(ev), current));
      // 调用工具时自动拉出预览工作区：ComputerUse / WebBrowser 切计算机会话，
      // TerminalStart 切终端，文件编辑工具切文件树。本轮用户手动收起过就不再弹。
      for (const toolName of toolNamesForTurn(ev)) {
        const surface = previewSurfaceForTool(toolName);
        if (!surface) {
          continue;
        }
        if (surface === "files") {
          const changes = fileChangesForTurn(ev);
          autoOpenPreviewRef.current?.(surface, changes[changes.length - 1]?.path);
        } else {
          autoOpenPreviewRef.current?.(surface);
        }
        break;
      }
    }
    // Routing tier + top-level tool count from `system:init`. Kept for every
    // slot, like the prompt-side character counts below.
    const initProfile = toolProfileFromAgentEvent(ev);
    if (initProfile) {
      setToolProfiles((current) => {
        const previous = current[sessionId] ?? {};
        return {
          ...current,
          [sessionId]: {
            toolProfile: initProfile.toolProfile ?? previous.toolProfile,
            toolCount: initProfile.toolCount ?? previous.toolCount,
          },
        };
      });
      // 模块 5：后端实时下发的 `tool_profile` 是唯一权威。把它记到当前回合上，
      // 与上一轮比较后给出切换提醒（提示条 + 胶囊脉冲 + 顶部轻提示）。
      const effective = coreModeFromToolProfile(initProfile.toolProfile);
      const toolCount = initProfile.toolCount;
      if (effective) {
        // `setSessionTurns` reads the mirror synchronously, so the returned
        // boolean is already resolved when the patch has been applied.
        const switched = applyCoreProfileToLatestTurn(sessionId, effective, toolCount);
        if (switched && sessionId === activeSessionIdRef.current) {
          flashCoreSwitch(effective, toolCount);
        }
      }
    }
    // Prompt-side byte counts of the `system` / `init` frame: real evidence for
    // two of the 上下文构成 buckets. Captured for every slot, not only the
    // active one, so switching conversations does not blank the composition.
    const initChars = contextCharsFromAgentEvent(ev);
    if (initChars.systemPromptChars || initChars.toolSchemaChars) {
      setContextChars((current) => ({
        systemPromptChars: initChars.systemPromptChars ?? current.systemPromptChars,
        toolSchemaChars: initChars.toolSchemaChars ?? current.toolSchemaChars,
      }));
    }
    // Every usage-bearing frame updates the full breakdown of this session's
    // newest turn, whichever slot it arrived on.
    mergeTurnUsageIntoLatest(sessionId, ev);
    const advisory = advisoryFromAgentEvent(ev);
    if (advisory) {
      advisoryStore.push(advisory);
    }
    if (ev.type === "control_request") {
      const approval = approvalRequestFromControl(ev);
      if (approval) {
        approval.slot = slot;
        // Auto mode auto-approves ordinary requests, but R4 AskAlways
        // (`force_user_confirmation`) must still reach the user.
        if (
          runModeRef.current === "auto" &&
          approval.kind === "tool" &&
          !approval.forceUserConfirmation
        ) {
          respondToApprovalRef.current?.(approval.id, "allow", undefined, slot);
          setSessionRunning(sessionId, true);
          return;
        }
        if (isActive) {
          setApprovalRequests((current) =>
            current.some((item) => item.id === approval.id) ? current : [...current, approval],
          );
        }
      }
      setSessionRunning(sessionId, true);
      return;
    }
    // The patch is applied in order by a per-session queue so deltas that
    // arrive before the optimistic turn commits still land on the right turn.
    const queue = eventQueuesRef.current.get(sessionId) ?? [];
    eventQueuesRef.current.set(sessionId, queue);
    queue.push(ev);
    drainAgentEvents(sessionId, queue);
    // `agentEventPatch` already reports `done` for `result` / `turn_end`, so a
    // terminal frame is detected even when it arrives with an unusual `type`.
    const terminalPatch = agentEventPatch(ev);
    const latestTurnJustCompleted = Boolean(terminalPatch?.done);
    if (isTerminalAgentEvent(ev) || latestTurnJustCompleted) {
      // Pause / exit / error frames have no transcript patch of their own, so
      // close the open turn here with its explicit terminal reason. The normal
      // `result` path already completed it; `finalizeTurn` then does nothing.
      finalizeTurn(
        sessionId,
        terminalReasonFromAgentEvent(ev, Boolean(terminalPatch?.failed)),
      );
      // Turn telemetry is stamped exactly once, on the first terminal frame.
      stampTurnTelemetry(sessionId, ev);
      setSessionRunning(sessionId, false);
      // 每轮 Agent 正常结束：本轮改过文件（或正处于源码工作区）才静默探一次源码
      // 更新，命中新提交就往 AI 通知中心推一条去重提醒。
      if (turnFileTouchedRef.current.delete(sessionId)) {
        selfUpdateCheckRef.current();
      }
      // Session bookkeeping lives in a ref so the socket effect can stay
      // mounted on the handshake alone.
      sessionSyncRef.current?.(sessionId, { status: "completed", activity: "idle" }, "turn");
      return;
    }
    // A trailing frame after completion must never flip a finished session
    // back to `运行中`.
    if (!runningSessionIdsRef.current.includes(sessionId)) {
      return;
    }
    if (ev.type === "thinking" || ev.type === "thinking_delta") {
      sessionSyncRef.current?.(sessionId, { status: "running", activity: "thinking" }, "event");
    } else if (ev.type === "tool_use" || ev.type === "tool_result") {
      sessionSyncRef.current?.(
        sessionId,
        {
          status: "running",
          activity: ev.type === "tool_use" ? "editing" : "running_cmd",
        },
        "event",
      );
    }
  };

  useEffect(() => {
    return setChatTodoSink((next) => setTodos([...next]));
  }, []);

  /**
   * Upserts the session the user is currently typing into, so the sidebar lists
   * it from the first keystroke instead of waiting for a persisted history.
   */
  const touchSession = useCallback(
    (
      sessionId: string,
      patch: Partial<Pick<ChatSessionMeta, "title" | "status" | "workspace">> & {
        activity?: ChatSessionMeta["activity"];
        modifiedFiles?: string[];
        messageCount?: number;
      },
    ) => {
      setSessions((current) =>
        upsertSessionMeta(current, {
          ...patch,
          id: sessionId,
          workspace: patch.workspace ?? workspacePath ?? "",
        }),
      );
    },
    [workspacePath],
  );

  /**
   * `chat.db` is the source of truth for the history sidebar; refresh it after
   * every turn so a session never disappears when the window reloads.
   */
  const refreshHistory = useCallback(() => {
    client
      ?.chatHistoryList()
      .then((res) => {
        if (!Array.isArray(res.sessions)) {
          return;
        }
        // `chat.db` may still say `running` for a session this window already
        // finished (the daemon only flips that row when it observes `result`).
        // Only sessions actually streaming here keep the live status.
        const mapped = sessionsFromHistoryList(res.sessions, runningSessionIdsRef.current);
        setSessions((current) => {
          // Keep the live (unsaved) session visible while it is still running.
          // A live row is dropped as soon as `chat.db` returns the same id OR
          // the same slot: the daemon's own `chat0-<ts>` twin of a running
          // session used to show up a second time as `静默中`.
          const persistedIds = new Set(mapped.map((item) => item.id));
          const persistedSlots = new Set(mapped.map((item) => item.slot).filter(Boolean));
          const live = current.filter(
            (session) =>
              session.status === "running" &&
              !persistedIds.has(session.id) &&
              !persistedSlots.has(session.slot),
          );
          return [...live, ...mapped];
        });
      })
      .catch(() => {});
  }, [client]);

  /**
   * M8: per-turn history actions. The callbacks only exist while the active
   * session is idle; a running turn must never offer a rewind/fork.
   */
  const handleRewindTurn = useCallback((turn: number) => {
    setRewindTarget({ sessionId: activeSessionIdRef.current, turn });
  }, []);

  const handleForkTurn = useCallback(
    (turn: number) => {
      const sourceId = activeSessionIdRef.current;
      if (!client || !sourceId || sourceId === "main") {
        return;
      }
      client
        .forkSession(sourceId, { turn })
        .then((result) => {
          // The daemon persisted the fork; refresh the sidebar first so the new
          // row exists, then switch to it and restore its transcript.
          refreshHistory();
          activeSessionIdRef.current = result.sessionId;
          setActiveSessionId(result.sessionId);
          setSidebarOpen(true);
          restoreSessionTurnsRef.current?.(result.sessionId, true);
          pushAdvisory({
            id: `session:fork:${result.sessionId}`,
            categoryKey: `session:fork:${result.sessionId}`,
            dedupKey: `session:fork:${result.sessionId}`,
            severity: "info",
            title: `已从第 ${turn} 轮创建新分支会话`,
            detail: "新分支拥有独立的对话与文件快照，原会话保持不变。",
          });
        })
        .catch((error: unknown) => pushClassifiedError("分支未创建", error));
    },
    [client, pushAdvisory, pushClassifiedError, refreshHistory],
  );

  /**
   * Rewind succeeded: reload the active transcript (chat modes) and refresh
   * the persisted session list so the sidebar / workspace file list match the
   * restored state. The pre-rewind backup path is kept in technical details —
   * main-surface copy stays free of local paths.
   */
  const handleRewindConfirmed = useCallback(
    (result: RewindSessionResult) => {
      const target = rewindTarget;
      const sessionId = target?.sessionId ?? activeSessionIdRef.current;
      const includesChat = result.mode === "chat_only" || result.mode === "both";
      if (includesChat && sessionId) {
        writeTurns((current) => ({ ...current, [sessionId]: [] }));
        restoreSessionTurnsRef.current?.(sessionId, false);
      }
      refreshHistory();
      const title =
        result.mode === "files_only"
          ? "文件已恢复到该轮"
          : result.mode === "chat_only"
            ? "对话已回滚到该轮"
            : "对话与文件已回滚到该轮";
      const restored =
        result.mode === "chat_only"
          ? `已移除 ${result.preview?.chat?.messagesRemoved ?? 0} 条对话消息。`
          : result.mode === "files_only"
            ? `已恢复 ${result.filesRestored} 个文件。`
            : `已恢复 ${result.filesRestored} 个文件，并移除 ${
                result.preview?.chat?.messagesRemoved ?? 0
              } 条对话消息。`;
      pushAdvisory({
        id: `session:rewind:${sessionId}:${result.turn}`,
        categoryKey: `session:rewind:${sessionId}`,
        dedupKey: `session:rewind:${sessionId}:${result.turn}:${result.rewind_restore_ms}`,
        severity: "info",
        title,
        detail: result.preRewindBackup
          ? `${restored} 回滚前的状态已另存为保护快照。`
          : restored,
        technicalDetails: result.preRewindBackup
          ? `保护快照：${result.preRewindBackup}`
          : undefined,
      });
    },
    [pushAdvisory, refreshHistory, rewindTarget, writeTurns],
  );

  const turnHistoryActions = useMemo(
    () =>
      running
        ? {}
        : {
            onRewindTurn: handleRewindTurn,
            onForkTurn: handleForkTurn,
          },
    [handleForkTurn, handleRewindTurn, running],
  );

  useEffect(() => {
    sessionSyncRef.current = (sessionId, patch, reason) => {
      touchSession(sessionId, patch);
      if (reason === "turn") {
        // The assistant just finished: write the whole turn list (question,
        // answer, thinking, tool cards, files, attachments) to `chat.db`.
        persistSessionTurns(sessionId);
        refreshHistory();
      }
    };
    return () => {
      sessionSyncRef.current = null;
    };
  }, [touchSession, refreshHistory, persistSessionTurns]);

  const send = useCallback(
    (text: string) => {
      /**
       * A brand-new chat starts on the placeholder id `main`. The daemon
       * persists under whatever id it is given, so `main` would collide with
       * the placeholder row and produce a second `chat0-<ts>` twin: mint a real
       * unique id before the very first send instead.
       */
      let targetSessionId = activeSessionId;
      if (!targetSessionId || targetSessionId === "main") {
        targetSessionId = `session-${Date.now()}-${++sessionSeqRef.current}`;
        // 同步 ref：紧跟其后的 `openSlotSocket` / `handleAgentEvent` 用的是 ref，
        // 只 setState 会让本轮的 slot 绑定与事件路由读到上一个会话 id。
        activeSessionIdRef.current = targetSessionId;
        setActiveSessionId(targetSessionId);
        setSidebarOpen(true);
      }
      const turnAttachments = turnAttachmentsFromInput(attachmentsRef.current);
      const composed = withAttachmentContext(text, attachmentsRef.current);
      // 批次 3 / Quote-1：内联 `[[ref]]…[[/ref]]` 令牌只服务于气泡里的 `@` 芯片，
      // 发给模型前必须展开成可读引用（`> [引用] 原文`），绝不丢引用原文，
      // 也绝不把裸标签交给模型。用户气泡仍用未展开的 `text`。
      const prompt = promptTextWithInlineReferences(composed).trim();
      if (!prompt) {
        return;
      }
      // A new turn resets "the user folded the preview away", so工具调用 can pull
      // it out again. Same round only: this is the only place it clears.
      previewDismissedRef.current = false;
      const local = resolveLocalSlashCommand(prompt, { turnId: `turn-${Date.now()}` });
      if (local.handled) {
        setValue(local.composer);
        switch (local.action.kind) {
          case "new":
            startNewSession();
            return;
          case "clear":
            return;
          case "help":
            setSessionTurns(targetSessionId, (current) => [
              ...current,
              buildHelpTurn(`help-${Date.now()}`),
            ]);
            return;
          case "sessions":
            setSidebarOpen(true);
            return;
          case "undo":
            setSessionTurns(targetSessionId, (current) => {
              let index = -1;
              for (let position = current.length - 1; position >= 0; position -= 1) {
                if (current[position].user) {
                  index = position;
                  break;
                }
              }
              return index < 0 ? current : current.slice(0, index);
            });
            return;
          case "mode":
            handleRunMode(local.action.mode);
            setSessionTurns(targetSessionId, (current) => [
              ...current,
              localNoteTurn(slashOutcomeNote(local.action)),
            ]);
            return;
          case "think":
            handleEffort(local.action.effort);
            setSessionTurns(targetSessionId, (current) => [
              ...current,
              localNoteTurn(slashOutcomeNote(local.action)),
            ]);
            return;
          case "compact":
            break;
        }
      }
      setSessionTurns(targetSessionId, (current) => [
        ...current,
        {
          id: `turn-${Date.now()}`,
          revision: 0,
          // The bubble shows the user's own words; attachments render above it.
          user: text.trim() || prompt,
          attachments: turnAttachments.length > 0 ? turnAttachments : undefined,
          answer: "",
          timelineSteps: [],
          completed: false,
          // Turn telemetry: the elapsed time and tok/s are stamped when the
          // terminal frame arrives, never on the optimistic turn.
          startedAtMs: Date.now(),
          // 模块 5：先把当前生效内核记在回合上；`system:init` 到达后会以
          // 实时下发的 `tool_profile` 覆盖，并据此判断是否发生了切档。
          toolProfile: activeCoreMode,
          toolCount: toolProfiles[activeSessionId]?.toolCount,
        },
      ]);
      setValue("");
      setAttachments([]);
      // Persist the outgoing question immediately: the row must exist in
      // `chat.db` even if the app is closed before the answer arrives.
      persistSessionTurns(targetSessionId, [
        ...(turnsBySessionRef.current[targetSessionId] ?? []),
      ]);
      // The slot bound to this conversation; never a hardcoded `chat0`, so a
      // second conversation streams on its own agent in parallel.
      const slot =
        slotForSession(targetSessionId) ||
        allocateNextChatSlot(slotBySessionRef.current.values());
      if (targetSessionId) {
        bindSessionSlot(targetSessionId, slot);
        boundAnyRef.current = true;
      }
      // The sidebar must show this session while the user is still on it.
      touchSession(targetSessionId, {
        title: prompt.replace(/\s+/g, " ").slice(0, 48),
        status: "running",
        workspace: workspacePath ?? undefined,
        modifiedFiles: activeModifiedFiles,
      });
      // A fresh prompt reopens the stream: the previous 停止 must not keep
      // discarding the frames of the new turn.
      stoppedSessionIdsRef.current.delete(targetSessionId);
      setSessionRunning(targetSessionId, true);
      openSlotSocket(slot);
      if (!client) {
        return;
      }
      setTodos([]);
      // If the previous turn was stopped/aborted before producing any reply,
      // the daemon subprocess was killed and its in-memory history is empty.
      // Carry that unanswered user instruction into the outgoing prompt so
      // follow-ups like "重试一下" never lose context.
      const priorTurns = turnsBySessionRef.current[targetSessionId] ?? [];
      const prevTurn = priorTurns.length >= 2 ? priorTurns[priorTurns.length - 2] : undefined;
      const carryStoppedPrompt =
        prevTurn &&
        (prevTurn.terminalReason === "stopped" || prevTurn.terminalReason === "error") &&
        !prevTurn.answer.trim() &&
        Boolean(prevTurn.user?.trim());
      const outgoingPrompt = carryStoppedPrompt
        ? `[上一轮用户指令被提前停止，尚未收到回复]\n${promptTextWithInlineReferences(prevTurn!.user!.trim())}\n\n[当前用户消息]\n${prompt}`
        : prompt;
      client
        .agentStart(slot)
        .catch(() => {})
        .finally(() => {
          client
            .agentSend(slot, {
              // The daemon must persist under THIS session id, otherwise it
              // invents its own `chat0-<ts>` row and the sidebar lists the same
              // conversation twice (`运行中` + `静默中`).
              sessionId: targetSessionId,
              // 模块 5：内核档位偏好作为可选字段透传（`auto` 时省略，由宿主选路）。
              core_mode: coreModeRef.current === "auto" ? undefined : coreModeRef.current,
              // 同一会话内切换 CleanCore / HeavyCore 时，后端带着原 sessionId
              // 重启该 slot 子进程并写入 LUNAC_TOOL_PROFILE，使选择真正生效。
              tool_profile: toolProfileForCoreMode(coreModeRef.current) || undefined,
              line: JSON.stringify({
                type: "user",
                message: { role: "user", content: outgoingPrompt },
              }),
            })
            .catch(() => setSessionRunning(targetSessionId, false));
        });
      refreshHistory();
    },
    [
      activeSessionId,
      activeCoreMode,
      activeModifiedFiles,
      bindSessionSlot,
      client,
      handleEffort,
      handleRunMode,
      openSlotSocket,
      persistSessionTurns,
      refreshHistory,
      setSessionRunning,
      setSessionTurns,
      slotForSession,
      startNewSession,
      touchSession,
      toolProfiles,
      workspacePath,
    ],
  );

  const respondToApproval = useCallback(
    (
      requestId: string,
      decision: "allow" | "deny",
      updatedInput?: Record<string, unknown>,
      slotOverride?: string,
    ) => {
      setApprovalRequests((current) => current.filter((item) => item.id !== requestId));
      // Resolving an approval drops its iOS banner immediately, so the header
      // capsule badge never counts a request the user already answered.
      advisoryStore.dismiss(`approval:${requestId}`);
      if (!client) {
        return;
      }
      // Field names follow `/api/agent/:slot/approval` in the daemon:
      // request_id + decision, with an optional updated_input payload.
      client
        .agentApproval(slotOverride || activeSlot || "chat0", {
          request_id: requestId,
          requestId,
          decision,
          behavior: decision,
          updated_input: updatedInput,
          updatedInput,
        } as unknown as AgentSendRequest)
        .catch(() => {
          setSessionTurns(activeSessionId, (current) => [
            ...current,
            localNoteTurn(decision === "allow" ? "审批提交失败，请重试。" : "拒绝未送达，请重试。"),
          ]);
        });
    },
    [activeSessionId, activeSlot, advisoryStore, client, setSessionTurns],
  );
  respondToApprovalRef.current = respondToApproval;

  const stop = useCallback(() => {
    // Only the active conversation is stopped; other slots keep streaming.
    const sessionId = activeSessionId;
    // `agentStop` kills the daemon process, but frames that were already on the
    // wire keep arriving. Marking the session first is what makes the stream
    // actually stop: `handleAgentEvent` drops every non-terminal frame of a
    // stopped session instead of appending it to the bubble.
    stoppedSessionIdsRef.current.add(sessionId);
    setSessionRunning(sessionId, false);
    // Frames queued for this session must not be replayed after the stop.
    eventQueuesRef.current.delete(sessionId);
    setApprovalRequests([]);
    // Close the turn on screen right away: the terminal frame never arrives when
    // the process is killed, so the bubble used to keep its streaming state.
    // `stopped` freezes the breathing dot in the same tick and folds the whole
    // timeline into its `已停止` summary row.
    finalizeTurn(sessionId, "stopped");
    touchSession(sessionId, { status: "completed", activity: "idle" });
    persistSessionTurns(sessionId);
    if (activeSlot) {
      client?.agentStop(activeSlot).catch(() => {});
    }
  }, [
    activeSessionId,
    activeSlot,
    client,
    finalizeTurn,
    persistSessionTurns,
    setSessionRunning,
    touchSession,
  ]);

  const retryLast = useCallback(() => {
    const last = [...turns].reverse().find((turn) => turn.user);
    if (last?.user) {
      send(last.user);
    }
  }, [turns, send]);

  /** The interrupted turn of the active conversation, if the daemon reported one. */
  const activeResumableRun = useMemo(() => {
    const session = sessions.find((item) => item.id === activeSessionId);
    const run = session?.resumableRun;
    if (!run) {
      return null;
    }
    // A bar dismissed from this window stays hidden for this run only.
    if (run.runId && dismissedRunIds.includes(run.runId)) {
      return null;
    }
    return run;
  }, [dismissedRunIds, activeSessionId, sessions]);

  /**
   * 「继续执行」: re-attach the run the restart cut off.
   *
   * `POST /api/agent/:slot/resume-run` restarts the slot with the run's journal
   * checkpoint, so the answer continues in the same conversation. When the
   * daemon holds no run id (nothing survived in the journal) the same click
   * falls back to a plain continue prompt on the last question — the turn is
   * never left as an empty 「已工作 · 2步」 answer.
   */
  const resumeInterruptedRun = useCallback(
    (run: ResumableRunInfo) => {
      if (!client || resumingRun) {
        return;
      }
      const slot = activeSlot || slotForSession(activeSessionId) || "chat0";
      setResumingRun(true);
      const runId = run.runId ?? "";
      const body: Record<string, unknown> = {
        session_id: activeSessionId,
        run_id: runId,
      };
      client
        .postJson(`/api/agent/${encodeURIComponent(slot)}/resume-run`, body)
        .then(() => {
          setResumingRun(false);
          setSessionRunning(activeSessionId, true);
        })
        .catch(() => {
          setResumingRun(false);
          // No journal row survived (or the slot refused): continue in place by
          // sending the resume instruction as the next turn of this session.
          const last = [...turns].reverse().find((turn) => turn.user);
          const step = run.lastStep?.trim() ?? "";
          const prompt = `[resume] 上次长命令因重启中断，请检查现场状态后继续完成。${
            step ? `最后一步：${step}` : ""
          }${last?.user ? `\n原指令：${last.user}` : ""}`;
          send(prompt);
        });
    },
    [activeSessionId, activeSlot, client, resumingRun, send, setSessionRunning, slotForSession, turns],
  );

  /** 「忽略」: hide the bar for this run without touching the transcript. */
  const dismissInterruptedRun = useCallback((run: ResumableRunInfo) => {
    const runId = run.runId ?? "";
    if (!runId) {
      return;
    }
    setDismissedRunIds((ids) => (ids.includes(runId) ? ids : [...ids, runId]));
  }, []);

  /**
   * 修复 2.7-A：收敛僵尸 `running` 行。
   *
   * 窗口隐藏期间主进程已经 `POST /api/agent/interrupt-active`，daemon 把进行中
   * 的回合落盘成 `interrupted`，但这个窗口里的转录还停在上次的流式状态：回合
   * 没完成、工具行还在转圈。这里把「不属于任何活着的 slot」的未完成回合一次性
   * 定格成「已中断」，未结束的工具行标成失败，界面不再假装它还在跑。
   * 基准测试会话（`benchmark`）不是对话槽位，永远跳过。
   */
  const settleZombieTurns = useCallback(() => {
    const live = new Set(runningSessionIdsRef.current);
    live.add(BENCHMARK_SESSION_ID);
    writeTurns((current) => {
      let changed = false;
      const next: Record<string, ChatTurn[]> = {};
      for (const [sessionId, list] of Object.entries(current)) {
        if (live.has(sessionId) || !list.some((turn) => !turn.completed)) {
          next[sessionId] = list;
          continue;
        }
        changed = true;
        next[sessionId] = list.map<ChatTurn>((turn) => {
          if (turn.completed) {
            return turn;
          }
          return {
            ...turn,
            completed: true,
            terminalReason: "exited",
            actions: turn.actions?.map((action) =>
              action.status === "running"
                ? { ...action, status: "error" as ChatActionStatus, isError: true }
                : action,
            ),
          };
        });
      }
      return changed ? next : current;
    });
  }, [writeTurns]);

  /**
   * 修复 2.7-A：断点自动续跑的边界。
   *
   * 只有「用户把 AI 插件窗口重新打开 / 切回来」这一条路径会调用它（见下面的
   * `onWindowVisibility` 订阅）；窗口没打开时后台绝不偷跑。命中条件严格：
   * 当前会话带着 daemon 的 `resumableRun`、状态是中断（不是真的还在跑），并且
   * 这个 runId 既没被用户「忽略」过、也没被自动续跑过。
   */
  const autoResumeInterrupted = useCallback(() => {
    if (!client || resumingRun) {
      return;
    }
    const session = sessions.find((item) => item.id === activeSessionId);
    const run = session?.resumableRun;
    if (!session || !run) {
      return;
    }
    if (session.status === "running" || session.status === "waiting_approval") {
      return;
    }
    const runId = run.runId || `${session.id}:${run.turn ?? 0}`;
    if (!runId || autoResumedRunIdsRef.current.has(runId)) {
      return;
    }
    if (dismissedRunIds.includes(runId)) {
      return;
    }
    autoResumedRunIdsRef.current.add(runId);
    resumeInterruptedRun(run);
  }, [activeSessionId, client, dismissedRunIds, resumingRun, resumeInterruptedRun, sessions]);

  useEffect(() => {
    const off = window.lunac?.onWindowVisibility?.((payload) => {
      if (payload.kind !== "chat" || !payload.visible) {
        return;
      }
      settleZombieTurns();
      autoResumeInterrupted();
    });
    return () => {
      off?.();
    };
  }, [autoResumeInterrupted, settleZombieTurns]);

  /**
   * Reads the current main transcript as the background note for a side turn.
   * Only the last few turns contribute (the side slot is a helper, not a copy of
   * the whole conversation) and unfinished answers are skipped so a streaming
   * main turn never leaks half a sentence into the side context.
   */
  const mainNoteRef = useRef<() => string>(() => "");
  mainNoteRef.current = () => {
    const turns = turnsBySessionRef.current[activeSessionIdRef.current] ?? [];
    return turns
      .filter((turn) => typeof turn.user === "string" && turn.user.trim().length > 0)
      .slice(-4)
      .map((turn) => {
        const question = (turn.user as string).trim().slice(0, 400);
        const finished = turn.completed !== false;
        const answer =
          finished && typeof turn.answer === "string" ? turn.answer.trim().slice(0, 400) : "";
        return `> 主对话：${question}${answer ? `\n> 回答：${answer}` : ""}`;
      })
      .join("\n");
  };

  useEffect(() => {
    sideController.setSender((text, meta) => {
      if (!client) {
        return false;
      }
      // 侧对话是主对话的旁支：绑定当前会话 id，让 daemon 把 `side` 槽挂到同一个
      // 会话上（`side` 不写入 chat.db，历史/记忆管线由主会话承载）。勾选「同步主
      // 上下文」时，把主对话最近的内容作为引用注记随本轮提问带上。
      const sessionId = activeSessionIdRef.current;
      const note = sideController.isSyncEnabled() ? mainNoteRef.current() : "";
      // Batch 13：侧对话选中的模型与附件以纯文本注记随本轮提问带给 `side` 槽，
      // payload 形状（`line` / `sessionId`）保持不变。
      const modelNote = meta?.modelId ? `[侧对话模型] ${meta.modelId}` : "";
      const attachmentNote =
        meta?.attachments && meta.attachments.length > 0
          ? `[附件] ${meta.attachments
              .map((file) => file.path || file.name)
              .filter(Boolean)
              .join("、")}`
          : "";
      const notes = [note, modelNote, attachmentNote].filter(Boolean).join("\n");
      const line = JSON.stringify({
        type: "user",
        message: {
          role: "user",
          content: notes ? `${text}\n\n${notes}` : text,
        },
      });
      sideController.syncContextNow();
      client
        .agentStart("side", sessionId ? { sessionId } : undefined)
        .catch(() => {})
        .finally(() => {
          client
            .agentSend("side", sessionId ? { line, sessionId } : { line })
            .catch(() => sideController.finish("（侧对话发送失败）"));
        });
      return true;
    });
    return () => sideController.setSender(null);
  }, [client, sideController]);

  useEffect(() => {
    if (!sideChatOpen || !handshake || typeof WebSocket === "undefined") {
      return;
    }
    // The side slot has its own socket and transcript: main chat events never
    // flow through here and side events never touch `turns`.
    const ws = new WebSocket(agentWsUrl(handshake, "side"));
    ws.onmessage = (event) => {
      try {
        const parsed = JSON.parse(String(event.data)) as Record<string, unknown>;
        const ev = (parsed.event as Record<string, unknown> | undefined) ?? parsed;
        // Live frames come in two shapes: the daemon's own envelope
        // (`type: "delta" / "result"`) and raw stream-json
        // (`type: "stream_event"` with `event.delta.text`, `assistant` with
        // `message.content[].text`, `result` with `result`).
        const inner = (ev.event as Record<string, unknown> | undefined) ?? ev;
        const block = (inner.delta as Record<string, unknown> | undefined) ?? {};
        const message = (inner.message as Record<string, unknown> | undefined) ?? {};
        const content = Array.isArray(message.content) ? message.content : [];
        const blockText = content
          .map((item) =>
            item && typeof item === "object" && (item as { type?: string }).type === "text"
              ? String((item as { text?: unknown }).text ?? "")
              : "",
          )
          .join("");
        const text =
          typeof ev.delta === "string"
            ? ev.delta
            : typeof block.text === "string"
              ? block.text
              : typeof ev.text === "string"
                ? ev.text
                : blockText;
        if (text) {
          sideController.receiveDelta(text);
        }
        if (ev.type === "result" || ev.type === "turn_end" || inner.type === "result") {
          sideController.finish(
            typeof ev.result === "string"
              ? ev.result
              : typeof inner.result === "string"
                ? inner.result
                : undefined,
          );
        }
      } catch {
        // ignore malformed frame
      }
    };
    return () => {
      ws.onmessage = null;
      ws.close();
    };
  }, [handshake, sideChatOpen, sideController]);

  useEffect(() => () => sideController.dispose(), [sideController]);

  return (
    <>
      <TurnHistoryActionsContext.Provider value={turnHistoryActions}>
      <ChatWindow
        sessionId={activeSessionId}
        sessions={displaySessions}
        activeSessionId={activeSessionId}
        // Every streaming conversation, so the `运行中` group stays accurate
        // while several slots run in parallel.
        runningSessionIds={[...runningSessionIds, ...auxRunningIds]}
        sidebarProps={{
          onNewSession: startNewSession,
          onSelectSession: selectSession,
          onDeleteSession: deleteSession,
          onOpenSettings: openAiSettings,
        }}
        turns={turns}
        value={value}
        onChange={setValue}
        onSend={send}
        onStop={stop}
        running={running}
        coreSwitchNotice={coreSwitchNotice}
        coreSwitched={coreSwitched}
        approvals={approvalRequests}
        onApproval={respondToApproval}
        todos={todos}
        onDismissTodos={() => setTodos([])}
        sidebarOpen={sidebarOpen}
        onSidebarOpenChange={setSidebarOpen}
        inputProps={{
          attachments,
          onAddAttachment: () => setFilePickerOpen(true),
          onRemoveAttachment: (id) =>
            setAttachments((current) =>
              current.filter((attachment) => (attachment.id ?? attachment.path) !== id),
            ),
          onAttachFiles: (added: InputAttachment[]) =>
            setAttachments((current) => {
              const seen = new Set(current.map((item) => item.path));
              return [...current, ...added.filter((item) => !seen.has(item.path))];
            }),
          personas,
          activePersonaId,
          onSelectPersona: handlePersona,
          models,
          activeModelId,
          onSelectModel: handleModel,
          thinkingEffort,
          onThinkingEffortChange: handleEffort,
          onModelThinkingEffortChange: handleModelThinkingEffort,
          runMode,
          onRunModeChange: handleRunMode,
          coreMode,
          onCoreModeChange: handleCoreMode,
          effectiveCoreMode: activeCoreMode,
          coreToolCount: toolProfiles[activeSessionId]?.toolCount,
          coreSwitched,
          tokenUsage,
          contextUsage: tokenUsage,
          usageDetails: {
            // Full breakdown of the newest turn: before this only `inputTokens`
            // and `durationMs` were passed, so output / reasoning / cache / cost
            // rows in the hover popover stayed at `—` forever.
            inputTokens: telemetry.inputTokens,
            outputTokens: telemetry.outputTokens,
            reasoningTokens: telemetry.reasoningTokens,
            cacheReadTokens: telemetry.cacheReadTokens,
            cacheCreationTokens: telemetry.cacheCreationTokens,
            cacheHitRatio: telemetry.cacheHitRatio,
            estimatedCost: telemetry.estimatedCost,
            durationMs: turns[turns.length - 1]?.durationMs,
          },
          onOpenContextTab: openContextTabInPreview,
          onOpenUsageSettings: () => {
            setAiSettingsTab("cost");
            setAiSettingsOpen(true);
          },
        }}
        searchItems={searchItems}
        onSearchSelect={onSearchSelect}
        advisoryStore={advisoryStore}
        onAskAi={(text) =>
          setValue((current) => (current.trim() ? `${current}\n${text}` : text))
        }
        onRetryError={retryLast}
        resumableRun={activeResumableRun}
        onResumeRun={resumeInterruptedRun}
        onDismissResumableRun={dismissInterruptedRun}
        resumingRun={resumingRun}
        onOpenFile={openCardInPreview}
        onOpenAttachmentFile={openAttachmentInPreview}
        onOpenReview={openReviewTabInPreview}
        onAllowAll={() => {
          for (const request of approvalRequestsRef.current) {
            respondToApproval(request.id, "allow");
          }
        }}
        onDenyAll={() => {
          for (const request of approvalRequestsRef.current) {
            respondToApproval(request.id, "deny");
          }
        }}
        onAllowAlways={(requestId: string) => {
          const request = approvalRequestsRef.current.find((item) => item.id === requestId);
          rememberApprovalPattern(request);
          respondToApproval(requestId, "allow");
        }}
        pinned={pinned}
        onTogglePin={togglePinned}
        onAddProject={() => setProjectPickerOpen(true)}
        onSideChatQuote={(selection: ChatSelection) =>
          openSideChatWithQuote(selection.excerpt)
        }
        previewOpen={previewOpen}
        onPreviewOpenChange={onPreviewOpenChange}
        preview={
          <PreviewHost
            modifiedFiles={activeModifiedFiles}
            focusPath={previewFocusPath}
            activeWorkspace={workspacePath}
            navigationTarget={previewNavigation}
            autoOpen={previewAutoOpen}
            externalPath={previewAttachment.path}
            externalRequestId={previewAttachment.nonce}
            projectRoot={workspacePath}
            sessionProjects={sessionProjects}
            loadDirectory={(path) => loadPickerEntries(path).then((listing) => listing.entries)}
            onSelectSession={selectSession}
            onOpenPicker={() => setFilePickerOpen(true)}
            onSwitchWorkspace={() => setProjectPickerOpen(true)}
            sideChat={{
              controller: sideController,
              onStop: () => client?.agentStop("side").catch(() => {}),
              onSync: () => sideController.syncContextNow(),
              onQuoteToMain: (text) =>
                setValue((current) => (current ? `${current}\n${text}` : text)),
              // Batch 13：侧对话自己选模型、自己带来源会话；模型列表与主对话同源，
              // 但切换只写进侧对话自己的 `modelId`，绝不动主对话模型。
              models: models.map((model) => ({ id: model.id, name: model.name })),
              defaultModelId: activeModelId,
              sourceSessionId: activeSessionId,
              sourceSessionTitle: activeSessionTitle,
              onJumpToSource: (id: string) => selectSession(id),
            }}
            sideChatRequest={sideChatRequest}
            context={contextTabInfo}
            contextTabRequest={contextTabRequest}
            reviewTabRequest={reviewTabRequest}
            reviewGroups={reviewTurnGroups}
            reviewFiles={reviewSessionFiles}
            reviewReadFile={readReviewFile}
            onOpenReviewFile={(path) => openCardInPreview(path)}
            sessionId={activeSessionId}
            onOpenFile={(path) => openCardInPreview(path)}
            onResolveWorktreeConflicts={(item) => send(worktreeConflictPrompt(item))}
          />
        }
        settingsView={
          aiSettingsOpen ? (
            <Suspense fallback={<WindowLoading />}>
              <AiSettingsHost
                client={client}
                onClose={() => {
                  setAiSettingsOpen(false);
                  setAiSettingsTab("model");
                }}
                initialTab={aiSettingsTab}
                models={models}
                activeModelId={activeModelId}
                onPersistModels={persistModels}
                personas={personas}
                activePersonaId={activePersonaId}
                activePetId={activePetId}
                onPersistPersonas={persistPersonas}
                onActivatePersona={activatePersona}
                onOpenSession={(sessionId) => {
                  // Batch 11：路线图「跳转原会话」——切到那条会话。
                  if (sessionId) {
                    selectSession(sessionId);
                    setAiSettingsOpen(false);
                  }
                }}
              />
            </Suspense>
          ) : null
        }
        onClose={() => window.lunac?.closeWindow("chat").catch(() => {})}
      />
      </TurnHistoryActionsContext.Provider>

      <TurnRewindModal
        key={rewindTarget ? `${rewindTarget.sessionId}:${rewindTarget.turn}` : "closed"}
        open={rewindTarget !== null}
        sessionId={rewindTarget?.sessionId ?? ""}
        turn={rewindTarget?.turn ?? 1}
        client={client}
        onClose={() => setRewindTarget(null)}
        onConfirmed={handleRewindConfirmed}
      />

      <FilePickerModal
        open={projectPickerOpen}
        title="添加项目"
        initialPath={workspacePath}
        quickPaths={workspacePath ? [{ label: "当前工作区", path: workspacePath }] : []}
        loadEntries={loadPickerEntries}
        multiSelect={false}
        allowFolders
        directoryMode
        onClose={() => setProjectPickerOpen(false)}
        onAttach={(entries) => {
          const target = entries.find((entry) => entry.isDir) ?? entries[0];
          if (target) {
            bindProject(target.path);
          }
        }}
      />

      <FilePickerModal
        open={filePickerOpen}
        initialPath={workspacePath}
        quickPaths={workspacePath ? [{ label: "工作区", path: workspacePath }] : []}
        loadEntries={loadPickerEntries}
        onClose={() => setFilePickerOpen(false)}
        onAttach={(entries) =>
          setAttachments((current) => {
            const seen = new Set(current.map((item) => item.path.toLowerCase()));
            const next = [...current];
            for (const entry of entries) {
              const key = entry.path.toLowerCase();
              if (seen.has(key)) {
                continue;
              }
              seen.add(key);
              next.push({ id: entry.path, path: entry.path, name: entry.name });
            }
            return next;
          })
        }
      />
    </>
  );
}

function PetHost() {
  const [pinned, setPinned] = useState(false);

  useEffect(() => {
    const bridge = window.lunac;
    if (!bridge?.isWindowPinned) {
      return;
    }
    let active = true;
    bridge
      .isWindowPinned("pet-console")
      .then((value) => {
        if (active) {
          setPinned(Boolean(value));
        }
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, []);

  const togglePinned = useCallback(() => {
    setPinned((current) => {
      const next = !current;
      void window.lunac
        ?.setWindowPinned?.("pet-console", next)
        ?.catch(() => undefined);
      return next;
    });
  }, []);

  return (
    <Suspense fallback={<WindowLoading />}>
      <PetConsole
        pinned={pinned}
        onTogglePin={togglePinned}
        onMinimize={() => {
          void window.lunac?.minimizeWindow?.("pet-console")?.catch(() => undefined);
        }}
        onClose={() => {
          void window.lunac?.closeWindow?.("pet-console")?.catch(() => undefined);
        }}
      />
    </Suspense>
  );
}

interface PreviewHostProps {
  modifiedFiles?: readonly string[];
  /** Bug 10: newest file touched by an AI tool; shown right after a write. */
  focusPath?: string;
  /** Active workspace root for out-of-workspace prompt decisions. */
  activeWorkspace?: string;
  /** Wave 5.3 typed card navigation (file / directory / symbol / command / url). */
  navigationTarget?: (CardTarget & { nonce: number }) | null;
  /**
   * 调用工具时自动拉出预览工作区: the surface a tool call asked for, with a
   * nonce so the same surface can be focused twice in one turn.
   */
  autoOpen?: { surface: PreviewAutoSurface; path?: string; nonce: number } | null;
  /** Absolute path of a chat attachment opened as its own tab. */
  externalPath?: string;
  externalRequestId?: number;
  projectRoot?: string;
  /**
   * Real sessions and their modified files, owned by `ChatHost`. When present
   * the `会话` tab reads these instead of the `sandboxTree()` stub.
   */
  sessionProjects?: WorkspaceProject[];
  loadDirectory?: (path: string) => Promise<Array<{ name: string; path: string; isDir: boolean }>>;
  onSelectSession?: (sessionId: string) => void;
  /** `更换工作区` in the tree header opens the workspace (directory) picker. */
  onSwitchWorkspace?: () => void;
  /** `添加文件` in the tree header opens the file picker. */
  onOpenPicker?: () => void;
  /** Side chat surfaces inside the workspace as its own tab. */
  sideChat?: PreviewSideChatBinding;
  sideChatRequest?: PreviewSideChatRequest;
  /** Snapshot shown by the 上下文 tab. */
  context?: ContextTabData;
  /** Nonce that focuses the 上下文 tab when the composer capsule is clicked. */
  contextTabRequest?: { nonce?: number };
  /** 修复 2.1-B：`Review` 卡片按钮请求聚焦 `Review` 标签页。 */
  reviewTabRequest?: { nonce?: number };
  /** 修复 2.1-B：`Review` 标签页的按轮次分组修改文件。 */
  reviewGroups?: readonly ReviewTurnGroup[];
  /** 修复 2.1-B：`Review` 标签页的整会话修改文件。 */
  reviewFiles?: readonly ReviewFileEntry[];
  /** 修复 2.1-B：读取文件当前内容（后端没给 diff 时兜底）。 */
  reviewReadFile?: (path: string) => Promise<string | null>;
  /** 修复 2.1-B：点击被审阅文件时在预览区打开。 */
  onOpenReviewFile?: (path: string) => void;
  /** Current conversation whose subagent worktrees are shown by the 并行 tab. */
  sessionId?: string;
  /** Host navigation that opens a conflict file in the preview workspace. */
  onOpenFile?: (path: string) => void;
  /** Send a structured worktree conflict bundle back to the main conversation. */
  onResolveWorktreeConflicts?: (item: SubagentWorktreeItem) => void;
}

function PreviewHost({
  modifiedFiles = [],
  focusPath = "",
  activeWorkspace = "",
  navigationTarget = null,
  autoOpen = null,
  externalPath = "",
  externalRequestId,
  projectRoot = "",
  sessionProjects,
  loadDirectory,
  onSelectSession,
  onSwitchWorkspace,
  onOpenPicker,
  sideChat,
  sideChatRequest,
  context,
  contextTabRequest,
  reviewTabRequest,
  reviewGroups,
  reviewFiles,
  reviewReadFile,
  onOpenReviewFile,
  sessionId = "",
  onOpenFile,
  onResolveWorktreeConflicts,
}: PreviewHostProps) {
  const { handshake, client } = useDaemonConnection();
  const [projects, setProjects] = useState<WorkspaceProject[]>([]);
  const [hunks, setHunks] = useState<ChangeReviewFile[]>([]);
  // M9: live snapshot for the 并行 tab. Re-read on session change or 刷新.
  const [worktrees, setWorktrees] = useState<SubagentWorktreeItem[]>([]);
  const [worktreeMetrics, setWorktreeMetrics] = useState<WorktreeMetricsSnapshot | null>(null);
  const [worktreeLoading, setWorktreeLoading] = useState(false);
  const [worktreeError, setWorktreeError] = useState("");
  const [worktreeRefresh, setWorktreeRefresh] = useState(0);
  const startedTerminals = useRef(new Set<string>());
  // 会话信息（伪终端 / 管道模式）缓存：同一 tab 只 start 一次，但每次挂载都
  // 需要拿它来决定界面上要不要标注「管道模式」。
  const terminalInfo = useRef(new Map<string, { mode?: string; warning?: string }>());

  // Bug 8: the native cmd.exe PTY has to exist before the socket expects
  // frames. The daemon keeps the first session per id alive, so only the first
  // mount per tab posts `/api/terminal/start`; a dead session is replaced by the
  // Rust side when the same id starts again.
  const ensureTerminalSession = useCallback(
    async (terminalId: string) => {
      if (!client) {
        return;
      }
      if (startedTerminals.current.has(terminalId)) {
        return terminalInfo.current.get(terminalId);
      }
      startedTerminals.current.add(terminalId);
      try {
        const started = await client.postJson<{ ok?: boolean; mode?: string; warning?: string }>(
          "/api/terminal/start",
          {
          id: terminalId,
          cwd: projectRoot || undefined,
          shell: "cmd",
          },
        );
        const info = { mode: started?.mode, warning: started?.warning };
        terminalInfo.current.set(terminalId, info);
        return info;
      } catch (error) {
        // Allow a later retry instead of silently keeping a dead tab.
        startedTerminals.current.delete(terminalId);
        throw error;
      }
    },
    [client, projectRoot],
  );

  // Closing a terminal tab is the only thing that ends its shell: the daemon
  // keeps the session when a socket drops, so re-opening the panel re-attaches
  // to the same cmd.exe instead of showing [进程已退出].
  const stopTerminalSession = useCallback(
    (terminalId: string) => {
      startedTerminals.current.delete(terminalId);
      terminalInfo.current.delete(terminalId);
      if (!client) {
        return;
      }
      void client
        .postJson("/api/terminal/stop", { id: terminalId })
        .catch(() => undefined);
    },
    [client],
  );

  const computerUse = useMemo<ComputerUseDataSource | undefined>(() => {
    if (!client) {
      return undefined;
    }
    return {
      list: async () => {
        const response = await client.getJson<{
          ok?: boolean;
          sessions?: ComputerUseSession[];
        }>("/api/computer-use/list");
        return (response.sessions ?? []).filter(
          (session): session is ComputerUseSession =>
            typeof session === "object" &&
            session !== null &&
            typeof (session as { sessionId?: unknown }).sessionId === "string",
        );
      },
      frame: (sessionId) =>
        client.getJson<ComputerUseSession>(
          `/api/computer-use/frame?session=${encodeURIComponent(sessionId)}`,
        ),
      control: (sessionId, action) =>
        client.postJson("/api/computer-use/control", { session: sessionId, ...action }),
      readImage: async (path) => {
        const preview = await window.lunac?.readFilePreview?.(path);
        return preview?.kind === "image" ? preview.content : null;
      },
    };
  }, [client]);

  useEffect(() => {
    if (!client || modifiedFiles.length === 0) {
      setHunks([]);
      return;
    }
    let cancelled = false;
    const paths = modifiedFiles.slice(0, 24);
    Promise.all(
      paths.map(async (path) => {
        try {
          const diff = await client.getJson<{
            ok?: boolean;
            lines?: Array<{
              kind?: string;
              text?: string;
              old_line?: number | null;
              new_line?: number | null;
            }>;
          }>(`/api/review/diff?session=&path=${encodeURIComponent(path)}`);
          if (!diff?.ok || !Array.isArray(diff.lines)) {
            return null;
          }
          const lines: ChangeReviewLine[] = diff.lines.map((line) => ({
            kind: line.kind,
            text: line.text,
            oldLine: line.old_line ?? undefined,
            newLine: line.new_line ?? undefined,
          }));
          return { path, lines } satisfies ChangeReviewFile;
        } catch {
          return null;
        }
      }),
    ).then((entries) => {
      if (!cancelled) {
        setHunks(
          entries.filter(
            (entry): entry is { path: string; lines: ChangeReviewLine[] } => entry !== null,
          ),
        );
      }
    });
    return () => {
      cancelled = true;
    };
  }, [client, modifiedFiles]);

  useEffect(() => {
    if (!client) {
      setWorktrees([]);
      setWorktreeMetrics(null);
      return;
    }
    let cancelled = false;
    setWorktreeLoading(true);
    client
      .subagentWorktrees(sessionId && sessionId !== "main" ? sessionId : undefined)
      .then((response) => {
        if (cancelled) {
          return;
        }
        setWorktrees(Array.isArray(response.items) ? response.items : []);
        setWorktreeMetrics(response.metrics ?? null);
        setWorktreeError("");
      })
      .catch(() => {
        if (!cancelled) {
          setWorktreeError("无法读取并行 Worktree 状态，请稍后重试");
        }
      })
      .finally(() => {
        if (!cancelled) {
          setWorktreeLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [client, sessionId, worktreeRefresh]);

  useEffect(() => {
    if (!client) {
      return;
    }
    let cancelled = false;
    Promise.all([client.coreWorkspace().catch(() => ({ path: "" })), client.sandboxTree().catch(() => ({}))])
      .then(([ws, tree]) => {
        if (cancelled) {
          return;
        }
        const rootPath = ws.path || "工作区";
        const entries = Array.isArray((tree as { entries?: unknown[] }).entries)
          ? ((tree as { entries: Array<{ path?: string; name?: string }> }).entries)
          : [];
        const files = entries
          .map((e) => e.path || e.name || "")
          .filter(Boolean)
          .slice(0, 60);
        setProjects([
          {
            id: rootPath,
            name: rootPath.split(/[\\/]/).filter(Boolean).pop() || "工作区",
            workspace: rootPath,
            sessions: [
              {
                id: "workspace-files",
                title: "当前工作区文件",
                files: files.map((filePath) => ({
                  path: filePath,
                  additions: 0,
                  deletions: 0,
                })),
              },
            ],
          },
        ]);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [client, projectRoot]);

  return (
    <Suspense fallback={<WindowLoading />}>
      <PreviewPanel
        projects={sessionProjects && sessionProjects.length > 0 ? sessionProjects : projects}
        projectRoot={projectRoot}
        focusPath={focusPath}
        activeWorkspace={activeWorkspace || projectRoot}
        navigationTarget={navigationTarget}
        autoOpen={autoOpen}
        externalPath={externalPath}
        externalRequestId={externalRequestId}
        loadDirectory={loadDirectory}
        searchHunks={hunks}
        onOpenSession={onSelectSession}
        onSwitchWorkspace={onSwitchWorkspace}
        onOpenPicker={onOpenPicker}
        sideChat={sideChat}
        sideChatRequest={sideChatRequest}
        computerUse={computerUse}
        context={context}
        contextTabRequest={contextTabRequest}
        reviewTabRequest={reviewTabRequest}
        reviewGroups={reviewGroups}
        reviewFiles={reviewFiles}
        reviewReadFile={reviewReadFile}
        onOpenReviewFile={onOpenReviewFile}
        worktrees={worktrees}
        worktreeMetrics={worktreeMetrics}
        worktreeLoading={worktreeLoading}
        worktreeError={worktreeError}
        onRefreshWorktrees={() => setWorktreeRefresh((count) => count + 1)}
        onResolveWorktreeConflicts={onResolveWorktreeConflicts}
        onOpenWorktreeDiff={onOpenFile}
        renderTerminal={
          handshake
            ? (visible, terminalId) => (
                <Suspense fallback={<WindowLoading />}>
                  <TerminalView
                    sessionId={terminalId}
                    handshake={handshake}
                    visible={visible}
                    className="lunac-preview-terminal__xterm"
                    ensureSession={() => ensureTerminalSession(terminalId)}
                  />
                </Suspense>
              )
            : undefined
        }
        onCloseTerminal={stopTerminalSession}
      />
    </Suspense>
  );
}

const SEARCH_ENGINES = [
  { id: "google", label: "Google" },
  { id: "bing", label: "Bing" },
  { id: "duckduckgo", label: "DuckDuckGo" },
  { id: "baidu", label: "百度" },
  { id: "perplexity", label: "Perplexity" },
] as const;

/** 设置 → 插件 的三个子页签（外置插件直接内嵌，不再另开窗口）。 */
type PluginPaneTab = "builtin" | "external" | "sources";

function SettingsHost({ onClose }: { onClose?: () => void }) {
  const { client } = useDaemonConnection();
  const [autoStart, setAutoStart] = useState(false);
  const [autoStartMechanism, setAutoStartMechanism] = useState<string>("none");
  // Matches `lunac-core::hotkey::DEFAULT_HOTKEY`; `Alt+Space` cannot be
  // registered (it is the Windows system menu) and only ever showed a wrong value.
  const [hotkey, setHotkey] = useState("Ctrl+Alt+Space");
  const [autoUpdate, setAutoUpdate] = useState(true);
  const [searchEngine, setSearchEngine] = useState("google");
  const [statusNote, setStatusNote] = useState("");
  /** Batch 11：最近一次统一检测结果（发行版 + 本地源码热更新）。 */
  const [unifiedUpdate, setUnifiedUpdate] = useState<LunacUnifiedUpdateSnapshot | null>(null);
  /** 设置 → 插件：内置模块 / 外置插件 / 资源来源 三个子页签。 */
  const [pluginPane, setPluginPane] = useState<PluginPaneTab>("builtin");

  useEffect(() => {
    if (!client) {
      return;
    }
    let cancelled = false;
    client
      .settingsSnapshot()
      .then((snap) => {
        if (cancelled) return;
        const asObj = snap.autoStart as { enabled?: boolean; mechanism?: string } | undefined;
        if (typeof asObj?.enabled === "boolean") setAutoStart(asObj.enabled);
        if (typeof asObj?.mechanism === "string") setAutoStartMechanism(asObj.mechanism);
        const hkObj = snap.hotkey as { combo?: string } | undefined;
        if (typeof hkObj?.combo === "string" && hkObj.combo) setHotkey(hkObj.combo);
        const upObj = snap.update as { autoCheck?: boolean } | undefined;
        if (typeof upObj?.autoCheck === "boolean") setAutoUpdate(upObj.autoCheck);
        const se = snap.searchEngine;
        if (typeof se === "string" && se) setSearchEngine(se);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [client]);

  const [recordingHotkey, setRecordingHotkey] = useState(false);
  const [liveHotkeyPreview, setLiveHotkeyPreview] = useState("");
  const [dataDir, setDataDir] = useState<string>("");

  useEffect(() => {
    const getDataDir = (window.lunac as { getDataDir?: () => Promise<string> } | undefined)
      ?.getDataDir;
    if (getDataDir) {
      getDataDir()
        .then((dir) => {
          if (dir) setDataDir(dir);
        })
        .catch(() => {});
    }
  }, []);

  const refreshAutoStart = useCallback(() => {
    if (!client) return;
    client
      .settingsSnapshot()
      .then((snap) => {
        const asObj = snap.autoStart as { enabled?: boolean; mechanism?: string } | undefined;
        if (typeof asObj?.enabled === "boolean") setAutoStart(asObj.enabled);
        if (typeof asObj?.mechanism === "string") setAutoStartMechanism(asObj.mechanism);
      })
      .catch(() => {});
  }, [client]);

  const toggleAutoStart = () => {
    const next = !autoStart;
    setAutoStart(next);
    client
      ?.postJson("/api/settings/auto-start", { enabled: next })
      .then(() => refreshAutoStart())
      .catch(() => {});
  };

  const upgradeAutoStartTask = () => {
    setStatusNote("正在请求创建登录计划任务...");
    client
      ?.postJson("/api/settings/auto-start", { enabled: true })
      .then(() => {
        refreshAutoStart();
        setStatusNote("已更新开机自启方式");
      })
      .catch(() => setStatusNote("提权取消或失败，仍使用 Run 兜底"));
  };

  const commitHotkey = useCallback(
    (combo: string) => {
      const trimmed = combo.trim();
      if (!trimmed) return;
      setHotkey(trimmed);
      setRecordingHotkey(false);
      setLiveHotkeyPreview("");
      setStatusNote(`已保存热键 ${trimmed}`);
      client?.postJson("/api/settings/hotkey", { combo: trimmed }).catch(() => {});
      const reg = (window.lunac as { registerHotkey?: (c: string) => Promise<boolean> } | undefined)
        ?.registerHotkey;
      if (reg) {
        // Registration is the part that can actually fail (combo taken by another
        // app). Say so instead of claiming a save the OS refused.
        void reg(trimmed)
          .then((registered) => {
            if (registered === false) {
              setStatusNote(`热键 ${trimmed} 注册失败，已被其他程序占用`);
            }
          })
          .catch(() => undefined);
      }
      window.setTimeout(() => setStatusNote(""), 1800);
    },
    [client],
  );

  useEffect(() => {
    if (!recordingHotkey) {
      return;
    }
    const formatKey = (e: KeyboardEvent): { mods: string[]; key: string } => {
      const mods: string[] = [];
      if (e.ctrlKey) mods.push("Ctrl");
      if (e.altKey) mods.push("Alt");
      if (e.shiftKey) mods.push("Shift");
      if (e.metaKey) mods.push("Super");
      let key = "";
      if (!["Control", "Alt", "Shift", "Meta"].includes(e.key)) {
        if (e.key === " ") key = "Space";
        else if (e.key.length === 1) key = e.key.toUpperCase();
        else key = e.key;
      }
      return { mods, key };
    };
    const onKeyDown = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();
      if (e.key === "Escape") {
        setRecordingHotkey(false);
        setLiveHotkeyPreview("");
        return;
      }
      const { mods, key } = formatKey(e);
      if (key) {
        const combo = [...mods, key].join("+");
        commitHotkey(combo);
      } else if (mods.length > 0) {
        setLiveHotkeyPreview(`${mods.join("+")}+...`);
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [recordingHotkey, commitHotkey]);

  const checkUpdate = () => {
    const request = window.lunac?.checkUpdates;
    if (!request) {
      // No update service is wired yet. Say so instead of claiming a version.
      setStatusNote("当前版本暂未接入在线更新检查");
      window.setTimeout(() => setStatusNote(""), 2400);
      return;
    }
    setStatusNote("正在检查更新...");
    void request({ force: true })
      .then((snapshot) => {
        setUnifiedUpdate(snapshot ?? null);
        if (snapshot?.release?.hasUpdate) {
          setStatusNote(`发现新版本 ${snapshot.release.latestVersion ?? ""}`.trim());
        } else if (snapshot?.devSource?.hasUpdate) {
          setStatusNote("检测到本地源码有可热更新改动");
        } else if (snapshot?.release?.error) {
          setStatusNote(`检查失败：${snapshot.release.error}`);
        } else if (snapshot?.release?.currentVersion) {
          setStatusNote(`已是最新版本 ${snapshot.release.currentVersion}`);
        } else {
          setStatusNote("已完成更新检查");
        }
      })
      .catch(() => setStatusNote("更新检查未能完成，请检查网络后重试"))
      .finally(() => window.setTimeout(() => setStatusNote(""), 3200));
  };

  const toggleAutoUpdate = () => {
    const next = !autoUpdate;
    setAutoUpdate(next);
    client?.postJson("/api/settings/update", { autoCheck: next }).catch(() => {});
  };

  const selectEngine = (engine: string) => {
    setSearchEngine(engine);
    client?.postJson("/api/settings/search-engine", { engine }).catch(() => {});
  };

  const generalContent = (
    <section className="lunac-settings-pane">
      <header className="lunac-settings-pane__head">
        <h2>常规</h2>
      </header>
      <div className="lunac-settings-pane__body lunac-settings-pane__body--open">
        <div className="lunac-settings-open-row">
          <span className="lunac-settings-row__label">热键设置</span>
          <span className="lunac-settings-row__actions">
            <button
              type="button"
              className="lunac-settings-hotkey-btn"
              data-recording={recordingHotkey ? "true" : "false"}
              aria-label="全局热键"
              onClick={() => {
                setRecordingHotkey((prev) => !prev);
                setLiveHotkeyPreview("");
              }}
            >
              {recordingHotkey ? liveHotkeyPreview || "请按组合键..." : hotkey}
            </button>
          </span>
        </div>

        <div className="lunac-settings-open-row">
          <span className="lunac-settings-row__label">
            开机自启
            {autoStart && autoStartMechanism === "run" ? (
              <span className="lunac-settings-row__hint">Run 兜底</span>
            ) : autoStart && (autoStartMechanism === "task" || autoStartMechanism === "both") ? (
              <span className="lunac-settings-row__hint">计划任务</span>
            ) : null}
          </span>
          <span className="lunac-settings-row__actions">
            {autoStart && autoStartMechanism === "run" ? (
              <button
                type="button"
                className="lunac-settings-pill-btn"
                onClick={upgradeAutoStartTask}
              >
                升级提速
              </button>
            ) : null}
            <label className="lunac-switch" data-checked={autoStart ? "true" : "false"}>
              <input type="checkbox" checked={autoStart} onChange={toggleAutoStart} />
              <span className="lunac-switch__thumb" />
            </label>
          </span>
        </div>

        <div className="lunac-settings-open-row">
          <span className="lunac-settings-row__label">更新</span>
          <span className="lunac-settings-row__actions">
            <button type="button" className="lunac-settings-pill-btn" onClick={checkUpdate}>
              检查更新
            </button>
          </span>
        </div>

        {/* Batch 11：热更新从认知页收口到这里。检测到更新时按层级分支显示
            「发行版下载」/「本地热更新」，执行中就在本行内展开细线进度条，
            完成后按钮直接变成「立即重启」。 */}
        <SelfUpdateRow
          releaseHasUpdate={Boolean(unifiedUpdate?.release?.hasUpdate)}
          releaseLatestVersion={unifiedUpdate?.release?.latestVersion ?? null}
          onDownloadRelease={() => {
            void window.lunac?.downloadUpdate?.();
          }}
          onRestart={() => {
            void window.lunac?.relaunchApp?.();
          }}
        />

        <label className="lunac-settings-open-row">
          <span className="lunac-settings-row__label">自动更新</span>
          <span className="lunac-switch" data-checked={autoUpdate ? "true" : "false"}>
            <input type="checkbox" checked={autoUpdate} onChange={toggleAutoUpdate} />
            <span className="lunac-switch__thumb" />
          </span>
        </label>

        <details className="lunac-settings-details">
          <summary>详情与开发者信息</summary>
          <div className="lunac-settings-details__body">
            <div className="lunac-settings-open-row">
              <span className="lunac-settings-row__label">当前版本</span>
              <span className="lunac-settings-version">2.0.0</span>
            </div>
            <div className="lunac-settings-open-row">
              <span className="lunac-settings-row__label">数据目录</span>
              <span className="lunac-settings-version">{dataDir || "当前安装目录"}</span>
            </div>
          </div>
        </details>
        {statusNote ? <div className="lunac-settings-note">{statusNote}</div> : null}
      </div>
    </section>
  );

  const searchContent = (
    <section className="lunac-settings-pane">
      <header className="lunac-settings-pane__head">
        <h2>搜索</h2>
      </header>
      <div className="lunac-settings-pane__body">
        <div className="lunac-settings-group">
          <div className="lunac-settings-group__title">默认网页搜索引擎</div>
          <div className="lunac-settings-chips" role="radiogroup" aria-label="默认搜索引擎">
            {SEARCH_ENGINES.map((engine) => (
              <button
                key={engine.id}
                type="button"
                role="radio"
                aria-checked={searchEngine === engine.id}
                className="lunac-settings-chip"
                data-active={searchEngine === engine.id ? "true" : "false"}
                onClick={() => selectEngine(engine.id)}
              >
                {engine.label}
              </button>
            ))}
          </div>
        </div>
      </div>
    </section>
  );

  const pluginsContent = (
    <section className="lunac-settings-pane">
      <header className="lunac-settings-pane__head">
        <h2>插件</h2>
      </header>
      <div className="lunac-settings-pane__body">
        <nav className="lunac-settings-chips" role="tablist" aria-label="插件分类">
          {(
            [
              ["builtin", "内置模块"],
              ["external", "外置插件"],
              ["sources", "资源来源"],
            ] as Array<[PluginPaneTab, string]>
          ).map(([key, label]) => (
            <button
              key={key}
              type="button"
              role="tab"
              aria-selected={pluginPane === key}
              className="lunac-settings-chip"
              data-active={pluginPane === key ? "true" : "false"}
              onClick={() => setPluginPane(key)}
            >
              {label}
            </button>
          ))}
        </nav>

        {pluginPane === "builtin" ? (
        <div className="lunac-settings-group">
          <div className="lunac-settings-group__title">
            内置模块（{BUILTIN_PLUGINS.filter((p) => p.windowTarget !== "settings").length}）
          </div>
          {BUILTIN_PLUGINS.filter((p) => p.windowTarget !== "settings").map((plugin) => (
            <div key={plugin.id} className="lunac-settings-row">
              <span className="lunac-settings-row__meta">
                <span className="lunac-settings-row__label">{plugin.title}</span>
                <span className="lunac-settings-row__desc">{plugin.subtitle}</span>
              </span>
              <button
                type="button"
                className="lunac-settings-pill-btn"
                onClick={() => window.lunac?.openWindow(plugin.windowTarget).catch(() => {})}
              >
                打开
              </button>
            </div>
          ))}
        </div>
        ) : (
          // The market never opens a second window any more: it renders inline
          // and keeps `plugin:market` routed for external hand-offs.
          <Suspense fallback={<WindowLoading />}>
            <MarketWindow embedded initialTab={pluginPane === "sources" ? "sources" : "plugins"} />
          </Suspense>
        )}
      </div>
    </section>
  );

  return (
    <Suspense fallback={<WindowLoading />}>
      <SettingsWindow
        generalContent={generalContent}
        searchContent={searchContent}
        pluginsContent={pluginsContent}
        onClose={onClose ?? (() => window.lunac?.closeWindow("settings").catch(() => {}))}
      />
    </Suspense>
  );
}

function PluginHost({ id }: { id: string }) {
  if (id === "toolbox") {
    return (
      <Suspense fallback={<WindowLoading />}>
        <ToolboxWindow initialTab="ocr" />
      </Suspense>
    );
  }
  const lazyWindow = pluginWindow(id);
  return <Suspense fallback={<WindowLoading />}>{lazyWindow}</Suspense>;
}

/** Inner plugin switch: wrapped in one Suspense boundary by `PluginHost`. */
function pluginWindow(id: string) {
  switch (routeWindow(`plugin:${id}`)) {
    case "memo":
      return <ToolboxWindow initialTab="memo" />;
    case "ocr":
      return <ToolboxWindow initialTab="ocr" />;
    case "convert":
      return <ToolboxWindow initialTab="convert" />;
    case "proxy":
      return <ProxyWindow />;
    case "tuning":
      return <TuningWindow />;
    case "market":
      return <MarketWindow />;
    case "music":
      return <MusicWindow />;
    case "preview":
      return <PreviewPanel />;
    default:
      return <PluginConsoleWindow pluginId={id} />;
  }
}

export function WindowRouter({ kind, pluginId }: { kind: string; pluginId?: string }) {
  const route = routeWindow(kind);
  switch (route) {
    case "launcher":
      return <LauncherHost />;
    case "chat":
      return <ChatHost />;
    case "settings":
      return <SettingsHost />;
    case "theme-editor":
      return (
        <Suspense fallback={<WindowLoading />}>
          <ThemeEditorWindow />
        </Suspense>
      );
    case "pet-console":
      return <PetHost />;
    case "preview":
      return <PreviewHost />;
    case "music":
      return (
        <Suspense fallback={<WindowLoading />}>
          <MusicWindow />
        </Suspense>
      );
    case "music-queue":
      return (
        <Suspense fallback={<WindowLoading />}>
          <MusicQueueWindow />
        </Suspense>
      );
    case "plugin-console":
      return <PluginHost id={pluginId ?? pluginIdOf(kind)} />;
    case "memo":
    case "ocr":
    case "convert":
    case "proxy":
    case "tuning":
    case "market":
      return <PluginHost id={route} />;
    default:
      return <LauncherHost />;
  }
}

/** Placeholder while an off-first-paint window chunk streams in. */
function WindowLoading() {
  return (
    <div className="lunac-window-loading" role="status">
      加载中…
    </div>
  );
}
