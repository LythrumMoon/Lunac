/**
 * Personas pane (Batch 3B / Pet V4 slice A).
 *
 * Thin-bordered v2 rows with scope / current badges, a standalone add/edit
 * dialog, and row-click activation persisted to config/personas.json.
 *
 * Pet V4 切片 A：桌宠人格已迁到 pet-console 的「人格」页签（独立存储），
 * 这里只保留 AI 人格 —— `scope === "pet"` 一律过滤掉，也不再渲染桌宠标签。
 */

import { useEffect, useState } from "react";

export type PersonaScope = "ai" | "pet" | "both";

/** AI 人格的回复风格（弹窗里的胶囊按钮）。 */
export type PersonaStyle = "concise" | "balanced" | "detailed";

export interface PersonaEntry {
  id: string;
  name: string;
  scope: PersonaScope;
  prompt: string;
  role?: string;
  builtin?: boolean;
  /** 「称呼我为」：AI 回复时对用户的固定称呼。 */
  address?: string;
  /** 「回复风格」：精炼 / 均衡 / 详尽。 */
  style?: PersonaStyle;
}

export interface PersonasPaneProps {
  personas?: PersonaEntry[];
  activeAiId?: string;
  /** 宿主仍会注入桌宠字段；AI 设置已不再使用它们（桌宠人格独立存储）。 */
  activePetId?: string;
  maxChars?: number;
  onSave?: (persona: PersonaEntry) => void | Promise<void>;
  onDelete?: (id: string) => void | Promise<void>;
  onActivateAi?: (id: string) => void | Promise<void>;
  onActivatePet?: (id: string) => void | Promise<void>;
}

const SCOPE_LABEL: Record<PersonaScope, string> = {
  ai: "AI",
  pet: "桌宠",
  both: "通用",
};

const EMPTY_PERSONAS: PersonaEntry[] = [];

const STYLE_OPTIONS: ReadonlyArray<{ id: PersonaStyle; label: string }> = [
  { id: "concise", label: "精炼" },
  { id: "balanced", label: "均衡" },
  { id: "detailed", label: "详尽" },
];

/** 桌宠人格有独立存储，AI 设置里只留 `ai` / `both` 两种作用域。 */
function aiOnly(personas: PersonaEntry[]): PersonaEntry[] {
  return personas.filter((persona) => persona.scope !== "pet");
}

export function PersonasPane({
  personas = EMPTY_PERSONAS,
  activeAiId,
  maxChars = 8000,
  onSave,
  onDelete,
  onActivateAi,
}: PersonasPaneProps) {
  const [list, setList] = useState(() => aiOnly(personas));
  const [editing, setEditing] = useState<PersonaEntry | null>(null);
  const [draft, setDraft] = useState<PersonaEntry | null>(null);

  useEffect(() => setList(aiOnly(personas)), [personas]);

  const beginAdd = () => {
    const persona: PersonaEntry = {
      id: `persona-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
      name: "新人格",
      scope: "ai",
      prompt: "",
      address: "",
      style: "balanced",
    };
    setEditing(null);
    setDraft(persona);
  };

  const beginEdit = (persona: PersonaEntry) => {
    setEditing(persona);
    setDraft({ ...persona, style: persona.style ?? "balanced" });
  };

  const close = () => {
    setEditing(null);
    setDraft(null);
  };

  const save = async () => {
    if (!draft) {
      return;
    }
    const persona: PersonaEntry = {
      ...draft,
      name: draft.name.trim() || "未命名人格",
      // 弹窗里没有作用域选择：新增固定 `ai`，编辑时沿用原作用域（不把 `both` 悄悄改写）。
      scope: editing ? draft.scope : "ai",
      address: (draft.address ?? "").trim(),
      style: draft.style ?? "balanced",
    };
    setList((current) => {
      const exists = current.some((entry) => entry.id === persona.id);
      return exists
        ? current.map((entry) => (entry.id === persona.id ? persona : entry))
        : [...current, persona];
    });
    close();
    await onSave?.(persona);
  };

  const remove = async (persona: PersonaEntry) => {
    if (list.length <= 1) {
      return;
    }
    setList((current) => current.filter((entry) => entry.id !== persona.id));
    await onDelete?.(persona.id);
  };

  const activate = async (persona: PersonaEntry) => {
    await onActivateAi?.(persona.id);
  };

  const promptLength = draft?.prompt.length ?? 0;

  return (
    <section className="lunac-settings-pane" aria-label="人格">
      <div className="lunac-settings-section-bar">
        <span>人格</span>
        <span className="lunac-settings-section-bar__count">共 {list.length} 个人格</span>
        <span className="lunac-settings-section-bar__actions">
          <button type="button" className="lunac-settings-button" onClick={beginAdd}>
            + 新增人格
          </button>
        </span>
      </div>

      <ul className="lunac-persona-list" aria-label="人格列表">
        {list.map((persona) => {
          const isAi = activeAiId === persona.id;
          return (
            <li
              key={persona.id}
              className="lunac-persona-row"
              data-active={isAi ? "true" : "false"}
            >
              <button
                type="button"
                className="lunac-persona-row__main"
                aria-label={`切换人格 ${persona.name}`}
                onClick={() => void activate(persona)}
              >
                <svg className="lunac-persona-row__icon" width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                  <circle cx="12" cy="8" r="4" />
                  <path d="M5 20a7 7 0 0 1 14 0" />
                </svg>
                <span className="lunac-persona-row__text">
                  <span className="lunac-persona-row__title">
                    {persona.name}
                    <span className="lunac-settings-badge" data-scope={persona.scope}>
                      {SCOPE_LABEL[persona.scope]}
                    </span>
                    {isAi ? <span className="lunac-settings-badge">AI 当前</span> : null}
                    {persona.address ? (
                      <span className="lunac-settings-badge">称呼 {persona.address}</span>
                    ) : null}
                  </span>
                  <span className="lunac-persona-row__desc">
                    {persona.prompt.trim().slice(0, 80) || "（空人格）"}
                  </span>
                </span>
              </button>
              <button
                type="button"
                className="lunac-icon-button"
                aria-label={`编辑人格 ${persona.name}`}
                title="编辑人格"
                onClick={() => beginEdit(persona)}
              >
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                  <path d="M4 20l4.5-1l9-9l-3.5-3.5l-9 9z" />
                  <path d="M14 6.5l3.5 3.5" />
                </svg>
              </button>
              <button
                type="button"
                className="lunac-icon-button lunac-icon-button--danger"
                aria-label={`删除人格 ${persona.name}`}
                title={list.length <= 1 ? "至少保留一个人格" : "删除人格"}
                disabled={list.length <= 1}
                onClick={() => void remove(persona)}
              >
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                  <path d="M4 7h16" />
                  <path d="M9 7V4h6v3" />
                  <path d="M6 7l1 13h10l1-13" />
                </svg>
              </button>
            </li>
          );
        })}
      </ul>

      <p className="lunac-settings-note">
        保存到 config/personas.json ; 点一行切换人格，改动在下次启动 AI 时生效。桌宠人格已迁到桌宠控制台的「人格」页签。
      </p>

      {draft ? (
        <div className="lunac-v2-modal-backdrop lunac-settings-modal" onClick={close}>
          <div
            className="lunac-v2-modal lunac-settings-modal__card"
            role="dialog"
            aria-modal="true"
            aria-label={editing ? "编辑人格" : "新增人格"}
            onClick={(event) => event.stopPropagation()}
          >
            <div className="lunac-model-modal__head">
              <span className="lunac-v2-modal__title">{editing ? "编辑人格" : "新增人格"}</span>
              <button type="button" className="lunac-v2-modal__close" aria-label="关闭人格弹窗" onClick={close}>
                取消
              </button>
            </div>
            <div className="lunac-settings-inline">
              <label className="lunac-settings-grow">
                <span>名称</span>
                <input
                  aria-label="人格名称"
                  value={draft.name}
                  onChange={(event) => setDraft({ ...draft, name: event.target.value })}
                />
              </label>
            </div>
            <div className="lunac-settings-inline">
              <label className="lunac-settings-grow">
                <span>称呼我为</span>
                <input
                  aria-label="称呼我为"
                  placeholder="例如：老板 / 指挥官 / 你的昵称"
                  value={draft.address ?? ""}
                  onChange={(event) => setDraft({ ...draft, address: event.target.value })}
                />
              </label>
            </div>
            <div className="lunac-settings-field">
              <span>回复风格</span>
              <div className="lunac-persona-style" role="group" aria-label="回复风格">
                {STYLE_OPTIONS.map((option) => (
                  <button
                    key={option.id}
                    type="button"
                    className="lunac-persona-style__pill"
                    data-active={(draft.style ?? "balanced") === option.id ? "true" : "false"}
                    aria-pressed={(draft.style ?? "balanced") === option.id}
                    onClick={() => setDraft({ ...draft, style: option.id })}
                  >
                    {option.label}
                  </button>
                ))}
              </div>
            </div>
            <textarea
              className="lunac-personas__prompt"
              aria-label="人格提示词"
              rows={8}
              maxLength={maxChars}
              value={draft.prompt}
              onChange={(event) => setDraft({ ...draft, prompt: event.target.value })}
            />
            <div className="lunac-personas__counter" data-over={promptLength >= maxChars ? "true" : "false"}>
              {promptLength} / {maxChars}
            </div>
            <div className="lunac-v2-modal__foot">
              <button type="button" className="lunac-v2-modal__close" onClick={close}>
                取消
              </button>
              <button type="button" className="lunac-settings-button lunac-settings-button--primary" onClick={() => void save()}>
                保存
              </button>
            </div>
          </div>
        </div>
      ) : null}
    </section>
  );
}
