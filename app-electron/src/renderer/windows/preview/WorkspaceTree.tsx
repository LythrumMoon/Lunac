/**
 * Preview file tree (v2 fidelity).
 *
 * Header: folder icon + `工作区` + the truncated workspace path, with
 * `更换工作区` and `添加文件` icon buttons on the right. Below it a 2-way
 * segmented switcher: `会话` (changed files included) | `全部文件`. The list
 * itself shows a chevron, folder/file SVG icons and a right-aligned
 * human-readable file size.
 *
 * Selection follows Windows Explorer: Ctrl+Click toggles, Shift+Click selects a
 * range, Ctrl+A selects everything visible. A plain click both selects the row
 * and opens the file (or toggles the folder); modifier clicks only select.
 */

import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";

export interface WorkspaceFile {
  path: string;
  additions?: number;
  deletions?: number;
  status?: "M" | "A" | "D";
  size?: number;
}

export interface WorkspaceSession {
  id: string;
  title: string;
  files: WorkspaceFile[];
}

export interface WorkspaceProject {
  id: string;
  name: string;
  workspace?: string;
  sessions: WorkspaceSession[];
}

export interface WorkspaceDirectoryEntry {
  name: string;
  path: string;
  isDir: boolean;
  size?: number;
}

export interface WorkspaceTreeProps {
  projects: WorkspaceProject[];
  projectRoot?: string;
  loadDirectory?: (path: string) => Promise<WorkspaceDirectoryEntry[]>;
  onOpenFile?: (path: string, sessionId: string, projectId: string) => void;
  onSelectSession?: (sessionId: string, projectId: string) => void;
  className?: string;
  /** `更换工作区` in the header. */
  onChangeWorkspace?: () => void;
  /** `添加文件` in the header. */
  onAddFile?: () => void;
  /** Context-menu actions wired to the workspace APIs. */
  onCreateFile?: (parent: string) => void;
  onRevealInExplorer?: (path: string) => void;
  onCopyPath?: (path: string) => void;
  onCopy?: (path: string) => void;
  onDelete?: (path: string) => void;
}

type WorkspaceTreeView = "sessions" | "all";

/** `3.6 KB` / `645 B` / `1.2 MB` - the right-aligned size column. */
export function formatFileSize(bytes?: number): string {
  if (bytes === undefined || !Number.isFinite(bytes) || bytes < 0) {
    return "";
  }
  if (bytes < 1024) {
    return `${Math.round(bytes)} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${(bytes / 1024).toFixed(1)} KB`;
  }
  if (bytes < 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  }
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(1)} GB`;
}

/** Middle-truncate a path so the workspace root stays readable. */
export function truncatePath(path: string, max = 42): string {
  const flat = path.replace(/\\/g, "/");
  if (flat.length <= max) {
    return flat;
  }
  const keep = Math.max(4, Math.floor((max - 3) / 2));
  return `${flat.slice(0, keep)}...${flat.slice(flat.length - keep)}`;
}

function normalizePath(path: string): string {
  return path.replace(/\\/g, "/").replace(/\/+$/, "");
}

export function fileName(path: string): string {
  const parts = normalizePath(path).split("/").filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

export function sortDirectoryEntries(
  entries: readonly WorkspaceDirectoryEntry[],
): WorkspaceDirectoryEntry[] {
  return [...entries].sort((a, b) => {
    if (a.isDir !== b.isDir) {
      return a.isDir ? -1 : 1;
    }
    return a.name.localeCompare(b.name, "zh-Hans-CN", { sensitivity: "base" });
  });
}

function fileKind(path: string): string {
  const name = fileName(path).toLowerCase();
  const dot = name.lastIndexOf(".");
  const ext = dot >= 0 ? name.slice(dot + 1) : "";
  if (["ts", "tsx", "js", "jsx", "rs", "py", "go", "java", "c", "cpp", "h"].includes(ext)) {
    return "code";
  }
  if (["json", "toml", "yaml", "yml", "ini", "conf"].includes(ext)) {
    return "config";
  }
  if (["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "ico"].includes(ext)) {
    return "image";
  }
  if (["md", "txt", "rst", "log"].includes(ext)) {
    return "text";
  }
  return "file";
}

function Chevron({ open }: { open: boolean }) {
  return (
    <svg
      className="lunac-workspace-tree__chevron"
      data-open={open ? "true" : "false"}
      width="10"
      height="10"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2.2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M9 6l6 6l-6 6" />
    </svg>
  );
}

function FileTypeIcon({ path, directory }: { path: string; directory?: boolean }) {
  if (directory) {
    return (
      <svg
        className="lunac-workspace-tree__icon"
        data-kind="folder"
        width="13"
        height="13"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.9"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
      >
        <path d="M3 6h7l2 2h9v11H3z" />
      </svg>
    );
  }
  const kind = fileKind(path);
  return (
    <svg
      className="lunac-workspace-tree__icon"
      data-kind={kind}
      width="13"
      height="13"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M6 3h8l4 4v14H6z" />
      <path d="M14 3v4h4" />
      {kind === "code" ? <path d="M9.5 12l-1.5 2l1.5 2M14.5 12l1.5 2l-1.5 2" /> : null}
      {kind === "config" ? <path d="M9 13h6M9 16h4" /> : null}
      {kind === "image" ? <circle cx="12" cy="14" r="2.2" /> : null}
      {kind === "text" ? <path d="M9 12h6M9 15h6M9 18h4" /> : null}
    </svg>
  );
}

export type TreeSelectionModifier = "none" | "toggle" | "range";

interface TreeContextState {
  path: string;
  isDir: boolean;
  x: number;
  y: number;
}

export function WorkspaceTree({
  projects,
  projectRoot = "",
  loadDirectory,
  onOpenFile,
  onSelectSession,
  className,
  onChangeWorkspace,
  onAddFile,
  onCreateFile,
  onRevealInExplorer,
  onCopyPath,
  onCopy,
  onDelete,
}: WorkspaceTreeProps) {
  const [view, setView] = useState<WorkspaceTreeView>("sessions");
  const [collapsed, setCollapsed] = useState<Set<string>>(() => new Set());
  const [expandedFolders, setExpandedFolders] = useState<Set<string>>(() => new Set());
  const [folderChildren, setFolderChildren] = useState<Record<string, WorkspaceDirectoryEntry[]>>({});
  const [loadingFolders, setLoadingFolders] = useState<Set<string>>(() => new Set());
  const [selection, setSelection] = useState<Set<string>>(() => new Set());
  const [anchor, setAnchor] = useState<string | null>(null);
  const [context, setContext] = useState<TreeContextState | null>(null);
  const rowsRef = useRef<HTMLDivElement | null>(null);

  const root = useMemo(() => {
    const candidate = projectRoot || projects.find((project) => project.workspace)?.workspace || "";
    return normalizePath(candidate);
  }, [projectRoot, projects]);
  const rootName = projects.find((project) => normalizePath(project.workspace ?? "") === root)?.name
    || (root ? fileName(root) : "工作区");

  useEffect(() => {
    setExpandedFolders(new Set());
    setFolderChildren({});
    setLoadingFolders(new Set());
  }, [root]);

  useEffect(() => {
    setSelection(new Set());
    setAnchor(null);
  }, [root, view]);

  useEffect(() => {
    if (!context) {
      return;
    }
    const dismiss = () => setContext(null);
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setContext(null);
      }
    };
    window.addEventListener("mousedown", dismiss);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("mousedown", dismiss);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [context]);

  const loadFolder = async (path: string) => {
    if (!loadDirectory || folderChildren[path]) {
      return;
    }
    setLoadingFolders((current) => new Set(current).add(path));
    try {
      const entries = await loadDirectory(path);
      setFolderChildren((current) => ({ ...current, [path]: sortDirectoryEntries(entries) }));
    } catch {
      setFolderChildren((current) => ({ ...current, [path]: [] }));
    } finally {
      setLoadingFolders((current) => {
        const next = new Set(current);
        next.delete(path);
        return next;
      });
    }
  };

  const toggleFolder = (path: string) => {
    setExpandedFolders((current) => {
      const next = new Set(current);
      if (next.has(path)) {
        next.delete(path);
      } else {
        next.add(path);
        void loadFolder(path);
      }
      return next;
    });
  };

  const toggleSession = (id: string) => {
    setCollapsed((current) => {
      const next = new Set(current);
      if (next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
      }
      return next;
    });
  };

  /** Windows Explorer semantics: plain click opens, modifiers only select. */
  const handleRowClick = (
    event: { ctrlKey: boolean; metaKey: boolean; shiftKey: boolean },
    path: string,
    open: () => void,
  ) => {
    const modifier: TreeSelectionModifier =
      event.ctrlKey || event.metaKey ? "toggle" : event.shiftKey ? "range" : "none";
    if (modifier === "none") {
      setSelection(new Set([path]));
      setAnchor(path);
      open();
      return;
    }
    if (modifier === "toggle") {
      setSelection((current) => {
        const next = new Set(current);
        if (next.has(path)) {
          next.delete(path);
        } else {
          next.add(path);
        }
        return next;
      });
      setAnchor(path);
      return;
    }
    const order = visiblePaths();
    const from = anchor ? order.indexOf(anchor) : -1;
    const to = order.indexOf(path);
    if (from < 0 || to < 0) {
      setSelection(new Set([path]));
      setAnchor(path);
      return;
    }
    const [lo, hi] = from <= to ? [from, to] : [to, from];
    setSelection(new Set(order.slice(lo, hi + 1)));
  };

  const sessionGroups = projects.flatMap((project) =>
    project.sessions.map((session) => ({ project, session })),
  );

  const visiblePaths = (): string[] => {
    // The `all` view keeps `flat` in render order so Shift+Click ranges line up
    // with what the user actually sees, collapsed folders included.
    const flat: string[] = [];
    if (view === "all") {
      const walk = (parent: string) => {
        for (const entry of folderChildren[parent] ?? []) {
          flat.push(entry.path);
          if (entry.isDir && expandedFolders.has(entry.path)) {
            walk(entry.path);
          }
        }
      };
      if (root && expandedFolders.has(root)) {
        walk(root);
      }
      return flat;
    }
    for (const { project, session } of sessionGroups) {
      const key = `session:${project.id}:${session.id}`;
      if (collapsed.has(key)) {
        continue;
      }
      for (const file of session.files) {
        flat.push(file.path);
      }
    }
    return flat;
  };

  const handleKeyDown = (event: { key: string; ctrlKey: boolean; metaKey: boolean; preventDefault: () => void }) => {
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "a") {
      event.preventDefault();
      setSelection(new Set(visiblePaths()));
    }
  };

  const rowProps = (path: string, isDir: boolean) => ({
    "data-selected": selection.has(path) ? "true" : "false",
    onContextMenu: (event: { preventDefault: () => void; clientX: number; clientY: number }) => {
      event.preventDefault();
      setSelection((current) => (current.has(path) ? current : new Set([path])));
      setAnchor(path);
      setContext({ path, isDir, x: event.clientX, y: event.clientY });
    },
  });

  /**
   * Folder/file rows are full-width buttons: a click anywhere on a folder row
   * expands or collapses it, its children live in an indented guide group.
   */
  const renderProjectEntries = (parent: string, depth: number): ReactNode[] => {
    const entries = folderChildren[parent] ?? [];
    return entries.map((entry) => {
      const open = expandedFolders.has(entry.path);
      return (
        <div key={entry.path} className="lunac-workspace-tree__group">
          <button
            type="button"
            className="lunac-workspace-tree__row lunac-workspace-tree__project-entry"
            data-level={entry.isDir ? "folder" : "file"}
            data-depth={depth}
            data-path={entry.path}
            title={entry.path}
            aria-expanded={entry.isDir ? open : undefined}
            {...rowProps(entry.path, entry.isDir)}
            onClick={(event) => {
              handleRowClick(event, entry.path, () => {
                if (entry.isDir) {
                  toggleFolder(entry.path);
                } else {
                  onOpenFile?.(entry.path, "project", "project");
                }
              });
            }}
          >
            <span className="lunac-workspace-tree__indicator">
              {entry.isDir ? <Chevron open={open} /> : null}
            </span>
            <FileTypeIcon path={entry.path} directory={entry.isDir} />
            <span className="lunac-workspace-tree__name">{entry.name}</span>
            <span className="lunac-workspace-tree__size">{formatFileSize(entry.size)}</span>
          </button>
          {entry.isDir && open ? (
            <div className="lunac-workspace-tree__children" data-depth={depth + 1}>
              {loadingFolders.has(entry.path) && !folderChildren[entry.path] ? (
                <div className="lunac-workspace-tree__empty">正在读取...</div>
              ) : (
                renderProjectEntries(entry.path, depth + 1)
              )}
            </div>
          ) : null}
        </div>
      );
    });
  };

  const renderFileRow = (
    file: WorkspaceFile,
    sessionId: string,
    projectId: string,
    keyPrefix: string,
  ) => {
    const open = () => onOpenFile?.(file.path, sessionId, projectId);
    return (
      <button
        key={`${keyPrefix}:${file.path}`}
        type="button"
        className="lunac-workspace-tree__file"
        data-level="file"
        data-path={file.path}
        title={file.path}
        {...rowProps(file.path, false)}
        onClick={(event) => handleRowClick(event, file.path, open)}
      >
        <FileTypeIcon path={file.path} />
        <span className="lunac-workspace-tree__file-name">{fileName(file.path)}</span>
        {file.status ? (
          <span className="lunac-workspace-tree__badge" data-status={file.status}>
            {file.status}
          </span>
        ) : null}
        {(file.additions ?? 0) > 0 ? (
          <span className="lunac-workspace-tree__stat" data-tone="added">
            +{file.additions}
          </span>
        ) : null}
        {(file.deletions ?? 0) > 0 ? (
          <span className="lunac-workspace-tree__stat" data-tone="removed">
            -{file.deletions}
          </span>
        ) : null}
        <span className="lunac-workspace-tree__size">{formatFileSize(file.size)}</span>
      </button>
    );
  };

  const changeCount = (files: readonly WorkspaceFile[]) =>
    files.filter((file) => (file.additions ?? 0) > 0 || (file.deletions ?? 0) > 0).length;

  /** `会话` lists every session; changed files are flagged inside it. */
  const renderSessionList = () => {
    const groups = sessionGroups.filter(({ session }) => session.files.length > 0);
    if (groups.length === 0) {
      return <div className="lunac-workspace-tree__empty">暂无会话文件</div>;
    }
    return (
      <div className="lunac-workspace-tree__list">
        {groups.map(({ project, session }) => {
          const sessionKey = `session:${project.id}:${session.id}`;
          const sessionOpen = !collapsed.has(sessionKey);
          const files = [...session.files].sort(
            (left, right) => Number(Boolean(right.status)) - Number(Boolean(left.status)),
          );
          return (
            <div key={sessionKey} className="lunac-workspace-tree__session" data-level="session">
              <button
                type="button"
                className="lunac-workspace-tree__row"
                aria-expanded={sessionOpen}
                onClick={() => {
                  toggleSession(sessionKey);
                  onSelectSession?.(session.id, project.id);
                }}
              >
                <span className="lunac-workspace-tree__indicator">
                  <Chevron open={sessionOpen} />
                </span>
                <span className="lunac-workspace-tree__name" title={session.title}>
                  {session.title}
                </span>
                {changeCount(files) > 0 ? (
                  <span className="lunac-workspace-tree__count" data-tone="changed">
                    {changeCount(files)}
                  </span>
                ) : null}
                <span className="lunac-workspace-tree__count">{files.length}</span>
              </button>
              {sessionOpen ? (
                <div className="lunac-workspace-tree__children">
                  {files.map((file) => renderFileRow(file, session.id, project.id, sessionKey))}
                </div>
              ) : null}
            </div>
          );
        })}
      </div>
    );
  };

  return (
    <aside
      className={className ? `lunac-workspace-tree ${className}` : "lunac-workspace-tree"}
      data-testid="workspace-tree"
    >
      <div className="lunac-workspace-tree__head">
        <span className="lunac-workspace-tree__root-icon" aria-hidden="true">
          <svg
            width="14"
            height="14"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.9"
            strokeLinecap="round"
            strokeLinejoin="round"
          >
            <path d="M3 6h7l2 2h9v11H3z" />
          </svg>
        </span>
        <span className="lunac-workspace-tree__root-text">
          <span className="lunac-workspace-tree__root-name">工作区</span>
          <span className="lunac-workspace-tree__root-path" title={root}>
            {root ? truncatePath(root) : "尚未绑定工作区"}
          </span>
        </span>
        <div className="lunac-workspace-tree__head-actions">
          <button
            type="button"
            className="lunac-workspace-tree__head-button"
            aria-label="更换工作区"
            title="更换工作区"
            data-testid="workspace-change-root"
            onClick={onChangeWorkspace}
          >
            <svg
              width="13"
              height="13"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.9"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <path d="M3 7h6l2 2h9" />
              <path d="M3 7v10h18v-6" />
              <path d="M17 3l4 4l-4 4" />
            </svg>
          </button>
          <button
            type="button"
            className="lunac-workspace-tree__head-button"
            aria-label="添加文件"
            title="添加文件"
            data-testid="workspace-add-file"
            onClick={onAddFile}
          >
            <svg
              width="13"
              height="13"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              aria-hidden="true"
            >
              <path d="M12 5v14" />
              <path d="M5 12h14" />
            </svg>
          </button>
        </div>
      </div>

      <div className="lunac-workspace-tree__tabs" role="tablist" aria-label="文件树视图">
        <button
          type="button"
          role="tab"
          className="lunac-workspace-tree__tab"
          aria-selected={view === "sessions"}
          data-active={view === "sessions" ? "true" : "false"}
          onClick={() => setView("sessions")}
        >
          会话
        </button>
        <button
          type="button"
          role="tab"
          className="lunac-workspace-tree__tab"
          aria-selected={view === "all"}
          data-active={view === "all" ? "true" : "false"}
          onClick={() => {
            setView("all");
            if (root && !expandedFolders.has(root)) {
              setExpandedFolders((current) => new Set(current).add(root));
              void loadFolder(root);
            }
          }}
        >
          全部文件
        </button>
      </div>

      <div
        className="lunac-workspace-tree__content"
        ref={rowsRef}
        tabIndex={0}
        onKeyDown={handleKeyDown}
        aria-label="工作区文件列表"
      >
        {view === "sessions" ? renderSessionList() : null}
        {view === "all" ? (
          !root ? (
            <div className="lunac-workspace-tree__empty">尚未绑定工作区</div>
          ) : (
            <div className="lunac-workspace-tree__project" data-level="project">
              <button
                type="button"
                className="lunac-workspace-tree__row lunac-workspace-tree__project-root"
                aria-expanded={expandedFolders.has(root)}
                title={root}
                {...rowProps(root, true)}
                onClick={() => toggleFolder(root)}
              >
                <span className="lunac-workspace-tree__indicator">
                  <Chevron open={expandedFolders.has(root)} />
                </span>
                <FileTypeIcon path={root} directory />
                <span className="lunac-workspace-tree__name">{rootName}</span>
                <span className="lunac-workspace-tree__count">{changeCount(
                  projects.flatMap((project) => project.sessions.flatMap((session) => session.files)),
                )}</span>
              </button>
              {expandedFolders.has(root) ? (
                <div className="lunac-workspace-tree__children">
                  {loadDirectory
                    ? renderProjectEntries(root, 1)
                    : projects
                        .flatMap((project) => project.sessions.flatMap((session) => session.files))
                        .map((file) => renderFileRow(file, "project", "project", "flat"))}
                </div>
              ) : null}
            </div>
          )
        ) : null}
      </div>

      {context ? (
        <div
          className="lunac-context-menu"
          role="menu"
          data-testid="workspace-context-menu"
          style={{ left: `${context.x}px`, top: `${context.y}px` }}
          onMouseDown={(event) => event.stopPropagation()}
        >
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            onClick={() => {
              if (context.isDir) {
                toggleFolder(context.path);
              } else {
                onOpenFile?.(context.path, "project", "project");
              }
              setContext(null);
            }}
          >
            打开
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            disabled={!onCreateFile}
            onClick={() => {
              onCreateFile?.(context.isDir ? context.path : parentOf(context.path));
              setContext(null);
            }}
          >
            新建文件
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            disabled={!onRevealInExplorer}
            onClick={() => {
              onRevealInExplorer?.(context.path);
              setContext(null);
            }}
          >
            在资源管理器中打开
          </button>
          <div className="lunac-context-menu__sep" aria-hidden="true" />
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            disabled={!onCopyPath}
            onClick={() => {
              onCopyPath?.(context.path);
              setContext(null);
            }}
          >
            复制路径
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            disabled={!onCopy}
            onClick={() => {
              onCopy?.(context.path);
              setContext(null);
            }}
          >
            复制
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            data-danger="true"
            disabled={!onDelete}
            onClick={() => {
              onDelete?.(context.path);
              setContext(null);
            }}
          >
            删除
          </button>
        </div>
      ) : null}
    </aside>
  );
}

function parentOf(path: string): string {
  const normalized = normalizePath(path);
  const index = normalized.lastIndexOf("/");
  return index > 0 ? normalized.slice(0, index) : normalized;
}
