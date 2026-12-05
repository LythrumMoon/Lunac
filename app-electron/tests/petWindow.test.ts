import { describe, expect, it, vi } from "vitest";

import type { BrowserWindowConstructorOptions } from "electron";

import {
  PET_WINDOW_MARGIN,
  PetWindowController,
  petWindowOptions,
  positionPetWindow,
  resolvePetHostPath,
  type PetWindowLike,
} from "../src/main/petWindow";

class FakeWindow implements PetWindowLike {
  loaded: string[] = [];
  shown = 0;
  hidden = 0;
  destroyed = false;
  ignoreCalls: Array<{ ignore: boolean; forward?: boolean }> = [];
  alwaysOnTop: boolean[] = [];
  bounds: Array<{ x: number; y: number; width: number; height: number }> = [];
  closedListener: (() => void) | null = null;

  constructor(readonly options: BrowserWindowConstructorOptions) {}

  loadFile(file: string): void {
    this.loaded.push(file);
  }
  show(): void {
    this.shown += 1;
  }
  hide(): void {
    this.hidden += 1;
  }
  destroy(): void {
    this.destroyed = true;
  }
  isDestroyed(): boolean {
    return this.destroyed;
  }
  isVisible(): boolean {
    return this.shown > this.hidden;
  }
  setIgnoreMouseEvents(ignore: boolean, options?: { forward?: boolean }): void {
    this.ignoreCalls.push({ ignore, forward: options?.forward });
  }
  setAlwaysOnTop(value: boolean): void {
    this.alwaysOnTop.push(value);
  }
  setBounds(bounds: { x: number; y: number; width: number; height: number }): void {
    this.bounds.push(bounds);
  }
  on(_event: "closed", listener: () => void): void {
    this.closedListener = listener;
  }
}

const workArea = { x: 0, y: 0, width: 1920, height: 1080 };

describe("pet window geometry", () => {
  it("places the pet at the bottom-right of the work area", () => {
    expect(positionPetWindow({ winW: 320, winH: 510 }, workArea)).toEqual({
      x: 1920 - 320 - PET_WINDOW_MARGIN,
      y: 1080 - 510 - PET_WINDOW_MARGIN,
      width: 320,
      height: 510,
    });
    expect(positionPetWindow({ winW: 320, winH: 510, offsetX: 10, offsetY: -5 }, workArea)).toEqual({
      x: 1576 + 10,
      y: 546 - 5,
      width: 320,
      height: 510,
    });
  });

  it("builds a transparent click-through-safe BrowserWindow", () => {
    const bounds = positionPetWindow({ winW: 320, winH: 510 }, workArea);
    const options = petWindowOptions({ winW: 320, winH: 510, clickThrough: true }, "preload.js", bounds);
    expect(options.transparent).toBe(true);
    expect(options.frame).toBe(false);
    expect(options.skipTaskbar).toBe(true);
    expect(options.hasShadow).toBe(false);
    expect(options.focusable).toBe(false);
    expect(options.webPreferences?.contextIsolation).toBe(true);
    expect(options.webPreferences?.nodeIntegration).toBe(false);
    expect(options.webPreferences?.preload).toBe("preload.js");
  });

  it("resolves the bundled host.html from known locations", () => {
    const exists = vi.fn((candidate: string) =>
      candidate.replace(/\\/g, "/").includes("resource-hub/pet/host.html"),
    );
    const found = resolvePetHostPath("D:/app/app-electron", "D:/app/resources", exists);
    expect(found).toContain("resource-hub");
    expect(found).toContain("host.html");
    expect(resolvePetHostPath("D:/app", "", () => false)).toBeNull();
    const rustHost = resolvePetHostPath(
      "D:/app/app-electron",
      "",
      (candidate) => candidate.replace(/\\/g, "/").endsWith("app-flutter/rust/src/pet/host.html"),
    );
    expect(rustHost).toContain("app-flutter");
    expect(rustHost).toContain("host.html");
  });
});

describe("PetWindowController", () => {
  it("opens once, applies click-through, moves and closes", () => {
    const windows: FakeWindow[] = [];
    const controller = new PetWindowController({
      createWindow: (options) => {
        const window = new FakeWindow(options);
        windows.push(window);
        return window;
      },
      hostPath: "D:/app/pet/host.html",
      preload: "preload.js",
      workArea,
      initialConfig: { winW: 320, winH: 510, clickThrough: false },
    });

    const window = controller.open() as unknown as FakeWindow;
    expect(windows).toHaveLength(1);
    expect(window.loaded).toEqual(["D:/app/pet/host.html"]);
    expect(window.shown).toBe(1);
    expect(window.ignoreCalls[0]).toEqual({ ignore: false, forward: true });
    expect(controller.isOpen).toBe(true);

    expect(controller.open()).toBe(window);
    expect(windows).toHaveLength(1);

    const updated = controller.updateConfig({ winW: 480, clickThrough: true, visible: false });
    expect(updated.winW).toBe(480);
    expect(window.bounds.at(-1)?.width).toBe(480);
    expect(window.ignoreCalls.at(-1)).toEqual({ ignore: true, forward: true });
    expect(window.hidden).toBe(1);
    expect(window.alwaysOnTop.at(-1)).toBe(true);

    controller.updateConfig({ visible: true, clickThrough: false });
    expect(window.shown).toBe(2);
    expect(window.ignoreCalls.at(-1)?.ignore).toBe(false);

    controller.close();
    expect(window.destroyed).toBe(true);
    expect(controller.isOpen).toBe(false);
  });

  it("toggles the pet window and reports closed events", () => {
    const windows: FakeWindow[] = [];
    const onClosed = vi.fn();
    const controller = new PetWindowController({
      createWindow: (options) => {
        const window = new FakeWindow(options);
        windows.push(window);
        return window;
      },
      hostPath: "host.html",
      preload: "preload.js",
      workArea,
      onClosed,
    });
    controller.toggle();
    expect(controller.isOpen).toBe(true);
    windows[0].closedListener?.();
    expect(controller.isOpen).toBe(false);
    expect(onClosed).toHaveBeenCalledTimes(1);
    controller.toggle();
    expect(windows).toHaveLength(2);
  });
});
