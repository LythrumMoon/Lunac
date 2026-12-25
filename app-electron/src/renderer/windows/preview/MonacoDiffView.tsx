/**
 * Monaco diff view + deterministic line fallback (EM-13).
 *
 * Missing `change_review` snapshots never block preview: the component always
 * falls back to `MonacoFileView` with a subtle info banner.
 */

import { useEffect, useRef, useState } from "react";

import type * as Monaco from "monaco-editor";

import {
  MonacoFileView,
  NO_SNAPSHOT_BANNER,
  loadMonaco,
  type MonacoLoader,
  type MonacoModule,
} from "./MonacoFileView";
import {
  LUNAC_MONACO_THEME,
  applyLunacMonacoTheme,
  subscribeLunacMonacoTheme,
} from "./monacoTheme";

export type DiffLineKind = "same" | "add" | "del";

export interface DiffRow {
  kind: DiffLineKind;
  left?: string;
  right?: string;
  leftNo?: number;
  rightNo?: number;
}

function splitLines(text: string): string[] {
  if (text === "") {
    return [];
  }
  return text.replace(/\r\n/g, "\n").split("\n");
}

/** Line-level LCS diff. Very large inputs degrade to a positional compare. */
export function computeLineDiff(original: string, modified: string): DiffRow[] {
  const left = splitLines(original);
  const right = splitLines(modified);
  if (left.length * right.length > 250_000) {
    const rows: DiffRow[] = [];
    const max = Math.max(left.length, right.length);
    for (let index = 0; index < max; index += 1) {
      const a = left[index];
      const b = right[index];
      if (a === b) {
        rows.push({ kind: "same", left: a, right: b, leftNo: index + 1, rightNo: index + 1 });
      } else {
        if (a !== undefined) {
          rows.push({ kind: "del", left: a, leftNo: index + 1 });
        }
        if (b !== undefined) {
          rows.push({ kind: "add", right: b, rightNo: index + 1 });
        }
      }
    }
    return rows;
  }

  const dp: number[][] = Array.from({ length: left.length + 1 }, () =>
    new Array<number>(right.length + 1).fill(0),
  );
  for (let i = left.length - 1; i >= 0; i -= 1) {
    for (let j = right.length - 1; j >= 0; j -= 1) {
      dp[i][j] = left[i] === right[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1]);
    }
  }

  const rows: DiffRow[] = [];
  let i = 0;
  let j = 0;
  while (i < left.length && j < right.length) {
    if (left[i] === right[j]) {
      rows.push({ kind: "same", left: left[i], right: right[j], leftNo: i + 1, rightNo: j + 1 });
      i += 1;
      j += 1;
    } else if (dp[i + 1][j] >= dp[i][j + 1]) {
      rows.push({ kind: "del", left: left[i], leftNo: i + 1 });
      i += 1;
    } else {
      rows.push({ kind: "add", right: right[j], rightNo: j + 1 });
      j += 1;
    }
  }
  while (i < left.length) {
    rows.push({ kind: "del", left: left[i], leftNo: i + 1 });
    i += 1;
  }
  while (j < right.length) {
    rows.push({ kind: "add", right: right[j], rightNo: j + 1 });
    j += 1;
  }
  return rows;
}

/** Number of contiguous changed regions. */
export function countDiffHunks(rows: readonly DiffRow[]): number {
  let hunks = 0;
  let inside = false;
  for (const row of rows) {
    const changed = row.kind !== "same";
    if (changed && !inside) {
      hunks += 1;
    }
    inside = changed;
  }
  return hunks;
}

/** First line number of every changed region (new side, falling back to old). */
export function diffHunkStartLines(rows: readonly DiffRow[]): number[] {
  const starts: number[] = [];
  let inside = false;
  for (const row of rows) {
    const changed = row.kind !== "same";
    if (changed && !inside) {
      starts.push(row.rightNo ?? row.leftNo ?? 1);
    }
    inside = changed;
  }
  return starts;
}

/** Which hunk contains `line` (0-based); the last hunk at or before it. */
export function hunkIndexForLine(rows: readonly DiffRow[], line: number): number {
  let target = 0;
  diffHunkStartLines(rows).forEach((start, index) => {
    if (start <= line) {
      target = index;
    }
  });
  return target;
}

export interface DiffHunkRange {
  /** 0-based index of the hunk in file order. */
  index: number;
  /** 0-based first row of the changed block. */
  start: number;
  /** 0-based last row of the changed block (inclusive). */
  end: number;
  /** Share of additions inside the block, 0..1. */
  addRatio: number;
}

/**
 * Contiguous changed blocks with their row span. Drives the Trae-style
 * overview ruler: every hunk becomes one marker on the minimap gutter.
 */
export function diffHunkRanges(rows: readonly DiffRow[]): DiffHunkRange[] {
  const ranges: DiffHunkRange[] = [];
  let start = -1;
  let adds = 0;
  let dels = 0;
  const flush = (end: number) => {
    if (start < 0) {
      return;
    }
    const total = adds + dels;
    ranges.push({
      index: ranges.length,
      start,
      end,
      addRatio: total === 0 ? 1 : adds / total,
    });
    start = -1;
    adds = 0;
    dels = 0;
  };
  rows.forEach((row, position) => {
    if (row.kind === "same") {
      flush(position - 1);
      return;
    }
    if (start < 0) {
      start = position;
    }
    if (row.kind === "add") {
      adds += 1;
    } else {
      dels += 1;
    }
  });
  flush(rows.length - 1);
  return ranges;
}

export interface MonacoDiffViewProps {
  path: string;
  original: string;
  modified: string;
  mode?: "edit" | "diff";
  inline?: boolean;
  dirty?: boolean;
  missingSnapshot?: boolean;
  /** Jump to the hunk containing this line (1-based), e.g. from universal search. */
  focusLine?: number;
  banner?: string;
  monacoLoader?: MonacoLoader | null;
  onChange?: (value: string) => void;
  onSave?: (value: string) => void;
  onDiscard?: () => void;
  onModeChange?: (mode: "edit" | "diff") => void;
  onPrevHunk?: () => void;
  onNextHunk?: () => void;
  /** Accept / reject one hunk by index, used by the review bar controls. */
  onAcceptHunk?: (index: number) => void;
  onRejectHunk?: (index: number) => void;
}

export function MonacoDiffView({
  path,
  original,
  modified,
  mode = "diff",
  inline = false,
  dirty = false,
  missingSnapshot = false,
  focusLine,
  banner = NO_SNAPSHOT_BANNER,
  monacoLoader = loadMonaco,
  onChange,
  onSave,
  onDiscard,
  onModeChange,
  onPrevHunk,
  onNextHunk,
  onAcceptHunk,
  onRejectHunk,
}: MonacoDiffViewProps) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const [sideBySide, setSideBySide] = useState(!inline);
  const [hunkIndex, setHunkIndex] = useState(0);
  const [monacoReady, setMonacoReady] = useState(false);
  const rows = computeLineDiff(original, modified);
  const hunks = countDiffHunks(rows);
  const hunkRanges = diffHunkRanges(rows);

  useEffect(() => {
    if (focusLine === undefined) {
      return;
    }
    setHunkIndex(hunkIndexForLine(computeLineDiff(original, modified), focusLine));
  }, [focusLine, original, modified]);

  useEffect(() => {
    if (missingSnapshot || mode !== "diff" || !monacoLoader) {
      return;
    }
    let disposed = false;
    let editor: Monaco.editor.IStandaloneDiffEditor | null = null;
    let originalModel: Monaco.editor.ITextModel | null = null;
    let modifiedModel: Monaco.editor.ITextModel | null = null;
    let unsubscribeTheme: (() => void) | null = null;
    monacoLoader()
      .then((monaco: MonacoModule | null) => {
        if (disposed || !monaco || !hostRef.current) {
          return;
        }
        applyLunacMonacoTheme(monaco);
        unsubscribeTheme = subscribeLunacMonacoTheme(monaco);
        originalModel = monaco.editor.createModel(original, "plaintext");
        modifiedModel = monaco.editor.createModel(modified, "plaintext");
        editor = monaco.editor.createDiffEditor(hostRef.current, {
          readOnly: true,
          renderSideBySide: sideBySide,
          automaticLayout: true,
          smoothScrolling: true,
          minimap: { enabled: false },
          fontSize: 13,
          lineHeight: 20,
          scrollBeyondLastLine: false,
          theme: LUNAC_MONACO_THEME,
          padding: { top: 12, bottom: 12 },
          lineNumbersMinChars: 4,
          renderLineHighlight: "line",
          guides: { indentation: true, bracketPairs: true },
          bracketPairColorization: { enabled: true },
          overviewRulerBorder: false,
        });
        editor.setModel({ original: originalModel, modified: modifiedModel });
        setMonacoReady(true);
      })
      .catch(() => setMonacoReady(false));
    return () => {
      disposed = true;
      unsubscribeTheme?.();
      editor?.dispose();
      originalModel?.dispose();
      modifiedModel?.dispose();
    };
  }, [inline, missingSnapshot, mode, modified, monacoLoader, original, sideBySide]);

  if (missingSnapshot) {
    return (
      <section className="lunac-diff-view" data-missing-snapshot="true">
        <div className="lunac-preview-banner" data-testid="no-snapshot-banner" role="status">
          {banner}
        </div>
        <MonacoFileView
          path={path}
          value={modified}
          dirty={dirty}
          monacoLoader={monacoLoader}
          onChange={onChange}
          onSave={onSave}
          onDiscard={onDiscard}
        />
      </section>
    );
  }

  const goPrev = () => {
    const next = Math.max(0, hunkIndex - 1);
    setHunkIndex(next);
    onPrevHunk?.();
  };
  const goNext = () => {
    const next = Math.min(Math.max(0, hunks - 1), hunkIndex + 1);
    setHunkIndex(next);
    onNextHunk?.();
  };

  return (
    <section className="lunac-diff-view" data-mode={mode} data-inline={sideBySide ? "false" : "true"}>
      <header className="lunac-diff-view__head">
        <span className="lunac-diff-view__path" title={path}>
          {path}
        </span>
        {dirty ? <span className="lunac-diff-view__dirty">未保存</span> : null}
        <span className="lunac-diff-view__spacer" />
        {onModeChange ? (
          <div className="lunac-diff-view__modes" role="group" aria-label="编辑或差异">
            <button
              type="button"
              aria-pressed={mode === "edit"}
              data-active={mode === "edit" ? "true" : "false"}
              onClick={() => onModeChange("edit")}
            >
              编辑
            </button>
            <button
              type="button"
              aria-pressed={mode === "diff"}
              data-active={mode === "diff" ? "true" : "false"}
              onClick={() => onModeChange("diff")}
            >
              差异
            </button>
          </div>
        ) : null}
        {mode === "diff" ? (
          <>
            <button
              type="button"
              className="lunac-diff-view__view-toggle"
              aria-label={sideBySide ? "切换行内视图" : "切换并排视图"}
              onClick={() => setSideBySide((value) => !value)}
            >
              {sideBySide ? "并排" : "行内"}
            </button>
            <button
              type="button"
              className="lunac-diff-view__hunk"
              aria-label="上一处"
              disabled={hunkIndex === 0}
              onClick={goPrev}
            >
              上一处
            </button>
            <span className="lunac-diff-view__hunk-label">
              {hunks === 0 ? "0 / 0" : `${hunkIndex + 1} / ${hunks}`}
            </span>
            <button
              type="button"
              className="lunac-diff-view__hunk"
              aria-label="下一处"
              disabled={hunks === 0 || hunkIndex >= hunks - 1}
              onClick={goNext}
            >
              下一处
            </button>
            {onAcceptHunk ? (
              <button
                type="button"
                className="lunac-diff-view__hunk lunac-diff-view__hunk--accept"
                aria-label="接受当前改动"
                title="接受当前改动"
                disabled={hunks === 0}
                onClick={() => onAcceptHunk(hunkIndex)}
              >
                接受
              </button>
            ) : null}
            {onRejectHunk ? (
              <button
                type="button"
                className="lunac-diff-view__hunk lunac-diff-view__hunk--reject"
                aria-label="拒绝当前改动"
                title="拒绝当前改动"
                disabled={hunks === 0}
                onClick={() => onRejectHunk(hunkIndex)}
              >
                拒绝
              </button>
            ) : null}
          </>
        ) : null}
        {dirty && onSave ? (
          <button type="button" className="lunac-diff-view__save" onClick={() => onSave(modified)}>
            保存
          </button>
        ) : null}
        {dirty && onDiscard ? (
          <button type="button" className="lunac-diff-view__discard" onClick={onDiscard}>
            放弃
          </button>
        ) : null}
      </header>

      {mode === "edit" ? (
        <MonacoFileView
          path={path}
          value={modified}
          dirty={dirty}
          monacoLoader={monacoLoader}
          showHeader={false}
          onChange={onChange}
          onSave={onSave}
          onDiscard={onDiscard}
        />
      ) : (
        <div className="lunac-diff-view__body">
          {/* Trae-style overview ruler: one green/red marker per hunk, sized by
              its share of the file, clickable to jump straight to it. */}
          <div
            className="lunac-diff-view__overview"
            data-testid="diff-overview"
            role="group"
            aria-label="改动概览"
          >
            {hunkRanges.map((range) => {
              const total = Math.max(1, rows.length);
              const top = (range.start / total) * 100;
              const height = Math.max(1.2, ((range.end - range.start + 1) / total) * 100);
              return (
                <button
                  key={range.index}
                  type="button"
                  className="lunac-diff-view__marker"
                  data-hunk-kind={range.addRatio >= 0.5 ? "add" : "del"}
                  data-kind="hunk"
                  data-active={range.index === hunkIndex ? "true" : "false"}
                  style={{ top: `${top}%`, height: `${height}%` }}
                  aria-label={`第 ${range.index + 1} 处改动`}
                  title={`第 ${range.index + 1} 处改动`}
                  onClick={() => {
                    setHunkIndex(range.index);
                    onNextHunk?.();
                  }}
                />
              );
            })}
          </div>
          <div
            ref={hostRef}
            className="lunac-diff-view__monaco"
            data-testid="monaco-diff-host"
            hidden={!monacoReady || !monacoLoader}
          />
          {!monacoReady || !monacoLoader ? (
            <div
              className="lunac-diff-view__fallback"
              data-testid="diff-fallback"
              data-layout={sideBySide ? "split" : "inline"}
            >
              {rows.map((row, index) => (
                <div
                  key={index}
                  className="lunac-diff-view__row"
                  data-kind={row.kind}
                  data-layout={sideBySide ? "split" : "inline"}
                >
                  {sideBySide ? (
                    <>
                      <span className="lunac-diff-view__left">{row.left ?? ""}</span>
                      <span className="lunac-diff-view__right">{row.right ?? ""}</span>
                    </>
                  ) : (
                    <>
                      <span className="lunac-diff-view__prefix">
                        {row.kind === "add" ? "+" : row.kind === "del" ? "-" : " "}
                      </span>
                      <span className="lunac-diff-view__line">{row.right ?? row.left ?? ""}</span>
                    </>
                  )}
                </div>
              ))}
            </div>
          ) : null}
        </div>
      )}
    </section>
  );
}
