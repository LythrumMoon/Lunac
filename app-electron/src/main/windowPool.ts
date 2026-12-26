import type { BrowserWindowConstructorOptions } from "electron";

export type WindowKind =
  | "launcher"
  | "chat"
  | "settings"
  | "theme-editor"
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
    /** Item 2: the launcher show path also moves the caret into the page. */
    focus?(): void;
  };
}

export interface WindowPoolOptions {
  createWindow(kind: WindowKind): WindowLike;
  isQuitting(): boolean;
  /**
   * 修复 2.7-A：任一隐藏路径（IPC 关闭、`toggle` 收起、OS 自己的 close 事件）
   * 都会走 `hide`，所以 AI 插件的「进行中会话落盘」挂在这里，三条路不会漏。
   *
   * 同一处也承载「退出音乐插件即停播」：daemon 的 rodio 播放线程活在窗口之外，
   * 隐藏窗口不会让它停下，所以 hook 里补一枪 `POST /api/music/pause`。
   */
  onHidden?(kind: WindowKind): void;
}

/** v2 reference AI window size before per-display clamping. */
export const CHAT_WINDOW_SIZE = { width: 2000, height: 1150 } as const;

/** Music player default size: tuned for a 2560x1440 display. Displays with a
    smaller work area clamp it down (see `lunac:resize-music-window`). */
export const MUSIC_WINDOW_SIZE = { width: 1800, height: 1000 } as const;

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
    settings: { width: 1200, height: 820 },
    "theme-editor": { width: 920, height: 620 },
    pet: { width: 360, height: 520 },
    "pet-console": { width: 960, height: 680 },
    preview: { width: 1180, height: 780 },
    music: MUSIC_WINDOW_SIZE,
    "music-queue": { width: 320, height: 420 },
  } as const;
  const dimensions = size[kind as keyof typeof size] ?? { width: 960, height: 720 };
  return {
    ...dimensions,
    ...(kind === "theme-editor"
      ? { minWidth: 760, minHeight: 520 }
      : kind === "launcher"
        ? { minWidth: 560, minHeight: 280 }
        : {}),
    show: false,
    frame: false,
    // Bug 1: the launcher lives in the tray, never in the taskbar.
    skipTaskbar: kind === "launcher",
    transparent,
    backgroundColor: transparent ? "#00000000" : "#1A1B1E",
    roundedCorners: !transparent,
    // Transparent frameless windows must not ask DWM for a native shadow: on
    // Windows 11 the shadow backing rectangle intermittently paints dark across
    // the transparent 56px mascot strip of the launcher on resize / focus.
    hasShadow: !transparent,
    resizable: true,
    webPreferences: {
      preload,
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: false,
      // Batch P1：窗口隐藏 / 最小化时由 Chromium 节流后台定时器；MusicWindow
      // 自身还会停掉轮询与 localStorage 周期写入。
      backgroundThrottling: true,
      // 方案 B：Computer Use 网页通道直接内嵌原生 <webview> 渲染真实网页。
      // 只有承载预览面板的窗口需要这个开关；宠物窗 / 通知窗保持关闭。
      webviewTag: kind === "chat" || kind === "preview",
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
      this.present(kind, existing);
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
    this.present(kind, window);
    this.notify(kind, window, true);
    return window;
  }

  /**
   * Item 2: a global-hotkey show must end with the caret inside the launcher
   * search box. `show()` alone can leave the OS focus on the previous app, and
   * `focus()` alone does not raise a window that was already "visible" but
   * behind another one, so all three steps always run together.
   */
  private present(kind: WindowKind, window: WindowLike): void {
    window.show();
    window.focus();
    if (kind === "launcher") {
      window.webContents?.focus?.();
    }
  }

  hide(kind: WindowKind): void {
    const window = this.windows.get(kind);
    if (!window || window.isDestroyed()) {
      return;
    }
    window.hide();
    this.notify(kind, window, false);
    try {
      this.options.onHidden?.(kind);
    } catch {
      // A throwing hook must never break the window lifecycle.
    }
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
