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
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  WindowRouter,
  resumableRunFromHistory,
  turnsFromHistoryResponse,
} from "../src/renderer/windows/WindowRouter";
import { InterruptedRunBar } from "../src/renderer/windows/chat/ChatStream";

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

/**
 * The interrupted-run half of restart restore.
 *
 * A 400s command killed mid-flight used to leave the conversation showing
 * 「已工作 · 2步」 over an empty answer: `turns` held no reply, and nothing
 * offered to re-attach the run id the restart orphaned. These cases pin the
 * three pieces that close it — the daemon payload, the resume bar, and the
 * `resume-run` call the button makes.
 */
describe("interrupted run resume", () => {
  const interruptedRun = {
    runId: "chat0-1700000000000-t3-1700000123456-1",
    sessionId: saved.id,
    turn: 3,
    lastStep: "Bash: npm run build --watch",
    interruptedAt: 1_700_000_123_456,
    status: "interrupted",
  };

  it("maps a daemon resumableRun onto sidebar metadata", () => {
    const mapped = resumableRunFromHistory({ resumableRun: interruptedRun });
    expect(mapped.resumableRun?.runId).toBe(interruptedRun.runId);
    expect(mapped.resumableRun?.lastStep).toContain("npm run build");
    expect(mapped.resumableRun?.interruptedAt).toBe(interruptedRun.interruptedAt);
  });

  it("leaves a finished session without a resumableRun", () => {
    expect(resumableRunFromHistory({ status: "completed" })).toEqual({});
    expect(resumableRunFromHistory({ resumableRun: null })).toEqual({});
  });

  it("renders the resume bar and fires both actions", () => {
    const onResume = vi.fn();
    const onDismiss = vi.fn();
    render(
      <InterruptedRunBar run={interruptedRun} onResume={onResume} onDismiss={onDismiss} />,
    );
    expect(screen.getByText("检测到未完成的中断回合")).toBeTruthy();
    expect(screen.getByText(/npm run build/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "继续执行" }));
    fireEvent.click(screen.getByRole("button", { name: "忽略" }));
    expect(onResume).toHaveBeenCalledTimes(1);
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });

  it("posts resume-run with the interrupted run id", async () => {
    const posted: Array<{ url: string; body: unknown }> = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
        const url = String(input);
        const path = url.replace(/^https?:\/\/[^/]+/, "");
        paths.push(path);
        if (init?.method === "POST" && path.includes("/resume-run")) {
          posted.push({ url: path, body: JSON.parse(String(init.body ?? "{}")) });
        }
        if (path === "/api/chat/history") {
          return json({
            ok: true,
            sessions: [
              {
                id: saved.id,
                title: saved.title,
                createdAt: saved.createdAt,
                updatedAt: saved.updatedAt,
                status: "completed",
                slot: saved.slot,
                messageCount: 2,
                resumableRun: interruptedRun,
              },
            ],
          });
        }
        if (path === `/api/chat/history/${encodeURIComponent(saved.id)}`) {
          return json({ ok: true, session: { ...saved, resumableRun: interruptedRun } });
        }
        if (path.includes("/api/ai/settings")) {
          return json({
            ok: true,
            models: { savedModels: [], activeModelId: "m1", thinkingEffort: "high" },
            personas: { personas: [], activeAiId: "p1" },
            chat: { runMode: "manual" },
          });
        }
        if (path.includes("/api/core/workspace")) {
          return json({ ok: true, path: "D:/ws" });
        }
        return json({ ok: true });
      }) as unknown as typeof fetch,
    );

    render(<WindowRouter kind="chat" />);
    await screen.findByRole("button", { name: "AI 设置" });
    await waitFor(() => expect(screen.getByTestId("interrupted-run-bar")).toBeTruthy());

    fireEvent.click(screen.getByRole("button", { name: "继续执行" }));
    await waitFor(() => expect(posted).toHaveLength(1));
    expect(posted[0].url).toContain("/api/agent/");
    expect(posted[0].url).toContain("/resume-run");
    expect(posted[0].body).toMatchObject({
      run_id: interruptedRun.runId,
      session_id: saved.id,
    });
  });

  it("hides the bar after 忽略", async () => {
    const interruptedRun = {
      runId: "run_interrupted_99",
      lastStep: "Cmd: sleep 400",
      interruptedAt: 1999,
    };
    const saved = {
      id: "sess-interrupted-2",
      title: "断点恢复测试",
      createdAt: 1000,
      updatedAt: 2000,
      status: "completed",
      slot: "chat0",
      workspace: "D:/ws",
      messages: [],
      turns: [{ id: "t1", user: "持续命令 400s", answer: "", completed: false }],
    };
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo | URL) => {
        const path = String(input).replace(/^https?:\/\/[^/]+/, "");
        if (path === "/api/chat/history") {
          return json({
            ok: true,
            sessions: [{ ...saved, messageCount: 2, resumableRun: interruptedRun }],
          });
        }
        if (path === `/api/chat/history/${encodeURIComponent(saved.id)}`) {
          return json({ ok: true, session: { ...saved, resumableRun: interruptedRun } });
        }
        if (path.includes("/api/ai/settings")) {
          return json({
            ok: true,
            models: { savedModels: [], activeModelId: "m1", thinkingEffort: "high" },
            personas: { personas: [], activeAiId: "p1" },
            chat: { runMode: "manual" },
          });
        }
        if (path.includes("/api/core/workspace")) {
          return json({ ok: true, path: "D:/ws" });
        }
        return json({ ok: true });
      }) as unknown as typeof fetch,
    );
    render(<WindowRouter kind="chat" />);
    await screen.findByRole("button", { name: "AI 设置" });
    await waitFor(() => expect(screen.getByTestId("interrupted-run-bar")).toBeTruthy());
    fireEvent.click(screen.getByRole("button", { name: "忽略" }));
    await waitFor(() =>
      expect(screen.queryByTestId("interrupted-run-bar")).toBeNull(),
    );
  });
});
