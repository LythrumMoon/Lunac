import { describe, expect, it, vi } from "vitest";

import type { BrowserWindowConstructorOptions } from "electron";

import {
  PET_WINDOW_MARGIN,
  PetWindowController,
  adaptPetBrowserWindow,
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
  reloaded = 0;
  reloadGone: ((event: unknown, details?: { reason?: string }) => void) | null = null;
  webContents = {
    on: (event: "render-process-gone", listener: (event: unknown, details?: { reason?: string }) => void) => {
      if (event === "render-process-gone") {
        this.reloadGone = listener;
      }
    },
    reload: () => {
      this.reloaded += 1;
    },
  };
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
  getBounds(): { x: number; y: number; width: number; height: number } {
    return (
      this.bounds.at(-1) ?? {
        x: Number(this.options.x ?? 0),
        y: Number(this.options.y ?? 0),
        width: Number(this.options.width ?? 320),
        height: Number(this.options.height ?? 510),
      }
    );
  }
  on(_event: "closed", listener: () => void): void {
    this.closedListener = listener;
  }
  reload(): void {
    this.reloaded += 1;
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
    expect(window.shown).toBe(3);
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

  it("pushes incremental transforms and params without a model reload", () => {
    const { controller } = makeController();
    const window = controller.open(petUrl) as unknown as FakeWindow;
    window.scripts.length = 0;
    expect(controller.setTransform({ scale: 1.4, rotation: 8, offsetX: 12, offsetY: -6 })).toBe(
      true,
    );
    const transformCode = window.scripts.at(-1) ?? "";
    expect(transformCode).toContain("__lunacPetApplyIncremental");
    expect(transformCode).toContain('"setTransform"');
    expect(transformCode).toContain('"scale":1.4');
    expect(transformCode).not.toContain("loadModel");

    expect(controller.setParam({ ParamAngleX: 0.5 })).toBe(true);
    const paramCode = window.scripts.at(-1) ?? "";
    expect(paramCode).toContain('"setParam"');
    expect(paramCode).toContain('"ParamAngleX":0.5');

    expect(controller.updateHotkeys([{ id: "h1", combo: "Ctrl+1" }])).toBe(true);
    expect(window.scripts.at(-1) ?? "").toContain('"updateHotkeys"');
    expect(controller.updateMotions([{ file: "a.motion3.json" }])).toBe(true);
    expect(window.scripts.at(-1) ?? "").toContain('"updateMotions"');
  });

  it("yields click-through while Alt is held and restores it on release", () => {
    const { controller } = makeController();
    const window = controller.open(petUrl) as unknown as FakeWindow;
    controller.updateConfig({ clickThrough: true });
    window.ignoreCalls.length = 0;
    controller.handleHostEvent({ type: "alt-down" });
    expect(window.ignoreCalls.at(-1)).toEqual({ ignore: false, forward: true });
    controller.handleHostEvent({ type: "context-menu" });
    controller.handleHostEvent({ type: "alt-up" });
    expect(window.ignoreCalls.at(-1)).toEqual({ ignore: true, forward: true });
  });

  it("moves / resizes the window from page drags and commits bounds", () => {
    const actions: Array<{ type: string; bounds?: unknown }> = [];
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
      onHostAction: (action) => {
        actions.push({ type: action.type, bounds: action.bounds });
      },
    });
    const window = controller.open(petUrl) as unknown as FakeWindow;
    controller.handleHostEvent({ type: "drag-move", dx: 30, dy: -20 });
    const moved = window.bounds.at(-1);
    expect(moved?.x).toBe(workArea.width - 320 - PET_WINDOW_MARGIN + 30);
    controller.handleHostEvent({ type: "resize-move", dw: 40, dh: 25 });
    const resized = window.bounds.at(-1);
    expect(resized?.width).toBe(360);
    expect(resized?.height).toBe(535);
    controller.handleHostEvent({ type: "bounds-commit" });
    expect(actions.at(-1)?.type).toBe("bounds-commit");
    expect(controller.currentConfig.winW).toBe(360);
  });

  it("grows upward for a bubble and shrinks back to the base height when it clears", () => {
    vi.useFakeTimers();
    try {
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
    const base = window.getBounds();
    const baseBottom = base.y + base.height;

    controller.handleHostEvent({ type: "pet-bubble-resize", bubbleHeight: 100 });
    // Batch A：气泡高度现在防抖 80ms 才变动窗口，同步断言前先把定时器走完。
    vi.advanceTimersByTime(120);
    const expanded = window.getBounds();
    expect(expanded.height).toBe(510 + 100 + 8);
    expect(expanded.y + expanded.height).toBe(baseBottom);
    // 气泡长高不得回写配置里的基准高 / 基准 y。
    expect(controller.currentConfig.winH).toBe(510);
    expect(controller.currentConfig.winY).toBeUndefined();

    controller.handleHostEvent({ type: "pet-bubble-resize", bubbleHeight: 0 });
    vi.advanceTimersByTime(120);
    const collapsed = window.getBounds();
    expect(collapsed.height).toBe(510);
    expect(collapsed.y).toBe(base.y);
    expect(collapsed.y + collapsed.height).toBe(baseBottom);
    } finally {
      vi.useRealTimers();
    }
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

  it("pushes the current config when the page sends its ready handshake", () => {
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
    controller.updateConfig({ model: "D:/models/x/x.model3.json", scale: 1.25 });
    window.scripts.length = 0;
    controller.handleHostEvent({ type: "ready" });
    const code = window.scripts.at(-1) ?? "";
    expect(code).toContain("__lunacPetApplyConfig");
    expect(code).toContain('"model":"D:/models/x/x.model3.json"');
    expect(code).toContain('"scale":1.25');
  });

  it("adapts a BrowserWindow so executeJavaScript and did-finish-load reach webContents", () => {    const executed: string[] = [];
    const onceListeners: Array<() => void> = [];
    const fakeBrowserWindow = {
      loadFile: vi.fn(),
      loadURL: vi.fn(),
      webContents: {
        executeJavaScript: (code: string) => {
          executed.push(code);
          return Promise.resolve(true);
        },
        once: (event: string, listener: () => void) => {
          if (event === "did-finish-load") {
            onceListeners.push(listener);
          }
        },
      },
      show: vi.fn(),
      hide: vi.fn(),
      destroy: vi.fn(),
      isDestroyed: () => false,
      isVisible: () => true,
      setIgnoreMouseEvents: vi.fn(),
      setAlwaysOnTop: vi.fn(),
      setBounds: vi.fn(),
      on: vi.fn(),
      once: vi.fn(),
      focus: vi.fn(),
    };
    const window = adaptPetBrowserWindow(fakeBrowserWindow as never) as unknown as PetWindowLike;
    expect(typeof window.executeJavaScript).toBe("function");
    void window.executeJavaScript?.("1+1");
    expect(executed).toEqual(["1+1"]);
    let loaded = 0;
    window.once?.("did-finish-load", () => {
      loaded += 1;
    });
    expect(onceListeners).toHaveLength(1);
    onceListeners[0]();
    expect(loaded).toBe(1);
  });

  it("rebinds the model after the window comes back from hidden (empty canvas fix)", () => {
    vi.useFakeTimers();
    try {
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
      controller.updateConfig({ model: "D:/models/x/x.model3.json", scale: 1.25 });

      // Hidden, then shown again: the canvas was blank until the rebind push.
      controller.updateConfig({ visible: false });
      window.scripts.length = 0;
      controller.updateConfig({ visible: true });
      vi.advanceTimersByTime(PetWindowController.REBIND_DEBOUNCE_MS + 10);
      expect(window.scripts.at(-1)).toContain("__lunacPetRebind");
    } finally {
      vi.useRealTimers();
    }
  });

  it("debounces repeated shows into one rebind push", () => {
    vi.useFakeTimers();
    try {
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
      window.scripts.length = 0;
      controller.rebindAfterShow();
      controller.rebindAfterShow();
      controller.rebindAfterShow();
      vi.advanceTimersByTime(PetWindowController.REBIND_DEBOUNCE_MS + 10);
      const rebinds = window.scripts.filter((code) => code.includes("__lunacPetRebind"));
      expect(rebinds).toHaveLength(1);
      controller.close();
    } finally {
      vi.useRealTimers();
    }
  });

  // Batch 13：新建窗口只靠 `did-finish-load` + `ready` 握手推配置，刚创建时
  // 再补一发重绑定会打断首次 `applyModel`（双次重挂 → 黑色剪影）。
  it("does not rebind the model while a brand new window is still mounting", () => {
    vi.useFakeTimers();
    try {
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
        initialConfig: { visible: true, model: "D:/models/x/x.model3.json" },
      });
      const window = controller.open(petUrl) as unknown as FakeWindow;
      vi.advanceTimersByTime(PetWindowController.REBIND_DEBOUNCE_MS + 50);
      expect(window.scripts.some((code) => code.includes("__lunacPetRebind"))).toBe(false);
      // The window is still shown, and the config push path is untouched.
      window.scripts.length = 0;
      expect(controller.pushConfig()).toBe(true);
      expect(window.scripts.at(-1)).toContain("__lunacPetApplyConfig");
      controller.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("still rebinds when an already-open hidden window is shown again", () => {
    vi.useFakeTimers();
    try {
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
        initialConfig: { visible: true, model: "D:/models/x/x.model3.json" },
      });
      const window = controller.open(petUrl) as unknown as FakeWindow;
      controller.updateConfig({ visible: false });
      window.scripts.length = 0;
      // Re-showing the SAME window is the hidden → shown path and must rebind.
      controller.updateConfig({ visible: true });
      vi.advanceTimersByTime(PetWindowController.REBIND_DEBOUNCE_MS + 10);
      expect(window.scripts.some((code) => code.includes("__lunacPetRebind"))).toBe(true);
      controller.close();
    } finally {
      vi.useRealTimers();
    }
  });

  // Batch 13：进入 pet-console 时按「上次可见 + 有形象」把显示窗拉起来。这段
  // 判断读的就是控制器的 currentConfig / isOpen 契约，这里锁住它。
  it("reports the stored look and visibility the console auto-open relies on", () => {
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
      initialConfig: { clickThrough: false, topmost: true, visible: true },
    });
    expect(controller.isOpen).toBe(false);
    expect(controller.currentConfig.visible).not.toBe(false);
    // No model / image yet: nothing to show, the console must not pop a window.
    expect((controller.currentConfig.model ?? "").trim()).toBe("");

    controller.updateConfig({ model: "D:/models/x/x.model3.json" });
    expect(controller.currentConfig.model).toBe("D:/models/x/x.model3.json");
    expect(controller.isOpen).toBe(false);

    controller.open();
    expect(controller.isOpen).toBe(true);
    controller.updateConfig({ visible: false });
    expect(controller.currentConfig.visible).toBe(false);
    // A hidden-but-desired config stays closed; flipping visible back opens it.
    controller.updateConfig({ visible: true });
    expect(controller.isOpen).toBe(true);
    controller.close();
    expect(controller.isOpen).toBe(false);
  });

  // 聚焦其他应用时 Windows 会杀掉桌宠的渲染进程（killed / 0x40010004）。
  // 崩溃监护必须在重载后让计数窗口过期，否则两次偶发崩溃之后就再也不恢复。
  it("reloads after render-process-gone and resets the crash budget once the page stays healthy", () => {
    vi.useFakeTimers();
    try {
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
        initialConfig: { visible: true, model: "D:/models/x/x.model3.json" },
      });
      const window = controller.open(petUrl) as unknown as FakeWindow;
      expect(window.reloadGone).not.toBeNull();

      window.reloadGone?.({}, { reason: "killed" });
      vi.advanceTimersByTime(600);
      expect(window.reloaded).toBe(1);

      // 1 分钟后计数清零：再崩两次仍然能得到重载（以前预算用光就永久失效）。
      vi.advanceTimersByTime(61_000);
      window.reloadGone?.({}, { reason: "killed" });
      vi.advanceTimersByTime(600);
      expect(window.reloaded).toBe(2);
      window.reloadGone?.({}, { reason: "killed" });
      vi.advanceTimersByTime(600);
      expect(window.reloaded).toBe(3);
      controller.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("rebuilds the display window with the last URL when reload after a crash throws", () => {
    vi.useFakeTimers();
    try {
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
        initialConfig: { visible: true, model: "D:/models/x/x.model3.json", topmost: true },
      });
      const first = controller.open(petUrl) as unknown as FakeWindow;
      first.reload = () => {
        throw new Error("renderer gone");
      };
      first.webContents.reload = () => {
        throw new Error("renderer gone");
      };
      first.reloadGone?.({}, { reason: "killed" });
      vi.advanceTimersByTime(600);
      expect(windows).toHaveLength(2);
      const rebuilt = windows[1];
      expect(rebuilt.urls).toEqual([petUrl]);
      expect(rebuilt.shown).toBeGreaterThan(0);
      expect(controller.isOpen).toBe(true);
      expect(controller.currentConfig.model).toBe("D:/models/x/x.model3.json");
      controller.close();
    } finally {
      vi.useRealTimers();
    }
  });
});
