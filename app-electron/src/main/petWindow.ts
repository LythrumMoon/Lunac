/**
 * Transparent click-through desktop pet window (EM-17).
 *
 * Loads the existing `pet/host.html` + Live2D directly in an Electron
 * BrowserWindow. No WebView2: the same window works on Windows and Linux.
 *
 * The Electron dependency is injected through `PetWindowFactory`, so the pure
 * options/position/controller logic is unit-testable without a display.
 */

import fs from "node:fs";
import path from "node:path";

import type { BrowserWindowConstructorOptions } from "electron";

export interface PetWindowConfig {
  winW?: number;
  winH?: number;
  clickThrough?: boolean;
  topmost?: boolean;
  visible?: boolean;
  offsetX?: number;
  offsetY?: number;
}

export interface PetWindowBounds {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface WorkArea {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface PetWindowLike {
  loadFile(file: string): Promise<void> | void;
  show(): void;
  hide(): void;
  destroy(): void;
  isDestroyed(): boolean;
  isVisible(): boolean;
  setIgnoreMouseEvents(ignore: boolean, options?: { forward?: boolean }): void;
  setAlwaysOnTop(alwaysOnTop: boolean): void;
  setBounds(bounds: PetWindowBounds): void;
  on(event: "closed", listener: () => void): void;
}

export type PetWindowFactory = (
  options: BrowserWindowConstructorOptions,
) => PetWindowLike;

export const PET_WINDOW_MARGIN = 24;

export function positionPetWindow(
  config: PetWindowConfig,
  workArea: WorkArea,
): PetWindowBounds {
  const width = Math.max(80, config.winW ?? 320);
  const height = Math.max(80, config.winH ?? 510);
  return {
    x: Math.round(
      workArea.x + workArea.width - width - PET_WINDOW_MARGIN + (config.offsetX ?? 0),
    ),
    y: Math.round(
      workArea.y + workArea.height - height - PET_WINDOW_MARGIN + (config.offsetY ?? 0),
    ),
    width,
    height,
  };
}

export function petWindowOptions(
  config: PetWindowConfig,
  preload: string,
  bounds: PetWindowBounds,
): BrowserWindowConstructorOptions {
  return {
    ...bounds,
    show: false,
    frame: false,
    transparent: true,
    backgroundColor: "#00000000",
    resizable: false,
    hasShadow: false,
    skipTaskbar: true,
    alwaysOnTop: config.topmost !== false,
    focusable: config.clickThrough !== true,
    webPreferences: {
      preload,
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: false,
      backgroundThrottling: false,
    },
  };
}

export function resolvePetHostPath(
  appPath: string,
  resourcesPath = "",
  exists: (candidate: string) => boolean = fs.existsSync,
): string | null {
  const candidates = [
    path.resolve(appPath, "../resource-hub/pet/host.html"),
    path.resolve(appPath, "../crates/lunac-core/src/pet/host.html"),
    path.resolve(appPath, "../pet/host.html"),
    path.resolve(appPath, "pet/host.html"),
    resourcesPath ? path.join(resourcesPath, "pet", "host.html") : "",
  ].filter(Boolean);
  return candidates.find((candidate) => exists(candidate)) ?? null;
}

export interface PetWindowControllerOptions {
  createWindow: PetWindowFactory;
  hostPath: string;
  preload: string;
  workArea: WorkArea;
  initialConfig?: PetWindowConfig;
  onClosed?: () => void;
}

/**
 * Owns one pet BrowserWindow. Click-through is applied with
 * `setIgnoreMouseEvents(true, { forward: true })`; the Pet Console is the only
 * place that can turn it off, which is why the pet itself never needs a click.
 */
export class PetWindowController {
  private readonly createWindow: PetWindowFactory;
  private readonly hostPath: string;
  private readonly preload: string;
  private readonly workArea: WorkArea;
  private readonly onClosed?: () => void;
  private window: PetWindowLike | null = null;
  private config: PetWindowConfig;

  constructor(options: PetWindowControllerOptions) {
    this.createWindow = options.createWindow;
    this.hostPath = options.hostPath;
    this.preload = options.preload;
    this.workArea = options.workArea;
    this.onClosed = options.onClosed;
    this.config = { ...options.initialConfig };
  }

  get isOpen(): boolean {
    return this.window !== null && !this.window.isDestroyed();
  }

  get currentConfig(): PetWindowConfig {
    return { ...this.config };
  }

  open(): PetWindowLike {
    if (this.window && !this.window.isDestroyed()) {
      if (this.config.visible !== false && !this.window.isVisible()) {
        this.window.show();
      }
      return this.window;
    }
    const bounds = positionPetWindow(this.config, this.workArea);
    const window = this.createWindow(petWindowOptions(this.config, this.preload, bounds));
    window.loadFile(this.hostPath);
    window.on("closed", () => {
      this.window = null;
      this.onClosed?.();
    });
    this.applyInteraction(window);
    this.window = window;
    if (this.config.visible !== false) {
      window.show();
    }
    return window;
  }

  close(): void {
    const window = this.window;
    this.window = null;
    if (window && !window.isDestroyed()) {
      window.destroy();
    }
  }

  toggle(): void {
    if (this.isOpen) {
      this.close();
    } else {
      this.open();
    }
  }

  updateConfig(patch: PetWindowConfig): PetWindowConfig {
    this.config = { ...this.config, ...patch };
    const window = this.window;
    if (window && !window.isDestroyed()) {
      window.setBounds(positionPetWindow(this.config, this.workArea));
      window.setAlwaysOnTop(this.config.topmost !== false);
      this.applyInteraction(window);
      if (this.config.visible === false) {
        window.hide();
      } else {
        window.show();
      }
    }
    return this.currentConfig;
  }

  private applyInteraction(window: PetWindowLike): void {
    const clickThrough = this.config.clickThrough === true;
    window.setIgnoreMouseEvents(clickThrough, { forward: true });
  }
}
