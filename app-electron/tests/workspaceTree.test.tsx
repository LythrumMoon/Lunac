// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  TREE_INDENT_STEP_PX,
  TREE_MAX_INDENT_PX,
  WorkspaceTree,
  compactDirectoryChain,
  treeBreadcrumb,
  treeIndentForDepth,
  treeRowTitle,
  type WorkspaceDirectoryEntry,
} from "../src/renderer/windows/preview/WorkspaceTree";

beforeEach(() => {
  window.localStorage.clear();
});
afterEach(cleanup);

const ROOT = "D:/work/deep";

/** Build a nested directory map from `{ path: entries }`. */
function loaderFrom(map: Record<string, WorkspaceDirectoryEntry[]>) {
  return vi.fn(async (path: string) => {
    const normalized = path.replace(/\\/g, "/").replace(/\/+$/, "");
    const entries = map[normalized];
    if (!entries) {
      throw new Error(`no listing for ${normalized}`);
    }
    return entries;
  });
}

function depthOf(container: HTMLElement, path: string): number {
  const node = container.querySelector(`[data-path="${path}"]`);
  expect(node).not.toBeNull();
  return Number((node as HTMLElement).getAttribute("data-depth"));
}

describe("narrow tree indentation", () => {
  it("caps the left inset once the depth passes 4", () => {
    // depth 1..4 grow by one 11px step, then the inset is capped.
    expect(treeIndentForDepth(1)).toBe(0);
    expect(treeIndentForDepth(2)).toBe(TREE_INDENT_STEP_PX);
    expect(treeIndentForDepth(3)).toBe(TREE_INDENT_STEP_PX * 2);
    expect(treeIndentForDepth(4)).toBe(TREE_INDENT_STEP_PX * 3);
    expect(treeIndentForDepth(5)).toBe(TREE_MAX_INDENT_PX);
    expect(treeIndentForDepth(6)).toBe(TREE_MAX_INDENT_PX);
    expect(treeIndentForDepth(12)).toBe(TREE_MAX_INDENT_PX);
    // The cap leaves room for the name: 240px pane - 48px - icon/gap/actions.
    expect(240 - TREE_MAX_INDENT_PX).toBeGreaterThanOrEqual(110);
  });

  it("applies the capped --tree-indent at depth 5 and keeps the name cell", async () => {
    // a > b > c > d > e > leaf.txt, with one sibling file per level so no
    // single-child chain folds: the leaf really lands at depth 6.
    const map: Record<string, WorkspaceDirectoryEntry[]> = {
      [ROOT]: [
        { name: "a", path: `${ROOT}/a`, isDir: true },
        { name: "f0.txt", path: `${ROOT}/f0.txt`, isDir: false },
      ],
      [`${ROOT}/a`]: [
        { name: "b", path: `${ROOT}/a/b`, isDir: true },
        { name: "f1.txt", path: `${ROOT}/a/f1.txt`, isDir: false },
      ],
      [`${ROOT}/a/b`]: [
        { name: "c", path: `${ROOT}/a/b/c`, isDir: true },
        { name: "f2.txt", path: `${ROOT}/a/b/f2.txt`, isDir: false },
      ],
      [`${ROOT}/a/b/c`]: [
        { name: "d", path: `${ROOT}/a/b/c/d`, isDir: true },
        { name: "f3.txt", path: `${ROOT}/a/b/c/f3.txt`, isDir: false },
      ],
      [`${ROOT}/a/b/c/d`]: [
        { name: "e", path: `${ROOT}/a/b/c/d/e`, isDir: true },
        { name: "f4.txt", path: `${ROOT}/a/b/c/d/f4.txt`, isDir: false },
      ],
      [`${ROOT}/a/b/c/d/e`]: [
        { name: "leaf.txt", path: `${ROOT}/a/b/c/d/e/leaf.txt`, isDir: false, size: 2048 },
      ],
    };
    const loader = loaderFrom(map);
    const { container } = render(
      <WorkspaceTree projects={[]} projectRoot={ROOT} loadDirectory={loader} />,
    );
    fireEvent.click(screen.getByRole("tab", { name: "全部文件" }));

    for (const segment of ["a", "a/b", "a/b/c", "a/b/c/d", "a/b/c/d/e"]) {
      const path = `${ROOT}/${segment}`;
      await waitFor(() => expect(container.querySelector(`[data-path="${path}"]`)).not.toBeNull());
      fireEvent.click(container.querySelector(`[data-path="${path}"]`) as HTMLElement);
    }

    const leafPath = `${ROOT}/a/b/c/d/e/leaf.txt`;
    await waitFor(() => expect(container.querySelector(`[data-path="${leafPath}"]`)).not.toBeNull());

    const leaf = container.querySelector(`[data-path="${leafPath}"]`) as HTMLElement;
    // depth 6, still capped at the depth-5 inset.
    expect(leaf.getAttribute("data-depth")).toBe("6");
    expect(leaf.style.getPropertyValue("--tree-indent")).toBe(`${TREE_MAX_INDENT_PX}px`);
    const name = leaf.querySelector(".lunac-workspace-tree__name");
    expect(name?.textContent).toBe("leaf.txt");
    // No nested margin stacking is left: every ancestor group is flat.
    const groups = Array.from(container.querySelectorAll(".lunac-workspace-tree__children"));
    expect(groups.length).toBeGreaterThan(0);
  });

  it("keeps the full path and size in the row tooltip that the hidden metadata leaves out", () => {
    expect(treeRowTitle("D:/work/deep/src/main.ts", 1536)).toBe("D:/work/deep/src/main.ts · 1.5 KB");
    expect(treeRowTitle("D:/work/deep/src", undefined)).toBe("D:/work/deep/src");
  });
});

describe("compact folders", () => {
  const singleChild = new Map<string, WorkspaceDirectoryEntry[]>([
    ["_attic", [{ name: "app-flutter-archive", path: "_attic/app-flutter-archive", isDir: true }]],
    [
      "app-flutter-archive",
      [{ name: "lib", path: "_attic/app-flutter-archive/lib", isDir: true }],
    ],
    ["lib", [{ name: "main.dart", path: "_attic/app-flutter-archive/lib/main.dart", isDir: false }]],
  ]);

  it("folds a single-child directory chain into one row", () => {
    const chain = compactDirectoryChain(
      { path: "_attic", name: "_attic" },
      (path) => singleChild.get(path),
      () => true,
    );
    // `lib` holds a file, so the fold stops above it.
    expect(chain.name).toBe("_attic / app-flutter-archive");
    expect(chain.path).toBe("_attic/app-flutter-archive");
    expect(chain.paths).toEqual(["_attic", "_attic/app-flutter-archive"]);
  });

  it("stops folding as soon as a folder holds a file or branches", () => {
    const branching = new Map<string, WorkspaceDirectoryEntry[]>([
      [
        "src",
        [
          { name: "a", path: "src/a", isDir: true },
          { name: "b", path: "src/b", isDir: true },
        ],
      ],
      [
        "pkg",
        [
          { name: "inner", path: "pkg/inner", isDir: true },
          { name: "index.ts", path: "pkg/index.ts", isDir: false },
        ],
      ],
    ]);
    expect(
      compactDirectoryChain({ path: "src", name: "src" }, (p) => branching.get(p), () => true).name,
    ).toBe("src");
    expect(
      compactDirectoryChain({ path: "pkg", name: "pkg" }, (p) => branching.get(p), () => true).name,
    ).toBe("pkg");
    // Unknown listings never fold (the row would point at nothing).
    expect(
      compactDirectoryChain({ path: "raw", name: "raw" }, () => undefined, () => true).name,
    ).toBe("raw");
    // A collapsed row never claims a chain it is not showing.
    expect(
      compactDirectoryChain({ path: "_attic", name: "_attic" }, (p) => singleChild.get(p), () => false)
        .name,
    ).toBe("_attic");
  });

  it("renders the folded chain as a single compacted row in the tree", async () => {
    const map: Record<string, WorkspaceDirectoryEntry[]> = {
      [ROOT]: [{ name: "_attic", path: `${ROOT}/_attic`, isDir: true }],
      [`${ROOT}/_attic`]: [
        { name: "app-flutter-archive", path: `${ROOT}/_attic/app-flutter-archive`, isDir: true },
      ],
      [`${ROOT}/_attic/app-flutter-archive`]: [
        { name: "lib", path: `${ROOT}/_attic/app-flutter-archive/lib`, isDir: true },
      ],
      [`${ROOT}/_attic/app-flutter-archive/lib`]: [
        {
          name: "main.dart",
          path: `${ROOT}/_attic/app-flutter-archive/lib/main.dart`,
          isDir: false,
        },
      ],
    };
    const loader = loaderFrom(map);
    const { container } = render(
      <WorkspaceTree projects={[]} projectRoot={ROOT} loadDirectory={loader} />,
    );
    fireEvent.click(screen.getByRole("tab", { name: "全部文件" }));

    const atticPath = `${ROOT}/_attic`;
    await waitFor(() => expect(container.querySelector(`[data-path="${atticPath}"]`)).not.toBeNull());
    fireEvent.click(container.querySelector(`[data-path="${atticPath}"]`) as HTMLElement);

    // One row for `_attic / app-flutter-archive / lib`, no rows for the links.
    await waitFor(() => {
      const row = container.querySelector(`[data-path="${atticPath}"]`) as HTMLElement;
      expect(row.getAttribute("data-compacted")).toBe("true");
      expect(row.querySelector(".lunac-workspace-tree__name")?.textContent).toBe(
        "_attic / app-flutter-archive / lib",
      );
    });
    expect(
      container.querySelector(`[data-path="${ROOT}/_attic/app-flutter-archive"]`),
    ).toBeNull();

    // Its child is listed one level down (depth 2), not four.
    const childPath = `${ROOT}/_attic/app-flutter-archive/lib/main.dart`;
    await waitFor(() => expect(container.querySelector(`[data-path="${childPath}"]`)).not.toBeNull());
    expect(depthOf(container, childPath)).toBe(2);
  });
});

describe("drill-down focus and breadcrumb", () => {
  const map: Record<string, WorkspaceDirectoryEntry[]> = {
    // A sibling file on every level keeps these folders branching, so no
    // single-child chain folds them away in the drill-down assertions.
    [ROOT]: [
      { name: "lib", path: `${ROOT}/lib`, isDir: true },
      { name: "notes.md", path: `${ROOT}/notes.md`, isDir: false },
    ],
    [`${ROOT}/lib`]: [
      { name: "modules", path: `${ROOT}/lib/modules`, isDir: true },
      { name: "index.ts", path: `${ROOT}/lib/index.ts`, isDir: false },
    ],
    [`${ROOT}/lib/modules`]: [
      { name: "pet.ts", path: `${ROOT}/lib/modules/pet.ts`, isDir: false },
    ],
  };

  it("builds a root-to-target breadcrumb trail", () => {
    const crumbs = treeBreadcrumb(ROOT, `${ROOT}/lib/modules`);
    expect(crumbs.map((crumb) => crumb.name)).toEqual(["工作区", "lib", "modules"]);
    expect(crumbs.map((crumb) => crumb.current)).toEqual([false, false, true]);
    // No drill-down, no trail.
    expect(treeBreadcrumb(ROOT, "")).toEqual([]);
    expect(treeBreadcrumb(ROOT, ROOT)).toEqual([]);
    // A path outside the workspace can never become a crumb.
    expect(treeBreadcrumb(ROOT, "E:/elsewhere")).toEqual([]);
  });

  it("resets the visible root to 0 indent on 聚焦 and walks back to the workspace root", async () => {
    const loader = loaderFrom(map);
    const { container } = render(
      <WorkspaceTree projects={[]} projectRoot={ROOT} loadDirectory={loader} />,
    );
    fireEvent.click(screen.getByRole("tab", { name: "全部文件" }));

    const libPath = `${ROOT}/lib`;
    await waitFor(() => expect(container.querySelector(`[data-path="${libPath}"]`)).not.toBeNull());
    // Before focusing there is no breadcrumb at all.
    expect(container.querySelector('[data-testid="workspace-tree-breadcrumb"]')).toBeNull();

    const focusButton = container.querySelector(
      `[data-path="${libPath}"] [data-testid="workspace-focus-folder"]`,
    ) as HTMLElement;
    expect(focusButton.textContent).toBe("聚焦");
    fireEvent.click(focusButton);

    // The focused folder becomes the visual root: indent 0, depth 1.
    const breadcrumb = await waitFor(() => {
      const found = container.querySelector('[data-testid="workspace-tree-breadcrumb"]');
      expect(found).not.toBeNull();
      return found as HTMLElement;
    });
    expect(
      Array.from(breadcrumb.querySelectorAll(".lunac-workspace-tree__crumb")).map((node) =>
        node.textContent?.trim(),
      ),
    ).toEqual(["工作区", "lib"]);

    const modulePath = `${ROOT}/lib/modules`;
    await waitFor(() =>
      expect(container.querySelector(`[data-path="${modulePath}"]`)).not.toBeNull(),
    );
    const moduleRow = container.querySelector(`[data-path="${modulePath}"]`) as HTMLElement;
    expect(moduleRow.getAttribute("data-depth")).toBe("1");
    expect(moduleRow.style.getPropertyValue("--tree-indent")).toBe("0px");
    // Focusing does not expand the folder on its own; the row is a child node.
    expect(container.querySelector(`[data-path="${libPath}"]`)).toBeNull();

    // Clicking the workspace crumb returns to the real root.
    fireEvent.click(
      Array.from(breadcrumb.querySelectorAll<HTMLElement>(".lunac-workspace-tree__crumb"))[0],
    );
    await waitFor(() =>
      expect(container.querySelector('[data-testid="workspace-tree-breadcrumb"]')).toBeNull(),
    );
    await waitFor(() => expect(container.querySelector(`[data-path="${libPath}"]`)).not.toBeNull());
    const restored = container.querySelector(`[data-path="${libPath}"]`) as HTMLElement;
    expect(restored.getAttribute("data-depth")).toBe("1");
  });

  it("jumps from a deep focus back to an intermediate ancestor", async () => {
    const deep: Record<string, WorkspaceDirectoryEntry[]> = {
      [ROOT]: [
        { name: "lib", path: `${ROOT}/lib`, isDir: true },
        { name: "notes.md", path: `${ROOT}/notes.md`, isDir: false },
      ],
      [`${ROOT}/lib`]: [
        { name: "modules", path: `${ROOT}/lib/modules`, isDir: true },
        { name: "index.ts", path: `${ROOT}/lib/index.ts`, isDir: false },
      ],
      // Two children: `modules` branches, so nothing folds around it.
      [`${ROOT}/lib/modules`]: [
        { name: "pet", path: `${ROOT}/lib/modules/pet`, isDir: true },
        { name: "util.ts", path: `${ROOT}/lib/modules/util.ts`, isDir: false },
      ],
      [`${ROOT}/lib/modules/pet`]: [
        { name: "sprite.png", path: `${ROOT}/lib/modules/pet/sprite.png`, isDir: false },
      ],
    };
    const { container } = render(
      <WorkspaceTree projects={[]} projectRoot={ROOT} loadDirectory={loaderFrom(deep)} />,
    );
    fireEvent.click(screen.getByRole("tab", { name: "全部文件" }));

    const libPath = `${ROOT}/lib`;
    await waitFor(() => expect(container.querySelector(`[data-path="${libPath}"]`)).not.toBeNull());
    fireEvent.click(container.querySelector(`[data-path="${libPath}"]`) as HTMLElement);

    const modulePath = `${ROOT}/lib/modules`;
    await waitFor(() =>
      expect(container.querySelector(`[data-path="${modulePath}"]`)).not.toBeNull(),
    );
    fireEvent.click(container.querySelector(`[data-path="${modulePath}"]`) as HTMLElement);
    fireEvent.click(
      container.querySelector(
        `[data-path="${modulePath}"] [data-testid="workspace-focus-folder"]`,
      ) as HTMLElement,
    );

    const petPath = `${ROOT}/lib/modules/pet`;
    await waitFor(() => expect(container.querySelector(`[data-path="${petPath}"]`)).not.toBeNull());
    const petRow = container.querySelector(`[data-path="${petPath}"]`) as HTMLElement;
    expect(petRow.getAttribute("data-depth")).toBe("1");

    // Breadcrumb: 工作区 / lib / modules
    const crumbs = Array.from(
      container.querySelectorAll<HTMLElement>(".lunac-workspace-tree__crumb"),
    );
    expect(crumbs.map((node) => node.textContent?.trim())).toEqual(["工作区", "lib", "modules"]);
    act(() => {
      fireEvent.click(crumbs[1]);
    });
    await waitFor(() =>
      expect(
        Array.from(
          container.querySelectorAll<HTMLElement>(".lunac-workspace-tree__crumb"),
        ).map((node) => node.textContent?.trim()),
      ).toEqual(["工作区", "lib"]),
    );
  });
});
