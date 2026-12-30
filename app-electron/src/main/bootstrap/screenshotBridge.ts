/**
 * Screenshot hotkey ledger, overlay controller and daemon window-rect helpers.
 */
import { BrowserWindow, desktopCapturer, screen } from "electron";
import fs from "node:fs";
import path from "node:path";
import {
  ScreenshotOverlayController,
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
    });
  }
  return bootState.screenshotOverlay;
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
