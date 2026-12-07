/**
 * Built-in tools & permissions (Batch 3B).
 *
 * v2 aesthetic: one crisp section bar, open rows directly on the dark canvas and
 * modern pill toggles. A disabled tool is written to the daemon blacklist so the
 * next agent launch does not advertise it.
 */

import { useEffect, useState } from "react";

export interface ToolEntry {
  id: string;
  name: string;
  description?: string;
  enabled: boolean;
}

export interface ToolsMcpPaneProps {
  tools?: ToolEntry[];
  onSave?: (tools: ToolEntry[]) => void | Promise<void>;
}

const EMPTY_TOOLS: ToolEntry[] = [];

export function ToolsMcpPane({ tools = EMPTY_TOOLS, onSave }: ToolsMcpPaneProps) {
  const [list, setList] = useState<ToolEntry[]>(tools);
  const [saved, setSaved] = useState<ToolEntry[]>(tools);
  const [saving, setSaving] = useState(false);
  const [message, setMessage] = useState("");

  useEffect(() => {
    setList(tools);
    setSaved(tools);
  }, [tools]);

  const dirty =
    list.length !== saved.length ||
    list.some((tool, index) => tool.enabled !== saved[index]?.enabled);

  const toggle = (id: string) => {
    setList((current) =>
      current.map((tool) => (tool.id === id ? { ...tool, enabled: !tool.enabled } : tool)),
    );
    setMessage("");
  };

  const commit = async () => {
    setSaving(true);
    setMessage("");
    try {
      await onSave?.(list);
      setSaved(list);
      setMessage("已保存，重启后 agent 才会看到新清单");
    } catch (error) {
      setMessage(error instanceof Error ? error.message : "保存失败");
    } finally {
      setSaving(false);
    }
  };

  return (
    <section className="lunac-settings-pane" aria-label="工具">
      <div className="lunac-settings-section-bar">
        <span>内置工具与权限</span>
        <span className="lunac-settings-section-bar__count">{list.length} 个</span>
        <span className="lunac-settings-section-bar__actions">
          {dirty ? (
            <button
              type="button"
              className="lunac-settings-button lunac-settings-button--primary"
              disabled={saving}
              onClick={() => void commit()}
            >
              {saving ? "保存中…" : "保存并生效"}
            </button>
          ) : null}
        </span>
      </div>
      <p className="lunac-settings-subtitle">
        关掉一个工具就是把它加进黑名单：请求里不再出现（缓存不易失效）。「保存并生效」之后 AI
        才看到新清单。
      </p>

      <ul className="lunac-tool-list" aria-label="内置工具">
        {list.map((tool) => (
          <li key={tool.id} className="lunac-tool-row" data-enabled={tool.enabled ? "true" : "false"}>
            <span className="lunac-tool-row__name">{tool.name}</span>
            <span className="lunac-tool-row__desc">{tool.description ?? ""}</span>
            <label className="lunac-switch" data-checked={tool.enabled ? "true" : "false"}>
              <input
                type="checkbox"
                aria-label={tool.name}
                checked={tool.enabled}
                onChange={() => toggle(tool.id)}
              />
              <span className="lunac-switch__thumb" />
            </label>
          </li>
        ))}
      </ul>

      {message ? (
        <div className="lunac-settings-note" role="status">
          {message}
        </div>
      ) : null}
    </section>
  );
}
