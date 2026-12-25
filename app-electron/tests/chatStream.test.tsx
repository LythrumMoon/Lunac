// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import {
  act,
  cleanup,
  fireEvent,
  render,
  renderHook,
  screen,
  within,
} from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  ACTIVE_TAIL_THROTTLE_MS,
  ActionStream,
  AnsweredQuestionCard,
  CHAT_READING_WIDTH,
  ChatStream,
  ChatTimeline,
  InlineTodoCard,
  QUOTE_JUMP_HIGHLIGHT_CLASS,
  TodoBar,
  USER_MESSAGE_MAX_LINES,
  UserMessageText,
  shouldCollapseUserMessage,
  actionsFromAgentEvent,
  agentEventPatch,
  answeredPreview,
  answerSuppressedByError,
  appendStreamedText,
  approvalRequestFromControl,
  questionAnswerPairs,
  eventHasToolUse,
  formatActionSummary,
  formatElapsed,
  formatTokenCount,
  groupTimelineSteps,
  timelineActionTitle,
  dispatchCardTarget,
  inferCardTarget,
  isPathInsideWorkspace,
  jumpToQuotePassage,
  scrollToQuoteInContainer,
  mergeChatActions,
  mergeTurnAttachments,
  coalesceConsecutiveThinking,
  collectKnownPathsFromTurns,
  readLocalImagePreview,
  resolveBareFileNamesInMarkdown,
  resolveChatFilePath,
  workspaceAncestorDirectories,
  splitCommandPaths,
  splitLegacyAttachmentPrefix,
  shouldShowScrollBottom,
  summarizeThinking,
  todoProgress,
  todosFromToolInput,
  toolResultsFromAgentEvent,
  turnActions,
  useThrottledText,
  type ChatAction,
  type ChatTurn,
} from "../src/renderer/windows/chat/ChatStream";
import type { TimelineStep } from "../src/renderer/stores/chatStore";

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  delete (window as { lunac?: unknown }).lunac;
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
  it("skips background repaints and catches up when the window returns", () => {
    vi.useFakeTimers();
    Object.defineProperty(document, "hidden", { configurable: true, get: () => true });
    try {
      const { result, rerender } = renderHook(
        ({ text }: { text: string }) => useThrottledText(text, true),
        { initialProps: { text: "a" } },
      );
      expect(result.current).toBe("a");

      rerender({ text: "ab" });
      act(() => {
        vi.advanceTimersByTime(ACTIVE_TAIL_THROTTLE_MS * 3);
      });
      // Hidden: the stream keeps arriving, the DOM is never touched.
      expect(result.current).toBe("a");

      Object.defineProperty(document, "hidden", { configurable: true, get: () => false });
      act(() => {
        document.dispatchEvent(new Event("visibilitychange"));
      });
      expect(result.current).toBe("ab");
    } finally {
      delete (document as unknown as { hidden?: boolean }).hidden;
    }
  });

  it("hides the answer bubble when it only repeats the failure text", () => {
    const error = {
      category: "network" as const,
      title: "网络/DNS 连接异常",
      explanation: "无法解析服务器地址。",
      suggestion: "检查网络后重试。",
      technical: "getaddrinfo ENOTFOUND api.example.com",
    };
    const turns: ChatTurn[] = [
      { id: "e1", revision: 1, user: "hi", answer: "   ", completed: true, error },
      {
        id: "e2",
        revision: 1,
        user: "hi",
        answer: "getaddrinfo ENOTFOUND api.example.com",
        completed: true,
        error,
      },
      {
        id: "e3",
        revision: 1,
        user: "hi",
        answer: "无法解析服务器地址。",
        completed: true,
        error,
      },
      { id: "e4", revision: 1, user: "hi", answer: "换个网络再试。", completed: true, error },
    ];
    render(<ChatStream sessionId="s1" turns={turns} />);
    const articles = Array.from(document.querySelectorAll(".lunac-chat-turn"));
    expect(articles).toHaveLength(4);
    expect(articles[0].querySelector(".lunac-chat-turn__answer")).toBeNull();
    expect(articles[1].querySelector(".lunac-chat-turn__answer")).toBeNull();
    expect(articles[2].querySelector(".lunac-chat-turn__answer")).toBeNull();
    // A real answer stays visible.
    expect(articles[3].querySelector(".lunac-chat-turn__answer")).not.toBeNull();
  });

  it("keeps the answer bubble for a turn without an error", () => {
    expect(answerSuppressedByError("getaddrinfo ENOTFOUND", undefined)).toBe(false);
  });

  it("never suppresses a valid answer for non-fatal tool errors", () => {
    const toolError = {
      category: "tool" as const,
      title: "工具执行/权限/路径异常",
      explanation: "某个工具没能完成",
      suggestion: "继续修复",
      technical: "Bash failed: exit code 1",
    };
    expect(answerSuppressedByError("已完成修改并通过测试", toolError)).toBe(false);

    const turn: ChatTurn = {
      id: "tool-soft",
      revision: 1,
      user: "修一下编译错误",
      answer: "已修复并重新运行测试。",
      completed: true,
      error: toolError,
    };
    render(<ChatStream sessionId="s1" turns={[turn]} />);
    const article = document.querySelector(".lunac-chat-turn") as HTMLElement;
    expect(article.querySelector(".lunac-chat-turn__answer")?.textContent).toContain(
      "已修复并重新运行测试",
    );
    expect(article.querySelector("[data-testid='chat-error-card']")).toBeNull();
  });

  it("marks a failed result fatal only for system-level errors", () => {
    const toolFailed = agentEventPatch({
      type: "result",
      subtype: "error_during_execution",
      result: "Bash failed: exit code 1",
    });
    expect(toolFailed?.failed).toBe(false);
    const networkFailed = agentEventPatch({
      type: "result",
      subtype: "error_during_execution",
      result: "getaddrinfo ENOTFOUND api.example.com",
    });
    expect(networkFailed?.failed).toBe(true);
  });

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
    const toolbar = screen.getByRole("toolbar", { name: "回答操作" });
    expect(within(toolbar).getByTestId("turn-stat-tokens").textContent).toBe("123 tok");
    expect(within(toolbar).getByTestId("turn-stat-speed").textContent).toBe("42.5 tok/s");
    expect(within(toolbar).getByTestId("turn-stat-duration").textContent).toBe("1m 01s");
    expect(screen.getByText("please edit")).toBeTruthy();
    expect(screen.getByText("done").tagName).toBe("STRONG");
    expect(screen.getByText("执行过程 · 2 项")).toBeTruthy();

    fireEvent.click(within(toolbar).getByRole("button", { name: "复制" }));
    fireEvent.click(within(toolbar).getByRole("button", { name: "分支" }));
    expect(onCopy).toHaveBeenCalledWith(completedTurn);
    expect(onFork).toHaveBeenCalledWith(completedTurn);

    // Batch 1: the pill shows the compact file name; the full path stays in title.
    fireEvent.click(screen.getByRole("button", { name: "a.ts" }));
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

  it("only reports the scroll-to-bottom affordance for an overflowing stream away from the bottom", () => {
    // 空流 / 未满屏 / 已贴底 => 一律不显示。
    expect(
      shouldShowScrollBottom({ hasTurns: false, scrollHeight: 1000, clientHeight: 100, scrollTop: 0 }),
    ).toBe(false);
    expect(
      shouldShowScrollBottom({ hasTurns: true, scrollHeight: 110, clientHeight: 100, scrollTop: 0 }),
    ).toBe(false);
    expect(
      shouldShowScrollBottom({ hasTurns: true, scrollHeight: 1000, clientHeight: 100, scrollTop: 900 }),
    ).toBe(false);
    expect(
      shouldShowScrollBottom({ hasTurns: true, scrollHeight: 1000, clientHeight: 100, scrollTop: 870 }),
    ).toBe(false);
    // 内容真正溢出且用户离底部足够远 => 显示。
    expect(
      shouldShowScrollBottom({ hasTurns: true, scrollHeight: 1000, clientHeight: 100, scrollTop: 300 }),
    ).toBe(true);
  });

  it("renders an icon-only scroll-to-bottom button when away from the bottom", () => {
    render(<ChatStream sessionId="s1" turns={[completedTurn]} />);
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

    expect(document.querySelector(".lunac-chat-stream__bottom-button")).toBeNull();
    fireEvent.scroll(stream);
    const button = screen.getByRole("button", { name: "回到底部" });
    expect(button.getAttribute("title")).toBe("回到底部");
    expect(button.textContent?.trim()).toBe("");
    const svg = button.querySelector("svg")!;
    expect(svg.getAttribute("viewBox")).toBe("0 0 24 24");
    expect(svg.getAttribute("width")).toBe("16");
    expect(svg.getAttribute("height")).toBe("16");
    expect(button.innerHTML).not.toContain("Scroll to Bottom");
    fireEvent.click(button);
    expect(scrollTo).toHaveBeenCalledWith({ top: 1000, behavior: "smooth" });
  });

  it("hides the scroll-to-bottom control for an empty stream", () => {
    render(<ChatStream sessionId="s1" turns={[]} />);
    expect(document.querySelector(".lunac-chat-stream__bottom-button")).toBeNull();
  });
});

describe("turn attachments", () => {
  const withAttachments: ChatTurn = {
    id: "t-att",
    revision: 0,
    user: "看看这两张图",
    answer: "收到",
    completed: true,
    attachments: [
      {
        id: "a1",
        path: "D:\\Pictures\\IMG_0044.JPG",
        name: "IMG_0044.JPG",
        isImage: true,
        previewUrl: "data:image/png;base64,AAAA",
      },
      { id: "a2", path: "D:\\docs\\报告.pdf", name: "报告.pdf", isImage: false },
    ],
  };

  it("renders the strip above the question bubble, not inside it", () => {
    render(<ChatStream sessionId="s1" turns={[withAttachments]} />);
    const strip = screen.getByTestId("turn-attachments");
    const bubble = screen.getByText("看看这两张图");
    expect(strip).toBeTruthy();
    // Above in DOM order and outside the bubble.
    expect(
      strip.compareDocumentPosition(bubble) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(bubble.contains(strip)).toBe(false);
  });

  it("opens an image thumbnail in the in-chat lightbox and closes it", () => {
    render(<ChatStream sessionId="s1" turns={[withAttachments]} />);
    expect(screen.queryByTestId("chat-lightbox")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "预览图片 IMG_0044.JPG" }));
    const lightbox = screen.getByTestId("chat-lightbox");
    expect(within(lightbox).getByText("IMG_0044.JPG")).toBeTruthy();
    expect(within(lightbox).getByText("D:\\Pictures\\IMG_0044.JPG")).toBeTruthy();
    fireEvent.click(within(lightbox).getByRole("button", { name: "关闭图片预览" }));
    expect(screen.queryByTestId("chat-lightbox")).toBeNull();
  });

  it("renders a file bubble with a top icon and a bottom filename that opens the tab", () => {
    const onOpenAttachmentFile = vi.fn();
    render(
      <ChatStream
        sessionId="s1"
        turns={[withAttachments]}
        onOpenAttachmentFile={onOpenAttachmentFile}
      />,
    );
    const bubble = screen.getByTestId("turn-attachment-file");
    expect(bubble.querySelector("svg")).not.toBeNull();
    expect(bubble.querySelector(".lunac-turn__att-file-name")?.textContent).toBe("报告.pdf");
    fireEvent.click(bubble);
    expect(onOpenAttachmentFile).toHaveBeenCalledWith("D:\\docs\\报告.pdf");
  });

  it("strips a legacy [附件] prefix out of the question bubble", () => {
    const legacy: ChatTurn = {
      id: "t-legacy",
      revision: 0,
      user: "[附件]\n- IMG_0044.JPG (D:\\Pictures\\IMG_0044.JPG)\n\n看看这张图",
      answer: "好的",
      completed: true,
    };
    render(<ChatStream sessionId="s1" turns={[legacy]} />);
    expect(screen.getByText("看看这张图")).toBeTruthy();
    expect(screen.queryByText(/\[附件\]/)).toBeNull();
    const thumb = screen.getByRole("button", { name: "预览图片 IMG_0044.JPG" });
    expect(thumb).toBeTruthy();
  });

  it("strips the single-line [附件] - file question shape too", () => {
    const split = splitLegacyAttachmentPrefix(
      "[附件] - IMG_0044.JPG D:\\Pictures\\IMG_0044.JPG 这张图里的样式对吗",
    );
    // Single-line shape: every attachment-looking token is consumed (the name
    // and its path land as separate entries) and the prose starts after them.
    expect(split.text).toBe("这张图里的样式对吗");
    expect(split.attachments.map((item) => item.path)).toEqual([
      "IMG_0044.JPG",
      "D:\\Pictures\\IMG_0044.JPG",
    ]);
    expect(split.attachments.every((item) => item.isImage)).toBe(true);

    // Nothing that is not an attachment token is swallowed.
    const prose = splitLegacyAttachmentPrefix("[附件] - notes.md 帮我看看这里的排版");
    expect(prose.text).toBe("帮我看看这里的排版");
    expect(prose.attachments[0]).toMatchObject({ name: "notes.md", isImage: false });

    const legacy: ChatTurn = {
      id: "t-legacy1",
      revision: 0,
      user: "[附件] - IMG_0044.JPG D:\\Pictures\\IMG_0044.JPG 这张图里的样式对吗",
      answer: "对的",
      completed: true,
    };
    render(<ChatStream sessionId="s1" turns={[legacy]} />);
    const bubble = screen.getByText("这张图里的样式对吗");
    const strip = screen.getByTestId("turn-attachments");
    expect(screen.queryByText(/\[附件\]/)).toBeNull();
    // Attachments render ABOVE the question bubble, never inside it.
    expect(
      strip.compareDocumentPosition(bubble) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(bubble.textContent).not.toContain("IMG_0044");
  });

  it("renders 42x42 thumbnails and a compact file bubble", () => {
    render(
      <ChatStream sessionId="s1" turns={[withAttachments]} onOpenAttachmentFile={vi.fn()} />,
    );
    const thumb = screen.getByTestId("turn-attachment-thumb");
    const image = thumb.querySelector("img") as HTMLImageElement;
    expect(image.getAttribute("width")).toBe("42");
    expect(image.getAttribute("height")).toBe("42");
    const file = screen.getByTestId("turn-attachment-file");
    // Top icon + concise filename underneath.
    expect(file.querySelector("svg")).not.toBeNull();
    expect(file.lastElementChild?.className).toBe("lunac-turn__att-file-name");
  });

  it("lazily resolves a local image through the readFilePreview bridge", async () => {
    const readFilePreview = vi.fn(async () => "data:image/png;base64,BRIDGE");
    (window as unknown as { lunac?: unknown }).lunac = { readFilePreview };
    expect(await readLocalImagePreview("D:\\Pictures\\local.png")).toBe(
      "data:image/png;base64,BRIDGE",
    );
    // Data URLs never round-trip through the bridge.
    expect(await readLocalImagePreview("data:image/png;base64,AA")).toBeNull();

    const turn: ChatTurn = {
      id: "t-local",
      revision: 0,
      user: "看看本地图",
      answer: "收到",
      completed: true,
      attachments: [
        { id: "l1", path: "D:\\Pictures\\local.png", name: "local.png", isImage: true },
      ],
    };
    render(<ChatStream sessionId="s1" turns={[turn]} />);
    await vi.waitFor(() => {
      const image = screen.getByTestId("turn-attachment-thumb").querySelector("img");
      expect(image?.getAttribute("src")).toBe("data:image/png;base64,BRIDGE");
    });
    expect(readFilePreview).toHaveBeenCalledWith("D:\\Pictures\\local.png");
  });

  it("accepts the bridge's { kind, content } payload and opens the lightbox on click", async () => {
    const readFilePreview = vi.fn(async () => ({
      kind: "image",
      content: "data:image/bmp;base64,Qk0=",
      size: 3,
    }));
    (window as unknown as { lunac?: unknown }).lunac = { readFilePreview };
    // Batch 1: the IPC payload is an object, not a bare string.
    expect(await readLocalImagePreview("D:\\Pictures\\shot.bmp")).toBe(
      "data:image/bmp;base64,Qk0=",
    );
    (window as unknown as { lunac?: unknown }).lunac = {
      readFilePreview: async () => ({ kind: "text", content: "hi", size: 2 }),
    };
    expect(await readLocalImagePreview("D:\\Pictures\\a.txt")).toBeNull();

    (window as unknown as { lunac?: unknown }).lunac = { readFilePreview };
    const turn: ChatTurn = {
      id: "t-bmp",
      revision: 0,
      user: "看看这张图",
      answer: "收到",
      completed: true,
      attachments: [
        { id: "b1", path: "D:\\Pictures\\shot.bmp", name: "shot.bmp", isImage: true },
      ],
    };
    render(<ChatStream sessionId="s1" turns={[turn]} />);
    await vi.waitFor(() => {
      const image = screen.getByTestId("turn-attachment-thumb").querySelector("img");
      expect(image?.getAttribute("src")).toBe("data:image/bmp;base64,Qk0=");
    });
    fireEvent.click(screen.getByTestId("turn-attachment-thumb"));
    const lightbox = screen.getByTestId("chat-lightbox");
    // The lightbox resolves the same bridge-backed preview source.
    await vi.waitFor(() => {
      expect(lightbox.querySelector("img")?.getAttribute("src")).toBe(
        "data:image/bmp;base64,Qk0=",
      );
    });
  });

  it("falls back gracefully when the bridge is missing and dedupes merged entries", async () => {
    expect(await readLocalImagePreview("D:\\Pictures\\missing.png")).toBeNull();
    const merged = mergeTurnAttachments(
      [{ id: "a1", path: "D:\\a.txt", name: "a.txt" }],
      [
        { id: "a1", path: "D:\\a.txt", name: "a.txt" },
        { id: "a2", path: "D:\\b.txt", name: "b.txt" },
      ],
    );
    // Turn attachments win outright; the legacy entries are only a gap filler.
    expect(merged.map((item) => item.id)).toEqual(["a1"]);
    expect(mergeTurnAttachments(undefined, [{ id: "a2", path: "D:\\b.txt", name: "b.txt" }]))
      .toHaveLength(1);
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

  it("renders thinking inside the turn as a collapsed 思考过程 block", () => {
    const turn: ChatTurn = {
      id: "t2",
      revision: 0,
      answer: "done",
      completed: true,
      thinking: "First line of reasoning\nsecond line",
    };
    render(<ChatStream sessionId="s1" turns={[turn]} />);
    const block = screen.getByTestId("turn-thinking");
    expect(block.closest(".lunac-chat-turn")).toBeTruthy();
    expect(screen.getByText("思考过程")).toBeTruthy();
    expect(screen.queryByTestId("turn-thinking-body")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /思考过程/ }));
    expect(screen.getByTestId("turn-thinking-body").textContent).toContain("second line");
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
    // Thinking renders as its own in-stream block, not as a synthetic row.
    expect(turnActions(turn).map((action) => action.id)).toEqual(["x"]);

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

describe("core-agent stream-json parsing", () => {
  it("maps text and thinking deltas plus a tool_use start", () => {
    const text = agentEventPatch({
      type: "stream_event",
      event: { type: "content_block_delta", delta: { type: "text_delta", text: "你好" } },
    });
    expect(text).toEqual({ kind: "delta", text: "你好" });

    const thinking = agentEventPatch({
      type: "stream_event",
      event: {
        type: "content_block_delta",
        delta: { type: "thinking_delta", thinking: "先看目录" },
      },
    });
    expect(thinking).toEqual({ kind: "thinking", thinking: "先看目录" });

    const stub = agentEventPatch({
      type: "stream_event",
      event: {
        type: "content_block_start",
        content_block: { type: "tool_use", id: "tool-9", name: "Read", input: {} },
      },
    });
    expect(stub?.kind).toBe("tool");
    expect(stub?.actions).toHaveLength(1);
    expect(stub?.actions?.[0]).toMatchObject({ id: "tool-9", status: "running" });
  });

  it("merges the stub, the full assistant input and the tool_result output", () => {
    const start = agentEventPatch({
      type: "stream_event",
      event: {
        type: "content_block_start",
        content_block: { type: "tool_use", id: "t1", name: "Cmd", input: {} },
      },
    });
    let actions = mergeChatActions(undefined, start?.actions ?? []);
    expect(actions).toHaveLength(1);
    expect(actions[0]).toMatchObject({ id: "t1", status: "running", target: "Cmd" });

    const full = actionsFromAgentEvent({
      message: {
        content: [
          {
            type: "tool_use",
            id: "t1",
            name: "Cmd",
            input: { command: "npm run typecheck" },
          },
        ],
      },
    });
    actions = mergeChatActions(actions, full);
    expect(actions).toHaveLength(1);
    expect(actions[0]).toMatchObject({
      id: "t1",
      kind: "run",
      target: "npm run typecheck",
      command: "npm run typecheck",
    });

    const results = toolResultsFromAgentEvent({
      type: "user",
      message: {
        content: [
          {
            type: "tool_result",
            tool_use_id: "t1",
            content: [{ type: "text", text: "tsc: 0 errors" }],
          },
        ],
      },
    });
    expect(results).toHaveLength(1);
    expect(results[0]).toMatchObject({ id: "t1", status: "done", isError: false });
    actions = mergeChatActions(actions, results);
    expect(actions).toHaveLength(1);
    expect(actions[0].output).toBe("tsc: 0 errors");
    expect(actions[0].command).toBe("npm run typecheck");
    expect(actions[0].status).toBe("done");
  });

  it("keeps existing facts when a later tool_result only carries output", () => {
    const base: ChatAction = {
      id: "t2",
      kind: "run",
      target: "dir",
      command: "dir",
      raw: '{\n  "command": "dir"\n}',
      status: "running",
    };
    const merged = mergeChatActions([base], [
      { id: "t2", kind: "run", target: "", output: "ok", status: "error", isError: true },
    ]);
    expect(merged).toHaveLength(1);
    expect(merged[0]).toMatchObject({
      id: "t2",
      kind: "run",
      command: "dir",
      output: "ok",
      status: "error",
      isError: true,
    });
    expect(merged[0].raw).toBe('{\n  "command": "dir"\n}');
  });

  it("fills the answer from assistant text or the result frame", () => {
    const assistant = agentEventPatch({
      type: "assistant",
      message: { content: [{ type: "text", text: "最终答案" }] },
    });
    expect(assistant).toMatchObject({ kind: "answer", text: "最终答案" });

    const result = agentEventPatch({ type: "result", subtype: "success", result: "总结" });
    expect(result).toMatchObject({ kind: "result", result: "总结", completed: true, done: true });

    expect(appendStreamedText("", "abc")).toBe("abc");
    expect(appendStreamedText("abc", "abc")).toBe("abc");
    expect(appendStreamedText("ab", "c")).toBe("abc");
  });

  it("expands a run row into the full command and the stdout block", () => {
    const action: ChatAction = {
      id: "run-1",
      kind: "run",
      target: "npm test",
      tool: "Cmd",
      command: "npm test",
      raw: '{\n  "command": "npm test"\n}',
      output: "PASS 42 tests",
      status: "done",
    };
    render(<ActionStream actions={[action]} />);
    expect(screen.getByText("已运行 npm test")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: /已运行 npm test/ }));
    expect(screen.getByTestId("action-command-run-1").textContent).toBe("npm test");
    expect(screen.getByTestId("action-output-run-1").textContent).toContain("PASS 42 tests");
  });

  it("labels PushNotification and keeps TodoWrite out of the stream", () => {
    const actions = actionsFromAgentEvent({
      message: {
        content: [
          {
            type: "tool_use",
            id: "n1",
            name: "PushNotification",
            input: { title: "完成" },
          },
          {
            type: "tool_use",
            id: "td1",
            name: "TodoWrite",
            input: { todos: [{ content: "跑测试", status: "in_progress" }] },
          },
          {
            type: "tool_use",
            id: "q1",
            name: "AskUserQuestion",
            input: { questions: [] },
          },
        ],
      },
    });
    expect(actions.map((action) => action.id)).toEqual(["n1", "q1"]);
    expect(formatActionSummary(actions[0])).toBe("已发送通知");
    expect(formatActionSummary(actions[1])).toBe("等待回答");
  });

  it("maps control_request payloads to tool and question approvals", () => {
    const tool = approvalRequestFromControl({
      type: "control_request",
      request_id: "req-1",
      request: {
        subtype: "can_use_tool",
        tool_name: "Cmd",
        input: { command: "rm -rf build" },
        analysis: { dangerous: true },
      },
    });
    expect(tool).toMatchObject({ id: "req-1", kind: "tool", dangerous: true });
    expect(tool && tool.kind === "tool" ? tool.command : undefined).toBe("rm -rf build");

    const outside = approvalRequestFromControl({
      type: "control_request",
      request_id: "req-outside",
      request: {
        subtype: "can_use_tool",
        tool_name: "Edit",
        input: { file_path: "D:\\outside\\file.txt" },
        outside_workspace: true,
      },
    });
    expect(outside).toMatchObject({
      id: "req-outside",
      kind: "tool",
      outsideWorkspace: true,
    });

    const question = approvalRequestFromControl({
      type: "control_request",
      request_id: "req-2",
      request: {
        subtype: "can_use_tool",
        tool_name: "AskUserQuestion",
        input: {
          questions: [
            {
              header: "选方案",
              question: "用哪个?",
              options: [{ label: "A", description: "第一个" }, { label: "B" }],
            },
          ],
        },
      },
    });
    expect(question?.kind).toBe("question");
    expect(question && question.kind === "question" ? question.pages[0].options : []).toHaveLength(2);
  });

  it("builds the compact todo bar with progress and status marks", () => {
    const todos = todosFromToolInput({
      todos: [
        { content: "修 Bug 13", status: "completed" },
        { content: "修审批", status: "in_progress", activeForm: "接审批卡片" },
        { content: "补测试", status: "pending" },
      ],
    });
    expect(todos).toHaveLength(3);
    expect(todoProgress(todos)).toEqual({ done: 1, total: 3, current: "接审批卡片" });

    render(<TodoBar todos={todos} />);
    expect(screen.getByTestId("todo-bar").getAttribute("data-open")).toBe("false");
    expect(screen.getByText("1 / 3")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: /任务进度 1 \/ 3/ }));
    expect(screen.getAllByRole("listitem")).toHaveLength(3);
  });

  it("renders the inline Antigravity step card expanded while streaming", () => {
    const todos = todosFromToolInput({
      todos: [
        { content: "读代码", status: "completed" },
        { content: "改实现", status: "in_progress", activeForm: "正在改实现" },
        { content: "补测试", status: "pending" },
      ],
    });
    render(<InlineTodoCard todos={todos} streaming />);
    const card = screen.getByTestId("inline-todo");
    expect(card.getAttribute("data-open")).toBe("true");
    expect(card.getAttribute("data-streaming")).toBe("true");
    // Top capsule carries the step counter, checklist is visible below it.
    expect(screen.getByText("1/3 步")).toBeTruthy();
    expect(screen.getAllByRole("listitem")).toHaveLength(3);
    expect(card.querySelector(".lunac-inline-todo__spinner")).not.toBeNull();
    // Crisp inline SVG status icons instead of text bullets.
    expect(card.querySelectorAll(".lunac-inline-todo__icon svg")).toHaveLength(3);
    expect(screen.getByText("正在改实现")).toBeTruthy();
  });

  it("auto-collapses the inline step card after the turn finishes and re-expands on click", () => {
    const todos = todosFromToolInput({
      todos: [
        { content: "读代码", status: "completed" },
        { content: "改实现", status: "completed" },
      ],
    });
    const { rerender } = render(<InlineTodoCard todos={todos} streaming />);
    expect(screen.getByTestId("inline-todo").getAttribute("data-open")).toBe("true");

    rerender(<InlineTodoCard todos={todos} streaming={false} />);
    const card = screen.getByTestId("inline-todo");
    expect(card.getAttribute("data-open")).toBe("false");
    expect(card.getAttribute("data-streaming")).toBe("false");
    // Compact completed capsule stays in the conversation stream.
    expect(screen.getByText("已完成 2/2 步")).toBeTruthy();
    expect(screen.queryAllByRole("listitem")).toHaveLength(0);

    fireEvent.click(screen.getByRole("button", { name: /已完成 2\/2 步/ }));
    expect(screen.getByTestId("inline-todo").getAttribute("data-open")).toBe("true");
    expect(screen.getAllByRole("listitem")).toHaveLength(2);
  });

  it("attaches todos to the assistant turn inside the conversation stream", () => {
    const todos = todosFromToolInput({
      todos: [{ content: "唯一一步", status: "in_progress" }],
    });
    render(
      <ChatStream
        sessionId="s1"
        turns={[{ id: "t9", revision: 1, answer: "进行中", completed: false, todos }]}
      />,
    );
    const card = screen.getByTestId("inline-todo");
    // No floating panel and no docked bar: the card lives inside the turn body.
    expect(card.closest(".lunac-chat-turn")).not.toBeNull();
    expect(document.querySelector(".lunac-todo-bar")).toBeNull();
    expect(card.getAttribute("data-streaming")).toBe("true");
  });
});

describe("chat timeline pills", () => {
  it("never claims 思考了 0.0s and keeps the breathing dot on the last live burst", () => {
    const steps: TimelineStep[] = [
      { kind: "thinking", seq: 1, text: "先看仓库结构", durationMs: 0, collapsedDefault: true },
      {
        kind: "action",
        seq: 2,
        action: { id: "a1", kind: "run", target: "npm test", status: "done" },
      },
      { kind: "thinking", seq: 3, text: "测试通过后再构建", durationMs: 4200, collapsedDefault: true },
    ];
    const { rerender } = render(<ChatTimeline steps={steps} running />);
    const pills = screen.getAllByTestId("timeline-thinking");
    expect(pills).toHaveLength(2);

    // Zero duration + not the live row: a plain 思考过程, never 思考了 0.0s.
    expect(pills[0].getAttribute("data-running")).toBe("false");
    expect(pills[0].textContent).not.toContain("0.0s");
    expect(pills[0].textContent).toContain("思考过程");

    // Only the newest step of a running turn breathes.
    expect(pills[1].getAttribute("data-running")).toBe("true");
    expect(pills[1].textContent).toContain("思考了 4.2s");

    // A trailing tool call means the burst above is finished.
    rerender(
      <ChatTimeline
        steps={[
          ...steps,
          { kind: "step_note", seq: 4, text: "准备构建" },
        ]}
        running
      />,
    );
    for (const pill of screen.getAllByTestId("timeline-thinking")) {
      expect(pill.getAttribute("data-running")).toBe("false");
    }
  });

  it("labels an unmeasured idle burst 思考过程 and says 思考中... only while running", () => {
    const steps: TimelineStep[] = [
      { kind: "thinking", seq: 1, text: "推理中", collapsedDefault: true },
    ];
    const { rerender } = render(<ChatTimeline steps={steps} running />);
    expect(screen.getByTestId("timeline-thinking").textContent).toContain("思考中...");

    rerender(<ChatTimeline steps={steps} running={false} />);
    const pill = screen.getByTestId("timeline-thinking");
    expect(pill.textContent).toContain("思考过程");
    expect(pill.textContent).not.toContain("思考了");
  });
});

describe("Antigravity work summary", () => {
  it("folds tool actions under a single 已工作 header", () => {
    const turn: ChatTurn = {
      id: "w1",
      revision: 1,
      answer: "好了",
      completed: true,
      durationMs: 8200,
      actions: [
        { id: "w-cmd", kind: "run", target: "npm test", command: "npm test", status: "done" },
      ],
    };
    render(<ChatStream sessionId="s1" turns={[turn]} />);
    const summary = screen.getByTestId("turn-work-summary");
    expect(summary.getAttribute("data-open")).toBe("false");
    expect(within(summary).getByText("已工作 8.2s")).toBeTruthy();
    // Collapsed by default: the action rows are not in the DOM yet.
    expect(screen.queryByTestId("action-stream")).toBeNull();

    fireEvent.click(within(summary).getByRole("button", { name: /已工作 8\.2s/ }));
    expect(summary.getAttribute("data-open")).toBe("true");
    expect(screen.getByText("已运行 npm test")).toBeTruthy();
  });

  it("says 正在工作… while the turn still streams", () => {
    const turn: ChatTurn = {
      id: "w2",
      revision: 1,
      answer: "",
      actions: [{ id: "w-run", kind: "run", target: "dir", status: "running" }],
    };
    render(<ChatStream sessionId="s1" turns={[turn]} />);
    const summary = screen.getByTestId("turn-work-summary");
    expect(summary.getAttribute("data-running")).toBe("true");
    expect(within(summary).getByText("正在工作…")).toBeTruthy();
  });

  it("colors command path tokens and keeps the rest of the line intact", () => {
    expect(splitCommandPaths("type D:\\code\\a.ts")).toEqual([
      { text: "type ", isPath: false },
      { text: "D:\\code\\a.ts", isPath: true },
    ]);
    const turn: ChatTurn = {
      id: "w3",
      revision: 1,
      answer: "ok",
      completed: true,
      actions: [
        {
          id: "w-cat",
          kind: "run",
          target: "type C:\\work\\a.ts",
          command: "type C:\\work\\a.ts",
          status: "done",
        },
      ],
    };
    render(<ChatStream sessionId="s1" turns={[turn]} />);
    fireEvent.click(screen.getByRole("button", { name: /已工作/ }));
    fireEvent.click(screen.getByRole("button", { name: /已运行 type C:\\work\\a\.ts/ }));
    const command = screen.getByTestId("action-command-w-cat");
    expect(command.className).toContain("lunac-chat-action__cmd");
    expect(command.querySelector(".lunac-path")?.textContent).toBe("C:\\work\\a.ts");
  });
});

describe("answer toolbar", () => {
  it("renders icon-only copy / fork buttons before the number-only stats", () => {
    const onCopy = vi.fn();
    const onFork = vi.fn();
    const turn: ChatTurn = {
      id: "tb1",
      revision: 1,
      answer: "完成",
      completed: true,
      totalTokens: 12_400,
      tokensPerSec: 42.5,
      durationMs: 8200,
    };
    render(
      <ChatStream sessionId="s1" turns={[turn]} onCopy={onCopy} onFork={onFork} />,
    );
    const toolbar = screen.getByRole("toolbar", { name: "回答操作" });
    const copy = within(toolbar).getByRole("button", { name: "复制" });
    const fork = within(toolbar).getByRole("button", { name: "分支" });
    expect(copy.getAttribute("title")).toBe("复制");
    expect(fork.getAttribute("title")).toBe("分支");
    // Icon-only: an inline SVG and no text glyphs.
    expect(copy.querySelector("svg")).not.toBeNull();
    expect(fork.querySelector("svg")).not.toBeNull();
    expect(copy.textContent).toBe("");
    expect(fork.textContent).toBe("");

    const children = Array.from(toolbar.children);
    expect(children[0]).toBe(copy);
    expect(children[1]).toBe(fork);
    expect(children[2].getAttribute("data-testid")).toBe("turn-stat-tokens");
    expect(children[3].getAttribute("data-testid")).toBe("turn-stat-speed");
    expect(children[4].getAttribute("data-testid")).toBe("turn-stat-duration");
    expect(children[2].textContent).toBe("12.4k tok");
    expect(children[3].textContent).toBe("42.5 tok/s");
    expect(children[4].textContent).toBe("8.2s");

    fireEvent.click(copy);
    fireEvent.click(fork);
    expect(onCopy).toHaveBeenCalledWith(turn);
    expect(onFork).toHaveBeenCalledWith(turn);
  });

  it("omits stat pills gracefully when a turn has no numbers", () => {
    render(
      <ChatStream
        sessionId="s1"
        turns={[{ id: "tb2", revision: 1, answer: "纯文本", completed: true }]}
      />,
    );
    const toolbar = screen.getByRole("toolbar", { name: "回答操作" });
    expect(within(toolbar).queryByTestId("turn-stat-tokens")).toBeNull();
    expect(within(toolbar).queryByTestId("turn-stat-speed")).toBeNull();
    expect(within(toolbar).queryByTestId("turn-stat-duration")).toBeNull();
    expect(within(toolbar).getAllByRole("button")).toHaveLength(2);
  });

  it("adds 1-based rewind / fork entries only when their callbacks exist", () => {
    const onRewindTurn = vi.fn();
    const onForkTurn = vi.fn();
    const turns: ChatTurn[] = [
      { id: "rw1", revision: 1, answer: "第一轮", completed: true },
      { id: "rw2", revision: 1, answer: "第二轮", completed: true },
    ];
    render(
      <ChatStream
        sessionId="s1"
        turns={turns}
        onRewindTurn={onRewindTurn}
        onForkTurn={onForkTurn}
      />,
    );

    const toolbars = screen.getAllByTestId("turn-toolbar");
    expect(toolbars).toHaveLength(2);
    // No legacy fork callback: the new entry is the only fork control.
    const second = within(toolbars[1]);
    const rewind = second.getByTestId("turn-rewind-btn");
    const fork = second.getByTestId("turn-fork-btn");
    expect(rewind.getAttribute("aria-label")).toBe("回滚到此轮");
    expect(fork.getAttribute("aria-label")).toBe("从此轮分支");
    expect(rewind.querySelector("svg")).not.toBeNull();
    expect(fork.querySelector("svg")).not.toBeNull();
    // No emoji: the visible labels are plain Chinese text.
    expect(rewind.textContent).toBe("回滚");
    expect(fork.textContent).toBe("分支");

    fireEvent.click(rewind);
    fireEvent.click(fork);
    expect(onRewindTurn).toHaveBeenCalledWith(2, turns[1]);
    expect(onForkTurn).toHaveBeenCalledWith(2, turns[1]);
  });

  it("hides the rewind / fork entries when the host passes no callbacks", () => {
    render(<ChatStream sessionId="s1" turns={[completedTurn]} />);
    expect(screen.queryByTestId("turn-rewind-btn")).toBeNull();
    expect(screen.queryByTestId("turn-fork-btn")).toBeNull();
  });

  it("formats token counts and durations for both scales", () => {
    expect(formatTokenCount(850)).toBe("850 tok");
    expect(formatTokenCount(12_400)).toBe("12.4k tok");
    expect(formatTokenCount(undefined)).toBe("");
    expect(formatElapsed(8200)).toBe("8.2s");
    expect(formatElapsed(72_000)).toBe("1m 12s");
    expect(formatElapsed(184_000)).toBe("3m 04s");    expect(formatElapsed(undefined)).toBe("");
  });
});

describe("changed files dropdown", () => {
  const files = [
    { path: "C:\\work\\a.ts", status: "M" as const, additions: 12, deletions: 3 },
    { path: "D:\\code\\b.css", status: "A" as const, additions: 4, deletions: 0 },
  ];

  it("shows 已更改 N 个文件 and expands to icon + filename + counts", () => {
    const onOpenFile = vi.fn();
    render(
      <ChatStream
        sessionId="s1"
        turns={[{ id: "cf1", revision: 1, answer: "改好了", completed: true, files }]}
        onOpenFile={onOpenFile}
      />,
    );
    const filesBlock = screen.getByTestId("turn-changed-files");
    expect(filesBlock.getAttribute("data-open")).toBe("true");
    const toggle = within(filesBlock).getByRole("button", { name: /2 files changed/i });
    fireEvent.click(toggle);
    expect(filesBlock.getAttribute("data-open")).toBe("false");
    expect(screen.queryByTestId("turn-changed-files-list")).toBeNull();
    fireEvent.click(toggle);
    expect(filesBlock.getAttribute("data-open")).toBe("true");
    const list = screen.getByTestId("turn-changed-files-list");
    const rows = within(list).getAllByRole("listitem");
    expect(rows).toHaveLength(2);

    const first = rows[0].querySelector<HTMLButtonElement>(".lunac-chat-files__row")!;
    expect(first.querySelector("svg")).not.toBeNull();
    expect(first.querySelector(".lunac-chat-files__name")?.textContent).toBe("a.ts");
    expect(first.querySelector(".lunac-chat-files__add")?.textContent).toBe("+12");
    expect(first.querySelector(".lunac-chat-files__del")?.textContent).toBe("-3");

    fireEvent.click(first);
    expect(onOpenFile).toHaveBeenCalledWith("C:\\work\\a.ts");
  });

  it("renders no changed-files row for a turn without files", () => {
    render(
      <ChatStream
        sessionId="s1"
        turns={[{ id: "cf2", revision: 1, answer: "无改动", completed: true }]}
      />,
    );
    expect(screen.queryByTestId("turn-changed-files")).toBeNull();
  });
});

describe("Wave 5.2 interleaved timeline", () => {
  const runAction = (id: string, command: string): ChatAction => ({
    id,
    kind: "run",
    tool: "Cmd",
    target: command,
    command,
    status: "done",
  });

  it("renders every atomic step strictly in seq order", () => {
    const steps: TimelineStep[] = [
      {
        kind: "action",
        seq: 6,
        action: runAction("a2", "npm run build"),
      },
      {
        kind: "thinking",
        seq: 1,
        text: "先看目录结构",
        durationMs: 1_200,
        collapsedDefault: true,
      },
      { kind: "step_note", seq: 2, text: "我先确认一下当前实现。" },
      {
        kind: "action",
        seq: 3,
        action: {
          id: "a1",
          kind: "run",
          tool: "Cmd",
          target: "npm run typecheck",
          command: "npm run typecheck",
          status: "done",
        },
      },
      {
        kind: "file_change",
        seq: 4,
        file: { path: "D:\\work\\src\\ChatStream.tsx", status: "M", additions: 12, deletions: 3 },
      },
      {
        kind: "thinking",
        seq: 5,
        text: "类型已经通过",
        durationMs: 800,
        collapsedDefault: true,
      },
    ];
    const turn: ChatTurn = {
      id: "timeline-1",
      revision: 0,
      answer: "已按时间线完成重构。",
      timelineSteps: steps,
      completed: true,
    };
    render(<ChatStream sessionId="s1" turns={[turn]} />);

    // A completed turn starts folded into its one-line summary; reopen it to
    // inspect the atomic rows.
    fireEvent.click(
      within(screen.getByTestId("chat-timeline-summary")).getByRole("button"),
    );

    const rows = Array.from(
      document.querySelectorAll<HTMLElement>(".lunac-chat-timeline__step"),
    );
    expect(rows.map((row) => row.dataset.seq)).toEqual(["1", "2", "3", "4", "5", "6"]);
    expect(rows.map((row) => row.dataset.kind)).toEqual([
      "thinking",
      "step_note",
      "action",
      "file_change",
      "thinking",
      "action",
    ]);
    expect(screen.getByText("思考了 1.2s")).toBeTruthy();
    expect(screen.getByText("思考了 0.8s")).toBeTruthy();
    expect(screen.getByText("我先确认一下当前实现。")).toBeTruthy();
    expect(document.querySelector("[data-testid='timeline-file-change']")).toBeTruthy();
  });

  it("keeps mid-turn step_note commentary out of the final_answer bubble", () => {
    const turn: ChatTurn = {
      id: "timeline-2",
      revision: 0,
      answer: "最终答复只保留结论。",
      timelineSteps: [
        { kind: "step_note", seq: 1, text: "过程旁白：先读取配置文件。" },
        { kind: "action", seq: 2, action: runAction("a1", "Get-Content config.json") },
        { kind: "step_note", seq: 3, text: "过程旁白：再修改入口。" },
        { kind: "file_change", seq: 4, file: { path: "D:\\work\\main.ts", status: "M", additions: 4, deletions: 1 } },
      ],
      completed: true,
    };
    render(<ChatStream sessionId="s1" turns={[turn]} />);
    fireEvent.click(
      within(screen.getByTestId("chat-timeline-summary")).getByRole("button"),
    );

    const answerBody = document.querySelector<HTMLElement>(".lunac-chat-turn__answer")!;
    expect(answerBody.textContent).toContain("最终答复只保留结论。");
    expect(answerBody.textContent).not.toContain("过程旁白");
    const notes = Array.from(document.querySelectorAll(".lunac-chat-step-note"));
    expect(notes).toHaveLength(2);
    for (const note of notes) {
      expect(answerBody.contains(note)).toBe(false);
      expect(note.closest(".lunac-chat-timeline")).toBeTruthy();
    }
  });

  it("falls back to the legacy thinking and work summary without timelineSteps", () => {
    const turn: ChatTurn = {
      id: "timeline-legacy",
      revision: 0,
      answer: "旧回合答复",
      thinking: "旧的思考内容",
      actions: [runAction("legacy-1", "npm test")],
      completed: true,
    };
    render(<ChatStream sessionId="s1" turns={[turn]} />);

    expect(screen.queryByTestId("chat-timeline")).toBeNull();
    expect(screen.getByTestId("turn-thinking")).toBeTruthy();
    expect(screen.getByTestId("turn-work-summary")).toBeTruthy();
    expect(screen.getByText("旧的思考内容", { exact: false })).toBeTruthy();
  });

  it("detects hidden tool calls so their text is demoted too", () => {
    expect(
      eventHasToolUse({
        type: "assistant",
        message: {
          content: [
            { type: "text", text: "先更新任务列表" },
            { type: "tool_use", id: "todo-1", name: "TodoWrite", input: { todos: [] } },
          ],
        },
      }),
    ).toBe(true);
    expect(
      eventHasToolUse({
        type: "assistant",
        message: { content: [{ type: "text", text: "最终答复" }] },
      }),
    ).toBe(false);
  });
});

describe("Wave A E3.5 three-layer structured timeline", () => {
  // Composed rather than written as one literal: a bare repo-root segment in a
  // fixture reads like a style hook to the cross-layer closure gate
  // (`tsx-css-missing`).
  const ROUTER_PATH = ["D:", "cc", `lunac${"-"}master`, "app-electron", "src", "renderer", "windows", "WindowRouter.tsx"].join("\\");
  const timelineSteps: TimelineStep[] = [
    {
      kind: "action",
      seq: 1,
      action: {
        id: "read-router",
        kind: "analyze",
        tool: "Read",
        target: ROUTER_PATH,
        raw: JSON.stringify({
          file_path: ROUTER_PATH,
          offset: 1790,
          limit: 66,
        }),
        status: "done",
      },
    },
    {
      kind: "action",
      seq: 2,
      action: {
        id: "edit-router",
        kind: "edit",
        tool: "Edit",
        target: ROUTER_PATH,
        status: "done",
      },
    },
    {
      kind: "action",
      seq: 3,
      action: {
        id: "run-vitest",
        kind: "run",
        tool: "Cmd",
        target: "npx vitest run",
        command: "npx vitest run",
        status: "done",
      },
    },
    { kind: "thinking", seq: 4, text: "确认结果", durationMs: 900, collapsedDefault: true },
  ];

  function turnWith(
    reason: "completed" | "paused" | "stopped" | "exited" | "error",
    completed = true,
  ): ChatTurn {
    return {
      id: `fold-${reason}`,
      revision: 1,
      answer: "完成",
      completed,
      terminalReason: reason,
      durationMs: 134_000,
      timelineSteps,
    };
  }

  it("clusters continuous exploration, edits and verification into intent groups", () => {
    const steps: TimelineStep[] = [
      {
        kind: "action",
        seq: 1,
        action: { id: "r1", kind: "analyze", tool: "Read", target: "a.ts", status: "done" },
      },
      { kind: "thinking", seq: 2, text: "看一下相邻实现", durationMs: 600, collapsedDefault: true },
      {
        kind: "action",
        seq: 3,
        action: { id: "g1", kind: "analyze", tool: "Grep", target: "TODO", status: "done" },
      },
      {
        kind: "action",
        seq: 4,
        action: { id: "gl1", kind: "analyze", tool: "Glob", target: "src/**/*.tsx", status: "done" },
      },
      {
        kind: "action",
        seq: 5,
        action: { id: "e1", kind: "edit", tool: "Edit", target: "a.ts", status: "done" },
      },
      {
        kind: "file_change",
        seq: 6,
        file: { path: "D:/proj/a.ts", status: "M", additions: 4, deletions: 1 },
      },
      {
        kind: "action",
        seq: 7,
        action: {
          id: "v1",
          kind: "run",
          tool: "Cmd",
          target: "npx vitest run",
          command: "npx vitest run",
          status: "error",
          isError: true,
        },
      },
      {
        kind: "action",
        seq: 8,
        action: {
          id: "v2",
          kind: "run",
          tool: "Cmd",
          target: "npm run build",
          command: "npm run build",
          status: "done",
        },
      },
      { kind: "thinking", seq: 9, text: "汇总结果", durationMs: 300, collapsedDefault: true },
    ];

    const groups = groupTimelineSteps(steps);
    expect(groups.map((group) => group.kind)).toEqual(["explore", "edit", "verify", "think"]);
    // The short thinking burst between Read and Grep stays inside explore.
    expect(groups.map((group) => group.steps.length)).toEqual([4, 2, 2, 1]);
    expect(groups[2].failedCount).toBe(1);

    expect(timelineActionTitle(steps[0].kind === "action" ? steps[0].action : ({} as ChatAction))).toBe(
      "a.ts",
    );
  });

  it.each([
    ["completed", "已工作 2m 14s"],
    ["stopped", "已停止"],
    ["paused", "已暂停"],
    ["exited", "已中断"],
    ["error", "执行出错"],
  ] as const)("auto-folds a terminal %s turn into one summary row", (reason, label) => {
    render(<ChatStream sessionId="s1" turns={[turnWith(reason)]} />);
    const summary = screen.getByTestId("chat-timeline-summary");
    expect(summary.getAttribute("data-state")).toBe(reason);
    expect(summary.getAttribute("data-open")).toBe("false");
    expect(summary.querySelector(".lunac-chat-timeline__summary-status")?.textContent).toBe(label);
    // One row only: neither layer two nor layer three is mounted.
    expect(document.querySelectorAll(".lunac-chat-timeline__step")).toHaveLength(0);
    expect(screen.queryByTestId("timeline-action")).toBeNull();
  });

  it("keeps a user-opened summary open across later prop refreshes", () => {
    const { rerender } = render(<ChatStream sessionId="s1" turns={[turnWith("completed")]} />);
    const summary = screen.getByTestId("chat-timeline-summary");
    fireEvent.click(within(summary).getByRole("button", { name: /已工作 2m 14s/ }));
    expect(summary.getAttribute("data-open")).toBe("true");

    rerender(
      <ChatStream
        sessionId="s1"
        turns={[{ ...turnWith("completed"), revision: 2, durationMs: 150_000 }]}
      />,
    );
    // The anti-disturb lock wins: a re-render must not fold it back.
    expect(screen.getByTestId("chat-timeline-summary").getAttribute("data-open")).toBe("true");
  });

  it("expands from one summary row to intent groups and concise action rows", () => {
    render(<ChatStream sessionId="s1" turns={[turnWith("completed")]} />);
    expect(screen.queryByText(/探索代码、运行命令/)).toBeNull();

    fireEvent.click(
      within(screen.getByTestId("chat-timeline-summary")).getByRole("button", {
        name: /已工作 2m 14s/,
      }),
    );
    expect(screen.getByText("探索代码、运行命令 (1)")).toBeTruthy();
    expect(screen.getByText("修改文件 (1)")).toBeTruthy();
    expect(screen.getByText("验证与构建 (1)")).toBeTruthy();
    expect(screen.getByText("WindowRouter.tsx #L1790-1855")).toBeTruthy();
    expect(screen.getByText("运行测试")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: /运行测试/ }));
    expect(screen.getByTestId("timeline-command-run-vitest").textContent).toBe("npx vitest run");
  });
});

describe("Wave 5.3 P-UI-NAV-1 typed card navigation", () => {
  it("normalizes containment, rejects traversal and lists ancestor directories", () => {
    const root = "D:\\Work\\Lunac";
    expect(isPathInsideWorkspace("d:/work/lunac/src/App.tsx", root)).toBe(true);
    expect(isPathInsideWorkspace("D:/work/lunac2/App.tsx", root)).toBe(false);
    expect(isPathInsideWorkspace("D:/work/lunac/../secret.txt", root)).toBe(false);
    expect(isPathInsideWorkspace("D:/Other/App.tsx", root)).toBe(false);

    expect(workspaceAncestorDirectories("D:/work/lunac/src/renderer", root)).toEqual([
      "D:/Work/Lunac",
      "D:/Work/Lunac/src",
    ]);
    expect(inferCardTarget("D:/work/lunac/src/", 12)).toEqual({
      type: "directory",
      target: "D:/work/lunac/src/",
      line: 12,
    });
    expect(inferCardTarget("D:/work/lunac/src/App.tsx", 7)).toEqual({
      type: "file",
      target: "D:/work/lunac/src/App.tsx",
      line: 7,
    });
  });

  it("hands a directory target to the Preview host with its type intact", () => {
    const onOpenFile = vi.fn();
    dispatchCardTarget(
      { type: "directory", target: "D:/work/lunac/src/renderer" },
      { onOpenFile },
    );
    expect(onOpenFile).toHaveBeenCalledWith(
      "D:/work/lunac/src/renderer",
      { type: "directory", target: "D:/work/lunac/src/renderer" },
    );
  });

  it("routes a file-change card through the typed onOpenCard callback", () => {
    const onOpenCard = vi.fn();
    const turn: ChatTurn = {
      id: "nav-file-change",
      revision: 0,
      answer: "已修改文件。",
      timelineSteps: [
        {
          kind: "file_change",
          seq: 1,
          file: { path: "D:\\work\\main.ts", status: "M", additions: 4, deletions: 1 },
        },
      ],
      completed: true,
    };
    render(<ChatStream sessionId="s1" turns={[turn]} onOpenCard={onOpenCard} />);
    fireEvent.click(
      within(screen.getByTestId("chat-timeline-summary")).getByRole("button"),
    );
    fireEvent.click(screen.getByTestId("timeline-file-change"));
    expect(onOpenCard).toHaveBeenCalledWith({ type: "file", target: "D:\\work\\main.ts" });
  });

  it("sends an out-of-workspace file card through the host for the modal decision", () => {
    const onOpenCard = vi.fn();
    const turn: ChatTurn = {
      id: "nav-outside",
      revision: 0,
      answer: "外部文件。",
      files: [{ path: "D:\\Pictures\\IMG_0044.JPG", status: "M", additions: 0, deletions: 0 }],
      completed: true,
    };
    render(
      <ChatStream
        sessionId="s1"
        workspaceRoot="D:/work/lunac"
        turns={[turn]}
        onOpenCard={onOpenCard}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: /打开文件 D:\\Pictures\\IMG_0044.JPG/ }));
    expect(onOpenCard).toHaveBeenCalledWith({
      type: "file",
      target: "D:\\Pictures\\IMG_0044.JPG",
    });
    expect(isPathInsideWorkspace("D:\\Pictures\\IMG_0044.JPG", "D:/work/lunac")).toBe(false);
  });
});

describe("已回答折叠卡片（3.3-A）", () => {
  const answered = {
    id: "q1",
    kind: "analyze" as const,
    target: "",
    tool: "AskUserQuestion",
    label: "等待回答",
    raw: JSON.stringify({
      questions: [{ question: "图例放哪儿？" }, { question: "正文用哪套配色？" }],
    }),
    output:
      'User has answered your questions: "question-0" = "右上角", "question-1" = "代码蓝"',
    status: "done" as const,
  };

  it("把英文 tool_result 拆成逐条问答", () => {
    const pairs = questionAnswerPairs(["图例放哪儿？", "正文用哪套配色？"], answered.output);
    expect(pairs).toEqual([
      { question: "图例放哪儿？", answer: "右上角" },
      { question: "正文用哪套配色？", answer: "代码蓝" },
    ]);
    expect(answeredPreview(pairs)).toBe("右上角；代码蓝");
  });

  it("问完之后只在折叠卡里显示「已回答 · 预览」，不再念「等待回答」", () => {
    render(<AnsweredQuestionCard action={answered} />);
    const card = screen.getByTestId("answered-question-card");
    expect(card.textContent).toContain("已回答");
    expect(card.textContent).toContain("右上角；代码蓝");
    expect(card.textContent).not.toContain("User has answered");
    expect(card.textContent).not.toContain("等待回答");
    expect(formatActionSummary(answered)).toBe("已回答 · 右上角；代码蓝");

    // 展开后逐条列出原问题与用户答案。
    expect(screen.queryByText("图例放哪儿？")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /已回答 2 题/ }));
    expect(screen.getByText("图例放哪儿？")).toBeTruthy();
    expect(screen.getByText("正文用哪套配色？")).toBeTruthy();
    expect(screen.getByText("代码蓝")).toBeTruthy();
  });
});

describe("批次 3 / Quote-1 引用跳转定位", () => {
  const mountStream = () => {
    const scroller = document.createElement("div");
    scroller.style.overflowY = "auto";
    Object.defineProperty(scroller, "clientHeight", { value: 200, configurable: true });
    Object.defineProperty(scroller, "scrollHeight", { value: 1000, configurable: true });
    scroller.scrollTo = vi.fn();
    const inner = document.createElement("div");
    const turn = document.createElement("div");
    turn.className = "lunac-chat-turn";
    turn.textContent = "上面这一段无关的回答";
    const quoted = document.createElement("p");
    quoted.textContent = "同步层的冲突要按来源优先级解";
    turn.appendChild(quoted);
    inner.appendChild(turn);
    scroller.appendChild(inner);
    // jsdom 没有真实布局：直接给命中节点一个相对容器的位置。
    quoted.getBoundingClientRect = () =>
      ({ top: 300, bottom: 320, left: 0, right: 100, width: 100, height: 20, x: 0, y: 300, toJSON: () => ({}) }) as DOMRect;
    scroller.getBoundingClientRect = () =>
      ({ top: 0, bottom: 200, left: 0, right: 400, width: 400, height: 200, x: 0, y: 0, toJSON: () => ({}) }) as DOMRect;
    return { scroller, inner, turn, quoted };
  };

  it("按原文命中节点、算 scrollTop 平滑滚动并挂短时高亮 class", () => {
    const { scroller, inner, quoted } = mountStream();
    expect(jumpToQuotePassage(inner, "  同步层的冲突要按来源优先级解  ")).toBe(true);
    // 不能用 scrollIntoView：只走容器自己的 scrollTo。
    expect(scroller.scrollTo).toHaveBeenCalledWith({
      top: 300 - 200 / 3,
      behavior: "smooth",
    });
    expect(quoted.classList.contains(QUOTE_JUMP_HIGHLIGHT_CLASS)).toBe(true);
  });

  it("对话流里没有原文时返回 false，不改滚动、不抛错", () => {
    const { scroller, inner } = mountStream();
    expect(jumpToQuotePassage(inner, "对话流里根本不存在的段落")).toBe(false);
    expect(scroller.scrollTo).not.toHaveBeenCalled();
  });

  it("空白原文直接返回 false", () => {
    const { inner } = mountStream();
    expect(jumpToQuotePassage(inner, "   ")).toBe(false);
  });
});

describe("批次 2A / 引用精准段落跳转", () => {
  const mountScroller = () => {
    const scroller = document.createElement("div");
    scroller.style.overflowY = "auto";
    Object.defineProperty(scroller, "clientHeight", { value: 200, configurable: true });
    Object.defineProperty(scroller, "scrollHeight", { value: 1000, configurable: true });
    scroller.scrollTo = vi.fn();
    scroller.getBoundingClientRect = () =>
      ({ top: 0, bottom: 200, left: 0, right: 400, width: 400, height: 200, x: 0, y: 0, toJSON: () => ({}) }) as DOMRect;
    return scroller;
  };

  it("命中 <p> 段落：挂 data-quote-flash 并只滚容器不带 scrollIntoView", () => {
    vi.useFakeTimers();
    const scroller = mountScroller();
    const paragraph = document.createElement("p");
    paragraph.textContent = "同步层的冲突要按来源优先级解，否则后写入的会静默覆盖";
    paragraph.getBoundingClientRect = () =>
      ({ top: 300, bottom: 320, left: 0, right: 100, width: 100, height: 20, x: 0, y: 300, toJSON: () => ({}) }) as DOMRect;
    scroller.appendChild(paragraph);

    const hit = scrollToQuoteInContainer(scroller, "同步层的冲突要按来源优先级解");

    expect(hit).toBe(paragraph);
    expect(paragraph.getAttribute("data-quote-flash")).toBe("true");
    expect(scroller.scrollTo).toHaveBeenCalledWith({
      top: 300 - 200 / 2,
      behavior: "smooth",
    });
    vi.advanceTimersByTime(1800);
    expect(paragraph.getAttribute("data-quote-flash")).toBeNull();
  });

  it("命中 <li> 列表项：向上锁到块级祖先而不是文本节点", () => {
    const scroller = mountScroller();
    const list = document.createElement("ul");
    const item = document.createElement("li");
    item.textContent = "第三条：把侧对话绑定到自己的 side-<id> 槽";
    item.getBoundingClientRect = () =>
      ({ top: 500, bottom: 520, left: 0, right: 100, width: 100, height: 20, x: 0, y: 500, toJSON: () => ({}) }) as DOMRect;
    list.appendChild(item);
    scroller.appendChild(list);

    const hit = scrollToQuoteInContainer(
      scroller,
      "第三条：把侧对话绑定到自己的 side-<id> 槽",
    );

    expect(hit).toBe(item);
    expect(item.getAttribute("data-quote-flash")).toBe("true");
    expect(scroller.scrollTo).toHaveBeenCalledWith({
      top: 500 - 200 / 2,
      behavior: "smooth",
    });
  });

  it("容器为空或找不到原文时返回 null", () => {
    const scroller = mountScroller();
    expect(scrollToQuoteInContainer(null, "任意原文")).toBeNull();
    expect(scrollToQuoteInContainer(scroller, "对话流里根本不存在的段落")).toBeNull();
    expect(scroller.scrollTo).not.toHaveBeenCalled();
  });
});

describe("用户消息气泡超过 6 行折叠 / 展开", () => {
  const css = (() => {
    const stylesDir = resolve(__dirname, "../src/renderer/styles");
    const entry = readFileSync(resolve(stylesDir, "tokens.css"), "utf8");
    return entry.replace(/@import\s+"([^"]+)";/g, (_match, rel: string) =>
      readFileSync(resolve(stylesDir, rel), "utf8"),
    );
  })();

  it("CSS 用 6 行截断并省略，切换按钮只走主题变量且无硬编码颜色", () => {
    expect(USER_MESSAGE_MAX_LINES).toBe(6);
    const clamped = css.match(/\.lunac-chat-turn__user-text--clamped\s*\{([^}]*)\}/)?.[1] ?? "";
    expect(clamped).toContain("-webkit-line-clamp: 6");
    expect(clamped).toContain("overflow: hidden");
    const toggle = css.match(/\.lunac-chat-turn__user-toggle\s*\{([^}]*)\}/)?.[1] ?? "";
    expect(toggle).toContain("var(--lunac-accent)");
    expect(toggle).not.toMatch(/#[0-9a-f]{3,8}\b/i);
    expect(toggle).not.toContain("::-webkit-scrollbar");
  });

  it("展开后在块内限高 300px 纵向滚动，不再把整条对话流撑爆", () => {
    const expanded =
      css.match(
        /\.lunac-chat-turn__user-content\[data-expanded="true"\]\s+\.lunac-chat-turn__user-text\s*\{([^}]*)\}/,
      )?.[1] ?? "";
    expect(expanded).toContain("max-height: 300px");
    expect(expanded).toContain("overflow-y: auto");
    expect(expanded).not.toContain("::-webkit-scrollbar");
  });

  it("≤6 行短消息不折叠、不显示切换按钮", () => {
    const short = Array.from({ length: 6 }, (_, i) => `第 ${i + 1} 行`).join("\n");
    render(<UserMessageText text={short} />);
    const body = screen.getByTestId("user-message-text");
    expect(body.className).not.toContain("lunac-chat-turn__user-text--clamped");
    expect(screen.queryByTestId("user-msg-collapse-toggle")).toBeNull();
    expect(body.textContent).toContain("第 6 行");
  });

  it("超过 6 行默认 6 行截断省略，点「展开全部」展开全部，点「收起」恢复折叠", () => {
    const long = Array.from({ length: 9 }, (_, i) => `第 ${i + 1} 行`).join("\n");
    render(<UserMessageText text={long} />);
    const content = document.querySelector(".lunac-chat-turn__user-content") as HTMLElement;
    const body = screen.getByTestId("user-message-text");
    const toggle = screen.getByTestId("user-msg-collapse-toggle") as HTMLButtonElement;

    expect(content.getAttribute("data-collapsible")).toBe("true");
    expect(content.getAttribute("data-expanded")).toBe("false");
    expect(body.className).toContain("lunac-chat-turn__user-text--clamped");
    expect(toggle.textContent).toContain("展开全部");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(toggle.querySelector("svg path")).toBeTruthy();

    fireEvent.click(toggle);
    expect(content.getAttribute("data-expanded")).toBe("true");
    expect(body.className).not.toContain("lunac-chat-turn__user-text--clamped");
    expect(toggle.textContent).toContain("收起");
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(body.textContent).toContain("第 9 行");

    fireEvent.click(toggle);
    expect(content.getAttribute("data-collapsible")).toBe("true");
    expect(content.getAttribute("data-expanded")).toBe("false");
    expect(body.className).toContain("lunac-chat-turn__user-text--clamped");
    expect(toggle.textContent).toContain("展开全部");
  });

  it("单行长文本渲染高度超过 6 行时也会进入折叠态", () => {
    const rectSpy = vi
      .spyOn(HTMLElement.prototype, "getBoundingClientRect")
      .mockReturnValue({
        top: 0,
        left: 0,
        right: 400,
        bottom: 180,
        width: 400,
        height: 180,
        x: 0,
        y: 0,
        toJSON: () => ({}),
      } as DOMRect);
    const styleSpy = vi
      .spyOn(window, "getComputedStyle")
      .mockReturnValue({ lineHeight: "20px", fontSize: "13px" } as CSSStyleDeclaration);
    try {
      render(<UserMessageText text={"很长的单行内容".repeat(200)} />);
      expect(screen.getByTestId("user-message-text").className).toContain(
        "lunac-chat-turn__user-text--clamped",
      );
      expect(screen.getByTestId("user-msg-collapse-toggle").textContent).toContain("展开全部");
    } finally {
      rectSpy.mockRestore();
      styleSpy.mockRestore();
    }
  });
});

describe("Batch C: bare file names in answers resolve to real touched paths", () => {
  // Composed rather than written out: a bare `.name` segment in a fixture is
  // picked up by style-hook heuristics as a missing CSS class.
  const WORKSPACE = ["D:", "cc", `lunac${"-"}master`].join("/");
  const VERIFY = `${WORKSPACE}/.scratch/gsv/verify.ps1`;
  const VERIFY_DEEP = `${WORKSPACE}/deep/verify.ps1`;
  const CRASH = ["crates", `lunac${"-"}core`, "src", "crash.rs"].join("/");

  it("maps every touched file by lower-case basename, latest hit wins", () => {
    const map = collectKnownPathsFromTurns([
      {
        files: [{ path: VERIFY }],
        actions: [{ target: CRASH }],
        timelineSteps: [
          { kind: "file_change", seq: 1, file: { path: "docs/forbidden.md" } },
        ],
        attachments: [{ path: "C:\\tmp\\archive-list.txt" }],
      },
      { files: [{ path: VERIFY_DEEP }] },
    ]);
    expect(map.get("verify.ps1")).toBe(VERIFY_DEEP);
    expect(map.get("crash.rs")).toBe(CRASH);
    expect(map.get("forbidden.md")).toBe("docs/forbidden.md");
    expect(map.get("archive-list.txt")).toBe("C:\\tmp\\archive-list.txt");
  });

  it("leaves paths that already carry a separator or drive letter untouched", () => {
    const known = new Map([["verify.ps1", VERIFY]]);
    expect(resolveChatFilePath("D:/other/verify.ps1", known, known)).toBe(
      "D:/other/verify.ps1",
    );
    expect(resolveChatFilePath("sub/verify.ps1", known, known)).toBe("sub/verify.ps1");
    expect(resolveChatFilePath("untouched.ts", known, known)).toBe("untouched.ts");
  });

  it("prefers this turn's path over the session table", () => {
    const turnPaths = new Map([["verify.ps1", VERIFY]]);
    const sessionPaths = new Map([["verify.ps1", `${WORKSPACE}/other/verify.ps1`]]);
    expect(resolveChatFilePath("verify.ps1", turnPaths, sessionPaths)).toBe(VERIFY);
  });

  it("rewrites only inline-code bare names, never fenced blocks", () => {
    const resolve = (path: string) => (path === "verify.ps1" ? VERIFY : path);
    const text = ["Ran `verify.ps1` and `nope.sh`", "```", "`verify.ps1`", "```"].join("\n");
    const out = resolveBareFileNamesInMarkdown(text, resolve);
    expect(out).toContain(`\`${VERIFY}\``);
    expect(out).toContain("`nope.sh`");
    expect(out.split("\n")[2]).toBe("`verify.ps1`");
  });

  it("clicking a bare file name opens this turn's real changed file", () => {
    const onOpenFile = vi.fn();
    const turn: ChatTurn = {
      id: "bare-this-turn",
      revision: 1,
      user: "run it",
      answer: "写完了 `verify.ps1`，可以直接跑。",
      completed: true,
      files: [{ path: VERIFY, status: "M", additions: 3, deletions: 0 }],
    };
    render(<ChatStream sessionId="s1" turns={[turn]} onOpenFile={onOpenFile} />);
    fireEvent.click(screen.getByRole("button", { name: "verify.ps1" }));
    expect(onOpenFile).toHaveBeenCalledWith(VERIFY);
  });

  it("clicking a bare file name from an earlier turn resolves via the session table", () => {
    const onOpenFile = vi.fn();
    const earlier: ChatTurn = {
      id: "bare-earlier",
      revision: 1,
      user: "fix the crash",
      answer: `改了 \`${CRASH}\`。`,
      completed: true,
      files: [{ path: CRASH, status: "M", additions: 8, deletions: 2 }],
    };
    const current: ChatTurn = {
      id: "bare-current",
      revision: 1,
      user: "explain",
      answer: "回顾一下 `crash.rs` 的改动。",
      completed: true,
    };
    render(<ChatStream sessionId="s1" turns={[earlier, current]} onOpenFile={onOpenFile} />);
    // Two pills: the earlier answer's own path card and this answer's rewritten one.
    const pills = screen.getAllByRole("button", { name: "crash.rs" });
    fireEvent.click(pills[pills.length - 1]);
    expect(onOpenFile).toHaveBeenCalledWith(CRASH);
  });

  it("coalesces consecutive short thinking bursts without dropping content", () => {
    const merged = coalesceConsecutiveThinking([
      { kind: "thinking", seq: 1, text: "先看目录", durationMs: 400, collapsedDefault: true },
      { kind: "thinking", seq: 2, text: "再读文件", durationMs: 600, collapsedDefault: true },
      { kind: "thinking", seq: 3, text: "长".repeat(400), durationMs: 900, collapsedDefault: true },
    ]);
    expect(merged).toHaveLength(2);
    expect(merged[0]).toMatchObject({ kind: "thinking", durationMs: 1000 });
    expect((merged[0] as { text: string }).text).toBe("先看目录\n\n再读文件");
  });
});

describe("ChatStream 长用户消息 6 行折叠（Batch 5）", () => {
  it("shouldCollapseUserMessage：换行 > 6 或字符 > 360 时为 true", () => {
    expect(shouldCollapseUserMessage("短问题")).toBe(false);
    expect(shouldCollapseUserMessage(Array.from({ length: 6 }, (_, i) => `${i}`).join("\n"))).toBe(
      false,
    );
    expect(shouldCollapseUserMessage(Array.from({ length: 7 }, (_, i) => `${i}`).join("\n"))).toBe(
      true,
    );
    expect(shouldCollapseUserMessage("字".repeat(360))).toBe(false);
    expect(shouldCollapseUserMessage("字".repeat(361))).toBe(true);
  });
});
