/**
 * Transparent click-through desktop pet window (EM-17).
 *
 * Loads the existing `pet/host.html` + Live2D directly in an Electron
 * BrowserWindow. No WebView2: the same window works on Windows and Linux.
 *
 * The Electron dependency is injected through `PetWindowFactory`, so the pure
 * options/position/controller logic is unit-testable without a display.
 */

import fs from "node:fs";
import path from "node:path";

import type { BrowserWindow, BrowserWindowConstructorOptions } from "electron";

export interface PetWindowConfig {
  winW?: number;
  winH?: number;
  /** Top-left of the window (physical px); written back after a drag. */
  winX?: number;
  winY?: number;
  clickThrough?: boolean;
  topmost?: boolean;
  visible?: boolean;
  offsetX?: number;
  offsetY?: number;
  /** Live2D model name forwarded to `pet/host.html`. */
  model?: string;
  /** Static image the host page falls back to when no Live2D model is set. */
  image?: string;
  /** Live2D uniform scale (0.4–8); applied in place on the live window. */
  scale?: number;
  /** Live2D model rotation in degrees (-180–180). */
  rotation?: number;
  /** Pet V5：正在循环播放的动作 / 动作链 ID（跨端记忆，冷启动自动续播）。 */
  activeLoopMotionId?: string;
  activeLoopChainId?: string;
  /** Live2D parameters to write once (`{ ParamMouthOpenY: 0.8 }`). */
  params?: Record<string, number>;
  /** Derived model data from the daemon (`config_with_extra_motions`). */
  extraMotions?: unknown[];
  extraExpressions?: unknown[];
  pinnedParams?: unknown[];
  idleMotions?: unknown[];
  motionList?: unknown[];
  hotkeys?: unknown[];
  chains?: unknown[] | Record<string, unknown>;
  motionChains?: Record<string, unknown>;
  paramAliases?: Record<string, unknown>;
  debugPins?: Record<string, unknown>;
  expressions?: Record<string, unknown>;
}

export interface PetWindowBounds {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface WorkArea {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface PetWindowLike {
  loadFile(file: string): Promise<void> | void;
  /**
   * Loads the daemon-served pet host page
   * (`http://127.0.0.1:<port>/api/pet/host.html?token=...`). Optional so a
   * minimal fake / older window object stays valid; the controller falls back
   * to `loadFile(hostPath)` when it is missing.
   */
  loadURL?(url: string): Promise<void> | void;
  /** Runs in the pet page; used to push the config after the page loads. */
  executeJavaScript?(code: string): Promise<unknown> | void;
  show(): void;
  hide(): void;
  destroy(): void;
  isDestroyed(): boolean;
  isVisible(): boolean;
  setIgnoreMouseEvents(ignore: boolean, options?: { forward?: boolean }): void;
  setAlwaysOnTop(alwaysOnTop: boolean): void;
  setBounds(bounds: PetWindowBounds): void;
  /** Current window bounds; used by drag / resize to compute the next rect. */
  getBounds?(): PetWindowBounds;
  on(event: "closed", listener: () => void): void;
  /** Fired once the loaded document is ready; optional for the same reason. */
  once?(event: "ready-to-show" | "did-finish-load", listener: () => void): void;
  /** Brings the transparent window to the foreground (chatbar focus). */
  focus?(): void;
  /**
   * Batch A：渲染进程崩溃监护需要 `webContents` 的事件通道。两者都是可选的，
   * 单测里的最小 fake window 不提供时监护直接跳过。
   */
  webContents?: {
    on(event: "render-process-gone", listener: (event: unknown, details?: { reason?: string }) => void): void;
    reload?(): void;
  };
  reload?(): void;
}

/** Console → live display message (`play-motion` / `play-chain` / `chat-open` / `say`). */
export interface PetDispatchMessage {
  type: string;
  /** Motion / chain id; falls back to the display name in the live page. */
  id?: string;
  /** Batch 21: bubble body for `{ type: "say" }` (proactive test). */
  text?: string;
  /**
   * Pet V5 切片 4: full UI skin object for `{ type: "ui-skin-updated" }`.
   * Optional — the page falls back to parsing `text` (JSON) or re-reading
   * `GET /api/pet/ui-skin` when the field is missing.
   */
  skin?: unknown;
}

export type PetWindowFactory = (
  options: BrowserWindowConstructorOptions,
) => PetWindowLike;

/**
 * Adapts a real Electron `BrowserWindow` to `PetWindowLike`.
 *
 * `BrowserWindow` itself has no `executeJavaScript` (that lives on
 * `webContents`) and never emits `did-finish-load` (also a `webContents`
 * event). Passing the raw window through made every config push return false
 * and every post-load callback never fire, so the display window opened with
 * no model applied. Delegate those two members to `webContents`.
 */
export function adaptPetBrowserWindow(window: BrowserWindow): PetWindowLike {
  return {
    loadFile: (file) => window.loadFile(file),
    loadURL: (url) => window.loadURL(url),
    executeJavaScript: (code) => window.webContents.executeJavaScript(code),
    show: () => window.show(),
    hide: () => window.hide(),
    destroy: () => window.destroy(),
    isDestroyed: () => window.isDestroyed(),
    isVisible: () => window.isVisible(),
    setIgnoreMouseEvents: (ignore, options) => window.setIgnoreMouseEvents(ignore, options),
    // X1：`screen-saver` 层级才能压在其他应用的全屏窗口之上，普通 `alwaysOnTop` 会被全屏顶掉。
    setAlwaysOnTop: (alwaysOnTop) =>
      window.setAlwaysOnTop(alwaysOnTop, alwaysOnTop ? "screen-saver" : "normal"),
    setBounds: (bounds) => window.setBounds(bounds),
    getBounds: () => window.getBounds(),
    on: (event, listener) => {
      window.on(event, listener);
    },
    once: (event, listener) => {
      if (event === "did-finish-load") {
        window.webContents.once("did-finish-load", listener);
      } else {
        window.once(event, listener);
      }
    },
    focus: () => {
      window.focus();
    },
    webContents: {
      on: (event, listener) => {
        if (event === "render-process-gone") {
          window.webContents.on("render-process-gone", listener as never);
        }
      },
      reload: () => {
        if (!window.isDestroyed()) {
          window.webContents.reload();
        }
      },
    },
    reload: () => {
      if (!window.isDestroyed()) {
        window.webContents.reload();
      }
    },
  };
}

export const PET_WINDOW_MARGIN = 24;

/** Batch 20：气泡最大高度（与 `pet/host.html` 的 `#bubble{max-height}` 同值）。 */
export const BUBBLE_MAX_HEIGHT = 260;
/** 气泡与形象之间的间隙。 */
const BUBBLE_GAP = 8;
/** 小于这个高度差就不重设窗口 bounds，避免逐字打字时反复 reflow。 */
const BUBBLE_RESIZE_MIN_DELTA = 4;
/**
 * Batch A：气泡高度回调来自 `console-message`，同步调 `setBounds()` 会在包围盒
 * 还没算完时打断渲染进程；改成防抖 80ms 再动窗口，阈值同时抬到 12px。
 */
const BUBBLE_RESIZE_DEBOUNCE_MS = 80;
const BUBBLE_RESIZE_MIN_DELTA_STABLE = Math.max(BUBBLE_RESIZE_MIN_DELTA, 12);
/** 渲染进程崩溃后最多自动重载几次，避免崩溃循环打死主进程。 */
const MAX_RENDER_GONE_RELOADS = 2;
/** 一次崩溃自愈后撑过这段时间，就把崩溃计数清零（只挡连续崩溃循环）。 */
const RENDER_GONE_RELOAD_WINDOW_MS = 60_000;

export function positionPetWindow(
  config: PetWindowConfig,
  workArea: WorkArea,
): PetWindowBounds {
  const width = Math.max(80, config.winW ?? 320);
  const height = Math.max(80, config.winH ?? 510);
  const anchorX = config.winX;
  const anchorY = config.winY;
  return {
    x:
      typeof anchorX === "number" && Number.isFinite(anchorX)
        ? Math.round(anchorX)
        : Math.round(
            workArea.x + workArea.width - width - PET_WINDOW_MARGIN + (config.offsetX ?? 0),
          ),
    y:
      typeof anchorY === "number" && Number.isFinite(anchorY)
        ? Math.round(anchorY)
        : Math.round(
            workArea.y + workArea.height - height - PET_WINDOW_MARGIN + (config.offsetY ?? 0),
          ),
    width,
    height,
  };
}

export function petWindowOptions(
  config: PetWindowConfig,
  preload: string,
  bounds: PetWindowBounds,
): BrowserWindowConstructorOptions {
  return {
    ...bounds,
    show: false,
    frame: false,
    transparent: true,
    backgroundColor: "#00000000",
    resizable: false,
    hasShadow: false,
    skipTaskbar: true,
    alwaysOnTop: config.topmost !== false,
    focusable: config.clickThrough !== true,
    webPreferences: {
      preload,
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: false,
      backgroundThrottling: false,
      // Same switch `WindowPool` uses: the preload reports
      // `window.lunac.windowKind === "pet"` for the display window.
      additionalArguments: ["--lunac-window-kind=pet"],
    },
  };
}

export function resolvePetHostPath(
  appPath: string,
  resourcesPath = "",
  exists: (candidate: string) => boolean = fs.existsSync,
): string | null {
  const candidates = [
    path.resolve(appPath, "../resource-hub/pet/host.html"),
    path.resolve(appPath, "../crates/lunac-core/src/pet/host.html"),
    path.resolve(appPath, "../pet/host.html"),
    path.resolve(appPath, "pet/host.html"),
    resourcesPath ? path.join(resourcesPath, "pet", "host.html") : "",
  ].filter(Boolean);
  return candidates.find((candidate) => exists(candidate)) ?? null;
}

export interface PetWindowControllerOptions {
  createWindow: PetWindowFactory;
  hostPath: string;
  preload: string;
  workArea: WorkArea;
  initialConfig?: PetWindowConfig;
  onClosed?: () => void;
  /**
   * Called with the window object right after it is created, before the first
   * `loadFile` / `loadURL`. `index.ts` uses it to mark the window as the pet
   * display so the preload reports `kind: "pet"`.
   */
  configureWindow?: (window: PetWindowLike) => void;
  /** Host-side actions the page asked for (`context-menu`, geometry commit). */
  onHostAction?: (action: PetHostAction) => void;
}

/** Incremental (no model reload) updates pushed into the live pet page. */
export type PetIncrementalKind = "setTransform" | "setParam" | "updateHotkeys" | "updateMotions";

export interface PetHostAction {
  type:
    | "context-menu"
    | "bounds-commit"
    | "transform-commit"
    | "voice-request"
    | "voice-download"
    | "open-console"
    | "chat-open"
    | "skydive-look-screen"
    | "voice-mute-toggle"
    | "hide-pet";
  bounds?: PetWindowBounds;
  action?: string;
  payload?: Record<string, unknown>;
}

/**
 * Owns one pet BrowserWindow. Click-through is applied with
 * `setIgnoreMouseEvents(true, { forward: true })`; the Pet Console is the only
 * place that can turn it off, which is why the pet itself never needs a click.
 */
export class PetWindowController {
  private readonly createWindow: PetWindowFactory;
  private readonly hostPath: string;
  private readonly preload: string;
  private workArea: WorkArea;
  private readonly onClosed?: () => void;
  private readonly configureWindow?: (window: PetWindowLike) => void;
  private readonly onHostAction?: (action: PetHostAction) => void;
  private window: PetWindowLike | null = null;
  private config: PetWindowConfig;
  private pendingLoadUrl: string | null = null;
  /** B-PET-3: chatbar mode flips click-through off until the bar closes. */
  private chatOpen = false;
  /** Slice P1: 环形菜单展开期间同样不接受穿透，松开 Alt 后仍可点到 6 枚菜单键。 */
  private radialOpen = false;
  /** Click-through bypass while Alt is held (Alt + right click opens the menu). */
  private altBypass = false;
  /** Batch 11: debounce timer for the post-show canvas rebind. */
  private rebindTimer: ReturnType<typeof setTimeout> | null = null;
  /** Batch A: debounce timer for the bubble-height driven `setBounds`. */
  private bubbleResizeTimer: ReturnType<typeof setTimeout> | null = null;
  /** Batch A: pending bubble height while the debounce timer runs. */
  private pendingBubbleHeight: number | null = null;
  /** Batch A: how many times we already reloaded after `render-process-gone`. */
  private renderGoneReloads = 0;
  /** Batch A+: pending "page stayed healthy after a crash reload" timer. */
  private renderGoneResetTimer: ReturnType<typeof setTimeout> | null = null;
  /** Last daemon URL loaded into the window; reused when rebuilding after a crash. */
  private lastLoadUrl: string | null = null;
  /** Batch A: set while `close()` is tearing the window down (no auto reload). */
  private closing = false;
  /** Last visibility this controller pushed; hidden → shown triggers a rebind. */
  private shown = false;
  /** Debounce window for the re-show rebind; one value, never repeated. */
  static readonly REBIND_DEBOUNCE_MS = 320;

  constructor(options: PetWindowControllerOptions) {
    this.createWindow = options.createWindow;
    this.hostPath = options.hostPath;
    this.preload = options.preload;
    this.workArea = options.workArea;
    this.onClosed = options.onClosed;
    this.configureWindow = options.configureWindow;
    this.onHostAction = options.onHostAction;
    this.config = { ...options.initialConfig };
  }

  get isOpen(): boolean {
    return this.window !== null && !this.window.isDestroyed();
  }

  get currentConfig(): PetWindowConfig {
    return { ...this.config };
  }

  /**
   * 当前显示窗的真实位置尺寸（物理像素）；窗口没开时为 `null`。
   * 隐藏 / 退出前用它抓一份权威快照，重新显示时才能原样还原。
   */
  currentBounds(): PetWindowBounds | null {
    const window = this.window;
    if (!window || window.isDestroyed() || typeof window.getBounds !== "function") {
      return null;
    }
    return window.getBounds();
  }

  /**
   * Batch 11：show / hide 的唯一出口（并按「隐藏 → 显示」排一次防抖重绑定）。
   *
   * 隐藏期间页面的 WebGL 循环被挂起，上下文可能已经丢失，或上一次
   * `applyModel` 还在 await（引擎 / 模型没加载完）。不补这一下，窗口明明显示着
   * （右键菜单能弹），画布却是空白。只有真的从隐藏态恢复才重绑，连续 show
   * 不会反复重挂导致闪烁。
   */
  private applyVisibility(window: PetWindowLike, visible: boolean, rebindOnShow = true): void {
    if (!visible) {
      this.shown = false;
      window.hide();
      this.cancelRebind();
      return;
    }
    const wasShown = this.shown;
    this.shown = true;
    window.show();
    // Batch 13：只有「已存在的窗口从隐藏态恢复」才补一次防抖重绑定。刚创建的
    // 窗口走 `did-finish-load` + 页面 `ready` 握手推配置，此刻再补一发
    // `rebindAfterShow()` 会打断首次 `applyModel`（双次重挂 → 黑色剪影）。
    if (!wasShown && rebindOnShow) {
      this.rebindAfterShow();
    }
  }

  /**
   * Batch 11：窗口显示（或从隐藏态恢复）后，把当前 `model3.json` 与位置缩放
   * 重新绑定一遍。防抖避免连续 show 时反复重挂导致闪烁。
   */
  rebindAfterShow(delayMs: number = PetWindowController.REBIND_DEBOUNCE_MS): boolean {
    const window = this.window;
    if (!window || window.isDestroyed() || typeof window.executeJavaScript !== "function") {
      return false;
    }
    if (this.rebindTimer !== null) {
      clearTimeout(this.rebindTimer);
      this.rebindTimer = null;
    }
    this.rebindTimer = setTimeout(() => {
      this.rebindTimer = null;
      this.pushRebind(window);
    }, Math.max(0, delayMs));
    return true;
  }

  /** One rebind push, no debounce; returns `false` when the page is not ready. */
  pushRebind(window: PetWindowLike | null = this.window): boolean {
    if (!window || window.isDestroyed() || typeof window.executeJavaScript !== "function") {
      return false;
    }
    const config = JSON.stringify(this.currentConfig).replace(/</g, "\\u003c");
    const code =
      `(function(){try{if(typeof window.__lunacPetRebind!=="function"){` +
      `if(typeof window.__lunacPetApplyConfig!=="function"){return false;}` +
      `window.__lunacPetApplyConfig(${config});return true;}` +
      `return window.__lunacPetRebind()!==false;}catch(e){return false;}})()`;
    return this.runScript(window, code);
  }

  /** Cancels a pending post-show rebind (window closed / destroyed). */
  private cancelRebind(): void {
    if (this.rebindTimer !== null) {
      clearTimeout(this.rebindTimer);
      this.rebindTimer = null;
    }
  }

  /**
   * `loadUrl` overrides the configured `hostPath`: when the daemon has a
   * handshake we stream `pet/host.html` straight from its HTTP server so the
   * Live2D model and the token-guarded assets stay in one place.
   */
  open(loadUrl?: string | null): PetWindowLike {
    if (loadUrl) {
      this.lastLoadUrl = loadUrl;
    }
    if (this.window && !this.window.isDestroyed()) {
      if (loadUrl && this.pendingLoadUrl !== loadUrl) {
        this.loadInto(this.window, loadUrl);
      }
      if (this.config.visible !== false) {
        this.applyVisibility(this.window, true);
      }
      return this.window;
    }
    const bounds = positionPetWindow(this.config, this.workArea);
    const window = this.createWindow(petWindowOptions(this.config, this.preload, bounds));
    // Batch A：`close()` 会把 `closing` 置 true 防止崩溃监护去重载正在销毁的窗；
    // 重新 `open()` 时必须把这两个一次性状态复位，否则新窗口崩溃后永远不会重载。
    this.closing = false;
    this.renderGoneReloads = 0;
    this.configureWindow?.(window);
    if (loadUrl && typeof window.loadURL === "function") {
      this.loadInto(window, loadUrl);
    } else {
      this.pendingLoadUrl = null;
      window.loadFile(this.hostPath);
    }
    window.on("closed", () => {
      // 只在关闭的确实是当前窗口时清引用：崩溃重建路径里旧窗的 closed
      // 可能晚于新窗创建到达，不能把新窗的引用抹成 null。
      if (this.window === window) {
        this.window = null;
      }
      this.onClosed?.();
    });
    this.watchRenderProcessGone(window);
    this.applyInteraction(window);
    this.window = window;
    if (this.config.visible !== false) {
      // 新建窗口先显示但不补重绑定：页面加载完后 `did-finish-load` 与 `ready`
      // 握手会把配置推下去，那一次 `applyModel` 就是首挂（Batch 13）。
      this.applyVisibility(window, true, false);
    }
    return window;
  }

  private loadInto(window: PetWindowLike, url: string): void {
    this.pendingLoadUrl = url;
    if (typeof window.loadURL === "function") {
      void window.loadURL(url);
      return;
    }
    window.loadFile(this.hostPath);
  }

  close(): void {
    this.cancelRebind();
    this.closing = true;
    if (this.renderGoneResetTimer !== null) {
      clearTimeout(this.renderGoneResetTimer);
      this.renderGoneResetTimer = null;
    }
    this.clearBubbleResizeTimer();
    this.shown = false;
    const window = this.window;
    this.window = null;
    if (window && !window.isDestroyed()) {
      window.destroy();
    }
  }

  toggle(): void {
    if (this.isOpen) {
      this.close();
    } else {
      this.open();
    }
  }

  updateConfig(patch: PetWindowConfig): PetWindowConfig {
    const previousModel = this.config.model ?? "";
    this.config = { ...this.config, ...patch };
    const window = this.window;
    if (window && !window.isDestroyed()) {
      const geometryChanged =
        patch.winW !== undefined ||
        patch.winH !== undefined ||
        patch.winX !== undefined ||
        patch.winY !== undefined ||
        patch.offsetX !== undefined ||
        patch.offsetY !== undefined ||
        this.config.model !== previousModel;
      if (geometryChanged) {
        window.setBounds(positionPetWindow(this.config, this.workArea));
      }
      window.setAlwaysOnTop(this.config.topmost !== false);
      this.applyInteraction(window);
      this.applyVisibility(window, this.config.visible !== false);
    }
    return this.currentConfig;
  }

  /**
   * Incremental page update (no model reload): the live Live2D model keeps its
   * mesh and state, so dragging debug sliders, scaling / rotating / offsetting
   * or adding a motion never flashes the window back to empty.
   */
  pushIncremental(
    kind: PetIncrementalKind,
    payload: unknown,
    window: PetWindowLike | null = this.window,
  ): boolean {
    if (!window || window.isDestroyed() || typeof window.executeJavaScript !== "function") {
      return false;
    }
    const kindJson = JSON.stringify(kind);
    const body = JSON.stringify(payload ?? null).replace(/</g, "\\u003c");
    const code =
      `(function(){try{if(typeof window.__lunacPetApplyIncremental==="function"){` +
      `return window.__lunacPetApplyIncremental(${kindJson},${body})!==false;}return false;}` +
      `catch(e){return false;}})()`;
    return this.runScript(window, code);
  }

  /** Live transform push (scale / rotation / offsetX / offsetY) without reload. */
  setTransform(patch: Partial<PetWindowConfig>): boolean {
    const next: PetWindowConfig = { ...this.config, ...patch };
    this.config = next;
    return this.pushIncremental("setTransform", {
      scale: next.scale,
      rotation: next.rotation,
      offsetX: next.offsetX,
      offsetY: next.offsetY,
    });
  }

  /** Live parameter push (debug sliders) without reload. */
  setParam(params: Record<string, number>): boolean {
    return this.pushIncremental("setParam", params);
  }

  /**
   * Slice B2：活体视线轻瞥。把归一化 `[0,1]` 的目标方向推给显示窗，页面在自己
   * 既有的每帧循环里叠加 1.8s 衰减的视线偏移（先瞥向目标 1.1s，再 0.7s 回正），
   * 不弹气泡、不新建 rAF 循环。窗体未打开 / 已销毁时静默忽略。
   */
  sendGlance(nx: number, ny: number): void {
    const window = this.window;
    if (!window || window.isDestroyed() || typeof window.executeJavaScript !== "function") {
      return;
    }
    const fx = Number.isFinite(nx) ? Math.min(1, Math.max(0, nx)) : 0.5;
    const fy = Number.isFinite(ny) ? Math.min(1, Math.max(0, ny)) : 0.5;
    const code =
      `(function(){try{if(typeof window.__lunacPetGlance!=="function"){return false;}` +
      `window.__lunacPetGlance(${fx},${fy});return true;}catch(e){return false;}})()`;
    this.runScript(window, code);
  }

  /** Hotkey table change push without reload. */
  updateHotkeys(hotkeys: unknown[]): boolean {
    this.config = { ...this.config, hotkeys };
    return this.pushIncremental("updateHotkeys", hotkeys);
  }

  /** Motion list change push without reload. */
  updateMotions(motions: unknown[]): boolean {
    this.config = { ...this.config, extraMotions: motions };
    return this.pushIncremental("updateMotions", motions);
  }

  /**
   * Alt is held / released on the page while `clickThrough` is on: temporarily
   * stop ignoring mouse events so `Alt + right click` can open the native menu,
   * then fall straight back to full click-through.
   */
  setClickThroughBypass(active: boolean): void {
    this.altBypass = active;
    const window = this.window;
    if (!window || window.isDestroyed()) {
      return;
    }
    // Slice P1：松开 Alt 后环形菜单可能还开着，穿透判定统一走 applyInteraction，
    // 绝不再用「!active && clickThrough」这种会把菜单一并穿透掉的简化式。
    this.applyInteraction(window);
  }

  /**
   * B-UI-1: a display was added / removed or its DPI changed. Recompute the
   * anchored bottom-right bounds for the still-open window; a closed window is
   * simply created with the new work area next time.
   */
  setWorkArea(workArea: WorkArea): void {
    this.workArea = workArea;
    const window = this.window;
    if (window && !window.isDestroyed()) {
      window.setBounds(positionPetWindow(this.config, this.workArea));
    }
  }

  /**
   * Pushes the current config into the loaded pet page so Live2D swaps model /
   * image immediately instead of on the next window open, and applies live
   * `scale` / `rotation` in place (no model remount).
   *
   * `params` are forwarded one by one as `pin-param` page messages: the page
   * keeps them in its parameter table, so a debug-slider drag reaches the live
   * model without touching the persisted per-model dictionary.
   *
   * The page exposes `window.__lunacPetApplyConfig`; a false result means the
   * page has not wired it up (or is not loaded yet) and is not an error.
   */
  pushConfig(window: PetWindowLike | null = this.window): boolean {
    if (!window || window.isDestroyed() || typeof window.executeJavaScript !== "function") {
      return false;
    }
    const payload = JSON.stringify(this.currentConfig).replace(/</g, "\\u003c");
    const code =
      `(function(){try{var c=${payload};` +
      `if(typeof window.__lunacPetApplyConfig!=="function"){return false;}` +
      `window.__lunacPetApplyConfig(c);` +
      `if(c.params&&typeof window.__lunacPetDispatchMessage==="function"){` +
      `for(var k in c.params){if(Object.prototype.hasOwnProperty.call(c.params,k)){` +
      `var v=Number(c.params[k]);if(isFinite(v)){` +
      `window.__lunacPetDispatchMessage({type:"pin-param",param:k,value:v});}}}}` +
      `return true;}catch(e){return false;}})()`;
    return this.runScript(window, code);
  }

  /**
   * Forwards a console action to the live page: `play-motion` / `play-chain`
   * are resolved by id (or display name) against the page's own motion list and
   * then dispatched as the legacy `motions-play` / `chains-play` messages, so a
   * console click plays on the real Live2D window instead of a dead end.
   */
  dispatch(message: PetDispatchMessage, window: PetWindowLike | null = this.window): boolean {
    if (!window || window.isDestroyed() || typeof window.executeJavaScript !== "function") {
      return false;
    }
    const payload = JSON.stringify({
      type: message.type,
      id: message.id ?? "",
      // Batch 21: the bubble body for `{ type: "say" }`.
      text: message.text ?? "",
      // Pet V5 切片 4: `ui-skin-updated` 的整份皮肤配置，原样透传给显示窗。
      skin: message.skin ?? null,
    }).replace(/</g, "\\u003c");
    const code =
      `(function(){try{var m=${payload};` +
      `var send=window.__lunacPetDispatchMessage;` +
      `if(typeof send!=="function"){return false;}` +
      `if(m.type==="play-motion"||m.type==="play-chain"){` +
      `var list=(window.CONS&&(m.type==="play-motion"?window.CONS.motions:window.CONS.chains))||[];` +
      `var id=String(m.id||"");var idx=-1;` +
      `for(var i=0;i<list.length;i++){var e=list[i]||{};` +
      `if(String(e.id||"")===id||String(e.name||"")===id){idx=i;break;}}` +
      `if(idx<0)return false;` +
      `send({type:m.type==="play-motion"?"motions-play":"chains-play",index:idx});` +
      `return true;}` +
      `send({type:m.type,text:m.text,skin:m.skin});return true;}catch(e){return false;}})()`;
    return this.runScript(window, code);
  }

  /**
   * B-PET-3: opens / focuses the in-pet chatbar. A click-through window cannot
   * take the caret, so mouse input is accepted while the bar is open and the
   * configured click-through returns once the page reports `chat-close`.
   */
  openChat(): boolean {
    const window = this.window;
    if (!window || window.isDestroyed()) {
      return false;
    }
    this.chatOpen = true;
    window.setIgnoreMouseEvents(false, { forward: true });
    try {
      window.focus?.();
    } catch {
      // A minimal window object without `focus` still gets the message.
    }
    const sent = this.dispatch({ type: "chat-open" }, window);
    // First open: the daemon-served document may still be loading, so repeat
    // once after it finishes (an already-loaded page never fires this again).
    window.once?.("did-finish-load", () => {
      if (this.chatOpen) {
        this.dispatch({ type: "chat-open" }, this.window ?? window);
      }
    });
    return sent;
  }

  /** Leaves chatbar mode and restores the configured click-through behaviour. */
  closeChat(): void {
    this.chatOpen = false;
    const window = this.window;
    if (window && !window.isDestroyed()) {
      this.applyInteraction(window);
    }
  }

  /**
   * Handles `window.__lunacPetHostEvent` messages from the pet page:
   * `pet-chat` → the page's daemon chat bridge, `pet-chat-stop` → stop the
   * current turn, `chat-close` → restore click-through.
   */
  handleHostEvent(raw: unknown): void {
    if (!raw || typeof raw !== "object") {
      return;
    }
    const message = raw as Record<string, unknown>;
    const type = typeof message.type === "string" ? message.type : "";
    // The host page announces itself with `ready` once its message listener is
    // registered. That is the WebView2 host protocol's config handshake; in
    // Electron it used to be dropped here, leaving the page without a model.
    if (type === "ready") {
      const window = this.window;
      if (window && !window.isDestroyed()) {
        this.pushConfig(window);
        if (this.chatOpen) {
          this.dispatch({ type: "chat-open" }, window);
        }
      }
      return;
    }
    if (type === "chat-close") {
      this.closeChat();
      return;
    }
    if (type === "pet-chat") {
      const text = typeof message.text === "string" ? message.text.trim() : "";
      if (text) {
        this.agentChat(text);
      }
      return;
    }
    if (type === "pet-chat-stop") {
      this.stopAgentChat();
      return;
    }
    // ── Window drag / resize / context menu ───────────────────────────
    if (type === "context-menu") {
      this.onHostAction?.({ type: "context-menu" });
      return;
    }
    if (
      type === "open-console" ||
      type === "chat-open" ||
      type === "skydive-look-screen" ||
      type === "voice-mute-toggle" ||
      type === "hide-pet"
    ) {
      this.onHostAction?.({ type });
      return;
    }
    // Pet V5：`host.html` 滚轮缩放 / Alt 拖拽结束后已自行回写 daemon，这里只转发给宿主广播。
    if (type === "transform-commit") {
      this.onHostAction?.({
        type: "transform-commit",
        payload: (message.payload ?? {}) as Record<string, unknown>,
      });
      return;
    }
    if (type === "alt-down") {
      this.setClickThroughBypass(true);
      return;
    }
    if (type === "alt-up") {
      this.setClickThroughBypass(false);
      return;
    }
    // Slice P1：环形菜单开 / 关都要立刻刷新穿透态。
    // 打开：即使已经松开 Alt，菜单仍需可点；关闭：回到配置的穿透行为。
    if (type === "radial-state") {
      this.radialOpen = message.open === true;
      this.applyClickThrough();
      return;
    }
    // Slice P1：显示窗把模型参数写回 daemon 并重新加载完成后上报，这里广播给
    // 所有已打开窗口（控制台），让它立刻重拉 `GET /api/pet/params` 刷新滑块。
    if (type === "params-ready") {
      const count = typeof message.count === "number" ? message.count : undefined;
      broadcastPetParamsReady(count);
      return;
    }
    if (type === "drag-move") {
      const dx = typeof message.dx === "number" ? message.dx : 0;
      const dy = typeof message.dy === "number" ? message.dy : 0;
      const window = this.window;
      if (!window || window.isDestroyed() || typeof window.getBounds !== "function") {
        return;
      }
      const bounds = window.getBounds();
      window.setBounds({
        x: Math.round(bounds.x + dx),
        y: Math.round(bounds.y + dy),
        width: bounds.width,
        height: bounds.height,
      });
      return;
    }
    if (type === "resize-move") {
      const dw = typeof message.dw === "number" ? message.dw : 0;
      const dh = typeof message.dh === "number" ? message.dh : 0;
      const rawDx = typeof message.dx === "number" ? message.dx : 0;
      const rawDy = typeof message.dy === "number" ? message.dy : 0;
      const window = this.window;
      if (!window || window.isDestroyed() || typeof window.getBounds !== "function") {
        return;
      }
      const bounds = window.getBounds();
      const width = Math.max(120, Math.round(bounds.width + dw));
      const height = Math.max(160, Math.round(bounds.height + dh));
      // 左 / 上边缘拖拽：宽高变多少，左上角就跟着补多少，保证被拖的那条边
      // 贴在光标上、对边不动。以前只改宽高，往左拉反而从右侧撑开。
      const x = rawDx !== 0 ? Math.round(bounds.x + (bounds.width - width)) : bounds.x;
      const y = rawDy !== 0 ? Math.round(bounds.y + (bounds.height - height)) : bounds.y;
      window.setBounds({ x, y, width, height });
      return;
    }
    if (type === "bounds-commit") {
      const window = this.window;
      if (!window || window.isDestroyed() || typeof window.getBounds !== "function") {
        return;
      }
      const bounds = window.getBounds();
      // 只静默更新内存里的 `winX/winY/winW/winH` 并交给宿主落盘。绝不在这里
      // 回头 `setBounds()` 或向显示窗推完整 `config`：拖动 / 缩放松手时那样做
      // 会把 Live2D 打回重绘，窗口就快速闪回。
      this.config = {
        ...this.config,
        winX: bounds.x,
        winY: bounds.y,
        winW: bounds.width,
        winH: bounds.height,
      };
      this.onHostAction?.({ type: "bounds-commit", bounds });
      return;
    }
    if (type === "incremental") {
      const kind = typeof message.kind === "string" ? message.kind : "";
      if (
        kind === "setTransform" ||
        kind === "setParam" ||
        kind === "updateHotkeys" ||
        kind === "updateMotions"
      ) {
        this.pushIncremental(kind, message.payload);
      }
      return;
    }
    // Batch 20：气泡长高了 —— 保持窗口**底边不动**地向上长，直到顶到工作区上沿。
    if (type === "pet-bubble-resize") {
      const raw = typeof message.bubbleHeight === "number" ? message.bubbleHeight : 0;
      this.applyBubbleHeight(raw);
      return;
    }
    // 语音页字段 / 运行包下载走宿主通道（页面没有 Bearer 头）。
    if (type === "voice-request") {
      const action = typeof message.action === "string" ? message.action : "status";
      const payload = (message.payload ?? {}) as Record<string, unknown>;
      this.onHostAction?.({
        type: "voice-request",
        action,
        payload,
      });
      return;
    }
    if (type === "voice-download") {
      this.onHostAction?.({ type: "voice-download" });
    }
  }

  /**
   * Batch 20：气泡占高变化时让窗口**向上**长高（底边 `y + height` 不动）。
   *
   * 页面上气泡钉在顶部、形象贴底，所以只有往上长才不遮住模型；上限是显示器
   * `workArea.y`，下限是配置里的基准高（否则下次拖拽会把窗口越拖越矮）。高度变化
   * 不足 4px 就不重设 bounds，避免逐字打字时反复 reflow。
   */
  private applyBubbleHeight(rawBubbleHeight: number): void {
    const window = this.window;
    if (!window || window.isDestroyed() || typeof window.getBounds !== "function") {
      return;
    }
    const bubble = Math.max(
      0,
      Math.min(Math.round(Number.isFinite(rawBubbleHeight) ? rawBubbleHeight : 0), BUBBLE_MAX_HEIGHT),
    );
    // Batch A：`console-message` 回调里同步 `setBounds()` 会和还没算完的包围盒抢
    // 渲染进程（覆层圈选 / 主动对话时尤其容易闪退），改成防抖 80ms 再动窗口。
    this.pendingBubbleHeight = bubble;
    this.clearBubbleResizeTimer();
    this.bubbleResizeTimer = setTimeout(() => {
      this.bubbleResizeTimer = null;
      const pending = this.pendingBubbleHeight;
      this.pendingBubbleHeight = null;
      if (pending !== null) {
        this.commitBubbleHeight(pending);
      }
    }, BUBBLE_RESIZE_DEBOUNCE_MS);
  }

  private clearBubbleResizeTimer(): void {
    if (this.bubbleResizeTimer !== null) {
      clearTimeout(this.bubbleResizeTimer);
      this.bubbleResizeTimer = null;
    }
  }

  private commitBubbleHeight(bubble: number): void {
    const window = this.window;
    if (!window || window.isDestroyed() || typeof window.getBounds !== "function") {
      return;
    }
    // 基准高只从配置里读，**绝不回写** `this.config`：否则气泡一长高，基准高就被
    // 撑大，气泡清空后窗口再也缩不回去。
    const configured = Number(this.config.winH);
    const baseHeight = Math.max(80, Math.round(Number.isFinite(configured) ? configured : 510));
    const desired = baseHeight + (bubble > 0 ? bubble + BUBBLE_GAP : 0);
    const bounds = window.getBounds();
    const bottom = bounds.y + bounds.height;
    const maxHeight = Math.max(baseHeight, bottom - this.workArea.y);
    const height = Math.max(baseHeight, Math.min(desired, maxHeight));
    if (Math.abs(height - bounds.height) < BUBBLE_RESIZE_MIN_DELTA_STABLE) {
      return;
    }
    const next = {
      x: bounds.x,
      y: Math.round(bottom - height),
      width: bounds.width,
      height,
    };
    try {
      if (!window.isDestroyed()) {
        window.setBounds(next);
      }
    } catch (error) {
      console.warn("[pet] bubble setBounds failed:", error);
    }
  }

  /**
   * Batch A：覆层窗口（圈选 / 主动对话）和 GPU 上下文切换会打崩桌宠渲染进程，
   * 崩完窗口还挂在屏幕上但形象没了——这里记一条日志，500ms 后重载一次，
   * 并用计数上限挡住崩溃循环。
   */
  private watchRenderProcessGone(window: PetWindowLike): void {
    const contents = window.webContents;
    if (!contents || typeof contents.on !== "function") {
      return;
    }
    contents.on("render-process-gone", (_event, details?: { reason?: string }) => {
      console.warn("[pet] render-process-gone:", details?.reason);
      if (
        this.closing ||
        window.isDestroyed() ||
        this.renderGoneReloads >= MAX_RENDER_GONE_RELOADS
      ) {
        return;
      }
      this.renderGoneReloads += 1;
      if (this.renderGoneResetTimer !== null) {
        clearTimeout(this.renderGoneResetTimer);
      }
      // 崩溃计数只用于挡「连续崩溃循环」。窗口在聚焦切换等场景下偶发崩一次、
      // 重载后能正常跑，就把计数清零；否则两次偶发崩溃（相隔几分钟）就把
      // 次数用光，之后再崩就直接不重载 —— 用户看到的就是窗口没了。
      this.renderGoneResetTimer = setTimeout(() => {
        this.renderGoneResetTimer = null;
        this.renderGoneReloads = 0;
      }, RENDER_GONE_RELOAD_WINDOW_MS);
      setTimeout(() => {
        if (this.closing || window.isDestroyed()) {
          return;
        }
        this.reloadAfterRenderGone(window, contents);
      }, 500);
    });
  }

  /**
   * 崩溃后的自愈：优先原地 reload；reload 不可用或抛错时退到「销毁重建」。
   * 之前只在 reload 抛错时打日志，窗口就永远停在空白上，看起来就是闪退。
   */
  private reloadAfterRenderGone(
    window: PetWindowLike,
    contents: NonNullable<PetWindowLike["webContents"]>,
  ): void {
    try {
      if (typeof window.reload === "function") {
        window.reload();
        return;
      }
      if (typeof contents.reload === "function") {
        contents.reload();
        return;
      }
    } catch (error) {
      console.warn("[pet] reload after crash failed:", error);
    }
    // reload 走不通：重建整个显示窗（保留当前配置 / 位置 / 可见性）。
    if (this.closing || this.window !== window) {
      return;
    }
    const config = this.currentConfig;
    this.close();
    if (config.visible !== false) {
      this.updateConfig(config);
      this.open(this.lastLoadUrl);
    }
  }

  /** Runs the pet page's token-guarded daemon chat bridge with one prompt. */
  agentChat(text: string, window: PetWindowLike | null = this.window): boolean {
    const trimmed = text.trim();
    if (!trimmed || !window || window.isDestroyed()) {
      return false;
    }
    const payload = JSON.stringify(trimmed).replace(/</g, "\\u003c");
    return this.runScript(
      window,
      `(function(){try{if(typeof window.__lunacPetAgentChat!=="function"){return false;}` +
        `window.__lunacPetAgentChat(${payload});return true;}catch(e){return false;}})()`,
    );
  }

  /** Stops the pet page's in-flight chat turn. */
  stopAgentChat(window: PetWindowLike | null = this.window): boolean {
    if (!window || window.isDestroyed()) {
      return false;
    }
    return this.runScript(
      window,
      `(function(){try{if(typeof window.__lunacPetAgentStop==="function"){` +
        `window.__lunacPetAgentStop();return true;}return false;}catch(e){return false;}})()`,
    );
  }

  private runScript(window: PetWindowLike, code: string): boolean {
    if (typeof window.executeJavaScript !== "function") {
      return false;
    }
    try {
      const result = window.executeJavaScript(code);
      // `executeJavaScript` rejects while the document is still loading; that
      // is expected (the caller repeats after `did-finish-load`).
      void Promise.resolve(result).catch(() => undefined);
      return true;
    } catch {
      return false;
    }
  }

  /**
   * Slice P1：把当前的穿透态（`chatOpen` / `radialOpen` / `altBypass`）落一次到
   * 真实窗口。环形菜单开合走这里，保证与 Alt 绕过、输入栏展开是同一条判定。
   */
  private applyClickThrough(): void {
    const window = this.window;
    if (!window || window.isDestroyed()) {
      return;
    }
    this.applyInteraction(window);
  }

  private applyInteraction(window: PetWindowLike): void {
    const clickThrough = this.config.clickThrough === true;
    // Click-through yields while the chatbar is open, the radial menu is open or
    // Alt is held (the Alt + right-click menu privilege in click-through mode).
    const ignore = clickThrough && !this.chatOpen && !this.radialOpen && !this.altBypass;
    window.setIgnoreMouseEvents(ignore, { forward: true });
  }
}

/** Runtime Electron lookup (lazy require keeps vitest imports pure). */
function electronRuntime(): typeof import("electron") | null {
  try {
    // eslint-disable-next-line @typescript-eslint/no-var-requires
    return require("electron") as typeof import("electron");
  } catch {
    return null;
  }
}

/**
 * Slice P1：广播 `lunac:pet-params-ready` 给所有已打开窗口。
 *
 * 显示窗在模型参数回写 / 重载完成后上报 `params-ready`，控制台收到广播就重拉
 * `GET /api/pet/params`，不再靠轮询或切页才看见新的参数表。
 */
function broadcastPetParamsReady(count?: number): void {
  const electron = electronRuntime();
  const windows = electron?.BrowserWindow?.getAllWindows?.() ?? [];
  for (const win of windows) {
    if (!win || win.isDestroyed()) {
      continue;
    }
    try {
      win.webContents.send("lunac:pet-params-ready", {
        count: typeof count === "number" && Number.isFinite(count) ? count : 0,
      });
    } catch {
      // 正在销毁的窗口：忽略即可，其它窗口照样收到。
    }
  }
}
