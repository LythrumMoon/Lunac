/**
 * 「技能与工具」页（模块 4）：原先分开的「工具」与「能力与技能」合成一页的两个子页签。
 *
 *   1. 技能（Skills）—— 内置 / 用户 / 外部标准技能（SKILL.md、.cursor/rules/*.mdc）；
 *   2. 工具（Tools & MCP）—— 内置工具开关 + 外置 MCP 服务器（标准 mcpServers JSON）。
 *
 * 批次 3 收口：能力 / 能力包（CapabilityPack）那层空壳子页签已移除，页面默认就落在
 * 真正有用的「技能」与「工具与 MCP」上；`CapabilitySubTab` 仍兼容旧的
 * `initialTab="tools"` / `"skills"` 落点。
 *
 * 三条纪律：不改写用户资产（外部技能与 MCP 配置原样登记）、界面不出现原生 select /
 * emoji / 硬编码色。
 *
 * 技能列表与未修改的技能渲染全部复用 `SkillsPacksPane`（同一份实现，`docs/forbidden.md` §62）。
 */

import { useEffect, useState } from "react";

import {
  SkillsPacksPane,
  type ExternalSkillEntry,
  type SkillsPacksPaneProps,
  type SkillEntry,
} from "./SkillsPacksPane";
import { ToolsMcpPane, type ToolEntry } from "./ToolsMcpPane";

export type { ExternalSkillEntry } from "./SkillsPacksPane";

/** 子页签只有两个：技能 / 工具与 MCP。`capabilities` 仅保留给旧链接兼容。 */
export type CapabilitySubTab = "capabilities" | "skills" | "tools";

/** 旧「能力组合」数据结构，仅保留导出以兼容尚未迁移的调用方。 */
export interface AbilityEntry {
  id: string;
  name: string;
  description?: string;
  skills: string[];
  tools: string[];
  memoryNamespaces: string[];
}

export interface McpServerEntry {
  name: string;
  enabled: boolean;
  /** `stdio` / `http`（Streamable HTTP）/ `sse`。 */
  transport: string;
  valid: boolean;
  reason?: string;
}

export interface CapabilitiesPaneProps extends Omit<SkillsPacksPaneProps, "externalSkills"> {
  tools?: ToolEntry[];
  onToolSave?: (tools: ToolEntry[]) => void | Promise<void>;
  /** @deprecated 能力组合已收口移除，仅为兼容旧调用方保留。 */
  abilities?: AbilityEntry[];
  /** @deprecated 能力组合已收口移除，仅为兼容旧调用方保留。 */
  onAbilitySave?: (ability: {
    id?: string;
    name: string;
    description: string;
    skills: string[];
    tools: string[];
    memoryNamespaces: string[];
  }) => void | Promise<void>;
  /** @deprecated 能力组合已收口移除，仅为兼容旧调用方保留。 */
  onAbilityDelete?: (id: string) => void | Promise<void>;
  mcpServers?: McpServerEntry[];
  onMcpServersSave?: (pasted: string) => void | Promise<void>;
  onMcpToggle?: (name: string, enabled: boolean) => void | Promise<void>;
  onMcpDelete?: (name: string) => void | Promise<void>;
  externalSkills?: ExternalSkillEntry[];
  /** 页面首次渲染时停在哪个子页签（`initialTab="tools"` / `"skills"` 的兼容落点）。 */
  initialSubTab?: CapabilitySubTab;
  onSubTabChange?: (tab: CapabilitySubTab) => void;
}

const EMPTY_SERVERS: McpServerEntry[] = [];
const EMPTY_EXTERNAL: ExternalSkillEntry[] = [];
const EMPTY_TOOLS: ToolEntry[] = [];
const EMPTY_SKILLS: SkillEntry[] = [];

const SUB_TABS: ReadonlyArray<{ id: CapabilitySubTab; label: string }> = [
  { id: "skills", label: "技能" },
  { id: "tools", label: "工具与 MCP" },
];

const TRANSPORT_LABELS: Readonly<Record<string, string>> = {
  http: "Streamable HTTP",
  stdio: "stdio",
  sse: "SSE",
};

export function CapabilitiesPane({
  skills,
  packs,
  extensionsDir,
  onPackInstall,
  onPackUninstall,
  onRefresh,
  onSkillRead,
  onSkillDelete,
  onSkillAdd,
  tools = EMPTY_TOOLS,
  onToolSave,
  mcpServers = EMPTY_SERVERS,
  onMcpServersSave,
  onMcpToggle,
  onMcpDelete,
  externalSkills = EMPTY_EXTERNAL,
  onExternalSkillAdd,
  onExternalSkillDelete,
  initialSubTab,
  onSubTabChange,
}: CapabilitiesPaneProps) {
  const [subTab, setSubTab] = useState<CapabilitySubTab>(normalizeSubTab(initialSubTab));

  useEffect(() => {
    if (initialSubTab) {
      setSubTab(normalizeSubTab(initialSubTab));
    }
  }, [initialSubTab]);

  const changeSubTab = (next: CapabilitySubTab) => {
    setSubTab(next);
    onSubTabChange?.(next);
  };

  return (
    <section className="lunac-settings-pane" aria-label="技能与工具">
      <div className="lunac-capability-tabs" role="tablist" aria-label="技能与工具子页签">
        {SUB_TABS.map((tab) => (
          <button
            key={tab.id}
            type="button"
            role="tab"
            className="lunac-capability-tabs__item"
            aria-selected={subTab === tab.id}
            data-active={subTab === tab.id ? "true" : "false"}
            onClick={() => changeSubTab(tab.id)}
          >
            {tab.label}
          </button>
        ))}
      </div>

      {subTab === "skills" ? (
        <SkillsPacksPane
          skills={skills ?? EMPTY_SKILLS}
          packs={packs}
          extensionsDir={extensionsDir}
          onPackInstall={onPackInstall}
          onPackUninstall={onPackUninstall}
          onRefresh={onRefresh}
          onSkillRead={onSkillRead}
          onSkillDelete={onSkillDelete}
          onSkillAdd={onSkillAdd}
          externalSkills={externalSkills}
          onExternalSkillAdd={onExternalSkillAdd}
          onExternalSkillDelete={onExternalSkillDelete}
        />
      ) : null}

      {subTab === "tools" ? (
        <ToolsTab
          tools={tools}
          onToolSave={onToolSave}
          mcpServers={mcpServers}
          onMcpServersSave={onMcpServersSave}
          onMcpToggle={onMcpToggle}
          onMcpDelete={onMcpDelete}
        />
      ) : null}
    </section>
  );
}

/**
 * 旧的 `capabilities` 子页签已移除，任何落到它的入口都改落「技能」；
 * 没有给初始子页签时也直接停在「技能」。
 */
function normalizeSubTab(tab: CapabilitySubTab | undefined): CapabilitySubTab {
  return tab === "tools" ? "tools" : "skills";
}

// ── 子页签 2：工具与 MCP ──────────────────────────────────────────────

interface ToolsTabProps {
  tools: ToolEntry[];
  onToolSave?: (tools: ToolEntry[]) => void | Promise<void>;
  mcpServers: McpServerEntry[];
  onMcpServersSave?: (pasted: string) => void | Promise<void>;
  onMcpToggle?: (name: string, enabled: boolean) => void | Promise<void>;
  onMcpDelete?: (name: string) => void | Promise<void>;
}

function ToolsTab({
  tools = EMPTY_TOOLS,
  onToolSave,
  mcpServers = EMPTY_SERVERS,
  onMcpServersSave,
  onMcpToggle,
  onMcpDelete,
}: ToolsTabProps) {
  const [pasted, setPasted] = useState("");
  const [saving, setSaving] = useState(false);
  const [message, setMessage] = useState("");

  const save = async () => {
    const text = pasted.trim();
    if (!text || saving) {
      return;
    }
    setSaving(true);
    setMessage("");
    try {
      await onMcpServersSave?.(text);
      setPasted("");
      setMessage("MCP 服务器已保存");
    } catch (error) {
      setMessage(error instanceof Error ? error.message : "保存失败");
    } finally {
      setSaving(false);
    }
  };

  return (
    <>
      <ToolsMcpPane tools={tools} onSave={onToolSave} />

      <div className="lunac-settings-section-bar">
        <span>外置工具 / MCP 服务器</span>
        <span className="lunac-settings-section-bar__count">{mcpServers.length}</span>
      </div>
      <p className="lunac-settings-subtitle">
        粘贴标准 <code>mcpServers</code> JSON（stdio / SSE / Streamable HTTP）。
        启用的 Streamable HTTP 服务器会同步进 <code>config/ai/mcp.json</code>；
        stdio 与 SSE 只登记，不假装已生效。
      </p>
      <textarea
        className="lunac-capability-mcpinput"
        aria-label="mcpServers JSON"
        rows={6}
        value={pasted}
        placeholder={'{ "mcpServers": { "my-server": { "url": "https://example.com/mcp" } } }'}
        onChange={(event) => setPasted(event.target.value)}
      />
      <div className="lunac-settings-inline">
        <button
          type="button"
          className="lunac-settings-button lunac-settings-button--primary"
          disabled={!pasted.trim() || saving}
          onClick={() => void save()}
        >
          {saving ? "保存中…" : "保存 MCP 服务器"}
        </button>
      </div>

      {mcpServers.length === 0 ? (
        <div className="lunac-settings-empty">还没有登记外置 MCP 服务器。</div>
      ) : (
        <ul className="lunac-skill-list" aria-label="外置 MCP 服务器">
          {mcpServers.map((server) => (
            <li
              key={server.name}
              className="lunac-skill-row"
              data-valid={server.valid ? "true" : "false"}
            >
              <div className="lunac-skill-row__main">
                <span className="lunac-skill-row__title">
                  {server.name}
                  <span className="lunac-settings-badge">
                    {TRANSPORT_LABELS[server.transport] ?? server.transport}
                  </span>
                  {server.valid ? null : (
                    <span className="lunac-settings-badge">未生效</span>
                  )}
                </span>
                <span className="lunac-skill-row__desc">{server.reason ?? ""}</span>
              </div>
              <label
                className="lunac-switch"
                data-checked={server.enabled ? "true" : "false"}
              >
                <input
                  type="checkbox"
                  aria-label={`启用 ${server.name}`}
                  checked={server.enabled}
                  onChange={() => void onMcpToggle?.(server.name, !server.enabled)}
                />
                <span className="lunac-switch__thumb" />
              </label>
              <button
                type="button"
                className="lunac-settings-button lunac-settings-button--danger"
                onClick={() => void onMcpDelete?.(server.name)}
              >
                删除
              </button>
            </li>
          ))}
        </ul>
      )}
      {message ? (
        <div className="lunac-settings-note" role="status">
          {message}
        </div>
      ) : null}
    </>
  );
}
