/**
 * Interactive terminal (EM-14 / Bug 8): xterm.js + FitAddon + `/ws/terminal/:id`.
 *
 * Full ASCII/CJK input goes through xterm's textarea (native IME), resize reports
 * cols/rows over the socket, Ctrl+Shift+C/V copy/paste. Tests inject a fake
 * terminal/socket/ResizeObserver.
 *
 * Bug 8 fixes kept here:
 *   - the <section> has NO tabIndex: a focusable wrapper moved focus back from
 *     `.xterm-helper-textarea` on mousedown and every keystroke was lost;
 *   - the host always has a non-zero height before `fit()` runs, and the tab
 *     re-fits when it becomes visible again;
 *   - the daemon PTY is started (`ensureSession`) before the socket's first
 *     frame is expected, so cmd.exe's banner is never lost.
 */

import { useEffect, useRef, useState } from "react";

import "@xterm/xterm/css/xterm.css";

import type { DaemonHandshake } from "../../api/types";

export interface TerminalTheme {
  background: string;
  foreground: string;
  cursor: string;
  selectionBackground: string;
  black: string;
  red: string;
  green: string;
  yellow: string;
  blue: string;
  magenta: string;
  cyan: string;
  white: string;
  brightBlack: string;
  brightWhite: string;
}

/** Windows `cmd.exe` default colors: black 0c0c0c, light grey 0cccccc text. */
export const DEFAULT_TERMINAL_THEME: TerminalTheme = {
  background: "#0c0c0c",
  foreground: "#cccccc",
  cursor: "#ffffff",
  selectionBackground: "rgba(255, 255, 255, 0.30)",
  black: "#0c0c0c",
  red: "#c50f1f",
  green: "#13a10e",
  yellow: "#c19c00",
  blue: "#0037da",
  magenta: "#881798",
  cyan: "#3a96dd",
  white: "#cccccc",
  brightBlack: "#767676",
  brightWhite: "#f2f2f2",
};

export interface TerminalHandle {
  open(element: HTMLElement): void;
  write(data: string): void;
  onData(listener: (data: string) => void): () => void;
  focus(): void;
  dispose(): void;
  getSelection?(): string;
  attachCustomKeyEventHandler?(handler: (event: KeyboardEvent) => boolean): void;
  setTheme?(theme: TerminalTheme): void;
  fit?(): void;
  cols: number;
  rows: number;
}

export type TerminalFactory = (theme: TerminalTheme) => Promise<TerminalHandle> | TerminalHandle;

export interface TerminalSocketLike {
  readyState: number;
  send(data: string): void;
  close(): void;
  onopen: ((event?: unknown) => void) | null;
  onmessage: ((event: { data: unknown }) => void) | null;
  onclose: ((event?: unknown) => void) | null;
  onerror: ((event?: unknown) => void) | null;
}

export type TerminalSocketFactory = (url: string) => TerminalSocketLike;

/**
 * `POST /api/terminal/start` 的应答摘要。`mode` 为 `pipes` 表示本机伪终端不可用、
 * daemon 已如实降级为管道模式；这种会话没有真控制台语义（无窗口尺寸、无 Ctrl+C
 * 信号），界面上必须标出来，不能让它看起来和真终端一样。
 */
export interface TerminalSessionInfo {
  mode?: string;
  warning?: string;
}

export interface ResizeObserverLike {
  observe(target: Element): void;
  disconnect(): void;
}

export type ResizeObserverFactory = (callback: () => void) => ResizeObserverLike;

const OPEN = 1;

export function terminalWsUrl(
  handshake: DaemonHandshake,
  sessionId: string,
  host = "127.0.0.1",
): string {
  return `ws://${host}:${handshake.port}/ws/terminal/${encodeURIComponent(sessionId)}?token=${encodeURIComponent(handshake.token)}`;
}

export function isCopyShortcut(event: Pick<KeyboardEvent, "ctrlKey" | "shiftKey" | "key">): boolean {
  return event.ctrlKey && event.shiftKey && event.key.toLowerCase() === "c";
}

export function isPasteShortcut(event: Pick<KeyboardEvent, "ctrlKey" | "shiftKey" | "key">): boolean {
  return event.ctrlKey && event.key.toLowerCase() === "v";
}

/** xterm onData -> the daemon's explicit `{type:"input"}` control frame. */
export function encodeTerminalInput(data: string): string {
  return JSON.stringify({ type: "input", data });
}

/**
 * True when a keyboard event must reach the shell instead of the window-level
 * shortcut handlers (`Ctrl+K` palette, `/` quick search, ...). Anything typed
 * inside xterm, or into a terminal `<textarea>`, is the shell's.
 */
export function isTerminalKeyboardTarget(target: EventTarget | null): boolean {
  if (!target || typeof (target as Element).closest !== "function") {
    return false;
  }
  const element = target as Element;
  if (element.closest(".lunac-terminal, .xterm")) {
    return true;
  }
  // xterm keeps its input in a hidden textarea with this class.
  return element.className === "xterm-helper-textarea";
}

/** One frame of layout (or a task when requestAnimationFrame is missing). */
export function waitForLayout(): Promise<void> {
  return new Promise<void>((resolve) => {
    if (typeof requestAnimationFrame === "function") {
      requestAnimationFrame(() => resolve());
    } else {
      setTimeout(resolve, 0);
    }
  });
}

/**
 * Makes sure the daemon PTY exists before the socket is expected to deliver
 * output (Bug 8).
 *
 * `ensureSession` (`POST /api/terminal/start`) must run FIRST: opening the
 * socket before the session exists made the daemon create a default session on
 * connect, which then replaced the renderer's `shell` / `cwd` / size. Once the
 * session is up the socket is created and its `resize` frame carries the real
 * cols/rows.
 */
export async function waitForTerminalSession(
  isOpen: () => boolean,
  ensureSession: () => Promise<TerminalSessionInfo | void>,
  reconnect: () => void,
  sleep: () => Promise<void> = waitForLayout,
): Promise<"open" | "retried"> {
  await ensureSession();
  reconnect();
  await sleep();
  if (isOpen()) {
    return "open";
  }
  // The PTY exists but the socket still did not open: drop it and retry once,
  // so a tab never stays on a dead connection (the caller used to restart the
  // PTY here, which is what replaced the renderer's shell/cwd).
  reconnect();
  await sleep();
  return "retried";
}

/**
 * Loads an optional xterm addon. Every addon is best-effort: headless / jsdom
 * hosts have no WebGL2 context, and a missing optional package must never take
 * the whole terminal down. Failures fall back to xterm's canvas/DOM renderer.
 */
async function loadOptionalAddon<T>(
  loader: () => Promise<T>,
  attach: (addon: T) => void,
): Promise<void> {
  try {
    attach(await loader());
  } catch {
    // Optional addon unavailable: keep the base terminal working.
  }
}

async function defaultTerminalFactory(theme: TerminalTheme): Promise<TerminalHandle> {
  const [{ Terminal }, { FitAddon }] = await Promise.all([
    import("@xterm/xterm"),
    import("@xterm/addon-fit"),
  ]);
  const terminal = new Terminal({
    theme,
    cursorBlink: true,
    cursorStyle: "block",
    convertEol: false,
    scrollback: 10_000,
    fontFamily: 'Consolas, "Cascadia Mono", "Microsoft YaHei UI", monospace',
    fontSize: 13,
    lineHeight: 1.2,
    allowProposedApi: true,
  });
  const fitAddon = new FitAddon();
  terminal.loadAddon(fitAddon);

  // Unicode 11 widths: CJK / emoji cells line up with Windows Terminal.
  await loadOptionalAddon(
    async () => {
      const { Unicode11Addon } = await import("@xterm/addon-unicode11");
      return new Unicode11Addon();
    },
    (addon) => {
      terminal.loadAddon(addon);
      terminal.unicode.activeVersion = "11";
    },
  );

  // Clickable http(s) links.
  await loadOptionalAddon(
    async () => {
      const { WebLinksAddon } = await import("@xterm/addon-web-links");
      return new WebLinksAddon();
    },
    (addon) => terminal.loadAddon(addon),
  );

  // Search addon: kept loaded so future Ctrl+Shift+F wiring does not re-create
  // the renderer; it has no visible UI until a caller asks to find.
  await loadOptionalAddon(
    async () => {
      const { SearchAddon } = await import("@xterm/addon-search");
      return new SearchAddon();
    },
    (addon) => terminal.loadAddon(addon),
  );

  // WebGL renderer with a graceful fallback: a lost/absent context (jsdom,
  // software rendering, remote desktop) simply leaves the canvas renderer on.
  // Guard before loading: WebglAddon throws during `terminal.open()`, which is
  // outside loadOptionalAddon's try/catch, and an async throw would escape.
  const hasWebgl2 =
    typeof document === "undefined" || typeof WebGL2RenderingContext !== "undefined";
  if (hasWebgl2) {
    await loadOptionalAddon(
      async () => {
        const { WebglAddon } = await import("@xterm/addon-webgl");
        return new WebglAddon();
      },
      (addon) => {
        addon.onContextLoss(() => addon.dispose());
        terminal.loadAddon(addon);
      },
    );
  }

  return {
    open: (element) => terminal.open(element),
    write: (data) => terminal.write(data),
    onData: (listener) => {
      const subscription = terminal.onData(listener);
      return () => subscription.dispose();
    },
    focus: () => terminal.focus(),
    dispose: () => terminal.dispose(),
    getSelection: () => terminal.getSelection(),
    attachCustomKeyEventHandler: (handler) => terminal.attachCustomKeyEventHandler(handler),
    setTheme: (next) => {
      terminal.options.theme = next;
    },
    fit: () => {
      // Bug 8: fitting a 0x0 host makes FitAddon throw and the canvas stays
      // blank. Only fit once the host actually has layout.
      const host = terminal.element?.parentElement;
      if (host && (host.clientWidth < 2 || host.clientHeight < 2)) {
        return;
      }
      fitAddon.fit();
    },
    get cols() {
      return terminal.cols;
    },
    get rows() {
      return terminal.rows;
    },
  };
}

function defaultSocketFactory(url: string): TerminalSocketLike {
  return new WebSocket(url) as unknown as TerminalSocketLike;
}

function defaultResizeObserverFactory(callback: () => void): ResizeObserverLike {
  return new ResizeObserver(callback);
}

export interface TerminalViewProps {
  sessionId: string;
  handshake: DaemonHandshake;
  theme?: TerminalTheme;
  visible?: boolean;
  className?: string;
  terminalFactory?: TerminalFactory;
  createSocket?: TerminalSocketFactory;
  createResizeObserver?: ResizeObserverFactory;
  onReady?: () => void;
  onExit?: () => void;
  onError?: (message: string) => void;
  /** `POST /api/terminal/start` -- guarantees the PTY before the socket. */
  ensureSession?: () => Promise<TerminalSessionInfo | void>;
}

export function TerminalView({
  sessionId,
  handshake,
  theme = DEFAULT_TERMINAL_THEME,
  visible = true,
  className,
  terminalFactory = defaultTerminalFactory,
  createSocket = defaultSocketFactory,
  createResizeObserver,
  onReady,
  onExit,
  onError,
  ensureSession,
}: TerminalViewProps) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const handleRef = useRef<TerminalHandle | null>(null);
  const socketRef = useRef<TerminalSocketLike | null>(null);
  const sizeRef = useRef({ cols: 0, rows: 0 });
  const [ready, setReady] = useState(false);
  // 降级提示：daemon 报 `mode: "pipes"` 时界面必须说明这不是真伪终端。
  const [modeNotice, setModeNotice] = useState("");

  useEffect(() => {
    let disposed = false;
    let unsubscribeData: (() => void) | null = null;
    let observer: ResizeObserverLike | null = null;
    let socket: TerminalSocketLike | null = null;
    let handle: TerminalHandle | null = null;

    const sendResize = () => {
      if (!handle || !socket || socket.readyState !== OPEN) {
        return;
      }
      handle.fit?.();
      const cols = handle.cols;
      const rows = handle.rows;
      if (cols === sizeRef.current.cols && rows === sizeRef.current.rows) {
        return;
      }
      sizeRef.current = { cols, rows };
      socket.send(JSON.stringify({ type: "resize", id: sessionId, cols, rows }));
      // fit() re-measures the canvas; the caret has to go back to xterm's
      // textarea or the next keystroke lands on the surrounding panel.
      handle.focus();
    };

    /** Writes one daemon frame into xterm (output / exit / error). */
    const feedOutput = (event: { data: unknown }) => {
      const raw = event.data;
      const text = typeof raw === "string" ? raw : "";
      if (!text) {
        return;
      }
      let parsed: unknown = null;
      try {
        parsed = JSON.parse(text);
      } catch {
        parsed = null;
      }
      if (typeof parsed === "object" && parsed !== null) {
        const message = parsed as { type?: string; data?: string; error?: string };
        if (message.type === "output" && typeof message.data === "string") {
          handle?.write(message.data);
          return;
        }
        if (message.type === "hello") {
          return;
        }
        if (message.type === "exit") {
          handle?.write("\r\n[进程已退出]\r\n");
          onExit?.();
          return;
        }
        if (message.type === "error") {
          const error = message.error ?? "terminal error";
          handle?.write(`\r\n[${error}]\r\n`);
          onError?.(error);
          return;
        }
      }
      handle?.write(text);
    };

    // Handlers are installed per socket so a retry never leaves the old socket
    // forwarding frames into the new terminal.
    const attachSocket = (next: TerminalSocketLike) => {
      next.onopen = () => {
        handle?.focus();
        sendResize();
        onReady?.();
      };
      next.onmessage = (event) => feedOutput(event);
      next.onerror = () => onError?.("terminal websocket error");
      next.onclose = () => {
        if (!disposed) {
          handle?.write("\r\n[连接已关闭]\r\n");
        }
      };
    };

    const dropSocket = () => {
      const previous = socket;
      socket = null;
      socketRef.current = null;
      if (!previous) {
        return;
      }
      previous.onopen = null;
      previous.onmessage = null;
      previous.onclose = null;
      previous.onerror = null;
      try {
        previous.close();
      } catch {
        // already closed
      }
    };

    const reconnect = () => {
      dropSocket();
      const next = createSocket(terminalWsUrl(handshake, sessionId));
      socket = next;
      socketRef.current = next;
      attachSocket(next);
    };

    const connect = async () => {
      try {
        handle = await terminalFactory(theme);
      } catch (error) {
        onError?.(error instanceof Error ? error.message : String(error));
        return;
      }
      if (disposed || !hostRef.current) {
        handle.dispose();
        return;
      }
      try {
        handle.open(hostRef.current);
      } catch (error) {
        onError?.(error instanceof Error ? error.message : String(error));
        handle.dispose();
        return;
      }
      handleRef.current = handle;
      handle.fit?.();
      setReady(true);

      // The host needs one frame of real layout before fit()/resize are honest.
      await waitForLayout();
      if (disposed) {
        return;
      }
      handle.fit?.();

      // The PTY has to exist before the socket opens: connecting first let the
      // daemon create a default session on connect, which discarded the
      // renderer's `shell` / `cwd` / size (see `waitForTerminalSession`).
      if (ensureSession) {
        // 包一层是为了同时拿到会话信息（伪终端还是管道），标注要给用户看。
        const recorded: { info?: TerminalSessionInfo } = {};
        const ensureAndRecord = async () => {
          const info = await ensureSession();
          if (info) {
            recorded.info = info;
          }
        };
        try {
          await waitForTerminalSession(
            () => socket?.readyState === OPEN,
            ensureAndRecord,
            reconnect,
          );
        } catch (error) {
          onError?.(error instanceof Error ? error.message : String(error));
          return;
        }
        if (!disposed) {
          const info = recorded.info;
          const degraded = info?.mode === "pipes";
          setModeNotice(degraded ? (info?.warning ?? "") || "管道模式（本机伪终端不可用）" : "");
        }
      } else {
        reconnect();
      }
      if (disposed) {
        dropSocket();
        return;
      }

      unsubscribeData = handle.onData((data) => {
        if (data && socket && socket.readyState === OPEN) {
          socket.send(encodeTerminalInput(data));
        }
      });

      handle.attachCustomKeyEventHandler?.((event) => {
        if (event.type !== "keydown") {
          return true;
        }
        // Alt combinations (Alt+Enter full screen, Alt+Space) belong to the
        // console host, never to the app-level shortcut handlers.
        if (event.altKey && !event.ctrlKey) {
          return true;
        }
        // Ctrl+C with a selection copies like a native terminal; without one it
        // stays the shell interrupt. Ctrl+Shift+C always copies.
        const plainCopy =
          event.ctrlKey && !event.shiftKey && event.key.toLowerCase() === "c";
        if (isCopyShortcut(event) || plainCopy) {
          const selection = handle?.getSelection?.() ?? "";
          if (selection) {
            void navigator.clipboard?.writeText(selection).catch(() => undefined);
            return false;
          }
          return !isCopyShortcut(event);
        }
        if (isPasteShortcut(event)) {
          void navigator.clipboard
            ?.readText()
            .then((text) => {
              if (text && socket && socket.readyState === OPEN) {
                socket.send(encodeTerminalInput(text));
              }
            })
            .catch(() => undefined);
          return false;
        }
        return true;
      });

      const factory = createResizeObserver ?? defaultResizeObserverFactory;
      observer = factory(() => sendResize());
      if (hostRef.current) {
        observer.observe(hostRef.current);
      }
    };

    void connect();

    return () => {
      disposed = true;
      observer?.disconnect();
      unsubscribeData?.();
      dropSocket();
      handle?.dispose();
      handleRef.current = null;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [handshake.port, handshake.token, sessionId]);

  useEffect(() => {
    handleRef.current?.setTheme?.(theme);
  }, [theme]);

  useEffect(() => {
    if (!visible || !ready) {
      return;
    }
    // The tab may have been display:none, so the canvas can still be 0x0:
    // re-fit after a frame, then hand the caret back to xterm.
    const refit = () => {
      handleRef.current?.fit?.();
      handleRef.current?.focus();
    };
    if (typeof requestAnimationFrame === "function") {
      const frame = requestAnimationFrame(() => refit());
      return () => cancelAnimationFrame(frame);
    }
    const timer = setTimeout(() => refit(), 0);
    return () => clearTimeout(timer);
  }, [ready, visible]);

  // Never focus the <section>: it has no tabIndex, and stealing the caret back
  // from `.xterm-helper-textarea` is exactly what killed every keystroke.
  //
  // Do **not** call `preventDefault()` here: xterm's own mousedown handler must
  // run so the textarea keeps focus, and cancelling it also breaks Chinese IME
  // composition (the candidate window loses its target).
  const focusTerminal = () => {
    handleRef.current?.focus();
  };

  return (
    <section
      className={className ? `lunac-terminal ${className}` : "lunac-terminal"}
      data-ready={ready ? "true" : "false"}
      data-visible={visible ? "true" : "false"}
      hidden={!visible}
      role="group"
      aria-label="终端"
      onMouseDown={focusTerminal}
      onClick={focusTerminal}
      onCompositionEnd={focusTerminal}
    >
      <div ref={hostRef} className="lunac-terminal__host" data-testid="terminal-host" />
      {modeNotice ? (
        <p className="lunac-terminal__mode" role="status" data-testid="terminal-mode-notice">
          {modeNotice}
        </p>
      ) : null}
    </section>
  );
}
