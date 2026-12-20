// @vitest-environment jsdom
/**
 * Parallel chat slots: `新建对话` must open its own agent slot (`chat1`, ...)
 * without stopping, or steering, a conversation that is still streaming.
 */
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  allocateNextChatSlot,
  isTerminalAgentEvent,
  turnsFromHistoryResponse,
  WindowRouter,
} from "../src/renderer/windows/WindowRouter";
import { fileChangesFromTool } from "../src/renderer/stores/chatStore";

function json(body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { "Content-Type": "application/json" },
  });
}

/** Minimal socket double: records the slot it was opened for and its frames. */
class FakeSocket {
  static all: FakeSocket[] = [];
  readonly url: string;
  readonly slot: string;
  readyState = 1;
  closed = false;
  onmessage: ((event: { data: string }) => void) | null = null;

  constructor(url: string) {
    this.url = url;
    this.slot = decodeURIComponent(url.split("/ws/agent/")[1]?.split("?")[0] ?? "");
    FakeSocket.all.push(this);
  }

  /** Pushes one daemon frame as the UI would receive it. */
  emit(ev: Record<string, unknown>) {
    this.onmessage?.({ data: JSON.stringify({ event: ev }) });
  }

  /** One text delta in the daemon's `stream_event` shape. */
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

/** Every request the daemon client sends, as `METHOD path`. */
let calls: string[] = [];
/** Body of every `agentSend` request, so its `sessionId` can be asserted. */
let sendBodies: Record<string, unknown>[] = [];
let messageResolver: (() => void) | null = null;
/** Keeps `agentSend` pending so the scenario stays mid-stream. */
let holdMessages = true;

function stubFetch() {
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = (init?.method ?? "GET").toUpperCase();
      const path = url.replace(/^https?:\/\/[^/]+/, "");
      calls.push(`${method} ${path}`);
      if (path.includes("/send")) {
        if (typeof init?.body === "string") {
          try {
            sendBodies.push(JSON.parse(init.body) as Record<string, unknown>);
          } catch {
            sendBodies.push({});
          }
        }
        if (holdMessages) {
          await new Promise<void>((resolve) => {
            messageResolver = resolve;
          });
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
      return json({ ok: true });
    }) as unknown as typeof fetch,
  );
}

beforeEach(() => {
  calls = [];
  sendBodies = [];
  holdMessages = true;
  messageResolver = null;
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

describe("allocateNextChatSlot", () => {
  it("restores a chat.db row that only carries messages[{role, content}]", () => {
    // Exactly what the daemon persists after one prompt: no `turns` key.
    const turns = turnsFromHistoryResponse({
      ok: true,
      session: {
        id: "chat0-1",
        title: "提供一个通知",
        messages: [{ role: "user", content: "提供一个通知" }],
      },
    });
    expect(turns).toHaveLength(1);
    expect(turns[0].user).toBe("提供一个通知");
    expect(turns[0].answer).toBe("");

    const answered = turnsFromHistoryResponse({
      ok: true,
      session: {
        id: "chat0-2",
        title: "两个消息",
        messages: [
          { role: "user", content: "问一句" },
          { role: "assistant", content: "答一句" },
        ],
      },
    });
    expect(answered).toHaveLength(1);
    expect(answered[0].user).toBe("问一句");
    expect(answered[0].answer).toBe("答一句");
  });

  it("walks chat0, chat1, chat2 in order", () => {
    expect(allocateNextChatSlot([])).toBe("chat0");
    expect(allocateNextChatSlot(["chat0"])).toBe("chat1");
    expect(allocateNextChatSlot(["chat0", "chat1"])).toBe("chat2");
  });

  it("reuses the lowest free hole and never collides", () => {
    expect(allocateNextChatSlot(["chat0", "chat2"])).toBe("chat1");
    expect(allocateNextChatSlot(new Set(["chat1", "chat2"]))).toBe("chat0");
  });

  it("ignores non-chat slots and empty values", () => {
    expect(allocateNextChatSlot(["side", "benchmark", null, undefined, ""])).toBe("chat0");
    expect(allocateNextChatSlot(["chat0", "side", "chat1"])).toBe("chat2");
  });
});

describe("parallel chat slots", () => {
  it("spawns chat1 on 新建对话 without stopping the running chat0", async () => {
    render(<WindowRouter kind="chat" />);
    await screen.findByRole("button", { name: "AI 设置" });

    await typeAndSend("第一个问题");
    await waitFor(() =>
      expect(calls).toContain("POST /api/agent/chat0/send"),
    );
    expect(calls).toContain("POST /api/agent/chat0/start");
    expect(FakeSocket.all.some((ws) => ws.slot === "chat0")).toBe(true);

    // The first conversation streams on its own socket.
    const firstSocket = FakeSocket.all.find((ws) => ws.slot === "chat0");
    firstSocket?.emitText("正在处理第一件事");
    await waitFor(() => expect(screen.getByText(/正在处理第一件事/)).toBeTruthy());

    calls = [];
    fireEvent.click(screen.getByRole("button", { name: "新建对话" }));

    // The previous slot is untouched and nothing was stopped.
    await waitFor(() => expect(screen.getByText("新对话", { exact: false })).toBeTruthy());
    expect(calls.filter((call) => call.includes("/stop"))).toEqual([]);
    expect(firstSocket?.closed).toBe(false);

    // The new conversation sends on its own slot, never on chat0.
    await typeAndSend("第二个问题");
    await waitFor(() => expect(calls).toContain("POST /api/agent/chat1/send"));
    expect(calls).toContain("POST /api/agent/chat1/start");
    expect(calls).not.toContain("POST /api/agent/chat0/send");
    expect(FakeSocket.all.some((ws) => ws.slot === "chat1")).toBe(true);

    // The second transcript starts empty: the first turn is not copied over.
    expect(screen.queryByText(/正在处理第一件事/)).toBeNull();

    // A frame on chat0 still updates the first session, not the second one.
    firstSocket?.emitText("第一件事已完成");
    await waitFor(() =>
      expect(screen.getByText("运行中", { exact: false })).toBeTruthy(),
    );
    expect(holdMessages).toBe(true);
    messageResolver?.();
  });

  it("keeps two streaming turns apart when switching sessions", async () => {
    render(<WindowRouter kind="chat" />);
    await screen.findByRole("button", { name: "AI 设置" });

    await typeAndSend("甲组问题");
    await waitFor(() => expect(calls).toContain("POST /api/agent/chat0/send"));
    const sockets = () => FakeSocket.all;
    sockets()
      .find((ws) => ws.slot === "chat0")
      ?.emitText("回复甲");

    fireEvent.click(screen.getByRole("button", { name: "新建对话" }));
    await typeAndSend("乙组问题");
    await waitFor(() => expect(calls).toContain("POST /api/agent/chat1/send"));
    sockets()
      .find((ws) => ws.slot === "chat1")
      ?.emitText("回复乙");

    await waitFor(() => expect(screen.getByText(/回复乙/)).toBeTruthy());
    expect(screen.queryByText(/回复甲/)).toBeNull();

    // Switching back to the first conversation restores its live stream.
    const first = screen.getAllByRole("listitem").find((row) =>
      row.textContent?.includes("甲组问题"),
    );
    expect(first).toBeTruthy();
    fireEvent.click(first!);
    await waitFor(() => expect(screen.getByText(/回复甲/)).toBeTruthy());
    expect(screen.queryByText(/回复乙/)).toBeNull();
    messageResolver?.();
  });

  it("keeps chat1 streaming to a clean finish after chat0 already ended", async () => {
    const { container } = render(<WindowRouter kind="chat" />);
    await screen.findByRole("button", { name: "AI 设置" });
    const socketOf = (slot: string) => FakeSocket.all.find((ws) => ws.slot === slot);

    // A（chat0）先跑起来并吐出一段回答。
    await typeAndSend("甲先问");
    await waitFor(() => expect(calls).toContain("POST /api/agent/chat0/send"));
    socketOf("chat0")?.emitText("甲的回答");
    await waitFor(() => expect(screen.getByText(/甲的回答/)).toBeTruthy());

    // B（chat1）占住并行槽位，也开始自己的流。
    fireEvent.click(screen.getByRole("button", { name: "新建对话" }));
    await typeAndSend("乙后问");
    await waitFor(() => expect(calls).toContain("POST /api/agent/chat1/send"));
    socketOf("chat1")?.emitText("乙的第一段");
    await waitFor(() => expect(screen.getByText(/乙的第一段/)).toBeTruthy());

    // A 正常收尾：这个终端帧只能落在 chat0 的转录上，不能把还在流的 B 判死。
    socketOf("chat0")?.emit({ type: "result", subtype: "success", result: "甲的回答" });
    // A 的收尾不得顺手把 B 的槽位停掉。
    expect(calls).not.toContain("POST /api/agent/chat1/stop");
    expect(screen.queryByText(/请求未完成/)).toBeNull();
    expect(container.querySelector('.lunac-chat-turn[data-completed="false"]')).toBeTruthy();

    // B 继续流式，直到自己也收到正常的终端帧。
    socketOf("chat1")?.emitText("，乙的第二段");
    await waitFor(() => expect(screen.getByText(/乙的第二段/)).toBeTruthy());
    expect(screen.getByText(/乙的第一段/)).toBeTruthy();
    socketOf("chat1")?.emit({
      type: "result",
      subtype: "success",
      result: "乙的第一段，乙的第二段",
    });
    await waitFor(() =>
      expect(container.querySelector('.lunac-chat-turn[data-completed="true"]')).toBeTruthy(),
    );
    // 正常完成：两张回答都在，而且没有「请求未完成」错误卡。
    expect(screen.getByText(/乙的第一段/)).toBeTruthy();
    expect(screen.getByText(/乙的第二段/)).toBeTruthy();
    expect(screen.queryByText(/请求未完成/)).toBeNull();
    expect(container.querySelector(".lunac-chat-error")).toBeNull();
    messageResolver?.();
  });
});

describe("terminal agent frames", () => {
  it("treats result, turn_end, message_stop and end_turn as the end of a turn", () => {
    expect(isTerminalAgentEvent({ type: "result" })).toBe(true);
    expect(isTerminalAgentEvent({ type: "turn_end" })).toBe(true);
    expect(
      isTerminalAgentEvent({
        type: "stream_event",
        event: { type: "message_stop", stop_reason: "end_turn" },
      }),
    ).toBe(true);
    expect(
      isTerminalAgentEvent({
        type: "assistant",
        message: { stop_reason: "end_turn" },
      }),
    ).toBe(true);
    // A mid-turn frame must keep the conversation running.
    expect(
      isTerminalAgentEvent({ type: "stream_event", event: { type: "content_block_delta" } }),
    ).toBe(false);
    expect(
      isTerminalAgentEvent({
        type: "stream_event",
        event: { type: "message_stop", stop_reason: "tool_use" },
      }),
    ).toBe(false);
  });
});

describe("agentSend session id", () => {
  it("sends the active session id so the daemon does not split the conversation", async () => {
    render(<WindowRouter kind="chat" />);
    await screen.findByRole("button", { name: "AI 设置" });

    await typeAndSend("第一句");
    await waitFor(() => expect(calls).toContain("POST /api/agent/chat0/send"));
    const firstSessionId = String(sendBodies[0]?.sessionId ?? "");
    expect(firstSessionId).not.toBe("");

    fireEvent.click(screen.getByRole("button", { name: "新建对话" }));
    await typeAndSend("第二句");
    await waitFor(() => expect(calls).toContain("POST /api/agent/chat1/send"));

    const secondSessionId = String(sendBodies[1]?.sessionId ?? "");
    expect(secondSessionId).not.toBe("");
    // A new slot is a new session, never a re-send under the previous id.
    expect(secondSessionId).not.toBe(firstSessionId);

    messageResolver?.();
  });
});

describe("批次 3 / Quote-1 内联引用进 prompt", () => {
  it("发给后端的 content 里引用展开成可读上下文，既不含裸 [[ref]] 也不丢原文", async () => {
    render(<WindowRouter kind="chat" />);
    await screen.findByRole("button", { name: "AI 设置" });

    await typeAndSend("把这段改成内联芯片 [[ref]]同步层的冲突要按来源优先级解[[/ref]] 然后补测试");
    await waitFor(() => expect(calls).toContain("POST /api/agent/chat0/send"));

    const line = JSON.parse(String(sendBodies[0]?.line ?? "{}")) as {
      message?: { content?: string };
    };
    const content = String(line.message?.content ?? "");
    expect(content).not.toContain("[[ref]]");
    expect(content).not.toContain("[[/ref]]");
    expect(content).toContain("> [引用] 同步层的冲突要按来源优先级解");
    expect(content).toContain("把这段改成内联芯片");
    expect(content).toContain("然后补测试");

    messageResolver?.();
  });
});

describe("changed files from Write", () => {
  it("keeps the file row for a Write that carries content", () => {
    const files = fileChangesFromTool("Write", {
      file_path: "D:/ws/src/a.ts",
      content: "const a = 1;\nconst b = 2;\n",
    });
    expect(files).toHaveLength(1);
    expect(files[0].path).toBe("D:/ws/src/a.ts");
    expect(files[0].status).toBe("A");
    // A trailing newline does not add a line.
    expect(files[0].additions).toBe(2);
    expect(files[0].deletions).toBe(0);
  });

  it("still reports an empty Write as a fresh file with zero lines", () => {
    const files = fileChangesFromTool("Write", {
      file_path: "D:/ws/src/empty.ts",
      content: "",
    });
    expect(files).toHaveLength(1);
    expect(files[0]).toMatchObject({
      path: "D:/ws/src/empty.ts",
      status: "A",
      additions: 0,
      deletions: 0,
    });
  });
});
