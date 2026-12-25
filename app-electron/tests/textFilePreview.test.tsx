// @vitest-environment jsdom
/**
 * The preview workspace's file tab must show the file body.
 *
 * Regression: opening a text file rendered nothing but the path in a
 * placeholder, because the only reader available (`readFilePreview`) stops at
 * 4 KB and was never wired into the pane.
 */
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  TextFilePreview,
  formatFileSize,
  preparePreviewText,
  type FileTextReadResult,
} from "../src/renderer/windows/preview/TextFilePreview";

afterEach(cleanup);

function reader(result: FileTextReadResult) {
  return async () => result;
}

describe("formatFileSize", () => {
  it("keeps bytes exact and rounds kilobytes", () => {
    expect(formatFileSize(0)).toBe("0 B");
    expect(formatFileSize(999)).toBe("999 B");
    expect(formatFileSize(1536)).toBe("1.5 KB");
    expect(formatFileSize(240 * 1024)).toBe("240 KB");
    expect(formatFileSize(3.5 * 1024 * 1024)).toBe("3.5 MB");
  });
});

describe("TextFilePreview", () => {
  it("renders the file body instead of the path placeholder", async () => {
    render(
      <TextFilePreview
        path={"D:/cc/app.ts"}
        readFile={reader({ kind: "text", content: "const answer = 42;", size: 18, truncated: false })}
      />,
    );
    await waitFor(() => expect(screen.getByTestId("monaco-fallback")).toBeTruthy());
    const body = screen.getByTestId("monaco-fallback") as HTMLTextAreaElement;
    expect(body.value).toBe("const answer = 42;");
    expect(screen.getByTestId("text-file-preview-size").textContent).toBe("18 B");
    // The single path bar carries the path instead of a duplicated title row.
    expect((screen.getByTestId("preview-path-input") as HTMLInputElement).value).toBe(
      "D:/cc/app.ts",
    );
    expect(document.querySelector(".lunac-text-preview__bar")).toBeNull();
  });

  it("flags a truncated read", async () => {
    render(
      <TextFilePreview
        path={"D:/big.log"}
        readFile={reader({ kind: "text", content: "line 1", size: 4 * 1024 * 1024, truncated: true })}
      />,
    );
    await waitFor(() => expect(screen.getByText(/仅显示开头部分/)).toBeTruthy());
  });

  it("explains a missing file and a binary file instead of staying blank", async () => {
    const { unmount } = render(
      <TextFilePreview path={"D:/gone.txt"} readFile={reader({ kind: "missing", content: "", size: 0, truncated: false })} />,
    );
    await waitFor(() => expect(screen.getByText(/文件不存在或无法读取/)).toBeTruthy());
    unmount();

    render(
      <TextFilePreview
        path={"D:/a.exe"}
        readFile={reader({ kind: "binary", content: "二进制文件 (12 KB)", size: 12000, truncated: false })}
      />,
    );
    await waitFor(() => expect(screen.getByText(/二进制文件/)).toBeTruthy());
  });

  it("says so when the window has no reader at all", async () => {
    render(<TextFilePreview path={"D:/a.txt"} />);
    await waitFor(() => expect(screen.getByText(/没有文件读取通道/)).toBeTruthy());
  });
});

/** 一条 150 KB 上下、**只有一行**的压缩 `.motion3.json`（Live2D 参数曲线就是这个形状）。 */
function compactMotion3(): string {
  const segments = Array.from(
    { length: 30000 },
    (_, index) => Math.round(Math.sin(index) * 1000) / 1000,
  );
  return JSON.stringify({
    Version: 3,
    Meta: { Name: "狐仙", Fps: 30, CurveCount: 1 },
    Curves: [{ Target: "Parameter", Id: "ParamAngleX", Segments: segments }],
  });
}

describe("preparePreviewText", () => {
  it("pretty-prints a 150 KB single-line .motion3.json", () => {
    const raw = compactMotion3();
    expect(raw.length).toBeGreaterThan(150 * 1024);
    expect(raw).not.toContain("\n");

    const plan = preparePreviewText("E:/Live2dbase/狐仙 完整版/狐仙.motion3.json", raw);
    expect(plan.autoFormatted).toBe(true);
    expect(plan.forceWrap).toBe(false);
    expect(plan.text.split("\n").length).toBeGreaterThan(100);
    expect(plan.text).toContain('"Curves"');
    // 美化只是多加了空白，内容一条不少。
    expect(JSON.parse(plan.text)).toEqual(JSON.parse(raw));
  });

  it("force-wraps a huge single line that is not valid JSON instead of throwing", () => {
    const raw = "x".repeat(200000);
    const plan = preparePreviewText("D:/huge.txt", raw);
    expect(plan.autoFormatted).toBe(false);
    expect(plan.forceWrap).toBe(true);
    expect(plan.text).toBe(raw);

    // 天生不合法的 `.json`：不能抛异常，落到换行兜底。
    const broken = preparePreviewText("D:/broken.json", "{".repeat(20000));
    expect(broken.autoFormatted).toBe(false);
    expect(broken.forceWrap).toBe(true);
    expect(broken.text.length).toBe(20000);
  });

  it("leaves ordinary short files alone", () => {
    const raw = '{\n  "a": 1\n}';
    expect(preparePreviewText("D:/a.json", raw)).toEqual({
      text: raw,
      autoFormatted: false,
      forceWrap: false,
    });
  });
});

describe("TextFilePreview auto-format banner", () => {
  it("shows the read-only hint and expanded text for a compact motion3 file", async () => {
    const raw = compactMotion3();
    render(
      <TextFilePreview
        path={"D:/model/狐仙.motion3.json"}
        readFile={reader({ kind: "text", content: raw, size: raw.length, truncated: false })}
      />,
    );
    await waitFor(() => expect(screen.getByTestId("auto-format-banner")).toBeTruthy());
    expect(screen.getByTestId("auto-format-banner").textContent).toContain("原文件未改动");
    const body = screen.getByTestId("monaco-fallback") as HTMLTextAreaElement;
    expect(body.value.split("\n").length).toBeGreaterThan(100);
  });
});

describe("reveal in folder", () => {
  it("prefers the preload bridge over the daemon route", async () => {
    const revealInFolder = vi.fn(async () => true);
    (window as unknown as { lunac?: unknown }).lunac = { revealInFolder };
    try {
      render(
        <TextFilePreview
          path={"E:/Live2dbase/单独模型+UI/狐仙 完整版/a.json"}
          readFile={reader({ kind: "text", content: "{}", size: 2, truncated: false })}
        />,
      );
      await waitFor(() => expect(screen.getByTestId("monaco-fallback")).toBeTruthy());
      fireEvent.click(screen.getByRole("button", { name: "在文件夹中显示" }));
      await waitFor(() => expect(revealInFolder).toHaveBeenCalledTimes(1));
      expect(revealInFolder).toHaveBeenCalledWith(
        "E:/Live2dbase/单独模型+UI/狐仙 完整版/a.json",
      );
    } finally {
      delete (window as unknown as { lunac?: unknown }).lunac;
    }
  });
});
