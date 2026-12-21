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
    expect(sideChatTitle("a".repeat(30))).toBe(`${"a".repeat(24)}…`);
    expect(sideChatTitle("   ")).toBe(SIDE_CHAT_DEFAULT_TITLE);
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
    // The user bubble plus the heading both carry the text; the heading is an h2.
    expect(screen.getByText("hello", { selector: "h2" })).toBeTruthy();
    expect(screen.getByText("hello", { selector: ".lunac-side-chat__bubble" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "停止侧对话" })).toBeTruthy();
    act(() => {
      controller.receiveDelta("hi there");
      controller.finish("hi there");
    });
    fireEvent.click(screen.getByRole("button", { name: "引用到主对话" }));
    expect(onQuote).toHaveBeenCalledWith("侧对话引用：\n> hi there");
  });

  it("shows a clickable source session and jumps back to it", () => {
    const onJump = vi.fn();
    const controller = new SideChatController({ sender: () => true });
    // The controller carries the source (set when the main chat quotes in); the
    // drawer falls back to the props while the session has none of its own.
    controller.setSource("main-7", "重构侧对话");
    render(<SideChatDrawer controller={controller} onJumpToSource={onJump} />);
    const pill = screen.getByRole("button", { name: /引用自：重构侧对话/ });
    fireEvent.click(pill);
    expect(onJump).toHaveBeenCalledWith("main-7");
    expect(controller.getSnapshot().sourceSessionTitle).toBe("重构侧对话");
  });

  it("falls back to the source props when the session carries none", () => {
    const controller = new SideChatController({ sender: () => true });
    render(
      <SideChatDrawer
        controller={controller}
        sourceSessionId="main-9"
        sourceSessionTitle="预览面板重构"
      />,
    );
    // No jump handler: the pill is plain text, not a button.
    expect(screen.getByText("引用自：预览面板重构")).toBeTruthy();
    expect(screen.queryByRole("button", { name: /引用自：预览面板重构/ })).toBeNull();
  });

  it("wires stop, sync, new session, clear and close", () => {
    const onStop = vi.fn();
    const onSync = vi.fn();
    const onClear = vi.fn();
    const onClose = vi.fn();
    const controller = new SideChatController();
    render(
      <SideChatDrawer
        controller={controller}
        onSend={() => true}
        onStop={onStop}
        onSync={onSync}
        onClear={onClear}
        onClose={onClose}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "同步主上下文" }));
    expect(onSync).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "同步主上下文" }));
    expect(onSync).toHaveBeenCalledTimes(1);

    const input = screen.getByRole("textbox", { name: "侧对话输入" });
    fireEvent.change(input, { target: { value: "question" } });
    fireEvent.click(screen.getByRole("button", { name: "发送侧对话" }));
    fireEvent.click(screen.getByRole("button", { name: "停止侧对话" }));
    expect(onStop).toHaveBeenCalledTimes(1);

    const before = controller.getSnapshot().activeSessionId;
    fireEvent.click(screen.getByRole("button", { name: "新建侧对话" }));
    expect(controller.getSnapshot().activeSessionId).not.toBe(before);
    expect(controller.getSnapshot().messages).toHaveLength(0);

    fireEvent.click(screen.getByRole("button", { name: "清空" }));
    expect(onClear).toHaveBeenCalledTimes(1);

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

  it("switches between several side-chat sessions from the header", () => {
    const controller = new SideChatController({ sender: () => true });
    controller.send("第一个问题");
    const first = controller.getSnapshot().activeSessionId;
    controller.createSession({ title: "第二个侧对话" });
    render(<SideChatDrawer controller={controller} />);

    const switcher = screen.getByRole("button", { name: "切换侧对话" });
    fireEvent.click(switcher);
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

    fireEvent.click(screen.getByRole("button", { name: "新建侧对话" }));
    expect(controller.getSnapshot().activeSessionId).not.toBe(first);
    // 新建的空会话必须从空白输入框开始。
    expect(input.value).toBe("");

    fireEvent.click(screen.getByRole("button", { name: "切换侧对话" }));
    fireEvent.click(screen.getByRole("option", { name: /第一个问题/ }));
    expect(controller.getSnapshot().activeSessionId).toBe(first);
    // 草稿按会话保留，切回原会话时取回自己那份。
    expect(input.value).toBe("写了一半的草稿");
  });

  it("renders the context bar with sync state and turn estimate", () => {
    const controller = new SideChatController({
      sender: () => true,
      contextSnapshot: () => ({
        messages: [
          { role: "user", content: "one" },
          { role: "user", content: "two" },
        ],
      }),
    });
    render(<SideChatDrawer controller={controller} />);
    expect(screen.getByText("已同步主上下文 · 2 条")).toBeTruthy();
    expect(screen.getByText(/0 轮 · 约 0 chars/)).toBeTruthy();

    act(() => {
      controller.send("hello");
      controller.finish("done");
    });
    expect(screen.getByText(/1 轮/)).toBeTruthy();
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
