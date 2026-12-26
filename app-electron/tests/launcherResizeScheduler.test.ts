// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  flushLauncherResizeNow,
  launcherWindowWasManuallyResized,
  recordLauncherSize,
  requestLauncherResize,
  resetLauncherWindowSizeMemory,
} from "../src/renderer/windows/launcher/launcherWindowResize";

afterEach(() => {
  resetLauncherWindowSizeMemory();
  delete (window as { lunac?: unknown }).lunac;
});

describe("Launcher 窗口尺寸单调度源", () => {
  it("coalesces several requests from one commit into a single resize call", () => {
    const resizeLauncher = vi.fn().mockResolvedValue(true);
    (window as { lunac?: unknown }).lunac = { resizeLauncher };

    // 同一次提交里多个 effect 各提一笔（设置恢复 → 抽屉宽度 → 内容测量）。
    void requestLauncherResize(680, 920);
    void requestLauncherResize(720, 920);
    void requestLauncherResize(720, 680);
    // 入队期间绝不推窗口。
    expect(resizeLauncher).not.toHaveBeenCalled();

    // 唯一出口只推最后一笔。
    flushLauncherResizeNow();
    expect(resizeLauncher).toHaveBeenCalledTimes(1);
    expect(resizeLauncher).toHaveBeenCalledWith(720, 680);

    // 队列已空，第二次冲刷是空操作（不会重复推尺寸）。
    flushLauncherResizeNow();
    expect(resizeLauncher).toHaveBeenCalledTimes(1);
  });

  it("records its own push so it is never mistaken for a manual drag", () => {
    const resizeLauncher = vi.fn().mockResolvedValue(true);
    (window as { lunac?: unknown }).lunac = { resizeLauncher };
    void requestLauncherResize(680, 920);
    flushLauncherResizeNow();
    expect(launcherWindowWasManuallyResized({ width: 920, height: 680 })).toBe(false);
    // 用户拖出来的尺寸算手动改动。
    expect(launcherWindowWasManuallyResized({ width: 1120, height: 620 })).toBe(true);
  });

  it("does not record or push a user-dragged size it was only told about", () => {
    const resizeLauncher = vi.fn().mockResolvedValue(true);
    (window as { lunac?: unknown }).lunac = { resizeLauncher };
    recordLauncherSize(1120, 620);
    flushLauncherResizeNow();
    expect(resizeLauncher).not.toHaveBeenCalled();
    expect(launcherWindowWasManuallyResized({ width: 1120, height: 620 })).toBe(false);
  });

  it("swallows garbage sizes instead of pushing them", () => {
    const resizeLauncher = vi.fn().mockResolvedValue(true);
    (window as { lunac?: unknown }).lunac = { resizeLauncher };
    void requestLauncherResize(Number.NaN, 920);
    flushLauncherResizeNow();
    expect(resizeLauncher).not.toHaveBeenCalled();
  });

  it("is a no-op when the preload bridge is missing", () => {
    expect(() => {
      void requestLauncherResize(680, 920);
      flushLauncherResizeNow();
    }).not.toThrow();
  });
});
