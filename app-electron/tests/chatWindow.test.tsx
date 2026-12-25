// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { AdvisoryStore } from "../src/renderer/stores/advisoryStore";
import type { ChatSessionMeta } from "../src/renderer/stores/chatStore";
import {
  UniversalSearchTrigger,
  buildUniversalSearchItems,
} from "../src/renderer/components/UniversalSearch";
import { ChatWindow, CHAT_SPLIT_MS, DEFAULT_PROMPT_CHIPS } from "../src/renderer/windows/chat/ChatWindow";
import type { ChatTurn } from "../src/renderer/windows/chat/ChatStream";

afterEach(cleanup);

const session: ChatSessionMeta = {
  id: "s1",
  title: "Session one",
  slot: "chat1",
  status: "running",
  activity: "thinking",
  createdAt: 1,
  updatedAt: 2,
  messageCount: 2,
  workspace: "D:/proj",
  modifiedFiles: ["d:\\proj\\a.ts"],
  interruptedPrompt: "",
  retryCount: 0,
};

const turn: ChatTurn = {
  id: "t1",
  revision: 1,
  answer: "Hello **world**",
  completed: true,
};

function renderWindow(overrides: Partial<Parameters<typeof ChatWindow>[0]> = {}) {
  return render(
    <ChatWindow
      sessionId="s1"
      sessions={[session]}
      activeSessionId="s1"
      runningSessionIds={["s1"]}
      turns={[turn]}
      value="draft"
      onChange={() => undefined}
      {...overrides}
    />,
  );
}

describe("ChatWindow assembly", () => {
  it("批次 3：引用面板「跳转」找不到原文时只给轻提示，不抛错", () => {
    renderWindow({
      value: "把这段改一下 [[ref]]对话流里不存在的段落[[/ref]] 然后补测试",
    });
    const capsule = screen.getByTestId("inline-ref-capsule");
    fireEvent.mouseOver(capsule);
    fireEvent.click(capsule);
    fireEvent.click(screen.getByTestId("inline-ref-jump"));
    const toast = screen.getByTestId("quote-jump-toast");
    expect(toast.textContent).toBe("未在当前对话流找到原文");
  });

  it("wires the sidebar, advisory pill, stream, dock and input card", () => {
    const store = new AdvisoryStore();
    const { container } = render(
      <ChatWindow
        sessionId="s1"
        sessions={[session]}
        activeSessionId="s1"
        runningSessionIds={["s1"]}
        activities={{ s1: "thinking" }}
        turns={[turn]}
        value="draft"
        onChange={() => undefined}
        advisoryStore={store}
        dockProps={{ backgroundCount: 1, onToggle: () => undefined }}
      />,
    );
    expect(container.querySelector(".lunac-session-rail")).not.toBeNull();
    expect(container.querySelector(".lunac-chat-stream")).not.toBeNull();
    expect(screen.getByTestId("advisory-plain")).toBeTruthy();
    expect(screen.getByRole("textbox", { name: "消息" }).getAttribute("rows")).toBe("6");
    // Item 6: Todo moved inline into the conversation stream, so the docked
    // 待办 bar above the composer is gone and only 后台 can still appear.
    expect(screen.queryByRole("button", { name: /待办/ })).toBeNull();
    expect(screen.getByRole("button", { name: /后台/ })).toBeTruthy();
    expect(screen.getAllByText("AI 助手").length).toBeGreaterThanOrEqual(1);
  });

  it("mounts the unified advisory center and opens the questionnaire from the pill", () => {
    const store = new AdvisoryStore({ toastDurationMs: 60_000 });
    renderWindow({ advisoryStore: store });
    expect(screen.getByTestId("advisory-layer")).toBeTruthy();

    act(() => {
      store.push({
        id: "net-1",
        categoryKey: "network",
        severity: "warning",
        title: "网络波动",
        detail: "连接超时",
        suggestion: "检查代理后重试",
        technicalDetails: "ETIMEDOUT 127.0.0.1:443",
      });
    });
    expect(screen.getByTestId("advisory-toast")).toBeTruthy();

    fireEvent.click(screen.getByTestId("advisory-pill"));
    expect(screen.getByTestId("advisory-questionnaire")).toBeTruthy();
    expect(screen.getByText("技术详情")).toBeTruthy();
    expect(screen.getByText("检查代理后重试")).toBeTruthy();
    store.dispose();
  });

  it("floats the approved banner above the stream and syncs the header capsule", () => {
    const store = new AdvisoryStore({ toastDurationMs: 60_000 });
    const onApproval = vi.fn();
    const { container } = renderWindow({
      advisoryStore: store,
      approvals: [{ id: "req-1", kind: "tool", title: "运行命令", command: "npm test" }],
      onApproval,
    });

    // The banner lives inside the top-anchored advisory layer, not the stream.
    const layer = screen.getByTestId("advisory-layer");
    expect(layer.className).toBe("lunac-chat-window__advisories");
    expect(layer.closest(".lunac-chat-window__main")).not.toBeNull();
    expect(container.querySelector(".lunac-chat-stream .lunac-chat-window__advisories")).toBeNull();
    expect(store.getSnapshot().items.map((item) => item.id)).toContain("approval:req-1");
    expect(screen.getByTestId("advisory-badge").textContent).toContain("1");

    // Resolving the approval drops its advisory so the capsule decrements.
    act(() => {
      onApproval("req-1", "allow");
      store.dismissKey("approval:req-1");
    });
    expect(store.getSnapshot().items).toHaveLength(0);
    store.dispose();
  });

  it("keeps a 200ms preview split and toggles it from the header", () => {    const onPreviewOpenChange = vi.fn();
    const { container } = renderWindow({ onPreviewOpenChange });
    const root = container.querySelector(".lunac-chat-window")!;
    const preview = screen.getByTestId("chat-preview");
    expect(CHAT_SPLIT_MS).toBe(200);
    expect(root.getAttribute("data-preview-open")).toBe("false");
    expect(preview.getAttribute("aria-hidden")).toBe("true");

    fireEvent.click(screen.getByRole("button", { name: "预览" }));
    expect(root.getAttribute("data-preview-open")).toBe("true");
    expect(preview.getAttribute("aria-hidden")).toBe("false");
    expect(onPreviewOpenChange).toHaveBeenCalledWith(true);

    fireEvent.click(screen.getByRole("button", { name: "预览" }));
    expect(root.getAttribute("data-preview-open")).toBe("false");
    expect(onPreviewOpenChange).toHaveBeenCalledWith(false);
  });

  it("preserves the exact chat scroll offset across a preview toggle", () => {
    const { container } = renderWindow();
    const stream = container.querySelector<HTMLElement>(".lunac-chat-stream")!;
    stream.scrollTop = 420;
    expect(stream.scrollTop).toBe(420);

    fireEvent.click(screen.getByRole("button", { name: "预览" }));
    const afterOpen = container.querySelector<HTMLElement>(".lunac-chat-stream")!;
    expect(afterOpen).toBe(stream);
    expect(afterOpen.scrollTop).toBe(420);

    fireEvent.click(screen.getByRole("button", { name: "预览" }));
    expect(container.querySelector(".lunac-chat-stream")).toBe(stream);
    expect(stream.scrollTop).toBe(420);
  });

  it("renders the preview content or the empty placeholder", () => {
    const { rerender } = renderWindow({ preview: <div>file body</div> });
    fireEvent.click(screen.getByRole("button", { name: "预览" }));
    expect(screen.getByText("file body")).toBeTruthy();

    rerender(
      <ChatWindow
        sessionId="s1"
        sessions={[session]}
        turns={[turn]}
        value="draft"
        onChange={() => undefined}
        previewOpen
      />,
    );
    expect(screen.getByText("AI 的产出物和修改文件会自动出现在这里")).toBeTruthy();
  });

  it("supports a controlled preview pane", () => {
    const { container, rerender } = renderWindow({ previewOpen: true });
    expect(
      container.querySelector(".lunac-chat-window")?.getAttribute("data-preview-open"),
    ).toBe("true");

    rerender(
      <ChatWindow
        sessionId="s1"
        sessions={[session]}
        turns={[turn]}
        value="draft"
        onChange={() => undefined}
        previewOpen={false}
      />,
    );
    expect(
      container.querySelector(".lunac-chat-window")?.getAttribute("data-preview-open"),
    ).toBe("false");
  });

  it("drags the preview resizer, remembers the ratio and never touches the window width", async () => {
    const setBounds = vi.fn();
    (window as unknown as { lunac?: Record<string, unknown> }).lunac = { setBounds };
    window.localStorage.removeItem("lunac.chat.previewSplitRatio");
    const { container } = renderWindow({ previewOpen: true });
    const root = container.querySelector<HTMLElement>(".lunac-chat-window")!;
    root.getBoundingClientRect = () =>
      ({
        left: 0,
        top: 0,
        right: 1000,
        bottom: 600,
        width: 1000,
        height: 600,
        x: 0,
        y: 0,
        toJSON: () => ({}),
      }) as DOMRect;

    const resizer = screen.getByTestId("chat-preview-resizer");
    const preview = screen.getByTestId("chat-preview");
    expect(resizer.getAttribute("data-dragging")).toBe("false");
    fireEvent.mouseDown(resizer);
    expect(resizer.getAttribute("data-dragging")).toBe("true");
    fireEvent.mouseMove(window, { clientX: 400 });
    // 拖拽中不触发 React 重渲染：比例只经 rAF 写进 CSS 变量。
    await new Promise((resolve) => window.requestAnimationFrame(resolve));
    expect(preview.style.getPropertyValue("--lunac-preview-ratio")).toBe("60%");
    expect(resizer.getAttribute("aria-valuenow")).not.toBe("60");

    // 松手才一次性提交 state + localStorage：预览宽 600 / 总宽 1000 => 60%
    fireEvent.mouseUp(window);
    expect(resizer.getAttribute("data-dragging")).toBe("false");
    expect(resizer.getAttribute("aria-valuenow")).toBe("60");
    expect(window.localStorage.getItem("lunac.chat.previewSplitRatio")).toBe("60");
    expect(setBounds).not.toHaveBeenCalled();
    cleanup();
    window.localStorage.removeItem("lunac.chat.previewSplitRatio");
  });

  it("resizes the session sidebar within 180-340px and remembers the width", async () => {
    window.localStorage.removeItem("lunac.chat.sidebarWidth");
    const { container } = renderWindow();
    const slot = container.querySelector<HTMLElement>(".lunac-chat-window__sidebar-slot")!;
    slot.getBoundingClientRect = () =>
      ({
        left: 100,
        top: 0,
        right: 400,
        bottom: 600,
        width: 300,
        height: 600,
        x: 100,
        y: 0,
        toJSON: () => ({}),
      }) as DOMRect;

    // 默认 220px，scope 在 180~340px 之间。
    expect(slot.style.getPropertyValue("--lunac-sidebar-width")).toBe("220px");
    const resizer = screen.getByTestId("session-sidebar-resizer");
    expect(resizer.getAttribute("aria-valuenow")).toBe("220");

    fireEvent.mouseDown(resizer);
    expect(resizer.getAttribute("data-dragging")).toBe("true");
    // 拖到 100+260 => 260px；拖拽中只写 CSS 变量，不提交 state。
    fireEvent.mouseMove(window, { clientX: 360 });
    await new Promise((resolve) => window.requestAnimationFrame(resolve));
    expect(slot.style.getPropertyValue("--lunac-sidebar-width")).toBe("260px");
    expect(screen.getByTestId("session-sidebar-resizer").getAttribute("aria-valuenow")).toBe("220");

    fireEvent.mouseUp(window);
    expect(screen.getByTestId("session-sidebar-resizer").getAttribute("aria-valuenow")).toBe("260");
    expect(window.localStorage.getItem("lunac.chat.sidebarWidth")).toBe("260");

    // 越界值被夹回 180~340px。
    fireEvent.mouseDown(screen.getByTestId("session-sidebar-resizer"));
    fireEvent.mouseMove(window, { clientX: 9999 });
    fireEvent.mouseUp(window);
    expect(screen.getByTestId("session-sidebar-resizer").getAttribute("aria-valuenow")).toBe("340");

    fireEvent.mouseDown(screen.getByTestId("session-sidebar-resizer"));
    fireEvent.mouseMove(window, { clientX: 0 });
    fireEvent.mouseUp(window);
    expect(screen.getByTestId("session-sidebar-resizer").getAttribute("aria-valuenow")).toBe("180");

    cleanup();
    window.localStorage.removeItem("lunac.chat.sidebarWidth");
  });
});

describe("ChatWindow welcome state", () => {
  it("shows prompt chips only for an empty turn list and empty input", () => {
    const onSelectPrompt = vi.fn();
    const { rerender } = renderWindow({ turns: [], value: "", onSelectPrompt });
    expect(screen.getByTestId("chat-welcome")).toBeTruthy();
    expect(screen.getByText("今天想让我做点什么？")).toBeTruthy();
    expect(DEFAULT_PROMPT_CHIPS).toHaveLength(3);
    const chip = screen.getByRole("button", { name: DEFAULT_PROMPT_CHIPS[0] });
    fireEvent.click(chip);
    expect(onSelectPrompt).toHaveBeenCalledWith(DEFAULT_PROMPT_CHIPS[0]);

    rerender(
      <ChatWindow
        sessionId="s1"
        sessions={[session]}
        turns={[]}
        value="typing"
        onChange={() => undefined}
      />,
    );
    expect(screen.queryByTestId("chat-welcome")).toBeNull();

    rerender(
      <ChatWindow
        sessionId="s1"
        sessions={[session]}
        turns={[turn]}
        value=""
        onChange={() => undefined}
      />,
    );
    expect(screen.queryByTestId("chat-welcome")).toBeNull();
  });

  it("uses a custom chip list when provided", () => {
    renderWindow({ turns: [], value: "", promptChips: ["A", "B"] });
    expect(screen.getByRole("button", { name: "A" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "分析当前工作区" })).toBeNull();
  });

  it("fills the input when no prompt-selection handler is provided", () => {
    const onChange = vi.fn();
    renderWindow({ turns: [], value: "", onChange });
    fireEvent.click(screen.getByRole("button", { name: DEFAULT_PROMPT_CHIPS[0] }));
    expect(onChange).toHaveBeenCalledWith(DEFAULT_PROMPT_CHIPS[0]);
  });
});

describe("ChatWindow approvals and side chat", () => {
  it("replaces the input card with the approval dock while pending", () => {
    const onApproval = vi.fn();
    const onStop = vi.fn();
    renderWindow({
      running: true,
      onStop,
      onApproval,
      approvals: [{ id: "a1", kind: "tool", title: "Run tests", command: "npm test" }],
    });
    expect(screen.queryByRole("textbox", { name: "消息" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "允许" }));
    expect(onApproval).toHaveBeenCalledWith("a1", "allow");
    fireEvent.click(screen.getByRole("button", { name: "停止" }));
    expect(onStop).toHaveBeenCalledTimes(1);
  });

  it("mounts the side chat drawer when provided", () => {
    renderWindow({ sideChat: <div data-testid="side-chat-slot">side</div> });
    expect(screen.getByTestId("side-chat-slot")).toBeTruthy();
  });
});

describe("ChatWindow universal search", () => {
  const searchItems = buildUniversalSearchItems({
    sessions: [{ id: "s1", title: "Session one", workspace: "D:/proj" }],
  });

  it("opens the search overlay from the header trigger and selects a session", () => {
    const onSearchSelect = vi.fn();
    // Wave C2: the header keeps the compact trigger; Ctrl+P and the preview
    // pull tab's context menu open the same overlay.
    render(
      <>
        <UniversalSearchTrigger onPressed={() => undefined} />
        <ChatWindow
          sessionId="s1"
          sessions={[session]}
          activeSessionId="s1"
          activities={{}}
          turns={[]}
          value="draft"
          onChange={() => undefined}
          searchItems={searchItems}
          onSearchSelect={onSearchSelect}
        />
      </>,
    );
    fireEvent.click(screen.getByRole("button", { name: "全局搜索" }));
    expect(screen.queryByRole("dialog", { name: "全局搜索" })).toBeNull();
    fireEvent.contextMenu(screen.getByTestId("chat-preview-pull-tab"));
    expect(screen.getByRole("dialog", { name: "全局搜索" })).toBeTruthy();

    fireEvent.click(within(screen.getByRole("listbox")).getByText("Session one"));
    expect(onSearchSelect).toHaveBeenCalledWith(
      expect.objectContaining({ source: "session", sessionId: "s1" }),
    );
  });

  it("supports a controlled search overlay", () => {
    const onSearchOpenChange = vi.fn();
    renderWindow({ searchItems, searchOpen: true, onSearchOpenChange });
    expect(screen.getByRole("dialog", { name: "全局搜索" })).toBeTruthy();
    fireEvent.keyDown(screen.getByRole("combobox"), { key: "Escape" });
    expect(onSearchOpenChange).toHaveBeenCalledWith(false);
  });

  it("hides the trigger when no search items are supplied", () => {
    renderWindow();
    expect(screen.queryByRole("button", { name: "全局搜索" })).toBeNull();
  });
});
