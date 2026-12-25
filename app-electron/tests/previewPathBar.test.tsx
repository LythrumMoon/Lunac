// @vitest-environment jsdom
/**
 * Batch 3: the preview path bar.
 *
 *  · the dead search field at the top of the preview workspace is gone;
 *  · the path field opens a typed path on Enter and searches workspace files;
 *  · the dropdown lists files only, in `name / path / size` form, capped at
 *    eight visible rows with internal scrolling;
 *  · creating a file never calls `window.prompt` (it throws in Electron).
 */
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { PreviewPanel, WORKSPACE_TAB } from "../src/renderer/windows/preview/PreviewPanel";
import { TextFilePreview } from "../src/renderer/windows/preview/TextFilePreview";
import {
  WORKSPACE_PATH_VISIBLE_ROWS,
  WorkspacePathBar,
  collectWorkspaceFiles,
  rankWorkspaceFiles,
  type WorkspaceDirectoryEntryLike,
  type WorkspaceFileEntry,
} from "../src/renderer/windows/preview/WorkspacePathBar";
import type { PreviewTab } from "../src/renderer/windows/preview/TabBar";
import type { WorkspaceProject } from "../src/renderer/windows/preview/WorkspaceTree";

afterEach(cleanup);

const projects: WorkspaceProject[] = [
  {
    id: "p1",
    name: "lunac",
    workspace: "D:/work/lunac",
    sessions: [{ id: "s1", title: "Session A", files: [] }],
  },
];

const fileTab: PreviewTab = {
  id: "file:d:/work/lunac/a.ts",
  title: "a.ts",
  kind: "file",
  target: "D:/work/lunac/a.ts",
};

function makeEntries(): WorkspaceDirectoryEntryLike[] {
  return [
    { name: "src", path: "D:/work/lunac/src", isDir: true },
    { name: ".git", path: "D:/work/lunac/.git", isDir: true },
    { name: "node_modules", path: "D:/work/lunac/node_modules", isDir: true },
    { name: "readme.md", path: "D:/work/lunac/readme.md", isDir: false, size: 2048 },
    { name: "index.ts", path: "D:/work/lunac/index.ts", isDir: false, size: 512 },
  ];
}

function fakeFiles(count: number): WorkspaceFileEntry[] {
  return Array.from({ length: count }, (_, index) => ({
    name: `file-${index + 1}.ts`,
    path: `D:/work/lunac/src/file-${index + 1}.ts`,
    size: (index + 1) * 1024,
  }));
}

describe("workspace scan", () => {
  it("collects files only and skips the noisy directories", async () => {
    const loadDirectory = vi.fn(async (path: string): Promise<WorkspaceDirectoryEntryLike[]> => {
      if (path === "D:/work/lunac") {
        return makeEntries();
      }
      if (path === "D:/work/lunac/src") {
        return [{ name: "main.ts", path: "D:/work/lunac/src/main.ts", isDir: false, size: 64 }];
      }
      return [];
    });

    const files = await collectWorkspaceFiles("D:/work/lunac", loadDirectory);
    const names = files.map((file) => file.name).sort();
    expect(names).toEqual(["index.ts", "main.ts", "readme.md"]);
    // `.git` / `node_modules` are never descended into.
    expect(loadDirectory.mock.calls.map((call) => call[0])).not.toContain(
      "D:/work/lunac/.git",
    );
    expect(loadDirectory.mock.calls.map((call) => call[0])).not.toContain(
      "D:/work/lunac/node_modules",
    );
  });

  it("ranks file-name matches ahead of path-only matches", () => {
    const files: WorkspaceFileEntry[] = [
      { name: "zzz.ts", path: "D:/work/lunac/src/notes/index.ts", size: 1 },
      { name: "index.ts", path: "D:/work/lunac/index.ts", size: 2 },
      { name: "indexHelper.ts", path: "D:/work/lunac/indexHelper.ts", size: 3 },
    ];
    const ranked = rankWorkspaceFiles(files, "index", "D:/work/lunac");
    expect(ranked[0]?.name).toBe("index.ts");
    expect(ranked.map((file) => file.name)).toContain("indexHelper.ts");
  });
});

describe("WorkspacePathBar", () => {
  it("opens the typed path on Enter", () => {
    const onOpenPath = vi.fn();
    render(
      <WorkspacePathBar
        path="D:/work/lunac/a.ts"
        workspaceRoot="D:/work/lunac"
        onOpenPath={onOpenPath}
        onSearchWorkspaceFiles={async () => []}
      />,
    );
    const input = screen.getByTestId("preview-path-input") as HTMLInputElement;
    expect(input.value).toBe("D:/work/lunac/a.ts");

    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "D:/work/lunac/other.ts" } });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(onOpenPath).toHaveBeenCalledWith("D:/work/lunac/other.ts");
  });

  it("renders only files, with name, path and size, and caps at eight rows", async () => {
    const files = fakeFiles(12);
    render(
      <WorkspacePathBar
        path="D:/work/lunac/a.ts"
        workspaceRoot="D:/work/lunac"
        onOpenPath={() => undefined}
        onSearchWorkspaceFiles={async () => files}
      />,
    );
    const input = screen.getByTestId("preview-path-input");
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "file" } });

    const dropdown = await screen.findByTestId("preview-path-dropdown");
    await waitFor(() => expect(screen.getAllByTestId("preview-path-item")).toHaveLength(12));
    const items = screen.getAllByTestId("preview-path-item");
    const first = items[0];
    expect(first.textContent).toContain("file-1.ts");
    expect(first.textContent).toContain("src/file-1.ts");
    expect(first.textContent).toContain("1.0 KB");

    // The cap is expressed through the CSS custom property, not a hard height.
    expect(dropdown.getAttribute("style")).toContain(`* ${WORKSPACE_PATH_VISIBLE_ROWS}`);
    expect(WORKSPACE_PATH_VISIBLE_ROWS).toBe(8);
  });

  it("opens the highlighted row with the keyboard and with a click", async () => {
    const onOpenPath = vi.fn();
    const files = fakeFiles(3);
    render(
      <WorkspacePathBar
        path="D:/work/lunac/a.ts"
        workspaceRoot="D:/work/lunac"
        onOpenPath={onOpenPath}
        onSearchWorkspaceFiles={async () => files}
      />,
    );
    const input = screen.getByTestId("preview-path-input");
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "file" } });
    await waitFor(() => expect(screen.getAllByTestId("preview-path-item")).toHaveLength(3));

    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(onOpenPath).toHaveBeenCalledWith(files[1].path);

    // Click selection on the remaining list.
    fireEvent.change(input, { target: { value: "file" } });
    await waitFor(() => expect(screen.getAllByTestId("preview-path-item")).toHaveLength(3));
    fireEvent.click(screen.getAllByTestId("preview-path-item")[2]);
    expect(onOpenPath).toHaveBeenLastCalledWith(files[2].path);
  });
});

describe("PreviewPanel with the path bar", () => {
  it("no longer renders the dead search field at the top of the workspace", () => {
    const { container } = render(<PreviewPanel projects={projects} storageKey={null} />);
    expect(container.querySelector(".lunac-preview-panel__search")).toBeNull();
    expect(screen.queryByRole("button", { name: "全局搜索" })).toBeNull();
  });

  it("opens the typed path in a new tab on Enter", () => {
    render(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        initialTabs={[WORKSPACE_TAB, fileTab]}
        initialActiveTabId={fileTab.id}
        loadDirectory={async () => makeEntries()}
      />,
    );
    const input = screen.getByTestId("preview-path-input");
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "D:/work/lunac/src/main.ts" } });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(screen.getByRole("tab", { name: "main.ts" })).toBeTruthy();
  });

  it("creates a file inline without ever calling window.prompt", async () => {
    const promptSpy = vi.fn();
    const original = window.prompt;
    (window as unknown as { prompt: typeof promptSpy }).prompt = promptSpy;
    try {
      render(
        <PreviewPanel
          projects={projects}
          storageKey={null}
          initialTabs={[WORKSPACE_TAB, fileTab]}
          initialActiveTabId={fileTab.id}
          loadDirectory={async () => makeEntries()}
        />,
      );
      fireEvent.click(screen.getByRole("button", { name: "文件" }));
      fireEvent.click(screen.getByRole("menuitem", { name: "新建文件" }));

      const bar = await screen.findByTestId("preview-new-file-bar");
      expect(bar).toBeTruthy();
      expect(promptSpy).not.toHaveBeenCalled();
    } finally {
      window.prompt = original;
    }
  });
});

describe("PreviewPanel empty state path bar", () => {
  it("shows the path bar even before any file is open", () => {
    render(<PreviewPanel projects={projects} storageKey={null} />);
    // 空态占位页也露出路径搜索栏，展开预览即可直接输路径 / 搜工作区文件。
    expect(screen.getByTestId("preview-path-input")).toBeTruthy();
    expect(screen.getByText("AI 的产出物和修改文件会自动出现在这里")).toBeTruthy();
  });

  it("opens a typed path straight from the empty state", () => {
    render(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        loadDirectory={async () => makeEntries()}
      />,
    );
    const input = screen.getByTestId("preview-path-input");
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "D:/work/lunac/src/main.ts" } });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(screen.getByRole("tab", { name: "main.ts" })).toBeTruthy();
  });
});

describe("PreviewPanel multi-tab middle click and right click close", () => {
  const tabs: PreviewTab[] = [
    WORKSPACE_TAB,
    fileTab,
    { id: "file:b.ts", title: "b.ts", kind: "file", target: "D:/work/lunac/b.ts" },
    { id: "file:c.ts", title: "c.ts", kind: "file", target: "D:/work/lunac/c.ts" },
  ];

  it("closes the tab on middle click", () => {
    render(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        initialTabs={tabs}
        initialActiveTabId={fileTab.id}
      />,
    );
    const tabB = screen.getByRole("tab", { name: "b.ts" });
    fireEvent(tabB, new MouseEvent("auxclick", { bubbles: true, button: 1 }));
    expect(screen.queryByRole("tab", { name: "b.ts" })).toBeNull();
    // 其他标签不受影响。
    expect(screen.getByRole("tab", { name: "a.ts" })).toBeTruthy();
    expect(screen.getByRole("tab", { name: "c.ts" })).toBeTruthy();
  });

  it("ignores middle click on the pinned workspace tab", () => {
    render(<PreviewPanel projects={projects} storageKey={null} />);
    const workspace = screen.getByRole("tab", { name: WORKSPACE_TAB.title });
    fireEvent(workspace, new MouseEvent("auxclick", { bubbles: true, button: 1 }));
    expect(screen.getByRole("tab", { name: WORKSPACE_TAB.title })).toBeTruthy();
  });

  it("closes other tabs and tabs to the right from the right-click menu", () => {
    render(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        initialTabs={tabs}
        initialActiveTabId={fileTab.id}
      />,
    );

    fireEvent.contextMenu(screen.getByRole("tab", { name: "a.ts" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "关闭其他标签" }));
    expect(screen.queryByRole("tab", { name: "b.ts" })).toBeNull();
    expect(screen.queryByRole("tab", { name: "c.ts" })).toBeNull();
    expect(screen.getByRole("tab", { name: "a.ts" })).toBeTruthy();

    // 重新渲染三标签，再验证「关闭右侧标签」。
    cleanup();
    render(
      <PreviewPanel
        projects={projects}
        storageKey={null}
        initialTabs={tabs}
        initialActiveTabId={fileTab.id}
      />,
    );
    fireEvent.contextMenu(screen.getByRole("tab", { name: "a.ts" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "关闭右侧标签" }));
    expect(screen.queryByRole("tab", { name: "b.ts" })).toBeNull();
    expect(screen.queryByRole("tab", { name: "c.ts" })).toBeNull();
    expect(screen.getByRole("tab", { name: "a.ts" })).toBeTruthy();

    // Esc 收起右键菜单。
    fireEvent.contextMenu(screen.getByRole("tab", { name: "a.ts" }));
    expect(screen.getByRole("menu")).toBeTruthy();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("menu")).toBeNull();
  });
});

describe("TextFilePreview path bar wiring", () => {
  it("renders the editable path bar when the host wires the callbacks", () => {
    render(
      <TextFilePreview
        path="D:/work/lunac/a.ts"
        workspace="D:/work/lunac"
        workspaceRoot="D:/work/lunac"
        onOpenPath={() => undefined}
        onSearchWorkspaceFiles={async () => []}
      />,
    );
    expect(screen.getByTestId("preview-path-input")).toBeTruthy();
  });
});
