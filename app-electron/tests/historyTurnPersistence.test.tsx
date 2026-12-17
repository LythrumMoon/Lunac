// @vitest-environment jsdom
/**
 * A finished turn must reach `chat.db` with its answer and its pasted-image
 * preview.
 *
 * Regression: the transcript mirror used by `persistSessionTurns` was only
 * refreshed on the next render, but the terminal stream frame appends the
 * answer and persists the session inside the same handler. Every stored turn
 * therefore kept `answer: ""`, so clicking a session in the history sidebar
 * showed the questions with no replies, and a clipboard screenshot (which has
 * no disk path) lost the only source of its thumbnail.
 */
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  MID_TURN_SAVE_MS,
  STORED_ATTACHMENT_PREVIEW_MAX,
  historySessionBody,
  storedAttachmentPreview,
  turnsFromHistoryResponse,
  WindowRouter,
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

/** Bodies of every `POST /api/chat/history` the host sent, in order. */
let historyBodies: Record<string, unknown>[] = [];

beforeEach(() => {
  historyBodies = [];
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
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const path = String(input).replace(/^https?:\/\/[^/]+/, "");
      const method = (init?.method ?? "GET").toUpperCase();
      if (path.includes("/api/chat/history") && method === "POST") {
        if (typeof init?.body === "string") {
          historyBodies.push(JSON.parse(init.body) as Record<string, unknown>);
        }
        return json({ ok: true });
      }
      if (path.includes("/api/chat/history")) {
        return json({ ok: true, sessions: [] });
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
      if (path.includes("/send")) {
        // Never resolves: the scenario only needs the streaming socket.
        return new Promise<Response>(() => {});
      }
      return json({ ok: true });
    }) as unknown as typeof fetch,
  );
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

describe("storedAttachmentPreview", () => {
  it("keeps a pasted screenshot data URL and drops the unusable sources", () => {
    const pasted = "data:image/png;base64,iVBORw0KGgo=";
    expect(storedAttachmentPreview({ id: "a", path: "image.png", name: "image.png", previewUrl: pasted })).toBe(
      pasted,
    );
    // blob:/file: URLs die with the window that created them.
    expect(
      storedAttachmentPreview({ id: "b", path: "", name: "x.png", previewUrl: "blob:http://x/1" }),
    ).toBeUndefined();
    expect(storedAttachmentPreview({ id: "c", path: "D:/a.png", name: "a.png" })).toBeUndefined();
    const oversize = `data:image/png;base64,${"A".repeat(STORED_ATTACHMENT_PREVIEW_MAX)}`;
    expect(
      storedAttachmentPreview({ id: "d", path: "", name: "big.png", previewUrl: oversize }),
    ).toBeUndefined();
  });
});

describe("historySessionBody", () => {
  it("stores the answer, the thinking text and the pasted image preview", () => {
    const session = historySessionBody(
      {
        id: "session-1",
        title: "问题",
        slot: "chat0",
        status: "completed",
        activity: "idle",
        createdAt: 1,
        updatedAt: 2,
        messageCount: 1,
        workspace: "D:/ws",
        modifiedFiles: [],
        interruptedPrompt: "",
        retryCount: 0,
      },
      [
        {
          id: "t1",
          user: "问题",
          answer: "答案正文",
          revision: 1,
          completed: true,
          attachments: [
            { id: "a1", path: "image.png", name: "image.png", isImage: true, previewUrl: "data:image/png;base64,AAA" },
          ],
        },
      ],
    );
    const turns = session.turns as Record<string, unknown>[];
    expect(turns).toHaveLength(1);
    expect(turns[0].answer).toBe("答案正文");
    const attachments = turns[0].attachments as Record<string, unknown>[];
    expect(attachments[0].previewUrl).toBe("data:image/png;base64,AAA");
    const messages = session.messages as { role: string; content: string }[];
    expect(messages.map((item) => item.role)).toEqual(["user", "assistant"]);
    expect(messages[1].content).toBe("答案正文");
  });

  it("round-trips a pasted screenshot so the restored turn can draw it again", () => {
    const pasted = "data:image/png;base64,iVBORw0KGgo=";
    const stored = historySessionBody(
      {
        id: "session-2",
        title: "看图",
        slot: "chat0",
        status: "completed",
        activity: "idle",
        createdAt: 1,
        updatedAt: 2,
        messageCount: 1,
        workspace: "D:/ws",
        modifiedFiles: [],
        interruptedPrompt: "",
        retryCount: 0,
      },
      [
        {
          id: "t1",
          user: "看图",
          answer: "看到了",
          revision: 1,
          completed: true,
          attachments: [
            { id: "a1", path: "image.png", name: "image.png", isImage: true, previewUrl: pasted },
          ],
        },
      ],
    );
    const restored = turnsFromHistoryResponse({ ok: true, session: stored });
    expect(restored).toHaveLength(1);
    expect(restored[0].answer).toBe("看到了");
    expect(restored[0].attachments?.[0]?.previewUrl).toBe(pasted);
  });
});

describe("terminal frame persistence", () => {
  it("writes the streamed answer with the turn, not the pre-answer snapshot", async () => {
    render(<WindowRouter kind="chat" />);
    await screen.findByRole("button", { name: "AI 设置" });

    await typeAndSend("解释一下这个报错");
    await waitFor(() => expect(FakeSocket.all.some((ws) => ws.slot === "chat0")).toBe(true));

    const socket = FakeSocket.all.find((ws) => ws.slot === "chat0")!;
    historyBodies = [];
    // The daemon pushes the last delta and the turn_end back to back, so both
    // land in one React batch: the persist call inside the terminal frame runs
    // BEFORE that batch renders, which is exactly where the answer used to be
    // read from the previous snapshot.
    socket.emitText("这是因为端口被占用。");
    socket.emit({ type: "turn_end" });

    await waitFor(() => expect(historyBodies.length).toBeGreaterThan(0));
    // The POST body IS the session payload (`history_save` upserts it directly).
    const turns = historyBodies[historyBodies.length - 1].turns as {
      answer?: string;
      user?: string;
    }[];
    const last = turns[turns.length - 1];
    expect(last.user).toContain("解释一下这个报错");
    expect(last.answer).toBe("这是因为端口被占用。");
  });

  it("keeps the text of a single assistant frame that also ends the turn", async () => {
    render(<WindowRouter kind="chat" />);
    await screen.findByRole("button", { name: "AI 设置" });

    await typeAndSend("一句话回答");
    await waitFor(() => expect(FakeSocket.all.some((ws) => ws.slot === "chat0")).toBe(true));

    const socket = FakeSocket.all.find((ws) => ws.slot === "chat0")!;
    historyBodies = [];
    // No deltas at all: the whole answer and `stop_reason: end_turn` ride the
    // same frame, so the terminal branch has to take the text from the patch.
    socket.emit({
      type: "assistant",
      message: {
        role: "assistant",
        stop_reason: "end_turn",
        content: [{ type: "text", text: "只有这一句回答。" }],
      },
    });

    await waitFor(() => expect(screen.getByText("只有这一句回答。")).toBeTruthy());
    await waitFor(() => expect(historyBodies.length).toBeGreaterThan(0));
    const turns = historyBodies[historyBodies.length - 1].turns as { answer?: string }[];
    expect(turns[turns.length - 1].answer).toBe("只有这一句回答。");
  });

  // Regression: every session in `chat.db` came back with its questions and no
  // answers. The finished transcript is only written on the terminal frame, and
  // that single write is lost whenever the user closes the window right after
  // it (a normal POST is cancelled, and a keepalive POST carrying a whole
  // session is rejected by the browser outright). Flushing while the answer
  // streams keeps the text already received.
  // Real waiting is deliberate: the throttle is a real `setTimeout`, so the
  // test needs more than the default 5s budget (the mount alone costs seconds).
  it("flushes the streaming answer before the turn ends", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      render(<WindowRouter kind="chat" />);
      await screen.findByRole("button", { name: "AI 设置" });

      await typeAndSend("慢慢说");
      await waitFor(() => expect(FakeSocket.all.some((ws) => ws.slot === "chat0")).toBe(true));
      const socket = FakeSocket.all.find((ws) => ws.slot === "chat0")!;
      historyBodies = [];

      socket.emitText("第一段");
      // No `turn_end` at all: the stream is still open, like a quit mid-answer.
      await new Promise((resolve) => setTimeout(resolve, MID_TURN_SAVE_MS + 400));

      expect(historyBodies.length).toBeGreaterThan(0);
      const turns = historyBodies[historyBodies.length - 1].turns as {
        answer?: string;
        completed?: boolean;
      }[];
      expect(turns[turns.length - 1].answer).toBe("第一段");
      // Still streaming, so the stored status must not claim it finished.
      expect(historyBodies[historyBodies.length - 1].status).toBe("running");
    } finally {
      vi.useRealTimers();
    }
  }, 20_000);
});
