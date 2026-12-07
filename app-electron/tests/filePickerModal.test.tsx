// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  FilePickerModal,
  type FilePickerListing,
} from "../src/renderer/windows/chat/FilePickerModal";

afterEach(cleanup);

const LISTINGS: Record<string, FilePickerListing> = {
  "D:/ws": {
    path: "D:/ws",
    parent: "D:/",
    entries: [
      { name: "src", path: "D:/ws/src", isDir: true },
      { name: "a.ts", path: "D:/ws/a.ts", isDir: false, size: 2048 },
    ],
    quick: [{ label: "工作区", path: "D:/ws" }],
  },
  "D:/ws/src": {
    path: "D:/ws/src",
    parent: "D:/ws",
    entries: [{ name: "main.ts", path: "D:/ws/src/main.ts", isDir: false, size: 10 }],
    quick: [],
  },
};

function renderPicker(overrides: Partial<Parameters<typeof FilePickerModal>[0]> = {}) {
  const loadEntries = vi.fn(async (path: string) => LISTINGS[path] ?? { path, entries: [] });
  const onAttach = vi.fn();
  const onClose = vi.fn();
  render(
    <FilePickerModal
      open
      initialPath="D:/ws"
      quickPaths={[{ label: "工作区", path: "D:/ws" }]}
      loadEntries={loadEntries}
      onAttach={onAttach}
      onClose={onClose}
      {...overrides}
    />,
  );
  return { loadEntries, onAttach, onClose };
}

describe("FilePickerModal", () => {
  it("lists entries from the daemon and attaches a multi-selection", async () => {
    const { onAttach } = renderPicker();
    await screen.findByText("a.ts");
    expect(screen.getByText("src")).toBeTruthy();

    fireEvent.click(screen.getByRole("option", { name: /a\.ts/ }));
    fireEvent.click(screen.getByRole("option", { name: /src/ }));
    expect(screen.getByText("已选择 2 项")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "添加" }));
    expect(onAttach).toHaveBeenCalledWith([
      expect.objectContaining({ path: "D:/ws/a.ts" }),
      expect.objectContaining({ path: "D:/ws/src", isDir: true }),
    ]);
  });

  it("navigates into a folder and back through the parent crumb", async () => {
    const { loadEntries } = renderPicker();
    await screen.findByText("src");
    fireEvent.doubleClick(screen.getByRole("option", { name: /src/ }));
    await screen.findByText("main.ts");
    expect(loadEntries).toHaveBeenCalledWith("D:/ws/src");

    fireEvent.click(screen.getByRole("button", { name: "上一级" }));
    await screen.findByText("a.ts");
    expect(loadEntries).toHaveBeenCalledWith("D:/ws");
  });

  it("jumps to a quick location and closes on Escape", async () => {
    const { loadEntries, onClose } = renderPicker({
      quickPaths: [{ label: "源码", path: "D:/ws/src" }],
    });
    await screen.findByText("a.ts");
    fireEvent.click(screen.getByText("源码"));
    await waitFor(() => expect(loadEntries).toHaveBeenCalledWith("D:/ws/src"));

    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("chooses the current folder in directory mode for project binding", async () => {
    const { onAttach, onClose } = renderPicker({ directoryMode: true });
    await screen.findByText("a.ts");
    fireEvent.click(screen.getByRole("button", { name: "选择当前文件夹" }));
    expect(onAttach).toHaveBeenCalledWith([
      expect.objectContaining({ path: "D:/ws", name: "ws", isDir: true }),
    ]);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("shows a readable error when the directory cannot be read", async () => {
    renderPicker({
      loadEntries: vi.fn(async () => {
        throw new Error("access denied");
      }),
    });
    await screen.findByText(/无法读取目录/);
    expect(screen.getByText(/access denied/)).toBeTruthy();
  });
});
