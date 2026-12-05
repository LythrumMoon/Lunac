// @vitest-environment jsdom
import {
  act,
  cleanup,
  fireEvent,
  render,
  renderHook,
  screen,
} from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  ACTIVE_TAIL_THROTTLE_MS,
  CHAT_READING_WIDTH,
  ChatStream,
  useThrottledText,
  type ChatTurn,
} from "../src/renderer/windows/chat/ChatStream";

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

const completedTurn: ChatTurn = {
  id: "t1",
  revision: 3,
  user: "please edit",
  answer: "Changed C:\\work\\a.ts and **done**.",
  completed: true,
  tokens: 123,
  tokensPerSecond: 42.5,
  elapsedMs: 61_000,
  files: [
    { path: "C:\\work\\a.ts", status: "M", additions: 2, deletions: 1 },
  ],
  processCount: 2,
  process: <div>tool output</div>,
};

describe("useThrottledText", () => {
  it("publishes the active tail at most once per 60ms and bypasses completed text", () => {
    vi.useFakeTimers();
    const { result, rerender } = renderHook(
      ({ text, enabled }: { text: string; enabled: boolean }) =>
        useThrottledText(text, enabled),
      { initialProps: { text: "a", enabled: true } },
    );
    expect(result.current).toBe("a");

    rerender({ text: "ab", enabled: true });
    expect(result.current).toBe("a");

    act(() => {
      vi.advanceTimersByTime(ACTIVE_TAIL_THROTTLE_MS);
    });
    expect(result.current).toBe("ab");

    rerender({ text: "abc", enabled: false });
    expect(result.current).toBe("abc");
  });
});

describe("ChatStream", () => {
  it("centers a 1400px reading column and renders the completed footer", () => {
    const onCopy = vi.fn();
    const onFork = vi.fn();
    const onOpenFile = vi.fn();
    render(
      <ChatStream
        sessionId="s1"
        turns={[completedTurn]}
        onCopy={onCopy}
        onFork={onFork}
        onOpenFile={onOpenFile}
      />,
    );
    const stream = document.querySelector(".lunac-chat-stream")!;
    const inner = document.querySelector<HTMLElement>(".lunac-chat-stream__inner")!;
    expect(CHAT_READING_WIDTH).toBe(1400);
    expect(inner.style.maxWidth).toBe("1400px");
    expect(stream.getAttribute("data-session-id")).toBe("s1");
    expect(screen.getByText(/123 tokens · 42.5 tok\/s · 1m 01s/)).toBeTruthy();
    expect(screen.getByText("please edit")).toBeTruthy();
    expect(screen.getByText("done").tagName).toBe("STRONG");
    expect(screen.getByText("执行过程 · 2 项")).toBeTruthy();

    fireEvent.click(screen.getByText("Copy"));
    fireEvent.click(screen.getByText("Fork"));
    expect(onCopy).toHaveBeenCalledWith(completedTurn);
    expect(onFork).toHaveBeenCalledWith(completedTurn);

    fireEvent.click(screen.getByRole("button", { name: "C:\\work\\a.ts" }));
    expect(onOpenFile).toHaveBeenCalledWith("C:\\work\\a.ts");
  });

  it("clears the stream when hidden and remounts turns on session switch", () => {
    const { container, rerender } = render(
      <ChatStream sessionId="s1" turns={[completedTurn]} />,
    );
    const firstInner = container.querySelector(".lunac-chat-stream__inner");
    expect(firstInner).not.toBeNull();

    rerender(<ChatStream sessionId="s2" turns={[completedTurn]} />);
    const switched = container.querySelector(".lunac-chat-stream__inner");
    expect(switched).not.toBe(firstInner);
    expect(
      container.querySelector(".lunac-chat-stream")?.getAttribute("data-session-id"),
    ).toBe("s2");

    rerender(<ChatStream sessionId="s2" visible={false} turns={[completedTurn]} />);
    expect(container.firstChild).toBeNull();
  });

  it("loads earlier turns only when scrolling upward to the top", () => {
    const onLoadEarlier = vi.fn();
    render(
      <ChatStream
        sessionId="s1"
        turns={[]}
        hasEarlier
        onLoadEarlier={onLoadEarlier}
      />,
    );
    const stream = document.querySelector<HTMLElement>(".lunac-chat-stream")!;
    let top = 200;
    Object.defineProperty(stream, "scrollTop", {
      configurable: true,
      get: () => top,
      set: (value: number) => {
        top = value;
      },
    });
    Object.defineProperty(stream, "scrollHeight", { configurable: true, value: 1000 });
    Object.defineProperty(stream, "clientHeight", { configurable: true, value: 100 });

    fireEvent.scroll(stream);
    expect(onLoadEarlier).not.toHaveBeenCalled();

    top = 0;
    fireEvent.scroll(stream);
    expect(onLoadEarlier).toHaveBeenCalledTimes(1);
  });

  it("shows a centered Scroll to Bottom button when away from the bottom", () => {
    render(<ChatStream sessionId="s1" turns={[]} />);
    const stream = document.querySelector<HTMLElement>(".lunac-chat-stream")!;
    let top = 300;
    Object.defineProperty(stream, "scrollTop", {
      configurable: true,
      get: () => top,
      set: (value: number) => {
        top = value;
      },
    });
    Object.defineProperty(stream, "scrollHeight", { configurable: true, value: 1000 });
    Object.defineProperty(stream, "clientHeight", { configurable: true, value: 100 });
    const scrollTo = vi.fn();
    Object.defineProperty(stream, "scrollTo", { configurable: true, value: scrollTo });

    fireEvent.scroll(stream);
    const button = screen.getByRole("button", { name: "Scroll to Bottom" });
    expect(button).toBeTruthy();
    fireEvent.click(button);
    expect(scrollTo).toHaveBeenCalledWith({ top: 1000, behavior: "smooth" });
  });
});
