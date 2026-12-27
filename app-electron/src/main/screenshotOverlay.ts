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

import { execFileSync } from "node:child_process";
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

/**
 * 枚举当前显示器上的可见顶层应用窗口渲染边界（DWMWA_EXTENDED_FRAME_BOUNDS），
 * 限时 180ms，超时或非 Windows 静默返回空数组，绝不拖慢截屏唤起。
 */
function listVisibleWindowRects(
  displayBounds: { x: number; y: number; width: number; height: number },
  scaleFactor: number,
): WindowSnapRect[] {
  if (process.platform !== "win32") return [];
  const ps = [
    "Add-Type -TypeDefinition @'",
    "using System; using System.Text; using System.Collections.Generic; using System.Runtime.InteropServices;",
    "public class LunacWinEnum {",
    "  public delegate bool EnumProc(IntPtr h, IntPtr l);",
    "  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L,T,R,B; }",
    "  [DllImport(\"user32.dll\")] public static extern bool EnumWindows(EnumProc p, IntPtr l);",
    "  [DllImport(\"user32.dll\")] public static extern bool IsWindowVisible(IntPtr h);",
    "  [DllImport(\"user32.dll\")] public static extern bool IsIconic(IntPtr h);",
    "  [DllImport(\"user32.dll\")] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);",
    "  [DllImport(\"user32.dll\")] public static extern bool GetWindowRect(IntPtr h, out RECT r);",
    "  [DllImport(\"dwmapi.dll\")] public static extern int DwmGetWindowAttribute(IntPtr h, int a, out RECT r, int s);",
    "  [DllImport(\"dwmapi.dll\")] public static extern int DwmGetWindowAttribute(IntPtr h, int a, out int v, int s);",
    "  public static List<string> List() {",
    "    var res = new List<string>();",
    "    EnumWindows((h, l) => {",
    "      if (!IsWindowVisible(h) || IsIconic(h)) return true;",
    "      int cloaked = 0; DwmGetWindowAttribute(h, 14, out cloaked, 4); if (cloaked != 0) return true;",
    "      var sb = new StringBuilder(128); if (GetWindowText(h, sb, 128) <= 0) return true;",
    "      RECT r; if (DwmGetWindowAttribute(h, 9, out r, Marshal.SizeOf(typeof(RECT))) != 0) { if (!GetWindowRect(h, out r)) return true; }",
    "      if (r.R - r.L < 40 || r.B - r.T < 40) return true;",
    "      res.Add(r.L + \"|\" + r.T + \"|\" + (r.R - r.L) + \"|\" + (r.B - r.T) + \"|\" + sb.ToString().Replace(\"|\",\" \").Replace(\"\\r\",\"\").Replace(\"\\n\",\"\"));",
    "      return res.Count < 28;",
    "    }, IntPtr.Zero);",
    "    return res;",
    "  }",
    "}",
    "'@",
    "[LunacWinEnum]::List() -join \"`n\"",
  ].join("\n");
  try {
    const out = execFileSync(
      "powershell.exe",
      ["-NoProfile", "-NonInteractive", "-Command", ps],
      { timeout: 260, encoding: "utf8", windowsHide: true },
    );
    const factor = scaleFactor > 0 ? scaleFactor : 1;
    const rects: WindowSnapRect[] = [];
    for (const line of out.split(/\r?\n/)) {
      const parts = line.split("|");
      if (parts.length < 5) continue;
      const x = Math.round(Number(parts[0]) / factor) - displayBounds.x;
      const y = Math.round(Number(parts[1]) / factor) - displayBounds.y;
      const w = Math.round(Number(parts[2]) / factor);
      const h = Math.round(Number(parts[3]) / factor);
      const title = parts.slice(4).join("|").trim();
      if (w < 40 || h < 40) continue;
      if (x + w <= 0 || y + h <= 0 || x >= displayBounds.width || y >= displayBounds.height) continue;
      rects.push({
        x: Math.max(0, x),
        y: Math.max(0, y),
        w: Math.min(displayBounds.width - Math.max(0, x), w + Math.min(0, x)),
        h: Math.min(displayBounds.height - Math.max(0, y), h + Math.min(0, y)),
        title,
      });
    }
    return rects;
  } catch {
    return [];
  }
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
 * 一旦缺了，工具栏上的「复制 / 保存 PNG / OCR / 取消」就点了没反应。这里加一条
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

/** 覆层窗口的 kind：preload 用它决定是否挂上 commit 桥。 */
export const OVERLAY_WINDOW_KIND = "screenshot-overlay";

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
}

/** 覆层页面回传的裁剪结果。 */
export interface OverlayCommit {
  dataUrl: string;
  width: number;
  height: number;
  /** `ocr` = 用户点了「OCR 识别」，除了落盘还要提示直达 OCR。 */
  ocr?: boolean;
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

  constructor(deps: ScreenshotOverlayDeps) {
    this.deps = deps;
  }

  /** 最近一次落盘的历史条目（渲染层挂载后来取一次即可对齐）。 */
  get lastSaved(): ScreenshotSavedPayload | null {
    return this.latest;
  }

  /** 覆层 / 预览窗是否还开着（退出与状态用）。 */
  get active(): boolean {
    return this.overlay !== null || this.preview !== null;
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
    this.closeOverlay();
    this.closePreview();
  }

  private closeOverlay(): void {
    const win = this.overlay;
    this.overlay = null;
    if (win && !win.isDestroyed()) {
      win.destroy();
    }
    // Batch 27：临时 HTML 文件跟着覆层一起清掉。
    this.removeOverlayTempFile();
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

  /** 抓当前鼠标所在显示器的整屏帧（物理像素，优先 JPEG 极速编码降低唤起延迟）。 */
  private async captureScreen(preferFastJpeg = false): Promise<{
    dataUrl: string;
    bounds: { x: number; y: number; width: number; height: number };
    scaleFactor: number;
  } | null> {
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
   * 抓帧并按模式启动：`fullscreen` 直接落盘；其余开标注覆层。
   * 不抛错：任何失败都返回 `{ ok: false, error }`，由渲染层说人话。
   */
  async start(mode: ScreenshotMode, saveDir?: string): Promise<ScreenshotOverlayStartResult> {
    if (this.busy) {
      return { ok: false, error: "已有一次截屏正在进行，请先完成或按 Esc 取消" };
    }
    this.busy = true;
    try {
      const wait = mode === "delayed" ? (this.deps.delayMs ?? SCREENSHOT_DELAY_MS) : 0;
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
      const frame = await this.captureScreen(mode !== "fullscreen");
      if (!frame) {
        return { ok: false, error: "没能抓到屏幕画面（远程桌面 / 无显示器环境会这样）" };
      }
      if (mode === "fullscreen") {
        const saved = await this.persist(frame.dataUrl, 0, 0, saveDir, {
          preview: frame.dataUrl,
          mode,
        });
        if (!saved) {
          return { ok: false, error: "截屏保存失败；请检查保存目录是否可写" };
        }
        return { ok: true, saved };
      }
      this.openOverlay(mode, frame, saveDir);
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
    this.closeOverlay();
    const dataUrl = typeof payload?.dataUrl === "string" ? payload.dataUrl : "";
    if (captureBytes(dataUrl) <= 0) {
      return null;
    }
    const width = Number.isFinite(payload.width) ? Math.round(payload.width) : 0;
    const height = Number.isFinite(payload.height) ? Math.round(payload.height) : 0;
    return this.persist(dataUrl, width, height, this.overlayDir, { preview: dataUrl, mode });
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
    const dir = (saveDir ?? "").trim() || this.deps.defaultDir || "ModuleData/screenshot/";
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

  /** 在目标显示器上开全屏标注覆层（暗色遮罩 + 框选 + 选区下方工具栏）。 */
  private openOverlay(
    mode: ScreenshotMode,
    frame: {
      dataUrl: string;
      bounds: { x: number; y: number; width: number; height: number };
      scaleFactor?: number;
    },
    saveDir?: string,
  ): void {
    const electron = this.deps.electron ?? electronRuntime();
    if (!electron?.BrowserWindow) {
      throw new Error("没有 Electron BrowserWindow，无法打开截屏覆层");
    }
    this.closeOverlay();
    this.closePreview();
    const { bounds } = frame;
    const preload = path.join(__dirname, "..", "preload", "index.js");
    const win = new electron.BrowserWindow({
      x: bounds.x,
      y: bounds.y,
      width: bounds.width,
      height: bounds.height,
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
     * `dist/preload/index.js` 存在时才挂得上；`region` / `window` 覆层一旦缺它，
     * 「复制 / 保存 PNG / OCR / 取消」就点了没反应。这里再挂一条 `console.log`
     * 哨兵通道：覆层页优先用 preload 桥，桥不在才走哨兵（见 overlayHtml）。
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
    win.once("ready-to-show", () => {
      if (!win.isDestroyed()) {
        win.setBounds(bounds);
        win.show();
        win.focus();
        // 覆层是全屏置顶，显示后立刻把焦点抢到 webContents（无边框窗有时
        // 只 `focus()` 拿不到键盘焦点，Esc 就取消不了）。
        win.webContents.focus();
      }
    });
    win.on("closed", () => {
      if (this.overlay === win) {
        this.overlay = null;
      }
    });
    const comma = frame.dataUrl.indexOf(",");
    const png = comma >= 0 ? frame.dataUrl.slice(comma + 1) : frame.dataUrl;
    const mime = frame.dataUrl.startsWith("data:image/jpeg") ? "image/jpeg" : "image/png";
    const windowRects = listVisibleWindowRects(bounds, frame.scaleFactor ?? 1);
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
    if (this.chunks.some((part) => part.length === 0)) {
      return;
    }
    const dataUrl = this.chunks.join("");
    const width = this.chunkWidth;
    const height = this.chunkHeight;
    const ocr = this.chunkOcr;
    this.chunkId = "";
    this.chunks = [];
    void this.commitOverlay({ dataUrl, width, height, ocr });
  }
}

/** 覆层页面：暗色遮罩 + 窗口边界自动吸附 + 拖动框选 + 选区下方紧凑标注工具栏。 */
export function overlayHtml(input: {
  mode: ScreenshotMode;
  png: string;
  mime?: string;
  windowRects?: WindowSnapRect[];
}): string {
  const mime = input.mime || "image/png";
  const rectsJson = JSON.stringify(input.windowRects ?? []);
  return `<!doctype html><html><head><meta charset="utf-8"><title>Lunac Screenshot</title>
<style>
/* 覆层是独立的 data: 文档，读不到宿主 tokens.css，这里只镜像它的主题变量，
   后续规则一律引用变量（不写散落的色值）。 */
:root{--lunac-background:#16181b;--lunac-surface:#1b1e22;--lunac-surface-raised:#222429;--lunac-text:#f2f1ee;
--lunac-border:rgba(255,255,255,.12);--lunac-shade:rgba(0,0,0,.47);--lunac-accent:#cfc8bb;--lunac-accent-line:#cfc8bb;
--lunac-selection:#4fc1ff;--lunac-warn:#e06c6c;--lunac-white:#ffffff;--lunac-shadow:rgba(0,0,0,.47)}
html,body{margin:0;height:100%;overflow:hidden;background:var(--lunac-background);color:var(--lunac-text);
font-family:"Microsoft YaHei UI","Segoe UI",sans-serif;user-select:none}
#stage{position:fixed;inset:0;cursor:crosshair}
#frame{position:absolute;inset:0;width:100%;height:100%;object-fit:fill;pointer-events:none}
#winSnap{position:absolute;border:2px solid var(--lunac-selection);box-shadow:0 0 0 9999px var(--lunac-shade);
display:none;pointer-events:none;box-sizing:border-box}
#sel{position:absolute;border:1px solid var(--lunac-selection);box-shadow:0 0 0 9999px var(--lunac-shade);display:none;
background:transparent;box-sizing:border-box}
#badge{position:absolute;padding:2px 6px;border-radius:4px;background:var(--lunac-surface);font-size:12px;
border:1px solid var(--lunac-border);display:none;pointer-events:none;white-space:nowrap}
#bar{position:absolute;display:none;gap:4px;align-items:center;padding:4px 6px;border-radius:8px;
background:var(--lunac-surface);border:1px solid var(--lunac-border);box-shadow:0 6px 20px var(--lunac-shadow)}
#bar button{font:inherit;font-size:12px;padding:3px 8px;border-radius:6px;
  border:1px solid var(--lunac-border);background:var(--lunac-surface-raised);color:var(--lunac-text);cursor:pointer}
#bar button[data-active="true"]{background:var(--lunac-accent);color:var(--lunac-background);border-color:var(--lunac-accent-line)}
#bar .sep{width:1px;height:16px;background:var(--lunac-border);margin:0 2px}
#toast{position:absolute;left:50%;bottom:24px;transform:translateX(-50%);font-size:12px;
  background:var(--lunac-surface);padding:4px 10px;border-radius:6px;display:none}
</style></head><body>
<div id="stage">
  <img id="frame" alt="" src="data:${mime};base64,${input.png}">
  <div id="winSnap"></div>
  <div id="sel"></div>
  <div id="badge"></div>
  <div id="bar"></div>
  <div id="toast"></div>
</div>
<script>
(function(){
  var MODE = ${JSON.stringify(input.mode)};
  var WINDOW_RECTS = ${rectsJson};
  var stage = document.getElementById("stage");
  var winSnap = document.getElementById("winSnap");
  var sel = document.getElementById("sel");
  var badge = document.getElementById("badge");
  var bar = document.getElementById("bar");
  var toastEl = document.getElementById("toast");
  var frameImg = document.getElementById("frame");
  var rect = null, dragging = false, movingRect = false, start = null, moveOffset = null;
  var hoveredWin = null;
  // 默认不激活标注工具：防止选完框后再点框内误画第二个蓝框；点击工具栏按钮才激活对应标注。
  var tool = null;
  var color = "accent";
  var shapes = [];
  var drawing = null;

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

  function renderBar() {
    if (!rect) { bar.style.display = "none"; return; }
    var tools = [
      ["rect", "矩形"], ["arrow", "箭头"], ["pen", "画笔"],
      ["text", "文字"], ["mosaic", "马赛克"]
    ];
    var colors = [["accent", "主题色"], ["red", "警示红"], ["white", "白色"]];
    var actions = [["复制", function(){ finish("copy"); }], ["保存 PNG", function(){ finish("save"); }],
      ["OCR 识别", function(){ finish("ocr"); }], ["取消 (Esc)", cancel]];
    bar.innerHTML = "";
    function addButton(label, active, onClick) {
      var b = document.createElement("button");
      b.type = "button";
      b.textContent = label;
      if (active !== null) b.dataset.active = active ? "true" : "false";
      b.onclick = onClick;
      bar.appendChild(b);
    }
    function sep(){ var s = document.createElement("span"); s.className = "sep"; bar.appendChild(s); }
    tools.forEach(function(item){
      addButton(item[1], tool === item[0], function(){
        tool = (tool === item[0]) ? null : item[0];
        renderBar();
      });
    });
    sep();
    colors.forEach(function(item){ addButton(item[1], color === item[0], function(){ color = item[0]; renderBar(); }); });
    sep();
    addButton("撤销", null, undo);
    addButton("清空", null, clearShapes);
    sep();
    actions.forEach(function(item){ addButton(item[0], null, item[1]); });
    bar.style.display = "flex";
    var top = rect.y + rect.h + 8;
    if (top + bar.offsetHeight > window.innerHeight) top = Math.max(4, rect.y - bar.offsetHeight - 8);
    bar.style.top = top + "px";
    bar.style.left = Math.max(4, Math.min(rect.x, window.innerWidth - bar.offsetWidth - 8)) + "px";
  }

  function undo(){ shapes.pop(); redraw(); }
  function clearShapes(){ shapes.length = 0; redraw(); }

  function findSnapWindow(x, y) {
    for (var i = 0; i < WINDOW_RECTS.length; i++) {
      var r = WINDOW_RECTS[i];
      if (x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h) return r;
    }
    return null;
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
    badge.textContent = (r.title ? r.title + " · " : "") + Math.round(r.w) + " × " + Math.round(r.h) + "（单击截窗 / 拖动自由选）";
    badge.style.left = r.x + "px";
    badge.style.top = Math.max(4, r.y - 24) + "px";
  }

  function begin(event){
    if (bar.contains(event.target)) return;
    dragging = true;
    start = { x: event.clientX, y: event.clientY };
    rect = { x: start.x, y: start.y, w: 0, h: 0 };
    shapes.length = 0;
    tool = null;
    // 清除上次选区残留的背景图，防止第一张截图内容附带进新选框！
    sel.style.backgroundImage = "";
    winSnap.style.display = "none";
    bar.style.display = "none";
    sel.style.display = "none"; badge.style.display = "none";
    mask.style.display = "block";
  }

  function move(event){
    if (movingRect && rect && moveOffset) {
      rect.x = Math.max(0, Math.min(window.innerWidth - rect.w, event.clientX - moveOffset.x));
      rect.y = Math.max(0, Math.min(window.innerHeight - rect.h, event.clientY - moveOffset.y));
      drawSelection();
      renderBar();
      return;
    }
    if (!dragging || !start) {
      if (!rect) renderWinSnap(findSnapWindow(event.clientX, event.clientY));
      return;
    }
    var x = Math.min(start.x, event.clientX);
    var y = Math.min(start.y, event.clientY);
    rect = { x: x, y: y, w: Math.abs(event.clientX - start.x), h: Math.abs(event.clientY - start.y) };
    drawSelection();
  }

  function end(){
    if (movingRect) { movingRect = false; moveOffset = null; return; }
    if (!dragging) return;
    dragging = false;
    if (!rect || rect.w < 6 || rect.h < 6) {
      if (hoveredWin) {
        rect = { x: hoveredWin.x, y: hoveredWin.y, w: hoveredWin.w, h: hoveredWin.h };
        winSnap.style.display = "none";
        drawSelection();
        renderBar();
        return;
      }
      rect = null; shapes.length = 0;
      sel.style.backgroundImage = "";
      mask.style.display = "block";
      sel.style.display = "none"; badge.style.display = "none"; bar.style.display = "none";
      return;
    }
    drawSelection();
    renderBar();
  }

  function drawSelection(){
    if (!rect) return;
    mask.style.display = "none";
    sel.style.display = "block";
    sel.style.left = rect.x + "px";
    sel.style.top = rect.y + "px";
    sel.style.width = rect.w + "px";
    sel.style.height = rect.h + "px";
    badge.style.display = "block";
    badge.textContent = Math.round(rect.w) + " × " + Math.round(rect.h);
    badge.style.left = rect.x + "px";
    badge.style.top = Math.max(2, rect.y - 20) + "px";
  }

  // 选区内部：未选标注工具时拖动移动选框；选中标注工具时绘制标注。
  stage.addEventListener("mousedown", function(event){
    if (bar.contains(event.target)) return;
    if (rect && inside(event)) {
      if (!tool) {
        movingRect = true;
        moveOffset = { x: event.clientX - rect.x, y: event.clientY - rect.y };
        return;
      }
      if (tool === "text") {
        // Electron 不支持 window.prompt，用覆层页自己的内联输入框。
        typeIn(event.clientX, event.clientY);
        return;
      }
      drawing = { kind: tool, color: color, points: [[event.clientX, event.clientY]] };
      return;
    }
    begin(event);
  });
  stage.addEventListener("mousemove", function(event){
    if (drawing) { drawing.points.push([event.clientX, event.clientY]); redraw(); return; }
    move(event);
  });
  document.addEventListener("mouseup", function(event){
    if (drawing) {
      shapes.push(drawing);
      drawing = null;
      redraw();
      renderBar();
      return;
    }
    if (dragging || movingRect) { end(); }
  });
  document.addEventListener("keydown", function(event){
    if (event.key === "Escape") cancel();
    if (event.key === "z" && (event.ctrlKey || event.metaKey)) undo();
  });

  function inside(event){
    return event.clientX >= rect.x && event.clientX <= rect.x + rect.w
      && event.clientY >= rect.y && event.clientY <= rect.y + rect.h;
  }

  function colorOf(id) {
    if (id === "red") return rootStyle.getPropertyValue("--lunac-warn").trim();
    if (id === "white") return rootStyle.getPropertyValue("--lunac-white").trim();
    return rootStyle.getPropertyValue("--lunac-selection").trim();
  }

  /** 内联文本输入：window.prompt 在 Electron 里不可用。 */
  function typeIn(x, y) {
    var input = document.createElement("input");
    input.type = "text";
    input.placeholder = "输入标注文字，回车确认";
    input.style.cssText =
      "position:absolute;left:" + x + "px;top:" + y + "px;z-index:9;font:16px " +
      "'Microsoft YaHei UI',sans-serif;padding:2px 4px;border-radius:4px;" +
      "border:1px solid " + rootStyle.getPropertyValue("--lunac-selection") + ";" +
      "background:" + rootStyle.getPropertyValue("--lunac-surface") + ";" +
      "color:" + rootStyle.getPropertyValue("--lunac-text") + ";";
    stage.appendChild(input);
    input.focus();
    function finish(accept) {
      var text = accept ? input.value.trim() : "";
      if (input.parentNode) input.parentNode.removeChild(input);
      if (text) {
        shapes.push({ kind: "text", x: x, y: y, text: text, color: color });
        redraw();
        renderBar();
      }
    }
    input.addEventListener("keydown", function(ev){
      ev.stopPropagation();
      if (ev.key === "Enter") finish(true);
      if (ev.key === "Escape") finish(false);
    });
    input.addEventListener("blur", function(){ finish(true); });
  }

  function redraw(){
    if (!rect) return;
    var scaleX = frameImg.naturalWidth / window.innerWidth;
    var scaleY = frameImg.naturalHeight / window.innerHeight;
    var canvas = document.createElement("canvas");
    canvas.width = Math.max(1, Math.round(rect.w * scaleX));
    canvas.height = Math.max(1, Math.round(rect.h * scaleY));
    var ctx = canvas.getContext("2d");
    ctx.drawImage(frameImg, rect.x * scaleX, rect.y * scaleY, canvas.width, canvas.height,
      0, 0, canvas.width, canvas.height);
    var stroke = Math.max(2, Math.round(2 * scaleX));
    function local(pt){ return [(pt[0] - rect.x) * scaleX, (pt[1] - rect.y) * scaleY]; }
    var list = shapes.concat(drawing ? [drawing] : []);
    list.forEach(function(shape){
      var color = colorOf(shape.color);
      if (shape.kind === "rect" && shape.points.length > 1) {
        var a = local(shape.points[0]);
        var b = local(shape.points[shape.points.length - 1]);
        ctx.strokeStyle = color; ctx.lineWidth = stroke;
        ctx.strokeRect(a[0], a[1], b[0] - a[0], b[1] - a[1]);
      } else if (shape.kind === "arrow" && shape.points.length > 1) {
        var a2 = local(shape.points[0]);
        var b2 = local(shape.points[shape.points.length - 1]);
        ctx.strokeStyle = color; ctx.fillStyle = color; ctx.lineWidth = stroke;
        ctx.beginPath(); ctx.moveTo(a2[0], a2[1]); ctx.lineTo(b2[0], b2[1]); ctx.stroke();
        var angle = Math.atan2(b2[1] - a2[1], b2[0] - a2[0]);
        var head = stroke * 4;
        ctx.beginPath();
        ctx.moveTo(b2[0], b2[1]);
        ctx.lineTo(b2[0] - head * Math.cos(angle - 0.4), b2[1] - head * Math.sin(angle - 0.4));
        ctx.lineTo(b2[0] - head * Math.cos(angle + 0.4), b2[1] - head * Math.sin(angle + 0.4));
        ctx.closePath(); ctx.fill();
      } else if (shape.kind === "pen" && shape.points.length > 1) {
        ctx.strokeStyle = color; ctx.lineWidth = stroke; ctx.lineJoin = "round";
        ctx.beginPath();
        shape.points.forEach(function(pt, index){
          var p = local(pt);
          if (index === 0) ctx.moveTo(p[0], p[1]); else ctx.lineTo(p[0], p[1]);
        });
        ctx.stroke();
      } else if (shape.kind === "mosaic" && shape.points.length > 1) {
        var m0 = local(shape.points[0]);
        var m1 = local(shape.points[shape.points.length - 1]);
        var x0 = Math.max(0, Math.min(m0[0], m1[0])), y0 = Math.max(0, Math.min(m0[1], m1[1]));
        var w = Math.min(canvas.width - x0, Math.abs(m1[0] - m0[0]));
        var h = Math.min(canvas.height - y0, Math.abs(m1[1] - m0[1]));
        var block = Math.max(6, Math.round(10 * scaleX));
        if (w > 1 && h > 1) {
          var snap = document.createElement("canvas");
          snap.width = Math.max(1, Math.floor(w / block));
          snap.height = Math.max(1, Math.floor(h / block));
          snap.getContext("2d").drawImage(canvas, x0, y0, w, h, 0, 0, snap.width, snap.height);
          ctx.imageSmoothingEnabled = false;
          ctx.drawImage(snap, 0, 0, snap.width, snap.height, x0, y0, snap.width * block, snap.height * block);
          ctx.imageSmoothingEnabled = true;
        }
      } else if (shape.kind === "text") {
        var p2 = local([shape.x, shape.y]);
        ctx.fillStyle = color;
        ctx.font = Math.round(16 * scaleX) + "px \\"Microsoft YaHei UI\\", sans-serif";
        ctx.fillText(shape.text, p2[0], p2[1]);
      }
    });
    sel.style.backgroundImage = "url(" + canvas.toDataURL("image/png") + ")";
    sel.style.backgroundSize = "100% 100%";
    sel.style.backgroundRepeat = "no-repeat";
  }

  function cancel(){
    // Batch 15：preload 桥优先；桥不在才走 console 哨兵（双发会触发两次取消）。
    if (window.__lunacShotCancel) {
      window.__lunacShotCancel();
    } else {
      try { console.log("${OVERLAY_BRIDGE_SENTINEL}" + JSON.stringify({ type: "cancel" })); } catch (e) {}
    }
    setTimeout(function(){ window.close(); }, 80);
  }

  function finish(action){
    if (!rect) { toast("请先拖动框选一块区域"); return; }
    // 帧图还没解码完时 naturalWidth 是 0，缩放比会变成 0 把结果裁成 1×1；
    // 这里退回 1:1（图与窗口同为该显示器尺寸）。
    var scaleX = (frameImg.naturalWidth || window.innerWidth) / (window.innerWidth || 1);
    var scaleY = (frameImg.naturalHeight || window.innerHeight) / (window.innerHeight || 1);
    // 把选区重画到一张干净画布上（含所有标注），再回传宿主落盘。
    var canvas = document.createElement("canvas");
    canvas.width = Math.max(1, Math.round(rect.w * scaleX));
    canvas.height = Math.max(1, Math.round(rect.h * scaleY));
    var ctx = canvas.getContext("2d");
    ctx.drawImage(frameImg, rect.x * scaleX, rect.y * scaleY, canvas.width, canvas.height,
      0, 0, canvas.width, canvas.height);
    var stroke = Math.max(2, Math.round(2 * scaleX));
    function local(pt){ return [(pt[0] - rect.x) * scaleX, (pt[1] - rect.y) * scaleY]; }
    shapes.forEach(function(shape){
      var color = colorOf(shape.color);
      if (shape.kind === "rect" && shape.points.length > 1) {
        var a = local(shape.points[0]);
        var b = local(shape.points[shape.points.length - 1]);
        ctx.strokeStyle = color; ctx.lineWidth = stroke;
        ctx.strokeRect(a[0], a[1], b[0] - a[0], b[1] - a[1]);
      } else if (shape.kind === "arrow" && shape.points.length > 1) {
        var a2 = local(shape.points[0]);
        var b2 = local(shape.points[shape.points.length - 1]);
        ctx.strokeStyle = color; ctx.fillStyle = color; ctx.lineWidth = stroke;
        ctx.beginPath(); ctx.moveTo(a2[0], a2[1]); ctx.lineTo(b2[0], b2[1]); ctx.stroke();
        var angle = Math.atan2(b2[1] - a2[1], b2[0] - a2[0]);
        var head = stroke * 4;
        ctx.beginPath();
        ctx.moveTo(b2[0], b2[1]);
        ctx.lineTo(b2[0] - head * Math.cos(angle - 0.4), b2[1] - head * Math.sin(angle - 0.4));
        ctx.lineTo(b2[0] - head * Math.cos(angle + 0.4), b2[1] - head * Math.sin(angle + 0.4));
        ctx.closePath(); ctx.fill();
      } else if (shape.kind === "pen" && shape.points.length > 1) {
        ctx.strokeStyle = color; ctx.lineWidth = stroke; ctx.lineJoin = "round";
        ctx.beginPath();
        shape.points.forEach(function(pt, index){
          var p = local(pt);
          if (index === 0) ctx.moveTo(p[0], p[1]); else ctx.lineTo(p[0], p[1]);
        });
        ctx.stroke();
      } else if (shape.kind === "mosaic" && shape.points.length > 1) {
        var m0 = local(shape.points[0]);
        var m1 = local(shape.points[shape.points.length - 1]);
        var x0 = Math.max(0, Math.min(m0[0], m1[0])), y0 = Math.max(0, Math.min(m0[1], m1[1]));
        var w = Math.min(canvas.width - x0, Math.abs(m1[0] - m0[0]));
        var h = Math.min(canvas.height - y0, Math.abs(m1[1] - m0[1]));
        var block = Math.max(6, Math.round(10 * scaleX));
        if (w > 1 && h > 1) {
          var snap = document.createElement("canvas");
          snap.width = Math.max(1, Math.floor(w / block));
          snap.height = Math.max(1, Math.floor(h / block));
          snap.getContext("2d").drawImage(canvas, x0, y0, w, h, 0, 0, snap.width, snap.height);
          ctx.imageSmoothingEnabled = false;
          ctx.drawImage(snap, 0, 0, snap.width, snap.height, x0, y0, snap.width * block, snap.height * block);
          ctx.imageSmoothingEnabled = true;
        }
      } else if (shape.kind === "text") {
        var p2 = local([shape.x, shape.y]);
        ctx.fillStyle = color;
        ctx.font = Math.round(16 * scaleX) + "px \\"Microsoft YaHei UI\\", sans-serif";
        ctx.fillText(shape.text, p2[0], p2[1]);
      }
    });
    var payload = {
      dataUrl: canvas.toDataURL("image/png"),
      width: canvas.width,
      height: canvas.height,
      ocr: action === "ocr"
    };
    // Batch 15：两条回传通道——preload 桥优先（在就用它，避免双份落盘）；
    // 桥不在（dist/preload/index.js 缺失等）时才走 console 哨兵。哨兵按片发
    // （每片 256KB），避免一条几 MB 的 console 消息被截断。
    if (window.__lunacShotCommit) {
      window.__lunacShotCommit(payload);
    } else {
      try {
        var SENTINEL = "${OVERLAY_BRIDGE_SENTINEL}";
        var CHUNK = 262144;
        var data = payload.dataUrl;
        var id = String(Date.now()) + "-" + Math.floor(Math.random() * 1e6);
        var total = Math.max(1, Math.ceil(data.length / CHUNK));
        for (var i = 0; i < total; i++) {
          console.log(SENTINEL + JSON.stringify({
            type: "chunk", id: id, index: i, total: total,
            data: data.slice(i * CHUNK, (i + 1) * CHUNK),
            width: payload.width, height: payload.height, ocr: payload.ocr
          }));
        }
      } catch (e) {}
    }
    // 稍后再关窗：console 哨兵异步过 IPC，立刻 close() 会把最后几片丢掉。
    setTimeout(function(){ window.close(); }, 160);
  }

  if (MODE === "window") {
    toast("框选要截取的活动窗口");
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
