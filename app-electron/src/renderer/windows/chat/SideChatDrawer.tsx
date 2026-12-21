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

import { ChatMarkdown } from "./ChatMarkdown";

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

/** First message → session title (24 chars, single line). */
export function sideChatTitle(text: string): string {
  const flat = text.replace(/\s+/g, " ").trim();
  if (!flat) {
    return SIDE_CHAT_DEFAULT_TITLE;
  }
  return safeHead(flat, SIDE_CHAT_TITLE_CHARS);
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
    // 首条消息截取前 24 字作为会话标题。
    if (session.messages.length === 1 || session.title === SIDE_CHAT_DEFAULT_TITLE) {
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
  onClear?: () => void;
  onSync?: () => boolean | void;
  onQuoteToMain?: (text: string) => void;
  /**
   * A selection excerpt from the chat capsule. It is prefilled into the input
   * (never auto-sent) so the user can trim it or ask their own question.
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
}

/** Small linear SVG used by the source pill (no emoji, no icon font). */
function SourceIcon() {
  return (
    <svg
      className="lunac-side-chat__source-icon"
      viewBox="0 0 12 12"
      width="10"
      height="10"
      aria-hidden="true"
      focusable="false"
    >
      <path
        d="M4.6 2.4H2.6v7h7V7.4M6.4 2.4h3.2v3.2M9.4 2.6 5.2 6.8"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.1"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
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

export function SideChatDrawer({
  controller,
  onClose,
  onSend,
  onStop,
  onClear,
  onSync,
  onQuoteToMain,
  pending,
  onPendingConsumed,
  models,
  defaultModelId,
  sourceSessionId,
  sourceSessionTitle,
  onJumpToSource,
}: SideChatDrawerProps) {
  const snapshot = useSyncExternalStore(controller.subscribe, controller.getSnapshot);
  const [input, setInput] = useState("");
  const [attachments, setAttachments] = useState<SideChatAttachment[]>([]);
  const [modelMenuOpen, setModelMenuOpen] = useState(false);
  const [sessionMenuOpen, setSessionMenuOpen] = useState(false);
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
  }, [snapshot.activeSessionId]);

  useEffect(() => {
    if (!pending || pending.trim().length === 0 || consumed.current === pending) {
      return;
    }
    consumed.current = pending;
    setInput((current) => (current.trim() ? `${current}\n${pending}` : pending));
    onPendingConsumed?.();
  }, [pending, onPendingConsumed]);

  useEffect(() => {
    const node = listRef.current;
    if (node) {
      node.scrollTop = node.scrollHeight;
    }
  }, [snapshot.messages.length, snapshot.busy]);

  const send = () => {
    const text = input.trim();
    if (!text && attachments.length === 0) {
      return;
    }
    if (controller.send(text, onSend, attachments)) {
      setInput("");
      setAttachments([]);
    }
  };

  const addFiles = (files: FileList | File[] | null) => {
    if (!files || files.length === 0) {
      return;
    }
    const picked = Array.from(files).map(readFileAttachment);
    setAttachments((current) => [...current, ...picked]);
  };

  const resolvedSourceTitle = snapshot.sourceSessionTitle || sourceSessionTitle || "";
  const resolvedSourceId = snapshot.sourceSessionId || sourceSessionId || "";
  const canJumpToSource = Boolean(resolvedSourceId && onJumpToSource);

  const effectiveModelId = snapshot.modelId || defaultModelId || "";
  const effectiveModel = (models ?? []).find((model) => model.id === effectiveModelId);
  const modelLabel = effectiveModel?.name || effectiveModelId || "默认模型";

  const rounds = snapshot.messages.filter((message) => message.mine).length;
  const chars = snapshot.messages.reduce((sum, message) => sum + message.text.length, 0);
  const charLabel = chars >= 1000 ? `约 ${(chars / 1000).toFixed(1)}k chars` : `约 ${chars} chars`;

  const sessions = snapshot.sessions;

  return (
    <aside
      className="lunac-side-chat lunac-side-chat--tab"
      data-testid="side-chat-drawer"
      aria-label="侧对话"
    >
      <header className="lunac-side-chat__header">
        <div className="lunac-side-chat__head">
          {resolvedSourceTitle ? (
            canJumpToSource ? (
              <button
                type="button"
                className="lunac-side-chat__source"
                title={`回到主会话：${resolvedSourceTitle}`}
                onClick={() => onJumpToSource?.(resolvedSourceId)}
              >
                <SourceIcon />
                <span>引用自：{resolvedSourceTitle}</span>
              </button>
            ) : (
              <span className="lunac-side-chat__source">
                <SourceIcon />
                <span>引用自：{resolvedSourceTitle}</span>
              </span>
            )
          ) : (
            <span className="lunac-side-chat__source lunac-side-chat__source--plain">
              <SourceIcon />
              <span>独立侧对话</span>
            </span>
          )}
          <div className="lunac-side-chat__heading-row">
            <h2 className="lunac-side-chat__heading" title={snapshot.title}>
              {snapshot.title}
            </h2>
            {sessions.length > 1 ? (
              <div className="lunac-side-chat__switch">
                <button
                  type="button"
                  className="lunac-side-chat__switch-button"
                  aria-label="切换侧对话"
                  aria-haspopup="listbox"
                  aria-expanded={sessionMenuOpen}
                  onClick={() => {
                    setModelMenuOpen(false);
                    setSessionMenuOpen((open) => !open);
                  }}
                >
                  {sessions.length} 个
                </button>
                {sessionMenuOpen ? (
                  <div className="lunac-side-chat__menu" role="listbox" aria-label="侧对话会话">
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
                        {session.sourceSessionTitle ? (
                          <span className="lunac-side-chat__option-hint">
                            {session.sourceSessionTitle}
                          </span>
                        ) : null}
                      </div>
                    ))}
                  </div>
                ) : null}
              </div>
            ) : null}
          </div>
        </div>
        <div className="lunac-side-chat__tools">
          <button
            type="button"
            className="lunac-side-chat__tool"
            aria-pressed={snapshot.syncMainContext}
            aria-label="同步主上下文"
            onClick={() => {
              controller.setSyncMainContext(!snapshot.syncMainContext);
              if (!snapshot.syncMainContext) {
                onSync?.();
              }
            }}
          >
            同步主上下文
          </button>
          <button
            type="button"
            className="lunac-side-chat__tool"
            aria-label="新建侧对话"
            onClick={() => {
              controller.createSession({
                ...(resolvedSourceId ? { sourceSessionId: resolvedSourceId } : {}),
                ...(resolvedSourceTitle ? { sourceSessionTitle: resolvedSourceTitle } : {}),
              });
            }}
          >
            新建
          </button>
          <button
            type="button"
            className="lunac-side-chat__tool"
            onClick={() => {
              controller.clear();
              onClear?.();
            }}
          >
            清空
          </button>
          {onClose ? (
            <button
              type="button"
              className="lunac-side-chat__tool"
              aria-label="关闭侧对话"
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

      <div className="lunac-side-chat__context-bar">
        <span
          className="lunac-side-chat__context-sync"
          data-on={snapshot.syncMainContext ? "true" : "false"}
        >
          {snapshot.syncMainContext
            ? `已同步主上下文 · ${snapshot.mainContextCount} 条`
            : "独立侧对话"}
        </span>
        <span className="lunac-side-chat__context-stat">
          {rounds} 轮 · {charLabel}
        </span>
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
          <div className="lunac-side-chat__composer-row">
            <button
              type="button"
              className="lunac-side-chat__attach"
              aria-label="添加附件"
              onClick={() => fileRef.current?.click()}
            >
              <PaperclipIcon />
            </button>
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
                  setModelMenuOpen((open) => !open);
                }}
              >
                <span className="lunac-side-chat__model-name">{modelLabel}</span>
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
            {snapshot.busy ? (
              <span className="lunac-side-chat__breath" aria-hidden="true">
                <i />
                <i />
                <i />
              </span>
            ) : null}
            {snapshot.busy ? (
              <button
                type="button"
                className="lunac-side-chat__stop"
                aria-label="停止侧对话"
                onClick={() => {
                  onStop?.();
                  controller.stop();
                }}
              >
                停止
              </button>
            ) : (
              <button
                type="button"
                className="lunac-side-chat__send"
                aria-label="发送侧对话"
                disabled={!input.trim() && attachments.length === 0}
                onClick={send}
              >
                发送
              </button>
            )}
          </div>
        </div>
      </footer>
    </aside>
  );
}
