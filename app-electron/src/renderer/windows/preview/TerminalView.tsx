/**
 * Interactive terminal (EM-14): xterm.js + FitAddon + `/ws/terminal/:id`.
 *
 * Full ASCII/CJK input goes through xterm's textarea (native IME), resize reports
 * cols/rows over the socket, Ctrl+Shift+C/V copy/paste, and the palette follows
 * the shared dark tokens. Tests inject a fake terminal/socket/ResizeObserver.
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

export const DEFAULT_TERMINAL_THEME: TerminalTheme = {
  background: "#0b0b0c",
  foreground: "#f2f1ee",
  cursor: "#cfc8bb",
  selectionBackground: "rgba(207, 200, 187, 0.28)",
  black: "#16181b",
  red: "#e06c6c",
  green: "#6fcf97",
  yellow: "#c6a86a",
  blue: "#4fc1ff",
  magenta: "#c586c0",
  cyan: "#4ec9b0",
  white: "#c2c3c4",
  brightBlack: "#8b8e92",
  brightWhite: "#f2f1ee",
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

async function defaultTerminalFactory(theme: TerminalTheme): Promise<TerminalHandle> {
  const [{ Terminal }, { FitAddon }] = await Promise.all([
    import("@xterm/xterm"),
    import("@xterm/addon-fit"),
  ]);
  const terminal = new Terminal({
    theme,
    cursorBlink: true,
    convertEol: false,
    scrollback: 10_000,
    fontFamily: 'Cascadia Mono, Consolas, "Microsoft YaHei UI", monospace',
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
    fit: () => fitAddon.fit(),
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

      socket = createSocket(terminalWsUrl(handshake, sessionId));
      socketRef.current = socket;

      socket.onopen = () => {
        sendResize();
        handle?.focus();
        onReady?.();
      };
      socket.onmessage = (event) => {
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
      socket.onerror = () => onError?.("terminal websocket error");
      socket.onclose = () => {
        if (!disposed) {
          handle?.write("\r\n[连接已关闭]\r\n");
        }
      };

      unsubscribeData = handle.onData((data) => {
        if (data && socket && socket.readyState === OPEN) {
          socket.send(encodeTerminalInput(data));
        }
      });

      handle.attachCustomKeyEventHandler?.((event) => {
        if (event.type !== "keydown") {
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
      const currentSocket = socket;
      socketRef.current = null;
      if (currentSocket) {
        currentSocket.onopen = null;
        currentSocket.onmessage = null;
        currentSocket.onclose = null;
        currentSocket.onerror = null;
        try {
          currentSocket.close();
        } catch {
          // already closed
        }
      }
      handle?.dispose();
      handleRef.current = null;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [handshake.port, handshake.token, sessionId]);

  useEffect(() => {
    handleRef.current?.setTheme?.(theme);
  }, [theme]);

  useEffect(() => {
    if (visible && ready) {
      handleRef.current?.focus();
    }
  }, [ready, visible]);

  const focusTerminal = () => {
    handleRef.current?.focus();
  };

  return (
    <section
      className={className ? `lunac-terminal ${className}` : "lunac-terminal"}
      data-ready={ready ? "true" : "false"}
      data-visible={visible ? "true" : "false"}
      hidden={!visible}
      tabIndex={0}
      role="group"
      aria-label="终端"
      onMouseDown={focusTerminal}
      onClick={focusTerminal}
      onCompositionEnd={focusTerminal}
    >
      <div ref={hostRef} className="lunac-terminal__host" data-testid="terminal-host" />
    </section>
  );
}
