// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  ComputerUsePanel,
  isActiveComputerUseSession,
  mapFramePoint,
  resolveChannel,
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
  it("never lists closed sessions: they are gone the moment they close", async () => {
    const control = vi.fn(async (_sessionId: string, _payload: unknown) => ({ ok: true }));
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
    // 已关闭的尸体标签连同折叠入口一起消失。
    expect(screen.queryByTestId("computer-use-closed-toggle")).toBeNull();
  });

  it("closes a tab through its × and drops it from the list right away", async () => {
    const control = vi.fn(async (_sessionId: string, _payload: unknown) => ({ ok: true }));
    let live: ComputerUseSession[] = [liveSession];
    render(
      <ComputerUsePanel
        source={{
          list: async () => live,
          frame: async () => liveSession,
          control: async (sessionId, payload) => {
            // 后端 close 之后 list 不再回这条会话（关掉即销毁）。
            live = live.filter((item) => item.sessionId !== sessionId);
            return control(sessionId, payload);
          },
          readImage: async () => "data:image/jpeg;base64,AAAA",
        }}
      />,
    );
    await flush();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "关闭 Example" }));
    });
    await flush();
    expect(control).toHaveBeenCalledWith("cu-live", { action: "close" });
    expect(screen.queryAllByRole("tab")).toHaveLength(0);
    expect(screen.getByText("暂无活动的 Computer Use 会话")).toBeTruthy();
  });

  it("sends clicks mapped to natural pixels only while 人工接管 is on", async () => {
    const seen: Record<string, unknown>[] = [];
    render(<ComputerUsePanel source={makeSource(seen)} />);
    await flush();

    // Before takeover the frame ignores the pointer.
    const frame = screen.getByTestId("computer-use-frame");
    fireEvent.click(frame, { clientX: 100, clientY: 50 });
    expect(seen).toHaveLength(0);

    // 接管 lights the frame up and forwards the mapped point.
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "接管" }));
    });
    await flush();
    expect(frame.getAttribute("data-takeover")).toBe("true");
    expect(within(frame).getByText("手动接管中")).toBeTruthy();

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
    // 常态只显示域名（Chrome 口径），聚焦才展开完整 URL。
    expect(address.value).toBe("example.com");
    fireEvent.focus(address);
    expect((screen.getByTestId("computer-use-address") as HTMLInputElement).value).toBe(
      "https://example.com/",
    );
    fireEvent.change(address, { target: { value: "https://lunac.test/docs" } });
    fireEvent.keyDown(address, { key: "Enter" });
    await flush();
    expect(seen).toContainEqual({
      action: "navigate",
      url: "https://lunac.test/docs",
    });
  });
});

describe("ComputerUsePanel 双通道（网页 / 桌面）", () => {
  const desktopSession: ComputerUseSession = {
    sessionId: "cu-desktop",
    title: "记事本",
    status: "live",
    channel: "desktop",
    framePath: "C:/temp/lunac-cu/cu-desktop/latest.jpg",
    elements: [{ index: 1, role: "window", name: "记事本" }],
  };

  it("tags a web session with 网页 + 迷你地址栏, and a desktop session with 桌面 + 急停提示", async () => {
    // 通道判据：缺字段 ⇒ 网页（兼容老的无头浏览器会话）。
    expect(resolveChannel(liveSession)).toBe("web");
    expect(resolveChannel(desktopSession)).toBe("desktop");
    expect(resolveChannel(null)).toBe("web");

    const source: ComputerUseDataSource = {
      list: async () => [liveSession, desktopSession],
      frame: async () => liveSession,
      control: async () => ({ ok: true }),
      readImage: async () => "data:image/jpeg;base64,AAAA",
    };
    render(<ComputerUsePanel source={source} />);
    await flush();

    // 标签上的紧凑徽章标出通道。
    const tags = screen
      .getAllByTestId("computer-use-session-channel")
      .map((node) => node.textContent);
    expect(tags).toEqual(["网页", "桌面"]);

    // 网页通道：导航栏与地址栏在，桌面急停提示不在。
    expect(screen.getByTestId("computer-use-nav").hasAttribute("hidden")).toBe(false);
    expect(screen.getByTestId("computer-use-address")).toBeTruthy();
    expect(screen.queryByTestId("computer-use-desktop-bar")).toBeNull();
  });

  it("switches to the desktop view: 桌面 徽章 + 急停提示, no browser chrome", async () => {
    render(
      <ComputerUsePanel
        source={{
          list: async () => [liveSession, desktopSession],
          frame: async () => desktopSession,
          control: async () => ({ ok: true }),
          readImage: async () => "data:image/jpeg;base64,AAAA",
        }}
      />,
    );
    await flush();

    // 切到桌面会话 tab。
    const tab = screen.getAllByRole("tab").find((node) => node.getAttribute("title") === "记事本");
    expect(tab).toBeTruthy();
    await act(async () => {
      fireEvent.click(tab as HTMLElement);
    });
    await flush();

    expect(screen.getByTestId("computer-use-desktop-bar").textContent).toBe(
      "桌面操控 · 按 Esc 随时急停",
    );
    // 桌面通道不显示浏览器外壳：地址栏与导航条整块隐藏。
    expect(screen.getByTestId("computer-use-nav").hasAttribute("hidden")).toBe(true);
    // 桌面通道降级成截图视口，不挂原生 webview。
    expect(screen.getByAltText("Computer Use 截图")).toBeTruthy();
  });
});

describe("底部悬浮胶囊 + 指针式思考", () => {
  it("只显示当前模式对应的胶囊按钮：操作中 / 已暂停 / 手动接管中", async () => {
    const seen: Record<string, unknown>[] = [];
    render(<ComputerUsePanel source={makeSource(seen)} />);
    await flush();

    const capsule = screen.getByTestId("computer-use-capsule");
    expect(capsule.getAttribute("data-mode")).toBe("running");
    expect(within(capsule).getByText("操作中")).toBeTruthy();

    await act(async () => {
      fireEvent.click(within(capsule).getByRole("button", { name: "暂停" }));
    });
    await flush();
    expect(seen).toContainEqual({ action: "pause" });
    expect(within(screen.getByTestId("computer-use-capsule")).getByText("已暂停")).toBeTruthy();
    expect(
      within(screen.getByTestId("computer-use-capsule")).getByRole("button", { name: "继续" }),
    ).toBeTruthy();

    await act(async () => {
      fireEvent.click(
        within(screen.getByTestId("computer-use-capsule")).getByRole("button", { name: "接管" }),
      );
    });
    await flush();
    const surrendered = screen.getByTestId("computer-use-capsule");
    expect(surrendered.getAttribute("data-mode")).toBe("takeover");
    expect(within(surrendered).getByText("手动接管中")).toBeTruthy();
    expect(within(surrendered).getByRole("button", { name: "交还 AI" })).toBeTruthy();

    await act(async () => {
      fireEvent.click(within(surrendered).getByRole("button", { name: "交还 AI" }));
    });
    await flush();
    expect(seen).toContainEqual({ action: "release" });
  });

  it("在视口坐标上叠一枚极简意图指针，底部只有一条 26px 单行状态条", async () => {
    render(<ComputerUsePanel source={makeSource([])} />);
    await flush();

    const pointer = screen.getByTestId("computer-use-pointer");
    expect(pointer.textContent).toBe("点击「Sign in」");

    // 平时只有一行最新步骤；点开才展开完整历史。
    const toggle = screen.getByTestId("computer-use-steps-toggle");
    expect(toggle.textContent).toContain("点击「Sign in」");
    expect(screen.queryAllByRole("listitem")).toHaveLength(0);
    fireEvent.click(toggle);
    expect(screen.getAllByRole("listitem")).toHaveLength(1);
  });

  it("tells the tab strip when a desktop session is live", async () => {
    const seen: Record<string, unknown>[] = [];
    const onBusyChange = vi.fn();
    render(<ComputerUsePanel source={makeSource(seen)} onBusyChange={onBusyChange} />);
    await flush();
    expect(onBusyChange).toHaveBeenLastCalledWith(true);
  });
});
