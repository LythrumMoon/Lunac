/**
 * Personas pane (Batch 3B).
 *
 * Thin-bordered v2 rows with scope / current badges, a standalone add/edit
 * dialog, and row-click activation persisted to config/personas.json.
 */

import { useEffect, useRef, useState } from "react";

export type PersonaScope = "ai" | "pet" | "both";

export interface PersonaEntry {
  id: string;
  name: string;
  scope: PersonaScope;
  prompt: string;
  role?: string;
  builtin?: boolean;
}

export interface PersonasPaneProps {
  personas?: PersonaEntry[];
  activeAiId?: string;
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

const SCOPE_OPTIONS: ReadonlyArray<{ id: PersonaScope; label: string }> = [
  { id: "ai", label: "AI" },
  { id: "pet", label: "桌宠" },
  { id: "both", label: "通用" },
];

export function PersonasPane({
  personas = EMPTY_PERSONAS,
  activeAiId,
  activePetId,
  maxChars = 8000,
  onSave,
  onDelete,
  onActivateAi,
  onActivatePet,
}: PersonasPaneProps) {
  const [list, setList] = useState(personas);
  const [editing, setEditing] = useState<PersonaEntry | null>(null);
  const [draft, setDraft] = useState<PersonaEntry | null>(null);
  const [scopeOpen, setScopeOpen] = useState(false);
  const scopeRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => setList(personas), [personas]);

  useEffect(() => {
    if (!scopeOpen) {
      return;
    }
    const onPointerDown = (event: MouseEvent) => {
      if (!scopeRef.current?.contains(event.target as Node)) {
        setScopeOpen(false);
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setScopeOpen(false);
      }
    };
    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [scopeOpen]);

  const beginAdd = () => {
    const persona: PersonaEntry = {
      id: `persona-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
      name: "新人格",
      scope: "ai",
      prompt: "",
    };
    setEditing(null);
    setDraft(persona);
    setScopeOpen(false);
  };

  const beginEdit = (persona: PersonaEntry) => {
    setEditing(persona);
    setDraft({ ...persona });
  };

  const close = () => {
    setEditing(null);
    setDraft(null);
    setScopeOpen(false);
  };

  const save = async () => {
    if (!draft) {
      return;
    }
    const persona: PersonaEntry = {
      ...draft,
      name: draft.name.trim() || "未命名人格",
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
    if (persona.scope === "pet") {
      await onActivatePet?.(persona.id);
    } else {
      await onActivateAi?.(persona.id);
    }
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
          const isPet = activePetId === persona.id;
          return (
            <li
              key={persona.id}
              className="lunac-persona-row"
              data-active={isAi || isPet ? "true" : "false"}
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
                    {isPet ? <span className="lunac-settings-badge">桌宠当前</span> : null}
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
        保存到 config/personas.json ; 点一行切换人格，改动在下次启动 AI 时生效。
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
              <div className="lunac-settings-field">
                <span>作用域</span>
                <div className="lunac-dropdown" ref={scopeRef}>
                  <button
                    type="button"
                    className="lunac-dropdown__trigger"
                    aria-label="人格作用域"
                    aria-haspopup="listbox"
                    aria-expanded={scopeOpen}
                    onClick={() => setScopeOpen((value) => !value)}
                  >
                    <span>{SCOPE_LABEL[draft.scope]}</span>
                    <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                      <path d="M6 9l6 6 6-6" />
                    </svg>
                  </button>
                  {scopeOpen ? (
                    <ul className="lunac-dropdown__menu" role="listbox" aria-label="人格作用域">
                      {SCOPE_OPTIONS.map((option) => (
                        <li
                          key={option.id}
                          role="option"
                          aria-selected={draft.scope === option.id}
                          tabIndex={0}
                          className="lunac-dropdown__option"
                          data-active={draft.scope === option.id ? "true" : "false"}
                          onClick={() => {
                            setDraft({ ...draft, scope: option.id });
                            setScopeOpen(false);
                          }}
                          onKeyDown={(event) => {
                            if (event.key === "Enter" || event.key === " ") {
                              event.preventDefault();
                              setDraft({ ...draft, scope: option.id });
                              setScopeOpen(false);
                            }
                          }}
                        >
                          {option.label}
                        </li>
                      ))}
                    </ul>
                  ) : null}
                </div>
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
