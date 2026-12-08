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
  MAX_VISIBLE_ROWS,
  type LauncherResult,
} from "../src/renderer/windows/launcher/ResultList";

type HideProbe = { hide: ReturnType<typeof vi.fn> };

function installLauncherHideProbe(): HideProbe {
  const probe: HideProbe = { hide: vi.fn() };
  (window as unknown as { lunacWindow?: HideProbe }).lunacWindow = probe;
  return probe;
}

afterEach(() => {
  cleanup();
  resetAutoStagedClipboard();
  delete (window as unknown as { lunacWindow?: HideProbe }).lunacWindow;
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
