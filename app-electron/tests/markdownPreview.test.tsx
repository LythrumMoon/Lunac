// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  MarkdownPreview,
  parsePreviewMarkdown,
  parsePreviewInline,
} from "../src/renderer/windows/preview/MarkdownPreview";

afterEach(cleanup);

describe("Markdown parsing", () => {
  it("parses headings, tables, tasks and fenced code", () => {
    const blocks = parsePreviewMarkdown(
      [
        "# Title",
        "",
        "| A | B |",
        "|---|---|",
        "| 1 | 2 |",
        "",
        "- [x] done",
        "- [ ] todo",
        "",
        "```ts",
        "const x = 1;",
        "```",
      ].join("\n"),
    );
    expect(blocks.map((block) => block.kind)).toEqual([
      "heading",
      "table",
      "task",
      "code",
    ]);
    expect(blocks[1].header).toEqual(["A", "B"]);
    expect(blocks[1].rows).toEqual([["1", "2"]]);
    expect(blocks[2].checked).toEqual([true, false]);
    expect(blocks[3].lang).toBe("ts");
  });

  it("parses inline links, math, code and emphasis", () => {
    const tokens = parsePreviewInline("**bold** and `code` and [site](https://x.test) $E=mc^2$");
    expect(tokens).toContainEqual({ kind: "bold", text: "bold" });
    expect(tokens).toContainEqual({ kind: "code", text: "code" });
    expect(tokens).toContainEqual({ kind: "link", text: "site", href: "https://x.test" });
    expect(tokens).toContainEqual({ kind: "math", text: "E=mc^2" });
  });
});

describe("MarkdownPreview rendering", () => {
  it("renders headings, links, inline math and KaTeX", () => {
    const onOpenLink = vi.fn();
    const { container } = render(
      <MarkdownPreview
        text={"# Hello\n\nA [link](docs/a.md) and $E=mc^2$."}
        onOpenLink={onOpenLink}
      />,
    );
    expect(screen.getByText("Hello").tagName).toBe("H1");
    const link = screen.getByRole("link", { name: "link" });
    fireEvent.click(link);
    expect(onOpenLink).toHaveBeenCalledWith("docs/a.md");
    expect(container.querySelector(".katex")).not.toBeNull();
    expect(container.querySelector("[data-math='E=mc^2']")).not.toBeNull();
  });

  it("renders tables with a virtualization window", () => {
    const rows = Array.from({ length: 300 }, (_, index) => `| row ${index} | ${index} |`);
    const text = ["| Name | Value |", "|---|---|", ...rows].join("\n");
    const { container } = render(<MarkdownPreview text={text} />);
    const wrap = container.querySelector(".lunac-markdown__table-wrap")!;
    expect(wrap.getAttribute("data-virtualized")).toBe("true");
    expect(wrap.getAttribute("data-total-rows")).toBe("300");
    const rendered = container.querySelectorAll("tbody tr[data-row-index]");
    expect(rendered.length).toBeGreaterThan(0);
    expect(rendered.length).toBeLessThan(300);
    expect(screen.getByText("row 0")).toBeTruthy();
  });

  it("toggles raw and preview modes", () => {
    render(<MarkdownPreview text={"# Title\n\nbody"} />);
    fireEvent.click(screen.getByRole("button", { name: "原文" }));
    const raw = screen.getByRole("textbox", { name: "Markdown 原文" }) as HTMLTextAreaElement;
    expect(raw.value).toContain("# Title");
    expect(screen.queryByText("Title")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "预览" }));
    expect(screen.getByText("Title")).toBeTruthy();
  });

  it("supports a controlled mode", () => {
    const onModeChange = vi.fn();
    const { rerender } = render(
      <MarkdownPreview text="# A" mode="preview" onModeChange={onModeChange} />,
    );
    fireEvent.click(screen.getByRole("button", { name: "原文" }));
    expect(onModeChange).toHaveBeenCalledWith("raw");
    rerender(<MarkdownPreview text="# A" mode="raw" onModeChange={onModeChange} />);
    expect(screen.getByRole("textbox", { name: "Markdown 原文" })).toBeTruthy();
  });

  it("renders task checkboxes and code fences", () => {
    const { container } = render(
      <MarkdownPreview text={"- [x] shipped\n- [ ] pending\n\n```rust\nfn main() {}\n```"} />,
    );
    const boxes = container.querySelectorAll('input[type="checkbox"]');
    expect(boxes).toHaveLength(2);
    expect((boxes[0] as HTMLInputElement).checked).toBe(true);
    expect(screen.getByText("fn main() {}").tagName).toBe("CODE");
  });
});
