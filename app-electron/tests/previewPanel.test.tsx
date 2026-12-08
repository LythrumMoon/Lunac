// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { PreviewPanel, WORKSPACE_TAB } from "../src/renderer/windows/preview/PreviewPanel";
import type { PreviewTab } from "../src/renderer/windows/preview/TabBar";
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
  it("renders the toolbar actions and toggles the file tree from 文件树", () => {
    const onOpenPicker = vi.fn();
    render(
      <PreviewPanel projects={projects} storageKey={null} onOpenPicker={onOpenPicker} />,
    );
    for (const label of ["文件树", "终端", "计算机使用"]) {
      expect(screen.getByRole("button", { name: label })).toBeTruthy();
    }
    expect(screen.queryByRole("button", { name: "侧栏" })).toBeNull();
    // No duplicate dropdown: 文件》 is the same control as the tab-strip toggle.
    const fileButton = screen.getByRole("button", { name: "文件树" });
    expect(fileButton.getAttribute("data-active")).toBe("false");
    fireEvent.click(fileButton);
    expect(fileButton.getAttribute("data-active")).toBe("true");
    expect(screen.getByTestId("preview-tree-sidebar")).toBeTruthy();
    expect(screen.queryByRole("menu")).toBeNull();
    expect(onOpenPicker).not.toHaveBeenCalled();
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

    fireEvent.click(screen.getByRole("button", { name: "终端" }));
    expect(onOpenTerminal).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("tab", { name: "终端" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "计算机使用" }));
    expect(screen.getByTestId("computer-use-panel")).toBeTruthy();
    expect(screen.getByText("暂无活动的 Computer Use 会话")).toBeTruthy();
  });

  it("no longer renders the leftmost tab-strip tree toggle", () => {
    render(<PreviewPanel projects={projects} storageKey={null} />);
    // The sidebar is driven by the 文件》action only; the tab-strip button is gone.
    expect(screen.queryByTestId("preview-tree-toggle")).toBeNull();
    expect(document.querySelector(".lunac-preview-panel__tree-toggle")).toBeNull();
    expect(document.querySelector(".lunac-workspace-tree")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "文件树" }));
    expect(document.querySelector(".lunac-workspace-tree")).not.toBeNull();
  });

  it("offers a file-operation menu in the top-left action row", () => {
    render(<PreviewPanel projects={projects} storageKey={null} />);
    fireEvent.click(screen.getByRole("button", { name: "文件操作" }));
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

    fireEvent.click(
      screen.getByRole("button", { name: "文件树" }),
    );
    fireEvent.click(screen.getByRole("button", { name: /a\.ts/ }));
    // A real file tab appears and 工作区 leaves the strip.
    expect(previewTabs()).toEqual(["a.ts"]);

    fireEvent.click(screen.getByRole("button", { name: "关闭 a.ts" }));
    // Every tab closed: the placeholder comes back.
    expect(previewTabs()).toEqual(["工作区"]);
  });

  it("opens Computer Use in one dedicated tab and reuses it", () => {
    render(<PreviewPanel projects={projects} storageKey={null} />);
    fireEvent.click(screen.getByRole("button", { name: "计算机使用" }));
    const tabs = screen.getAllByRole("tab").map((tab) => tab.getAttribute("aria-label"));
    expect(tabs).toEqual(["计算机会话"]);
    expect(screen.getByTestId("computer-use-panel")).toBeTruthy();

    // Clicking again reuses the same tab instead of duplicating it.
    fireEvent.click(screen.getByRole("button", { name: "计算机使用" }));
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

  it("opens from the top bar and from Ctrl+P", () => {
    render(<PreviewPanel projects={projects} storageKey={null} />);
    fireEvent.click(screen.getByRole("button", { name: "全局搜索" }));
    expect(screen.getByRole("dialog", { name: "全局搜索" })).toBeTruthy();
    fireEvent.keyDown(screen.getByRole("combobox"), { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();

    fireEvent.keyDown(window, { key: "p", ctrlKey: true });
    expect(screen.getByRole("dialog", { name: "全局搜索" })).toBeTruthy();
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
    fireEvent.click(screen.getByRole("button", { name: "全局搜索" }));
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

  it("delegates the trigger to an outer shell when asked", () => {
    const onOpenSearch = vi.fn();
    render(
      <PreviewPanel projects={projects} storageKey={null} onOpenSearch={onOpenSearch} />,
    );
    fireEvent.click(screen.getByRole("button", { name: "全局搜索" }));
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
    fireEvent.click(screen.getByRole("button", { name: "文件树" }));
    fireEvent.click(screen.getByTestId("workspace-change-root"));
    fireEvent.click(screen.getByTestId("workspace-add-file"));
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
    expect(content?.textContent).toContain("lunac");

    const folder = container.querySelector('[data-path="D:/work/lunac/src"]');
    expect(folder).not.toBeNull();
    expect(folder?.getAttribute("data-depth")).toBe("1");
    expect(folder?.getAttribute("data-level")).toBe("folder");
    expect(folder?.classList.contains("lunac-workspace-tree__row")).toBe(true);
    expect(folder?.closest(".lunac-workspace-tree__children")).not.toBeNull();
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
