// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { useRef } from "react";
import { afterEach, describe, expect, it } from "vitest";

import {
  ChatFindBar,
  applyFindHighlights,
  buildFindPattern,
  clearFindHighlights,
  collectFindRanges,
} from "../src/renderer/windows/chat/ChatFindBar";

afterEach(() => cleanup());

function Host() {
  const ref = useRef<HTMLDivElement>(null);
  return (
    <>
      <ChatFindBar containerRef={ref} />
      <div className="lunac-chat-stream" data-testid="stream" ref={ref}>
        <p>Lunac 对话流里的第一个 token</p>
        <p>第二个 Token，大小写不同</p>
        <p>第三行：token 出现多次 token</p>
      </div>
    </>
  );
}

describe("ChatFindBar 纯函数", () => {
  it("builds plain / case-sensitive / whole-word / regex patterns", () => {
    expect(buildFindPattern("", { caseSensitive: false, wholeWord: false, regex: false })).toBeNull();
    const plain = buildFindPattern("a.b", { caseSensitive: false, wholeWord: false, regex: false });
    expect(plain?.source).toBe("a\\.b");
    expect(plain?.flags).toBe("gi");
    const cased = buildFindPattern("Token", { caseSensitive: true, wholeWord: false, regex: false });
    expect(cased?.flags).toBe("g");
    const word = buildFindPattern("token", { caseSensitive: false, wholeWord: true, regex: false });
    expect(word?.source).toBe("\\b(?:token)\\b");
    const re = buildFindPattern("t.k.n", { caseSensitive: false, wholeWord: false, regex: true });
    expect(re?.source).toBe("t.k.n");
    // 非法正则返回 null 而不是抛错。
    expect(buildFindPattern("(", { caseSensitive: false, wholeWord: false, regex: true })).toBeNull();
  });

  it("collects match ranges read-only, leaving the conversation DOM untouched", () => {
    const root = document.createElement("div");
    root.innerHTML = "<p>token one</p><p>token two</p>";
    const before = root.innerHTML;
    const pattern = buildFindPattern("token", { caseSensitive: false, wholeWord: false, regex: false });
    const ranges = collectFindRanges(root, pattern!);
    expect(ranges).toHaveLength(2);
    expect(ranges[0].toString()).toBe("token");
    // 关键：查找绝不改写 React 持有的 DOM（否则流式答案会被冻住）。
    expect(root.innerHTML).toBe(before);
    expect(root.querySelectorAll("mark")).toHaveLength(0);
  });

  it("apply/clear highlights never mutate DOM either", () => {
    const root = document.createElement("div");
    root.innerHTML = "<p>token one</p>";
    const before = root.innerHTML;
    const pattern = buildFindPattern("token", { caseSensitive: false, wholeWord: false, regex: false });
    expect(applyFindHighlights(root, pattern!, 0)).toHaveLength(1);
    clearFindHighlights();
    expect(root.innerHTML).toBe(before);
  });
});

describe("ChatFindBar 交互", () => {
  it("opens on Ctrl+F, counts matches and jumps with ↑ / ↓", () => {
    render(<Host />);
    expect(screen.queryByTestId("chat-find-bar")).toBeNull();

    fireEvent.keyDown(window, { key: "f", ctrlKey: true });
    expect(screen.getByTestId("chat-find-bar")).toBeTruthy();

    const input = screen.getByTestId("chat-find-input");
    fireEvent.change(input, { target: { value: "token" } });
    // 4 次出现：第一行 1 次，第三段 2 次，第二段 `Token` 也命中（不区分大小写）。
    expect(screen.getByTestId("chat-find-counter").textContent).toBe("1 / 4");

    fireEvent.click(screen.getByTestId("chat-find-next"));
    expect(screen.getByTestId("chat-find-counter").textContent).toBe("2 / 4");
    fireEvent.click(screen.getByTestId("chat-find-prev"));
    expect(screen.getByTestId("chat-find-counter").textContent).toBe("1 / 4");

    // 全字匹配 + 区分大小写：只剩小写的独立单词 token。
    fireEvent.click(screen.getByTestId("chat-find-case"));
    fireEvent.click(screen.getByTestId("chat-find-word"));
    expect(screen.getByTestId("chat-find-counter").textContent).toBe("1 / 3");
  });

  it("reports 无匹配 for a query with no hit and closes on Esc", () => {
    render(<Host />);
    fireEvent.keyDown(window, { key: "f", ctrlKey: true });
    fireEvent.change(screen.getByTestId("chat-find-input"), { target: { value: "不存在的词" } });
    const counter = screen.getByTestId("chat-find-counter");
    expect(counter.textContent).toBe("无匹配");
    expect(counter.getAttribute("data-empty")).toBe("true");

    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByTestId("chat-find-bar")).toBeNull();
  });

  it("leaves the conversation text intact while a match is active", () => {
    render(<Host />);
    fireEvent.keyDown(window, { key: "f", ctrlKey: true });
    fireEvent.change(screen.getByTestId("chat-find-input"), { target: { value: "token" } });
    const stream = screen.getByTestId("stream");
    // 命中期间 DOM 里没有插入任何 <mark>，文本节点仍归 React 所有。
    expect(stream.querySelectorAll("mark")).toHaveLength(0);
    expect(stream.textContent).toContain("第一个 token");
  });

  it("leaves Monaco's own Ctrl+F alone", () => {
    render(
      <>
        <Host />
        <div className="monaco-editor">
          <textarea data-testid="monaco-input" />
        </div>
      </>,
    );
    const monaco = screen.getByTestId("monaco-input");
    monaco.focus();
    fireEvent.keyDown(window, { key: "f", ctrlKey: true });
    expect(screen.queryByTestId("chat-find-bar")).toBeNull();
  });
});
