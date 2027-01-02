// @vitest-environment jsdom
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { ChatSessionMeta } from "../src/renderer/stores/chatStore";
import { ChatWindow } from "../src/renderer/windows/chat/ChatWindow";
import { PreviewPanel, workstationRailTabOf } from "../src/renderer/windows/preview/PreviewPanel";
import type { PreviewTab } from "../src/renderer/windows/preview/TabBar";

afterEach(() => {
  cleanup();
  window.localStorage.clear();
  delete window.lunac;
});

function makeSession(): ChatSessionMeta {
  return {
    id: "s1",
    title: "Session one",
    slot: "chat1",
    status: "idle",
    activity: "idle",
    createdAt: 1,
    updatedAt: 2,
    messageCount: 0,
    workspace: "D:/proj",
    modifiedFiles: [],
    interruptedPrompt: "",
    retryCount: 0,
  };
}

function mockBridge() {
  window.lunac = {
    getDaemon: vi.fn(),
    onWindowVisibility: vi.fn(() => () => undefined),
    openWindow: vi.fn(),
    closeWindow: vi.fn(),
    toggleWindow: vi.fn(),
    expandChatWindow: vi.fn(() => Promise.resolve(true)),
    onBenchmarkStream: vi.fn(() => () => undefined),
    platform: "win32",
    windowKind: "chat",
  };
}

function renderChat(overrides: Partial<Parameters<typeof ChatWindow>[0]> = {}) {
  return render(
    <ChatWindow
      sessionId="s1"
      sessions={[makeSession()]}
      activeSessionId="s1"
      turns={[]}
      value=""
      onChange={() => undefined}
      {...overrides}
    />,
  );
}

describe("workstation rail state", () => {
  it("maps real preview tabs to rail entries", () => {
    const tab = (kind: PreviewTab["kind"]): PreviewTab => ({ id: kind, title: kind, kind });
    expect(workstationRailTabOf(tab("context"))).toBe("context");
    expect(workstationRailTabOf(tab("file"))).toBe("files");
    expect(workstationRailTabOf(tab("workspace"))).toBe("files");
    expect(workstationRailTabOf(tab("side-chat"))).toBeNull();
  });

  it("clicking the context rail icon requests the context tab and never collapses the station", () => {
    mockBridge();
    const onOpenWorkstationTab = vi.fn();
    const onPreviewOpenChange = vi.fn();
    const { rerender } = renderChat({
      previewOpen: true,
      workstationActiveTab: "files",
      onPreviewOpenChange,
      onOpenWorkstationTab,
    });
    const context = screen.getByTestId("workstation-rail-context");
    expect(context.getAttribute("data-active")).toBe("false");

    context.click();
    expect(onOpenWorkstationTab).toHaveBeenLastCalledWith("context");
    expect(onPreviewOpenChange).not.toHaveBeenCalledWith(false);
    expect(screen.getByTestId("workstation-rail").getAttribute("data-open")).toBe("true");

    // 高亮由工作站回报的真实激活页决定，而不是点击即亮。
    rerender(
      <ChatWindow
        sessionId="s1"
        sessions={[makeSession()]}
        activeSessionId="s1"
        turns={[]}
        value=""
        onChange={() => undefined}
        previewOpen
        workstationActiveTab="context"
        onPreviewOpenChange={onPreviewOpenChange}
        onOpenWorkstationTab={onOpenWorkstationTab}
      />,
    );
    expect(screen.getByTestId("workstation-rail-context").getAttribute("data-active")).toBe("true");

    // 再点已高亮的上下文图标：继续请求上下文页，不收起工作站。
    screen.getByTestId("workstation-rail-context").click();
    expect(onOpenWorkstationTab).toHaveBeenCalledTimes(2);
    expect(onPreviewOpenChange).not.toHaveBeenCalledWith(false);
  });

  it("highlights the bottom context capsule only while the context tab is active in the open station", () => {
    mockBridge();
    const base = {
      previewOpen: true,
      onOpenWorkstationTab: vi.fn(),
    };
    const { rerender } = renderChat({ ...base, workstationActiveTab: "context" });
    expect(screen.getByTestId("composer-usage-capsule-right").getAttribute("data-active")).toBe("true");

    rerender(
      <ChatWindow
        sessionId="s1"
        sessions={[makeSession()]}
        activeSessionId="s1"
        turns={[]}
        value=""
        onChange={() => undefined}
        {...base}
        workstationActiveTab="files"
      />,
    );
    expect(screen.getByTestId("composer-usage-capsule-right").getAttribute("data-active")).toBe("false");

    rerender(
      <ChatWindow
        sessionId="s1"
        sessions={[makeSession()]}
        activeSessionId="s1"
        turns={[]}
        value=""
        onChange={() => undefined}
        {...base}
        workstationActiveTab="context"
      />,
    );
    expect(screen.getByTestId("composer-usage-capsule-right").getAttribute("data-active")).toBe("true");

    rerender(
      <ChatWindow
        sessionId="s1"
        sessions={[makeSession()]}
        activeSessionId="s1"
        turns={[]}
        value=""
        onChange={() => undefined}
        {...base}
        previewOpen={false}
        workstationActiveTab="context"
      />,
    );
    expect(screen.getByTestId("composer-usage-capsule-right").getAttribute("data-active")).toBe("false");
  });

  it("switches the panel to the context tab on a rail request and reports it back", async () => {
    const onActiveTabChange = vi.fn();
    const { rerender } = render(
      <PreviewPanel storageKey={null} onActiveTabChange={onActiveTabChange} />,
    );
    await waitFor(() => expect(onActiveTabChange).toHaveBeenLastCalledWith("files"));

    rerender(
      <PreviewPanel
        storageKey={null}
        onActiveTabChange={onActiveTabChange}
        workstationTabRequest={{ tab: "context", nonce: 1 }}
      />,
    );
    await waitFor(() => expect(onActiveTabChange).toHaveBeenLastCalledWith("context"));

    // 再次请求 = 隐藏上下文标签页（关闭该页，回到文件标签），不是收起工作站。
    rerender(
      <PreviewPanel
        storageKey={null}
        onActiveTabChange={onActiveTabChange}
        workstationTabRequest={{ tab: "context", nonce: 2 }}
      />,
    );
    await waitFor(() => expect(onActiveTabChange).toHaveBeenLastCalledWith("files"));

    // 第三次请求重新显示。
    rerender(
      <PreviewPanel
        storageKey={null}
        onActiveTabChange={onActiveTabChange}
        workstationTabRequest={{ tab: "context", nonce: 3 }}
      />,
    );
    await waitFor(() => expect(onActiveTabChange).toHaveBeenLastCalledWith("context"));
  });

  it("the first rail button toggles the whole workstation, not the file tree", () => {
    mockBridge();
    const onOpenWorkstationTab = vi.fn();
    const onPreviewOpenChange = vi.fn();
    const openView = renderChat({
      previewOpen: true,
      workstationActiveTab: "files",
      onPreviewOpenChange,
      onOpenWorkstationTab,
    });
    screen.getByTestId("workstation-rail-files").click();
    expect(onPreviewOpenChange).toHaveBeenLastCalledWith(false);
    expect(onOpenWorkstationTab).not.toHaveBeenCalled();
    openView.unmount();

    const onPreviewOpenChange2 = vi.fn();
    const onOpenWorkstationTab2 = vi.fn();
    renderChat({
      previewOpen: false,
      onPreviewOpenChange: onPreviewOpenChange2,
      onOpenWorkstationTab: onOpenWorkstationTab2,
    });
    screen.getByTestId("workstation-rail-files").click();
    expect(onPreviewOpenChange2).toHaveBeenLastCalledWith(true);
    expect(onOpenWorkstationTab2).toHaveBeenLastCalledWith("files");
  });

  it("the bottom button toggles the context tab and never collapses the station", () => {
    mockBridge();
    const onPreviewOpenChange = vi.fn();
    const onOpenWorkstationTab = vi.fn();
    const { rerender } = renderChat({
      previewOpen: true,
      workstationActiveTab: "files",
      onPreviewOpenChange,
      onOpenWorkstationTab,
    });
    const toggle = screen.getByTestId("workstation-rail-context-toggle");
    expect(toggle.getAttribute("data-active")).toBe("false");
    expect(toggle.getAttribute("aria-label")).toBe("显示上下文标签页");

    toggle.click();
    expect(onOpenWorkstationTab).toHaveBeenLastCalledWith("context");
    expect(onPreviewOpenChange).not.toHaveBeenCalledWith(false);

    rerender(
      <ChatWindow
        sessionId="s1"
        sessions={[makeSession()]}
        activeSessionId="s1"
        turns={[]}
        value=""
        onChange={() => undefined}
        previewOpen
        workstationActiveTab="context"
        onPreviewOpenChange={onPreviewOpenChange}
        onOpenWorkstationTab={onOpenWorkstationTab}
      />,
    );
    const activeToggle = screen.getByTestId("workstation-rail-context-toggle");
    expect(activeToggle.getAttribute("data-active")).toBe("true");
    expect(activeToggle.getAttribute("aria-label")).toBe("隐藏上下文标签页");

    // 上下文在前台时再点：仍是切换上下文页（由工作站关闭该页），绝不收起工作站。
    activeToggle.click();
    expect(onOpenWorkstationTab).toHaveBeenCalledTimes(2);
    expect(onOpenWorkstationTab).toHaveBeenLastCalledWith("context");
    expect(onPreviewOpenChange).not.toHaveBeenCalledWith(false);
  });
});
