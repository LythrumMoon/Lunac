// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { WindowRouter } from "../src/renderer/windows/WindowRouter";

function json(body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { "Content-Type": "application/json" },
  });
}

beforeEach(() => {
  vi.stubGlobal("WebSocket", undefined);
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
    vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.includes("/api/chat/history")) {
        return json({ ok: true, sessions: [] });
      }
      if (url.includes("/api/ai/settings")) {
        return json({
          ok: true,
          models: {
            savedModels: [{ id: "m1", name: "Lunac Pro", model: "pro" }],
            activeModelId: "m1",
            thinkingEffort: "high",
          },
          personas: {
            personas: [{ id: "p1", name: "默认", scope: "ai" }],
            activeAiId: "p1",
          },
          chat: { runMode: "manual" },
        });
      }
      if (url.includes("/api/core/workspace")) {
        return json({ ok: true, path: "D:/ws" });
      }
      if (url.includes("/api/core/fs/list")) {
        return json({
          ok: true,
          path: "D:/ws",
          parent: "D:/",
          entries: [{ name: "note.md", path: "D:/ws/note.md", isDir: false, size: 12 }],
          quick: [],
        });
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

describe("ChatHost surfaces", () => {
  it("opens the dedicated AI settings view instead of the global settings window", async () => {
    render(<WindowRouter kind="chat" />);
    const button = await screen.findByRole("button", { name: "AI 设置" });
    fireEvent.click(button);

    const dialog = screen.getByRole("dialog", { name: "AI 设置" });
    expect(dialog).toBeTruthy();
    expect(window.lunac?.openWindow).not.toHaveBeenCalled();
    // The dedicated surface carries the AI panes, not the launcher settings shell.
    expect(screen.getByText("认知与演进")).toBeTruthy();
    expect(screen.getByRole("button", { name: "返回" })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "返回" }));
    expect(screen.queryByRole("dialog", { name: "AI 设置" })).toBeNull();
  });

  it("opens the custom file picker from the + button and attaches the chosen file", async () => {
    render(<WindowRouter kind="chat" />);
    await screen.findByRole("button", { name: "AI 设置" });

    fireEvent.click(screen.getByRole("button", { name: "添加附件" }));
    const picker = await screen.findByRole("dialog", { name: "添加文件或图片" });
    expect(picker).toBeTruthy();

    const entry = await screen.findByRole("option", { name: /note\.md/ });
    fireEvent.click(entry);
    fireEvent.click(screen.getByRole("button", { name: "选择文件" }));

    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "添加文件或文件夹" })).toBeNull(),
    );
    expect(screen.getByText("note.md")).toBeTruthy();
  });
});
