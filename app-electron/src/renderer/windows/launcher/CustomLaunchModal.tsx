/**
 * 自定义启动独立管理面板（CustomLaunch-1）。
 *
 * 主搜索里输入「自定义启动」/ `ziding` 只给一条干净入口，回车后由本面板接管：
 * 顶部搜索 + 「新增启动项」，卡片列出 `[图标] 名称 / 触发关键词 · 目标路径或命令`
 * 以及 `[运行] [编辑] [删除]`；新增 / 编辑是同一张表单（名称、触发关键词、
 * 目标路径或命令 + 选择文件、启动参数、延迟 ms）。
 *
 * 不承载凭据：列表只存名称 / 路径 / 参数 / 关键词 / 延迟，落 `localStorage`。
 * 目标路径通过 daemon 的 `/api/core/fs/pick-native` 选文件，不在渲染层弹原生框。
 */

import { useEffect, useMemo, useRef, useState, type DragEvent } from "react";

import { daemonPostJson } from "../../api/daemonBridge";
import { filePathsFromFiles } from "./PasteDrawer";
import {
  entryKeywords,
  parseCustomKeywords,
  type CustomLaunchEntry,
  type CustomLaunchInput,
} from "./customLaunches";

export interface CustomLaunchModalProps {
  entries: readonly CustomLaunchEntry[];
  onAdd: (input: CustomLaunchInput) => boolean;
  onUpdate: (id: string, input: CustomLaunchInput) => boolean;
  onRemove: (id: string) => void;
  onRun: (entry: CustomLaunchEntry) => void;
  onClose?: () => void;
  /** 宿主可接管「选择文件」；缺省走 daemon 的原生选择器。 */
  onPickFile?: () => Promise<string | null>;
}

interface PickNativeResponse {
  ok?: boolean;
  paths?: string[];
  cancelled?: boolean;
}

interface FormState {
  name: string;
  keywords: string;
  target: string;
  args: string;
  delay: string;
}

const EMPTY_FORM: FormState = { name: "", keywords: "", target: "", args: "", delay: "" };

function formOf(entry: CustomLaunchEntry): FormState {
  return {
    name: entry.name,
    keywords: entryKeywords(entry).join(", "),
    target: entry.target,
    args: entry.args ?? "",
    delay: entry.delayMs ? String(entry.delayMs) : "",
  };
}

function inputOf(form: FormState): CustomLaunchInput | null {
  const name = form.name.trim();
  const target = form.target.trim();
  if (!name || !target) {
    return null;
  }
  const rawDelay = form.delay.trim();
  const delay = rawDelay ? Number(rawDelay) : 0;
  const delayMs = Number.isFinite(delay) && delay > 0 ? Math.round(delay) : undefined;
  return {
    name,
    target,
    args: form.args.trim() || undefined,
    keywords: parseCustomKeywords(form.keywords),
    delayMs,
  };
}

function iconGlyphOf(entry: CustomLaunchEntry): string {
  const name = entry.target.replace(/[\\/]+$/, "").split(/[\\/]/).pop() ?? entry.target;
  const trimmed = name.replace(/\.[^.]+$/, "").trim();
  const first = trimmed[0];
  return first ? first.toUpperCase() : "#";
}

function baseName(path: string): string {
  return path.replace(/[\\/]+$/, "").split(/[\\/]/).pop() ?? path;
}

async function pickFileViaDaemon(): Promise<string | null> {
  const payload = await daemonPostJson<PickNativeResponse>("/api/core/fs/pick-native", {
    mode: "file",
    multiple: false,
  });
  if (!payload || payload.ok === false || payload.cancelled) {
    return null;
  }
  const path = (payload.paths ?? [])[0];
  return typeof path === "string" && path.trim() ? path.trim() : null;
}

export function CustomLaunchModal({
  entries,
  onAdd,
  onUpdate,
  onRemove,
  onRun,
  onClose,
  onPickFile,
}: CustomLaunchModalProps) {
  const [search, setSearch] = useState("");
  const [editingId, setEditingId] = useState<string | null>(null);
  const [formOpen, setFormOpen] = useState(false);
  const [form, setForm] = useState<FormState>(EMPTY_FORM);
  const [notice, setNotice] = useState("");
  const [noticeError, setNoticeError] = useState(false);
  const nameRef = useRef<HTMLInputElement>(null);

  const needle = search.trim().toLowerCase();
  const visible = useMemo(() => {
    if (!needle) {
      return [...entries];
    }
    return entries.filter((entry) => {
      const haystack = [
        entry.name,
        entry.target,
        entry.args ?? "",
        ...entryKeywords(entry),
      ]
        .join(" ")
        .toLowerCase();
      return haystack.includes(needle);
    });
  }, [entries, needle]);

  useEffect(() => {
    if (!formOpen) {
      return;
    }
    const node = nameRef.current;
    if (node && typeof node.focus === "function") {
      node.focus();
    }
  }, [formOpen]);

  const flash = (text: string, isError = false) => {
    setNotice(text);
    setNoticeError(isError);
  };

  const openCreate = () => {
    setEditingId(null);
    setForm(EMPTY_FORM);
    setFormOpen(true);
    flash("");
  };

  const openEdit = (entry: CustomLaunchEntry) => {
    setEditingId(entry.id);
    setForm(formOf(entry));
    setFormOpen(true);
    flash("");
  };

  const closeForm = () => {
    setFormOpen(false);
    setEditingId(null);
    setForm(EMPTY_FORM);
  };

  const submit = () => {
    const input = inputOf(form);
    if (!input) {
      flash("名称与目标路径或命令都必须填写", true);
      return;
    }
    if (editingId) {
      const ok = onUpdate(editingId, input);
      if (!ok) {
        flash("这条启动项已经不存在了", true);
        return;
      }
      flash("启动项已更新");
    } else {
      const added = onAdd(input);
      if (!added) {
        flash("这个目标已经有一条启动项了，直接编辑它即可", true);
        return;
      }
      flash("已新增启动项");
    }
    closeForm();
  };

  const chooseFile = () => {
    const picker = onPickFile ?? pickFileViaDaemon;
    void Promise.resolve()
      .then(() => picker())
      .then((path) => {
        if (!path) {
          return;
        }
        setForm((current) => ({
          ...current,
          target: path,
          name: current.name.trim() ? current.name : baseName(path),
        }));
      })
      .catch(() => {
        flash("打开文件选择器失败，可以手动填写路径", true);
      });
  };

  const onFormDrop = (event: DragEvent<HTMLElement>) => {
    const paths = filePathsFromFiles(Array.from(event.dataTransfer?.files ?? []));
    if (paths.length === 0) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    const path = paths[0];
    setForm((current) => ({
      ...current,
      target: path,
      name: current.name.trim() ? current.name : baseName(path),
    }));
  };

  const removeEntry = (entry: CustomLaunchEntry) => {
    onRemove(entry.id);
    if (editingId === entry.id) {
      closeForm();
    }
    flash(`已删除「${entry.name}」`);
  };

  const formValid = Boolean(form.name.trim() && form.target.trim());

  return (
    <section
      className="lunac-custom-launch"
      data-testid="launcher-custom-launch"
      aria-label="自定义启动"
      onDragOver={(event) => event.preventDefault()}
      onDrop={onFormDrop}
    >
      <header className="lunac-custom-launch__head">
        <span className="lunac-custom-launch__title">自定义启动</span>
        <input
          className="lunac-custom-launch__search"
          aria-label="搜索启动项"
          placeholder="搜索名称、关键词或路径"
          value={search}
          onChange={(event) => setSearch(event.target.value)}
        />
        <button
          type="button"
          className="lunac-custom-launch__primary"
          onClick={openCreate}
        >
          + 新增启动项
        </button>
        {onClose ? (
          <button
            type="button"
            className="lunac-custom-launch__ghost"
            aria-label="返回搜索"
            onClick={onClose}
          >
            返回
          </button>
        ) : null}
      </header>

      <div className="lunac-custom-launch__body">
        <div className="lunac-custom-launch__list">
          {visible.length === 0 ? (
            <p className="lunac-custom-launch__empty">
              {entries.length === 0
                ? "还没有自定义启动项。点右上角「+ 新增启动项」填名称与目标路径，之后在主搜索里输入名称或关键词即可直接启动。"
                : "没有匹配的启动项。"}
            </p>
          ) : (
            visible.map((entry) => (
              <div
                key={entry.id}
                className="lunac-custom-launch__card"
                data-testid="launcher-custom-launch-row"
                data-active={editingId === entry.id ? "true" : "false"}
              >
                <span className="lunac-custom-launch__icon" aria-hidden="true">
                  {iconGlyphOf(entry)}
                </span>
                <div className="lunac-custom-launch__info">
                  <span className="lunac-custom-launch__name">{entry.name}</span>
                  <span className="lunac-custom-launch__meta">
                    {[
                      entryKeywords(entry).join(" / "),
                      entry.args ? `${entry.target} ${entry.args}` : entry.target,
                      entry.delayMs ? `延迟 ${entry.delayMs} ms` : "",
                    ]
                      .filter(Boolean)
                      .join(" · ")}
                  </span>
                </div>
                <div className="lunac-custom-launch__card-actions">
                  <button
                    type="button"
                    className="lunac-custom-launch__action"
                    onClick={() => onRun(entry)}
                  >
                    运行
                  </button>
                  <button
                    type="button"
                    className="lunac-custom-launch__action"
                    onClick={() => openEdit(entry)}
                  >
                    编辑
                  </button>
                  <button
                    type="button"
                    className="lunac-custom-launch__action"
                    data-tone="danger"
                    onClick={() => removeEntry(entry)}
                  >
                    删除
                  </button>
                </div>
              </div>
            ))
          )}
        </div>

        {formOpen ? (
          <div className="lunac-custom-launch__editor" aria-label="启动项表单">
            <div className="lunac-custom-launch__editor-head">
              <span className="lunac-custom-launch__editor-title">
                {editingId ? "编辑启动项" : "新增启动项"}
              </span>
              <button
                type="button"
                className="lunac-custom-launch__ghost"
                onClick={closeForm}
              >
                收起
              </button>
            </div>
            <label className="lunac-custom-launch__field">
              <span className="lunac-custom-launch__label">名称</span>
              <input
                ref={nameRef}
                className="lunac-custom-launch__input"
                aria-label="名称"
                placeholder="例如：打开项目终端"
                value={form.name}
                onChange={(event) =>
                  setForm((current) => ({ ...current, name: event.target.value }))
                }
              />
            </label>
            <label className="lunac-custom-launch__field">
              <span className="lunac-custom-launch__label">触发关键词</span>
              <input
                className="lunac-custom-launch__input"
                aria-label="触发关键词"
                placeholder="逗号分隔多个，例如：zd, terminal"
                value={form.keywords}
                onChange={(event) =>
                  setForm((current) => ({ ...current, keywords: event.target.value }))
                }
              />
            </label>
            <div className="lunac-custom-launch__field">
              <span className="lunac-custom-launch__label">目标路径或命令</span>
              <div className="lunac-custom-launch__target-row">
                <input
                  className="lunac-custom-launch__input"
                  aria-label="目标路径或命令"
                  placeholder="可执行文件、文件夹或命令，也可把文件拖到面板里"
                  value={form.target}
                  onChange={(event) =>
                    setForm((current) => ({ ...current, target: event.target.value }))
                  }
                />
                <button
                  type="button"
                  className="lunac-custom-launch__ghost"
                  onClick={chooseFile}
                >
                  选择文件
                </button>
              </div>
            </div>
            <label className="lunac-custom-launch__field">
              <span className="lunac-custom-launch__label">启动参数（可选）</span>
              <input
                className="lunac-custom-launch__input"
                aria-label="启动参数（可选）"
                placeholder="原样附在目标之后"
                value={form.args}
                onChange={(event) =>
                  setForm((current) => ({ ...current, args: event.target.value }))
                }
              />
            </label>
            <label className="lunac-custom-launch__field">
              <span className="lunac-custom-launch__label">延迟 ms（可选）</span>
              <input
                className="lunac-custom-launch__input"
                aria-label="延迟 ms（可选）"
                inputMode="numeric"
                placeholder="0"
                value={form.delay}
                onChange={(event) =>
                  setForm((current) => ({ ...current, delay: event.target.value }))
                }
              />
            </label>
            <div className="lunac-custom-launch__editor-actions">
              <button
                type="button"
                className="lunac-custom-launch__primary"
                disabled={!formValid}
                onClick={submit}
              >
                {editingId ? "保存修改" : "新增"}
              </button>
              <button type="button" className="lunac-custom-launch__ghost" onClick={closeForm}>
                取消
              </button>
            </div>
          </div>
        ) : null}
      </div>

      {notice ? (
        <div
          className="lunac-custom-launch__notice"
          role="status"
          data-error={noticeError ? "true" : "false"}
        >
          {notice}
        </div>
      ) : null}
    </section>
  );
}
