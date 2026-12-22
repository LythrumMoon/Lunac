// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  LauncherWindow,
  clipboardSignature,
  hasAutoStagedClipboard,
  hideLauncherWindow,
  resetAutoStagedClipboard,
} from "../src/renderer/windows/launcher/LauncherWindow";
import {
  CatMascot,
  MASCOT_CALM_CYCLE_MAX_MS,
  MASCOT_CALM_CYCLE_MIN_MS,
  MASCOT_RHYTHM,
  getMascotSheetConfig,
  type MascotMode,
  type MascotState,
} from "../src/renderer/windows/launcher/CatMascot";
import { PasteDrawer } from "../src/renderer/windows/launcher/PasteDrawer";
import {
  DETAIL_VISIBLE_ROWS,
  ICON_CACHE_LIMIT,
  MAX_VISIBLE_ROWS,
  RESULT_ROW_HEIGHT,
  buildEmptyQueryResults,
  clearLauncherIconCache,
  displayTitleWithoutExtension,
  fetchLauncherIcon,
  moveSelection,
  readCachedLauncherIcon,
  type LauncherResult,
} from "../src/renderer/windows/launcher/ResultList";
import {
  buildLauncherIconUrl,
  launcherWindowWasManuallyResized,
  launcherVisibleRowCapacity,
  loadLauncherShellIcon,
  resetLauncherIconEndpoint,
  resetLauncherWindowSizeMemory,
} from "../src/renderer/windows/launcher/LauncherWindow";
import { filterBriefSearchResults } from "../src/renderer/windows/WindowRouter";
import { themeStore } from "../src/renderer/stores/themeStore";

const ICON_PNG = "iVBORw0KGgoAAAANSUhEUg==";

describe("Launcher shell icons for apps, files and folders", () => {
  it("fetches the shell icon for file and folder rows, not just apps", async () => {
    const onLoadIcon = vi.fn(async (path: string) => `${ICON_PNG}:${path}`);
    render(
      <LauncherWindow
        results={[
          { id: "app:code", kind: "app", title: "Code.exe", path: "C:/apps/Code.exe" },
          { id: "file:pic", kind: "file", title: "photo.jpg", path: "D:/pics/photo.jpg" },
          { id: "file:docs", kind: "file", title: "Documents", path: "D:/Documents" },
        ]}
        onLoadIcon={onLoadIcon}
      />,
    );
    await waitFor(() => expect(onLoadIcon).toHaveBeenCalledTimes(3));
    const requested = onLoadIcon.mock.calls.map((call) => call[0]);
    expect([...requested].sort()).toEqual(
      ["C:/apps/Code.exe", "D:/Documents", "D:/pics/photo.jpg"].sort(),
    );
    expect(screen.getAllByTestId("launcher-shell-icon")).toHaveLength(3);
  });

  it("caches each path once and falls back to the SVG badge on a null icon", async () => {
    const onLoadIcon = vi.fn(async () => null);
    const { unmount } = render(
      <LauncherWindow
        results={[
          { id: "file:a", kind: "file", title: "a.xml", path: "D:/a.xml" },
          { id: "file:a2", kind: "file", title: "a.xml", path: "D:/a.xml" },
        ]}
        onLoadIcon={onLoadIcon}
      />,
    );
    await waitFor(() => expect(onLoadIcon).toHaveBeenCalled());
    expect(onLoadIcon).toHaveBeenCalledTimes(1);
    expect(screen.queryAllByTestId("launcher-shell-icon")).toHaveLength(0);
    expect(readCachedLauncherIcon("D:/a.xml")).toBeNull();
    unmount();

    // The LRU map holds the negative result, so reopening does not refetch.
    render(
      <LauncherWindow
        results={[{ id: "file:a", kind: "file", title: "a.xml", path: "D:/a.xml" }]}
        onLoadIcon={onLoadIcon}
      />,
    );
    await waitFor(() => expect(screen.getAllByRole("option")).toHaveLength(1));
    expect(onLoadIcon).toHaveBeenCalledTimes(1);
  });

  it("shares one LRU cache across callers and evicts past the limit", async () => {
    const loader = vi.fn(async () => ICON_PNG);
    expect(await fetchLauncherIcon("D:/cache/one.txt", loader)).toBe(ICON_PNG);
    expect(await fetchLauncherIcon("d:/cache/ONE.TXT", loader)).toBe(ICON_PNG);
    expect(loader).toHaveBeenCalledTimes(1);

    for (let index = 0; index < ICON_CACHE_LIMIT + 3; index += 1) {
      await fetchLauncherIcon(`D:/cache/fill-${index}.txt`, loader);
    }
    expect(readCachedLauncherIcon("D:/cache/one.txt")).toBeUndefined();
  });

  it("renders a real image thumbnail in the detailed preview pane", async () => {
    const readFilePreview = vi.fn().mockResolvedValue({
      kind: "image",
      content: "AAAA",
      size: 3,
    });
    (window as unknown as { lunac?: unknown }).lunac = { readFilePreview };
    render(
      <LauncherWindow
        results={[{ id: "file:pic", kind: "file", title: "shot.png", path: "D:/pics/shot.png" }]}
        defaultDetailedSearch
      />,
    );
    const thumb = await screen.findByTestId("launcher-detail-thumbnail");
    expect(readFilePreview).toHaveBeenCalledWith("D:/pics/shot.png");
    expect(thumb.getAttribute("src")).toBe("data:image/png;base64,AAAA");
  });

  it("shows the shell icon instead of the generic F badge in the preview", async () => {
    const onLoadIcon = vi.fn(async () => ICON_PNG);
    render(
      <LauncherWindow
        results={[{ id: "file:zip", kind: "file", title: "bundle.zip", path: "D:/bundle.zip" }]}
        defaultDetailedSearch
        onLoadIcon={onLoadIcon}
      />,
    );
    const pane = screen.getByTestId("launcher-detail-pane");
    await waitFor(() => expect(pane.querySelectorAll("[data-testid='launcher-shell-icon']").length).toBeGreaterThan(0));
    expect(pane.textContent).not.toContain("F");
  });

  it("builds the daemon icon URL and treats ok:false as a fallback", async () => {
    expect(buildLauncherIconUrl("http://127.0.0.1:1", "D:/a b/x.jpg")).toBe(
      "http://127.0.0.1:1/api/core/icon?path=D%3A%2Fa%20b%2Fx.jpg",
    );
    (window as unknown as { lunac?: unknown }).lunac = {
      getDaemon: async () => ({ port: 4567, token: "t", pid: 1 }),
    };
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce({ ok: true, json: async () => ({ ok: false }) })
      .mockResolvedValueOnce({ ok: true, json: async () => ({ ok: true, data: ICON_PNG }) });
    vi.stubGlobal("fetch", fetchMock);
    try {
      expect(await loadLauncherShellIcon("D:/x/y.pdf")).toBeNull();
      expect(await loadLauncherShellIcon("D:/x/y.pdf")).toBe(ICON_PNG);
      expect(fetchMock.mock.calls[0][0]).toContain("/api/core/icon?path=D%3A%2Fx%2Fy.pdf");
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

describe("Launcher search input auto-focus on show", () => {
  it("focuses the input when the launcher becomes visible", () => {
    let visibility: ((payload: { kind: string; visible: boolean }) => void) | null = null;
    (window as unknown as { lunac?: unknown }).lunac = {
      onWindowVisibility: (callback: (payload: { kind: string; visible: boolean }) => void) => {
        visibility = callback;
        return () => undefined;
      },
    };
    render(<LauncherWindow results={results} />);
    const input = screen.getByRole("textbox", { name: "搜索" });
    (input as HTMLInputElement).blur();
    expect(document.activeElement).not.toBe(input);

    act(() => {
      visibility?.({ kind: "launcher", visible: true });
    });
    expect(document.activeElement).toBe(input);

    (input as HTMLInputElement).blur();
    act(() => {
      visibility?.({ kind: "launcher", visible: false });
    });
    expect(document.activeElement).not.toBe(input);
  });

  it("refocuses on the browser focus event", () => {
    render(<LauncherWindow results={results} />);
    const input = screen.getByRole("textbox", { name: "搜索" });
    (input as HTMLInputElement).blur();
    act(() => {
      window.dispatchEvent(new Event("focus"));
    });
    expect(document.activeElement).toBe(input);
  });

  it("works when no lunac bridge exists at all", () => {
    render(<LauncherWindow results={results} />);
    const input = screen.getByRole("textbox", { name: "搜索" });
    expect(document.activeElement).toBe(input);
    (input as HTMLInputElement).blur();
    act(() => {
      window.dispatchEvent(new Event("focus"));
    });
    expect(document.activeElement).toBe(input);
  });
});

describe("Launcher row titles drop file extensions", () => {
  it("strips known extensions and keeps dotfiles and folders", () => {
    const title = (result: LauncherResult) => displayTitleWithoutExtension(result);
    expect(title({ id: "a", kind: "app", title: "Code.exe" })).toBe("Code");
    expect(title({ id: "b", kind: "app", title: "Shortcut.lnk" })).toBe("Shortcut");
    expect(title({ id: "c", kind: "file", title: "notes.md" })).toBe("notes");
    expect(title({ id: "d", kind: "file", title: "archive.tar.gz" })).toBe("archive.tar");
    expect(title({ id: "e", kind: "file", title: "photo.JPG" })).toBe("photo");
    expect(title({ id: "f", kind: "file", title: ".gitignore" })).toBe(".gitignore");
    expect(title({ id: "g", kind: "file", title: "Documents", path: "D:/Documents" })).toBe(
      "Documents",
    );
    expect(title({ id: "h", kind: "file", title: "README" })).toBe("README");
    expect(title({ id: "i", kind: "plugin", title: "OCR.md" })).toBe("OCR.md");
  });

  it("renders the stripped title while the subtitle keeps the full name", () => {
    render(
      <LauncherWindow
        results={[
          {
            id: "file:doc",
            kind: "file",
            title: "report.docx",
            subtitle: "D:/docs/report.docx",
            path: "D:/docs/report.docx",
          },
        ]}
      />,
    );
    expect(rowLabels()).toEqual(["report"]);
    expect(screen.getByText("D:/docs/report.docx")).toBeTruthy();
  });

  it("keeps the full filename in the detailed preview pane", () => {
    render(
      <LauncherWindow
        results={[
          {
            id: "file:doc",
            kind: "file",
            title: "report.docx",
            path: "D:/docs/report.docx",
          },
        ]}
        defaultDetailedSearch
      />,
    );
    const pane = screen.getByTestId("launcher-detail-pane");
    expect(pane.querySelector(".lunac-launcher__detail-name")!.textContent).toBe("report");
    expect(pane.querySelector(".lunac-launcher__detail-path")!.textContent).toBe(
      "D:/docs/report.docx",
    );
    expect(pane.querySelector(".lunac-launcher__detail-name")!.getAttribute("title")).toBe(
      "D:/docs/report.docx",
    );
  });
});

describe("Launcher v2 subtitle reveal", () => {
  it("marks rows active and tags subtitles for the collapse animation", () => {
    render(
      <LauncherWindow
        results={[
          { id: "app", kind: "app", title: "Code", subtitle: "C:/apps/Code.exe" },
          { id: "file", kind: "file", title: "notes.md", subtitle: "D:/docs/notes.md" },
        ]}
      />,
    );
    const rows = screen.getAllByRole("option");
    expect(rows[0].getAttribute("data-active")).toBe("true");
    expect(rows[0].getAttribute("aria-selected")).toBe("true");
    expect(rows[1].getAttribute("data-active")).toBe("false");
    const subtitles = rows.map((row) => row.querySelector(".lunac-launcher__subtitle"));
    expect(subtitles[0]!.getAttribute("data-reveal")).toBe("true");
    expect(subtitles[1]!.getAttribute("data-reveal")).toBe("true");

    fireEvent.mouseEnter(rows[1]);
    expect(screen.getAllByRole("option")[1].getAttribute("data-active")).toBe("true");
    expect(screen.getAllByRole("option")[0].getAttribute("data-active")).toBe("false");
  });

  it("keeps the app row subtitle available for the reveal", () => {
    render(
      <LauncherWindow
        results={[{ id: "app", kind: "app", title: "Code", subtitle: "C:/apps/Code.exe" }]}
      />,
    );
    const subtitle = screen
      .getAllByRole("option")[0]
      .querySelector(".lunac-launcher__subtitle")!;
    expect(subtitle.textContent).toBe("C:/apps/Code.exe");
    expect(subtitle.getAttribute("data-reveal")).toBe("true");
  });
});

type HideProbe = { hide: ReturnType<typeof vi.fn> };

function installLauncherHideProbe(): HideProbe {
  const probe: HideProbe = { hide: vi.fn() };
  (window as unknown as { lunacWindow?: HideProbe }).lunacWindow = probe;
  return probe;
}

afterEach(() => {
  cleanup();
  resetAutoStagedClipboard();
  clearLauncherIconCache();
  resetLauncherIconEndpoint();
  // 手动尺寸记忆是模块级状态，跨用例必须先归零再删 window.lunac。
  resetLauncherWindowSizeMemory();
  delete (window as unknown as { lunacWindow?: HideProbe }).lunacWindow;
  delete (window as unknown as { lunac?: unknown }).lunac;
});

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
    // Item 3: the row title drops the extension, the subtitle keeps it.
    // Batch 1: non-empty text query also appends the ask-AI fallback below local matches.
    // Batch 8（Memo-1）：纯文字常驻「添加到备忘录」，与问 AI 同级。
    expect(rowLabels()).toEqual([
      "notes",
      "用 AI 助手回答「notes」",
      "添加到备忘录",
    ]);
    // No subtitle present: the full filename still lives in the title tooltip.
    expect(screen.getAllByRole("option")[0].querySelector(".lunac-launcher__title")!.getAttribute("title")).toBe(
      "notes.md",
    );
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

  it("wraps ArrowDown on the last item and ArrowUp on the first item", () => {
    const count = 4;
    expect(moveSelection(count - 1, 1, count)).toBe(0);
    expect(moveSelection(0, -1, count)).toBe(count - 1);
    expect(moveSelection(0, 1, count)).toBe(1);
    expect(moveSelection(count - 1, -1, count)).toBe(count - 2);
    // No selection yet: arrows enter the list from either edge.
    expect(moveSelection(-1, 1, count)).toBe(0);
    expect(moveSelection(-1, -1, count)).toBe(count - 1);
    // Multi-step paging still clamps at the edges.
    expect(moveSelection(count - 1, 5, count)).toBe(count - 1);
    expect(moveSelection(0, -5, count)).toBe(0);
    expect(moveSelection(1, 1, 0)).toBe(-1);
  });
});

describe("LauncherWindow asks for transparent 680px shell", () => {
  it("uses the 680px width and 50px search bar", () => {
    const { container } = render(<LauncherWindow results={results} />);
    const root = container.querySelector<HTMLElement>(".lunac-launcher")!;
    expect(root.style.width).toBe("100%");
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

  it("restores the pre-settings launcher size when leaving settings", () => {
    const resizeLauncher = vi.fn().mockResolvedValue(true);
    const previousLunac = (window as { lunac?: unknown }).lunac;
    (window as { lunac?: unknown }).lunac = { resizeLauncher };
    const originalWidth = window.innerWidth;
    const originalHeight = window.innerHeight;
    Object.defineProperty(window, "innerWidth", { value: 680, configurable: true });
    Object.defineProperty(window, "innerHeight", { value: 400, configurable: true });
    try {
      render(
        <LauncherWindow results={results} settingsContent={<div>settings body</div>} />,
      );
      fireEvent.click(screen.getByRole("button", { name: "设置" }));
      expect(resizeLauncher).toHaveBeenCalledWith(680, 920);

      resizeLauncher.mockClear();
      fireEvent.keyDown(window, { key: "Escape" });
      // Batch 29：退出设置必须把窗口改回进设置之前的 680x400，而不是停在 920x680。
      expect(resizeLauncher).toHaveBeenCalledWith(400, 680);
      // 这次是我们自己推的尺寸，不能被 Batch 27 的手动缩放探测误判。
      expect(launcherWindowWasManuallyResized({ width: 680, height: 400 })).toBe(false);
    } finally {
      Object.defineProperty(window, "innerWidth", { value: originalWidth, configurable: true });
      Object.defineProperty(window, "innerHeight", { value: originalHeight, configurable: true });
      (window as { lunac?: unknown }).lunac = previousLunac;
    }
  });

  it("widens the window by the drawer width when a manually sized window opens the attachment drawer", () => {
    const resizeLauncher = vi.fn().mockResolvedValue(true);
    const previousLunac = (window as { lunac?: unknown }).lunac;
    (window as { lunac?: unknown }).lunac = { resizeLauncher };
    const originalWidth = window.innerWidth;
    const originalHeight = window.innerHeight;
    // 用户手动拉高/拉宽过窗口：视口比任何一次 push 过的尺寸都大。
    Object.defineProperty(window, "innerWidth", { value: 680, configurable: true });
    Object.defineProperty(window, "innerHeight", { value: 720, configurable: true });
    try {
      render(<LauncherWindow results={results} />);
      resizeLauncher.mockClear();

      const input = screen.getByRole("textbox", { name: "搜索" });
      fireEvent.paste(input, {
        clipboardData: { files: [{ name: "pasted.txt", path: "D:/pasted.txt" }] },
      });
      expect(screen.getByText("pasted.txt")).toBeTruthy();
      // 手动缩放的窗口不会被内容高度弹回去，只跟着抽屉多吃 240px 宽。
      expect(resizeLauncher).toHaveBeenCalledWith(720, 920);

      resizeLauncher.mockClear();
      Object.defineProperty(window, "innerWidth", { value: 920, configurable: true });
      fireEvent.click(screen.getByRole("button", { name: "清空全部附件" }));
      // 抽屉收起，宽度回退这 240px。
      expect(resizeLauncher).toHaveBeenCalledWith(720, 680);
    } finally {
      Object.defineProperty(window, "innerWidth", { value: originalWidth, configurable: true });
      Object.defineProperty(window, "innerHeight", { value: originalHeight, configurable: true });
      (window as { lunac?: unknown }).lunac = previousLunac;
    }
  });

  // 里程碑 1：用户手动拖动窗口边框后，尺寸必须经 300ms 防抖写进 localStorage。
  it("remembers a manually resized launcher window in localStorage", () => {
    const previousLunac = (window as { lunac?: unknown }).lunac;
    (window as { lunac?: unknown }).lunac = { resizeLauncher: vi.fn().mockResolvedValue(true) };
    const originalWidth = window.innerWidth;
    const originalHeight = window.innerHeight;
    const originalResizeObserver = (globalThis as { ResizeObserver?: unknown }).ResizeObserver;
    const originalRect = Element.prototype.getBoundingClientRect;
    const restoreWidth = window.localStorage.getItem("lunac.appearance.launcherWidth");
    const restoreHeight = window.localStorage.getItem("lunac.appearance.launcherHeight");
    themeStore.setLauncherSize({ width: 680, height: 400 });
    // 基线在「设置好初始尺寸」之后取，这样断言看的是挂载首帧有没有乱写。
    const previousWidth = window.localStorage.getItem("lunac.appearance.launcherWidth");
    const previousHeight = window.localStorage.getItem("lunac.appearance.launcherHeight");
    // 只有 `pushSize()` 真跑过一次，窗口尺寸才「有主」，之后视口变化才算用户拖动。
    // jsdom 没有 ResizeObserver，也量不出容器高度，这里补一个最小替身。
    class FakeResizeObserver {
      constructor(private readonly callback: () => void) {}
      observe(): void {
        this.callback();
      }
      unobserve(): void {}
      disconnect(): void {}
    }
    (globalThis as { ResizeObserver?: unknown }).ResizeObserver = FakeResizeObserver;
    Element.prototype.getBoundingClientRect = function fakeRect() {
      // 默认高度下 `pushSize()` 走「按内容测量」分支，所以量出 396 让它推 400。
      return { height: 396, width: 680, top: 0, left: 0, right: 680, bottom: 396 } as DOMRect;
    };
    Object.defineProperty(window, "innerWidth", { value: 680, configurable: true });
    Object.defineProperty(window, "innerHeight", { value: 400, configurable: true });
    vi.useFakeTimers();
    try {
      render(<LauncherWindow results={results} />);
      // 挂载首帧没有手动拖动过：绝不能把默认尺寸写回去覆盖用户偏好。
      act(() => {
        vi.advanceTimersByTime(400);
      });
      expect(window.localStorage.getItem("lunac.appearance.launcherWidth")).toBe(previousWidth);
      expect(window.localStorage.getItem("lunac.appearance.launcherHeight")).toBe(previousHeight);

      Object.defineProperty(window, "innerWidth", { value: 760, configurable: true });
      Object.defineProperty(window, "innerHeight", { value: 620, configurable: true });
      fireEvent(window, new Event("resize"));
      act(() => {
        vi.advanceTimersByTime(299);
      });
      expect(window.localStorage.getItem("lunac.appearance.launcherHeight")).toBe(previousHeight);
      act(() => {
        vi.advanceTimersByTime(1);
      });
      expect(window.localStorage.getItem("lunac.appearance.launcherWidth")).toBe("760");
      expect(window.localStorage.getItem("lunac.appearance.launcherHeight")).toBe("620");
    } finally {
      vi.useRealTimers();
      Element.prototype.getBoundingClientRect = originalRect;
      (globalThis as { ResizeObserver?: unknown }).ResizeObserver = originalResizeObserver;
      Object.defineProperty(window, "innerWidth", { value: originalWidth, configurable: true });
      Object.defineProperty(window, "innerHeight", { value: originalHeight, configurable: true });
      (window as { lunac?: unknown }).lunac = previousLunac;
      themeStore.setLauncherSize({
        width: restoreWidth === null ? 680 : Number(restoreWidth),
        height: restoreHeight === null ? 400 : Number(restoreHeight),
      });
      // 原本没有这两个 key 就别留下残留：把 localStorage 恢复到「键不存在」的原样。
      if (restoreWidth === null) {
        window.localStorage.removeItem("lunac.appearance.launcherWidth");
      }
      if (restoreHeight === null) {
        window.localStorage.removeItem("lunac.appearance.launcherHeight");
      }
    }
  });

  it("keeps a manually dragged 1120 x 620 window instead of bouncing back", () => {
    const resizeLauncher = vi.fn().mockResolvedValue(true);
    const previousLunac = (window as { lunac?: unknown }).lunac;
    (window as { lunac?: unknown }).lunac = { resizeLauncher };
    const originalWidth = window.innerWidth;
    const originalHeight = window.innerHeight;
    const originalResizeObserver = (globalThis as { ResizeObserver?: unknown }).ResizeObserver;
    const originalRect = Element.prototype.getBoundingClientRect;
    const restoreWidth = window.localStorage.getItem("lunac.appearance.launcherWidth");
    const restoreHeight = window.localStorage.getItem("lunac.appearance.launcherHeight");
    themeStore.setLauncherSize({ width: 680, height: 400 });
    class FakeResizeObserver {
      constructor(private readonly callback: () => void) {}
      observe(): void {
        this.callback();
      }
      unobserve(): void {}
      disconnect(): void {}
    }
    (globalThis as { ResizeObserver?: unknown }).ResizeObserver = FakeResizeObserver;
    Element.prototype.getBoundingClientRect = function fakeRect() {
      return { height: 396, width: 680, top: 0, left: 0, right: 680, bottom: 396 } as DOMRect;
    };
    Object.defineProperty(window, "innerWidth", { value: 680, configurable: true });
    Object.defineProperty(window, "innerHeight", { value: 400, configurable: true });
    vi.useFakeTimers();
    try {
      render(<LauncherWindow results={results} />);
      act(() => {
        vi.advanceTimersByTime(400);
      });

      // 用户把窗口拖到 1120 × 620。
      Object.defineProperty(window, "innerWidth", { value: 1120, configurable: true });
      Object.defineProperty(window, "innerHeight", { value: 620, configurable: true });
      resizeLauncher.mockClear();
      fireEvent(window, new Event("resize"));
      act(() => {
        vi.advanceTimersByTime(300);
      });
      expect(window.localStorage.getItem("lunac.appearance.launcherWidth")).toBe("1120");
      expect(window.localStorage.getItem("lunac.appearance.launcherHeight")).toBe("620");

      act(() => {
        vi.advanceTimersByTime(400);
      });
      // 保存拖拽尺寸后，绝不能再反向推一次：既不能是被 960 夹过的旧宽度，
      // 也不能是按内容测出来的 400 高度。
      const bounced = resizeLauncher.mock.calls.some(
        ([height, width]) => width === 960 || height === 400 || height < 600,
      );
      expect(bounced).toBe(false);
    } finally {
      vi.useRealTimers();
      Element.prototype.getBoundingClientRect = originalRect;
      (globalThis as { ResizeObserver?: unknown }).ResizeObserver = originalResizeObserver;
      Object.defineProperty(window, "innerWidth", { value: originalWidth, configurable: true });
      Object.defineProperty(window, "innerHeight", { value: originalHeight, configurable: true });
      (window as { lunac?: unknown }).lunac = previousLunac;
      themeStore.setLauncherSize({
        width: restoreWidth === null ? 680 : Number(restoreWidth),
        height: restoreHeight === null ? 400 : Number(restoreHeight),
      });
      if (restoreWidth === null) {
        window.localStorage.removeItem("lunac.appearance.launcherWidth");
      }
      if (restoreHeight === null) {
        window.localStorage.removeItem("lunac.appearance.launcherHeight");
      }
    }
  });

  it("remembers a manually resized settings window and reopens it at that size", () => {
    const resizeLauncher = vi.fn().mockResolvedValue(true);
    const previousLunac = (window as { lunac?: unknown }).lunac;
    (window as { lunac?: unknown }).lunac = { resizeLauncher };
    const originalWidth = window.innerWidth;
    const originalHeight = window.innerHeight;
    const previousSettings = {
      width: window.localStorage.getItem("lunac.appearance.settingsWidth"),
      height: window.localStorage.getItem("lunac.appearance.settingsHeight"),
      launcherWidth: window.localStorage.getItem("lunac.appearance.launcherWidth"),
      launcherHeight: window.localStorage.getItem("lunac.appearance.launcherHeight"),
    };
    Object.defineProperty(window, "innerWidth", { value: 680, configurable: true });
    Object.defineProperty(window, "innerHeight", { value: 400, configurable: true });
    themeStore.setLauncherSize({ width: 680, height: 400 });
    themeStore.setSettingsSize({ width: 920, height: 680 });
    vi.useFakeTimers();
    try {
      render(
        <LauncherWindow results={results} settingsContent={<div>settings body</div>} />,
      );
      fireEvent.click(screen.getByRole("button", { name: "设置" }));
      // 默认设置尺寸 920 x 680，视口跟着主进程推过去。
      expect(resizeLauncher).toHaveBeenCalledWith(680, 920);

      Object.defineProperty(window, "innerWidth", { value: 1040, configurable: true });
      Object.defineProperty(window, "innerHeight", { value: 740, configurable: true });
      fireEvent(window, new Event("resize"));
      act(() => {
        vi.advanceTimersByTime(300);
      });
      expect(window.localStorage.getItem("lunac.appearance.settingsWidth")).toBe("1040");
      expect(window.localStorage.getItem("lunac.appearance.settingsHeight")).toBe("740");

      // 关闭设置（回到 680 x 400），再打开时必须用记住的 1040 x 740。
      Object.defineProperty(window, "innerWidth", { value: 680, configurable: true });
      Object.defineProperty(window, "innerHeight", { value: 400, configurable: true });
      fireEvent.keyDown(window, { key: "Escape" });
      resizeLauncher.mockClear();
      fireEvent.click(screen.getByRole("button", { name: "设置" }));
      expect(resizeLauncher).toHaveBeenCalledWith(740, 1040);
    } finally {
      vi.useRealTimers();
      Object.defineProperty(window, "innerWidth", { value: originalWidth, configurable: true });
      Object.defineProperty(window, "innerHeight", { value: originalHeight, configurable: true });
      (window as { lunac?: unknown }).lunac = previousLunac;
      themeStore.setSettingsSize({
        width: previousSettings.width === null ? 920 : Number(previousSettings.width),
        height: previousSettings.height === null ? 680 : Number(previousSettings.height),
      });
      themeStore.setLauncherSize({
        width:
          previousSettings.launcherWidth === null ? 680 : Number(previousSettings.launcherWidth),
        height:
          previousSettings.launcherHeight === null ? 400 : Number(previousSettings.launcherHeight),
      });
      // 原本没有的 key 必须删掉，而不是写入默认值残留给后面的用例。
      if (previousSettings.width === null) {
        window.localStorage.removeItem("lunac.appearance.settingsWidth");
      }
      if (previousSettings.height === null) {
        window.localStorage.removeItem("lunac.appearance.settingsHeight");
      }
      if (previousSettings.launcherWidth === null) {
        window.localStorage.removeItem("lunac.appearance.launcherWidth");
      }
      if (previousSettings.launcherHeight === null) {
        window.localStorage.removeItem("lunac.appearance.launcherHeight");
      }
    }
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

  it("reveals the file-system subtitle on the active app row only", () => {
    render(
      <LauncherWindow
        results={[
          { id: "app:code", kind: "app", title: "Code", subtitle: "C:/apps/Code.exe" },
          { id: "file:notes", kind: "file", title: "notes.md", subtitle: "C:/docs/notes.md" },
        ]}
      />,
    );
    // Item 3: every row keeps one subtitle node; the collapsed/expanded state is
    // CSS driven by `data-active` / `aria-selected` / `:hover`.
    const activeSubtitle = screen
      .getAllByRole("option")[0]
      .querySelector<HTMLElement>(".lunac-launcher__subtitle")!;
    expect(activeSubtitle.textContent).toBe("C:/apps/Code.exe");
    expect(activeSubtitle.getAttribute("data-reveal")).toBe("true");
    const idleSubtitle = screen
      .getAllByRole("option")[1]
      .querySelector<HTMLElement>(".lunac-launcher__subtitle")!;
    expect(idleSubtitle.textContent).toBe("C:/docs/notes.md");
    expect(idleSubtitle.getAttribute("data-reveal")).toBe("true");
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

describe("CatMascot calm biological rhythm", () => {
  const states: MascotState[] = [
    "idle_blink",
    "focus_alert",
    "stretch",
    "loaf_sleep",
    "groom_paw",
    "pet_purr",
    "launch_hop",
  ];
  const modes: Array<Exclude<MascotMode, "off">> = ["cat", "neko-girl"];

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  function mascotElement(container: HTMLElement): HTMLElement {
    return container.querySelector<HTMLElement>(".lunac-mascot")!;
  }

  it("keeps every 4/6-frame sprite cycle inside the calm 2.8-3.6s window", () => {
    for (const mode of modes) {
      for (const state of states) {
        const config = getMascotSheetConfig(mode, state);
        if (config.frames === 1) {
          continue;
        }
        expect(config.durationMs).toBeGreaterThanOrEqual(MASCOT_CALM_CYCLE_MIN_MS);
        expect(config.durationMs).toBeLessThanOrEqual(MASCOT_CALM_CYCLE_MAX_MS);
        const perFrame = config.durationMs / config.frames;
        expect(perFrame).toBeGreaterThanOrEqual(500);
        expect(perFrame).toBeLessThanOrEqual(700);
      }
    }
  });

  it("renders the calm cycle duration on the sprite sheet", () => {
    vi.useFakeTimers();
    const { container } = render(<CatMascot modeOverride="cat" />);
    fireEvent.click(mascotElement(container));
    const sheet = container.querySelector<HTMLElement>(".lunac-mascot__sheet")!;
    expect(sheet.style.animationDuration).toBe(`${MASCOT_CALM_CYCLE_MIN_MS}ms`);
  });

  it("waits a random 20-35s before its single idle action", () => {
    vi.useFakeTimers();
    vi.spyOn(Math, "random").mockReturnValue(0);
    const { container } = render(<CatMascot modeOverride="cat" />);
    const mascot = mascotElement(container);
    expect(mascot.dataset.paused).toBe("true");
    act(() => {
      vi.advanceTimersByTime(MASCOT_RHYTHM.idleActionMinMs - 1);
    });
    expect(mascot.dataset.paused).toBe("true");
    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(mascot.dataset.state).toBe("idle_blink");
    expect(mascot.dataset.paused).toBe("false");
  });

  it("can wait the full 35s upper bound", () => {
    vi.useFakeTimers();
    vi.spyOn(Math, "random").mockReturnValue(0.999);
    const { container } = render(<CatMascot modeOverride="cat" />);
    const mascot = mascotElement(container);
    const delay =
      MASCOT_RHYTHM.idleActionMinMs +
      0.999 * (MASCOT_RHYTHM.idleActionMaxMs - MASCOT_RHYTHM.idleActionMinMs);
    act(() => {
      vi.advanceTimersByTime(delay - 1);
    });
    expect(mascot.dataset.state).toBe("idle_blink");
    expect(mascot.dataset.paused).toBe("true");
    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(mascot.dataset.state).toBe("groom_paw");
  });

  it.each([
    [0.5, "idle_blink"],
    [0.85, "stretch"],
    [0.95, "groom_paw"],
  ] as const)("maps an idle roll of %s to %s", (roll, expected) => {
    vi.useFakeTimers();
    vi.spyOn(Math, "random")
      .mockReturnValueOnce(0)
      .mockReturnValueOnce(roll)
      .mockReturnValue(0);
    const { container } = render(<CatMascot modeOverride="cat" />);
    act(() => {
      vi.advanceTimersByTime(MASCOT_RHYTHM.idleActionMinMs);
    });
    expect(mascotElement(container).dataset.state).toBe(expected);
  });

  it("perks ears on focus entry and repeats every 8-12s while typing", () => {
    vi.useFakeTimers();
    vi.spyOn(Math, "random").mockReturnValue(0);
    const { container } = render(<CatMascot focused typing modeOverride="cat" />);
    const mascot = mascotElement(container);
    expect(mascot.dataset.state).toBe("focus_alert");
    expect(mascot.dataset.paused).toBe("false");
    act(() => {
      vi.advanceTimersByTime(MASCOT_CALM_CYCLE_MIN_MS);
    });
    expect(mascot.dataset.paused).toBe("true");
    act(() => {
      vi.advanceTimersByTime(
        MASCOT_RHYTHM.typingPerkMinMs - MASCOT_CALM_CYCLE_MIN_MS - 1,
      );
    });
    expect(mascot.dataset.paused).toBe("true");
    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(mascot.dataset.paused).toBe("false");
  });

  it("uses the 12s upper bound for the typing ear perk", () => {
    vi.useFakeTimers();
    vi.spyOn(Math, "random").mockReturnValue(0.999);
    const { container } = render(<CatMascot focused typing modeOverride="cat" />);
    const mascot = mascotElement(container);
    const delay =
      MASCOT_RHYTHM.typingPerkMinMs +
      0.999 * (MASCOT_RHYTHM.typingPerkMaxMs - MASCOT_RHYTHM.typingPerkMinMs);
    act(() => {
      vi.advanceTimersByTime(MASCOT_CALM_CYCLE_MIN_MS);
    });
    act(() => {
      vi.advanceTimersByTime(delay - MASCOT_CALM_CYCLE_MIN_MS - 1);
    });
    expect(mascot.dataset.paused).toBe("true");
    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(mascot.dataset.paused).toBe("false");
  });

  it("enters loaf_sleep after 90s idle and replays a gentle cycle every 20s", () => {
    vi.useFakeTimers();
    vi.spyOn(Math, "random").mockReturnValue(0);
    const { container } = render(<CatMascot modeOverride="cat" />);
    const mascot = mascotElement(container);
    act(() => {
      vi.advanceTimersByTime(MASCOT_RHYTHM.sleepAfterMs + 25);
    });
    expect(mascot.dataset.state).toBe("loaf_sleep");
    expect(mascot.dataset.paused).toBe("false");
    act(() => {
      vi.advanceTimersByTime(MASCOT_CALM_CYCLE_MIN_MS);
    });
    expect(mascot.dataset.paused).toBe("true");
    act(() => {
      vi.advanceTimersByTime(MASCOT_RHYTHM.sleepCycleMs - MASCOT_CALM_CYCLE_MIN_MS);
    });
    expect(mascot.dataset.paused).toBe("false");
  });

  it("still purrs with a heart on direct click", () => {
    vi.useFakeTimers();
    const { container } = render(<CatMascot modeOverride="cat" />);
    const mascot = mascotElement(container);
    fireEvent.click(mascot);
    expect(mascot.dataset.state).toBe("pet_purr");
    expect(container.querySelector(".lunac-mascot__heart")).not.toBeNull();
    act(() => {
      vi.advanceTimersByTime(MASCOT_RHYTHM.heartMs);
    });
    expect(container.querySelector(".lunac-mascot__heart")).toBeNull();
    act(() => {
      vi.advanceTimersByTime(MASCOT_CALM_CYCLE_MIN_MS - MASCOT_RHYTHM.heartMs);
    });
    expect(mascot.dataset.state).toBe("idle_blink");
  });
});

describe("Launcher detailed search result capacity", () => {
  const manyResults: LauncherResult[] = Array.from({ length: 14 }, (_, index) => ({
    id: `file-${index}`,
    kind: "file" as const,
    title: `item-${index}.txt`,
    path: `D:/docs/item-${index}.txt`,
    score: 100 - index,
  }));

  it("renders every match in detailed search instead of stopping at five", () => {
    render(<LauncherWindow results={manyResults} defaultDetailedSearch />);
    expect(screen.getByTestId("launcher-detail-bar")).toBeTruthy();
    expect(screen.getAllByRole("option")).toHaveLength(manyResults.length);
    expect(screen.getAllByRole("option").length).toBeGreaterThan(MAX_VISIBLE_ROWS);
    expect(
      screen.getByRole("listbox", { name: "搜索结果" }).getAttribute("data-detailed"),
    ).toBe("true");
    expect(screen.getByTestId("launcher-detail-count").textContent).toContain(
      String(manyResults.length),
    );
  });

  it("keeps the compact list capped and unmarked outside detailed search", () => {
    render(<LauncherWindow results={manyResults} />);
    expect(screen.queryByTestId("launcher-detail-bar")).toBeNull();
    expect(
      screen.getByRole("listbox", { name: "搜索结果" }).getAttribute("data-detailed"),
    ).toBe("false");
    expect(MAX_VISIBLE_ROWS).toBe(5);
    expect(DETAIL_VISIBLE_ROWS).toBeGreaterThan(MAX_VISIBLE_ROWS);
  });

  it("pages by the detailed split when detailed search is active", () => {
    render(<LauncherWindow results={manyResults} defaultDetailedSearch />);
    const input = screen.getByRole("textbox", { name: "搜索" });
    fireEvent.keyDown(input, { key: "PageDown" });
    expect(screen.getAllByRole("option")[DETAIL_VISIBLE_ROWS].getAttribute("data-selected")).toBe(
      "true",
    );
  });

  it("scales the visible row capacity with the container height", () => {
    // Batch 27：紧凑模式下窗口被拉高就多显示几行，默认高度仍是五行。
    expect(launcherVisibleRowCapacity(0)).toBe(MAX_VISIBLE_ROWS);
    expect(launcherVisibleRowCapacity(RESULT_ROW_HEIGHT * 5)).toBe(5);
    expect(launcherVisibleRowCapacity(RESULT_ROW_HEIGHT * 9 + 12)).toBe(9);
  });

  it("fills the taller window with recent rows above the pinned AI and web rows", () => {
    const known: LauncherResult[] = Array.from({ length: 8 }, (_, index) => ({
      id: `app:C:/apps/App${index}.exe`,
      kind: "app" as const,
      title: `App${index}`,
      path: `C:/apps/App${index}.exe`,
    }));
    const rows = buildEmptyQueryResults(
      known.map((item) => item.id),
      known,
      [],
      6,
    );
    expect(rows).toHaveLength(8);
    expect(rows.map((row) => row.title).slice(0, 6)).toEqual([
      "App0",
      "App1",
      "App2",
      "App3",
      "App4",
      "App5",
    ]);
    expect(rows[rows.length - 2].id).toBe("plugin:chat");
    expect(rows[rows.length - 1].id).toBe("fixed:web-search");
  });
});

describe("Launcher auto-hide on plugin, app and file launch", () => {
  const launchResults: LauncherResult[] = [
    { id: "plugin:chat", kind: "plugin", title: "AI 助手", score: 9 },
    { id: "app:code", kind: "app", title: "Visual Studio Code", score: 5 },
    { id: "file:notes", kind: "file", title: "notes.md", path: "D:/docs/notes.md", score: 2 },
  ];

  it("hides after Enter on a plugin row", () => {
    const probe = installLauncherHideProbe();
    render(<LauncherWindow results={launchResults} />);
    fireEvent.keyDown(screen.getByRole("textbox", { name: "搜索" }), { key: "Enter" });
    expect(probe.hide).toHaveBeenCalledTimes(1);
  });

  it("hides after Enter on an app row and a file row", () => {
    const probe = installLauncherHideProbe();
    render(<LauncherWindow results={launchResults} />);
    const input = screen.getByRole("textbox", { name: "搜索" });
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(probe.hide).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(probe.hide).toHaveBeenCalledTimes(2);
  });

  it("hides after clicking a result row", () => {
    const probe = installLauncherHideProbe();
    render(<LauncherWindow results={launchResults} />);
    fireEvent.click(screen.getAllByRole("option")[0]);
    expect(probe.hide).toHaveBeenCalledTimes(1);
  });

  it("hides from the detailed preview open button", () => {
    const probe = installLauncherHideProbe();
    render(<LauncherWindow results={launchResults} defaultDetailedSearch />);
    fireEvent.click(screen.getByRole("button", { name: "打开" }));
    expect(probe.hide).toHaveBeenCalledTimes(1);
  });

  it("hides when a drawer attachment is opened", () => {
    const probe = installLauncherHideProbe();
    const onOpenFile = vi.fn();
    render(
      <LauncherWindow
        results={launchResults}
        defaultAttachedFiles={["D:/docs/notes.md"]}
        onOpenFile={onOpenFile}
      />,
    );
    fireEvent.doubleClick(screen.getByTitle("D:/docs/notes.md"));
    expect(onOpenFile).toHaveBeenCalledWith("D:/docs/notes.md");
    expect(probe.hide).toHaveBeenCalledTimes(1);
  });

  it("falls back to the IPC hide API when lunacWindow is absent", async () => {
    const closeWindow = vi.fn().mockResolvedValue(true);
    hideLauncherWindow({ lunac: { closeWindow } });
    await waitFor(() => expect(closeWindow).toHaveBeenCalledWith("launcher"));

    const hideLauncher = vi.fn().mockResolvedValue(true);
    (window as unknown as { lunac?: unknown }).lunac = {
      closeWindow: vi.fn().mockResolvedValue(true),
      hideLauncher,
    };
    hideLauncherWindow();
    await waitFor(() => expect(hideLauncher).toHaveBeenCalledTimes(1));
    delete (window as unknown as { lunac?: unknown }).lunac;
  });
});

describe("Launcher silent clipboard dedup", () => {
  it("auto-stages a clipboard file silently and only once", async () => {
    const read = vi.fn().mockResolvedValue({ files: ["D:/clip/once.txt"] });
    const { unmount } = render(<LauncherWindow results={results} onReadClipboard={read} />);
    expect(await screen.findByText("once.txt")).toBeTruthy();
    expect(hasAutoStagedClipboard(clipboardSignature("file", "D:/clip/once.txt"))).toBe(true);
    expect(screen.queryByRole("button", { name: "确认" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "清空全部附件" }));
    expect(screen.queryByText("once.txt")).toBeNull();
    window.dispatchEvent(new Event("focus"));
    await waitFor(() => expect(read.mock.calls.length).toBeGreaterThanOrEqual(2));
    expect(screen.queryByText("once.txt")).toBeNull();

    unmount();
    render(<LauncherWindow results={results} onReadClipboard={read} />);
    window.dispatchEvent(new Event("focus"));
    await waitFor(() => expect(read.mock.calls.length).toBeGreaterThanOrEqual(3));
    expect(screen.queryByText("once.txt")).toBeNull();
  });

  it("stages a different clipboard file after the content changes", async () => {
    const read = vi
      .fn()
      .mockResolvedValueOnce({ files: ["D:/clip/first.txt"] })
      .mockResolvedValue({ files: ["D:/clip/second.txt"] });
    render(<LauncherWindow results={results} onReadClipboard={read} />);
    expect(await screen.findByText("first.txt")).toBeTruthy();
    window.dispatchEvent(new Event("focus"));
    expect(await screen.findByText("second.txt")).toBeTruthy();
    expect(screen.getByText("first.txt")).toBeTruthy();
    expect(hasAutoStagedClipboard(clipboardSignature("file", "D:/clip/first.txt"))).toBe(true);
    expect(hasAutoStagedClipboard(clipboardSignature("file", "D:/clip/second.txt"))).toBe(true);
  });

  it("does not re-show an ignored clipboard text", async () => {
    const read = vi.fn().mockResolvedValue({ text: "silent clipboard" });
    render(<LauncherWindow results={results} onReadClipboard={read} />);
    const strip = await screen.findByTestId("launcher-clipboard-text");
    expect(strip.textContent).toContain("silent clipboard");
    fireEvent.click(screen.getByText("忽略"));
    expect(screen.queryByTestId("launcher-clipboard-text")).toBeNull();
    window.dispatchEvent(new Event("focus"));
    await waitFor(() => expect(read.mock.calls.length).toBeGreaterThanOrEqual(2));
    expect(screen.queryByTestId("launcher-clipboard-text")).toBeNull();
  });
});

describe("Brief search results (v2 parity)", () => {
  const builtin: LauncherResult[] = [
    {
      id: "plugin:music",
      kind: "plugin",
      title: "音乐",
      windowTarget: "music",
    } as LauncherResult,
  ];

  const dynamic: LauncherResult[] = [
    { id: "app:C:/Start/vscode.lnk", kind: "app", title: "Visual Studio Code", path: "C:/Start/vscode.lnk" },
    { id: "app:C:/Tools/code.exe", kind: "app", title: "Code", path: "C:/Tools/code.exe" },
    { id: "web:lunac", kind: "web", title: "使用 Bing 搜索「lunac」" },
    { id: "sys:settings", kind: "action", title: "系统设置" },
    { id: "sys:control", kind: "action", title: "控制面板" },
    { id: "file:D:/docs/report.docx", kind: "file", title: "report.docx", path: "D:/docs/report.docx" },
  ];

  it("keeps app shortcuts, executables, builtin plugins and the web fallback", () => {
    const merged = filterBriefSearchResults(dynamic, builtin);
    expect(merged.map((item) => item.id)).toEqual([
      "plugin:music",
      "app:C:/Start/vscode.lnk",
      "app:C:/Tools/code.exe",
      "web:lunac",
    ]);
  });

  it("drops system catalog entries and generic files from brief search", () => {
    const merged = filterBriefSearchResults(dynamic, builtin);
    const ids = merged.map((item) => item.id);
    expect(ids.some((id) => id.startsWith("sys:"))).toBe(false);
    expect(merged.some((item) => item.kind === "action")).toBe(false);
    expect(merged.some((item) => item.kind === "file")).toBe(false);
  });
});
