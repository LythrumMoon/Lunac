// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  ChatMarkdown,
  parseInline,
  parseMarkdown,
  trimPathTail,
} from "../src/renderer/windows/chat/ChatMarkdown";

afterEach(cleanup);

describe("ChatMarkdown inline parsing", () => {
  it("recognises bold, backticked files and absolute paths", () => {
    const tokens = parseInline("See C:\\work\\src\\a.ts and `theme.dart` plus **bold**");
    expect(tokens).toContainEqual({ kind: "path", text: "C:\\work\\src\\a.ts" });
    expect(tokens).toContainEqual({ kind: "filePath", text: "theme.dart" });
    expect(tokens).toContainEqual({ kind: "bold", text: "bold" });
  });

  it("keeps URLs and trims trailing punctuation from paths", () => {
    const tokens = parseInline("Open https://example.com/x and C:\\work\\a.ts.");
    expect(tokens).toContainEqual({ kind: "url", text: "https://example.com/x" });
    expect(tokens).toContainEqual({ kind: "path", text: "C:\\work\\a.ts" });
    expect(trimPathTail("a.ts,")).toBe("a.ts");
    expect(trimPathTail("a.ts。")).toBe("a.ts");
  });

  it("parses headings, lists and fenced code", () => {
    const blocks = parseMarkdown("# Title\n\n- one\n- two\n\n```ts\nconst x = 1;\n```");
    expect(blocks.map((block) => block.kind)).toEqual([
      "heading",
      "bullet",
      "code",
    ]);
    expect(blocks[1].items).toEqual(["one", "two"]);
    expect(blocks[2].text).toBe("const x = 1;");
    expect(blocks[2].language).toBe("ts");
  });

  it("parses a standard pipe table into header and rows", () => {
    const blocks = parseMarkdown(
      "| 位置 | 开销 |\n| --- | :--: |\n| `a.rs` | 高 |\n| b.rs | 低 |",
    );
    expect(blocks).toHaveLength(1);
    expect(blocks[0].kind).toBe("table");
    expect(blocks[0].header).toEqual(["位置", "开销"]);
    expect(blocks[0].rows).toEqual([
      ["`a.rs`", "高"],
      ["b.rs", "低"],
    ]);
  });

  it("keeps a pipe-only line as a paragraph when there is no separator", () => {
    const blocks = parseMarkdown("a | b");
    expect(blocks.map((block) => block.kind)).toEqual(["paragraph"]);
  });

  it("does not treat a table header as the end of a paragraph mid-block", () => {
    const blocks = parseMarkdown("说明一句\n\n| h |\n| - |\n| v |");
    expect(blocks.map((block) => block.kind)).toEqual(["paragraph", "table"]);
  });
});

describe("ChatMarkdown rendering", () => {
  it("renders a pipe table as a real table element", () => {
    render(<ChatMarkdown text={"| A | B |\n| --- | --- |\n| 1 | 2 |"} />);
    const table = screen.getByTestId("chat-markdown-table");
    expect(table.tagName).toBe("TABLE");
    expect(table.querySelectorAll("th")).toHaveLength(2);
    expect(table.querySelectorAll("tbody tr")).toHaveLength(1);
    expect(table.textContent).toContain("1");
  });

  it("renders clickable path pills and bold at weight 700", () => {
    const onOpenFile = vi.fn();
    render(
      <ChatMarkdown
        text={"Open C:\\work\\src\\a.ts and `theme.dart` with **bold** text."}
        onOpenFile={onOpenFile}
      />,
    );
    expect(screen.getByText("bold").tagName).toBe("STRONG");
    fireEvent.click(screen.getByRole("button", { name: "C:\\work\\src\\a.ts" }));
    expect(onOpenFile).toHaveBeenCalledWith("C:\\work\\src\\a.ts");
    fireEvent.click(screen.getByRole("button", { name: "theme.dart" }));
    expect(onOpenFile).toHaveBeenCalledWith("theme.dart");
  });

  it("renders URLs as preview buttons", () => {
    const onOpenUrl = vi.fn();
    render(<ChatMarkdown text={"See https://example.com/x"} onOpenUrl={onOpenUrl} />);
    fireEvent.click(screen.getByRole("button", { name: "https://example.com/x" }));
    expect(onOpenUrl).toHaveBeenCalledWith("https://example.com/x");
  });

  it("keeps code blocks and headings selectable text", () => {
    render(<ChatMarkdown text={"## Result\n\n```ts\nconst x = 1;\n```"} />);
    expect(screen.getByText("Result").tagName).toBe("H2");
    expect(screen.getByText("const x = 1;").tagName).toBe("CODE");
  });
});
