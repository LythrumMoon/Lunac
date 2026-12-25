// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  WorkspaceTree,
  type WorkspaceDirectoryEntry,
} from "../src/renderer/windows/preview/WorkspaceTree";
import { PreviewPanel } from "../src/renderer/windows/preview/PreviewPanel";

beforeEach(() => {
  window.localStorage.clear();
});
afterEach(cleanup);

const ROOT = "D:/work/lunac";
const EXTERNAL_DIR = "D:/work/ext/core";

/** Build a nested directory map from `{ path: entries }`. */
function loaderFrom(map: Record<string, WorkspaceDirectoryEntry[]>) {
  return vi.fn(async (path: string) => {
    const normalized = path.replace(/\\/g, "/").replace(/\/+$/, "");
    const entries = map[normalized];
    if (!entries) {
      throw new Error(`not a directory: ${normalized}`);
    }
    return entries;
  });
}

const externalMap: Record<string, WorkspaceDirectoryEntry[]> = {
  [EXTERNAL_DIR]: [
    { name: "src", path: `${EXTERNAL_DIR}/src`, isDir: true },
    { name: "README.md", path: `${EXTERNAL_DIR}/README.md`, isDir: false, size: 512 },
  ],
  [`${EXTERNAL_DIR}/src`]: [
    { name: "index.ts", path: `${EXTERNAL_DIR}/src/index.ts`, isDir: false, size: 2048 },
  ],
};

/** Open the `额外` view by mounting one item and forcing the view switch. */
async function openExternalView(
  items: string[],
  loader: (path: string) => Promise<WorkspaceDirectoryEntry[]>,
  onOpenFile: (path: string, sessionId: string, projectId: string) => void,
) {
  const { container } = render(
    <WorkspaceTree
      projects={[]}
      projectRoot={ROOT}
      loadDirectory={loader}
      onOpenFile={onOpenFile}
      externalItems={items}
      viewRequest={{ view: "external", nonce: 1 }}
    />,
  );
  await waitFor(() =>
    expect(container.querySelector('[data-testid="workspace-external-list"]')).not.toBeNull(),
  );
  return container;
}

describe("额外分类的外部目录展开", () => {
  it("列出一个挂载的目录并在树中展开子目录与子文件，点击子文件会打开它", async () => {
    const loader = loaderFrom(externalMap);
    const onOpenFile = vi.fn();
    const container = await openExternalView([EXTERNAL_DIR], loader, onOpenFile);

    // 挂载即自动展开：子目录与子文件直接可见。
    await waitFor(() =>
      expect(container.querySelector(`[data-path="${EXTERNAL_DIR}/src"]`)).not.toBeNull(),
    );
    expect(loader).toHaveBeenCalledWith(EXTERNAL_DIR);
    const readme = container.querySelector(`[data-path="${EXTERNAL_DIR}/README.md"]`);
    expect(readme).not.toBeNull();
    expect(readme?.getAttribute("data-level")).toBe("file");

    // 子目录点击后继续展开（走同一个 loadDirectory 通道）。
    const srcRow = container.querySelector(`[data-path="${EXTERNAL_DIR}/src"]`) as HTMLElement;
    expect(srcRow.getAttribute("data-level")).toBe("folder");
    fireEvent.click(srcRow);
    const childFile = `${EXTERNAL_DIR}/src/index.ts`;
    await waitFor(() => expect(container.querySelector(`[data-path="${childFile}"]`)).not.toBeNull());
    expect(loader).toHaveBeenCalledWith(`${EXTERNAL_DIR}/src`);

    // 点开子文件：以 external 上下文打开，不再跳资源管理器。
    fireEvent.click(container.querySelector(`[data-path="${childFile}"]`) as HTMLElement);
    expect(onOpenFile).toHaveBeenCalledWith(childFile, "external", "external");
  });

  it("顶层目录行渲染展开箭头并保留外部徽章与右键菜单", async () => {
    const loader = loaderFrom(externalMap);
    const container = await openExternalView([EXTERNAL_DIR], loader, vi.fn());
    const row = container.querySelector(`[data-path="${EXTERNAL_DIR}"]`) as HTMLElement;
    await waitFor(() => expect(row.getAttribute("aria-expanded")).toBe("true"));
    expect(row.querySelector(".lunac-workspace-tree__indicator svg")).not.toBeNull();
    expect(row.querySelector(".lunac-workspace-tree__external-badge")?.textContent).toBe("外部");

    fireEvent.contextMenu(row, { clientX: 10, clientY: 10 });
    expect(screen.getByTestId("workspace-context-menu")).not.toBeNull();
  });
});

describe("额外分类的外部文件打开", () => {
  it("带后缀的外部文件直接打开", async () => {
    const loader = loaderFrom(externalMap);
    const onOpenFile = vi.fn();
    const notes = "D:/work/docs/notes.md";
    const container = await openExternalView([notes], loader, onOpenFile);

    expect(container.querySelector(`[data-path="${notes}"]`)?.getAttribute("data-level")).toBe("file");
    fireEvent.click(container.querySelector(`[data-path="${notes}"]`) as HTMLElement);
    expect(onOpenFile).toHaveBeenCalledWith(notes, "external", "external");
    expect(loader).not.toHaveBeenCalledWith(notes);
  });

  it("无后缀的外部文件在 loadDirectory 失败后回退为打开文件", async () => {
    const loader = loaderFrom(externalMap);
    const onOpenFile = vi.fn();
    const license = "D:/work/ext/LICENSE";
    const container = await openExternalView([license], loader, onOpenFile);

    // 无后缀路径先被当作目录探测，因此一开始带展开箭头。
    const row = container.querySelector(`[data-path="${license}"]`) as HTMLElement;
    expect(row.getAttribute("data-level")).toBe("folder");

    fireEvent.click(row);
    await waitFor(() => expect(onOpenFile).toHaveBeenCalledWith(license, "external", "external"));
    expect(loader).toHaveBeenCalledWith(license);
    // 探测失败后记住它不是目录：不再显示展开箭头，再点仍打开。
    await waitFor(() =>
      expect(row.getAttribute("data-level")).toBe("file"),
    );
    onOpenFile.mockClear();
    fireEvent.click(row);
    expect(onOpenFile).toHaveBeenCalledWith(license, "external", "external");
  });
});

describe("额外挂载的单项移除", () => {
  it("点击某一行的 × 只移除该项，其他挂载项保持不变", async () => {
    const second = "D:/work/ext/docs";
    const onRemove = vi.fn();
    render(
      <WorkspaceTree
        projects={[]}
        projectRoot={ROOT}
        loadDirectory={loaderFrom(externalMap)}
        onOpenFile={vi.fn()}
        externalItems={[EXTERNAL_DIR, second]}
        onClearExternal={vi.fn()}
        onRemoveExternalItem={onRemove}
        viewRequest={{ view: "external", nonce: 1 }}
      />,
    );

    const buttons = await screen.findAllByLabelText(/^移除外部挂载 /);
    expect(buttons).toHaveLength(2);

    const first = containerButtonFor(EXTERNAL_DIR, buttons);
    fireEvent.click(first);

    expect(onRemove).toHaveBeenCalledTimes(1);
    expect(onRemove).toHaveBeenCalledWith(EXTERNAL_DIR);
  });
});

/** Pick the remove button whose aria-label names `path`'s file name. */
function containerButtonFor(path: string, buttons: HTMLElement[]): HTMLElement {
  const stem = path.split("/").pop() ?? path;
  const match = buttons.find((button) =>
    (button.getAttribute("aria-label") ?? "").endsWith(stem),
  );
  if (!match) {
    throw new Error(`no remove button for ${path}`);
  }
  return match;
}

describe("无项目目录时的项目视图空态", () => {
  it("渲染引导文案与「选择项目目录」按钮，点击触发 onChangeWorkspace", async () => {
    const onChangeWorkspace = vi.fn();
    render(
      <WorkspaceTree
        projects={[]}
        projectRoot=""
        loadDirectory={loaderFrom({})}
        onOpenFile={vi.fn()}
        onChangeWorkspace={onChangeWorkspace}
        viewRequest={{ view: "all", nonce: 1 }}
      />,
    );

    const empty = await screen.findByTestId("workspace-no-project-empty");
    expect(empty.textContent).toContain("当前对话未绑定项目目录");

    const action = screen.getByText("选择项目目录");
    fireEvent.click(action);
    expect(onChangeWorkspace).toHaveBeenCalledTimes(1);
  });
});

describe("会话视图的临时文件折叠", () => {
  it("默认折叠 .scratch 产物，点击「临时文件 (N)」后展开显示", async () => {
    const projects = [
      {
        id: "p1",
        name: "lunac",
        workspace: ROOT,
        sessions: [
          {
            id: "s1",
            title: "会话一",
            files: [
              { path: `${ROOT}/src/app.ts`, status: "M" as const, additions: 4, deletions: 1 },
              { path: `${ROOT}/.scratch/gsv/download.ps1` },
            ],
          },
        ],
      },
    ];
    render(
      <WorkspaceTree
        projects={projects}
        projectRoot={ROOT}
        loadDirectory={loaderFrom({})}
        onOpenFile={vi.fn()}
        viewRequest={{ view: "sessions", nonce: 1 }}
      />,
    );

    // 会话行默认展开（collapsed 为空），文件直接可见。
    const file = await screen.findByTitle((title) => title.includes("app.ts"));
    expect(file).toBeTruthy();

    // 临时产物默认折叠，只留折叠条。
    const toggle = screen.getByTestId("workspace-scratch-toggle");
    expect(toggle.textContent).toContain("临时文件 (1)");
    expect(screen.queryByTitle((title) => title.includes("download.ps1"))).toBeNull();

    fireEvent.click(toggle);
    await screen.findByTitle((title) => title.includes("download.ps1"));
  });

  it("改动文件排在只读文件之前", async () => {
    const projects = [
      {
        id: "p1",
        name: "lunac",
        workspace: ROOT,
        sessions: [
          {
            id: "s1",
            title: "会话一",
            files: [
              { path: `${ROOT}/src/readme.md` },
              { path: `${ROOT}/src/app.ts`, status: "M" as const, additions: 2, deletions: 0 },
            ],
          },
        ],
      },
    ];
    const { container } = render(
      <WorkspaceTree
        projects={projects}
        projectRoot={ROOT}
        loadDirectory={loaderFrom({})}
        onOpenFile={vi.fn()}
        viewRequest={{ view: "sessions", nonce: 1 }}
      />,
    );

    await screen.findByTitle((title) => title.includes("app.ts"));
    const paths = Array.from(container.querySelectorAll(".lunac-workspace-tree__file")).map(
      (row) => row.getAttribute("data-path") ?? "",
    );
    expect(paths.indexOf(`${ROOT}/src/app.ts`)).toBeLessThan(
      paths.indexOf(`${ROOT}/src/readme.md`),
    );
  });
});

describe("PreviewPanel 的 externalMountRequest", () => {
  it("收到请求后自动挂载并切到「额外」视图", async () => {
    const { rerender } = render(
      <PreviewPanel
        projects={[]}
        projectRoot={ROOT}
        externalMountRequest={null}
      />,
    );
    expect(screen.queryByTestId("workspace-external-list")).toBeNull();

    rerender(
      <PreviewPanel
        projects={[]}
        projectRoot={ROOT}
        externalMountRequest={{ path: EXTERNAL_DIR, nonce: 1 }}
      />,
    );

    const list = await screen.findByTestId("workspace-external-list");
    expect(list.textContent).toContain("额外挂载");
    await waitFor(() =>
      expect(list.querySelector(`[data-path="${EXTERNAL_DIR}"]`)).not.toBeNull(),
    );
  });
});
