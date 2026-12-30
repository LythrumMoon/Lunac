// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { PreviewPanel, WORKSPACE_TAB } from "../src/renderer/windows/preview/PreviewPanel";
import {
  TabBar,
  TEAR_OUT_THRESHOLD,
  isTearOutGesture,
  type PreviewTab,
} from "../src/renderer/windows/preview/TabBar";
import { DetachedPreviewWindow } from "../src/renderer/windows/preview/DetachedPreviewWindow";
import {
  detachedHash,
  parseDetachedPayload,
} from "../src/shared/detachedPreviewPayload";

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

type Bridge = {
  detachPreviewTab?: ReturnType<typeof vi.fn>;
  reattachPreviewTab?: ReturnType<typeof vi.fn>;
  onReattachPreviewTab?: (cb: (payload: Record<string, unknown>) => void) => () => void;
};

function setBridge(bridge: Bridge): void {
  (window as unknown as { lunac?: Bridge }).lunac = bridge;
}

beforeEach(() => {
  // jsdom has no PointerEvent: make pointer events carry clientX/Y + pointerId.
  if (typeof (window as unknown as { PointerEvent?: unknown }).PointerEvent === "undefined") {
    class PointerEventPolyfill extends MouseEvent {
      pointerId: number;
      constructor(type: string, params: PointerEventInit = {}) {
        super(type, params);
        this.pointerId = params.pointerId ?? 0;
      }
    }
    (window as unknown as { PointerEvent: unknown }).PointerEvent = PointerEventPolyfill;
  }
  window.localStorage.clear();
  delete (window as unknown as { lunac?: Bridge }).lunac;
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("tear-out threshold", () => {
  const bar = { left: 100, top: 10, right: 500, bottom: 40 };
  const viewport = { width: 1000, height: 700 };

  it("stays inside for points within the threshold of the tab bar", () => {
    expect(isTearOutGesture({ x: 300, y: 20 }, bar, viewport)).toBe(false);
    expect(
      isTearOutGesture({ x: bar.right + TEAR_OUT_THRESHOLD - 1, y: 20 }, bar, viewport),
    ).toBe(false);
    expect(
      isTearOutGesture({ x: 300, y: bar.bottom + TEAR_OUT_THRESHOLD - 1 }, bar, viewport),
    ).toBe(false);
  });

  it("tears out past the threshold or outside the main window bounds", () => {
    expect(
      isTearOutGesture({ x: bar.right + TEAR_OUT_THRESHOLD + 1, y: 20 }, bar, viewport),
    ).toBe(true);
    expect(isTearOutGesture({ x: 300, y: -12 }, bar, viewport)).toBe(true);
    expect(isTearOutGesture({ x: viewport.width + 5, y: 20 }, bar, viewport)).toBe(true);
  });
});

describe("TabBar tear-out gesture", () => {
  it("shows the hint while outside and detaches on release", () => {
    const detach = vi.fn(async () => true);
    setBridge({ detachPreviewTab: detach });
    const onClose = vi.fn();
    render(
      <TabBar
        tabs={[fileA, fileB]}
        activeTabId={fileA.id}
        onSelect={() => undefined}
        onClose={onClose}
        onReorder={() => undefined}
      />,
    );
    const tab = screen.getByRole("tab", { name: "a.ts" });

    // jsdom has no layout: the tab strip rect is all zeros, so (20, 20) is
    // inside while (300, 200) is well past the 40px threshold.
    fireEvent.pointerDown(tab, { button: 0, pointerId: 7, clientX: 10, clientY: 10 });
    fireEvent.pointerMove(window, { pointerId: 7, clientX: 20, clientY: 20 });
    expect(screen.queryByTestId("tab-tear-hint")).toBeNull();

    fireEvent.pointerMove(window, { pointerId: 7, clientX: 300, clientY: 200 });
    expect(screen.getByTestId("tab-tear-hint").textContent).toContain("a.ts");

    fireEvent.pointerUp(window, { pointerId: 7, clientX: 300, clientY: 200 });
    expect(screen.queryByTestId("tab-tear-hint")).toBeNull();
    expect(detach).toHaveBeenCalledTimes(1);
    expect(detach).toHaveBeenCalledWith({
      path: "D:/work/lunac/a.ts",
      title: "a.ts",
      kind: "file",
      url: "",
      x: 300,
      y: 200,
    });
    expect(onClose).toHaveBeenCalledWith(fileA.id);
  });

  it("does not detach when released inside the tab bar", () => {
    const detach = vi.fn(async () => true);
    setBridge({ detachPreviewTab: detach });
    const onClose = vi.fn();
    render(
      <TabBar
        tabs={[fileA]}
        activeTabId={fileA.id}
        onSelect={() => undefined}
        onClose={onClose}
        onReorder={() => undefined}
      />,
    );
    const tab = screen.getByRole("tab", { name: "a.ts" });
    fireEvent.pointerDown(tab, { button: 0, pointerId: 3, clientX: 10, clientY: 10 });
    fireEvent.pointerMove(window, { pointerId: 3, clientX: 25, clientY: 25 });
    fireEvent.pointerUp(window, { pointerId: 3, clientX: 25, clientY: 25 });
    expect(detach).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("offers「独立窗口打开」in the tab context menu", () => {
    const detach = vi.fn(async () => true);
    setBridge({ detachPreviewTab: detach });
    const onClose = vi.fn();
    render(
      <TabBar
        tabs={[fileA, fileB]}
        activeTabId={fileA.id}
        onSelect={() => undefined}
        onClose={onClose}
        onReorder={() => undefined}
      />,
    );
    fireEvent.contextMenu(screen.getByRole("tab", { name: "b.ts" }), {
      clientX: 120,
      clientY: 44,
    });
    fireEvent.click(screen.getByTestId("tab-menu-detach"));
    expect(detach).toHaveBeenCalledTimes(1);
    expect((detach.mock.calls[0] as unknown[])[0]).toMatchObject({
      path: "D:/work/lunac/b.ts",
      title: "b.ts",
      kind: "file",
    });
    expect(onClose).toHaveBeenCalledWith(fileB.id);
  });
});

describe("reattach flow", () => {
  it("round-trips the payload through the detached hash", () => {
    const payload = {
      path: "D:/work/lunac/a.ts",
      title: "a.ts",
      kind: "file",
      url: "",
      line: 12,
    };
    const parsed = parseDetachedPayload(`#${detachedHash(payload)}`);
    expect(parsed).toMatchObject(payload);
  });

  it("calls reattachPreviewTab from the detached title bar", () => {
    const reattach = vi.fn(async (_payload?: unknown) => true);
    setBridge({ reattachPreviewTab: reattach });
    const hash = `#${detachedHash({ path: "D:/work/lunac/a.ts", title: "a.ts", kind: "file" })}`;
    render(<DetachedPreviewWindow initialHash={hash} />);
    expect(screen.getByTestId("detached-preview-titlebar").textContent).toContain("a.ts");
    fireEvent.click(screen.getByTestId("detached-reattach"));
    expect(reattach).toHaveBeenCalledTimes(1);
    expect(reattach.mock.calls[0][0]).toMatchObject({
      path: "D:/work/lunac/a.ts",
      title: "a.ts",
      kind: "file",
    });
  });

  it("reopens the tab in PreviewPanel when the reattach callback fires", () => {
    let handler: ((payload: Record<string, unknown>) => void) | null = null;
    setBridge({
      onReattachPreviewTab: (cb) => {
        handler = cb;
        return () => undefined;
      },
    });
    render(
      <PreviewPanel
        storageKey={null}
        initialTabs={[WORKSPACE_TAB, fileA]}
        initialActiveTabId={fileA.id}
      />,
    );
    expect(handler).not.toBeNull();
    act(() => {
      handler?.({
        path: "D:/work/lunac/returned.ts",
        title: "returned.ts",
        kind: "file",
        url: "",
      });
    });
    expect(screen.getByRole("tab", { name: "returned.ts" })).toBeTruthy();
  });
});
