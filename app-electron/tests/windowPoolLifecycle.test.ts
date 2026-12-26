import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  IdleReclaimTimers,
  WINDOW_IDLE_TTL_MS,
  windowTier,
} from "../src/main/windowPoolLifecycle";

describe("windowPoolLifecycle (Batch P2)", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("classifies L0 resident, L1 reclaim, and L2 popup window tiers accurately", () => {
    expect(WINDOW_IDLE_TTL_MS).toBe(180_000);
    expect(windowTier("launcher")).toBe("resident");
    expect(windowTier("chat")).toBe("reclaim");
    expect(windowTier("music")).toBe("reclaim");
    expect(windowTier("tuning")).toBe("reclaim");
    expect(windowTier("plugin:music")).toBe("reclaim");
    expect(windowTier("music-queue")).toBe("popup");
    expect(windowTier("plugin-console")).toBe("popup");
    expect(windowTier("detached-preview")).toBe("popup");
  });

  it("reclaims a hidden L1 window after TTL expires and cancels when re-shown", async () => {
    const onExpire = vi.fn();
    let visible = false;
    const timers = new IdleReclaimTimers<string>({
      ttlMs: 1_000,
      isAlive: () => true,
      isVisible: () => visible,
      onExpire,
    });

    // Re-shown before TTL -> cancelled, never expires.
    timers.schedule("music");
    vi.advanceTimersByTime(500);
    visible = true;
    timers.cancel("music");
    vi.advanceTimersByTime(1_000);
    await Promise.resolve();
    expect(onExpire).not.toHaveBeenCalled();

    // Hidden again -> expires after full TTL.
    visible = false;
    timers.schedule("music");
    vi.advanceTimersByTime(1_000);
    await Promise.resolve();
    expect(onExpire).toHaveBeenCalledTimes(1);
    expect(onExpire).toHaveBeenCalledWith("music");
  });

  it("defers reclaim and retries when canDestroy returns false (e.g. active streaming chat)", async () => {
    const onExpire = vi.fn();
    let streaming = true;
    const timers = new IdleReclaimTimers<string>({
      ttlMs: 1_000,
      canDestroy: () => !streaming,
      isAlive: () => true,
      isVisible: () => false,
      onExpire,
    });

    timers.schedule("chat");
    await vi.advanceTimersByTimeAsync(1_000);
    expect(onExpire).not.toHaveBeenCalled();

    // Once streaming stops, the scheduled retry reclaims it.
    streaming = false;
    await vi.advanceTimersByTimeAsync(1_000);
    expect(onExpire).toHaveBeenCalledTimes(1);
    expect(onExpire).toHaveBeenCalledWith("chat");
  });
});
