/**
 * Auto-reconnecting, per-slot WebSocket multiplexer.
 *
 * Mirrors Flutter `AgentChannel`: each slot owns its own socket, event buffer
 * and subscriber set, so switching away never lets one session's events leak
 * into another. Background slots keep at most 4000 events, dropping the oldest
 * first; activating a slot flushes its buffer in arrival order.
 */

import { agentWsUrl } from "./daemonClient";
import type { AgentEvent, AgentSlot, DaemonHandshake } from "./types";

export interface SocketLike {
  readyState: number;
  close(): void;
  send?(data: string): void;
  onopen: ((event?: unknown) => void) | null;
  onmessage: ((event: { data: unknown }) => void) | null;
  onclose: ((event?: unknown) => void) | null;
  onerror: ((event?: unknown) => void) | null;
}

export type SocketFactory = (url: string) => SocketLike;

export interface SlotChannelOptions {
  slot: AgentSlot;
  url: string;
  createSocket?: SocketFactory;
  reconnectBaseMs?: number;
  reconnectMaxMs?: number;
  maxBuffer?: number;
}

export interface AgentWsClientOptions {
  handshake: DaemonHandshake;
  host?: string;
  createSocket?: SocketFactory;
  reconnectBaseMs?: number;
  reconnectMaxMs?: number;
  maxBuffer?: number;
}

export const DEFAULT_MAX_BUFFER = 4000;
export const DEFAULT_RECONNECT_BASE_MS = 250;
export const DEFAULT_RECONNECT_MAX_MS = 5000;

const OPEN = 1;

function defaultSocketFactory(url: string): SocketLike {
  // The renderer runs in Chromium; tests always inject a fake factory.
  return new WebSocket(url) as unknown as SocketLike;
}

function parseMessage(data: unknown): AgentEvent | null {
  let value: unknown = data;
  if (typeof data === "string") {
    try {
      value = JSON.parse(data);
    } catch {
      return null;
    }
  }
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    return null;
  }
  return value as AgentEvent;
}

export class SlotChannel {
  readonly slot: AgentSlot;
  readonly url: string;
  private readonly createSocket: SocketFactory;
  private readonly reconnectBaseMs: number;
  private readonly reconnectMaxMs: number;
  private readonly maxBuffer: number;

  private socket: SocketLike | null = null;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private reconnectAttempt = 0;
  private closed = false;
  private active = true;
  private readonly buffer: AgentEvent[] = [];
  private readonly listeners = new Set<(event: AgentEvent) => void>();

  constructor(options: SlotChannelOptions) {
    this.slot = options.slot;
    this.url = options.url;
    this.createSocket = options.createSocket ?? defaultSocketFactory;
    this.reconnectBaseMs = options.reconnectBaseMs ?? DEFAULT_RECONNECT_BASE_MS;
    this.reconnectMaxMs = options.reconnectMaxMs ?? DEFAULT_RECONNECT_MAX_MS;
    this.maxBuffer = options.maxBuffer ?? DEFAULT_MAX_BUFFER;
  }

  get isOpen(): boolean {
    return this.socket !== null && this.socket.readyState === OPEN;
  }

  get activeSlot(): boolean {
    return this.active;
  }

  /** Events waiting for an active subscriber. */
  get pendingCount(): number {
    return this.buffer.length;
  }

  get buffered(): readonly AgentEvent[] {
    return this.buffer;
  }

  connect(): void {
    if (this.closed || this.socket !== null) {
      return;
    }
    const socket = this.createSocket(this.url);
    this.socket = socket;
    socket.onopen = () => {
      if (this.socket === socket) {
        this.reconnectAttempt = 0;
      }
    };
    socket.onmessage = (event) => {
      if (this.socket !== socket) {
        return;
      }
      const message = parseMessage(event.data);
      if (message) {
        this.deliver(message);
      }
    };
    socket.onerror = () => this.dropSocket(socket);
    socket.onclose = () => this.dropSocket(socket);
  }

  /** Manual close: no reconnect after this. */
  close(): void {
    this.closed = true;
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    const socket = this.socket;
    this.socket = null;
    if (socket) {
      socket.onopen = null;
      socket.onmessage = null;
      socket.onerror = null;
      socket.onclose = null;
      try {
        socket.close();
      } catch {
        // A fake or already-closed socket is fine.
      }
    }
    this.listeners.clear();
  }

  send(data: string): boolean {
    if (!this.socket || this.socket.readyState !== OPEN || !this.socket.send) {
      return false;
    }
    try {
      this.socket.send(data);
      return true;
    } catch {
      return false;
    }
  }

  subscribe(listener: (event: AgentEvent) => void): () => void {
    this.listeners.add(listener);
    this.flush();
    return () => this.listeners.delete(listener);
  }

  activate(): void {
    this.active = true;
    this.flush();
  }

  deactivate(): void {
    this.active = false;
  }

  /** Test hook: route an event through the same delivery contract. */
  debugDeliver(event: AgentEvent): void {
    this.deliver(event);
  }

  private deliver(event: AgentEvent): void {
    if (this.active && this.listeners.size > 0) {
      for (const listener of this.listeners) {
        listener(event);
      }
      return;
    }
    if (this.buffer.length >= this.maxBuffer) {
      this.buffer.shift();
    }
    this.buffer.push(event);
  }

  private flush(): void {
    if (!this.active || this.buffer.length === 0 || this.listeners.size === 0) {
      return;
    }
    const pending = this.buffer.splice(0, this.buffer.length);
    for (const event of pending) {
      for (const listener of this.listeners) {
        listener(event);
      }
    }
  }

  private dropSocket(socket: SocketLike): void {
    if (this.socket !== socket) {
      return;
    }
    this.socket = null;
    socket.onopen = null;
    socket.onmessage = null;
    socket.onerror = null;
    socket.onclose = null;
    if (this.closed) {
      return;
    }
    try {
      socket.close();
    } catch {
      // Already closed.
    }
    const delay = Math.min(
      this.reconnectMaxMs,
      this.reconnectBaseMs * 2 ** this.reconnectAttempt,
    );
    this.reconnectAttempt += 1;
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      this.connect();
    }, delay);
  }
}

export class AgentWsClient {
  private readonly handshake: DaemonHandshake;
  private readonly host: string;
  private readonly createSocket?: SocketFactory;
  private readonly reconnectBaseMs: number;
  private readonly reconnectMaxMs: number;
  private readonly maxBuffer: number;
  private readonly channels = new Map<string, SlotChannel>();

  constructor(options: AgentWsClientOptions) {
    this.handshake = options.handshake;
    this.host = options.host ?? "127.0.0.1";
    this.createSocket = options.createSocket;
    this.reconnectBaseMs = options.reconnectBaseMs ?? DEFAULT_RECONNECT_BASE_MS;
    this.reconnectMaxMs = options.reconnectMaxMs ?? DEFAULT_RECONNECT_MAX_MS;
    this.maxBuffer = options.maxBuffer ?? DEFAULT_MAX_BUFFER;
  }

  channel(slot: AgentSlot): SlotChannel {
    const key = String(slot);
    let channel = this.channels.get(key);
    if (!channel) {
      channel = new SlotChannel({
        slot,
        url: agentWsUrl(this.handshake, slot, this.host),
        createSocket: this.createSocket,
        reconnectBaseMs: this.reconnectBaseMs,
        reconnectMaxMs: this.reconnectMaxMs,
        maxBuffer: this.maxBuffer,
      });
      this.channels.set(key, channel);
      channel.connect();
    }
    return channel;
  }

  subscribe(slot: AgentSlot, listener: (event: AgentEvent) => void): () => void {
    return this.channel(slot).subscribe(listener);
  }

  activate(slot: AgentSlot): void {
    this.channel(slot).activate();
  }

  deactivate(slot: AgentSlot): void {
    this.channel(slot).deactivate();
  }

  pendingCount(slot: AgentSlot): number {
    return this.channels.get(String(slot))?.pendingCount ?? 0;
  }

  closeSlot(slot: AgentSlot): void {
    const key = String(slot);
    const channel = this.channels.get(key);
    if (!channel) {
      return;
    }
    channel.close();
    this.channels.delete(key);
  }

  close(): void {
    for (const channel of this.channels.values()) {
      channel.close();
    }
    this.channels.clear();
  }
}
