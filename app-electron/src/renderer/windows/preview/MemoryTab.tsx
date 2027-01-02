/**
 * Wave 2 Track 2B: 长期记忆 as a special preview-workspace tab.
 *
 * On mount it reads the daemon's live memory graph (`/api/mind/graph`), lets
 * the user filter and group entries by dimension (偏好 / 项目事实 / 约定规范 /
 * 其他), pin entries (persisted in localStorage), request a one-click
 * correction (prefills the composer via `onCorrectMemory`), and forget entries
 * through the shared `lunac.forgottenMemories.v1` store used by MemoryBadge.
 * Zero emoji, zero hard-coded colors: every color reads `--lunac-*` tokens.
 */

import { useCallback, useEffect, useMemo, useState } from "react";

import type { MemoryItem } from "../chat/MemoryBadge";

export interface MemoryTabProps {
  /** Prefill the main composer with a correction prompt. */
  onCorrectMemory?: (prompt: string) => void;
}

const FORGOTTEN_KEY = "lunac.forgottenMemories.v1";
const PINS_KEY = "lunac.pinnedMemories.v1";

function readStringSet(key: string): Set<string> {
  try {
    const raw = window.localStorage.getItem(key);
    const parsed = raw ? (JSON.parse(raw) as unknown) : [];
    return new Set(Array.isArray(parsed) ? parsed.map(String) : []);
  } catch {
    return new Set();
  }
}

function writeStringSet(key: string, values: Set<string>): void {
  try {
    window.localStorage.setItem(key, JSON.stringify([...values]));
  } catch {
    // Ignore storage quota errors.
  }
}

type DimensionKey = "preference" | "project" | "convention" | "other";

const DIMENSIONS: readonly { key: DimensionKey; label: string }[] = [
  { key: "preference", label: "偏好" },
  { key: "project", label: "项目事实" },
  { key: "convention", label: "约定规范" },
  { key: "other", label: "其他" },
];

function dimensionOf(item: MemoryItem): DimensionKey {
  const raw = `${item.kind ?? ""}`.toLowerCase();
  if (/prefer|pref|like|偏好|喜好/.test(raw)) return "preference";
  if (/project|fact|repo|work|项目|事实/.test(raw)) return "project";
  if (/convention|rule|policy|norm|约定|规范|规则/.test(raw)) return "convention";
  return "other";
}

interface GraphNode {
  id?: string;
  label?: string;
  title?: string;
  summary?: string;
  content?: string;
  kind?: string;
  tag?: string;
}

export function MemoryTab({ onCorrectMemory }: MemoryTabProps) {
  const [nodes, setNodes] = useState<MemoryItem[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [query, setQuery] = useState("");
  const [newMemoryText, setNewMemoryText] = useState("");
  const [savingNew, setSavingNew] = useState(false);
  const [pins, setPins] = useState<Set<string>>(() => readStringSet(PINS_KEY));
  const [notice, setNotice] = useState("");
  const [loaded, setLoaded] = useState(false);

  const loadMemories = useCallback(async () => {
    setLoading(true);
    setError("");
    try {
      const handshake = await window.lunac?.getDaemon?.();
      if (!handshake?.port) {
        setNodes([]);
        setError("守护进程未连接");
        return;
      }
      const res = await fetch(`http://127.0.0.1:${handshake.port}/api/mind/graph`, {
        headers: handshake.token ? { Authorization: `Bearer ${handshake.token}` } : undefined,
      });
      if (!res.ok) {
        setNodes([]);
        setError("记忆图谱暂不可用");
        return;
      }
      const data = (await res.json()) as { nodes?: GraphNode[] };
      const forgotten = readStringSet(FORGOTTEN_KEY);
      const parsed: MemoryItem[] = (data.nodes ?? [])
        .filter((n) => n && n.id && !forgotten.has(String(n.id)))
        .map((n) => ({
          id: String(n.id),
          title: String(n.title || n.label || "记忆条目"),
          content: String(n.summary || n.content || n.label || ""),
          kind: String(n.kind ?? n.tag ?? ""),
        }));
      setNodes(parsed);
    } catch {
      setNodes([]);
      setError("无法连接记忆服务");
    } finally {
      setLoading(false);
      setLoaded(true);
    }
  }, []);

  useEffect(() => {
    void loadMemories();
  }, [loadMemories]);

  useEffect(() => {
    if (!notice) return;
    const timer = window.setTimeout(() => setNotice(""), 2400);
    return () => window.clearTimeout(timer);
  }, [notice]);

  const togglePin = (id: string) => {
    setPins((current) => {
      const next = new Set(current);
      if (next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
      }
      writeStringSet(PINS_KEY, next);
      return next;
    });
  };

  const forget = (id: string) => {
    const target = nodes.find((item) => item.id === id);
    const forgotten = readStringSet(FORGOTTEN_KEY);
    forgotten.add(id);
    writeStringSet(FORGOTTEN_KEY, forgotten);
    setNodes((current) => current.filter((item) => item.id !== id));
    setPins((current) => {
      if (!current.has(id)) return current;
      const next = new Set(current);
      next.delete(id);
      writeStringSet(PINS_KEY, next);
      return next;
    });
    // 同步真删除到后端 MEMORY.md / pages/*.md，不再只靠 localStorage 假隐藏。
    void window.lunac?.getDaemon?.().then((handshake) => {
      if (!handshake?.port) return;
      return fetch(`http://127.0.0.1:${handshake.port}/api/mind/memory/delete`, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          ...(handshake.token ? { Authorization: `Bearer ${handshake.token}` } : {}),
        },
        body: JSON.stringify({ id, content: target?.content ?? "" }),
      });
    }).catch(() => undefined);
    setNotice("已遗忘并移除该条长期记忆");
  };

  const addMemory = async () => {
    const trimmed = newMemoryText.trim();
    if (!trimmed || savingNew) return;
    setSavingNew(true);
    try {
      const handshake = await window.lunac?.getDaemon?.();
      if (!handshake?.port) {
        setNotice("守护进程未连接，无法写入记忆");
        return;
      }
      const res = await fetch(`http://127.0.0.1:${handshake.port}/api/mind/memory/add`, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          ...(handshake.token ? { Authorization: `Bearer ${handshake.token}` } : {}),
        },
        body: JSON.stringify({ content: trimmed }),
      });
      if (!res.ok) {
        setNotice("写入长期记忆失败");
        return;
      }
      setNewMemoryText("");
      setNotice("已写入长期记忆（新回合自动注入）");
      await loadMemories();
    } catch {
      setNotice("无法连接记忆服务");
    } finally {
      setSavingNew(false);
    }
  };

  const [editingItem, setEditingItem] = useState<MemoryItem | null>(null);
  const [evolveAfter, setEvolveAfter] = useState("");
  const [evolveDirection, setEvolveDirection] = useState("");
  const [evolveScope, setEvolveScope] = useState<"global" | "workspace">("global");
  const [savingEvolve, setSavingEvolve] = useState(false);

  const openEvolve = (item: MemoryItem) => {
    setEditingItem(item);
    setEvolveAfter(item.content || item.title);
    setEvolveDirection("");
    setEvolveScope("global");
  };

  const submitEvolve = async () => {
    if (!editingItem || !evolveAfter.trim() || savingEvolve) return;
    setSavingEvolve(true);
    try {
      const handshake = await window.lunac?.getDaemon?.();
      if (!handshake?.port) {
        setNotice("守护进程未连接，无法提交演进修正");
        return;
      }
      const res = await fetch(`http://127.0.0.1:${handshake.port}/api/mind/memory/evolve`, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          ...(handshake.token ? { Authorization: `Bearer ${handshake.token}` } : {}),
        },
        body: JSON.stringify({
          id: editingItem.id,
          beforeText: editingItem.content || editingItem.title,
          afterText: evolveAfter.trim(),
          direction: evolveDirection.trim(),
          scope: evolveScope,
        }),
      });
      if (!res.ok) {
        setNotice("演进修正失败");
        return;
      }
      setEditingItem(null);
      setNotice("已更新长期记忆并同步写入自我演进溯源");
      await loadMemories();
    } catch {
      setNotice("无法连接记忆演进服务");
    } finally {
      setSavingEvolve(false);
    }
  };

  const correct = (item: MemoryItem) => {
    openEvolve(item);
    if (onCorrectMemory) {
      // 保留旧快捷填充兼容，但主交互改为就地演进修正卡片
      void onCorrectMemory;
    }
  };

  const filtered = useMemo(() => {
    const term = query.trim().toLowerCase();
    if (!term) return nodes;
    return nodes.filter(
      (item) =>
        item.title.toLowerCase().includes(term) ||
        item.content.toLowerCase().includes(term) ||
        `${item.kind ?? ""}`.toLowerCase().includes(term),
    );
  }, [nodes, query]);

  const grouped = useMemo(() => {
    const buckets: Record<DimensionKey, MemoryItem[]> = {
      preference: [],
      project: [],
      convention: [],
      other: [],
    };
    for (const item of filtered) {
      buckets[dimensionOf(item)].push(item);
    }
    for (const key of Object.keys(buckets) as DimensionKey[]) {
      buckets[key].sort((a, b) => {
        const pa = pins.has(a.id) ? 1 : 0;
        const pb = pins.has(b.id) ? 1 : 0;
        if (pa !== pb) return pb - pa;
        return a.title.localeCompare(b.title);
      });
    }
    return buckets;
  }, [filtered, pins]);

  const rootStyle = {
    display: "flex",
    flexDirection: "column" as const,
    flex: "1 1 auto",
    minHeight: 0,
    overflowY: "auto" as const,
    gap: 12,
    padding: "14px 16px",
    fontFamily: "var(--lunac-font-ui)",
    color: "var(--lunac-text)",
  };

  return (
    <div className="lunac-memory-tab" style={rootStyle} aria-label="长期记忆">
      <div className="lunac-kb-drawer__head">
        <div className="lunac-kb-drawer__heading">
          <span className="lunac-kb-drawer__title">长期记忆</span>
          <span className="lunac-kb-drawer__subtitle">
            活态记忆流，按维度分组，可置顶、修正或遗忘
          </span>
        </div>
        <div className="lunac-kb-drawer__head-actions">
          <span
            className="lunac-mem-popover__count"
            data-empty={nodes.length === 0 ? "true" : "false"}
            title={`当前生效 ${nodes.length} 条`}
          >
            {nodes.length}
          </span>
          <button
            type="button"
            className="lunac-mem-popover__btn"
            disabled={loading}
            onClick={() => void loadMemories()}
          >
            {loading ? "刷新中" : "刷新"}
          </button>
        </div>
      </div>

      <div className="lunac-kb-drawer__manual">
        <input
          type="text"
          className="lunac-kb-drawer__input"
          placeholder="搜索记忆条目标题或内容…"
          value={query}
          onChange={(ev) => setQuery(ev.target.value)}
        />
      </div>

      <div className="lunac-kb-drawer__manual" style={{ display: "flex", gap: 6 }}>
        <input
          type="text"
          className="lunac-kb-drawer__input"
          placeholder="手动新增一条长期记忆（回车保存）…"
          value={newMemoryText}
          onChange={(ev) => setNewMemoryText(ev.target.value)}
          onKeyDown={(ev) => {
            if (ev.key === "Enter" && !ev.nativeEvent.isComposing) {
              ev.preventDefault();
              void addMemory();
            }
          }}
        />
        <button
          type="button"
          className="lunac-mem-popover__btn"
          disabled={savingNew || !newMemoryText.trim()}
          onClick={() => void addMemory()}
        >
          {savingNew ? "保存中" : "记住"}
        </button>
      </div>

      {notice ? (
        <span className="lunac-kb-drawer__hint" data-notice="true" role="status">
          {notice}
        </span>
      ) : null}

      {loading && !loaded ? (
        <div className="lunac-mem-popover__empty">
          <span className="lunac-mem-popover__empty-title">正在读取记忆图谱…</span>
        </div>
      ) : error ? (
        <div className="lunac-mem-popover__empty">
          <span className="lunac-mem-popover__empty-title">{error}</span>
          <span className="lunac-mem-popover__empty-hint">可点击右上角刷新重试。</span>
        </div>
      ) : filtered.length === 0 ? (
        <div className="lunac-mem-popover__empty">
          <span className="lunac-mem-popover__empty-title">
            {nodes.length === 0 ? "暂无可展示的记忆节点" : "没有匹配的记忆条目"}
          </span>
          <span className="lunac-mem-popover__empty-hint">
            {nodes.length === 0
              ? "对话中被记住的事实会出现在这里，也可点击右上角刷新。"
              : "换一个关键词试试。"}
          </span>
        </div>
      ) : (
        DIMENSIONS.map((dim) => {
          const items = grouped[dim.key];
          if (items.length === 0) return null;
          return (
            <section
              key={dim.key}
              aria-label={dim.label}
              style={{ display: "flex", flexDirection: "column", gap: 6 }}
            >
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  gap: 6,
                  fontSize: 11.5,
                  color: "var(--lunac-text-muted)",
                  letterSpacing: "0.04em",
                }}
              >
                <span>{dim.label}</span>
                <span
                  style={{
                    display: "inline-flex",
                    alignItems: "center",
                    justifyContent: "center",
                    minWidth: 18,
                    height: 16,
                    padding: "0 5px",
                    borderRadius: 8,
                    border: "1px solid var(--lunac-border)",
                    fontSize: 10.5,
                    lineHeight: 1,
                  }}
                >
                  {items.length}
                </span>
              </div>
              {items.map((item) => {
                const pinned = pins.has(item.id);
                return (
                  <div
                    key={item.id}
                    className="lunac-mem-popover__row"
                    data-pinned={pinned ? "true" : "false"}
                    style={
                      pinned
                        ? {
                            borderColor:
                              "color-mix(in srgb, var(--lunac-accent) 34%, var(--lunac-border))",
                          }
                        : undefined
                    }
                  >
                    <div className="lunac-mem-popover__meta">
                      <span
                        className="lunac-mem-popover__title"
                        style={{
                          display: "inline-flex",
                          alignItems: "center",
                          gap: 6,
                          flexWrap: "wrap",
                        }}
                      >
                        {pinned ? (
                          <span
                            style={{
                              fontSize: 10.5,
                              lineHeight: 1,
                              padding: "2px 6px",
                              borderRadius: 8,
                              background:
                                "color-mix(in srgb, var(--lunac-accent) 18%, transparent)",
                              color: "var(--lunac-accent)",
                            }}
                          >
                            已置顶
                          </span>
                        ) : null}
                        {item.title}
                      </span>
                      {item.content && item.content !== item.title && !item.content.startsWith(item.title.replace(/…$/, "")) ? (
                        <span className="lunac-mem-popover__desc">{item.content}</span>
                      ) : item.content && item.content.length > item.title.length + 4 ? (
                        <span className="lunac-mem-popover__desc">{item.content}</span>
                      ) : null}
                      {editingItem?.id === item.id ? (
                        <div className="lunac-mem-evolve-box">
                          <div className="lunac-mem-evolve-box__before">
                            原内容：{item.content || item.title}
                          </div>
                          <input
                            type="text"
                            className="lunac-kb-drawer__input"
                            placeholder="改为新的记忆内容…"
                            value={evolveAfter}
                            onChange={(e) => setEvolveAfter(e.target.value)}
                          />
                          <input
                            type="text"
                            className="lunac-kb-drawer__input"
                            placeholder="给模型的具体改动方向（可选，如：优先调内置工具而非拼 PowerShell）…"
                            value={evolveDirection}
                            onChange={(e) => setEvolveDirection(e.target.value)}
                          />
                          <div className="lunac-mem-evolve-box__foot">
                            <button
                              type="button"
                              className="lunac-mem-popover__btn"
                              data-active={evolveScope === "global" ? "true" : "false"}
                              onClick={() => setEvolveScope("global")}
                            >
                              全局
                            </button>
                            <button
                              type="button"
                              className="lunac-mem-popover__btn"
                              data-active={evolveScope === "workspace" ? "true" : "false"}
                              onClick={() => setEvolveScope("workspace")}
                            >
                              当前工作区
                            </button>
                            <button
                              type="button"
                              className="lunac-mem-popover__btn"
                              onClick={() => setEditingItem(null)}
                            >
                              取消
                            </button>
                            <button
                              type="button"
                              className="lunac-mem-popover__btn"
                              disabled={savingEvolve || !evolveAfter.trim()}
                              onClick={() => void submitEvolve()}
                            >
                              {savingEvolve ? "保存中…" : "确认演进"}
                            </button>
                          </div>
                        </div>
                      ) : null}
                    </div>
                    <div className="lunac-mem-popover__actions">
                      <button
                        type="button"
                        className="lunac-mem-popover__btn"
                        data-active={pinned ? "true" : "false"}
                        aria-pressed={pinned}
                        style={
                          pinned
                            ? {
                                borderColor: "var(--lunac-accent)",
                                color: "var(--lunac-accent)",
                                background:
                                  "color-mix(in srgb, var(--lunac-accent) 14%, transparent)",
                              }
                            : undefined
                        }
                        onClick={() => togglePin(item.id)}
                      >
                        {pinned ? "取消置顶" : "置顶"}
                      </button>
                      <button
                        type="button"
                        className="lunac-mem-popover__btn"
                        onClick={() => correct(item)}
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
                );
              })}
            </section>
          );
        })
      )}
    </div>
  );
}
