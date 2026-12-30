/**
 * Embedded AI Settings view (Batch 3B): the v2 panes share a dark canvas,
 * a 180px category rail and an open section-bar aesthetic.
 *
 * 左侧导航 5 项：`模型` / `技能与工具` / `人格` / `用量与成本` / `认知与演进`。
 * 「技能与工具」页（内部 tab id 仍为 `capability`）只保留真正有用的两个子页签
 * （技能 / 工具与 MCP）；能力包那层冗余 UI 已在批次 3 收口移除。
 * 仍保留 `initialTab="tools"` / `"skills"` 的兼容映射：两者都落到这一页，
 * 并定位到对应子页签。
 */

import { useEffect, useState, type ReactNode } from "react";

import { MindGraphPane, type MindGraphPaneProps } from "./MindGraphPane";
import { ModelsPane, type ModelsPaneProps } from "./ModelsPane";
import { PersonasPane, type PersonasPaneProps } from "./PersonasPane";
import {
  CapabilitiesPane,
  type CapabilitiesPaneProps,
  type CapabilitySubTab,
} from "./CapabilitiesPane";
import { UsageCostPane, type UsageCostPaneProps } from "./UsageCostPane";

export type AiSettingsTab = "model" | "tools" | "skills" | "capability" | "persona" | "cost" | "mind";

export const AI_SETTINGS_TABS: ReadonlyArray<{ id: AiSettingsTab; label: string }> = [
  { id: "model", label: "模型" },
  { id: "capability", label: "技能与工具" },
  { id: "persona", label: "人格" },
  { id: "cost", label: "用量与成本" },
  { id: "mind", label: "认知与演进" },
];

/** 旧 tab id → 归一后的导航项。`tools` / `skills` 都落到「技能与工具」。 */
export function normalizeAiSettingsTab(tab: AiSettingsTab): AiSettingsTab {
  if (tab === "tools" || tab === "skills") {
    return "capability";
  }
  return tab;
}

/** 旧 tab id → 「技能与工具」页的子页签（其他 tab 不给初始子页签）。 */
export function capabilitySubTabFor(tab: AiSettingsTab): CapabilitySubTab | undefined {
  if (tab === "tools") {
    return "tools";
  }
  if (tab === "skills") {
    return "skills";
  }
  return undefined;
}

export interface AiSettingsWindowProps {
  initialTab?: AiSettingsTab;
  onClose?: () => void;
  modelsPane?: ModelsPaneProps;
  /** 「技能与工具」页（技能 + 工具与 MCP）。 */
  capabilityPane?: CapabilitiesPaneProps;
  /** 兼容旧调用方：`skillsPane` 与 `capabilityPane` 指向同一个页面。 */
  skillsPane?: CapabilitiesPaneProps;
  /** 兼容旧调用方：`toolsPane` 里的工具列表会被合进「工具与 MCP」子页签。 */
  toolsPane?: CapabilitiesPaneProps;
  personasPane?: PersonasPaneProps;
  usagePane?: UsageCostPaneProps;
  mindPane?: MindGraphPaneProps;
  extra?: Partial<Record<AiSettingsTab, ReactNode>>;
}

export function AiSettingsWindow({
  initialTab = "model",
  onClose,
  modelsPane = {},
  capabilityPane,
  skillsPane,
  toolsPane,
  personasPane = {},
  usagePane = {},
  mindPane = {},
  extra = {},
}: AiSettingsWindowProps) {
  const [tab, setTab] = useState<AiSettingsTab>(normalizeAiSettingsTab(initialTab));
  const [subTab, setSubTab] = useState<CapabilitySubTab | undefined>(
    capabilitySubTabFor(initialTab),
  );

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

  const capabilityProps = capabilityPane ?? skillsPane ?? toolsPane ?? {};

  const pane: Record<AiSettingsTab, ReactNode> = {
    model: modelsPane ? <ModelsPane {...modelsPane} /> : null,
    capability: (
      <CapabilitiesPane
        {...capabilityProps}
        initialSubTab={subTab}
        onSubTabChange={setSubTab}
      />
    ),
    // 旧的 `tools` / `skills` 两个 tab id 已经不占导航项，永远落到「能力」。
    tools: null,
    skills: null,
    persona: personasPane ? <PersonasPane {...personasPane} /> : null,
    cost: usagePane ? (
      <div className="lunac-settings-pane__pane-fill">
        <UsageCostPane {...usagePane} />
      </div>
    ) : null,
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
              onClick={() => {
                setTab(category.id);
                if (category.id !== "capability") {
                  setSubTab(undefined);
                }
              }}
            >
              {category.label}
            </button>
          ))}
        </nav>
        <div
          className="lunac-settings-window__content"
          data-tab={tab}
          /* 「认知与演进」页让路线图画布撑满整个内容区高度（外层仍可滚动）。 */
          style={
            tab === "mind"
              ? { display: "flex", flexDirection: "column", minHeight: 0 }
              : undefined
          }
        >
          {extra[tab] ?? pane[tab]}
        </div>
      </div>
    </section>
  );
}
