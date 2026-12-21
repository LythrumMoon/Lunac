/**
 * Memo window (EM-20 / Batch 8 Memo-1): 紧凑双栏随手便签。
 *
 *   · 左栏：置顶 + 搜索 + 「标题 / 时间 / 关键词」两行卡片，点击即编辑；
 *   · 右栏：纯净编辑区 + 自定义触发关键词 + 自动保存 + 一键复制 / 删除。
 *
 * 备忘录条目落在 `lunac-daemon`（`GET /api/tools/memo`、`POST
 * /api/tools/memo/upsert|delete|clear`），共享的规范化与匹配逻辑在
 * `stores/memoStore.ts`，Launcher 主搜索用同一份，不写第二套实现。
 * Host-injected callbacks 仍然优先；daemon 只是兜底。
 */

import { useEffect, useMemo, useRef, useState } from "react";

import { daemonPostJson } from "../../api/daemonBridge";
import {
  MEMO_CLEAR_ROUTE,
  MEMO_DELETE_ROUTE,
  MEMO_UPSERT_ROUTE,
  broadcastMemoChange,
  loadMemoEntries,
  memoTitle,
  parseMemoKeywords,
  type MemoEntry,
} from "../../stores/memoStore";

export type { MemoEntry } from "../../stores/memoStore";

export {
  MEMO_CLEAR_ROUTE,
  MEMO_LIST_ROUTE,
  MEMO_DELETE_ROUTE,
  MEMO_UPSERT_ROUTE,
} from "../../stores/memoStore";

async function postMemoJson<T>(route: string, body: Record<string, unknown>): Promise<T> {
  return daemonPostJson<T>(route, body);
}

/** 草稿自动保存的落点：只存本窗口未提交的文字，不是第二份备忘录存储。 */
const DRAFT_KEY = "lunac.memo.draft";

interface StoredDraft {
  text: string;
  keywords: string;
}

function readStoredDraft(): StoredDraft | null {
  try {
    const raw = window.localStorage?.getItem(DRAFT_KEY);
    if (!raw) {
      return null;
    }
    const parsed = JSON.parse(raw) as Partial<StoredDraft>;
    if (typeof parsed.text !== "string" && typeof parsed.keywords !== "string") {
      return null;
    }
    return { text: parsed.text ?? "", keywords: parsed.keywords ?? "" };
  } catch {
    return null;
  }
}

function writeStoredDraft(draft: StoredDraft): void {
  try {
    if (!draft.text.trim() && !draft.keywords.trim()) {
      window.localStorage?.removeItem(DRAFT_KEY);
      return;
    }
    window.localStorage?.setItem(DRAFT_KEY, JSON.stringify(draft));
  } catch {
    // 存不了也不拦着编辑。
  }
}

/** 关键词输入框文本 → 数组（逗号 / 空白都算分隔）。 */
export function keywordsToText(keywords: readonly string[] | undefined): string {
  return (keywords ?? []).join(", ");
}

export interface MemoWindowProps {
  initialEntries?: MemoEntry[];
  /** Controlled list from the host; when passed, the daemon is never queried. */
  entries?: MemoEntry[];
  initialDraft?: string;
  onSave?: (entry: MemoEntry) => void;
  onDelete?: (id: string) => void;
  onClear?: () => void;
  onCopy?: (text: string) => void;
  onClose?: () => void;
  /** Bug 10: inside the toolbox the shared WindowHeader owns the title bar. */
  showHead?: boolean;
}

export function MemoWindow({
  initialEntries = [],
  entries: controlledEntries,
  initialDraft = "",
  onSave,
  onDelete,
  onClear,
  onCopy,
  onClose,
  showHead = true,
}: MemoWindowProps) {
  const [entries, setEntries] = useState<MemoEntry[]>(controlledEntries ?? initialEntries);
  const [draft, setDraft] = useState(initialDraft);
  const [editingId, setEditingId] = useState("");
  const [keywordText, setKeywordText] = useState(() => {
    const stored = initialDraft ? null : readStoredDraft();
    return stored?.keywords ?? "";
  });
  const [filter, setFilter] = useState("");
  const [pinnedOnly, setPinnedOnly] = useState(false);
  const [armedClear, setArmedClear] = useState(false);
  const [notice, setNotice] = useState("");
  const [autosavedAt, setAutosavedAt] = useState("");
  // A controlled list from the host owns the rows; edits stay local otherwise.
  const controlled = useRef(controlledEntries !== undefined);
  controlled.current = controlledEntries !== undefined;

  // 未提交的草稿留在本机，重启后还能接着写；已保存的条目只认 daemon。
  useEffect(() => {
    if (initialDraft) {
      return;
    }
    const stored = readStoredDraft();
    if (stored?.text) {
      setDraft((current) => current || stored.text);
    }
    // Mount seed only: re-running would overwrite what the user is typing.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // P0: real persistence only when no controlled list was handed in.
  useEffect(() => {
    if (controlledEntries !== undefined) {
      setEntries(controlledEntries);
      return;
    }
    let cancelled = false;
    if (initialEntries.length > 0) {
      return;
    }
    void loadMemoEntries().then((loaded) => {
      if (!cancelled && loaded.length > 0) {
        setEntries(loaded);
      }
    });
    return () => {
      cancelled = true;
    };
    // Keyed on the host-owned list only; `initialEntries` is a mount seed.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [controlledEntries]);

  /** 草稿自动保存：输入停下 1 秒后写本机草稿，界面只说「已自动保存」。 */
  useEffect(() => {
    const text = draft.trim();
    if (!text && !keywordText.trim()) {
      return;
    }
    const timer = window.setTimeout(() => {
      writeStoredDraft({ text: draft, keywords: keywordText });
      setAutosavedAt(new Date().toLocaleTimeString());
    }, 1000);
    return () => window.clearTimeout(timer);
  }, [draft, keywordText]);

  const keywords = useMemo(() => parseMemoKeywords(keywordText) ?? [], [keywordText]);

  const ordered = useMemo(() => {
    const needle = filter.trim().toLowerCase();
    const matched = entries.filter((entry) => {
      if (pinnedOnly && !entry.pinned) {
        return false;
      }
      if (!needle) {
        return true;
      }
      const haystack = [
        memoTitle(entry),
        entry.text,
        entry.tag ?? "",
        ...(entry.keywords ?? []),
      ]
        .join(" ")
        .toLowerCase();
      return haystack.includes(needle);
    });
    return [...matched].sort((left, right) => {
      if ((left.pinned ?? false) !== (right.pinned ?? false)) {
        return left.pinned ? -1 : 1;
      }
      return (right.ts ?? 0) - (left.ts ?? 0);
    });
  }, [entries, filter, pinnedOnly]);

  const persist = (entry: MemoEntry) => {
    if (onSave) {
      onSave(entry);
      return;
    }
    void postMemoJson(MEMO_UPSERT_ROUTE, { ...entry })
      .then(() => broadcastMemoChange())
      .catch(() => setNotice("保存失败，稍后再试"));
  };

  const save = () => {
    const text = draft.trim();
    if (!text) {
      return;
    }
    const entry: MemoEntry = {
      id: editingId || `memo-${Date.now()}`,
      text,
      keywords: keywords.length > 0 ? keywords : undefined,
      ts: Date.now(),
    };
    setEntries((current) => {
      const exists = current.some((item) => item.id === entry.id);
      return exists
        ? current.map((item) => (item.id === entry.id ? entry : item))
        : [entry, ...current];
    });
    setDraft("");
    setKeywordText("");
    setEditingId("");
    setAutosavedAt("");
    setNotice("已保存");
    writeStoredDraft({ text: "", keywords: "" });
    persist(entry);
  };

  const edit = (entry: MemoEntry) => {
    setDraft(entry.text);
    setEditingId(entry.id);
    setKeywordText(keywordsToText(entry.keywords));
    setNotice("");
  };

  const remove = (id: string) => {
    setEntries((current) => current.filter((entry) => entry.id !== id));
    if (editingId === id) {
      setEditingId("");
      setDraft("");
      setKeywordText("");
    }
    if (onDelete) {
      onDelete(id);
      return;
    }
    void postMemoJson(MEMO_DELETE_ROUTE, { id })
      .then(() => broadcastMemoChange())
      .catch(() => setNotice("删除失败"));
  };

  const togglePin = (entry: MemoEntry) => {
    const next: MemoEntry = { ...entry, pinned: !(entry.pinned ?? false) };
    setEntries((current) => current.map((item) => (item.id === entry.id ? next : item)));
    persist(next);
  };

  const clearAll = () => {
    if (!armedClear) {
      setArmedClear(true);
      return;
    }
    setEntries([]);
    setArmedClear(false);
    setNotice("已清空");
    if (onClear) {
      onClear();
      return;
    }
    void postMemoJson(MEMO_CLEAR_ROUTE, {})
      .then(() => broadcastMemoChange())
      .catch(() => setNotice("清空失败"));
  };

  const copy = async (text: string) => {
    if (onCopy) {
      onCopy(text);
      return;
    }
    try {
      await navigator.clipboard?.writeText?.(text);
      setNotice("已复制");
    } catch {
      setNotice("复制失败");
    }
  };

  return (
    <section className="lunac-memo" aria-label="备忘录">
      {showHead ? (
        <header className="lunac-memo__head">
          <span className="lunac-settings-window__title">随手便签</span>
          <span className="lunac-settings-pane__spacer" />
          <span className="lunac-memo__count">{entries.length} 条</span>
          {onClose ? (
            <button type="button" className="lunac-settings-window__close" aria-label="关闭备忘录" onClick={onClose}>
              ×
            </button>
          ) : null}
        </header>
      ) : null}

      <div className="lunac-memo__split">
        <aside className="lunac-memo__side">
          <div className="lunac-memo__side-tools">
            <input
              className="lunac-memo__search"
              aria-label="搜索备忘录"
              placeholder="搜索标题、正文或关键词"
              value={filter}
              onChange={(event) => setFilter(event.target.value)}
            />
            <button
              type="button"
              className="lunac-settings-button"
              data-active={pinnedOnly ? "true" : "false"}
              onClick={() => setPinnedOnly((value) => !value)}
            >
              只看置顶
            </button>
          </div>
          <div className="lunac-memo__history">
            {ordered.length === 0 ? (
              <div className="lunac-settings-empty">
                {entries.length === 0 ? "暂无备忘录" : "没有匹配的便签"}
              </div>
            ) : (
              ordered.map((entry) => (
                <article
                  key={entry.id}
                  className="lunac-memo__card"
                  data-active={editingId === entry.id ? "true" : "false"}
                  data-pinned={entry.pinned ? "true" : "false"}
                >
                  <header>
                    <span className="lunac-memo__card-title">{memoTitle(entry)}</span>
                    <span className="lunac-memo__card-time">
                      {entry.ts ? new Date(entry.ts).toLocaleString() : ""}
                    </span>
                  </header>
                  <p className="lunac-memo__card-keywords">
                    {(entry.keywords ?? []).length > 0
                      ? (entry.keywords ?? []).join(" · ")
                      : "未设置关键词"}
                  </p>
                  <div className="lunac-settings-inline">
                    <button type="button" className="lunac-settings-button" onClick={() => edit(entry)}>
                      编辑
                    </button>
                    <button
                      type="button"
                      className="lunac-settings-button"
                      onClick={() => void copy(entry.text)}
                    >
                      复制
                    </button>
                    <button
                      type="button"
                      className="lunac-settings-button"
                      data-active={entry.pinned ? "true" : "false"}
                      onClick={() => togglePin(entry)}
                    >
                      {entry.pinned ? "取消置顶" : "置顶"}
                    </button>
                    <button
                      type="button"
                      className="lunac-settings-button lunac-settings-button--danger"
                      onClick={() => remove(entry.id)}
                    >
                      删除
                    </button>
                  </div>
                </article>
              ))
            )}
          </div>
          <div className="lunac-memo__side-foot">
            <button
              type="button"
              className="lunac-settings-button lunac-settings-button--danger"
              onClick={clearAll}
            >
              {armedClear ? "确定清空全部备忘录？" : "清空全部"}
            </button>
          </div>
        </aside>

        <div className="lunac-memo__editor">
          {notice ? (
            <div className="lunac-memo__notice" role="status">
              {notice}
            </div>
          ) : null}
          <textarea
            className="lunac-memo__text"
            aria-label="备忘录内容"
            placeholder="输入内容，自动保存草稿…"
            value={draft}
            onChange={(event) => setDraft(event.target.value)}
          />
          <div className="lunac-memo__keyword-row">
            <span className="lunac-memo__keyword-label">触发关键词</span>
            <input
              className="lunac-memo__keyword-input"
              aria-label="触发关键词"
              placeholder="用逗号分隔，主搜索输入它就能命中这条便签"
              value={keywordText}
              onChange={(event) => setKeywordText(event.target.value)}
            />
          </div>
          <div className="lunac-memo__actions">
            <button
              type="button"
              className="lunac-settings-button"
              onClick={save}
              disabled={!draft.trim()}
            >
              保存为备忘录
            </button>
            <button
              type="button"
              className="lunac-settings-button"
              onClick={() => void copy(draft)}
              disabled={!draft.trim()}
            >
              一键复制
            </button>
            <button
              type="button"
              className="lunac-settings-button lunac-settings-button--danger"
              onClick={() => {
                if (editingId) {
                  remove(editingId);
                  return;
                }
                setDraft("");
                setKeywordText("");
                setAutosavedAt("");
              }}
              disabled={!editingId && !draft.trim()}
            >
              {editingId ? "删除此条" : "清空编辑区"}
            </button>
            <span className="lunac-settings-pane__spacer" />
            <span className="lunac-memo__autosave">
              {autosavedAt ? `草稿已自动保存 ${autosavedAt}` : draft ? "草稿自动保存中" : ""}
            </span>
          </div>
        </div>
      </div>
    </section>
  );
}
