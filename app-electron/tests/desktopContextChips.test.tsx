// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";

import { DesktopContextChips } from "../src/renderer/windows/chat/DesktopContextChips";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("DesktopContextChips", () => {
  it("injects clipboard text into the composer when @剪贴板 is clicked", async () => {
    const onInsertContext = vi.fn();
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { readText: vi.fn().mockResolvedValue("TypeError: undefined is not a function") },
    });

    render(<DesktopContextChips onInsertContext={onInsertContext} />);
    fireEvent.click(screen.getByRole("button", { name: "@剪贴板" }));

    await waitFor(() => {
      expect(onInsertContext).toHaveBeenCalledWith(
        expect.stringContaining("TypeError: undefined is not a function"),
      );
    });
  });

  it("attaches latest downloaded file when @最近下载 is clicked", async () => {
    const onInsertContext = vi.fn();
    const onAttachFile = vi.fn();
    (window as unknown as { lunac?: unknown }).lunac = {
      downloads: {
        list: vi.fn().mockResolvedValue([
          {
            id: "dl-1",
            filename: "paper.pdf",
            savePath: "D:\\Downloads\\paper.pdf",
            url: "https://example.com/paper.pdf",
          },
        ]),
      },
    };

    render(
      <DesktopContextChips
        onInsertContext={onInsertContext}
        onAttachFile={onAttachFile}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "@最近下载" }));

    await waitFor(() => {
      expect(onAttachFile).toHaveBeenCalledWith("D:\\Downloads\\paper.pdf");
    });
  });
});
