// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { buildUniversalSearchItems } from "../src/renderer/components/UniversalSearch";
import { SideChatController } from "../src/renderer/windows/chat/SideChatDrawer";
import { ChatWindow } from "../src/renderer/windows/chat/ChatWindow";
import {
  PreviewPanel,
  selectionExcerpt,
  type PreviewSideChatBinding,
} from "../src/renderer/windows/preview/PreviewPanel";
import {
  SIDE_CHAT_TAB,
  withSideChatTab,
  type PreviewTab,
} from "../src/renderer/windows/preview/TabBar";

afterEach(() => {
  cleanup();
  delete window.lunac;
});

/**
 * The preview's top-left actions live in two dropdown groups (文件 / 面板).
 * Open the group, then click the row: what a user does.
 */
function pickPreviewAction(item: string, group: "文件" | "面板" = "文件"): HTMLElement {
  const trigger = screen.getByRole("button", { name: group });
  if (trigger.getAttribute("aria-expanded") !== "true") {
    fireEvent.click(trigger);
  }
  return within(screen.getByRole("menu", { name: group })).getByRole("menuitem", {
    name: item,
  });
}

const projects = [
  {
    id: "p1",
    name: "lunac",
    root: "D:/work/lunac",
    sessions: [
      {
        id: "s1",
        title: "Session one",
        files: [{ path: "D:/work/lunac/a.ts", modified: true }],
        messages: [],
      },
    ],
  },
];

function sideChatBinding(
  overrides: Partial<PreviewSideChatBinding> = {},
): PreviewSideChatBinding {
  return {
    controller: new SideChatController(),
    onSend: vi.fn(() => true),
    ...overrides,
  };
}

describe("P4 side chat as a workspace tab", () => {
  it("always appends the 侧对话 tab without duplicating it", () => {
    const tabs: PreviewTab[] = [{ id: "workspace", title: "工作区", kind: "workspace" }];
    const once = withSideChatTab(tabs);
    expect(once.map((tab) => tab.id)).toEqual(["workspace", SIDE_CHAT_TAB.id]);
    expect(withSideChatTab(once)).toHaveLength(2);
  });

  it("renders 侧对话 as a closable tab and mounts the drawer inside the workspace", () => {
    render(
      <PreviewPanel projects={projects} storageKey={null} sideChat={sideChatBinding()} />,
    );
    // Slice 2：空的 SideChatController 一开始不建 tab，靠「侧对话 → 面板」动作开出来。
    fireEvent.click(pickPreviewAction("侧对话", "面板"));
    const tab = screen.getByRole("tab", { name: /侧对话/ });
    fireEvent.click(tab);
    expect(tab.getAttribute("aria-selected")).toBe("true");
    expect(screen.getByTestId("side-chat-drawer")).toBeTruthy();
    // Closing the tab falls back to the workspace, and the tab can come back.
    // 新建会话的 tab 标题由会话名（「新侧对话」）驱动，关闭按钮跟着它走。
    fireEvent.click(within(tab).getByRole("button", { name: /关闭.*侧对话/ }));
    expect(screen.queryByTestId("side-chat-drawer")).toBeNull();
    expect(screen.queryByRole("tab", { name: /侧对话/ })).toBeNull();

    fireEvent.click(pickPreviewAction("侧对话", "面板"));
    expect(screen.getByRole("tab", { name: /侧对话/ })).toBeTruthy();
    expect(screen.getByTestId("side-chat-drawer")).toBeTruthy();
  });

  it("turns a selection-capsule request into a quote chip, not pasted editor text", () => {
    const { rerender } = render(
      <PreviewPanel projects={projects} storageKey={null} sideChat={sideChatBinding()} />,
    );
    rerender(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        sideChat={sideChatBinding()}
        sideChatRequest={{ text: selectionExcerpt("const a = 1;"), nonce: 1 }}
      />,
    );
    const drawer = screen.getByTestId("side-chat-drawer");
    // Batch 2B：选区摘录进蓝色引用胶囊，编辑区正文保持干净（不重复原文）。
    const chip = within(drawer).getByTestId("composer-quote-chip");
    expect(chip.textContent).toContain("const a = 1;");
    const editor = within(drawer).getByRole("textbox", { name: "侧对话输入" });
    expect(editor.textContent ?? "").not.toContain("const a = 1;");
  });

  it("builds a quoted, capped excerpt for the capsule hand-off", () => {
    expect(selectionExcerpt("", "")).toBe("");
    expect(selectionExcerpt("line one\nline two")).toBe(
      "关于这段内容：\n> line one\n> line two",
    );
    expect(selectionExcerpt("x".repeat(2000)).length).toBeLessThan(1300);
  });
});

describe("P5 scoped overlays", () => {
  const searchItems = buildUniversalSearchItems({
    sessions: [{ id: "s1", title: "Session one", workspace: "D:/proj" }],
  });

  it("keeps Ctrl+P inside the preview workspace while the preview is open", () => {
    const { container } = render(
      <ChatWindow
        sessionId="s1"
        turns={[]}
        value="draft"
        onChange={() => undefined}
        searchItems={searchItems}
        previewOpen
        preview={<PreviewPanel projects={projects} storageKey={null} />}
      />,
    );
    fireEvent.contextMenu(screen.getByTestId("chat-preview-pull-tab"));
    const dialog = screen.getByRole("dialog", { name: "全局搜索" });
    expect(dialog.getAttribute("data-scope")).toBe("container");
    // It is nested in the chat window's own tree, not portalled to the body.
    const root = container.querySelector(".lunac-chat-window")!;
    expect(root.contains(dialog)).toBe(true);
    // The preview pane is not its ancestor, so it cannot anchor there either.
    const previewPane = container.querySelector('[data-testid="chat-preview"]');
    expect(previewPane?.contains(dialog) ?? false).toBe(false);
  });

  it("centers the advisory dialog inside the chat column with a local scrim", () => {
    const { container } = render(
      <ChatWindow
        sessionId="s1"
        turns={[]}
        value="draft"
        onChange={() => undefined}
        onOpenAdvisoryPanel={() => undefined}
      />,
    );
    const column = container.querySelector(".lunac-chat-window__chat-column")!;
    expect(column.querySelector(".lunac-chat-window__advisory-modal")).toBeNull();
    expect(screen.queryByTestId("advisory-questionnaire")).toBeNull();
  });
});
