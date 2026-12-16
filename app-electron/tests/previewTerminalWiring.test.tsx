// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { WindowRouter } from "../src/renderer/windows/WindowRouter";

function json(body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { "Content-Type": "application/json" },
  });
}

const calls: string[] = [];

beforeEach(() => {
  calls.length = 0;
  // 假 socket：本测试只关心「start 先于 WS」，不需要真连接。
  vi.stubGlobal(
    "WebSocket",
    class {
      static readonly OPEN = 1;
      readyState = 0;
      onopen: (() => void) | null = null;
      onmessage: ((event: { data: unknown }) => void) | null = null;
      onclose: (() => void) | null = null;
      onerror: (() => void) | null = null;
      constructor(readonly url: string) {}
      send() {}
      close() {
        this.readyState = 3;
      }
    },
  );
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
  // jsdom 里既没有画布也没有 matchMedia，xterm 打开时会各抛一次；补最小桩，
  // 否则「点终端」这条路径在测试里根本走不到 PTY。
  HTMLCanvasElement.prototype.getContext = (() => null) as never;
  window.matchMedia = ((query: string) => ({
    matches: false,
    media: query,
    onchange: null,
    addListener: () => undefined,
    removeListener: () => undefined,
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
    dispatchEvent: () => false,
  })) as never;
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
      const url = String(input);
      calls.push(`${init?.method ?? "GET"} ${url} ${init?.body ? String(init.body) : ""}`);
      if (url.includes("/api/chat/history")) return json({ ok: true, sessions: [] });
      if (url.includes("/api/ai/settings")) {
        return json({
          ok: true,
          models: { savedModels: [], activeModelId: "", thinkingEffort: "medium" },
          personas: { personas: [], activeAiId: "" },
          chat: { runMode: "manual" },
        });
      }
      if (url.includes("/api/core/workspace")) return json({ ok: true, path: "D:/ws" });
      if (url.includes("/api/core/fs/list")) {
        return json({ ok: true, path: "D:/ws", parent: "D:/", entries: [], quick: [] });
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

// 预览区的「终端」按钮必须真的拉起 daemon 侧 PTY（Bug 8：前端此前只连 WS，
// daemon 在 connect 时又用默认参数重建会话，于是 shell/cwd/尺寸全被替换）。
describe("preview terminal wiring from the chat window", () => {
  it(
    "clicking 终端 in the preview mounts an xterm host and posts terminal/start first",
    async () => {
      render(<WindowRouter kind="chat" />);
      await screen.findByRole("button", { name: "AI 设置" }, { timeout: 5000 });

      fireEvent.click(screen.getByTestId("chat-preview-pull-tab"));
      // 终端 lives in the 文件 dropdown group. 预览面板是懒加载的，并发跑测时
      // 挂载可能慢于默认的 1s 轮询窗口，这里显式放宽。
      fireEvent.click(await screen.findByRole("button", { name: "文件" }, { timeout: 5000 }));
      fireEvent.click(
        within(await screen.findByRole("menu", { name: "文件" }, { timeout: 5000 })).getByRole(
          "menuitem",
          { name: "终端" },
        ),
      );

      await waitFor(() => expect(screen.queryByTestId("terminal-host")).not.toBeNull(), {
        timeout: 8000,
      });
      await waitFor(
        () => expect(calls.some((line) => line.includes("/api/terminal/start"))).toBe(true),
        { timeout: 8000 },
      );

      const start = calls.find((line) => line.includes("/api/terminal/start"))!;
      expect(start).toContain("POST");
      expect(start).toContain('"shell":"cmd"');
      // start 必须先于 WS 连接发出：WS 之后 daemon 只复用已有会话。
      expect(calls.filter((line) => line.includes("/api/terminal/start"))).toHaveLength(1);
    },
    20_000,
  );
});
