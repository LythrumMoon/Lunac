import { describe, expect, it } from "vitest";

import {
  CHAT_WINDOW_SIZE,
  MUSIC_WINDOW_SIZE,
  WindowPool,
  clampChatWindowSize,
  windowOptions,
  type WindowKind,
  type WindowLike,
} from "../src/main/windowPool";

class FakeWindow implements WindowLike {
  visible = false;
  destroyed = false;
  showCount = 0;
  hideCount = 0;
  focusCount = 0;
  readonly sent: unknown[] = [];
  private closeListener: ((event: { preventDefault(): void }) => void) | null = null;

  show(): void {
    this.visible = true;
    this.showCount += 1;
  }

  hide(): void {
    this.visible = false;
    this.hideCount += 1;
  }

  focus(): void {
    this.focusCount += 1;
  }

  isDestroyed(): boolean {
    return this.destroyed;
  }

  destroy(): void {
    this.destroyed = true;
    this.visible = false;
  }

  isVisible(): boolean {
    return this.visible;
  }

  on(_event: "close", listener: (event: { preventDefault(): void }) => void): void {
    this.closeListener = listener;
  }

  webContents = {
    send: (_channel: string, payload: unknown): void => {
      this.sent.push(payload);
    },
  };

  requestClose(): void {
    this.closeListener?.({ preventDefault: () => undefined });
  }
}

describe("WindowPool", () => {
  it("reuses a hidden window instead of recreating it", () => {
    const created: FakeWindow[] = [];
    const pool = new WindowPool({
      isQuitting: () => false,
      createWindow: () => {
        const window = new FakeWindow();
        created.push(window);
        return window;
      },
    });

    const first = pool.open("launcher") as unknown as FakeWindow;
    const second = pool.open("launcher") as unknown as FakeWindow;
    expect(second).toBe(first);
    expect(created).toHaveLength(1);
    expect(first.showCount).toBe(2);
    expect(first.focusCount).toBe(2);

    pool.hide("launcher");
    expect(first.visible).toBe(false);
    expect(first.sent).toContainEqual({ kind: "launcher", visible: false });

    const third = pool.open("launcher");
    expect(third).toBe(first);
    expect(first.visible).toBe(true);
    expect(created).toHaveLength(1);
  });

  it("hide-on-close never destroys until quit", () => {
    const window = new FakeWindow();
    const pool = new WindowPool({
      isQuitting: () => false,
      createWindow: () => window,
    });
    pool.open("chat");
    window.requestClose();
    expect(window.destroyed).toBe(false);
    expect(window.visible).toBe(false);
    expect(window.sent).toContainEqual({ kind: "chat", visible: false });
  });

  it("destroys every pooled window only when quitting", () => {
    const windows: FakeWindow[] = [];
    const pool = new WindowPool({
      isQuitting: () => true,
      createWindow: () => {
        const window = new FakeWindow();
        windows.push(window);
        return window;
      },
    });
    pool.open("launcher");
    pool.open("chat");
    pool.open("plugin:music");
    pool.destroyAll();
    expect(windows).toHaveLength(3);
    expect(windows.every((window) => window.destroyed)).toBe(true);
    expect(pool.has("chat")).toBe(false);
  });

  it("toggles the same window between visible and hidden", () => {
    const window = new FakeWindow();
    const pool = new WindowPool({ isQuitting: () => false, createWindow: () => window });
    pool.toggle("settings");
    expect(window.visible).toBe(true);
    pool.toggle("settings");
    expect(window.visible).toBe(false);
    pool.toggle("settings");
    expect(window.visible).toBe(true);
  });

  it("opens the pet-console window as a standard non-transparent frameless window", () => {
    const windows: FakeWindow[] = [];
    const pool = new WindowPool({
      isQuitting: () => false,
      createWindow: (kind) => {
        expect(kind).toBe("pet-console");
        const window = new FakeWindow();
        windows.push(window);
        return window;
      },
    });
    pool.open("pet-console");
    expect(windows).toHaveLength(1);
    expect(windows[0].visible).toBe(true);
    expect(pool.has("pet-console")).toBe(true);

    const console_ = windowOptions("pet-console", "preload.js");
    expect(console_.width).toBe(960);
    expect(console_.height).toBe(680);
    expect(console_.transparent).toBe(false);
    expect(console_.frame).toBe(false);
    expect(console_.roundedCorners).toBe(true);
    expect(console_.backgroundColor).toBe("#1A1B1E");
    expect(console_.webPreferences?.additionalArguments).toContain(
      "--lunac-window-kind=pet-console",
    );
  });

  it("uses transparent frameless chrome only for launcher and pet", () => {
    const launcher = windowOptions("launcher", "preload.js");
    const pet = windowOptions("pet", "preload.js");
    const chat = windowOptions("chat", "preload.js");
    const plugin = windowOptions("plugin:music" as WindowKind, "preload.js");

    expect(launcher.transparent).toBe(true);
    expect(pet.transparent).toBe(true);
    expect(chat.transparent).toBe(false);
    expect(plugin.transparent).toBe(false);
    expect(launcher.frame).toBe(false);
    expect(chat.frame).toBe(false);
    expect(launcher.roundedCorners).toBe(false);
    expect(chat.roundedCorners).toBe(true);
    expect(chat.webPreferences?.contextIsolation).toBe(true);
    expect(chat.webPreferences?.nodeIntegration).toBe(false);
    expect(chat.webPreferences?.preload).toBe("preload.js");
  });

  it("keeps the native DWM shadow off transparent windows only", () => {
    // A transparent frameless window that asks for a native shadow intermittently
    // paints a dark DWM backing rectangle over the launcher's mascot strip.
    expect(windowOptions("launcher", "preload.js").hasShadow).toBe(false);
    expect(windowOptions("pet", "preload.js").hasShadow).toBe(false);
    expect(windowOptions("chat", "preload.js").hasShadow).toBe(true);
  });

  it("uses the v2 2000x1150 chat size and clamps to 92% of the work area", () => {
    const chat = windowOptions("chat", "preload.js");
    expect(chat.width).toBe(2000);
    expect(chat.height).toBe(1150);
    expect(CHAT_WINDOW_SIZE).toEqual({ width: 2000, height: 1150 });
    expect(clampChatWindowSize(CHAT_WINDOW_SIZE, { width: 3840, height: 2160 })).toEqual({
      width: 2000,
      height: 1150,
    });
    expect(clampChatWindowSize(CHAT_WINDOW_SIZE, { width: 1920, height: 1040 })).toEqual({
      width: 1766,
      height: 956,
    });
  });

  it("opens the music window at the 1800x1000 default size", () => {
    const music = windowOptions("music", "preload.js");
    expect(MUSIC_WINDOW_SIZE).toEqual({ width: 1800, height: 1000 });
    expect(music.width).toBe(1800);
    expect(music.height).toBe(1000);
    expect(music.transparent).toBe(false);
    expect(music.resizable).toBe(true);
  });
});
