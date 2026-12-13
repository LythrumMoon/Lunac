// @vitest-environment jsdom
/**
 * Restart restore: on mount the chat window must auto-select the newest
 * `chat.db` session AND pull its transcript back.
 *
 * The reported bug ("after restarting, the newest conversation's answer is
 * gone") had two halves: the daemon overwrote the saved transcript with a stale
 * snapshot (covered by `chat_history::update_preserves_*` in Rust), and the
 * auto-selected session was never fetched at all, so the window opened empty.
 * This test pins the second half.
 */
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { WindowRouter, turnsFromHistoryResponse } from "../src/renderer/windows/WindowRouter";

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

  close() {
    this.closed = true;
    this.readyState = 3;
  }
}

/** `GET` paths the host asked for, so the restore call can be asserted. */
let paths: string[] = [];

/** One saved session, exactly as `chat.db` serves it after an answer. */
const saved = {
  id: "chat0-1700000000000",
  title: "重启前最后一问",
  createdAt: 1_700_000_000_000,
  updatedAt: 1_700_000_600_000,
  status: "completed",
  slot: "chat0",
  messages: [
    { role: "user", content: "重启前最后一问" },
    { role: "assistant", content: "重启前最后一答，必须还在" },
  ],
  turns: [
    {
      id: "turn-1",
      user: "重启前最后一问",
      answer: "重启前最后一答，必须还在",
      completed: true,
    },
  ],
};

function stubFetch() {
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      const path = url.replace(/^https?:\/\/[^/]+/, "");
      paths.push(path);
      if (path === "/api/chat/history") {
        return json({
          ok: true,
          sessions: [
            {
              id: saved.id,
              title: saved.title,
              createdAt: saved.createdAt,
              updatedAt: saved.updatedAt,
              status: saved.status,
              slot: saved.slot,
              messageCount: saved.messages.length,
            },
          ],
        });
      }
      if (path === `/api/chat/history/${encodeURIComponent(saved.id)}`) {
        return json({ ok: true, session: saved });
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
  paths = [];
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

describe("restart restore", () => {
  it("loads the newest saved session's transcript on mount", async () => {
    render(<WindowRouter kind="chat" />);
    await screen.findByRole("button", { name: "AI 设置" });

    // The half that was missing: the auto-selected session is fetched.
    await waitFor(() =>
      expect(paths).toContain(`/api/chat/history/${encodeURIComponent(saved.id)}`),
    );
    // And its answer reaches the transcript instead of an empty window.
    await waitFor(() => expect(screen.getByText(/重启前最后一答，必须还在/)).toBeTruthy());
  });

  it("keeps the answer when only messages[] survived (no turns[])", () => {
    const turns = turnsFromHistoryResponse({
      ok: true,
      session: {
        id: "chat0-legacy",
        messages: [
          { role: "user", content: "问" },
          { role: "assistant", content: "答" },
        ],
      },
    });
    expect(turns).toHaveLength(1);
    expect(turns[0].answer).toBe("答");
  });
});
