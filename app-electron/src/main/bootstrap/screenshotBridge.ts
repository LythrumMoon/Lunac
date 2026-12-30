/**
 * Screenshot hotkey ledger, overlay controller and daemon window-rect helpers.
 */
import { BrowserWindow, clipboard, desktopCapturer, nativeImage, screen } from "electron";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import {
  PIN_MAX_OPACITY,
  PIN_MAX_SCALE,
  PIN_MAX_SCREEN_RATIO,
  PIN_MIN_OPACITY,
  PIN_MIN_SCALE,
  PIN_WINDOW_SENTINEL,
  ScreenshotOverlayController,
  pinWindowHtml,
  type ScreenshotMode,
  type ScreenshotSavedPayload,
} from "../screenshotOverlay";
import { resolveRoot } from "./rootPath";
import { bootState } from "./state";


/**
 * Batch 14: screenshot global hotkeys (`mode -> accelerator`).
 *
 * `ScreenshotPane` used to keep its four combos in `localStorage` only, so the
 * main process never registered them. This ledger is separate from
 * `registeredHotkey`: changing either side must never call
 * `globalShortcut.unregisterAll()` (only `will-quit` may), or the other side's
 * working hotkeys silently die.
 */
export const shotAccelerators = new Map<string, string>();

/** `<root>/config/tuning/screenshot-hotkeys.json`. */
function shotHotkeyPath(root: string): string {
  return path.join(root, "config", "tuning", "screenshot-hotkeys.json");
}

/** Read back the last persisted screenshot hotkeys (missing keys = empty). */
export function readShotHotkeys(root: string): Record<ScreenshotMode, string> {
  const empty: Record<ScreenshotMode, string> = {
    region: "",
    fullscreen: "",
    window: "",
    delayed: "",
  };
  try {
    const raw = fs.readFileSync(shotHotkeyPath(root), "utf8");
    const parsed = JSON.parse(raw) as Partial<Record<ScreenshotMode, unknown>>;
    for (const mode of ["region", "fullscreen", "window", "delayed"] as const) {
      const value = parsed?.[mode];
      if (typeof value === "string" && value.trim()) {
        empty[mode] = value.trim();
      }
    }
  } catch {
    // No file / corrupt file: treat as never bound.
  }
  return empty;
}

/** Persist screenshot hotkeys so the next start restores them without the pane. */
export function writeShotHotkeys(root: string, hotkeys: Record<ScreenshotMode, string>): void {
  try {
    const file = shotHotkeyPath(root);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    const tmp = `${file}.tmp`;
    fs.writeFileSync(tmp, JSON.stringify(hotkeys), "utf8");
    fs.renameSync(tmp, file);
  } catch (error) {
    console.warn(`persist screenshot hotkeys failed: ${String(error)}`);
  }
}

/** Broadcast a freshly saved screenshot to every live renderer. */
function broadcastScreenshotSaved(payload: ScreenshotSavedPayload): void {
  for (const win of BrowserWindow.getAllWindows()) {
    if (win.isDestroyed()) {
      continue;
    }
    win.webContents.send("lunac:screenshot-saved", payload);
  }
}

/** Lazily create the shared screenshot overlay controller. */
export function getScreenshotOverlay(): ScreenshotOverlayController {
  if (!bootState.screenshotOverlay) {
    bootState.screenshotOverlay = new ScreenshotOverlayController({
      root: resolveRoot(),
      notify: broadcastScreenshotSaved,
      // Slice 3 收口：原生 `BitBlt` 抓屏通道（与 `windowRects` 同源）—— 主进程把
      // daemon 的握手信息给控制器，运行态才真的走无编码 BMP 快路径。
      daemonAuth: () =>
        bootState.daemon?.handshake
          ? { baseUrl: `http://127.0.0.1:${bootState.daemon.handshake.port}`, token: bootState.daemon.handshake.token }
          : null,
      // Slice A2/B2：覆层给的是一串逗号分隔的 HWND，主进程按数组口径转交给
      // `fetchScreenshotWindowRects(options)`（`exclude_hwnd=` 的唯一出口）。
      windowRects: (excludeHwnd?: string) =>
        fetchScreenshotWindowRects(
          excludeHwnd
            ? { excludeHwnds: excludeHwnd.split(",").map((item) => item.trim()) }
            : undefined,
        ),
      onOpenHistory: () => {
        void bootState.pool?.open("plugin:toolbox");
      },
      // Wave 4A：贴图（Pin）——把选区 PNG 钉成独立桌面置顶浮窗（不落盘、不进历史）。
      pin: (dataUrl, width, height) => {
        openPinnedShot(dataUrl, width, height);
      },
    });
  }
  return bootState.screenshotOverlay;
}

/**
 * Wave 4A：桌面贴图（Pin）窗口。
 *
 * 每张贴图都是一扇独立的无边框透明圆角置顶小窗，登记在 `pinnedShots` 里；
 * 关闭时（`closed`）立刻从表里删除并清掉临时 HTML，绝不泄漏引用。
 * 页面侧只通过 `console.log` 哨兵（`PIN_WINDOW_SENTINEL`）回传手势：
 * 拖拽移动 / 滚轮缩放 / Ctrl+滚轮透明度 / 双击与 Esc 关闭 / 复制图片。
 */
interface PinnedShot {
  win: BrowserWindow;
  dataUrl: string;
  /** 初始贴合尺寸（scale = 1.0 时的 DIP 宽高），缩放以它为基准。 */
  baseWidth: number;
  baseHeight: number;
  scale: number;
  opacity: number;
  /** 拖拽起点：窗口左上角相对指针的屏幕偏移。 */
  grab: { dx: number; dy: number } | null;
  /** 贴图页面的临时 HTML（关闭时删除）。 */
  tempFile: string;
}

/** 在册的贴图窗口（key = BrowserWindow.id），关闭即删。 */
const pinnedShots = new Map<number, PinnedShot>();

function clampNumber(value: number, lo: number, hi: number): number {
  return Math.max(lo, Math.min(hi, value));
}

/** 贴图默认落在指针所在显示器的工作区（拿不到退回主屏，再不行退回保守矩形）。 */
function pinWorkArea(): { x: number; y: number; width: number; height: number } {
  try {
    const display = screen.getDisplayNearestPoint(screen.getCursorScreenPoint())
      ?? screen.getPrimaryDisplay();
    const area = display?.workArea ?? display?.bounds;
    if (area && area.width > 0 && area.height > 0) {
      return { x: area.x, y: area.y, width: area.width, height: area.height };
    }
  } catch {
    // 无显示器 / 无 screen API：退回保守矩形。
  }
  return { x: 0, y: 0, width: 1280, height: 800 };
}

/** 初始尺寸：贴合截图标注尺寸，超出工作区 80% 时等比缩回（绝不溢出）。 */
function pinInitialSize(
  width: number,
  height: number,
  area: { width: number; height: number },
): { width: number; height: number } {
  const w = Math.max(1, Math.round(Number.isFinite(width) ? width : 0));
  const h = Math.max(1, Math.round(Number.isFinite(height) ? height : 0));
  const maxWidth = Math.max(1, Math.floor(area.width * PIN_MAX_SCREEN_RATIO));
  const maxHeight = Math.max(1, Math.floor(area.height * PIN_MAX_SCREEN_RATIO));
  const fit = Math.min(1, maxWidth / w, maxHeight / h);
  return { width: Math.max(1, Math.round(w * fit)), height: Math.max(1, Math.round(h * fit)) };
}

/** 删掉贴图窗口的临时 HTML；缺失 / 被占用都不算错。 */
function removePinTempFile(file: string): void {
  const target = String(file ?? "");
  if (!target) {
    return;
  }
  try {
    fs.unlinkSync(target);
  } catch {
    // 已经不在磁盘上：忽略。
  }
}

/** 把贴图 PNG 写进系统剪贴板。 */
function copyPinnedImage(shot: PinnedShot): void {
  try {
    const image = nativeImage.createFromDataURL(shot.dataUrl);
    if (image && !image.isEmpty()) {
      clipboard.writeImage(image);
    }
  } catch {
    // 剪贴板不可用不影响贴图继续挂在桌面上。
  }
}

/** 读取贴图页面的 `LUNAC_PIN::` 哨兵并执行对应窗口动作。 */
function handlePinSentinel(win: BrowserWindow, shot: PinnedShot, message: string): void {
  const raw = String(message ?? "");
  if (!raw.startsWith(PIN_WINDOW_SENTINEL)) {
    return;
  }
  let record: { t?: unknown; x?: unknown; y?: unknown; factor?: unknown; delta?: unknown };
  try {
    record = JSON.parse(raw.slice(PIN_WINDOW_SENTINEL.length)) as typeof record;
  } catch {
    return;
  }
  if (!record || typeof record !== "object") {
    return;
  }
  const action = typeof record.t === "string" ? record.t : "";
  if (action === "close") {
    if (!win.isDestroyed()) {
      win.close();
    }
    return;
  }
  if (win.isDestroyed()) {
    return;
  }
  if (action === "copy") {
    copyPinnedImage(shot);
    return;
  }
  if (action === "grab") {
    const bounds = win.getBounds();
    shot.grab = {
      dx: bounds.x - Number(record.x ?? 0),
      dy: bounds.y - Number(record.y ?? 0),
    };
    return;
  }
  if (action === "drop") {
    shot.grab = null;
    return;
  }
  if (action === "move") {
    // 只认屏幕绝对坐标：丢帧 / 卡顿都不会让窗口漂移。
    if (!shot.grab) {
      return;
    }
    const x = Math.round(Number(record.x ?? 0) + shot.grab.dx);
    const y = Math.round(Number(record.y ?? 0) + shot.grab.dy);
    if (!Number.isFinite(x) || !Number.isFinite(y)) {
      return;
    }
    win.setPosition(x, y);
    return;
  }
  if (action === "zoom") {
    const factor = Number(record.factor ?? 1);
    if (!Number.isFinite(factor) || factor <= 0) {
      return;
    }
    const next = clampNumber(shot.scale * factor, PIN_MIN_SCALE, PIN_MAX_SCALE);
    if (Math.abs(next - shot.scale) < 0.001) {
      return;
    }
    shot.scale = next;
    const bounds = win.getBounds();
    const centerX = bounds.x + bounds.width / 2;
    const centerY = bounds.y + bounds.height / 2;
    const area = pinWorkArea();
    // 缩放后尺寸夹在屏幕工作区内：贴图永远不会大过屏幕看不见边。
    const width = clampNumber(Math.round(shot.baseWidth * next), 1, Math.max(1, area.width));
    const height = clampNumber(Math.round(shot.baseHeight * next), 1, Math.max(1, area.height));
    const x = Math.round(
      clampNumber(centerX - width / 2, area.x, area.x + Math.max(0, area.width - width)),
    );
    const y = Math.round(
      clampNumber(centerY - height / 2, area.y, area.y + Math.max(0, area.height - height)),
    );
    win.setBounds({ x, y, width, height });
    return;
  }
  if (action === "opacity") {
    const delta = Number(record.delta ?? 0);
    if (!Number.isFinite(delta) || delta === 0) {
      return;
    }
    const next = clampNumber(shot.opacity + delta, PIN_MIN_OPACITY, PIN_MAX_OPACITY);
    shot.opacity = next;
    try {
      win.setOpacity(next);
    } catch {
      // 平台不支持逐窗透明度：保持不透明即可。
    }
  }
}

/**
 * 创建一张桌面贴图窗口（Wave 4A）。
 *
 * 返回新窗口 id；参数非法 / 已有异常时返回 `0`（调用方静默忽略）。
 */
export function openPinnedShot(dataUrl: string, width: number, height: number): number {
  const source = typeof dataUrl === "string" ? dataUrl : "";
  if (!source.startsWith("data:image/")) {
    return 0;
  }
  const area = pinWorkArea();
  const initial = pinInitialSize(width, height, area);
  // 多张贴图时按 24px 阶梯错开，避免完全叠死在一起。
  const cascade = (pinnedShots.size % 6) * 24;
  const x = Math.round(
    clampNumber(
      area.x + (area.width - initial.width) / 2 + cascade,
      area.x,
      area.x + Math.max(0, area.width - initial.width),
    ),
  );
  const y = Math.round(
    clampNumber(
      area.y + (area.height - initial.height) / 2 + cascade,
      area.y,
      area.y + Math.max(0, area.height - initial.height),
    ),
  );
  let win: BrowserWindow;
  try {
    win = new BrowserWindow({
      x,
      y,
      width: initial.width,
      height: initial.height,
      frame: false,
      transparent: true,
      resizable: true,
      movable: false,
      minimizable: false,
      maximizable: false,
      fullscreenable: false,
      skipTaskbar: true,
      alwaysOnTop: true,
      hasShadow: false,
      show: false,
      title: "Lunac Pin",
      webPreferences: {
        contextIsolation: true,
        nodeIntegration: false,
        sandbox: true,
      },
    });
  } catch (error) {
    console.warn(`create pinned shot failed: ${String(error)}`);
    return 0;
  }
  try {
    win.setAlwaysOnTop(true, "floating");
  } catch {
    // 某些平台不支持层级参数：alwaysOnTop: true 已经生效。
  }
  const shot: PinnedShot = {
    win,
    dataUrl: source,
    baseWidth: initial.width,
    baseHeight: initial.height,
    scale: 1,
    opacity: 1,
    grab: null,
    tempFile: "",
  };
  // 先记下窗口 id：`closed` 之后窗口已销毁，再读 `win.id` 可能抛错，一旦抛错就会
  // 漏掉表项与临时文件的清理（贴图窗口必须关得干净）。
  const winId = win.id;
  pinnedShots.set(winId, shot);
  win.on("closed", () => {
    pinnedShots.delete(winId);
    removePinTempFile(shot.tempFile);
    shot.tempFile = "";
  });
  /**
   * 手势通道：与覆层同一条 `console-message` 哨兵。Electron 33.4.11 传的是
   * `(event, level: number, message, line, sourceId)`，旧签名是
   * `(event, details: { message })`，两种都收。
   */
  win.webContents.on(
    "console-message",
    (_event: unknown, levelOrDetails: unknown, legacyMessage?: unknown) => {
      const text =
        typeof legacyMessage === "string"
          ? legacyMessage
          : typeof (levelOrDetails as { message?: unknown } | undefined)?.message === "string"
            ? (levelOrDetails as { message: string }).message
            : "";
      handlePinSentinel(win, shot, text);
    },
  );
  win.once("ready-to-show", () => {
    if (!win.isDestroyed()) {
      win.show();
      win.focus();
    }
  });
  const html = pinWindowHtml(source);
  const tmpHtml = path.join(
    os.tmpdir(),
    `lunac-pin-${process.pid}-${Date.now()}-${winId}.html`,
  );
  try {
    // 几 MB 的 data: URL 会被 Electron 33 截断：先落临时 HTML 再 loadFile，关闭时删。
    fs.writeFileSync(tmpHtml, html, "utf8");
    shot.tempFile = tmpHtml;
    void win.loadFile(tmpHtml);
  } catch {
    void win.loadURL(`data:text/html;charset=utf-8,${encodeURIComponent(html)}`);
  }
  return winId;
}

/**
 * Slice 2 / Slice A2：从 daemon 取真实窗口边界（纯 Win32 FFI，<2ms），供截屏覆层自动吸附。
 *
 * `exclude_hwnd` 只排除调用方点名的那些窗口（覆层窗 / 预览浮窗）——**不再按进程
 * PID 排除**：同进程的效率工具箱 / AI 窗口 / 设置窗本来正是用户想吸附的前景窗口，
 * 用 `exclude_pid` 会把它们一并误杀。没传 `excludeHwnds` 时请求不带任何排除参数。
 * 无握手 / 请求失败一律退回空数组：覆层退化成无吸附的普通框选，绝不阻塞热键唤起。
 */
async function fetchScreenshotWindowRects(options?: {
  excludeHwnds?: string[];
  excludePid?: number;
}): Promise<
  Array<{ x: number; y: number; w: number; h: number; title: string; pid: number }>
> {
  const handshake = bootState.daemon?.handshake;
  if (!handshake) {
    return [];
  }
  const excludeHwnds = (options?.excludeHwnds ?? [])
    .map((item) => String(item ?? "").trim())
    .filter((item) => item.length > 0);
  const params: string[] = [];
  if (excludeHwnds.length > 0) {
    params.push(`exclude_hwnd=${encodeURIComponent(excludeHwnds.join(","))}`);
  }
  const excludePid = Number(options?.excludePid);
  if (Number.isFinite(excludePid) && excludePid > 0) {
    params.push(`exclude_pid=${Math.trunc(excludePid)}`);
  }
  const query = params.length > 0 ? `?${params.join("&")}` : "";
  try {
    const response = await fetch(
      `http://127.0.0.1:${handshake.port}/api/tools/screenshot/windows${query}`,
      { headers: { Authorization: `Bearer ${handshake.token}` } },
    );
    if (!response.ok) {
      return [];
    }
    const payload = (await response.json()) as { windows?: unknown };
    const rows = Array.isArray(payload?.windows) ? payload.windows : [];
    const rects: Array<{ x: number; y: number; w: number; h: number; title: string; pid: number }> = [];
    for (const row of rows) {
      const item = row as {
        x?: unknown;
        y?: unknown;
        w?: unknown;
        h?: unknown;
        title?: unknown;
        pid?: unknown;
      };
      const x = Number(item?.x);
      const y = Number(item?.y);
      const w = Number(item?.w);
      const h = Number(item?.h);
      if (!Number.isFinite(x) || !Number.isFinite(y) || !(w > 0) || !(h > 0)) {
        continue;
      }
      const pid = Number(item?.pid);
      rects.push({
        x,
        y,
        w,
        h,
        title: typeof item?.title === "string" ? item.title : "",
        pid: Number.isFinite(pid) && pid > 0 ? Math.trunc(pid) : 0,
      });
    }
    return rects;
  } catch {
    return [];
  }
}

/**
 * Track B：本进程（Lunac）自己的「壳窗口」——透明桌宠窗 / 启动器。
 *
 * 这两类窗口不是用户真正在看的内容，抓屏时沿 Z-order 跳过它们；
 * Lunac 的主对话 / 预览 / 工具箱窗口照常放行（用户确实在看它们时就该截它们）。
 */
function isOwnOverlayShell(pid: number, title: string): boolean {
  if (pid !== process.pid) {
    return false;
  }
  const label = title.trim();
  if (!label) {
    return true;
  }
  if (/桌宠|pet\s*window/i.test(label)) {
    return true;
  }
  return /^(lunac\s*)?(launcher|启动器)$/i.test(label);
}

/**
 * 补充点 #1 + Track B：Z-order 最前、真正被用户看到的前景窗口（物理像素）。
 *
 * `fetchScreenshotWindowRects()` 底层是 daemon 的 `DWMWA_EXTENDED_FRAME_BOUNDS`
 * 枚举，返回的数组已经按真实 Z-order 从最前排到最后。不再用 `exclude_pid`
 * 把自身进程一刀切：先取完整 Z-order 列表，再跳过 Lunac 自己的透明桌宠窗 /
 * 启动器，取用户真正在看的下一个普通应用窗口（主对话 / 预览窗照常截取）。
 * 无 daemon / 没有可见窗口 / 网络失败一律返回 `null`，调用方退回归一化兜底框。
 */
export async function fetchForegroundWindowRect(): Promise<{
  x: number;
  y: number;
  w: number;
  h: number;
  title: string;
} | null> {
  const rects = await fetchScreenshotWindowRects();
  for (const rect of rects) {
    if (!(rect.w > 0) || !(rect.h > 0)) {
      continue;
    }
    if (isOwnOverlayShell(rect.pid, rect.title)) {
      continue;
    }
    return { x: rect.x, y: rect.y, w: rect.w, h: rect.h, title: rect.title };
  }
  return null;
}

/** Track B 兜底抓图默认长边（与 daemon 侧轻量截图同口径）。 */
const FALLBACK_JPEG_MAX_LONG_SIDE = 1024;
/** Track B 兜底抓图 JPEG 质量（~72）。 */
const FALLBACK_JPEG_QUALITY = 72;

/**
 * Track B：Electron `desktopCapturer` 兜底抓图。
 *
 * daemon 的 GDI 抓屏失败 / 空帧时由 `petProactive.ts` 动态取用：抓主屏缩略图
 * （长边 `<= maxLongSide`）并按 `quality 72` 编码，原子覆写到 `targetPath`
 * （滚动复用同一文件，不堆积）。成功返回 `targetPath`，任何失败返回 `""`。
 */
export async function captureScreenFallbackJpeg(
  targetPath: string,
  maxLongSide = FALLBACK_JPEG_MAX_LONG_SIDE,
): Promise<string> {
  const target = String(targetPath ?? "").trim();
  if (!target) {
    return "";
  }
  const requested = Number(maxLongSide);
  const side = Number.isFinite(requested) && requested > 0
    ? Math.min(2048, Math.max(64, Math.round(requested)))
    : FALLBACK_JPEG_MAX_LONG_SIDE;
  try {
    const sources = await desktopCapturer.getSources({
      types: ["screen"],
      thumbnailSize: { width: side, height: side },
    });
    const primaryId = String(screen.getPrimaryDisplay().id);
    const source = sources.find((item) => item.display_id === primaryId) ?? sources[0];
    if (!source || source.thumbnail.isEmpty()) {
      return "";
    }
    const jpeg = source.thumbnail.toJPEG(FALLBACK_JPEG_QUALITY);
    if (!jpeg || jpeg.length === 0) {
      return "";
    }
    fs.mkdirSync(path.dirname(target), { recursive: true });
    const tmp = `${target}.tmp`;
    fs.writeFileSync(tmp, jpeg);
    fs.renameSync(tmp, target);
    return target;
  } catch {
    return "";
  }
}

/**
 * 把物理像素点折成主屏口径的 0..1 归一化坐标，只给 0 Token 轻瞥用
 * （轻瞥不吃 DIP/physical，越界一律夹回 0..1）。
 */
export function normalizePhysicalPoint(px: number, py: number): { x: number; y: number } | null {
  try {
    const primary = screen.getPrimaryDisplay();
    const bounds = primary?.bounds;
    if (!bounds || !(bounds.width > 0) || !(bounds.height > 0)) {
      return null;
    }
    const scale = primary.scaleFactor > 0 ? primary.scaleFactor : 1;
    const x = (px - bounds.x * scale) / (bounds.width * scale);
    const y = (py - bounds.y * scale) / (bounds.height * scale);
    if (!Number.isFinite(x) || !Number.isFinite(y)) {
      return null;
    }
    return { x: Math.min(1, Math.max(0, x)), y: Math.min(1, Math.max(0, y)) };
  } catch {
    return null;
  }
}
