// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { LauncherWindow } from "../src/renderer/windows/launcher/LauncherWindow";
import { PasteDrawer } from "../src/renderer/windows/launcher/PasteDrawer";
import type { LauncherResult } from "../src/renderer/windows/launcher/ResultList";

afterEach(cleanup);

const results: LauncherResult[] = [
  { id: "app", kind: "app", title: "Visual Studio Code", subtitle: "编辑器", score: 5 },
  { id: "file", kind: "file", title: "notes.md", path: "D:/docs/notes.md", score: 2 },
  { id: "clip", kind: "clipboard", title: "copied text" },
  { id: "plugin", kind: "plugin", title: "OCR" },
];

function rowLabels(): string[] {
  return screen.getAllByRole("option").map((row) => row.querySelector(".lunac-launcher__title")!.textContent ?? "");
}

describe("LauncherWindow keyboard navigation", () => {
  it("moves with arrows/page/home/end and activates with Enter", () => {
    const onActivate = vi.fn();
    render(<LauncherWindow results={results} onActivateResult={onActivate} />);
    const input = screen.getByRole("textbox", { name: "搜索" });
    expect(rowLabels()[0]).toBe("Visual Studio Code");

    fireEvent.keyDown(input, { key: "ArrowDown" });
    expect(screen.getAllByRole("option")[1].getAttribute("data-selected")).toBe("true");
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "ArrowUp" });
    expect(screen.getAllByRole("option")[1].getAttribute("data-selected")).toBe("true");

    fireEvent.keyDown(input, { key: "PageDown" });
    expect(screen.getAllByRole("option")[3].getAttribute("data-selected")).toBe("true");
    fireEvent.keyDown(input, { key: "Home" });
    expect(screen.getAllByRole("option")[0].getAttribute("data-selected")).toBe("true");
    fireEvent.keyDown(input, { key: "End" });
    expect(screen.getAllByRole("option")[3].getAttribute("data-selected")).toBe("true");
    const expectedTitle = rowLabels()[3];

    fireEvent.keyDown(input, { key: "Enter" });
    expect(onActivate.mock.calls[0][0].title).toBe(expectedTitle);
  });

  it("closes on Escape when settings are not open", () => {
    const onClose = vi.fn();
    render(<LauncherWindow results={results} onClose={onClose} />);
    fireEvent.keyDown(screen.getByRole("textbox", { name: "搜索" }), { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("Esc clears a non-empty query before closing the window", () => {
    const onClose = vi.fn();
    render(<LauncherWindow results={results} onClose={onClose} />);
    const input = screen.getByRole("textbox", { name: "搜索" });
    fireEvent.change(input, { target: { value: "notes" } });
    expect((input as HTMLInputElement).value).toBe("notes");
    fireEvent.keyDown(input, { key: "Escape" });
    expect((input as HTMLInputElement).value).toBe("");
    expect(onClose).not.toHaveBeenCalled();
    fireEvent.keyDown(input, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("toggles detailed search on double-click and exits with Escape", () => {
    render(<LauncherWindow results={results} />);
    const input = screen.getByRole("textbox", { name: "搜索" });
    fireEvent.doubleClick(input);
    expect(screen.getByTestId("launcher-detail-bar")).toBeTruthy();
    expect(screen.getByRole("button", { name: "退出详细搜索" })).toBeTruthy();
    fireEvent.keyDown(input, { key: "Escape" });
    expect(screen.queryByTestId("launcher-detail-bar")).toBeNull();
    fireEvent.doubleClick(input);
    expect(screen.getByTestId("launcher-detail-bar")).toBeTruthy();
    fireEvent.doubleClick(input);
    expect(screen.queryByTestId("launcher-detail-bar")).toBeNull();
  });

  it("opens the result context menu and closes it on Escape", () => {
    render(<LauncherWindow results={results} />);
    fireEvent.contextMenu(screen.getAllByRole("option")[0]);
    expect(screen.getByRole("menu")).toBeTruthy();
    expect(screen.getByText("打开所在目录")).toBeTruthy();
    expect(screen.getByText("发送到 AI 助手")).toBeTruthy();
    expect(screen.getByText("从最近记录移除")).toBeTruthy();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("orders by MRU and filters as the user types", () => {
    render(<LauncherWindow results={results} recentIds={["plugin", "app"]} />);
    expect(rowLabels()[0]).toBe("OCR");
    fireEvent.change(screen.getByRole("textbox", { name: "搜索" }), {
      target: { value: "notes" },
    });
    expect(rowLabels()).toEqual(["notes.md"]);
  });

  it("shows an inline calculator result and activates it", () => {
    const onActivate = vi.fn();
    render(<LauncherWindow results={results} onActivateResult={onActivate} />);
    const input = screen.getByRole("textbox", { name: "搜索" });
    fireEvent.change(input, { target: { value: "2+3*4" } });
    expect(screen.getByText("2+3*4 = 14")).toBeTruthy();
    fireEvent.keyDown(input, { key: "Enter" });
    expect(onActivate.mock.calls[0][0].kind).toBe("calculator");
  });
});

describe("LauncherWindow asks for transparent 680px shell", () => {
  it("uses the 680px width and 50px search bar", () => {
    const { container } = render(<LauncherWindow results={results} />);
    const root = container.querySelector<HTMLElement>(".lunac-launcher")!;
    expect(root.style.width).toBe("680px");
    expect(root.querySelector<HTMLElement>(".lunac-launcher__searchbar")!.style.height).toBe(
      "50px",
    );
  });
});

describe("PasteDrawer auto-hide", () => {
  it("hides whenever Global Settings is open, even with files", () => {
    const { rerender } = render(
      <PasteDrawer files={["D:/a.txt", "D:/b.txt"]} settingsOpen={false} />,
    );
    expect(screen.getByTestId("paste-drawer")).toBeTruthy();
    rerender(<PasteDrawer files={["D:/a.txt", "D:/b.txt"]} settingsOpen />);
    expect(screen.queryByTestId("paste-drawer")).toBeNull();
  });

  it("removes one file or clears all", () => {
    const onRemove = vi.fn();
    const onClear = vi.fn();
    render(
      <PasteDrawer files={["D:/a.txt", "D:/b.txt"]} onRemove={onRemove} onClear={onClear} />,
    );
    expect(screen.getByText("a.txt")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "移除附件 a.txt" }));
    expect(onRemove).toHaveBeenCalledWith(0);
    fireEvent.click(screen.getByRole("button", { name: "清空全部附件" }));
    expect(onClear).toHaveBeenCalledTimes(1);
  });
});

describe("LauncherWindow settings + attachments", () => {
  it("hides the drawer when entering settings and restores it on Escape", () => {
    render(
      <LauncherWindow
        results={results}
        defaultAttachedFiles={["D:/a.txt"]}
        settingsContent={<div>settings body</div>}
      />,
    );
    expect(screen.getByTestId("paste-drawer")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "设置" }));
    expect(screen.queryByTestId("paste-drawer")).toBeNull();
    expect(screen.getByTestId("launcher-settings")).toBeTruthy();
    expect(screen.getByText("settings body")).toBeTruthy();

    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByTestId("launcher-settings")).toBeNull();
    expect(screen.getByTestId("paste-drawer")).toBeTruthy();
  });

  it("adds pasted and dropped files to the drawer", () => {
    const onDropFiles = vi.fn();
    const { container } = render(
      <LauncherWindow results={results} onDropFiles={onDropFiles} />,
    );
    const input = screen.getByRole("textbox", { name: "搜索" });
    fireEvent.paste(input, {
      clipboardData: { files: [{ name: "pasted.txt", path: "D:/pasted.txt" }] },
    });
    expect(screen.getByText("pasted.txt")).toBeTruthy();

    fireEvent.drop(container.querySelector(".lunac-launcher")!, {
      dataTransfer: { files: [{ name: "dropped.txt", path: "D:/dropped.txt" }] },
    });
    expect(onDropFiles).toHaveBeenCalledWith(["D:/dropped.txt"]);
    expect(screen.getByText("dropped.txt")).toBeTruthy();
  });

  it("hides the file-system subtitle on app rows", () => {
    render(
      <LauncherWindow
        results={[
          { id: "app:code", kind: "app", title: "Code", subtitle: "C:/apps/Code.exe" },
          { id: "file:notes", kind: "file", title: "notes.md", subtitle: "C:/docs/notes.md" },
        ]}
      />,
    );
    expect(screen.queryByText("C:/apps/Code.exe")).toBeNull();
    expect(screen.getByText("C:/docs/notes.md")).toBeTruthy();
  });

  it("auto-attaches real clipboard file paths once per fingerprint", async () => {
    const read = vi.fn().mockResolvedValue({ files: ["D:/clip/a.txt"] });
    render(<LauncherWindow results={results} onReadClipboard={read} />);
    expect(await screen.findByText("a.txt")).toBeTruthy();
    window.dispatchEvent(new Event("focus"));
    await waitFor(() => expect(read.mock.calls.length).toBeGreaterThanOrEqual(2));
    expect(screen.getAllByText("a.txt")).toHaveLength(1);
  });

  it("offers plain clipboard text for quick paste and dismissal", async () => {
    const read = vi.fn().mockResolvedValue({ text: "hello clipboard" });
    render(<LauncherWindow results={results} onReadClipboard={read} />);
    const strip = await screen.findByTestId("launcher-clipboard-text");
    expect(strip.textContent).toContain("hello clipboard");
    fireEvent.click(screen.getByText("粘贴"));
    expect((screen.getByRole("textbox", { name: "搜索" }) as HTMLInputElement).value).toBe(
      "hello clipboard",
    );
    expect(screen.queryByTestId("launcher-clipboard-text")).toBeNull();
  });

  it("keeps a single clear-all control in the drawer dock", () => {
    render(<PasteDrawer files={["D:/a.txt", "D:/b.txt"]} />);
    expect(screen.getAllByRole("button", { name: "清空全部附件" })).toHaveLength(1);
    expect(screen.queryByText("已附加 2 项")).toBeNull();
    expect(screen.queryByText("清空")).toBeNull();
  });
});
