// @vitest-environment jsdom
/**
 * Floating workspace tree: the three-layer badge, the container-safe geometry
 * helpers, quadrant-aware drawer placement and the pill dropdown
 * (category switch + live keyword search).
 */
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { FloatingTreeFab } from "../src/renderer/windows/preview/FloatingTreeFab";
import { FloatingWorkspaceDrawer } from "../src/renderer/windows/preview/FloatingWorkspaceDrawer";
import {
  DRAWER_MAX_HEIGHT,
  DRAWER_WIDTH,
  FAB_SIZE,
  FLOAT_MARGIN,
  FLOAT_TOP_OFFSET,
  FLOATING_TREE_POS_KEY,
  badgeModeFor,
  clampFloatingPos,
  computeDrawerPlacement,
  drawerSizeFor,
  fabPosFromRatio,
  formatBadgeCount,
} from "../src/renderer/windows/preview/floatingWorkspaceGeometry";
import type { WorkspaceProject } from "../src/renderer/windows/preview/WorkspaceTree";

const projects: WorkspaceProject[] = [
  {
    id: "p1",
    name: "lunac",
    workspace: "D:/work/lunac",
    sessions: [
      {
        id: "s1",
        title: "Session A",
        files: [{ path: "D:/work/lunac/a.ts", status: "M", additions: 2, deletions: 1 }],
      },
    ],
  },
];

const renderFab = (modifiedCount: number, deletedCount: number) => {
  const buttonRef = { current: null as HTMLButtonElement | null };
  render(
    <FloatingTreeFab
      buttonRef={buttonRef}
      pos={{ x: FLOAT_MARGIN, y: FLOAT_MARGIN }}
      open={false}
      modifiedCount={modifiedCount}
      deletedCount={deletedCount}
      onPointerDown={() => undefined}
      onToggle={() => undefined}
    />,
  );
  return screen.getByTestId("floating-workspace-tree-fab");
};

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("FloatingTreeFab badge", () => {
  it("hides the badge entirely when nothing changed or was deleted", () => {
    const fab = renderFab(0, 0);
    expect(fab.getAttribute("data-badge")).toBe("none");
    expect(fab.querySelector(".lunac-float-tree__badge")).toBeNull();
    expect(fab.getAttribute("aria-label")).toBe("文件树");
  });

  it("shows a single green row for modifications only", () => {
    const fab = renderFab(3, 0);
    expect(fab.getAttribute("data-badge")).toBe("modified");
    const badge = fab.querySelector(".lunac-float-tree__badge") as HTMLElement;
    expect(badge).toBeTruthy();
    expect(badge.getAttribute("data-mode")).toBe("modified");
    const rows = badge.querySelectorAll(".lunac-float-tree__badge-row");
    expect(rows.length).toBe(1);
    expect(rows[0].getAttribute("data-tone")).toBe("success");
    expect(rows[0].textContent).toBe("3");
  });

  it("shows a single red row for deletions only", () => {
    const fab = renderFab(0, 2);
    expect(fab.getAttribute("data-badge")).toBe("deleted");
    const rows = fab.querySelectorAll(".lunac-float-tree__badge-row");
    expect(rows.length).toBe(1);
    expect(rows[0].getAttribute("data-tone")).toBe("danger");
    expect(rows[0].textContent).toBe("2");
  });

  it("stacks +N over -M when both counts are non-zero", () => {
    const fab = renderFab(5, 4);
    expect(fab.getAttribute("data-badge")).toBe("both");
    const badge = fab.querySelector(".lunac-float-tree__badge") as HTMLElement;
    expect(badge.getAttribute("data-mode")).toBe("both");
    const rows = Array.from(badge.querySelectorAll(".lunac-float-tree__badge-row"));
    expect(rows.length).toBe(2);
    expect(rows[0].getAttribute("data-tone")).toBe("success");
    expect(rows[0].textContent).toBe("+5");
    expect(rows[1].getAttribute("data-tone")).toBe("danger");
    expect(rows[1].textContent).toBe("-4");
  });

  it("caps every counter above 99 at 99+", () => {
    expect(formatBadgeCount(99)).toBe("99");
    expect(formatBadgeCount(100)).toBe("99+");
    expect(formatBadgeCount(4321)).toBe("99+");

    const fab = renderFab(120, 305);
    const rows = Array.from(fab.querySelectorAll(".lunac-float-tree__badge-row"));
    expect(rows.map((row) => row.textContent)).toEqual(["+99+", "-99+"]);
    expect(badgeModeFor(0, 0)).toBe("none");
  });
});

describe("clampFloatingPos", () => {
  const container = { width: 400, height: 300 };
  const item = { width: FAB_SIZE, height: FAB_SIZE };
  const margin = FLOAT_MARGIN;

  it("keeps all four edges inside the render container", () => {
    const far = clampFloatingPos({ x: 9999, y: 9999 }, item, container, margin);
    expect(far.x).toBeLessThanOrEqual(container.width - item.width - margin);
    expect(far.y).toBeLessThanOrEqual(container.height - item.height - margin);
    expect(far.x + item.width).toBeLessThanOrEqual(container.width - margin);
    expect(far.y + item.height).toBeLessThanOrEqual(container.height - margin);

    const negative = clampFloatingPos({ x: -500, y: -500 }, item, container, margin);
    expect(negative.x).toBe(margin);
    expect(negative.y).toBe(margin);
  });

  it("clamps both axes independently and tolerates NaN", () => {
    const mixed = clampFloatingPos({ x: 9999, y: -9999 }, item, container, margin);
    expect(mixed.x).toBe(container.width - item.width - margin);
    expect(mixed.y).toBe(margin);
    const broken = clampFloatingPos(
      { x: Number.NaN, y: Number.POSITIVE_INFINITY },
      item,
      container,
      margin,
    );
    expect(Number.isFinite(broken.x)).toBe(true);
    expect(broken.y).toBeLessThanOrEqual(container.height - item.height - margin);
  });
});

describe("computeDrawerPlacement", () => {
  const container = { width: 1200, height: 800 };
  const fabSize = { width: FAB_SIZE, height: FAB_SIZE };
  const drawerSize = { width: 320, height: 400 };

  const edgesInside = (placement: { left: number; top: number }) => {
    expect(placement.left).toBeGreaterThanOrEqual(FLOAT_MARGIN);
    expect(placement.top).toBeGreaterThanOrEqual(FLOAT_MARGIN);
    expect(placement.left + drawerSize.width).toBeLessThanOrEqual(
      container.width - FLOAT_MARGIN,
    );
    expect(placement.top + drawerSize.height).toBeLessThanOrEqual(
      container.height - FLOAT_MARGIN,
    );
  };

  it("expands right and down from a top-left button", () => {
    const fabPos = { x: FLOAT_MARGIN, y: FLOAT_MARGIN };
    const placement = computeDrawerPlacement(
      fabPos,
      fabSize,
      drawerSize,
      container,
      FLOAT_MARGIN,
    );
    expect(placement.quadrant).toBe("top-left");
    expect(placement.left).toBe(fabPos.x);
    expect(placement.top).toBe(fabPos.y);
    edgesInside(placement);
  });

  it("expands left and up from a bottom-right button", () => {
    const fabPos = {
      x: container.width - FAB_SIZE - FLOAT_MARGIN,
      y: container.height - FAB_SIZE - FLOAT_MARGIN,
    };
    const placement = computeDrawerPlacement(
      fabPos,
      fabSize,
      drawerSize,
      container,
      FLOAT_MARGIN,
    );
    expect(placement.quadrant).toBe("bottom-right");
    expect(placement.left).toBe(fabPos.x + fabSize.width - drawerSize.width);
    expect(placement.top).toBe(fabPos.y + fabSize.height - drawerSize.height);
    edgesInside(placement);
  });

  it("still keeps every edge inside the container for the other two quadrants", () => {
    const corners = [
      { x: container.width - FAB_SIZE - FLOAT_MARGIN, y: FLOAT_MARGIN },
      { x: FLOAT_MARGIN, y: container.height - FAB_SIZE - FLOAT_MARGIN },
    ];
    const quadrants = corners.map(
      (fabPos) =>
        computeDrawerPlacement(fabPos, fabSize, drawerSize, container, FLOAT_MARGIN).quadrant,
    );
    expect(quadrants).toEqual(["top-right", "bottom-left"]);
    for (const fabPos of corners) {
      edgesInside(computeDrawerPlacement(fabPos, fabSize, drawerSize, container, FLOAT_MARGIN));
    }
  });
});

describe("FloatingWorkspaceDrawer pill dropdown", () => {
  const CONTAINER_RECT = {
    width: 1200,
    height: 800,
    top: 0,
    left: 0,
    right: 1200,
    bottom: 800,
    x: 0,
    y: 0,
    toJSON: () => ({}),
  } as DOMRect;

  const renderDrawer = (props: Partial<Parameters<typeof FloatingWorkspaceDrawer>[0]> = {}) => {
    const onOpenFile = vi.fn();
    const onSearchWorkspaceFiles = vi.fn(async (query: string) => [
      { name: "a.ts", path: `D:/work/lunac/${query}`, size: 2048 },
    ]);
    const view = render(
      <FloatingWorkspaceDrawer
        projects={projects}
        projectRoot="D:/work/lunac"
        workspaceRoot="D:/work/lunac"
        externalItems={["D:/other/mounted.ts"]}
        open
        onOpenFile={onOpenFile}
        onSearchWorkspaceFiles={onSearchWorkspaceFiles}
        {...props}
      />,
    );
    return { view, onOpenFile, onSearchWorkspaceFiles };
  };

  it("opens the dropdown from the pill and switches category", () => {
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue(CONTAINER_RECT);
    renderDrawer();

    const pill = screen.getByTestId("floating-tree-pill");
    expect(pill.getAttribute("aria-expanded")).toBe("false");
    expect(screen.queryByTestId("floating-tree-pop")).toBeNull();

    fireEvent.click(pill);
    expect(pill.getAttribute("aria-expanded")).toBe("true");
    const popover = screen.getByTestId("floating-tree-pop");
    expect(popover).toBeTruthy();
    // Empty query lists the categories (会话 / 项目 / 额外), not search results.
    expect(screen.getByRole("listbox", { name: "归类" })).toBeTruthy();
    for (const label of ["会话", "项目（全部文件）", "额外挂载"]) {
      expect(screen.getByRole("option", { name: new RegExp(label) })).toBeTruthy();
    }

    fireEvent.click(screen.getByRole("option", { name: /项目（全部文件）/ }));
    expect(screen.queryByTestId("floating-tree-pop")).toBeNull();
    expect(screen.getByTestId("floating-tree-pill").textContent).toContain("项目 · lunac");

    // Re-open and switch to the 额外 category.
    fireEvent.click(screen.getByTestId("floating-tree-pill"));
    fireEvent.click(screen.getByRole("option", { name: /额外挂载/ }));
    expect(screen.getByTestId("floating-tree-pill").textContent).toContain("额外 · 1");
  });

  it("live-searches while typing and opens the picked file", async () => {
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue(CONTAINER_RECT);
    const { onOpenFile, onSearchWorkspaceFiles } = renderDrawer();

    fireEvent.click(screen.getByTestId("floating-tree-pill"));
    const input = screen.getByLabelText("搜索工作区文件或切换归类");
    fireEvent.change(input, { target: { value: "a.ts" } });

    await waitFor(() => {
      expect(onSearchWorkspaceFiles).toHaveBeenCalledWith("a.ts");
    });
    const option = await screen.findByRole("option", { name: /a\.ts/ });
    fireEvent.click(option);
    expect(onOpenFile).toHaveBeenCalledWith("D:/work/lunac/a.ts", "", "p1");
    expect(screen.queryByTestId("floating-tree-pop")).toBeNull();
  });

  it("positions the floating drawer inside the render container", () => {
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue(CONTAINER_RECT);
    renderDrawer();
    const drawer = screen.getByTestId("floating-workspace-tree-drawer");
    const left = Number.parseFloat(drawer.style.left);
    const top = Number.parseFloat(drawer.style.top);
    const width = Number.parseFloat(drawer.style.width);
    expect(left).toBeGreaterThanOrEqual(FLOAT_MARGIN);
    expect(top).toBeGreaterThanOrEqual(FLOAT_MARGIN);
    expect(left + width).toBeLessThanOrEqual(CONTAINER_RECT.width);
  });

  it("collapses the drawer in one click even while it is pinned", () => {
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue(CONTAINER_RECT);
    // Uncontrolled `open`: the collapse button must close the panel on its own.
    renderDrawer({ open: undefined });
    const fab = screen.getByTestId("floating-workspace-tree-fab");
    fireEvent.mouseDown(fab, { button: 0, clientX: 40, clientY: 40 });
    fireEvent.mouseUp(window);
    expect(screen.getByTestId("floating-workspace-tree-drawer")).toBeTruthy();

    fireEvent.click(screen.getByTestId("floating-tree-pin"));
    expect(screen.getByTestId("floating-workspace-tree-drawer")).toBeTruthy();

    const collapse = screen.getByTestId("floating-tree-collapse");
    expect(collapse.getAttribute("title")).toBe("收起浮窗");
    expect(collapse.getAttribute("aria-label")).toBe("收起浮窗");
    fireEvent.click(collapse);
    expect(screen.queryByTestId("floating-workspace-tree-drawer")).toBeNull();
  });

  it("drops the duplicate grey path line below the pill", () => {
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue(CONTAINER_RECT);
    renderDrawer();
    expect(document.querySelector(".lunac-float-tree__path")).toBeNull();
    // 完整路径仍留在胶囊的 title 里。
    expect(screen.getByTestId("floating-tree-pill").getAttribute("title")).toContain("lunac");
  });

  it("turns off spell-check in the search input", () => {
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue(CONTAINER_RECT);
    renderDrawer();
    fireEvent.click(screen.getByTestId("floating-tree-pill"));
    const input = screen.getByLabelText("搜索工作区文件或切换归类");
    expect(input.getAttribute("spellcheck")).toBe("false");
  });

  it("gives workspace search rows the full width for the file name", async () => {
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue(CONTAINER_RECT);
    const { onSearchWorkspaceFiles } = renderDrawer();
    fireEvent.click(screen.getByTestId("floating-tree-pill"));
    fireEvent.change(screen.getByLabelText("搜索工作区文件或切换归类"), {
      target: { value: "a.ts" },
    });
    await waitFor(() => expect(onSearchWorkspaceFiles).toHaveBeenCalledWith("a.ts"));
    const option = await screen.findByRole("option", { name: /a\.ts/ });
    // 同行不再塞路径与文件大小：文件名独占主行，整条路径进 title。
    expect(option.querySelector(".lunac-float-tree__option-name")?.textContent).toBe("a.ts");
    expect(option.querySelector(".lunac-float-tree__option-size")).toBeNull();
    expect(option.getAttribute("title")).toContain("a.ts");
  });
});

describe("F2 floating drawer polish", () => {
  const CONTAINER_RECT = {
    width: 1200,
    height: 800,
    top: 0,
    left: 0,
    right: 1200,
    bottom: 800,
    x: 0,
    y: 0,
    toJSON: () => ({}),
  } as DOMRect;

  const renderDrawer = (props: Partial<Parameters<typeof FloatingWorkspaceDrawer>[0]> = {}) => {
    const onAddFile = vi.fn();
    const onOpenFile = vi.fn();
    render(
      <FloatingWorkspaceDrawer
        projects={projects}
        projectRoot="D:/work/lunac"
        workspaceRoot="D:/work/lunac"
        open
        onAddFile={onAddFile}
        onOpenFile={onOpenFile}
        {...props}
      />,
    );
    return { onAddFile, onOpenFile };
  };

  it("collapses on a single << click even in controlled mode", () => {
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue(CONTAINER_RECT);
    const onOpenChange = vi.fn();
    renderDrawer({ open: true, onOpenChange });
    fireEvent.click(screen.getByTestId("floating-tree-collapse"));
    // 受控模式：父级必须真的收到 `false`，否则 << 点了没反应（F2 回归点）。
    expect(onOpenChange).toHaveBeenCalledWith(false);
  });

  it("keeps the whole top bar as the drag handle", () => {
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue(CONTAINER_RECT);
    renderDrawer();
    const handle = screen.getByTestId("floating-tree-drag-handle");
    expect(handle.className).toContain("lunac-float-tree__bar");
    // 顶栏里的按钮必须阻止冒泡，否则按钮点击会变成拖拽起手。
    expect(() => fireEvent.mouseDown(screen.getByTestId("floating-tree-pill"), { button: 0 })).not.toThrow();
  });

  it("never exceeds the preview container height", () => {
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue(CONTAINER_RECT);
    renderDrawer();
    const drawer = screen.getByTestId("floating-workspace-tree-drawer");
    const top = Number.parseFloat(drawer.style.top);
    const maxHeight = Number.parseFloat(drawer.style.maxHeight);
    expect(maxHeight).toBeGreaterThan(0);
    expect(top + maxHeight).toBeLessThanOrEqual(CONTAINER_RECT.height);
  });

  it("moves 添加文件 from the header to a dashed bottom row", () => {
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue(CONTAINER_RECT);
    const { onAddFile } = renderDrawer();
    const row = screen.getByTestId("floating-tree-add-file");
    expect(row.className).toContain("lunac-float-tree__addrow");
    expect(row.textContent).toContain("添加文件");
    // 顶栏里不再有第二个 +file 图标按钮。
    expect(screen.getAllByTestId("floating-tree-add-file").length).toBe(1);
    fireEvent.click(row);
    expect(onAddFile).toHaveBeenCalledTimes(1);
  });

  it("anchors the pill dropdown to the drawer container for full width", () => {
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue(CONTAINER_RECT);
    renderDrawer();
    fireEvent.click(screen.getByTestId("floating-tree-pill"));
    const pop = screen.getByTestId("floating-tree-pop");
    expect(pop.parentElement?.className).toContain("lunac-float-tree__pillwrap");
    // `pillwrap` 的定位查 CSS（position: static），判定交给样式文件断言。
    expect(pop.className).toContain("lunac-float-tree__pop");
  });
});

describe("floating drawer geometry (Batch 1)", () => {
  it("upgraded the storage key so the new default position applies", () => {
    expect(FLOATING_TREE_POS_KEY).toBe("lunac.preview.floatingTreePos.v2");
  });

  it("defaults to the content area's top-right, clear of the path bar", () => {
    const container = { width: 1200, height: 800 };
    const pos = fabPosFromRatio(null, container);
    expect(pos.x).toBe(container.width - FAB_SIZE - FLOAT_MARGIN);
    expect(pos.y).toBe(FLOAT_TOP_OFFSET);
  });

  it("keeps a stored ratio inside the same safe lane", () => {
    const container = { width: 1200, height: 800 };
    const pos = fabPosFromRatio({ rx: -5, ry: -5 }, container);
    expect(pos.x).toBeGreaterThanOrEqual(FLOAT_MARGIN);
    expect(pos.y).toBeGreaterThanOrEqual(FLOAT_TOP_OFFSET);
    const far = fabPosFromRatio({ rx: 9, ry: 9 }, container);
    expect(far.x).toBe(container.width - FAB_SIZE - FLOAT_MARGIN);
    expect(far.y).toBe(container.height - FAB_SIZE - FLOAT_MARGIN);
  });

  it("caps the drawer at 360px wide and min(72%, 580px) tall, clamping narrow panes", () => {
    expect(DRAWER_WIDTH).toBe(360);
    expect(DRAWER_MAX_HEIGHT).toBe(580);
    const wide = drawerSizeFor({ width: 1200, height: 1000 });
    expect(wide.width).toBe(360);
    expect(wide.height).toBe(580);
    const narrow = drawerSizeFor({ width: 300, height: 1000 });
    expect(narrow.width).toBe(300 - 28);
    expect(drawerSizeFor({ width: 1200, height: 500 }).height).toBe(500 * 0.72);
  });
});
