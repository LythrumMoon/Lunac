/**
 * Multi-session chat state machine (EM-07).
 *
 * Mirrors Flutter's `ChatModel` + `AgentChannel` split:
 *   - sessions carry `idle / running / waiting_approval / resumable / completed`;
 *   - every session owns a distinct parallel slot (`chat1`, `chat2`, ...);
 *   - switching or creating another session never stops a running one;
 *   - retrying keeps the files already changed on disk (no implicit revert).
 */

import { canonicalPath } from "../api/canonicalPath";
import type { ChatAction } from "../windows/chat/ChatStream";
import type { ChangedFile } from "../windows/chat/TurnChangedFilesDrawer";

export type SessionStatus =
  | "idle"
  | "running"
  | "waiting_approval"
  | "resumable"
  | "completed";

export type SessionActivity =
  | "idle"
  | "thinking"
  | "editing"
  | "running_cmd"
  | "searching"
  | "waiting_approval";

export interface ChatSessionMeta {
  id: string;
  title: string;
  /**
   * The user renamed this conversation by hand. A locked title is never
   * overwritten by the whole-session summariser (`sessionSummary.ts`), which
   * otherwise re-titles the session on every completed turn.
   */
  titleLocked?: boolean;
  slot: string;
  status: SessionStatus;
  activity: SessionActivity;
  createdAt: number;
  updatedAt: number;
  messageCount: number;
  workspace: string;
  modifiedFiles: string[];
  interruptedPrompt: string;
  retryCount: number;
  /**
   * Unfinished turn reported by the daemon's turn journal (`resumableRun`).
   * Present after a restart cut a long command off mid-flight; cleared once the
   * run is resumed or dismissed.
   */
  resumableRun?: {
    runId?: string;
    sessionId?: string;
    turn?: number;
    lastStep?: string;
    interruptedAt?: number;
    status?: string;
  };
}

export interface ChatStoreSnapshot {
  sessions: ChatSessionMeta[];
  activeSessionId: string | null;
  runningSessionIds: string[];
  activities: Record<string, SessionActivity>;
}

export interface CreateSessionOptions {
  id?: string;
  title?: string;
  workspace?: string;
}

export interface ChatStoreOptions {
  now?: () => number;
  initialSessions?: ChatSessionMeta[];
}

export interface StoreListener {
  (): void;
}

const ACTIVITY_LABELS: Record<SessionActivity, string> = {
  idle: "",
  thinking: "思考中",
  editing: "正在编辑",
  running_cmd: "正在执行命令",
  searching: "正在搜索",
  waiting_approval: "等待审批",
};

export function sessionActivityLabel(activity: SessionActivity): string {
  return ACTIVITY_LABELS[activity] ?? "";
}

export function sessionActivityColorToken(activity: SessionActivity): string {
  return activity === "waiting_approval" ? "var(--lunac-warning)" : "var(--lunac-accent)";
}

/** Flutter `_statusOf`: running wins, then waiting, then resumable, then idle. */
export function effectiveSessionStatus(
  session: ChatSessionMeta,
  runningSessionIds: readonly string[],
): SessionStatus {
  if (session.status === "running" || runningSessionIds.includes(session.id)) {
    return "running";
  }
  return session.status;
}

export function activityForSession(
  session: ChatSessionMeta,
  activities: Record<string, SessionActivity>,
): SessionActivity | null {
  const provided = activities[session.id];
  if (provided && provided !== "idle") {
    return provided;
  }
  if (session.status === "waiting_approval") {
    return "waiting_approval";
  }
  if (session.status === "running") {
    return "thinking";
  }
  return null;
}

/** File-writing tools whose invocation must show up in `会话` / `修改的文件`. */
const FILE_TOOL_NAMES = new Set(["write", "edit", "applypatch", "apply_patch"]);

/** One file a tool touched, in the shape `ChatStream`'s `ChangedFile` expects. */
export interface AgentFileChange {
  path: string;
  /** `A` for a fresh `Write`, `M` for an in-place `Edit` / `ApplyPatch`. */
  status: "A" | "M";
  additions: number;
  deletions: number;
}

/** Line count of a text payload; a trailing newline does not add a line. */
export function countTextLines(value: unknown): number {
  if (typeof value !== "string" || value.length === 0) {
    return 0;
  }
  const normalized = value.replace(/\r\n/g, "\n");
  const trimmed = normalized.endsWith("\n") ? normalized.slice(0, -1) : normalized;
  return trimmed.length === 0 ? 0 : trimmed.split("\n").length;
}

/** Absolute path of a `Write` / `Edit` / `ApplyPatch` input, or `""`. */
export function filePathFromToolInput(input: unknown): string {
  if (!input || typeof input !== "object") {
    return "";
  }
  const record = input as Record<string, unknown>;
  for (const key of ["file_path", "filePath", "path", "notebook_path"]) {
    const value = record[key];
    if (typeof value === "string" && value.trim()) {
      return value.trim();
    }
  }
  return "";
}

function patchFilesFromInput(input: unknown): Array<Record<string, unknown>> {
  if (!input || typeof input !== "object") {
    return [];
  }
  const record = input as Record<string, unknown>;
  const patches = Array.isArray(record.patches) ? record.patches : [];
  const files: Array<Record<string, unknown>> = [];
  for (const patch of patches) {
    if (!patch || typeof patch !== "object") {
      continue;
    }
    const hunk = patch as Record<string, unknown>;
    if (Array.isArray(hunk.hunks)) {
      const path = filePathFromToolInput(hunk);
      if (path) {
        files.push({ path });
      }
    }
  }
  return files;
}

function additionsFromPatchHunks(input: unknown): number {
  if (!input || typeof input !== "object") {
    return 0;
  }
  const patches = (input as Record<string, unknown>).patches;
  if (!Array.isArray(patches)) {
    return 0;
  }
  let added = 0;
  for (const patch of patches) {
    const hunks =
      patch && typeof patch === "object"
        ? (patch as Record<string, unknown>).hunks
        : undefined;
    for (const block of Array.isArray(hunks) ? hunks : []) {
      const body =
        block && typeof block === "object"
          ? (block as Record<string, unknown>).patch
          : undefined;
      if (typeof body !== "string") {
        continue;
      }
      for (const line of body.split("\n")) {
        if (line.startsWith("+") && !line.startsWith("+++")) {
          added += 1;
        }
      }
    }
  }
  return added;
}

/**
 * Map one tool invocation (`Write` / `Edit` / `ApplyPatch`) onto the file rows
 * the transcript, the Preview `会话` tab and `chat.db` all read.
 *
 * Returning the rows instead of writing the DOM keeps `applyAgentEvent` pure:
 * the caller merges them into `turn.files` and the sidebar `modifiedFiles`.
 */
export function fileChangesFromTool(
  tool: unknown,
  input: unknown,
): AgentFileChange[] {
  const name = typeof tool === "string" ? tool.trim().toLowerCase() : "";
  if (!FILE_TOOL_NAMES.has(name)) {
    return [];
  }
  if (name === "applypatch" || name === "apply_patch") {
    const changes: AgentFileChange[] = [];
    const added = additionsFromPatchHunks(input);
    for (const file of patchFilesFromInput(input)) {
      changes.push({
        path: String(file.path),
        status: "M",
        additions: added,
        deletions: 0,
      });
    }
    if (changes.length === 0) {
      const path = filePathFromToolInput(input);
      if (path) {
        changes.push({ path, status: "M", additions: added, deletions: 0 });
      }
    }
    return changes;
  }
  const path = filePathFromToolInput(input);
  if (!path) {
    return [];
  }
  const record = input && typeof input === "object" ? (input as Record<string, unknown>) : {};
  if (name === "write") {
    const additions = countTextLines(record.content ?? record.text);
    // A `Write` always creates the file, even when it carries no `content`: an
    // empty file, or a summary-only tool event replayed from `chat.db`, still
    // has to appear in the Preview `会话` tab with `+0`.
    return [{ path, status: "A", additions, deletions: 0 }];
  }
  const additions = countTextLines(record.new_string ?? record.newText ?? record.replacement);
  const deletions = countTextLines(record.old_string ?? record.oldText ?? record.original);
  return [{ path, status: "M", additions, deletions }];
}

/**
 * Why a chat turn reached its terminal state. Shared by the store / router and
 * the transcript so the timeline can fold with the right Chinese status word
 * (`已工作` / `已暂停` / `已停止` / `已中断` / `执行出错`).
 */
export type TurnTerminalReason = "completed" | "paused" | "stopped" | "exited" | "error";

/** Atomic step kinds strung together by a monotonic `seq` inside one turn. */
export type TimelineStepKind = "thinking" | "step_note" | "action" | "file_change";

/** Reasoning burst; rendered as a collapsed `思考了 Xs` pill. */
export interface TimelineThinkingStep {
  kind: "thinking";
  seq: number;
  text: string;
  durationMs?: number;
  collapsedDefault?: true;
}

/** Mid-turn assistant narration that precedes a tool call. */
export interface TimelineStepNote {
  kind: "step_note";
  seq: number;
  text: string;
}

/** One command / tool invocation; `action` is the same row the stream uses. */
export interface TimelineActionStep {
  kind: "action";
  seq: number;
  action: ChatAction;
}

/** One file modified by a tool, shown as `[icon name +add -del]`. */
export interface TimelineFileChangeStep {
  kind: "file_change";
  seq: number;
  file: ChangedFile;
}

export type TimelineStep =
  | TimelineThinkingStep
  | TimelineStepNote
  | TimelineActionStep
  | TimelineFileChangeStep;

/** Smallest unused sequence number; sequence numbers only ever grow. */
export function nextTimelineSeq(steps: readonly TimelineStep[] | undefined): number {
  let max = 0;
  for (const step of steps ?? []) {
    if (Number.isFinite(step.seq)) {
      max = Math.max(max, step.seq);
    }
  }
  return max + 1;
}

/** Stable ascending order by `seq`; the timeline never reorders by kind. */
export function sortTimelineSteps(steps: readonly TimelineStep[]): TimelineStep[] {
  return [...steps].sort((left, right) => left.seq - right.seq);
}

/** Same de-duplication rule as the answer stream's cumulative frames. */
function appendTimelineChunk(current: string, fragment: string): string {
  if (!current) {
    return fragment;
  }
  if (current.endsWith(fragment)) {
    return current;
  }
  return current + fragment;
}

/**
 * Append a thinking delta to the open thinking step. A new step starts only
 * when the previous atomic step is not itself thinking, which keeps each burst
 * as exactly one timeline row.
 */
export function appendTimelineThinking(
  steps: readonly TimelineStep[] | undefined,
  text: string,
  durationMs?: number,
): TimelineStep[] {
  const fragment = text ?? "";
  if (!fragment) {
    return [...(steps ?? [])];
  }
  const next = [...(steps ?? [])];
  const last = next[next.length - 1];
  if (last && last.kind === "thinking") {
    // A later frame can report `0` (a summary frame arriving in the same
    // millisecond the burst reopened). Take the maximum instead of the newest
    // value, otherwise the pill flips from `思考了 12.4s` back to a duration
    // that reads as "no time at all".
    const mergedDuration =
      durationMs === undefined ? last.durationMs : Math.max(last.durationMs ?? 0, durationMs);
    next[next.length - 1] = {
      ...last,
      text: appendTimelineChunk(last.text, fragment),
      durationMs: mergedDuration,
      collapsedDefault: true,
    };
    return next;
  }
  next.push({
    kind: "thinking",
    seq: nextTimelineSeq(next),
    text: fragment,
    durationMs,
    collapsedDefault: true,
  });
  return next;
}

/** Add a lightweight process commentary row (mid-turn narration). */
export function appendTimelineStepNote(
  steps: readonly TimelineStep[] | undefined,
  text: string,
): TimelineStep[] {
  const note = (text ?? "").trim();
  if (!note) {
    return [...(steps ?? [])];
  }
  const next = [...(steps ?? [])];
  const last = next[next.length - 1];
  if (last && last.kind === "step_note" && last.text === note) {
    return next;
  }
  next.push({ kind: "step_note", seq: nextTimelineSeq(next), text: note });
  return next;
}

/**
 * 降级 tool_use 之前的过程旁白。流式的 `content_block_start`（tool_use）帧
 * 可能已经把同一段文本记成 step_note，随后 action 行才 upsert 到它后面，
 * 所以「尾部相邻去重」不够：若已有 step_note 拼起来正好是本段旁白，就跳过。
 */
export function appendTimelineCommentaryNote(
  steps: readonly TimelineStep[] | undefined,
  commentary: string,
): TimelineStep[] {
  const note = (commentary ?? "").trim();
  const next = [...(steps ?? [])];
  if (!note) {
    return next;
  }
  const squash = (value: string) => value.replace(/\s+/g, "");
  const target = squash(note);
  const existing = next
    .filter((step): step is TimelineStepNote => step.kind === "step_note")
    .map((step) => squash(step.text))
    .join("");
  if (target && existing.endsWith(target)) {
    return next;
  }
  return appendTimelineStepNote(next, note);
}

/**
 * Insert or update the action step that owns `action.id`. The stream emits the
 * same tool several times (start stub, full input, tool_result), so the original
 * `seq` must stay put while the row content refreshes in place.
 */
export function upsertTimelineAction(
  steps: readonly TimelineStep[] | undefined,
  action: ChatAction,
): TimelineStep[] {
  const next = [...(steps ?? [])];
  const index = next.findIndex(
    (step) => step.kind === "action" && step.action.id === action.id,
  );
  if (index < 0) {
    next.push({ kind: "action", seq: nextTimelineSeq(next), action });
    return next;
  }
  const existing = next[index];
  if (existing.kind !== "action") {
    return next;
  }
  next[index] = { ...existing, action };
  return next;
}

/** Insert or refresh the file card for one modified path. */
export function appendTimelineFileChange(
  steps: readonly TimelineStep[] | undefined,
  file: ChangedFile,
): TimelineStep[] {
  const next = [...(steps ?? [])];
  const key = (file.path ?? "").replace(/\\/g, "/").toLowerCase();
  const index = next.findIndex(
    (step) =>
      step.kind === "file_change" &&
      step.file.path.replace(/\\/g, "/").toLowerCase() === key,
  );
  if (index < 0) {
    next.push({ kind: "file_change", seq: nextTimelineSeq(next), file: { ...file } });
    return next;
  }
  const existing = next[index];
  if (existing.kind !== "file_change") {
    return next;
  }
  next[index] = { ...existing, file: { ...file } };
  return next;
}

/**
 * Demote accumulated assistant text into a `step_note` and clear the final
 * answer buffer. Called whenever a tool call follows the text in the same turn:
 * only text after the last tool call may become the `final_answer` bubble.
 */
export function demoteFinalAnswerToStepNote(
  steps: readonly TimelineStep[] | undefined,
  answer: string,
): { steps: TimelineStep[]; answer: string } {
  const text = (answer ?? "").trim();
  if (!text) {
    return { steps: [...(steps ?? [])], answer };
  }
  return { steps: appendTimelineStepNote(steps, text), answer: "" };
}

/**
 * 收官兜底：回答缓冲为空时，把时间线最尾部那条 step_note 提回回答气泡并
 * 从时间线移除。只在该 step_note 之后没有任何动作 / 文件步骤时生效 —— 这
 * 正是「最终输出被降级成过程旁白」的形状。
 */
export function promoteTrailingStepNote(
  steps: readonly TimelineStep[] | undefined,
): { steps: TimelineStep[]; answer: string } {
  const next = [...(steps ?? [])];
  const last = next[next.length - 1];
  if (!last || last.kind !== "step_note" || !last.text.trim()) {
    return { steps: next, answer: "" };
  }
  next.pop();
  return { steps: next, answer: last.text };
}

function cloneSession(session: ChatSessionMeta): ChatSessionMeta {
  return { ...session, modifiedFiles: [...session.modifiedFiles] };
}

export class ChatStore {
  private readonly now: () => number;
  private sessions: ChatSessionMeta[];
  private activeSessionId: string | null;
  private slotCounter = 1;
  private idCounter = 0;
  private readonly listeners = new Set<StoreListener>();
  private snapshot: ChatStoreSnapshot;

  constructor(options: ChatStoreOptions = {}) {
    this.now = options.now ?? (() => Date.now());
    this.sessions = (options.initialSessions ?? []).map(cloneSession);
    this.activeSessionId = this.sessions[0]?.id ?? null;
    for (const session of this.sessions) {
      const numeric = Number(session.slot.replace(/^chat/, ""));
      if (Number.isInteger(numeric)) {
        this.slotCounter = Math.max(this.slotCounter, numeric + 1);
      }
      const numericId = Number(session.id.replace(/^session-/, ""));
      if (Number.isInteger(numericId)) {
        this.idCounter = Math.max(this.idCounter, numericId);
      }
    }
    this.snapshot = this.buildSnapshot();
  }

  getSnapshot = (): ChatStoreSnapshot => this.snapshot;

  subscribe = (listener: StoreListener): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  getSession(id: string): ChatSessionMeta | null {
    const session = this.sessions.find((item) => item.id === id);
    return session ? cloneSession(session) : null;
  }

  getActiveSession(): ChatSessionMeta | null {
    return this.activeSessionId ? this.getSession(this.activeSessionId) : null;
  }

  createSession(options: CreateSessionOptions = {}): ChatSessionMeta {
    const id = options.id ?? `session-${++this.idCounter}`;
    if (this.sessions.some((session) => session.id === id)) {
      throw new Error(`session already exists: ${id}`);
    }
    const timestamp = this.now();
    const session: ChatSessionMeta = {
      id,
      title: options.title?.trim() || "新对话",
      slot: `chat${this.slotCounter++}`,
      status: "idle",
      activity: "idle",
      createdAt: timestamp,
      updatedAt: timestamp,
      messageCount: 0,
      workspace: options.workspace?.trim() ?? "",
      modifiedFiles: [],
      interruptedPrompt: "",
      retryCount: 0,
    };
    this.sessions = [session, ...this.sessions];
    this.activeSessionId = id;
    this.commit();
    return cloneSession(session);
  }

  selectSession(id: string): boolean {
    if (!this.sessions.some((session) => session.id === id)) {
      return false;
    }
    this.activeSessionId = id;
    this.commit();
    return true;
  }

  deleteSession(id: string): boolean {
    const next = this.sessions.filter((session) => session.id !== id);
    if (next.length === this.sessions.length) {
      return false;
    }
    this.sessions = next;
    if (this.activeSessionId === id) {
      this.activeSessionId = next[0]?.id ?? null;
    }
    this.commit();
    return true;
  }

  startRun(id: string): void {
    this.update(id, (session) => {
      session.status = "running";
      session.activity = "thinking";
      session.interruptedPrompt = "";
    });
  }

  setActivity(id: string, activity: SessionActivity): void {
    this.update(id, (session) => {
      session.activity = activity;
      if (activity === "waiting_approval") {
        session.status = "waiting_approval";
      } else if (session.status === "waiting_approval" && activity !== "idle") {
        session.status = "running";
      }
    });
  }

  requestApproval(id: string): void {
    this.update(id, (session) => {
      session.status = "waiting_approval";
      session.activity = "waiting_approval";
    });
  }

  approve(id: string): void {
    this.update(id, (session) => {
      session.status = "running";
      session.activity = "thinking";
    });
  }

  complete(id: string): void {
    this.update(id, (session) => {
      session.status = "completed";
      session.activity = "idle";
    });
  }

  interrupt(id: string, prompt = ""): void {
    this.update(id, (session) => {
      session.status = "resumable";
      session.activity = "idle";
      session.interruptedPrompt = prompt.trim();
    });
  }

  resume(id: string): void {
    this.update(id, (session) => {
      session.status = "running";
      session.activity = "thinking";
    });
  }

  /**
   * Retry the current turn. Modified files stay exactly as they are: the user
   * already applied those changes and `e57a686` forbids a silent revert.
   */
  retry(id: string): void {
    this.update(id, (session) => {
      session.status = "running";
      session.activity = "thinking";
      session.retryCount += 1;
      session.interruptedPrompt = "";
    });
  }

  addModifiedFile(id: string, path: string): boolean {
    const session = this.sessions.find((item) => item.id === id);
    if (!session || !path.trim()) {
      return false;
    }
    const key = canonicalPath(path, { workspace: session.workspace });
    if (!key || session.modifiedFiles.includes(key)) {
      return false;
    }
    this.update(id, (current) => {
      current.modifiedFiles = [...current.modifiedFiles, key];
    });
    return true;
  }

  setModifiedFiles(id: string, paths: readonly string[]): void {
    this.update(id, (session) => {
      const keys: string[] = [];
      for (const path of paths) {
        const key = canonicalPath(path, { workspace: session.workspace });
        if (key && !keys.includes(key)) {
          keys.push(key);
        }
      }
      session.modifiedFiles = keys;
    });
  }

  setMessageCount(id: string, count: number): void {
    this.update(id, (session) => {
      session.messageCount = Math.max(0, Math.trunc(count));
    });
  }

  setWorkspace(id: string, workspace: string): void {
    this.update(id, (session) => {
      session.workspace = workspace.trim();
    });
  }

  /**
   * A manual rename: writes the title AND locks it, because a title the user
   * typed must survive the next `turn_end` summary pass.
   */
  renameSession(id: string, title: string): boolean {
    const next = title.trim();
    if (!next) {
      return false;
    }
    const session = this.sessions.find((item) => item.id === id);
    if (!session) {
      return false;
    }
    this.update(id, (current) => {
      current.title = next;
      current.titleLocked = true;
    });
    return true;
  }

  /**
   * Summariser write-back. Ignored while the session is locked, so the reducer
   * that owns the whole-session title cannot stomp a manual rename.
   */
  applySummaryTitle(id: string, title: string): boolean {
    const session = this.sessions.find((item) => item.id === id);
    const next = title.trim();
    if (!session || !next || session.titleLocked || session.title === next) {
      return false;
    }
    this.update(id, (current) => {
      current.title = next;
    });
    return true;
  }

  private update(id: string, mutate: (session: ChatSessionMeta) => void): void {
    const index = this.sessions.findIndex((session) => session.id === id);
    if (index < 0) {
      return;
    }
    const next = cloneSession(this.sessions[index]);
    mutate(next);
    next.updatedAt = this.now();
    this.sessions = this.sessions.map((session, position) =>
      position === index ? next : session,
    );
    this.commit();
  }

  private commit(): void {
    this.snapshot = this.buildSnapshot();
    for (const listener of this.listeners) {
      listener();
    }
  }

  private buildSnapshot(): ChatStoreSnapshot {
    const activities: Record<string, SessionActivity> = {};
    for (const session of this.sessions) {
      if (session.activity !== "idle") {
        activities[session.id] = session.activity;
      }
    }
    return {
      sessions: this.sessions.map(cloneSession),
      activeSessionId: this.activeSessionId,
      runningSessionIds: this.sessions
        .filter((session) => session.status === "running")
        .map((session) => session.id),
      activities,
    };
  }
}

export const chatStore = new ChatStore();
