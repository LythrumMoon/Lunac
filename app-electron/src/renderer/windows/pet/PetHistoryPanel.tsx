/**
 * 桌宠控制台「对话」页签。
 *
 * 从 daemon 读会话历史（与主聊天同源：`GET /api/chat/history` 列表 +
 * `GET /api/chat/history/:id` 单会话），优先只列桌宠会话，一条都认不出来时
 * 退回全部会话。样式全部复用 `styles/pet.css` 的深色卡片类，不新增 class。
 */

import { useEffect, useState } from "react";

import { daemonGetJson } from "../../api/daemonBridge";

/** 「对话」页签里的一行会话。 */
export interface PetHistorySession {
  id: string;
  title: string;
  updatedAt: number;
  messageCount: number;
  workspace: string;
}

/** 一条会话消息（只留展示用的角色 + 纯文本）。 */
export interface PetHistoryMessage {
  role: "user" | "assistant";
  text: string;
}

/** 桌宠会话判定：id / 标题 / 工作区里带 `pet`（独立词）或中文「桌宠」。 */
export function isPetHistorySession(session: {
  id: string;
  title: string;
  workspace: string;
}): boolean {
  const hay = `${session.id} ${session.title} ${session.workspace}`;
  return /(^|[^a-z])pet([^a-z]|$)|桌宠/i.test(hay);
}

/** 把一条落盘消息的 `content`（字符串 / 块数组）展成纯文本。 */
function historyMessageText(message: Record<string, unknown>): string {
  const content = message.content;
  if (typeof content === "string") {
    return content;
  }
  if (Array.isArray(content)) {
    return content
      .map((block) => {
        if (typeof block === "string") {
          return block;
        }
        if (block && typeof block === "object") {
          const text = (block as Record<string, unknown>).text;
          return typeof text === "string" ? text : "";
        }
        return "";
      })
      .filter(Boolean)
      .join("\n");
  }
  const fallback = message.text;
  return typeof fallback === "string" ? fallback : "";
}

/** 会话列表：优先只要桌宠会话；一条都认不出来时退回全部会话（宁可见错，不可空白）。 */
export async function loadPetHistorySessions(): Promise<PetHistorySession[]> {
  const payload = await daemonGetJson<{ sessions?: Array<Record<string, unknown>> }>(
    "/api/chat/history",
  );
  const raw = Array.isArray(payload?.sessions) ? payload.sessions : [];
  const all: PetHistorySession[] = raw.map((item, index) => ({
    id: String(item.id ?? `session-${index}`),
    title: String(item.title ?? "未命名会话"),
    updatedAt: typeof item.updatedAt === "number" ? item.updatedAt : 0,
    messageCount: typeof item.messageCount === "number" ? item.messageCount : 0,
    workspace: typeof item.workspace === "string" ? item.workspace : "",
  }));
  const petOnly = all.filter(isPetHistorySession);
  return petOnly.length > 0 ? petOnly : all;
}

/** 选中会话的消息记录：`GET /api/chat/history/:id` 回答 `{ ok, session }`。 */
export async function loadPetHistoryMessages(id: string): Promise<PetHistoryMessage[]> {
  const payload = await daemonGetJson<{ session?: { messages?: unknown } }>(
    `/api/chat/history/${encodeURIComponent(id)}`,
  );
  const raw = Array.isArray(payload?.session?.messages) ? payload.session.messages : [];
  return raw
    .map((entry) => {
      const message = (entry ?? {}) as Record<string, unknown>;
      const role: PetHistoryMessage["role"] = message.role === "user" ? "user" : "assistant";
      return { role, text: historyMessageText(message) };
    })
    .filter((message) => message.text.trim().length > 0);
}

export interface PetHistoryPanelProps {
  /** 轻提示（复制成功 / 失败），接在控制台现有的 `flash` 上。 */
  onNotice?: (text: string, isError?: boolean) => void;
}

export function PetHistoryPanel({ onNotice }: PetHistoryPanelProps) {
  const [sessions, setSessions] = useState<PetHistorySession[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [query, setQuery] = useState("");
  const [activeId, setActiveId] = useState("");
  const [messages, setMessages] = useState<PetHistoryMessage[]>([]);
  const [messagesLoading, setMessagesLoading] = useState(false);
  /** 递增即重新拉一次会话列表（刷新按钮）。 */
  const [nonce, setNonce] = useState(0);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError("");
    void loadPetHistorySessions()
      .then((list) => {
        if (cancelled) {
          return;
        }
        setSessions(list);
        setActiveId((current) =>
          current && list.some((item) => item.id === current) ? current : (list[0]?.id ?? ""),
        );
      })
      .catch((cause: unknown) => {
        if (cancelled) {
          return;
        }
        setSessions([]);
        setMessages([]);
        setError(cause instanceof Error ? cause.message : "加载对话历史失败");
      })
      .finally(() => {
        if (!cancelled) {
          setLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [nonce]);

  useEffect(() => {
    if (!activeId) {
      setMessages([]);
      return undefined;
    }
    let cancelled = false;
    setMessagesLoading(true);
    void loadPetHistoryMessages(activeId)
      .then((list) => {
        if (!cancelled) {
          setMessages(list);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setMessages([]);
        }
      })
      .finally(() => {
        if (!cancelled) {
          setMessagesLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [activeId, nonce]);

  const needle = query.trim().toLowerCase();
  const visibleSessions = needle
    ? sessions.filter((item) => `${item.title} ${item.workspace}`.toLowerCase().includes(needle))
    : sessions;
  const activeSession = sessions.find((item) => item.id === activeId) ?? null;

  /** 复制当前选中会话的全部消息（逐条 `角色：内容`）。 */
  const copyTranscript = () => {
    const text = messages
      .map((message) => `${message.role === "user" ? "我" : "桌宠"}：${message.text}`)
      .join("\n\n");
    if (!text.trim()) {
      onNotice?.("当前会话没有可复制的内容", true);
      return;
    }
    void navigator.clipboard?.writeText(text).then(
      () => onNotice?.("已复制当前对话内容"),
      () => onNotice?.("复制失败", true),
    );
  };

  return (
    <div className="lunac-pet-card" data-testid="pet-history-card">
      <div className="lunac-pet-card__head">
        <h3 className="lunac-pet-card__title">桌宠对话历史</h3>
      </div>
      <div className="lunac-pet-toolbar">
        <input
          className="lunac-pet-input lunac-pet-input--search"
          placeholder="搜索会话标题 / 工作区…"
          aria-label="搜索对话历史"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
        />
        <button
          type="button"
          className="lunac-pet-btn"
          data-testid="pet-history-refresh"
          onClick={() => setNonce((value) => value + 1)}
        >
          {loading ? "加载中…" : "刷新"}
        </button>
        <button
          type="button"
          className="lunac-pet-btn"
          data-testid="pet-history-copy"
          disabled={messages.length === 0}
          onClick={copyTranscript}
        >
          复制内容
        </button>
      </div>
      {error ? (
        <div className="lunac-pet-note" role="alert">
          读取对话历史失败：{error}
        </div>
      ) : null}
      <div className="lunac-pet-rows" data-testid="pet-history-list">
        {visibleSessions.length === 0 ? (
          <div className="lunac-pet-empty">
            {loading ? "正在读取对话历史…" : "没有匹配的对话会话"}
          </div>
        ) : (
          visibleSessions.map((item) => (
            <button
              key={item.id}
              type="button"
              className="lunac-pet-row"
              data-active={item.id === activeId ? "true" : "false"}
              aria-pressed={item.id === activeId}
              onClick={() => setActiveId(item.id)}
            >
              <span className="lunac-pet-row__name">{item.title}</span>
              <span className="lunac-pet-note">
                {item.messageCount} 条
                {item.updatedAt > 0 ? ` · ${new Date(item.updatedAt).toLocaleString()}` : ""}
              </span>
            </button>
          ))
        )}
      </div>
      <div className="lunac-pet-rows" data-testid="pet-history-messages">
        {!activeSession ? (
          <div className="lunac-pet-empty">选择上方一条会话查看消息记录</div>
        ) : messagesLoading ? (
          <div className="lunac-pet-empty">正在读取消息记录…</div>
        ) : messages.length === 0 ? (
          <div className="lunac-pet-empty">这条会话没有可展示的消息</div>
        ) : (
          messages.map((message, index) => (
            <div
              key={`${activeSession.id}-${index}`}
              className="lunac-pet-row"
              data-role={message.role}
            >
              <span className="lunac-pet-field__label">{message.role === "user" ? "我" : "桌宠"}</span>
              <span className="lunac-pet-note">{message.text}</span>
            </div>
          ))
        )}
      </div>
      <div className="lunac-pet-note">
        对话历史与主聊天同源，优先只列桌宠会话；一条桌宠标记都认不出来时列出全部会话。
      </div>
    </div>
  );
}
