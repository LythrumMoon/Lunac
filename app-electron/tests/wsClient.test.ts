import { afterEach, describe, expect, it, vi } from "vitest";

import type { AgentEvent, DaemonHandshake } from "../src/renderer/api/types";
import {
  AgentWsClient,
  DEFAULT_MAX_BUFFER,
  SlotChannel,
  type SocketLike,
} from "../src/renderer/api/wsClient";

const handshake: DaemonHandshake = {
  port: 53421,
  token: "0123456789abcdef",
  pid: 4242,
};

class FakeSocket implements SocketLike {
  readyState = 0;
  closed = false;
  readonly sent: string[] = [];
  onopen: ((event?: unknown) => void) | null = null;
  onmessage: ((event: { data: unknown }) => void) | null = null;
  onclose: ((event?: unknown) => void) | null = null;
  onerror: ((event?: unknown) => void) | null = null;

  constructor(readonly url: string) {}

  emitOpen(): void {
    this.readyState = 1;
    this.onopen?.();
  }

  emitMessage(data: unknown): void {
    this.onmessage?.({ data });
  }

  send(data: string): void {
    this.sent.push(data);
  }

  emitClose(): void {
    this.readyState = 3;
    this.onclose?.();
  }

  close(): void {
    this.closed = true;
    this.readyState = 3;
  }
}

function setup(overrides: { maxBuffer?: number } = {}) {
  const sockets: FakeSocket[] = [];
  const client = new AgentWsClient({
    handshake,
    createSocket: (url) => {
      const socket = new FakeSocket(url);
      sockets.push(socket);
      return socket;
    },
    reconnectBaseMs: 100,
    reconnectMaxMs: 1000,
    maxBuffer: overrides.maxBuffer,
  });
  return { client, sockets };
}

const cleanup: AgentWsClient[] = [];
function tracked(client: AgentWsClient): AgentWsClient {
  cleanup.push(client);
  return client;
}

afterEach(() => {
  for (const client of cleanup.splice(0)) {
    client.close();
  }
  vi.useRealTimers();
});

describe("AgentWsClient slot isolation", () => {
  it("opens one socket per slot and never crosses events", () => {
    const { client, sockets } = setup();
    tracked(client);
    const chat1: AgentEvent[] = [];
    const chat2: AgentEvent[] = [];
    client.subscribe("chat1", (event) => chat1.push(event));
    client.subscribe("chat2", (event) => chat2.push(event));

    expect(sockets).toHaveLength(2);
    expect(sockets[0].url).toContain("/ws/agent/chat1?token=");
    expect(sockets[1].url).toContain("/ws/agent/chat2?token=");

    client.channel("chat1").debugDeliver({ type: "text", text: "one" });
    expect(chat1).toEqual([{ type: "text", text: "one" }]);
    expect(chat2).toEqual([]);

    client.channel("chat2").debugDeliver({ type: "text", text: "two" });
    expect(chat1).toHaveLength(1);
    expect(chat2).toEqual([{ type: "text", text: "two" }]);
  });

  it("buffers a background slot without growing past 4000 events", () => {
    const { client } = setup();
    tracked(client);
    const channel = client.channel("chat9");
    channel.deactivate();
    for (let index = 0; index < DEFAULT_MAX_BUFFER + 5; index += 1) {
      channel.debugDeliver({ type: "text", index });
    }
    expect(DEFAULT_MAX_BUFFER).toBe(4000);
    expect(channel.pendingCount).toBe(4000);
    expect(channel.buffered[0]).toEqual({ type: "text", index: 5 });
    expect(channel.buffered[3999]).toEqual({ type: "text", index: 4004 });
  });
});

describe("AgentWsClient buffering", () => {
  it("replays buffered events in order when the slot is activated", () => {
    const { client } = setup({ maxBuffer: 3 });
    tracked(client);
    const channel = client.channel("chat1");
    channel.deactivate();
    for (const text of ["e1", "e2", "e3", "e4", "e5"]) {
      channel.debugDeliver({ type: "text", text });
    }
    expect(channel.pendingCount).toBe(3);

    const received: AgentEvent[] = [];
    channel.subscribe((event) => received.push(event));
    expect(received).toEqual([]);

    channel.activate();
    expect(received.map((event) => event.text)).toEqual(["e3", "e4", "e5"]);
    expect(channel.pendingCount).toBe(0);

    channel.debugDeliver({ type: "text", text: "e6" });
    expect(received.map((event) => event.text)).toEqual(["e3", "e4", "e5", "e6"]);
  });

  it("parses JSON frames and ignores malformed payloads", () => {
    const { client, sockets } = setup();
    tracked(client);
    const received: AgentEvent[] = [];
    client.subscribe("main", (event) => received.push(event));

    sockets[0].emitMessage('{"type":"hello","slot":"main","running":false}');
    sockets[0].emitMessage("not-json");
    sockets[0].emitMessage("[1,2,3]");
    sockets[0].emitMessage('{"type":"text","text":"ok"}');

    expect(received).toEqual([
      { type: "hello", slot: "main", running: false },
      { type: "text", text: "ok" },
    ]);
  });
});

describe("AgentWsClient reconnect", () => {
  it("reconnects with exponential backoff and resets after a successful open", () => {
    vi.useFakeTimers();
    const { client, sockets } = setup();
    tracked(client);
    client.subscribe("main", () => undefined);
    expect(sockets).toHaveLength(1);

    sockets[0].emitClose();
    vi.advanceTimersByTime(99);
    expect(sockets).toHaveLength(1);
    vi.advanceTimersByTime(1);
    expect(sockets).toHaveLength(2);

    sockets[1].emitOpen();
    sockets[1].emitClose();
    vi.advanceTimersByTime(100);
    expect(sockets).toHaveLength(3);

    sockets[2].emitClose();
    vi.advanceTimersByTime(199);
    expect(sockets).toHaveLength(3);
    vi.advanceTimersByTime(1);
    expect(sockets).toHaveLength(4);
  });

  it("stays closed after a manual close", () => {
    vi.useFakeTimers();
    const { client, sockets } = setup();
    tracked(client);
    client.channel("chat1");
    sockets[0].emitClose();
    expect(sockets).toHaveLength(1);

    client.closeSlot("chat1");
    vi.advanceTimersByTime(10_000);
    expect(sockets).toHaveLength(1);
  });
});

describe("AgentWsClient send", () => {
  it("only sends while the socket is open", () => {
    const { client, sockets } = setup();
    tracked(client);
    const channel: SlotChannel = client.channel("main");
    expect(channel.send("first")).toBe(false);
    sockets[0].emitOpen();
    expect(channel.isOpen).toBe(true);
    expect(channel.send("second")).toBe(true);
    expect(sockets[0].sent).toEqual(["second"]);
  });
});
