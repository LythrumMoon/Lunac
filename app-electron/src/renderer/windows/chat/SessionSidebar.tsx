/**
 * 224px parallel-session rail (EM-07).
 *
 * A 40px header strip (project picker on the right), then the session list,
 * then persistent `新建对话` / `AI 设置` entries. Every row is one line: a
 * status dot plus the truncated title, with `删除` on row hover. The workspace
 * folder and modified-file count only show on hover, so the rail stays calm.
 * It auto-collapses below 760px or while Preview is open.
 *
 * The list is grouped like Antigravity: `运行中` (running / waiting approval)
 * and `静默中` (everything else), each with a chevron toggle and a count.
 */

import { useEffect, useState } from "react";

import {
  activityForSession,
  sessionActivityLabel,
  type ChatSessionMeta,
  type SessionActivity,
  type SessionStatus,
} from "../../stores/chatStore";

const RAIL_WIDTH = 250;

export interface SessionSidebarProps {
  sessions: ChatSessionMeta[];
  activeSessionId?: string | null;
  runningSessionIds?: readonly string[];
  activities?: Record<string, SessionActivity>;
  collapsed?: boolean;
  /** Keeps the rail mounted but visually hidden (used while Preview is open). */
  hidden?: boolean;
  previewOpen?: boolean;
  width?: number;
  onSelectSession?: (id: string) => void;
  onNewSession?: () => void;
  onOpenSettings?: () => void;
  /** Opens the directory picker that binds the active project workspace. */
  onAddProject?: () => void;
  onResumeSession?: (id: string) => void;
  onDeleteSession?: (id: string) => void;
  onCollapse?: () => void;
}

export function shouldAutoCollapse(viewportWidth: number, previewOpen = false): boolean {
  return previewOpen || (viewportWidth > 0 && viewportWidth < 760);
}

export function sessionWorkspaceName(workspace: string): string {
  const text = workspace.trim();
  if (!text) {
    return "默认工作区";
  }
  const parts = text.split(/[\\/]/).filter((part) => part.trim().length > 0);
  return parts.length > 0 ? parts[parts.length - 1] : text;
}

function two(value: number): string {
  return value.toString().padStart(2, "0");
}

export function sessionTimeLabel(timestamp: number | null, now = Date.now()): string {
  if (timestamp === null || !Number.isFinite(timestamp) || timestamp <= 0) {
    return "刚刚";
  }
  const then = new Date(timestamp);
  const current = new Date(now);
  const delta = now - timestamp;
  if (delta < 0 || delta < 60_000) {
    return "刚刚";
  }
  if (delta < 3_600_000) {
    return `${Math.floor(delta / 60_000)} 分钟前`;
  }
  if (delta < 86_400_000 && then.getDate() === current.getDate()) {
    return `${Math.floor(delta / 3_600_000)} 小时前`;
  }
  if (delta < 7 * 86_400_000) {
    return `${Math.floor(delta / 86_400_000)} 天前`;
  }
  if (then.getFullYear() === current.getFullYear()) {
    return `${two(then.getMonth() + 1)}-${two(then.getDate())}`;
  }
  return `${then.getFullYear()}-${two(then.getMonth() + 1)}-${two(then.getDate())}`;
}

function useViewportWidth(): number {
  const read = () => (typeof window === "undefined" ? 1024 : window.innerWidth || 1024);
  const [width, setWidth] = useState(read);
  useEffect(() => {
    if (typeof window === "undefined") {
      return;
    }
    const onResize = () => setWidth(read());
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);
  return width;
}

/**
 * One crisp status dot per row: the tooltip carries the words, so the rail
 * never turns into a wall of `运行中` / `已完成` labels.
 */
function SessionStatusDot({
  status,
  activity,
}: {
  status: SessionStatus;
  activity: SessionActivity | null;
}) {
  const tone = sessionStatusTone(status, activity);
  const label =
    status === "running" || status === "waiting_approval"
      ? activity && activity !== "idle"
        ? sessionActivityLabel(activity)
        : sessionActivityLabel(status === "waiting_approval" ? "waiting_approval" : "thinking")
      : status === "completed"
        ? "已完成"
        : status === "resumable"
          ? "可继续"
          : "空闲";
  return (
    <span
      className="lunac-session-rail__dot"
      data-tone={tone}
      data-activity={activity ?? "idle"}
      role="img"
      aria-label={label}
      title={label}
    />
  );
}

export type SessionDotTone = "accent" | "warning" | "success" | "idle";

/** Status dot tone; running wins over a stale `completed` flag. */
export function sessionStatusTone(
  status: SessionStatus,
  activity: SessionActivity | null,
): SessionDotTone {
  if (status === "waiting_approval") {
    return "warning";
  }
  if (status === "running" || (activity && activity !== "idle")) {
    return "accent";
  }
  if (status === "completed") {
    return "success";
  }
  return "idle";
}

export function SessionSidebar({
  sessions,
  activeSessionId = null,
  runningSessionIds = [],
  activities = {},
  collapsed = false,
  hidden = false,
  previewOpen = false,
  width = RAIL_WIDTH,
  onSelectSession,
  onNewSession,
  onOpenSettings,
  onAddProject,
  onResumeSession,
  onDeleteSession,
  onCollapse,
}: SessionSidebarProps) {
  void onResumeSession;
  const viewport = useViewportWidth();
  const [collapsedGroups, setCollapsedGroups] = useState<
    Partial<Record<"running" | "idle", boolean>>
  >({});
  if (collapsed || shouldAutoCollapse(viewport, previewOpen)) {
    return null;
  }

  return (
    <aside
      className="lunac-session-rail"
      style={{ width: `${width}px` }}
      aria-label="会话"
      data-testid="session-rail"
      data-hidden={hidden ? "true" : "false"}
      aria-hidden={hidden}
    >
      <header className="lunac-session-rail__header">
        <span className="lunac-session-rail__header-title">会话</span>
        <span className="lunac-session-rail__spacer" />
        {onAddProject ? (
          <button
            type="button"
            className="lunac-session-rail__header-button"
            aria-label="添加项目"
            title="添加项目"
            onClick={onAddProject}
          >
            <svg
              width="14"
              height="14"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.9"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <path d="M3 7.5A1.5 1.5 0 0 1 4.5 6H9l2 2h8.5A1.5 1.5 0 0 1 21 9.5v8A1.5 1.5 0 0 1 19.5 19h-15A1.5 1.5 0 0 1 3 17.5z" />
              <path d="M12 11.5v5" />
              <path d="M9.5 14h5" />
            </svg>
          </button>
        ) : null}
        {onCollapse ? (
          <button
            type="button"
            className="lunac-session-rail__header-button"
            aria-label="收起会话栏"
            title="收起会话栏"
            onClick={onCollapse}
          >
            <svg
              width="14"
              height="14"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <path d="M15 5l-7 7l7 7" />
              <path d="M20 5v14" />
            </svg>
          </button>
        ) : null}
      </header>

      <div className="lunac-session-rail__divider" />

      <div className="lunac-session-rail__scroll">
        {sessions.length === 0 ? (
          <div className="lunac-session-rail__empty">暂无历史会话</div>
        ) : (
          <div className="lunac-session-rail__groups">
            {groupSessions(sessions, runningSessionIds).map((group) => {
              const expanded = collapsedGroups[group.key] !== true;
              return (
                <section
                  key={group.key}
                  className="lunac-session-rail__group"
                  data-group={group.key}
                >
                  <button
                    type="button"
                    className="lunac-session-rail__group-head"
                    aria-expanded={expanded ? "true" : "false"}
                    aria-label={`${group.label} ${group.sessions.length}`}
                    title={group.label}
                    onClick={() =>
                      setCollapsedGroups((current) => ({
                        ...current,
                        [group.key]: current[group.key] !== true,
                      }))
                    }
                  >
                    <svg
                      className="lunac-session-rail__chevron"
                      width="11"
                      height="11"
                      viewBox="0 0 24 24"
                      fill="none"
                      stroke="currentColor"
                      strokeWidth="2.2"
                      strokeLinecap="round"
                      strokeLinejoin="round"
                      aria-hidden="true"
                    >
                      <path d="M6 9l6 6l6-6" />
                    </svg>
                    <span className="lunac-session-rail__group-label">{group.label}</span>
                    <span className="lunac-session-rail__group-count">
                      {group.sessions.length}
                    </span>
                  </button>
                  {expanded ? (
                    <div className="lunac-session-rail__list" role="list" aria-label={group.label}>
                      {group.sessions.map((session) => {
                        const status: SessionStatus =
                          runningSessionIds.includes(session.id) &&
                          session.status !== "waiting_approval"
                            ? "running"
                            : session.status;
                        const activity = activityForSession(session, activities);
                        const active = session.id === activeSessionId;
                        return (
                          <div
                            key={session.id}
                            role="listitem"
                            className="lunac-session-rail__row"
                            data-session-id={session.id}
                            data-status={status}
                            data-active={active ? "true" : "false"}
                            tabIndex={0}
                            onClick={() => onSelectSession?.(session.id)}
                            onKeyDown={(event) => {
                              if (event.key === "Enter" || event.key === " ") {
                                event.preventDefault();
                                onSelectSession?.(session.id);
                              }
                            }}
                          >
                            <div className="lunac-session-rail__row-top">
                              <SessionStatusDot status={status} activity={activity} />
                              <span className="lunac-session-rail__title" title={session.title}>
                                {session.title || "未命名对话"}
                              </span>
                              <button
                                type="button"
                                className="lunac-session-rail__delete"
                                aria-label={`删除会话 ${session.title}`}
                                title="删除会话"
                                onClick={(event) => {
                                  event.stopPropagation();
                                  onDeleteSession?.(session.id);
                                }}
                              >
                                ×
                              </button>
                            </div>
                            {session.workspace || session.modifiedFiles.length > 0 ? (
                              <div className="lunac-session-rail__workspace">
                                {session.workspace ? (
                                  <>
                                    <svg
                                      width="11"
                                      height="11"
                                      viewBox="0 0 24 24"
                                      fill="none"
                                      stroke="currentColor"
                                      strokeWidth="2"
                                      strokeLinecap="round"
                                      strokeLinejoin="round"
                                      aria-hidden="true"
                                    >
                                      <path d="M3 6h7l2 2h9v11H3z" />
                                    </svg>
                                    <span className="lunac-session-rail__workspace-name">
                                      {sessionWorkspaceName(session.workspace)}
                                    </span>
                                  </>
                                ) : null}
                                <span className="lunac-session-rail__spacer" />
                                {session.modifiedFiles.length > 0 ? (
                                  <span className="lunac-session-rail__files">
                                    {session.modifiedFiles.length} 文件
                                  </span>
                                ) : null}
                              </div>
                            ) : null}
                          </div>
                        );
                      })}
                    </div>
                  ) : null}
                </section>
              );
            })}
          </div>
        )}
      </div>

      <footer className="lunac-session-rail__actions" aria-label="会话操作">
        <button
          type="button"
          className="lunac-session-rail__action"
          aria-label="新建对话"
          onClick={onNewSession}
        >
          <svg
            width="15"
            height="15"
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
          className="lunac-session-rail__action"
          aria-label="AI 设置"
          onClick={onOpenSettings}
        >
          <svg
            width="15"
            height="15"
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
    </aside>
  );
}

export const SESSION_RAIL_WIDTH = RAIL_WIDTH;

export interface SessionRailGroup {
  key: "running" | "idle";
  label: string;
  sessions: ChatSessionMeta[];
}

/**
 * Split the rail into `运行中` / `静默中`. A session that the store reports as
 * live, or that appears in `runningSessionIds`, counts as running; everything
 * else (idle / completed / resumable) is quiet.
 */
export function groupSessions(
  sessions: ReadonlyArray<ChatSessionMeta>,
  runningSessionIds: readonly string[] = [],
): SessionRailGroup[] {
  const running: ChatSessionMeta[] = [];
  const idle: ChatSessionMeta[] = [];
  for (const session of sessions) {
    const live =
      session.status === "running" ||
      session.status === "waiting_approval" ||
      runningSessionIds.includes(session.id);
    (live ? running : idle).push(session);
  }
  const groups: SessionRailGroup[] = [];
  if (running.length > 0) {
    groups.push({ key: "running", label: "运行中", sessions: running });
  }
  if (idle.length > 0) {
    groups.push({ key: "idle", label: "静默中", sessions: idle });
  }
  return groups;
}
