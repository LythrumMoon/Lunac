// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  SIDE_CHATS_STORAGE_KEY,
  SIDE_CHAT_DEFAULT_TITLE,
  SIDE_CHAT_STORAGE_KEY,
  SideChatController,
  SideChatDrawer,
  sideChatQuote,
  sideChatTitle,
} from "../src/renderer/windows/chat/SideChatDrawer";

afterEach(cleanup);
// The controller restores its sessions from localStorage, so each test starts
// from an empty store instead of inheriting the previous test's conversation.
beforeEach(() => window.localStorage.clear());

describe("sideChatQuote", () => {
  it("prefixes every line and clips at 4000 UTF-16 units", () => {
    expect(sideChatQuote("hello\nworld")).toBe("侧对话引用：\n> hello\n> world");
    expect(sideChatQuote("")).toBe("");
    const long = sideChatQuote("a".repeat(4001));
    expect(long.endsWith("…")).toBe(true);
    expect(long.length).toBeLessThan(4020);
  });

  it("never splits a surrogate pair", () => {
    const text = `${"a".repeat(3999)}😀`;
    const quote = sideChatQuote(text);
    expect(quote).not.toMatch(/[\uD800-\uDBFF]$/);
    expect(quote.endsWith("…")).toBe(true);
  });
});

describe("sideChatTitle", () => {
  it("keeps the first 24 characters of the first message", () => {
    expect(sideChatTitle("  你好  世界  ")).toBe("你好 世界");
    expect(sideChatTitle("a".repeat(30))).toBe(`${"a".repeat(23)}…`);
    expect(sideChatTitle("   ")).toBe(SIDE_CHAT_DEFAULT_TITLE);
  });

  it("summarizes the intent and drops attachment noise", () => {
    // 主对话标题规则：附件噪音先剥掉，再加意图关键词。
    const titled = sideChatTitle("[附件]\n- notes.md (D:/w/notes.md)\n帮我看看这个函数");
    expect(titled).toBe("帮我看看这个函数");
    expect(titled).not.toContain("附件");
    // 主题里已经有「重构」就不再叠前缀；主题之外的关键词才补一层。
    expect(sideChatTitle("重构这一块的历史菜单")).toBe("重构这一块的历史菜单");
    expect(sideChatTitle("refactor the menu")).toBe("重构 · refactor the menu");
    expect(sideChatTitle("这一块的历史菜单怎么改")).toBe("这一块的历史菜单怎么改");
  });
});

describe("SideChatController", () => {
  it("streams a reply and only completes it on finish", () => {
    const sent: string[] = [];
    const controller = new SideChatController({
      sender: (text) => {
        sent.push(text);
        return true;
      },
    });
    expect(controller.send("what is this?")).toBe(true);
    expect(sent).toEqual(["what is this?"]);
    expect(controller.busy).toBe(true);

    controller.receiveDelta("answer ");
    controller.receiveDelta("text");
    let messages = controller.getSnapshot().messages;
    expect(messages[0]).toEqual({ text: "what is this?", mine: true, complete: true });
    expect(messages[1]).toEqual({ text: "answer text", mine: false, complete: false });

    controller.finish("final answer");
    messages = controller.getSnapshot().messages;
    expect(messages[1]).toEqual({ text: "final answer", mine: false, complete: true });
    expect(controller.busy).toBe(false);
  });

  it("reports a failed send without pretending the message went out", () => {
    const controller = new SideChatController({ sender: () => false });
    expect(controller.send("hello")).toBe(false);
    expect(controller.getSnapshot().error).toContain("发送失败");
    expect(controller.getSnapshot().messages).toHaveLength(0);
    controller.clearError();
    expect(controller.getSnapshot().error).toBeNull();
  });

  it("stops, clears and tracks main-context sync", () => {
    const controller = new SideChatController({
      sender: () => true,
      contextSnapshot: () => ({ messages: [{ role: "user", content: "main" }] }),
    });
    controller.send("question");
    controller.stop();
    expect(controller.getSnapshot().messages.at(-1)?.text).toBe("（已停止）");
    expect(controller.busy).toBe(false);

    expect(controller.syncContextNow()).toBe(true);
    expect(controller.getSnapshot().contextSynced).toBe(true);
    controller.setSyncMainContext(false);
    expect(controller.getSnapshot().contextSynced).toBe(false);

    controller.clear();
    expect(controller.getSnapshot().messages).toHaveLength(0);
  });

  it("keeps several sessions and switches between them", () => {
    const controller = new SideChatController({ sender: () => true });
    const first = controller.getSnapshot().activeSessionId;
    controller.send("first question");
    expect(controller.getSnapshot().title).toBe("first question");

    const second = controller.createSession({
      sourceSessionId: "main-1",
      sourceSessionTitle: "主会话 A",
    });
    expect(second.title).toBe(SIDE_CHAT_DEFAULT_TITLE);
    expect(controller.getSnapshot().activeSessionId).toBe(second.id);
    expect(controller.getSnapshot().sourceSessionTitle).toBe("主会话 A");
    expect(controller.listSessions()).toHaveLength(2);
    // The new session starts empty; the first one keeps its transcript.
    expect(controller.getSnapshot().messages).toHaveLength(0);

    expect(controller.selectSession(first)).toBe(true);
    expect(controller.getSnapshot().messages[0]?.text).toBe("first question");
    expect(controller.selectSession("nope")).toBe(false);

    // Snapshot summaries drive universal search.
    const summaries = controller.getSnapshot().sessions;
    expect(summaries.map((item) => item.id)).toContain(second.id);
    expect(summaries.find((item) => item.id === second.id)?.sourceSessionTitle).toBe("主会话 A");
  });

  it("keeps a per-session model and reports it with the send meta", () => {
    const metaSeen: Array<{ modelId?: string; sessionId?: string }> = [];
    const controller = new SideChatController({
      sender: (_text, meta) => {
        metaSeen.push({ modelId: meta?.modelId, sessionId: meta?.sessionId });
        return true;
      },
    });
    controller.setModel("model-b");
    expect(controller.getSnapshot().modelId).toBe("model-b");
    controller.send("hello");
    expect(metaSeen[0]?.modelId).toBe("model-b");
    expect(metaSeen[0]?.sessionId).toBe(controller.getSnapshot().activeSessionId);
  });

  it("migrates the pre-Batch-13 single transcript into the first session", () => {
    window.localStorage.setItem(
      SIDE_CHAT_STORAGE_KEY,
      JSON.stringify([
        { text: "旧的提问", mine: true, complete: true },
        { text: "旧的回答", mine: false, complete: true },
      ]),
    );
    const controller = new SideChatController({ sender: () => true });
    const snapshot = controller.getSnapshot();
    expect(snapshot.messages).toHaveLength(2);
    expect(snapshot.title).toBe("旧的提问");
    expect(snapshot.sessions).toHaveLength(1);
    expect(controller.listSessions()[0].messages[0].text).toBe("旧的提问");
    // The migrated list is persisted under the new key.
    expect(window.localStorage.getItem(SIDE_CHATS_STORAGE_KEY)).toContain("旧的提问");
  });
});

describe("SideChatDrawer", () => {
  it("summarizes the title after the first turn and on finish", () => {
    const controller = new SideChatController({ sender: () => true });
    controller.send("这一块菜单怎么改");
    act(() => controller.finish("好了"));
    expect(controller.getSnapshot().title).toBe("这一块菜单怎么改");

    controller.send("再看看样式");
    act(() => controller.finish("好的"));
    // 完成后按整段对话重算：补上正文里没有的意图关键词，主题仍是首句。
    expect(controller.getSnapshot().title).toBe("样式 · 这一块菜单怎么改");
    // 历史列表里的标题跟着会话走。
    expect(controller.getSnapshot().sessions[0]?.title).toBe("样式 · 这一块菜单怎么改");
  });

  it("never overwrites a title the user set by hand", () => {
    const controller = new SideChatController({ sender: () => true });
    controller.createSession({ title: "手写标题" });
    controller.send("帮我重构侧对话标题");
    act(() => controller.finish("好了"));
    expect(controller.getSnapshot().title).toBe("手写标题");
  });

  it("sends on Enter, streams, quotes and stops", () => {
    const onSend = vi.fn(() => true);
    const onQuote = vi.fn();
    const controller = new SideChatController();
    render(<SideChatDrawer controller={controller} onSend={onSend} onQuoteToMain={onQuote} />);
    // Batch 13 dropped the old 「只读」 badge for a heading + source pill.
    expect(screen.queryByText("只读")).toBeNull();
    expect(screen.getByText(SIDE_CHAT_DEFAULT_TITLE)).toBeTruthy();

    const input = screen.getByRole("textbox", { name: "侧对话输入" });
    fireEvent.change(input, { target: { value: "hello" } });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(onSend).toHaveBeenCalledWith(
      "hello",
      expect.objectContaining({ sessionId: expect.any(String) }),
    );
    // No model picked yet: the meta carries no `modelId` key at all.
    expect((onSend.mock.calls[0] as unknown as [string, { modelId?: string }])[1].modelId)
      .toBeUndefined();
    // Slice 2：标题在左上角胶囊式下拉按钮里。
    expect(screen.getByText("hello", { selector: ".lunac-side-chat__session-title" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "切换侧对话" })).toBeTruthy();
    expect(screen.getByText("hello", { selector: ".lunac-side-chat__bubble" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "停止侧对话" })).toBeTruthy();
    act(() => {
      controller.receiveDelta("hi there");
      controller.finish("hi there");
    });
    fireEvent.click(screen.getByRole("button", { name: "引用到主对话" }));
    expect(onQuote).toHaveBeenCalledWith("侧对话引用：\n> hi there");
  });

  it("renders the quote as an inline `@` chip inside the composer", () => {
    const onJump = vi.fn();
    const controller = new SideChatController({ sender: () => true });
    // 引用来源由会话携带（主对话引进来时写入）——现在不开在左上角，而在对话框内。
    controller.setSource("main-7", "重构侧对话");
    render(
      <SideChatDrawer controller={controller} onJumpToSource={onJump} pending="把这段改短" />,
    );
    expect(screen.queryByText(/引用自：/)).toBeNull();
    const chip = screen.getByTestId("side-chat-quote-chip");
    expect(chip.textContent).toContain("@");
    expect(chip.textContent).toContain("重构侧对话");
    expect(chip.textContent).toContain("把这段改短");

    fireEvent.click(screen.getByRole("button", { name: "跳回原主会话" }));
    expect(onJump).toHaveBeenCalledWith("main-7");

    fireEvent.click(screen.getByRole("button", { name: "移除引用" }));
    expect(screen.queryByTestId("side-chat-quote-chip")).toBeNull();
    expect(controller.getSnapshot().sourceSessionTitle).toBe("重构侧对话");
  });

  it("falls back to the source props and skips the jump button without a handler", () => {
    const controller = new SideChatController({ sender: () => true });
    render(
      <SideChatDrawer
        controller={controller}
        sourceSessionId="main-9"
        sourceSessionTitle="预览面板重构"
        pending="看看这个"
      />,
    );
    expect(screen.getByTestId("side-chat-quote-chip").textContent).toContain("预览面板重构");
    expect(screen.queryByRole("button", { name: "跳回原主会话" })).toBeNull();
  });

  it("reveals the full `@` quote summary on click / hover", () => {
    const controller = new SideChatController({ sender: () => true });
    render(<SideChatDrawer controller={controller} pending="把这段改短" />);
    const chip = screen.getByTestId("side-chat-quote-chip");
    // 默认只显示截断摘要，完整原文面板不存在。
    expect(screen.queryByRole("dialog", { name: "引用原文" })).toBeNull();
    expect(chip.getAttribute("data-open")).toBe("false");

    fireEvent.click(screen.getByTestId("side-chat-quote-chip-body"));
    const popover = screen.getByRole("dialog", { name: "引用原文" });
    expect(popover.textContent).toContain("把这段改短");
    expect(chip.getAttribute("data-open")).toBe("true");

    fireEvent.mouseLeave(chip);
    expect(screen.queryByRole("dialog", { name: "引用原文" })).toBeNull();
    fireEvent.mouseEnter(chip);
    expect(screen.getByRole("dialog", { name: "引用原文" })).toBeTruthy();
    fireEvent.mouseLeave(chip);
    expect(screen.queryByRole("dialog", { name: "引用原文" })).toBeNull();
  });

  it("wires the icon sync toggle, round send/stop and the close `×`", () => {
    const onStop = vi.fn();
    const onSync = vi.fn();
    const onClose = vi.fn();
    const controller = new SideChatController();
    render(
      <SideChatDrawer
        controller={controller}
        onSend={() => true}
        onStop={onStop}
        onSync={onSync}
        onClose={onClose}
      />,
    );
    // Slice 2：右上角只留轻量 `×`；同步主上下文变成工具栏里的 Icon 开关。
    expect(screen.queryByRole("button", { name: "新建侧对话" })).toBeNull();
    expect(screen.queryByRole("button", { name: "清空" })).toBeNull();

    const sync = screen.getByRole("button", { name: "同步主上下文" });
    expect(sync.getAttribute("aria-pressed")).toBe("true");
    expect(sync.getAttribute("title")).toBe("同步主上下文");
    fireEvent.click(sync);
    expect(onSync).not.toHaveBeenCalled();
    expect(sync.getAttribute("aria-pressed")).toBe("false");
    fireEvent.click(sync);
    expect(onSync).toHaveBeenCalledTimes(1);

    const input = screen.getByRole("textbox", { name: "侧对话输入" });
    fireEvent.change(input, { target: { value: "question" } });
    // 发送 / 停止：圆形图标按钮，不再有矩形文字按钮。
    const sendButton = screen.getByRole("button", { name: "发送侧对话" });
    expect(sendButton.className).toContain("lunac-side-chat__icon-submit");
    expect(screen.queryByText("发送")).toBeNull();
    fireEvent.click(sendButton);
    fireEvent.click(screen.getByRole("button", { name: "停止侧对话" }));
    expect(onStop).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: "关闭侧对话" }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("picks a side-chat model from a custom listbox without touching main", () => {
    const onMainModel = vi.fn();
    const controller = new SideChatController({ sender: () => true });
    render(
      <SideChatDrawer
        controller={controller}
        models={[
          { id: "model-a", name: "模型甲" },
          { id: "model-b", name: "模型乙" },
        ]}
        defaultModelId="model-a"
      />,
    );
    // Falls back to the main chat's model name until the user picks one.
    const trigger = screen.getByRole("button", { name: "选择侧对话模型" });
    expect(trigger.textContent).toContain("模型甲");

    fireEvent.click(trigger);
    const options = screen.getAllByRole("option");
    expect(options).toHaveLength(2);
    fireEvent.click(screen.getByRole("option", { name: "模型乙" }));

    expect(controller.getSnapshot().modelId).toBe("model-b");
    expect(screen.getByRole("button", { name: "选择侧对话模型" }).textContent).toContain("模型乙");
    expect(onMainModel).not.toHaveBeenCalled();
    expect(document.querySelector("select")).toBeNull();
  });

  it("attaches, removes and sends files", () => {
    const onSend = vi.fn(() => true);
    const controller = new SideChatController();
    const { container } = render(<SideChatDrawer controller={controller} onSend={onSend} />);

    const fileInput = container.querySelector<HTMLInputElement>("input[type=file]");
    expect(fileInput).not.toBeNull();
    const file = new File(["x"], "notes.md", { type: "text/markdown" });
    fireEvent.change(fileInput as HTMLInputElement, { target: { files: [file] } });
    expect(screen.getByText("notes.md")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "添加附件" }));
    fireEvent.click(screen.getByRole("button", { name: "移除附件 notes.md" }));
    expect(screen.queryByText("notes.md")).toBeNull();

    fireEvent.change(fileInput as HTMLInputElement, { target: { files: [file] } });
    fireEvent.click(screen.getByRole("button", { name: "发送侧对话" }));
    expect(onSend).toHaveBeenCalledWith(
      "",
      expect.objectContaining({
        attachments: [expect.objectContaining({ name: "notes.md" })],
      }),
    );
  });

  it("switches past side-chat sessions from the title capsule dropdown", () => {
    const controller = new SideChatController({ sender: () => true });
    controller.send("第一个问题");
    const first = controller.getSnapshot().activeSessionId;
    controller.createSession({ title: "第二个侧对话" });
    render(<SideChatDrawer controller={controller} />);

    // 胶囊式标题下拉：当前标题 + 箭头，点开是往期侧对话历史。
    const pill = screen.getByRole("button", { name: "切换侧对话" });
    expect(pill.textContent).toContain("第二个侧对话");
    fireEvent.click(pill);
    const options = screen.getAllByRole("option");
    expect(options).toHaveLength(2);
    // 每行带标题 + 时间（/ 来源）提示。
    expect(options[0].querySelector(".lunac-side-chat__option-hint")?.textContent).toMatch(/\d/);
    fireEvent.click(screen.getByRole("option", { name: /第一个问题/ }));
    expect(controller.getSnapshot().activeSessionId).toBe(first);
  });

  it("clears the draft for a brand new session and restores it when switching back", () => {
    const controller = new SideChatController({ sender: () => true });
    controller.send("第一个问题");
    const first = controller.getSnapshot().activeSessionId;
    render(<SideChatDrawer controller={controller} onSend={() => true} />);

    const input = screen.getByRole("textbox", { name: "侧对话输入" }) as HTMLTextAreaElement;
    fireEvent.change(input, { target: { value: "写了一半的草稿" } });
    expect(input.value).toBe("写了一半的草稿");

    // Slice 2：新建不在抽屉里，由控制器直接开一条会话模拟外部新开。
    act(() => {
      controller.createSession();
    });
    expect(controller.getSnapshot().activeSessionId).not.toBe(first);
    // 新建的空会话必须从空白输入框开始。
    expect(input.value).toBe("");

    fireEvent.click(screen.getByRole("button", { name: "切换侧对话" }));
    fireEvent.click(screen.getByRole("option", { name: /第一个问题/ }));
    expect(controller.getSnapshot().activeSessionId).toBe(first);
    // 草稿按会话保留，切回原会话时取回自己那份。
    expect(input.value).toBe("写了一半的草稿");
  });

  it("BATCH15: renders no usage / context dual bar or popover in the side composer", () => {
    const controller = new SideChatController({ sender: () => true });
    render(
      <SideChatDrawer controller={controller} />,
    );
    // 旧的纯文字状态行已经移除。
    expect(document.querySelector(".lunac-side-chat__context-bar")).toBeNull();
    expect(screen.queryByText(/轮 · 约/)).toBeNull();
    // 底栏不再有 `用量` / `上下文` 双段条与弹窗。
    expect(screen.queryByTestId("side-chat-usage-bar")).toBeNull();
    expect(screen.queryByTestId("side-chat-usage-capsule")).toBeNull();
    expect(screen.queryByTestId("side-chat-context-capsule")).toBeNull();
    expect(screen.queryByTestId("side-chat-usage-popover")).toBeNull();
    expect(document.querySelector(".lunac-input-card__dualslot")).toBeNull();
    expect(screen.queryAllByRole("progressbar")).toHaveLength(0);
  });

  it("BATCH15: centres the model picker as an overlay instead of a corner popup", () => {
    const controller = new SideChatController({ sender: () => true });
    render(
      <SideChatDrawer
        controller={controller}
        models={[
          { id: "m1", name: "模型甲" },
          { id: "m2", name: "模型乙" },
        ]}
        defaultModelId="m1"
      />,
    );
    expect(screen.queryByTestId("side-chat-model-overlay")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "选择侧对话模型" }));
    expect(screen.getByTestId("side-chat-model-overlay")).toBeTruthy();
    fireEvent.click(screen.getByRole("option", { name: "模型乙" }));
    expect(controller.getSnapshot().modelId).toBe("m2");
    expect(screen.queryByTestId("side-chat-model-overlay")).toBeNull();
  });

  it("prefills a pending quote into the input exactly once instead of auto-sending", () => {
    const onSend = vi.fn(() => true);
    const onConsumed = vi.fn();
    const controller = new SideChatController();
    const { rerender } = render(
      <SideChatDrawer
        controller={controller}
        onSend={onSend}
        pending="summarize this"
        onPendingConsumed={onConsumed}
      />,
    );
    const input = screen.getByRole("textbox", { name: "侧对话输入" }) as HTMLTextAreaElement;
    expect(input.value).toBe("summarize this");
    expect(onConsumed).toHaveBeenCalledTimes(1);
    // A selection excerpt waits for the user; nothing is sent on mount.
    expect(onSend).not.toHaveBeenCalled();

    rerender(
      <SideChatDrawer
        controller={controller}
        onSend={onSend}
        pending="summarize this"
        onPendingConsumed={onConsumed}
      />,
    );
    expect(onConsumed).toHaveBeenCalledTimes(1);
    expect(input.value).toBe("summarize this");

    fireEvent.click(screen.getByRole("button", { name: "发送侧对话" }));
    expect(onSend).toHaveBeenCalledWith("summarize this", expect.anything());
  });
});
