/**
 * 桌宠控制台 · persona 页签。
 * 阶段 1 · 域 A · 切片 A1b：从 `PetConsole.tsx` 原样迁出。
 */

import { PET_HUB_SUBTABS, PET_THINKING_EFFORTS } from "./types";
import { PencilIcon } from "./ui";
import { PetHistoryPanel } from "../PetHistoryPanel";
import { PetPersonaSuggestions } from "../PetPersonaSuggestions";
import { PetMemoryEvolutionTree } from "./PetMemoryEvolutionTree";
import type { PetConsoleCtx } from "./usePetConsoleCtx";

export function PetPersonaHubTab({ ctx }: { ctx: PetConsoleCtx }) {
  const {
    hubTab, setHubTab, personaId, petMemory, setPetMemory, petMemoryLoading, petMemorySaving,
    setPersonaEditor, petEffort, flash, commitPetEffort, savePetMemory, clearPetMemory,
    commitPersona, mergedPersonas, activePersona, reloadPetPersonas,
  } = ctx;

  return (
          <div className="lunac-pet-hub" data-testid="pet-persona-hub">
            <aside className="lunac-pet-hub__rail" aria-label="桌宠人格列表">
              <button
                type="button"
                className="lunac-pet-btn lunac-pet-btn--primary"
                aria-label="新增桌宠人格预设"
                onClick={() => setPersonaEditor({ persona: null })}
              >
                + 新增预设
              </button>
              <div className="lunac-pet-hub__rail-list">
                {mergedPersonas.map((persona) => (
                  <div key={persona.id} className="lunac-pet-hub__rail-item">
                    <button
                      type="button"
                      className="lunac-pet-hub__rail-btn"
                      data-active={personaId === persona.id ? "true" : "false"}
                      aria-label={`切换到桌宠人格 ${persona.name}`}
                      aria-pressed={personaId === persona.id}
                      onClick={() => commitPersona(persona.id)}
                    >
                      <span className="lunac-pet-hub__rail-name" title={persona.name}>
                        {persona.name}
                      </span>
                    </button>
                    <button
                      type="button"
                      className="lunac-pet-hub__rail-edit"
                      aria-label={`编辑桌宠人格 ${persona.name}`}
                      title="编辑桌宠人格"
                      onClick={(event) => {
                        event.stopPropagation();
                        setPersonaEditor({ persona });
                      }}
                    >
                      <PencilIcon />
                    </button>
                  </div>
                ))}
              </div>
            </aside>
            <section className="lunac-pet-hub__main">
              <div
                className="lunac-pet-hub__subtabs"
                role="tablist"
                aria-label="人格与对话子页签"
              >
                {PET_HUB_SUBTABS.map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    role="tab"
                    className="lunac-pet-hub__subtab"
                    data-active={hubTab === item.id ? "true" : "false"}
                    aria-selected={hubTab === item.id}
                    onClick={() => setHubTab(item.id)}
                  >
                    {item.label}
                  </button>
                ))}
              </div>
              {hubTab === "profile" ? (
                <div className="lunac-pet-hub__pane" data-testid="pet-hub-profile">
                  <div className="lunac-pet-hub__persona-head">
                    <h3 className="lunac-pet-hub__persona-name">
                      {activePersona?.name ?? "跟随当前 AI 人格"}
                    </h3>
                    <button
                      type="button"
                      className="lunac-pet-btn lunac-pet-btn--primary"
                      aria-label="编辑当前人格"
                      disabled={!activePersona}
                      onClick={() => {
                        if (activePersona) {
                          setPersonaEditor({ persona: activePersona });
                        }
                      }}
                    >
                      编辑当前人格
                    </button>
                  </div>
                  <div className="lunac-pet-note">
                    {activePersona?.description?.trim() || "暂无简介"}
                  </div>
                  <div className="lunac-pet-field">
                    <span className="lunac-pet-field__label">提示词摘要</span>
                    <div className="lunac-pet-hub__prompt">
                      {activePersona?.prompt?.trim() || "尚未填写人格提示词"}
                    </div>
                  </div>
                  <div className="lunac-pet-field lunac-pet-field--spaced">
                    <span className="lunac-pet-field__label">桌宠思考力度</span>
                    <div
                      className="lunac-pet-pills"
                      role="group"
                      aria-label="桌宠思考力度"
                      data-effort={petEffort}
                    >
                      {PET_THINKING_EFFORTS.map((item) => (
                        <button
                          key={item.id}
                          type="button"
                          className="lunac-pet-pill"
                          data-active={petEffort === item.id ? "true" : "false"}
                          aria-pressed={petEffort === item.id}
                          onClick={() => commitPetEffort(item.id)}
                        >
                          {item.label}
                        </button>
                      ))}
                    </div>
                  </div>
                </div>
              ) : null}
              {hubTab === "history" ? (
                <div
                  className="lunac-pet-hub__pane lunac-pet-hub__pane--fill"
                  data-testid="pet-hub-history"
                >
                  <PetHistoryPanel personaId={personaId} embedded onNotice={flash} />
                </div>
              ) : null}
              {hubTab === "memory" ? (
                <div
                  className="lunac-pet-hub__pane lunac-pet-hub__pane--fill"
                  data-testid="pet-hub-memory"
                >
                  <PetMemoryEvolutionTree
                    personaId={personaId}
                    personaName={activePersona?.name}
                    memory={petMemory}
                    memoryLoading={petMemoryLoading}
                    memorySaving={petMemorySaving}
                    personas={mergedPersonas}
                    onMemoryChange={setPetMemory}
                    onSaveMemory={savePetMemory}
                    onClearMemory={clearPetMemory}
                    onAdopted={reloadPetPersonas}
                    onNotice={flash}
                  />
                </div>
              ) : null}
              {hubTab === "evolve" ? (
                <div className="lunac-pet-hub__pane" data-testid="pet-hub-evolve">
                  <PetPersonaSuggestions
                    personaId={personaId}
                    personaName={activePersona?.name}
                    onNotice={flash}
                    onAdopted={reloadPetPersonas}
                  />
                </div>
              ) : null}
            </section>
          </div>
  );
}
