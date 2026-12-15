/**
 * 「能力」页（模块 4）：把原先分开的「工具」与「能力与技能」合成一页的三个子页签。
 *
 *   1. 能力（Capabilities）—— Lunac 能力包 + 「编排 / 新建能力」折叠区；
 *   2. 技能（Skills）—— 内置 / 用户 / 外部标准技能（SKILL.md、.cursor/rules/*.mdc）；
 *   3. 工具（Tools & MCP）—— 内置工具开关 + 外置 MCP 服务器（标准 mcpServers JSON）。
 *
 * 三条纪律：不改写用户资产（外部技能与 MCP 配置原样登记）、能力 = 技能 + 工具 +
 * 记忆的组合单元（每张卡片标出糅合了多少节点）、界面不出现原生 select / emoji / 硬编码色。
 *
 * 技能列表与未修改的技能渲染全部复用 `SkillsPacksPane`（同一份实现，`docs/forbidden.md` §62）。
 */

import { useEffect, useMemo, useState } from "react";

import {
  SkillsPacksPane,
  type ExternalSkillEntry,
  type SkillsPacksPaneProps,
  type SkillEntry,
} from "./SkillsPacksPane";
import { ToolsMcpPane, type ToolEntry } from "./ToolsMcpPane";

export type { ExternalSkillEntry } from "./SkillsPacksPane";

export type CapabilitySubTab = "capabilities" | "skills" | "tools";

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
  abilities?: AbilityEntry[];
  onAbilitySave?: (ability: {
    id?: string;
    name: string;
    description: string;
    skills: string[];
    tools: string[];
    memoryNamespaces: string[];
  }) => void | Promise<void>;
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

const EMPTY_ABILITIES: AbilityEntry[] = [];
const EMPTY_SERVERS: McpServerEntry[] = [];
const EMPTY_EXTERNAL: ExternalSkillEntry[] = [];
const EMPTY_TOOLS: ToolEntry[] = [];
const EMPTY_SKILLS: SkillEntry[] = [];

const SUB_TABS: ReadonlyArray<{ id: CapabilitySubTab; label: string }> = [
  { id: "capabilities", label: "能力" },
  { id: "skills", label: "技能" },
  { id: "tools", label: "工具与 MCP" },
];

const TRANSPORT_LABELS: Readonly<Record<string, string>> = {
  http: "Streamable HTTP",
  stdio: "stdio",
  sse: "SSE",
};

/** 记忆命名空间：Lunac 的记忆按用途分桶，这里给出勾选用的常见桶。 */
const MEMORY_NAMESPACE_SUGGESTIONS: readonly string[] = [
  "persona",
  "session",
  "skill",
  "project",
];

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
  abilities = EMPTY_ABILITIES,
  onAbilitySave,
  onAbilityDelete,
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
  const [subTab, setSubTab] = useState<CapabilitySubTab>(initialSubTab ?? "capabilities");

  useEffect(() => {
    if (initialSubTab) {
      setSubTab(initialSubTab);
    }
  }, [initialSubTab]);

  const changeSubTab = (next: CapabilitySubTab) => {
    setSubTab(next);
    onSubTabChange?.(next);
  };

  return (
    <section className="lunac-settings-pane" aria-label="能力">
      <div className="lunac-capability-tabs" role="tablist" aria-label="能力子页签">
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

      {subTab === "capabilities" ? (
        <AbilitiesTab
          packs={packs}
          skills={skills ?? EMPTY_SKILLS}
          tools={tools}
          abilities={abilities}
          extensionsDir={extensionsDir}
          onPackInstall={onPackInstall}
          onPackUninstall={onPackUninstall}
          onRefresh={onRefresh}
          onAbilitySave={onAbilitySave}
          onAbilityDelete={onAbilityDelete}
        />
      ) : null}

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

// ── 子页签 1：能力 ────────────────────────────────────────────────────

interface AbilitiesTabProps {
  packs: SkillsPacksPaneProps["packs"];
  skills: SkillEntry[];
  tools: ToolEntry[];
  abilities: AbilityEntry[];
  extensionsDir?: string;
  onPackInstall?: SkillsPacksPaneProps["onPackInstall"];
  onPackUninstall?: SkillsPacksPaneProps["onPackUninstall"];
  onRefresh?: () => void;
  onAbilitySave?: CapabilitiesPaneProps["onAbilitySave"];
  onAbilityDelete?: CapabilitiesPaneProps["onAbilityDelete"];
}

function AbilitiesTab({
  packs = [],
  skills = EMPTY_SKILLS,
  tools = EMPTY_TOOLS,
  abilities = EMPTY_ABILITIES,
  extensionsDir = "",
  onPackInstall,
  onPackUninstall,
  onRefresh,
  onAbilitySave,
  onAbilityDelete,
}: AbilitiesTabProps) {
  const [packPath, setPackPath] = useState("");
  const [installing, setInstalling] = useState(false);
  const [message, setMessage] = useState("");
  const [composerOpen, setComposerOpen] = useState(false);
  const [abilityName, setAbilityName] = useState("");
  const [abilityDesc, setAbilityDesc] = useState("");
  const [pickedSkills, setPickedSkills] = useState<string[]>([]);
  const [pickedTools, setPickedTools] = useState<string[]>([]);
  const [pickedNamespaces, setPickedNamespaces] = useState<string[]>([]);

  const install = async () => {
    const dir = packPath.trim();
    if (!dir || installing) {
      return;
    }
    setInstalling(true);
    setMessage("");
    try {
      await onPackInstall?.(dir);
      setMessage("能力包已安装");
      setPackPath("");
    } catch (error) {
      setMessage(error instanceof Error ? error.message : "安装失败");
    } finally {
      setInstalling(false);
    }
  };

  const toggle = (list: string[], value: string): string[] =>
    list.includes(value) ? list.filter((entry) => entry !== value) : [...list, value];

  const canCompose = abilityName.trim().length > 0 && (
    pickedSkills.length + pickedTools.length + pickedNamespaces.length > 0
  );

  const compose = async () => {
    if (!canCompose) {
      return;
    }
    setMessage("");
    try {
      await onAbilitySave?.({
        name: abilityName.trim(),
        description: abilityDesc.trim(),
        skills: pickedSkills,
        tools: pickedTools,
        memoryNamespaces: pickedNamespaces,
      });
      setAbilityName("");
      setAbilityDesc("");
      setPickedSkills([]);
      setPickedTools([]);
      setPickedNamespaces([]);
      setMessage("能力组合已保存");
    } catch (error) {
      setMessage(error instanceof Error ? error.message : "保存失败");
    }
  };

  const toolNames = useMemo(() => tools.map((tool) => tool.name), [tools]);

  return (
    <>
      <p className="lunac-settings-subtitle">
        能力 = 技能 + 工具 + 记忆的组合单元：一张能力卡片就是一组能一起干活的技能、
        工具与它自己的记忆命名空间。
      </p>

      <div className="lunac-settings-section-bar">
        <span>能力包</span>
        <span className="lunac-settings-section-bar__count">CapabilityPack abi: 3</span>
      </div>
      <div className="lunac-settings-inline">
        <input
          className="lunac-settings-grow"
          aria-label="能力包目录"
          value={packPath}
          placeholder="能力包目录，例如 D:\packs\my-pack"
          onChange={(event) => setPackPath(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") {
              void install();
            }
          }}
        />
        <button
          type="button"
          className="lunac-settings-button lunac-settings-button--primary"
          disabled={!packPath.trim() || installing}
          onClick={() => void install()}
        >
          {installing ? "安装中…" : "安装本地能力包"}
        </button>
        <button type="button" className="lunac-settings-button" onClick={onRefresh}>
          刷新
        </button>
      </div>
      {packs.length === 0 ? (
        <div className="lunac-settings-empty">
          还没有安装任何能力包。填一个目录（内含 capability-pack.json）就能装上。
        </div>
      ) : (
        <ul className="lunac-skill-list" aria-label="已安装能力包">
          {packs.map((pack) => (
            <li key={pack.id} className="lunac-skill-row">
              <div className="lunac-skill-row__main">
                <span className="lunac-skill-row__title">
                  {pack.name}
                  <span className="lunac-settings-badge">abi: {pack.abi}</span>
                  {pack.version ? <span className="lunac-skill-row__version">{pack.version}</span> : null}
                </span>
                <span className="lunac-skill-row__desc">{pack.description ?? "（无说明）"}</span>
                <span className="lunac-skill-row__desc">
                  {`糅合 ${pack.nodes ?? 0} 个记忆节点 · ${pack.edges ?? 0} 条关系`}
                </span>
              </div>
              <button
                type="button"
                className="lunac-settings-button lunac-settings-button--danger"
                onClick={() => void onPackUninstall?.(pack.id)}
              >
                卸载
              </button>
            </li>
          ))}
        </ul>
      )}
      <p className="lunac-settings-hint">
        能力包把工具 / 技能 / 应用适配器一键装进认知图谱，装错 = 信任谁。
      </p>
      {extensionsDir ? <div className="lunac-settings-path">{extensionsDir}</div> : null}

      {abilities.length > 0 ? (
        <>
          <div className="lunac-settings-section-bar">
            <span>已编排的能力</span>
            <span className="lunac-settings-section-bar__count">{abilities.length}</span>
          </div>
          <ul className="lunac-skill-list" aria-label="已编排的能力">
            {abilities.map((ability) => (
              <li key={ability.id} className="lunac-skill-row">
                <div className="lunac-skill-row__main">
                  <span className="lunac-skill-row__title">{ability.name}</span>
                  <span className="lunac-skill-row__desc">{ability.description ?? ""}</span>
                  <span className="lunac-skill-row__desc">
                    {`技能 ${ability.skills.length} · 工具 ${ability.tools.length} · 记忆命名空间 ${ability.memoryNamespaces.length}`}
                  </span>
                </div>
                <button
                  type="button"
                  className="lunac-settings-button lunac-settings-button--danger"
                  onClick={() => void onAbilityDelete?.(ability.id)}
                >
                  删除
                </button>
              </li>
            ))}
          </ul>
        </>
      ) : null}

      <details
        className="lunac-capability-fold"
        open={composerOpen}
        onToggle={(event) => setComposerOpen((event.currentTarget as HTMLDetailsElement).open)}
      >
        <summary className="lunac-capability-fold__summary">编排 / 新建能力</summary>
        <div className="lunac-capability-composer">
          <div className="lunac-capability-composer__row">
            <label className="lunac-settings-field">
              <span>能力名称</span>
              <input
                aria-label="能力名称"
                value={abilityName}
                placeholder="例如：代码审查"
                onChange={(event) => setAbilityName(event.target.value)}
              />
            </label>
            <label className="lunac-settings-field lunac-settings-grow">
              <span>一句话说明（可选）</span>
              <input
                aria-label="能力说明"
                value={abilityDesc}
                placeholder="这个能力用来做什么"
                onChange={(event) => setAbilityDesc(event.target.value)}
              />
            </label>
          </div>

          <div className="lunac-capability-composer__group">
            <span className="lunac-capability-composer__label">技能</span>
            <div className="lunac-capability-chips">
              {skills.length === 0 ? (
                <span className="lunac-capability-chips__empty">还没有发现技能。</span>
              ) : (
                skills.map((skill) => (
                  <label
                    key={skill.key}
                    className="lunac-capability-chip"
                    data-checked={pickedSkills.includes(skill.key) ? "true" : "false"}
                  >
                    <input
                      type="checkbox"
                      aria-label={`技能 ${skill.name || skill.key}`}
                      checked={pickedSkills.includes(skill.key)}
                      onChange={() => setPickedSkills((current) => toggle(current, skill.key))}
                    />
                    <span>{skill.name || skill.key}</span>
                  </label>
                ))
              )}
            </div>
          </div>

          <div className="lunac-capability-composer__group">
            <span className="lunac-capability-composer__label">工具</span>
            <div className="lunac-capability-chips">
              {toolNames.length === 0 ? (
                <span className="lunac-capability-chips__empty">还没有发现工具。</span>
              ) : (
                toolNames.map((name) => (
                  <label
                    key={name}
                    className="lunac-capability-chip"
                    data-checked={pickedTools.includes(name) ? "true" : "false"}
                  >
                    <input
                      type="checkbox"
                      aria-label={`工具 ${name}`}
                      checked={pickedTools.includes(name)}
                      onChange={() => setPickedTools((current) => toggle(current, name))}
                    />
                    <span>{name}</span>
                  </label>
                ))
              )}
            </div>
          </div>

          <div className="lunac-capability-composer__group">
            <span className="lunac-capability-composer__label">记忆命名空间</span>
            <div className="lunac-capability-chips">
              {MEMORY_NAMESPACE_SUGGESTIONS.map((namespace) => (
                <label
                  key={namespace}
                  className="lunac-capability-chip"
                  data-checked={pickedNamespaces.includes(namespace) ? "true" : "false"}
                >
                  <input
                    type="checkbox"
                    aria-label={`记忆命名空间 ${namespace}`}
                    checked={pickedNamespaces.includes(namespace)}
                    onChange={() =>
                      setPickedNamespaces((current) => toggle(current, namespace))
                    }
                  />
                  <span>{namespace}</span>
                </label>
              ))}
            </div>
          </div>

          <div className="lunac-capability-composer__preview" role="status">
            {`预览：技能 ${pickedSkills.length} · 工具 ${pickedTools.length} · 记忆命名空间 ${pickedNamespaces.length}`}
          </div>

          <div className="lunac-settings-inline">
            <button
              type="button"
              className="lunac-settings-button lunac-settings-button--primary"
              disabled={!canCompose}
              onClick={() => void compose()}
            >
              保存能力组合
            </button>
          </div>
        </div>
      </details>

      {message ? (
        <div className="lunac-settings-note" role="status">
          {message}
        </div>
      ) : null}
    </>
  );
}

// ── 子页签 3：工具与 MCP ──────────────────────────────────────────────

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
