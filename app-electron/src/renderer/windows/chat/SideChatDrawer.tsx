/**
 * Side Chat drawer (EM-10 / Batch 13), ported from `side_chat.dart`.
 *
 * State lives in `SideChatController`, so closing the drawer only stops
 * rendering: messages, the pending turn and sync state survive. Batch 13 turns
 * the single transcript into a list of side-chat sessions: each one remembers
 * its own title, source session and model, and the whole list is mirrored to
 * localStorage under `lunac.preview.sideChats`.
 *
 * The drawer lives in the Preview `侧对话` tab, so it fills the tab edge to edge
 * on a plain dark surface (never the main chat wallpaper).
 */

import { useEffect, useRef, useState, useSyncExternalStore } from "react";

import {
  CONTEXT_CAPSULE_LABEL,
  DEFAULT_CONTEXT_LIMIT,
  USAGE_CAPSULE_LABEL,
  USAGE_DETAIL_ENTRY_LABEL,
  formatTokenCount,
} from "./ChatInputCard";
import { ChatMarkdown } from "./ChatMarkdown";
import { clipSessionTitle, sessionTopicFor, stripAttachmentNoise } from "./SessionSidebar";

export interface SideChatAttachment {
  id: string;
  name: string;
  path?: string;
  mime?: string;
  src?: string;
  size?: number;
}

export interface SideChatMessage {
  text: string;
  mine: boolean;
  complete: boolean;
  attachments?: SideChatAttachment[];
}

export interface SideChatContext {
  messages: Array<{ role: string; content: string }>;
  compactionSummary?: string;
}

export interface SideChatSession {
  id: string;
  title: string;
  sourceSessionId?: string;
  sourceSessionTitle?: string;
  modelId?: string;
  messages: SideChatMessage[];
  createdAt: number;
  updatedAt: number;
}

export interface SideChatSessionSummary {
  id: string;
  title: string;
  sourceSessionTitle?: string;
  updatedAt: number;
}

export interface SideChatSnapshot {
  messages: SideChatMessage[];
  busy: boolean;
  error: string | null;
  syncMainContext: boolean;
  contextSynced: boolean;
  running: boolean;
  activeSessionId: string;
  title: string;
  sourceSessionId?: string;
  sourceSessionTitle?: string;
  modelId?: string;
  sessions: SideChatSessionSummary[];
  mainContextCount: number;
}

export interface SideChatSendMeta {
  modelId?: string;
  attachments?: SideChatAttachment[];
  sessionId?: string;
}

export type SideChatSender = (text: string, meta?: SideChatSendMeta) => boolean;

/** Unsent composer state that belongs to one side-chat session. */
interface SideChatDraft {
  input: string;
  attachments: SideChatAttachment[];
}

/** Where the single side-chat transcript used to live (pre-Batch 13). */
export const SIDE_CHAT_STORAGE_KEY = "lunac.preview.sideChat";
/** Where the side-chat session list is kept across app launches. */
export const SIDE_CHATS_STORAGE_KEY = "lunac.preview.sideChats";
/** Default title for a session that has not sent anything yet. */
export const SIDE_CHAT_DEFAULT_TITLE = "新侧对话";

/** Caps so a long side conversation cannot bloat localStorage. */
const SIDE_CHAT_MAX_MESSAGES = 40;
const SIDE_CHAT_MAX_MESSAGE_CHARS = 8_000;
const SIDE_CHAT_MAX_SESSIONS = 20;
const SIDE_CHAT_TITLE_CHARS = 24;
/** Monotonic suffix for attachment ids (two picks in the same ms must differ). */
let attachmentSeq = 0;

function newSideChatId(): string {
  return `sc-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
}

function safeHead(text: string, maxUnits: number): string {
  if (text.length <= maxUnits) {
    return text;
  }
  let end = maxUnits;
  const code = text.charCodeAt(end - 1);
  if (code >= 0xd800 && code <= 0xdbff) {
    end -= 1;
  }
  return `${text.slice(0, end)}…`;
}

/**
 * First message → session title. Reuses the main-chat local summary rules
 * (`stripAttachmentNoise` + `sessionTopicFor` + 24-char clip) so a side title
 * reads like a main-chat title instead of a raw slice of the prompt.
 */
export function sideChatTitle(text: string): string {
  const flat = stripAttachmentNoise(text ?? "");
  if (!flat) {
    return SIDE_CHAT_DEFAULT_TITLE;
  }
  // 中文没有词间空格，所以整句子句就是摘要，不再取前几个 word。
  const topic = sessionTopicFor(flat);
  const clause = flat.split(/[。!?！？；;\n]|\.\s/)[0]?.trim() || flat;
  const words = clause.split(/\s+/);
  const subject = clipSessionTitle(
    words.length > 1 ? words.slice(0, 4).join(" ") : clause,
    SIDE_CHAT_TITLE_CHARS,
  );
  // 关键词已经在主题里就不再叠一层前缀（主对话同一条规则）。
  if (!topic || !subject || subject.includes(topic)) {
    return subject || SIDE_CHAT_DEFAULT_TITLE;
  }
  return clipSessionTitle(`${topic} · ${subject}`, SIDE_CHAT_TITLE_CHARS) || SIDE_CHAT_DEFAULT_TITLE;
}

/**
 * Whole-session title: every user turn contributes a keyword, and the first
 * crisp clause is the subject. Falls back to the default title before the
 * first message.
 */
function sideChatSessionTitle(messages: readonly SideChatMessage[]): string {
  const questions = messages
    .filter((message) => message.mine)
    .map((message) => stripAttachmentNoise(message.text))
    .filter((text) => text.length > 0);
  if (questions.length === 0) {
    return SIDE_CHAT_DEFAULT_TITLE;
  }
  const topics: string[] = [];
  for (const question of questions) {
    const topic = sessionTopicFor(question);
    if (topic && !topics.includes(topic)) {
      topics.push(topic);
    }
  }
  const subject =
    clipSessionTitle(questions[0].split(/[。!?！？；;\n]|\.\s/)[0]?.trim() || questions[0]) || "";
  // 只补主题里还没有的关键词，不把已经说清楚的主题换掉。
  const extra = topics.filter((topic) => !subject.includes(topic));
  if (extra.length === 0) {
    return subject || SIDE_CHAT_DEFAULT_TITLE;
  }
  return (
    clipSessionTitle(`${extra.slice(0, 2).join(" · ")} · ${subject}`) || SIDE_CHAT_DEFAULT_TITLE
  );
}

function normalizeMessages(raw: unknown): SideChatMessage[] {
  if (!Array.isArray(raw)) {
    return [];
  }
  return raw
    .filter(
      (item): item is SideChatMessage =>
        typeof item === "object" &&
        item !== null &&
        typeof (item as SideChatMessage).text === "string" &&
        typeof (item as SideChatMessage).mine === "boolean",
    )
    .map((item) => {
      const message: SideChatMessage = {
        text: item.text,
        mine: item.mine,
        complete: item.complete !== false,
      };
      if (Array.isArray(item.attachments) && item.attachments.length > 0) {
        message.attachments = item.attachments
          .filter(
            (file): file is SideChatAttachment =>
              typeof file === "object" &&
              file !== null &&
              typeof (file as SideChatAttachment).name === "string",
          )
          .map((file) => {
            const copy: SideChatAttachment = {
              id: typeof file.id === "string" ? file.id : newSideChatId(),
              name: file.name,
            };
            if (file.path) copy.path = file.path;
            if (file.mime) copy.mime = file.mime;
            if (file.src) copy.src = file.src;
            if (typeof file.size === "number") copy.size = file.size;
            return copy;
          });
      }
      return message;
    });
}

function readStoredSideChat(): SideChatMessage[] {
  if (typeof window === "undefined") {
    return [];
  }
  try {
    const raw = window.localStorage.getItem(SIDE_CHAT_STORAGE_KEY);
    if (!raw) {
      return [];
    }
    return normalizeMessages(JSON.parse(raw) as unknown);
  } catch {
    return [];
  }
}

function makeSession(
  patch: Partial<SideChatSession> & { messages?: SideChatMessage[] } = {},
): SideChatSession {
  const now = Date.now();
  const session: SideChatSession = {
    id: patch.id || newSideChatId(),
    title: patch.title?.trim() || SIDE_CHAT_DEFAULT_TITLE,
    messages: patch.messages ?? [],
    createdAt: patch.createdAt ?? now,
    updatedAt: patch.updatedAt ?? now,
  };
  if (patch.sourceSessionId) session.sourceSessionId = patch.sourceSessionId;
  if (patch.sourceSessionTitle) session.sourceSessionTitle = patch.sourceSessionTitle;
  if (patch.modelId) session.modelId = patch.modelId;
  return session;
}

function readStoredSessions(): SideChatSession[] {
  if (typeof window === "undefined") {
    return [];
  }
  try {
    const raw = window.localStorage.getItem(SIDE_CHATS_STORAGE_KEY);
    if (!raw) {
      return [];
    }
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) {
      return [];
    }
    return parsed
      .filter((item): item is SideChatSession => {
        const candidate = item as SideChatSession | null;
        return (
          typeof item === "object" &&
          item !== null &&
          typeof candidate?.id === "string" &&
          candidate.id.length > 0
        );
      })
      .map((item) =>
        makeSession({
          id: item.id,
          title: typeof item.title === "string" ? item.title : SIDE_CHAT_DEFAULT_TITLE,
          sourceSessionId:
            typeof item.sourceSessionId === "string" ? item.sourceSessionId : undefined,
          sourceSessionTitle:
            typeof item.sourceSessionTitle === "string" ? item.sourceSessionTitle : undefined,
          modelId: typeof item.modelId === "string" ? item.modelId : undefined,
          messages: normalizeMessages(item.messages),
          createdAt: typeof item.createdAt === "number" ? item.createdAt : Date.now(),
          updatedAt: typeof item.updatedAt === "number" ? item.updatedAt : Date.now(),
        }),
      )
      .slice(0, SIDE_CHAT_MAX_SESSIONS);
  } catch {
    return [];
  }
}

function serializeSessions(sessions: readonly SideChatSession[]): unknown[] {
  return sessions.slice(0, SIDE_CHAT_MAX_SESSIONS).map((session) => ({
    id: session.id,
    title: session.title,
    ...(session.sourceSessionId ? { sourceSessionId: session.sourceSessionId } : {}),
    ...(session.sourceSessionTitle ? { sourceSessionTitle: session.sourceSessionTitle } : {}),
    ...(session.modelId ? { modelId: session.modelId } : {}),
    createdAt: session.createdAt,
    updatedAt: session.updatedAt,
    messages: session.messages.slice(-SIDE_CHAT_MAX_MESSAGES).map((message) => ({
      text:
        message.text.length > SIDE_CHAT_MAX_MESSAGE_CHARS
          ? message.text.slice(0, SIDE_CHAT_MAX_MESSAGE_CHARS)
          : message.text,
      mine: message.mine,
      complete: message.complete,
      // Blob previews are live object URLs: they never survive a restart, so
      // only the name / path survive into storage.
      ...(message.attachments && message.attachments.length > 0
        ? {
            attachments: message.attachments.map((file) => ({
              id: file.id,
              name: file.name,
              ...(file.path ? { path: file.path } : {}),
              ...(file.mime ? { mime: file.mime } : {}),
              ...(typeof file.size === "number" ? { size: file.size } : {}),
            })),
          }
        : {}),
    })),
  }));
}

function writeStoredSessions(sessions: readonly SideChatSession[]): void {
  if (typeof window === "undefined") {
    return;
  }
  try {
    window.localStorage.setItem(SIDE_CHATS_STORAGE_KEY, JSON.stringify(serializeSessions(sessions)));
  } catch {
    // Storage disabled or full: the in-memory transcript still works.
  }
}

function cloneSession(session: SideChatSession): SideChatSession {
  return {
    ...session,
    messages: session.messages.map((message) => ({ ...message })),
  };
}

/** Quote a side-chat answer back into the main composer (4000 UTF-16 units). */
export function sideChatQuote(text: string): string {
  const body = text.trim();
  if (!body) {
    return "";
  }
  const quoted = safeHead(body, 4000)
    .split("\n")
    .map((line) => line.replace(/\s+$/, ""))
    .map((line) => (line ? `> ${line}` : ">"))
    .join("\n");
  return `侧对话引用：\n${quoted}`;
}

export class SideChatController {
  private sessions: SideChatSession[] = [];
  private activeId = "";
  private pendingSessionId: string | null = null;
  private reply = "";
  private error: string | null = null;
  private syncFlag = true;
  private contextSynced = false;
  /** Sessions whose title came from the user: auto-summary never overwrites it. */
  private readonly lockedTitles = new Set<string>();
  private readonly listeners = new Set<() => void>();
  private snapshot: SideChatSnapshot;
  private sender: SideChatSender | null;
  private readonly contextSnapshot?: () => SideChatContext | null;

  constructor(options: {
    sender?: SideChatSender;
    contextSnapshot?: () => SideChatContext | null;
  } = {}) {
    this.sender = options.sender ?? null;
    this.contextSnapshot = options.contextSnapshot;
    // The drawer lives inside the Preview `侧对话` tab, whose state is rebuilt on
    // every launch. Without a stored transcript the tab came back empty even
    // though the conversation itself was never lost.
    this.sessions = this.load();
    if (this.sessions.length === 0) {
      this.sessions = [makeSession()];
    }
    this.activeId = this.sessions[0].id;
    this.snapshot = this.buildSnapshot();
  }

  /**
   * Restores the session list. A pre-Batch-13 install only has the single
   * `lunac.preview.sideChat` transcript: that one is migrated into the first
   * session so an upgrade never looks like data loss.
   */
  private load(): SideChatSession[] {
    const stored = readStoredSessions();
    if (stored.length > 0) {
      return stored;
    }
    const legacy = readStoredSideChat();
    if (legacy.length === 0) {
      return [];
    }
    const first = legacy.find((message) => message.text.trim().length > 0);
    const migrated = makeSession({
      title: first ? sideChatTitle(first.text) : SIDE_CHAT_DEFAULT_TITLE,
      messages: legacy,
    });
    writeStoredSessions([migrated]);
    return [migrated];
  }

  getSnapshot = (): SideChatSnapshot => this.snapshot;

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  get busy(): boolean {
    return this.pendingSessionId !== null;
  }

  get running(): boolean {
    return this.snapshot.running;
  }

  /** Whether the next side turn carries the main conversation as context. */
  isSyncEnabled(): boolean {
    return this.syncFlag;
  }

  setSender(sender: SideChatSender | null): void {
    this.sender = sender;
  }

  /* ---------------------------------------------------------------- */
  /* Side-chat sessions (Batch 13)                                     */
  /* ---------------------------------------------------------------- */

  listSessions(): SideChatSession[] {
    return this.sessions.map(cloneSession);
  }

  createSession(opts: {
    title?: string;
    sourceSessionId?: string;
    sourceSessionTitle?: string;
    modelId?: string;
  } = {}): SideChatSession {
    const session = makeSession({
      title: opts.title,
      sourceSessionId: opts.sourceSessionId,
      sourceSessionTitle: opts.sourceSessionTitle,
      modelId: opts.modelId,
    });
    if (opts.title?.trim()) {
      this.lockedTitles.add(session.id);
    }
    this.sessions = [session, ...this.sessions].slice(0, SIDE_CHAT_MAX_SESSIONS);
    this.activeId = session.id;
    this.persist();
    this.commit();
    return cloneSession(session);
  }

  selectSession(id: string): boolean {
    if (!this.sessions.some((session) => session.id === id)) {
      return false;
    }
    if (this.activeId === id) {
      return true;
    }
    this.activeId = id;
    this.commit();
    return true;
  }

  /** Model for the active side chat only — the main chat is never touched. */
  setModel(modelId: string): void {
    const session = this.active();
    const next = modelId.trim();
    if ((session.modelId ?? "") === next) {
      return;
    }
    if (next) {
      session.modelId = next;
    } else {
      delete session.modelId;
    }
    this.persist();
    this.commit();
  }

  setSource(sourceSessionId?: string, sourceSessionTitle?: string): void {
    const session = this.active();
    const nextId = sourceSessionId?.trim() || undefined;
    const nextTitle = sourceSessionTitle?.trim() || undefined;
    if (session.sourceSessionId === nextId && session.sourceSessionTitle === nextTitle) {
      return;
    }
    if (nextId) {
      session.sourceSessionId = nextId;
    } else {
      delete session.sourceSessionId;
    }
    if (nextTitle) {
      session.sourceSessionTitle = nextTitle;
    } else {
      delete session.sourceSessionTitle;
    }
    this.persist();
    this.commit();
  }

  /* ---------------------------------------------------------------- */
  /* Turn lifecycle                                                    */
  /* ---------------------------------------------------------------- */

  send(
    text: string,
    sender?: SideChatSender,
    attachments?: readonly SideChatAttachment[],
  ): boolean {
    const body = text.trim();
    const files = attachments && attachments.length > 0 ? attachments.map((file) => ({ ...file })) : undefined;
    if (!body && !files) {
      return false;
    }
    if (this.busy) {
      return false;
    }
    const session = this.active();
    const send = sender ?? this.sender;
    const meta: SideChatSendMeta = {
      sessionId: session.id,
      ...(session.modelId ? { modelId: session.modelId } : {}),
      ...(files ? { attachments: files } : {}),
    };
    if (send && !send(body, meta)) {
      this.error = "发送失败：侧对话没有应答";
      this.commit();
      return false;
    }
    if (this.syncFlag && !this.contextSynced) {
      this.contextSynced = Boolean(this.contextSnapshot?.());
    }
    this.error = null;
    this.pendingSessionId = session.id;
    this.reply = "";
    session.messages = [
      ...session.messages,
      {
        text: body,
        mine: true,
        complete: true,
        ...(files ? { attachments: files } : {}),
      },
    ];
    // 首条消息即总结标题（去附件噪音 + 意图关键词），与主对话标题规则一致。
    if (
      !this.lockedTitles.has(session.id) &&
      (session.messages.length === 1 || session.title === SIDE_CHAT_DEFAULT_TITLE)
    ) {
      session.title = sideChatTitle(body || files?.[0]?.name || "");
    }
    session.updatedAt = Date.now();
    this.persist();
    this.commit();
    return true;
  }

  /** Stream a delta from the side slot. */
  receiveDelta(delta: string): void {
    if (!this.pendingSessionId) {
      return;
    }
    this.reply += delta;
    this.upsertReply(false);
    this.commit();
  }

  /** Finalize the turn with the final text (or the accumulated delta). */
  finish(text?: string): void {
    if (!this.pendingSessionId) {
      return;
    }
    const finalText = (text ?? this.reply).trim();
    if (finalText) {
      this.upsertReply(true, finalText);
    }
    const session = this.byId(this.pendingSessionId);
    if (session) {
      // 回复落定后按整段对话重算一次标题（主题可能比首条提问更清楚）。
      const summarized = sideChatSessionTitle(session.messages);
      if (summarized && !this.lockedTitles.has(session.id)) {
        session.title = summarized;
      }
      session.updatedAt = Date.now();
    }
    this.pendingSessionId = null;
    this.reply = "";
    this.persist();
    this.commit();
  }

  stop(): void {
    if (!this.pendingSessionId) {
      return;
    }
    this.finish("（已停止）");
  }

  clear(): void {
    const session = this.active();
    session.messages = [];
    session.title = SIDE_CHAT_DEFAULT_TITLE;
    session.updatedAt = Date.now();
    // 清空后标题回到默认，自动总结重新可写。
    this.lockedTitles.delete(session.id);
    if (this.pendingSessionId === session.id) {
      this.pendingSessionId = null;
      this.reply = "";
    }
    this.error = null;
    this.contextSynced = false;
    this.persist();
    this.commit();
  }

  setSyncMainContext(value: boolean): void {
    if (this.syncFlag === value) {
      return;
    }
    this.syncFlag = value;
    if (!value) {
      this.contextSynced = false;
    }
    this.commit();
  }

  syncContextNow(): boolean {
    if (!this.contextSnapshot) {
      return false;
    }
    const snapshot = this.contextSnapshot();
    if (!snapshot) {
      return false;
    }
    this.contextSynced = true;
    this.commit();
    return true;
  }

  clearError(): void {
    if (!this.error) {
      return;
    }
    this.error = null;
    this.commit();
  }

  dispose(): void {
    this.listeners.clear();
  }

  /* ---------------------------------------------------------------- */
  /* Internals                                                         */
  /* ---------------------------------------------------------------- */

  private byId(id: string): SideChatSession | undefined {
    return this.sessions.find((session) => session.id === id);
  }

  private active(): SideChatSession {
    const found = this.byId(this.activeId) ?? this.sessions[0];
    if (!found) {
      const created = makeSession();
      this.sessions = [created];
      this.activeId = created.id;
      return created;
    }
    this.activeId = found.id;
    return found;
  }

  private upsertReply(complete: boolean, text?: string): void {
    const session = this.pendingSessionId ? this.byId(this.pendingSessionId) : this.active();
    if (!session) {
      return;
    }
    const body = text ?? this.reply;
    const last = session.messages[session.messages.length - 1];
    if (last && !last.mine) {
      session.messages = [
        ...session.messages.slice(0, -1),
        { text: body, mine: false, complete },
      ];
    } else {
      session.messages = [...session.messages, { text: body, mine: false, complete }];
    }
  }

  private commit(): void {
    this.snapshot = this.buildSnapshot();
    for (const listener of this.listeners) {
      listener();
    }
  }

  /**
   * Snapshot the sessions to localStorage. Called on turn boundaries only —
   * not from `commit()`, which also runs for every streamed delta.
   */
  private persist(): void {
    writeStoredSessions(this.sessions);
  }

  private buildSnapshot(): SideChatSnapshot {
    const session = this.active();
    return {
      messages: session.messages.map((message) => ({ ...message })),
      busy: this.pendingSessionId !== null,
      error: this.error,
      syncMainContext: this.syncFlag,
      contextSynced: this.contextSynced,
      running: this.pendingSessionId !== null,
      activeSessionId: session.id,
      title: session.title,
      sourceSessionId: session.sourceSessionId,
      sourceSessionTitle: session.sourceSessionTitle,
      modelId: session.modelId,
      sessions: this.sessions.map((item) => ({
        id: item.id,
        title: item.title,
        sourceSessionTitle: item.sourceSessionTitle,
        updatedAt: item.updatedAt,
      })),
      mainContextCount: this.contextSnapshot?.()?.messages.length ?? 0,
    };
  }
}

export interface SideChatModelOption {
  id: string;
  name: string;
}

export interface SideChatDrawerProps {
  controller: SideChatController;
  onClose?: () => void;
  onSend?: SideChatSender;
  onStop?: () => void;
  onSync?: () => boolean | void;
  onQuoteToMain?: (text: string) => void;
  /**
   * A selection excerpt from the chat capsule. It is prefilled into the input
   * (never auto-sent) and pinned as an inline code-blue `@` reference chip
   * above the input so the user can trim it or ask their own question.
   */
  pending?: string | null;
  onPendingConsumed?: () => void;
  /** Models the side chat may pick from (same list as the main chat). */
  models?: readonly SideChatModelOption[];
  /** Main chat's current model — shown when the side chat has no model of its own. */
  defaultModelId?: string;
  /** Main session this side chat was opened from. */
  sourceSessionId?: string;
  sourceSessionTitle?: string;
  onJumpToSource?: (sessionId: string) => void;
  /** Token usage of the active side conversation (left usage segment). */
  usageTokens?: number;
  /** Context window limit of the side-chat model (right segment). */
  contextLimit?: number;
  /**
   * Batch 5 / UI-2 对齐主对话：「用量」胶囊的弹窗底部入口跳到 AI 设置 →
   * 用量与成本。不传就不渲染那个按钮（而不是渲染一个点了没反应的按钮）。
   */
  onOpenUsageSettings?: () => void;
  /** 「上下文」胶囊：直接切到预览区的 `上下文` 标签页。 */
  onOpenContextTab?: () => void;
}

/** Caret of the session dropdown/capsule (linear SVG, no emoji, no icon font). */
function ChevronDownIcon() {
  return (
    <svg
      className="lunac-side-chat__caret"
      viewBox="0 0 12 12"
      width="10"
      height="10"
      aria-hidden="true"
      focusable="false"
    >
      <path
        d="M2.6 4.4 6 7.8l3.4-3.4"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.2"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

/** Ring + arrow of the `同步主上下文` toggle (off state). */
function SyncIcon() {
  return (
    <svg
      className="lunac-side-chat__glyph"
      viewBox="0 0 24 24"
      width="14"
      height="14"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      <path d="M20 11a8 8 0 0 0-13.7-4.3L4 9" />
      <path d="M4 5v4h4" />
      <path d="M4 13a8 8 0 0 0 13.7 4.3L20 15" />
      <path d="M20 19v-4h-4" />
    </svg>
  );
}

/** Plus of `添加附件`, same glyph family as the main composer. */
function PlusIcon() {
  return (
    <svg
      className="lunac-side-chat__glyph"
      viewBox="0 0 24 24"
      width="15"
      height="15"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      aria-hidden="true"
      focusable="false"
    >
      <path d="M12 5v14" />
      <path d="M5 12h14" />
    </svg>
  );
}

/** Round send button glyph, identical to the main composer's. */
function SendIcon() {
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2.3"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      <path d="M12 19V5M5 12l7-7 7 7" />
    </svg>
  );
}

/** Round stop button glyph, identical to the main composer's. */
function StopIcon() {
  return (
    <svg width="13" height="13" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
      <rect x="5" y="5" width="14" height="14" rx="2.5" />
    </svg>
  );
}

function PaperclipIcon() {
  return (
    <svg
      className="lunac-side-chat__icon"
      viewBox="0 0 12 12"
      width="12"
      height="12"
      aria-hidden="true"
      focusable="false"
    >
      <path
        d="M6 3v6M3 6h6"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.2"
        strokeLinecap="round"
      />
    </svg>
  );
}

function readFileAttachment(file: File, index: number): SideChatAttachment {
  // A monotonic counter keeps two quick picks of the same file apart: a
  // timestamp alone can collide inside one millisecond and then "移除" would
  // delete both chips.
  attachmentSeq += 1;
  const id = `att-${Date.now().toString(36)}-${attachmentSeq}-${index}`;
  const mime = file.type || "";
  const attachment: SideChatAttachment = { id, name: file.name, size: file.size };
  if (mime) {
    attachment.mime = mime;
  }
  // Electron exposes the real on-disk path; jsdom / a plain browser leaves it
  // undefined, in which case only the name is carried.
  const path = (file as File & { path?: string }).path;
  if (path) {
    attachment.path = path;
  }
  if (
    mime.startsWith("image/") &&
    typeof URL !== "undefined" &&
    typeof URL.createObjectURL === "function"
  ) {
    try {
      attachment.src = URL.createObjectURL(file);
    } catch {
      // Preview is best-effort.
    }
  }
  return attachment;
}

/** Compact `HH:MM` stamp for a side-chat history row (no timezone machinery). */
function sessionTime(timestamp: number): string {
  const date = new Date(timestamp);
  if (Number.isNaN(date.getTime())) {
    return "";
  }
  const pad = (value: number) => value.toString().padStart(2, "0");
  return `${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(
    date.getMinutes(),
  )}`;
}

export function SideChatDrawer({
  controller,
  onClose,
  onSend,
  onStop,
  onSync,
  onQuoteToMain,
  pending,
  onPendingConsumed,
  models,
  defaultModelId,
  sourceSessionId,
  sourceSessionTitle,
  onJumpToSource,
  usageTokens,
  contextLimit,
  onOpenUsageSettings,
  onOpenContextTab,
}: SideChatDrawerProps) {
  const snapshot = useSyncExternalStore(controller.subscribe, controller.getSnapshot);
  const [input, setInput] = useState("");
  const [attachments, setAttachments] = useState<SideChatAttachment[]>([]);
  const [modelMenuOpen, setModelMenuOpen] = useState(false);
  const [sessionMenuOpen, setSessionMenuOpen] = useState(false);
  /** Batch 5 / UI-2：`用量` 胶囊的独立精简面板（主对话同一条交互）。 */
  const [usagePopoverOpen, setUsagePopoverOpen] = useState(false);
  const usageSlotRef = useRef<HTMLDivElement>(null);
  const usageCapsuleRef = useRef<HTMLButtonElement>(null);
  /**
   * Inline `@` reference chip sitting above the input. Seeded from the main
   * chat's quote and removable with its borderless `×`.
   */
  const [reference, setReference] = useState<{ title: string; excerpt: string } | null>(null);
  /** `@` 芯片的完整引用摘要面板：点击 / 悬浮展开（对齐主对话）。 */
  const [refOpen, setRefOpen] = useState(false);
  /** 左侧用量段的水位：本会话里见过的最大窗口占用（只增不减）。 */
  const [usagePeak, setUsagePeak] = useState(0);
  const consumed = useRef<string | null>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const fileRef = useRef<HTMLInputElement>(null);
  // Batch 13：草稿属于会话本身。输入框与附件按 activeSessionId 归档，
  // 新建会话没有存档 → 必然是空的；切回旧会话时取回自己那份草稿。
  const draftsRef = useRef<Record<string, SideChatDraft>>({});
  const draftSessionRef = useRef(snapshot.activeSessionId);
  const inputRef = useRef(input);
  inputRef.current = input;
  const attachmentsRef = useRef(attachments);
  attachmentsRef.current = attachments;

  useEffect(() => {
    const previous = draftSessionRef.current;
    if (previous === snapshot.activeSessionId) {
      return;
    }
    draftsRef.current[previous] = {
      input: inputRef.current,
      attachments: attachmentsRef.current,
    };
    const next = draftsRef.current[snapshot.activeSessionId];
    draftSessionRef.current = snapshot.activeSessionId;
    setInput(next ? next.input : "");
    setAttachments(next ? next.attachments : []);
    // 换会话后旧弹层指向的是另一条会话，必须收起。
    setModelMenuOpen(false);
    setSessionMenuOpen(false);
    setUsagePopoverOpen(false);
    setRefOpen(false);
  }, [snapshot.activeSessionId]);

  useEffect(() => {
    if (!pending || pending.trim().length === 0 || consumed.current === pending) {
      return;
    }
    consumed.current = pending;
    setInput((current) => (current.trim() ? `${current}\n${pending}` : pending));
    const title = snapshot.sourceSessionTitle || sourceSessionTitle || "主对话";
    setReference({ title, excerpt: pending.replace(/\s+/g, " ").trim() });
    onPendingConsumed?.();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pending, onPendingConsumed]);

  useEffect(() => {
    const node = listRef.current;
    if (node) {
      node.scrollTop = node.scrollHeight;
    }
  }, [snapshot.messages.length, snapshot.busy]);

  useEffect(() => {
    const used = Math.max(0, Math.trunc(usageTokens ?? 0));
    if (used <= 0) {
      return;
    }
    setUsagePeak((peak) => Math.max(peak, used));
  }, [usageTokens]);

  /**
   * 用量面板只在聚焦 / 激活期间存在：点面板外或按 Esc 收起，Esc 顺手把
   * 焦点还给胶囊（与主对话 `ChatInputCard` 完全同一条规则）。
   */
  useEffect(() => {
    if (!usagePopoverOpen) {
      return;
    }
    const onPointerDown = (event: MouseEvent) => {
      const target = event.target as Node | null;
      if (target && usageSlotRef.current?.contains(target)) {
        return;
      }
      setUsagePopoverOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") {
        return;
      }
      event.stopPropagation();
      setUsagePopoverOpen(false);
      usageCapsuleRef.current?.focus();
    };
    document.addEventListener("mousedown", onPointerDown, true);
    document.addEventListener("keydown", onKeyDown, true);
    return () => {
      document.removeEventListener("mousedown", onPointerDown, true);
      document.removeEventListener("keydown", onKeyDown, true);
    };
  }, [usagePopoverOpen]);

  const send = () => {
    const text = input.trim();
    if (!text && attachments.length === 0) {
      return;
    }
    if (controller.send(text, onSend, attachments)) {
      setInput("");
      setAttachments([]);
      setReference(null);
      setRefOpen(false);
    }
  };

  const addFiles = (files: FileList | File[] | null) => {
    if (!files || files.length === 0) {
      return;
    }
    const picked = Array.from(files).map(readFileAttachment);
    setAttachments((current) => [...current, ...picked]);
  };

  const resolvedSourceId = snapshot.sourceSessionId || sourceSessionId || "";

  const effectiveModelId = snapshot.modelId || defaultModelId || "";
  const effectiveModel = (models ?? []).find((model) => model.id === effectiveModelId);
  const modelLabel = effectiveModel?.name || effectiveModelId || "默认模型";

  // 用量 / 上下文双段：没有上报时如实显示 0，而不是编一个估算值。
  const usedTokens = Math.max(0, Math.trunc(usageTokens ?? 0));
  const windowLimit = Math.max(1, Math.trunc(contextLimit ?? DEFAULT_CONTEXT_LIMIT));
  // 上下文段是「此刻」的窗口占用，用量段是「本次会话」的峰值：主对话里两者
  // 也走两条轨道，侧对话没有 turn 级上报，所以左段取见过的最大值。
  const usageTokensUsed = Math.max(usagePeak, usedTokens);
  const contextUsed = Math.min(usedTokens, windowLimit);
  const contextPercent = Math.max(0, Math.min(100, Math.round((contextUsed / windowLimit) * 100)));
  const usagePercent = Math.max(
    0,
    Math.min(100, Math.round((usageTokensUsed / windowLimit) * 100)),
  );

  /**
   * 用量面板的三行估算：侧对话没有 turn 级 usage 上报，所以只按已落盘的
   * 文本长度如实估算「字符」，再折一个 token 近似值（中文/英文混排按
   * 2 字符≈1 token 是保守口径，不当作真实计费数字）。
   */
  const turns = snapshot.messages.filter((message) => message.mine).length;
  const charsOf = (mine: boolean) =>
    snapshot.messages
      .filter((message) => message.mine === mine)
      .reduce((total, message) => total + message.text.length, 0);
  const inputChars = charsOf(true);
  const outputChars = charsOf(false);
  const totalChars = inputChars + outputChars;
  const approxTokens = Math.ceil(totalChars / 2);

  const sessions = snapshot.sessions;

  return (
    <aside
      className="lunac-side-chat lunac-side-chat--tab"
      data-testid="side-chat-drawer"
      aria-label="侧对话"
    >
      <header className="lunac-side-chat__header">
        {/* 左上角只有一枚胶囊式标题下拉：当前侧对话标题 + 往期侧对话历史。 */}
        <div className="lunac-side-chat__head">
          <div className="lunac-side-chat__session-menu">
            <button
              type="button"
              className="lunac-side-chat__session-pill"
              aria-label="切换侧对话"
              aria-haspopup="listbox"
              aria-expanded={sessionMenuOpen}
              title={`侧对话：${snapshot.title}`}
              onClick={() => {
                setModelMenuOpen(false);
                setUsagePopoverOpen(false);
                setSessionMenuOpen((open) => !open);
              }}
            >
              <span className="lunac-side-chat__session-title">{snapshot.title}</span>
              <ChevronDownIcon />
            </button>
            {sessionMenuOpen ? (
              <div
                className="lunac-side-chat__menu lunac-side-chat__menu--down"
                role="listbox"
                aria-label="侧对话历史"
              >
                {sessions.map((session) => (
                  <div
                    key={session.id}
                    role="option"
                    aria-selected={session.id === snapshot.activeSessionId}
                    className="lunac-side-chat__option"
                    onClick={() => {
                      controller.selectSession(session.id);
                      setSessionMenuOpen(false);
                    }}
                  >
                    <span className="lunac-side-chat__option-name">{session.title}</span>
                    <span className="lunac-side-chat__option-hint">
                      {session.sourceSessionTitle
                        ? `${session.sourceSessionTitle} · ${sessionTime(session.updatedAt)}`
                        : sessionTime(session.updatedAt)}
                    </span>
                  </div>
                ))}
              </div>
            ) : null}
          </div>
        </div>
        <div className="lunac-side-chat__tools">
          {onClose ? (
            <button
              type="button"
              className="lunac-side-chat__tool lunac-side-chat__tool--close"
              aria-label="关闭侧对话"
              title="关闭"
              onClick={() => onClose?.()}
            >
              ×
            </button>
          ) : null}
        </div>
      </header>

      {snapshot.error ? (
        <div className="lunac-side-chat__error" role="alert">
          <span>{snapshot.error}</span>
          <button type="button" onClick={() => controller.clearError()}>
            知道了
          </button>
        </div>
      ) : null}

      <div className="lunac-side-chat__messages" ref={listRef}>
        {snapshot.messages.length === 0 ? (
          <div className="lunac-side-chat__empty">有什么想问的？</div>
        ) : (
          snapshot.messages.map((message, index) => (
            <div
              key={`${snapshot.activeSessionId}:${index}:${message.mine ? "me" : "ai"}`}
              className="lunac-side-chat__message"
              data-mine={message.mine ? "true" : "false"}
              data-complete={message.complete ? "true" : "false"}
            >
              {message.attachments && message.attachments.length > 0 ? (
                <div className="lunac-side-chat__message-files">
                  {message.attachments.map((file) => (
                    <span key={file.id} className="lunac-side-chat__file-chip">
                      <PaperclipIcon />
                      <span>{file.name}</span>
                    </span>
                  ))}
                </div>
              ) : null}
              {message.mine ? (
                <div className="lunac-side-chat__bubble">{message.text}</div>
              ) : (
                <div className="lunac-side-chat__bubble lunac-side-chat__bubble--ai">
                  <ChatMarkdown text={message.text} />
                </div>
              )}
              {!message.mine && message.complete ? (
                <button
                  type="button"
                  className="lunac-side-chat__quote"
                  onClick={() => onQuoteToMain?.(sideChatQuote(message.text))}
                >
                  引用到主对话
                </button>
              ) : null}
            </div>
          ))
        )}
      </div>

      <footer className="lunac-side-chat__footer">
        <div className="lunac-side-chat__composer">
          <input
            ref={fileRef}
            type="file"
            multiple
            className="lunac-side-chat__file-input"
            aria-hidden="true"
            tabIndex={-1}
            onChange={(event) => {
              addFiles(event.target.files);
              event.target.value = "";
            }}
          />
          {/* 引用来源在对话框内渲染：主对话同款代码蓝内联 `@` 芯片。 */}
          {reference ? (
            <div className="lunac-side-chat__refs">
              <span
                className="lunac-side-chat__ref-chip"
                data-testid="side-chat-quote-chip"
                data-open={refOpen ? "true" : "false"}
                onMouseEnter={() => setRefOpen(true)}
                onMouseLeave={() => setRefOpen(false)}
              >
                <span className="lunac-side-chat__ref-at" aria-hidden="true">
                  @
                </span>
                <button
                  type="button"
                  className="lunac-side-chat__ref-body"
                  data-testid="side-chat-quote-chip-body"
                  aria-label={`查看引用 ${reference.title}`}
                  aria-expanded={refOpen}
                  onClick={() => setRefOpen(true)}
                  onKeyDown={(event) => {
                    if (event.key === "Escape") {
                      setRefOpen(false);
                    }
                  }}
                >
                  <span className="lunac-side-chat__ref-title">{reference.title}</span>
                  <span className="lunac-side-chat__ref-excerpt">{reference.excerpt}</span>
                </button>
                {resolvedSourceId && onJumpToSource ? (
                  <button
                    type="button"
                    className="lunac-side-chat__ref-jump"
                    aria-label="跳回原主会话"
                    title="跳回原主会话"
                    onClick={() => onJumpToSource(resolvedSourceId)}
                  >
                    跳转
                  </button>
                ) : null}
                <button
                  type="button"
                  className="lunac-side-chat__ref-remove"
                  aria-label="移除引用"
                  title="移除引用"
                  onClick={() => {
                    setRefOpen(false);
                    setReference(null);
                  }}
                >
                  ×
                </button>
                {refOpen ? (
                  <span
                    className="lunac-side-chat__ref-popover"
                    data-testid="side-chat-quote-popover"
                    role="dialog"
                    aria-label="引用原文"
                  >
                    <span className="lunac-side-chat__ref-popover-title">{reference.title}</span>
                    <span className="lunac-side-chat__ref-popover-body">{reference.excerpt}</span>
                  </span>
                ) : null}
              </span>
            </div>
          ) : null}
          {attachments.length > 0 ? (
            <div className="lunac-side-chat__attachments">
              {attachments.map((file) => (
                <span key={file.id} className="lunac-side-chat__attachment">
                  {file.src ? (
                    <img className="lunac-side-chat__attachment-thumb" src={file.src} alt="" />
                  ) : (
                    <PaperclipIcon />
                  )}
                  <span className="lunac-side-chat__attachment-name">{file.name}</span>
                  <button
                    type="button"
                    className="lunac-side-chat__attachment-remove"
                    aria-label={`移除附件 ${file.name}`}
                    onClick={() =>
                      setAttachments((current) => current.filter((item) => item.id !== file.id))
                    }
                  >
                    ×
                  </button>
                </span>
              ))}
            </div>
          ) : null}
          <textarea
            className="lunac-side-chat__input"
            aria-label="侧对话输入"
            rows={2}
            value={input}
            placeholder="问点什么，回车发送"
            onChange={(event) => setInput(event.target.value)}
            onPaste={(event) => {
              const files = event.clipboardData?.files;
              if (files && files.length > 0) {
                event.preventDefault();
                addFiles(files);
              }
            }}
            onKeyDown={(event) => {
              if (event.key === "Enter" && !event.shiftKey) {
                event.preventDefault();
                if (!snapshot.busy) {
                  send();
                }
              }
            }}
          />

          {/* 双段用量 / 上下文：直接复用主对话同一套 token 与样式类。 */}
          <div
            className="lunac-input-card__dualslot lunac-side-chat__usage"
            data-testid="side-chat-usage-bar"
          >
            <div
              className="lunac-input-card__slot lunac-input-card__slot--left"
              ref={usageSlotRef}
            >
              <button
                type="button"
                ref={usageCapsuleRef}
                className="lunac-input-card__usage-capsule lunac-input-card__usage-capsule--left"
                data-testid="side-chat-usage-capsule"
                data-active={usagePopoverOpen ? "true" : "false"}
                aria-expanded={usagePopoverOpen}
                aria-label="侧对话用量"
                onClick={() => {
                  setModelMenuOpen(false);
                  setSessionMenuOpen(false);
                  setUsagePopoverOpen((open) => !open);
                }}
              >
                {USAGE_CAPSULE_LABEL}
              </button>
              <div
                className="lunac-input-card__usage-track"
                role="progressbar"
                aria-label="Token 用量"
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={usagePercent}
              >
                <span
                  className="lunac-input-card__usage-fill"
                  style={{ width: `${usagePercent}%` }}
                />
              </div>
              <span className="lunac-input-card__usage-percent">{usagePercent}%</span>
              <span className="lunac-input-card__usage-count">
                {formatTokenCount(usageTokensUsed)}
              </span>
              {usagePopoverOpen ? (
                <div
                  className="lunac-side-chat__usage-popover"
                  data-testid="side-chat-usage-popover"
                  role="dialog"
                  aria-label="侧对话用量明细"
                >
                  <div className="lunac-side-chat__usage-popover-title">侧对话用量</div>
                  <div className="lunac-side-chat__usage-popover-total">
                    <span className="lunac-side-chat__usage-popover-label">本会话轮次</span>
                    <span className="lunac-side-chat__usage-popover-value">{turns}</span>
                  </div>
                  <div className="lunac-side-chat__usage-popover-grid">
                    <span className="lunac-side-chat__usage-popover-item">
                      <span className="lunac-side-chat__usage-popover-label">输入字符</span>
                      <span className="lunac-side-chat__usage-popover-value">
                        {formatTokenCount(inputChars)}
                      </span>
                    </span>
                    <span className="lunac-side-chat__usage-popover-item">
                      <span className="lunac-side-chat__usage-popover-label">输出字符</span>
                      <span className="lunac-side-chat__usage-popover-value">
                        {formatTokenCount(outputChars)}
                      </span>
                    </span>
                    <span className="lunac-side-chat__usage-popover-item">
                      <span className="lunac-side-chat__usage-popover-label">总字符</span>
                      <span className="lunac-side-chat__usage-popover-value">
                        {formatTokenCount(totalChars)}
                      </span>
                    </span>
                    <span className="lunac-side-chat__usage-popover-item">
                      <span className="lunac-side-chat__usage-popover-label">估算 tokens</span>
                      <span className="lunac-side-chat__usage-popover-value">
                        {formatTokenCount(approxTokens)}
                      </span>
                    </span>
                    <span className="lunac-side-chat__usage-popover-item">
                      <span className="lunac-side-chat__usage-popover-label">当前模型</span>
                      <span className="lunac-side-chat__usage-popover-value">{modelLabel}</span>
                    </span>
                    <span className="lunac-side-chat__usage-popover-item">
                      <span className="lunac-side-chat__usage-popover-label">同步主上下文</span>
                      <span className="lunac-side-chat__usage-popover-value">
                        {snapshot.syncMainContext ? "已开启" : "已关闭"}
                      </span>
                    </span>
                  </div>
                  {onOpenUsageSettings ? (
                    <button
                      type="button"
                      className="lunac-side-chat__usage-popover-entry"
                      data-testid="side-chat-usage-detail-entry"
                      onClick={() => {
                        setUsagePopoverOpen(false);
                        onOpenUsageSettings();
                      }}
                    >
                      {`${USAGE_DETAIL_ENTRY_LABEL} →`}
                    </button>
                  ) : null}
                </div>
              ) : null}
            </div>
            <div className="lunac-input-card__slot lunac-input-card__slot--right">
              <span className="lunac-input-card__usage-count">
                {formatTokenCount(contextUsed)}
                <span className="lunac-input-card__usage-limit">
                  {" / "}
                  {formatTokenCount(windowLimit)}
                </span>
              </span>
              <div
                className="lunac-input-card__usage-track"
                role="progressbar"
                aria-label="上下文占用"
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={contextPercent}
              >
                <span
                  className="lunac-input-card__usage-fill"
                  style={{ width: `${contextPercent}%` }}
                />
              </div>
              <span className="lunac-input-card__usage-percent">{contextPercent}%</span>
              <button
                type="button"
                className="lunac-input-card__usage-capsule lunac-input-card__usage-capsule--right"
                data-testid="side-chat-context-capsule"
                aria-label="打开上下文标签页"
                title="打开上下文"
                onClick={() => onOpenContextTab?.()}
              >
                {CONTEXT_CAPSULE_LABEL}
              </button>
            </div>
          </div>

          <div className="lunac-side-chat__composer-row">
            <button
              type="button"
              className="lunac-side-chat__icon-button"
              aria-label="添加附件"
              title="添加附件"
              onClick={() => fileRef.current?.click()}
            >
              <PlusIcon />
            </button>

            <div className="lunac-side-chat__model">
              <button
                type="button"
                className="lunac-side-chat__model-button"
                aria-label="选择侧对话模型"
                aria-haspopup="listbox"
                aria-expanded={modelMenuOpen}
                title={effectiveModelId ? `侧对话模型：${modelLabel}` : `跟随主对话：${modelLabel}`}
                onClick={() => {
                  setSessionMenuOpen(false);
                  setUsagePopoverOpen(false);
                  setModelMenuOpen((open) => !open);
                }}
              >
                <span className="lunac-side-chat__model-name">{modelLabel}</span>
                <ChevronDownIcon />
              </button>
              {modelMenuOpen ? (
                <div className="lunac-side-chat__menu" role="listbox" aria-label="侧对话模型">
                  {(models ?? []).map((model) => (
                    <div
                      key={model.id}
                      role="option"
                      aria-selected={model.id === effectiveModelId}
                      className="lunac-side-chat__option"
                      onClick={() => {
                        controller.setModel(model.id);
                        setModelMenuOpen(false);
                      }}
                    >
                      <span className="lunac-side-chat__option-name">{model.name}</span>
                    </div>
                  ))}
                  {(models ?? []).length === 0 ? (
                    <div className="lunac-side-chat__option lunac-side-chat__option--empty">
                      尚未配置模型
                    </div>
                  ) : null}
                </div>
              ) : null}
            </div>

            <span className="lunac-side-chat__spacer" />

            {snapshot.busy ? (
              <span className="lunac-side-chat__breath" aria-hidden="true">
                <i />
                <i />
                <i />
              </span>
            ) : null}

            {/* 同步主上下文：紧凑 Icon 开关（开启时主色调高亮）。 */}
            <button
              type="button"
              className="lunac-side-chat__icon-button"
              data-testid="side-chat-sync-toggle"
              data-active={snapshot.syncMainContext ? "true" : "false"}
              aria-label="同步主上下文"
              aria-pressed={snapshot.syncMainContext}
              title="同步主上下文"
              onClick={() => {
                controller.setSyncMainContext(!snapshot.syncMainContext);
                if (!snapshot.syncMainContext) {
                  onSync?.();
                }
              }}
            >
              <SyncIcon />
            </button>

            {snapshot.busy ? (
              <button
                type="button"
                className="lunac-side-chat__icon-submit lunac-side-chat__stop"
                aria-label="停止侧对话"
                title="停止"
                onClick={() => {
                  onStop?.();
                  controller.stop();
                }}
              >
                <StopIcon />
              </button>
            ) : (
              <button
                type="button"
                className="lunac-side-chat__icon-submit lunac-side-chat__send"
                aria-label="发送侧对话"
                title="发送"
                disabled={!input.trim() && attachments.length === 0}
                onClick={send}
              >
                <SendIcon />
              </button>
            )}
          </div>
        </div>
      </footer>
    </aside>
  );
}
