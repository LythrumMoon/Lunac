// @vitest-environment jsdom
/**
 * Two status bugs, one root cause: the live `运行中` flag and the transcript
 * were updated through paths that read a stale value.
 *
 * 1. A finished conversation still showed `运行中` in the sidebar. `chat.db`
 *    keeps `running` when the app dies mid-turn, the renderer wrote its own
 *    render-lagged `running` back on the terminal frame, and the history list
 *    trusted the stored status unconditionally.
 * 2. 暂停/停止 did not stop the stream. The button only cleared the local flag;
 *    frames already in flight kept appending to the bubble because the event
 *    handler drained them before consulting that flag.
 */
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  WindowRouter,
  sessionStatusFromHistory,
} from "../src/renderer/windows/WindowRouter";

function json(body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { "Content-Type": "application/json" },
  });
}

class FakeSocket {
  static all: FakeSocket[] = [];
  readonly slot: string;
  readyState = 1;
  closed = false;
  onmessage: ((event: { data: string }) => void) | null = null;

  constructor(url: string) {
    this.slot = decodeURIComponent(url.split("/ws/agent/")[1]?.split("?")[0] ?? "");
    FakeSocket.all.push(this);
  }

  emit(ev: Record<string, unknown>) {
    this.onmessage?.({ data: JSON.stringify({ event: ev }) });
  }

  emitText(text: string) {
    this.emit({
      type: "stream_event",
      event: { type: "content_block_delta", delta: { type: "text_delta", text } },
    });
  }

  close() {
    this.closed = true;
    this.readyState = 3;
  }
}

/** Requests the host sent, as `METHOD path`. */
let calls: string[] = [];
/** Bodies of every `POST /api/chat/history`, so the stored status is visible. */
let historyBodies: Record<string, unknown>[] = [];
/** Rows the fake `chat.db` answers with. */
let storedSessions: Array<Record<string, unknown>> = [];
/** Slots the fake daemon reports as having a live agent. */
let liveSlots: string[] = [];

function stubFetch() {
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = (init?.method ?? "GET").toUpperCase();
      const path = url.replace(/^https?:\/\/[^/]+/, "");
      calls.push(`${method} ${path}`);
      if (path.includes("/api/chat/history")) {
        if (method === "POST") {
          if (typeof init?.body === "string") {
            historyBodies.push(JSON.parse(init.body) as Record<string, unknown>);
          }
          return json({ ok: true });
        }
        return json({ ok: true, sessions: storedSessions });
      }
      if (path.includes("/api/ai/settings")) {
        return json({
          ok: true,
          models: {
            savedModels: [{ id: "m1", name: "Lunac Pro", model: "pro" }],
            activeModelId: "m1",
            thinkingEffort: "high",
          },
          personas: { personas: [{ id: "p1", name: "默认", scope: "ai" }], activeAiId: "p1" },
          chat: { runMode: "manual" },
        });
      }
      if (path.includes("/api/core/workspace")) {
        return json({ ok: true, path: "D:/ws" });
      }
      if (path.includes("/api/agent/slots")) {
        return json({
          ok: true,
          slots: ["chat0", "chat1"].map((slot) => ({ slot, running: liveSlots.includes(slot) })),
        });
      }
      if (path.includes("/send")) {
        // Never resolves: the scenario only needs the streaming socket.
        return new Promise<Response>(() => {});
      }
      return json({ ok: true });
    }) as unknown as typeof fetch,
  );
}

beforeEach(() => {
  calls = [];
  historyBodies = [];
  storedSessions = [];
  liveSlots = [];
  FakeSocket.all = [];
  vi.stubGlobal("WebSocket", FakeSocket as unknown as typeof WebSocket);
  window.lunac = {
    getDaemon: vi.fn(async () => ({ port: 41234, token: "token", pid: 1 })),
    onWindowVisibility: vi.fn(() => () => undefined),
    openWindow: vi.fn(async () => true),
    closeWindow: vi.fn(async () => true),
    toggleWindow: vi.fn(async () => true),
    expandChatWindow: vi.fn(async () => true),
    onBenchmarkStream: vi.fn(() => () => undefined),
    platform: "win32",
    windowKind: "chat",
  };
  stubFetch();
});

afterEach(() => {
  cleanup();
  delete window.lunac;
  vi.unstubAllGlobals();
});

async function typeAndSend(text: string) {
  const composer = await screen.findByRole("textbox", { name: "消息" });
  // 正文是 contentEditable：直接写 DOM 文本再派发 input，等价于用户敲字。
  composer.textContent = text;
  fireEvent.input(composer);
  fireEvent.keyDown(composer, { key: "Enter", code: "Enter" });
}

/** Group label of the sidebar, e.g. `运行中 1` / `静默中 2`. */
function railLabel(label: "运行中" | "静默中"): HTMLElement | null {
  const rail = document.querySelector(".lunac-session-rail");
  if (!rail) {
    return null;
  }
  const nodes = Array.from(rail.querySelectorAll<HTMLElement>("*"));
  return nodes.find((node) => node.textContent?.trim().startsWith(label)) ?? null;
}

describe("sessionStatusFromHistory", () => {
  it("never trusts a stored running status that this window cannot back", () => {
    // A row left behind by a crash: `chat.db` still says running.
    expect(sessionStatusFromHistory("running", false)).toBe("completed");
    expect(sessionStatusFromHistory("waiting_approval", false)).toBe("completed");
    // A row for a conversation that really is streaming here keeps its status.
    expect(sessionStatusFromHistory("running", true)).toBe("running");
    expect(sessionStatusFromHistory("waiting_approval", true)).toBe("waiting_approval");
    // `resumable` means "can be continued", not "is running".
    expect(sessionStatusFromHistory("resumable", false)).toBe("resumable");
    expect(sessionStatusFromHistory(undefined, false)).toBe("completed");
  });
});

describe("sidebar status after a finished turn", () => {
  it("shows a stale `running` row from chat.db as 静默中, not 运行中", async () => {
    storedSessions = [
      {
        id: "chat0-1700000000000",
        title: "上次崩在中间的会话",
        status: "running",
        slot: "chat0",
        createdAt: 1_700_000_000_000,
        updatedAt: 1_700_000_600_000,
        messageCount: 2,
        workspace: "D:/ws",
        modifiedFiles: [],
      },
    ];
    render(<WindowRouter kind="chat" />);
    await screen.findByRole("button", { name: "AI 设置" });

    await waitFor(() => expect(screen.getByText("上次崩在中间的会话", { exact: false })).toBeTruthy());
    // Nothing is streaming in this window, so the stored flag is stale.
    expect(railLabel("运行中")).toBeNull();
    expect(railLabel("静默中")).toBeTruthy();
  });

  it("keeps 运行中 for a row the daemon reports as really streaming (renderer reload)", async () => {
    // The renderer restarted while the agent kept working: its own list is
    // empty, and only `/api/agent/slots` knows the slot is still live.
    storedSessions = [
      {
        id: "chat0-1700000000001",
        title: "还在跑的会话",
        status: "running",
        slot: "chat0",
        createdAt: 1_700_000_000_000,
        updatedAt: 1_700_000_600_000,
        messageCount: 2,
        workspace: "D:/ws",
        modifiedFiles: [],
      },
    ];
    liveSlots = ["chat0"];
    render(<WindowRouter kind="chat" />);
    await screen.findByRole("button", { name: "AI 设置" });

    await waitFor(() => expect(railLabel("运行中")).toBeTruthy());
    expect(railLabel("静默中")).toBeNull();
  });

  it("persists `completed` and leaves 运行中 when the terminal frame arrives", async () => {
    render(<WindowRouter kind="chat" />);
    await screen.findByRole("button", { name: "AI 设置" });

    await typeAndSend("一句话");
    await waitFor(() => expect(FakeSocket.all.some((ws) => ws.slot === "chat0")).toBe(true));
    const socket = FakeSocket.all.find((ws) => ws.slot === "chat0")!;
    socket.emitText("这是回答");
    await waitFor(() => expect(screen.getByText(/这是回答/)).toBeTruthy());
    await waitFor(() => expect(railLabel("运行中")).toBeTruthy());

    socket.emit({ type: "result", subtype: "success", result: "这是回答" });

    // The sidebar group flips back, and the stored row is not a stale `running`.
    await waitFor(() => expect(railLabel("运行中")).toBeNull());
    await waitFor(() => expect(historyBodies.length).toBeGreaterThan(0));
    expect(historyBodies.at(-1)?.status).toBe("completed");
  });
});

describe("停止 button", () => {
  it("stops the transcript and stores the session as completed", async () => {
    render(<WindowRouter kind="chat" />);
    await screen.findByRole("button", { name: "AI 设置" });

    await typeAndSend("停一下");
    await waitFor(() => expect(FakeSocket.all.some((ws) => ws.slot === "chat0")).toBe(true));
    const socket = FakeSocket.all.find((ws) => ws.slot === "chat0")!;
    socket.emitText("已经写出来的前半段");
    await waitFor(() => expect(screen.getByText(/已经写出来的前半段/)).toBeTruthy());

    calls = [];
    fireEvent.click(screen.getByRole("button", { name: "停止" }));

    // The daemon is told to kill the agent on the session's own slot.
    await waitFor(() => expect(calls).toContain("POST /api/agent/chat0/stop"));
    // The turn is closed on screen instead of waiting for a frame that never comes.
    await waitFor(() => expect(railLabel("运行中")).toBeNull());
    await waitFor(() => expect(historyBodies.length).toBeGreaterThan(0));
    expect(historyBodies.at(-1)?.status).toBe("completed");

    // Frames already in flight must not reopen the stream.
    socket.emitText("停止之后又冒出来的后半段");
    socket.emit({ type: "result", subtype: "success", result: "停止之后又冒出来的后半段" });
    await new Promise((resolve) => setTimeout(resolve, 30));
    expect(screen.queryByText(/停止之后又冒出来的后半段/)).toBeNull();
    expect(railLabel("运行中")).toBeNull();
  });
});
