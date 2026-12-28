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

  it("shows pull + pick buttons in the source row when no source repo is found", async () => {
    const pullSelfUpdateSource = vi.fn().mockResolvedValue({
      ok: true,
      sourceDir: "D:\\Lunac\\core",
      snapshot: makeSnapshot({ found: true, sourceDir: "D:\\Lunac\\core" }),
    });
    const pickSelfUpdateSourceDir = vi.fn().mockResolvedValue(
      makeSnapshot({ found: true, sourceDir: "E:\\repo" }),
    );
    (window as unknown as { lunac: unknown }).lunac = {
      getSelfUpdateStatus: vi.fn().mockResolvedValue(makeSnapshot({ found: false })),
      pullSelfUpdateSource,
      pickSelfUpdateSourceDir,
    };

    render(<SelfUpdateRow />);

    const sourceRow = await screen.findByTestId("self-update-source-row");
    expect(sourceRow.textContent).toContain("源码目录");
    expect(sourceRow.textContent).toContain("未下载（默认位置：D:\\Lunac\\core）");

    const pullBtn = screen.getByTestId("self-update-pull-source-btn");
    const pickBtn = screen.getByTestId("self-update-pick-source-btn");
    expect(pullBtn.textContent).toContain("拉取源码");
    expect(pickBtn.textContent).toContain("更改目录");

    fireEvent.click(pullBtn);
    await waitFor(() => expect(pullSelfUpdateSource).toHaveBeenCalledTimes(1));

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
    // 已绑定源码时同样有「拉取源码」，并额外多出「工作区预览」。
    expect(screen.getByTestId("self-update-pull-source-btn").textContent).toContain("拉取源码");

    const previewBtn = screen.getByTestId("self-update-preview-source-btn");
    expect(previewBtn.textContent).toContain("在工作区预览");
    fireEvent.click(previewBtn);
    await waitFor(() =>
      expect(openSourceInPreview).toHaveBeenCalledWith("D:\\Lunac\\core"),
    );
  });

  it("shows an up-to-date main button when there is no local update and no restart", async () => {
    const triggerSelfHotUpdate = vi.fn();
    (window as unknown as { lunac: unknown }).lunac = {
      getSelfUpdateStatus: vi.fn().mockResolvedValue(
        makeSnapshot({ found: true, sourceDir: "D:\\Lunac\\core", hasUpdate: false }),
      ),
      triggerSelfHotUpdate,
    };

    render(<SelfUpdateRow />);

    const runBtn = await screen.findByTestId("self-update-run-btn");
    expect(runBtn.textContent).toContain("已是最新");
    expect(runBtn.getAttribute("data-state")).toBe("up-to-date");
    expect((runBtn as HTMLButtonElement).disabled).toBe(true);
    expect(triggerSelfHotUpdate).not.toHaveBeenCalled();
  });

  it("runs the hot update directly when a local update is available", async () => {
    const triggerSelfHotUpdate = vi.fn().mockResolvedValue({
      ok: true,
      needsRestartForMain: false,
      tiers: { renderer: true, daemon: false, main: false },
      snapshot: makeSnapshot({ found: true, sourceDir: "D:\\Lunac\\core", hasUpdate: false }),
      lastError: null,
    });
    const syncSelfUpdateSource = vi.fn();
    (window as unknown as { lunac: unknown }).lunac = {
      getSelfUpdateStatus: vi.fn().mockResolvedValue(
        makeSnapshot({
          found: true,
          sourceDir: "D:\\Lunac\\core",
          hasUpdate: true,
          tiers: { renderer: true, daemon: false, main: false },
          upstreamAhead: 2,
        }),
      ),
      triggerSelfHotUpdate,
      syncSelfUpdateSource,
    };

    render(<SelfUpdateRow />);

    const runBtn = await screen.findByTestId("self-update-run-btn");
    expect(runBtn.textContent).toContain("热更新（立即可用）");
    fireEvent.click(runBtn);
    await waitFor(() => expect(triggerSelfHotUpdate).toHaveBeenCalledTimes(1));
    // 本地已对齐口径：主按钮不再自动合并上游。
    expect(syncSelfUpdateSource).not.toHaveBeenCalled();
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

describe("SelfUpdateRow Slice A1 上游状态", () => {
  it("已绑定源码时后台静默复检一次上游状态，并刷新为落后上游", async () => {
    const getSelfUpdateStatus = vi
      .fn()
      .mockResolvedValueOnce(makeSnapshot({ found: true, sourceDir: "D:\\Lunac\\core" }))
      .mockResolvedValue(
        makeSnapshot({
          found: true,
          sourceDir: "D:\\Lunac\\core",
          upstreamState: "behind",
          upstreamAhead: 2,
        }),
      );
    (window as unknown as { lunac: unknown }).lunac = { getSelfUpdateStatus };

    render(<SelfUpdateRow />);

    const sourceRow = await screen.findByTestId("self-update-source-row");
    await waitFor(() =>
      expect(getSelfUpdateStatus).toHaveBeenCalledWith({ fetchUpstream: true }),
    );
    await waitFor(() => expect(sourceRow.textContent).toContain("落后上游 2 个提交"));
    // 首次读快照 + 后台复检，各一次。
    expect(getSelfUpdateStatus).toHaveBeenCalledTimes(2);
    const pullBtn = screen.getByTestId("self-update-pull-source-btn");
    expect(pullBtn.textContent).toContain("拉取源码 (+2)");
    expect(pullBtn.getAttribute("data-state")).toBe("ready");
  });

  it("未绑定源码时不触发上游复检", async () => {
    const getSelfUpdateStatus = vi.fn().mockResolvedValue(makeSnapshot({ found: false }));
    (window as unknown as { lunac: unknown }).lunac = { getSelfUpdateStatus };

    render(<SelfUpdateRow />);

    await screen.findByTestId("self-update-source-row");
    expect(getSelfUpdateStatus).toHaveBeenCalledTimes(1);
    expect(getSelfUpdateStatus).not.toHaveBeenCalledWith({ fetchUpstream: true });
  });

  it("按 upstreamState 展示简洁后缀与按钮文案", async () => {
    const cases: Array<{
      upstreamState: LunacSelfUpdateSnapshot["upstreamState"];
      upstreamAhead: number;
      desc: string;
      label: string;
      dataState: string;
    }> = [
      { upstreamState: "synced", upstreamAhead: 0, desc: "与上游一致", label: "同步上游", dataState: "up-to-date" },
      { upstreamState: "behind", upstreamAhead: 3, desc: "落后上游 3 个提交", label: "拉取源码 (+3)", dataState: "ready" },
      { upstreamState: "ahead", upstreamAhead: 0, desc: "本地有未推送改动", label: "拉取源码", dataState: "idle" },
      { upstreamState: "diverged", upstreamAhead: 2, desc: "与上游分叉（落后 2）", label: "拉取源码", dataState: "idle" },
      { upstreamState: "offline", upstreamAhead: 0, desc: "离线（仅本地状态）", label: "拉取源码", dataState: "idle" },
      { upstreamState: undefined, upstreamAhead: 0, desc: "", label: "拉取源码", dataState: "idle" },
    ];

    for (const entry of cases) {
      const snapshot = makeSnapshot({
        found: true,
        sourceDir: "D:\\Lunac\\core",
        upstreamState: entry.upstreamState,
        upstreamAhead: entry.upstreamAhead,
      });
      (window as unknown as { lunac: unknown }).lunac = {
        getSelfUpdateStatus: vi.fn().mockResolvedValue(snapshot),
      };

      render(<SelfUpdateRow />);

      const sourceRow = await screen.findByTestId("self-update-source-row");
      await waitFor(() => expect(sourceRow.textContent).toContain("D:\\Lunac\\core"));
      if (entry.desc) {
        expect(sourceRow.textContent).toContain(`D:\\Lunac\\core · ${entry.desc}`);
      } else {
        // 状态未知时不追加任何后缀。
        expect(sourceRow.textContent).not.toContain(" · ");
      }
      const pullBtn = screen.getByTestId("self-update-pull-source-btn");
      expect(pullBtn.textContent).toContain(entry.label);
      expect(pullBtn.getAttribute("data-state")).toBe(entry.dataState);
      cleanup();
    }
  });
});
