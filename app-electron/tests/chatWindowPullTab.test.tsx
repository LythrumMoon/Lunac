// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { ChatSessionMeta } from "../src/renderer/stores/chatStore";
import { ChatWindow } from "../src/renderer/windows/chat/ChatWindow";

afterEach(() => {
  cleanup();
  delete window.lunac;
});

function makeSession(overrides: Partial<ChatSessionMeta> = {}): ChatSessionMeta {
  return {
    id: "s1",
    title: "Session one",
    slot: "chat1",
    status: "running",
    activity: "running_cmd",
    createdAt: 1,
    updatedAt: 2,
    messageCount: 3,
    workspace: "D:/proj",
    modifiedFiles: ["d:/proj/a.ts", "d:/proj/b.ts", "d:/proj/c.ts"],
    interruptedPrompt: "",
    retryCount: 0,
    ...overrides,
  };
}

function mockBridge(expand = vi.fn(() => Promise.resolve(true))) {
  window.lunac = {
    getDaemon: vi.fn(),
    onWindowVisibility: vi.fn(() => () => undefined),
    openWindow: vi.fn(),
    closeWindow: vi.fn(),
    toggleWindow: vi.fn(),
    expandChatWindow: expand,
    onBenchmarkStream: vi.fn(() => () => undefined),
    platform: "win32",
    windowKind: "chat",
  };
  return expand;
}

function renderWindow(overrides: Partial<Parameters<typeof ChatWindow>[0]> = {}) {
  return render(
    <ChatWindow
      sessionId="s1"
      sessions={[makeSession()]}
      activeSessionId="s1"
      activities={{ s1: "running_cmd" }}
      turns={[]}
      value="draft"
      onChange={() => undefined}
      {...overrides}
    />,
  );
}

describe("ChatWindow preview pull tab", () => {
  it("stays visible while collapsed with the live file count and command status", () => {
    renderWindow();
    const tab = screen.getByTestId("chat-preview-pull-tab");
    expect(tab.getAttribute("aria-expanded")).toBe("false");
    expect(tab.getAttribute("aria-controls")).toBe("lunac-chat-preview");
    expect(screen.getByTestId("chat-preview").getAttribute("aria-hidden")).toBe("true");
    expect(screen.getByTestId("pull-tab-files").textContent).toBe("3");
    expect(screen.getByTestId("pull-tab-command").textContent).toContain("正在执行命令");
  });

  it("updates the badge and status live as the session and activity change", () => {
    const { rerender } = renderWindow();
    rerender(
      <ChatWindow
        sessionId="s1"
        sessions={[makeSession({ modifiedFiles: ["d:/proj/a.ts"], activity: "editing" })]}
        activeSessionId="s1"
        activities={{ s1: "editing" }}
        turns={[]}
        value="draft"
        onChange={() => undefined}
      />,
    );
    expect(screen.getByTestId("pull-tab-files").textContent).toBe("1");
    expect(screen.getByTestId("pull-tab-command").textContent).toContain("正在编辑");

    rerender(
      <ChatWindow
        sessionId="s1"
        sessions={[makeSession({ modifiedFiles: [], activity: "idle", status: "idle" })]}
        activeSessionId="s1"
        activities={{}}
        turns={[]}
        value="draft"
        onChange={() => undefined}
      />,
    );
    expect(screen.queryByTestId("pull-tab-files")).toBeNull();
    expect(screen.queryByTestId("pull-tab-command")).toBeNull();
  });

  it("accepts explicit file-count and running-command overrides", () => {
    renderWindow({ modifiedFileCount: 12, runningCommand: "cargo test -p lunac-core" });
    expect(screen.getByTestId("pull-tab-files").textContent).toBe("12");
    expect(screen.getByTestId("pull-tab-command").textContent).toContain(
      "cargo test -p lunac-core",
    );
  });

  it("toggles the preview and asks Electron to expand and collapse the window", () => {
    const expand = mockBridge();
    const onPreviewOpenChange = vi.fn();
    const { container } = renderWindow({ onPreviewOpenChange });
    const root = container.querySelector(".lunac-chat-window")!;

    fireEvent.click(screen.getByTestId("chat-preview-pull-tab"));
    expect(expand).toHaveBeenCalledWith(true);
    expect(root.getAttribute("data-preview-open")).toBe("true");
    expect(screen.getByTestId("chat-preview").getAttribute("aria-hidden")).toBe("false");
    expect(onPreviewOpenChange).toHaveBeenLastCalledWith(true);

    fireEvent.click(screen.getByTestId("chat-preview-pull-tab"));
    expect(expand).toHaveBeenLastCalledWith(false);
    expect(root.getAttribute("data-preview-open")).toBe("false");
    expect(onPreviewOpenChange).toHaveBeenLastCalledWith(false);
  });

  it("keeps the in-window split when the window cannot expand further", async () => {
    const expand = mockBridge(vi.fn(() => Promise.resolve(false)));
    const { container } = renderWindow();

    fireEvent.click(screen.getByTestId("chat-preview-pull-tab"));
    await Promise.resolve();

    expect(expand).toHaveBeenCalledWith(true);
    expect(
      container.querySelector(".lunac-chat-window")?.getAttribute("data-preview-open"),
    ).toBe("true");
    expect(screen.getByTestId("chat-preview").getAttribute("aria-hidden")).toBe("false");
  });

  it("still requests expansion for a controlled preview and follows the prop", () => {
    const expand = mockBridge();
    const { container, rerender } = renderWindow({ previewOpen: false });
    const root = container.querySelector(".lunac-chat-window")!;

    fireEvent.click(screen.getByTestId("chat-preview-pull-tab"));
    expect(expand).toHaveBeenCalledWith(true);
    expect(root.getAttribute("data-preview-open")).toBe("false");

    rerender(
      <ChatWindow
        sessionId="s1"
        sessions={[makeSession()]}
        activeSessionId="s1"
        activities={{ s1: "running_cmd" }}
        turns={[]}
        value="draft"
        onChange={() => undefined}
        previewOpen
      />,
    );
    expect(root.getAttribute("data-preview-open")).toBe("true");
  });

  it("toggles without the preload bridge", () => {
    delete window.lunac;
    const { container } = renderWindow();
    expect(() => fireEvent.click(screen.getByTestId("chat-preview-pull-tab"))).not.toThrow();
    expect(
      container.querySelector(".lunac-chat-window")?.getAttribute("data-preview-open"),
    ).toBe("true");
  });

  it("keeps the left session sidebar mounted across the toggle", () => {
    const { container } = renderWindow();
    const sidebar = container.querySelector(".lunac-session-rail");
    expect(sidebar).not.toBeNull();
    fireEvent.click(screen.getByTestId("chat-preview-pull-tab"));
    expect(container.querySelector(".lunac-session-rail")).toBe(sidebar);
  });

  it("auto-hides and disables the sidebar toggle while preview is open", () => {
    const { container } = renderWindow();
    const toggle = screen.getByRole("button", { name: "隐藏会话栏" });
    expect((toggle as HTMLButtonElement).disabled).toBe(false);
    expect(
      container.querySelector(".lunac-session-rail")?.getAttribute("data-hidden"),
    ).toBe("false");

    fireEvent.click(screen.getByTestId("chat-preview-pull-tab"));
    const disabled = screen.getByRole("button", { name: "显示会话栏" });
    expect((disabled as HTMLButtonElement).disabled).toBe(true);
    expect(disabled.getAttribute("data-disabled")).toBe("true");
    // Still mounted, only visually hidden: the chat scroll/session state survives.
    expect(
      container.querySelector(".lunac-session-rail")?.getAttribute("data-hidden"),
    ).toBe("true");
  });

  it("anchors the pull tab to the chat edge and shows the icon+count capsule", () => {
    const { container } = renderWindow();
    expect(
      container.querySelector(".lunac-chat-window__main .lunac-chat-window__pull-tab"),
    ).not.toBeNull();
    const capsule = screen.getByTestId("pull-tab-capsule");
    expect(capsule.contains(screen.getByTestId("pull-tab-files"))).toBe(true);
    expect(capsule.contains(screen.getByTestId("pull-tab-command"))).toBe(true);

    const tab = screen.getByTestId("chat-preview-pull-tab");
    expect(tab.getAttribute("data-open")).toBe("false");
    fireEvent.click(tab);
    expect(tab.getAttribute("data-open")).toBe("true");
    expect(tab.getAttribute("aria-expanded")).toBe("true");
  });
});
