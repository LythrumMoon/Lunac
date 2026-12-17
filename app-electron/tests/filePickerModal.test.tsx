// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  FilePickerModal,
  folderNameOf,
  isPermissionDenied,
  matchTypeAhead,
  normalizeDisplayPath,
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
      { name: "photo.png", path: "D:/ws/photo.png", isDir: false, size: 4096 },
    ],
    quick: [{ label: "工作区", path: "D:/ws" }],
    drives: [{ label: "D:\\", path: "D:/" }],
  },
  "D:/ws/src": {
    path: "D:/ws/src",
    parent: "D:/ws",
    entries: [{ name: "main.ts", path: "D:/ws/src/main.ts", isDir: false, size: 10 }],
    quick: [],
  },
  "D:/ws/lib": {
    path: "D:/ws/lib",
    parent: "D:/ws",
    entries: [{ name: "util.ts", path: "D:/ws/lib/util.ts", isDir: false, size: 20 }],
    quick: [],
  },
};

const fetchMock = vi.fn(
  async (_route: string, _init?: RequestInit) =>
    ({
      ok: true,
      status: 200,
      json: async () => ({ ok: true }),
    }) as unknown as Response,
);

function calledRoutes(): string[] {
  return fetchMock.mock.calls.map((call) => String(call[0]));
}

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

function row(name: RegExp) {
  return screen.getByRole("option", { name });
}

function menuItem(label: string) {
  return within(screen.getByRole("menu", { name: "文件操作" })).getByRole("menuitem", {
    name: label,
  });
}

beforeEach(() => {
  window.localStorage.clear();
  fetchMock.mockClear();
  vi.stubGlobal("fetch", fetchMock);
  vi.stubGlobal("navigator", {
    ...globalThis.navigator,
    clipboard: { writeText: vi.fn(async () => undefined) },
  });
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("FilePickerModal — path helpers", () => {
  it("strips Windows extended-length prefixes defensively", () => {
    expect(normalizeDisplayPath("\\\\?\\C:\\Windows\\System32")).toBe("C:\\Windows\\System32");
    expect(normalizeDisplayPath("\\\\?\\UNC\\server\\share\\dir")).toBe(
      "\\\\server\\share\\dir",
    );
    expect(normalizeDisplayPath("D:/ws")).toBe("D:/ws");
    expect(normalizeDisplayPath("")).toBe("");
    expect(folderNameOf("\\\\?\\C:\\Windows")).toBe("Windows");
    expect(folderNameOf("C:/")).toBe("C:\\");
  });

  it("detects the Windows SYSTEM ACL failure shapes", () => {
    expect(isPermissionDenied({ status: 403 })).toBe(true);
    expect(isPermissionDenied({ code: "PERMISSION_DENIED" })).toBe(true);
    expect(isPermissionDenied(new Error("os error 5: 拒绝访问。"))).toBe(true);
    expect(isPermissionDenied(new Error("该目录受 Windows 系统权限保护"))).toBe(true);
    expect(isPermissionDenied(new Error("not found"))).toBe(false);
  });
});

describe("FilePickerModal — requirement 1: chrome and dimensions", () => {
  it("keeps the folder tab bar, one toolbar row, filter bar, stats and preview", async () => {
    renderPicker();
    await screen.findByText("a.ts");

    // No top-left title any more.
    expect(screen.queryByText("添加文件或图片")).toBeNull();
    expect(screen.queryByText("选择项目目录")).toBeNull();

    expect(screen.getByRole("button", { name: "后退" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "前进" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "刷新" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "关闭文件选择" })).toBeTruthy();
    expect(screen.getByLabelText("路径")).toBeTruthy();
    expect(screen.getByPlaceholderText("搜索当前目录...")).toBeTruthy();
    expect(screen.getByText("1 个文件夹 · 2 个文件")).toBeTruthy();
    expect(screen.getByText("文件类型")).toBeTruthy();
    expect(screen.getByRole("button", { name: "文件类型" })).toBeTruthy();
    expect(screen.getByText("选择文件或文件夹以预览")).toBeTruthy();
    expect(screen.getByRole("button", { name: "选择文件" })).toBeTruthy();
    expect(screen.getAllByRole("button", { name: "取消" }).length).toBeGreaterThan(0);

    // Shared dialog class carries the 1400x750 geometry from filePicker.css.
    expect(document.querySelector(".lunac-file-picker")).toBeTruthy();
    // Same-row path bar + narrow search bar + icon-only go button.
    const toolbar = document.querySelector(".lunac-file-picker__toolbar") as HTMLElement;
    expect(toolbar).toBeTruthy();
    expect(toolbar.querySelector(".lunac-file-picker__address")).toBeTruthy();
    expect(toolbar.querySelector(".lunac-file-picker__searchbar")).toBeTruthy();
    const go = screen.getByRole("button", { name: "前往" });
    expect(go.textContent).toBe("");
    expect(go.querySelector("svg")).toBeTruthy();
    // No emoji anywhere in the rendered chrome.
    expect(/[\u{1F300}-\u{1FAFF}\u{2600}-\u{27BF}]/u.test(document.body.textContent ?? "")).toBe(
      false,
    );
    expect(document.querySelector("select")).toBeNull();
  });

  it("imports the dedicated stylesheet", async () => {
    const source = await import("node:fs/promises").then((fs) =>
      fs.readFile(
        "src/renderer/styles/filePicker.css",
        "utf8",
      ),
    );
    // The dialog scales with its host window instead of using fixed pixels.
    expect(source).toContain("width: min(94vw, 1120px)");
    expect(source).toContain("height: min(88vh, 720px)");
    expect(source).toContain("max-width: calc(100vw - 24px)");
    expect(source).toContain("max-height: calc(100vh - 24px)");
    expect(source).toContain("min-width: 0");
    expect(source).toContain("min-height: 0");
    // The footer stays pinned and may wrap rather than clip its buttons.
    expect(source).toMatch(/\.lunac-file-picker__foot \{[^}]*flex: 0 0 auto;/);
    expect(source).toMatch(/\.lunac-file-picker__foot \{[^}]*flex-wrap: wrap;/);
    // Responsive breakpoints for narrow plugin windows.
    expect(source).toContain("@media (max-width: 960px)");
    expect(source).toContain("@media (max-width: 680px)");
    expect(source).toMatch(
      /@media \(max-width: 960px\) \{[\s\S]*\.lunac-file-picker__preview \{\s*display: none;/,
    );
    expect(source).toMatch(
      /@media \(max-width: 960px\) \{[\s\S]*\.lunac-file-picker__body \{\s*display: grid;/,
    );
    expect(source).not.toContain("scrollbar-width");
    expect(source).not.toContain("scrollbar-color");
  });
});

describe("FilePickerModal — requirement 2: folder tab bar", () => {
  it("starts with one tab labelled with the current folder and updates it on navigation", async () => {
    renderPicker();
    await screen.findByText("src");

    const tabs = screen.getAllByRole("tab");
    expect(tabs).toHaveLength(1);
    expect(tabs[0].textContent).toContain("ws");
    expect(screen.queryByRole("button", { name: /关闭标签/ })).toBeNull();

    fireEvent.doubleClick(row(/src/));
    await screen.findByText("main.ts");
    const after = screen.getAllByRole("tab");
    expect(after).toHaveLength(1);
    expect(after[0].textContent).toContain("src");
    expect(after[0].getAttribute("aria-label")).toBe("D:/ws/src");
  });

  it("opens a folder in a new tab on middle click and closes it again", async () => {
    const { loadEntries } = renderPicker();
    await screen.findByText("src");

    // middlex does not exist in jsdom: dispatch mousedown/auxclick with button 1.
    fireEvent.mouseDown(row(/src/), { button: 1 });
    await waitFor(() => expect(screen.getAllByRole("tab")).toHaveLength(2));
    await screen.findByText("main.ts");
    expect(loadEntries).toHaveBeenCalledWith("D:/ws/src");

    const tabs = screen.getAllByRole("tab");
    expect(tabs[1].getAttribute("aria-label")).toBe("D:/ws/src");

    // Each tab keeps its own path: switching back shows the original listing.
    fireEvent.click(tabs[0]);
    await screen.findByText("a.ts");
    expect(screen.getByLabelText("路径")).toHaveProperty("value", "D:/ws");

    const closeButton = screen.getByRole("button", { name: "关闭标签 ws" });
    fireEvent.click(closeButton);
    await waitFor(() => expect(screen.getAllByRole("tab")).toHaveLength(1));
  });

  it("also honours onAuxClick with the middle button", async () => {
    renderPicker();
    await screen.findByText("src");
    fireEvent(
      row(/src/),
      new MouseEvent("auxclick", { bubbles: true, cancelable: true, button: 1 }),
    );
    await waitFor(() => expect(screen.getAllByRole("tab")).toHaveLength(2));
  });

  it("keeps independent history per tab", async () => {
    renderPicker();
    await screen.findByText("src");
    fireEvent.doubleClick(row(/src/));
    await screen.findByText("main.ts");
    // Second tab via middle click on the parent row.
    const parentRow = screen.getByRole("button", { name: "上一级" });
    fireEvent.mouseDown(parentRow, { button: 1 });
    await screen.findByText("a.ts");
    expect(screen.getAllByRole("tab")).toHaveLength(2);
    // The new tab has no history of its own.
    expect(screen.getByRole("button", { name: "后退" })).toHaveProperty("disabled", true);
  });
});

describe("FilePickerModal — requirement 3: path bar, search and go button", () => {
  it("navigates through the editable address bar with the icon-only go button", async () => {
    const { loadEntries } = renderPicker();
    await screen.findByText("a.ts");
    const address = screen.getByLabelText("路径") as HTMLInputElement;
    fireEvent.change(address, { target: { value: "D:/ws/src" } });
    fireEvent.click(screen.getByRole("button", { name: "前往" }));
    await screen.findByText("main.ts");
    expect(loadEntries).toHaveBeenCalledWith("D:/ws/src");
  });

  it("normalises an extended-length path typed into the address bar", async () => {
    const { loadEntries } = renderPicker();
    await screen.findByText("a.ts");
    const address = screen.getByLabelText("路径") as HTMLInputElement;
    fireEvent.change(address, { target: { value: "\\\\?\\D:/ws/src" } });
    expect(address.value).toBe("D:/ws/src");
    fireEvent.click(screen.getByRole("button", { name: "前往" }));
    await screen.findByText("main.ts");
    expect(loadEntries).toHaveBeenCalledWith("D:/ws/src");
  });

  it("filters the current directory live and by file type", async () => {
    renderPicker();
    await screen.findByText("a.ts");

    const search = screen.getByPlaceholderText("搜索当前目录...");
    fireEvent.change(search, { target: { value: "photo" } });
    await waitFor(() => expect(screen.queryByText("a.ts")).toBeNull());
    expect(screen.getByText("photo.png")).toBeTruthy();

    fireEvent.change(search, { target: { value: "" } });
    await screen.findByText("a.ts");

    fireEvent.click(screen.getByRole("button", { name: "文件类型" }));
    const menu = screen.getByRole("listbox", { name: "文件类型选项" });
    fireEvent.click(within(menu).getByRole("option", { name: /图片/ }));
    await waitFor(() => expect(screen.queryByText("a.ts")).toBeNull());
    expect(screen.getByText("photo.png")).toBeTruthy();
    expect(screen.getByText("src")).toBeTruthy();
  });
});

describe("FilePickerModal — requirement 4: Explorer selection without checkboxes", () => {
  it("renders no checkboxes at all", async () => {
    renderPicker();
    await screen.findByText("a.ts");
    expect(document.querySelectorAll('input[type="checkbox"]')).toHaveLength(0);
    expect(document.querySelector(".lunac-file-picker__check")).toBeNull();
  });

  it("plain click single-selects and clears the previous selection", async () => {
    renderPicker();
    await screen.findByText("a.ts");

    fireEvent.click(row(/a\.ts/));
    expect(screen.getByText("已选择 1 项")).toBeTruthy();
    expect(row(/a\.ts/).getAttribute("aria-selected")).toBe("true");

    fireEvent.click(row(/photo\.png/));
    expect(screen.getByText("已选择 1 项")).toBeTruthy();
    expect(row(/a\.ts/).getAttribute("aria-selected")).toBe("false");
    expect(row(/photo\.png/).getAttribute("aria-selected")).toBe("true");
  });

  it("Ctrl+Click toggles an item in and out", async () => {
    renderPicker();
    await screen.findByText("a.ts");

    fireEvent.click(row(/a\.ts/));
    fireEvent.click(row(/src/), { ctrlKey: true });
    expect(screen.getByText("已选择 2 项")).toBeTruthy();

    fireEvent.click(row(/src/), { ctrlKey: true });
    expect(screen.getByText("已选择 1 项")).toBeTruthy();
    expect(row(/src/).getAttribute("aria-selected")).toBe("false");
  });

  it("Shift+Click selects the inclusive range from the anchor", async () => {
    renderPicker();
    await screen.findByText("a.ts");

    fireEvent.click(row(/src/));
    fireEvent.click(row(/photo\.png/), { shiftKey: true });
    // Folders sort first: src, a.ts, photo.png -> all three.
    expect(screen.getByText("已选择 3 项")).toBeTruthy();
  });

  it("Ctrl+A selects every visible item", async () => {
    renderPicker();
    await screen.findByText("a.ts");
    fireEvent.keyDown(document.querySelector(".lunac-file-picker__list") as HTMLElement, {
      key: "a",
      ctrlKey: true,
    });
    expect(screen.getByText("已选择 3 项")).toBeTruthy();
  });

  it("double-click enters a folder and confirms a file", async () => {
    const { onAttach, onClose } = renderPicker();
    await screen.findByText("src");
    fireEvent.doubleClick(row(/src/));
    await screen.findByText("main.ts");

    fireEvent.doubleClick(row(/main\.ts/));
    expect(onAttach).toHaveBeenCalledWith([
      expect.objectContaining({ path: "D:/ws/src/main.ts" }),
    ]);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("attaches a multi-selection through the primary button", async () => {
    const { onAttach } = renderPicker();
    await screen.findByText("a.ts");

    fireEvent.click(row(/a\.ts/));
    fireEvent.click(row(/src/), { ctrlKey: true });
    expect(screen.getByText("已选择 2 项")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "选择文件" }));
    expect(onAttach).toHaveBeenCalledWith([
      expect.objectContaining({ path: "D:/ws/a.ts", isDir: false }),
      expect.objectContaining({ path: "D:/ws/src", isDir: true }),
    ]);
  });
});

describe("FilePickerModal — requirement 5: footer status", () => {
  it("shows only 已选择 N 项 without any path suffix", async () => {
    renderPicker();
    await screen.findByText("a.ts");
    expect(screen.getByText("已选择 0 项")).toBeTruthy();

    fireEvent.click(row(/a\.ts/));
    const status = document.querySelector(".lunac-file-picker__selection") as HTMLElement;
    expect(status.textContent).toBe("已选择 1 项");
    expect(status.textContent).not.toContain("/");
    expect(status.textContent).not.toContain("C:");
    expect(status.textContent).not.toContain("?");
    expect(document.querySelector(".lunac-file-picker__crumbhint")).toBeNull();
  });
});

describe("FilePickerModal — requirement 6: right-click context menu", () => {
  it("exposes the full Windows context menu", async () => {
    renderPicker();
    await screen.findByText("a.ts");
    fireEvent.contextMenu(row(/a\.ts/));

    const menu = screen.getByRole("menu", { name: "文件操作" });
    for (const label of [
      "打开",
      "在资源管理器中打开",
      "复制路径",
      "复制",
      "剪切",
      "粘贴",
      "删除",
    ]) {
      expect(within(menu).getByRole("menuitem", { name: label })).toBeTruthy();
    }
  });

  it("opens a folder by navigating into it", async () => {
    const { loadEntries } = renderPicker();
    await screen.findByText("src");
    fireEvent.contextMenu(row(/src/));
    fireEvent.click(menuItem("打开"));
    await screen.findByText("main.ts");
    expect(loadEntries).toHaveBeenCalledWith("D:/ws/src");
  });

  it("opens a file through POST /api/core/fs/open", async () => {
    renderPicker();
    await screen.findByText("a.ts");
    fireEvent.contextMenu(row(/a\.ts/));
    fireEvent.click(menuItem("打开"));
    await waitFor(() => expect(fetchMock).toHaveBeenCalled());
    const [route, init] = fetchMock.mock.calls[0];
    expect(route).toBe("/api/core/fs/open");
    expect(JSON.parse(String(init?.body))).toEqual({ path: "D:/ws/a.ts" });
  });

  it("reveals through POST /api/core/fs/reveal", async () => {
    renderPicker();
    await screen.findByText("a.ts");
    fireEvent.contextMenu(row(/a\.ts/));
    fireEvent.click(menuItem("在资源管理器中打开"));
    await waitFor(() => expect(fetchMock).toHaveBeenCalled());
    expect(fetchMock.mock.calls[0][0]).toBe("/api/core/fs/reveal");
  });

  it("copies the raw path to the clipboard", async () => {
    renderPicker();
    await screen.findByText("a.ts");
    fireEvent.contextMenu(row(/a\.ts/));
    fireEvent.click(menuItem("复制路径"));
    await waitFor(() =>
      expect(navigator.clipboard.writeText).toHaveBeenCalledWith("D:/ws/a.ts"),
    );
  });

  it("copies, cuts and pastes into the current directory", async () => {
    renderPicker();
    await screen.findByText("a.ts");

    fireEvent.contextMenu(row(/a\.ts/));
    fireEvent.click(menuItem("复制"));
    expect(screen.getByText("已复制 1 项")).toBeTruthy();

    fireEvent.contextMenu(document.querySelector(".lunac-file-picker__list") as HTMLElement);
    fireEvent.click(menuItem("粘贴"));
    await waitFor(() =>
      expect(calledRoutes()).toContain("/api/core/fs/copy"),
    );

    fetchMock.mockClear();
    fireEvent.contextMenu(row(/photo\.png/));
    fireEvent.click(menuItem("剪切"));
    expect(screen.getByText("已剪切 1 项")).toBeTruthy();
    fireEvent.contextMenu(document.querySelector(".lunac-file-picker__list") as HTMLElement);
    fireEvent.click(menuItem("粘贴"));
    await waitFor(() =>
      expect(calledRoutes()).toContain("/api/core/fs/move"),
    );
  });

  it("deletes through POST /api/core/fs/delete and refreshes", async () => {
    const { loadEntries } = renderPicker();
    await screen.findByText("a.ts");
    const callsBefore = loadEntries.mock.calls.length;

    fireEvent.contextMenu(row(/a\.ts/));
    fireEvent.click(menuItem("删除"));
    await waitFor(() =>
      expect(calledRoutes()).toContain("/api/core/fs/delete"),
    );
    await waitFor(() => expect(loadEntries.mock.calls.length).toBeGreaterThan(callsBefore));
    expect(screen.getByText("已删除")).toBeTruthy();
  });
});

describe("FilePickerModal — requirement 7: SYSTEM ACL fallback", () => {
  const forbidden = () =>
    vi.fn(async () => {
      throw Object.assign(new Error("os error 5: 拒绝访问。"), {
        status: 403,
        code: "PERMISSION_DENIED",
      });
    });

  it("shows the inline permission message with the native picker button", async () => {
    renderPicker({ loadEntries: forbidden() });
    await screen.findByText("该文件夹受 Windows 系统权限保护");
    expect(screen.getByText(/受 Windows 系统权限保护/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "使用系统资源选择器" })).toBeTruthy();
    // The generic error note is replaced by the dedicated state.
    expect(screen.queryByText(/^无法读取目录/)).toBeNull();
  });

  it("treats a plain PERMISSION_DENIED code as a permission failure", async () => {
    renderPicker({
      loadEntries: vi.fn(async () => {
        throw { code: "PERMISSION_DENIED", message: "denied" };
      }),
    });
    expect(await screen.findByRole("button", { name: "使用系统资源选择器" })).toBeTruthy();
  });

  it("closes the modal and forwards the native picks to onConfirm", async () => {
    const onExtra = vi.fn();
    const loadEntries = forbidden();
    const onClose = vi.fn();
    const onAttach = vi.fn();
    render(
      <FilePickerModal
        open
        initialPath="D:/ws"
        loadEntries={loadEntries}
        onClose={onClose}
        onAttach={onAttach}
      />,
    );
    await screen.findByRole("button", { name: "使用系统资源选择器" });
    fetchMock.mockResolvedValueOnce({
      ok: true,
      status: 200,
      json: async () => ({ ok: true, paths: ["\\\\?\\D:\\locked\\note.txt"] }),
    } as unknown as Response);

    fireEvent.click(screen.getByRole("button", { name: "使用系统资源选择器" }));
    expect(onClose).toHaveBeenCalledTimes(1);

    // The click first awaits the pending directory listing, so the request is
    // only issued on a later microtask.
    await waitFor(() => expect(fetchMock.mock.calls.length).toBeGreaterThan(0));
    const [route, init] = fetchMock.mock.calls[0];
    expect(route).toBe("/api/core/fs/pick-native");
    expect(JSON.parse(String(init?.body))).toEqual({
      mode: "file",
      multiple: true,
      startPath: "D:/ws",
    });

    await waitFor(() => expect(onAttach).toHaveBeenCalled());
    expect(onAttach).toHaveBeenCalledWith([
      expect.objectContaining({ path: "D:\\locked\\note.txt", name: "note.txt" }),
    ]);
    expect(onExtra).not.toHaveBeenCalled();
  });
});

describe("FilePickerModal — auxiliary behaviour", () => {
  it("previews the selected entry in the right pane", async () => {
    renderPicker();
    await screen.findByText("src");

    fireEvent.click(row(/src/));
    await waitFor(() => expect(screen.getByText("D:/ws/src")).toBeTruthy());

    fireEvent.click(row(/photo\.png/));
    await waitFor(() => expect(screen.getAllByText("4.0 KB").length).toBeGreaterThanOrEqual(2));
    expect(screen.getByText("D:/ws/photo.png")).toBeTruthy();
  });

  it("navigates into a folder and back through the parent row", async () => {
    const { loadEntries } = renderPicker();
    await screen.findByText("src");
    fireEvent.doubleClick(row(/src/));
    await screen.findByText("main.ts");
    expect(loadEntries).toHaveBeenCalledWith("D:/ws/src");

    fireEvent.click(screen.getByRole("button", { name: "上一级" }));
    await screen.findByText("a.ts");
    expect(loadEntries).toHaveBeenCalledWith("D:/ws");
  });

  it("goes back to the previous directory with the back button", async () => {
    const { loadEntries } = renderPicker();
    await screen.findByText("src");
    fireEvent.doubleClick(row(/src/));
    await screen.findByText("main.ts");
    fireEvent.click(screen.getByRole("button", { name: "后退" }));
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
    // A non-permission failure must not offer the native fallback.
    expect(screen.queryByRole("button", { name: "使用系统资源选择器" })).toBeNull();
  });
});

describe("FilePickerModal — path bar quick candidates", () => {
  it("opens a candidate panel under the path bar and orders prefix matches first", async () => {
    renderPicker();
    await screen.findByText("a.ts");
    const address = screen.getByLabelText("路径") as HTMLInputElement;

    fireEvent.change(address, { target: { value: "d" } });
    const panel = await screen.findByRole("listbox", { name: "路径候选" });
    const titles = within(panel)
      .getAllByRole("option")
      .map((node) => node.getAttribute("title"));
    // Visited history (prefix match) leads, then the drive root and the child folder.
    expect(titles[0]).toBe("D:/ws");
    expect(titles).toContain("D:/");
    expect(titles).toContain("D:/ws/src");

    // A prefix hit on the label beats a plain substring hit.
    fireEvent.change(address, { target: { value: "ws" } });
    const filtered = within(screen.getByRole("listbox", { name: "路径候选" }))
      .getAllByRole("option")
      .map((node) => node.getAttribute("title"));
    expect(filtered[0]).toBe("D:/ws");
    expect(filtered[1]).toBe("D:/ws/src");
  });

  it("jumps to a candidate on click and closes the panel", async () => {
    const { loadEntries } = renderPicker();
    await screen.findByText("a.ts");
    const address = screen.getByLabelText("路径") as HTMLInputElement;

    fireEvent.change(address, { target: { value: "src" } });
    const panel = screen.getByRole("listbox", { name: "路径候选" });
    fireEvent.click(within(panel).getAllByRole("option")[0]);

    await waitFor(() => expect(loadEntries).toHaveBeenCalledWith("D:/ws/src"));
    await screen.findByText("main.ts");
    expect(screen.queryByRole("listbox", { name: "路径候选" })).toBeNull();
  });

  it("moves the highlight with ArrowDown and jumps with Enter", async () => {
    const { loadEntries } = renderPicker();
    await screen.findByText("a.ts");
    const address = screen.getByLabelText("路径") as HTMLInputElement;

    fireEvent.focus(address);
    fireEvent.change(address, { target: { value: "d" } });
    const first = within(screen.getByRole("listbox", { name: "路径候选" })).getAllByRole("option");
    expect(first[0].getAttribute("aria-selected")).toBe("true");

    fireEvent.keyDown(address, { key: "ArrowDown" });
    const moved = within(screen.getByRole("listbox", { name: "路径候选" })).getAllByRole("option");
    expect(moved[0].getAttribute("aria-selected")).toBe("false");
    expect(moved[1].getAttribute("aria-selected")).toBe("true");
    const target = moved[1].getAttribute("title");

    fireEvent.keyDown(address, { key: "Enter" });
    await waitFor(() => expect(loadEntries).toHaveBeenCalledWith(target));
    expect(screen.queryByRole("listbox", { name: "路径候选" })).toBeNull();
  });

  it("closes the panel with Escape without closing the picker", async () => {
    const { onClose } = renderPicker();
    await screen.findByText("a.ts");
    const address = screen.getByLabelText("路径") as HTMLInputElement;

    fireEvent.focus(address);
    expect(screen.getByRole("listbox", { name: "路径候选" })).toBeTruthy();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("listbox", { name: "路径候选" })).toBeNull();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("keeps the file search box a pure filter with no dropdown at all", async () => {
    renderPicker();
    await screen.findByText("a.ts");
    const search = screen.getByPlaceholderText("搜索当前目录...");

    fireEvent.focus(search);
    fireEvent.change(search, { target: { value: "d" } });
    expect(screen.queryByRole("listbox", { name: "路径候选" })).toBeNull();
    expect(document.querySelector(".lunac-file-picker__pathmenu")).toBeNull();
    expect(screen.queryByRole("button", { name: "路径候选" })?.getAttribute("aria-expanded")).toBe(
      "false",
    );
  });
});

describe("FilePickerModal — view modes and sorting", () => {
  const listNames = () =>
    screen
      .getAllByRole("option")
      .map((node) => node.querySelector(".lunac-file-picker__name")?.textContent);

  it("switches details / list / grid views and persists the choice", async () => {
    renderPicker();
    await screen.findByText("a.ts");
    const list = () => document.querySelector(".lunac-file-picker__list") as HTMLElement;

    // Details is the default and carries real column headers.
    expect(list().dataset.view).toBe("details");
    expect(document.querySelector(".lunac-file-picker__head")).toBeTruthy();
    expect(screen.getByText("修改时间")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "紧凑列表视图" }));
    expect(list().dataset.view).toBe("list");
    expect(document.querySelector(".lunac-file-picker__head")).toBeNull();
    expect(window.localStorage.getItem("lunac.filePicker.viewMode")).toBe("list");
    expect(screen.getByRole("button", { name: "紧凑列表视图" }).getAttribute("aria-pressed")).toBe(
      "true",
    );

    fireEvent.click(screen.getByRole("button", { name: "图标网格视图" }));
    expect(list().dataset.view).toBe("grid");
    expect(window.localStorage.getItem("lunac.filePicker.viewMode")).toBe("grid");
    expect(screen.getByRole("button", { name: "图标网格视图" }).getAttribute("aria-pressed")).toBe(
      "true",
    );
    expect(screen.getByText("photo.png")).toBeTruthy();
    expect(document.querySelectorAll(".lunac-file-picker__gridicon").length).toBe(3);
  });

  it("sorts by name, size and direction from the header and the sort menu", async () => {
    renderPicker();
    await screen.findByText("a.ts");

    // Folders first, then files by name.
    expect(listNames()).toEqual(["src", "a.ts", "photo.png"]);

    // Clicking the active header flips the direction; folders still lead.
    fireEvent.click(screen.getByRole("button", { name: "按名称排序" }));
    expect(listNames()).toEqual(["src", "photo.png", "a.ts"]);
    expect(window.localStorage.getItem("lunac.filePicker.sort")).toBe(
      JSON.stringify({ field: "name", dir: "desc" }),
    );

    // A new field starts ascending and is persisted.
    fireEvent.click(screen.getByRole("button", { name: "排序方式" }));
    const menu = () => screen.getByRole("menu", { name: "排序选项" });
    fireEvent.click(within(menu()).getByRole("menuitemradio", { name: "大小" }));
    expect(listNames()).toEqual(["src", "a.ts", "photo.png"]);
    expect(window.localStorage.getItem("lunac.filePicker.sort")).toBe(
      JSON.stringify({ field: "size", dir: "asc" }),
    );

    // Clicking the active field again flips to descending.
    fireEvent.click(within(menu()).getByRole("menuitemradio", { name: "大小" }));
    expect(listNames()).toEqual(["src", "photo.png", "a.ts"]);

    // The direction buttons in the menu are explicit and close the menu.
    fireEvent.click(within(menu()).getByRole("menuitemradio", { name: "降序" }));
    expect(listNames()).toEqual(["src", "photo.png", "a.ts"]);
    expect(screen.queryByRole("menu", { name: "排序选项" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "排序方式" }));
    fireEvent.click(within(menu()).getByRole("menuitemradio", { name: "升序" }));
    expect(listNames()).toEqual(["src", "a.ts", "photo.png"]);
    expect(screen.queryByRole("menu", { name: "排序选项" })).toBeNull();
  });

  it("orders by modified time and by type", async () => {
    const listing: FilePickerListing = {
      path: "D:/ws",
      entries: [
        { name: "b.txt", path: "D:/ws/b.txt", isDir: false, size: 1, modified: 1000 },
        { name: "a.txt", path: "D:/ws/a.txt", isDir: false, size: 1, modified: 3000 },
        { name: "z.ts", path: "D:/ws/z.ts", isDir: false, size: 1, modified: 2000 },
      ],
    };
    render(
      <FilePickerModal
        open
        initialPath="D:/ws"
        loadEntries={vi.fn(async () => listing)}
        onAttach={vi.fn()}
        onClose={vi.fn()}
      />,
    );
    await screen.findByText("b.txt");

    const menu = () => screen.getByRole("menu", { name: "排序选项" });
    fireEvent.click(screen.getByRole("button", { name: "排序方式" }));
    fireEvent.click(within(menu()).getByRole("menuitemradio", { name: "修改时间" }));
    expect(listNames()).toEqual(["b.txt", "z.ts", "a.txt"]);
    fireEvent.click(within(menu()).getByRole("menuitemradio", { name: "修改时间" }));
    expect(listNames()).toEqual(["a.txt", "z.ts", "b.txt"]);

    fireEvent.click(within(menu()).getByRole("menuitemradio", { name: "类型" }));
    expect(listNames()).toEqual(["z.ts", "a.txt", "b.txt"]);
  });
});

describe("matchTypeAhead", () => {
  const items = [
    { id: "jixk", name: "jixk" },
    { id: "jj_box", name: "jj_box" },
    { id: "ja_doc", name: "ja_doc" },
    { id: "xxx", name: "xxx" },
    { id: "fff", name: "fff" },
  ];
  const withoutDoubleJ = items.filter((item) => item.id !== "jj_box");

  it("locks the first j* item for a single key", () => {
    expect(matchTypeAhead(items, "j", null)).toEqual({ matchId: "jixk", nextBuffer: "j" });
    expect(matchTypeAhead(items, "J", null).matchId).toBe("jixk");
  });

  it("prefers a full prefix match built by the second key", () => {
    // j then j -> jj -> the jj* item wins over staying on jixk.
    expect(matchTypeAhead(items, "jj", "jixk")).toEqual({
      matchId: "jj_box",
      nextBuffer: "jj",
    });
    // j then a -> ja -> the ja* item wins.
    expect(matchTypeAhead(items, "ja", "jixk")).toEqual({
      matchId: "ja_doc",
      nextBuffer: "ja",
    });
  });

  it("degrades repeated letters to cycling the j* items when jj* is missing", () => {
    const first = matchTypeAhead(withoutDoubleJ, "j", null);
    expect(first.matchId).toBe("jixk");

    const second = matchTypeAhead(withoutDoubleJ, "jj", first.matchId);
    expect(second.matchId).toBe("ja_doc");
    // The buffer normalises back to the single letter so presses keep cycling.
    expect(second.nextBuffer).toBe("j");

    const third = matchTypeAhead(withoutDoubleJ, second.nextBuffer + "j", second.matchId);
    expect(third.matchId).toBe("jixk");
    expect(third.nextBuffer).toBe("j");
  });

  it("reports no match for keys no item starts with", () => {
    expect(matchTypeAhead(items, "q", null).matchId).toBeNull();
    expect(matchTypeAhead(items, "zz", "xxx").matchId).toBeNull();
    expect(matchTypeAhead([], "j", null).matchId).toBeNull();
  });
});

describe("FilePickerModal — type-ahead wiring", () => {
  it("selects the matched row on a letter key and flashes the prefix capsule", async () => {
    renderPicker();
    await screen.findByText("a.ts");
    const list = document.querySelector(".lunac-file-picker__list") as HTMLElement;

    fireEvent.keyDown(list, { key: "p" });
    expect(screen.getByText("已选择 1 项")).toBeTruthy();
    expect(row(/photo\.png/).getAttribute("aria-selected")).toBe("true");

    const capsule = document.querySelector(".lunac-file-picker__capsule") as HTMLElement;
    expect(capsule.textContent).toBe("p");
    expect(capsule.dataset.visible).toBe("true");
  });

  it("ignores plain keys typed inside the file search box", async () => {
    renderPicker();
    await screen.findByText("a.ts");
    const search = screen.getByPlaceholderText("搜索当前目录...");
    fireEvent.keyDown(search, { key: "p" });
    expect(screen.getByText("已选择 0 项")).toBeTruthy();
  });

  it("highlights a sidebar shortcut with type-ahead", async () => {
    renderPicker();
    await screen.findByText("a.ts");
    const sidebar = document.querySelector(".lunac-file-picker__sidebar") as HTMLElement;
    fireEvent.keyDown(sidebar, { key: "d" });
    const focused = sidebar.querySelector(
      '.lunac-file-picker__nav[data-focused="true"]',
    ) as HTMLElement | null;
    expect(focused).toBeTruthy();
    expect(focused?.getAttribute("title")).toBe("D:/");
  });
});
