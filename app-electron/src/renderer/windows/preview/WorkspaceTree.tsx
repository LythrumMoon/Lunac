/**
 * 3-level workspace tree (EM-12): Project -> Parallel Session -> Modified Files.
 * Rows use `-` / `+` indicators; file leaves open directly in Preview.
 */

import { useState } from "react";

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
  className?: string;
}

function fileName(path: string): string {
  const parts = path.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

export function WorkspaceTree({ projects, onOpenFile, onSelectSession, className }: WorkspaceTreeProps) {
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

  if (projects.length === 0) {
    return (
      <aside className={className ? `lunac-workspace-tree ${className}` : "lunac-workspace-tree"}>
        <div className="lunac-workspace-tree__empty">暂无工作区会话</div>
      </aside>
    );
  }

  return (
    <aside className={className ? `lunac-workspace-tree ${className}` : "lunac-workspace-tree"}>
      {projects.map((project) => {
        const projectKey = `project:${project.id}`;
        const projectOpen = !collapsed.has(projectKey);
        return (
          <div key={project.id} className="lunac-workspace-tree__project" data-level="project">
            <button
              type="button"
              className="lunac-workspace-tree__row"
              aria-expanded={projectOpen}
              onClick={() => toggle(projectKey)}
            >
              <span className="lunac-workspace-tree__indicator">{projectOpen ? "-" : "+"}</span>
              <span className="lunac-workspace-tree__name" title={project.workspace ?? project.name}>
                {project.name}
              </span>
              <span className="lunac-workspace-tree__count">{project.sessions.length}</span>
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
                        <span className="lunac-workspace-tree__name" title={session.title}>
                          {session.title}
                        </span>
                        <span className="lunac-workspace-tree__count">{session.files.length}</span>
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
                              {file.status ? (
                                <span
                                  className="lunac-workspace-tree__badge"
                                  data-status={file.status}
                                >
                                  {file.status}
                                </span>
                              ) : null}
                              <span className="lunac-workspace-tree__file-name">
                                {fileName(file.path)}
                              </span>
                              {file.additions !== undefined || file.deletions !== undefined ? (
                                <span className="lunac-workspace-tree__stat">
                                  {file.additions ? `+${file.additions}` : ""}
                                  {file.deletions ? ` -${file.deletions}` : ""}
                                </span>
                              ) : null}
                            </button>
                          ))
                        : null}
                    </div>
                  );
                })
              : null}
          </div>
        );
      })}
    </aside>
  );
}
