/**
 * 224px parallel-session rail (EM-07).
 *
 * Port of Flutter's `ChatSessionSidebar`: a 40px drag strip with no business
 * buttons, then persistent `新建对话` / `AI 设置` entries, then the session list
 * with live activity glyphs, status lines, file-count chips, one-click resume
 * and delete. It auto-collapses below 760px or while Preview is open.
 */

import { useEffect, useState, type ReactNode } from "react";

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

function ActivityGlyph({ activity }: { activity: SessionActivity | null }) {
  if (!activity || activity === "idle") {
    return null;
  }
  const label = sessionActivityLabel(activity);
  const color =
    activity === "waiting_approval" ? "var(--lunac-warning)" : "var(--lunac-accent)";
  const paths: Record<Exclude<SessionActivity, "idle">, ReactNode> = {
    thinking: (
      <>
        <circle cx="12" cy="12" r="8" />
        <circle cx="8.5" cy="12" r="0.6" fill={color} />
        <circle cx="12" cy="12" r="0.6" fill={color} />
        <circle cx="15.5" cy="12" r="0.6" fill={color} />
      </>
    ),
    editing: (
      <>
        <path d="M4 20l4.5-1l9-9l-3.5-3.5l-9 9z" />
        <path d="M14 6.5l3.5 3.5" />
      </>
    ),
    running_cmd: (
      <>
        <path d="M4 5h16v14H4z" />
        <path d="M7 9l3 3l-3 3" />
        <path d="M12.5 15h4" />
      </>
    ),
    searching: (
      <>
        <circle cx="10.5" cy="10.5" r="6" />
        <path d="M15 15l5 5" />
      </>
    ),
    waiting_approval: (
      <>
        <path d="M7 3h10" />
        <path d="M7 21h10" />
        <path d="M8 3c0 4 8 4 8 9s-8 5-8 9" />
        <path d="M16 3c0 4-8 4-8 9s8 5 8 9" />
      </>
    ),
  };
  return (
    <span
      className="lunac-session-rail__activity"
      data-activity={activity}
      title={label}
      aria-label={label}
      style={{ color }}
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
        {paths[activity as Exclude<SessionActivity, "idle">]}
      </svg>
    </span>
  );
}

function StatusLine({
  session,
  status,
  onResume,
}: {
  session: ChatSessionMeta;
  status: SessionStatus;
  onResume?: (id: string) => void;
}) {
  if (status === "resumable") {
    return (
      <div className="lunac-session-rail__status">
        <span className="lunac-session-rail__resume-chip">可断点续跑</span>
        <span className="lunac-session-rail__spacer" />
        <button
          type="button"
          className="lunac-session-rail__resume"
          aria-label={`续跑 ${session.title}`}
          onClick={(event) => {
            event.stopPropagation();
            onResume?.(session.id);
          }}
        >
          续跑
        </button>
      </div>
    );
  }
  if (status === "running" || status === "waiting_approval") {
    const waiting = status === "waiting_approval";
    return (
      <div className="lunac-session-rail__status">
        <span
          className="lunac-session-rail__dot"
          data-tone={waiting ? "warning" : "accent"}
          aria-hidden="true"
        />
        <span className={waiting ? "lunac-session-rail__waiting" : "lunac-session-rail__running"}>
          {waiting ? "待审批" : "运行中"}
        </span>
        <span className="lunac-session-rail__spacer" />
        <span className="lunac-session-rail__meta">{session.messageCount} 条</span>
      </div>
    );
  }
  if (status === "completed") {
    return (
      <div className="lunac-session-rail__status">
        <span className="lunac-session-rail__meta">已完成</span>
        <span className="lunac-session-rail__spacer" />
        <span className="lunac-session-rail__meta">{session.messageCount} 条</span>
      </div>
    );
  }
  return (
    <div className="lunac-session-rail__status">
      <span className="lunac-session-rail__meta">
        {sessionTimeLabel(session.updatedAt || session.createdAt)}
      </span>
      <span className="lunac-session-rail__spacer" />
      <span className="lunac-session-rail__meta">{session.messageCount} 条</span>
    </div>
  );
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
  onResumeSession,
  onDeleteSession,
  onCollapse,
}: SessionSidebarProps) {
  const viewport = useViewportWidth();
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
      <header className="lunac-session-rail__header" style={{ display: onCollapse ? undefined : "none" }}>
        <span className="lunac-session-rail__spacer" />
        {onCollapse ? (
          <button
            type="button"
            className="lunac-session-rail__collapse"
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
          <div className="lunac-session-rail__list" role="list">
            {sessions.map((session) => {
              const status: SessionStatus =
                runningSessionIds.includes(session.id) && session.status !== "waiting_approval"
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
                    {status === "running" || status === "waiting_approval" ? (
                      <span
                        className="lunac-session-rail__dot"
                        data-tone={status === "waiting_approval" ? "warning" : "accent"}
                        aria-hidden="true"
                      />
                    ) : null}
                    <ActivityGlyph activity={activity} />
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
                  <StatusLine session={session} status={status} onResume={onResumeSession} />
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
