/**
 * Network proxy window (EM-19): links/import, safe system-proxy toggle, rule
 * mode, TUN switch, node list and live logs.
 */

import { useMemo, useState } from "react";

export type ProxyMode = "rule" | "global";
export type RuleMode = "blacklist" | "whitelist";

export interface ProxyConfig {
  linksText: string;
  port: number;
  mode: ProxyMode;
  ruleMode: RuleMode;
  active: number;
  tunEnabled: boolean;
  ruleDomains: string[];
  extraRules: string[];
}

export interface ProxyStatus {
  running: boolean;
  tunRunning: boolean;
  exitCountry?: string;
  uploadBps?: number;
  downloadBps?: number;
}

export interface ProxyLogLine {
  text: string;
  at?: number;
}

export interface SystemProxyState {
  enabled: boolean;
  server?: string;
  backup?: boolean;
}

export const DEFAULT_PROXY_CONFIG: ProxyConfig = {
  linksText: "",
  port: 7890,
  mode: "rule",
  ruleMode: "blacklist",
  active: 0,
  tunEnabled: false,
  ruleDomains: [],
  extraRules: [],
};

export function parseProxyLinks(text: string): string[] {
  const seen = new Set<string>();
  const links: string[] = [];
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim();
    if (!line || line.startsWith("#") || seen.has(line)) {
      continue;
    }
    seen.add(line);
    links.push(line);
  }
  return links;
}

export function nodeLabel(link: string, index: number): string {
  const trimmed = link.trim();
  if (!trimmed) {
    return `节点 ${index + 1}`;
  }
  const hash = trimmed.lastIndexOf("#");
  if (hash >= 0 && hash < trimmed.length - 1) {
    return trimmed.slice(hash + 1);
  }
  const scheme = trimmed.split("://")[0];
  return `${scheme || "node"} ${index + 1}`;
}

export interface ProxyWindowProps {
  config?: ProxyConfig;
  status?: ProxyStatus;
  logs?: ProxyLogLine[];
  systemProxy?: SystemProxyState;
  onConfigChange?: (patch: Partial<ProxyConfig>) => void;
  onStart?: () => void;
  onStop?: () => void;
  onToggleSystemProxy?: (enabled: boolean) => void;
  onImportLinks?: (links: string[]) => void;
  onUpdateSubscription?: () => void;
  onClose?: () => void;
}

export function ProxyWindow({
  config: initialConfig = DEFAULT_PROXY_CONFIG,
  status: initialStatus = { running: false, tunRunning: false },
  logs = [],
  systemProxy: initialSystem = { enabled: false },
  onConfigChange,
  onStart,
  onStop,
  onToggleSystemProxy,
  onImportLinks,
  onUpdateSubscription,
  onClose,
}: ProxyWindowProps) {
  const [config, setConfig] = useState<ProxyConfig>(initialConfig);
  const [status, setStatus] = useState<ProxyStatus>(initialStatus);
  const [system, setSystem] = useState<SystemProxyState>(initialSystem);
  const [linksText, setLinksText] = useState(initialConfig.linksText);

  const links = useMemo(() => parseProxyLinks(linksText), [linksText]);

  const patch = (value: Partial<ProxyConfig>) => {
    setConfig((current) => ({ ...current, ...value }));
    onConfigChange?.(value);
  };

  const running = status.running;

  const toggleRunning = () => {
    const next = !running;
    setStatus((current) => ({
      ...current,
      running: next,
      tunRunning: next ? config.tunEnabled : false,
    }));
    if (next) {
      onStart?.();
    } else {
      onStop?.();
    }
  };

  const toggleSystemProxy = () => {
    const next = !system.enabled;
    setSystem((current) => ({ ...current, enabled: next }));
    onToggleSystemProxy?.(next);
  };

  const saveRules = () => {
    patch({ ruleDomains: config.ruleDomains, extraRules: config.extraRules });
  };

  return (
    <section className="lunac-proxy" aria-label="网络代理">
      <header className="lunac-proxy__head">
        <span className="lunac-settings-window__title">网络代理</span>
        <span className="lunac-settings-pane__spacer" />
        {onClose ? (
          <button
            type="button"
            className="lunac-settings-window__close"
            aria-label="关闭网络代理"
            onClick={onClose}
          >
            ×
          </button>
        ) : null}
      </header>

      <div className="lunac-proxy__body">
        <aside className="lunac-proxy__nodes">
          <h3>节点</h3>
          {links.length === 0 ? (
            <div className="lunac-settings-empty">粘贴订阅或分享链接</div>
          ) : (
            links.map((link, index) => (
              <button
                key={`${index}:${link}`}
                type="button"
                className="lunac-proxy__node"
                data-active={config.active === index ? "true" : "false"}
                onClick={() => patch({ active: index })}
              >
                {nodeLabel(link, index)}
              </button>
            ))
          )}
          <button
            type="button"
            className="lunac-settings-button"
            onClick={() => onUpdateSubscription?.()}
          >
            更新订阅
          </button>
        </aside>

        <div className="lunac-proxy__main">
          <div className="lunac-proxy__hero">
            <button
              type="button"
              className="lunac-proxy__power"
              data-running={running ? "true" : "false"}
              aria-label={running ? "停止代理" : "启动代理"}
              onClick={toggleRunning}
            >
              {running ? "已开启" : "已关闭"}
            </button>
            <div className="lunac-proxy__meta">
              <span>↑ {(status.uploadBps ?? 0).toLocaleString()} B/s</span>
              <span>↓ {(status.downloadBps ?? 0).toLocaleString()} B/s</span>
              <span>出口 {status.exitCountry || "未知"}</span>
            </div>
            <div className="lunac-proxy__modes">
              <button
                type="button"
                className="lunac-settings-button"
                data-active={config.mode === "rule" ? "true" : "false"}
                onClick={() => patch({ mode: "rule" })}
              >
                规则
              </button>
              <button
                type="button"
                className="lunac-settings-button"
                data-active={config.mode === "global" ? "true" : "false"}
                onClick={() => patch({ mode: "global" })}
              >
                全局
              </button>
              <label className="lunac-settings-check">
                <input
                  type="checkbox"
                  aria-label="TUN 模式"
                  checked={config.tunEnabled}
                  onChange={(event) => patch({ tunEnabled: event.target.checked })}
                />
                <span>TUN</span>
              </label>
            </div>
          </div>

          <div className="lunac-settings-section">
            <h3>系统代理</h3>
            <label className="lunac-settings-check">
              <input
                type="checkbox"
                aria-label="系统代理"
                checked={system.enabled}
                onChange={toggleSystemProxy}
              />
              <span>系统代理 {system.enabled ? "已开启" : "已关闭"}</span>
            </label>
            <p className="lunac-settings-hint">
              {system.enabled
                ? "原系统代理设置已备份，关闭时会自动恢复。"
                : "开启前会备份现有系统代理设置。"}
            </p>
          </div>

          <div className="lunac-settings-section">
            <h3>规则名单</h3>
            <div className="lunac-settings-inline">
              <button
                type="button"
                className="lunac-settings-button"
                data-active={config.ruleMode === "blacklist" ? "true" : "false"}
                onClick={() => patch({ ruleMode: "blacklist" })}
              >
                黑名单直连
              </button>
              <button
                type="button"
                className="lunac-settings-button"
                data-active={config.ruleMode === "whitelist" ? "true" : "false"}
                onClick={() => patch({ ruleMode: "whitelist" })}
              >
                白名单代理
              </button>
            </div>
            <textarea
              className="lunac-proxy__rules"
              aria-label="规则域名"
              rows={5}
              value={config.ruleDomains.join("\n")}
              onChange={(event) =>
                setConfig((current) => ({
                  ...current,
                  ruleDomains: event.target.value.split(/\r?\n/).map((line) => line.trim()).filter(Boolean),
                }))
              }
            />
            <button type="button" className="lunac-settings-button" onClick={saveRules}>
              保存规则
            </button>
          </div>

          <div className="lunac-settings-section">
            <h3>订阅 / 分享链接</h3>
            <textarea
              className="lunac-proxy__links"
              aria-label="代理链接"
              rows={4}
              value={linksText}
              onChange={(event) => setLinksText(event.target.value)}
            />
            <button
              type="button"
              className="lunac-settings-button"
              onClick={() => {
                patch({ linksText });
                onImportLinks?.(links);
              }}
            >
              导入链接
            </button>
          </div>
        </div>

        <aside className="lunac-proxy__logs" aria-label="代理日志">
          <h3>日志</h3>
          <ul>
            {logs.map((line, index) => (
              <li key={`${index}:${line.text}`}>{line.text}</li>
            ))}
          </ul>
        </aside>
      </div>
    </section>
  );
}
