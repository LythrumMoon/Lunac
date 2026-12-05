/**
 * Personas pane (EM-16): AI / 桌宠 / 通用 scope badges, live 8000-char counter
 * and a guard that keeps the final preset from being deleted.
 */

import { useEffect, useState } from "react";

export type PersonaScope = "ai" | "pet" | "both";

export interface PersonaEntry {
  id: string;
  name: string;
  scope: PersonaScope;
  prompt: string;
}

export interface PersonasPaneProps {
  personas?: PersonaEntry[];
  activeAiId?: string;
  activePetId?: string;
  maxChars?: number;
  onSave?: (persona: PersonaEntry) => void;
  onDelete?: (id: string) => void;
  onActivateAi?: (id: string) => void;
  onActivatePet?: (id: string) => void;
}

const SCOPE_LABEL: Record<PersonaScope, string> = {
  ai: "AI",
  pet: "桌宠",
  both: "通用",
};

const EMPTY_PERSONAS: PersonaEntry[] = [];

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
  const [selectedId, setSelectedId] = useState(personas[0]?.id ?? "");
  const [draft, setDraft] = useState<PersonaEntry | null>(personas[0] ?? null);

  useEffect(() => {
    setList(personas);
    setSelectedId((current) => (personas.some((item) => item.id === current) ? current : personas[0]?.id ?? ""));
  }, [personas]);

  useEffect(() => {
    setDraft(list.find((persona) => persona.id === selectedId) ?? null);
  }, [list, selectedId]);

  const addPersona = () => {
    const persona: PersonaEntry = {
      id: `persona-${Date.now()}`,
      name: "新人格",
      scope: "ai",
      prompt: "",
    };
    const next = [...list, persona];
    setList(next);
    setSelectedId(persona.id);
    setDraft(persona);
  };

  const save = () => {
    if (!draft) {
      return;
    }
    const next = list.map((persona) => (persona.id === draft.id ? draft : persona));
    setList(next);
    onSave?.(draft);
  };

  const remove = (id: string) => {
    if (list.length <= 1) {
      return;
    }
    const next = list.filter((persona) => persona.id !== id);
    setList(next);
    onDelete?.(id);
    if (selectedId === id) {
      setSelectedId(next[0]?.id ?? "");
    }
  };

  const promptLength = draft?.prompt.length ?? 0;

  return (
    <section className="lunac-settings-pane" aria-label="人格">
      <header className="lunac-settings-pane__head">
        <h2>人格</h2>
        <span className="lunac-settings-pane__spacer" />
        <button type="button" className="lunac-settings-button" onClick={addPersona}>
          + 新增人格
        </button>
      </header>
      <div className="lunac-settings-pane__body lunac-personas">
        <ul className="lunac-personas__list">
          {list.map((persona) => (
            <li
              key={persona.id}
              className="lunac-personas__item"
              data-active={persona.id === selectedId ? "true" : "false"}
            >
              <button
                type="button"
                className="lunac-personas__select"
                onClick={() => setSelectedId(persona.id)}
              >
                <span className="lunac-personas__name">
                  {persona.name}
                  <span className="lunac-settings-badge" data-scope={persona.scope}>
                    {SCOPE_LABEL[persona.scope]}
                  </span>
                  {activeAiId === persona.id ? <span className="lunac-settings-badge">AI 当前</span> : null}
                  {activePetId === persona.id ? (
                    <span className="lunac-settings-badge">桌宠当前</span>
                  ) : null}
                </span>
                <span className="lunac-personas__excerpt">
                  {persona.prompt.trim().slice(0, 60) || "（空人格）"}
                </span>
              </button>
              <button
                type="button"
                className="lunac-settings-button lunac-settings-button--danger"
                aria-label={`删除人格 ${persona.name}`}
                title={list.length <= 1 ? "至少保留一个人格" : "删除人格"}
                disabled={list.length <= 1}
                onClick={() => remove(persona.id)}
              >
                删除
              </button>
            </li>
          ))}
        </ul>

        {draft ? (
          <div className="lunac-personas__editor">
            <div className="lunac-settings-inline">
              <label>
                <span>名称</span>
                <input
                  aria-label="人格名称"
                  value={draft.name}
                  onChange={(event) => setDraft({ ...draft, name: event.target.value })}
                />
              </label>
              <label>
                <span>作用域</span>
                <select
                  aria-label="人格作用域"
                  value={draft.scope}
                  onChange={(event) =>
                    setDraft({ ...draft, scope: event.target.value as PersonaScope })
                  }
                >
                  <option value="ai">AI</option>
                  <option value="pet">桌宠</option>
                  <option value="both">通用</option>
                </select>
              </label>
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
            <div className="lunac-settings-inline">
              <button type="button" className="lunac-settings-button" onClick={save}>
                保存
              </button>
              <button type="button" className="lunac-settings-button" onClick={() => onActivateAi?.(draft.id)}>
                设为 AI
              </button>
              <button type="button" className="lunac-settings-button" onClick={() => onActivatePet?.(draft.id)}>
                设为桌宠
              </button>
            </div>
          </div>
        ) : (
          <div className="lunac-settings-empty">暂无选中的沙盒</div>
        )}
      </div>
    </section>
  );
}
