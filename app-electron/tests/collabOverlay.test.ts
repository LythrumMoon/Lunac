import { describe, expect, it } from "vitest";

import {
  CollabOverlayController,
  DEFAULT_HIGHLIGHT_DURATION_MS,
  MAX_HIGHLIGHT_DURATION_MS,
  MIN_OVERLAY_SIZE,
  buildOverlayHighlightScript,
  clampHighlightDuration,
  isPrivacyProtectedWindow,
  normalizeOverlayRect,
  type EmergencyStopReason,
  type HotkeyAdapter,
  type OverlayDisplay,
  type OverlayRect,
  type OverlayWindowAdapter,
  type OverlayWindowLike,
  type TimerAdapter,
} from "../src/main/collabOverlay";

// ---------------------------------------------------------------------------
// Test doubles
// ---------------------------------------------------------------------------

class FakeOverlayWindow implements OverlayWindowLike {
  shownInactive = 0;
  hidden = 0;
  destroyed = false;
  ignoreCalls: boolean[] = [];
  alwaysOnTop: boolean[] = [];
  bounds: OverlayRect[] = [];
  scripts: string[] = [];
  visible = false;

  showInactive(): void {
    this.shownInactive += 1;
    this.visible = true;
  }
  hide(): void {
    this.hidden += 1;
    this.visible = false;
  }
  destroy(): void {
    this.destroyed = true;
    this.visible = false;
  }
  isDestroyed(): boolean {
    return this.destroyed;
  }
  isVisible(): boolean {
    return this.visible;
  }
  setIgnoreMouseEvents(ignore: boolean, _options?: { forward?: boolean }): void {
    this.ignoreCalls.push(ignore);
  }
  setAlwaysOnTop(flag: boolean): void {
    this.alwaysOnTop.push(flag);
  }
  setBounds(bounds: OverlayRect): void {
    this.bounds.push(bounds);
  }
  executeJavaScript(code: string): Promise<unknown> {
    this.scripts.push(code);
    return Promise.resolve(true);
  }
}

class FakeTimerAdapter implements TimerAdapter {
  private next = 1;
  private readonly pending = new Map<number, { handler: () => void; ms: number }>();
  cleared: number[] = [];

  setTimeout(handler: () => void, ms: number): unknown {
    const id = this.next++;
    this.pending.set(id, { handler, ms });
    return id;
  }
  clearTimeout(handle: unknown): void {
    const id = handle as number;
    this.cleared.push(id);
    this.pending.delete(id);
  }
  get pendingCount(): number {
    return this.pending.size;
  }
  get lastMs(): number | undefined {
    return [...this.pending.values()].at(-1)?.ms;
  }
  fireAll(): void {
    const entries = [...this.pending.entries()];
    this.pending.clear();
    for (const [, entry] of entries) {
      entry.handler();
    }
  }
}

class FakeHotkeys implements HotkeyAdapter {
  readonly registered = new Map<string, () => void>();
  unregistered: string[] = [];

  register(accelerator: string, handler: () => void): boolean {
    this.registered.set(accelerator, handler);
    return true;
  }
  unregister(accelerator: string): void {
    this.unregistered.push(accelerator);
    this.registered.delete(accelerator);
  }
  press(accelerator: string): boolean {
    const handler = this.registered.get(accelerator);
    if (!handler) {
      return false;
    }
    handler();
    return true;
  }
}

interface Harness {
  controller: CollabOverlayController;
  window: FakeOverlayWindow;
  timers: FakeTimerAdapter;
  hotkeys: FakeHotkeys;
  adapter: OverlayWindowAdapter;
  movePointer(): void;
  created: () => number;
}

const primaryDisplay: OverlayDisplay = {
  bounds: { x: 0, y: 0, width: 1920, height: 1040 },
  scaleFactor: 1,
};

function makeHarness(display: OverlayDisplay = primaryDisplay): Harness {
  const window = new FakeOverlayWindow();
  const timers = new FakeTimerAdapter();
  const hotkeys = new FakeHotkeys();
  let pointerHandler: (() => void) | null = null;
  let createCount = 0;

  const adapter: OverlayWindowAdapter = {
    primaryDisplay: () => display,
    displayAt: () => display,
    ensureWindow: () => {
      createCount += 1;
      return window;
    },
    onPointerMove: (handler) => {
      pointerHandler = handler;
      return () => {
        pointerHandler = null;
      };
    },
  };

  const controller = new CollabOverlayController({ window: adapter, timers, hotkeys });
  return {
    controller,
    window,
    timers,
    hotkeys,
    adapter,
    created: () => createCount,
    movePointer: () => pointerHandler?.(),
  };
}

// ---------------------------------------------------------------------------
// 1. Zero-idle default state
// ---------------------------------------------------------------------------

describe("zero-idle default state", () => {
  it("creates no window and schedules no timers until a highlight is requested", () => {
    const harness = makeHarness();

    expect(harness.created()).toBe(0);
    expect(harness.window.shownInactive).toBe(0);
    expect(harness.window.isVisible()).toBe(false);
    expect(harness.timers.pendingCount).toBe(0);
    expect(harness.controller.isActive()).toBe(false);
    expect(harness.controller.pendingTimerCount).toBe(0);
  });

  it("arms exactly one Esc hotkey at construction and never polls", () => {
    const harness = makeHarness();

    expect([...harness.hotkeys.registered.keys()]).toEqual(["Escape"]);
    // No timer and no second consent-based hook: idle cost is a single
    // registered accelerator, zero GPU, zero CPU wakeups.
    expect(harness.timers.pendingCount).toBe(0);
  });
});

// ---------------------------------------------------------------------------
// 2. Highlight lifecycle
// ---------------------------------------------------------------------------

describe("showHighlight lifecycle", () => {
  it("shows an inactive click-through overlay and hides it when the timer fires", () => {
    const harness = makeHarness();

    const result = harness.controller.showHighlight({
      rect: { x: 100, y: 120, width: 240, height: 80 },
      label: "点击设置",
    });

    expect(result.shown).toBe(true);
    expect(result.rect).toEqual({ x: 100, y: 120, width: 240, height: 80 });
    expect(result.durationMs).toBe(DEFAULT_HIGHLIGHT_DURATION_MS);
    expect(harness.window.shownInactive).toBe(1);
    expect(harness.window.ignoreCalls).toContain(true);
    expect(harness.window.alwaysOnTop).toContain(true);
    expect(harness.window.scripts.at(-1)).toContain("点击设置");
    expect(harness.controller.isActive()).toBe(true);
    expect(harness.timers.lastMs).toBe(DEFAULT_HIGHLIGHT_DURATION_MS);

    harness.timers.fireAll();

    expect(harness.window.isVisible()).toBe(false);
    expect(harness.window.hidden).toBe(1);
    expect(harness.controller.isActive()).toBe(false);
    expect(harness.controller.pendingTimerCount).toBe(0);
  });

  it("caps a pathological duration at the hard maximum so the overlay cannot stick", () => {
    const harness = makeHarness();

    const result = harness.controller.showHighlight({
      rect: { x: 0, y: 0, width: 50, height: 50 },
      durationMs: 600_000,
    });

    expect(result.durationMs).toBe(MAX_HIGHLIGHT_DURATION_MS);
    expect(harness.timers.lastMs).toBe(MAX_HIGHLIGHT_DURATION_MS);
    expect(clampHighlightDuration(Number.NaN)).toBe(DEFAULT_HIGHLIGHT_DURATION_MS);
    // Negative / absurdly small durations are floored, never zero (a 0ms timer
    // would race with the show and leave the window painted).
    expect(clampHighlightDuration(-5)).toBeGreaterThan(0);
  });

  it("debounces repeated identical triggers into a single render pass", () => {
    const harness = makeHarness();
    const rect = { x: 10, y: 10, width: 100, height: 40 };

    harness.controller.showHighlight({ rect });
    harness.controller.showHighlight({ rect });
    harness.controller.showHighlight({ rect });

    expect(harness.window.shownInactive).toBe(1);
    expect(harness.window.bounds).toHaveLength(1);
    // One live timer at any time — the previous one is cleared, not stacked.
    expect(harness.timers.pendingCount).toBe(1);
    expect(harness.timers.cleared.length).toBe(2);

    harness.timers.fireAll();
    expect(harness.window.isVisible()).toBe(false);
  });

  it("re-renders when a different rect is requested while live", () => {
    const harness = makeHarness();

    harness.controller.showHighlight({ rect: { x: 0, y: 0, width: 40, height: 40 } });
    harness.controller.showHighlight({ rect: { x: 200, y: 200, width: 40, height: 40 } });

    expect(harness.window.bounds).toHaveLength(2);
    expect(harness.window.bounds.at(-1)).toEqual({ x: 200, y: 200, width: 40, height: 40 });
  });
});

// ---------------------------------------------------------------------------
// 3. Privacy blacklist
// ---------------------------------------------------------------------------

describe("privacy blacklist", () => {
  it("blocks password managers", () => {
    for (const processName of ["1Password.exe", "KeePassXC.exe", "Bitwarden.exe", "Enpass.exe", "LastPass.exe"]) {
      const verdict = isPrivacyProtectedWindow({ processName });
      expect(verdict.blocked).toBe(true);
      expect(verdict.reason).toBe("privacy:password-manager");
    }
  });

  it("blocks .env titles, payment pages and credential keywords", () => {
    expect(isPrivacyProtectedWindow({ title: ".env — 记事本" }).reason).toBe("privacy:env-file");
    expect(isPrivacyProtectedWindow({ title: "支付宝 - 收银台" }).reason).toBe(
      "privacy:banking-payment",
    );
    expect(isPrivacyProtectedWindow({ title: "WeChat Pay 收银台" }).reason).toBe(
      "privacy:banking-payment",
    );
    expect(isPrivacyProtectedWindow({ title: "id_rsa — 编辑" }).reason).toBe("privacy:credentials");
    expect(isPrivacyProtectedWindow({ title: "Set API Key" }).reason).toBe("privacy:credentials");
  });

  it("allows ordinary windows and accepts extra custom rules", () => {
    expect(isPrivacyProtectedWindow({ title: "Lunac", processName: "lunac.exe" }).blocked).toBe(
      false,
    );
    expect(isPrivacyProtectedWindow(undefined).blocked).toBe(false);

    const custom = [{ id: "privacy:custom", keywords: ["internal dashboard"] }];
    expect(isPrivacyProtectedWindow({ title: "Internal Dashboard" }, custom).reason).toBe(
      "privacy:custom",
    );
  });

  it("refuses to show a highlight over a blocked window", () => {
    const harness = makeHarness();

    const result = harness.controller.showHighlight({
      rect: { x: 0, y: 0, width: 100, height: 100 },
      windowInfo: { processName: "Bitwarden.exe", title: "Bitwarden" },
    });

    expect(result.shown).toBe(false);
    expect(result.blockedReason).toBe("privacy:password-manager");
    expect(harness.created()).toBe(0);
    expect(harness.window.shownInactive).toBe(0);
    expect(harness.timers.pendingCount).toBe(0);
  });
});

// ---------------------------------------------------------------------------
// 4. Multi-monitor DPI normalization
// ---------------------------------------------------------------------------

describe("normalizeOverlayRect", () => {
  it("converts physical pixels at 125% / 150% scaling into DIP", () => {
    const display125: OverlayDisplay = {
      bounds: { x: 0, y: 0, width: 1536, height: 864 },
      scaleFactor: 1.25,
    };
    expect(
      normalizeOverlayRect({ x: 125, y: 250, width: 500, height: 250 }, display125, "physical"),
    ).toEqual({ x: 100, y: 200, width: 400, height: 200 });

    const display150: OverlayDisplay = {
      bounds: { x: 0, y: 0, width: 1280, height: 720 },
      scaleFactor: 1.5,
    };
    expect(
      normalizeOverlayRect({ x: 150, y: 300, width: 450, height: 150 }, display150, "physical"),
    ).toEqual({ x: 100, y: 200, width: 300, height: 100 });
  });

  it("keeps negative-origin secondary displays inside their own bounds", () => {
    const leftMonitor: OverlayDisplay = {
      bounds: { x: -1920, y: -200, width: 1920, height: 1080 },
      scaleFactor: 1.5,
    };

    // A rect starting off-screen to the left is clamped to the display origin.
    const clamped = normalizeOverlayRect(
      { x: -5000, y: -5000, width: 300, height: 200 },
      leftMonitor,
      "dip",
    );
    expect(clamped).toEqual({ x: -1920, y: -200, width: 300, height: 200 });

    // Overflowing the far edge shifts the rect back inside instead of clipping it.
    const right = normalizeOverlayRect(
      { x: 0, y: 900, width: 400, height: 300 },
      leftMonitor,
      "dip",
    );
    expect(right.x + right.width).toBeLessThanOrEqual(0);
    expect(right.y + right.height).toBeLessThanOrEqual(880);
  });

  it("never returns a zero-sized or oversize rect", () => {
    const display: OverlayDisplay = {
      bounds: { x: 0, y: 0, width: 1920, height: 1080 },
      scaleFactor: 2,
    };

    const tiny = normalizeOverlayRect({ x: 10, y: 10, width: 0, height: 0 }, display, "physical");
    expect(tiny.width).toBe(MIN_OVERLAY_SIZE);
    expect(tiny.height).toBe(MIN_OVERLAY_SIZE);

    const huge = normalizeOverlayRect(
      { x: 0, y: 0, width: 99_999, height: 99_999 },
      display,
      "dip",
    );
    expect(huge.width).toBe(1920);
    expect(huge.height).toBe(1080);
    expect(huge.x).toBe(0);
    expect(huge.y).toBe(0);
  });

  it("routes a physical-coordinate highlight onto the monitor it belongs to", () => {
    const harness = makeHarness({
      bounds: { x: 1920, y: 0, width: 1536, height: 864 },
      scaleFactor: 1.25,
    });

    const result = harness.controller.showHighlight({
      rect: { x: 2500, y: 500, width: 250, height: 125 },
      coordSpace: "physical",
    });

    // 2500 / 1.25 = 2000 DIP — inside the secondary display starting at 1920.
    expect(result.rect).toEqual({ x: 2000, y: 400, width: 200, height: 100 });
    expect(harness.window.bounds.at(-1)).toEqual(result.rect);
  });
});

// ---------------------------------------------------------------------------
// 5. Emergency stop
// ---------------------------------------------------------------------------

describe("human-in-the-loop emergency stop", () => {
  it("hides instantly and notifies subscribers on Escape", () => {
    const harness = makeHarness();
    const reasons: EmergencyStopReason[] = [];
    const unsubscribe = harness.controller.registerEmergencyStop((reason) => reasons.push(reason));

    harness.controller.showHighlight({ rect: { x: 0, y: 0, width: 200, height: 200 } });
    expect(harness.controller.isActive()).toBe(true);

    expect(harness.hotkeys.press("Escape")).toBe(true);

    expect(reasons).toEqual(["escape"]);
    expect(harness.window.isVisible()).toBe(false);
    expect(harness.timers.pendingCount).toBe(0);
    expect(harness.controller.isActive()).toBe(false);

    // Unsubscribed listeners stop receiving stops, but the hotkey still hides.
    unsubscribe();
    harness.controller.showHighlight({ rect: { x: 0, y: 0, width: 200, height: 200 } });
    harness.controller.triggerEmergencyStop("manual");
    expect(reasons).toEqual(["escape"]);
    expect(harness.window.isVisible()).toBe(false);
  });

  it("aborts automation when the pointer moves during a live highlight", () => {
    const harness = makeHarness();
    const reasons: EmergencyStopReason[] = [];
    harness.controller.registerEmergencyStop((reason) => reasons.push(reason));

    // Nothing live: pointer noise must be ignored (no spurious stops at idle).
    harness.movePointer();
    expect(reasons).toEqual([]);

    harness.controller.showHighlight({ rect: { x: 0, y: 0, width: 120, height: 60 } });
    harness.movePointer();

    expect(reasons).toEqual(["mouse_move"]);
    expect(harness.window.isVisible()).toBe(false);
    expect(harness.controller.isActive()).toBe(false);
    expect(harness.timers.pendingCount).toBe(0);
  });

  it("detaches the pointer hook when the overlay is cleared", () => {
    const harness = makeHarness();
    const reasons: EmergencyStopReason[] = [];
    harness.controller.registerEmergencyStop((reason) => reasons.push(reason));

    harness.controller.showHighlight({ rect: { x: 0, y: 0, width: 120, height: 60 } });
    harness.controller.clear();
    // The adapter dropped its handler on clear, so the late move is a no-op.
    harness.movePointer();

    expect(reasons).toEqual([]);
  });
});

// ---------------------------------------------------------------------------
// 6. Dispose
// ---------------------------------------------------------------------------

describe("dispose", () => {
  it("unregisters the hotkey, destroys the window and clears every timer", () => {
    const harness = makeHarness();
    harness.controller.showHighlight({ rect: { x: 0, y: 0, width: 80, height: 80 } });

    harness.controller.dispose();

    expect(harness.hotkeys.unregistered).toEqual(["Escape"]);
    expect(harness.hotkeys.registered.size).toBe(0);
    expect(harness.window.destroyed).toBe(true);
    expect(harness.window.isVisible()).toBe(false);
    expect(harness.timers.pendingCount).toBe(0);
    expect(harness.controller.isDisposed()).toBe(true);

    // Idempotent, and post-dispose requests are refused instead of re-creating
    // a window during shutdown.
    harness.controller.dispose();
    expect(harness.window.hidden).toBe(1);
    const after = harness.controller.showHighlight({ rect: { x: 0, y: 0, width: 80, height: 80 } });
    expect(after.shown).toBe(false);
    expect(after.blockedReason).toBe("disposed");
  });
});

// ---------------------------------------------------------------------------
// 7. Rendered highlight script (injection safety / display-local geometry)
// ---------------------------------------------------------------------------

describe("buildOverlayHighlightScript", () => {
  it("paints a display-local box and a JSON-encoded label", () => {
    const script = buildOverlayHighlightScript(
      { x: 40, y: 60, width: 200, height: 90 },
      "点击设置",
    );

    expect(script).toContain("__lunacOverlay.highlight(");
    expect(script).toContain('{"x":40,"y":60,"width":200,"height":90}');
    expect(script).toContain('"点击设置"');
    // Omitted label stays an empty string, never `undefined`.
    expect(buildOverlayHighlightScript({ x: 0, y: 0, width: 10, height: 10 })).toContain('""');
  });

  it("escapes a hostile label so it cannot break out of the literal", () => {
    const hostile = `"); alert('x'); //\\`;
    const script = buildOverlayHighlightScript({ x: 0, y: 0, width: 10, height: 10 }, hostile);

    expect(script).toContain(JSON.stringify(hostile));
    // The quote is escaped, so the payload stays inside the string literal.
    expect(script).toContain('\\"); alert(');
    expect(script.match(/alert/g)).toHaveLength(1);
    // Control characters (newlines / NUL) are folded into single spaces.
    expect(buildOverlayHighlightScript({ x: 0, y: 0, width: 10, height: 10 }, "a\n\u0000b")).toContain(
      '"a b"',
    );
  });

  it("normalizes non-finite geometry into a paintable box", () => {
    const script = buildOverlayHighlightScript(
      { x: Number.NaN, y: Number.POSITIVE_INFINITY, width: 0, height: -20 },
      "提示",
    );

    expect(script).toContain('{"x":0,"y":0,"width":1,"height":1}');
  });
});

// ---------------------------------------------------------------------------
// 8. Live highlight wiring
// ---------------------------------------------------------------------------

describe("live highlight drawing", () => {
  it("draws the highlight relative to its display origin", () => {
    const harness = makeHarness();
    harness.controller.showHighlight({
      rect: { x: 100, y: 120, width: 240, height: 80 },
      label: "下一步",
      display: { bounds: { x: 0, y: 0, width: 1920, height: 1040 }, scaleFactor: 1 },
    });

    const script = harness.window.scripts.at(-1) ?? "";
    expect(script).toContain('{"x":100,"y":120,"width":240,"height":80}');
    expect(script).toContain('"下一步"');
  });

  it("notifies every subscriber when a manual stop is broadcast", () => {
    const harness = makeHarness();
    const first: EmergencyStopReason[] = [];
    const second: EmergencyStopReason[] = [];
    harness.controller.registerEmergencyStop((reason) => first.push(reason));
    harness.controller.registerEmergencyStop((reason) => second.push(reason));

    harness.controller.showHighlight({ rect: { x: 0, y: 0, width: 60, height: 60 } });
    harness.controller.triggerEmergencyStop("manual");

    expect(first).toEqual(["manual"]);
    expect(second).toEqual(["manual"]);
    expect(harness.window.isVisible()).toBe(false);
    expect(harness.timers.pendingCount).toBe(0);
  });
});
