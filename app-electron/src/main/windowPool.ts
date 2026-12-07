import type { BrowserWindowConstructorOptions } from "electron";

export type WindowKind =
  | "launcher"
  | "chat"
  | "settings"
  | "pet"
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
    preview: { width: 1180, height: 780 },
    music: { width: 980, height: 680 },
    "music-queue": { width: 320, height: 420 },
  } as const;
  const dimensions = size[kind as keyof typeof size] ?? { width: 960, height: 720 };
  return {
    ...dimensions,
    show: false,
    frame: false,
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
    if (window && !window.isDestroyed() && window.isVisible()) {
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
