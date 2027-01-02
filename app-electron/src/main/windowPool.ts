import {
  IdleReclaimTimers,
  WINDOW_IDLE_TTL_MS,
  windowTier,
  type WindowKind,
} from "./windowPoolLifecycle";

export {
  HEAVY_WINDOW_KINDS,
  POPUP_WINDOW_KINDS,
  RESIDENT_WINDOW_KINDS,
  WINDOW_IDLE_TTL_MS,
  windowTier,
  type WindowKind,
  type WindowTier,
} from "./windowPoolLifecycle";
export {
  CHAT_WINDOW_SIZE,
  MUSIC_WINDOW_SIZE,
  clampChatWindowSize,
  windowOptions,
  type WorkAreaLike,
} from "./windowOptions";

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
  /**
   * Batch P2: L1 idle auto-reclaim guard. Return `false` to keep a hidden
   * renderer alive (e.g. chat while an agent turn is still streaming); the pool
   * retries after another TTL. Async guards are awaited.
   */
  canDestroy?(kind: WindowKind): boolean | Promise<boolean>;
  /** Batch P2: L1 idle TTL in ms. Defaults to 3 minutes; tests override it. */
  idleTtlMs?: number;
}

/**
 * Hide-on-close window pool with a 3-tier lifecycle:
 *
 *   L0 resident  — launcher only; hidden forever for instant Alt+Space.
 *   L1 reclaim   — heavy windows; hidden starts an idle TTL timer, then the
 *                  window is destroyed to reclaim its Chromium renderer.
 *   L2 popup     — lightweight popups; close destroys immediately, never cached.
 *
 * Only `destroyAll()` (called from `will-quit`) destroys L0/L1 windows early.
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
  private readonly idle: IdleReclaimTimers<WindowKind>;

  constructor(private readonly options: WindowPoolOptions) {
    this.idle = new IdleReclaimTimers<WindowKind>({
      ttlMs: options.idleTtlMs ?? WINDOW_IDLE_TTL_MS,
      canDestroy: options.canDestroy,
      isAlive: (kind) => {
        const window = this.windows.get(kind);
        return Boolean(window && !window.isDestroyed());
      },
      isVisible: (kind) => this.windows.get(kind)?.isVisible() === true,
      onExpire: (kind) => this.destroyWindow(kind),
    });
  }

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
    this.idle.cancel(kind);
    window.show();
    window.focus();
    // 所有窗口唤起时均同步将键盘 / IME 焦点送入 webContents，消除无边框窗口
    // 「看着在最前但 Esc / 快捷键 / 输入法失焦」的注意力丢失问题。
    window.webContents?.focus?.();
  }

  hide(kind: WindowKind): void {
    const window = this.windows.get(kind);
    if (!window || window.isDestroyed()) {
      return;
    }
    if (windowTier(kind) === "popup") {
      // L2: never cache a hidden popup; close destroys it right away.
      this.notify(kind, window, false);
      this.destroyWindow(kind, { notifyHidden: true });
      return;
    }
    window.hide();
    this.notify(kind, window, false);
    this.runHiddenHook(kind);
    if (windowTier(kind) === "reclaim") {
      this.idle.schedule(kind);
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

  /**
   * Batch P2: emit `window:visibility` for OS-driven transitions (minimize /
   * restore) that do not pass through `open` / `hide`.
   */
  notifyVisibility(kind: WindowKind, visible: boolean): void {
    const window = this.windows.get(kind);
    if (!window || window.isDestroyed()) {
      return;
    }
    if (visible) {
      this.idle.cancel(kind);
    }
    this.notify(kind, window, visible);
  }

  destroyAll(): void {
    this.idle.clear();
    for (const window of this.windows.values()) {
      if (!window.isDestroyed()) {
        window.destroy();
      }
    }
    this.windows.clear();
  }

  private runHiddenHook(kind: WindowKind): void {
    try {
      this.options.onHidden?.(kind);
    } catch {
      // A throwing hook must never break the window lifecycle.
    }
  }

  private destroyWindow(
    kind: WindowKind,
    options: { notifyHidden?: boolean } = {},
  ): void {
    this.idle.cancel(kind);
    const window = this.windows.get(kind);
    if (!window) {
      return;
    }
    this.windows.delete(kind);
    if (options.notifyHidden) {
      this.runHiddenHook(kind);
    }
    if (!window.isDestroyed()) {
      try {
        window.destroy();
      } catch {
        // A window already torn down by Electron must not break the pool.
      }
    }
  }

  private notify(kind: WindowKind, window: WindowLike, visible: boolean): void {
    try {
      window.webContents.send("window:visibility", { kind, visible });
    } catch {
      // A renderer that is not ready yet must not break window lifecycle.
    }
  }
}
