// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  LauncherControlDrawer,
  LauncherControlTrigger,
  useControlCenterStatus,
} from "../src/renderer/windows/launcher/LauncherControlCenter";
import { LauncherWindow, resetLauncherWindowSizeMemory } from "../src/renderer/windows/launcher/LauncherWindow";
import {
  summarizeDownloads,
  type ControlCenterSnapshot,
  type DownloadEntry,
} from "../src/renderer/windows/launcher/launcherControlCenterModel";
import { themeStore } from "../src/renderer/stores/themeStore";

const EMOJI_RE = /[\u{1F000}-\u{1FAFF}\u{2600}-\u{27BF}\u{FE0F}]/u;

function entry(overrides: Partial<DownloadEntry> = {}): DownloadEntry {
  return {
    id: "dl-1",
    filename: "archive.zip",
    url: "https://example.com/archive.zip",
    savePath: "D:/downloads/archive.zip",
    receivedBytes: 512 * 1024,
    totalBytes: 1024 * 1024,
    speedBytesPerSec: 1536 * 1024,
    state: "downloading",
    source: "browser",
    createdAt: 1,
    updatedAt: 2,
    ...overrides,
  };
}

const activeSnapshot: ControlCenterSnapshot = {
  ai: { runningCount: 1, activeSessions: 2, available: true },
  music: { playing: true, title: "Night Drive", artist: "Luna", available: true },
  tuning: { enabled: true, globalEnabled: true, deviceName: "Studio Speakers", available: true },
  pet: { visible: true, running: false, activeSessions: 0, proactiveEnabled: true, available: true },
  proxy: { enabled: true, nodeName: "Tokyo 01", latencyMs: 42, available: true },
  downloads: summarizeDownloads([entry()]),
};

function jsonResponse(body: unknown): Response {
  return {
    ok: true,
    status: 200,
    text: async () => JSON.stringify(body),
  } as unknown as Response;
}

function setupDaemonFetch(handler: (method: string, path: string, body: unknown) => unknown) {
  const calls: Array<{ path: string; method: string; body: unknown }> = [];
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const path = new URL(String(input), "http://localhost").pathname;
    const method = (init?.method ?? "GET").toUpperCase();
    const body = typeof init?.body === "string" ? JSON.parse(init.body) : undefined;
    calls.push({ path, method, body });
    return jsonResponse(handler(method, path, body));
  });
  vi.stubGlobal("fetch", fetchMock);
  return { fetchMock, calls };
}

function expectLinearIconSvgs(root: HTMLElement) {
  const svgs = Array.from(root.querySelectorAll("svg"));
  expect(svgs.length).toBeGreaterThan(0);
  for (const svg of svgs) {
    expect(svg.getAttribute("fill")).toBe("none");
    expect(svg.getAttribute("stroke")).toBe("currentColor");
    expect(svg.getAttribute("stroke-width")).toBe("1.75");
    expect(svg.getAttribute("stroke-linecap")).toBe("round");
    expect(svg.getAttribute("stroke-linejoin")).toBe("round");
  }
}

const originalWidth = window.innerWidth;
const originalHeight = window.innerHeight;
const originalLauncherSize = themeStore.launcherSize;

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  delete (window as unknown as { lunac?: unknown }).lunac;
  Object.defineProperty(window, "innerWidth", { value: originalWidth, configurable: true });
  Object.defineProperty(window, "innerHeight", { value: originalHeight, configurable: true });
  themeStore.setLauncherSize(originalLauncherSize);
  resetLauncherWindowSizeMemory();
});

describe("Launcher Control Center trigger + drawer shell", () => {
  it("renders a linear-SVG trigger with no emoji and toggles the drawer by click and Ctrl+.", () => {
    Object.defineProperty(window, "innerWidth", { value: 680, configurable: true });
    Object.defineProperty(window, "innerHeight", { value: 400, configurable: true });
    themeStore.setLauncherSize({ width: 680, height: 400 });
    const resizeLauncher = vi.fn().mockResolvedValue(true);
    (window as unknown as { lunac?: unknown }).lunac = {
      resizeLauncher,
      getDaemon: vi.fn().mockResolvedValue(null),
    };

    render(<LauncherWindow results={[]} />);
    const trigger = screen.getByTestId("launcher-control-center-toggle");
    expect(trigger.getAttribute("aria-label")).toBe("控制中心");
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    expect(trigger.getAttribute("title")).toContain("Ctrl+.");
    expectLinearIconSvgs(trigger);
    expect(trigger.textContent ?? "").not.toMatch(EMOJI_RE);
    expect(screen.queryByTestId("launcher-control-center-drawer")).toBeNull();

    fireEvent.click(trigger);
    const drawer = screen.getByTestId("launcher-control-center-drawer");
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    expectLinearIconSvgs(drawer);
    expect(drawer.textContent ?? "").not.toMatch(EMOJI_RE);
    expect(screen.getByText("控制中心")).toBeTruthy();
    expect(resizeLauncher).toHaveBeenCalledWith(660, 680);

    fireEvent.click(trigger);
    expect(screen.queryByTestId("launcher-control-center-drawer")).toBeNull();
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    expect(resizeLauncher).toHaveBeenLastCalledWith(400, 680);

    fireEvent.keyDown(window, { key: ".", ctrlKey: true });
    expect(screen.getByTestId("launcher-control-center-drawer")).toBeTruthy();
    expect(resizeLauncher).toHaveBeenLastCalledWith(660, 680);

    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByTestId("launcher-control-center-drawer")).toBeNull();
    expect(resizeLauncher).toHaveBeenLastCalledWith(400, 680);
  });

  it("shows active count badge and up to three linear-SVG micro pills when collapsed", () => {
    const onToggle = vi.fn();
    render(<LauncherControlTrigger open={false} status={activeSnapshot} onToggle={onToggle} />);
    const trigger = screen.getByTestId("launcher-control-center-toggle");
    expect(screen.getByTestId("control-center-active-count").textContent).toBe("6");
    expect(trigger.querySelectorAll(".lunac-cc-trigger__micro")).toHaveLength(3);
    expectLinearIconSvgs(trigger);
    expect(trigger.textContent ?? "").not.toMatch(EMOJI_RE);
    fireEvent.click(trigger);
    expect(onToggle).toHaveBeenCalledTimes(1);
  });
});

describe("LauncherControlDrawer Bento tiles", () => {
  it("renders all six active tiles and wires every quick action to real endpoints / bridge calls", async () => {
    const downloadsAction = vi.fn().mockResolvedValue({ ok: true });
    const openPetWindow = vi.fn().mockResolvedValue(true);
    const closePetWindow = vi.fn().mockResolvedValue(true);
    const openWindow = vi.fn().mockResolvedValue(true);
    (window as unknown as { lunac?: unknown }).lunac = {
      getDaemon: vi.fn().mockResolvedValue({ port: 4123, token: "tok" }),
      downloadsAction,
      openPetWindow,
      closePetWindow,
      openWindow,
    };
    const { calls } = setupDaemonFetch((method, path) => {
      if (path === "/api/agent/slots") {
        return { ok: true, slots: [{ slot: "main", running: true }, { slot: "chat2", running: false }] };
      }
      if (path === "/api/music/player-status") {
        return { ok: true, data: { playing: true, path: "D:/Music/Luna/Night Drive.flac" } };
      }
      if (path === "/api/music/state") {
        return {
          ok: true,
          state: {
            playback: { path: "D:/Music/Luna/Night Drive.flac" },
            library: {
              tracks: [
                { path: "D:/Music/Luna/Night Drive.flac" },
                { path: "D:/Music/Luna/Next Song.flac" },
              ],
            },
          },
        };
      }
      if (path === "/api/tuning/enabled") return { ok: true, state: { enabled: false } };
      if (path === "/api/pet/config") return { ok: true, config: { visible: false } };
      if (path === "/api/proxy/stop") return { ok: true, status: { running: false } };
      if (path === "/api/proxy/delay") return { ok: true, probe: { ok: true, ms: 42 } };
      return { ok: true, method };
    });
    const onRefresh = vi.fn();
    const onClose = vi.fn();
    const onOpenWindow = vi.fn();

    render(
      <LauncherControlDrawer
        status={activeSnapshot}
        onRefresh={onRefresh}
        onClose={onClose}
        onOpenWindow={onOpenWindow}
      />,
    );

    for (const id of ["ai", "music", "tuning", "pet", "proxy", "downloads"]) {
      const tile = screen.getByTestId(`control-center-tile-${id}`);
      expect(tile.getAttribute("data-active")).toBe("true");
    }
    expect(screen.getByTestId("control-center-summary").textContent).toBe("6 项运行中");
    expect(screen.getByTestId("control-center-tile-ai").textContent).toContain("运行中 1");
    expect(screen.getByTestId("control-center-tile-music").textContent).toContain("Night Drive");
    expect(screen.getByTestId("control-center-tile-music").textContent).toContain("Luna");
    expect(screen.getByTestId("control-center-tile-tuning").textContent).toContain("Studio Speakers");
    expect(screen.getByTestId("control-center-tile-pet").textContent).toContain("显示中");
    expect(screen.getByTestId("control-center-tile-proxy").textContent).toContain("Tokyo 01");
    expect(screen.getByTestId("control-center-tile-proxy").textContent).toContain("42 ms");
    expect(screen.getByTestId("control-center-tile-downloads").textContent).toContain("1 个进行中");
    expect(screen.getByTestId("control-center-tile-downloads").textContent).toContain("1.5 MB/s");
    expect(screen.getByTestId("control-center-downloads-progress")).toBeTruthy();
    expect(screen.getByTestId("launcher-control-center-drawer").textContent ?? "").not.toMatch(EMOJI_RE);

    // AI: open + stop running slots
    fireEvent.click(screen.getByTestId("control-center-ai-open"));
    expect(onOpenWindow).toHaveBeenCalledWith("chat");
    fireEvent.click(screen.getByTestId("control-center-ai-stop"));
    await waitFor(() => {
      expect(calls.some((call) => call.method === "POST" && call.path === "/api/agent/main/stop")).toBe(true);
    });
    await waitFor(() => expect(onRefresh).toHaveBeenCalled());
    await waitFor(() => expect(screen.getByTestId("control-center-ai-stop").hasAttribute("disabled")).toBe(false));

    // Music: header opens window, toggle pauses, next plays the next library track
    fireEvent.click(screen.getByTestId("control-center-music-open"));
    expect(onOpenWindow).toHaveBeenCalledWith("music");
    fireEvent.click(screen.getByTestId("control-center-music-toggle"));
    await waitFor(() => {
      expect(calls.some((call) => call.method === "POST" && call.path === "/api/music/pause")).toBe(true);
    });
    await waitFor(() => expect(screen.getByTestId("control-center-music-toggle").hasAttribute("disabled")).toBe(false));
    fireEvent.click(screen.getByTestId("control-center-music-next"));
    await waitFor(() => {
      expect(calls.some((call) => call.method === "POST" && call.path === "/api/music/play" && (call.body as { path?: string }).path === "D:/Music/Luna/Next Song.flac")).toBe(true);
    });

    // Tuning: header opens, switch toggles real /api/tuning/enabled
    fireEvent.click(screen.getByTestId("control-center-tuning-open"));
    expect(onOpenWindow).toHaveBeenCalledWith("plugin:tuning");
    await waitFor(() => expect(screen.getByTestId("control-center-tuning-toggle").hasAttribute("disabled")).toBe(false));
    fireEvent.click(screen.getByTestId("control-center-tuning-toggle"));
    await waitFor(() => {
      expect(calls.some((call) => call.method === "POST" && call.path === "/api/tuning/enabled" && (call.body as { enabled?: boolean }).enabled === false)).toBe(true);
    });

    // Pet: hide persists config + closes display window, console button opens pet-console
    await waitFor(() => expect(calls.some((call) => call.path === "/api/tuning/enabled")).toBe(true));
    await waitFor(() => expect(screen.getByTestId("control-center-pet-toggle").getAttribute("aria-checked")).toBe("true"));
    fireEvent.click(screen.getByTestId("control-center-pet-toggle"));
    await waitFor(() => {
      expect(calls.some((call) => call.method === "POST" && call.path === "/api/pet/config" && (call.body as { visible?: boolean }).visible === false)).toBe(true);
      expect(closePetWindow).toHaveBeenCalled();
    });
    fireEvent.click(screen.getByTestId("control-center-pet-console"));
    expect(onOpenWindow).toHaveBeenCalledWith("pet-console");

    // Proxy: switch stops engine, header opens plugin:proxy
    fireEvent.click(screen.getByTestId("control-center-proxy-toggle"));
    await waitFor(() => {
      expect(calls.some((call) => call.method === "POST" && call.path === "/api/proxy/stop")).toBe(true);
    });
    fireEvent.click(screen.getByTestId("control-center-proxy-open"));
    expect(onOpenWindow).toHaveBeenCalledWith("plugin:proxy");

    // Downloads: open the unified download-center overlay (Slice F1 no longer
    // squishes an inline list into the 2-column Bento tile) and wire
    // pause / cancel / reveal to the Batch 3 actions.
    fireEvent.click(screen.getByTestId("control-center-downloads-toggle"));
    const overlay = screen.getByTestId("control-center-downloads-popover");
    expect(overlay.className).toContain("lunac-download-center__panel");
    expect(overlay.textContent).toContain("archive.zip");
    await waitFor(() => expect(screen.getByTestId("control-center-download-pause-dl-1")).toBeTruthy());
    fireEvent.click(screen.getByTestId("control-center-download-pause-dl-1"));
    await waitFor(() => expect(downloadsAction).toHaveBeenCalledWith({ id: "dl-1", action: "pause" }));
    await waitFor(() => expect(screen.getByTestId("control-center-download-pause-dl-1")).toBeTruthy());
    fireEvent.click(screen.getByTestId("control-center-download-cancel-dl-1"));
    await waitFor(() => expect(downloadsAction).toHaveBeenCalledWith({ id: "dl-1", action: "cancel" }));
    fireEvent.click(screen.getByTestId("control-center-download-reveal-dl-1"));
    await waitFor(() => expect(downloadsAction).toHaveBeenCalledWith({ id: "dl-1", action: "reveal" }));
  });
});

describe("Launcher Control Center keyboard + launcher lifecycle", () => {
  it("closes the drawer on Escape before dismissing the launcher", () => {
    const onClose = vi.fn();
    (window as unknown as { lunac?: unknown }).lunac = {
      getDaemon: vi.fn().mockResolvedValue(null),
    };
    render(<LauncherWindow results={[]} onClose={onClose} />);

    fireEvent.keyDown(window, { key: ".", ctrlKey: true });
    expect(screen.getByTestId("launcher-control-center-drawer")).toBeTruthy();
    const input = screen.getByRole("textbox", { name: "搜索" });
    fireEvent.keyDown(input, { key: "Escape" });
    expect(screen.queryByTestId("launcher-control-center-drawer")).toBeNull();
    expect(onClose).not.toHaveBeenCalled();

    fireEvent.keyDown(window, { key: ".", ctrlKey: true });
    expect(screen.getByTestId("launcher-control-center-drawer")).toBeTruthy();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByTestId("launcher-control-center-drawer")).toBeNull();
    expect(onClose).not.toHaveBeenCalled();

    // With the drawer closed, Esc keeps the launcher's original empty-query dismiss.
    fireEvent.keyDown(input, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("streams download hub updates into status and stops polling after unmount", async () => {
    let pushDownloads: ((entries: DownloadEntry[]) => void) | null = null;
    const listDownloads = vi.fn().mockResolvedValue([entry()]);
    const onDownloadsUpdated = vi.fn((callback: (entries: DownloadEntry[]) => void) => {
      pushDownloads = callback;
      return () => undefined;
    });
    (window as unknown as { lunac?: unknown }).lunac = {
      getDaemon: vi.fn().mockResolvedValue({ port: 4123, token: "tok" }),
      listDownloads,
      onDownloadsUpdated,
    };
    const { fetchMock } = setupDaemonFetch((_method, path) => {
      if (path === "/api/agent/slots") return { ok: true, slots: [{ slot: "main", running: true }] };
      if (path === "/api/music/player-status") return { ok: true, data: { playing: true, path: "D:/Music/a.flac" } };
      if (path === "/api/pet/status") return { ok: true, config: { visible: true }, proactive: { enabled: true } };
      return { ok: true };
    });

    const { result, unmount } = renderHook(() => useControlCenterStatus(true));
    await waitFor(() => expect(result.current.status?.downloads.activeCount).toBe(1));
    expect(result.current.status?.ai.runningCount).toBe(1);
    expect(pushDownloads).not.toBeNull();

    act(() => {
      pushDownloads?.([
        entry({ id: "dl-1", state: "completed", receivedBytes: 1024 * 1024, speedBytesPerSec: 0 }),
        entry({ id: "dl-2", filename: "two.bin", speedBytesPerSec: 2048, state: "downloading" }),
      ]);
    });
    expect(result.current.status?.downloads.activeCount).toBe(1);
    expect(result.current.status?.downloads.totalSpeedBps).toBe(2048);
    expect(result.current.status?.downloads.items.map((item) => item.id)).toContain("dl-2");

    const callsBeforeUnmount = fetchMock.mock.calls.length;
    unmount();
    await new Promise((resolve) => setTimeout(resolve, 30));
    expect(fetchMock.mock.calls.length).toBe(callsBeforeUnmount);
  });
});

describe("Slice F1 launcher layout + unified download center", () => {
  it("opens the download center as an overlay (FloatingDownloadCenter panel) and closes it again", () => {
    (window as unknown as { lunac?: unknown }).lunac = {
      getDaemon: vi.fn().mockResolvedValue(null),
    };
    render(
      <LauncherControlDrawer
        status={activeSnapshot}
        onRefresh={vi.fn()}
        onClose={vi.fn()}
        onOpenWindow={vi.fn()}
      />,
    );
    expect(screen.queryByTestId("control-center-downloads-popover")).toBeNull();
    fireEvent.click(screen.getByTestId("control-center-downloads-toggle"));
    const overlay = screen.getByTestId("control-center-downloads-popover");
    expect(overlay.className).toContain("lunac-download-center__panel");
    expect(overlay.textContent).toContain("下载中心");
    expect(overlay.textContent).toContain("1 个进行中");
    fireEvent.click(screen.getByTestId("control-center-downloads-close"));
    expect(screen.queryByTestId("control-center-downloads-popover")).toBeNull();
  });

  it("shows the shared empty state inside the download overlay", () => {
    (window as unknown as { lunac?: unknown }).lunac = {
      getDaemon: vi.fn().mockResolvedValue(null),
    };
    render(
      <LauncherControlDrawer
        status={{ ...activeSnapshot, downloads: summarizeDownloads([]) }}
        onRefresh={vi.fn()}
        onClose={vi.fn()}
        onOpenWindow={vi.fn()}
      />,
    );
    fireEvent.click(screen.getByTestId("control-center-downloads-toggle"));
    expect(screen.getByTestId("control-center-downloads-popover").textContent).toContain(
      "暂无下载任务",
    );
  });

  it("collapses the control center when the launcher enters detailed search", () => {
    (window as unknown as { lunac?: unknown }).lunac = {
      getDaemon: vi.fn().mockResolvedValue(null),
    };
    render(<LauncherWindow results={[]} onClose={vi.fn()} />);

    // 打开控制中心 → 抽屉可见。
    fireEvent.keyDown(window, { key: ".", ctrlKey: true });
    expect(screen.getByTestId("launcher-control-center-drawer")).toBeTruthy();

    // 双击搜索框进入详细搜索 → 控制中心自动收起（不再与详细搜索条争抢高度）。
    const input = screen.getByRole("textbox", { name: "搜索" });
    fireEvent.doubleClick(input);
    expect(screen.getByTestId("launcher-detail-bar")).toBeTruthy();
    expect(screen.queryByTestId("launcher-control-center-drawer")).toBeNull();
  });
});
