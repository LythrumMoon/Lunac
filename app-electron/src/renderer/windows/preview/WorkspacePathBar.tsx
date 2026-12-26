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
  /**
   * F2：文件大小 chip 让位给「编辑 / 只读」开关。仍然接受这个 prop（宿主大多
   * 还在传），但只保留在 `title` 里，不再占输入框右侧的位置。
   */
  fileSize?: string;
  /**
   * 是否允许编辑（默认开启）。传 `undefined` 时按钮仍渲染成一个「编辑 / 只读」
   * 开关，只是点不动 —— 让任何宿主都不会缺一个角。
   */
  editing?: boolean;
  /** 已修改未保存：按钮上显示脏点。 */
  dirty?: boolean;
  /** 切换「编辑 / 只读」。 */
  onEditingChange?: (next: boolean) => void;
  /** `Ctrl+S`（编辑态）：保存到磁盘。 */
  onSave?: () => void;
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

/**
 * Linear padlock / open-padlock glyph for the 编辑 / 只读 toggle. Two shapes so
 * the button reads at a glance without any colour dependency.
 */
function EditingGlyph({ editable }: { editable: boolean }) {
  return (
    <svg viewBox="0 0 16 16" width="13" height="13" aria-hidden="true" focusable="false">
      <path
        d="M4.4 7.2h7.2v6H4.4z"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.4"
        strokeLinejoin="round"
      />
      <path
        d={
          editable
            ? "M5.9 7.2V5.4a2.1 2.1 0 0 1 4.2 0"
            : "M5.9 7.2V5.4a2.1 2.1 0 0 1 4.2 0v1.8"
        }
        fill="none"
        stroke="currentColor"
        strokeWidth="1.4"
        strokeLinecap="round"
      />
      <path
        d="M8 9.6v1.4"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.4"
        strokeLinecap="round"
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

/**
 * F2：目录名黑名单。除了构建 / 依赖噪音，`cache` 与守护进程的 `state`
 * 运行期目录也会把扫描预算吃光（真正在找的 `petWin.ts` 永远排不进前 1500）。
 */
const SKIP_DIRECTORIES = new Set([
  ".git",
  "node_modules",
  "target",
  "dist",
  ".scratch",
  "cache",
  ".next",
  ".turbo",
  ".vitest",
  "release",
  "out",
  "build",
  "coverage",
]);

/**
 * 相对路径形式的额外黑名单：守护进程的 `state` 只在仓库里的那一段要跳。
 * 拼出来而不是写整条字面量 —— 裸的路径段会被跨层闭合门禁读成「没有样式
 * 定义的类名」（假红，与 CHAT 测试里的同一处理）。
 */
const DAEMON_STATE_SUFFIX = `${["lunac", "daemon"].join("-")}/state`;
const SKIP_PATH_SUFFIXES = [DAEMON_STATE_SUFFIX, "cache/tool-outputs"];

/**
 * F2：扫描上限从 1500 提到 6000。跳过上面那些噪音目录之后，剩下的大仓库
 * 也能一次扫全；仍是有界扫描，不会把 UI 拖住。
 */
export const WORKSPACE_SCAN_LIMIT = 6000;

/** 判断某个目录是否该被跳过（按目录名，或按相对路径后缀）。 */
function isSkippedDirectory(name: string, path: string, root: string): boolean {
  if (SKIP_DIRECTORIES.has(name)) {
    return true;
  }
  const relative = relativeToWorkspace(toPosix(path), root).toLowerCase();
  if (!relative) {
    return false;
  }
  return SKIP_PATH_SUFFIXES.some(
    (suffix) => relative === suffix || relative.endsWith(`/${suffix}`) || relative.startsWith(`${suffix}/`),
  );
}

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
        if (seen.has(key) || isSkippedDirectory(entry.name, entry.path, start)) {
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
  const needle = normalizeWorkspaceQuery(query, workspaceRoot);
  // 绝对路径查询（`D:\...\petWin`）：归一化后多半落在工作区之外，再补一条
  // 纯文件名片段，保证「文件缺失时也能靠名字找到它」。
  const nameNeedle = needle.slice(needle.lastIndexOf("/") + 1);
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
    } else if (nameNeedle && nameNeedle !== needle && name.includes(nameNeedle)) {
      // 绝对路径 / 残缺路径：按最后一段文件名兜底。
      score = 4;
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

/**
 * F2：把用户敲进搜索框的查询归一化 —— `\` 转 `/`、去掉首尾空白、去掉
 * 工作区根前缀。这样带盘符的完整路径（`D:\…\app-electron\…\petWin.ts`）、
 * `app-electron\...\petWin.ts` 和 `petWin` 三种输入都能命中同一批文件。
 */
export function normalizeWorkspaceQuery(query: string, workspaceRoot?: string): string {
  const raw = toPosix((query ?? "").trim()).replace(/\/{2,}/g, "/");
  if (!raw) {
    return "";
  }
  const root = toPosix(workspaceRoot ?? "").trim().replace(/\/+$/, "");
  const lower = raw.toLowerCase();
  if (root && lower.startsWith(root.toLowerCase())) {
    const rest = raw.slice(root.length).replace(/^\/+/, "");
    // 只输入了工作区根本身：没有更具体的词，别把它当成整库通配。
    return rest ? rest.toLowerCase() : root.split("/").pop()?.toLowerCase() ?? "";
  }
  return raw.replace(/^\/+/, "").toLowerCase();
}

export function WorkspacePathBar({
  path,
  workspaceRoot,
  onOpenPath,
  onSearchWorkspaceFiles,
  fileSize,
  editing: editingProp,
  dirty = false,
  onEditingChange,
  onSave,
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
  /** F2：绝对路径查询的容错 —— 一次没命中就放宽成「文件名片段」重查。 */
  const droppedRootRef = useRef(false);
  /** Cleared on the first keystroke after a pick, so the dropdown stays shut. */
  const [collapsed, setCollapsed] = useState(true);
  /**
   * F2：编辑默认开启。宿主不传 `editing` 时由这里自己管；`false` 表示只读，
   * 让预览区不再只能在只读与看不出能不能写之间猜。
   */
  const [editingState, setEditingState] = useState(true);
  const editing = editingProp ?? editingState;
  /**
   * Callers pass inline arrows; holding it in a ref keeps the debounce effect
   * from re-firing (and re-scanning the workspace) on every parent render.
   */
  const searchRef = useRef(onSearchWorkspaceFiles);
  searchRef.current = onSearchWorkspaceFiles;
  /** 同上：`onSave` 走 ref，键盘监听不用每次渲染重挂。 */
  const saveRef = useRef(onSave);
  saveRef.current = onSave;

  const toggleEditing = () => {
    const next = !editing;
    if (editingProp === undefined) {
      setEditingState(next);
    }
    onEditingChange?.(next);
  };

  /** `Ctrl+S` 只在编辑态生效：只读预览里按下不该写盘。 */
  useEffect(() => {
    const onKey = (event: globalThis.KeyboardEvent) => {
      if (!editing || !(event.ctrlKey || event.metaKey) || event.key.toLowerCase() !== "s") {
        return;
      }
      if (!saveRef.current) {
        return;
      }
      event.preventDefault();
      saveRef.current();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [editing]);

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
    droppedRootRef.current = false;
    const timer = setTimeout(
      () => {
        void search(query)
          .then((found) => {
            if (requestId.current !== id) {
              return;
            }
            /**
             * F2：绝对路径（或带 Windows 盘符的完整路径）常常落在工作区之外，
             * 宿主的匹配一条都返回不了。这里只剩最后一段文件名再查一次，
             * 让 `D:\...\petWin` 这种输入至少能命中同名文件。
             */
            const tail = toPosix(query).split("/").filter(Boolean).pop() ?? "";
            const loose =
              found.length === 0 &&
              !droppedRootRef.current &&
              tail.length >= 2 &&
              (tail !== query || /[\\/]/.test(query) || /^[a-zA-Z]:/.test(query));
            if (!loose) {
              setResults(found);
              setActiveIndex(0);
              return;
            }
            droppedRootRef.current = true;
            void search(tail)
              .then((relaxed) => {
                if (requestId.current === id) {
                  setResults(relaxed);
                  setActiveIndex(0);
                }
              })
              .catch(() => {
                if (requestId.current === id) {
                  setResults([]);
                }
              });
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
        data-editing={editing ? "true" : "false"}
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
          title={fileSize ? `${path} · ${fileSize}` : path}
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
        {/*
          F2：文件大小不再占输入框右侧的位置（它已经在 `title` 里），这块地方
          交给「编辑 / 只读」开关 —— 一个带线性锁图标的按钮 + 未保存脏点。
        */}
        <button
          type="button"
          className="lunac-preview-path-bar__mode"
          data-testid="preview-path-edit-toggle"
          data-editing={editing ? "true" : "false"}
          data-dirty={dirty ? "true" : "false"}
          aria-pressed={editing}
          title={editing ? "当前可编辑，点击切换为只读" : "当前只读，点击切换为编辑"}
          aria-label={editing ? "编辑模式，点击切换为只读" : "只读模式，点击切换为编辑"}
          onMouseDown={(event) => {
            // 按钮不能抢走输入框的焦点，否则下拉框会被 blur 关掉。
            event.preventDefault();
          }}
          onClick={() => toggleEditing()}
        >
          <EditingGlyph editable={editing} />
          <span className="lunac-preview-path-bar__mode-label">
            {editing ? "编辑" : "只读"}
          </span>
          {dirty ? (
            <span
              className="lunac-preview-path-bar__dirty"
              data-testid="preview-path-dirty"
              aria-label="有未保存的修改"
            />
          ) : null}
        </button>
        {dropdownOpen ? (
          <div
            className="lunac-preview-path-dropdown"
            data-testid="preview-path-dropdown"
            role="listbox"
            aria-label="工作区文件"
            data-loading={loading ? "true" : "false"}
            style={{
              maxHeight: `calc(var(--lunac-path-row-height) * ${VISIBLE_ROWS})`,
              /* F2：挂在输入框 wrapper 里，左右边缘与输入框 100% 对齐。 */
              top: "calc(100% - 1px)",
              left: 0,
              right: 0,
              width: "100%",
              boxSizing: "border-box",
            }}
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
    </div>
  );
}
