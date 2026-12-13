/**
 * Network proxy window (EM-19): links/import, safe system-proxy toggle, rule
 * mode, TUN switch, node list and live logs.
 */

import { useEffect, useMemo, useRef, useState } from "react";

import { daemonGetJson, daemonPostJson } from "../../api/daemonBridge";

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
  /** Set false to keep the window fully presentational (host owns the daemon). */
  standalone?: boolean;
  onConfigChange?: (patch: Partial<ProxyConfig>) => void;
  onStart?: () => void;
  onStop?: () => void;
  onToggleSystemProxy?: (enabled: boolean) => void;
  onImportLinks?: (links: string[]) => void;
  onUpdateSubscription?: () => void;
  onClose?: () => void;
}

interface ProxyStateResponse {
  ok?: boolean;
  state?: {
    config?: Partial<ProxyConfig>;
    status?: Partial<ProxyStatus>;
    systemProxy?: Partial<SystemProxyState>;
    logs?: Array<{ text?: string; at?: number }>;
  };
}

async function proxyGet<T>(route: string): Promise<T> {
  return daemonGetJson<T>(route);
}

async function proxyPost<T>(route: string, body: unknown): Promise<T> {
  return daemonPostJson<T>(route, body ?? {});
}

export function ProxyWindow({
  config: externalConfig,
  status: externalStatus,
  logs: externalLogs,
  systemProxy: externalSystem,
  standalone = true,
  onConfigChange,
  onStart,
  onStop,
  onToggleSystemProxy,
  onImportLinks,
  onUpdateSubscription,
  onClose,
}: ProxyWindowProps) {
  const controlled = externalConfig !== undefined;
  const daemon = standalone && !controlled;
  const [config, setConfig] = useState<ProxyConfig>(externalConfig ?? DEFAULT_PROXY_CONFIG);
  const [status, setStatus] = useState<ProxyStatus>(
    externalStatus ?? { running: false, tunRunning: false },
  );
  const [system, setSystem] = useState<SystemProxyState>(externalSystem ?? { enabled: false });
  const [logs, setLogs] = useState<ProxyLogLine[]>(externalLogs ?? []);
  const [linksText, setLinksText] = useState((externalConfig ?? DEFAULT_PROXY_CONFIG).linksText);
  const [notice, setNotice] = useState("");
  const [noticeError, setNoticeError] = useState(false);
  const [busy, setBusy] = useState(false);
  const mounted = useRef(true);

  const links = useMemo(() => parseProxyLinks(linksText), [linksText]);
  const running = status.running;

  // External props stay the single source of truth whenever the host passes them.
  useEffect(() => {
    if (externalConfig) {
      setConfig(externalConfig);
      setLinksText(externalConfig.linksText);
    }
  }, [externalConfig]);
  useEffect(() => {
    if (externalStatus) {
      setStatus(externalStatus);
    }
  }, [externalStatus]);
  useEffect(() => {
    if (externalSystem) {
      setSystem(externalSystem);
    }
  }, [externalSystem]);
  useEffect(() => {
    if (externalLogs) {
      setLogs(externalLogs);
    }
  }, [externalLogs]);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const flash = (text: string, isError = false) => {
    setNotice(text);
    setNoticeError(isError);
  };

  /** Single read of `/api/proxy/state`; keeps one source of truth in the daemon. */
  const refresh = async (silent = false) => {
    try {
      const payload = await proxyGet<ProxyStateResponse>("/api/proxy/state");
      const state = payload.state;
      if (!state || !mounted.current) {
        return;
      }
      if (state.config) {
        const next: ProxyConfig = { ...DEFAULT_PROXY_CONFIG, ...state.config };
        setConfig(next);
        setLinksText(next.linksText);
      }
      if (state.status) {
        setStatus({ running: false, tunRunning: false, ...state.status });
      }
      if (state.systemProxy) {
        setSystem({ enabled: false, ...state.systemProxy });
      }
      if (Array.isArray(state.logs)) {
        setLogs(
          state.logs
            .filter((line) => typeof line.text === "string" && line.text.length > 0)
            .map((line) => ({ text: line.text as string, at: line.at })),
        );
      }
      if (!silent) {
        flash("已从守护进程同步代理状态");
      }
    } catch (error) {
      if (mounted.current && !silent) {
        flash(`同步代理状态失败：${(error as Error).message}`, true);
      }
    }
  };

  useEffect(() => {
    if (!daemon) {
      return;
    }
    void refresh(true);
    // Mount-only: the daemon is the initial source of truth for this window.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [daemon]);

  const patch = (value: Partial<ProxyConfig>) => {
    setConfig((current) => ({ ...current, ...value }));
    onConfigChange?.(value);
    if (!daemon) {
      return;
    }
    proxyPost("/api/proxy/config", value)
      .then(() => refresh(true))
      .catch((error: Error) => {
        if (mounted.current) {
          flash(`保存代理配置失败：${error.message}`, true);
        }
      });
  };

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
    if (!daemon) {
      return;
    }
    setBusy(true);
    proxyPost(next ? "/api/proxy/start" : "/api/proxy/stop", {})
      .then(() => refresh(true))
      .then(() => {
        if (mounted.current) {
          flash(next ? "代理已启动" : "代理已停止");
        }
      })
      .catch((error: Error) => {
        if (mounted.current) {
          flash(`切换代理失败：${error.message}`, true);
        }
      })
      .finally(() => {
        if (mounted.current) {
          setBusy(false);
        }
      });
  };

  const toggleSystemProxy = () => {
    const next = !system.enabled;
    setSystem((current) => ({ ...current, enabled: next }));
    onToggleSystemProxy?.(next);
    if (!daemon) {
      return;
    }
    proxyPost<{ ok?: boolean; systemProxy?: Partial<SystemProxyState> }>(
      "/api/proxy/system-proxy",
      { enabled: next, server: `127.0.0.1:${config.port}` },
    )
      .then((payload) => {
        if (!mounted.current) {
          return;
        }
        if (payload.systemProxy) {
          setSystem({ enabled: false, ...payload.systemProxy });
        }
        flash(next ? "系统代理已开启（原设置已备份）" : "系统代理已关闭，原设置已恢复");
      })
      .catch((error: Error) => {
        if (mounted.current) {
          flash(`切换系统代理失败：${error.message}`, true);
        }
      });
  };

  const saveRules = () => {
    patch({ ruleDomains: config.ruleDomains, extraRules: config.extraRules });
    if (daemon) {
      flash("规则名单已保存");
    }
  };

  const importLinks = () => {
    patch({ linksText });
    onImportLinks?.(links);
    if (!daemon) {
      return;
    }
    if (links.length === 0) {
      flash("没有可导入的链接", true);
      return;
    }
    proxyPost<{ ok?: boolean; error?: string }>("/api/proxy/config", {
      linksText,
      active: 0,
    })
      .then(() => refresh(true))
      .then(() => {
        if (mounted.current) {
          flash(`已导入 ${links.length} 个节点`);
        }
      })
      .catch((error: Error) => {
        if (mounted.current) {
          flash(`导入链接失败：${error.message}`, true);
        }
      });
  };

  const updateSubscription = () => {
    onUpdateSubscription?.();
    if (!daemon) {
      return;
    }
    const count = links.length;
    proxyPost("/api/proxy/logs", {
      line: `订阅已刷新：${count} 个节点`,
    })
      .then(() => refresh(true))
      .then(() => {
        if (mounted.current) {
          flash(`订阅已刷新（${count} 个节点）`);
        }
      })
      .catch((error: Error) => {
        if (mounted.current) {
          flash(`更新订阅失败：${error.message}`, true);
        }
      });
  };

  return (
    <section className="lunac-proxy" aria-label="网络代理">
      <header className="lunac-proxy__head">
        <span className="lunac-settings-window__title">网络代理</span>
        {daemon ? <span className="lunac-settings-badge">守护进程</span> : null}
        <span className="lunac-settings-pane__spacer" />
        {daemon ? (
          <button
            type="button"
            className="lunac-settings-button"
            aria-label="刷新代理状态"
            disabled={busy}
            onClick={() => void refresh()}
          >
            刷新
          </button>
        ) : null}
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
            onClick={updateSubscription}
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
              disabled={busy}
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
              onClick={importLinks}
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

      {notice ? (
        <div
          className="lunac-settings-hint"
          role="status"
          style={{ color: noticeError ? "var(--lunac-danger)" : "var(--lunac-text-muted)" }}
        >
          {notice}
        </div>
      ) : null}
    </section>
  );
}
