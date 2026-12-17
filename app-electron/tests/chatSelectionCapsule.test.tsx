// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  ChatStream,
  SELECTION_EXCERPT_MAX,
  SelectionCapsule,
  clipExcerpt,
  normalizeSelectionText,
  selectionFromRange,
  type ChatTurn,
} from "../src/renderer/windows/chat/ChatStream";
import {
  ChatInputCard,
  inlineReferenceToken,
  inlineReferencesOf,
  insertInlineReferenceAtCaret,
  rememberComposerCaret,
} from "../src/renderer/windows/chat/ChatInputCard";

afterEach(cleanup);

const turns: ChatTurn[] = [
  {
    id: "t1",
    revision: 1,
    user: "把同步层修一下",
    answer: "第一步：先定位冲突的文件。第二步：只改真正分叉的那几行。",
    completed: true,
  },
  {
    id: "t2",
    revision: 1,
    user: "还有别的吗",
    answer: "还有索引重建要补。",
    completed: true,
  },
];

/** jsdom returns an all-zero rect; keep the range geometry explicit. */
function stubRangeRects(range: Range) {
  (range as unknown as { getBoundingClientRect: () => DOMRect }).getBoundingClientRect = () =>
    ({ top: 240, left: 120, width: 300, height: 20 }) as DOMRect;
}

/** Select the text of the first node matching `selector` inside the stream. */
function selectInside(selector: string): Range {
  const element = document.querySelector(selector);
  if (!element || !element.firstChild) {
    throw new Error(`missing selection target ${selector}`);
  }
  const range = document.createRange();
  range.selectNodeContents(element);
  stubRangeRects(range);
  const selection = window.getSelection();
  selection?.removeAllRanges();
  selection?.addRange(range);
  return range;
}

beforeEach(() => {
  window.getSelection()?.removeAllRanges();
});

describe("selection helpers", () => {
  it("flattens whitespace and caps the excerpt", () => {
    expect(normalizeSelectionText("  a\n b\t c  ")).toBe("a b c");
    const long = "x".repeat(SELECTION_EXCERPT_MAX + 50);
    expect(normalizeSelectionText(long)).toHaveLength(SELECTION_EXCERPT_MAX);
  });

  it("returns null for an empty range and keeps turn metadata otherwise", () => {
    const empty = document.createRange();
    empty.selectNodeContents(document.createElement("div"));
    expect(selectionFromRange(empty, "t1", 1, "assistant")).toBeNull();

    const node = document.createElement("p");
    node.textContent = "一段被选中的话";
    const range = document.createRange();
    range.selectNodeContents(node);
    const selection = selectionFromRange(range, "t1", 2, "assistant");
    expect(selection?.turnId).toBe("t1");
    expect(selection?.turnIndex).toBe(2);
    expect(selection?.role).toBe("assistant");
    expect(selection?.excerpt).toBe("一段被选中的话");
    expect(selection?.id).toBeTruthy();
  });

  it("clips chip labels without dropping the whole excerpt", () => {
    expect(clipExcerpt("short")).toBe("short");
    expect(clipExcerpt("y".repeat(80))).toHaveLength(60);
    expect(clipExcerpt("y".repeat(80)).endsWith("...")).toBe(true);
  });
});

describe("SelectionCapsule", () => {
  it("renders 引用 Ctrl+L and 侧对话 with inline SVG only", () => {
    const onQuote = vi.fn();
    const onSideChat = vi.fn();
    render(
      <SelectionCapsule
        excerpt="选中的一句话"
        rect={{ top: 240, left: 120, width: 300 }}
        onQuote={onQuote}
        onSideChat={onSideChat}
        onDismiss={() => undefined}
      />,
    );
    const capsule = screen.getByTestId("selection-capsule");
    expect(capsule.textContent).toBe("引用 Ctrl+L侧对话");
    expect(capsule.querySelectorAll("svg").length).toBe(3);
    // Anchored above the selection centre, never at the default 0/0.
    expect(capsule.style.top).toBe("232px");
    expect(capsule.style.left).toBe("270px");

    fireEvent.click(screen.getByRole("button", { name: "引用这段文字" }));
    fireEvent.click(screen.getByRole("button", { name: "在侧对话中继续" }));
    expect(onQuote).toHaveBeenCalledTimes(1);
    expect(onSideChat).toHaveBeenCalledTimes(1);
  });

  it("hides the side-chat action when the host does not provide one", () => {
    render(
      <SelectionCapsule
        excerpt="x"
        rect={{ top: 100, left: 0, width: 10 }}
        onQuote={() => undefined}
        onDismiss={() => undefined}
      />,
    );
    expect(screen.queryByRole("button", { name: "在侧对话中继续" })).toBeNull();
    expect(screen.getByRole("button", { name: "引用这段文字" })).toBeTruthy();
  });
});

describe("ChatStream selection capsule", () => {
  it("appears for a selection inside a turn and quotes that turn index", () => {
    const onQuoteSelection = vi.fn();
    render(<ChatStream sessionId="s1" turns={turns} onQuoteSelection={onQuoteSelection} />);

    expect(screen.queryByTestId("selection-capsule")).toBeNull();
    selectInside('[data-turn-id="t2"] .lunac-chat-turn__answer');
    fireEvent.mouseUp(document);

    const capsule = screen.getByTestId("selection-capsule");
    expect(capsule).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "引用这段文字" }));
    expect(onQuoteSelection).toHaveBeenCalledTimes(1);
    const payload = onQuoteSelection.mock.calls[0][0];
    expect(payload.turnId).toBe("t2");
    expect(payload.turnIndex).toBe(2);
    expect(payload.role).toBe("assistant");
    expect(payload.excerpt).toBe("还有索引重建要补。");
    // Acting on the capsule closes it.
    expect(screen.queryByTestId("selection-capsule")).toBeNull();
  });

  it("routes the same selection to the side chat when the host allows it", () => {
    const onSideChatSelection = vi.fn();
    render(
      <ChatStream sessionId="s1" turns={turns} onSideChatSelection={onSideChatSelection} />,
    );
    expect(screen.queryByRole("button", { name: "引用这段文字" })).toBeNull();
    selectInside('[data-turn-id="t1"] .lunac-chat-turn__user');
    fireEvent.mouseUp(document);
    fireEvent.click(screen.getByRole("button", { name: "在侧对话中继续" }));
    expect(onSideChatSelection).toHaveBeenCalledTimes(1);
    expect(onSideChatSelection.mock.calls[0][0].role).toBe("user");
    expect(onSideChatSelection.mock.calls[0][0].turnIndex).toBe(1);
  });

  it("stays hidden for a collapsed selection, for a selection outside a turn, and on Escape", () => {
    render(<ChatStream sessionId="s1" turns={turns} onQuoteSelection={() => undefined} />);

    // Collapsed: nothing to quote.
    fireEvent.mouseUp(document);
    expect(screen.queryByTestId("selection-capsule")).toBeNull();

    // Selection outside any `.lunac-chat-turn`.
    const outside = document.createElement("div");
    outside.textContent = "流之外";
    document.body.appendChild(outside);
    const range = document.createRange();
    range.selectNodeContents(outside);
    stubRangeRects(range);
    window.getSelection()?.removeAllRanges();
    window.getSelection()?.addRange(range);
    fireEvent.mouseUp(document);
    expect(screen.queryByTestId("selection-capsule")).toBeNull();
    outside.remove();

    selectInside('[data-turn-id="t1"] .lunac-chat-turn__answer');
    fireEvent.mouseUp(document);
    expect(screen.getByTestId("selection-capsule")).toBeTruthy();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByTestId("selection-capsule")).toBeNull();
  });

  it("does not attach selection listeners when the host passes no handler", () => {
    render(<ChatStream sessionId="s1" turns={turns} />);
    expect(
      document.querySelector(".lunac-chat-stream")?.getAttribute("data-selection-capable"),
    ).toBe("false");
    selectInside('[data-turn-id="t1"] .lunac-chat-turn__answer');
    fireEvent.mouseUp(document);
    expect(screen.queryByTestId("selection-capsule")).toBeNull();
  });

  it("hands the quoted passage to the composer as one inline @ ref token", () => {
    const onQuoteSelection = vi.fn();
    render(<ChatStream sessionId="s1" turns={turns} onQuoteSelection={onQuoteSelection} />);

    selectInside('[data-turn-id="t1"] .lunac-chat-turn__answer');
    fireEvent.mouseUp(document);
    fireEvent.click(screen.getByRole("button", { name: /引用/ }));

    expect(onQuoteSelection).toHaveBeenCalledTimes(1);
    const excerpt = String(onQuoteSelection.mock.calls[0][0].excerpt);
    // 「引用 Ctrl+L」落成内联令牌，正文里解析回来正好是一枚 `@` 芯片。
    const token = inlineReferenceToken(excerpt);
    expect(inlineReferencesOf(`先看这里 ${token} 再动手`)).toHaveLength(1);
  });
});

describe("引用落到正文里的内联 @ 芯片", () => {
  it("划词「引用 Ctrl+L」把令牌插到正文光标处，正文里不出现 [[ref]]", () => {
    const excerpt = "第一步：先定位冲突的文件。";
    rememberComposerCaret(null);
    // 光标停在「请解释 」后面。
    const value = insertInlineReferenceAtCaret("请解释 这句话", inlineReferenceToken(excerpt), 4);
    expect(value.startsWith("请解释 ")).toBe(true);
    expect(inlineReferencesOf(value)).toEqual([excerpt]);

    render(<ChatInputCard value={value} onChange={() => undefined} />);
    const editor = screen.getByRole("textbox", { name: "消息" });
    // 用户看到的是文字 + 代码蓝 @ 芯片，而不是 [[ref]] 令牌。
    expect(editor.textContent).not.toContain("[[ref]]");
    expect(editor.textContent).not.toContain("[[/ref]]");
    expect(editor.textContent).toContain("请解释");
    expect(editor.textContent).toContain("这句话");

    const capsule = screen.getByTestId("inline-ref-capsule");
    expect(editor.contains(capsule)).toBe(true);
    expect(capsule.textContent).toContain("@");
    expect(capsule.textContent).toContain(excerpt);
    // 关闭按钮在芯片内部，且不是独立方块按钮。
    const chip = capsule.closest("[data-inline-ref]") as HTMLElement;
    const close = screen.getByTestId("inline-ref-close");
    expect(chip.contains(close)).toBe(true);
    expect(close.className).toBe("lunac-inline-ref__close");
  });
});
