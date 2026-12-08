/**
 * Memo window (EM-20): editor with draft autosave notice, save, history,
 * edit/delete/copy and clear-all confirmation.
 */

import { useState } from "react";

export interface MemoEntry {
  id: string;
  text: string;
  tag?: string;
  images?: string[];
  ts?: number;
}

export interface MemoWindowProps {
  initialEntries?: MemoEntry[];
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
  initialDraft = "",
  onSave,
  onDelete,
  onClear,
  onCopy,
  onClose,
  showHead = true,
}: MemoWindowProps) {
  const [entries, setEntries] = useState<MemoEntry[]>(initialEntries);
  const [draft, setDraft] = useState(initialDraft);
  const [history, setHistory] = useState(false);
  const [armedClear, setArmedClear] = useState(false);
  const [notice, setNotice] = useState("");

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
    onSave?.(entry);
  };

  const edit = (entry: MemoEntry) => {
    setDraft(entry.text);
    setHistory(false);
  };

  const remove = (id: string) => {
    setEntries((current) => current.filter((entry) => entry.id !== id));
    onDelete?.(id);
  };

  const clearAll = () => {
    if (!armedClear) {
      setArmedClear(true);
      return;
    }
    setEntries([]);
    setArmedClear(false);
    setNotice("已清空");
    onClear?.();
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
                  <button type="button" className="lunac-settings-button" onClick={() => onCopy?.(entry.text)}>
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
