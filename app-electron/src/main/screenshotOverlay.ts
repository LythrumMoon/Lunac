/**
 * Batch 14（Shot-2）：自研 Electron 全屏截屏覆层 + 就地标注工具栏 + 2 秒预览浮窗。
 *
 * 之前 `ScreenshotPane` 点「开始截屏」会打 `POST /api/tools/ocr/capture`，那是拉起
 * **Windows 系统截屏**——系统浮层上没有 Lunac 的标注工具栏（矩形 / 箭头 / 画笔 /
 * 文字 / 马赛克）、没有 Lunac 的保存目录与历史。这里改成自己抓帧，**零外部依赖**：
 *
 *   `desktopCapturer.getSources({ types: ["screen"], thumbnailSize })`
 *     → 冻结帧（data URL）
 *     → `fullscreen`：直接落盘 + 复制剪贴板 + 推历史 + 右下角 2 秒预览浮窗；
 *     → `region` / `window` / `delayed`：在目标显示器上开一个无边框、置顶的全屏
 *       `BrowserWindow`，载入内联 `data:` URL 页面（同一份 HTML/Canvas，**不需要新增
 *       Vite 入口**）：暗色遮罩 + 拖动框选 + 选区下方紧凑标注工具栏，确认后经 preload
 *       桥 `lunac:screenshot-overlay-commit` 把裁剪结果交回这里，统一落盘 / 历史 / 预览。
 *
 * 落盘复用 `screenshotStore.saveScreenshot()`（同样的文件名规则、撞名后缀与目录
 * 校验），剪贴板走 `clipboard.writeImage`，历史经 `lastSaved` + `lunac:screenshot-saved`
 * 推给渲染层。全程不碰系统截屏，也不依赖任何三方 npm 包。
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";

export interface WindowSnapRect {
  x: number;
  y: number;
  w: number;
  h: number;
  title: string;
}

/** 支持的截屏模式（与 `ScreenshotPane.tsx` 的 `ShotMode` 一致）。 */
export type ScreenshotMode = "region" | "fullscreen" | "window" | "delayed";

/** 截屏完成后推给渲染层的历史条目。 */
export interface ScreenshotSavedPayload {
  path: string;
  at: number;
  width: number;
  height: number;
  /** Batch 15：这条历史是哪一种模式截出来的（渲染层按模式筛选历史）。 */
  mode: ScreenshotMode;
}

export interface ScreenshotOverlayStartResult {
  ok: boolean;
  /** 立即完成（全屏）时带回落盘条目。 */
  saved?: ScreenshotSavedPayload;
  error?: string;
}

/**
 * Batch 15：覆层页面回传通道的哨兵前缀。
 *
 * `data:` URL 覆层页与主进程之间**不再只依赖 preload 桥**：preload 是否挂上
 * 取决于构建产物路径（打包 / 热更 / 未编译 `dist/preload/index.js` 时都可能缺），
 * 一旦缺了，覆层的回传就点了没反应。这里加一条
 * 独立的 `console.log` 哨兵通道：主进程用 `webContents.on("console-message")`
 * 监听，读到 `LUNAC_SHOT::<json>` 就当作一次 commit / cancel。
 */
export const OVERLAY_BRIDGE_SENTINEL = "LUNAC_SHOT::";

/** 延时截屏默认等 3 秒（给用户把鼠标 / 窗口摆到位的余地）。 */
export const SCREENSHOT_DELAY_MS = 3000;
/** 预览浮窗自动关闭时间。 */
export const PREVIEW_AUTO_CLOSE_MS = 2000;
/** 预览浮窗尺寸（DIP）。 */
export const PREVIEW_WIDTH = 264;
export const PREVIEW_HEIGHT = 172;
/** 输入是 PNG 却超过这个字节数：判为坏包，不落盘。 */
export const MAX_CAPTURE_BYTES = 64 * 1024 * 1024;

/**
 * Wave 4A：桌面贴图（Pin）窗口的 console 哨兵前缀。
 *
 * 贴图窗是独立的一次性窗口（不带 preload），页面与主进程之间只走这条
 * `console.log` 哨兵通道：`LUNAC_PIN::{"t":"move","x":..,"y":..}`。
 */
export const PIN_WINDOW_SENTINEL = "LUNAC_PIN::";
/** 贴图缩放范围（1.0 = 初始贴合尺寸）。 */
export const PIN_MIN_SCALE = 0.3;
export const PIN_MAX_SCALE = 3.0;
/** 贴图窗口透明度范围。 */
export const PIN_MIN_OPACITY = 0.25;
export const PIN_MAX_OPACITY = 1.0;
/** 贴图初始尺寸最多占屏幕工作区的比例（超出等比缩回，绝不溢出）。 */
export const PIN_MAX_SCREEN_RATIO = 0.8;

/** 覆层窗口的 kind：preload 用它决定是否挂上 commit 桥。 */
export const OVERLAY_WINDOW_KIND = "screenshot-overlay";

/**
 * Slice 3：预热覆层窗收到画面帧的 IPC 通道。
 *
 * 覆层壳页面加载一次后常驻隐藏；每次截屏只把 `{ dataUrl, mode, windowRects }`
 * 通过这条通道瞬时推给已经就绪的页面，不再重新 loadFile 一个几 MB 的 HTML。
 */
export const OVERLAY_FRAME_CHANNEL = "lunac:shot-frame";

/**
 * daemon 窗口边界查询的硬超时（毫秒）：抓帧与枚举**并行**跑，枚举超时就按
 * 无吸附降级（`[]`），绝不阻塞热键唤起。
 */
const SNAP_TIMEOUT_MS = 150;

/**
 * Slice 3：原生 `BitBlt` 抓屏的硬超时（毫秒）。daemon 未就绪 / 端口没开 / 慢一帧
 * 就直接放弃并回退到 `desktopCapturer`，绝不让热键唤起卡住。
 */
const NATIVE_CAPTURE_TIMEOUT_MS = 250;

/** BMP 文件头定长：14 字节 BITMAPFILEHEADER + 40 字节 BITMAPINFOHEADER。 */
const BMP_HEADER_BYTES = 54;

/** Slice 3：原生抓屏要的物理像素区域（daemon `?x=&y=&w=&h=`）。 */
export interface NativeCaptureRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

/**
 * 一帧待显示的整屏画面：
 *   · `dataUrl` —— `desktopCapturer` 缩略图（PNG / JPEG，base64）；
 *   · `bmp`     —— Slice 3 原生 `BitBlt` 抓屏的无压缩 BMP 原始字节。
 * 两者互斥：有 `bmp` 时唤起阶段零 base64、零 PNG/JPEG 编码。
 */
interface CapturedFrame {
  dataUrl: string;
  bounds: { x: number; y: number; width: number; height: number };
  scaleFactor: number;
  bmp?: Uint8Array;
  mime?: string;
}

/** 运行期 Electron 依赖：惰性 require，让本模块在纯 vitest 下也能 import。 */
type ElectronRuntime = typeof import("electron");

let cachedElectron: ElectronRuntime | null | undefined;

function electronRuntime(): ElectronRuntime | null {
  if (cachedElectron !== undefined) {
    return cachedElectron;
  }
  try {
    // eslint-disable-next-line @typescript-eslint/no-var-requires
    cachedElectron = require("electron") as ElectronRuntime;
  } catch {
    cachedElectron = null;
  }
  return cachedElectron;
}

/** 可注入的依赖（单测替身；不给就走真实 Electron）。 */
export interface ScreenshotOverlayDeps {
  electron?: Partial<ElectronRuntime>;
  root: string;
  /** 默认保存目录（相对数据根）：`ModuleData/screenshot/`。 */
  defaultDir?: string;
  /** 落盘实现；不给就用 `screenshotStore.saveScreenshot`。 */
  save?: (root: string, data: string, dir?: string) => { ok: boolean; path?: string; error?: string };
  /** 落盘后的通知出口（主进程广播 `lunac:screenshot-saved`）。 */
  notify?: (payload: ScreenshotSavedPayload) => void;
  /** 点击右下角预览浮窗 → 直接跳转到工具箱对应截屏历史记录。 */
  onOpenHistory?: (savedPath: string) => void;
  /** 延时截屏等待时长（测试里调小）。 */
  delayMs?: number;
  /** 预览浮窗存活时长（测试里调小）。 */
  previewMs?: number;
  /**
   * Slice 2：从 daemon `GET /api/tools/screenshot/windows` 取真实窗口边界
   * （纯 Win32 FFI 枚举，<2ms）。不给 / 失败时覆层拿不到吸附目标。
   *
   * Slice A2：参数是本次要排除的 HWND 逗号列表（覆层窗 / 预览浮窗），
   * 拿不到句柄时为 `undefined`，实现方据此安全省略 `exclude_hwnd`。
   */
  windowRects?: (excludeHwnd?: string) => Promise<WindowSnapRect[]>;
  /**
   * Slice 3：原生 `BitBlt` 抓屏（daemon `GET /api/tools/screenshot/capture`）。
   * 与 `windowRects` 同源：主进程注入后唤起阶段直接拿无压缩 BMP 字节，
   * 跳过 `desktopCapturer` 与整屏 PNG/JPEG 编码。不给 / 失败 / 超时则无缝回退。
   */
  captureNative?: (rect: NativeCaptureRect) => Promise<ArrayBuffer | Uint8Array | null>;
  /**
   * Slice 3：daemon 认证信息（与 `windowRects` 同源）。只给它就由本模块自己
   * `fetch` 原生抓屏路由；`captureNative` 优先于它。
   */
  daemonAuth?: () => { baseUrl: string; token?: string } | null;
  /**
   * Wave 4A：贴图（Pin）——把选区 PNG 交给主进程钉成独立桌面置顶浮窗。
   * 贴图不落盘、不进历史，只挂在桌面上。
   */
  pin?: (dataUrl: string, width: number, height: number) => void;
}

/** 覆层页面回传的裁剪结果。 */
export interface OverlayCommit {
  dataUrl: string;
  width: number;
  height: number;
  /** `ocr` = 用户点了「OCR 识别」，除了落盘还要提示直达 OCR。 */
  ocr?: boolean;
  /** Wave 4A：`pin` = 贴图（创建桌面置顶浮窗，不落盘）。 */
  action?: string;
}

/**
 * Slice A2：把 BrowserWindow 的原生窗口句柄（Win32 HWND）读成十进制字符串，用于
 * daemon `exclude_hwnd=` 的精准排除。8 字节（64 位）走 `readBigUInt64LE`，4 字节
 * （32 位）走 `readUInt32LE`；测试桩没有 `getNativeWindowHandle` / 句柄读不出来
 * 一律返回 `null`（调用方据此安全省略该参数）。
 */
export function nativeHandleToDecimal(
  win: { getNativeWindowHandle?: () => unknown } | null | undefined,
): string | null {
  if (!win || typeof win.getNativeWindowHandle !== "function") {
    return null;
  }
  let handle: unknown;
  try {
    handle = win.getNativeWindowHandle();
  } catch {
    return null;
  }
  const buffer = handle as {
    length?: unknown;
    readBigUInt64LE?: (offset: number) => bigint;
    readUInt32LE?: (offset: number) => number;
  } | null;
  if (!buffer || typeof buffer.length !== "number") {
    return null;
  }
  try {
    if (buffer.length >= 8 && typeof buffer.readBigUInt64LE === "function") {
      return buffer.readBigUInt64LE(0).toString();
    }
    if (buffer.length >= 4 && typeof buffer.readUInt32LE === "function") {
      return String(buffer.readUInt32LE(0));
    }
  } catch {
    return null;
  }
  return null;
}

/**
 * Slice 2：把 daemon 给的**物理像素桌面绝对坐标**换算成覆层页面的 CSS 像素坐标，
 * 并丢掉不在本显示器内的窗口（跨屏窗口按与显示器的交叠部分裁剪）。
 */
export function scaleSnapRects(
  rects: WindowSnapRect[],
  frame: {
    bounds: { x: number; y: number; width: number; height: number };
    scaleFactor?: number;
  },
): WindowSnapRect[] {
  const factor = frame.scaleFactor && frame.scaleFactor > 0 ? frame.scaleFactor : 1;
  const originX = frame.bounds.x * factor;
  const originY = frame.bounds.y * factor;
  const width = frame.bounds.width * factor;
  const height = frame.bounds.height * factor;
  const out: WindowSnapRect[] = [];
  for (const rect of rects ?? []) {
    if (!rect || !Number.isFinite(rect.x) || !Number.isFinite(rect.y)) {
      continue;
    }
    const w = Number(rect.w ?? 0);
    const h = Number(rect.h ?? 0);
    if (!(w > 0) || !(h > 0)) {
      continue;
    }
    const left = Math.max(rect.x, originX);
    const top = Math.max(rect.y, originY);
    const right = Math.min(rect.x + w, originX + width);
    const bottom = Math.min(rect.y + h, originY + height);
    if (right - left < 1 || bottom - top < 1) {
      continue;
    }
    out.push({
      x: (left - originX) / factor,
      y: (top - originY) / factor,
      w: (right - left) / factor,
      h: (bottom - top) / factor,
      title: typeof rect.title === "string" ? rect.title : "",
    });
  }
  return out;
}

/**
 * Slice 3：把 Electron 显示器边界（DIP）换算成 daemon 原生抓屏要的物理像素矩形
 * （`x/y/w/h` 都按 `scaleFactor` 放大并取整）。宽高非正（无显示器 / 测试桩）返回
 * null，调用方直接回退到 `desktopCapturer`。
 */
export function nativeCaptureRect(display: {
  bounds?: { x: number; y: number; width: number; height: number };
  scaleFactor?: number;
}): NativeCaptureRect | null {
  const factor = display.scaleFactor && display.scaleFactor > 0 ? display.scaleFactor : 1;
  const bounds = display.bounds;
  if (!bounds) {
    return null;
  }
  const w = Math.round(bounds.width * factor);
  const h = Math.round(bounds.height * factor);
  if (!(w > 0) || !(h > 0)) {
    return null;
  }
  return {
    x: Math.round(bounds.x * factor),
    y: Math.round(bounds.y * factor),
    w,
    h,
  };
}

/** 惰性引用 `screenshotStore`，避免与主进程入口形成静态耦合。 */
function saveViaStore(
  root: string,
  data: string,
  dir?: string,
): { ok: boolean; path?: string; error?: string } {
  // eslint-disable-next-line @typescript-eslint/no-var-requires
  const store = require("./screenshotStore") as typeof import("./screenshotStore");
  return store.saveScreenshot(root, data, dir);
}

/** data URL 的字节数（用于坏包闸门；非 base64 / 非 PNG 返回 -1）。 */
export function captureBytes(dataUrl: string): number {
  const raw = (dataUrl ?? "").trim();
  if (!raw.startsWith("data:image/png") || !raw.includes(";base64,")) {
    return -1;
  }
  const body = raw.slice(raw.indexOf(",") + 1).trim();
  if (!body) {
    return -1;
  }
  return Math.floor((body.length * 3) / 4);
}

/** 单例控制器：同一时刻只允许一个截屏覆层 / 预览窗。 */
export class ScreenshotOverlayController {
  private readonly deps: ScreenshotOverlayDeps;
  private overlay: import("electron").BrowserWindow | null = null;
  /** 当前 `overlay` 是否是 warmup 预热的常驻隐藏窗（只隐藏复用，不销毁）。 */
  private overlayWarm = false;
  /** 预热窗的壳页面是否已经加载完（没完不往里推帧，回退一次性流程）。 */
  private overlayReady = false;
  /** 覆层当前是否对用户可见（预热窗常驻隐藏时 `overlay` 不为 null 但不可见）。 */
  private overlayVisible = false;
  private preview: import("electron").BrowserWindow | null = null;
  private previewTimer: NodeJS.Timeout | null = null;
  private pendingTimer: NodeJS.Timeout | null = null;
  private pendingCancel: (() => void) | null = null;
  private busy = false;
  private latest: ScreenshotSavedPayload | null = null;
  private overlayDir = "";
  private overlayMode: ScreenshotMode = "region";
  /** Batch 27：覆层 HTML 的临时文件路径（关闭覆层时删除，不留在磁盘上）。 */
  private overlayTempFile = "";
  /** console 哨兵分片重组用的状态（见 `handleOverlaySentinel`）。 */
  private chunkId = "";
  private chunks: string[] = [];
  private chunkWidth = 0;
  private chunkHeight = 0;
  private chunkOcr = false;
  /** Wave 4A：分片回传里携带的动作（`pin` = 贴图）。 */
  private chunkAction = "";

  constructor(deps: ScreenshotOverlayDeps) {
    this.deps = deps;
  }

  /** 最近一次落盘的历史条目（渲染层挂载后来取一次即可对齐）。 */
  get lastSaved(): ScreenshotSavedPayload | null {
    return this.latest;
  }

  /** 覆层 / 预览窗是否还开着（退出与状态用）。 */
  get active(): boolean {
    return this.overlayVisible || this.preview !== null;
  }

  /** 中止等待中的延时截屏并关掉浮窗（退出 / 切模式时调）。 */
  dispose(): void {
    if (this.pendingTimer) {
      clearTimeout(this.pendingTimer);
      this.pendingTimer = null;
    }
    // 让正在等待的 `start()` 立刻返回，而不是挂到延时结束。
    this.pendingCancel?.();
    this.pendingCancel = null;
    this.busy = false;
    // 退出应用才真正销毁覆层窗（预热窗平时只隐藏）。
    this.destroyOverlay();
    this.closePreview();
  }

  /** 真正销毁覆层窗 + 清掉临时 HTML（只在退出 / 回收预热窗时走）。 */
  private destroyOverlay(): void {
    const win = this.overlay;
    this.overlay = null;
    this.overlayWarm = false;
    this.overlayReady = false;
    this.overlayVisible = false;
    if (win && !win.isDestroyed()) {
      win.destroy();
    }
    // Batch 27：临时 HTML 文件跟着覆层一起清掉。
    this.removeOverlayTempFile();
  }

  /**
   * Slice 3：极速唤起——提前建好一个**隐藏的常驻覆层窗**，只加载一次极简壳
   * 页面（不嵌任何大图、不写临时文件）。截屏时把画面帧瞬时推给这个已就绪的窗
   * 再 `setBounds → show`，省掉 BrowserWindow 冷启动与几 MB HTML 的解析。
   * 失败 / 无 Electron 时静默跳过（`start()` 会回退到一次性创建流程）。
   */
  warmup(): void {
    if (this.overlay && this.overlayWarm && !this.overlay.isDestroyed()) {
      return;
    }
    if (this.overlay && !this.overlayWarm) {
      // 已经有一次性的覆层在跑，不打扰它。
      return;
    }
    const electron = this.deps.electron ?? electronRuntime();
    if (!electron?.BrowserWindow) {
      return;
    }
    try {
      const win = this.createOverlayWindow(electron, this.primaryBounds(electron));
      // Slice A2：预热窗常驻隐藏，隐藏态必须开后台节流省电（显示前再关掉）。
      this.setBackgroundThrottling(win, true);
      if (typeof win.webContents?.on === "function") {
        win.webContents.on("did-finish-load", () => {
          if (this.overlay === win && !win.isDestroyed()) {
            this.overlayReady = true;
          }
        });
      }
      this.overlay = win;
      this.overlayWarm = true;
      this.overlayReady = false;
      this.overlayVisible = false;
      const shell = overlayHtml({ mode: "region", png: "" });
      void win.loadURL(`data:text/html;charset=utf-8,${encodeURIComponent(shell)}`);
    } catch {
      this.overlay = null;
      this.overlayWarm = false;
      this.overlayReady = false;
      this.overlayVisible = false;
    }
  }

  /** 预热窗先摆在主显示器（真正的显示器边界在 `setBounds` 时再对齐）。 */
  private primaryBounds(electron: Partial<ElectronRuntime>): {
    x: number;
    y: number;
    width: number;
    height: number;
  } {
    try {
      const display =
        electron.screen?.getPrimaryDisplay?.() ??
        electron.screen?.getDisplayNearestPoint?.({ x: 0, y: 0 });
      if (display?.bounds) {
        return { ...display.bounds };
      }
    } catch {
      // 拿不到显示器信息时用占位尺寸，setBounds 会再纠正。
    }
    return { x: 0, y: 0, width: 1280, height: 720 };
  }

  /** 建一个隐藏的覆层窗（预热路径与一次性回退路径共用）。 */
  private createOverlayWindow(
    electron: Partial<ElectronRuntime>,
    bounds: { x: number; y: number; width: number; height: number },
  ): import("electron").BrowserWindow {
    if (!electron.BrowserWindow) {
      throw new Error("没有 Electron BrowserWindow，无法创建截屏覆层窗");
    }
    const preload = path.join(__dirname, "..", "preload", "index.js");
    const win = new electron.BrowserWindow({
      x: Math.round(bounds.x),
      y: Math.round(bounds.y),
      width: Math.round(bounds.width),
      height: Math.round(bounds.height),
      frame: false,
      transparent: false,
      backgroundColor: "#101013",
      resizable: false,
      movable: false,
      skipTaskbar: true,
      alwaysOnTop: true,
      fullscreenable: false,
      show: false,
      webPreferences: {
        preload,
        contextIsolation: true,
        nodeIntegration: false,
        sandbox: false,
        // 覆层必须先完成绘制再显示；后台节流会让首帧迟迟不画。
        backgroundThrottling: false,
        // preload 用它决定挂 `__lunacShotCommit` 桥（见 preload/index.ts）。
        additionalArguments: [`--lunac-window-kind=${OVERLAY_WINDOW_KIND}`],
      },
    });
    win.setAlwaysOnTop(true, "screen-saver");
    /**
     * Batch 15：回传通道双保险。preload 桥（`window.__lunacShotCommit`）在
     * `dist/preload/index.js` 存在时才挂得上；一旦缺它，覆层就回传不了结果。
     * 这里再挂一条 `console.log` 哨兵通道：覆层页优先用 preload 桥，桥不在才走哨兵。
     */
    // Batch 27：Electron 33.4.11 传的是 `(event, level: number, message, line,
    // sourceId)`，不再是 `(event, details: { message })`。两种签名都收。
    win.webContents.on(
      "console-message",
      (_event: unknown, levelOrDetails: unknown, legacyMessage?: unknown) => {
        const text =
          typeof legacyMessage === "string"
            ? legacyMessage
            : typeof (levelOrDetails as { message?: unknown } | undefined)?.message === "string"
              ? (levelOrDetails as { message: string }).message
              : "";
        this.handleOverlaySentinel(text);
      },
    );
    win.on("closed", () => {
      if (this.overlay === win) {
        this.overlay = null;
        this.overlayWarm = false;
        this.overlayReady = false;
        this.overlayVisible = false;
      }
    });
    return win;
  }

  private closeOverlay(): void {
    const win = this.overlay;
    this.overlayVisible = false;
    this.overlayDir = "";
    this.chunkId = "";
    this.chunks = [];
    this.chunkAction = "";
    if (win && this.overlayWarm && !win.isDestroyed()) {
      // 预热窗只隐藏不销毁：下一次截屏直接复用（壳页面与 preload 桥都在）。
      try {
        // Slice A2：隐藏态开后台节流（省电），下一次显示前再关掉。
        this.setBackgroundThrottling(win, true);
        win.hide?.();
      } catch {
        // 隐藏失败不影响下一次 setBounds + show。
      }
      return;
    }
    this.destroyOverlay();
  }

  /**
   * Slice A2：覆层窗隐藏态省电。`setBackgroundThrottling(true)` 让常驻隐藏的预热窗
   * 不再占着渲染循环；每次显示覆层前调 `false`，保证首帧照常绘制。测试桩 / 旧版
   * Electron 没有这个方法时静默跳过。
   */
  private setBackgroundThrottling(win: import("electron").BrowserWindow | null, throttled: boolean): void {
    try {
      const contents = win?.webContents as unknown as {
        setBackgroundThrottling?: (enabled: boolean) => void;
      } | null;
      contents?.setBackgroundThrottling?.(throttled);
    } catch {
      // 节流开关拿不到不影响截屏主流程。
    }
  }

  /** 删掉 `openOverlay` 写出的临时 HTML；缺失 / 被占用都不算错误。 */
  private removeOverlayTempFile(): void {
    const file = this.overlayTempFile;
    this.overlayTempFile = "";
    if (!file) {
      return;
    }
    try {
      fs.rmSync(file, { force: true });
    } catch {
      // 临时文件删不掉不影响截屏主流程，忽略即可。
    }
  }

  private closePreview(): void {
    if (this.previewTimer) {
      clearTimeout(this.previewTimer);
      this.previewTimer = null;
    }
    const win = this.preview;
    this.preview = null;
    if (win && !win.isDestroyed()) {
      win.destroy();
    }
  }

  /** 当前鼠标所在显示器的边界与缩放比（用于并行取窗口边界）。 */
  private displaySnapshot(): {
    bounds: { x: number; y: number; width: number; height: number };
    scaleFactor: number;
  } | null {
    const electron = this.deps.electron ?? electronRuntime();
    if (!electron?.screen) {
      return null;
    }
    try {
      const display = electron.screen.getDisplayNearestPoint(
        electron.screen.getCursorScreenPoint(),
      );
      if (!display?.bounds) {
        return null;
      }
      return { bounds: display.bounds, scaleFactor: display.scaleFactor || 1 };
    } catch {
      return null;
    }
  }

  /** 抓当前鼠标所在显示器的整屏帧（物理像素，优先 JPEG 极速编码降低唤起延迟）。 */
  private async captureScreen(preferFastJpeg = false): Promise<CapturedFrame | null> {
    const electron = this.deps.electron ?? electronRuntime();
    if (!electron?.desktopCapturer || !electron.screen) {
      return null;
    }
    const cursor = electron.screen.getCursorScreenPoint();
    const display = electron.screen.getDisplayNearestPoint(cursor);
    const { bounds, scaleFactor } = display;
    const factor = scaleFactor || 1;
    const size = {
      width: Math.max(1, Math.round(bounds.width * factor)),
      height: Math.max(1, Math.round(bounds.height * factor)),
    };
    const sources = await electron.desktopCapturer.getSources({
      types: ["screen"],
      thumbnailSize: size,
    });
    if (!sources || sources.length === 0) {
      return null;
    }
    const target = sources.find((source) => source.display_id === String(display.id)) ?? sources[0];
    let dataUrl = "";
    if (preferFastJpeg && typeof target.thumbnail.toJPEG === "function") {
      try {
        const jpeg = target.thumbnail.toJPEG(92);
        if (jpeg && jpeg.length > 0) {
          dataUrl = `data:image/jpeg;base64,${jpeg.toString("base64")}`;
        }
      } catch {
        dataUrl = "";
      }
    }
    if (!dataUrl) {
      dataUrl = target.thumbnail.toDataURL();
    }
    if (!dataUrl) {
      return null;
    }
    return { dataUrl, bounds, scaleFactor: factor };
  }

  /**
   * Slice 3：原生 `BitBlt` 抓屏（daemon）。成功时返回无压缩 BMP 字节的帧，
   * 唤起阶段零 PNG/JPEG 编码、零 base64；daemon 未就绪 / 超时 / 报错返回 null。
   */
  private async captureScreenNative(
    display: {
      bounds: { x: number; y: number; width: number; height: number };
      scaleFactor?: number;
    } | null,
  ): Promise<CapturedFrame | null> {
    if (!display) {
      return null;
    }
    const rect = nativeCaptureRect(display);
    if (!rect) {
      return null;
    }
    const bytes = await this.fetchNativeCapture(rect);
    if (!bytes || bytes.byteLength <= BMP_HEADER_BYTES) {
      return null;
    }
    return {
      dataUrl: "",
      bmp: bytes,
      mime: "image/bmp",
      bounds: { ...display.bounds },
      scaleFactor: display.scaleFactor || 1,
    };
  }

  /**
   * Slice 3：覆层抓帧——原生 `BitBlt` 优先（20~50ms、无整屏编码），
   * 失败 / 超时 / 单测没有 daemon 时无缝回退到 `desktopCapturer`。
   */
  private async captureOverlayFrame(
    display: {
      bounds: { x: number; y: number; width: number; height: number };
      scaleFactor?: number;
    } | null,
  ): Promise<CapturedFrame | null> {
    const native = await this.captureScreenNative(display);
    if (native) {
      return native;
    }
    return this.captureScreen(true);
  }

  /**
   * Slice 3：取原生 BMP 字节（`GET /api/tools/screenshot/capture?x=&y=&w=&h=`）。
   *
   * 给了 `captureNative` 就直接用它；只给了 `daemonAuth`（与 `windowRects` 同源）
   * 就由本模块自己 `fetch`。两条路都套 250ms 硬超时：daemon 没起来 / 慢了一帧
   * 就直接返回 null，调用方回退到 `desktopCapturer`，绝不阻塞热键唤起。
   */
  private async fetchNativeCapture(rect: NativeCaptureRect): Promise<Uint8Array | null> {
    const injected = this.deps.captureNative;
    const auth = injected ? null : this.deps.daemonAuth?.() ?? null;
    if (!injected && !auth?.baseUrl) {
      return null;
    }
    let timer: NodeJS.Timeout | null = null;
    let controller: AbortController | null = null;
    try {
      let request: Promise<ArrayBuffer | Uint8Array | null>;
      if (injected) {
        request = Promise.resolve(injected(rect));
      } else if (auth?.baseUrl) {
        const query =
          `?x=${Math.round(rect.x)}&y=${Math.round(rect.y)}` +
          `&w=${Math.round(rect.w)}&h=${Math.round(rect.h)}`;
        const headers: Record<string, string> = {};
        if (auth.token) {
          headers.Authorization = `Bearer ${auth.token}`;
        }
        controller = new AbortController();
        const signal = controller.signal;
        const url = `${auth.baseUrl.replace(/\/+$/, "")}/api/tools/screenshot/capture${query}`;
        request = fetch(url, { headers, signal }).then(async (response) => {
          if (!response || response.status !== 200) {
            return null;
          }
          // daemon 的错误信封是 application/json，别把 JSON 当成位图字节。
          const mime = (response.headers?.get?.("content-type") ?? "").toLowerCase();
          if (mime.includes("application/json")) {
            return null;
          }
          return await response.arrayBuffer();
        });
      } else {
        return null;
      }
      const timeout = new Promise<null>((resolve) => {
        timer = setTimeout(() => resolve(null), NATIVE_CAPTURE_TIMEOUT_MS);
        timer.unref?.();
      });
      const result = await Promise.race([request, timeout]);
      if (!result) {
        return null;
      }
      const bytes = result instanceof Uint8Array ? result : new Uint8Array(result);
      return bytes.byteLength > BMP_HEADER_BYTES ? bytes : null;
    } catch {
      return null;
    } finally {
      if (timer) {
        clearTimeout(timer);
      }
      // 超时后把还在飞的请求掐掉，别占着 loopback 连接。
      try {
        controller?.abort();
      } catch {
        // 中断失败不影响已经拿到的画面 / 回退路径。
      }
    }
  }

  /**
   * 抓帧并按模式启动：`fullscreen` 直接落盘；其余开标注覆层。
   * 不抛错：任何失败都返回 `{ ok: false, error }`，由渲染层说人话。
   */
  async start(mode: ScreenshotMode, saveDir?: string): Promise<ScreenshotOverlayStartResult> {
    if (this.busy) {
      return { ok: false, error: "已有一次截屏正在进行，请先完成或按 Esc 取消" };
    }
    this.busy = true;
    try {
      // 「活动窗口」已并入「区域框选」：旧热键 / 旧历史里的 window 统一归一化。
      const target: ScreenshotMode = mode === "window" ? "region" : mode;
      const wait = target === "delayed" ? (this.deps.delayMs ?? SCREENSHOT_DELAY_MS) : 0;
      if (wait > 0) {
        const cancelled = await new Promise<boolean>((resolve) => {
          this.pendingCancel = () => resolve(true);
          this.pendingTimer = setTimeout(() => {
            this.pendingTimer = null;
            this.pendingCancel = null;
            resolve(false);
          }, wait);
        });
        if (cancelled) {
          return { ok: false, error: "已取消延时截屏" };
        }
      }
      // Slice 3：抓帧与窗口边界**并行**（边界 150ms 硬超时 + 失败降级为 []），
      // 不让枚举拖慢热键唤起。
      const snapFrame = this.displaySnapshot();
      const wantsOverlay = target !== "fullscreen";
      // 补充点 #8：上一次截屏的右下角 2 秒预览浮窗必须在抓屏**之前**关掉，
      // 否则它会盖在屏幕上被 `BitBlt` / `desktopCapturer` 一起截进新图里。
      this.closePreview();
      const [frame, windowRects] = await Promise.all([
        wantsOverlay ? this.captureOverlayFrame(snapFrame) : this.captureScreen(false),
        snapFrame ? this.collectWindowRects(snapFrame) : Promise.resolve<WindowSnapRect[]>([]),
      ]);
      if (!frame) {
        return { ok: false, error: "没能抓到屏幕画面（远程桌面 / 无显示器环境会这样）" };
      }
      if (target === "fullscreen") {
        // 全屏直存要写 PNG 落盘并写剪贴板，这条路径仍用 desktopCapturer 的 data URL。
        const saved = await this.persist(frame.dataUrl, 0, 0, saveDir, {
          preview: frame.dataUrl,
          mode: target,
        });
        if (!saved) {
          return { ok: false, error: "截屏保存失败；请检查保存目录是否可写" };
        }
        return { ok: true, saved };
      }
      // 优先把画面帧瞬时推给预热的常驻覆层窗；预热窗不可用（未预热 / 壳页未就绪 /
      // 单测支没有 send）时优雅回退到一次性创建流程。
      if (!this.pushFrameToWarmOverlay(target, frame, windowRects, saveDir)) {
        if (this.overlay && this.overlayWarm) {
          this.destroyOverlay();
        }
        // Slice 3：一次性路径要把画面嵌进临时 HTML，BMP 原始字节 base64 后是几十 MB
        // 文本；这条冷路径直接改用 desktopCapturer 的 data URL 帧。
        const legacy = frame.bmp ? await this.captureScreen(true) : frame;
        if (!legacy || !legacy.dataUrl) {
          return { ok: false, error: "没能抓到屏幕画面（远程桌面 / 无显示器环境会这样）" };
        }
        this.openOverlay(target, legacy, saveDir, windowRects);
      }
      return { ok: true };
    } catch (error) {
      return { ok: false, error: `截屏失败：${String(error)}` };
    } finally {
      this.busy = false;
    }
  }

  /** 覆层回传的裁剪结果：落盘 + 剪贴板 + 历史 + 预览，然后关覆层。 */
  async commitOverlay(payload: OverlayCommit): Promise<ScreenshotSavedPayload | null> {
    const mode = this.overlayMode;
    const dir = this.overlayDir;
    this.closeOverlay();
    const dataUrl = typeof payload?.dataUrl === "string" ? payload.dataUrl : "";
    if (captureBytes(dataUrl) <= 0) {
      return null;
    }
    const width = Number.isFinite(payload.width) ? Math.round(payload.width) : 0;
    const height = Number.isFinite(payload.height) ? Math.round(payload.height) : 0;
    // Wave 4A：贴图——只把选区 PNG 交给主进程钉成置顶浮窗，不落盘、不进历史。
    if (payload?.action === "pin") {
      this.deps.pin?.(dataUrl, width, height);
      return null;
    }
    return this.persist(dataUrl, width, height, dir, { preview: dataUrl, mode });
  }

  /** 覆层取消（Esc / 取消按钮）。 */
  cancelOverlay(): void {
    this.closeOverlay();
  }

  /** 统一的落盘出口：写盘 → 剪贴板 → 历史广播 → 右下角预览浮窗。 */
  async persist(
    dataUrl: string,
    width: number,
    height: number,
    saveDir?: string,
    opts: { preview?: string; mode?: ScreenshotMode } = {},
  ): Promise<ScreenshotSavedPayload | null> {
    const bytes = captureBytes(dataUrl);
    if (bytes <= 0 || bytes > MAX_CAPTURE_BYTES) {
      return null;
    }
    const electron = this.deps.electron ?? electronRuntime();
    const dir = (saveDir ?? "").trim() || this.deps.defaultDir || "state/apps/screenshot/";
    const result = this.deps.save
      ? this.deps.save(this.deps.root, dataUrl, dir)
      : saveViaStore(this.deps.root, dataUrl, dir);
    if (!result?.ok || !result.path) {
      return null;
    }
    try {
      const image = electron?.nativeImage?.createFromDataURL?.(dataUrl);
      if (image && electron?.clipboard?.writeImage) {
        electron.clipboard.writeImage(image);
      }
    } catch {
      // 剪贴板不可用不影响落盘：用户还能在历史里打开这张图。
    }
    const saved: ScreenshotSavedPayload = {
      path: result.path,
      at: Date.now(),
      width: Math.max(0, width),
      height: Math.max(0, height),
      mode: opts.mode ?? "region",
    };
    this.latest = saved;
    this.deps.notify?.(saved);
    if (opts.preview) {
      this.showPreview(opts.preview, saved.path);
    }
    return saved;
  }

  /** 右下角预览浮窗：无边框置顶，2 秒自动关闭；悬停保活并显示路径，点击直达工具箱历史。 */
  showPreview(dataUrl: string, savedPath = ""): void {
    const electron = this.deps.electron ?? electronRuntime();
    if (!electron?.BrowserWindow || !electron.screen) {
      return;
    }
    this.closePreview();
    const display = electron.screen.getDisplayNearestPoint(
      electron.screen.getCursorScreenPoint(),
    );
    const { bounds } = display;
    const win = new electron.BrowserWindow({
      width: PREVIEW_WIDTH,
      height: PREVIEW_HEIGHT,
      x: Math.round(bounds.x + bounds.width - PREVIEW_WIDTH - 16),
      y: Math.round(bounds.y + bounds.height - PREVIEW_HEIGHT - 16),
      frame: false,
      transparent: true,
      hasShadow: false,
      resizable: false,
      movable: false,
      minimizable: false,
      maximizable: false,
      skipTaskbar: true,
      alwaysOnTop: true,
      focusable: false,
      show: false,
      webPreferences: { sandbox: true, contextIsolation: true, nodeIntegration: false },
    });
    win.setAlwaysOnTop(true, "screen-saver");
    win.setIgnoreMouseEvents(false);
    const armClose = (delayMs: number) => {
      if (this.previewTimer) clearTimeout(this.previewTimer);
      this.previewTimer = setTimeout(() => {
        this.previewTimer = null;
        this.closePreview();
      }, delayMs);
      this.previewTimer.unref?.();
    };
    win.webContents.on(
      "console-message",
      (_event: unknown, levelOrDetails: unknown, legacyMessage?: unknown) => {
        const text =
          typeof legacyMessage === "string"
            ? legacyMessage
            : typeof (levelOrDetails as { message?: unknown } | undefined)?.message === "string"
              ? (levelOrDetails as { message: string }).message
              : "";
        if (text === "LUNAC_PREVIEW::pause") {
          if (this.previewTimer) {
            clearTimeout(this.previewTimer);
            this.previewTimer = null;
          }
        } else if (text === "LUNAC_PREVIEW::resume") {
          armClose(1200);
        } else if (text === "LUNAC_PREVIEW::open-history") {
          this.closePreview();
          this.deps.onOpenHistory?.(savedPath);
        }
      },
    );
    win.once("ready-to-show", () => {
      if (!win.isDestroyed()) {
        win.showInactive();
      }
    });
    win.on("closed", () => {
      if (this.preview === win) {
        this.closePreview();
      }
    });
    void win.loadURL(
      `data:text/html;charset=utf-8,${encodeURIComponent(previewHtml(dataUrl, savedPath))}`,
    );
    this.preview = win;
    armClose(this.deps.previewMs ?? PREVIEW_AUTO_CLOSE_MS);
  }

  /**
   * Slice 2：取当前显示器上的真实窗口边界并换算到覆层坐标系。
   *
   * 有 80ms 硬超时：daemon 未就绪 / 超时 / 抛错都退回空列表，覆层照样秒开
   * （退化成无吸附的普通框选，不会再回到 PowerShell `Add-Type` 的 600~1500ms）。
   */
  private async collectWindowRects(frame: {
    bounds: { x: number; y: number; width: number; height: number };
    scaleFactor?: number;
  }): Promise<WindowSnapRect[]> {
    let timer: NodeJS.Timeout | null = null;
    try {
      const raw = await Promise.race([
        this.fetchWindowRects(),
        new Promise<WindowSnapRect[]>((resolve) => {
          timer = setTimeout(() => resolve([]), SNAP_TIMEOUT_MS);
          timer.unref?.();
        }),
      ]);
      return scaleSnapRects(raw, frame);
    } catch {
      return [];
    } finally {
      if (timer) {
        clearTimeout(timer);
      }
    }
  }

  /**
   * Slice A2：当前需要从窗口枚举里排除的 HWND 列表（覆层窗 + 预览浮窗），十进制
   * 逗号分隔；一个句柄都拿不到（测试桩 / 非 Windows）返回 `undefined`，由实现方
   * 安全省略 `exclude_hwnd`。
   */
  private excludeHwndParam(): string | undefined {
    const handles: string[] = [];
    const overlay = nativeHandleToDecimal(this.overlay);
    if (overlay) {
      handles.push(overlay);
    }
    const preview = nativeHandleToDecimal(this.preview);
    if (preview && !handles.includes(preview)) {
      handles.push(preview);
    }
    return handles.length ? handles.join(",") : undefined;
  }

  /**
   * Slice A2：取真实窗口边界时，把覆层窗（与预览浮窗）的 HWND 拼成 `exclude_hwnd`
   * 交给 daemon，**不再按进程 PID 排除**——否则同进程的效率工具箱 / AI 窗口 /
   * 设置窗这些前景窗口会被一起误杀，覆层就吸附不到它们。
   */
  private fetchWindowRects(): Promise<WindowSnapRect[]> {
    const provider = this.deps.windowRects;
    if (!provider) {
      return Promise.resolve<WindowSnapRect[]>([]);
    }
    const excludeHwnd = this.excludeHwndParam();
    return excludeHwnd === undefined ? provider() : provider(excludeHwnd);
  }

  /**
   * 把画面帧瞬时推给已经就绪的预热覆层窗：`webContents.send` → `setBounds` →
   * `show` → `focus`。预热窗不可用（没预热 / 壳页未加载完 / 单测支无 send）时
   * 返回 false，由调用方回退到一次性创建流程。
   */
  private pushFrameToWarmOverlay(
    mode: ScreenshotMode,
    frame: CapturedFrame,
    windowRects: WindowSnapRect[],
    saveDir?: string,
  ): boolean {
    const win = this.overlay;
    if (!win || !this.overlayWarm || !this.overlayReady || win.isDestroyed()) {
      return false;
    }
    const contents = win.webContents as unknown as {
      send?: (channel: string, payload: unknown) => void;
      focus?: () => void;
    };
    if (typeof contents?.send !== "function") {
      return false;
    }
    this.closePreview();
    this.overlayDir = saveDir ?? "";
    this.overlayMode = mode;
    // Slice A2：显示前关掉后台节流，首帧立刻绘制。
    this.setBackgroundThrottling(win, false);
    try {
      const payload: Record<string, unknown> = {
        dataUrl: frame.dataUrl,
        mode,
        windowRects,
      };
      // Slice 3：原生 BitBlt 的无压缩 BMP 字节直传（零 base64），覆层页用
      // Blob + object URL 解码到 <img>，唤醒阶段完全不做 PNG/JPEG 编码。
      if (frame.bmp && frame.bmp.byteLength > 0) {
        payload.bmpBuffer = Buffer.from(
          frame.bmp.buffer as ArrayBuffer,
          frame.bmp.byteOffset,
          frame.bmp.byteLength,
        );
        payload.mime = frame.mime ?? "image/bmp";
        payload.dataUrl = "";
      }
      contents.send(OVERLAY_FRAME_CHANNEL, payload);
    } catch {
      return false;
    }
    const { bounds } = frame;
    try {
      win.setBounds({
        x: Math.round(bounds.x),
        y: Math.round(bounds.y),
        width: Math.round(bounds.width),
        height: Math.round(bounds.height),
      });
      win.show();
      win.focus();
      contents.focus?.();
    } catch {
      // 显示失败不影响已经推过去的画面；下一次 start 会重新 setBounds。
    }
    this.overlayVisible = true;
    return true;
  }

  /** 在目标显示器上开全屏标注覆层（暗色遮罩 + 框选 + 选区下方工具栏）。 */
  private openOverlay(
    mode: ScreenshotMode,
    frame: CapturedFrame,
    saveDir?: string,
    windowRects: WindowSnapRect[] = [],
  ): void {
    const electron = this.deps.electron ?? electronRuntime();
    if (!electron?.BrowserWindow) {
      throw new Error("没有 Electron BrowserWindow，无法打开截屏覆层");
    }
    this.closeOverlay();
    this.closePreview();
    const { bounds } = frame;
    const win = this.createOverlayWindow(electron, bounds);
    win.once("ready-to-show", () => {
      if (!win.isDestroyed()) {
        // Slice A2：显示前关掉后台节流（隐藏 / 预热期间是开着的）。
        this.setBackgroundThrottling(win, false);
        win.setBounds(bounds);
        win.show();
        win.focus();
        // 覆层是全屏置顶，显示后立刻把焦点抢到 webContents（无边框窗有时
        // 只 `focus()` 拿不到键盘焦点，Esc 就取消不了）。
        win.webContents.focus();
      }
    });
    const comma = frame.dataUrl.indexOf(",");
    const png = comma >= 0 ? frame.dataUrl.slice(comma + 1) : frame.dataUrl;
    const mime = frame.dataUrl.startsWith("data:image/jpeg") ? "image/jpeg" : "image/png";
    // Slice 2：窗口边界改由 daemon 的 Win32 FFI 毫秒级枚举（见 `collectWindowRects`），
    // 这里直接带上吸附目标；取不到时是空数组，覆层依然秒开。
    const html = overlayHtml({ mode, png, mime, windowRects });
    /**
     * Batch 27：几 MB 的 `data:` URL 在 Electron 33 里会被截断，覆层页缺半截
     * 图片直接白屏。改成写临时文件 + `loadFile`，关闭覆层时删掉（见
     * `removeOverlayTempFile`）；测试桩没有 `loadFile` 时退回 `loadURL`。
     */
    const tmpHtml = path.join(
      os.tmpdir(),
      `lunac-shot-overlay-${process.pid}-${Date.now()}.html`,
    );
    try {
      fs.writeFileSync(tmpHtml, html, "utf8");
      this.overlayTempFile = tmpHtml;
      if (typeof win.loadFile === "function") {
        void win.loadFile(tmpHtml);
      } else {
        void win.loadURL(`data:text/html;charset=utf-8,${encodeURIComponent(html)}`);
      }
    } catch {
      // 临时文件写不出来（或 loadFile 同步抛错）也不能让覆层开不了，直接退回
      // data URL。已经落盘的文件路径要留着，`closeOverlay` 才能把它删掉。
      void win.loadURL(`data:text/html;charset=utf-8,${encodeURIComponent(html)}`);
    }
    this.overlay = win;
    this.overlayWarm = false;
    this.overlayReady = false;
    this.overlayVisible = true;
    this.overlayDir = saveDir ?? "";
    this.overlayMode = mode;
  }

  /**
   * 读覆层页的 `console.log` 哨兵：`LUNAC_SHOT::{"type":...}`。
   *
   * 这是 preload 桥之外的第二条回传通道（见 `openOverlay` 注释）。数据 URL 可能
   * 有好几 MB，单条 console 消息会被截断，所以覆层页把 PNG 按 256KB 分片发
   * （`type: "chunk"`），这里按 `id` 拼回整包再落盘。
   */
  private handleOverlaySentinel(message: string): void {
    const raw = String(message ?? "");
    if (!raw.startsWith(OVERLAY_BRIDGE_SENTINEL)) {
      return;
    }
    let payload: unknown;
    try {
      payload = JSON.parse(raw.slice(OVERLAY_BRIDGE_SENTINEL.length));
    } catch {
      return;
    }
    const record = (payload ?? {}) as {
      type?: unknown;
      id?: unknown;
      index?: unknown;
      total?: unknown;
      data?: unknown;
      dataUrl?: unknown;
      width?: unknown;
      height?: unknown;
      ocr?: unknown;
      action?: unknown;
    };
    if (record.type === "cancel") {
      this.cancelOverlay();
      return;
    }
    // 单片整包（兼容旧页面的 `commit` 形态）。
    if (typeof record.dataUrl === "string" && record.dataUrl) {
      void this.commitOverlay({
        dataUrl: record.dataUrl,
        width: Number(record.width ?? 0),
        height: Number(record.height ?? 0),
        ocr: record.ocr === true,
        action: typeof record.action === "string" && record.action ? record.action : undefined,
      });
      return;
    }
    if (record.type !== "chunk") {
      return;
    }
    const id = String(record.id ?? "");
    const total = Math.max(1, Math.trunc(Number(record.total ?? 0)));
    const index = Math.trunc(Number(record.index ?? -1));
    if (!id || index < 0 || index >= total) {
      return;
    }
    if (this.chunkId !== id || this.chunks.length !== total) {
      this.chunkId = id;
      this.chunks = new Array<string>(total).fill("");
    }
    this.chunks[index] = typeof record.data === "string" ? record.data : "";
    // 尺寸 / ocr 标记每片都带，取任意一片即可（到达顺序不保证）。
    this.chunkWidth = Number(record.width ?? this.chunkWidth ?? 0);
    this.chunkHeight = Number(record.height ?? this.chunkHeight ?? 0);
    this.chunkOcr = record.ocr === true;
    if (typeof record.action === "string" && record.action) {
      this.chunkAction = record.action;
    }
    if (this.chunks.some((part) => part.length === 0)) {
      return;
    }
    const dataUrl = this.chunks.join("");
    const width = this.chunkWidth;
    const height = this.chunkHeight;
    const ocr = this.chunkOcr;
    const action = this.chunkAction;
    this.chunkId = "";
    this.chunks = [];
    this.chunkAction = "";
    void this.commitOverlay({ dataUrl, width, height, ocr, action: action || undefined });
  }
}

/**
 * 覆层页面：暗色遮罩 + 应用窗口边界自动吸附 + 拖动框选 + 独立 60fps 绘图 Canvas
 * + 紧凑矩形矩阵工具栏（工具矩阵 / 调色板 + 自定义取色器 / 线宽 / 撤销清空完成）。
 *
 * 两种加载方式共用同一份页面：
 *   · `overlayHtml({ png })` —— 一次性回退路径，画面帧直接嵌进 HTML；
 *   · `overlayHtml({ png: "" })` —— warmup 预热的常驻隐藏壳页面，不含任何大图，
 *     画面帧由主进程经 `lunac:shot-frame` 瞬时推过来（preload 的 `onScreenshotFrame`）。
 */
export function overlayHtml(input: {
  mode: ScreenshotMode;
  png: string;
  mime?: string;
  windowRects?: WindowSnapRect[];
}): string {
  const mime = input.mime || "image/png";
  // 「活动窗口」已并入「区域框选」：覆层页只认 region。
  const mode: ScreenshotMode = input.mode === "window" ? "region" : input.mode;
  // 窗口标题来自任意第三方应用：转义 `</` 防止标题里的 `</script>` 提前掐断本页脚本
  // （JS 里 `<\/` 等价于 `</`，解析出的数据不变）。
  const rectsJson = JSON.stringify(input.windowRects ?? []).replace(/<\//g, "<\\/");
  const frameSrc = input.png ? `data:${mime};base64,${input.png}` : "";
  return `<!doctype html><html><head><meta charset="utf-8"><title>Lunac Screenshot</title>
<style>
/* 覆层是独立的文档，读不到宿主 tokens.css，这里只镜像主题变量与标注调色板，
   后续规则一律引用变量（不写散落的色值）。 */
:root{--lunac-background:#16181b;--lunac-surface:#1b1e22;--lunac-surface-raised:#222429;--lunac-text:#f2f1ee;
--lunac-border:rgba(255,255,255,.12);--lunac-shade:rgba(0,0,0,.47);--lunac-accent:#cfc8bb;--lunac-accent-line:#cfc8bb;
--lunac-selection:#4fc1ff;--lunac-warn:#e06c6c;--lunac-white:#ffffff;--lunac-shadow:rgba(0,0,0,.47);
--lunac-c-red:#ff4d4f;--lunac-c-orange:#ff9f43;--lunac-c-yellow:#f7d154;--lunac-c-green:#3ddc84;
--lunac-c-cyan:#22d3ee;--lunac-c-blue:#4c9aff;--lunac-c-purple:#b37feb;--lunac-c-white:#ffffff}
html,body{margin:0;height:100%;overflow:hidden;background:var(--lunac-background);color:var(--lunac-text);
font-family:"Microsoft YaHei UI","Segoe UI",sans-serif;user-select:none}
#stage{position:fixed;inset:0;cursor:crosshair}
#frame{position:absolute;inset:0;width:100%;height:100%;object-fit:fill;pointer-events:none}
/* 标注层：独立全屏 Canvas，每帧只重绘矢量并集，不再 toDataURL 回写背景图。 */
#drawCanvas{position:fixed;inset:0;width:100%;height:100%;pointer-events:none;z-index:4}
#winSnap{position:absolute;border:2px solid var(--lunac-selection);box-shadow:0 0 0 9999px var(--lunac-shade);
display:none;pointer-events:none;box-sizing:border-box;z-index:2}
#sel{position:absolute;border:1px solid var(--lunac-selection);box-shadow:0 0 0 9999px var(--lunac-shade);display:none;
background:transparent;box-sizing:border-box;z-index:3}
#badge{position:absolute;padding:2px 6px;border-radius:4px;background:var(--lunac-surface);font-size:12px;
border:1px solid var(--lunac-border);display:none;pointer-events:none;white-space:nowrap;z-index:6}
/* 紧凑矩形矩阵工具栏：工具 3 列矩阵 + 调色板 / 取色器行 + 线宽行 + 极简操作行。 */
#bar{position:absolute;display:none;flex-direction:column;width:224px;gap:8px;padding:8px;border-radius:10px;
box-sizing:border-box;background:var(--lunac-surface);border:1px solid var(--lunac-border);
box-shadow:0 6px 20px var(--lunac-shadow);z-index:7}
#bar .tools{display:grid;grid-template-columns:repeat(3,1fr);gap:4px}
#bar .row{display:flex;align-items:center;gap:4px}
#bar .row.tight{gap:6px;flex-wrap:wrap}
#bar button{font:inherit;font-size:12px;line-height:16px;padding:4px 6px;border-radius:6px;
border:1px solid var(--lunac-border);background:var(--lunac-surface-raised);color:var(--lunac-text);
cursor:pointer;white-space:nowrap}
#bar button.wide{flex:1}
/* 选中态用高对比度亮底深字（白字配浅底根本看不清）。 */
#bar button[data-active="true"]{background:var(--lunac-accent);color:var(--lunac-background);
border-color:var(--lunac-accent);font-weight:600}
#bar .swatch{width:18px;height:18px;flex:none;padding:0;border-radius:999px;border:1px solid var(--lunac-border)}
#bar .swatch[data-active="true"]{box-shadow:0 0 0 2px var(--lunac-accent);border-color:var(--lunac-text)}
#bar .picker{position:relative;overflow:hidden;cursor:pointer;display:inline-block;box-sizing:border-box}
#bar .picker input{position:absolute;inset:0;width:100%;height:100%;padding:0;border:0;opacity:0;cursor:pointer}
#tip{position:absolute;left:50%;top:16px;transform:translateX(-50%);padding:4px 12px;border-radius:999px;
background:var(--lunac-surface);border:1px solid var(--lunac-border);box-shadow:0 2px 10px var(--lunac-shadow);
font-size:12px;line-height:16px;color:var(--lunac-text);display:none;pointer-events:none;z-index:6;white-space:nowrap}
/* 鼠标跟随胶囊（指针右下角 +28px）与框选起点胶囊：都不吃鼠标事件，不遮挡指针。 */
#cursorPill,#rectPill{position:absolute;left:0;top:0;display:none;padding:2px 8px;border-radius:999px;
background:var(--lunac-surface);border:1px solid var(--lunac-border);box-shadow:0 2px 10px var(--lunac-shadow);
font-size:12px;line-height:16px;white-space:nowrap;color:var(--lunac-text);pointer-events:none;z-index:6}
#toast{position:absolute;left:50%;bottom:24px;transform:translateX(-50%);font-size:12px;
  background:var(--lunac-surface);padding:4px 10px;border-radius:6px;display:none;z-index:6}
</style></head><body>
<div id="stage">
  <img id="frame" alt="" src="${frameSrc}">
  <div id="winSnap"></div>
  <div id="sel"></div>
  <canvas id="drawCanvas"></canvas>
  <div id="badge"></div>
  <div id="tip"></div>
  <div id="cursorPill"></div>
  <div id="rectPill"></div>
  <div id="bar"></div>
  <div id="toast"></div>
</div>
<script>
(function(){
  var BOOT_MODE = ${JSON.stringify(mode)};
  var BOOT_RECTS = ${rectsJson};
  var stage = document.getElementById("stage");
  var winSnap = document.getElementById("winSnap");
  var sel = document.getElementById("sel");
  var badge = document.getElementById("badge");
  var bar = document.getElementById("bar");
  var toastEl = document.getElementById("toast");
  var tipEl = document.getElementById("tip");
  var frameImg = document.getElementById("frame");
  var drawCanvas = document.getElementById("drawCanvas");
  var cursorPill = document.getElementById("cursorPill");
  var rectPill = document.getElementById("rectPill");
  var TIP_TEXT = "自动吸附应用窗口边界，或拖动自由框选";
  var TOOL_LIST = [["rect","矩形"],["ellipse","圆形"],["arrow","箭头"],["pen","画笔"],["text","文字"],["mosaic","马赛克"]];
  var TOOL_LABELS = { rect:"矩形", ellipse:"圆形", arrow:"箭头", pen:"画笔", text:"文字", mosaic:"马赛克" };
  var PALETTE = [["c-red","红"],["c-orange","橙"],["c-yellow","黄"],["c-green","绿"],
    ["c-cyan","青"],["c-blue","蓝"],["c-purple","紫"],["c-white","白"]];
  var WIDTHS = [[2,"细"],[4,"中"],[7,"粗"]];

  var WINDOW_RECTS = [];
  var rect = null, dragging = false, movingRect = false, start = null, moveOffset = null;
  var hoveredWin = null;
  // 默认不激活标注工具：未激活时左键 = 框选 / 点选吸附窗口，激活后左键 = 绘制。
  var tool = null;
  var color = "c-red";
  var lineWidth = 4;
  var shapes = [];
  var drawing = null;
  // 右键唤出的固定工具浮窗位置（null = 未唤出 / 已收起），存的是右键点击处的屏幕坐标。
  var barPos = null;
  // 跟随鼠标胶囊的最后坐标与是否已收到过鼠标事件（没动过鼠标前不显示）。
  var cursorX = 0, cursorY = 0, cursorSeen = false;
  // Slice A2：光标处命中的窗口列表（按 Z-order 从最前景到最后景）与滚轮切层深度。
  var hoverHits = [];
  var lastHitsKey = "";
  var snapDepth = 0;
  // 返回截屏态后的一次性胶囊提示（开始新框选 / 选工具后清掉）。
  var snapHint = "";
  // 当前活跃的内联文字输入框（Esc 阶梯第 1 级用）。
  var activeTextInput = null;

  // 颜色一律从 CSS 变量读，不在脚本里写死色值。
  var rootStyle = getComputedStyle(document.documentElement);

  // 未框选时的暗色遮罩：一有选区就隐藏，改由 #sel 的巨型 box-shadow
  // 把选区外的部分压暗（选区内部自然就是亮的）。
  var mask = document.createElement("div");
  mask.style.cssText =
    "position:absolute;inset:0;background:" + rootStyle.getPropertyValue("--lunac-shade") + ";";
  stage.insertBefore(mask, sel);

  function toast(text) {
    toastEl.textContent = text;
    toastEl.style.display = "block";
    setTimeout(function(){ toastEl.style.display = "none"; }, 2200);
  }

  // 胶囊摆在指针右下角 +28px（兼容大号自定义指针不遮挡）；贴近屏幕右边 / 底边时
  // 自动向左上翻转，保证永远完整可见。
  function placePill(el, x, y) {
    el.style.display = "block";
    var w = el.offsetWidth, h = el.offsetHeight;
    var left = x + 28, top = y + 28;
    if (left + w + 6 > window.innerWidth) left = Math.max(4, x - w - 28);
    if (top + h + 6 > window.innerHeight) top = Math.max(4, y - h - 28);
    el.style.left = left + "px";
    el.style.top = top + "px";
  }

  // 常驻跟随鼠标的坐标胶囊：未选工具时提示可单击吸附窗口；选了工具后显示工具名。
  // 固定工具浮窗开着的时候让位隐藏。
  function paintCursorPill() {
    if (barPos || !cursorSeen) { cursorPill.style.display = "none"; return; }
    var hint = tool
      ? "当前工具：" + (TOOL_LABELS[tool] || tool) + "（右键切换）"
      : (snapHint || "右键打开工具栏 · 移到窗口单击直接截取");
    cursorPill.textContent =
      "X: " + Math.round(cursorX) + "  Y: " + Math.round(cursorY) + " · " + hint;
    placePill(cursorPill, cursorX, cursorY);
  }

  // 拖动框选途中的左上角几何胶囊：起点坐标 + 选区尺寸。
  function paintRectPill() {
    if (!dragging || !rect) { rectPill.style.display = "none"; return; }
    rectPill.textContent =
      "起点 " + Math.round(rect.x) + ", " + Math.round(rect.y) + " · " +
      Math.round(rect.w) + " × " + Math.round(rect.h);
    rectPill.style.display = "block";
    rectPill.style.left = rect.x + "px";
    rectPill.style.top = Math.max(4, rect.y - 28) + "px";
  }

  // 右键唤出固定工具浮窗：钉在右键点击的位置（边缘自动夹紧），跟随胶囊隐藏。
  function openBar(x, y) {
    barPos = { x: x, y: y };
    cursorPill.style.display = "none";
    renderBar();
  }

  // 收起工具浮窗并把跟随胶囊放回来（Esc 阶梯第 2 级 / 「返回截屏」按钮都走它）。
  function closeBar() {
    barPos = null;
    bar.style.display = "none";
    paintCursorPill();
  }

  // 紧凑矩形矩阵工具栏：工具 3 列矩阵 / 调色板 + 取色器 / 线宽 / 撤销清空（+ 完成）。
  function renderBar() {
    if (!barPos) { bar.style.display = "none"; return; }
    bar.innerHTML = "";
    function addButton(label, opts) {
      var b = document.createElement("button");
      b.type = "button";
      b.textContent = label || "";
      if (opts.title) b.title = opts.title;
      if (opts.className) b.className = opts.className;
      if (opts.active !== undefined && opts.active !== null) {
        b.dataset.active = opts.active ? "true" : "false";
      }
      if (opts.onClick) b.onclick = opts.onClick;
      return b;
    }

    var grid = document.createElement("div");
    grid.className = "tools";
    TOOL_LIST.forEach(function(item){
      grid.appendChild(addButton(item[1], {
        title: "标注工具：" + item[1],
        active: tool === item[0],
        onClick: function(){ tool = (tool === item[0]) ? null : item[0]; renderBar(); }
      }));
    });
    bar.appendChild(grid);

    // 颜色与选色器行：8 个常用高对比色块 + 1 个可任选任意颜色的自定义取色器。
    var colorRow = document.createElement("div");
    colorRow.className = "row tight";
    PALETTE.forEach(function(item){
      var b = addButton("", {
        title: "颜色：" + item[1],
        className: "swatch",
        active: color === item[0],
        onClick: function(){ color = item[0]; renderBar(); }
      });
      b.dataset.color = item[0];
      b.style.background = "var(--lunac-" + item[0] + ")";
      colorRow.appendChild(b);
    });
    var picker = document.createElement("label");
    picker.className = "swatch picker";
    picker.title = "自定义颜色";
    var isCustom = String(color).charAt(0) === "#";
    picker.dataset.active = isCustom ? "true" : "false";
    picker.style.background = isCustom
      ? color
      : "conic-gradient(var(--lunac-c-red), var(--lunac-c-orange), var(--lunac-c-yellow), " +
        "var(--lunac-c-green), var(--lunac-c-cyan), var(--lunac-c-blue), var(--lunac-c-purple), var(--lunac-c-red))";
    var pick = document.createElement("input");
    pick.type = "color";
    pick.value = isCustom ? color : "#ff4d4f";
    pick.addEventListener("input", function(){
      color = pick.value;
      // 只刷新高亮状态，不重建工具栏：原生取色器还开着，重建会把输入框删掉。
      var nodes = bar.querySelectorAll(".swatch[data-color]");
      for (var i = 0; i < nodes.length; i++) {
        nodes[i].dataset.active = (color === nodes[i].dataset.color) ? "true" : "false";
      }
      picker.dataset.active = "true";
      picker.style.background = color;
    });
    picker.appendChild(pick);
    colorRow.appendChild(picker);
    bar.appendChild(colorRow);

    // 线宽行：细 2px / 中 4px / 粗 7px。
    var widthRow = document.createElement("div");
    widthRow.className = "row";
    WIDTHS.forEach(function(item){
      widthRow.appendChild(addButton(item[1], {
        title: "线宽 " + item[0] + "px",
        className: "wide",
        active: lineWidth === item[0],
        onClick: function(){ lineWidth = item[0]; renderBar(); }
      }));
    });
    bar.appendChild(widthRow);

    // 底部极简操作行：撤销 / 清空（+ 有选区或标注时才出现的完成）；落盘与剪贴板
    // 由「完成」一步做完，Esc 取消。
    var actionRow = document.createElement("div");
    actionRow.className = "row";
    actionRow.appendChild(addButton("撤销", {
      className: "wide", title: "撤销上一笔（Ctrl+Z）", onClick: undo
    }));
    actionRow.appendChild(addButton("清空", {
      className: "wide", title: "清空全部标注", onClick: clearShapes
    }));
    if (rect || shapes.length) {
      actionRow.appendChild(addButton("完成", {
        className: "wide", title: "完成并复制到剪贴板（Enter）", onClick: finish
      }));
      // Wave 4A：贴图——把选区（含已绘制标注）钉成桌面置顶浮窗，不落盘。
      actionRow.appendChild(addButton("贴图", {
        className: "wide", title: "贴到桌面（置顶浮窗，可拖动 / 缩放）", onClick: pinSelection
      }));
    }
    // Slice A2：极简切换按钮——一键退出绘图模式回到「框选截屏」态（鼠标党不用记 Esc）。
    if (tool !== null) {
      actionRow.appendChild(addButton("返回截屏", {
        className: "wide", title: "退出绘图模式，回到框选截屏（Esc）",
        onClick: function(){ closeBar(); exitToolToSnap(""); }
      }));
    }
    bar.appendChild(actionRow);

    bar.style.display = "flex";
    var top = Math.max(4, Math.min(barPos.y, window.innerHeight - bar.offsetHeight - 8));
    bar.style.top = top + "px";
    bar.style.left = Math.max(4, Math.min(barPos.x, window.innerWidth - bar.offsetWidth - 8)) + "px";
  }

  function undo(){ shapes.pop(); paintNow(); if (barPos) renderBar(); }
  function clearShapes(){ shapes.length = 0; paintNow(); if (barPos) renderBar(); }

  // 应用窗口边界自动吸附：WINDOW_RECTS 已按 Z-order 排好。Slice A2 起返回光标处
  // 命中的**所有**窗口（从最前景到最后景），比它靠后的那层由滚轮切层选中。
  function coversScreen(r) {
    var W = window.innerWidth || 1, H = window.innerHeight || 1;
    return r.x <= 1 && r.y <= 1 && r.w >= W - 2 && r.h >= H - 2;
  }

  function findSnapWindows(x, y) {
    var hits = [];
    for (var i = 0; i < WINDOW_RECTS.length; i++) {
      var r = WINDOW_RECTS[i];
      if (x < r.x || x > r.x + r.w || y < r.y || y > r.y + r.h) continue;
      // 完全覆盖整屏的桌面壳（Progman / WorkerW 之类）不参与命中。
      if (coversScreen(r)) continue;
      hits.push(r);
    }
    return hits;
  }

  // 光标换到另一叠窗口（命中集合变化）时，把滚轮层级重置回最前景。
  function hitSnapWindows(x, y) {
    var hits = findSnapWindows(x, y);
    var key = "";
    for (var i = 0; i < hits.length; i++) {
      key += hits[i].x + "," + hits[i].y + "," + hits[i].w + "," + hits[i].h + ";";
    }
    if (key !== lastHitsKey) { lastHitsKey = key; snapDepth = 0; }
    hoverHits = hits;
    return hits;
  }

  function pickSnapHit(hits) {
    if (!hits || !hits.length) return null;
    return hits[snapDepth % hits.length];
  }

  function renderWinSnap(r) {
    hoveredWin = r;
    if (!r || rect || dragging) {
      winSnap.style.display = "none";
      if (!rect) { mask.style.display = "block"; badge.style.display = "none"; }
      return;
    }
    mask.style.display = "none";
    winSnap.style.display = "block";
    winSnap.style.left = r.x + "px";
    winSnap.style.top = r.y + "px";
    winSnap.style.width = r.w + "px";
    winSnap.style.height = r.h + "px";
    badge.style.display = "block";
    // 重叠 / 内嵌窗口时提示可滚轮切层（当前层号 / 总层数）。
    var depth = hoverHits.length > 1
      ? "（滚轮切层 " + ((snapDepth % hoverHits.length) + 1) + "/" + hoverHits.length + "）"
      : "";
    badge.textContent = (r.title ? r.title + " · " : "") + Math.round(r.w) + " × " + Math.round(r.h) +
      depth + "（单击截取此窗口 / 按住拖动自由框选）";
    badge.style.left = r.x + "px";
    badge.style.top = Math.max(4, r.y - 24) + "px";
  }

  function begin(event){
    if (bar.contains(event.target)) return;
    dragging = true;
    start = { x: event.clientX, y: event.clientY };
    rect = { x: start.x, y: start.y, w: 0, h: 0 };
    // 单击（几乎没拖动）时按点击当下的 Z-order 命中窗口，不用旧的悬停缓存。
    // Slice A2：命中列表 + 滚轮切层深度共同决定「单击到底截哪一个窗口」。
    snapHint = "";
    hoveredWin = pickSnapHit(hitSnapWindows(event.clientX, event.clientY));
    winSnap.style.display = "none";
    sel.style.display = "none"; badge.style.display = "none";
    mask.style.display = "block";
  }

  function move(event){
    if (movingRect && rect && moveOffset) {
      rect.x = Math.max(0, Math.min(window.innerWidth - rect.w, event.clientX - moveOffset.x));
      rect.y = Math.max(0, Math.min(window.innerHeight - rect.h, event.clientY - moveOffset.y));
      drawSelection();
      if (barPos) renderBar();
      return;
    }
    if (!dragging || !start) {
      if (!rect && !tool) renderWinSnap(pickSnapHit(hitSnapWindows(event.clientX, event.clientY)));
      return;
    }
    var x = Math.min(start.x, event.clientX);
    var y = Math.min(start.y, event.clientY);
    rect = { x: x, y: y, w: Math.abs(event.clientX - start.x), h: Math.abs(event.clientY - start.y) };
    drawSelection();
    paintRectPill();
  }

  function end(){
    if (movingRect) { movingRect = false; moveOffset = null; return; }
    if (!dragging) return;
    dragging = false;
    rectPill.style.display = "none";
    if (!rect || rect.w < 6 || rect.h < 6) {
      if (hoveredWin) {
        // 单击：直接截取吸附到的整个应用窗口（含它的完整渲染边界）。
        rect = { x: hoveredWin.x, y: hoveredWin.y, w: hoveredWin.w, h: hoveredWin.h };
        winSnap.style.display = "none";
        drawSelection();
        finish();
        return;
      }
      rect = null;
      mask.style.display = "block";
      sel.style.display = "none"; badge.style.display = "none";
      return;
    }
    drawSelection();
    // 未激活标注工具时：拖动框选松手即直接截取落盘（极速路径）。
    finish();
  }

  function drawSelection(){
    if (!rect) return;
    mask.style.display = "none";
    sel.style.display = "block";
    sel.style.left = rect.x + "px";
    sel.style.top = rect.y + "px";
    sel.style.width = rect.w + "px";
    sel.style.height = rect.h + "px";
    // 拖动途中由 #rectPill 接管几何信息（起点 + 尺寸），避免两枚胶囊叠在一起。
    badge.style.display = dragging ? "none" : "block";
    badge.textContent = Math.round(rect.w) + " × " + Math.round(rect.h);
    badge.style.left = rect.x + "px";
    badge.style.top = Math.max(2, rect.y - 20) + "px";
  }

  // --- 独立绘图 Canvas（60fps 实时重绘，支持 devicePixelRatio 高清） -------------

  var measureCanvas = document.createElement("canvas");

  function canvasDpr(){ return Math.max(1, window.devicePixelRatio || 1); }

  function colorValue(id) {
    var key = String(id || "");
    if (key.charAt(0) === "#") return key;
    var value = rootStyle.getPropertyValue("--lunac-" + key).trim();
    return value || rootStyle.getPropertyValue("--lunac-c-red").trim();
  }

  function textFont(shape) {
    return textSize(shape) + "px \\"Microsoft YaHei UI\\", sans-serif";
  }

  // Slice A2：文字字号随线宽联动（细 14px / 中 20px / 粗 28px），输入框与绘制共用。
  function textSize(shape) {
    var lw = (shape && shape.width) || 4;
    if (lw >= 7) return 28;
    if (lw >= 4) return 20;
    return 14;
  }

  function textLineHeight(shape) {
    return Math.round(textSize(shape) * 1.3);
  }

  // 马赛克：把底图对应区域先缩到小块再原样放大（盖在标注层上即可）。
  function drawMosaic(ctx, a, b) {
    var x0 = Math.min(a[0], b[0]), y0 = Math.min(a[1], b[1]);
    var w = Math.abs(b[0] - a[0]), h = Math.abs(b[1] - a[1]);
    if (!(w > 1) || !(h > 1)) return;
    var iw = frameImg.naturalWidth || window.innerWidth || 1;
    var ih = frameImg.naturalHeight || window.innerHeight || 1;
    var kx = iw / (window.innerWidth || 1), ky = ih / (window.innerHeight || 1);
    var block = 10;
    var bx = Math.max(1, Math.round(w / block)), by = Math.max(1, Math.round(h / block));
    var snap = document.createElement("canvas");
    snap.width = bx; snap.height = by;
    snap.getContext("2d").drawImage(frameImg, x0 * kx, y0 * ky, w * kx, h * ky, 0, 0, bx, by);
    var prev = ctx.imageSmoothingEnabled;
    ctx.imageSmoothingEnabled = false;
    ctx.drawImage(snap, 0, 0, bx, by, x0, y0, bx * block, by * block);
    ctx.imageSmoothingEnabled = prev;
  }

  // 所有工具共用一份绘制代码：坐标一律用 CSS 像素，调用方负责把变换设好
  // （实时预览 = devicePixelRatio；导出 = 图内像素并平移到选区原点）。
  function paintShape(ctx, shape) {
    var stroke = colorValue(shape.color);
    var lw = Math.max(1, shape.width || 4);
    var pts = shape.points || [];
    var a, b;
    if (shape.kind === "rect" && pts.length > 1) {
      a = pts[0]; b = pts[pts.length - 1];
      ctx.strokeStyle = stroke; ctx.lineWidth = lw;
      ctx.strokeRect(Math.min(a[0], b[0]), Math.min(a[1], b[1]),
        Math.abs(b[0] - a[0]), Math.abs(b[1] - a[1]));
    } else if (shape.kind === "ellipse" && pts.length > 1) {
      a = pts[0]; b = pts[pts.length - 1];
      ctx.strokeStyle = stroke; ctx.lineWidth = lw;
      ctx.beginPath();
      if (typeof ctx.ellipse === "function") {
        ctx.ellipse((a[0] + b[0]) / 2, (a[1] + b[1]) / 2,
          Math.abs(b[0] - a[0]) / 2, Math.abs(b[1] - a[1]) / 2, 0, 0, Math.PI * 2);
      }
      ctx.stroke();
    } else if (shape.kind === "arrow" && pts.length > 1) {
      a = pts[0]; b = pts[pts.length - 1];
      ctx.strokeStyle = stroke; ctx.fillStyle = stroke; ctx.lineWidth = lw;
      ctx.beginPath(); ctx.moveTo(a[0], a[1]); ctx.lineTo(b[0], b[1]); ctx.stroke();
      var angle = Math.atan2(b[1] - a[1], b[0] - a[0]);
      var head = lw * 4;
      ctx.beginPath();
      ctx.moveTo(b[0], b[1]);
      ctx.lineTo(b[0] - head * Math.cos(angle - 0.4), b[1] - head * Math.sin(angle - 0.4));
      ctx.lineTo(b[0] - head * Math.cos(angle + 0.4), b[1] - head * Math.sin(angle + 0.4));
      ctx.closePath(); ctx.fill();
    } else if (shape.kind === "pen" && pts.length > 1) {
      ctx.strokeStyle = stroke; ctx.lineWidth = lw;
      ctx.lineJoin = "round"; ctx.lineCap = "round";
      ctx.beginPath();
      for (var i = 0; i < pts.length; i++) {
        if (i === 0) ctx.moveTo(pts[i][0], pts[i][1]); else ctx.lineTo(pts[i][0], pts[i][1]);
      }
      ctx.stroke();
    } else if (shape.kind === "mosaic" && pts.length > 1) {
      drawMosaic(ctx, pts[0], pts[pts.length - 1]);
    } else if (shape.kind === "text") {
      ctx.fillStyle = stroke;
      ctx.font = textFont(shape);
      // Slice A2：多行文本按换行符逐行渲染（实时预览与最终导出共用这段代码）。
      var tlines = String(shape.text == null ? "" : shape.text).split("\\n");
      var tstep = textLineHeight(shape);
      for (var ti = 0; ti < tlines.length; ti++) {
        ctx.fillText(tlines[ti], shape.x, shape.y + ti * tstep);
      }
    }
  }

  function paintNow() {
    var dpr = canvasDpr();
    var w = Math.max(1, Math.round(window.innerWidth * dpr));
    var h = Math.max(1, Math.round(window.innerHeight * dpr));
    if (drawCanvas.width !== w || drawCanvas.height !== h) {
      drawCanvas.width = w; drawCanvas.height = h;
    }
    var ctx = drawCanvas.getContext("2d");
    if (!ctx) return;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, drawCanvas.width, drawCanvas.height);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    var list = drawing ? shapes.concat([drawing]) : shapes;
    for (var i = 0; i < list.length; i++) paintShape(ctx, list[i]);
    ctx.setTransform(1, 0, 0, 1, 0, 0);
  }

  // mousemove 里只排队，下一帧统一重绘一次 → 拖动绘制稳定 60fps。
  var rafId = 0;
  function scheduleRedraw() {
    if (rafId) return;
    var raf = window.requestAnimationFrame || function(cb){ return setTimeout(cb, 16); };
    rafId = raf(function(){ rafId = 0; paintNow(); });
  }

  /** 拆掉正在编辑的文字输入框（不落笔）。 */
  function cancelTextInput() {
    var box = activeTextInput;
    activeTextInput = null;
    if (box && box.parentNode) box.parentNode.removeChild(box);
  }

  /** 内联文本输入：window.prompt 在 Electron 里不可用。 */
  function typeText(x, y) {
    cancelTextInput();
    var size = textSize({ width: lineWidth });
    // Slice A2：自适应多行 textarea（rows=1，随内容增高）；字号随线宽联动，
    // 文字颜色实时取当前选色器的颜色。
    var input = document.createElement("textarea");
    input.rows = 1;
    input.placeholder = "输入标注文字（回车确认 · Shift+Enter 换行 · Esc 取消）";
    input.style.cssText =
      "position:absolute;left:" + x + "px;top:" + y + "px;z-index:9;min-width:140px;" +
      "font:" + size + "px 'Microsoft YaHei UI',sans-serif;line-height:1.3;" +
      "padding:2px 4px;border-radius:4px;resize:none;overflow:hidden;" +
      "border:1px solid " + rootStyle.getPropertyValue("--lunac-selection") + ";" +
      "background:" + rootStyle.getPropertyValue("--lunac-surface") + ";" +
      "color:" + colorValue(color) + ";";
    var openedAt = Date.now();
    activeTextInput = input;
    stage.appendChild(input);
    function autoGrow() {
      input.style.height = "auto";
      input.style.height = Math.max(size + 10, input.scrollHeight || 0) + "px";
    }
    autoGrow();
    // 点击瞬间会有一次落焦前的误触发 blur：用 rAF 聚焦，并在创建后 150ms 内
    // 忽略 blur，避免刚点下去输入框就被自己关掉。
    var raf = window.requestAnimationFrame || function(cb){ return setTimeout(cb, 16); };
    raf(function(){ if (activeTextInput === input) { try { input.focus(); } catch (e) {} } });
    function done(accept) {
      if (activeTextInput === input) activeTextInput = null;
      var text = accept ? String(input.value == null ? "" : input.value).replace(/\\s+$/, "") : "";
      if (input.parentNode) input.parentNode.removeChild(input);
      if (text) {
        shapes.push({ kind: "text", x: x, y: y + size, text: text, color: color, width: lineWidth });
        paintNow();
        if (barPos !== null) renderBar();
      }
      paintCursorPill();
    }
    input.addEventListener("input", autoGrow);
    input.addEventListener("keydown", function(ev){
      ev.stopPropagation();
      if (ev.key === "Escape") { ev.preventDefault(); done(false); return; }
      // Enter 确认，Shift+Enter 换行。
      if (ev.key === "Enter" && !ev.shiftKey) { ev.preventDefault(); done(true); return; }
    });
    input.addEventListener("blur", function(){
      // 创建后 150ms 内的 blur 是误触发，直接忽略。
      if (Date.now() - openedAt < 150) return;
      if (activeTextInput === input) done(true);
    });
  }

  function inside(event){
    return !!rect && event.clientX >= rect.x && event.clientX <= rect.x + rect.w
      && event.clientY >= rect.y && event.clientY <= rect.y + rect.h;
  }

  function cancel(){
    // Batch 15：preload 桥优先；桥不在才走 console 哨兵（双发会触发两次取消）。
    // 不再自己 window.close()：预热覆层窗由主进程隐藏 / 销毁后复用。
    if (window.__lunacShotCancel) {
      window.__lunacShotCancel();
    } else {
      try { console.log("${OVERLAY_BRIDGE_SENTINEL}" + JSON.stringify({ type: "cancel" })); } catch (e) {}
    }
  }

  function clamp(v, lo, hi) { return Math.max(lo, Math.min(hi, v)); }

  /** 所有标注的外接矩形（CSS 像素），未框选时按 Enter 就截这块。 */
  function shapeBounds() {
    var minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
    for (var i = 0; i < shapes.length; i++) {
      var shape = shapes[i];
      if (shape.kind === "text") {
        var mctx = measureCanvas.getContext("2d");
        if (mctx) {
          mctx.font = textFont(shape);
          // Slice A2：多行文字逐行量宽度（外接框要能包住全部行）。
          var tsize = textSize(shape);
          var tstep = textLineHeight(shape);
          var tlines = String(shape.text == null ? "" : shape.text).split("\\n");
          for (var ti = 0; ti < tlines.length; ti++) {
            var tw = mctx.measureText(tlines[ti]).width;
            minX = Math.min(minX, shape.x);
            minY = Math.min(minY, shape.y - tsize + ti * tstep);
            maxX = Math.max(maxX, shape.x + tw);
            maxY = Math.max(maxY, shape.y + 6 + ti * tstep);
          }
        }
        continue;
      }
      var pts = shape.points || [];
      for (var j = 0; j < pts.length; j++) {
        minX = Math.min(minX, pts[j][0]); minY = Math.min(minY, pts[j][1]);
        maxX = Math.max(maxX, pts[j][0]); maxY = Math.max(maxY, pts[j][1]);
      }
    }
    if (minX === Infinity) return null;
    return { x: minX, y: minY, w: Math.max(1, maxX - minX), h: Math.max(1, maxY - minY) };
  }

  // 导出区域：有选区用选区；没选区但有标注就取标注的外接区域（加一点余量）。
  function exportRect() {
    if (rect && rect.w >= 2 && rect.h >= 2) return rect;
    var box = shapeBounds();
    if (!box) return null;
    var pad = 16;
    var x = clamp(Math.floor(box.x - pad), 0, Math.max(0, window.innerWidth - 1));
    var y = clamp(Math.floor(box.y - pad), 0, Math.max(0, window.innerHeight - 1));
    var right = clamp(Math.ceil(box.x + box.w + pad), x + 1, window.innerWidth);
    var bottom = clamp(Math.ceil(box.y + box.h + pad), y + 1, window.innerHeight);
    return { x: x, y: y, w: right - x, h: bottom - y };
  }

  // 把选区（含已绘制标注）连同画面帧导出成 PNG；没有可导出区域时返回 null。
  function renderSelectionPng(){
    var target = exportRect();
    if (!target) return null;
    // 帧图还没解码完时 naturalWidth 是 0，缩放比会变成 0 把结果裁成 1×1；
    // 这里退回 1:1（图与窗口同为该显示器尺寸）。
    var scaleX = (frameImg.naturalWidth || window.innerWidth) / (window.innerWidth || 1);
    var scaleY = (frameImg.naturalHeight || window.innerHeight) / (window.innerHeight || 1);
    var canvas = document.createElement("canvas");
    canvas.width = Math.max(1, Math.round(target.w * scaleX));
    canvas.height = Math.max(1, Math.round(target.h * scaleY));
    var ctx = canvas.getContext("2d");
    // 底图：按选区裁下来。
    ctx.drawImage(frameImg, target.x * scaleX, target.y * scaleY, canvas.width, canvas.height,
      0, 0, canvas.width, canvas.height);
    // 标注层：坐标系变换成「选区原点为 0、CSS 像素 → 图内像素」，与实时预览复用
    // 同一份 paintShape，导出结果和屏幕上画的一定一致。
    ctx.save();
    ctx.setTransform(scaleX, 0, 0, scaleY, -target.x * scaleX, -target.y * scaleY);
    for (var i = 0; i < shapes.length; i++) paintShape(ctx, shapes[i]);
    ctx.restore();
    return {
      dataUrl: canvas.toDataURL("image/png"),
      width: canvas.width,
      height: canvas.height
    };
  }

  // 回传导出结果：Batch 15 两条通道——preload 桥优先（在就用它，避免双份落盘）；
  // 桥不在（dist/preload/index.js 缺失等）时才走 console 哨兵。哨兵按片发
  // （每片 256KB），避免一条几 MB 的 console 消息被截断。
  function sendResult(payload){
    if (window.__lunacShotCommit) {
      window.__lunacShotCommit(payload);
      return;
    }
    try {
      var SENTINEL = "${OVERLAY_BRIDGE_SENTINEL}";
      var CHUNK = 262144;
      var data = payload.dataUrl;
      var id = String(Date.now()) + "-" + Math.floor(Math.random() * 1e6);
      var total = Math.max(1, Math.ceil(data.length / CHUNK));
      for (var n = 0; n < total; n++) {
        console.log(SENTINEL + JSON.stringify({
          type: "chunk", id: id, index: n, total: total,
          data: data.slice(n * CHUNK, (n + 1) * CHUNK),
          width: payload.width, height: payload.height, ocr: false,
          action: payload.action || ""
        }));
      }
    } catch (e) {}
  }

  function finish(){
    var png = renderSelectionPng();
    if (!png) { toast("请先框选一块区域，或直接绘制标注后按 Enter"); return; }
    sendResult({
      dataUrl: png.dataUrl,
      width: png.width,
      height: png.height,
      ocr: false
    });
  }

  // Wave 4A：贴图——把选区 PNG 交给主进程钉成桌面置顶浮窗，覆层随即关闭。
  function pinSelection(){
    var png = renderSelectionPng();
    if (!png) { toast("请先框选一块区域，再贴到桌面"); return; }
    sendResult({
      dataUrl: png.dataUrl,
      width: png.width,
      height: png.height,
      ocr: false,
      action: "pin"
    });
  }

  // Slice 3：把主进程推来的 BMP 字节（Uint8Array / Buffer）解成可显示的图。
  // 走 Blob + object URL：主进程侧不 base64、渲染侧不解 base64，图片加载完立刻回收。
  function applyBlobFrame(bytes, mime) {
    try {
      if (!bytes || !bytes.buffer) return;
      var view = new Uint8Array(bytes.buffer, bytes.byteOffset || 0, bytes.byteLength);
      var blob = new Blob([view], { type: mime || "image/bmp" });
      var url = URL.createObjectURL(blob);
      frameImg.onload = function(){
        frameImg.onload = null;
        try { URL.revokeObjectURL(url); } catch (e) {}
      };
      frameImg.onerror = function(){
        frameImg.onerror = null;
        try { URL.revokeObjectURL(url); } catch (e) {}
      };
      frameImg.src = url;
    } catch (e) {}
  }

  // 一轮新截屏：主进程把画面帧推过来（预热壳页面）或页面自带帧（一次性路径）时
  // 都走这里，清空上一轮的选区 / 标注 / 工具浮窗。
  function applyFrame(payload) {
    if (!payload || typeof payload !== "object") return;
    var incoming = payload.mode;
    WINDOW_RECTS = (payload.windowRects && payload.windowRects.length) ? payload.windowRects : [];
    rect = null; dragging = false; movingRect = false; start = null; moveOffset = null;
    drawing = null; shapes = []; hoveredWin = null; tool = null; barPos = null;
    bar.style.display = "none";
    hoverHits = []; lastHitsKey = ""; snapDepth = 0; snapHint = "";
    cancelTextInput();
    winSnap.style.display = "none";
    sel.style.display = "none"; badge.style.display = "none";
    rectPill.style.display = "none";
    mask.style.display = "block";
    toastEl.style.display = "none";
    if (payload.bmpBuffer) {
      // Slice 3：原生 BitBlt 的无压缩 BMP 字节（零 base64）直接解码。
      applyBlobFrame(payload.bmpBuffer, payload.mime);
    } else if (typeof payload.dataUrl === "string" && payload.dataUrl) {
      frameImg.src = payload.dataUrl;
    }
    tipEl.textContent = TIP_TEXT;
    tipEl.style.display = "block";
    paintNow();
    paintCursorPill();
    if (incoming === "fullscreen") { tipEl.style.display = "none"; }
    if (typeof window.focus === "function") window.focus();
  }

  // --- 交互 -------------------------------------------------------------------

  stage.addEventListener("mousedown", function(event){
    // 右键只负责唤出固定工具浮窗（见 contextmenu），不参与框选 / 标注。
    if (event.button !== 0) return;
    if (bar.contains(event.target)) return;
    // 1) 已激活标注工具：直接在屏幕上绘制（先框选再画 / 未框选直接画都可以）。
    if (tool) {
      if (tool === "text") { typeText(event.clientX, event.clientY); return; }
      drawing = { kind: tool, color: color, width: lineWidth, points: [[event.clientX, event.clientY]] };
      scheduleRedraw();
      return;
    }
    // 2) 未激活工具、指针落在已有选区里：拖动移动选区。
    if (rect && inside(event)) {
      movingRect = true;
      moveOffset = { x: event.clientX - rect.x, y: event.clientY - rect.y };
      return;
    }
    // 3) 其余：开始新框选（单击吸附窗口 / 按住拖动自由框选）。
    begin(event);
  });

  stage.addEventListener("mousemove", function(event){
    cursorX = event.clientX; cursorY = event.clientY; cursorSeen = true;
    paintCursorPill();
    if (drawing) { drawing.points.push([event.clientX, event.clientY]); scheduleRedraw(); return; }
    if (tool) { if (hoveredWin) renderWinSnap(null); return; }
    move(event);
  });

  // 右键：在点击处固定显示紧凑工具浮窗（#bar），跟随胶囊让位隐藏。
  stage.addEventListener("contextmenu", function(event){
    event.preventDefault();
    if (bar.contains(event.target)) return;
    cursorX = event.clientX; cursorY = event.clientY; cursorSeen = true;
    openBar(event.clientX, event.clientY);
  });

  document.addEventListener("mouseup", function(){
    if (drawing) {
      var shape = drawing;
      drawing = null;
      if (shape.points && shape.points.length > 1) shapes.push(shape);
      paintNow();
      if (barPos) renderBar();
      return;
    }
    if (dragging || movingRect) { end(); }
  });

  // 双击选区 = 完成（与 Enter 一致）。
  document.addEventListener("dblclick", function(event){
    if (tool) return;
    if (rect && inside(event)) finish();
  });

  // --- Slice A2：Esc 阶梯式回退 ---------------------------------------------------

  // 第 3 级：退出绘图模式并立刻回到「框选截屏」态，已画的标注全部保留。
  function exitToolToSnap(hint) {
    tool = null;
    hoverHits = [];
    lastHitsKey = "";
    snapDepth = 0;
    snapHint = hint || "";
    if (barPos !== null) renderBar();
    paintCursorPill();
  }

  // 第 4 级：清空选区并恢复全屏吸附态（已画的标注保留）。
  function clearSelection() {
    rect = null;
    dragging = false; movingRect = false; start = null; moveOffset = null;
    hoveredWin = null;
    sel.style.display = "none";
    winSnap.style.display = "none";
    badge.style.display = "none";
    rectPill.style.display = "none";
    mask.style.display = "block";
    if (barPos !== null) renderBar();
  }

  document.addEventListener("keydown", function(event){
    if (event.key === "Escape") {
      // 严格 5 级阶梯：文字输入 → 右键工具栏 → 绘图模式 → 选区 → 退出覆层。
      if (activeTextInput) { cancelTextInput(); return; }
      if (barPos !== null) { closeBar(); return; }
      if (tool !== null) {
        exitToolToSnap("已返回截屏 · 拖动框选或单击窗口");
        toast("已返回截屏 · 拖动框选或单击窗口");
        return;
      }
      if (rect !== null) { clearSelection(); return; }
      cancel();
      return;
    }
    if (event.key === "Enter") { finish(); return; }
    if (event.key === "z" && (event.ctrlKey || event.metaKey)) undo();
  });

  // 重叠 / 内嵌窗口滚轮切层：未框选且未激活绘图工具时，滚轮在光标处命中的多个窗口
  // 之间循环切换高亮（最前景 → 背景大窗 → 回到最前景）。
  window.addEventListener("wheel", function(event){
    if (dragging || movingRect || rect || tool) return;
    var hits = hoverHits.length ? hoverHits : findSnapWindows(cursorX, cursorY);
    if (hits.length < 2) return;
    if (event.preventDefault) event.preventDefault();
    hoverHits = hits;
    snapDepth = (snapDepth + (event.deltaY > 0 ? 1 : -1) + hits.length) % hits.length;
    renderWinSnap(hits[snapDepth]);
  }, { passive: false });

  window.addEventListener("resize", function(){ paintNow(); });

  // 页面自带画面帧（一次性回退路径）先铺上；预热壳页面等主进程推帧。
  applyFrame({ mode: BOOT_MODE, windowRects: BOOT_RECTS, dataUrl: "" });
  var onFrame = window.__lunacShotOnFrame || window.onScreenshotFrame;
  if (typeof onFrame === "function") {
    try {
      onFrame(function(payload){ applyFrame(payload); });
    } catch (e) {}
  }
})();
</script></body></html>`;
}
/** 预览浮窗页面（右下角 2 秒自动消失；悬停保活并显示路径，点击直达工具箱截屏历史）。 */
export function previewHtml(dataUrl: string, savedPath = ""): string {
  const safePath = savedPath
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
  return `<!doctype html><html><head><meta charset="utf-8"><title>Lunac Shot Preview</title>
<style>
:root{--lunac-surface:#1b1e22;--lunac-text:#f2f1ee;--lunac-muted:#a3a6ad;--lunac-accent:#7ea8ff;--lunac-border:rgba(255,255,255,.14);--lunac-shadow:rgba(0,0,0,.5)}
html,body{margin:0;height:100%;background:transparent;overflow:hidden;
font-family:"Microsoft YaHei UI","Segoe UI",sans-serif;user-select:none}
#card{position:absolute;inset:0;border-radius:10px;overflow:hidden;background:var(--lunac-surface);
border:1px solid var(--lunac-border);box-shadow:0 8px 28px var(--lunac-shadow);
display:flex;flex-direction:column;cursor:pointer;transition:border-color 140ms ease}
#card:hover{border-color:var(--lunac-accent)}
#shot{flex:1;min-height:0;width:100%;object-fit:cover}
#row{display:flex;flex-direction:column;gap:2px;padding:6px 8px}
#title{font-size:12px;color:var(--lunac-text);font-weight:500}
#path{font-size:10.5px;color:var(--lunac-muted);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;display:none}
#card:hover #path{display:block;color:var(--lunac-accent)}
</style></head><body>
<div id="card" title="${safePath || "点击在工具箱查看截屏历史"}">
  <img id="shot" alt="" src="${dataUrl}">
  <div id="row">
    <span id="title">已复制到剪贴板 · 点击查看历史</span>
    <span id="path">${safePath}</span>
  </div>
</div>
<script>
var card = document.getElementById("card");
card.onmouseenter = function(){ console.log("LUNAC_PREVIEW::pause"); };
card.onmouseleave = function(){ console.log("LUNAC_PREVIEW::resume"); };
card.onclick = function(){ console.log("LUNAC_PREVIEW::open-history"); };
</script></body></html>`;
}

/**
 * Wave 4A：桌面贴图（Pin）窗口页面。
 *
 * 无边框透明圆角小窗，只放一张已导出的 PNG，交互全部走 `console.log` 哨兵
 * （`PIN_WINDOW_SENTINEL`）回主进程，再由主进程调窗口 API：
 *   · 按住拖拽  → `{t:"grab"}` / `{t:"move",x,y}` / `{t:"drop"}` 移动窗口；
 *   · 滚轮      → `{t:"zoom",factor}` 平滑缩放窗口（0.3x - 3.0x）；
 *   · Ctrl+滚轮 → `{t:"opacity",delta}` 调节窗口透明度（0.25 - 1.0）；
 *   · 双击 / Esc → `{t:"close"}` 关闭；
 *   · 悬停右上角微型操作栏 / 右键菜单 → 「复制图片」「关闭」。
 *
 * 颜色一律经 CSS 变量，页面里不写散落的 hex；文案零 Emoji。
 */
export function pinWindowHtml(dataUrl: string): string {
  const src = String(dataUrl ?? "");
  return `<!doctype html><html><head><meta charset="utf-8"><title>Lunac Pin</title>
<style>
:root{--lunac-pin-surface:rgba(27,30,34,.86);--lunac-pin-border:rgba(255,255,255,.16);
--lunac-pin-text:rgba(242,241,238,1);--lunac-pin-shadow:rgba(0,0,0,.45);--lunac-pin-hover:rgba(255,255,255,.1)}
html,body{margin:0;height:100%;overflow:hidden;background:transparent;
font-family:"Microsoft YaHei UI","Segoe UI",sans-serif;user-select:none;cursor:grab}
body.dragging{cursor:grabbing}
#shot{display:block;width:100%;height:100%;object-fit:fill;border-radius:10px;
box-shadow:0 6px 22px var(--lunac-pin-shadow);-webkit-user-drag:none}
#tools{position:fixed;top:6px;right:6px;display:flex;gap:4px;padding:4px;border-radius:8px;
background:var(--lunac-pin-surface);border:1px solid var(--lunac-pin-border);
box-shadow:0 2px 10px var(--lunac-pin-shadow);opacity:0;transition:opacity 140ms ease;z-index:3}
body:hover #tools{opacity:1}
#tools button,#menu button{font:inherit;font-size:12px;line-height:16px;padding:3px 8px;border-radius:6px;
border:1px solid var(--lunac-pin-border);background:transparent;color:var(--lunac-pin-text);
cursor:pointer;white-space:nowrap}
#tools button:hover,#menu button:hover{background:var(--lunac-pin-hover)}
#menu{position:fixed;left:0;top:0;display:none;flex-direction:column;gap:2px;padding:4px;border-radius:8px;
background:var(--lunac-pin-surface);border:1px solid var(--lunac-pin-border);
box-shadow:0 6px 18px var(--lunac-pin-shadow);z-index:4}
#toast{position:fixed;left:50%;bottom:12px;transform:translateX(-50%);display:none;padding:3px 10px;
border-radius:6px;background:var(--lunac-pin-surface);border:1px solid var(--lunac-pin-border);
color:var(--lunac-pin-text);font-size:12px;line-height:16px;pointer-events:none;z-index:5}
</style></head><body>
<img id="shot" alt="" draggable="false" src="${src}">
<div id="tools">
  <button id="copyBtn" type="button" title="复制图片">复制</button>
  <button id="closeBtn" type="button" title="关闭贴图（Esc / 双击）">关闭</button>
</div>
<div id="menu">
  <button id="menuCopy" type="button">复制图片</button>
  <button id="menuClose" type="button">关闭</button>
</div>
<div id="toast"></div>
<script>
(function(){
  var SENTINEL = "${PIN_WINDOW_SENTINEL}";
  var shot = document.getElementById("shot");
  var tools = document.getElementById("tools");
  var menu = document.getElementById("menu");
  var toastEl = document.getElementById("toast");
  // 滚轮增量 → 缩放倍率的系数（一次标准滚轮约 1.16 倍），并把单次倍率夹住防抖。
  var ZOOM_WHEEL_GAIN = 0.0015;
  var ZOOM_STEP_MIN = 0.6, ZOOM_STEP_MAX = 1.6;
  var OPACITY_STEP = 0.05;
  var toastTimer = 0;

  function send(message) {
    try { console.log(SENTINEL + JSON.stringify(message)); } catch (e) {}
  }
  function toast(text) {
    toastEl.textContent = text;
    toastEl.style.display = "block";
    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(function(){ toastEl.style.display = "none"; }, 1400);
  }
  function hideMenu(){ menu.style.display = "none"; }
  function close(){ send({ t: "close" }); }
  function copy(){ send({ t: "copy" }); toast("已复制到剪贴板"); }
  function clamp(v, lo, hi){ return Math.max(lo, Math.min(hi, v)); }

  // --- 拖拽移动：mousedown 记屏幕坐标换窗口偏移，move 只发绝对坐标（防丢帧漂移） ---
  var dragging = false;
  var movePoint = null;
  var moveFrame = 0;
  function flushMove(){
    moveFrame = 0;
    if (movePoint) { send(movePoint); movePoint = null; }
  }
  document.addEventListener("mousedown", function(event){
    if (event.button !== 0) return;
    if (menu.contains(event.target) || tools.contains(event.target)) return;
    hideMenu();
    dragging = true;
    document.body.className = "dragging";
    send({ t: "grab", x: event.screenX, y: event.screenY });
  });
  document.addEventListener("mousemove", function(event){
    if (!dragging) return;
    movePoint = { t: "move", x: event.screenX, y: event.screenY };
    if (moveFrame) return;
    if (typeof requestAnimationFrame === "function") {
      moveFrame = requestAnimationFrame(flushMove);
    } else {
      flushMove();
    }
  });
  document.addEventListener("mouseup", function(){
    if (!dragging) return;
    dragging = false;
    document.body.className = "";
    if (movePoint) flushMove();
    send({ t: "drop" });
  });

  // --- 滚轮缩放 / Ctrl+滚轮调透明度 ---
  window.addEventListener("wheel", function(event){
    if (event.preventDefault) event.preventDefault();
    hideMenu();
    if (event.ctrlKey) {
      send({ t: "opacity", delta: event.deltaY > 0 ? -OPACITY_STEP : OPACITY_STEP });
      return;
    }
    var factor = Math.exp(-event.deltaY * ZOOM_WHEEL_GAIN);
    if (!isFinite(factor) || factor <= 0) return;
    send({ t: "zoom", factor: clamp(factor, ZOOM_STEP_MIN, ZOOM_STEP_MAX) });
  }, { passive: false });

  // --- 双击 / Esc 关闭 ---
  document.addEventListener("dblclick", function(event){
    if (menu.contains(event.target)) return;
    close();
  });
  document.addEventListener("keydown", function(event){
    if (event.key === "Escape") { close(); return; }
  });

  // --- 右键菜单：复制图片 / 关闭 ---
  document.addEventListener("contextmenu", function(event){
    event.preventDefault();
    var w = menu.offsetWidth || 96, h = menu.offsetHeight || 60;
    var viewW = window.innerWidth || 0, viewH = window.innerHeight || 0;
    menu.style.left = clamp(event.clientX, 0, Math.max(0, viewW - w - 4)) + "px";
    menu.style.top = clamp(event.clientY, 0, Math.max(0, viewH - h - 4)) + "px";
    menu.style.display = "flex";
  });

  // --- 悬停右上角微型操作栏（复制 / 关闭）+ 右键菜单项 ---
  function bind(id, handler){
    var el = document.getElementById(id);
    if (!el) return;
    el.addEventListener("click", function(event){
      if (event.stopPropagation) event.stopPropagation();
      handler();
    });
  }
  bind("copyBtn", copy);
  bind("closeBtn", close);
  bind("menuCopy", function(){ hideMenu(); copy(); });
  bind("menuClose", function(){ hideMenu(); close(); });
  if (shot) shot.addEventListener("dragstart", function(event){ event.preventDefault(); });
})();
</script></body></html>`;
}
