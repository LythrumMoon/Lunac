// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  PreviewPanel,
  WORKSPACE_TAB,
  qualifiesAsWorkspaceRelative,
} from "../src/renderer/windows/preview/PreviewPanel";
import {
  ImagePreview,
  isPreviewImagePath,
} from "../src/renderer/windows/preview/ImagePreview";
import { CONTEXT_TAB, COMPUTER_USE_TAB, type PreviewTab } from "../src/renderer/windows/preview/TabBar";
import { ContextTab } from "../src/renderer/windows/preview/ContextTab";
import { WorkspaceTree, type WorkspaceProject } from "../src/renderer/windows/preview/WorkspaceTree";
import type { ChangeReviewFile } from "../src/renderer/components/UniversalSearch";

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

const fileA: PreviewTab = {
  id: "file:d:/work/lunac/a.ts",
  title: "a.ts",
  kind: "file",
  target: "D:/work/lunac/a.ts",
};
const fileB: PreviewTab = {
  id: "file:d:/work/lunac/b.ts",
  title: "b.ts",
  kind: "file",
  target: "D:/work/lunac/b.ts",
};

beforeEach(() => {
  window.localStorage.clear();
});
afterEach(cleanup);

/**
 * The top-left actions live in two dropdown groups now (文件 / 面板). Opening the
 * group and clicking its row is what a user does, so the tests do the same.
 */
function pickAction(item: string, group: "文件" | "面板" = "文件"): HTMLElement {
  const trigger = screen.getByRole("button", { name: group });
  if (trigger.getAttribute("aria-expanded") !== "true") {
    fireEvent.click(trigger);
  }
  const menu = screen.getByRole("menu", { name: group });
  return within(menu).getByRole("menuitem", { name: item });
}

/**
 * 浮窗改由右上角高亮按钮开关（文件树已从「文件」菜单移出）：
 * 按下 → 松手即 toggle，移动超过 4px 才算拖拽。
 */
function openFloatingTree(): void {
  const fab = screen.getByTestId("floating-workspace-tree-fab");
  fireEvent.mouseDown(fab, { button: 0, clientX: 40, clientY: 40 });
  fireEvent.mouseUp(window);
}

describe("out-of-workspace preview tabs", () => {
  // Real Windows path; a JSX string literal would double the backslashes.
  const attachmentPath = "D:\\Pictures\\IMG_0044.JPG";

  it("opens an absolute attachment path as its own tab without touching the tree", async () => {
    const onOpenFile = vi.fn();
    const loadDirectory = vi.fn().mockResolvedValue([]);
    render(
      <PreviewPanel
        projects={projects}
        projectRoot="D:/work/lunac"
        storageKey={null}
        externalPath={attachmentPath}
        externalRequestId={1}
        loadDirectory={loadDirectory}
        onOpenFile={onOpenFile}
      />,
    );
    const tab = await waitFor(
      () => document.querySelector('[data-tab-id="file:d:/pictures/img_0044.jpg"]'),
    );
    expect(tab).not.toBeNull();
    expect(tab!.getAttribute("data-active")).toBe("true");
    // The workspace tree is never reloaded / re-rooted by an outside file.
    expect(loadDirectory).not.toHaveBeenCalled();
    expect(onOpenFile).not.toHaveBeenCalled();
  });

  it("reveals the containing directory from the tab context menu", async () => {
    const postJson = vi.fn().mockResolvedValue({});
    (window as unknown as { lunac: unknown }).lunac = { postJson };
    try {
      render(
        <PreviewPanel
          projects={projects}
          projectRoot="D:/work/lunac"
          storageKey={null}
          externalPath={attachmentPath}
          externalRequestId={1}
        />,
      );
      const tab = await waitFor(() => {
        const found = document.querySelector('[data-tab-id="file:d:/pictures/img_0044.jpg"]');
        if (!found) {
          throw new Error("tab not mounted yet");
        }
        return found;
      });
      fireEvent.contextMenu(tab);
      const menu = await screen.findByTestId("tab-context-menu");
      const item = within(menu).getByRole("menuitem", { name: "打开文件目录" });
      fireEvent.click(item);
      expect(postJson).toHaveBeenCalledWith("/api/core/fs/reveal", {
        path: "D:/Pictures",
      });
    } finally {
      delete (window as unknown as { lunac?: unknown }).lunac;
    }
  });
});

describe("PreviewPanel top actions", () => {
  it("folds every top-left action into two seamless dropdown groups", () => {
    render(<PreviewPanel projects={projects} storageKey={null} />);
    // Only two buttons stay in the row: 文件 and 面板.
    for (const label of ["文件", "面板"]) {
      const trigger = screen.getByRole("button", { name: label });
      expect(trigger.getAttribute("aria-expanded")).toBe("false");
    }
    // Nothing is rendered until a group is opened.
    expect(screen.queryByRole("menu")).toBeNull();

    const files = screen.getByRole("button", { name: "文件" });
    fireEvent.click(files);
    expect(files.getAttribute("aria-expanded")).toBe("true");
    const filesMenu = screen.getByRole("menu", { name: "文件" });
    // 「文件」只留纯文件操作：文件树与终端都不在这里。
    for (const label of ["新建文件", "保存", "刷新", "定位当前文件", "在资源管理器中打开"]) {
      expect(within(filesMenu).getByRole("menuitem", { name: label })).toBeTruthy();
    }
    expect(within(filesMenu).queryByRole("menuitem", { name: "文件树" })).toBeNull();
    expect(within(filesMenu).queryByRole("menuitem", { name: "终端" })).toBeNull();

    // The panel never covers its own button: the trigger stays mounted and a
    // second click folds the menu back up.
    fireEvent.click(files);
    expect(screen.queryByRole("menu")).toBeNull();
    expect(screen.getByRole("button", { name: "文件" })).toBeTruthy();

    const panels = screen.getByRole("button", { name: "面板" });
    fireEvent.click(panels);
    const panelsMenu = screen.getByRole("menu", { name: "面板" });
    for (const label of ["终端", "计算机使用", "并行", "上下文"]) {
      expect(within(panelsMenu).getByRole("menuitem", { name: label })).toBeTruthy();
    }
    // 会话摘要 已从面板菜单与标签页体系中移除。
    expect(within(panelsMenu).queryByRole("menuitem", { name: "会话摘要" })).toBeNull();
  });

  it("toggles the floating file tree from the 文件 dropdown", () => {
    const onOpenPicker = vi.fn();
    render(
      <PreviewPanel projects={projects} storageKey={null} onOpenPicker={onOpenPicker} />,
    );
    // The resizable sidebar is gone: the tree lives in the floating drawer.
    expect(screen.queryByTestId("preview-tree-sidebar")).toBeNull();
    openFloatingTree();
    expect(screen.getByTestId("floating-workspace-tree-drawer")).toBeTruthy();
    // Acting on a row closes the menu it came from.
    expect(screen.queryByRole("menu")).toBeNull();
    expect(onOpenPicker).not.toHaveBeenCalled();

    openFloatingTree();
    expect(screen.queryByTestId("floating-workspace-tree-drawer")).toBeNull();
  });

  it("opens the terminal drawer and the Computer Use panel", () => {
    const onOpenFile = vi.fn();
    const onOpenTerminal = vi.fn();
    const onOpenSession = vi.fn();
    render(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        onOpenFile={onOpenFile}
        onOpenTerminal={onOpenTerminal}
        onOpenSession={onOpenSession}
      />,
    );

    fireEvent.click(pickAction("终端", "面板"));
    expect(onOpenTerminal).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("tab", { name: "终端" })).toBeNull();

    fireEvent.click(pickAction("计算机使用", "面板"));
    expect(screen.getByTestId("computer-use-panel")).toBeTruthy();
    expect(screen.getByText("暂无活动的 Computer Use 会话")).toBeTruthy();
  });

  it("后台保活: keeps Computer Use mounted while another tab is on screen", () => {
    render(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        initialTabs={[COMPUTER_USE_TAB, fileA]}
        initialActiveTabId={fileA.id}
      />,
    );
    // The tool is parked with `display: none` instead of being unmounted, so a
    // running Computer Use session survives while a file tab is on screen.
    const cached = document.querySelector("[data-cached-tool='computer-use']");
    expect(cached).not.toBeNull();
    expect((cached as HTMLElement).hidden).toBe(true);
    expect(document.querySelector("[data-testid='computer-use-panel']")).not.toBeNull();

    fireEvent.click(screen.getByRole("tab", { name: "计算机会话" }));
    expect((cached as HTMLElement).hidden).toBe(false);
  });

  // 关终端标签是唯一该杀掉 shell 的动作：WS 断线（面板收起 / 重挂载）不能停会话，
  // 否则再打开就是 [进程已退出]。
  it("stops the shell only when a terminal tab is closed", () => {
    const onCloseTerminal = vi.fn();
    render(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        onCloseTerminal={onCloseTerminal}
      />,
    );

    fireEvent.click(pickAction("终端", "面板"));
    expect(onCloseTerminal).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: /关闭 终端/ }));
    expect(onCloseTerminal).toHaveBeenCalledWith("terminal-1");
  });

  it("no longer renders the leftmost tab-strip tree toggle", () => {
    render(<PreviewPanel projects={projects} storageKey={null} />);
    // The sidebar is driven by the 文件》action only; the tab-strip button is gone.
    expect(screen.queryByTestId("preview-tree-toggle")).toBeNull();
    expect(document.querySelector(".lunac-preview-panel__tree-toggle")).toBeNull();
    expect(document.querySelector(".lunac-workspace-tree")).toBeNull();
    openFloatingTree();
    expect(document.querySelector(".lunac-workspace-tree")).not.toBeNull();
  });

  it("offers the file-operation rows inside the 文件 dropdown", () => {
    render(<PreviewPanel projects={projects} storageKey={null} />);
    fireEvent.click(screen.getByRole("button", { name: "文件" }));
    const menu = screen.getByTestId("preview-file-ops-menu");
    expect(menu).toBeTruthy();
    for (const label of [
      "新建文件",
      "保存",
      "刷新",
      "定位当前文件",
      "在资源管理器中打开",
    ]) {
      expect(within(menu).getByRole("menuitem", { name: label })).toBeTruthy();
    }
  });
});

describe("PreviewPanel tabs", () => {
  it("reorders by drag without reviving the workspace placeholder", () => {
    render(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        initialTabs={[WORKSPACE_TAB, fileA, fileB]}
        initialActiveTabId={fileA.id}
      />,
    );
    // Item 11: the placeholder retires as soon as real tabs exist.
    const before = screen.getAllByRole("tab").map((tab) => tab.getAttribute("aria-label"));
    expect(before).toEqual(["a.ts", "b.ts"]);

    const tabA = screen.getByRole("tab", { name: "a.ts" });
    const tabB = screen.getByRole("tab", { name: "b.ts" });
    fireEvent.dragStart(tabB);
    fireEvent.dragOver(tabA);
    fireEvent.drop(tabA);
    expect(screen.getAllByRole("tab").map((tab) => tab.getAttribute("aria-label"))).toEqual([
      "b.ts",
      "a.ts",
    ]);
    expect(screen.getByRole("tab", { name: "a.ts" }).getAttribute("aria-selected")).toBe(
      "true",
    );
  });

  it("closes files and falls back to the workspace tab", () => {
    render(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        initialTabs={[WORKSPACE_TAB, fileA]}
        initialActiveTabId={fileA.id}
      />,
    );
    expect(screen.queryByRole("button", { name: "关闭 工作区" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "关闭 a.ts" }));
    expect(screen.queryByRole("tab", { name: "a.ts" })).toBeNull();
    expect(screen.getByRole("tab", { name: "工作区" }).getAttribute("aria-selected")).toBe(
      "true",
    );
  });

  it("persists open tabs across unmount and reopen", () => {
    const first = render(
      <PreviewPanel projects={projects} storageKey="em12-test" defaultSidebarVisible />,
    );
    fireEvent.click(screen.getByRole("button", { name: /a\.ts/ }));
    expect(screen.getByRole("tab", { name: "a.ts" })).toBeTruthy();
    first.unmount();

    render(<PreviewPanel projects={projects} storageKey="em12-test" />);
    const restored = screen.getByRole("tab", { name: "a.ts" });
    expect(restored.getAttribute("aria-selected")).toBe("true");
  });
});

describe("PreviewPanel workspace tree and empty state", () => {

  it("retires the 工作区 placeholder while real tabs live and reopens it when empty", () => {
    const previewTabs = () =>
      Array.from(document.querySelectorAll(".lunac-preview-tabs [role='tab']")).map((tab) =>
        tab.getAttribute("aria-label"),
      );
    render(<PreviewPanel projects={projects} storageKey={null} />);
    // Nothing open yet: the placeholder is the only tab.
    expect(previewTabs()).toEqual(["工作区"]);

    openFloatingTree();
    fireEvent.click(screen.getByRole("button", { name: /a\.ts/ }));
    // A real file tab appears and 工作区 leaves the strip.
    expect(previewTabs()).toEqual(["a.ts"]);

    fireEvent.click(screen.getByRole("button", { name: "关闭 a.ts" }));
    // Every tab closed: the placeholder comes back.
    expect(previewTabs()).toEqual(["工作区"]);
  });

  it("opens Computer Use in one dedicated tab and reuses it", () => {
    render(<PreviewPanel projects={projects} storageKey={null} />);
    fireEvent.click(pickAction("计算机使用", "面板"));
    const tabs = screen.getAllByRole("tab").map((tab) => tab.getAttribute("aria-label"));
    expect(tabs).toEqual(["计算机会话"]);
    expect(screen.getByTestId("computer-use-panel")).toBeTruthy();

    // Clicking again reuses the same tab instead of duplicating it.
    fireEvent.click(pickAction("计算机使用", "面板"));
    expect(screen.getAllByRole("tab")).toHaveLength(1);
    expect(
      screen.getByRole("tab", { name: "计算机会话" }).getAttribute("aria-selected"),
    ).toBe("true");
  });

  it("navigates the flat session view and opens a file leaf", () => {
    const onOpenFile = vi.fn();
    const onOpenSession = vi.fn();
    render(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        defaultSidebarVisible
        onOpenFile={onOpenFile}
        onOpenSession={onOpenSession}
      />,
    );
    const tree = document.querySelector(".lunac-workspace-tree") as HTMLElement;
    const sessionRow = screen.getByRole("button", { name: /Session A/ });
    expect(screen.queryByText("当前工作区文件")).toBeNull();
    fireEvent.click(sessionRow);
    expect(onOpenSession).toHaveBeenCalledWith("s1");
    fireEvent.click(sessionRow);

    fireEvent.click(screen.getByRole("button", { name: /a\.ts/ }));
    expect(onOpenFile).toHaveBeenCalledWith("D:/work/lunac/a.ts");
    expect(screen.getByRole("tab", { name: "a.ts" })).toBeTruthy();
    expect(tree).not.toBeNull();
  });

  it("offers empty-state quick actions for file and terminal", () => {
    const onOpenPicker = vi.fn();
    const onOpenTerminal = vi.fn();
    render(
      <PreviewPanel
        projects={[]}
        storageKey={null}
        onOpenPicker={onOpenPicker}
        onOpenTerminal={onOpenTerminal}
      />,
    );
    expect(screen.getByText("AI 的产出物和修改文件会自动出现在这里")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "打开文件" }));
    expect(onOpenPicker).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: "打开终端" }));
    expect(onOpenTerminal).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("tab", { name: "终端" })).toBeNull();
    expect(document.querySelector(".lunac-preview-terminal")).not.toBeNull();
  });
});

describe("PreviewPanel universal search", () => {
  const hunks: ChangeReviewFile[] = [
    {
      path: "D:/work/lunac/a.ts",
      lines: [
        { kind: "same", text: "untouched", oldLine: 1, newLine: 1 },
        { kind: "add", text: "const changed = 1;", newLine: 7 },
      ],
    },
  ];

  it("opens from Ctrl+P now that the top-bar field is gone", () => {
    render(<PreviewPanel projects={projects} storageKey={null} />);
    // Batch 3: the baked-in top search field was removed from the preview
    // workspace (Ctrl+P and the chat pull-tab keep the real search reachable).
    expect(screen.queryByRole("button", { name: "全局搜索" })).toBeNull();
    fireEvent.keyDown(window, { key: "p", ctrlKey: true });
    expect(screen.getByRole("dialog", { name: "全局搜索" })).toBeTruthy();
    fireEvent.keyDown(screen.getByRole("combobox"), { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("searches sessions, files, commands and hunks, then jumps to the diff line", () => {
    const onOpenDiff = vi.fn();
    render(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        searchHunks={hunks}
        onOpenDiff={onOpenDiff}
      />,
    );
    fireEvent.keyDown(window, { key: "p", ctrlKey: true });
    const input = screen.getByRole("combobox", { name: "全局搜索输入" });

    fireEvent.change(input, { target: { value: "Session A" } });
    expect(screen.getByText("Session A")).toBeTruthy();

    fireEvent.change(input, { target: { value: "b.ts" } });
    expect(screen.getByText("b.ts")).toBeTruthy();

    fireEvent.change(input, { target: { value: "Terminal" } });
    expect(screen.getByText("Terminal")).toBeTruthy();

    fireEvent.change(input, { target: { value: "changed" } });
    fireEvent.click(screen.getByText("+const changed = 1;"));
    expect(onOpenDiff).toHaveBeenCalledWith("D:/work/lunac/a.ts", 7);
  });

  it("delegates Ctrl+P to an outer shell when asked", () => {
    const onOpenSearch = vi.fn();
    render(
      <PreviewPanel projects={projects} storageKey={null} onOpenSearch={onOpenSearch} />,
    );
    fireEvent.keyDown(window, { key: "p", ctrlKey: true });
    expect(onOpenSearch).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("dialog")).toBeNull();
  });
});

describe("PreviewPanel tree multi-select", () => {
  const selectedPaths = () =>
    Array.from(document.querySelectorAll('.lunac-workspace-tree__file[data-selected="true"]')).map(
      (row) => row.getAttribute("data-path"),
    );

  const renderTree = (onOpenFile = vi.fn()) => {
    render(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        defaultSidebarVisible
        onOpenFile={onOpenFile}
      />,
    );
    // The floating drawer folds away after opening a file unless it is pinned,
    // and a plain click is both "select" and "open" here.
    fireEvent.click(screen.getByTestId("floating-tree-pin"));
    return {
      onOpenFile,
      rowA: screen.getByRole("button", { name: /a\.ts/ }),
      rowB: screen.getByRole("button", { name: /b\.ts/ }),
      content: document.querySelector(".lunac-workspace-tree__content") as HTMLElement,
    };
  };

  it("toggles items with Ctrl+Click without opening them", () => {
    const { onOpenFile, rowA, rowB } = renderTree();
    fireEvent.click(rowA, { ctrlKey: true });
    expect(selectedPaths()).toEqual(["D:/work/lunac/a.ts"]);
    fireEvent.click(rowB, { ctrlKey: true });
    expect(selectedPaths()).toEqual(["D:/work/lunac/a.ts", "D:/work/lunac/b.ts"]);
    // Ctrl+Click only selects: the file must not open.
    expect(onOpenFile).not.toHaveBeenCalled();

    fireEvent.click(rowA, { ctrlKey: true });
    expect(selectedPaths()).toEqual(["D:/work/lunac/b.ts"]);
  });

  it("selects the inclusive range with Shift+Click from the anchor", () => {
    const { rowA, rowB } = renderTree();
    fireEvent.click(rowA);
    expect(selectedPaths()).toEqual(["D:/work/lunac/a.ts"]);
    fireEvent.click(rowB, { shiftKey: true });
    expect(selectedPaths()).toEqual(["D:/work/lunac/a.ts", "D:/work/lunac/b.ts"]);
  });

  it("selects every visible row with Ctrl+A", () => {
    const { content } = renderTree();
    fireEvent.keyDown(content, { key: "a", ctrlKey: true });
    expect(selectedPaths()).toEqual(["D:/work/lunac/a.ts", "D:/work/lunac/b.ts"]);
  });

  it("opens the file tree context menu with the full file-operation set", () => {
    const { rowA } = renderTree();
    fireEvent.contextMenu(rowA, { clientX: 40, clientY: 60 });
    const menu = screen.getByTestId("workspace-context-menu");
    for (const label of [
      "打开",
      "新建文件",
      "在资源管理器中打开",
      "复制路径",
      "复制",
      "删除",
    ]) {
      expect(within(menu).getByRole("menuitem", { name: label })).toBeTruthy();
    }
    expect(rowA.getAttribute("data-selected")).toBe("true");
  });

  it("routes the workspace header buttons to the workspace picker", () => {
    const onOpenPicker = vi.fn();
    render(<PreviewPanel projects={projects} storageKey={null} onOpenPicker={onOpenPicker} />);
    openFloatingTree();
    // The drawer's own header carries the workspace + add-file actions now.
    fireEvent.click(screen.getByTestId("floating-tree-change-workspace"));
    fireEvent.click(screen.getByTestId("floating-tree-add-file"));
    expect(onOpenPicker).toHaveBeenCalledTimes(2);
  });
});

describe("PreviewPanel tab context menu", () => {
  const openMenuOn = (title: string) => {
    const tab = screen.getByRole("tab", { name: title });
    fireEvent.contextMenu(tab, { clientX: 10, clientY: 10 });
    return screen.getByTestId("tab-context-menu");
  };

  const openTabs = () =>
    screen.getAllByRole("tab").map((tab) => tab.getAttribute("aria-label"));

  it("offers the six tab gestures", () => {
    render(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        initialTabs={[WORKSPACE_TAB, fileA, fileB]}
        initialActiveTabId={fileB.id}
      />,
    );
    const menu = openMenuOn("a.ts");
    for (const label of [
      "关闭当前标签",
      "关闭其他标签",
      "关闭右侧标签",
      "关闭全部标签",
      "复制路径",
      "在资源管理器中打开",
    ]) {
      expect(within(menu).getByRole("menuitem", { name: label })).toBeTruthy();
    }
  });

  it("closes other tabs and closes tabs to the right", () => {
    const first = render(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        initialTabs={[WORKSPACE_TAB, fileA, fileB]}
        initialActiveTabId={fileA.id}
      />,
    );
    fireEvent.click(within(openMenuOn("a.ts")).getByRole("menuitem", { name: "关闭右侧标签" }));
    expect(openTabs()).toEqual(["a.ts"]);
    first.unmount();

    render(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        initialTabs={[WORKSPACE_TAB, fileA, fileB]}
        initialActiveTabId={fileB.id}
      />,
    );
    fireEvent.click(within(openMenuOn("a.ts")).getByRole("menuitem", { name: "关闭其他标签" }));
    expect(openTabs()).toEqual(["a.ts"]);
  });

  it("closes every tab and brings the 工作区 placeholder back", () => {
    render(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        initialTabs={[WORKSPACE_TAB, fileA, fileB]}
        initialActiveTabId={fileA.id}
      />,
    );
    fireEvent.click(within(openMenuOn("a.ts")).getByRole("menuitem", { name: "关闭全部标签" }));
    expect(openTabs()).toEqual(["工作区"]);
  });
});

describe("PreviewPanel image preview", () => {
  // Real Windows path; a JSX string literal would double the backslashes.
  const sharexBmp = "D:\\ShareX\\shot.bmp";
  const pngPath = "D:\\work\\lunac\\assets\\logo.png";
  const pngTab: PreviewTab = {
    id: "file:d:/work/lunac/assets/logo.png",
    title: "logo.png",
    kind: "file",
    target: pngPath,
  };

  function mockReadFilePreview(result: { kind: "text" | "image" | "binary"; content: string; size: number }) {
    const readFilePreview = vi.fn().mockResolvedValue(result);
    (window as unknown as { lunac: unknown }).lunac = { readFilePreview };
    return readFilePreview;
  }

  afterEach(() => {
    delete (window as unknown as { lunac?: unknown }).lunac;
  });

  it("routes .bmp, .png and friends to ImagePreview and leaves text on Monaco", () => {
    for (const path of [
      "D:\\ShareX\\shot.bmp",
      "D:\\ShareX\\shot.dib",
      "D:/shots/a.PNG",
      "D:/shots/a.jpg",
      "D:/shots/a.jpeg",
      "D:/shots/a.gif",
      "D:/shots/a.webp",
      "D:/shots/a.avif",
      "D:/shots/a.svg",
      "D:/shots/a.ico",
    ]) {
      expect(isPreviewImagePath(path)).toBe(true);
    }
    for (const path of ["D:/work/lunac/a.ts", "D:/notes/readme.md", "", "D:/noext", "D:/a.png.txt"]) {
      expect(isPreviewImagePath(path)).toBe(false);
    }
  });

  it("renders a ShareX .bmp attachment through readFilePreview instead of Monaco", async () => {
    const src = "data:image/bmp;base64,Qk1GRg==";
    const readFilePreview = mockReadFilePreview({ kind: "image", content: src, size: 42 });
    render(
      <PreviewPanel
        projects={projects}
        projectRoot="D:/work/lunac"
        storageKey={null}
        externalPath={sharexBmp}
        externalRequestId={1}
      />,
    );

    const viewer = await screen.findByTestId("image-preview");
    expect(viewer.getAttribute("data-path")).toBe(sharexBmp);
    expect(readFilePreview).toHaveBeenCalledWith(sharexBmp);
    const image = screen.getByTestId("image-preview-image");
    expect(image.getAttribute("src")).toBe(src);
    // Monaco is never mounted for an image: no editor host, only the viewer.
    expect(document.querySelector(".lunac-monaco-file")).toBeNull();
    expect(
      viewer.querySelector(".lunac-image-preview__name")?.textContent,
    ).toBe("shot.bmp");
  });

  it("renders a workspace .png tab in ImagePreview and steps the zoom controls", async () => {
    const src = "data:image/png;base64,iVBORw0KGgo=";
    const readFilePreview = mockReadFilePreview({ kind: "image", content: src, size: 12 });
    render(
      <PreviewPanel
        projects={projects}
        projectRoot="D:/work/lunac"
        storageKey={null}
        initialTabs={[pngTab]}
        initialActiveTabId={pngTab.id}
      />,
    );

    await screen.findByTestId("image-preview");
    expect(readFilePreview).toHaveBeenCalledWith(pngPath);
    const zoom = screen.getByTestId("image-preview-zoom");
    expect(zoom.textContent).toBe("100%");

    fireEvent.click(screen.getByRole("button", { name: "放大" }));
    expect(zoom.textContent).toBe("125%");
    fireEvent.click(screen.getByRole("button", { name: "缩小" }));
    expect(zoom.textContent).toBe("100%");
    fireEvent.click(screen.getByRole("button", { name: "缩小" }));
    expect(zoom.textContent).toBe("80%");

    // 适应 switches to the fit mode; 实际大小 returns to one pixel per pixel.
    fireEvent.click(screen.getByRole("button", { name: "适应窗口" }));
    expect(screen.getByRole("button", { name: "适应窗口" }).getAttribute("aria-pressed")).toBe(
      "true",
    );
    fireEvent.click(screen.getByRole("button", { name: "实际大小" }));
    expect(zoom.textContent).toBe("100%");
  });

  it("reveals the image file directory through the daemon bridge", async () => {
    const postJson = vi.fn().mockResolvedValue({});
    const readFilePreview = vi.fn().mockResolvedValue({
      kind: "image",
      content: "data:image/bmp;base64,Qk1GRg==",
      size: 42,
    });
    (window as unknown as { lunac: unknown }).lunac = { postJson, readFilePreview };
    render(<ImagePreview path={sharexBmp} />);

    await screen.findByTestId("image-preview-image");
    fireEvent.click(screen.getByRole("button", { name: "打开文件目录" }));
    expect(postJson).toHaveBeenCalledWith("/api/core/fs/reveal", { path: sharexBmp });
  });

  it("shows a readable error instead of Monaco when the image cannot be decoded", async () => {
    mockReadFilePreview({ kind: "binary", content: "", size: 9 });
    render(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        initialTabs={[pngTab]}
        initialActiveTabId={pngTab.id}
      />,
    );

    const error = await screen.findByTestId("image-preview-error");
    expect(error.textContent).toContain("此文件不是可解码的图片");
    expect(screen.queryByTestId("image-preview-image")).toBeNull();
    expect(document.querySelector(".lunac-monaco-file")).toBeNull();
  });
});

describe("WorkspaceTree", () => {
  const loadDirectory = vi.fn(async () => [
    { name: "src", path: "D:/work/lunac/src", isDir: true },
    { name: "a.ts", path: "D:/work/lunac/a.ts", isDir: false },
  ]);

  afterEach(() => {
    loadDirectory.mockClear();
  });

  it("offers exactly two tabs and lists changed files inside 会话", () => {
    render(
      <WorkspaceTree projects={projects} projectRoot="D:/work/lunac" loadDirectory={loadDirectory} />,
    );
    const tabs = screen.getAllByRole("tab").map((tab) => tab.textContent?.trim());
    expect(tabs).toEqual(["会话", "全部文件"]);
    expect(screen.queryByRole("tab", { name: "AI 改动" })).toBeNull();

    // 会话 is the default view and carries the change counter for the session.
    expect(screen.getByRole("tab", { name: "会话" }).getAttribute("aria-selected")).toBe("true");
    expect(screen.getByText("Session A")).toBeTruthy();
  });

  it("expands a folder from a full-row click and indents its children", async () => {
    const { container } = render(
      <WorkspaceTree projects={projects} projectRoot="D:/work/lunac" loadDirectory={loadDirectory} />,
    );
    fireEvent.click(screen.getByRole("tab", { name: "全部文件" }));
    // `全部文件` auto-expands the workspace root and loads its first level.
    await act(async () => {
      await Promise.resolve();
    });
    const content = container.querySelector(".lunac-workspace-tree__content");
    // F2：不再渲染「工作区名 + 变更计数」的冗余根目录外壳行，工作区顶层
    // 条目直接列在列表里。
    expect(content?.textContent).not.toContain("lunac");
    expect(container.querySelector(".lunac-workspace-tree__project-root")).toBeNull();

    const folder = container.querySelector('[data-path="D:/work/lunac/src"]');
    expect(folder).not.toBeNull();
    expect(folder?.getAttribute("data-depth")).toBe("1");
    expect(folder?.getAttribute("data-level")).toBe("folder");
    expect(folder?.classList.contains("lunac-workspace-tree__row")).toBe(true);
    expect(folder?.closest(".lunac-workspace-tree__children")).not.toBeNull();
  });

  it("renders 会话 files as icon + name + green additions / red deletions", async () => {
    const { container } = render(
      <WorkspaceTree projects={projects} projectRoot="D:/work/lunac" loadDirectory={loadDirectory} />,
    );
    const row = await waitFor(() => {
      const found = container.querySelector('[data-path="D:/work/lunac/a.ts"]');
      expect(found).not.toBeNull();
      return found as HTMLElement;
    });
    // 16x16 SVG file icon first, then the file name.
    const icon = row.querySelector("svg.lunac-workspace-tree__icon");
    expect(icon?.getAttribute("width")).toBe("16");
    expect(icon?.getAttribute("height")).toBe("16");
    expect(row.querySelector(".lunac-workspace-tree__file-name")?.textContent).toBe("a.ts");

    const add = row.querySelector(".lunac-workspace-tree__diff-add");
    const del = row.querySelector(".lunac-workspace-tree__diff-del");
    expect(add?.textContent).toBe("+2");
    expect(del?.textContent).toBe("-1");

    // A file with zero deletions still prints both badges.
    const added = container.querySelector('[data-path="D:/work/lunac/b.ts"]');
    expect(added?.querySelector(".lunac-workspace-tree__diff-add")?.textContent).toBe("+4");
    expect(added?.querySelector(".lunac-workspace-tree__diff-del")?.textContent).toBe("-0");
  });

  it("loads the workspace root's subdirectories in 全部文件 via loadDirectory", async () => {
    const nested = [
      { name: "renderer", path: "D:/work/lunac/src/renderer", isDir: true },
      { name: "main.ts", path: "D:/work/lunac/src/main.ts", isDir: false },
    ];
    const loader = vi.fn(async (path: string) =>
      path === "D:/work/lunac" ? [
        { name: "src", path: "D:/work/lunac/src", isDir: true },
        { name: "a.ts", path: "D:/work/lunac/a.ts", isDir: false },
      ] : nested,
    );
    const { container } = render(
      // No projects: the root still has to load from `projectRoot` alone.
      <WorkspaceTree projects={[]} projectRoot="D:/work/lunac" loadDirectory={loader} />,
    );

    fireEvent.click(screen.getByRole("tab", { name: "全部文件" }));
    await waitFor(() => {
      expect(loader).toHaveBeenCalledWith("D:/work/lunac");
      expect(container.querySelector('[data-path="D:/work/lunac/src"]')).not.toBeNull();
    });
    // Immediate children sit at depth 1 directly under the tree, not nested in a
    // collapsed root node.
    const folder = container.querySelector('[data-path="D:/work/lunac/src"]') as HTMLElement;
    expect(folder.getAttribute("data-depth")).toBe("1");
    expect(container.querySelector('[data-path="D:/work/lunac/a.ts"]')).not.toBeNull();

    fireEvent.click(folder);
    await waitFor(() => {
      expect(loader).toHaveBeenCalledWith("D:/work/lunac/src");
      expect(container.querySelector('[data-path="D:/work/lunac/src/main.ts"]')).not.toBeNull();
    });
    expect(
      (container.querySelector('[data-path="D:/work/lunac/src/renderer"]') as HTMLElement)
        .getAttribute("data-depth"),
    ).toBe("2");
  });

  it("wires 更换工作区 and 添加文件 to their handlers", () => {
    const onSwitchWorkspace = vi.fn();
    const onOpenPicker = vi.fn();
    render(
      <WorkspaceTree
        projects={projects}
        projectRoot="D:/work/lunac"
        onChangeWorkspace={onSwitchWorkspace}
        onAddFile={onOpenPicker}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: /更换工作区/ }));
    fireEvent.click(screen.getByRole("button", { name: /添加文件/ }));
    expect(onSwitchWorkspace).toHaveBeenCalledTimes(1);
    expect(onOpenPicker).toHaveBeenCalledTimes(1);
  });
});

describe("PreviewPanel context tab", () => {
  const contextData = {
    sessionId: "session-ctx-1",
    messageCount: 12,
    provider: "DeepSeek",
    model: "DeepSeek V4.1 Flash",
    contextLimit: 200_000,
    totalTokens: 120_000,
    usagePercent: 60,
    inputTokens: 90_000,
    outputTokens: 20_000,
    reasoningTokens: 5_000,
    cacheReadTokens: 5_000,
    userMessages: 7,
    assistantMessages: 5,
    createdAt: "2026-12-13T08:00:00Z",
    lastActiveAt: "2026-12-13T09:30:00Z",
    systemPrefixTokens: 12_000,
    toolSchemaTokens: 8_000,
    historyTokens: 70_000,
    toolOutputTokens: 30_000,
    turns: [
      {
        id: "t1",
        role: "user" as const,
        summary: "实现双段进度槽",
        tokens: 1_200,
        durationMs: 3_200,
      },
    ],
    messages: [{ role: "user", content: "hello" }],
  };

  it("renders the 1:1 metric grid and context composition in the 上下文 tab", () => {
    render(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        initialTabs={[WORKSPACE_TAB, CONTEXT_TAB]}
        initialActiveTabId={CONTEXT_TAB.id}
        context={contextData}
      />,
    );
    expect(screen.getByTestId("context-tab")).toBeTruthy();
    const grid = screen.getByTestId("context-metric-grid");
    for (const label of [
      "会话 ID",
      "消息数",
      "提供商",
      "模型",
      "上下文限制",
      "词元总数",
      "使用率",
      "输入",
      "输出",
      "推理",
      "缓存读取",
      "用户消息",
      "助手消息",
      "创建时间",
      "最后活动",
    ]) {
      expect(within(grid).getByText(label)).toBeTruthy();
    }
    expect(within(grid).getByText("session-ctx-1")).toBeTruthy();
    expect(within(grid).getByText("DeepSeek V4.1 Flash")).toBeTruthy();
    expect(within(grid).getByText("60%")).toBeTruthy();

    const composition = screen.getByTestId("context-composition");
    expect(composition.querySelectorAll(".lunac-context-tab__stack-seg")).toHaveLength(4);
    for (const label of ["系统前缀", "工具架构", "对话历史", "工具输出"]) {
      expect(within(composition).getByText(label)).toBeTruthy();
    }
  });

  it("opens the same 上下文 tab from the preview action bar", () => {
    render(<PreviewPanel projects={projects} storageKey={null} context={contextData} />);
    fireEvent.click(pickAction("上下文", "面板"));
    expect(screen.getByRole("tab", { name: "上下文" }).getAttribute("aria-selected")).toBe(
      "true",
    );
    expect(screen.getByTestId("context-tab")).toBeTruthy();
  });

  it("toggles Raw JSON and wires the one-click action bar", () => {
    const onCompact = vi.fn();
    const onTrimToolOutputs = vi.fn();
    const onExport = vi.fn();
    render(
      <ContextTab
        data={contextData}
        onCompact={onCompact}
        onTrimToolOutputs={onTrimToolOutputs}
        onExport={onExport}
      />,
    );
    expect(screen.getByTestId("context-turns")).toBeTruthy();
    expect(screen.getByTestId("context-turn")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Raw JSON" }));
    const raw = screen.getByTestId("context-raw-json");
    expect(raw).toBeTruthy();
    expect(raw.textContent).toContain("原始消息 JSON");
    expect(raw.textContent).toContain('"content": "hello"');

    fireEvent.click(screen.getByRole("button", { name: "结构化" }));
    expect(screen.getByTestId("context-turns")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "触发上下文压缩" }));
    fireEvent.click(screen.getByRole("button", { name: "裁剪大工具输出" }));
    fireEvent.click(screen.getByRole("button", { name: "导出会话" }));
    expect(onCompact).toHaveBeenCalledTimes(1);
    expect(onTrimToolOutputs).toHaveBeenCalledTimes(1);
    expect(onExport).toHaveBeenCalledTimes(1);
  });
});

describe("PreviewPanel text file preview", () => {
  const tsPath = "D:\\work\\lunac\\src\\main.ts";

  afterEach(() => {
    delete (window as unknown as { lunac?: unknown }).lunac;
  });

  it("shows the file body instead of a bare path placeholder", async () => {
    const readFileText = vi.fn().mockResolvedValue({
      kind: "text",
      content: "export const port = 18789;",
      size: 27,
      truncated: false,
    });
    (window as unknown as { lunac: unknown }).lunac = { readFileText };
    render(
      <PreviewPanel
        projects={projects}
        projectRoot="D:/work/lunac"
        storageKey={null}
        externalPath={tsPath}
        externalRequestId={1}
      />,
    );

    const view = await screen.findByTestId("text-file-preview");
    expect(view.getAttribute("data-path")).toBe(tsPath);
    expect(readFileText).toHaveBeenCalledWith(tsPath);
    const body = (await screen.findByTestId("monaco-fallback")) as HTMLTextAreaElement;
    expect(body.value).toBe("export const port = 18789;");
    expect(document.querySelector(".lunac-preview-panel__file-placeholder")).toBeNull();
  });
});

describe("Wave 5.3 P-UI-NAV-1 typed navigation", () => {
  const workspace = "D:/work/lunac";

  it("expands every ancestor directory and highlights a typed directory target", async () => {
    const loader = vi.fn(async (path: string) => {
      if (path === workspace) {
        return [
          { name: "src", path: `${workspace}/src`, isDir: true },
          { name: "README.md", path: `${workspace}/README.md`, isDir: false },
        ];
      }
      if (path === `${workspace}/src`) {
        return [{ name: "renderer", path: `${workspace}/src/renderer`, isDir: true }];
      }
      return [{ name: "main.ts", path: `${path}/main.ts`, isDir: false }];
    });
    const { container } = render(
      <PreviewPanel
        projects={[]}
        projectRoot={workspace}
        storageKey={null}
        loadDirectory={loader}
        navigationTarget={{
          type: "directory",
          target: `${workspace}/src/renderer`,
          nonce: 1,
        }}
      />,
    );

    const sidebar = await screen.findByTestId("floating-workspace-tree-drawer");
    expect(sidebar).toBeTruthy();
    await waitFor(() => {
      expect(loader).toHaveBeenCalledWith(workspace);
      expect(loader).toHaveBeenCalledWith(`${workspace}/src`);
      expect(
        container.querySelector(`[data-path="${workspace}/src"]`),
      ).not.toBeNull();
    });
    // `src` holds a single subdirectory, so the row folds into
    // `src / renderer`; the highlighted target still lights that one row.
    const highlighted = container.querySelector(`[data-path="${workspace}/src"]`);
    expect(highlighted?.getAttribute("aria-expanded")).toBe("true");
    expect(highlighted?.getAttribute("data-compacted")).toBe("true");
    expect(highlighted?.querySelector(".lunac-workspace-tree__name")?.textContent).toBe(
      "src / renderer",
    );
    expect(highlighted?.getAttribute("data-highlighted")).toBe("true");
    // The embedded tree has no 会话 / 全部文件 tabs: the host pill names the
    // view, and navigation landed it on 项目（全部文件）.
    expect(screen.queryByRole("tab", { name: "全部文件" })).toBeNull();
    expect(screen.getByTestId("floating-tree-pill").textContent).toContain("项目");
  });

  it("prompts before opening an out-of-workspace path, then mounts and clears 额外", async () => {
    const outside = "D:/Pictures/IMG_0044.JPG";
    const loader = vi.fn().mockResolvedValue([]);
    const { container } = render(
      <PreviewPanel
        projects={projects}
        projectRoot={workspace}
        storageKey={null}
        loadDirectory={loader}
        navigationTarget={{ type: "file", target: outside, nonce: 1 }}
      />,
    );

    const modal = await screen.findByTestId("external-path-modal");
    expect(modal).toBeTruthy();
    // Nothing is mounted yet: the floating drawer is still closed, so neither
    // the pill nor the 额外 list exists.
    expect(screen.queryByTestId("floating-tree-pill")).toBeNull();
    expect(screen.queryByTestId("workspace-external-list")).toBeNull();
    // Nothing was opened yet: the user has to choose.
    expect(
      container.querySelector('[data-tab-id="file:d:/pictures/img_0044.jpg"]'),
    ).toBeNull();

    fireEvent.click(within(modal).getByRole("button", { name: /挂载到「额外」分类/ }));

    const pill = await screen.findByTestId("floating-tree-pill");
    await waitFor(() => {
      expect(screen.getByTestId("floating-tree-pill").textContent).toContain("额外");
    });
    expect(pill).toBeTruthy();
    const list = await screen.findByTestId("workspace-external-list");
    expect(list.textContent).toContain("IMG_0044.JPG");
    expect(container.querySelector(`[data-path="${outside}"]`)).not.toBeNull();

    // Removing the last mounted item must drop the 额外 category entirely.
    fireEvent.click(
      screen.getByRole("button", { name: /移除外部挂载 IMG_0044\.JPG/ }),
    );
    await waitFor(() => {
      expect(screen.queryByTestId("workspace-external-list")).toBeNull();
    });
    expect(screen.getByTestId("floating-tree-pill").textContent).not.toContain("额外");
  });

  it("joins a workspace-relative target before the containment check", async () => {
    expect(qualifiesAsWorkspaceRelative("app-electron/dist/main/petWindow.js", workspace)).toBe(
      true,
    );
    expect(qualifiesAsWorkspaceRelative("../secret/a.ts", workspace)).toBe(false);
    expect(qualifiesAsWorkspaceRelative("D:/Pictures/a.png", workspace)).toBe(false);
    expect(qualifiesAsWorkspaceRelative("/abs/a.ts", workspace)).toBe(false);

    const onOpenFile = vi.fn();
    const { container } = render(
      <PreviewPanel
        projects={projects}
        projectRoot={workspace}
        storageKey={null}
        onOpenFile={onOpenFile}
        navigationTarget={{
          type: "file",
          target: "app-electron/dist/main/petWindow.js",
          nonce: 1,
        }}
      />,
    );
    // Batch 1: a relative target no longer triggers the 工作区外 prompt.
    await waitFor(() => {
      expect(screen.queryByTestId("external-path-modal")).toBeNull();
    });
    await waitFor(() => {
      expect(
        container.querySelector(
          '[data-tab-id="file:d:/work/lunac/app-electron/dist/main/petwindow.js"]',
        ),
      ).not.toBeNull();
    });
  });

  it("opens a file directly from the out-of-workspace dialog", async () => {
    const outside = "D:/Pictures/IMG_0044.JPG";
    render(
      <PreviewPanel
        projects={projects}
        projectRoot={workspace}
        storageKey={null}
        navigationTarget={{ type: "file", target: outside, nonce: 1 }}
      />,
    );
    const modal = await screen.findByTestId("external-path-modal");
    fireEvent.click(within(modal).getByRole("button", { name: "直接打开" }));
    const tab = await waitFor(() => {
      const found = document.querySelector('[data-tab-id="file:d:/pictures/img_0044.jpg"]');
      if (!found) {
        throw new Error("tab not mounted yet");
      }
      return found;
    });
    expect(tab.getAttribute("data-active")).toBe("true");
  });
});
