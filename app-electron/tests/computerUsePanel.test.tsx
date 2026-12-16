// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  ComputerUsePanel,
  isActiveComputerUseSession,
  mapFramePoint,
  type ComputerUseDataSource,
  type ComputerUseSession,
} from "../src/renderer/windows/preview/ComputerUsePanel";

afterEach(cleanup);

const liveSession: ComputerUseSession = {
  sessionId: "cu-live",
  title: "Example",
  status: "live",
  url: "https://example.com/",
  framePath: "C:/temp/lunac-cu/cu-live/latest.jpg",
  elements: [{ index: 1, role: "button", name: "Sign in" }],
};

const closedSession: ComputerUseSession = {
  sessionId: "m6gate1",
  title: "m6gate1",
  status: "closed",
  url: "https://stale.test/",
  framePath: "C:/temp/lunac-cu/m6gate1/latest.jpg",
};

function makeSource(seen: Record<string, unknown>[]): ComputerUseDataSource {
  let takeover = false;
  return {
    list: async () => [closedSession, liveSession],
    frame: async () => ({ ...liveSession, takeover }),
    control: async (_sessionId, payload) => {
      seen.push(payload);
      if (payload.action === "takeover") {
        takeover = true;
      }
      if (payload.action === "release") {
        takeover = false;
      }
      return { ok: true };
    },
    readImage: async () => "data:image/jpeg;base64,AAAA",
  };
}

/** jsdom has no layout: give the <img> a box and a natural size by hand. */
function stubFrameImage(width = 400, height = 200, naturalWidth = 800, naturalHeight = 400) {
  const img = screen.getByAltText("Computer Use 截图") as HTMLImageElement;
  Object.defineProperty(img, "naturalWidth", { value: naturalWidth, configurable: true });
  Object.defineProperty(img, "naturalHeight", { value: naturalHeight, configurable: true });
  img.getBoundingClientRect = () =>
    ({ left: 0, top: 0, width, height, right: width, bottom: height, x: 0, y: 0, toJSON: () => ({}) }) as DOMRect;
  return img;
}

async function flush() {
  // The panel chains list -> select -> frame -> readImage; several renders and
  // effects deep. Repeated act rounds drain the whole chain deterministically.
  for (let round = 0; round < 6; round += 1) {
    await act(async () => {
      await Promise.resolve();
    });
  }
}

describe("mapFramePoint", () => {
  it("maps a displayed click back to natural pixels", () => {
    // 400x200 on screen, 800x400 natural => every pixel doubles.
    expect(
      mapFramePoint(
        { x: 100, y: 50, width: 400, height: 200 },
        { width: 800, height: 400 },
      ),
    ).toEqual({ x: 200, y: 100 });
  });

  it("clamps an edge click inside the page and rejects a zero-size frame", () => {
    expect(
      mapFramePoint(
        { x: 500, y: -20, width: 400, height: 200 },
        { width: 800, height: 400 },
      ),
    ).toEqual({ x: 800, y: 0 });
    expect(
      mapFramePoint({ x: 1, y: 1, width: 0, height: 200 }, { width: 800, height: 400 }),
    ).toBeNull();
  });
});

describe("isActiveComputerUseSession", () => {
  it("drops the closed historical rows and keeps live ones", () => {
    expect(isActiveComputerUseSession(liveSession)).toBe(true);
    expect(isActiveComputerUseSession(closedSession)).toBe(false);
    expect(isActiveComputerUseSession({ sessionId: "x" })).toBe(true);
  });
});

describe("ComputerUsePanel", () => {
  it("lists only active sessions by default and folds closed ones away", async () => {
    const control = vi.fn(async () => ({ ok: true }));
    render(
      <ComputerUsePanel
        source={{
          list: async () => [closedSession, liveSession],
          frame: async () => liveSession,
          control,
          readImage: async () => "data:image/jpeg;base64,AAAA",
        }}
      />,
    );
    await flush();
    const tabs = screen.getAllByRole("tab").map((tab) => tab.getAttribute("title"));
    expect(tabs).toEqual(["Example"]);

    // 已关闭 rows stay reachable behind the fold toggle.
    fireEvent.click(screen.getByTestId("computer-use-closed-toggle"));
    expect(screen.getAllByRole("tab").map((tab) => tab.getAttribute("title"))).toEqual([
      "Example",
      "m6gate1",
    ]);
  });

  it("sends clicks mapped to natural pixels only while 人工接管 is on", async () => {
    const seen: Record<string, unknown>[] = [];
    render(<ComputerUsePanel source={makeSource(seen)} />);
    await flush();

    // Before takeover the frame ignores the pointer.
    const frame = screen.getByTestId("computer-use-frame");
    fireEvent.click(frame, { clientX: 100, clientY: 50 });
    expect(seen).toHaveLength(0);

    // 人工接管 lights the frame up and forwards the mapped point.
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "人工接管" }));
    });
    await flush();
    expect(frame.getAttribute("data-takeover")).toBe("true");
    expect(within(frame).getByText("人工接管中 · 点击画面即可操作")).toBeTruthy();

    stubFrameImage();
    fireEvent.click(frame, { clientX: 100, clientY: 50 });
    await flush();
    expect(seen).toContainEqual({ action: "click", x: 200, y: 100, button: "left" });

    // Right click and double click carry their own semantics.
    fireEvent.contextMenu(frame, { clientX: 200, clientY: 100 });
    fireEvent.doubleClick(frame, { clientX: 10, clientY: 10 });
    await flush();
    expect(seen).toContainEqual({ action: "click", x: 400, y: 200, button: "right" });
    expect(seen).toContainEqual({ action: "click", x: 20, y: 20, count: 2 });

    // Keys and wheel ticks go through the same queue.
    fireEvent.keyDown(frame, { key: "Enter" });
    fireEvent.keyDown(frame, { key: "a" });
    fireEvent.wheel(frame, { deltaX: 0, deltaY: 120 });
    await flush();
    expect(seen).toContainEqual({ action: "key", key: "Enter" });
    expect(seen).toContainEqual({ action: "type", text: "a" });
    expect(seen).toContainEqual({ action: "scroll", deltaX: 0, deltaY: 120 });
  });

  it("offers a mini nav bar with back / forward / reload and an editable address", async () => {
    const seen: Record<string, unknown>[] = [];
    render(<ComputerUsePanel source={makeSource(seen)} />);
    await flush();

    const nav = screen.getByTestId("computer-use-nav");
    for (const label of ["后退", "前进", "刷新页面"]) {
      expect(within(nav).getByRole("button", { name: label })).toBeTruthy();
    }
    fireEvent.click(within(nav).getByRole("button", { name: "后退" }));
    await flush();
    fireEvent.click(within(nav).getByRole("button", { name: "前进" }));
    await flush();
    fireEvent.click(within(nav).getByRole("button", { name: "刷新页面" }));
    await flush();
    expect(seen).toContainEqual({ action: "back" });
    expect(seen).toContainEqual({ action: "forward" });
    expect(seen).toContainEqual({ action: "reload" });

    const address = screen.getByTestId("computer-use-address") as HTMLInputElement;
    expect(address.value).toBe("https://example.com/");
    fireEvent.change(address, { target: { value: "https://lunac.test/docs" } });
    fireEvent.keyDown(address, { key: "Enter" });
    await flush();
    expect(seen).toContainEqual({
      action: "navigate",
      url: "https://lunac.test/docs",
    });
  });
});
