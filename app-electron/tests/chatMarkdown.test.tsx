// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  ChatMarkdown,
  compactPathLabel,
  parseInline,
  parseMarkdown,
  trimPathTail,
} from "../src/renderer/windows/chat/ChatMarkdown";

afterEach(cleanup);

describe("ChatMarkdown inline parsing", () => {
  it("recognises bold, backticked files and absolute paths", () => {
    const tokens = parseInline("See C:\\work\\src\\a.ts and `theme.dart` plus **bold**");
    expect(tokens).toContainEqual({ kind: "path", text: "C:\\work\\src\\a.ts" });
    // Batch 1: a bare file name carries no workspace hint, so it stays code.
    expect(tokens).toContainEqual({ kind: "code", text: "theme.dart" });
    expect(tokens).toContainEqual({ kind: "bold", text: "bold" });
  });

  it("keeps a relative path with a separator as a file card", () => {
    const tokens = parseInline("Open `app-electron/dist/main/petWindow.js` now");
    expect(tokens).toContainEqual({
      kind: "filePath",
      text: "app-electron/dist/main/petWindow.js",
    });
  });

  it("compacts a path to its file name for the pill label", () => {
    expect(compactPathLabel("app-electron/dist/main/petWindow.ts")).toBe("petWindow.ts");
    expect(compactPathLabel("C:\\work\\src\\a.ts")).toBe("a.ts");
    expect(compactPathLabel("host.html")).toBe("host.html");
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

  it("keeps the indentation of nested list rows and their explicit numbers", () => {
    const blocks = parseMarkdown("1. first\n  - child a\n  - child b\n2. second\n3. third");
    expect(blocks).toHaveLength(1);
    expect(blocks[0].kind).toBe("list");
    expect(blocks[0].entries).toEqual([
      { indent: 0, ordered: true, start: 1, text: "first" },
      { indent: 2, ordered: false, start: 1, text: "child a" },
      { indent: 2, ordered: false, start: 1, text: "child b" },
      { indent: 0, ordered: true, start: 2, text: "second" },
      { indent: 0, ordered: true, start: 3, text: "third" },
    ]);
  });

  it("records an explicit ordered start on a flat run", () => {
    const blocks = parseMarkdown("3. third\n4. fourth");
    expect(blocks[0].kind).toBe("ordered");
    expect(blocks[0].entries?.[0].start).toBe(3);
    expect(blocks[0].items).toEqual(["third", "fourth"]);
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
        text={"Open C:\\work\\src\\a.ts and `src/theme.dart` with **bold** text."}
        onOpenFile={onOpenFile}
      />,
    );
    expect(screen.getByText("bold").tagName).toBe("STRONG");
    // Batch 1: the pill shows only the file name, the full path stays clickable
    // and reachable through `title`.
    const absolute = screen.getByRole("button", { name: "a.ts" });
    expect(absolute.getAttribute("title")).toContain("C:\\work\\src\\a.ts");
    fireEvent.click(absolute);
    expect(onOpenFile).toHaveBeenCalledWith("C:\\work\\src\\a.ts");
    fireEvent.click(screen.getByRole("button", { name: "theme.dart" }));
    expect(onOpenFile).toHaveBeenCalledWith("src/theme.dart");
  });

  it("renders nested list items as real nested lists with continuous numbering", () => {
    render(<ChatMarkdown text={"1. first\n  - child a\n  - child b\n2. second\n3. third"} />);
    const tree = screen.getByTestId("chat-markdown-list");
    const outer = tree.querySelector(":scope > ol");
    expect(outer).not.toBeNull();
    expect(outer?.querySelectorAll(":scope > li")).toHaveLength(3);
    const nested = tree.querySelector("li .lunac-md__list-child ul");
    expect(nested).not.toBeNull();
    expect(nested?.querySelectorAll("li")).toHaveLength(2);
  });

  it("keeps an explicit ordered start on the rendered list", () => {
    render(<ChatMarkdown text={"3. third\n4. fourth"} />);
    const list = screen.getByText("third").closest("ol");
    expect(list?.getAttribute("start")).toBe("3");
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
