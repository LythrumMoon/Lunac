// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  FloatingDownloadCenter,
  normalizeDownloadEntry,
} from "../src/renderer/components/FloatingDownloadCenter";

afterEach(() => {
  cleanup();
  delete (window as unknown as { lunac?: unknown }).lunac;
});

function entry(overrides: Record<string, unknown> = {}) {
  return {
    id: "dl-1",
    filename: "archive.zip",
    url: "https://example.com/archive.zip",
    savePath: "/downloads/archive.zip",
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

function setupBridge(options: {
  electron?: Record<string, unknown>[];
  daemon?: Record<string, unknown>[];
}) {
  let listener: ((entries: Record<string, unknown>[]) => void) | null = null;
  const actions = vi.fn().mockResolvedValue({ ok: true });
  const getJson = vi.fn().mockResolvedValue({ ok: true, downloads: options.daemon ?? [] });
  const postJson = vi.fn().mockResolvedValue({ ok: true });
  const revealInFolder = vi.fn().mockResolvedValue(true);
  const bridge = {
    listDownloads: vi.fn().mockResolvedValue(options.electron ?? []),
    onDownloadsUpdated: vi.fn((callback: (entries: Record<string, unknown>[]) => void) => {
      listener = callback;
      return () => undefined;
    }),
    downloadsAction: actions,
    getJson,
    postJson,
    revealInFolder,
  };
  (window as unknown as { lunac?: unknown }).lunac = bridge;
  return {
    bridge,
    actions,
    getJson,
    postJson,
    revealInFolder,
    push: (entries: Record<string, unknown>[]) => {
      act(() => listener?.(entries));
    },
  };
}

describe("FloatingDownloadCenter", () => {
  it("aggregates electron + daemon entries, shows speed badge, and routes actions", async () => {
    const bridge = setupBridge({
      electron: [entry()],
      daemon: [
        {
          id: "market-install",
          filename: "pet-voice.bin",
          url: "https://example.com/pet-voice.bin",
          savePath: "",
          received_bytes: 256 * 1024,
          total_bytes: 1024 * 1024,
          speed_bytes_per_sec: 0,
          state: "downloading",
          source: "market",
          created_at: 1,
          updated_at: 2,
        },
      ],
    });

    render(<FloatingDownloadCenter pollMs={50} />);

    await waitFor(() => {
      expect(screen.getByTestId("download-center-speed").textContent).toBe("1.5 MB/s");
    });
    expect(screen.getByTestId("download-center-badge").textContent).toBe("2");

    fireEvent.click(screen.getByTestId("download-center-fab"));
    expect(screen.getByTestId("download-center-panel")).toBeTruthy();
    expect(screen.getByTestId("download-item-dl-1").textContent).toContain("archive.zip");
    expect(screen.getByTestId("download-item-dl-1").textContent).toContain("浏览器");
    expect(screen.getByTestId("download-item-dl-1").textContent).toContain("1.5 MB/s");
    expect(screen.getByTestId("download-item-market-install").textContent).toContain("插件");
    expect(screen.getByTestId("download-item-market-install").textContent).toContain("pet-voice.bin");

    fireEvent.click(screen.getByTestId("download-action-pause-dl-1"));
    await waitFor(() => {
      expect(bridge.actions).toHaveBeenCalledWith({ id: "dl-1", action: "pause" });
    });

    fireEvent.click(screen.getByTestId("download-action-cancel-market-install"));
    await waitFor(() => {
      expect(bridge.postJson).toHaveBeenCalledWith("/api/downloads/action", {
        id: "market-install",
        action: "cancel",
      });
    });

    fireEvent.click(screen.getByTestId("download-action-reveal-dl-1"));
    await waitFor(() => {
      expect(bridge.actions).toHaveBeenCalledWith({ id: "dl-1", action: "reveal" });
    });

    fireEvent.click(screen.getByTestId("download-center-clear"));
    await waitFor(() => {
      expect(bridge.actions).toHaveBeenCalledWith({ id: "", action: "clear_completed" });
      expect(bridge.postJson).toHaveBeenCalledWith("/api/downloads/action", {
        id: "",
        action: "clear_completed",
      });
    });

    fireEvent.click(screen.getByTestId("download-center-collapse"));
    expect(screen.queryByTestId("download-center-panel")).toBeNull();
  });

  it("marks newly finished downloads as unread and clears the badge on open", async () => {
    const bridge = setupBridge({});
    render(<FloatingDownloadCenter pollMs={50} />);
    await waitFor(() => expect(bridge.bridge.listDownloads).toHaveBeenCalled());
    expect(screen.queryByTestId("download-center-badge")).toBeNull();

    bridge.push([entry({ id: "dl-9", state: "downloading" })]);
    expect(screen.getByTestId("download-center-badge").textContent).toBe("1");

    bridge.push([entry({ id: "dl-9", state: "completed", receivedBytes: 1024 * 1024 })]);
    await waitFor(() => {
      const badge = screen.getByTestId("download-center-badge");
      expect(badge.textContent).toBe("1");
      expect(badge.getAttribute("data-tone")).toBe("unread");
    });

    fireEvent.click(screen.getByTestId("download-center-fab"));
    expect(screen.queryByTestId("download-center-badge")).toBeNull();
    expect(screen.getByTestId("download-item-dl-9").textContent).toContain("已完成");
  });

  it("normalizes snake_case daemon payloads into unified entries", () => {
    const normalized = normalizeDownloadEntry(
      {
        id: "dl-snake",
        filename: "a.bin",
        url: "https://example.com/a.bin",
        save_path: "/tmp/a.bin",
        received_bytes: 10,
        total_bytes: 20,
        speed_bytes_per_sec: 30,
        state: "paused",
        source: "pet",
        created_at: 100,
        updated_at: 200,
      },
      "daemon",
    );
    expect(normalized).toMatchObject({
      id: "dl-snake",
      savePath: "/tmp/a.bin",
      receivedBytes: 10,
      totalBytes: 20,
      speedBytesPerSec: 30,
      state: "paused",
      source: "pet",
      origin: "daemon",
    });
  });

  it("renders compact inline trigger for the pet console", async () => {
    const bridge = setupBridge({ electron: [entry({ source: "pet", state: "paused" })] });
    render(<FloatingDownloadCenter variant="inline" pollMs={50} />);
    await waitFor(() => {
      expect(screen.getByTestId("download-center-badge").textContent).toBe("1");
    });
    expect(screen.getByTestId("download-center-fab").closest(".lunac-download-center--inline")).toBeTruthy();
    expect(bridge.bridge.listDownloads).toHaveBeenCalled();
  });
});
