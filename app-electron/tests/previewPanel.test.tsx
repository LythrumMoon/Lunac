// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { PreviewPanel, WORKSPACE_TAB } from "../src/renderer/windows/preview/PreviewPanel";
import type { PreviewTab } from "../src/renderer/windows/preview/TabBar";
import type { WorkspaceProject } from "../src/renderer/windows/preview/WorkspaceTree";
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

describe("PreviewPanel top actions", () => {
  it("renders four hover actions with left/bottom locked dropdowns", () => {
    const onOpenPicker = vi.fn();
    render(
      <PreviewPanel projects={projects} storageKey={null} onOpenPicker={onOpenPicker} />,
    );
    for (const label of ["文件", "终端", "会话", "侧栏"]) {
      expect(screen.getByRole("button", { name: label })).toBeTruthy();
    }
    const fileButton = screen.getByRole("button", { name: "文件" });
    fireEvent.click(fileButton);
    expect(fileButton.getAttribute("data-locked")).toBe("true");
    const menu = screen.getByRole("menu");
    expect(menu.getAttribute("data-align")).toBe("left-bottom");
    fireEvent.click(screen.getByRole("menuitem", { name: "打开文件…" }));
    expect(onOpenPicker).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("opens recent files, terminals and sessions from their menus", () => {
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
    fireEvent.click(screen.getByRole("button", { name: "文件" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "a.ts" }));
    expect(onOpenFile).toHaveBeenCalledWith("D:/work/lunac/a.ts");
    expect(screen.getByRole("tab", { name: "a.ts" }).getAttribute("aria-selected")).toBe(
      "true",
    );

    fireEvent.click(screen.getByRole("button", { name: "终端" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "打开终端" }));
    expect(onOpenTerminal).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("tab", { name: "终端" })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "会话" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Session A" }));
    expect(onOpenSession).toHaveBeenCalledWith("s1");
  });

  it("toggles the workspace tree from the sidebar menu", () => {
    render(<PreviewPanel projects={projects} storageKey={null} />);
    expect(document.querySelector(".lunac-workspace-tree")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "侧栏" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "切换工作区树" }));
    expect(document.querySelector(".lunac-workspace-tree")).not.toBeNull();
  });
});

describe("PreviewPanel tabs", () => {
  it("reorders by drag and keeps the workspace tab pinned", () => {
    render(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        initialTabs={[WORKSPACE_TAB, fileA, fileB]}
        initialActiveTabId={fileA.id}
      />,
    );
    const before = screen.getAllByRole("tab").map((tab) => tab.getAttribute("aria-label"));
    expect(before).toEqual(["工作区", "a.ts", "b.ts"]);

    const tabA = screen.getByRole("tab", { name: "a.ts" });
    const tabB = screen.getByRole("tab", { name: "b.ts" });
    fireEvent.dragStart(tabB);
    fireEvent.dragOver(tabA);
    fireEvent.drop(tabA);
    expect(screen.getAllByRole("tab").map((tab) => tab.getAttribute("aria-label"))).toEqual([
      "工作区",
      "b.ts",
      "a.ts",
    ]);
    expect(screen.getByRole("tab", { name: "a.ts" }).getAttribute("aria-selected")).toBe(
      "true",
    );

    // Dropping onto the workspace tab must not displace it.
    fireEvent.dragStart(screen.getByRole("tab", { name: "a.ts" }));
    fireEvent.drop(screen.getByRole("tab", { name: "工作区" }));
    expect(screen.getAllByRole("tab")[0].getAttribute("aria-label")).toBe("工作区");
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
  it("navigates the 3-level tree and opens a file leaf", () => {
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
    const projectRow = screen.getByRole("button", { name: /lunac/ });
    expect(projectRow.textContent).toContain("-");
    fireEvent.click(projectRow);
    expect(projectRow.textContent).toContain("+");
    expect(screen.queryByRole("button", { name: /Session A/ })).toBeNull();

    fireEvent.click(projectRow);
    fireEvent.click(screen.getByRole("button", { name: /Session A/ }));
    expect(onOpenSession).toHaveBeenCalledWith("s1");
    fireEvent.click(screen.getByRole("button", { name: /Session A/ }));

    fireEvent.click(screen.getByRole("button", { name: /a\.ts/ }));
    expect(onOpenFile).toHaveBeenCalledWith("D:/work/lunac/a.ts");
    expect(screen.getByRole("tab", { name: "a.ts" })).toBeTruthy();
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
    expect(screen.getByRole("tab", { name: "终端" })).toBeTruthy();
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
