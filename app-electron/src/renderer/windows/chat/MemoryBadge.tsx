/**
 * Transparent Memory Citation Micro-Badge (对话内透明记忆溯源徽章).
 *
 * Renders a subtle linear-SVG micro-badge showing active long-term memories
 * from the daemon's mind graph. Clicking opens a compact popover where the
 * user can inspect what the assistant remembers and 1-click correct or forget
 * any entry. Zero Emoji, zero background polling.
 */

import { useCallback, useState } from "react";

export interface MemoryItem {
  id: string;
  title: string;
  content: string;
  kind?: string;
}

export interface MemoryBadgeProps {
  onCorrectMemory?: (prompt: string) => void;
  /** Controlled open state when opened from `+` Add Context menu or `/memory`. */
  open?: boolean;
  onClose?: () => void;
}

const FORGOTTEN_KEY = "lunac.forgottenMemories.v1";

function readForgotten(): Set<string> {
  try {
    const raw = window.localStorage.getItem(FORGOTTEN_KEY);
    return new Set(raw ? (JSON.parse(raw) as string[]) : []);
  } catch {
    return new Set();
  }
}

function markForgotten(id: string): void {
  const next = readForgotten();
  next.add(id);
  try {
    window.localStorage.setItem(FORGOTTEN_KEY, JSON.stringify([...next]));
  } catch {
    // Ignore quota errors.
  }
}

export function MemoryBadge({
  onCorrectMemory,
  open: controlledOpen,
  onClose,
}: MemoryBadgeProps) {
  const [internalOpen, setInternalOpen] = useState(false);
  const open = controlledOpen !== undefined ? controlledOpen : internalOpen;
  const setOpen = (next: boolean) => {
    if (controlledOpen !== undefined) {
      if (!next) onClose?.();
    } else {
      setInternalOpen(next);
    }
  };
  const [loading, setLoading] = useState(false);
  const [items, setItems] = useState<MemoryItem[]>([]);

  const loadMemories = useCallback(async () => {
    setLoading(true);
    try {
      const handshake = await window.lunac?.getDaemon?.();
      if (!handshake?.port) {
        setItems([]);
        return;
      }
      const res = await fetch(`http://127.0.0.1:${handshake.port}/api/mind/graph`, {
        headers: handshake.token ? { Authorization: `Bearer ${handshake.token}` } : undefined,
      });
      if (!res.ok) {
        setItems([]);
        return;
      }
      const data = (await res.json()) as {
        nodes?: Array<{ id?: string; label?: string; title?: string; summary?: string; kind?: string }>;
      };
      const forgotten = readForgotten();
      const parsed: MemoryItem[] = (data.nodes ?? [])
        .filter((n) => n && n.id && !forgotten.has(n.id))
        .slice(0, 8)
        .map((n) => ({
          id: String(n.id),
          title: String(n.title || n.label || "记忆条目"),
          content: String(n.summary || n.label || ""),
          kind: n.kind,
        }));
      setItems(parsed);
    } catch {
      setItems([]);
    } finally {
      setLoading(false);
    }
  }, []);

  const toggle = () => {
    const next = !open;
    setOpen(next);
    if (next) void loadMemories();
  };

  const forget = (id: string) => {
    markForgotten(id);
    setItems((prev) => prev.filter((item) => item.id !== id));
  };

  if (controlledOpen !== undefined) {
    if (!open) return null;
    return (
      <div className="lunac-kb-drawer" role="dialog" aria-label="长期记忆溯源">
        <div className="lunac-kb-drawer__head">
          <span className="lunac-kb-drawer__title">当前生效的长期记忆</span>
          <div className="lunac-kb-drawer__head-actions">
            <button type="button" className="lunac-mem-popover__btn" onClick={() => void loadMemories()}>
              刷新
            </button>
            <button type="button" className="lunac-mem-popover__close" onClick={() => setOpen(false)}>
              关闭
            </button>
          </div>
        </div>
        {loading ? (
          <div className="lunac-mem-popover__empty">正在读取记忆图谱…</div>
        ) : items.length === 0 ? (
          <div className="lunac-mem-popover__empty">暂无可展示的记忆节点（点击右上角刷新同步）</div>
        ) : (
          <div className="lunac-mem-popover__list">
            {items.map((item) => (
              <div key={item.id} className="lunac-mem-popover__row">
                <div className="lunac-mem-popover__meta">
                  <span className="lunac-mem-popover__title">{item.title}</span>
                  {item.content && item.content !== item.title ? (
                    <span className="lunac-mem-popover__desc">{item.content}</span>
                  ) : null}
                </div>
                <div className="lunac-mem-popover__actions">
                  <button
                    type="button"
                    className="lunac-mem-popover__btn"
                    onClick={() => {
                      setOpen(false);
                      onCorrectMemory?.(`请修正这条长期记忆「${item.title}」：`);
                    }}
                  >
                    修正
                  </button>
                  <button
                    type="button"
                    className="lunac-mem-popover__btn lunac-mem-popover__btn--danger"
                    onClick={() => forget(item.id)}
                  >
                    遗忘
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}
      </div>
    );
  }

  return (
    <span className="lunac-mem-wrap">
      <button
        type="button"
        className="lunac-arena-toggle-btn"
        data-active={open ? "true" : "false"}
        aria-expanded={open}
        title="查看与管理当前生效的长期记忆"
        onClick={toggle}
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
          <circle cx="12" cy="12" r="3" />
          <path d="M12 3v3M12 18v3M3 12h3M18 12h3M5.6 5.6l2.1 2.1M16.3 16.3l2.1 2.1M18.4 5.6l-2.1 2.1M7.7 16.3l-2.1 2.1" />
        </svg>
        <span>记忆{items.length > 0 ? ` · ${items.length}` : ""}</span>
      </button>

      {open ? (
        <div className="lunac-mem-popover" role="dialog" aria-label="长期记忆溯源">
          <div className="lunac-mem-popover__head">
            <span>当前生效的长期记忆</span>
            <button
              type="button"
              className="lunac-mem-popover__close"
              onClick={() => setOpen(false)}
            >
              关闭
            </button>
          </div>
          {loading ? (
            <div className="lunac-mem-popover__empty">正在读取记忆图谱…</div>
          ) : items.length === 0 ? (
            <div className="lunac-mem-popover__empty">暂无可展示的记忆节点</div>
          ) : (
            <div className="lunac-mem-popover__list">
              {items.map((item) => (
                <div key={item.id} className="lunac-mem-popover__row">
                  <div className="lunac-mem-popover__meta">
                    <span className="lunac-mem-popover__title">{item.title}</span>
                    {item.content && item.content !== item.title ? (
                      <span className="lunac-mem-popover__desc">{item.content}</span>
                    ) : null}
                  </div>
                  <div className="lunac-mem-popover__actions">
                    <button
                      type="button"
                      className="lunac-mem-popover__btn"
                      onClick={() => {
                        setOpen(false);
                        onCorrectMemory?.(`请修正这条长期记忆「${item.title}」：`);
                      }}
                    >
                      修正
                    </button>
                    <button
                      type="button"
                      className="lunac-mem-popover__btn lunac-mem-popover__btn--danger"
                      onClick={() => forget(item.id)}
                    >
                      遗忘
                    </button>
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>
      ) : null}
    </span>
  );
}
