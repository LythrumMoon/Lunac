// @vitest-environment jsdom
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
  CHAT_READING_WIDTH,
  ChatStream,
  InlineTodoCard,
  TodoBar,
  actionsFromAgentEvent,
  agentEventPatch,
  appendStreamedText,
  approvalRequestFromControl,
  formatActionSummary,
  mergeChatActions,
  summarizeThinking,
  todoProgress,
  todosFromToolInput,
  toolResultsFromAgentEvent,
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

    fireEvent.click(screen.getByText("复制"));
    fireEvent.click(screen.getByText("分支"));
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
