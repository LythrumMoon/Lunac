// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  NO_SNAPSHOT_BANNER,
  MonacoFileView,
  languageForPath,
} from "../src/renderer/windows/preview/MonacoFileView";
import {
  MonacoDiffView,
  computeLineDiff,
  countDiffHunks,
} from "../src/renderer/windows/preview/MonacoDiffView";

afterEach(cleanup);

describe("languageForPath", () => {
  it("maps common extensions and falls back to plaintext", () => {
    expect(languageForPath("a.ts")).toBe("typescript");
    expect(languageForPath("A.TSX")).toBe("typescript");
    expect(languageForPath("main.rs")).toBe("rust");
    expect(languageForPath("README.md")).toBe("markdown");
    expect(languageForPath("LICENSE")).toBe("plaintext");
  });
});

describe("MonacoFileView", () => {
  it("falls back to a textarea and wires save/discard", () => {
    const onChange = vi.fn();
    const onSave = vi.fn();
    const onDiscard = vi.fn();
    render(
      <MonacoFileView
        path="D:/p/a.ts"
        value="const a = 1;"
        dirty
        monacoLoader={null}
        onChange={onChange}
        onSave={onSave}
        onDiscard={onDiscard}
      />,
    );
    const editor = screen.getByTestId("monaco-fallback") as HTMLTextAreaElement;
    expect(editor.value).toBe("const a = 1;");
    fireEvent.change(editor, { target: { value: "const a = 2;" } });
    expect(onChange).toHaveBeenCalledWith("const a = 2;");

    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    expect(onSave).toHaveBeenCalledWith("const a = 1;");
    fireEvent.click(screen.getByRole("button", { name: "放弃" }));
    expect(onDiscard).toHaveBeenCalledTimes(1);
  });

  it("shows the no-snapshot banner without blocking the file view", () => {
    render(
      <MonacoFileView
        path="D:/p/a.md"
        value="# readable"
        missingSnapshot
        monacoLoader={null}
      />,
    );
    expect(screen.getByTestId("no-snapshot-banner").textContent).toBe(NO_SNAPSHOT_BANNER);
    expect(screen.getByTestId("monaco-fallback")).toBeTruthy();
  });

  it("toggles Edit/Diff through the header", () => {
    const onModeChange = vi.fn();
    render(
      <MonacoFileView
        path="a.ts"
        value="x"
        mode="edit"
        showModeToggle
        monacoLoader={null}
        onModeChange={onModeChange}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "差异" }));
    expect(onModeChange).toHaveBeenCalledWith("diff");
  });
});

describe("line diff", () => {
  it("computes red/green rows and hunks", () => {
    const rows = computeLineDiff("a\nb\nc\nd", "a\nX\nc\nY");
    expect(rows.map((row) => row.kind)).toEqual(["same", "del", "add", "same", "del", "add"]);
    expect(countDiffHunks(rows)).toBe(2);
  });

  it("handles appended and removed lines", () => {
    expect(countDiffHunks(computeLineDiff("", "a"))).toBe(1);
    expect(computeLineDiff("a", "").map((row) => row.kind)).toEqual(["del"]);
  });
});

describe("MonacoDiffView", () => {
  it("always falls back to the file view when the snapshot is missing", () => {
    render(
      <MonacoDiffView
        path="D:/p/a.ts"
        original="old"
        modified="new file body"
        missingSnapshot
        monacoLoader={null}
      />,
    );
    expect(screen.getByTestId("no-snapshot-banner").textContent).toBe(NO_SNAPSHOT_BANNER);
    expect(screen.getByTestId("monaco-fallback")).toBeTruthy();
    expect(screen.queryByTestId("diff-fallback")).toBeNull();
  });

  it("renders split red/green rows and supports inline toggle + hunk nav", () => {
    const onPrevHunk = vi.fn();
    const onNextHunk = vi.fn();
    const { container } = render(
      <MonacoDiffView
        path="a.ts"
        original={"a\nb\nc\nd"}
        modified={"a\nX\nc\nY"}
        monacoLoader={null}
        onPrevHunk={onPrevHunk}
        onNextHunk={onNextHunk}
      />,
    );
    const fallback = screen.getByTestId("diff-fallback");
    expect(fallback.getAttribute("data-layout")).toBe("split");
    const deleted = container.querySelectorAll('[data-kind="del"]');
    const added = container.querySelectorAll('[data-kind="add"]');
    expect(deleted.length).toBe(2);
    expect(added.length).toBe(2);

    fireEvent.click(screen.getByRole("button", { name: "下一处" }));
    expect(onNextHunk).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole("button", { name: "上一处" }));
    expect(onPrevHunk).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: "切换行内视图" }));
    expect(screen.getByTestId("diff-fallback").getAttribute("data-layout")).toBe("inline");
  });

  it("switches to the editable Monaco file view in Edit mode", () => {
    render(
      <MonacoDiffView
        path="a.ts"
        original="old"
        modified="new"
        mode="edit"
        monacoLoader={null}
      />,
    );
    expect(screen.getByTestId("monaco-fallback")).toBeTruthy();
    expect(screen.queryByTestId("diff-fallback")).toBeNull();
  });

  it("jumps to the hunk containing focusLine", () => {
    render(
      <MonacoDiffView
        path="a.ts"
        original={"a\nb\nc\nd\ne"}
        modified={"a\nX\nc\nd\nY"}
        focusLine={5}
        monacoLoader={null}
      />,
    );
    expect(screen.getByText("2 / 2")).toBeTruthy();
  });
});
