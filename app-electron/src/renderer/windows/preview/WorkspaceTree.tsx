/**
 * Preview file tree with a flat view switch: `会话文件` lists changed files by
 * session, `项目文件` browses the bound project root directly (folders first,
 * alphabetical, lazy expansion). The same bottom 新建对话 / AI 设置 footer is
 * rendered here while the main conversation rail is collapsed by Preview.
 */

import { useEffect, useMemo, useState, type ReactNode } from "react";

export interface WorkspaceFile {
  path: string;
  additions?: number;
  deletions?: number;
  status?: "M" | "A" | "D";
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
}

export interface WorkspaceTreeProps {
  projects: WorkspaceProject[];
  projectRoot?: string;
  loadDirectory?: (path: string) => Promise<WorkspaceDirectoryEntry[]>;
  onOpenFile?: (path: string, sessionId: string, projectId: string) => void;
  onSelectSession?: (sessionId: string, projectId: string) => void;
  onNewSession?: () => void;
  onOpenSettings?: () => void;
  className?: string;
}

type WorkspaceTreeView = "sessions" | "project";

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

function FileBadge({ file }: { file: WorkspaceFile }) {
  return (
    <>
      {file.status ? (
        <span className="lunac-workspace-tree__badge" data-status={file.status}>
          {file.status}
        </span>
      ) : null}
      <span className="lunac-workspace-tree__file-name">{fileName(file.path)}</span>
      {file.additions !== undefined || file.deletions !== undefined ? (
        <span className="lunac-workspace-tree__stat">
          {file.additions ? `+${file.additions}` : ""}
          {file.deletions ? ` -${file.deletions}` : ""}
        </span>
      ) : null}
    </>
  );
}

function ActionFooter({
  onNewSession,
  onOpenSettings,
}: {
  onNewSession?: () => void;
  onOpenSettings?: () => void;
}) {
  return (
    <footer className="lunac-workspace-tree__footer" aria-label="预览会话操作">
      <button
        type="button"
        className="lunac-workspace-tree__footer-action"
        aria-label="新建对话"
        onClick={onNewSession}
      >
        <svg
          width="14"
          height="14"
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
        <span>新建对话</span>
      </button>
      <button
        type="button"
        className="lunac-workspace-tree__footer-action"
        aria-label="AI 设置"
        onClick={onOpenSettings}
      >
        <svg
          width="14"
          height="14"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          strokeLinecap="round"
          aria-hidden="true"
        >
          <circle cx="8" cy="12" r="3" />
          <path d="M11 12h9" />
          <path d="M17 9v6" />
        </svg>
        <span>AI 设置</span>
      </button>
    </footer>
  );
}

export function WorkspaceTree({
  projects,
  projectRoot = "",
  loadDirectory,
  onOpenFile,
  onSelectSession,
  onNewSession,
  onOpenSettings,
  className,
}: WorkspaceTreeProps) {
  const [view, setView] = useState<WorkspaceTreeView>("sessions");
  const [collapsed, setCollapsed] = useState<Set<string>>(() => new Set());
  const [expandedFolders, setExpandedFolders] = useState<Set<string>>(() => new Set());
  const [folderChildren, setFolderChildren] = useState<Record<string, WorkspaceDirectoryEntry[]>>({});
  const [loadingFolders, setLoadingFolders] = useState<Set<string>>(() => new Set());

  const root = useMemo(() => {
    const candidate = projectRoot || projects.find((project) => project.workspace)?.workspace || "";
    return normalizePath(candidate);
  }, [projectRoot, projects]);
  const rootName = projects.find((project) => normalizePath(project.workspace ?? "") === root)?.name
    || (root ? fileName(root) : "项目文件");

  useEffect(() => {
    setExpandedFolders(new Set());
    setFolderChildren({});
    setLoadingFolders(new Set());
  }, [root]);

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

  const openProjectFile = (path: string) => {
    onOpenFile?.(path, "project", "project");
  };

  const renderProjectEntries = (parent: string, depth: number): ReactNode[] => {
    const entries = folderChildren[parent] ?? [];
    return entries.flatMap((entry) => {
      const open = expandedFolders.has(entry.path);
      const row = (
        <button
          key={entry.path}
          type="button"
          className="lunac-workspace-tree__row lunac-workspace-tree__project-entry"
          data-level={entry.isDir ? "folder" : "file"}
          data-depth={depth}
          data-path={entry.path}
          title={entry.path}
          aria-expanded={entry.isDir ? open : undefined}
          onClick={() => {
            if (entry.isDir) {
              toggleFolder(entry.path);
            } else {
              openProjectFile(entry.path);
            }
          }}
        >
          <span className="lunac-workspace-tree__indicator">
            {entry.isDir ? (open ? "-" : "+") : ""}
          </span>
          <FileTypeIcon path={entry.path} directory={entry.isDir} />
          <span className="lunac-workspace-tree__name">{entry.name}</span>
        </button>
      );
      if (!entry.isDir || !open) {
        return [row];
      }
      if (loadingFolders.has(entry.path) && !folderChildren[entry.path]) {
        return [
          row,
          <div key={`${entry.path}:loading`} className="lunac-workspace-tree__empty" data-depth={depth + 1}>
            正在读取...
          </div>,
        ];
      }
      return [row, ...renderProjectEntries(entry.path, depth + 1)];
    });
  };

  const sessionGroups = projects.flatMap((project) =>
    project.sessions.map((session) => ({ project, session })),
  );
  const hasSessionFiles = sessionGroups.some((group) => group.session.files.length > 0);

  return (
    <aside className={className ? `lunac-workspace-tree ${className}` : "lunac-workspace-tree"}>
      <div className="lunac-workspace-tree__head">
        <div className="lunac-workspace-tree__tabs" role="tablist" aria-label="文件树视图">
          <button
            type="button"
            role="tab"
            className="lunac-workspace-tree__tab"
            aria-selected={view === "sessions"}
            data-active={view === "sessions" ? "true" : "false"}
            onClick={() => setView("sessions")}
          >
            会话文件
          </button>
          <button
            type="button"
            role="tab"
            className="lunac-workspace-tree__tab"
            aria-selected={view === "project"}
            data-active={view === "project" ? "true" : "false"}
            onClick={() => {
              setView("project");
              if (root && !expandedFolders.has(root)) {
                setExpandedFolders((current) => new Set(current).add(root));
                void loadFolder(root);
              }
            }}
          >
            项目文件
          </button>
        </div>
      </div>

      <div className="lunac-workspace-tree__content">
        {view === "sessions" ? (
          !hasSessionFiles ? (
            <div className="lunac-workspace-tree__empty">暂无会话文件</div>
          ) : (
            sessionGroups.map(({ project, session }) => {
              if (session.files.length === 0) {
                return null;
              }
              const sessionKey = `session:${project.id}:${session.id}`;
              const sessionOpen = !collapsed.has(sessionKey);
              return (
                <div
                  key={sessionKey}
                  className="lunac-workspace-tree__session"
                  data-level="session"
                >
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
                      {sessionOpen ? "-" : "+"}
                    </span>
                    <span className="lunac-workspace-tree__name" title={session.title}>
                      {session.title}
                    </span>
                    <span className="lunac-workspace-tree__count">
                      {session.files.length}
                    </span>
                  </button>

                  {sessionOpen
                    ? session.files.map((file) => (
                        <button
                          key={file.path}
                          type="button"
                          className="lunac-workspace-tree__file"
                          data-level="file"
                          data-path={file.path}
                          title={file.path}
                          onClick={() => onOpenFile?.(file.path, session.id, project.id)}
                        >
                          <FileTypeIcon path={file.path} />
                          <FileBadge file={file} />
                        </button>
                      ))
                    : null}
                </div>
              );
            })
          )
        ) : !root ? (
          <div className="lunac-workspace-tree__empty">尚未添加项目</div>
        ) : (
          <div className="lunac-workspace-tree__project" data-level="project">
            <button
              type="button"
              className="lunac-workspace-tree__row lunac-workspace-tree__project-root"
              aria-expanded={expandedFolders.has(root)}
              title={root}
              onClick={() => toggleFolder(root)}
            >
              <span className="lunac-workspace-tree__indicator">
                {expandedFolders.has(root) ? "-" : "+"}
              </span>
              <FileTypeIcon path={root} directory />
              <span className="lunac-workspace-tree__name">{rootName}</span>
            </button>
            {expandedFolders.has(root)
              ? loadDirectory
                ? renderProjectEntries(root, 1)
                : projects
                    .flatMap((project) => project.sessions.flatMap((session) => session.files))
                    .map((file) => (
                      <button
                        key={file.path}
                        type="button"
                        className="lunac-workspace-tree__file"
                        data-level="file"
                        data-path={file.path}
                        title={file.path}
                        onClick={() => openProjectFile(file.path)}
                      >
                        <FileTypeIcon path={file.path} />
                        <FileBadge file={file} />
                      </button>
                    ))
              : null}
          </div>
        )}
      </div>

      <ActionFooter onNewSession={onNewSession} onOpenSettings={onOpenSettings} />
    </aside>
  );
}
