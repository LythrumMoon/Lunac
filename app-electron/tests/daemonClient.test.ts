import { describe, expect, it } from "vitest";

import {
  agentWsUrl,
  DaemonClient,
  DaemonError,
  eventsWsUrl,
} from "../src/renderer/api/daemonClient";
import type { DaemonHandshake } from "../src/renderer/api/types";

const handshake: DaemonHandshake = { port: 53421, token: "0123456789abcdef", pid: 4242 };

interface Call {
  url: string;
  init: RequestInit;
}

function fakeFetch(body: unknown, status = 200) {
  const calls: Call[] = [];
  const impl = (async (url: string | URL | Request, init?: RequestInit) => {
    calls.push({ url: String(url), init: init ?? {} });
    return new Response(JSON.stringify(body), {
      status,
      headers: { "Content-Type": "application/json" },
    });
  }) as typeof fetch;
  return { calls, impl };
}

describe("DaemonClient", () => {
  it("calls the loopback daemon with the Bearer token", async () => {
    const { calls, impl } = fakeFetch({ status: "idle" });
    const client = new DaemonClient({ handshake, fetchImpl: impl });
    await expect(client.health()).resolves.toEqual({ status: "idle" });
    expect(calls[0].url).toBe("http://127.0.0.1:53421/health");
    const headers = calls[0].init.headers as Record<string, string>;
    expect(headers.Authorization).toBe("Bearer 0123456789abcdef");
  });

  it("lists agent slots and sends raw lines as JSON", async () => {
    const { calls, impl } = fakeFetch({ ok: true, slots: [{ slot: "main", running: false }] });
    const client = new DaemonClient({ handshake, fetchImpl: impl });
    await expect(client.agentSlots()).resolves.toEqual({
      ok: true,
      slots: [{ slot: "main", running: false }],
    });
    await client.agentSend("chat1", "{\"type\":\"user\"}");
    expect(calls[1].url).toBe("http://127.0.0.1:53421/api/agent/chat1/send");
    expect(calls[1].init.method).toBe("POST");
    expect(calls[1].init.body).toBe("{\"line\":\"{\\\"type\\\":\\\"user\\\"}\"}");
    expect((calls[1].init.headers as Record<string, string>)["Content-Type"]).toBe(
      "application/json",
    );
  });

  it("maps approval payloads without wrapping them in line", async () => {
    const { calls, impl } = fakeFetch({ ok: true, slot: "main" });
    const client = new DaemonClient({ handshake, fetchImpl: impl });
    await client.agentApproval("main", {
      request_id: "req-1",
      behavior: "deny",
      updatedInput: { reason: "no" },
    });
    expect(calls[0].init.body).toBe(
      JSON.stringify({
        request_id: "req-1",
        behavior: "deny",
        updatedInput: { reason: "no" },
      }),
    );
  });

  it("throws a typed DaemonError with status and daemon message", async () => {
    const { impl } = fakeFetch({ ok: false, error: "agent not running" }, 409);
    const client = new DaemonClient({ handshake, fetchImpl: impl });
    await expect(client.agentResume("main", "{}")).rejects.toMatchObject({
      name: "DaemonError",
      status: 409,
      message: "agent not running",
    });
    await expect(client.agentResume("main", "{}")).rejects.toBeInstanceOf(DaemonError);
  });

  it("builds tokenized WebSocket URLs for agents and events", () => {
    expect(agentWsUrl(handshake, "chat1")).toBe(
      "ws://127.0.0.1:53421/ws/agent/chat1?token=0123456789abcdef",
    );
    expect(eventsWsUrl(handshake)).toBe(
      "ws://127.0.0.1:53421/ws/events?token=0123456789abcdef",
    );
    expect(agentWsUrl({ ...handshake, token: "a b" }, "main")).toContain("token=a%20b");
  });
});
