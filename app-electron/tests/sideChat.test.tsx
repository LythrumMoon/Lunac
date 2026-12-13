// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  SideChatController,
  SideChatDrawer,
  sideChatQuote,
} from "../src/renderer/windows/chat/SideChatDrawer";

afterEach(cleanup);
// The controller restores its transcript from localStorage, so each test starts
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
});

describe("SideChatDrawer", () => {
  it("sends on Enter, streams, quotes and stops", () => {
    const onSend = vi.fn(() => true);
    const onQuote = vi.fn();
    const controller = new SideChatController();
    render(<SideChatDrawer controller={controller} onSend={onSend} onQuoteToMain={onQuote} />);
    expect(screen.getByText("只读")).toBeTruthy();

    const input = screen.getByRole("textbox", { name: "侧对话输入" });
    fireEvent.change(input, { target: { value: "hello" } });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(onSend).toHaveBeenCalledWith("hello");
    expect(screen.getByText("hello")).toBeTruthy();
    expect(screen.getByRole("button", { name: "停止侧对话" })).toBeTruthy();

    act(() => {
      controller.receiveDelta("hi there");
      controller.finish("hi there");
    });
    fireEvent.click(screen.getByRole("button", { name: "引用到主对话" }));
    expect(onQuote).toHaveBeenCalledWith("侧对话引用：\n> hi there");
  });

  it("wires stop, sync, clear and close", () => {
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

    fireEvent.click(screen.getByRole("button", { name: "清空" }));
    expect(onClear).toHaveBeenCalledTimes(1);
    expect(controller.getSnapshot().messages).toHaveLength(0);

    fireEvent.click(screen.getByRole("button", { name: "关闭侧对话" }));
    expect(onClose).toHaveBeenCalledTimes(1);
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
    expect(onSend).toHaveBeenCalledWith("summarize this");
  });
});
