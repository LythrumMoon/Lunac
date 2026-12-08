import type { BrowserWindowConstructorOptions } from "electron";

export type WindowKind =
  | "launcher"
  | "chat"
  | "settings"
  | "pet"
  | "pet-console"
  | "preview"
  | "music"
  | "music-queue"
  | `plugin:${string}`;

export interface WindowLike {
  show(): void;
  hide(): void;
  focus(): void;
  isDestroyed(): boolean;
  destroy(): void;
  isVisible(): boolean;
  /** Optional: the launcher toggle prefers "hide when focused" semantics. */
  isFocused?(): boolean;
  on(event: "close", listener: (event: { preventDefault(): void }) => void): void;
  webContents: {
    send(channel: string, payload: unknown): void;
    executeJavaScript?(code: string): Promise<unknown>;
  };
}

export interface WindowPoolOptions {
  createWindow(kind: WindowKind): WindowLike;
  isQuitting(): boolean;
}

/** v2 reference AI window size before per-display clamping. */
export const CHAT_WINDOW_SIZE = { width: 2000, height: 1150 } as const;

/** Music player default size (v3 spec). */
export const MUSIC_WINDOW_SIZE = { width: 1500, height: 800 } as const;

export interface WorkAreaLike {
  width: number;
  height: number;
}

/** Keep the AI window inside 92% of the current display's work area. */
export function clampChatWindowSize(
  size: { width: number; height: number },
  workArea: WorkAreaLike,
): { width: number; height: number } {
  const maxWidth = Math.max(640, Math.floor(workArea.width * 0.92));
  const maxHeight = Math.max(480, Math.floor(workArea.height * 0.92));
  return {
    width: Math.min(size.width, maxWidth),
    height: Math.min(size.height, maxHeight),
  };
}

export function windowOptions(
  kind: WindowKind,
  preload: string,
): BrowserWindowConstructorOptions {
  const transparent = kind === "launcher" || kind === "pet";
  const size = {
    launcher: { width: 680, height: 400 },
    chat: CHAT_WINDOW_SIZE,
    settings: { width: 980, height: 720 },
    pet: { width: 360, height: 520 },
    "pet-console": { width: 960, height: 680 },
    preview: { width: 1180, height: 780 },
    music: MUSIC_WINDOW_SIZE,
    "music-queue": { width: 320, height: 420 },
  } as const;
  const dimensions = size[kind as keyof typeof size] ?? { width: 960, height: 720 };
  return {
    ...dimensions,
    show: false,
    frame: false,
    // Bug 1: the launcher lives in the tray, never in the taskbar.
    skipTaskbar: kind === "launcher",
    transparent,
    backgroundColor: transparent ? "#00000000" : "#1A1B1E",
    roundedCorners: !transparent,
    resizable: kind !== "launcher",
    webPreferences: {
      preload,
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: false,
      additionalArguments: [`--lunac-window-kind=${kind}`],
    },
  };
}

/**
 * Hide-on-close window pool. A closed window is hidden, not destroyed, so the
 * next open is immediate and secondary engines never tear down while the app
 * is alive. Only `destroyAll()` (called from `will-quit`) destroys them.
 */
/**
 * Bug 1: tray-resident launcher. Visible-or-focused means "dismiss into the
 * tray"; hidden means "restore and focus". Shared by the pool, the tray icon
 * and every global hotkey registration so the three paths cannot drift.
 */
export function toggleLauncher(pool: WindowPool): void {
  pool.toggle("launcher");
}

export class WindowPool {
  private readonly windows = new Map<WindowKind, WindowLike>();

  constructor(private readonly options: WindowPoolOptions) {}

  get(kind: WindowKind): WindowLike | undefined {
    return this.windows.get(kind);
  }

  has(kind: WindowKind): boolean {
    return this.windows.has(kind);
  }

  open(kind: WindowKind): WindowLike {
    const existing = this.windows.get(kind);
    if (existing && !existing.isDestroyed()) {
      existing.show();
      existing.focus();
      this.notify(kind, existing, true);
      return existing;
    }
    const window = this.options.createWindow(kind);
    window.on("close", (event) => {
      if (this.options.isQuitting()) {
        return;
      }
      event.preventDefault();
      this.hide(kind);
    });
    this.windows.set(kind, window);
    window.show();
    window.focus();
    this.notify(kind, window, true);
    return window;
  }

  hide(kind: WindowKind): void {
    const window = this.windows.get(kind);
    if (!window || window.isDestroyed()) {
      return;
    }
    window.hide();
    this.notify(kind, window, false);
  }

  toggle(kind: WindowKind): void {
    const window = this.windows.get(kind);
    if (!window || window.isDestroyed()) {
      this.open(kind);
      return;
    }
    // Bug 1: a visible-or-focused launcher is dismissed into the tray; a
    // hidden one is restored and focused. `isFocused` is optional because the
    // test double and non-Electron hosts do not expose it.
    const focused = window.isFocused?.() ?? false;
    if (window.isVisible() || (kind === "launcher" && focused)) {
      this.hide(kind);
      return;
    }
    this.open(kind);
  }

  close(kind: WindowKind): void {
    this.hide(kind);
  }

  destroyAll(): void {
    for (const window of this.windows.values()) {
      if (!window.isDestroyed()) {
        window.destroy();
      }
    }
    this.windows.clear();
  }

  private notify(kind: WindowKind, window: WindowLike, visible: boolean): void {
    try {
      window.webContents.send("window:visibility", { kind, visible });
    } catch {
      // A renderer that is not ready yet must not break window lifecycle.
    }
  }
}
