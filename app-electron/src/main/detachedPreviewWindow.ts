/**
 * F4: standalone detached preview window controller (browser-style tear-out).
 *
 * The renderer's preview tab bar tears a tab out into a lightweight frameless
 * dark BrowserWindow that loads the same renderer bundle on the hash route
 * `#/preview-detached?...`. The "收回主窗口" button (or any reattach request)
 * hands the tab payload back to the main AI window and closes the detached
 * window. Pure helpers stay free of Electron so vitest can import them.
 */

import type { BrowserWindow, Rectangle } from "electron";

import {
  DETACHED_DEFAULT_SIZE,
  DETACHED_MIN_SIZE,
  DETACHED_WINDOW_KIND,
  detachedHash,
  detachedKey,
  normalizeDetachedPayload,
  type DetachedPreviewPayload,
} from "../shared/detachedPreviewPayload";

export type { DetachedPreviewPayload } from "../shared/detachedPreviewPayload";
export { DETACHED_MIN_SIZE, DETACHED_WINDOW_KIND } from "../shared/detachedPreviewPayload";

/**
 * Clamp the release point into the display work area so the torn-out window
 * never spawns off-screen (falls back to centered when no point was dragged).
 */
export function detachedWindowBounds(
  payload: DetachedPreviewPayload,
  workArea: Rectangle,
): Rectangle {
  const width = Math.min(
    DETACHED_DEFAULT_SIZE.width,
    Math.max(DETACHED_MIN_SIZE.width, workArea.width),
  );
  const height = Math.min(
    DETACHED_DEFAULT_SIZE.height,
    Math.max(DETACHED_MIN_SIZE.height, workArea.height),
  );
  const clampX = (value: number) =>
    Math.min(Math.max(value, workArea.x), workArea.x + Math.max(0, workArea.width - width));
  const clampY = (value: number) =>
    Math.min(Math.max(value, workArea.y), workArea.y + Math.max(0, workArea.height - height));
  const hasPoint =
    typeof payload.x === "number" &&
    Number.isFinite(payload.x) &&
    typeof payload.y === "number" &&
    Number.isFinite(payload.y);
  const x = hasPoint
    ? clampX(Math.round(payload.x as number) - Math.round(width / 2))
    : workArea.x + Math.max(0, Math.round((workArea.width - width) / 2));
  const y = hasPoint
    ? clampY(Math.round(payload.y as number) - 24)
    : workArea.y + Math.max(0, Math.round((workArea.height - height) / 2));
  return { x, y, width, height };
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

export interface DetachedPreviewDeps {
  electron?: Partial<typeof import("electron")>;
  preloadPath: string;
  icon?: Electron.NativeImage;
  /** Dev-server URL override (`VITE_DEV_SERVER_URL`); absent in packaged runs. */
  devServerUrl?: string;
  /** Loads the app renderer with the detached hash on an existing entry file. */
  rendererEntry?: () => string;
  /** Hands a reattach payload to the main AI window's renderer. */
  notifyReattach: (payload: DetachedPreviewPayload) => void;
}

export class DetachedPreviewWindowController {
  private readonly deps: DetachedPreviewDeps;
  private readonly windows = new Map<string, BrowserWindow>();

  constructor(deps: DetachedPreviewDeps) {
    this.deps = deps;
  }

  /** Number of live detached windows (status / tests). */
  get count(): number {
    return this.windows.size;
  }

  /** Open (or focus) the standalone window for one tab payload. */
  open(rawPayload: unknown): boolean {
    const payload = normalizeDetachedPayload(rawPayload);
    if (!payload) {
      return false;
    }
    const electron = (this.deps.electron ?? electronRuntime()) as typeof import("electron") | null;
    if (!electron?.BrowserWindow || !electron.screen) {
      return false;
    }
    const key = detachedKey(payload);
    const existing = this.windows.get(key);
    if (existing && !existing.isDestroyed()) {
      existing.show();
      existing.focus();
      return true;
    }
    const screen = electron.screen;
    const devUrl = this.deps.devServerUrl;
    const entryLoader = this.deps.rendererEntry;
    // Resolve the loader before creating the window: bailing out afterwards
    // would leak an unshown BrowserWindow.
    if (!devUrl && !entryLoader) {
      return false;
    }
    const point = {
      x: Math.round(payload.x ?? screen.getPrimaryDisplay().workArea.x),
      y: Math.round(payload.y ?? screen.getPrimaryDisplay().workArea.y),
    };
    const bounds = detachedWindowBounds(payload, screen.getDisplayNearestPoint(point).workArea);
    const options: Electron.BrowserWindowConstructorOptions = {
      ...bounds,
      minWidth: DETACHED_MIN_SIZE.width,
      minHeight: DETACHED_MIN_SIZE.height,
      show: false,
      frame: false,
      backgroundColor: "#1A1B1E",
      roundedCorners: true,
      hasShadow: true,
      resizable: true,
      webPreferences: {
        preload: this.deps.preloadPath,
        contextIsolation: true,
        nodeIntegration: false,
        sandbox: false,
        webviewTag: true,
        additionalArguments: [`--lunac-window-kind=${DETACHED_WINDOW_KIND}`],
      },
    };
    if (this.deps.icon && !this.deps.icon.isEmpty()) {
      options.icon = this.deps.icon;
    }
    const win = new electron.BrowserWindow(options);
    const hash = detachedHash(payload);
    if (devUrl) {
      void win.loadURL(`${devUrl.replace(/#.*$/, "")}#${hash}`);
    } else if (entryLoader) {
      void win.loadFile(entryLoader(), { hash });
    } else {
      win.destroy();
      return false;
    }
    this.windows.set(key, win);
    win.on("closed", () => {
      if (this.windows.get(key) === win) {
        this.windows.delete(key);
      }
    });
    win.once("ready-to-show", () => {
      if (!win.isDestroyed()) {
        win.show();
        win.focus();
      }
    });
    return true;
  }

  /**
   * 「收回主窗口」: close the detached window for this payload and push the
   * payload back to the main AI window so the tab reopens in place.
   */
  reattach(rawPayload: unknown): boolean {
    const payload = normalizeDetachedPayload(rawPayload);
    if (!payload) {
      return false;
    }
    const key = detachedKey(payload);
    const win = this.windows.get(key);
    if (win && !win.isDestroyed()) {
      win.destroy();
    }
    this.windows.delete(key);
    try {
      this.deps.notifyReattach(payload);
    } catch {
      return false;
    }
    return true;
  }

  /** Close every detached window (app quit). */
  destroyAll(): void {
    for (const win of this.windows.values()) {
      if (!win.isDestroyed()) {
        win.destroy();
      }
    }
    this.windows.clear();
  }
}
