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
  urls: string[] = [];
  scripts: string[] = [];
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
  loadURL(url: string): void {
    this.urls.push(url);
  }
  executeJavaScript(code: string): Promise<unknown> {
    this.scripts.push(code);
    return Promise.resolve(true);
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
      (candidate) => candidate.replace(/\\/g, "/").endsWith("crates/lunac-core/src/pet/host.html"),
    );
    expect(rustHost).toContain("lunac-core");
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

  it("recalculates the open window bounds when the work area changes", () => {
    const windows: FakeWindow[] = [];
    const controller = new PetWindowController({
      createWindow: (options) => {
        const window = new FakeWindow(options);
        windows.push(window);
        return window;
      },
      hostPath: "host.html",
      preload: "preload.js",
      workArea,
      initialConfig: { winW: 320, winH: 510 },
    });
    const window = controller.open() as unknown as FakeWindow;
    controller.setWorkArea({ x: 0, y: 0, width: 1280, height: 720 });
    expect(window.bounds.at(-1)).toEqual({
      x: 1280 - 320 - PET_WINDOW_MARGIN,
      y: 720 - 510 - PET_WINDOW_MARGIN,
      width: 320,
      height: 510,
    });

    controller.close();
    // A closed (destroyed) window is never touched again.
    controller.setWorkArea(workArea);
    expect(window.bounds).toHaveLength(1);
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

describe("PetWindowController loadURL mode", () => {
  const petUrl = "http://127.0.0.1:41234/api/pet/host.html?token=abc123";

  function makeController() {
    const windows: FakeWindow[] = [];
    const configured: PetWindowLike[] = [];
    const controller = new PetWindowController({
      createWindow: (options) => {
        const window = new FakeWindow(options);
        windows.push(window);
        return window;
      },
      configureWindow: (window) => configured.push(window),
      hostPath: "D:/app/pet/host.html",
      preload: "preload.js",
      workArea,
      initialConfig: { winW: 320, winH: 510 },
    });
    return { controller, windows, configured };
  }

  it("loads the daemon-served URL instead of the local file", () => {
    const { controller, windows, configured } = makeController();
    const window = controller.open(petUrl) as unknown as FakeWindow;
    expect(windows).toHaveLength(1);
    expect(window.urls).toEqual([petUrl]);
    expect(window.loaded).toEqual([]);
    expect(configured).toEqual([window]);
  });

  it("reloads an already-open window only when the URL changes", () => {
    const { controller, windows } = makeController();
    const window = controller.open("http://127.0.0.1:1/one") as unknown as FakeWindow;
    void controller.open("http://127.0.0.1:1/two");
    expect(window.urls).toEqual(["http://127.0.0.1:1/one", "http://127.0.0.1:1/two"]);
    void controller.open("http://127.0.0.1:1/two");
    expect(windows).toHaveLength(1);
    expect(window.urls).toHaveLength(2);
  });

  it("falls back to loadFile when the window has no loadURL", () => {
    const windows: FakeWindow[] = [];
    const controller = new PetWindowController({
      createWindow: (options) => {
        const window = new FakeWindow(options);
        // A minimal window object without loadURL must still work.
        Object.defineProperty(window, "loadURL", { value: undefined });
        windows.push(window);
        return window;
      },
      hostPath: "D:/app/pet/host.html",
      preload: "preload.js",
      workArea,
    });
    controller.open(petUrl);
    expect(windows[0].loaded).toEqual(["D:/app/pet/host.html"]);
    expect(windows[0].urls).toEqual([]);
  });

  it("updateConfig pushes the merged config into the page", () => {
    const { controller } = makeController();
    const window = controller.open(petUrl) as unknown as FakeWindow;
    const config = controller.updateConfig({ clickThrough: true, model: "shizuku" });
    expect(config.model).toBe("shizuku");
    expect(controller.pushConfig()).toBe(true);
    const code = window.scripts.at(-1) ?? "";
    expect(code).toContain("__lunacPetApplyConfig");
    expect(code).toContain('"model":"shizuku"');
    expect(code).toContain('"clickThrough":true');
    expect(window.ignoreCalls.at(-1)).toEqual({ ignore: true, forward: true });
    expect(window.bounds.at(-1)?.width).toBe(320);
    expect(window.bounds.at(-1)?.height).toBe(510);
  });

  it("keeps scale, rotation and params when pushing live transforms", () => {
    const { controller } = makeController();
    const window = controller.open(petUrl) as unknown as FakeWindow;
    const merged = controller.updateConfig({
      model: "shizuku",
      scale: 1.5,
      rotation: -12,
      params: { ParamAngleX: 0.4, ParamMouthOpenY: -1 },
    });
    expect(merged.scale).toBe(1.5);
    expect(merged.rotation).toBe(-12);
    expect(merged.params).toEqual({ ParamAngleX: 0.4, ParamMouthOpenY: -1 });

    expect(controller.pushConfig()).toBe(true);
    const code = window.scripts.at(-1) ?? "";
    expect(code).toContain('"scale":1.5');
    expect(code).toContain('"rotation":-12');
    expect(code).toContain('"params":{"ParamAngleX":0.4,"ParamMouthOpenY":-1}');
    // Parameters are dispatched one by one so the page can apply them in place.
    expect(code).toContain("__lunacPetDispatchMessage");
    expect(code).toContain('type:"pin-param"');
    expect(code).toContain("param:k");
  });

  it("reports false when there is no live page to push into", () => {
    const { controller } = makeController();
    expect(controller.pushConfig()).toBe(false);
    controller.open(petUrl);
    controller.close();
    expect(controller.pushConfig()).toBe(false);
  });
});

describe("PetWindowController chatbar bridge", () => {
  const petUrl = "http://127.0.0.1:41234/api/pet/host.html?token=abc123";

  it("opens the chatbar, accepts mouse input and restores click-through", () => {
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
      initialConfig: { winW: 320, winH: 510, clickThrough: true },
    });
    const window = controller.open(petUrl) as unknown as FakeWindow;
    expect(window.ignoreCalls.at(-1)).toEqual({ ignore: true, forward: true });

    expect(controller.openChat()).toBe(true);
    expect(window.ignoreCalls.at(-1)).toEqual({ ignore: false, forward: true });
    expect(window.scripts.at(-1)).toContain("chat-open");

    controller.handleHostEvent({ type: "chat-close" });
    expect(window.ignoreCalls.at(-1)).toEqual({ ignore: true, forward: true });
  });

  it("forwards pet chat text and stop to the page bridge", () => {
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
    });
    const window = controller.open(petUrl) as unknown as FakeWindow;
    controller.handleHostEvent({ type: "pet-chat", text: "陪我说说话" });
    expect(window.scripts.at(-1)).toContain("__lunacPetAgentChat");
    expect(window.scripts.at(-1)).toContain("陪我说说话");
    expect(windows).toHaveLength(1);

    controller.handleHostEvent({ type: "pet-chat-stop" });
    expect(window.scripts.at(-1)).toContain("__lunacPetAgentStop");
    controller.close();
    expect(controller.openChat()).toBe(false);
    expect(controller.agentChat("x")).toBe(false);
  });
});
