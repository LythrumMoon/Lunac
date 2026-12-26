// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  ReviewTab,
  diffLines,
  firstChangedLineOf,
  foldDiffContext,
  hunkStarts,
  type ReviewFileEntry,
} from "../src/renderer/windows/preview/ReviewTab";

afterEach(() => {
  cleanup();
  delete window.lunac;
});

beforeEach(() => {
  window.lunac = {} as never;
});

/** Minimal `window.lunac.getJson` bridge: records requests, returns a fixture. */
function mockDaemonGet(payload: unknown) {
  const getJson = vi.fn(async (_route: string) => payload);
  window.lunac = { getJson } as never;
  return getJson;
}

describe("ReviewTab real diff line model", () => {
  it("computes exact add / del counts and the first changed line", () => {
    const lines = diffLines("alpha\nbravo\ncharlie\n", "alpha\nBRAVO\ncharlie\ndelta\n");
    expect(lines.filter((line) => line.kind === "add").map((line) => line.text)).toEqual([
      "BRAVO",
      "delta",
    ]);
    expect(lines.filter((line) => line.kind === "del").map((line) => line.text)).toEqual([
      "bravo",
    ]);
    // 第一处改动落在 modified 侧第 2 行（BRAVO 取代 bravo）。
    expect(firstChangedLineOf(foldDiffContext(lines))).toBe(2);
  });

  it("groups every contiguous add/del run into one hunk start", () => {
    const rows = foldDiffContext(diffLines("a\nb\nc\nd\ne\nf\n", "a\nB\nc\nd\ne\nF\ng\n"));
    // 两处独立改动（b→B 与 f→F,g 新增）。
    expect(hunkStarts(rows)).toHaveLength(2);
  });

  it("reports no changed line when nothing differs", () => {
    const rows = foldDiffContext(diffLines("a\nb\n", "a\nb\n"));
    expect(firstChangedLineOf(rows)).toBe(0);
    expect(hunkStarts(rows)).toHaveLength(0);
  });
});

describe("ReviewTab real file diff (Slice F3)", () => {
  const entry: ReviewFileEntry = { path: "C:\\work\\demo.ts", status: "M" };

  it("fetches /api/workspace/diff instead of diffing the file against an empty string", async () => {
    const getJson = mockDaemonGet({
      ok: true,
      status: "M",
      source: "baseline",
      original: "one\ntwo\n",
      modified: "one\nTWO\nthree\n",
      additions: 2,
      deletions: 1,
      firstChangedLine: 2,
      hunks: [
        {
          header: "@@ -1,2 +1,3 @@",
          lines: [
            { kind: "ctx", text: "one", oldLine: 1, newLine: 1 },
            { kind: "del", text: "two", oldLine: 2 },
            { kind: "add", text: "TWO", newLine: 2 },
            { kind: "add", text: "three", newLine: 3 },
          ],
        },
      ],
    });

    render(
      <ReviewTab
        groups={[]}
        sessionFiles={[entry]}
        workspaceRoot="C:\\work"
        sessionId="sess-1"
      />,
    );

    fireEvent.click(screen.getByLabelText(`展开差异 ${entry.path}`));

    await waitFor(() => {
      expect(screen.getByTestId("review-diffbar")).toBeTruthy();
    });

    const route = String(getJson.mock.calls[0]?.[0] ?? "");
    expect(route.startsWith("/api/workspace/diff?")).toBe(true);
    expect(route).toContain("workspace=");
    expect(route).toContain("sessionId=sess-1");

    // 真实 hunk：1 增 1 删 + 1 上下文，绝不是整份文件全绿。
    const added = screen.getAllByTestId("review-lines")
      .flatMap((host) => Array.from(host.querySelectorAll('[data-kind="add"]')))
      .map((node) => node.textContent ?? "");
    expect(added.join("|")).toContain("TWO");
    expect(document.querySelectorAll('[data-kind="del"]')).toHaveLength(1);
  });

  it("shows an explicit notice when the backend has no real baseline", async () => {
    mockDaemonGet({ ok: false, error: "path query parameter is required" });
    const entry2: ReviewFileEntry = { path: "C:\\work\\ghost.ts", status: "A" };
    render(<ReviewTab groups={[]} sessionFiles={[entry2]} workspaceRoot="C:\\work" />);
    fireEvent.click(screen.getByLabelText(`展开差异 ${entry2.path}`));
    await waitFor(() => {
      expect(screen.getByText(/path query parameter is required/)).toBeTruthy();
    });
    // 拿不到基线就明说，不伪造一份「整份文件全绿」的差异。
    expect(document.querySelectorAll('[data-kind="add"]')).toHaveLength(0);
  });

  it("jumps to the first changed line and opens the editor at that line", async () => {
    mockDaemonGet({
      ok: true,
      original: "a\nb\nc\n",
      modified: "a\nB\nc\n",
      additions: 1,
      deletions: 1,
      firstChangedLine: 2,
      hunks: [
        {
          lines: [
            { kind: "ctx", text: "a", oldLine: 1, newLine: 1 },
            { kind: "del", text: "b", oldLine: 2 },
            { kind: "add", text: "B", newLine: 2 },
          ],
        },
      ],
    });
    const onOpenFile = vi.fn();
    const entry3: ReviewFileEntry = { path: "C:\\work\\jump.ts", status: "M" };
    render(
      <ReviewTab
        groups={[]}
        sessionFiles={[entry3]}
        workspaceRoot="C:\\work"
        onOpenFile={onOpenFile}
      />,
    );
    fireEvent.click(screen.getByLabelText(`展开差异 ${entry3.path}`));

    const preciseButton = await waitFor(() => screen.getByTestId("review-open-precise"));
    expect(preciseButton.textContent).toContain("第 2 行");
    fireEvent.click(preciseButton);
    expect(onOpenFile).toHaveBeenCalledWith("C:\\work\\jump.ts", 2);

    // 命中的目标行有高亮标记。
    const focused = document.querySelectorAll('[data-focus="true"]');
    expect(focused.length).toBeGreaterThan(0);
  });

  it("honours a focusRequest carrying a line (chat card / session tree jump)", async () => {
    const getJson = mockDaemonGet({
      ok: true,
      original: "",
      modified: "x\ny\n",
      additions: 2,
      deletions: 0,
      firstChangedLine: 2,
      hunks: [
        {
          lines: [
            { kind: "add", text: "x", newLine: 1 },
            { kind: "add", text: "y", newLine: 2 },
          ],
        },
      ],
    });
    const entry4: ReviewFileEntry = { path: "C:\\work\\deep.ts", status: "M" };
    render(
      <ReviewTab
        groups={[]}
        sessionFiles={[entry4]}
        workspaceRoot="C:\\work"
        focusRequest={{ path: "C:\\work\\deep.ts", line: 2, nonce: 1 }}
      />,
    );

    await waitFor(() => {
      expect(getJson).toHaveBeenCalled();
    });
    // 文件被自动展开，并定位到请求的那一行。
    const focused = await waitFor(() => {
      const nodes = document.querySelectorAll('[data-focus="true"]');
      expect(nodes.length).toBeGreaterThan(0);
      return nodes;
    });
    expect(focused[0].textContent).toContain("y");
  });
});
