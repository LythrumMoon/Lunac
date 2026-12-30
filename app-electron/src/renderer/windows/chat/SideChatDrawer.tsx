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
  attachmentLabel,
  attachmentsFromFiles,
  ChatInputCard,
  quoteContextBlock,
} from "./ChatInputCard";
import type { InputAttachment, QuoteChip } from "./ChatInputCard";
import { ChatStream } from "./ChatStream";
import type { ChatTurn, ChatTurnAttachment } from "./ChatStream";
import { clipSessionTitle, summarizeSessionTitle } from "./SessionSidebar";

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
  /** User labels; absent in older saves, treated as an empty list. */
  tags?: string[];
  messages: SideChatMessage[];
  createdAt: number;
  updatedAt: number;
}

export interface SideChatSessionSummary {
  id: string;
  title: string;
  sourceSessionId?: string;
  sourceSessionTitle?: string;
  tags?: string[];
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
  tags: string[];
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
  quotes: QuoteChip[];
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
/** Caps for the per-session tag list (mirrored to localStorage). */
const SIDE_CHAT_MAX_TAGS = 8;
const SIDE_CHAT_TAG_CHARS = 16;
/** Monotonic suffix for attachment ids (two picks in the same ms must differ). */
let attachmentSeq = 0;

/** Trim / de-dupe / clip one tag; empty means "not a valid tag". */
function normalizeTag(raw: string): string {
  const cleaned = (raw ?? "").replace(/^#+/, "").trim();
  return cleaned.length > SIDE_CHAT_TAG_CHARS
    ? safeHead(cleaned, SIDE_CHAT_TAG_CHARS).trim()
    : cleaned;
}

function normalizeTags(raw: unknown): string[] {
  if (!Array.isArray(raw)) {
    return [];
  }
  const out: string[] = [];
  for (const item of raw) {
    if (typeof item !== "string") {
      continue;
    }
    const tag = normalizeTag(item);
    if (tag && !out.includes(tag)) {
      out.push(tag);
    }
    if (out.length >= SIDE_CHAT_MAX_TAGS) {
      break;
    }
  }
  return out;
}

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
 * First message → session title. Reuses the main-chat local summary
 * (`summarizeSessionTitle`: attachment noise stripped, politeness shells
 * removed, URL-only prompts turned into a readable short title, 24-char clip)
 * so a side title never glues intent keywords in front of the user's sentence.
 */
export function sideChatTitle(text: string): string {
  const titled = summarizeSessionTitle([{ user: text ?? "" }], "");
  if (!titled || titled === "未命名对话") {
    return SIDE_CHAT_DEFAULT_TITLE;
  }
  return clipSessionTitle(titled, SIDE_CHAT_TITLE_CHARS) || SIDE_CHAT_DEFAULT_TITLE;
}

/**
 * Whole-session title: the same local summary as the main chat, driven by the
 * user's own first sentence. No keyword prefixes are ever stitched in.
 */
function sideChatSessionTitle(messages: readonly SideChatMessage[]): string {
  const turns = messages
    .filter((message) => message.mine)
    .map((message) => ({ user: message.text }));
  if (turns.length === 0) {
    return SIDE_CHAT_DEFAULT_TITLE;
  }
  const titled = summarizeSessionTitle(turns, "");
  if (!titled || titled === "未命名对话") {
    return SIDE_CHAT_DEFAULT_TITLE;
  }
  return clipSessionTitle(titled, SIDE_CHAT_TITLE_CHARS) || SIDE_CHAT_DEFAULT_TITLE;
}

/**
 * Old saves (and sessions created before the first send) can still carry the
 * default/blank title while already holding a user question: derive the same
 * readable summary the live send path produces, so the drawer and the global
 * search never show `新侧对话` next to a conversation that has content.
 */
function repairSideChatTitle(session: SideChatSession): boolean {
  const current = (session.title ?? "").trim();
  if (current && current !== SIDE_CHAT_DEFAULT_TITLE) {
    return false;
  }
  if (!session.messages.some((message) => message.mine && message.text.trim().length > 0)) {
    return false;
  }
  const derived = sideChatSessionTitle(session.messages);
  if (!derived || derived === SIDE_CHAT_DEFAULT_TITLE) {
    return false;
  }
  session.title = derived;
  return true;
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
    tags: normalizeTags(patch.tags),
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
          tags: normalizeTags(item.tags),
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
    ...(session.tags && session.tags.length > 0 ? { tags: session.tags } : {}),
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
    tags: [...(session.tags ?? [])],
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

/** Side-chat attachments use side-chat ids; the main stream wants disk paths. */
function sideToTurnAttachments(
  attachments: readonly SideChatAttachment[] | undefined,
): ChatTurnAttachment[] | undefined {
  if (!attachments || attachments.length === 0) {
    return undefined;
  }
  return attachments.map((attachment) => ({
    id: attachment.id,
    path: attachment.path ?? attachment.name,
    name: attachment.name,
    ...(attachment.src ? { previewUrl: attachment.src } : {}),
    ...(attachment.mime?.startsWith("image/") || attachment.src ? { isImage: true } : {}),
  }));
}

/**
 * Batch 2B：把侧对话的扁平 transcript 配对成主对话的 `ChatTurn[]`，让侧对话能
 * 直接用主对话的 `<ChatStream />` 渲染。每条 `mine: true` 开启一个 turn，紧随
 * 其后的 `mine: false` 填进该 turn 的 `answer`；开头就是 `mine: false` 的孤立
 * 回复也单独成 turn（不丢消息）。
 */
export function sideMessagesToTurns(
  sessionId: string,
  messages: readonly SideChatMessage[],
): ChatTurn[] {
  const turns: ChatTurn[] = [];
  let open: ChatTurn | null = null;
  for (const [index, message] of messages.entries()) {
    const attachments = sideToTurnAttachments(message.attachments);
    if (message.mine) {
      open = {
        id: `${sessionId}:turn-${index}`,
        revision: 0,
        user: message.text,
        answer: "",
        completed: true,
        ...(attachments ? { attachments } : {}),
      };
      turns.push(open);
      continue;
    }
    if (open && !open.answer) {
      open.answer = message.text;
      open.completed = message.complete;
      continue;
    }
    open = {
      id: `${sessionId}:turn-${index}`,
      revision: 0,
      answer: message.text,
      completed: message.complete,
      ...(attachments ? { attachments } : {}),
    };
    turns.push(open);
  }
  return turns;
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
    // 旧存档里「已有首轮提问却仍叫默认标题」的会话，这里一次性补上可读标题。
    if (this.sessions.some((session) => repairSideChatTitle(session))) {
      this.persist();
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

  /** Attach one label to a side chat; trimmed, de-duped, capped, persisted. */
  addTag(sessionId: string, tag: string): boolean {
    const session = this.byId(sessionId);
    const next = normalizeTag(tag);
    if (!session || !next) {
      return false;
    }
    const current = session.tags ?? [];
    if (current.includes(next) || current.length >= SIDE_CHAT_MAX_TAGS) {
      return false;
    }
    session.tags = [...current, next];
    session.updatedAt = Date.now();
    this.persist();
    this.commit();
    return true;
  }

  /** Drop one label from a side chat; unknown labels are a no-op. */
  removeTag(sessionId: string, tag: string): void {
    const session = this.byId(sessionId);
    const current = session?.tags ?? [];
    const next = normalizeTag(tag);
    if (!session || !next || !current.includes(next)) {
      return;
    }
    session.tags = current.filter((item) => item !== next);
    session.updatedAt = Date.now();
    this.persist();
    this.commit();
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
    const currentTitle = (session.title ?? "").trim();
    if (
      !this.lockedTitles.has(session.id) &&
      (session.messages.length === 1 ||
        !currentTitle ||
        currentTitle === SIDE_CHAT_DEFAULT_TITLE)
    ) {
      const derived = sideChatTitle(body || files?.[0]?.name || "");
      if (derived) {
        session.title = derived;
      }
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
      tags: [...(session.tags ?? [])],
      sessions: this.sessions.map((item) => ({
        id: item.id,
        title: item.title,
        sourceSessionId: item.sourceSessionId,
        sourceSessionTitle: item.sourceSessionTitle,
        tags: [...(item.tags ?? [])],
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
  onJumpToSource?: (sessionId: string, quoteText?: string) => void;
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
  onJumpToSource,
}: SideChatDrawerProps) {
  const snapshot = useSyncExternalStore(controller.subscribe, controller.getSnapshot);
  const [input, setInput] = useState("");
  const [attachments, setAttachments] = useState<SideChatAttachment[]>([]);
  const [sessionMenuOpen, setSessionMenuOpen] = useState(false);
  /** Inline tag composer for the active side chat (no modal, no menu). */
  const [tagInputOpen, setTagInputOpen] = useState(false);
  const [tagInput, setTagInput] = useState("");
  /**
   * Batch 2B：主对话引用 / 选区摘录不再塞进输入框正文，改为进主对话同款蓝色
   * 引用胶囊（`QuoteChip`），随会话草稿一起保存 / 恢复。
   */
  const [quotes, setQuotes] = useState<QuoteChip[]>([]);
  const consumed = useRef<string | null>(null);
  const listRef = useRef<HTMLDivElement>(null);
  /** 主对话同款 + 添加附件：走隐藏 file input。 */
  const fileRef = useRef<HTMLInputElement>(null);
  const quoteSeq = useRef(0);
  // Batch 13：草稿属于会话本身。输入框与附件按 activeSessionId 归档，
  // 新建会话没有存档 → 必然是空的；切回旧会话时取回自己那份草稿。
  const draftsRef = useRef<Record<string, SideChatDraft>>({});
  const draftSessionRef = useRef(snapshot.activeSessionId);
  const inputRef = useRef(input);
  inputRef.current = input;
  const attachmentsRef = useRef(attachments);
  attachmentsRef.current = attachments;
  const quotesRef = useRef(quotes);
  quotesRef.current = quotes;

  useEffect(() => {
    const previous = draftSessionRef.current;
    if (previous === snapshot.activeSessionId) {
      return;
    }
    draftsRef.current[previous] = {
      input: inputRef.current,
      attachments: attachmentsRef.current,
      quotes: quotesRef.current,
    };
    const next = draftsRef.current[snapshot.activeSessionId];
    draftSessionRef.current = snapshot.activeSessionId;
    setInput(next ? next.input : "");
    setAttachments(next ? next.attachments : []);
    setQuotes(next ? next.quotes : []);
    // 换会话后旧弹层指向的是另一条会话，必须收起。
    setSessionMenuOpen(false);
    setTagInput("");
    setTagInputOpen(false);
  }, [snapshot.activeSessionId]);

  useEffect(() => {
    if (!pending || pending.trim().length === 0 || consumed.current === pending) {
      return;
    }
    consumed.current = pending;
    const excerpt = pending.replace(/\s+/g, " ").trim();
    if (excerpt) {
      quoteSeq.current += 1;
      const chip: QuoteChip = {
        id: `side-quote-${quoteSeq.current}`,
        turnIndex: 1,
        role: "assistant",
        excerpt,
      };
      setQuotes((current) => [...current, chip]);
    }
    onPendingConsumed?.();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pending, onPendingConsumed]);

  useEffect(() => {
    const node = listRef.current;
    if (node) {
      node.scrollTop = node.scrollHeight;
    }
  }, [snapshot.messages.length, snapshot.busy]);

  /** Batch 2B：模型弹窗交给主对话同款 `ChatInputCard`，这里只留会话下拉的 Esc 收起。 */
  useEffect(() => {
    if (!sessionMenuOpen) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") {
        return;
      }
      event.stopPropagation();
      setSessionMenuOpen(false);
    };
    document.addEventListener("keydown", onKeyDown, true);
    return () => {
      document.removeEventListener("keydown", onKeyDown, true);
    };
  }, [sessionMenuOpen]);

  const send = (composed?: string) => {
    const text = (composed ?? input).trim();
    if (!text && attachments.length === 0 && quotes.length === 0) {
      return;
    }
    // 引用摘录以 `> excerpt` 前缀拼在用户输入前（同主对话引用语义）。
    const quoted = quotes
      .map((quote) => quote.excerpt.replace(/\s+/g, " ").trim())
      .filter(Boolean)
      .map((excerpt) => `> ${excerpt}`)
      .join("\n");
    // ChatInputCard 已按主对话同款拼好指令 / 批注 / 引用上下文；侧对话沿用
    // `> excerpt` 前缀语义，这里只把主对话格式的引用上下文块换成自己的前缀，
    // 正文（含已还原成 `/指令` 的胶囊与批注消息块）原样保留。
    const contextPrefix = quoteContextBlock(quotes).trimEnd();
    let bodyText = text;
    if (contextPrefix && bodyText.startsWith(contextPrefix)) {
      bodyText = bodyText.slice(contextPrefix.length).replace(/^\n+/, "").trim();
    }
    const body = quoted ? `${quoted}\n\n${bodyText}`.trim() : bodyText;
    if (controller.send(body, onSend, attachments)) {
      setInput("");
      setAttachments([]);
      setQuotes([]);
    }
  };

  const commitTag = () => {
    const tag = normalizeTag(tagInput);
    if (tag) {
      controller.addTag(snapshot.activeSessionId, tag);
    }
    setTagInput("");
    setTagInputOpen(false);
  };

  const toSideAttachment = (attachment: InputAttachment): SideChatAttachment => {
    attachmentSeq += 1;
    return {
      id: attachment.id ?? `att-${Date.now().toString(36)}-${attachmentSeq}`,
      name: attachment.name ?? attachmentLabel(attachment),
      ...(attachment.path ? { path: attachment.path } : {}),
      ...(attachment.mime ? { mime: attachment.mime } : {}),
      ...(attachment.src ? { src: attachment.src } : {}),
      ...(typeof attachment.size === "number" ? { size: attachment.size } : {}),
    };
  };

  const toInputAttachment = (attachment: SideChatAttachment): InputAttachment => ({
    id: attachment.id,
    path: attachment.path ?? attachment.name,
    name: attachment.name,
    ...(attachment.mime ? { mime: attachment.mime } : {}),
    ...(attachment.src ? { src: attachment.src } : {}),
    ...(typeof attachment.size === "number" ? { size: attachment.size } : {}),
  });

  const resolvedSourceId = snapshot.sourceSessionId || sourceSessionId || "";

  const effectiveModelId = snapshot.modelId || defaultModelId || "";
  const sessions = snapshot.sessions;
  const turns = sideMessagesToTurns(snapshot.activeSessionId, snapshot.messages);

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
              onClick={() => setSessionMenuOpen((open) => !open)}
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
          <div className="lunac-side-chat__attachments" aria-label="侧对话标签">
            {snapshot.tags.map((tag) => (
              <span key={tag} className="lunac-side-chat__file-chip">
                <span>{`#${tag}`}</span>
                <button
                  type="button"
                  className="lunac-side-chat__tool"
                  aria-label={`移除标签 ${tag}`}
                  title={`移除标签 ${tag}`}
                  onClick={() => controller.removeTag(snapshot.activeSessionId, tag)}
                >
                  ×
                </button>
              </span>
            ))}
            {tagInputOpen ? (
              <span className="lunac-side-chat__composer">
                <input
                  className="lunac-side-chat__input"
                  value={tagInput}
                  autoFocus
                  placeholder="标签名，回车添加"
                  aria-label="添加侧对话标签"
                  maxLength={SIDE_CHAT_TAG_CHARS}
                  onChange={(event) => setTagInput(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key === "Enter") {
                      event.preventDefault();
                      commitTag();
                    } else if (event.key === "Escape") {
                      event.preventDefault();
                      event.stopPropagation();
                      setTagInput("");
                      setTagInputOpen(false);
                    }
                  }}
                  onBlur={commitTag}
                />
              </span>
            ) : (
              <button
                type="button"
                className="lunac-side-chat__tool"
                aria-label="添加标签"
                title="添加标签"
                onClick={() => setTagInputOpen(true)}
              >
                + 标签
              </button>
            )}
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
          <ChatStream
            sessionId={snapshot.activeSessionId}
            turns={turns}
            onQuoteToMain={(turn) => onQuoteToMain?.(sideChatQuote(turn.answer))}
          />
        )}
      </div>

      <footer className="lunac-side-chat__footer">
        <input
          ref={fileRef}
          type="file"
          multiple
          className="lunac-side-chat__file-input"
          aria-hidden="true"
          tabIndex={-1}
          onChange={(event) => {
            const picked = Array.from(event.target.files ?? []);
            event.target.value = "";
            if (picked.length === 0) {
              return;
            }
            // 与主对话 `ChatInputCard.ingestFiles` 完全一致：读取成功才追加附件。
            void attachmentsFromFiles(picked).then((added) => {
              if (added.length > 0) {
                setAttachments((current) => [...current, ...added.map(toSideAttachment)]);
              }
            });
          }}
        />
        <ChatInputCard
          compactSide
          minLines={2}
          value={input}
          onChange={setInput}
          onSend={(composed) => send(composed)}
          running={snapshot.busy}
          onStop={() => {
            onStop?.();
            controller.stop();
          }}
          onAddAttachment={() => fileRef.current?.click()}
          attachments={attachments.map(toInputAttachment)}
          onRemoveAttachment={(id) =>
            setAttachments((current) => current.filter((item) => item.id !== id))
          }
          onAttachFiles={(added) =>
            setAttachments((current) => [...current, ...added.map(toSideAttachment)])
          }
          quotes={quotes}
          onRemoveQuote={(id) => setQuotes((current) => current.filter((item) => item.id !== id))}
          onJumpToQuote={(excerpt) => {
            if (resolvedSourceId) {
              onJumpToSource?.(resolvedSourceId, excerpt);
            }
          }}
          models={models}
          activeModelId={effectiveModelId}
          onSelectModel={(id) => controller.setModel(id)}
          trailingSlot={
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
          }
        />
      </footer>
    </aside>
  );
}
