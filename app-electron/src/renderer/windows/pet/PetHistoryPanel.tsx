/**
 * 桌宠控制台「对话」页签。
 *
 * 只读桌宠的独立会话库（1 人格 1 会话，`state/pet-sessions/<personaId>.json`）：
 * `GET /api/pet/personas` 拿人格清单与当前人格，逐个人格读
 * `GET /api/pet/sessions?personaId=<id>` 算消息条数，选中后再读该人格的完整
 * 「我 / 桌宠」对话记录；清空当前人格走 `POST /api/pet/sessions/clear`。
 * 主聊天记录（`/api/chat/history`）与本页签没有任何关系，绝不回退到它。
 */

import { useEffect, useState } from "react";

import { daemonGetJson, daemonPostJson } from "../../api/daemonBridge";

/** 「对话」页签里的一行会话（= 一个桌宠人格的独立会话）。 */
export interface PetHistorySession {
  /** 人格 id，同时是会话文件名。 */
  id: string;
  /** 人格名称。 */
  title: string;
  /** 最近一条对话的时间（毫秒，0 = 还没有对话）。 */
  updatedAt: number;
  /** 该人格会话里的消息条数（我 + 桌宠）。 */
  messageCount: number;
  /** 是否为当前激活人格。 */
  active: boolean;
}

/** 一条会话消息（只留展示用的角色 + 纯文本）。 */
export interface PetHistoryMessage {
  role: "user" | "assistant";
  text: string;
  /** 切片 S3：这一条是桌宠主动陪伴说出来的（没有对应的「我」消息）。 */
  proactive?: boolean;
  /** 切片 W4：这一条是结构化触碰事件（`[PET_EVENT]`）引出来的回应。 */
  touch?: boolean;
}

/** 落盘的一轮对话：`state/pet-sessions/<id>.json` 里的 `turns[]`。 */
interface RawTurn {
  user?: unknown;
  answer?: unknown;
  at?: unknown;
}

function normalizeTurns(value: unknown): RawTurn[] {
  if (!Array.isArray(value)) {
    return [];
  }
  return value.filter((item): item is RawTurn => Boolean(item) && typeof item === "object");
}

/**
 * 主动陪伴那一轮的 `user` 只有两种形态：空串，或旧版残留的长内部提示词。
 * 后者在展示层直接吞掉，旧历史立刻变干净。
 */
const PROACTIVE_INTERNAL_PREFIXES: ReadonlyArray<string> = [
  "你正在实时陪伴用户，下面是你此刻能感知到的屏幕上下文",
  "你正在实时陪伴用户",
  // 切片 W4：结构化触碰事件的内部提示词，绝不把原始 JSON 当成「我」的消息展示。
  "[PET_EVENT]",
];

function isProactiveTurn(user: string): boolean {
  if (!user) {
    return true;
  }
  return PROACTIVE_INTERNAL_PREFIXES.some((prefix) => user.startsWith(prefix));
}

/** 切片 W4：触碰事件那一轮的 `user` 以 `[PET_EVENT]` 开头，展示成「触摸互动」微徽标。 */
function isTouchTurn(user: string): boolean {
  return user.startsWith("[PET_EVENT]");
}

/** 一轮对话展开成 `我` + `桌宠` 两条消息（空白的直接丢掉）。 */
function turnsToMessages(turns: RawTurn[]): PetHistoryMessage[] {
  const out: PetHistoryMessage[] = [];
  for (const turn of turns) {
    const user = typeof turn.user === "string" ? turn.user.trim() : "";
    const answer = typeof turn.answer === "string" ? turn.answer.trim() : "";
    // 切片 S3：主动陪伴不渲染「我」的空气泡，只留桌宠回复 + 「主动陪伴」微徽标。
    const proactive = isProactiveTurn(user);
    const touch = isTouchTurn(user);
    if (!proactive && user) {
      out.push({ role: "user", text: user });
    }
    if (answer) {
      const message: PetHistoryMessage = { role: "assistant", text: answer };
      if (proactive) {
        message.proactive = true;
      }
      if (touch) {
        message.touch = true;
      }
      out.push(message);
    }
  }
  return out;
}

function lastTurnAt(turns: RawTurn[]): number {
  let latest = 0;
  for (const turn of turns) {
    if (typeof turn.at === "number" && turn.at > latest) {
      latest = turn.at;
    }
  }
  return latest;
}

/** 列表里的最近时间：紧凑固定格式 `MM-DD HH:mm`，没有记录时给一条短横。 */
function formatStamp(ms: number): string {
  if (!(ms > 0)) {
    return "—";
  }
  const date = new Date(ms);
  const pad = (value: number) => String(value).padStart(2, "0");
  return `${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

/** 读一个人格的会话：先走 daemon 的查询参数路由，再兼容 RESTful 路径形态。 */
async function petSessionsGet(personaId: string): Promise<RawTurn[]> {
  const routes = [
    `/api/pet/sessions?personaId=${encodeURIComponent(personaId)}`,
    `/api/pet/sessions/${encodeURIComponent(personaId)}`,
  ];
  let last: unknown = null;
  for (const route of routes) {
    try {
      const payload = await daemonGetJson<{ turns?: unknown }>(route);
      return normalizeTurns(payload?.turns);
    } catch (cause: unknown) {
      last = cause;
    }
  }
  throw last instanceof Error ? last : new Error("读取桌宠会话失败");
}

/** 人格清单 + 当前激活人格（`GET /api/pet/personas` 回 `{ ok, personas, activeId }`）。 */
async function loadPetPersonas(): Promise<{
  personas: Array<{ id: string; name: string }>;
  activeId: string;
}> {
  const payload = await daemonGetJson<{ personas?: unknown; activeId?: unknown }>("/api/pet/personas");
  const raw = Array.isArray(payload?.personas) ? payload.personas : [];
  const personas = raw
    .filter((item): item is Record<string, unknown> => Boolean(item) && typeof item === "object")
    .map((item, index) => {
      const id = typeof item.id === "string" && item.id ? item.id : `persona-${index}`;
      const name = typeof item.name === "string" && item.name.trim() ? item.name.trim() : id;
      return { id, name };
    });
  const activeId = typeof payload?.activeId === "string" ? payload.activeId : "";
  return { personas, activeId };
}

/** 会话列表：每个人格一行，消息条数按各自会话文件里的 `turns` 算。 */
export async function loadPetHistorySessions(): Promise<PetHistorySession[]> {
  const { personas, activeId } = await loadPetPersonas();
  return Promise.all(
    personas.map(async (persona) => {
      // 单个人格读失败不该拖垮整张列表：当空会话处理。
      const turns = await petSessionsGet(persona.id).catch(() => [] as RawTurn[]);
      return {
        id: persona.id,
        title: persona.name,
        updatedAt: lastTurnAt(turns),
        messageCount: turnsToMessages(turns).length,
        active: activeId === persona.id,
      };
    }),
  );
}

/** 选中人格的完整对话记录。 */
export async function loadPetHistoryMessages(personaId: string): Promise<PetHistoryMessage[]> {
  const turns = await petSessionsGet(personaId);
  return turnsToMessages(turns);
}

/** 清空当前人格的历史（daemon 的动作路由，body 带 `personaId`）。 */
export async function clearPetHistorySession(personaId: string): Promise<void> {
  await daemonPostJson("/api/pet/sessions/clear", { personaId });
}

export interface PetHistoryPanelProps {
  /** 轻提示（复制成功 / 失败），接在控制台现有的 `flash` 上。 */
  onNotice?: (text: string, isError?: boolean) => void;
  /** 外部指定当前人格 id（「人格与对话」中枢里由左侧人格栏驱动）。 */
  personaId?: string;
  /** 嵌入中枢时为 true：隐藏左侧重复的人格会话栏，只留右侧对话记录。 */
  embedded?: boolean;
}

export function PetHistoryPanel({ onNotice, personaId, embedded = false }: PetHistoryPanelProps) {
  const [sessions, setSessions] = useState<PetHistorySession[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [query, setQuery] = useState("");
  const [activeId, setActiveId] = useState("");
  const [messages, setMessages] = useState<PetHistoryMessage[]>([]);
  const [messagesLoading, setMessagesLoading] = useState(false);
  const [confirmClear, setConfirmClear] = useState(false);
  /** 递增即重新拉一次会话列表（刷新 / 清空之后）。 */
  const [nonce, setNonce] = useState(0);

  // 外部人格切换：同步选中人格并重拉该人格的消息列表。
  useEffect(() => {
    if (!personaId) {
      return;
    }
    setActiveId(personaId);
    setConfirmClear(false);
    setNonce((value) => value + 1);
  }, [personaId]);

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
        setActiveId((current) => {
          if (current && list.some((item) => item.id === current)) {
            return current;
          }
          return list.find((item) => item.active)?.id ?? list[0]?.id ?? "";
        });
      })
      .catch((cause: unknown) => {
        if (cancelled) {
          return;
        }
        setSessions([]);
        setMessages([]);
        setError(cause instanceof Error ? cause.message : "读取桌宠会话失败");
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

  // 清空要二次确认：3 秒内不再点就自动退回普通态。
  useEffect(() => {
    if (!confirmClear) {
      return undefined;
    }
    const timer = setTimeout(() => setConfirmClear(false), 3000);
    return () => clearTimeout(timer);
  }, [confirmClear]);

  const needle = query.trim().toLowerCase();
  const visibleSessions = needle
    ? sessions.filter((item) => `${item.title} ${item.id}`.toLowerCase().includes(needle))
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

  /** 清空当前人格的历史：第一次点击进入确认态，再点一次才真的删。 */
  const clearActive = () => {
    if (!activeId) {
      return;
    }
    if (!confirmClear) {
      setConfirmClear(true);
      return;
    }
    setConfirmClear(false);
    void clearPetHistorySession(activeId)
      .then(() => {
        onNotice?.(`已清空「${activeSession?.title ?? activeId}」的历史`);
        setMessages([]);
        setNonce((value) => value + 1);
      })
      .catch((cause: unknown) => {
        onNotice?.(cause instanceof Error ? cause.message : "清空历史失败", true);
      });
  };

  const peerName = activeSession?.title ?? "桌宠";

  return (
    <div
      className="lunac-pet-history"
      data-testid="pet-history-card"
      data-embedded={embedded ? "true" : "false"}
    >
      {embedded ? null : (
      <aside className="lunac-pet-history__side">
        <div className="lunac-pet-history__side-head">
          <input
            className="lunac-pet-input lunac-pet-history__search"
            placeholder="搜索人格"
            aria-label="搜索桌宠人格"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
          />
        </div>
        <div className="lunac-pet-history__list" data-testid="pet-history-list">
          {visibleSessions.length === 0 ? (
            <div className="lunac-pet-empty">
              {loading ? "正在读取桌宠会话…" : "没有匹配的桌宠人格"}
            </div>
          ) : (
            visibleSessions.map((item) => {
              const selected = item.id === activeId;
              return (
                <button
                  key={item.id}
                  type="button"
                  className="lunac-pet-history__item"
                  data-active={selected ? "true" : "false"}
                  aria-pressed={selected}
                  onClick={() => {
                    setActiveId(item.id);
                    setConfirmClear(false);
                  }}
                >
                  <span className="lunac-pet-history__item-top">
                    <span
                      className="lunac-pet-history__dot"
                      data-on={item.active ? "true" : "false"}
                      aria-hidden="true"
                    />
                    <span className="lunac-pet-history__name" title={item.title}>
                      {item.title}
                    </span>
                    <span className="lunac-pet-history__count">{item.messageCount}</span>
                  </span>
                  <span className="lunac-pet-history__time">{formatStamp(item.updatedAt)}</span>
                </button>
              );
            })
          )}
        </div>
      </aside>
      )}
      <section className="lunac-pet-history__main">
        <header className="lunac-pet-history__bar">
          <h3 className="lunac-pet-history__title" title={activeSession?.title}>
            {activeSession ? activeSession.title : "桌宠对话"}
          </h3>
          <div className="lunac-pet-history__actions">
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
              复制
            </button>
            <button
              type="button"
              className="lunac-pet-btn lunac-pet-btn--danger"
              data-testid="pet-history-clear"
              disabled={!activeId}
              onClick={clearActive}
            >
              {confirmClear ? "确认清空" : "清空"}
            </button>
          </div>
        </header>
        {error ? (
          <div className="lunac-pet-note lunac-pet-history__error" role="alert">
            读取桌宠会话失败：{error}
          </div>
        ) : null}
        <div className="lunac-pet-history__stream" data-testid="pet-history-messages">
          {!activeSession ? (
            <div className="lunac-pet-history__empty">
              {embedded ? "当前人格还没有对话记录" : "选择左侧一个桌宠人格"}
            </div>
          ) : messagesLoading ? (
            <div className="lunac-pet-history__empty">正在读取消息记录…</div>
          ) : messages.length === 0 ? (
            <div className="lunac-pet-history__empty">还没有对话记录</div>
          ) : (
            messages.map((message, index) => (
              <div
                key={`${activeSession.id}-${index}`}
                className="lunac-pet-history__msg"
                data-role={message.role}
              >
                <span className="lunac-pet-history__who">
                  {message.role === "user" ? "我" : peerName}
                  {message.proactive ? (
                    <span
                      data-proactive-badge="true"
                      style={{
                        display: "inline-block",
                        marginLeft: 6,
                        padding: "0 5px",
                        border: "1px solid var(--lunac-pet-border)",
                        borderRadius: "var(--lunac-pet-radius-sm)",
                        fontSize: 10.5,
                        lineHeight: 1.7,
                        fontWeight: 400,
                        color: "var(--lunac-pet-muted)",
                      }}
                    >
                      {message.touch ? "触摸互动" : "主动陪伴"}
                    </span>
                  ) : null}
                </span>
                <div className="lunac-pet-history__bubble">{message.text}</div>
              </div>
            ))
          )}
        </div>
      </section>
    </div>
  );
}
