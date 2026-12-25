// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { ChatWindow } from "../src/renderer/windows/chat/ChatWindow";
import { SideChatController, SideChatDrawer } from "../src/renderer/windows/chat/SideChatDrawer";
import type { ChatTurn } from "../src/renderer/windows/chat/ChatStream";
import { PreviewPanel } from "../src/renderer/windows/preview/PreviewPanel";
import type { WorkspaceProject } from "../src/renderer/windows/preview/WorkspaceTree";

afterEach(cleanup);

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

const projects: WorkspaceProject[] = [
  {
    id: "p1",
    name: "lunac",
    workspace: "D:/work/lunac",
    sessions: [
      {
        id: "s1",
        title: "Session A",
        files: [
          { path: "D:/work/lunac/a.ts", status: "M", additions: 2, deletions: 1 },
          { path: "D:/work/lunac/b.ts", status: "A", additions: 4, deletions: 0 },
        ],
      },
    ],
  },
];

const turn: ChatTurn = {
  id: "t1",
  revision: 1,
  answer: "main answer",
  completed: true,
};

describe("Batch C P1 unified preview top bar", () => {
  it("keeps the three window controls in the chat header and the preview toolbar at the preview top", () => {
    const { container } = render(
      <ChatWindow
        sessionId="s1"
        turns={[turn]}
        value="draft"
        onChange={() => undefined}
        previewOpen
        preview={<PreviewPanel storageKey={null} projects={projects} />}
      />,
    );
    const chatColumn = container.querySelector(".lunac-chat-window__chat-column");
    expect(chatColumn).not.toBeNull();
    const header = chatColumn!.querySelector(".lunac-window-header");
    expect(header).not.toBeNull();
    for (const name of ["置顶", "最小化", "关闭"]) {
      expect(within(header as HTMLElement).getByRole("button", { name })).toBeTruthy();
    }

    const preview = screen.getByTestId("chat-preview");
    expect(preview.classList.contains("lunac-chat-window__preview")).toBe(true);
    // Controls must not migrate into the preview pane.
    expect(preview.querySelector(".lunac-window-header")).toBeNull();
    // The preview's own 40px top row holds the two actions only: the baked-in
    // search field was dead weight (Ctrl+P and the pull-tab context menu both
    // open the real search), so it is gone.
    const top = preview.querySelector(".lunac-preview-panel__top");
    expect(top).not.toBeNull();
    for (const name of ["文件", "面板"]) {
      expect(within(top as HTMLElement).getByRole("button", { name })).toBeTruthy();
    }
    expect(within(top as HTMLElement).queryByRole("button", { name: "侧栏" })).toBeNull();
    expect(top!.querySelector(".lunac-preview-panel__search")).toBeNull();
    expect(within(top as HTMLElement).queryByRole("button", { name: "全局搜索" })).toBeNull();
  });
});

describe("Batch C P2 workspace tree, tabs and terminal drawer", () => {
  it("offers the floating drawer's 会话 / 项目 category pill", () => {
    render(<PreviewPanel projects={projects} storageKey={null} defaultSidebarVisible />);
    // The embedded tree drops its own segmented tabs; the category pill above
    // it is the switch now.
    const tree = document.querySelector(".lunac-workspace-tree") as HTMLElement;
    expect(within(tree).queryByRole("tab", { name: "会话" })).toBeNull();
    expect(within(tree).queryByRole("tab", { name: "全部文件" })).toBeNull();
    expect(within(tree).queryByRole("tab", { name: "AI 改动" })).toBeNull();
    expect(within(tree).queryByText("当前工作区文件")).toBeNull();

    const pill = screen.getByTestId("floating-tree-pill");
    expect(pill.textContent).toContain("会话");
    fireEvent.click(pill);
    expect(screen.getByRole("option", { name: /会话/ })).toBeTruthy();
    expect(screen.getByRole("option", { name: /项目（全部文件）/ })).toBeTruthy();
    fireEvent.click(screen.getByRole("option", { name: /项目（全部文件）/ }));
    expect(screen.getByTestId("floating-tree-pill").textContent).toContain("项目");
  });

  it("keeps the editor visible and opens a multi-tab bottom terminal drawer", () => {
    render(<PreviewPanel projects={projects} storageKey={null} />);
    fireEvent.click(pickPreviewAction("终端", "面板"));

    expect(screen.queryByRole("tab", { name: "终端" })).toBeNull();
    expect(document.querySelector(".lunac-preview-terminal")).not.toBeNull();
    expect(screen.getByRole("tab", { name: "终端 1" })).toBeTruthy();
    // The workspace view is not replaced by the terminal.
    expect(screen.getByText("AI 的产出物和修改文件会自动出现在这里")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "新建终端" }));
    expect(screen.getByRole("tab", { name: "终端 2" })).toBeTruthy();
    expect(screen.getByRole("tab", { name: "终端 2" }).getAttribute("aria-selected")).toBe("true");

    fireEvent.click(screen.getByRole("button", { name: "关闭 终端 2" }));
    expect(screen.queryByRole("tab", { name: "终端 2" })).toBeNull();
    expect(screen.getByRole("tab", { name: "终端 1" }).getAttribute("aria-selected")).toBe("true");

    fireEvent.click(screen.getByRole("button", { name: "关闭终端面板" }));
    expect(document.querySelector(".lunac-preview-terminal")).toBeNull();
    // Terminals survive closing the drawer; the toolbar re-opens them.
    fireEvent.click(pickPreviewAction("终端", "面板"));
    expect(document.querySelector(".lunac-preview-terminal")).not.toBeNull();
  });
});

describe("Batch C P3 side chat isolation", () => {
  it("never writes side-chat state into the main transcript or composer", () => {
    const controller = new SideChatController();
    const { container } = render(
      <ChatWindow
        sessionId="s1"
        turns={[turn]}
        value="main draft"
        onChange={() => undefined}
        sideChat={<SideChatDrawer controller={controller} onClose={() => undefined} />}
      />,
    );
    const mainStream = container.querySelector(".lunac-chat-stream") as HTMLElement;
    const mainInput = screen.getByRole("textbox", { name: "消息" });
    const side = within(screen.getByTestId("side-chat-drawer"));
    const sideInput = side.getByRole("textbox", { name: "侧对话输入" });

    // Batch 2B：侧对话编辑区是主对话同款 contentEditable。
    sideInput.textContent = "side question";
    fireEvent.input(sideInput);
    fireEvent.click(side.getByRole("button", { name: "发送" }));

    expect(controller.getSnapshot().messages.map((message) => message.text)).toContain(
      "side question",
    );
    expect(mainInput.textContent).toBe("main draft");
    expect(mainStream.textContent).not.toContain("side question");
    controller.dispose();
  });

  it("keeps side-chat history after the drawer closes", () => {
    const controller = new SideChatController();
    const first = render(<SideChatDrawer controller={controller} onClose={() => undefined} />);
    const editor = screen.getByRole("textbox", { name: "侧对话输入" });
    editor.textContent = "remember me";
    fireEvent.input(editor);
    fireEvent.click(screen.getByRole("button", { name: "发送" }));
    first.unmount();

    render(<SideChatDrawer controller={controller} onClose={() => undefined} />);
    // Batch 2B：消息流走主对话的 ChatStream，这里只认消息正文。
    expect(document.querySelector(".lunac-chat-stream")?.textContent).toContain("remember me");
    controller.dispose();
  });
});
