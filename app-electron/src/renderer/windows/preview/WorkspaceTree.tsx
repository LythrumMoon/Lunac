/**
 * Collapsible workspace tree (EM-12 / BF-P2): two views only,
 * `会话` (Project -> Parallel Session -> Modified Files) and `所有文件`
 * (every file in the workspace, de-duplicated by path). File leaves open
 * directly in Preview.
 */

import { useMemo, useState } from "react";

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

export interface WorkspaceTreeProps {
  projects: WorkspaceProject[];
  onOpenFile?: (path: string, sessionId: string, projectId: string) => void;
  onSelectSession?: (sessionId: string, projectId: string) => void;
  onCollapse?: () => void;
  className?: string;
}

type WorkspaceTreeView = "sessions" | "files";

interface FlatFile {
  file: WorkspaceFile;
  projectId: string;
  projectName: string;
  sessionId: string;
  sessionTitle: string;
}

function fileName(path: string): string {
  const parts = path.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts[parts.length - 1] ?? path;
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

export function WorkspaceTree({
  projects,
  onOpenFile,
  onSelectSession,
  onCollapse,
  className,
}: WorkspaceTreeProps) {
  const [view, setView] = useState<WorkspaceTreeView>("sessions");
  const [collapsed, setCollapsed] = useState<Set<string>>(() => new Set());

  const toggle = (id: string) => {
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

  const allFiles = useMemo(() => {
    const seen = new Set<string>();
    const entries: FlatFile[] = [];
    for (const project of projects) {
      for (const session of project.sessions) {
        for (const file of session.files) {
          const key = file.path.replace(/\\/g, "/").toLowerCase();
          if (seen.has(key)) {
            continue;
          }
          seen.add(key);
          entries.push({
            file,
            projectId: project.id,
            projectName: project.name,
            sessionId: session.id,
            sessionTitle: session.title,
          });
        }
      }
    }
    return entries;
  }, [projects]);

  return (
    <aside className={className ? `lunac-workspace-tree ${className}` : "lunac-workspace-tree"}>
      <div className="lunac-workspace-tree__head">
        <div className="lunac-workspace-tree__tabs" role="tablist" aria-label="工作区视图">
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
            aria-selected={view === "files"}
            data-active={view === "files" ? "true" : "false"}
            onClick={() => setView("files")}
          >
            所有文件
          </button>
        </div>
        {onCollapse ? (
          <button
            type="button"
            className="lunac-workspace-tree__collapse"
            aria-label="收起文件树"
            title="收起文件树"
            onClick={onCollapse}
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
              <path d="M15 5l-7 7l7 7" />
            </svg>
          </button>
        ) : null}
      </div>

      <div className="lunac-workspace-tree__content">
        {view === "sessions" ? (
          projects.length === 0 ? (
            <div className="lunac-workspace-tree__empty">暂无工作区会话</div>
          ) : (
            projects.map((project) => {
              const projectKey = `project:${project.id}`;
              const projectOpen = !collapsed.has(projectKey);
              return (
                <div
                  key={project.id}
                  className="lunac-workspace-tree__project"
                  data-level="project"
                >
                  <button
                    type="button"
                    className="lunac-workspace-tree__row"
                    aria-expanded={projectOpen}
                    onClick={() => toggle(projectKey)}
                  >
                    <span className="lunac-workspace-tree__indicator">
                      {projectOpen ? "-" : "+"}
                    </span>
                    <span
                      className="lunac-workspace-tree__name"
                      title={project.workspace ?? project.name}
                    >
                      {project.name}
                    </span>
                    <span className="lunac-workspace-tree__count">
                      {project.sessions.length}
                    </span>
                  </button>

                  {projectOpen
                    ? project.sessions.map((session) => {
                        const sessionKey = `session:${project.id}:${session.id}`;
                        const sessionOpen = !collapsed.has(sessionKey);
                        return (
                          <div
                            key={session.id}
                            className="lunac-workspace-tree__session"
                            data-level="session"
                          >
                            <button
                              type="button"
                              className="lunac-workspace-tree__row"
                              aria-expanded={sessionOpen}
                              onClick={() => {
                                toggle(sessionKey);
                                onSelectSession?.(session.id, project.id);
                              }}
                            >
                              <span className="lunac-workspace-tree__indicator">
                                {sessionOpen ? "-" : "+"}
                              </span>
                              <span
                                className="lunac-workspace-tree__name"
                                title={session.title}
                              >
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
                                    onClick={() =>
                                      onOpenFile?.(file.path, session.id, project.id)
                                    }
                                  >
                                    <FileBadge file={file} />
                                  </button>
                                ))
                              : null}
                          </div>
                        );
                      })
                    : null}
                </div>
              );
            })
          )
        ) : allFiles.length === 0 ? (
          <div className="lunac-workspace-tree__empty">暂无文件</div>
        ) : (
          allFiles.map((entry) => (
            <button
              key={`${entry.projectId}:${entry.sessionId}:${entry.file.path}`}
              type="button"
              className="lunac-workspace-tree__file lunac-workspace-tree__file--flat"
              data-level="file"
              data-path={entry.file.path}
              title={`${entry.file.path}\n${entry.projectName} / ${entry.sessionTitle}`}
              onClick={() =>
                onOpenFile?.(entry.file.path, entry.sessionId, entry.projectId)
              }
            >
              <FileBadge file={entry.file} />
            </button>
          ))
        )}
      </div>
    </aside>
  );
}
