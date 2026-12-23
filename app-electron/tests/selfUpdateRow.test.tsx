// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { SelfUpdateRow } from "../src/renderer/windows/settings/SelfUpdateRow";

function makeSnapshot(
  overrides: Partial<LunacSelfUpdateSnapshot> = {},
): LunacSelfUpdateSnapshot {
  return {
    found: false,
    sourceDir: null,
    currentVersion: null,
    sourceCommit: null,
    dirty: false,
    hasUpdate: false,
    tiers: { renderer: false, daemon: false, main: false },
    summary: "",
    running: false,
    phase: "idle",
    logTail: [],
    lastError: null,
    lastDeployedCommit: null,
    lastDeployedAt: null,
    changedFiles: [],
    defaultSourceDir: "D:\\Lunac\\core",
    pendingRestart: false,
    upstreamAhead: 0,
    localAhead: 0,
    hasConflictRisk: false,
    ...overrides,
  };
}

afterEach(() => {
  cleanup();
  delete (window as unknown as { lunac?: unknown }).lunac;
});

describe("SelfUpdateRow Batch 4B", () => {
  it("renders a clickable restart button when pendingRestart is true and fires the restart callback", async () => {
    const relaunchApp = vi.fn().mockResolvedValue(true);
    const onRestart = vi.fn();
    (window as unknown as { lunac: unknown }).lunac = {
      getSelfUpdateStatus: vi.fn().mockResolvedValue(makeSnapshot({ pendingRestart: true })),
      relaunchApp,
    };

    render(<SelfUpdateRow onRestart={onRestart} />);

    const restartBtn = await screen.findByTestId("self-update-restart-btn");
    expect((restartBtn as HTMLButtonElement).disabled).toBe(false);
    expect(restartBtn.textContent).toContain("立即重启");

    fireEvent.click(restartBtn);
    expect(onRestart).toHaveBeenCalledTimes(1);
  });

  it("falls back to relaunchApp when no onRestart callback is supplied", async () => {
    const relaunchApp = vi.fn().mockResolvedValue(true);
    (window as unknown as { lunac: unknown }).lunac = {
      getSelfUpdateStatus: vi.fn().mockResolvedValue(makeSnapshot({ pendingRestart: true })),
      relaunchApp,
    };

    render(<SelfUpdateRow />);

    const restartBtn = await screen.findByTestId("self-update-restart-btn");
    fireEvent.click(restartBtn);
    expect(relaunchApp).toHaveBeenCalledTimes(1);
  });

  it("shows download + pick buttons in the source row when no source repo is found", async () => {
    const downloadSelfUpdateSource = vi.fn().mockResolvedValue({
      ok: true,
      sourceDir: "D:\\Lunac\\core",
      snapshot: makeSnapshot({ found: true, sourceDir: "D:\\Lunac\\core" }),
    });
    const pickSelfUpdateSourceDir = vi.fn().mockResolvedValue(
      makeSnapshot({ found: true, sourceDir: "E:\\repo" }),
    );
    (window as unknown as { lunac: unknown }).lunac = {
      getSelfUpdateStatus: vi.fn().mockResolvedValue(makeSnapshot({ found: false })),
      downloadSelfUpdateSource,
      pickSelfUpdateSourceDir,
    };

    render(<SelfUpdateRow />);

    const sourceRow = await screen.findByTestId("self-update-source-row");
    expect(sourceRow.textContent).toContain("源码目录");
    expect(sourceRow.textContent).toContain("未下载（默认位置：D:\\Lunac\\core）");

    const downloadBtn = screen.getByTestId("self-update-download-source-btn");
    const pickBtn = screen.getByTestId("self-update-pick-source-btn");
    expect(downloadBtn.textContent).toContain("下载源码");
    expect(pickBtn.textContent).toContain("更改目录");

    fireEvent.click(downloadBtn);
    await waitFor(() => expect(downloadSelfUpdateSource).toHaveBeenCalledTimes(1));

    fireEvent.click(pickBtn);
    await waitFor(() => expect(pickSelfUpdateSourceDir).toHaveBeenCalledTimes(1));
  });

  it("shows the bound path with preview + pick buttons when a source repo is found", async () => {
    const openSourceInPreview = vi.fn().mockResolvedValue(true);
    const pickSelfUpdateSourceDir = vi.fn().mockResolvedValue(null);
    (window as unknown as { lunac: unknown }).lunac = {
      getSelfUpdateStatus: vi.fn().mockResolvedValue(
        makeSnapshot({ found: true, sourceDir: "D:\\Lunac\\core" }),
      ),
      openSourceInPreview,
      pickSelfUpdateSourceDir,
    };

    render(<SelfUpdateRow />);

    const sourceRow = await screen.findByTestId("self-update-source-row");
    expect(sourceRow.textContent).toContain("D:\\Lunac\\core");
    expect(screen.queryByTestId("self-update-download-source-btn")).toBeNull();

    const previewBtn = screen.getByTestId("self-update-preview-source-btn");
    expect(previewBtn.textContent).toContain("在工作区预览");
    fireEvent.click(previewBtn);
    await waitFor(() =>
      expect(openSourceInPreview).toHaveBeenCalledWith("D:\\Lunac\\core"),
    );
  });

  it("renders the conflict triage bar and wires each strategy button", async () => {
    // 三个按钮互斥消失（合并成功后冲突条收起），所以每次同步返回的快照仍带风险标志，
    // 以便在一个用例里逐一验证三条策略链路。
    const conflictSnapshot = makeSnapshot({
      found: true,
      sourceDir: "D:\\Lunac\\core",
      hasConflictRisk: true,
      upstreamAhead: 3,
      dirty: true,
    });
    const syncSelfUpdateSource = vi.fn().mockResolvedValue({
      ok: true,
      backupBranch: "backup/local-20260101-000000",
      snapshot: conflictSnapshot,
    });
    const triggerSelfHotUpdate = vi.fn().mockResolvedValue({
      ok: true,
      needsRestartForMain: false,
      tiers: { renderer: true, daemon: false, main: false },
      snapshot: conflictSnapshot,
      lastError: null,
    });
    (window as unknown as { lunac: unknown }).lunac = {
      getSelfUpdateStatus: vi.fn().mockResolvedValue(conflictSnapshot),
      syncSelfUpdateSource,
      triggerSelfHotUpdate,
    };

    render(<SelfUpdateRow />);

    const bar = await screen.findByTestId("self-update-conflict-bar");
    expect(bar.textContent).toContain("落后 3 个提交");

    fireEvent.click(screen.getByTestId("self-update-strategy-merge"));
    await waitFor(() =>
      expect(syncSelfUpdateSource).toHaveBeenCalledWith("merge"),
    );

    fireEvent.click(screen.getByTestId("self-update-strategy-local"));
    await waitFor(() =>
      expect(syncSelfUpdateSource).toHaveBeenCalledWith("local-only"),
    );

    fireEvent.click(screen.getByTestId("self-update-strategy-reset"));
    await waitFor(() =>
      expect(syncSelfUpdateSource).toHaveBeenCalledWith("reset-upstream"),
    );
    await waitFor(() => expect(triggerSelfHotUpdate).toHaveBeenCalled());
  });
});
