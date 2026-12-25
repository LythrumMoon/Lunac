/**
 * Workspace path bar for the preview workspace.
 *
 * Replaces the read-only path line that used to sit above a text file: the
 * field is editable (type an absolute path or one relative to the workspace
 * root and press Enter to open it) and doubles as a workspace file search box
 * with an eight-row adaptive dropdown. Only files are ever listed -- a
 * directory in the result set would be a dead end in a file preview.
 */

import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { formatFileSize } from "./TextFilePreview";

/** One searchable workspace file (never a directory). */
export interface WorkspaceFileEntry {
  name: string;
  path: string;
  size: number;
}

export interface WorkspacePathBarProps {
  /** Full path of the file currently open in the preview. */
  path: string;
  /** Workspace root used to resolve relative inputs and shorten result paths. */
  workspaceRoot?: string;
  /** Enter pressed on the field: open this raw value (absolute or relative). */
  onOpenPath?: (path: string) => void;
  /** Debounced query; resolves with files only, already ranked. */
  onSearchWorkspaceFiles?: (query: string) => Promise<WorkspaceFileEntry[]>;
  /** Subtle size chip pinned inside the input (`94 KB`). Display only. */
  fileSize?: string;
  /** Single-row action: reload the preview. Hidden when omitted. */
  onReload?: () => void;
  /** Single-row action: reveal in the OS folder. Hidden when omitted. */
  onRevealInFolder?: () => void;
  /** Disables both icon actions (e.g. no file resolved yet). */
  actionDisabled?: boolean;
  className?: string;
}

/** Inline refresh glyph for the single-row 重新载入 action. */
function ReloadGlyph() {
  return (
    <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true" focusable="false">
      <path
        d="M13 8a5 5 0 1 1-1.5-3.54"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.4"
        strokeLinecap="round"
      />
      <path
        d="M13 2.6V5.4h-2.8"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.4"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

/** Inline folder glyph for the single-row 在文件夹中显示 action. */
function RevealGlyph() {
  return (
    <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true" focusable="false">
      <path
        d="M2 4.4A1.4 1.4 0 0 1 3.4 3h2.3l1.3 1.4h4.6A1.4 1.4 0 0 1 13 5.8v5.8A1.4 1.4 0 0 1 11.6 13h-8A1.4 1.4 0 0 1 2 11.6V4.4Z"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.4"
        strokeLinejoin="round"
      />
      <path
        d="M8 10.6V7.2m0 0L6.6 8.6M8 7.2l1.4 1.4"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.4"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

/** How many rows the dropdown shows before it starts scrolling. */
const VISIBLE_ROWS = 8;
/** Typing debounce for the workspace scan. */
const SEARCH_DEBOUNCE_MS = 120;

/** Exposed for the tests: the dropdown caps at this many visible rows. */
export const WORKSPACE_PATH_VISIBLE_ROWS = VISIBLE_ROWS;

function toPosix(path: string): string {
  return (path ?? "").replace(/\\/g, "/");
}

/** Directories the workspace scan never descends into. */
const SKIP_DIRECTORIES = new Set([".git", "node_modules", "target", "dist"]);
/** Hard ceiling on visited entries so a huge repo cannot stall the UI. */
export const WORKSPACE_SCAN_LIMIT = 1500;

export interface WorkspaceDirectoryEntryLike {
  name: string;
  path: string;
  isDir: boolean;
  size?: number;
}

/**
 * Bounded breadth-first scan of the workspace root. Only files are collected
 * (`isDir === false`): a directory row in a file preview is a dead end.
 */
export async function collectWorkspaceFiles(
  root: string,
  loadDirectory: (path: string) => Promise<WorkspaceDirectoryEntryLike[]>,
  limit = WORKSPACE_SCAN_LIMIT,
): Promise<WorkspaceFileEntry[]> {
  const start = (root ?? "").trim();
  if (!start) {
    return [];
  }
  const files: WorkspaceFileEntry[] = [];
  const queue: string[] = [start];
  const seen = new Set<string>([toPosix(start).toLowerCase()]);
  let visited = 0;
  while (queue.length > 0 && visited < limit) {
    const current = queue.shift() as string;
    let entries: WorkspaceDirectoryEntryLike[];
    try {
      entries = await loadDirectory(current);
    } catch {
      // A single unreadable directory must not abort the whole scan.
      continue;
    }
    for (const entry of entries ?? []) {
      if (visited >= limit) {
        break;
      }
      visited += 1;
      if (entry.isDir) {
        const key = toPosix(entry.path).toLowerCase();
        if (SKIP_DIRECTORIES.has(entry.name) || seen.has(key)) {
          continue;
        }
        seen.add(key);
        queue.push(entry.path);
        continue;
      }
      const path = toPosix(entry.path);
      files.push({
        name: entry.name || path.slice(path.lastIndexOf("/") + 1),
        path: entry.path,
        size: typeof entry.size === "number" && Number.isFinite(entry.size) ? entry.size : 0,
      });
    }
  }
  return files;
}

/**
 * Substring match on file name or relative path, ordered by how tight the file
 * name match is. An empty query returns the shortest names first.
 */
export function rankWorkspaceFiles(
  files: readonly WorkspaceFileEntry[],
  query: string,
  workspaceRoot?: string,
  limit = 60,
): WorkspaceFileEntry[] {
  const needle = (query ?? "").trim().toLowerCase();
  const scored: { entry: WorkspaceFileEntry; score: number; name: string }[] = [];
  for (const entry of files) {
    const name = entry.name.toLowerCase();
    const relative = relativeToWorkspace(entry.path, workspaceRoot).toLowerCase();
    let score: number;
    if (!needle) {
      score = 3;
    } else if (name === needle) {
      score = 0;
    } else if (name.startsWith(needle)) {
      score = 1;
    } else if (name.includes(needle)) {
      score = 2;
    } else if (relative.includes(needle)) {
      score = 3;
    } else {
      continue;
    }
    scored.push({ entry, score, name });
  }
  scored.sort((a, b) => {
    if (a.score !== b.score) {
      return a.score - b.score;
    }
    if (a.name.length !== b.name.length) {
      return a.name.length - b.name.length;
    }
    return a.name < b.name ? -1 : a.name > b.name ? 1 : 0;
  });
  return scored.slice(0, limit).map((row) => row.entry);
}

/** Path relative to the workspace root when it lives inside it. */
export function relativeToWorkspace(path: string, workspaceRoot?: string): string {
  const target = toPosix(path);
  const root = toPosix(workspaceRoot ?? "").replace(/\/+$/, "");
  if (!root) {
    return target;
  }
  if (target.toLowerCase() === root.toLowerCase()) {
    return "";
  }
  if (target.toLowerCase().startsWith(`${root.toLowerCase()}/`)) {
    return target.slice(root.length + 1);
  }
  return target;
}

export function WorkspacePathBar({
  path,
  workspaceRoot,
  onOpenPath,
  onSearchWorkspaceFiles,
  fileSize,
  onReload,
  onRevealInFolder,
  actionDisabled,
  className,
}: WorkspacePathBarProps) {
  const [value, setValue] = useState(path);
  const [focused, setFocused] = useState(false);
  const [results, setResults] = useState<WorkspaceFileEntry[]>([]);
  const [activeIndex, setActiveIndex] = useState(0);
  const [loading, setLoading] = useState(false);
  const requestId = useRef(0);
  /** Cleared on the first keystroke after a pick, so the dropdown stays shut. */
  const [collapsed, setCollapsed] = useState(true);
  /**
   * Callers pass inline arrows; holding it in a ref keeps the debounce effect
   * from re-firing (and re-scanning the workspace) on every parent render.
   */
  const searchRef = useRef(onSearchWorkspaceFiles);
  searchRef.current = onSearchWorkspaceFiles;

  // Follow the active tab: a new file resets the field to its real path.
  useEffect(() => {
    setValue(path);
    setResults([]);
    setActiveIndex(0);
    setCollapsed(true);
  }, [path]);

  // Abandon in-flight scans once the bar loses focus.
  useEffect(() => {
    if (!focused) {
      requestId.current += 1;
      setLoading(false);
    }
  }, [focused]);

  const query = useMemo(() => value.trim(), [value]);
  const rootPrefix = useMemo(
    () => toPosix(workspaceRoot ?? "").replace(/\/+$/, ""),
    [workspaceRoot],
  );
  const dropdownOpen = focused && !collapsed && Boolean(onSearchWorkspaceFiles);

  useEffect(() => {
    const search = searchRef.current;
    if (!focused || collapsed || !search) {
      return;
    }
    const id = requestId.current + 1;
    requestId.current = id;
    setLoading(true);
    const timer = setTimeout(
      () => {
        void search(query)
          .then((found) => {
            if (requestId.current !== id) {
              return;
            }
            setResults(found);
            setActiveIndex(0);
          })
          .catch(() => {
            if (requestId.current === id) {
              setResults([]);
            }
          })
          .finally(() => {
            if (requestId.current === id) {
              setLoading(false);
            }
          });
      },
      query ? SEARCH_DEBOUNCE_MS : 0,
    );
    return () => clearTimeout(timer);
  }, [focused, collapsed, query]);

  const pick = useCallback(
    (entry: WorkspaceFileEntry) => {
      requestId.current += 1;
      setCollapsed(true);
      setValue(entry.path);
      setResults([]);
      setActiveIndex(0);
      onOpenPath?.(entry.path);
    },
    [onOpenPath],
  );

  const commit = () => {
    const raw = value.trim();
    if (!raw) {
      return;
    }
    // A highlighted row wins over the raw text so Enter always does the
    // obvious thing while the dropdown is open.
    if (dropdownOpen && results.length > 0) {
      const hit = results[Math.min(activeIndex, results.length - 1)];
      if (hit) {
        pick(hit);
        return;
      }
    }
    setCollapsed(true);
    onOpenPath?.(raw);
  };

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "Enter") {
      event.preventDefault();
      commit();
      return;
    }
    if (event.key === "Escape") {
      event.preventDefault();
      setCollapsed(true);
      setValue(path);
      setResults([]);
      setFocused(false);
      return;
    }
    if (!dropdownOpen || results.length === 0) {
      return;
    }
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setActiveIndex((index) => (index + 1) % results.length);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      setActiveIndex((index) => (index - 1 + results.length) % results.length);
    }
  };

  return (
    <div
      className={
        className ? `lunac-preview-path-bar ${className}` : "lunac-preview-path-bar"
      }
      data-testid="preview-path-bar"
      data-open={dropdownOpen ? "true" : "false"}
    >
      <div
        className="lunac-preview-path-bar__field"
        data-has-size={fileSize ? "true" : "false"}
      >
        <input
          className="lunac-preview-path-bar__input"
          data-testid="preview-path-input"
          type="text"
          value={value}
          spellCheck={false}
          autoComplete="off"
          readOnly={!onOpenPath}
          placeholder="输入路径或搜索工作区文件…"
          aria-label="路径与工作区文件搜索"
          title={path}
          onChange={(event) => {
            setCollapsed(false);
            setValue(event.target.value);
            setActiveIndex(0);
          }}
          onFocus={() => {
            setFocused(true);
            setCollapsed(false);
          }}
          onBlur={() => {
            setFocused(false);
            setCollapsed(true);
          }}
          onKeyDown={onKeyDown}
        />
        {fileSize ? (
          <span
            className="lunac-preview-path-bar__size"
            data-testid="text-file-preview-size"
          >
            {fileSize}
          </span>
        ) : null}
      </div>
      {onReload ? (
        <button
          type="button"
          className="lunac-preview-path-bar__action"
          data-testid="preview-path-reload"
          title="重新载入"
          aria-label="重新载入"
          disabled={actionDisabled}
          onClick={onReload}
        >
          <ReloadGlyph />
        </button>
      ) : null}
      {onRevealInFolder ? (
        <button
          type="button"
          className="lunac-preview-path-bar__action"
          data-testid="preview-path-reveal"
          title="在文件夹中显示"
          aria-label="在文件夹中显示"
          disabled={actionDisabled}
          onClick={onRevealInFolder}
        >
          <RevealGlyph />
        </button>
      ) : null}
      {dropdownOpen ? (
        <div
          className="lunac-preview-path-dropdown"
          data-testid="preview-path-dropdown"
          role="listbox"
          aria-label="工作区文件"
          data-loading={loading ? "true" : "false"}
          style={{ maxHeight: `calc(var(--lunac-path-row-height) * ${VISIBLE_ROWS})` }}
        >
          {results.length === 0 ? (
            <div className="lunac-preview-path-dropdown__empty">
              {loading ? "正在搜索工作区文件…" : "没有匹配的文件"}
            </div>
          ) : (
            results.map((entry, index) => {
              const relative = relativeToWorkspace(entry.path, workspaceRoot);
              const short = rootPrefix && relative === toPosix(entry.path)
                ? entry.path
                : relative || entry.path;
              return (
                <button
                  key={entry.path}
                  type="button"
                  role="option"
                  aria-selected={index === activeIndex}
                  className="lunac-preview-path-item"
                  data-testid="preview-path-item"
                  data-active={index === activeIndex ? "true" : "false"}
                  onMouseDown={(event) => {
                    // Keep focus so blur never races the click.
                    event.preventDefault();
                  }}
                  onClick={() => pick(entry)}
                  onMouseEnter={() => setActiveIndex(index)}
                >
                  <span className="lunac-preview-path-item__name">{entry.name}</span>
                  <span className="lunac-preview-path-item__path">{short}</span>
                  <span className="lunac-preview-path-item__size">
                    {formatFileSize(entry.size)}
                  </span>
                </button>
              );
            })
          )}
        </div>
      ) : null}
    </div>
  );
}
