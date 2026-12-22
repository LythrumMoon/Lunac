/**
 * Phase 8 / Wave P8-0 — passive AI collaboration overlay foundation.
 *
 * Three building blocks, all unit-testable without a display:
 *
 * 1. `isPrivacyProtectedWindow()` — a blacklist gate. Frame capture and overlay
 *    annotation MUST skip anything it blocks (password managers, `.env` files,
 *    banking / payment pages, credential windows).
 * 2. `normalizeOverlayRect()` — multi-monitor DPI normalization. Physical pixels
 *    or DIP coordinates are converted and clamped into the target display so
 *    100% / 125% / 150% / 200% scaling and negative-origin secondary monitors
 *    never push the highlight off-screen.
 * 3. `CollabOverlayController` — a **zero-idle** overlay controller. The window
 *    is created lazily and stays hidden (0% GPU) until `showHighlight()` is
 *    called; every highlight auto-clears through a single timer, capped at
 *    `MAX_HIGHLIGHT_DURATION_MS`, so the transparent composition layer is always
 *    released. No polling loops anywhere — the emergency-stop pointer signal is
 *    pushed in from the host page / OS hook.
 *
 * Electron is only imported as a type here; the production factory pulls the
 * runtime values through `require("electron")` on first use so the module stays
 * importable from plain vitest.
 */

import type { BrowserWindow, BrowserWindowConstructorOptions } from "electron";

/** Ellipse-free, numeric-only geometry shared by every overlay entry point. */
export interface OverlayRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** Electron reports display `bounds` in DIP; `scaleFactor` is the DPI factor. */
export interface OverlayDisplay {
  bounds: OverlayRect;
  scaleFactor: number;
}

export type OverlayCoordSpace = "physical" | "dip";

/** Smallest highlight we ever paint, in DIP — a 0px box is invisible. */
export const MIN_OVERLAY_SIZE = 8;

/** Highlight lifetime budget: default and hard cap (never a stuck-on overlay). */
export const DEFAULT_HIGHLIGHT_DURATION_MS = 1800;
export const MAX_HIGHLIGHT_DURATION_MS = 8000;
export const MIN_HIGHLIGHT_DURATION_MS = 120;

/** Accelerator used for the human-in-the-loop emergency stop. */
export const EMERGENCY_STOP_ACCELERATOR = "Escape";

// ---------------------------------------------------------------------------
// 1. Privacy blacklist
// ---------------------------------------------------------------------------

export interface PrivacyWindowInfo {
  /** Process executable name (`Bitwarden.exe`, `1Password.exe`, …). */
  processName?: string;
  /** Foreground window title. */
  title?: string;
}

export interface PrivacyRule {
  /** Stable id reported back as `reason`. */
  id: string;
  /** Case-insensitive substrings matched against processName + title. */
  keywords: readonly string[];
}

export interface PrivacyVerdict {
  blocked: boolean;
  reason?: string;
}

/**
 * Built-in sensitive-window rules. Matching is case-insensitive against the
 * joined `processName` + `title` haystack.
 */
export const DEFAULT_PRIVACY_RULES: readonly PrivacyRule[] = [
  {
    id: "privacy:password-manager",
    keywords: ["1password", "keepass", "bitwarden", "enpass", "lastpass"],
  },
  {
    id: "privacy:env-file",
    keywords: [".env"],
  },
  {
    id: "privacy:banking-payment",
    keywords: ["alipay", "wechat pay", "paypal", "网银", "付款", "支付"],
  },
  {
    id: "privacy:credentials",
    keywords: ["id_rsa", "api key", "token", "secret"],
  },
];

/**
 * Returns `{ blocked: true, reason }` when the window is privacy protected.
 * Extra rules are appended after the built-ins so callers can extend the list
 * without losing the defaults.
 */
export function isPrivacyProtectedWindow(
  info: PrivacyWindowInfo | undefined,
  extraRules: readonly PrivacyRule[] = [],
): PrivacyVerdict {
  if (!info) {
    return { blocked: false };
  }
  const haystack = [info.processName ?? "", info.title ?? ""].join("\n").toLowerCase();
  if (!haystack.trim()) {
    return { blocked: false };
  }
  for (const rule of [...DEFAULT_PRIVACY_RULES, ...extraRules]) {
    for (const keyword of rule.keywords) {
      const needle = keyword.toLowerCase();
      if (needle && haystack.includes(needle)) {
        return { blocked: true, reason: rule.id };
      }
    }
  }
  return { blocked: false };
}

// ---------------------------------------------------------------------------
// 2. Multi-monitor DPI normalization
// ---------------------------------------------------------------------------

function finiteOr(value: number, fallback: number): number {
  return Number.isFinite(value) ? value : fallback;
}

function clampNumber(value: number, min: number, max: number): number {
  if (max < min) {
    return min;
  }
  return Math.min(Math.max(value, min), max);
}

/**
 * Converts `rect` (physical pixels or DIP) into display DIP and clamps it into
 * the display's visible bounds. Width/height never drop below
 * `MIN_OVERLAY_SIZE` (unless the display itself is smaller) and the result can
 * never cross the display edges — including negative-origin secondary screens.
 */
export function normalizeOverlayRect(
  rect: OverlayRect,
  display: OverlayDisplay,
  coordSpace: OverlayCoordSpace = "dip",
): OverlayRect {
  const bounds: OverlayRect = {
    x: Math.round(finiteOr(display.bounds?.x, 0)),
    y: Math.round(finiteOr(display.bounds?.y, 0)),
    width: Math.max(1, Math.round(finiteOr(display.bounds?.width, 0))),
    height: Math.max(1, Math.round(finiteOr(display.bounds?.height, 0))),
  };
  const rawScale = finiteOr(display.scaleFactor, 1);
  const scale = coordSpace === "physical" && rawScale > 0 ? rawScale : 1;

  const x = Math.round(finiteOr(rect?.x, 0) / scale);
  const y = Math.round(finiteOr(rect?.y, 0) / scale);
  const width = Math.round(finiteOr(rect?.width, 0) / scale);
  const height = Math.round(finiteOr(rect?.height, 0) / scale);

  const minWidth = Math.min(MIN_OVERLAY_SIZE, bounds.width);
  const minHeight = Math.min(MIN_OVERLAY_SIZE, bounds.height);
  const clampedWidth = clampNumber(width, minWidth, bounds.width);
  const clampedHeight = clampNumber(height, minHeight, bounds.height);

  const maxX = bounds.x + bounds.width - clampedWidth;
  const maxY = bounds.y + bounds.height - clampedHeight;

  return {
    x: clampNumber(x, bounds.x, maxX),
    y: clampNumber(y, bounds.y, maxY),
    width: clampedWidth,
    height: clampedHeight,
  };
}

/** Clamps a requested highlight duration into the supported window. */
export function clampHighlightDuration(durationMs?: number): number {
  if (durationMs === undefined || !Number.isFinite(durationMs)) {
    return DEFAULT_HIGHLIGHT_DURATION_MS;
  }
  const rounded = Math.round(durationMs);
  return clampNumber(rounded, MIN_HIGHLIGHT_DURATION_MS, MAX_HIGHLIGHT_DURATION_MS);
}

// ---------------------------------------------------------------------------
// 3. Zero-idle overlay controller
// ---------------------------------------------------------------------------

export type EmergencyStopReason = "escape" | "mouse_move" | "manual";

export type EmergencyStopListener = (reason: EmergencyStopReason) => void;

/** The subset of a transparent `BrowserWindow` the controller drives. */
export interface OverlayWindowLike {
  showInactive(): void;
  hide(): void;
  destroy(): void;
  isDestroyed(): boolean;
  isVisible(): boolean;
  setIgnoreMouseEvents(ignore: boolean, options?: { forward?: boolean }): void;
  setAlwaysOnTop(alwaysOnTop: boolean): void;
  setBounds(bounds: OverlayRect): void;
  /**
   * Optional: top-left of the overlay document in screen DIP. When the adapter
   * wraps the highlight in a compact window instead of a fullscreen surface, the
   * script coordinates must be relative to that window, not to the display.
   * Defaults to the target display origin.
   */
  documentOrigin?(): { x: number; y: number };
  /** Optional: paints the highlight label inside the overlay document. */
  executeJavaScript?(code: string): Promise<unknown> | void;
}

/** Controlled window dependency — production creates real windows lazily. */
export interface OverlayWindowAdapter {
  /** Display the highlight falls back to (bounds in DIP + scale factor). */
  primaryDisplay(): OverlayDisplay;
  /** Picks the display owning a point; falls back to `primaryDisplay()`. */
  displayAt?(x: number, y: number, coordSpace: OverlayCoordSpace): OverlayDisplay | undefined;
  /** Lazily creates the overlay window; the window starts hidden. */
  ensureWindow(): OverlayWindowLike;
  /**
   * Optional non-polling pointer hook. Fired when the cursor moves while an
   * overlay is live, which the controller turns into a `mouse_move` stop.
   */
  onPointerMove?(handler: () => void): () => void;
}

export interface TimerHandle {
  // Opaque handle: Node returns a Timeout, DOM returns a number.
}

export interface TimerAdapter {
  setTimeout(handler: () => void, ms: number): unknown;
  clearTimeout(handle: unknown): void;
}

export interface HotkeyAdapter {
  register(accelerator: string, handler: () => void): boolean;
  unregister(accelerator: string): void;
}

export const systemTimerAdapter: TimerAdapter = {
  setTimeout: (handler, ms) => {
    const handle = setTimeout(handler, ms);
    // Never keep the process alive just for a highlight timeout.
    if (typeof handle === "object" && handle && "unref" in handle) {
      (handle as { unref: () => void }).unref();
    }
    return handle;
  },
  clearTimeout: (handle) => clearTimeout(handle as ReturnType<typeof setTimeout>),
};

export interface HighlightRequest {
  rect: OverlayRect;
  /** Coordinate space of `rect`; defaults to `"dip"`. */
  coordSpace?: OverlayCoordSpace;
  /** Target display; resolved through the adapter when omitted. */
  display?: OverlayDisplay;
  /** Auto-clear delay in ms (default 1800, hard-capped at 8000). */
  durationMs?: number;
  /** Optional short label rendered next to the highlight frame. */
  label?: string;
  /** Foreground window behind the highlight, checked against the blacklist. */
  windowInfo?: PrivacyWindowInfo;
}

export interface HighlightResult {
  shown: boolean;
  /** Set when the request was refused (`privacy:*`, `disposed`). */
  blockedReason?: string;
  /** Normalized DIP rect actually handed to the window. */
  rect?: OverlayRect;
  /** Effective duration after clamping. */
  durationMs?: number;
}

export interface CollabOverlayDeps {
  window: OverlayWindowAdapter;
  timers?: TimerAdapter;
  hotkeys?: HotkeyAdapter;
  /** Extra privacy rules appended to the built-in blacklist. */
  privacyRules?: readonly PrivacyRule[];
}

export class CollabOverlayController {
  private readonly windows: OverlayWindowAdapter;
  private readonly timers: TimerAdapter;
  private readonly hotkeys?: HotkeyAdapter;
  private readonly privacyRules: readonly PrivacyRule[];
  private readonly stopListeners = new Set<EmergencyStopListener>();

  private overlay: OverlayWindowLike | null = null;
  private timer: unknown = null;
  private detachPointer: (() => void) | null = null;
  private renderKey: string | null = null;
  private visible = false;
  private emergencyArmed = false;
  private disposed = false;

  constructor(deps: CollabOverlayDeps) {
    this.windows = deps.window;
    this.timers = deps.timers ?? systemTimerAdapter;
    this.hotkeys = deps.hotkeys;
    this.privacyRules = deps.privacyRules ?? [];
    this.armEmergencyStop();
  }

  /** True while a highlight is on screen (and therefore using GPU compositing). */
  isActive(): boolean {
    return this.visible;
  }

  /** True once `dispose()` has run. */
  isDisposed(): boolean {
    return this.disposed;
  }

  /** Number of pending auto-clear timers (0 when idle — no idle work). */
  get pendingTimerCount(): number {
    return this.timer === null ? 0 : 1;
  }

  /**
   * Registers the human-in-the-loop emergency stop subscriber. Returns an
   * unsubscribe function.
   */
  registerEmergencyStop(listener: EmergencyStopListener): () => void {
    this.stopListeners.add(listener);
    return () => {
      this.stopListeners.delete(listener);
    };
  }

  /**
   * Shows a highlight frame. Refuses privacy-protected windows, normalizes the
   * rect into the target display, and always schedules the auto-clear that
   * hides the window again.
   */
  showHighlight(request: HighlightRequest): HighlightResult {
    if (this.disposed) {
      return { shown: false, blockedReason: "disposed" };
    }
    const verdict = isPrivacyProtectedWindow(request.windowInfo, this.privacyRules);
    if (verdict.blocked) {
      return { shown: false, blockedReason: verdict.reason ?? "privacy:protected" };
    }

    const coordSpace: OverlayCoordSpace = request.coordSpace ?? "dip";
    const display = this.resolveDisplay(request, coordSpace);
    const rect = normalizeOverlayRect(request.rect, display, coordSpace);
    const durationMs = clampHighlightDuration(request.durationMs);

    const window = this.windows.ensureWindow();
    this.overlay = window;

    // Coalesce repeat triggers for the identical highlight: the timer is reset
    // and the window is touched exactly once, so no extra composition work.
    const renderKey = `${rect.x},${rect.y},${rect.width},${rect.height}|${request.label ?? ""}`;
    if (this.renderKey !== renderKey || !this.visible) {
      window.setIgnoreMouseEvents(true);
      window.setAlwaysOnTop(true);
      window.setBounds(rect);
      // The document coordinates are relative to wherever the overlay window
      // actually sits: the display origin for a fullscreen surface, or the
      // compact padded box when the adapter wraps just the highlight.
      const origin = window.documentOrigin?.() ?? {
        x: Math.round(finiteOr(display.bounds?.x, 0)),
        y: Math.round(finiteOr(display.bounds?.y, 0)),
      };
      this.drawHighlight(
        window,
        {
          x: rect.x - Math.round(finiteOr(origin.x, 0)),
          y: rect.y - Math.round(finiteOr(origin.y, 0)),
          width: rect.width,
          height: rect.height,
        },
        request.label,
      );
      window.showInactive();
      this.renderKey = renderKey;
    }
    this.visible = true;

    this.armPointerStop();
    this.scheduleAutoClear(durationMs);

    return { shown: true, rect, durationMs };
  }

  /** Hides the overlay immediately and clears the pending timer. */
  clear(): void {
    this.cancelTimer();
    this.detachPointerStop();
    const window = this.overlay;
    this.visible = false;
    this.renderKey = null;
    if (window && !window.isDestroyed()) {
      window.hide();
    }
  }

  /**
   * Reports cursor movement. Called by the host page / OS hook while an overlay
   * is live; aborts automation instantly. Returns true when it stopped something.
   */
  notifyPointerMove(): boolean {
    if (!this.visible) {
      return false;
    }
    return this.triggerEmergencyStop("mouse_move");
  }

  /**
   * Millisecond-order emergency stop: hides the overlay, drops every timer and
   * notifies all subscribers so ComputerUse / pet automation halts immediately.
   */
  triggerEmergencyStop(reason: EmergencyStopReason): boolean {
    const wasActive = this.visible;
    this.clear();
    for (const listener of [...this.stopListeners]) {
      listener(reason);
    }
    return wasActive;
  }

  /** Unregisters hotkeys and destroys the overlay window. Idempotent. */
  dispose(): void {
    if (this.disposed) {
      return;
    }
    this.disposed = true;
    this.cancelTimer();
    this.detachPointerStop();
    if (this.hotkeys && this.emergencyArmed) {
      this.hotkeys.unregister(EMERGENCY_STOP_ACCELERATOR);
    }
    this.emergencyArmed = false;
    const window = this.overlay;
    this.overlay = null;
    this.visible = false;
    this.renderKey = null;
    if (window && !window.isDestroyed()) {
      window.hide();
      window.destroy();
    }
    this.stopListeners.clear();
  }

  private resolveDisplay(request: HighlightRequest, coordSpace: OverlayCoordSpace): OverlayDisplay {
    if (request.display) {
      return request.display;
    }
    const located = this.windows.displayAt?.(request.rect?.x ?? 0, request.rect?.y ?? 0, coordSpace);
    return located ?? this.windows.primaryDisplay();
  }

  private drawHighlight(
    window: OverlayWindowLike,
    rect: OverlayHighlightRect,
    label?: string,
  ): void {
    if (typeof window.executeJavaScript !== "function") {
      return;
    }
    const result = window.executeJavaScript(buildOverlayHighlightScript(rect, label));
    if (result && typeof (result as Promise<unknown>).catch === "function") {
      (result as Promise<unknown>).catch(() => {
        // A destroyed renderer must never surface as an unhandled rejection.
      });
    }
  }

  private scheduleAutoClear(durationMs: number): void {
    this.cancelTimer();
    this.timer = this.timers.setTimeout(() => {
      this.timer = null;
      this.clear();
    }, durationMs);
  }

  private cancelTimer(): void {
    if (this.timer !== null) {
      this.timers.clearTimeout(this.timer);
      this.timer = null;
    }
  }

  private armEmergencyStop(): void {
    if (!this.hotkeys || this.emergencyArmed) {
      return;
    }
    this.hotkeys.register(EMERGENCY_STOP_ACCELERATOR, () => {
      this.triggerEmergencyStop("escape");
    });
    this.emergencyArmed = true;
  }

  private armPointerStop(): void {
    if (this.detachPointer || !this.windows.onPointerMove) {
      return;
    }
    this.detachPointer = this.windows.onPointerMove(() => {
      this.notifyPointerMove();
    });
  }

  private detachPointerStop(): void {
    if (!this.detachPointer) {
      return;
    }
    const detach = this.detachPointer;
    this.detachPointer = null;
    detach();
  }
}

// ---------------------------------------------------------------------------
// Electron production factory
// ---------------------------------------------------------------------------

/** One highlight box in display-local DIP; the renderer paints the whole window. */
export interface OverlayHighlightRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** Padding around the highlight box for the compact overlay window (DIP). */
export const OVERLAY_PAD_X = 16;
/** Extra room above the highlight so the label fits inside the window. */
export const OVERLAY_PAD_TOP = 36;
export const OVERLAY_PAD_BOTTOM = 16;

/**
 * The compact window box around a highlight, clamped into its display.
 *
 * Batch 20: the overlay window used to cover the whole display, which forced the
 * DWM to composite a fullscreen transparent surface over the transparent Live2D
 * pet window. Wrapping just the highlight (plus label padding) keeps the overlay
 * surface tiny and leaves the pet's own compositing alone.
 */
export function overlaySurfaceBounds(rect: OverlayRect, display: OverlayRect): OverlayRect {
  const dx = Math.round(finiteOr(display?.x, 0));
  const dy = Math.round(finiteOr(display?.y, 0));
  const dw = Math.max(1, Math.round(finiteOr(display?.width, 1)));
  const dh = Math.max(1, Math.round(finiteOr(display?.height, 1)));

  const rx = Math.round(finiteOr(rect?.x, dx));
  const ry = Math.round(finiteOr(rect?.y, dy));
  const rw = Math.max(1, Math.round(finiteOr(rect?.width, 1)));
  const rh = Math.max(1, Math.round(finiteOr(rect?.height, 1)));

  const left = Math.min(Math.max(rx - OVERLAY_PAD_X, dx), dx + dw);
  const top = Math.min(Math.max(ry - OVERLAY_PAD_TOP, dy), dy + dh);
  const right = Math.max(Math.min(rx + rw + OVERLAY_PAD_X, dx + dw), left);
  const bottom = Math.max(Math.min(ry + rh + OVERLAY_PAD_BOTTOM, dy + dh), top);

  return { x: left, y: top, width: Math.max(1, right - left), height: Math.max(1, bottom - top) };
}

/**
 * Builds the one-shot script that moves the highlight box inside the overlay
 * document. Every value is numeric-normalized and the label is JSON-encoded, so
 * a hostile label can never break out of the literal (no injection).
 */
export function buildOverlayHighlightScript(
  rect: OverlayHighlightRect,
  label?: string,
): string {
  const box = {
    x: Math.round(finiteOr(rect?.x, 0)),
    y: Math.round(finiteOr(rect?.y, 0)),
    width: Math.max(1, Math.round(finiteOr(rect?.width, 1))),
    height: Math.max(1, Math.round(finiteOr(rect?.height, 1))),
  };
  const safeLabel = (label ?? "").replace(/[\u0000-\u001f\u007f]+/g, " ").slice(0, 120);
  return `window.__lunacOverlay&&window.__lunacOverlay.highlight(${JSON.stringify(box)},${JSON.stringify(safeLabel)});`;
}

export interface ElectronOverlayAdapterOptions {
  /** Pre-existing window (tests / reuse); when omitted one is created lazily. */
  window?: OverlayWindowLike;
  /** Subscribes to pointer movement while a highlight is live (no polling). */
  onPointerMove?(handler: () => void): () => void;
}

interface ElectronDisplayLike {
  bounds: OverlayRect;
  scaleFactor: number;
}

function toOverlayDisplay(display: ElectronDisplayLike): OverlayDisplay {
  return { bounds: display.bounds, scaleFactor: display.scaleFactor };
}

/**
 * The overlay document. Colors come from CSS system keywords / `currentColor`
 * only — no hardcoded theme or rgb values (docs/forbidden.md §禁用 2 #17/#19).
 */
function overlayDocumentHtml(): string {
  return [
    "<!doctype html>",
    '<html><head><meta charset="utf-8"/>',
    "<style>",
    ":root{--overlay-accent:AccentColor;--overlay-ink:CanvasText;",
    "--overlay-surface:Canvas;--overlay-radius:8px;}",
    "html,body{margin:0;padding:0;width:100%;height:100%;background:transparent;",
    "color:var(--overlay-ink);",
    "font:12px/1.4 system-ui,sans-serif;overflow:hidden;}",
    "#frame{position:absolute;box-sizing:border-box;border:2px solid var(--overlay-accent);",
    "border-radius:var(--overlay-radius);",
    "box-shadow:0 0 0 3px color-mix(in srgb,var(--overlay-accent) 22%,transparent);",
    "opacity:0;transition:opacity 120ms ease-out;}",
    "#frame[data-on=\"true\"]{opacity:1;}",
    "#label{position:absolute;padding:2px 8px;border-radius:4px;max-width:240px;",
    "overflow:hidden;text-overflow:ellipsis;white-space:nowrap;",
    "background:var(--overlay-surface);color:var(--overlay-ink);",
    "border:1px solid color-mix(in srgb,var(--overlay-accent) 40%,transparent);}",
    "#label:empty{display:none;}",
    "</style>",
    "<script>",
    "window.__lunacOverlay={highlight:function(box,label){",
    'var frame=document.getElementById("frame");',
    'var tag=document.getElementById("label");',
    "if(!frame||!tag||!box){return false;}",
    'frame.style.left=(box.x||0)+"px";frame.style.top=(box.y||0)+"px";',
    'frame.style.width=(box.width||1)+"px";frame.style.height=(box.height||1)+"px";',
    'frame.setAttribute("data-on","true");',
    'tag.textContent=typeof label==="string"?label:"";',
    "var top=(box.y||0)-(tag.offsetHeight||18)-6;",
    'if(top<0){top=(box.y||0)+(box.height||0)+6;}',
    'tag.style.left=(box.x||0)+"px";tag.style.top=top+"px";',
    "return true;",
    "},clear:function(){",
    'var frame=document.getElementById("frame");',
    'var tag=document.getElementById("label");',
    'if(frame){frame.setAttribute("data-on","false");}',
    'if(tag){tag.textContent="";}',
    "return true;",
    "}};",
    "</script></head>",
    '<body><div id="frame"></div><div id="label"></div></body></html>',
  ].join("");
}

function electronOverlayWindowOptions(): BrowserWindowConstructorOptions {
  return {
    transparent: true,
    frame: false,
    show: false,
    skipTaskbar: true,
    focusable: false,
    alwaysOnTop: true,
    resizable: false,
    movable: false,
    minimizable: false,
    maximizable: false,
    fullscreenable: false,
    hasShadow: false,
    webPreferences: {
      sandbox: true,
      contextIsolation: true,
      nodeIntegration: false,
    },
  };
}

/**
 * Builds the Electron-backed adapter. Nothing is created until the first
 * `ensureWindow()`, so wiring the controller at boot costs 0 GPU and 0 windows.
 */
export function createElectronOverlayAdapter(
  options: ElectronOverlayAdapterOptions = {},
): OverlayWindowAdapter {
  let window: OverlayWindowLike | null = options.window ?? null;
  // The window is only ever repainted while a highlight is live; once it is
  // hidden again there is nothing left to composite (0% GPU at idle).
  const loadDocument = (created: BrowserWindow): void => {
    void created
      .loadURL(`data:text/html;charset=utf-8,${encodeURIComponent(overlayDocumentHtml())}`)
      .catch(() => {
        // A dying window must never surface as an unhandled rejection.
      });
  };

  return {
    primaryDisplay(): OverlayDisplay {
      const electron = require("electron") as typeof import("electron");
      return toOverlayDisplay(electron.screen.getPrimaryDisplay());
    },
    displayAt(x: number, y: number, coordSpace: OverlayCoordSpace): OverlayDisplay | undefined {
      const electron = require("electron") as typeof import("electron");
      const primary = electron.screen.getPrimaryDisplay();
      const scale = coordSpace === "physical" && primary.scaleFactor > 0 ? primary.scaleFactor : 1;
      const display = electron.screen.getDisplayNearestPoint({
        x: Math.round(finiteOr(x, 0) / scale),
        y: Math.round(finiteOr(y, 0) / scale),
      });
      return toOverlayDisplay(display);
    },
    ensureWindow(): OverlayWindowLike {
      if (window && !window.isDestroyed()) {
        return window;
      }
      const electron = require("electron") as typeof import("electron");
      const created: BrowserWindow = new electron.BrowserWindow(electronOverlayWindowOptions());
      created.setIgnoreMouseEvents(true, { forward: true });
      // Batch 20: `floating` instead of `screen-saver`. The `screen-saver` level
      // forces the DWM to re-composite every transparent window above it, which
      // makes the transparent Live2D WebGL pet window flicker / go opaque.
      created.setAlwaysOnTop(true, "floating");
      created.setVisibleOnAllWorkspaces(true, { visibleOnFullScreen: true });
      // Batch A：文档还没加载完就 `showInactive()` / `setBounds()` 会抢在首帧
      // 前面，同步抢占透明 WebGL 桌宠窗的 DWM 合成，表现为桌宠闪退。
      // 就绪前的调用先排队，等 `did-finish-load` 之后再用 `setImmediate` 跑。
      let docReady = false;
      let pendingShow = false;
      let pendingBounds: OverlayRect | null = null;
      const flushPending = (): void => {
        if (created.isDestroyed()) {
          return;
        }
        if (pendingBounds) {
          const queued = pendingBounds;
          pendingBounds = null;
          created.setBounds(queued);
        }
        if (pendingShow) {
          pendingShow = false;
          created.showInactive();
        }
      };
      if (typeof created.webContents?.once === "function") {
        created.webContents.once("did-finish-load", () => {
          docReady = true;
          if (pendingShow || pendingBounds) {
            setImmediate(flushPending);
          }
        });
      } else {
        docReady = true;
      }
      loadDocument(created);
      /** Screen DIP origin of the overlay document (set by the last `setBounds`). */
      let documentOriginX = 0;
      let documentOriginY = 0;
      window = {
        showInactive: () => {
          if (!docReady) {
            pendingShow = true;
            return;
          }
          setImmediate(() => {
            if (!created.isDestroyed()) {
              created.showInactive();
            }
          });
        },
        hide: () => {
          // Blank the frame before hiding so a stale box never flashes back.
          if (!created.isDestroyed()) {
            void created.webContents
              .executeJavaScript("window.__lunacOverlay&&window.__lunacOverlay.clear();")
              .catch(() => {
                // A renderer gone during shutdown is not an error worth logging.
              });
          }
          created.hide();
        },
        destroy: () => created.destroy(),
        isDestroyed: () => created.isDestroyed(),
        isVisible: () => created.isVisible(),
        setIgnoreMouseEvents: (ignore, opts) => created.setIgnoreMouseEvents(ignore, opts),
        setAlwaysOnTop: (flag) => created.setAlwaysOnTop(flag, "floating"),
        documentOrigin: () => ({ x: documentOriginX, y: documentOriginY }),
        // Batch 20: a compact padded box around the highlight instead of a
        // fullscreen surface. A display-sized transparent surface sits on top of
        // the desktop and disrupts the Live2D pet window's compositing; a small
        // box only covers what it paints, and its extra padding leaves room for
        // the label above the highlight.
        setBounds: (bounds) => {
          const matches = electron.screen.getAllDisplays().filter((candidate) => {
            const box = candidate.bounds;
            return (
              bounds.x >= box.x &&
              bounds.y >= box.y &&
              bounds.x + bounds.width <= box.x + box.width &&
              bounds.y + bounds.height <= box.y + box.height
            );
          });
          // Pick the tightest display that still contains the highlight, so a
          // highlight straddling two monitors stays on the smaller one.
          const display =
            matches.sort(
              (a, b) => a.bounds.width * a.bounds.height - b.bounds.width * b.bounds.height,
            )[0] ?? electron.screen.getPrimaryDisplay();
          const surface = overlaySurfaceBounds(bounds, display.bounds);
          documentOriginX = surface.x;
          documentOriginY = surface.y;
          if (!docReady) {
            pendingBounds = surface;
            return;
          }
          setImmediate(() => {
            if (!created.isDestroyed()) {
              created.setBounds(surface);
            }
          });
        },
        executeJavaScript: (code) => {
          if (created.isDestroyed()) {
            return Promise.resolve(undefined);
          }
          // Batch A：文档未就绪时跑脚本必定拿不到 `__lunacOverlay`，等就绪后再跑。
          if (!docReady) {
            return new Promise((resolve) => {
              const run = (): void => {
                if (created.isDestroyed()) {
                  resolve(undefined);
                  return;
                }
                setImmediate(() => {
                  if (created.isDestroyed()) {
                    resolve(undefined);
                    return;
                  }
                  Promise.resolve(created.webContents.executeJavaScript(code)).then(
                    (value) => resolve(value),
                    () => resolve(undefined),
                  );
                });
              };
              if (typeof created.webContents?.once === "function") {
                created.webContents.once("did-finish-load", run);
              } else {
                run();
              }
            });
          }
          return created.webContents.executeJavaScript(code);
        },
      };
      return window;
    },
    onPointerMove: options.onPointerMove,
  };
}

/** Convenience: Electron adapter + `globalShortcut` hotkeys for Esc. */
export function createElectronCollabOverlayController(
  options: ElectronOverlayAdapterOptions = {},
): CollabOverlayController {
  const hotkeys: HotkeyAdapter = {
    register: (accelerator, handler) => {
      const electron = require("electron") as typeof import("electron");
      return electron.globalShortcut.register(accelerator, handler);
    },
    unregister: (accelerator) => {
      const electron = require("electron") as typeof import("electron");
      electron.globalShortcut.unregister(accelerator);
    },
  };
  return new CollabOverlayController({
    window: createElectronOverlayAdapter(options),
    timers: systemTimerAdapter,
    hotkeys,
  });
}
