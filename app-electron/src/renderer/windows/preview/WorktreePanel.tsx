/**
 * M9 parallel-subagent worktree monitor and conflict resolution panel.
 *
 * The daemon exposes a read-only snapshot (`GET /api/agent/subagents/worktrees`)
 * with one row per subagent: isolation path, changed files, merge status and the
 * structured `ConflictReport[]` produced by the three-way merge. This panel
 * renders that snapshot in the preview workspace and hands a conflict bundle
 * back to the main conversation for resolution — it never merges files itself.
 */

import type {
  SubagentWorktreeItem,
  WorktreeConflictReport,
  WorktreeMergeStatus,
  WorktreeMetricsSnapshot,
} from "../../api/daemonClient";

export interface WorktreePanelProps {
  items?: readonly SubagentWorktreeItem[];
  metrics?: WorktreeMetricsSnapshot | null;
  loading?: boolean;
  error?: string;
  /** Open one conflicted file in the preview area. */
  onOpenDiff?: (path: string) => void;
  /** Hand the whole worktree conflict bundle back to the main agent. */
  onResolveConflicts?: (item: SubagentWorktreeItem) => void;
  /** Re-read the daemon snapshot (optional). */
  onRefresh?: () => void;
}

const STATUS_LABELS: Record<WorktreeMergeStatus, string> = {
  running: "运行中",
  pending: "待合并",
  merged: "已合并",
  conflict: "存在冲突",
  readonly: "只读",
};

const REASON_LABELS: Record<string, string> = {
  overlapping_edits: "双方改动了同一片段",
  add_add: "双方同时新增了同名文件",
  delete_modify: "一方删除、一方修改",
  binary_or_unmergeable: "二进制或无法自动合并",
  merge_command_failed: "自动合并命令失败",
};

export function worktreeStatusLabel(status: WorktreeMergeStatus): string {
  return STATUS_LABELS[status] ?? "待合并";
}

export function worktreeModeLabel(mode: string): string {
  return mode === "worktree" ? "worktree" : "readonly";
}

export function conflictReasonLabel(reason: string): string {
  return REASON_LABELS[reason] ?? "需要人工合并";
}

/** Keep the tail of a long isolation path; callers still put the full path in `title`. */
export function shortenWorktreePath(path: string, keep = 3): string {
  const clean = (path ?? "").trim();
  if (!clean) {
    return "";
  }
  const parts = clean.replace(/\\/g, "/").split("/").filter(Boolean);
  if (parts.length <= keep) {
    return clean;
  }
  return `…/${parts.slice(-keep).join("/")}`;
}

function shortHash(value: string): string {
  const clean = (value ?? "").trim();
  return clean ? clean.slice(0, 8) : "—";
}

/** One bounded, human-readable line describing the conflict marker body. */
export function conflictBlockSummary(conflict: WorktreeConflictReport): string {
  const markers = (conflict.conflictMarkers ?? "").trim();
  if (!markers) {
    return "没有可自动合并的文本，需要人工判断";
  }
  const lines = markers.split(/\r?\n/);
  const markerCount = lines.filter((line) => /^(<{7}|={7}|>{7})/.test(line)).length;
  if (markerCount > 0) {
    return `检测到 ${markerCount} 行冲突标记`;
  }
  const first = lines.find((line) => line.trim())?.trim() ?? "";
  return first.length > 120 ? `${first.slice(0, 120)}…` : first;
}

/**
 * Structured prompt sent to the main conversation. It names the worktree, the
 * changed files and every conflict (reason + hashes) so the primary agent can
 * resolve without blindly overwriting the main workspace.
 */
export function worktreeConflictPrompt(item: SubagentWorktreeItem): string {
  const role = item.role ? `（${item.role}）` : "";
  const lines: string[] = [
    "请消解并行子代理的 Worktree 冲突。",
    "",
    `- 子代理：${item.childId}${role}`,
    `- 工作模式：${worktreeModeLabel(item.workspaceMode)}`,
    `- 隔离路径：${item.worktreePath || "（无）"}`,
    `- 合并状态：${worktreeStatusLabel(item.mergeStatus)}`,
    `- 变更文件：${item.changedFiles.length} 个`,
    "",
  ];
  if (item.changedFiles.length > 0) {
    lines.push("变更文件：");
    for (const path of item.changedFiles.slice(0, 20)) {
      lines.push(`- ${path}`);
    }
    if (item.changedFiles.length > 20) {
      lines.push(`- …另有 ${item.changedFiles.length - 20} 个文件`);
    }
    lines.push("");
  }
  lines.push("冲突文件：");
  if (item.conflicts.length === 0) {
    lines.push("- 合并未完成，但没有可枚举的冲突文件。");
  } else {
    for (const conflict of item.conflicts.slice(0, 20)) {
      lines.push(
        `- ${conflict.path}（${conflictReasonLabel(conflict.reason)}；` +
          `基线 ${shortHash(conflict.baseSha256)} / ` +
          `主工作区 ${shortHash(conflict.oursSha256)} / ` +
          `子代理 ${shortHash(conflict.theirsSha256)}）`,
      );
      const summary = conflictBlockSummary(conflict);
      if (summary) {
        lines.push(`  摘要：${summary}`);
      }
    }
    if (item.conflicts.length > 20) {
      lines.push(`- …另有 ${item.conflicts.length - 20} 个冲突文件`);
    }
  }
  lines.push("");
  lines.push(
    "请先读取主工作区与隔离副本中的相关文件，给出最小改动的合并方案；" +
      "不要直接覆盖主工作区，也不要丢弃任何一方的有效修改。",
  );
  const prompt = lines.join("\n");
  return prompt.length > 4000 ? `${prompt.slice(0, 3999)}…` : prompt;
}

function formatDuration(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) {
    return "—";
  }
  if (ms < 1000) {
    return `${Math.round(ms)}ms`;
  }
  const seconds = ms / 1000;
  if (seconds < 60) {
    return `${seconds.toFixed(1)}s`;
  }
  return `${Math.floor(seconds / 60)}m ${Math.round(seconds % 60)}s`;
}

export function WorktreePanel({
  items = [],
  metrics = null,
  loading = false,
  error = "",
  onOpenDiff,
  onResolveConflicts,
  onRefresh,
}: WorktreePanelProps) {
  const activeWorktrees = items.filter(
    (item) => item.workspaceMode === "worktree" && item.mergeStatus === "running",
  ).length;
  const mergedCount =
    metrics?.mergeCleanCount ?? items.filter((item) => item.mergeStatus === "merged").length;
  const conflictCount = items.filter(
    (item) => item.mergeStatus === "conflict" || item.conflicts.length > 0,
  ).length;
  const orphanCount = metrics?.orphanWorktreeReclaimed ?? 0;

  const metricRows: ReadonlyArray<[string, number]> = [
    ["活跃 Worktree", activeWorktrees],
    ["已干净合并", mergedCount],
    ["冲突", conflictCount],
    ["已回收孤儿", orphanCount],
  ];

  return (
    <section
      className="lunac-worktree-panel"
      data-testid="worktree-panel"
      aria-label="并行 Worktree 监控"
    >
      <header className="lunac-worktree-panel__head">
        <div>
          <div className="lunac-worktree-panel__title">并行 Worktree</div>
          <div className="lunac-worktree-panel__subtitle">
            {items.length > 0
              ? `${items.length} 个子代理任务 · 当前会话`
              : "当前会话的并行子代理隔离区"}
          </div>
        </div>
        <button
          type="button"
          className="lunac-worktree-panel__refresh"
          onClick={() => onRefresh?.()}
          disabled={!onRefresh || loading}
        >
          {loading ? "读取中" : "刷新"}
        </button>
      </header>

      <div className="lunac-worktree-panel__metrics" data-testid="worktree-metrics">
        {metricRows.map(([label, value]) => (
          <div className="lunac-worktree-panel__metric" key={label}>
            <span className="lunac-worktree-panel__metric-value">{value}</span>
            <span className="lunac-worktree-panel__metric-label">{label}</span>
          </div>
        ))}
      </div>

      {error ? (
        <div className="lunac-worktree-panel__error" role="status">
          {error}
        </div>
      ) : null}

      {loading && items.length === 0 ? (
        <div className="lunac-worktree-panel__empty">正在读取并行 Worktree…</div>
      ) : items.length === 0 ? (
        <div className="lunac-worktree-panel__empty" data-testid="worktree-empty">
          当前没有并行 Worktree 任务
        </div>
      ) : (
        <div className="lunac-worktree-panel__list" data-testid="worktree-list">
          {items.map((item) => {
            const changedCount = item.changedFiles.length;
            const changedText =
              item.mergeStatus === "running" && changedCount === 0
                ? "变更文件统计中"
                : `变更 ${changedCount} 个文件`;
            return (
              <article
                className="lunac-worktree-card"
                data-testid="worktree-card"
                data-status={item.mergeStatus}
                key={item.childId}
              >
                <header className="lunac-worktree-card__head">
                  <span className="lunac-worktree-card__role" title={item.childId}>
                    {item.role || item.childId}
                  </span>
                  <span
                    className="lunac-worktree-card__mode"
                    data-mode={item.workspaceMode}
                  >
                    {worktreeModeLabel(item.workspaceMode)}
                  </span>
                  <span
                    className="lunac-worktree-card__status"
                    data-status={item.mergeStatus}
                  >
                    {worktreeStatusLabel(item.mergeStatus)}
                  </span>
                </header>

                <div className="lunac-worktree-card__meta">
                  <span className="lunac-worktree-card__id" title={item.childId}>
                    {item.childId}
                  </span>
                  <span>{changedText}</span>
                  <span>耗时 {formatDuration(item.elapsedMs)}</span>
                </div>

                {item.worktreePath ? (
                  <div
                    className="lunac-worktree-card__path"
                    title={item.worktreePath}
                  >
                    {shortenWorktreePath(item.worktreePath)}
                  </div>
                ) : null}

                {item.mergeStatus === "conflict" && item.conflicts.length === 0 ? (
                  <div className="lunac-worktree-card__note">
                    合并未完成，但没有可枚举的冲突文件，请交由主代理检查。
                  </div>
                ) : null}

                {item.conflicts.length > 0 ? (
                  <div className="lunac-worktree-card__conflicts">
                    {item.conflicts.map((conflict) => (
                      <section
                        className="lunac-worktree-conflict"
                        data-testid="worktree-conflict"
                        key={`${item.childId}:${conflict.path}:${conflict.reason}`}
                      >
                        <div className="lunac-worktree-conflict__head">
                          <span
                            className="lunac-worktree-conflict__path"
                            title={conflict.path}
                          >
                            {conflict.path}
                          </span>
                          <span className="lunac-worktree-conflict__reason">
                            {conflictReasonLabel(conflict.reason)}
                          </span>
                        </div>
                        <div className="lunac-worktree-conflict__summary">
                          {conflictBlockSummary(conflict)}
                        </div>
                        <div className="lunac-worktree-conflict__actions">
                          <button
                            type="button"
                            className="lunac-worktree-conflict__action"
                            onClick={() => onOpenDiff?.(conflict.path)}
                            disabled={!onOpenDiff}
                          >
                            查看差异
                          </button>
                          <button
                            type="button"
                            className="lunac-worktree-conflict__action lunac-worktree-conflict__action--primary"
                            onClick={() => onResolveConflicts?.(item)}
                            disabled={!onResolveConflicts}
                          >
                            交由主代理消解
                          </button>
                        </div>
                      </section>
                    ))}
                  </div>
                ) : null}
              </article>
            );
          })}
        </div>
      )}
    </section>
  );
}
