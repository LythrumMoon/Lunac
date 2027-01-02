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
import { BranchMiniMap } from "./BranchMiniMap";
import { openDownloadCenterWindow } from "../../components/floatingDownloadCenterModel";

const RAIL_WIDTH = 250;
const PINNED_SESSIONS_KEY = "lunac.pinnedSessions.v1";

function readPinnedSessionIds(): string[] {
  try {
    const raw = window.localStorage.getItem(PINNED_SESSIONS_KEY);
    const parsed = raw ? (JSON.parse(raw) as string[]) : [];
    return Array.isArray(parsed) ? parsed : [];
  } catch {
    return [];
  }
}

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

/** Longest session title kept by `summarizeSessionTitle`, ellipsis included. */
export const SESSION_TITLE_MAX = 24;

/** Header written by `withAttachmentContext` in front of every attached turn. */
const ATTACHMENT_TITLE_HEADER = "[附件]";

/**
 * Drop everything an attachment block contributed to a raw question: the
 * `[附件]` header, `- name (path)` entries and any standalone path token.
 */
export function stripAttachmentNoise(text: string): string {
  const lines = (text ?? "").split(/\r?\n/);
  const kept: string[] = [];
  for (const line of lines) {
    const trimmed = line.trim();
    if (!trimmed) {
      continue;
    }
    if (trimmed.startsWith(ATTACHMENT_TITLE_HEADER)) {
      // A single-line `[附件] - a.png 帮我看看` keeps the prose after the tokens.
      const rest = trimmed
        .slice(ATTACHMENT_TITLE_HEADER.length)
        .split(/\s+/)
        .filter(Boolean)
        .filter(
          (token) =>
            !token.startsWith("-") &&
            !/^[A-Za-z]:[\\/]/.test(token) &&
            !/^\.{0,2}[\\/]/.test(token) &&
            !/\.[A-Za-z0-9]{1,6}\)?$/.test(token),
        )
        .join(" ");
      if (rest) {
        kept.push(rest);
      }
      continue;
    }
    if (trimmed.startsWith("-")) {
      continue;
    }
    kept.push(trimmed);
  }
  return kept.join(" ").replace(/\s+/g, " ").trim();
}

/** Clip a title to `SESSION_TITLE_MAX` characters without splitting a glyph pair. */
export function clipSessionTitle(text: string, max = SESSION_TITLE_MAX): string {
  const flat = (text ?? "").replace(/\s+/g, " ").trim();
  if (flat.length <= max) {
    return flat;
  }
  return `${flat.slice(0, Math.max(1, max - 1)).trimEnd()}…`;
}

/**
 * Turn-intent keywords, longest first, so a multi-turn session is titled by
 * what it actually did instead of by its first raw sentence.
 */
const SESSION_TOPICS: ReadonlyArray<{ keyword: string; label: string }> = [
  { keyword: "重构", label: "重构" },
  { keyword: "refactor", label: "重构" },
  { keyword: "修复", label: "修复" },
  { keyword: "fix", label: "修复" },
  { keyword: "bug", label: "修复" },
  { keyword: "测试", label: "测试" },
  { keyword: "test", label: "测试" },
  { keyword: "样式", label: "样式" },
  { keyword: "css", label: "样式" },
  { keyword: "界面", label: "界面" },
  { keyword: "ui", label: "界面" },
  { keyword: "会话", label: "会话" },
  { keyword: "session", label: "会话" },
  { keyword: "侧边栏", label: "侧边栏" },
  { keyword: "附件", label: "附件" },
  { keyword: "图片", label: "图片" },
  { keyword: "image", label: "图片" },
  { keyword: "性能", label: "性能" },
  { keyword: "performance", label: "性能" },
  { keyword: "日志", label: "日志" },
  { keyword: "log", label: "日志" },
  { keyword: "代理", label: "代理" },
  { keyword: "proxy", label: "代理" },
  { keyword: "搜索", label: "搜索" },
  { keyword: "search", label: "搜索" },
  { keyword: "部署", label: "部署" },
  { keyword: "deploy", label: "部署" },
  { keyword: "文档", label: "文档" },
  { keyword: "doc", label: "文档" },
  { keyword: "计划", label: "计划" },
  { keyword: "plan", label: "计划" },
  { keyword: "模板", label: "模板" },
  { keyword: "插件", label: "插件" },
  { keyword: "plugin", label: "插件" },
];

/**
 * Keyword label for one user turn, or `""` when nothing matches.
 *
 * Kept for compatibility with older callers; session titles are no longer
 * built by prefixing these labels in front of the user's sentence.
 */
export function sessionTopicFor(text: string): string {
  const lower = text.toLowerCase();
  for (const topic of SESSION_TOPICS) {
    if (lower.includes(topic.keyword)) {
      return topic.label;
    }
  }
  return "";
}

/**
 * Politeness shells that carry no topic, longest first so `请帮我看看` wins
 * over `请帮我`. A prefix is only dropped when at least 4 characters survive.
 */
const POLITE_PREFIXES: ReadonlyArray<string> = [
  "请帮我看看",
  "请帮我看下",
  "可不可以帮我",
  "可以帮我",
  "麻烦帮我",
  "帮我看看",
  "帮我看下",
  "请帮我",
  "麻烦你",
  "能不能",
  "我想让你",
  "帮我",
  "麻烦",
  "请问",
  "你好",
  "您好",
  "我想",
  "请",
];

/** Drop leading politeness words, keeping the sentence when too little is left. */
export function stripPolitePrefix(text: string): string {
  let current = (text ?? "").trim();
  for (let round = 0; round < 3; round += 1) {
    const prefix = POLITE_PREFIXES.find(
      (candidate) => current.startsWith(candidate) && current.length - candidate.length >= 4,
    );
    if (!prefix) {
      break;
    }
    current = current.slice(prefix.length).replace(/^[\s,，:：、]+/, "").trim();
  }
  return current;
}

/** `true` when the whole sentence is nothing but an http(s)/www URL. */
export function isUrlOnly(text: string): boolean {
  const trimmed = (text ?? "").trim();
  return /^(?:https?:\/\/|www\.)\S+$/i.test(trimmed);
}

/**
 * Readable stand-in for a URL-only prompt:
 * `https://huggingface.co/lj1995/GPT-SoVITS-windows-package`
 * becomes `huggingface · GPT-SoVITS-windows-package`, never the raw scheme.
 */
export function urlShortTitle(url: string, max = SESSION_TITLE_MAX): string {
  const trimmed = (url ?? "").trim();
  if (!trimmed) {
    return "";
  }
  try {
    const parsed = new URL(/^[a-z][a-z0-9+.-]*:\/\//i.test(trimmed) ? trimmed : `https://${trimmed}`);
    const labels = parsed.hostname.replace(/^www\./i, "").split(".");
    const brand = labels.length >= 2 ? labels[labels.length - 2] : labels[0];
    const segments = parsed.pathname.split("/").filter(Boolean);
    const tail = segments.length > 0 ? decodeURIComponent(segments[segments.length - 1]) : "";
    const parts = [brand ?? "", tail].filter(Boolean);
    return clipSessionTitle(parts.join(" · ") || parsed.hostname, max);
  } catch {
    return clipSessionTitle(trimmed, max);
  }
}

/** One crisp sentence from a raw user turn, attachment noise removed. */
function sessionTitleFragment(text: string, max: number): string {
  const clean = stripAttachmentNoise(text);
  if (!clean) {
    return "";
  }
  if (isUrlOnly(clean)) {
    return urlShortTitle(clean, max);
  }
  const firstClause = clean.split(/[。!?！？；;\n]|\.\s/)[0]?.trim() ?? clean;
  const source = stripPolitePrefix(firstClause || clean) || firstClause || clean;
  const words = source.split(/\s+/);
  // Chinese prose has no spaces: keep it whole, else keep leading words only.
  const picked = words.length > 1 ? words.slice(0, 4).join(" ") : source;
  return clipSessionTitle(picked, max);
}

/**
 * Provisional session title until `/api/chat/summarize-title` answers.
 *
 * The title is the user's own first sentence — attachment noise removed,
 * politeness shells stripped, URL-only prompts turned into a host + last path
 * segment. Intent keywords are never glued in front of it: no more
 * `测试 · 界面 · 11`. The result stays at or under `SESSION_TITLE_MAX`.
 */
export function summarizeSessionTitle(
  turns: ReadonlyArray<{ user?: string }> | undefined,
  fallbackTitle = "",
): string {
  const questions: string[] = [];
  for (const turn of turns ?? []) {
    const clean = stripAttachmentNoise(turn.user ?? "");
    if (clean) {
      questions.push(clean);
    }
  }
  const fallback = clipSessionTitle(stripAttachmentNoise(fallbackTitle));
  if (questions.length === 0) {
    return fallback || "未命名对话";
  }
  const subject = sessionTitleFragment(questions[0], SESSION_TITLE_MAX);
  return subject || fallback || "未命名对话";
}


/** Live progress line for the hover-expanded session card. */
export function sessionProgressLabel(
  status: SessionStatus,
  activity: SessionActivity | null,
  session?: ChatSessionMeta,
): string {
  const running = status === "running" || status === "waiting_approval";
  if (running) {
    if (activity && activity !== "idle") {
      return `正在${sessionActivityLabel(activity)}`;
    }
    return status === "waiting_approval" ? "等待审批" : "正在思考";
  }
  if (session?.interruptedPrompt) {
    return "可继续";
  }
  if (status === "completed") {
    return "已完成";
  }
  return "空闲";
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

/**
 * Standalone confirmation modal for `删除会话`. Rendered by the rail itself so
 * the row click never has to be re-interpreted by the host: the `×` only opens
 * the dialog, and `onDeleteSession` fires once the user confirms.
 */
function DeleteSessionConfirm({
  title,
  onCancel,
  onConfirm,
}: {
  title: string;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  return (
    <div
      className="lunac-session-rail__confirm"
      data-testid="session-delete-confirm"
      onClick={(event) => event.stopPropagation()}
      onKeyDown={(event) => {
        event.stopPropagation();
        if (event.key === "Escape") {
          event.preventDefault();
          onCancel();
        }
      }}
    >
      <div className="lunac-session-rail__confirm-scrim" aria-hidden="true" onClick={onCancel} />
      <div
        className="lunac-session-rail__confirm-card"
        role="dialog"
        aria-modal="true"
        aria-labelledby="lunac-session-delete-title"
        aria-describedby="lunac-session-delete-body"
      >
        <h2 className="lunac-session-rail__confirm-title" id="lunac-session-delete-title">
          删除会话
        </h2>
        <p className="lunac-session-rail__confirm-body" id="lunac-session-delete-body">
          {`确定要删除会话「${title}」及其历史记录吗？此操作无法撤销。`}
        </p>
        <div className="lunac-session-rail__confirm-actions">
          <button
            type="button"
            className="lunac-session-rail__confirm-button"
            data-variant="ghost"
            autoFocus
            onClick={onCancel}
          >
            取消
          </button>
          <button
            type="button"
            className="lunac-session-rail__confirm-button"
            data-variant="danger"
            onClick={onConfirm}
          >
            确认删除
          </button>
        </div>
      </div>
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
  /** Session waiting for the delete confirmation; `null` = no modal. */
  const [pendingDelete, setPendingDelete] = useState<{ id: string; title: string } | null>(null);
  const [searchQuery, setSearchQuery] = useState("");
  const [searchOpen, setSearchOpen] = useState(false);
  const [railFilter, setRailFilter] = useState<"all" | "running" | "unread">("all");
  const [pinnedIds, setPinnedIds] = useState<string[]>(() => readPinnedSessionIds());
  const [lastReadMap, setLastReadMap] = useState<Record<string, number>>(() => {
    try {
      const raw = window.localStorage.getItem("lunac.session.lastReadAt.v1");
      if (raw) return JSON.parse(raw) as Record<string, number>;
    } catch {
      // ignore
    }
    return {};
  });
  const markSessionRead = (id: string) => {
    if (!id) return;
    const now = Date.now();
    setLastReadMap((prev) => {
      if ((prev[id] ?? 0) >= now - 1000) return prev;
      const next = { ...prev, [id]: now };
      try {
        window.localStorage.setItem("lunac.session.lastReadAt.v1", JSON.stringify(next));
      } catch {
        // ignore
      }
      return next;
    });
  };
  useEffect(() => {
    if (activeSessionId) {
      markSessionRead(activeSessionId);
    }
  }, [activeSessionId]);
  const isSessionUnread = (session: ChatSessionMeta, status: SessionStatus, isActive: boolean): boolean => {
    if (isActive || status === "running" || status === "waiting_approval") return false;
    if (runningSessionIds.includes(session.id)) return false;
    if (status !== "completed") return false;
    const t = (session.title ?? "").trim();
    if (!t || t === "新对话" || t === "未命名对话") return false;
    const seenAt = lastReadMap[session.id] ?? 0;
    // 读过的会话仅在有新完成更新时亮绿点；未读过的新会话仅在最近 10 分钟内刚完成时提示待查，
    // 避免历史久远会话一次性铺满绿点。
    if (seenAt > 0) {
      return session.updatedAt > seenAt;
    }
    return Date.now() - session.updatedAt < 10 * 60 * 1000;
  };
  const togglePinSession = (id: string) => {
    setPinnedIds((prev) => {
      const next = prev.includes(id) ? prev.filter((item) => item !== id) : [id, ...prev];
      try {
        window.localStorage.setItem(PINNED_SESSIONS_KEY, JSON.stringify(next));
      } catch {
        // Ignore storage quota errors.
      }
      return next;
    });
  };
  if (collapsed || shouldAutoCollapse(viewport, previewOpen)) {
    return null;
  }

  const confirmDelete = () => {
    if (!pendingDelete) {
      return;
    }
    const { id } = pendingDelete;
    setPendingDelete(null);
    onDeleteSession?.(id);
  };

  return (
    <>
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
        {sessions.length > 0 ? (
          <button
            type="button"
            className="lunac-session-rail__header-button lunac-session-rail__search-toggle"
            data-active={searchOpen ? "true" : "false"}
            aria-pressed={searchOpen}
            aria-label={searchOpen ? "收起会话搜索" : "搜索会话"}
            title={searchOpen ? "收起会话搜索" : "搜索会话"}
            onClick={() => {
              setSearchOpen((prev) => {
                if (prev) setSearchQuery("");
                return !prev;
              });
            }}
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
              <circle cx="11" cy="11" r="7" />
              <path d="M16.5 16.5L21 21" />
            </svg>
          </button>
        ) : null}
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

      {sessions.length > 0 ? (
        <div className="lunac-session-rail__filters" role="tablist" aria-label="会话状态筛选">
          {(
            [
              { id: "all", label: "全部" },
              { id: "running", label: "进行中" },
              { id: "unread", label: "待查" },
            ] as const
          ).map((f) => (
            <button
              key={f.id}
              type="button"
              role="tab"
              aria-selected={railFilter === f.id}
              className="lunac-session-rail__filter-pill"
              data-active={railFilter === f.id ? "true" : "false"}
              onClick={() => setRailFilter(f.id)}
            >
              {f.label}
            </button>
          ))}
        </div>
      ) : null}

      {sessions.length > 0 && searchOpen ? (
        <div className="lunac-session-rail__search">
          <svg
            className="lunac-session-rail__search-icon"
            width="12"
            height="12"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            aria-hidden="true"
          >
            <circle cx="11" cy="11" r="7" />
            <path d="M16.5 16.5L21 21" />
          </svg>
          <input
            type="text"
            autoFocus
            className="lunac-session-rail__search-input"
            aria-label="搜索历史会话"
            placeholder="搜索会话…"
            spellCheck={false}
            value={searchQuery}
            onChange={(event) => setSearchQuery(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Escape") {
                setSearchQuery("");
                setSearchOpen(false);
              }
            }}
          />
          {searchQuery ? (
            <button
              type="button"
              className="lunac-session-rail__search-clear"
              aria-label="清空搜索"
              onClick={() => setSearchQuery("")}
            >
              ×
            </button>
          ) : null}
        </div>
      ) : null}

      <div className="lunac-session-rail__scroll">
        {sessions.length === 0 ? (
          <div className="lunac-session-rail__empty">暂无历史会话</div>
        ) : (() => {
          const needle = searchQuery.trim().toLowerCase();
          const visibleSessions = needle
            ? sessions.filter((item) => {
                const title = (item.title ?? "").toLowerCase();
                const ws = (item.workspace ?? "").toLowerCase();
                return title.includes(needle) || ws.includes(needle);
              })
            : sessions;
          if (visibleSessions.length === 0) {
            return <div className="lunac-session-rail__empty">没有匹配的会话</div>;
          }
          return (
          <>
          <BranchMiniMap
            sessions={sessions.map((item) => ({
              id: item.id,
              title:
                clipSessionTitle(stripAttachmentNoise(item.title) || item.title || "未命名对话") ||
                "未命名对话",
            }))}
            activeSessionId={activeSessionId}
            onSelectSession={onSelectSession}
          />
          <div className="lunac-session-rail__groups">
            {groupSessions(visibleSessions, runningSessionIds).map((group) => {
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
                      {[...group.sessions]
                        .sort((a, b) => Number(pinnedIds.includes(b.id)) - Number(pinnedIds.includes(a.id)))
                        .map((session) => {
                        const isPinned = pinnedIds.includes(session.id);
                        const status: SessionStatus =
                          runningSessionIds.includes(session.id) &&
                          session.status !== "waiting_approval"
                            ? "running"
                            : session.status;
                        const activity = activityForSession(session, activities);
                        const active = session.id === activeSessionId;
                        const unread = isSessionUnread(session, status, active);
                        if (
                          railFilter === "running" &&
                          status !== "running" &&
                          status !== "waiting_approval"
                        ) {
                          return null;
                        }
                        if (railFilter === "unread" && !unread) {
                          return null;
                        }
                        const visualState =
                          status === "waiting_approval"
                            ? "waiting"
                            : status === "running"
                              ? "running"
                              : unread
                                ? "unread"
                                : "read";
                        // Stored meta titles may still be a raw `[附件] ...` block.
                        const displayTitle =
                          clipSessionTitle(
                            stripAttachmentNoise(session.title) ||
                              session.title ||
                              "未命名对话",
                          ) || "未命名对话";
                        return (
                          <div
                            key={session.id}
                            role="listitem"
                            aria-label={displayTitle}
                            className="lunac-session-rail__row"
                            data-session-id={session.id}
                            data-status={status}
                            data-visual-state={visualState}
                            data-active={active ? "true" : "false"}
                            tabIndex={0}
                            onClick={() => {
                              markSessionRead(session.id);
                              onSelectSession?.(session.id);
                            }}
                            onKeyDown={(event) => {
                              if (event.key === "Enter" || event.key === " ") {
                                event.preventDefault();
                                markSessionRead(session.id);
                                onSelectSession?.(session.id);
                              }
                            }}
                          >
                            <div
                              className="lunac-session-rail__row-top"
                              data-activity={activity}
                            >
                              {visualState === "unread" || visualState === "waiting" ? (
                                <SessionStatusDot
                                  status={visualState === "waiting" ? "waiting_approval" : "completed"}
                                  activity={activity}
                                />
                              ) : null}
                              <span className="lunac-session-rail__title" title={displayTitle}>
                                {displayTitle}
                              </span>
                              <button
                                type="button"
                                className="lunac-session-rail__star"
                                data-pinned={isPinned ? "true" : "false"}
                                aria-label={isPinned ? `取消置顶 ${displayTitle}` : `置顶会话 ${displayTitle}`}
                                title={isPinned ? "取消置顶" : "星标置顶"}
                                onClick={(event) => {
                                  event.stopPropagation();
                                  event.preventDefault();
                                  togglePinSession(session.id);
                                }}
                              >
                                <svg
                                  width="11"
                                  height="11"
                                  viewBox="0 0 24 24"
                                  fill={isPinned ? "currentColor" : "none"}
                                  stroke="currentColor"
                                  strokeWidth="2"
                                  strokeLinecap="round"
                                  strokeLinejoin="round"
                                  aria-hidden="true"
                                >
                                  <polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2" />
                                </svg>
                              </button>
                              <button
                                type="button"
                                className="lunac-session-rail__delete"
                                aria-label={`删除会话 ${displayTitle}`}
                                title="删除会话"
                                onClick={(event) => {
                                  // The `×` must never also select the row.
                                  event.stopPropagation();
                                  event.preventDefault();
                                  setPendingDelete({ id: session.id, title: displayTitle });
                                }}
                              >
                                ×
                              </button>
                            </div>
                            {/* Hover / focus expands the card DOWNWARD: the 0fr -> 1fr
                                track grows smoothly and reveals workspace + progress. */}
                            <div className="lunac-session-rail__reveal">
                              <div className="lunac-session-rail__reveal-inner">
                                <div className="lunac-session-rail__workspace">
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
                                  <span
                                    className="lunac-session-rail__workspace-name"
                                    title={session.workspace || undefined}
                                  >
                                    {sessionWorkspaceName(session.workspace)}
                                  </span>
                                </div>
                                <div
                                  className="lunac-session-rail__progress"
                                  data-testid="session-progress"
                                >
                                  <span className="lunac-session-rail__progress-activity">
                                    {sessionProgressLabel(status, activity, session)}
                                  </span>
                                  {session.modifiedFiles.length > 0 ? (
                                    <span className="lunac-session-rail__files">
                                      {session.modifiedFiles.length} 文件
                                    </span>
                                  ) : null}
                                  <span className="lunac-session-rail__spacer" />
                                  <span className="lunac-session-rail__updated">
                                    {sessionTimeLabel(session.updatedAt)}
                                  </span>
                                </div>
                              </div>
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  ) : null}
                </section>
              );
            })}
          </div>
          </>
          );
        })()}
      </div>

      <footer className="lunac-session-rail__actions lunac-session-rail__actions--compact" aria-label="会话操作">
        <button
          type="button"
          className="lunac-session-rail__action lunac-session-rail__action--primary"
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
          className="lunac-session-rail__action lunac-session-rail__action--icon"
          aria-label="下载中心"
          title="下载中心"
          data-testid="session-rail-download-center"
          onClick={() => openDownloadCenterWindow("ai")}
        >
          <svg
            width="15"
            height="15"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.9"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M12 4v11" />
            <path d="M7 11l5 5 5-5" />
            <path d="M5 20h14" />
          </svg>
        </button>
        <button
          type="button"
          className="lunac-session-rail__action lunac-session-rail__action--icon"
          aria-label="AI 设置"
          title="AI 设置"
          onClick={onOpenSettings}
        >
          <svg
            width="15"
            height="15"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.9"
            strokeLinecap="round"
            aria-hidden="true"
          >
            <circle cx="8" cy="12" r="3" />
            <path d="M11 12h9" />
            <path d="M17 9v6" />
          </svg>
        </button>
      </footer>
      </aside>
      {pendingDelete ? (
        <DeleteSessionConfirm
          title={pendingDelete.title}
          onCancel={() => setPendingDelete(null)}
          onConfirm={confirmDelete}
        />
      ) : null}
    </>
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
