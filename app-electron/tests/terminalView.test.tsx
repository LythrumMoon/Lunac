// @vitest-environment jsdom
import { act, cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { DaemonHandshake } from "../src/renderer/api/types";
import {
  TerminalView,
  encodeTerminalInput,
  isCopyShortcut,
  isPasteShortcut,
  terminalWsUrl,
  type ResizeObserverLike,
  type TerminalHandle,
  type TerminalSocketLike,
} from "../src/renderer/windows/preview/TerminalView";

const handshake: DaemonHandshake = { port: 53421, token: "0123456789abcdef", pid: 7 };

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

function setup() {
  const terminal = new FakeTerminal();
  const sockets: FakeSocket[] = [];
  let resizeCallback: (() => void) | null = null;
  const observer: ResizeObserverLike = {
    observe: vi.fn(),
    disconnect: vi.fn(),
  };
  const view = render(
    <TerminalView
      sessionId="t1"
      handshake={handshake}
      terminalFactory={() => terminal}
      createSocket={(url) => {
        const socket = new FakeSocket();
        (socket as FakeSocket & { url?: string }).url = url;
        sockets.push(socket);
        return socket;
      }}
      createResizeObserver={(callback) => {
        resizeCallback = callback;
        return observer;
      }}
    />,
  );
  return {
    terminal,
    sockets,
    observer,
    view,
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
});

describe("TerminalView", () => {
  it("opens xterm, connects the socket and writes output frames", async () => {
    const { terminal, sockets } = setup();
    await act(async () => {
      await Promise.resolve();
    });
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

  it("reports new cols/rows when ResizeObserver fires", async () => {
    const { terminal, sockets, triggerResize } = setup();
    await act(async () => {
      await Promise.resolve();
    });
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
    await act(async () => {
      await Promise.resolve();
    });
    sockets[0].emitOpen();
    terminal.selection = "selected";
    expect(
      terminal.keyHandler?.({ type: "keydown", ctrlKey: true, shiftKey: true, key: "C" } as KeyboardEvent),
    ).toBe(false);
    expect(writeText).toHaveBeenCalledWith("selected");

    // Plain Ctrl+C copies only when there is a selection; otherwise the shell
    // receives the interrupt.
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
    await act(async () => {
      await Promise.resolve();
    });
    expect(readText).toHaveBeenCalled();
    expect(sockets[0].sent).toContain(encodeTerminalInput("pasted"));
  });

  it("focuses the terminal on open and on container click", async () => {
    const { terminal, sockets } = setup();
    await act(async () => {
      await Promise.resolve();
    });
    sockets[0].emitOpen();
    expect(terminal.focused).toBeGreaterThanOrEqual(1);

    const section = document.querySelector(".lunac-terminal") as HTMLElement;
    expect(section.tabIndex).toBe(0);
    const before = terminal.focused;
    fireEvent.mouseDown(section);
    expect(terminal.focused).toBe(before + 1);
  });

  it("disposes the terminal and closes the socket on unmount", async () => {
    const { terminal, sockets, observer, view, triggerResize } = setup();
    await act(async () => {
      await Promise.resolve();
    });
    sockets[0].emitOpen();
    view.unmount();
    expect(terminal.disposed).toBe(1);
    expect(sockets[0].closed).toBe(1);
    expect(observer.disconnect).toHaveBeenCalled();
    triggerResize();
  });

  it("stays mounted but hidden when the tab is not visible", async () => {
    const { view } = setup();
    await act(async () => {
      await Promise.resolve();
    });
    view.rerender(
      <TerminalView
        sessionId="t1"
        handshake={handshake}
        visible={false}
        terminalFactory={() => new FakeTerminal()}
        createSocket={() => new FakeSocket()}
      />,
    );
    const section = document.querySelector(".lunac-terminal") as HTMLElement;
    expect(section.hidden).toBe(true);
  });
});
