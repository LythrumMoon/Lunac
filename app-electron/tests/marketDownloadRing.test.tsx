// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, renderHook, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  MARKET_INSTALLING_ROUTE,
  MarketDownloadRing,
  formatSpeed,
  useMarketInstallProgress,
} from "../src/renderer/components/MarketDownloadRing";
import {
  MarketWindow,
  isHiddenMarketRow,
} from "../src/renderer/windows/plugins/MarketWindow";
import { PetConsole, isPetEngineInstalled } from "../src/renderer/windows/pet/PetConsole";
import { OcrWindow, isOfflineOcrEngineInstalled } from "../src/renderer/windows/plugins/OcrWindow";

afterEach(() => {
  cleanup();
  delete (window as unknown as { lunac?: unknown }).lunac;
});

const sample = (overrides: Record<string, unknown> = {}) => ({
  active: true,
  kind: "package",
  id: "reading",
  phase: "download",
  downloaded: 0,
  total: 0,
  paused: false,
  resumable: false,
  index: 0,
  count: 0,
  message: "",
  error: "",
  ...overrides,
});

describe("MarketDownloadRing", () => {
  it("shows the percentage, speed caption and an always-visible cancel button", () => {
    const onPause = vi.fn();
    const onCancel = vi.fn();
    render(
      <MarketDownloadRing
        label="Reading"
        downloaded={12.4 * 1024 * 1024}
        total={28 * 1024 * 1024}
        paused={false}
        speed={2.4 * 1024 * 1024}
        onPauseChange={onPause}
        onCancel={onCancel}
      />,
    );
    expect(screen.getByRole("group", { name: "Reading进度" })).toBeTruthy();
    expect(screen.getByText("44%")).toBeTruthy();
    expect(screen.getByText("2.4 MB/s · 12.4 MB / 28.0 MB")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "暂停 Reading" }));
    expect(onPause).toHaveBeenCalledWith(true);
    fireEvent.click(screen.getByRole("button", { name: "取消 Reading" }));
    expect(onCancel).toHaveBeenCalledTimes(1);
  });

  it("falls back to downloaded bytes plus a resume button when paused without a total", () => {
    const onPause = vi.fn();
    const { container } = render(
      <MarketDownloadRing
        label="Reading"
        downloaded={1536}
        total={0}
        paused
        onPauseChange={onPause}
      />,
    );
    const ring = container.querySelector(".lunac-ring")!;
    expect(ring.getAttribute("data-indeterminate")).toBe("true");
    expect(ring.getAttribute("data-paused")).toBe("true");
    expect(container.querySelector(".lunac-ring__caption")?.textContent).toBe("1.5 KB");
    expect(container.querySelector(".lunac-ring__text")?.textContent).toBe("1.5 KB");
    fireEvent.click(screen.getByRole("button", { name: "继续 Reading" }));
    expect(onPause).toHaveBeenCalledWith(false);
  });

  it("formats speeds and hides them when idle", () => {
    expect(formatSpeed(0)).toBe("");
    expect(formatSpeed(-5)).toBe("");
    expect(formatSpeed(2.4 * 1024 * 1024)).toBe("2.4 MB/s");
  });
});

describe("useMarketInstallProgress", () => {
  it("samples /api/market/installing once per mount and derives live speed", async () => {
    const getJson = vi
      .fn()
      .mockResolvedValueOnce({ ok: true, progress: sample({ downloaded: 1024, total: 4096 }) })
      .mockResolvedValueOnce({ ok: true, progress: sample({ downloaded: 3072, total: 4096 }) });
    (window as unknown as { lunac?: unknown }).lunac = { getJson };

    const { result } = renderHook(() => useMarketInstallProgress(true));
    await act(async () => {
      await Promise.resolve();
    });
    expect(getJson).toHaveBeenCalledWith(MARKET_INSTALLING_ROUTE);
    expect(result.current.progress?.downloaded).toBe(1024);
    expect(result.current.speed).toBe(0);

    await act(async () => {
      await result.current.refresh();
    });
    expect(result.current.progress?.downloaded).toBe(3072);
    expect(result.current.speed).toBeGreaterThan(0);
  });

  it("posts pause and cancel to the daemon", async () => {
    const getJson = vi.fn().mockResolvedValue({ ok: true, progress: sample() });
    const postJson = vi.fn().mockResolvedValue({ ok: true });
    (window as unknown as { lunac?: unknown }).lunac = { getJson, postJson };

    const { result } = renderHook(() => useMarketInstallProgress(true));
    await act(async () => {
      await result.current.setPaused(true);
      await result.current.cancel();
    });
    expect(postJson).toHaveBeenCalledWith("/api/market/pause", { paused: true });
    expect(postJson).toHaveBeenCalledWith("/api/market/cancel", {});
  });
});

describe("external-only market list", () => {
  it("hides the builtin runtime entries ocr and pet", () => {
    expect(isHiddenMarketRow({ id: "ocr" })).toBe(true);
    expect(isHiddenMarketRow({ id: "pet" })).toBe(true);
    expect(isHiddenMarketRow({ id: "reading" })).toBe(false);
    expect(isHiddenMarketRow({ id: "llama" })).toBe(false);

    render(
      <MarketWindow
        indexEntries={[
          { id: "ocr", name: "OCR 文字识别", url: "https://e/ocr.zip" },
          { id: "pet", name: "桌宠引擎", url: "https://e/pet.zip" },
          { id: "reading", name: "阅读", url: "https://e/reading.zip" },
        ]}
      />,
    );
    expect(screen.queryByText("OCR 文字识别")).toBeNull();
    expect(screen.queryByText("桌宠引擎")).toBeNull();
    expect(screen.getByText("阅读")).toBeTruthy();
  });
});

describe("inline dependency install", () => {
  it("reads the pet / ocr engine readiness from the market installed list", async () => {
    const getJson = vi.fn().mockResolvedValue({ ok: true, entries: [{ id: "pet" }] });
    (window as unknown as { lunac?: unknown }).lunac = { getJson };
    await expect(isPetEngineInstalled()).resolves.toBe(true);
    await expect(isOfflineOcrEngineInstalled()).resolves.toBe(false);
    expect(getJson).toHaveBeenCalledWith("/api/market/installed");
  });

  it("offers a one-click Live2D engine install inside the pet console", async () => {
    const getJson = vi.fn().mockImplementation(async (route: string) => {
      if (route === "/api/market/installed") {
        return { ok: true, entries: [] };
      }
      if (route === "/api/market/installing") {
        return { ok: true, progress: sample({ active: false }) };
      }
      return { ok: true };
    });
    const postJson = vi.fn().mockResolvedValue({ ok: true });
    (window as unknown as { lunac?: unknown }).lunac = { getJson, postJson };

    render(<PetConsole />);
    const button = await screen.findByRole("button", { name: "一键安装" });
    expect(screen.getByRole("region", { name: "Live2D 引擎安装" })).toBeTruthy();
    fireEvent.click(button);
    expect(postJson).toHaveBeenCalledWith("/api/market/install", { id: "pet" });
  });

  it("keeps WinRT OCR usable and offers the offline engine download when missing", async () => {
    const getJson = vi.fn().mockImplementation(async (route: string) => {
      if (route === "/api/market/installed") {
        return { ok: true, entries: [] };
      }
      if (route === "/api/market/installing") {
        return { ok: true, progress: sample({ active: false }) };
      }
      return { status: { installed: true, engine: "winrt" } };
    });
    const postJson = vi.fn().mockResolvedValue({ ok: true });
    (window as unknown as { lunac?: unknown }).lunac = { getJson, postJson };

    render(<OcrWindow />);
    const button = await screen.findByRole("button", { name: "下载增强离线引擎" });
    expect(screen.getByRole("button", { name: "本地极速 (WinRT)" })).toBeTruthy();
    fireEvent.click(button);
    expect(postJson).toHaveBeenCalledWith("/api/market/install", { id: "ocr" });
  });

  /**
   * Batch 12：桌宠语音模型回到「一体式自动下载」——没有内部浏览器外链按钮，
   * 点「下载语音模型」立刻在原地挂圆环并 POST `/api/market/install-deps`。
   */
  it("downloads the GPT-SoVITS voice pack in place from inside the pet console", async () => {
    const getJson = vi.fn().mockImplementation(async (route: string) => {
      if (route === "/api/market/installed") {
        return { ok: true, entries: [] };
      }
      if (route === "/api/market/installing") {
        return {
          ok: true,
          progress: sample({ active: true, kind: "deps", id: "pet", phase: "deps", downloaded: 512, total: 1024 }),
        };
      }
      return { ok: true, voiceStatus: { assetsReady: false } };
    });
    const postJson = vi.fn().mockResolvedValue({ ok: true, queued: true });
    (window as unknown as { lunac?: unknown }).lunac = { getJson, postJson };

    render(<PetConsole />);
    fireEvent.click(screen.getByRole("tab", { name: "语音" }));
    expect(screen.queryByText("GSV.CPP")).toBeNull();
    expect(screen.queryByText("Releases")).toBeNull();

    const download = await screen.findByRole("button", { name: "下载语音模型" });
    fireEvent.click(download);
    expect(postJson).toHaveBeenCalledWith("/api/market/install-deps", { id: "pet" });
    // 乐观进度：不用等后端第一帧，接口刚回来就已经有圆环。
    expect(await screen.findByRole("group", { name: "语音模型进度" })).toBeTruthy();
  });
});