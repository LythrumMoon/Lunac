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
  /** 穿透态呼出环形菜单 / 对话时临时放开可聚焦态，关闭后再按需收回。 */
  setFocusable?(focusable: boolean): void;
  setAlwaysOnTop(alwaysOnTop: boolean): void;
  setBounds(bounds: PetWindowBounds): void;
  /**
   * 切片 C：只挪坐标、不动宽高。拖动窗体的逐帧位移优先走它 —— 把宽高一起塞进
   * `setBounds` 会让 Windows 每帧重算窗口矩形并触发一次 WebGL 帧缓冲重建（画面闪）。
   * 单测桩 / 旧实现不提供时回退 `setBounds`。
   */
  setPosition?(x: number, y: number): void;
  /**
   * 切片 C：Electron 33 在 Windows 下会**直接忽略** `resizable:false` 无边框透明窗的
   * `setBounds` 宽高变化。拖边缩放前临时放开、收尾收回，保证缩放立刻生效且平时
   * 不露出系统缩放边框。
   */
  setResizable?(resizable: boolean): void;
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
    /** 任务 2：把键盘 / IME 焦点真正交给渲染进程（中文输入法才不跳左上角）。 */
    focus?(): void;
  };
  reload?(): void;
  /**
   * 切片 2：真 Electron 窗口句柄（`adaptPetBrowserWindow` 挂上）。`screen.dipToScreenRect`
   * 需要真实 `BrowserWindow`；单测桩没有它时回退 `scaleFactor` 乘法换算物理像素。
   */
  nativeWindow?: BrowserWindow;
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
    setFocusable: (focusable) => {
      if (!window.isDestroyed()) {
        window.setFocusable(focusable);
      }
    },
    // X1：`screen-saver` 层级才能压在其他应用的全屏窗口之上，普通 `alwaysOnTop` 会被全屏顶掉。
    setAlwaysOnTop: (alwaysOnTop) =>
      window.setAlwaysOnTop(alwaysOnTop, alwaysOnTop ? "screen-saver" : "normal"),
    setBounds: (bounds) => window.setBounds(bounds),
    setPosition: (x, y) => window.setPosition(x, y),
    setResizable: (resizable) => window.setResizable(resizable),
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
      focus: () => {
        if (!window.isDestroyed()) {
          window.webContents.focus();
        }
      },
    },
    reload: () => {
      if (!window.isDestroyed()) {
        window.webContents.reload();
      }
    },
    nativeWindow: window,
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
/** 切片 2：穿透态 Alt+右键 钩子的轮询间隔（本地回环 GET，无事件返回 null）。 */
const MOUSE_HOOK_POLL_MS = 120;
/** 切片 2：窗口矩形变化时把多次边界同步合并成一次（节流窗口）。 */
const MOUSE_HOOK_BOUNDS_THROTTLE_MS = 120;
/**
 * Track 3C：桌宠子进程启动失败后的指数退避表（`5s → 15s → 30s → 60s`，之后封顶）。
 * 以前失败没有任何退避，子进程几乎每 ~56s 被盲目重启一次，日志里刷满 TLS 握手失败。
 */
const PET_RESTART_BACKOFF_MS: readonly number[] = [5_000, 15_000, 30_000, 60_000];
/** Track 3C：连续失败清零窗口 —— 撑过这么久没有再失败，退避计数归零。 */
const PET_RESTART_BACKOFF_RESET_MS = 120_000;

/**
 * Track 3C：连续失败次数 → 下一次重试要等多久（纯函数，便于单测）。
 *
 * 第 1 次 5s、第 2 次 15s、第 3 次 30s、第 4 次起封顶 60s；0 次也按第 1 档处理。
 */
export function petRestartBackoffMs(failures: number): number {
  const count = Number.isFinite(failures) ? Math.floor(failures) : 1;
  const step = Math.max(0, Math.min(count - 1, PET_RESTART_BACKOFF_MS.length - 1));
  return PET_RESTART_BACKOFF_MS[step] ?? 60_000;
}

/**
 * Track 3C：这次失败是不是 TLS 握手被断 / 连接层掉线（纯函数，便于单测）。
 *
 * 命中 `unexpected EOF during handshake`、`TLS`、连接被重置 / 超时等一律算网络类失败 ——
 * 这类失败必须先重建 HTTP/TLS 连接池再重试，否则下一次只是拿旧连接再撞一次。
 */
export function isPetNetworkFailure(reason: string): boolean {
  const text = String(reason ?? "").toLowerCase();
  if (!text) {
    return false;
  }
  const needles = [
    "unexpected eof",
    "handshake",
    "tls",
    "econnreset",
    "econnrefused",
    "connection reset",
    "connection closed",
    "connection aborted",
    "broken pipe",
    "timed out",
    "timeout",
    "network",
  ];
  return needles.some((needle) => text.includes(needle));
}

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

/**
 * 桌宠对话槽（`slot == "pet"`）的透传选项。
 *
 * - `internal` / `silentThinking`：切片 W3 的内部主动看屏标记；
 * - `imagePath`：Track B 轻量多模态截图的绝对路径（随请求带给支持看图的模型）。
 */
export interface PetChatOptions {
  internal?: boolean;
  silentThinking?: boolean;
  imagePath?: string;
}

export interface PetHostAction {
  type:
    | "context-menu"
    | "bounds-commit"
    | "transform-commit"
    | "through"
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
  /** `{ type: "through" }`：环形菜单 / 菜单切穿透后的权威值。 */
  value?: boolean;
  /** `{ type: "through" }`：是否要求主进程落盘（默认落盘）。 */
  persist?: boolean;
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
  /** 切片 2：穿透态 Alt+右键 钩子的长轮询调度定时器（错误退避 / 即时回包节流用）。 */
  private mouseHookPollTimer: ReturnType<typeof setTimeout> | null = null;
  /** 切片 2：在飞长轮询请求的取消控制器（卸载钩子 / 退出时立即中断）。 */
  private mouseHookAbort: AbortController | null = null;
  /** 切片 2：桌宠边界节流同步定时器（move / resize 合并成一次 POST）。 */
  private mouseHookBoundsTimer: ReturnType<typeof setTimeout> | null = null;
  /** 切片 2：钩子当前是否已开启（避免重复 POST / 重复卸载）。 */
  private mouseHookOn = false;
  /** 切片 2：轮询在飞标记（上一次请求没回来不叠加新请求）。 */
  private mouseHookPolling = false;
  /** Batch 11: debounce timer for the post-show canvas rebind. */
  private rebindTimer: ReturnType<typeof setTimeout> | null = null;
  /**
   * 桌宠轨道（`slot == "pet"`）：开窗预热子进程的延迟定时器。
   * 显示窗创建 / 从隐藏态重新显示后，延迟 1.2s 静默 `POST /api/agent/pet/start`。
   */
  private petWarmupTimer: ReturnType<typeof setTimeout> | null = null;
  /** 桌宠轨道：隐藏后 60s 回收（`POST /api/agent/pet/stop`）的定时器。 */
  private petReclaimTimer: ReturnType<typeof setTimeout> | null = null;
  /** 桌宠轨道：是否已经发过回收（避免 `close()` 与 `closed` 事件重复 POST stop）。 */
  private petSlotReclaimed = false;
  /** 桌宠轨道：崩溃自愈「原地重建」期间不得顺手回收常驻子进程。 */
  private petRebuildInFlight = false;
  /** Track 3C：桌宠子进程连续启动 / 链路失败次数（决定指数退避间隔）。 */
  private petStartFailures = 0;
  /** Track 3C：退避重试定时器（每次失败只留一个，绝不叠加）。 */
  private petRestartTimer: ReturnType<typeof setTimeout> | null = null;
  /** Track 3C：连续失败计数清零定时器。 */
  private petBackoffResetTimer: ReturnType<typeof setTimeout> | null = null;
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
  /**
   * 块 ①：桌宠对话框是否已处于「可聚焦且已获焦」态。只有 false 时才允许再调用
   * `setFocusable` / `focus()` / `webContents.focus()` —— 重复触发会迫使 Win32
   * 再次 `SetWindowPos`，打断 Windows TSF/IME 挂载，形成输入法快速循环切换。
   */
  private chatFocusable = false;
  /**
   * 任务 3：桌宠窗当前真实落下去的可聚焦态（初始值 = `petWindowOptions` 里的
   * `focusable: clickThrough !== true`）。`setFocusable` 每次调用都会让 Windows
   * 重走一次 `SetWindowPos` 并打断 TSF/IME 挂载，中文输入法来回切换时「回弹」
   * 就是这么来的。缓存最近一次的值，只有真的变化才调。
   */
  private currentFocusable = false;
  /** Debounce window for the re-show rebind; one value, never repeated. */
  static readonly REBIND_DEBOUNCE_MS = 320;
  /** 开窗预热的短延迟：等页面把首帧画稳后再唤醒 `slot == "pet"` 子进程。 */
  static readonly PET_WARMUP_DELAY_MS = 1_200;
  /** 隐藏后回收常驻桌宠子进程的等待时间：60s 内重新显示就取消回收。 */
  static readonly PET_HIDE_RECLAIM_MS = 60_000;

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
    const window = this.window;
    if (!window || window.isDestroyed()) {
      return false;
    }
    if (!this.shown) {
      return false;
    }
    // 块 ②：真实可见性优先；最小窗口桩没有 `isVisible` 时只看 `shown`。
    if (typeof window.isVisible === "function") {
      return window.isVisible();
    }
    return true;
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
      // 桌宠轨道：隐藏即起 60s 回收定时器（60s 内重新显示会被 `schedulePetWarmup` 取消）。
      this.schedulePetReclaim();
      // 切片 2：窗口隐藏 → 立刻卸载钩子并停轮询（隐藏期间零占用）。
      this.syncMouseHook(window);
      return;
    }
    const wasShown = this.shown;
    this.shown = true;
    window.show();
    // 桌宠轨道：从隐藏态恢复 / 首次显示 → 取消待执行的回收定时器并预热 `slot == "pet"`。
    if (!wasShown) {
      this.schedulePetWarmup();
    } else {
      this.cancelPetReclaim();
    }
    // 切片 2：穿透态 + 可见时才开启钩子并同步物理边界（按需启停）。
    this.syncMouseHook(window);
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
      // 块 ②：复用已有窗口时无条件真的显示出来（`applyVisibility` 内部会
      // `window.show()` 并置 `shown = true`），不再被残留的 `visible: false` 拦住，
      // 否则「打开」等于什么都没发生，隐藏后再也唤不出。
      this.applyVisibility(this.window, true);
      return this.window;
    }
    const bounds = positionPetWindow(this.config, this.workArea);
    const window = this.createWindow(petWindowOptions(this.config, this.preload, bounds));
    // 任务 3：新窗按 `petWindowOptions` 里的初始 `focusable` 置位缓存。
    this.currentFocusable = this.config.clickThrough !== true;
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
        // 任务 3：窗口没了，缓存的会话可聚焦态一并复位。
        this.currentFocusable = false;
      }
      // 桌宠轨道：关窗立即回收常驻子进程（清定时器 + `POST /api/agent/pet/stop`）。
      this.reclaimPetSlotNow();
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
    // 桌宠轨道：关窗 / 销毁立即回收 `slot == "pet"` 子进程，释放常驻内存。
    this.reclaimPetSlotNow();
    this.closing = true;
    this.chatFocusable = false;
    // 任务 3：窗口销毁后重新创建走 `petWindowOptions` 的初始值，缓存同步复位。
    this.currentFocusable = false;
    if (this.renderGoneResetTimer !== null) {
      clearTimeout(this.renderGoneResetTimer);
      this.renderGoneResetTimer = null;
    }
    this.clearBubbleResizeTimer();
    // 切片 2：窗口销毁前卸载钩子（已开启才发 `{ enabled: false }`，平时零请求）。
    this.stopMouseHook();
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

  /**
   * 任务 2：daemon 热更新（新 port + token）时就地刷新桌宠页 —— 调页面的
   * `window.__lunacPetUpdateDaemon(port, token)` 热切端口 / 令牌，**不重载页面**，
   * Live2D 模型保持现有网格与状态不闪。同时记住新握手与新的 host URL，
   * 后续崩溃重建 / 鼠标钩子路由都直接走新端口。
   */
  updateDaemonHandshake(handshake: { port: number; token: string }): void {
    if (!handshake || !(handshake.port > 0) || !handshake.token) {
      return;
    }
    const url = `http://127.0.0.1:${handshake.port}/api/pet/host.html?token=${encodeURIComponent(
      handshake.token,
    )}`;
    // 记下新端口的 host URL：`reloadAfterRenderGone` 重建、`petDaemonTarget` 路由都读它。
    this.lastLoadUrl = url;
    const window = this.window;
    if (!window || window.isDestroyed()) {
      return;
    }
    const token = JSON.stringify(handshake.token).replace(/</g, "\\u003c");
    const code =
      `(function(){try{if(typeof window.__lunacPetUpdateDaemon!=="function"){return false;}` +
      `window.__lunacPetUpdateDaemon(${Number(handshake.port)},${token});return true;}` +
      `catch(e){return false;}})()`;
    this.runScript(window, code);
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
        this.notifyMouseHookBounds(window);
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
      this.notifyMouseHookBounds(window);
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
    // 穿透态打开对话栏：解除穿透 + 放开可聚焦态（applyInteraction 是唯一判定口）。
    this.applyInteraction(window);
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
    this.chatFocusable = false;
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
    // Track 3C：桌宠页报告本轮对话断连 / 出错 —— 走同一套自愈（重建连接池 +
    // 指数退避），并确保思考圈被收掉，绝不永远转圈。
    if (type === "pet-chat-error") {
      const reason =
        typeof message.reason === "string"
          ? message.reason
          : typeof message.text === "string"
            ? message.text
            : "";
      this.handlePetSlotFailure(reason || "pet-chat-error");
      return;
    }
    // ── Window drag / resize / context menu ───────────────────────────
    if (type === "context-menu") {
      this.onHostAction?.({ type: "context-menu" });
      return;
    }
    // 任务 2：输入框获焦 / 对话栏展开 —— 透明窗拿回真实 Win32 HWND 焦点，
    // 中文输入法候选框才会稳稳贴在 `#chatIn` 下方而不是飞到 (0, 0)。
    if (type === "chat-focus" || type === "chat-open") {
      const window = this.window;
      if (window && !window.isDestroyed()) {
        this.chatOpen = true;
        // 块 ①：已经可聚焦且已获焦时直接 return —— 重复 `setFocusable` / `focus()`
        // 会再次触发 Win32 `SetWindowPos`，打断 TSF/IME 重新挂载，输入法就快速
        // 循环切换。只有真的没获焦才走一遍焦点链。
        const alreadyFocused =
          this.chatFocusable &&
          Boolean((window as { isFocused?: () => boolean }).isFocused?.());
        if (!alreadyFocused) {
          try {
            // 任务 3：走缓存版 `setWindowFocusable` —— 已经可聚焦就不再调
            // `setFocusable(true)`，否则中英文输入法切换时 TSF 被反复重挂（回弹）。
            this.setWindowFocusable(window, true);
            window.setIgnoreMouseEvents(false, { forward: true });
            window.focus?.();
            window.webContents?.focus?.();
            this.chatFocusable = true;
          } catch {
            // 最小窗口桩缺焦点接口时忽略，绝不影响消息转发。
          }
        }
      }
      if (type === "chat-open") {
        this.onHostAction?.({ type });
      }
      return;
    }
    // 块 ①：失焦时同步清掉可聚焦态，下一次获焦才重新走一遍焦点链。
    if (type === "chat-blur") {
      this.chatFocusable = false;
      const window = this.window;
      // 任务 3：对话栏已经收起时才把窗口收回不可聚焦；仍在输入态时保留焦点能力，
      // 否则「收焦点 → 再点输入框 → 重新 setFocusable(true)」正是 IME 回弹本身。
      if (!this.chatOpen && window && !window.isDestroyed()) {
        this.setWindowFocusable(window, false);
      }
      return;
    }
    if (
      type === "open-console" ||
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
    // 环形菜单 / 热键的「穿透」开关：立刻更新内存配置、重算穿透与钩子，再交给主进程落盘。
    if (type === "through") {
      const rawValue = message.value;
      const value =
        typeof rawValue === "boolean" ? rawValue : !(this.config.clickThrough === true);
      const persist = message.persist !== false;
      this.config = { ...this.config, clickThrough: value };
      const window = this.window;
      if (window && !window.isDestroyed()) {
        this.applyInteraction(window);
      } else {
        this.syncMouseHook(null);
      }
      this.onHostAction?.({ type: "through", value, persist });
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
      const nextX = Math.round(bounds.x + dx);
      const nextY = Math.round(bounds.y + dy);
      // 切片 C：优先 `setPosition` —— 只改坐标，不把宽高一起交给 `setBounds`，
      // 免得每帧重算窗口尺寸 / 重建 WebGL 帧缓冲（拖动时画面闪）。
      if (typeof window.setPosition === "function") {
        window.setPosition(nextX, nextY);
      } else {
        window.setBounds({
          x: nextX,
          y: nextY,
          width: bounds.width,
          height: bounds.height,
        });
      }
      this.notifyMouseHookBounds(window);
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
      // 切片 C：窗口创建时是 `resizable:false`，Windows / Electron 会直接忽略这种
      // 无边框透明窗的宽高变化 —— 缩放前必须临时放开 resizable，收尾在
      // `bounds-commit` 里收回（否则平时会露出系统缩放边框）。
      window.setResizable?.(true);
      window.setBounds({ x, y, width, height });
      this.notifyMouseHookBounds(window);
      return;
    }
    if (type === "bounds-commit") {
      const window = this.window;
      if (!window || window.isDestroyed()) {
        return;
      }
      // 切片 C：拖边缩放期间临时放开的 resizable 在这里收回。
      window.setResizable?.(false);
      if (typeof window.getBounds !== "function") {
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
        this.notifyMouseHookBounds(window);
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
    // 桌宠轨道：这里只销毁显示窗、马上重建，不是用户关窗 —— 别把常驻桌宠子进程
    // 回收掉（`pet` 槽不落盘，重启就丢整段在内存里的桌宠对话历史）。重建出的新窗
    // 由 `open()` / `applyVisibility` 照常接管预热与回收定时器。
    this.petRebuildInFlight = true;
    this.close();
    this.petRebuildInFlight = false;
    if (config.visible !== false) {
      this.updateConfig(config);
      this.open(this.lastLoadUrl);
    } else {
      // 隐藏态下崩溃重建：重建完继续保持隐藏，回到正常的 60s 回收轨道。
      this.schedulePetReclaim();
    }
  }

  /**
   * 切片 W3：把 `{ internal, silentThinking }` 透传给页面桥；两个标记都为 false
   * 时不传多余参数（老页面 / 最小窗口桩照旧只收一个 prompt）。
   *
   * Track B：`imagePath` 非空时与「看屏幕」(`__lunacPetLookScreen`) 完全同一套
   * 附件口径一起透传（`attachments` + `screenshotPath` + `imagePath`），让支持
   * 多模态的模型直接看见这张截图；纯文本模型后端会自动忽略或降级。
   */
  private agentChatOptsArg(opts?: PetChatOptions): string {
    const flags: Record<string, unknown> = {};
    if (opts?.internal === true) flags.internal = true;
    if (opts?.silentThinking === true) flags.silentThinking = true;
    const imagePath = typeof opts?.imagePath === "string" ? opts.imagePath.trim() : "";
    if (imagePath) {
      flags.imagePath = imagePath;
      flags.attachments = [imagePath];
      flags.screenshotPath = imagePath;
    }
    return Object.keys(flags).length
      ? "," + JSON.stringify(flags).replace(/</g, "\\u003c")
      : "";
  }

  /** Runs the pet page's token-guarded daemon chat bridge with one prompt. */
  agentChat(
    text: string,
    opts?: PetChatOptions,
  ): boolean {
    const window = this.window;
    const trimmed = text.trim();
    if (!trimmed || !window || window.isDestroyed()) {
      return false;
    }
    const payload = JSON.stringify(trimmed).replace(/</g, "\\u003c");
    const optsArg = this.agentChatOptsArg(opts);
    return this.runScript(
      window,
      `(function(){try{if(typeof window.__lunacPetAgentChat!=="function"){return false;}` +
        `window.__lunacPetAgentChat(${payload}${optsArg});return true;}catch(e){return false;}})()`,
    );
  }

  /**
   * 任务 1：桌宠「看屏幕」—— 直接交给桌宠自己的显示页，走它的 `slot="pet"`
   * 对话链路结合截图与当前桌宠人格回复，**不再拉起 AI 插件**。
   * 页面提供 `window.__lunacPetLookScreen(path)` 时优先用它；老页面没有该函数
   * 就退回桌宠自己的对话槽 `agentChat`，把截图路径带进 prompt。
   */
  async lookScreen(imagePath: string): Promise<boolean> {
    const window = this.window;
    const target = imagePath.trim();
    if (!target || !window || window.isDestroyed()) {
      return false;
    }
    if (typeof window.executeJavaScript === "function") {
      const payload = JSON.stringify(target).replace(/</g, "\\u003c");
      const code =
        `(function(){try{if(typeof window.__lunacPetLookScreen!=="function"){return false;}` +
        `window.__lunacPetLookScreen(${payload});return true;}catch(e){return false;}})()`;
      try {
        const result = await Promise.resolve(window.executeJavaScript(code));
        if (result === true) {
          return true;
        }
      } catch {
        // 页面还在加载：退到桌宠自己的对话槽，仍走 `slot="pet"`。
      }
    }
    return this.agentChat(
      `请结合这张当前屏幕截图（本地文件：${target}）看看屏幕上正在处理的内容，` +
        `用你现在的桌宠人格直接给我建议。`,
    );
  }

  /**
   * 切片 B：主进程主动搭话 —— 只有页面里的对话槽位空闲才发起，忙时返回 false
   * 让调用方平滑退回事件自带的文案。老页面 / 最小窗口桩回退到普通 `agentChat`。
   */
  async agentChatIfIdle(
    text: string,
    opts?: PetChatOptions,
  ): Promise<boolean> {
    const window = this.window;
    const trimmed = text.trim();
    if (!trimmed || !window || window.isDestroyed()) {
      return false;
    }
    if (typeof window.executeJavaScript !== "function") {
      return this.agentChat(trimmed, opts);
    }
    const payload = JSON.stringify(trimmed).replace(/</g, "\\u003c");
    const optsArg = this.agentChatOptsArg(opts);
    const code =
      `(function(){try{if(typeof window.__lunacPetProactiveChat==="function"){` +
      `return window.__lunacPetProactiveChat(${payload}${optsArg})===true;}` +
      `if(typeof window.__lunacPetAgentChat==="function"){` +
      `window.__lunacPetAgentChat(${payload}${optsArg});return true;}return false;}` +
      `catch(e){return false;}})()`;
    try {
      const result = await Promise.resolve(window.executeJavaScript(code));
      return result === true;
    } catch {
      return false;
    }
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
    const interactive = Boolean(this.chatOpen || this.radialOpen || this.altBypass);
    const ignore = clickThrough && !interactive;
    window.setIgnoreMouseEvents(ignore, { forward: true });
    // 切片 B：穿透态呼出的环形菜单 / 对话必须能稳定接收点击与焦点，
    // 关闭后且仍处于穿透态再把它收回不可聚焦。
    // 任务 3：统一走缓存版，`chat-close`（`closeChat` → 这里）在穿透态下就是
    // `setWindowFocusable(window, false)`，重复调用不再打断 IME。
    this.setWindowFocusable(window, interactive || !clickThrough);
    // 切片 2：穿透态 / 可见性的唯一判定都汇到这里，钩子跟着它按需启停。
    this.syncMouseHook(window);
  }

  /** 任务 3：仅当可聚焦态真的变化才调 `setFocusable`，避免 Win32 TSF/IME 回弹。 */
  private setWindowFocusable(window: PetWindowLike, next: boolean): void {
    if (this.currentFocusable === next) {
      return;
    }
    this.currentFocusable = next;
    try {
      window.setFocusable?.(next);
    } catch {
      // 最小窗口桩没有可聚焦能力：忽略即可。
    }
  }

  // ── 切片 2：穿透态 Alt+右键 全局鼠标钩子（按需启停、零闲置占用）──

  /** 主进程拿到的 daemon 地址与令牌（来自加载 `host.html` 的 URL 查询串）。 */
  private petDaemonTarget(): { base: string; token: string } | null {
    const raw = this.lastLoadUrl ?? this.pendingLoadUrl;
    if (!raw) {
      return null;
    }
    try {
      const url = new URL(raw);
      if (url.protocol !== "http:" && url.protocol !== "https:") {
        return null;
      }
      return {
        base: `${url.protocol}//${url.host}`,
        token: url.searchParams.get("token") ?? "",
      };
    } catch {
      return null;
    }
  }

  private petRouteHeaders(token: string): Record<string, string> {
    const headers: Record<string, string> = { "Content-Type": "application/json" };
    if (token) {
      headers.Authorization = `Bearer ${token}`;
    }
    return headers;
  }

  /** `POST /api/pet/mouse-hook`：启停钩子 / 同步物理边界（失败静默，下一轮再同步）。 */
  private postMouseHook(payload: Record<string, unknown>): void {
    const target = this.petDaemonTarget();
    if (!target || typeof fetch !== "function") {
      return;
    }
    try {
      void fetch(`${target.base}/api/pet/mouse-hook`, {
        method: "POST",
        headers: this.petRouteHeaders(target.token),
        body: JSON.stringify(payload),
      }).catch(() => undefined);
    } catch {
      // daemon 重启中：忽略，下一次启停 / 边界同步会重试。
    }
  }

  // ── 桌宠轨道：开窗预热 + 隐藏 60s 回收 + 关窗立即回收 ──────────────

  private cancelPetWarmup(): void {
    if (this.petWarmupTimer !== null) {
      clearTimeout(this.petWarmupTimer);
      this.petWarmupTimer = null;
    }
  }

  private cancelPetRestart(): void {
    if (this.petRestartTimer !== null) {
      clearTimeout(this.petRestartTimer);
      this.petRestartTimer = null;
    }
  }

  private cancelPetReclaim(): void {
    if (this.petReclaimTimer !== null) {
      clearTimeout(this.petReclaimTimer);
      this.petReclaimTimer = null;
    }
  }

  /**
   * 开窗预热：取消待执行的回收定时器，短延迟（1.2s）后静默 `POST /api/agent/pet/start`。
   * 子进程已在运行时 daemon 侧幂等跳过；任何失败都静默忽略，绝不阻断 UI。
   */
  private schedulePetWarmup(): void {
    this.cancelPetReclaim();
    this.cancelPetWarmup();
    this.cancelPetRestart();
    this.petSlotReclaimed = false;
    this.petWarmupTimer = setTimeout(() => {
      this.petWarmupTimer = null;
      this.postPetSlotLifecycle("start");
    }, PetWindowController.PET_WARMUP_DELAY_MS);
  }

  /**
   * 隐藏 60s 回收：60s 内没重新显示、且当前没有进行中的桌宠对话（对话栏未展开），
   * 就 `POST /api/agent/pet/stop` 回收常驻子进程释放内存。
   */
  private schedulePetReclaim(): void {
    this.cancelPetWarmup();
    this.cancelPetReclaim();
    this.petReclaimTimer = setTimeout(() => {
      this.petReclaimTimer = null;
      if (this.isOpen || this.chatOpen) {
        // 期间又显示出来了 / 对话还在进行：不回收，交给下一次隐藏重新计时。
        return;
      }
      if (this.petSlotReclaimed) {
        return;
      }
      this.petSlotReclaimed = true;
      this.postPetSlotLifecycle("stop");
    }, PetWindowController.PET_HIDE_RECLAIM_MS);
  }

  /** 关窗 / 销毁：清掉两个定时器并立即回收 `slot == "pet"` 常驻子进程。 */
  private reclaimPetSlotNow(): void {
    this.cancelPetWarmup();
    this.cancelPetReclaim();
    this.cancelPetRestart();
    this.petStartFailures = 0;
    if (this.petBackoffResetTimer !== null) {
      clearTimeout(this.petBackoffResetTimer);
      this.petBackoffResetTimer = null;
    }
    if (this.petRebuildInFlight || this.petSlotReclaimed) {
      return;
    }
    this.petSlotReclaimed = true;
    this.postPetSlotLifecycle("stop");
  }

  /**
   * 静默调用 `POST /api/agent/pet/start|stop`。拿不到 daemon 握手（还没加载过宿主页）、
   * 没有 `fetch`、或 daemon 正在重启时一律静默忽略 —— 桌宠的 UI 绝不被它阻塞。
   *
   * Track 3C：`start` 失败（HTTP 非 2xx / fetch 被拒）不再「静默」—— 交给
   * `handlePetSlotFailure` 做连接池重建 + 指数退避，并顺手关掉思考圈。
   */
  private postPetSlotLifecycle(action: "start" | "stop"): void {
    const target = this.petDaemonTarget();
    if (!target || typeof fetch !== "function") {
      return;
    }
    try {
      const request = fetch(`${target.base}/api/agent/pet/${action}`, {
        method: "POST",
        headers: this.petRouteHeaders(target.token),
        body: "{}",
      });
      void Promise.resolve(request)
        .then((response) => {
          if (action !== "start") {
            return;
          }
          if (response && response.ok === false) {
            this.handlePetSlotFailure(`HTTP ${response.status}`);
            return;
          }
          // 拉起成功：连续失败计数归零。
          this.petStartFailures = 0;
          if (this.petBackoffResetTimer !== null) {
            clearTimeout(this.petBackoffResetTimer);
            this.petBackoffResetTimer = null;
          }
        })
        .catch((error: unknown) => {
          if (action === "start") {
            this.handlePetSlotFailure(String(error));
          }
        });
    } catch (error) {
      // daemon 重启中：忽略，下一次显示 / 隐藏会重试。
      if (action === "start") {
        this.handlePetSlotFailure(String(error));
      }
    }
  }

  /**
   * Track 3C：桌宠子进程启动 / 对话链路失败（TLS 握手被断、连接被重置等）。
   *
   * 顺序固定为：
   *   ① 网络类失败先请 daemon 重建 HTTP/TLS 连接池（`POST /api/agent/pet/network-refresh`），
   *      否则下一次重试只是拿旧连接再撞一次墙；
   *   ② 指数退避（`5s → 15s → 30s → 60s` 封顶）后重试一次 `start`，绝不每 ~56s 盲目
   *      死循环重启子进程；
   *   ③ 无论哪条路径都向桌宠前端下发「结束思考圈 + 网络提示」，绝不永久卡在转圈。
   */
  private handlePetSlotFailure(reason: string): void {
    this.petStartFailures += 1;
    const failures = this.petStartFailures;
    const delay = petRestartBackoffMs(failures);
    if (isPetNetworkFailure(reason)) {
      this.postPetNetworkRefresh();
    }
    this.endPetThinkingWithNotice(
      failures >= 3
        ? "网络一直连不上，我先停止重试了；网络恢复后跟我说句话就会重新连上。"
        : "网络刚刚断开了，我正在自动重连，请稍等…",
    );
    this.cancelPetRestart();
    this.petRestartTimer = setTimeout(() => {
      this.petRestartTimer = null;
      if (this.closing) {
        return;
      }
      this.postPetSlotLifecycle("start");
    }, delay);
    if (this.petBackoffResetTimer !== null) {
      clearTimeout(this.petBackoffResetTimer);
    }
    this.petBackoffResetTimer = setTimeout(() => {
      this.petBackoffResetTimer = null;
      this.petStartFailures = 0;
    }, PET_RESTART_BACKOFF_RESET_MS);
  }

  /**
   * Track 3C：结束思考圈 + 说清网络状况。
   *
   * `say-done` 先把 `thinking` 气泡收掉，`say-error` 再把原因写进气泡（`err` 样式）；
   * 两条都走页面已有的气泡通道，窗口不在 / 页面没有该函数时静默忽略。
   */
  private endPetThinkingWithNotice(text: string): void {
    const window = this.window;
    if (!window || window.isDestroyed()) {
      return;
    }
    this.dispatch({ type: "say-done" }, window);
    this.dispatch({ type: "say-error", text }, window);
  }

  /** Track 3C：请 daemon 重建 HTTP/TLS 连接池（失败静默，下一次失败路径还会再试）。 */
  private postPetNetworkRefresh(): void {
    const target = this.petDaemonTarget();
    if (!target || typeof fetch !== "function") {
      return;
    }
    try {
      void fetch(`${target.base}/api/agent/pet/network-refresh`, {
        method: "POST",
        headers: this.petRouteHeaders(target.token),
        body: "{}",
      }).catch(() => undefined);
    } catch {
      // daemon 重启中：忽略，下一次失败路径还会再试。
    }
  }

  /**
   * 高危坑加固（DIP → 物理像素精准换算）：优先 `electron.screen.dipToScreenRect(win, bounds)`
   * —— 多屏混合 DPI 下只有它能算出真实物理像素；仅在测试桩没有该 API 时回退 `scaleFactor` 乘法。
   */
  private petBoundsPhysical(window: PetWindowLike): PetWindowBounds | null {
    if (typeof window.getBounds !== "function") {
      return null;
    }
    let bounds: PetWindowBounds;
    try {
      bounds = window.getBounds();
    } catch {
      return null;
    }
    const screenApi = petScreenApi();
    if (typeof screenApi?.dipToScreenRect === "function") {
      try {
        const rect = screenApi.dipToScreenRect(window.nativeWindow ?? window, bounds);
        if (
          rect &&
          Number.isFinite(rect.x) &&
          Number.isFinite(rect.y) &&
          Number.isFinite(rect.width) &&
          Number.isFinite(rect.height)
        ) {
          return {
            x: Math.round(rect.x),
            y: Math.round(rect.y),
            width: Math.round(rect.width),
            height: Math.round(rect.height),
          };
        }
      } catch {
        // 换算失败：落到 scaleFactor 兜底。
      }
    }
    const scale = petScaleFactor(screenApi, bounds);
    return {
      x: Math.round(bounds.x * scale),
      y: Math.round(bounds.y * scale),
      width: Math.round(bounds.width * scale),
      height: Math.round(bounds.height * scale),
    };
  }

  /**
   * 物理屏幕坐标 → 窗口内局部坐标（CSS / DIP）。
   *
   * 优先 `screen.screenToDipPoint`；测试桩没有该 API 时回退除以 `scaleFactor`。
   * 再减去窗口原点 `bounds.x` / `bounds.y`（同为 DIP）得到页面可直接用的局部坐标。
   */
  private petPointToLocal(window: PetWindowLike, x: number, y: number): { x: number; y: number } {
    const screenApi = petScreenApi();
    let dipX = x;
    let dipY = y;
    let converted = false;
    if (typeof screenApi?.screenToDipPoint === "function") {
      try {
        const point = screenApi.screenToDipPoint({ x, y });
        if (point && Number.isFinite(point.x) && Number.isFinite(point.y)) {
          dipX = point.x;
          dipY = point.y;
          converted = true;
        }
      } catch {
        // 换算失败：落到 scaleFactor 兜底。
      }
    }
    let bounds: PetWindowBounds | null = null;
    try {
      bounds = typeof window.getBounds === "function" ? window.getBounds() : null;
    } catch {
      bounds = null;
    }
    if (!bounds) {
      bounds = this.currentBounds() ?? { x: 0, y: 0, width: 0, height: 0 };
    }
    if (!converted) {
      const scale = petScaleFactor(screenApi, bounds);
      dipX = x / scale;
      dipY = y / scale;
    }
    return { x: Math.round(dipX - bounds.x), y: Math.round(dipY - bounds.y) };
  }

  /** 此刻是否应该开着钩子：穿透态 + 窗口可见 + 未在销毁。 */
  private shouldWatchMouseHook(window: PetWindowLike | null): window is PetWindowLike {
    if (!window || window.isDestroyed()) {
      return false;
    }
    if (this.closing || this.config.clickThrough !== true) {
      return false;
    }
    if (!this.shown) {
      return false;
    }
    try {
      return window.isVisible();
    } catch {
      return false;
    }
  }

  /** 按当前穿透态 / 可见性启停钩子与轮询（幂等：已开着时只做空操作）。 */
  private syncMouseHook(window: PetWindowLike | null = this.window): void {
    if (!this.shouldWatchMouseHook(window)) {
      this.stopMouseHook();
      return;
    }
    if (this.mouseHookOn) {
      return;
    }
    this.mouseHookOn = true;
    this.postMouseHook({ enabled: true });
    this.syncMouseHookBounds(window, true);
    this.startMouseHookPoll();
  }

  private startMouseHookPoll(): void {
    if (this.mouseHookPolling || this.mouseHookPollTimer !== null) {
      return;
    }
    // 长轮询主循环：daemon 侧按 Condvar 挂起最多 25s（空闲零请求，命中 <1ms 返回）。
    void this.pollMouseHook();
  }

  private scheduleMouseHookNext(delayMs: number): void {
    if (!this.mouseHookOn || this.mouseHookPollTimer !== null) {
      return;
    }
    this.mouseHookPollTimer = setTimeout(() => {
      this.mouseHookPollTimer = null;
      if (this.mouseHookOn) {
        void this.pollMouseHook();
      }
    }, delayMs);
  }

  /** 卸载钩子 + 停轮询（仅在真的开过时才发 `{ enabled: false }`，平时零请求）。 */
  private stopMouseHook(): void {
    const wasOn = this.mouseHookOn;
    this.mouseHookOn = false;
    this.mouseHookPolling = false;
    if (this.mouseHookAbort) {
      try {
        this.mouseHookAbort.abort();
      } catch {
        // ignore
      }
      this.mouseHookAbort = null;
    }
    if (this.mouseHookPollTimer !== null) {
      clearTimeout(this.mouseHookPollTimer);
      this.mouseHookPollTimer = null;
    }
    this.clearMouseHookBoundsTimer();
    if (wasOn) {
      this.postMouseHook({ enabled: false });
    }
  }

  private clearMouseHookBoundsTimer(): void {
    if (this.mouseHookBoundsTimer !== null) {
      clearTimeout(this.mouseHookBoundsTimer);
      this.mouseHookBoundsTimer = null;
    }
  }

  /** 把桌宠窗物理边界推给鼠标钩子；`immediate` 用于首次开启，其余走 120ms 节流。 */
  private syncMouseHookBounds(window: PetWindowLike, immediate = false): void {
    const push = (): void => {
      if (!this.mouseHookOn || window.isDestroyed()) {
        return;
      }
      const bounds = this.petBoundsPhysical(window);
      if (!bounds) {
        return;
      }
      this.postMouseHook({
        enabled: true,
        bounds: { x: bounds.x, y: bounds.y, w: bounds.width, h: bounds.height },
      });
    };
    if (immediate) {
      this.clearMouseHookBoundsTimer();
      push();
      return;
    }
    if (this.mouseHookBoundsTimer !== null) {
      return;
    }
    this.mouseHookBoundsTimer = setTimeout(() => {
      this.mouseHookBoundsTimer = null;
      push();
    }, MOUSE_HOOK_BOUNDS_THROTTLE_MS);
  }

  /** 窗口矩形变了（move / resize / setBounds）时（节流）同步物理边界；钩子没开时空操作。 */
  private notifyMouseHookBounds(window: PetWindowLike | null = this.window): void {
    if (!window || window.isDestroyed() || !this.mouseHookOn) {
      return;
    }
    this.syncMouseHookBounds(window, false);
  }

  /** `GET /api/pet/mouse-hook/poll?wait=25000`：长轮询等待命中坐标，拿到后立即打开环形菜单。 */
  private async pollMouseHook(): Promise<void> {
    if (this.mouseHookPolling) {
      return;
    }
    const window = this.window;
    if (!window || window.isDestroyed() || !this.mouseHookOn) {
      return;
    }
    const target = this.petDaemonTarget();
    if (!target || typeof fetch !== "function") {
      this.scheduleMouseHookNext(500);
      return;
    }
    this.mouseHookPolling = true;
    const startedAt = Date.now();
    const controller = typeof AbortController === "function" ? new AbortController() : null;
    this.mouseHookAbort = controller;
    let failed = false;
    try {
      const response = await fetch(`${target.base}/api/pet/mouse-hook/poll?wait=25000`, {
        method: "GET",
        headers: this.petRouteHeaders(target.token),
        cache: "no-store",
        ...(controller ? { signal: controller.signal } : {}),
      });
      if (!response || !response.ok) {
        failed = true;
        return;
      }
      const payload = (await response.json()) as {
        ok?: unknown;
        event?: { x?: unknown; y?: unknown } | null;
      } | null;
      const event = payload?.event;
      if (!event || typeof event !== "object") {
        return;
      }
      const px = Number(event.x);
      const py = Number(event.y);
      if (!Number.isFinite(px) || !Number.isFinite(py)) {
        return;
      }
      // 回包到达时钩子可能已被卸载（窗口隐藏 / 关掉穿透 / 已销毁）：此时丢弃本次命中，
      // 免得在隐藏窗上把 `radialOpen` 置成 true、下次显示时穿透态回不来。
      if (!this.mouseHookOn || window.isDestroyed() || this.window !== window) {
        return;
      }
      this.openRadialAt(window, px, py);
    } catch {
      failed = true;
      // daemon 重启中 / 网络抖动 / 主动 abort：退出或退避重试。
    } finally {
      if (this.mouseHookAbort === controller) {
        this.mouseHookAbort = null;
      }
      this.mouseHookPolling = false;
      if (this.mouseHookOn && this.window === window && !window.isDestroyed()) {
        const elapsed = Date.now() - startedAt;
        // 真实长轮询耗时数秒后可直接续接；若服务端/单测桩即时返回或出错，留出退避防紧循环。
        const nextDelay = failed ? 500 : elapsed < 50 ? MOUSE_HOOK_POLL_MS : 16;
        this.scheduleMouseHookNext(nextDelay);
      }
    }
  }

  /** 命中后立刻解除穿透（菜单要能点），并把局部坐标派发 `open-radial` 给 host.html。 */
  private openRadialAt(window: PetWindowLike, x: number, y: number): void {
    if (!window || window.isDestroyed()) {
      return;
    }
    this.radialOpen = true;
    this.applyInteraction(window);
    const local = this.petPointToLocal(window, x, y);
    this.dispatchRadial(window, local.x, local.y);
  }

  /** 向显示窗派发 `{ type: "open-radial", x, y }`（窗口内局部坐标）。 */
  private dispatchRadial(window: PetWindowLike, x: number, y: number): void {
    if (typeof window.executeJavaScript !== "function") {
      return;
    }
    const payload = JSON.stringify({ type: "open-radial", x: Math.round(x), y: Math.round(y) });
    const code =
      `(function(){try{var send=window.__lunacPetDispatchMessage;` +
      `if(typeof send!=="function"){return false;}` +
      `send(${payload});return true;}catch(e){return false;}})()`;
    this.runScript(window, code);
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

/** 切片 2：主进程需要的 `screen` 子集（多屏混合 DPI 换算 / 兜底 scaleFactor）。 */
interface PetScreenApi {
  dipToScreenRect?: (window: unknown, rect: PetWindowBounds) => PetWindowBounds;
  screenToDipPoint?: (point: { x: number; y: number }) => { x: number; y: number };
  getDisplayMatching?: (rect: PetWindowBounds) => { scaleFactor?: number };
}

function petScreenApi(): PetScreenApi | null {
  const electron = electronRuntime() as unknown as { screen?: PetScreenApi } | null;
  return electron?.screen ?? null;
}

function petScaleFactor(screenApi: PetScreenApi | null, bounds: PetWindowBounds): number {
  let scale = 1;
  try {
    const display = screenApi?.getDisplayMatching?.(bounds);
    const raw = Number(display?.scaleFactor);
    if (Number.isFinite(raw) && raw > 0) {
      scale = raw;
    }
  } catch {
    // 拿不到屏幕信息：按 1 处理。
  }
  return scale;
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
