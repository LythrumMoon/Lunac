/**
 * Side Chat drawer (EM-10), ported from `side_chat.dart`.
 *
 * State lives in `SideChatController`, so closing the drawer only stops
 * rendering: messages, the pending turn and sync state survive. The panel is
 * visibly read-only and only offers quoting completed answers back to main.
 * It lives in the Preview `侧对话` tab, so it fills the tab edge to edge and
 * its header wraps instead of clipping `同步主上下文` / `清空`.
 */

import { useEffect, useRef, useState, useSyncExternalStore } from "react";

export interface SideChatMessage {
  text: string;
  mine: boolean;
  complete: boolean;
}

export interface SideChatContext {
  messages: Array<{ role: string; content: string }>;
  compactionSummary?: string;
}

export interface SideChatSnapshot {
  messages: SideChatMessage[];
  busy: boolean;
  error: string | null;
  syncMainContext: boolean;
  contextSynced: boolean;
  running: boolean;
}

export type SideChatSender = (text: string) => boolean;

/** Where the side-chat transcript is kept across app launches. */
export const SIDE_CHAT_STORAGE_KEY = "lunac.preview.sideChat";
/** Caps so a long side conversation cannot bloat localStorage. */
const SIDE_CHAT_MAX_MESSAGES = 40;
const SIDE_CHAT_MAX_MESSAGE_CHARS = 8_000;

function readStoredSideChat(): SideChatMessage[] {
  if (typeof window === "undefined") {
    return [];
  }
  try {
    const raw = window.localStorage.getItem(SIDE_CHAT_STORAGE_KEY);
    if (!raw) {
      return [];
    }
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) {
      return [];
    }
    return parsed.filter(
      (item): item is SideChatMessage =>
        typeof item === "object" &&
        item !== null &&
        typeof (item as SideChatMessage).text === "string" &&
        typeof (item as SideChatMessage).mine === "boolean",
    ).map((item) => ({
      text: item.text,
      mine: item.mine,
      complete: item.complete !== false,
    }));
  } catch {
    return [];
  }
}

function writeStoredSideChat(messages: readonly SideChatMessage[]): void {
  if (typeof window === "undefined") {
    return;
  }
  try {
    const kept = messages.slice(-SIDE_CHAT_MAX_MESSAGES).map((message) => ({
      text: message.text.length > SIDE_CHAT_MAX_MESSAGE_CHARS
        ? message.text.slice(0, SIDE_CHAT_MAX_MESSAGE_CHARS)
        : message.text,
      mine: message.mine,
      complete: message.complete,
    }));
    window.localStorage.setItem(SIDE_CHAT_STORAGE_KEY, JSON.stringify(kept));
  } catch {
    // Storage disabled or full: the in-memory transcript still works.
  }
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
  private messages: SideChatMessage[] = [];
  private pending: string | null = null;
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
    this.messages = readStoredSideChat();
    this.snapshot = this.buildSnapshot();
  }

  getSnapshot = (): SideChatSnapshot => this.snapshot;

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  get busy(): boolean {
    return this.pending !== null;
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

  send(text: string, sender?: SideChatSender): boolean {
    const body = text.trim();
    if (!body || this.busy) {
      return false;
    }
    const send = sender ?? this.sender;
    if (send && !send(body)) {
      this.error = "发送失败：侧对话没有应答";
      this.commit();
      return false;
    }
    if (this.syncFlag && !this.contextSynced) {
      this.contextSynced = Boolean(this.contextSnapshot?.());
    }
    this.error = null;
    this.pending = body;
    this.reply = "";
    this.messages = [...this.messages, { text: body, mine: true, complete: true }];
    this.persist();
    this.commit();
    return true;
  }

  /** Stream a delta from the side slot. */
  receiveDelta(delta: string): void {
    if (!this.pending) {
      return;
    }
    this.reply += delta;
    this.upsertReply(false);
    this.commit();
  }

  /** Finalize the turn with the final text (or the accumulated delta). */
  finish(text?: string): void {
    if (!this.pending) {
      return;
    }
    const finalText = (text ?? this.reply).trim();
    if (finalText) {
      this.upsertReply(true, finalText);
    }
    this.pending = null;
    this.reply = "";
    this.persist();
    this.commit();
  }

  stop(): void {
    if (!this.pending) {
      return;
    }
    this.finish("（已停止）");
  }

  clear(): void {
    this.messages = [];
    this.pending = null;
    this.reply = "";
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

  private upsertReply(complete: boolean, text?: string): void {
    const body = text ?? this.reply;
    const last = this.messages[this.messages.length - 1];
    if (last && !last.mine) {
      this.messages = [
        ...this.messages.slice(0, -1),
        { text: body, mine: false, complete },
      ];
    } else {
      this.messages = [...this.messages, { text: body, mine: false, complete }];
    }
  }

  private commit(): void {
    this.snapshot = this.buildSnapshot();
    for (const listener of this.listeners) {
      listener();
    }
  }

  /**
   * Snapshot the transcript to localStorage. Called on turn boundaries only —
   * not from `commit()`, which also runs for every streamed delta.
   */
  private persist(): void {
    writeStoredSideChat(this.messages);
  }

  private buildSnapshot(): SideChatSnapshot {
    return {
      messages: this.messages.map((message) => ({ ...message })),
      busy: this.pending !== null,
      error: this.error,
      syncMainContext: this.syncFlag,
      contextSynced: this.contextSynced,
      running: this.pending !== null,
    };
  }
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
}: SideChatDrawerProps) {
  const snapshot = useSyncExternalStore(controller.subscribe, controller.getSnapshot);
  const [input, setInput] = useState("");
  const consumed = useRef<string | null>(null);
  const listRef = useRef<HTMLDivElement>(null);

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
    if (!text) {
      return;
    }
    if (controller.send(text, onSend)) {
      setInput("");
    }
  };

  return (
    <aside
      className="lunac-side-chat lunac-side-chat--tab"
      data-testid="side-chat-drawer"
      aria-label="侧对话"
    >
      <header className="lunac-side-chat__header">
        <div className="lunac-side-chat__head-main">
          <span className="lunac-side-chat__title">侧对话</span>
          <span className="lunac-side-chat__readonly">只读</span>
        </div>
        <div className="lunac-side-chat__tools">
          <button
            type="button"
            className="lunac-side-chat__tool"
            aria-pressed={snapshot.syncMainContext}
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
              key={`${index}:${message.mine ? "me" : "ai"}`}
              className="lunac-side-chat__message"
              data-mine={message.mine ? "true" : "false"}
              data-complete={message.complete ? "true" : "false"}
            >
              <div className="lunac-side-chat__bubble">{message.text}</div>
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
          <textarea
            className="lunac-side-chat__input"
            aria-label="侧对话输入"
            rows={1}
            value={input}
            placeholder="问点什么，回车发送"
            onChange={(event) => setInput(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter" && !event.shiftKey) {
                event.preventDefault();
                if (!snapshot.busy) {
                  send();
                }
              }
            }}
          />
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
              disabled={!input.trim()}
              onClick={send}
            >
              发送
            </button>
          )}
        </div>
      </footer>
    </aside>
  );
}
