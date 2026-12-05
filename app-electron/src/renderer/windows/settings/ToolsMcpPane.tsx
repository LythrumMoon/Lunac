/**
 * Unified Tools / Blacklist / MCP pane (EM-16), collapsed independently.
 */

import { useEffect, useState } from "react";

export interface ToolEntry {
  id: string;
  name: string;
  description?: string;
  enabled: boolean;
}

export interface McpServerEntry {
  id: string;
  name: string;
  url: string;
  enabled: boolean;
}

export interface ToolsMcpPaneProps {
  tools?: ToolEntry[];
  blacklist?: string[];
  mcpServers?: McpServerEntry[];
  onToolsChange?: (tools: ToolEntry[]) => void;
  onBlacklistChange?: (blacklist: string[]) => void;
  onMcpChange?: (servers: McpServerEntry[]) => void;
}

type Section = "tools" | "blacklist" | "mcp";

const EMPTY_TOOLS: ToolEntry[] = [];
const EMPTY_BLACKLIST: string[] = [];
const EMPTY_MCP: McpServerEntry[] = [];

export function ToolsMcpPane({
  tools = EMPTY_TOOLS,
  blacklist = EMPTY_BLACKLIST,
  mcpServers = EMPTY_MCP,
  onToolsChange,
  onBlacklistChange,
  onMcpChange,
}: ToolsMcpPaneProps) {
  const [open, setOpen] = useState<Record<Section, boolean>>({
    tools: true,
    blacklist: true,
    mcp: true,
  });
  const [toolList, setToolList] = useState(tools);
  const [blacklistList, setBlacklistList] = useState(blacklist);
  const [servers, setServers] = useState(mcpServers);
  const [blacklistInput, setBlacklistInput] = useState("");

  useEffect(() => setToolList(tools), [tools]);
  useEffect(() => setBlacklistList(blacklist), [blacklist]);
  useEffect(() => setServers(mcpServers), [mcpServers]);

  const toggleSection = (section: Section) =>
    setOpen((current) => ({ ...current, [section]: !current[section] }));

  const toggleTool = (id: string) => {
    const next = toolList.map((tool) => (tool.id === id ? { ...tool, enabled: !tool.enabled } : tool));
    setToolList(next);
    onToolsChange?.(next);
  };

  const addBlacklist = () => {
    const value = blacklistInput.trim();
    if (!value || blacklistList.includes(value)) {
      return;
    }
    const next = [...blacklistList, value];
    setBlacklistList(next);
    setBlacklistInput("");
    onBlacklistChange?.(next);
  };

  const removeBlacklist = (value: string) => {
    const next = blacklistList.filter((item) => item !== value);
    setBlacklistList(next);
    onBlacklistChange?.(next);
  };

  const toggleServer = (id: string) => {
    const next = servers.map((server) =>
      server.id === id ? { ...server, enabled: !server.enabled } : server,
    );
    setServers(next);
    onMcpChange?.(next);
  };

  const sectionHeader = (section: Section, title: string, count: number) => (
    <button
      type="button"
      className="lunac-settings-collapse"
      aria-expanded={open[section]}
      onClick={() => toggleSection(section)}
    >
      <span className="lunac-settings-collapse__mark">{open[section] ? "-" : "+"}</span>
      <span>{title}</span>
      <span className="lunac-settings-collapse__count">{count}</span>
    </button>
  );

  return (
    <section className="lunac-settings-pane" aria-label="工具">
      <header className="lunac-settings-pane__head">
        <h2>工具</h2>
      </header>
      <div className="lunac-settings-pane__body">
        <section className="lunac-settings-section">
          {sectionHeader("tools", "工具", toolList.length)}
          {open.tools ? (
            <ul className="lunac-settings-list">
              {toolList.map((tool) => (
                <li key={tool.id} className="lunac-settings-row">
                  <label className="lunac-settings-check">
                    <input
                      type="checkbox"
                      aria-label={tool.name}
                      checked={tool.enabled}
                      onChange={() => toggleTool(tool.id)}
                    />
                    <span>{tool.name}</span>
                  </label>
                  <span className="lunac-settings-row__subtitle">{tool.description ?? ""}</span>
                </li>
              ))}
            </ul>
          ) : null}
        </section>

        <section className="lunac-settings-section">
          {sectionHeader("blacklist", "工具黑名单", blacklistList.length)}
          {open.blacklist ? (
            <>
              <div className="lunac-settings-inline">
                <input
                  aria-label="添加黑名单工具"
                  value={blacklistInput}
                  placeholder="工具名"
                  onChange={(event) => setBlacklistInput(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key === "Enter") {
                      addBlacklist();
                    }
                  }}
                />
                <button type="button" className="lunac-settings-button" onClick={addBlacklist}>
                  添加
                </button>
              </div>
              <div className="lunac-settings-chips">
                {blacklistList.map((item) => (
                  <span key={item} className="lunac-settings-chip">
                    {item}
                    <button
                      type="button"
                      aria-label={`移除黑名单 ${item}`}
                      onClick={() => removeBlacklist(item)}
                    >
                      ×
                    </button>
                  </span>
                ))}
              </div>
            </>
          ) : null}
        </section>

        <section className="lunac-settings-section">
          {sectionHeader("mcp", "MCP 服务器", servers.length)}
          {open.mcp ? (
            <ul className="lunac-settings-list">
              {servers.map((server) => (
                <li key={server.id} className="lunac-settings-row">
                  <label className="lunac-settings-check">
                    <input
                      type="checkbox"
                      aria-label={server.name}
                      checked={server.enabled}
                      onChange={() => toggleServer(server.id)}
                    />
                    <span>{server.name}</span>
                  </label>
                  <span className="lunac-settings-row__subtitle">{server.url}</span>
                </li>
              ))}
            </ul>
          ) : null}
        </section>
      </div>
    </section>
  );
}
