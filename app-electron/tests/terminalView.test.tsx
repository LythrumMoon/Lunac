// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

vi.useFakeTimers();
vi.stubGlobal("requestAnimationFrame", undefined);

import type { DaemonHandshake } from "../src/renderer/api/types";
import {
  DEFAULT_TERMINAL_THEME,
  TerminalView,
  encodeTerminalInput,
  isCopyShortcut,
  isPasteShortcut,
  isTerminalKeyboardTarget,
  terminalWsUrl,
  waitForTerminalSession,
  type ResizeObserverLike,
  type TerminalHandle,
  type TerminalSocketLike,
} from "../src/renderer/windows/preview/TerminalView";

const handshake: DaemonHandshake = { port: 53421, token: "0123456789abcdef", pid: 7 };

/**
 * Flushes the async connect path. jsdom has no requestAnimationFrame by default,
 * so the layout wait runs on a 0 ms timer -- fake timers drive it deterministically.
 */
async function settle(): Promise<void> {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(5);
    await vi.advanceTimersByTimeAsync(5);
  });
}

class FakeTerminal implements TerminalHandle {
  cols = 80;
  rows = 24;
  opened: HTMLElement | null = null;
  written: string[] = [];
  selection = "";
  theme: unknown = null;
  fitted = 0;
  focused = 0;
  disposed = 0;
  dataListener: ((data: string) => void) | null = null;
  keyHandler: ((event: KeyboardEvent) => boolean) | null = null;

  open(element: HTMLElement): void {
    this.opened = element;
  }
  write(data: string): void {
    this.written.push(data);
  }
  onData(listener: (data: string) => void): () => void {
    this.dataListener = listener;
    return () => {
      this.dataListener = null;
    };
  }
  focus(): void {
    this.focused += 1;
  }
  dispose(): void {
    this.disposed += 1;
  }
  getSelection(): string {
    return this.selection;
  }
  attachCustomKeyEventHandler(handler: (event: KeyboardEvent) => boolean): void {
    this.keyHandler = handler;
  }
  setTheme(theme: unknown): void {
    this.theme = theme;
  }
  fit(): void {
    this.fitted += 1;
  }
  emitData(data: string): void {
    this.dataListener?.(data);
  }
}

class FakeSocket implements TerminalSocketLike {
  readyState = 0;
  sent: string[] = [];
  closed = 0;
  onopen: ((event?: unknown) => void) | null = null;
  onmessage: ((event: { data: unknown }) => void) | null = null;
  onclose: ((event?: unknown) => void) | null = null;
  onerror: ((event?: unknown) => void) | null = null;

  send(data: string): void {
    this.sent.push(data);
  }
  close(): void {
    this.closed += 1;
    this.readyState = 3;
  }
  emitOpen(): void {
    this.readyState = 1;
    this.onopen?.();
  }
  emitMessage(data: unknown): void {
    this.onmessage?.({ data });
  }
}

function setup(extra: { visible?: boolean; ensureSession?: () => Promise<void> } = {}) {
  const terminal = new FakeTerminal();
  const sockets: FakeSocket[] = [];
  let resizeCallback: (() => void) | null = null;
  const observer: ResizeObserverLike = {
    observe: vi.fn(),
    disconnect: vi.fn(),
  };
  const props = {
    sessionId: "t1",
    handshake,
    visible: extra.visible ?? true,
    terminalFactory: () => terminal,
    createSocket: (url: string) => {
      const socket = new FakeSocket();
      (socket as FakeSocket & { url?: string }).url = url;
      sockets.push(socket);
      return socket;
    },
    createResizeObserver: (callback: () => void) => {
      resizeCallback = callback;
      return observer;
    },
    ensureSession: extra.ensureSession,
  };
  const view = render(<TerminalView {...props} />);
  return {
    terminal,
    sockets,
    observer,
    view,
    props,
    triggerResize: () => resizeCallback?.(),
  };
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("terminal helpers", () => {
  it("builds a tokenized terminal WebSocket URL", () => {
    expect(terminalWsUrl(handshake, "t 1")).toBe(
      "ws://127.0.0.1:53421/ws/terminal/t%201?token=0123456789abcdef",
    );
  });

  it("recognises copy/paste shortcuts", () => {
    expect(isCopyShortcut({ ctrlKey: true, shiftKey: true, key: "C" })).toBe(true);
    expect(isPasteShortcut({ ctrlKey: true, shiftKey: true, key: "v" })).toBe(true);
    expect(isPasteShortcut({ ctrlKey: true, shiftKey: false, key: "v" })).toBe(true);
    expect(isCopyShortcut({ ctrlKey: true, shiftKey: false, key: "c" })).toBe(false);
  });

  it("encodes every onData chunk as an explicit input control frame", () => {
    expect(JSON.parse(encodeTerminalInput("中文\r"))).toEqual({
      type: "input",
      data: "中文\r",
    });
  });

  it("reports whether a key event belongs to the terminal", () => {
    const outside = document.createElement("input");
    document.body.appendChild(outside);
    expect(isTerminalKeyboardTarget(outside)).toBe(false);

    const inside = document.createElement("div");
    inside.className = "xterm";
    const textarea = document.createElement("textarea");
    textarea.className = "xterm-helper-textarea";
    inside.appendChild(textarea);
    document.body.appendChild(inside);
    expect(isTerminalKeyboardTarget(textarea)).toBe(true);

    const wrapper = document.createElement("span");
    inside.parentElement;
    const section = document.createElement("section");
    section.className = "lunac-terminal";
    section.appendChild(wrapper);
    document.body.appendChild(section);
    expect(isTerminalKeyboardTarget(wrapper)).toBe(true);

    outside.remove();
    section.remove();
  });

  it("uses the native cmd.exe palette (#0c0c0c / #cccccc / #ffffff)", () => {
    expect(DEFAULT_TERMINAL_THEME.background).toBe("#0c0c0c");
    expect(DEFAULT_TERMINAL_THEME.foreground).toBe("#cccccc");
    expect(DEFAULT_TERMINAL_THEME.cursor).toBe("#ffffff");
  });
});

describe("waitForTerminalSession", () => {
  it("keeps a session that opens within one frame (no restart)", async () => {
    const ensureSession = vi.fn().mockResolvedValue(undefined);
    const reconnect = vi.fn();
    let open = false;
    const result = await waitForTerminalSession(
      () => open,
      ensureSession,
      reconnect,
      async () => {
        open = true;
      },
    );
    expect(result).toBe("open");
    // `ensureSession` runs first, then the socket connects (Bug 8).
    expect(ensureSession).toHaveBeenCalledTimes(1);
    expect(reconnect).toHaveBeenCalledTimes(1);
  });

  it("starts the PTY, then retries the socket when it never opened", async () => {
    const ensureSession = vi.fn().mockResolvedValue(undefined);
    const reconnect = vi.fn();
    const result = await waitForTerminalSession(
      () => false,
      ensureSession,
      reconnect,
      async () => undefined,
    );
    expect(result).toBe("retried");
    expect(ensureSession).toHaveBeenCalledTimes(1);
    expect(reconnect).toHaveBeenCalledTimes(2);
  });
});

describe("TerminalView", () => {
  it("opens xterm, connects the socket and writes output frames", async () => {
    const { terminal, sockets } = setup();
    await settle();
    expect(terminal.opened).toBeTruthy();
    expect(sockets).toHaveLength(1);
    expect((sockets[0] as FakeSocket & { url: string }).url).toContain(
      "/ws/terminal/t1?token=0123456789abcdef",
    );

    sockets[0].emitOpen();
    expect(terminal.focused).toBeGreaterThanOrEqual(1);
    expect(sockets[0].sent[0]).toContain('"type":"resize"');
    expect(sockets[0].sent[0]).toContain('"cols":80');

    sockets[0].emitMessage(JSON.stringify({ type: "output", data: "lunac-em14-ok" }));
    expect(terminal.written.join("")).toContain("lunac-em14-ok");

    terminal.emitData("echo hi\r");
    expect(sockets[0].sent).toContain(encodeTerminalInput("echo hi\r"));

    terminal.emitData("中文输入");
    expect(sockets[0].sent).toContain(encodeTerminalInput("中文输入"));

    sockets[0].emitMessage(JSON.stringify({ type: "exit" }));
    expect(terminal.written.join("")).toContain("进程已退出");
  });

  it("renders the cmd.exe banner exactly as the daemon reported it", async () => {
    const { terminal, sockets } = setup();
    await settle();
    sockets[0].emitOpen();
    sockets[0].emitMessage(
      JSON.stringify({
        type: "output",
        data: "Microsoft Windows [版本 10.0.26200.5074]\r\n(c) Microsoft Corporation。保留所有权利。\r\n\r\nC:\\Users\\lunac>",
      }),
    );
    const text = terminal.written.join("");
    expect(text).toContain("Microsoft Windows [版本");
    expect(text).toContain("C:\\Users\\lunac>");
  });

  it("starts the PTY for a fresh tab and reuses the first socket", async () => {
    // A brand-new tab has no PTY yet: `ensureSession` (POST /api/terminal/start)
    // runs once, and the socket that was already connecting is kept.
    const ensureSession = vi.fn().mockResolvedValue(undefined);
    const { sockets } = setup({ ensureSession });
    await settle();
    expect(ensureSession).toHaveBeenCalledTimes(1);
    expect(sockets.length).toBeGreaterThanOrEqual(1);
    sockets[0].emitOpen();
    await settle();
    expect(ensureSession).toHaveBeenCalledTimes(1);
  });

  it("restarts the PTY and reconnects when the first socket never opens", async () => {
    const ensureSession = vi.fn().mockResolvedValue(undefined);
    const { sockets } = setup({ ensureSession });
    await settle();
    expect(ensureSession).toHaveBeenCalledTimes(1);
    expect(sockets.length).toBeGreaterThanOrEqual(2);
    expect(sockets[0].closed).toBe(1);
    sockets.at(-1)!.emitOpen();
  });

  it("labels a piped session instead of pretending it is a real console", async () => {
    const ensureSession = vi
      .fn()
      .mockResolvedValue({ mode: "pipes", warning: "伪终端无任何输出，已改用管道模式" });
    // jsdom 里全局开着 fake timers，`findBy*` 的轮询会卡住，settle() 之后同步取。
    setup({ ensureSession });
    await settle();
    const notice = screen.queryByTestId("terminal-mode-notice");
    expect(notice).not.toBeNull();
    expect(notice?.textContent).toContain("管道模式");
  });

  it("shows no mode notice for a real pseudo console", async () => {
    const ensureSession = vi.fn().mockResolvedValue({ mode: "conpty", warning: "" });
    setup({ ensureSession });
    await settle();
    expect(screen.queryByTestId("terminal-mode-notice")).toBeNull();
  });

  it("reports new cols/rows when ResizeObserver fires", async () => {
    const { terminal, sockets, triggerResize } = setup();
    await settle();
    sockets[0].emitOpen();
    terminal.cols = 120;
    terminal.rows = 30;
    triggerResize();
    const last = sockets[0].sent.at(-1)!;
    expect(last).toContain('"cols":120');
    expect(last).toContain('"rows":30');
  });

  it("copies the selection and pastes clipboard text", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    const readText = vi.fn().mockResolvedValue("pasted");
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText, readText },
    });
    const { terminal, sockets } = setup();
    await settle();
    sockets[0].emitOpen();
    terminal.selection = "selected";
    expect(
      terminal.keyHandler?.({ type: "keydown", ctrlKey: true, shiftKey: true, key: "C" } as KeyboardEvent),
    ).toBe(false);
    expect(writeText).toHaveBeenCalledWith("selected");

    expect(
      terminal.keyHandler?.({ type: "keydown", ctrlKey: true, shiftKey: false, key: "c" } as KeyboardEvent),
    ).toBe(false);
    terminal.selection = "";
    expect(
      terminal.keyHandler?.({ type: "keydown", ctrlKey: true, shiftKey: false, key: "c" } as KeyboardEvent),
    ).toBe(true);

    expect(
      terminal.keyHandler?.({ type: "keydown", ctrlKey: true, shiftKey: true, key: "V" } as KeyboardEvent),
    ).toBe(false);
    await settle();
    expect(readText).toHaveBeenCalled();
    expect(sockets[0].sent).toContain(encodeTerminalInput("pasted"));

    // Alt combinations stay with the console host, not app shortcuts.
    expect(
      terminal.keyHandler?.({ type: "keydown", altKey: true, key: "Enter" } as KeyboardEvent),
    ).toBe(true);
  });

  it("focuses xterm on click and never puts focus on the <section>", async () => {
    const { terminal, sockets } = setup();
    await settle();
    sockets[0].emitOpen();
    const section = document.querySelector(".lunac-terminal") as HTMLElement;
    // Bug 8: a focusable section stole the caret back from xterm's textarea.
    expect(section.hasAttribute("tabindex")).toBe(false);
    expect(section.tabIndex).toBe(-1);

    const before = terminal.focused;
    // Wave 3: mousedown must NOT call preventDefault -- cancelling xterm's own
    // handler breaks focus retention and Chinese IME composition.
    const notPrevented = fireEvent.mouseDown(section);
    expect(notPrevented).toBe(true);
    expect(terminal.focused).toBe(before + 1);
    fireEvent.click(section);
    expect(terminal.focused).toBe(before + 2);
    expect(document.activeElement).not.toBe(section);
  });

  it("keeps typing alive after the document focus moved away", async () => {
    const { terminal, sockets } = setup();
    await settle();
    sockets[0].emitOpen();
    const helper = document.createElement("textarea");
    helper.className = "xterm-helper-textarea";
    document.body.appendChild(helper);
    helper.focus();
    const section = document.querySelector(".lunac-terminal") as HTMLElement;
    fireEvent.mouseDown(section);
    // The handler focuses xterm (not the section), so the caret stays in the
    // helper textarea the real implementation owns.
    expect(terminal.focused).toBeGreaterThanOrEqual(1);
    helper.remove();
  });

  it("re-fits when the tab becomes visible again", async () => {
    const { terminal, sockets, view, props } = setup({ visible: false });
    await settle();
    sockets[0].emitOpen();
    const section = document.querySelector(".lunac-terminal") as HTMLElement;
    expect(section.hidden).toBe(true);

    const fittedWhileHidden = terminal.fitted;
    view.rerender(<TerminalView {...props} visible />);
    expect(section.hidden).toBe(false);
    await settle();
    expect(terminal.fitted).toBeGreaterThan(fittedWhileHidden);
  });

  it("disposes the terminal and closes the socket on unmount", async () => {
    const { terminal, sockets, observer, view, triggerResize } = setup();
    await settle();
    sockets[0].emitOpen();
    view.unmount();
    expect(terminal.disposed).toBe(1);
    expect(sockets[0].closed).toBe(1);
    expect(observer.disconnect).toHaveBeenCalled();
    triggerResize();
  });

  it("stays mounted but hidden when the tab is not visible", async () => {
    const { view } = setup({ visible: false });
    await settle();
    const section = document.querySelector(".lunac-terminal") as HTMLElement;
    expect(section.hidden).toBe(true);
    view.rerender(
      <TerminalView
        sessionId="t1"
        handshake={handshake}
        visible={false}
        terminalFactory={() => new FakeTerminal()}
        createSocket={() => new FakeSocket()}
      />,
    );
    expect(section.hidden).toBe(true);
  });
});
