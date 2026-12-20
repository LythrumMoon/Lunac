/**
 * 修复 2.1-B：预览工作区 `Review` 标签页。
 *
 * 顶部是当前轮次筛选胶囊（`For Turn · <轮次摘要> ×`），下方列出该轮（或当前
 * 会话）的全部修改文件；每个文件可展开/折叠，展开后内联渲染 Unified Diff
 * （红删绿增 + 上下文折叠行 `+N more lines`）。
 *
 * 后端没有给 diff 时（`change_review` 只带计数、没有逐行内容），这里按文件
 * 路径拉一次真实内容做朴素行对比，保证展开永远有东西可看，而不是一个空框。
 */

import { useCallback, useEffect, useMemo, useState } from "react";

export interface ReviewFileEntry {
  /** Absolute or workspace-relative path of the changed file. */
  path: string;
  additions?: number;
  deletions?: number;
  /** `A` / `M` / `D` status letter from the tool call, when known. */
  status?: string;
  /** Unified diff hunks the backend already produced. */
  hunks?: readonly ReviewHunk[];
  /** Previous revision, when the backend can hand it over. */
  original?: string;
  /** Current content, when the backend can hand it over. */
  modified?: string;
}

export interface ReviewHunk {
  /** Header of the hunk, e.g. `@@ -12,7 +12,9 @@`. */
  header?: string;
  lines: readonly ReviewDiffLine[];
}

export interface ReviewDiffLine {
  kind: "add" | "del" | "ctx";
  text: string;
  /** 1-based line numbers, when the backend supplies them. */
  oldLine?: number;
  newLine?: number;
}

export interface ReviewTurnGroup {
  /** 1-based turn number, or 0 for the whole session. */
  turn: number;
  /** Short summary shown in the filter capsule. */
  summary: string;
  files: readonly ReviewFileEntry[];
}

export interface ReviewTabProps {
  /** Current session's changed files grouped per turn. */
  groups: readonly ReviewTurnGroup[];
  /** Files of the whole session (used when no turn filter is active). */
  sessionFiles?: readonly ReviewFileEntry[];
  /** Reads one file's current text; falls back to `—` when unavailable. */
  readFile?: (path: string) => Promise<string | null>;
  /** Opens a file in its own preview tab. */
  onOpenFile?: (path: string) => void;
  /** Nonce that resets the turn filter (the `Review` card button bumps it). */
  requestNonce?: number;
}

/** Renders the diff numstat as the familiar `+A -D` pair. */
export function reviewStatLabel(entry: { additions?: number; deletions?: number }): string {
  const parts: string[] = [];
  if ((entry.additions ?? 0) > 0) {
    parts.push(`+${entry.additions}`);
  }
  if ((entry.deletions ?? 0) > 0) {
    parts.push(`-${entry.deletions}`);
  }
  return parts.join(" ");
}

/**
 * LCS 表允许的最大格子数（`rows * cols`）。再大就换成「首尾裁剪 + 线性退化」，
 * 绝不分配巨型二维数组：5000 × 5000 的表是 2500 万个格子，展开一个文件就能把
 * 主线程卡死。
 */
export const MAX_LCS_MATRIX_CELLS = 400_000;

/**
 * Naive line diff used when the backend gave no hunks: an LCS table over the
 * two line lists, which is exact and fast enough for the file sizes the chat
 * window ever shows.
 */
export function diffLines(original: string, modified: string): ReviewDiffLine[] {
  const a = original.length > 0 ? original.replace(/\r\n/g, "\n").split("\n") : [];
  const b = modified.length > 0 ? modified.replace(/\r\n/g, "\n").split("\n") : [];
  if (a.length * b.length <= MAX_LCS_MATRIX_CELLS) {
    return lcsDiff(a, b, 0, 0);
  }

  // 大文件：先用 O(N + M) 裁掉首尾完全相同的部分，只有中间段可能真的不同。
  const prefix = sharedPrefixLength(a, b);
  const suffix = sharedSuffixLength(a, b, prefix);
  const midA = a.slice(prefix, a.length - suffix);
  const midB = b.slice(prefix, b.length - suffix);

  const out: ReviewDiffLine[] = [];
  for (let i = 0; i < prefix; i += 1) {
    out.push({ kind: "ctx", text: a[i], oldLine: i + 1, newLine: i + 1 });
  }
  if (midA.length * midB.length <= MAX_LCS_MATRIX_CELLS) {
    // 中间段够小 ⇒ 仍然给精确的 LCS 结果（行号接在公共前缀之后）。
    out.push(...lcsDiff(midA, midB, prefix, prefix));
  } else {
    // 中间段也超出上限 ⇒ 线性退化：先删旧行再增新行，不分配任何二维表。
    for (let i = 0; i < midA.length; i += 1) {
      out.push({ kind: "del", text: midA[i], oldLine: prefix + i + 1 });
    }
    for (let j = 0; j < midB.length; j += 1) {
      out.push({ kind: "add", text: midB[j], newLine: prefix + j + 1 });
    }
  }
  for (let k = 0; k < suffix; k += 1) {
    const ai = a.length - suffix + k;
    const bi = b.length - suffix + k;
    out.push({ kind: "ctx", text: a[ai], oldLine: ai + 1, newLine: bi + 1 });
  }
  return out;
}

/** `a` / `b` 从头开始相同的行数。 */
function sharedPrefixLength(a: readonly string[], b: readonly string[]): number {
  const limit = Math.min(a.length, b.length);
  let i = 0;
  while (i < limit && a[i] === b[i]) {
    i += 1;
  }
  return i;
}

/** `a` / `b` 从尾开始相同的行数（不与公共前缀重叠）。 */
function sharedSuffixLength(a: readonly string[], b: readonly string[], prefix: number): number {
  const limit = Math.min(a.length, b.length) - prefix;
  let n = 0;
  while (n < limit && a[a.length - 1 - n] === b[b.length - 1 - n]) {
    n += 1;
  }
  return n;
}

/**
 * 精确逐行 LCS diff。调用方必须保证 `a.length * b.length` 在上限内。
 * `aOffset` / `bOffset` 是这两段在各自原文里的行偏移（公共前缀裁剪时非 0）。
 */
function lcsDiff(
  a: readonly string[],
  b: readonly string[],
  aOffset: number,
  bOffset: number,
): ReviewDiffLine[] {
  const rows = a.length;
  const cols = b.length;
  // `lcs[i][j]` = LCS length of `a[i..]` and `b[j..]`.
  const lcs: number[][] = Array.from({ length: rows + 1 }, () => new Array<number>(cols + 1).fill(0));
  for (let i = rows - 1; i >= 0; i -= 1) {
    for (let j = cols - 1; j >= 0; j -= 1) {
      lcs[i][j] = a[i] === b[j] ? lcs[i + 1][j + 1] + 1 : Math.max(lcs[i + 1][j], lcs[i][j + 1]);
    }
  }
  const out: ReviewDiffLine[] = [];
  let i = 0;
  let j = 0;
  while (i < rows && j < cols) {
    if (a[i] === b[j]) {
      out.push({ kind: "ctx", text: a[i], oldLine: aOffset + i + 1, newLine: bOffset + j + 1 });
      i += 1;
      j += 1;
    } else if (lcs[i + 1][j] >= lcs[i][j + 1]) {
      out.push({ kind: "del", text: a[i], oldLine: aOffset + i + 1 });
      i += 1;
    } else {
      out.push({ kind: "add", text: b[j], newLine: bOffset + j + 1 });
      j += 1;
    }
  }
  while (i < rows) {
    out.push({ kind: "del", text: a[i], oldLine: aOffset + i + 1 });
    i += 1;
  }
  while (j < cols) {
    out.push({ kind: "add", text: b[j], newLine: bOffset + j + 1 });
    j += 1;
  }
  return out;
}

/**
 * Folds long runs of unchanged lines. Anything beyond `keep` context lines on
 * each side of a change collapses into one `+N more lines` row.
 */
export interface FoldedDiffRow {
  kind: "fold";
  count: number;
  /** Present when the collapsed run holds no change at all. */
  key: string;
}

export type DiffRow = (ReviewDiffLine & { key: string }) | FoldedDiffRow;

export function foldDiffContext(lines: readonly ReviewDiffLine[], keep = 2): DiffRow[] {
  const rows: DiffRow[] = [];
  let run: ReviewDiffLine[] = [];
  const flush = () => {
    if (run.length === 0) {
      return;
    }
    if (run.length > keep * 2 + 1) {
      for (let index = 0; index < keep; index += 1) {
        const line = run[index];
        rows.push({ ...line, key: `ctx-${index}-${line.oldLine ?? 0}` });
      }
      rows.push({ kind: "fold", count: run.length - keep * 2, key: `fold-${rows.length}` });
      for (let index = run.length - keep; index < run.length; index += 1) {
        const line = run[index];
        rows.push({ ...line, key: `ctx-${index}-${line.oldLine ?? 0}` });
      }
    } else {
      run.forEach((line, index) => {
        rows.push({ ...line, key: `ctx-${index}-${line.oldLine ?? 0}` });
      });
    }
    run = [];
  };
  for (const line of lines) {
    if (line.kind === "ctx") {
      run.push(line);
      continue;
    }
    flush();
    rows.push({ ...line, key: `${line.kind}-${line.newLine ?? line.oldLine ?? rows.length}` });
  }
  flush();
  return rows;
}

/** `N more lines` for the folded context rows. */
export function foldLabel(count: number): string {
  return `+${count} more lines`;
}

function baseName(path: string): string {
  const parts = path.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts.length > 0 ? parts[parts.length - 1] : path;
}

function parentLabel(path: string): string {
  const parts = path.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts.length > 1 ? parts.slice(0, -1).join("/") : "";
}

interface FileDiffState {
  status: "idle" | "loading" | "ready";
  rows: DiffRow[];
  message?: string;
}

export function ReviewTab({
  groups,
  sessionFiles,
  readFile,
  onOpenFile,
  requestNonce = 0,
}: ReviewTabProps) {
  const turns = useMemo(
    () => groups.filter((group) => group.files.length > 0),
    [groups],
  );
  const [turnFilter, setTurnFilter] = useState<number | null>(null);
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const [diffs, setDiffs] = useState<Record<string, FileDiffState>>({});

  // The `Review` card button asks the tab to widen back to the whole session.
  useEffect(() => {
    if (requestNonce > 0) {
      setTurnFilter(null);
    }
  }, [requestNonce]);

  const activeTurn = turns.find((group) => group.turn === turnFilter) ?? null;
  const files = activeTurn
    ? activeTurn.files
    : sessionFiles && sessionFiles.length > 0
      ? sessionFiles
      : turns.flatMap((group) => group.files);

  const selectedSummary = activeTurn?.summary ?? "";

  const loadDiff = useCallback(
    async (entry: ReviewFileEntry) => {
      const key = entry.path;
      setDiffs((current) => ({ ...current, [key]: { status: "loading", rows: [] } }));
      // Backend hunks win: no read needed.
      if (entry.hunks && entry.hunks.length > 0) {
        const lines = entry.hunks.flatMap((hunk) => hunk.lines);
        setDiffs((current) => ({
          ...current,
          [key]: { status: "ready", rows: foldDiffContext(lines) },
        }));
        return;
      }
      if (typeof entry.original === "string" || typeof entry.modified === "string") {
        const lines = diffLines(entry.original ?? "", entry.modified ?? "");
        setDiffs((current) => ({
          ...current,
          [key]: { status: "ready", rows: foldDiffContext(lines) },
        }));
        return;
      }
      if (!readFile) {
        setDiffs((current) => ({
          ...current,
          [key]: { status: "ready", rows: [], message: "后端未提供该文件的差异内容" },
        }));
        return;
      }
      let text: string | null = null;
      try {
        text = await readFile(entry.path);
      } catch {
        text = null;
      }
      if (text === null) {
        setDiffs((current) => ({
          ...current,
          [key]: { status: "ready", rows: [], message: "无法读取该文件的差异内容" },
        }));
        return;
      }
      // Only the current revision is known: show it as an all-add diff, which
      // still tells the user what changed instead of an empty panel.
      const lines = diffLines("", text);
      setDiffs((current) => ({
        ...current,
        [key]: { status: "ready", rows: foldDiffContext(lines) },
      }));
    },
    [readFile],
  );

  const toggleFile = useCallback(
    (entry: ReviewFileEntry) => {
      const key = entry.path;
      setExpanded((current) => {
        const next = !current[key];
        if (next && !diffs[key]) {
          void loadDiff(entry);
        }
        return { ...current, [key]: next };
      });
    },
    [diffs, loadDiff],
  );

  return (
    <section className="lunac-review-tab" data-testid="review-tab">
      <header className="lunac-review-tab__bar">
        {activeTurn ? (
          <button
            type="button"
            className="lunac-review-tab__filter"
            data-testid="review-turn-filter"
            aria-label={`取消第 ${activeTurn.turn} 轮筛选`}
            title="取消轮次筛选"
            onClick={() => setTurnFilter(null)}
          >
            <span className="lunac-review-tab__filter-label">
              {`For Turn · ${selectedSummary || `第 ${activeTurn.turn} 轮`}`}
            </span>
            <span className="lunac-review-tab__filter-clear" aria-hidden="true">
              ×
            </span>
          </button>
        ) : (
          <span className="lunac-review-tab__scope" data-testid="review-scope">
            {`整个会话 · ${files.length} 个文件`}
          </span>
        )}
      </header>

      {files.length === 0 ? (
        <div className="lunac-review-tab__empty" data-testid="review-empty">
          本轮没有修改文件
        </div>
      ) : (
        <ul className="lunac-review-tab__list">
          {files.map((entry) => {
            const open = Boolean(expanded[entry.path]);
            const diff = diffs[entry.path];
            const parent = parentLabel(entry.path);
            return (
              <li key={`${entry.status ?? "M"}:${entry.path}`} className="lunac-review-tab__item">
                <div className="lunac-review-tab__row">
                  <button
                    type="button"
                    className="lunac-review-tab__toggle"
                    aria-expanded={open}
                    aria-label={`展开差异 ${entry.path}`}
                    onClick={() => toggleFile(entry)}
                  >
                    <svg
                      className="lunac-review-tab__chevron"
                      width="10"
                      height="10"
                      viewBox="0 0 24 24"
                      fill="none"
                      stroke="currentColor"
                      strokeWidth="2"
                      strokeLinecap="round"
                      strokeLinejoin="round"
                      aria-hidden="true"
                    >
                      <path d="M9 6l6 6l-6 6" />
                    </svg>
                    <span className="lunac-review-tab__name">{baseName(entry.path)}</span>
                    {parent ? (
                      <span className="lunac-review-tab__parent" title={entry.path}>
                        {parent}
                      </span>
                    ) : null}
                  </button>
                  <span className="lunac-review-tab__stat">
                    {(entry.additions ?? 0) > 0 ? (
                      <span className="lunac-review-tab__add">{`+${entry.additions}`}</span>
                    ) : null}
                    {(entry.deletions ?? 0) > 0 ? (
                      <span className="lunac-review-tab__del">{`-${entry.deletions}`}</span>
                    ) : null}
                  </span>
                  <button
                    type="button"
                    className="lunac-review-tab__open"
                    aria-label={`打开文件 ${entry.path}`}
                    title="在预览中打开"
                    onClick={() => onOpenFile?.(entry.path)}
                  >
                    打开
                  </button>
                </div>
                {open ? (
                  <div className="lunac-review-tab__diff" data-testid="review-diff">
                    {diff?.status === "loading" ? (
                      <div className="lunac-review-tab__notice">正在载入差异…</div>
                    ) : diff?.rows && diff.rows.length > 0 ? (
                      diff.rows.map((row) =>
                        row.kind === "fold" ? (
                          <div
                            key={row.key}
                            className="lunac-review-tab__fold"
                            data-testid="review-fold"
                          >
                            {foldLabel(row.count)}
                          </div>
                        ) : (
                          <div
                            key={row.key}
                            className={`lunac-review-tab__line lunac-review-tab__line--${row.kind}`}
                            data-kind={row.kind}
                          >
                            <span className="lunac-review-tab__sign" aria-hidden="true">
                              {row.kind === "add" ? "+" : row.kind === "del" ? "-" : " "}
                            </span>
                            <span className="lunac-review-tab__text">{row.text}</span>
                          </div>
                        ),
                      )
                    ) : (
                      <div className="lunac-review-tab__notice">
                        {diff?.message ?? "没有可显示的差异"}
                      </div>
                    )}
                  </div>
                ) : null}
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}

/** Groups a flat changed-file list under the turn that produced it. */
export function reviewGroupsFromTurns(
  turns: readonly {
    turn: number;
    summary: string;
    files: readonly ReviewFileEntry[];
  }[],
): ReviewTurnGroup[] {
  return turns
    .filter((turn) => turn.files.length > 0)
    .map((turn) => ({
      turn: turn.turn,
      summary: turn.summary,
      files: turn.files,
    }));
}
