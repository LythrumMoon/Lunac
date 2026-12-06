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
  ActionStream,
  CHAT_READING_WIDTH,
  ChatStream,
  actionsFromAgentEvent,
  formatActionSummary,
  mergeChatActions,
  summarizeThinking,
  turnActions,
  useThrottledText,
  type ChatAction,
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

describe("compact action stream", () => {
  const actions: ChatAction[] = [
    { id: "a1", kind: "analyze", target: "src/app.ts", raw: "Read src/app.ts (120 lines)" },
    {
      id: "a2",
      kind: "edit",
      target: "src/app.ts",
      additions: 3,
      deletions: 1,
      raw: "--- old\n+++ new",
      diffPath: "src/app.ts",
      diffLine: 12,
    },
    { id: "a3", kind: "run", target: "npm test", raw: "PASS 42 tests" },
  ];

  it("formats crisp single-line summaries", () => {
    expect(formatActionSummary(actions[0])).toBe("已分析 src/app.ts");
    expect(formatActionSummary(actions[1])).toBe("已修改 src/app.ts (+3/-1)");
    expect(formatActionSummary(actions[2])).toBe("已运行 npm test");
    expect(formatActionSummary({ id: "t", kind: "think", target: "plan" })).toBe("已思考 plan");
    expect(
      formatActionSummary({ id: "e", kind: "edit", target: "a.ts" }),
    ).toBe("已修改 a.ts");
  });

  it("collapses raw text by default and expands on click", () => {
    render(<ActionStream actions={actions} />);
    expect(screen.getByText("已分析 src/app.ts")).toBeTruthy();
    expect(screen.queryByTestId("action-raw-a1")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: /已分析 src\/app\.ts/ }));
    expect(screen.getByTestId("action-raw-a1").textContent).toContain("Read src/app.ts");
    fireEvent.click(screen.getByRole("button", { name: /已分析 src\/app\.ts/ }));
    expect(screen.queryByTestId("action-raw-a1")).toBeNull();
  });

  it("jumps to the diff from edit lines", () => {
    const onOpenDiff = vi.fn();
    render(<ActionStream actions={actions} onOpenDiff={onOpenDiff} />);
    fireEvent.click(screen.getByRole("button", { name: "查看差异 src/app.ts" }));
    expect(onOpenDiff).toHaveBeenCalledWith("src/app.ts", 12);
  });

  it("default-collapses thinking inside a chat turn", () => {
    const turn: ChatTurn = {
      id: "t2",
      revision: 0,
      answer: "done",
      completed: true,
      thinking: "First line of reasoning\nsecond line",
    };
    render(<ChatStream sessionId="s1" turns={[turn]} />);
    expect(screen.getByText("已思考 First line of reasoning")).toBeTruthy();
    expect(screen.queryByTestId("action-raw-t2:thinking")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /已思考 First line of reasoning/ }));
    expect(screen.getByTestId("action-raw-t2:thinking").textContent).toContain("second line");
  });

  it("summarizes and merges tool actions without duplicates", () => {
    expect(summarizeThinking("\n  first  \nsecond", 80)).toBe("first");
    expect(summarizeThinking("x".repeat(20), 10)).toBe("xxxxxxx...");
    const turn: ChatTurn = {
      id: "t3",
      revision: 0,
      answer: "",
      thinking: "hmm",
      actions: [{ id: "x", kind: "run", target: "ls" }],
    };
    expect(turnActions(turn).map((action) => action.id)).toEqual(["t3:thinking", "x"]);

    const parsed = actionsFromAgentEvent({
      type: "tool_use",
      id: "tool-1",
      name: "Edit",
      input: { file_path: "src/a.ts", old_string: "a", new_string: "b" },
    });
    expect(parsed).toHaveLength(1);
    expect(parsed[0]).toMatchObject({
      id: "tool-1",
      kind: "edit",
      target: "src/a.ts",
      diffPath: "src/a.ts",
    });
    const merged = mergeChatActions([parsed[0]], parsed);
    expect(merged).toHaveLength(1);
  });
});
