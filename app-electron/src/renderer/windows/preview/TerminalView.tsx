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
 * The socket is created first: if it is (or becomes) open within a frame the
 * running `cmd.exe` is reused untouched. Otherwise `ensureSession`
 * (`POST /api/terminal/start` with `shell: "cmd"`) runs -- the Rust side replaces
 * a same-id session cleanly -- and the socket is re-created once.
 */
export async function waitForTerminalSession(
  isOpen: () => boolean,
  ensureSession: () => Promise<void>,
  reconnect: () => void,
  sleep: () => Promise<void> = waitForLayout,
): Promise<"open" | "restarted"> {
  if (isOpen()) {
    return "open";
  }
  await sleep();
  if (isOpen()) {
    return "open";
  }
  await ensureSession();
  reconnect();
  return "restarted";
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
  ensureSession?: () => Promise<void>;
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
      handle.open(hostRef.current);
      handleRef.current = handle;
      handle.fit?.();
      setReady(true);

      // The host needs one frame of real layout before fit()/resize are honest.
      await waitForLayout();
      if (disposed) {
        return;
      }
      handle.fit?.();

      reconnect();
      if (ensureSession) {
        await waitForTerminalSession(
          () => socket?.readyState === OPEN,
          ensureSession,
          reconnect,
        );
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
  const focusTerminal = (event?: { preventDefault?: () => void }) => {
    event?.preventDefault?.();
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
      onMouseDown={(event) => focusTerminal(event)}
      onClick={() => focusTerminal()}
      onCompositionEnd={() => focusTerminal()}
    >
      <div ref={hostRef} className="lunac-terminal__host" data-testid="terminal-host" />
    </section>
  );
}
