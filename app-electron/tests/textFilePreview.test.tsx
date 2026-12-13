// @vitest-environment jsdom
/**
 * The preview workspace's file tab must show the file body.
 *
 * Regression: opening a text file rendered nothing but the path in a
 * placeholder, because the only reader available (`readFilePreview`) stops at
 * 4 KB and was never wired into the pane.
 */
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import {
  TextFilePreview,
  formatFileSize,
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
    expect(screen.getByText("app.ts")).toBeTruthy();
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
