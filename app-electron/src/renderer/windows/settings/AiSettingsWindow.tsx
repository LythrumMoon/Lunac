/**
 * Embedded AI Settings view (Batch 3B): the six v2 panes share a dark canvas,
 * a 180px category rail and an open section-bar aesthetic.
 */

import { useEffect, useState, type ReactNode } from "react";

import { MindGraphPane, type MindGraphPaneProps } from "./MindGraphPane";
import { ModelsPane, type ModelsPaneProps } from "./ModelsPane";
import { PersonasPane, type PersonasPaneProps } from "./PersonasPane";
import { SkillsPacksPane, type SkillsPacksPaneProps } from "./SkillsPacksPane";
import { ToolsMcpPane, type ToolsMcpPaneProps } from "./ToolsMcpPane";
import { UsageCostPane, type UsageCostPaneProps } from "./UsageCostPane";

export type AiSettingsTab = "model" | "tools" | "skills" | "persona" | "cost" | "mind";

export const AI_SETTINGS_TABS: ReadonlyArray<{ id: AiSettingsTab; label: string }> = [
  { id: "model", label: "模型" },
  { id: "tools", label: "工具" },
  { id: "skills", label: "能力与技能" },
  { id: "persona", label: "人格" },
  { id: "cost", label: "用量与成本" },
  { id: "mind", label: "认知与演进" },
];

export interface AiSettingsWindowProps {
  initialTab?: AiSettingsTab;
  onClose?: () => void;
  modelsPane?: ModelsPaneProps;
  toolsPane?: ToolsMcpPaneProps;
  skillsPane?: SkillsPacksPaneProps;
  personasPane?: PersonasPaneProps;
  usagePane?: UsageCostPaneProps;
  mindPane?: MindGraphPaneProps;
  extra?: Partial<Record<AiSettingsTab, ReactNode>>;
}

export function AiSettingsWindow({
  initialTab = "model",
  onClose,
  modelsPane = {},
  toolsPane = {},
  skillsPane = {},
  personasPane = {},
  usagePane = {},
  mindPane = {},
  extra = {},
}: AiSettingsWindowProps) {
  const [tab, setTab] = useState<AiSettingsTab>(initialTab);

  useEffect(() => {
    if (!onClose) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") {
        return;
      }
      if (document.querySelector(".lunac-v2-modal-backdrop, .lunac-model-modal, .lunac-settings-modal")) {
        return;
      }
      onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onClose]);

  const pane: Record<AiSettingsTab, ReactNode> = {
    model: modelsPane ? <ModelsPane {...modelsPane} /> : null,
    tools: toolsPane ? <ToolsMcpPane {...toolsPane} /> : null,
    skills: skillsPane ? <SkillsPacksPane {...skillsPane} /> : null,
    persona: personasPane ? <PersonasPane {...personasPane} /> : null,
    cost: usagePane ? <UsageCostPane {...usagePane} /> : null,
    mind: mindPane ? <MindGraphPane {...mindPane} /> : null,
  };

  return (
    <section className="lunac-settings-window lunac-settings-window--ai" aria-label="AI 设置">
      <header className="lunac-settings-window__head">
        <button
          type="button"
          className="lunac-settings-window__back"
          aria-label="返回"
          onClick={onClose}
        >
          <svg
            width="15"
            height="15"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M19 12H5" />
            <path d="M12 19l-7-7l7-7" />
          </svg>
          <span>返回</span>
        </button>
        <span className="lunac-settings-window__title">AI 设置</span>
      </header>
      <div className="lunac-settings-window__body">
        <nav className="lunac-settings-nav" aria-label="AI 设置分类">
          {AI_SETTINGS_TABS.map((category) => (
            <button
              key={category.id}
              type="button"
              className="lunac-settings-nav__item"
              data-active={tab === category.id ? "true" : "false"}
              aria-current={tab === category.id ? "page" : undefined}
              onClick={() => setTab(category.id)}
            >
              {category.label}
            </button>
          ))}
        </nav>
        <div className="lunac-settings-window__content" data-tab={tab}>
          {extra[tab] ?? pane[tab]}
        </div>
      </div>
    </section>
  );
}
