/**
 * AI Settings window (EM-16): 5 panes plus the cognitive graph, sharing the
 * dark settings shell and a left category rail.
 */

import { useState, type ReactNode } from "react";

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
  const pane: Record<AiSettingsTab, ReactNode> = {
    model: modelsPane ? <ModelsPane {...modelsPane} /> : null,
    tools: toolsPane ? <ToolsMcpPane {...toolsPane} /> : null,
    skills: skillsPane ? <SkillsPacksPane {...skillsPane} /> : null,
    persona: personasPane ? <PersonasPane {...personasPane} /> : null,
    cost: usagePane ? <UsageCostPane {...usagePane} /> : null,
    mind: mindPane ? <MindGraphPane {...mindPane} /> : null,
  };

  return (
    <section className="lunac-settings-window" aria-label="AI 设置">
      <header className="lunac-settings-window__head">
        <span className="lunac-settings-window__title">AI 设置</span>
        <span className="lunac-settings-pane__spacer" />
        {onClose ? (
          <button
            type="button"
            className="lunac-settings-window__close"
            aria-label="关闭 AI 设置"
            onClick={onClose}
          >
            ×
          </button>
        ) : null}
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
