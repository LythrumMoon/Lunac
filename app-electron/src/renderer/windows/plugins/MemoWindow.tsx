/**
 * Memo window (EM-20): editor with draft autosave notice, save, history,
 * edit/delete/copy and clear-all confirmation.
 *
 * P0: memos live in `lunac-daemon` (`GET /api/tools/memo`, `POST
 * /api/tools/memo/upsert|delete|clear` per `tools_misc.rs`) so they survive a
 * restart. Host-injected callbacks still win; the daemon is only the fallback.
 */

import { useEffect, useRef, useState } from "react";

import { daemonGetJson, daemonPostJson } from "../../api/daemonBridge";

export interface MemoEntry {
  id: string;
  text: string;
  tag?: string;
  images?: string[];
  ts?: number;
}

export const MEMO_LIST_ROUTE = "/api/tools/memo";
export const MEMO_UPSERT_ROUTE = "/api/tools/memo/upsert";
export const MEMO_DELETE_ROUTE = "/api/tools/memo/delete";
export const MEMO_CLEAR_ROUTE = "/api/tools/memo/clear";

type MemoHost = {
  getJson?: <T>(route: string) => Promise<T>;
  postJson?: <T>(route: string, body: unknown) => Promise<T>;
};

function memoHost(): MemoHost | undefined {
  return window.lunac as MemoHost | undefined;
}

async function getMemoJson<T>(route: string): Promise<T> {
  return daemonGetJson<T>(route);
}

async function postMemoJson<T>(route: string, body: Record<string, unknown>): Promise<T> {
  return daemonPostJson<T>(route, body);
}

/** `{ ok, entries: [...] }` -> a defensive entry list. */
export function normalizeMemoEntries(payload: unknown): MemoEntry[] {
  if (!Array.isArray(payload)) {
    return [];
  }
  const entries: MemoEntry[] = [];
  for (const raw of payload) {
    if (!raw || typeof raw !== "object") {
      continue;
    }
    const row = raw as Record<string, unknown>;
    const text = typeof row.text === "string" ? row.text : "";
    if (!text.trim()) {
      continue;
    }
    entries.push({
      id: typeof row.id === "string" && row.id ? row.id : `memo-${entries.length}-${Date.now()}`,
      text,
      tag: typeof row.tag === "string" ? row.tag : undefined,
      images: Array.isArray(row.images) ? row.images.filter((item): item is string => typeof item === "string") : undefined,
      ts: typeof row.ts === "number" ? row.ts : undefined,
    });
  }
  return entries;
}

export async function loadMemoEntries(): Promise<MemoEntry[]> {
  try {
    const payload = await getMemoJson<{ entries?: unknown }>(MEMO_LIST_ROUTE);
    return normalizeMemoEntries(payload?.entries);
  } catch {
    return [];
  }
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
  const [history, setHistory] = useState(false);
  const [armedClear, setArmedClear] = useState(false);
  const [notice, setNotice] = useState("");
  // A controlled list from the host owns the rows; edits stay local otherwise.
  const controlled = useRef(controlledEntries !== undefined);
  controlled.current = controlledEntries !== undefined;

  // P0: real persistence only when no controlled list was handed in.
  useEffect(() => {
    if (controlledEntries !== undefined) {
      setEntries(controlledEntries);
      return;
    }
    let cancelled = false;
    if (!memoHost()?.getJson && initialEntries.length > 0) {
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

  const save = () => {
    const text = draft.trim();
    if (!text) {
      return;
    }
    const entry: MemoEntry = {
      id: `memo-${Date.now()}`,
      text,
      ts: Date.now(),
    };
    setEntries((current) => [entry, ...current]);
    setDraft("");
    setNotice("已保存");
    if (onSave) {
      onSave(entry);
      return;
    }
    void postMemoJson(MEMO_UPSERT_ROUTE, { ...entry }).catch(() => setNotice("保存失败"));
  };

  const edit = (entry: MemoEntry) => {
    setDraft(entry.text);
    setHistory(false);
  };

  const remove = (id: string) => {
    setEntries((current) => current.filter((entry) => entry.id !== id));
    if (onDelete) {
      onDelete(id);
      return;
    }
    void postMemoJson(MEMO_DELETE_ROUTE, { id }).catch(() => setNotice("删除失败"));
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
    void postMemoJson(MEMO_CLEAR_ROUTE, {}).catch(() => setNotice("清空失败"));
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
          <span className="lunac-settings-window__title">{history ? "历史记录" : "备忘录"}</span>
          <span className="lunac-settings-pane__spacer" />
          <button
            type="button"
            className="lunac-settings-button"
            onClick={() => setHistory((value) => !value)}
          >
            {history ? "返回编辑" : "历史记录"}
          </button>
          {onClose ? (
            <button type="button" className="lunac-settings-window__close" aria-label="关闭备忘录" onClick={onClose}>
              ×
            </button>
          ) : null}
        </header>
      ) : null}

      {history ? (
        <div className="lunac-memo__history">
          {entries.length === 0 ? (
            <div className="lunac-settings-empty">暂无备忘录</div>
          ) : (
            entries.map((entry) => (
              <article key={entry.id} className="lunac-memo__card">
                <header>
                  <span>{entry.tag ?? "未标记"}</span>
                  <span>{entry.ts ? new Date(entry.ts).toLocaleString() : ""}</span>
                </header>
                <p>{entry.text}</p>
                <div className="lunac-settings-inline">
                  <button type="button" className="lunac-settings-button" onClick={() => void copy(entry.text)}>
                    复制
                  </button>
                  <button type="button" className="lunac-settings-button" onClick={() => edit(entry)}>
                    编辑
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
      ) : (
        <div className="lunac-memo__editor">
          {notice ? <div className="lunac-memo__notice">{notice}</div> : null}
          <textarea
            className="lunac-memo__text"
            aria-label="备忘录内容"
            placeholder="输入内容，自动保存草稿…"
            value={draft}
            onChange={(event) => setDraft(event.target.value)}
          />
          <div className="lunac-memo__actions">
            <button type="button" className="lunac-settings-button" onClick={save} disabled={!draft.trim()}>
              保存为备忘录
            </button>
            <span className="lunac-memo__autosave">{draft ? "草稿自动保存中" : ""}</span>
            <span className="lunac-settings-pane__spacer" />
            <button
              type="button"
              className="lunac-settings-button lunac-settings-button--danger"
              onClick={clearAll}
            >
              {armedClear ? "确定清空全部备忘录？" : "清空全部"}
            </button>
          </div>
        </div>
      )}
    </section>
  );
}
