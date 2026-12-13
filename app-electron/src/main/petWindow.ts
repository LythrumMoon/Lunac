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
  /** Live2D model name forwarded to `pet/host.html`. */
  model?: string;
  /** Static image the host page falls back to when no Live2D model is set. */
  image?: string;
  /** Live2D uniform scale (0.4–8); applied in place on the live window. */
  scale?: number;
  /** Live2D model rotation in degrees (-180–180). */
  rotation?: number;
  /** Live2D parameters to write once (`{ ParamMouthOpenY: 0.8 }`). */
  params?: Record<string, number>;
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
  /**
   * Loads the daemon-served pet host page
   * (`http://127.0.0.1:<port>/api/pet/host.html?token=...`). Optional so a
   * minimal fake / older window object stays valid; the controller falls back
   * to `loadFile(hostPath)` when it is missing.
   */
  loadURL?(url: string): Promise<void> | void;
  /** Runs in the pet page; used to push the config after the page loads. */
  executeJavaScript?(code: string): Promise<unknown> | void;
  show(): void;
  hide(): void;
  destroy(): void;
  isDestroyed(): boolean;
  isVisible(): boolean;
  setIgnoreMouseEvents(ignore: boolean, options?: { forward?: boolean }): void;
  setAlwaysOnTop(alwaysOnTop: boolean): void;
  setBounds(bounds: PetWindowBounds): void;
  on(event: "closed", listener: () => void): void;
  /** Fired once the loaded document is ready; optional for the same reason. */
  once?(event: "ready-to-show" | "did-finish-load", listener: () => void): void;
  /** Brings the transparent window to the foreground (chatbar focus). */
  focus?(): void;
}

/** Console → live display message (`play-motion` / `play-chain` / `chat-open`). */
export interface PetDispatchMessage {
  type: string;
  /** Motion / chain id; falls back to the display name in the live page. */
  id?: string;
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
      // Same switch `WindowPool` uses: the preload reports
      // `window.lunac.windowKind === "pet"` for the display window.
      additionalArguments: ["--lunac-window-kind=pet"],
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
  /**
   * Called with the window object right after it is created, before the first
   * `loadFile` / `loadURL`. `index.ts` uses it to mark the window as the pet
   * display so the preload reports `kind: "pet"`.
   */
  configureWindow?: (window: PetWindowLike) => void;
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
  private workArea: WorkArea;
  private readonly onClosed?: () => void;
  private readonly configureWindow?: (window: PetWindowLike) => void;
  private window: PetWindowLike | null = null;
  private config: PetWindowConfig;
  private pendingLoadUrl: string | null = null;
  /** B-PET-3: chatbar mode flips click-through off until the bar closes. */
  private chatOpen = false;

  constructor(options: PetWindowControllerOptions) {
    this.createWindow = options.createWindow;
    this.hostPath = options.hostPath;
    this.preload = options.preload;
    this.workArea = options.workArea;
    this.onClosed = options.onClosed;
    this.configureWindow = options.configureWindow;
    this.config = { ...options.initialConfig };
  }

  get isOpen(): boolean {
    return this.window !== null && !this.window.isDestroyed();
  }

  get currentConfig(): PetWindowConfig {
    return { ...this.config };
  }

  /**
   * `loadUrl` overrides the configured `hostPath`: when the daemon has a
   * handshake we stream `pet/host.html` straight from its HTTP server so the
   * Live2D model and the token-guarded assets stay in one place.
   */
  open(loadUrl?: string | null): PetWindowLike {
    if (this.window && !this.window.isDestroyed()) {
      if (loadUrl && this.pendingLoadUrl !== loadUrl) {
        this.loadInto(this.window, loadUrl);
      }
      if (this.config.visible !== false && !this.window.isVisible()) {
        this.window.show();
      }
      return this.window;
    }
    const bounds = positionPetWindow(this.config, this.workArea);
    const window = this.createWindow(petWindowOptions(this.config, this.preload, bounds));
    this.configureWindow?.(window);
    if (loadUrl && typeof window.loadURL === "function") {
      this.loadInto(window, loadUrl);
    } else {
      this.pendingLoadUrl = null;
      window.loadFile(this.hostPath);
    }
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

  private loadInto(window: PetWindowLike, url: string): void {
    this.pendingLoadUrl = url;
    if (typeof window.loadURL === "function") {
      void window.loadURL(url);
      return;
    }
    window.loadFile(this.hostPath);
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

  /**
   * B-UI-1: a display was added / removed or its DPI changed. Recompute the
   * anchored bottom-right bounds for the still-open window; a closed window is
   * simply created with the new work area next time.
   */
  setWorkArea(workArea: WorkArea): void {
    this.workArea = workArea;
    const window = this.window;
    if (window && !window.isDestroyed()) {
      window.setBounds(positionPetWindow(this.config, this.workArea));
    }
  }

  /**
   * Pushes the current config into the loaded pet page so Live2D swaps model /
   * image immediately instead of on the next window open, and applies live
   * `scale` / `rotation` in place (no model remount).
   *
   * `params` are forwarded one by one as `pin-param` page messages: the page
   * keeps them in its parameter table, so a debug-slider drag reaches the live
   * model without touching the persisted per-model dictionary.
   *
   * The page exposes `window.__lunacPetApplyConfig`; a false result means the
   * page has not wired it up (or is not loaded yet) and is not an error.
   */
  pushConfig(window: PetWindowLike | null = this.window): boolean {
    if (!window || window.isDestroyed() || typeof window.executeJavaScript !== "function") {
      return false;
    }
    const payload = JSON.stringify(this.currentConfig).replace(/</g, "\\u003c");
    const code =
      `(function(){try{var c=${payload};` +
      `if(typeof window.__lunacPetApplyConfig!=="function"){return false;}` +
      `window.__lunacPetApplyConfig(c);` +
      `if(c.params&&typeof window.__lunacPetDispatchMessage==="function"){` +
      `for(var k in c.params){if(Object.prototype.hasOwnProperty.call(c.params,k)){` +
      `var v=Number(c.params[k]);if(isFinite(v)){` +
      `window.__lunacPetDispatchMessage({type:"pin-param",param:k,value:v});}}}}` +
      `return true;}catch(e){return false;}})()`;
    return this.runScript(window, code);
  }

  /**
   * Forwards a console action to the live page: `play-motion` / `play-chain`
   * are resolved by id (or display name) against the page's own motion list and
   * then dispatched as the legacy `motions-play` / `chains-play` messages, so a
   * console click plays on the real Live2D window instead of a dead end.
   */
  dispatch(message: PetDispatchMessage, window: PetWindowLike | null = this.window): boolean {
    if (!window || window.isDestroyed() || typeof window.executeJavaScript !== "function") {
      return false;
    }
    const payload = JSON.stringify({ type: message.type, id: message.id ?? "" }).replace(
      /</g,
      "\\u003c",
    );
    const code =
      `(function(){try{var m=${payload};` +
      `var send=window.__lunacPetDispatchMessage;` +
      `if(typeof send!=="function"){return false;}` +
      `if(m.type==="play-motion"||m.type==="play-chain"){` +
      `var list=(window.CONS&&(m.type==="play-motion"?window.CONS.motions:window.CONS.chains))||[];` +
      `var id=String(m.id||"");var idx=-1;` +
      `for(var i=0;i<list.length;i++){var e=list[i]||{};` +
      `if(String(e.id||"")===id||String(e.name||"")===id){idx=i;break;}}` +
      `if(idx<0)return false;` +
      `send({type:m.type==="play-motion"?"motions-play":"chains-play",index:idx});` +
      `return true;}` +
      `send({type:m.type});return true;}catch(e){return false;}})()`;
    return this.runScript(window, code);
  }

  /**
   * B-PET-3: opens / focuses the in-pet chatbar. A click-through window cannot
   * take the caret, so mouse input is accepted while the bar is open and the
   * configured click-through returns once the page reports `chat-close`.
   */
  openChat(): boolean {
    const window = this.window;
    if (!window || window.isDestroyed()) {
      return false;
    }
    this.chatOpen = true;
    window.setIgnoreMouseEvents(false, { forward: true });
    try {
      window.focus?.();
    } catch {
      // A minimal window object without `focus` still gets the message.
    }
    const sent = this.dispatch({ type: "chat-open" }, window);
    // First open: the daemon-served document may still be loading, so repeat
    // once after it finishes (an already-loaded page never fires this again).
    window.once?.("did-finish-load", () => {
      if (this.chatOpen) {
        this.dispatch({ type: "chat-open" }, this.window ?? window);
      }
    });
    return sent;
  }

  /** Leaves chatbar mode and restores the configured click-through behaviour. */
  closeChat(): void {
    this.chatOpen = false;
    const window = this.window;
    if (window && !window.isDestroyed()) {
      this.applyInteraction(window);
    }
  }

  /**
   * Handles `window.__lunacPetHostEvent` messages from the pet page:
   * `pet-chat` → the page's daemon chat bridge, `pet-chat-stop` → stop the
   * current turn, `chat-close` → restore click-through.
   */
  handleHostEvent(raw: unknown): void {
    if (!raw || typeof raw !== "object") {
      return;
    }
    const message = raw as Record<string, unknown>;
    const type = typeof message.type === "string" ? message.type : "";
    if (type === "chat-close") {
      this.closeChat();
      return;
    }
    if (type === "pet-chat") {
      const text = typeof message.text === "string" ? message.text.trim() : "";
      if (text) {
        this.agentChat(text);
      }
      return;
    }
    if (type === "pet-chat-stop") {
      this.stopAgentChat();
    }
  }

  /** Runs the pet page's token-guarded daemon chat bridge with one prompt. */
  agentChat(text: string, window: PetWindowLike | null = this.window): boolean {
    const trimmed = text.trim();
    if (!trimmed || !window || window.isDestroyed()) {
      return false;
    }
    const payload = JSON.stringify(trimmed).replace(/</g, "\\u003c");
    return this.runScript(
      window,
      `(function(){try{if(typeof window.__lunacPetAgentChat!=="function"){return false;}` +
        `window.__lunacPetAgentChat(${payload});return true;}catch(e){return false;}})()`,
    );
  }

  /** Stops the pet page's in-flight chat turn. */
  stopAgentChat(window: PetWindowLike | null = this.window): boolean {
    if (!window || window.isDestroyed()) {
      return false;
    }
    return this.runScript(
      window,
      `(function(){try{if(typeof window.__lunacPetAgentStop==="function"){` +
        `window.__lunacPetAgentStop();return true;}return false;}catch(e){return false;}})()`,
    );
  }

  private runScript(window: PetWindowLike, code: string): boolean {
    if (typeof window.executeJavaScript !== "function") {
      return false;
    }
    try {
      const result = window.executeJavaScript(code);
      // `executeJavaScript` rejects while the document is still loading; that
      // is expected (the caller repeats after `did-finish-load`).
      void Promise.resolve(result).catch(() => undefined);
      return true;
    } catch {
      return false;
    }
  }

  private applyInteraction(window: PetWindowLike): void {
    const clickThrough = this.config.clickThrough === true;
    window.setIgnoreMouseEvents(clickThrough, { forward: true });
  }
}
