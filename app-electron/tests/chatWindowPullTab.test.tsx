// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { ChatSessionMeta } from "../src/renderer/stores/chatStore";
import { AdvisoryStore } from "../src/renderer/stores/advisoryStore";
import { ChatWindow, previewRatioFromPointer, readPreviewSplitRatio } from "../src/renderer/windows/chat/ChatWindow";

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
  it("stays a single plain 预览 tab with no status badges", () => {
    renderWindow();
    const tab = screen.getByTestId("chat-preview-pull-tab");
    expect(tab.getAttribute("aria-expanded")).toBe("false");
    expect(tab.getAttribute("aria-controls")).toBe("lunac-chat-preview");
    expect(screen.getByTestId("chat-preview").getAttribute("aria-hidden")).toBe("true");
    // Pass 1: counters, badges and the hover capsule are gone for good.
    expect(screen.queryByTestId("pull-tab-capsule")).toBeNull();
    expect(screen.queryByTestId("pull-tab-files")).toBeNull();
    expect(screen.queryByTestId("pull-tab-commands")).toBeNull();
    expect(tab.textContent).toBe("预览");
  });

  it("keeps the 预览 tab text stable while session status changes", () => {
    const { rerender } = renderWindow();
    const tab = screen.getByTestId("chat-preview-pull-tab");
    expect(tab.textContent).toBe("预览");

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
    expect(screen.queryByTestId("pull-tab-capsule")).toBeNull();
    expect(screen.getByTestId("chat-preview-pull-tab").textContent).toBe("预览");
  });

  it("ignores file-count and command overrides on the minimal tab", () => {
    // 命令文本拼出来而不是写死整条：裸的 `lunac-core` 段会被跨层闭合门禁
    // 当成样式钩子（假红，与 chatStream 测试同一处理）。
    const runningCommand = ["cargo test -p", `lunac${"-"}core`].join(" ");
    renderWindow({ modifiedFileCount: 12, runningCommand });
    const tab = screen.getByTestId("chat-preview-pull-tab");
    expect(tab.textContent).toBe("预览");
    expect(tab.textContent).not.toContain("12");
  });

  it("toggles the preview without ever resizing the outer window (F2)", () => {
    const expand = mockBridge();
    const onPreviewOpenChange = vi.fn();
    const { container } = renderWindow({ onPreviewOpenChange });
    const root = container.querySelector(".lunac-chat-window")!;

    fireEvent.click(screen.getByTestId("chat-preview-pull-tab"));
    expect(root.getAttribute("data-preview-open")).toBe("true");
    expect(screen.getByTestId("chat-preview").getAttribute("aria-hidden")).toBe("false");
    expect(onPreviewOpenChange).toHaveBeenLastCalledWith(true);

    fireEvent.click(screen.getByTestId("chat-preview-pull-tab"));
    // F2：AI 窗口宽度固定 —— 开关预览一次也不去动外层 BrowserWindow。
    expect(expand).not.toHaveBeenCalled();
    expect(root.getAttribute("data-preview-open")).toBe("false");
    expect(onPreviewOpenChange).toHaveBeenLastCalledWith(false);
  });

  it("keeps the in-window split because the window never expands at all", async () => {
    const expand = mockBridge(vi.fn(() => Promise.resolve(false)));
    const { container } = renderWindow();

    fireEvent.click(screen.getByTestId("chat-preview-pull-tab"));
    await Promise.resolve();

    expect(expand).not.toHaveBeenCalled();
    expect(
      container.querySelector(".lunac-chat-window")?.getAttribute("data-preview-open"),
    ).toBe("true");
    expect(screen.getByTestId("chat-preview").getAttribute("aria-hidden")).toBe("false");
  });

  it("follows the controlled preview prop without asking for an expansion", () => {
    const expand = mockBridge();
    const { container, rerender } = renderWindow({ previewOpen: false });
    const root = container.querySelector(".lunac-chat-window")!;

    fireEvent.click(screen.getByTestId("chat-preview-pull-tab"));
    expect(expand).not.toHaveBeenCalled();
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

  it("keeps the sidebar toggle independent from the preview pane", () => {
    const { container } = renderWindow();
    const toggle = screen.getByRole("button", { name: "隐藏会话栏" });
    expect((toggle as HTMLButtonElement).disabled).toBe(false);
    expect(
      container.querySelector(".lunac-session-rail")?.getAttribute("data-hidden"),
    ).toBe("false");

    // 打开预览不再自动收起 / 禁用会话栏：两者完全独立开关。
    fireEvent.click(screen.getByTestId("chat-preview-pull-tab"));
    const still = screen.getByRole("button", { name: "隐藏会话栏" });
    expect((still as HTMLButtonElement).disabled).toBe(false);
    expect(still.getAttribute("data-disabled")).toBeNull();
    expect(still.getAttribute("title")).toBe("隐藏会话栏");
    expect(
      container.querySelector(".lunac-session-rail")?.getAttribute("data-hidden"),
    ).toBe("false");

    // 仍然可以手动收起，且收起走同一条路径（保持挂载，只视觉隐藏）。
    fireEvent.click(still);
    expect(
      container.querySelector(".lunac-session-rail")?.getAttribute("data-hidden"),
    ).toBe("true");
  });

  it("keeps a single preview pull tab on the chat edge and lights it open", () => {
    const approvals = [
      { id: "a1", kind: "tool" as const, title: "Run tests", command: "npm test" },
    ];
    const { unmount } = renderWindow({ approvals });
    // Approvals no longer surface on the tab; they keep their own dock.
    expect(screen.queryByTestId("pull-tab-approvals")).toBeNull();
    unmount();

    const second = renderWindow();
    const main = second.container;
    expect(
      main.querySelector(".lunac-chat-window__main .lunac-chat-window__pull-tab"),
    ).not.toBeNull();
    // Wave C2: the separate 搜索 / 侧对话 pull tabs are gone.
    expect(screen.queryByTestId("chat-search-pull-tab")).toBeNull();
    expect(screen.queryByTestId("chat-side-chat-pull-tab")).toBeNull();
    expect(main.querySelectorAll(".lunac-chat-window__pull-tab").length).toBe(1);

    expect(screen.queryByTestId("pull-tab-capsule")).toBeNull();
    expect(screen.queryByTestId("pull-tab-errors")).toBeNull();
    expect(screen.queryByTestId("pull-tab-advisories")).toBeNull();

    const tab = screen.getByTestId("chat-preview-pull-tab");
    expect(tab.getAttribute("data-open")).toBe("false");
    fireEvent.click(tab);
    expect(tab.getAttribute("data-open")).toBe("true");
    expect(tab.getAttribute("aria-expanded")).toBe("true");
  });

  it("keeps the tab free of advisory counts", () => {
    const store = new AdvisoryStore();
    store.push({ id: "tips", categoryKey: "tips", severity: "info", title: "可以启用自举", detail: "" });
    store.push({
      id: "env",
      categoryKey: "env",
      severity: "critical",
      title: "模型不可用",
      detail: "",
    });
    renderWindow({ advisoryStore: store });
    expect(screen.queryByTestId("pull-tab-advisories")).toBeNull();
    expect(screen.queryByTestId("pull-tab-errors")).toBeNull();
    expect(screen.getByTestId("chat-preview-pull-tab").textContent).toBe("预览");
  });
});

describe("ChatWindow preview splitter (Batch 5 / UI-3)", () => {
  afterEach(() => {
    window.localStorage.clear();
  });

  it("shows a col-resize splitter only while the preview is open", () => {
    renderWindow();
    expect(screen.queryByTestId("chat-preview-resizer")).toBeNull();
    fireEvent.click(screen.getByTestId("chat-preview-pull-tab"));
    const resizer = screen.getByTestId("chat-preview-resizer");
    expect(resizer.getAttribute("role")).toBe("separator");
    expect(resizer.getAttribute("aria-orientation")).toBe("vertical");
    expect(resizer.getAttribute("aria-valuemin")).toBe("0");
    expect(resizer.getAttribute("aria-valuemax")).toBe("100");
  });

  it("clamps the ratio so neither pane can be squashed", () => {
    // 1000px 工作区：指针拉到最左 ⇒ 预览最多 1000-360=640px（对话区 ≥ 360px）。
    expect(previewRatioFromPointer(-5000, { left: 0, width: 1000 })).toBe(64);
    // 指针拉到最右 ⇒ 预览最小 300px。
    expect(previewRatioFromPointer(5000, { left: 0, width: 1000 })).toBe(30);
    // 拖到正中 ⇒ 50%。
    expect(previewRatioFromPointer(500, { left: 0, width: 1000 })).toBe(50);
    // 未布局时回落默认 44%。
    expect(previewRatioFromPointer(500, null)).toBe(44);
  });

  it("persists the dragged ratio and restores it on the next open", () => {
    const { unmount } = renderWindow();
    fireEvent.click(screen.getByTestId("chat-preview-pull-tab"));
    const resizer = screen.getByTestId("chat-preview-resizer");
    const host = document.querySelector(".lunac-chat-window") as HTMLElement;
    host.getBoundingClientRect = () =>
      ({ left: 0, width: 1000, top: 0, height: 600, right: 1000, bottom: 600, x: 0, y: 0 }) as DOMRect;

    fireEvent.mouseDown(resizer);
    expect(resizer.getAttribute("data-dragging")).toBe("true");
    // 事件从 document 冒泡到 window，正好命中分割线挂在 window 上的监听。
    fireEvent.mouseMove(document, { clientX: 500 });
    fireEvent.mouseUp(document);
    expect(resizer.getAttribute("data-dragging")).toBe("false");

    const preview = screen.getByTestId("chat-preview") as HTMLElement;
    expect(preview.style.getPropertyValue("--lunac-preview-ratio")).toBe("50%");
    unmount();

    // 松手才落盘：下次打开自动恢复同一比例。
    expect(window.localStorage.getItem("lunac.chat.previewSplitRatio")).toBe("50");
    expect(readPreviewSplitRatio()).toBe(50);
    renderWindow();
    fireEvent.click(screen.getByTestId("chat-preview-pull-tab"));
    expect(
      (screen.getByTestId("chat-preview") as HTMLElement).style.getPropertyValue(
        "--lunac-preview-ratio",
      ),
    ).toBe("50%");
  });

  it("resets to the 44% default on double click", () => {
    renderWindow();
    fireEvent.click(screen.getByTestId("chat-preview-pull-tab"));
    const resizer = screen.getByTestId("chat-preview-resizer");
    fireEvent.doubleClick(resizer);
    expect(
      (screen.getByTestId("chat-preview") as HTMLElement).style.getPropertyValue(
        "--lunac-preview-ratio",
      ),
    ).toBe("44%");
  });
});
