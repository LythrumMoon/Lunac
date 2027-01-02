/**
 * 修复 2.1-B + Slice F3：预览工作区 `Review` 标签页。
 *
 * 顶部是当前轮次筛选胶囊（`For Turn · <轮次摘要> ×`），下方列出该轮（或当前
 * 会话）的全部修改文件；每个文件可展开/折叠，展开后内联渲染 IDE 风格 Unified
 * Diff（红删绿增 + 旧/新双行号 + 折叠未改动上下文 + `↑/↓` hunk 跳转）。
 *
 * F3 的关键修正：`change_review` 只带计数、没有逐行内容时，**不再**把「读到的
 * 当前文件」当成 `original = ""` 去做整份文件全绿对比；改为向后端
 * `GET /api/workspace/diff` 要真实基线（git HEAD / 检查点快照）与实际内容的差异。
 * 拿不到真实差异就明确说「没有可显示的差异」，绝不伪造。
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { daemonGetJson } from "../../api/daemonBridge";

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
  /** F3: 1-based line of the first change in `modified` (精准行跳转目标). */
  firstChangedLine?: number;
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
  /**
   * Reads one file's current text. Kept for API compatibility only: F3 never
   * diffs a file against `""` any more (that produced an all-green "diff").
   */
  readFile?: (path: string) => Promise<string | null>;
  /** Opens a file in its own preview tab, optionally at a 1-based line. */
  onOpenFile?: (path: string, line?: number) => void;
  /** Nonce that resets the turn filter (the `Review` card button bumps it). */
  requestNonce?: number;
  /** Workspace root, forwarded to `/api/workspace/diff`. */
  workspaceRoot?: string;
  /** Session id, forwarded to `/api/workspace/diff` (checkpoint baseline). */
  sessionId?: string;
  /**
   * F3：聊天卡片 / 会话树点某个文件时，Review 面板展开并高亮到这个文件的
   * `firstChangedLine`（或显式给出的行）。
   */
  focusRequest?: { path: string; line?: number; nonce?: number } | null;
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

/**
 * F3：每处改动的起始行在 `rows` 里的下标（`↑ / ↓` 与「精准行」定位都用它）。
 * 连续的 add / del 视为同一处改动。
 */
export function hunkStarts(rows: readonly DiffRow[]): number[] {
  const starts: number[] = [];
  let insideChange = false;
  rows.forEach((row, index) => {
    if (row.kind === "add" || row.kind === "del") {
      if (!insideChange) {
        starts.push(index);
      }
      insideChange = true;
      return;
    }
    insideChange = false;
  });
  return starts;
}

/** `modified` 侧的第一条改动行（1-based）；没有改动返回 0。 */
export function firstChangedLineOf(rows: readonly DiffRow[]): number {
  let nextNew = 1;
  for (const row of rows) {
    if (row.kind === "ctx" || row.kind === "fold") {
      if (row.kind === "ctx" && row.newLine !== undefined) {
        nextNew = row.newLine + 1;
      }
      continue;
    }
    if (row.kind === "add") {
      return row.newLine ?? nextNew;
    }
    // 删除行本身不在 `modified` 里：改动发生在它插入的位置。
    return nextNew;
  }
  return 0;
}

/** `{ header, lines }[]` → 扁平的逐行列表。 */
function flattenHunks(hunks: readonly ReviewHunk[]): ReviewDiffLine[] {
  return hunks.flatMap((hunk) => hunk.lines ?? []);
}

/** `/api/workspace/diff` 响应里本组件关心的最小形状。 */
interface WorkspaceDiffPayload {
  ok?: boolean;
  error?: string;
  status?: string;
  original?: string;
  modified?: string;
  additions?: number;
  deletions?: number;
  firstChangedLine?: number;
  hunks?: Array<{ header?: string; lines?: ReviewDiffLine[] }>;
}

interface FileDiffState {
  status: "idle" | "loading" | "ready";
  rows: DiffRow[];
  message?: string;
  /** F3：后端算出的第一条改动行；没有真实差异时为 0。 */
  firstChangedLine?: number;
  additions?: number;
  deletions?: number;
  /** F3：差异基线来源（`baseline` / `none` / `local`）。 */
  source?: string;
}

function baseName(path: string): string {
  const parts = path.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts.length > 0 ? parts[parts.length - 1] : path;
}

function parentLabel(path: string): string {
  const parts = path.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts.length > 1 ? parts.slice(0, -1).join("/") : "";
}

/** Status letter shown next to the file name (`A` 新增 / `M` 修改 / `D` 删除). */
function statusLetter(entry: ReviewFileEntry): string {
  const value = (entry.status ?? "").toUpperCase();
  if (value === "A" || value === "M" || value === "D") {
    return value;
  }
  return "";
}

export function ReviewTab({
  groups,
  sessionFiles,
  onOpenFile,
  requestNonce = 0,
  workspaceRoot,
  sessionId,
  focusRequest,
}: ReviewTabProps) {
  const turns = useMemo(
    () => groups.filter((group) => group.files.length > 0),
    [groups],
  );
  const [turnFilter, setTurnFilter] = useState<number | null>(null);
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const [diffs, setDiffs] = useState<Record<string, FileDiffState>>({});
  /** 每个文件当前定位到的改动序号（`↑ / ↓` 与精准行跳转共用）。 */
  const [hunkCursor, setHunkCursor] = useState<Record<string, number>>({});
  /** 高亮的目标行（1-based，`modified` 侧）。 */
  const [focusLine, setFocusLine] = useState<Record<string, number>>({});
  const rowRefs = useRef<Record<string, Record<number, HTMLElement | null>>>({});
  /** 每个文件差异列表自己的滚动容器（**只滚它自己**，绝不 `scrollIntoView`）。 */
  const linesRef = useRef<Record<string, HTMLDivElement | null>>({});
  const focusNonceRef = useRef(0);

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

      // 1. 后端已经给了 hunk ⇒ 直接用（最精确）。
      if (entry.hunks && entry.hunks.length > 0) {
        const lines = flattenHunks(entry.hunks);
        const rows = foldDiffContext(lines);
        setDiffs((current) => ({
          ...current,
          [key]: {
            status: "ready",
            rows,
            firstChangedLine: entry.firstChangedLine ?? firstChangedLineOf(rows),
            source: "hunks",
          },
        }));
        return;
      }

      // 2. 后端给了 original + modified ⇒ 本地 LCS 算精确差异。
      if (typeof entry.original === "string" && typeof entry.modified === "string") {
        const rows = foldDiffContext(diffLines(entry.original, entry.modified));
        setDiffs((current) => ({
          ...current,
          [key]: {
            status: "ready",
            rows,
            firstChangedLine: entry.firstChangedLine ?? firstChangedLineOf(rows),
            source: "local",
          },
        }));
        return;
      }

      // 3. F3：向后端要真实基线差异（git HEAD / 检查点快照 → 当前磁盘内容）。
      //    绝不退化成「拿当前文件当全绿新增」。
      try {
        const params = new URLSearchParams({ path: entry.path });
        if (workspaceRoot) {
          params.set("workspace", workspaceRoot);
        }
        if (sessionId) {
          params.set("sessionId", sessionId);
        }
        const payload = await daemonGetJson<WorkspaceDiffPayload>(
          `/api/workspace/diff?${params.toString()}`,
        );
        if (!payload || payload.ok === false) {
          setDiffs((current) => ({
            ...current,
            [key]: {
              status: "ready",
              rows: [],
              message: payload?.error ?? "后端未提供该文件的真实差异",
            },
          }));
          return;
        }
        const backendHunks = payload.hunks ?? [];
        const lines = backendHunks.length > 0
          ? backendHunks.flatMap((hunk) => hunk.lines ?? [])
          : diffLines(payload.original ?? "", payload.modified ?? "");
        const rows = foldDiffContext(lines);
        setDiffs((current) => ({
          ...current,
          [key]: {
            status: "ready",
            rows,
            firstChangedLine:
              payload.firstChangedLine ?? entry.firstChangedLine ?? firstChangedLineOf(rows),
            additions: payload.additions,
            deletions: payload.deletions,
            source: "baseline",
            message: rows.length === 0 ? "该文件相对基线没有改动" : undefined,
          },
        }));
      } catch (error) {
        const reason = error instanceof Error ? error.message : String(error ?? "");
        setDiffs((current) => ({
          ...current,
          [key]: {
            status: "ready",
            rows: [],
            message: reason ? `无法获取真实差异：${reason}` : "无法获取真实差异",
          },
        }));
      }
    },
    [workspaceRoot, sessionId],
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

  /** 展开并定位到某个文件的第 `line` 行（精准行跳转）。 */
  const focusFile = useCallback(
    (path: string, line?: number) => {
      const entry =
        files.find((candidate) => candidate.path === path) ??
        turns.flatMap((group) => group.files).find((candidate) => candidate.path === path);
      if (!entry) {
        return;
      }
      setExpanded((current) => ({ ...current, [entry.path]: true }));
      if (!diffs[entry.path]) {
        void loadDiff(entry);
      }
      if (line !== undefined && line > 0) {
        setFocusLine((current) => ({ ...current, [entry.path]: line }));
      }
    },
    [diffs, files, loadDiff, turns],
  );

  // 聊天卡片 / 会话树发来的「打开这个文件的这一行」请求。
  useEffect(() => {
    const nonce = focusRequest?.nonce ?? 0;
    if (!focusRequest?.path || nonce <= focusNonceRef.current) {
      return;
    }
    focusNonceRef.current = nonce;
    focusFile(focusRequest.path, focusRequest.line);
  }, [focusRequest?.nonce, focusRequest?.path, focusRequest?.line, focusFile]);

  /**
   * 把某个文件的第 `index` 行滚进视野（hunk 跳转 / 精准行共用）。
   *
   * 只用差异列表自己的 `scrollTop` 做矩形算术（与 `WorkspaceTree` / `ChatStream`
   * 同口径）：`scrollIntoView` 会把祖先列表一起滚走，项目的视觉门禁明令禁用。
   */
  const scrollToRow = useCallback((path: string, index: number) => {
    const container = linesRef.current[path];
    const node = rowRefs.current[path]?.[index];
    if (!container || !node) {
      return;
    }
    const containerRect = container.getBoundingClientRect();
    const nodeRect = node.getBoundingClientRect();
    const offsetInScroller = nodeRect.top - containerRect.top + container.scrollTop;
    const desired = Math.max(
      0,
      offsetInScroller - container.clientHeight / 2 + node.offsetHeight / 2,
    );
    if (typeof container.scrollTo === "function") {
      container.scrollTo({ top: desired, behavior: "smooth" });
    } else {
      container.scrollTop = desired;
    }
  }, []);

  const jumpHunk = useCallback(
    (entry: ReviewFileEntry, delta: number) => {
      const rows = diffs[entry.path]?.rows ?? [];
      const starts = hunkStarts(rows);
      if (starts.length === 0) {
        return;
      }
      const current = hunkCursor[entry.path] ?? 0;
      const next = (current + delta + starts.length) % starts.length;
      setHunkCursor((state) => ({ ...state, [entry.path]: next }));
      scrollToRow(entry.path, starts[next]);
    },
    [diffs, hunkCursor, scrollToRow],
  );

  /** `在编辑器打开精准行`：把文件连同第一条改动行交给宿主的文件打开通道。 */
  const openAtChange = useCallback(
    (entry: ReviewFileEntry, line?: number) => {
      const target = line ?? focusLine[entry.path] ?? diffs[entry.path]?.firstChangedLine;
      onOpenFile?.(entry.path, target && target > 0 ? target : undefined);
    },
    [diffs, focusLine, onOpenFile],
  );

  // 类 Trae 文件审阅分区：明确区分「删除文件（红区）」与「新增/修改文件（绿区）」汇总计数。
  const auditSummary = useMemo(() => {
    let deleted = 0;
    let changed = 0;
    let totalAdd = 0;
    let totalDel = 0;
    for (const entry of files) {
      const letter = statusLetter(entry);
      if (letter === "D") {
        deleted += 1;
      } else {
        changed += 1;
      }
      const d = diffs[entry.path];
      totalAdd += d?.additions ?? entry.additions ?? 0;
      totalDel += d?.deletions ?? entry.deletions ?? 0;
    }
    return { deleted, changed, totalAdd, totalDel };
  }, [files, diffs]);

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
        {files.length > 0 ? (
          <span
            className="lunac-review-tab__audit-pills"
            data-testid="review-audit-summary"
            style={{ display: "inline-flex", alignItems: "center", gap: 6, marginLeft: "auto", fontSize: 11 }}
          >
            {auditSummary.changed > 0 ? (
              <span
                className="lunac-review-tab__add"
                style={{
                  padding: "1px 6px",
                  borderRadius: 6,
                  background: "color-mix(in srgb, var(--lunac-success, var(--lunac-accent)) 14%, transparent)",
                }}
              >
                {`变更 ${auditSummary.changed} (+${auditSummary.totalAdd})`}
              </span>
            ) : null}
            {auditSummary.deleted > 0 || auditSummary.totalDel > 0 ? (
              <span
                className="lunac-review-tab__del"
                style={{
                  padding: "1px 6px",
                  borderRadius: 6,
                  background: "color-mix(in srgb, var(--lunac-danger) 14%, transparent)",
                }}
              >
                {auditSummary.deleted > 0
                  ? `删除 ${auditSummary.deleted} (-${auditSummary.totalDel})`
                  : `删行 -${auditSummary.totalDel}`}
              </span>
            ) : null}
          </span>
        ) : null}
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
            const letter = statusLetter(entry);
            const rows = diff?.rows ?? [];
            const starts = hunkStarts(rows);
            const cursor = hunkCursor[entry.path] ?? 0;
            const target = focusLine[entry.path] ?? diff?.firstChangedLine ?? 0;
            const additions = diff?.additions ?? entry.additions;
            const deletions = diff?.deletions ?? entry.deletions;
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
                  {letter ? (
                    <span
                      className="lunac-review-tab__badge"
                      data-status={letter}
                      data-testid="review-status-badge"
                    >
                      {letter}
                    </span>
                  ) : null}
                  <span className="lunac-review-tab__stat">
                    {(additions ?? 0) > 0 ? (
                      <span className="lunac-review-tab__add">{`+${additions}`}</span>
                    ) : null}
                    {(deletions ?? 0) > 0 ? (
                      <span className="lunac-review-tab__del">{`-${deletions}`}</span>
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
                    ) : rows.length > 0 ? (
                      <>
                        <div className="lunac-review-tab__diffbar" data-testid="review-diffbar">
                          <span className="lunac-review-tab__diffstat">
                            {(additions ?? 0) > 0 ? (
                              <span className="lunac-review-tab__add">{`+${additions}`}</span>
                            ) : null}
                            {(deletions ?? 0) > 0 ? (
                              <span className="lunac-review-tab__del">{`-${deletions}`}</span>
                            ) : null}
                          </span>
                          <span className="lunac-review-tab__hunknav">
                            <button
                              type="button"
                              className="lunac-review-tab__hunkbtn"
                              data-testid="review-hunk-prev"
                              aria-label="上一处改动"
                              title="上一处改动"
                              disabled={starts.length === 0}
                              onClick={() => jumpHunk(entry, -1)}
                            >
                              <svg
                                width="12"
                                height="12"
                                viewBox="0 0 24 24"
                                fill="none"
                                stroke="currentColor"
                                strokeWidth="2"
                                strokeLinecap="round"
                                strokeLinejoin="round"
                                aria-hidden="true"
                              >
                                <path d="M12 19V5M5 12l7-7 7 7" />
                              </svg>
                            </button>
                            <span className="lunac-review-tab__hunkcount" data-testid="review-hunk-count">
                              {`${starts.length === 0 ? 0 : cursor + 1}/${starts.length}`}
                            </span>
                            <button
                              type="button"
                              className="lunac-review-tab__hunkbtn"
                              data-testid="review-hunk-next"
                              aria-label="下一处改动"
                              title="下一处改动"
                              disabled={starts.length === 0}
                              onClick={() => jumpHunk(entry, 1)}
                            >
                              <svg
                                width="12"
                                height="12"
                                viewBox="0 0 24 24"
                                fill="none"
                                stroke="currentColor"
                                strokeWidth="2"
                                strokeLinecap="round"
                                strokeLinejoin="round"
                                aria-hidden="true"
                              >
                                <path d="M12 5v14M5 12l7 7 7-7" />
                              </svg>
                            </button>
                          </span>
                          <button
                            type="button"
                            className="lunac-review-tab__precise"
                            data-testid="review-open-precise"
                            aria-label={`在编辑器打开精准行 ${target}`}
                            title={target > 0 ? `在编辑器打开第 ${target} 行` : "在编辑器打开"}
                            onClick={() => openAtChange(entry, target)}
                          >
                            {target > 0 ? `在编辑器打开第 ${target} 行` : "在编辑器打开"}
                          </button>
                        </div>
                        <div
                          className="lunac-review-tab__lines"
                          data-testid="review-lines"
                          ref={(node) => {
                            linesRef.current[entry.path] = node;
                          }}
                        >
                          {rows.map((row, index) =>
                            row.kind === "fold" ? (
                              <div
                                key={row.key}
                                className="lunac-review-tab__fold"
                                data-testid="review-fold"
                                ref={(node) => {
                                  rowRefs.current[entry.path] = {
                                    ...(rowRefs.current[entry.path] ?? {}),
                                    [index]: node,
                                  };
                                }}
                              >
                                {foldLabel(row.count)}
                              </div>
                            ) : (
                              <div
                                key={row.key}
                                className={`lunac-review-tab__line lunac-review-tab__line--${row.kind}`}
                                data-kind={row.kind}
                                data-focus={
                                  row.newLine !== undefined &&
                                  target > 0 &&
                                  row.newLine === target
                                    ? "true"
                                    : undefined
                                }
                                ref={(node) => {
                                  rowRefs.current[entry.path] = {
                                    ...(rowRefs.current[entry.path] ?? {}),
                                    [index]: node,
                                  };
                                }}
                              >
                                <span className="lunac-review-tab__num" aria-hidden="true">
                                  {row.oldLine ?? ""}
                                </span>
                                <span className="lunac-review-tab__num" aria-hidden="true">
                                  {row.newLine ?? ""}
                                </span>
                                <span className="lunac-review-tab__sign" aria-hidden="true">
                                  {row.kind === "add" ? "+" : row.kind === "del" ? "-" : " "}
                                </span>
                                <span className="lunac-review-tab__text">{row.text}</span>
                              </div>
                            ),
                          )}
                        </div>
                      </>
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
