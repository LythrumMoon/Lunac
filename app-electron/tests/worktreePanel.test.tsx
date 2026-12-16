// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

/**
 * The preview's top-left actions live in two dropdown groups (文件 / 面板).
 * Open the group, then click the row: what a user does.
 */
function pickPreviewAction(item: string, group: "文件" | "面板" = "文件"): HTMLElement {
  const trigger = screen.getByRole("button", { name: group });
  if (trigger.getAttribute("aria-expanded") !== "true") {
    fireEvent.click(trigger);
  }
  return within(screen.getByRole("menu", { name: group })).getByRole("menuitem", {
    name: item,
  });
}

import type {
  SubagentWorktreeItem,
  WorktreeMetricsSnapshot,
} from "../src/renderer/api/daemonClient";
import {
  PreviewPanel,
  WORKTREE_TAB,
} from "../src/renderer/windows/preview/PreviewPanel";
import {
  WorktreePanel,
  conflictBlockSummary,
  shortenWorktreePath,
  worktreeConflictPrompt,
} from "../src/renderer/windows/preview/WorktreePanel";

const metrics: WorktreeMetricsSnapshot = {
  worktreeCreateMs: 120,
  worktreeCleanupMs: 40,
  orphanWorktreeReclaimed: 2,
  mergeCleanCount: 5,
  mergeConflictCount: 1,
};

function worktreeItem(overrides: Partial<SubagentWorktreeItem> = {}): SubagentWorktreeItem {
  return {
    childId: "sub-1",
    parentSessionId: "session-1",
    role: "worker",
    profile: "coding_worker",
    workspaceMode: "worktree",
    state: "completed",
    worktreePath: "D:/lunac/cache/worktrees/sub-1",
    changedFiles: ["src/lib.rs"],
    appliedFiles: [],
    mergeStatus: "conflict",
    mergeError: "",
    conflicts: [
      {
        childId: "sub-1",
        path: "src/lib.rs",
        reason: "overlapping_edits",
        baseSha256: "aaaaaaaa1111",
        oursSha256: "bbbbbbbb2222",
        theirsSha256: "cccccccc3333",
        conflictMarkers: "<<<<<<< ours\nlet value = 42;\n=======\nlet value = 99;\n>>>>>>> theirs\n",
      },
    ],
    startedAtMs: 1,
    finishedAtMs: 2,
    elapsedMs: 1_250,
    exitCode: 0,
    error: "",
    ...overrides,
  };
}

afterEach(cleanup);

describe("WorktreePanel", () => {
  it("shows the metric strip and a clean empty state", () => {
    render(<WorktreePanel items={[]} metrics={metrics} />);
    expect(screen.getByTestId("worktree-empty").textContent).toContain(
      "当前没有并行 Worktree 任务",
    );
    const grid = screen.getByTestId("worktree-metrics");
    for (const label of ["活跃 Worktree", "已干净合并", "冲突", "已回收孤儿"]) {
      expect(grid.textContent).toContain(label);
    }
    expect(grid.textContent).toContain("5");
    expect(grid.textContent).toContain("2");
  });

  it("renders mode, status badge, changed file count and a truncated path", () => {
    render(<WorktreePanel items={[worktreeItem()]} metrics={metrics} />);
    const card = screen.getByTestId("worktree-card");
    expect(card.getAttribute("data-status")).toBe("conflict");
    expect(card.textContent).toContain("worker");
    expect(card.textContent).toContain("worktree");
    expect(card.textContent).toContain("存在冲突");
    expect(card.textContent).toContain("变更 1 个文件");
    const path = card.querySelector(".lunac-worktree-card__path") as HTMLElement;
    expect(path.getAttribute("title")).toBe("D:/lunac/cache/worktrees/sub-1");
    expect(path.textContent).toBe("…/cache/worktrees/sub-1");
  });

  it("wires 查看差异 and 交由主代理消解 for every structured conflict", () => {
    const onOpenDiff = vi.fn();
    const onResolveConflicts = vi.fn();
    const item = worktreeItem();
    render(
      <WorktreePanel
        items={[item]}
        metrics={metrics}
        onOpenDiff={onOpenDiff}
        onResolveConflicts={onResolveConflicts}
      />,
    );
    const conflict = screen.getByTestId("worktree-conflict");
    expect(conflict.textContent).toContain("src/lib.rs");
    expect(conflict.textContent).toContain("双方改动了同一片段");
    expect(conflict.textContent).toContain("检测到");

    fireEvent.click(screen.getByRole("button", { name: "查看差异" }));
    expect(onOpenDiff).toHaveBeenCalledWith("src/lib.rs");

    fireEvent.click(screen.getByRole("button", { name: "交由主代理消解" }));
    expect(onResolveConflicts).toHaveBeenCalledWith(item);
  });

  it("keeps readonly subagents visible without a worktree path", () => {
    render(
      <WorktreePanel
        items={[
          worktreeItem({
            childId: "readonly-1",
            workspaceMode: "readonly",
            mergeStatus: "readonly",
            worktreePath: "",
            changedFiles: [],
            conflicts: [],
            role: "researcher",
          }),
        ]}
        metrics={metrics}
      />,
    );
    const card = screen.getByTestId("worktree-card");
    expect(card.textContent).toContain("readonly");
    expect(card.textContent).toContain("只读");
    expect(card.querySelector(".lunac-worktree-card__path")).toBeNull();
    expect(screen.queryByTestId("worktree-conflict")).toBeNull();
  });
});

describe("worktree conflict helpers", () => {
  it("summarizes markers and keeps long paths readable", () => {
    const item = worktreeItem();
    expect(conflictBlockSummary(item.conflicts[0])).toBe("检测到 3 行冲突标记");
    expect(shortenWorktreePath("D:/a/b/c/d/e")).toBe("…/c/d/e");
    expect(shortenWorktreePath("D:/a/b")).toBe("D:/a/b");
    expect(shortenWorktreePath("")).toBe("");
  });

  it("builds a structured prompt for the main conversation", () => {
    const prompt = worktreeConflictPrompt(worktreeItem());
    expect(prompt).toContain("请消解并行子代理的 Worktree 冲突");
    expect(prompt).toContain("sub-1");
    expect(prompt).toContain("D:/lunac/cache/worktrees/sub-1");
    expect(prompt).toContain("src/lib.rs");
    expect(prompt).toContain("双方改动了同一片段");
    expect(prompt).toContain("不要直接覆盖主工作区");
  });
});

describe("PreviewPanel 并行 tab", () => {
  it("opens the worktree panel, resolves relative paths and hands conflicts back", () => {
    const onOpenWorktreeDiff = vi.fn();
    const onResolveWorktreeConflicts = vi.fn();
    const item = worktreeItem();
    render(
      <PreviewPanel
        projects={[]}
        projectRoot="D:/work/lunac"
        storageKey={null}
        initialTabs={[WORKTREE_TAB]}
        initialActiveTabId={WORKTREE_TAB.id}
        worktrees={[item]}
        worktreeMetrics={metrics}
        onOpenWorktreeDiff={onOpenWorktreeDiff}
        onResolveWorktreeConflicts={onResolveWorktreeConflicts}
      />,
    );
    expect(screen.getByTestId("worktree-panel")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "查看差异" }));
    expect(onOpenWorktreeDiff).toHaveBeenCalledWith("D:/work/lunac/src/lib.rs");

    fireEvent.click(screen.getByRole("button", { name: "交由主代理消解" }));
    expect(onResolveWorktreeConflicts).toHaveBeenCalledTimes(1);
    expect(onResolveWorktreeConflicts.mock.calls[0][0]).toMatchObject({
      childId: "sub-1",
      conflicts: [{ path: "src/lib.rs" }],
    });
  });

  it("puts a live count badge on the 并行 action while worktrees run or conflict", () => {
    render(
      <PreviewPanel
        projects={[]}
        storageKey={null}
        worktrees={[
          worktreeItem({ childId: "running", mergeStatus: "running", conflicts: [] }),
          worktreeItem({ childId: "conflict" }),
        ]}
        worktreeMetrics={metrics}
      />,
    );
    const badge = screen.getByTestId("worktree-badge");
    expect(badge.textContent).toBe("2");
    fireEvent.click(pickPreviewAction("并行", "面板"));
    expect(screen.getByTestId("worktree-panel")).toBeTruthy();
  });
});
