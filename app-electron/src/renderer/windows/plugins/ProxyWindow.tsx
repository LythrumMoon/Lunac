/**
 * Network proxy window (EM-19 / Proxy-1): links/import, safe system-proxy
 * toggle, rule mode, TUN switch, node pool and a collapsed log drawer.
 *
 * Layout: one compact status bar + two columns (node pool | tabbed panel) and
 * an on-demand log drawer on the right. Every displayed value comes from
 * `/api/proxy/state` (config / status / systemProxy / logs) or from the live
 * core probes (`/api/proxy/tun`, `/api/proxy/delay`) — nothing is invented,
 * and no share-link credential is ever echoed back into the DOM.
 */

import { useEffect, useMemo, useRef, useState } from "react";

import { daemonGetJson, daemonPostJson } from "../../api/daemonBridge";
import { ProxyWorldMap } from "./ProxyWorldMap";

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

/** Live Wintun / TUN status reported by `tun_status_json` in the core. */
export interface TunStatus {
  supported: boolean;
  running: boolean;
  installed: boolean;
  elevated?: boolean;
  needsElevation?: boolean;
  needsDriver?: boolean;
  driverReason?: string;
  error?: string;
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

/** Protocol tag only — never the credential-bearing part of the link. */
export function proxyProtocol(link: string): string {
  const split = link.indexOf("://");
  if (split <= 0) {
    return "node";
  }
  return link.slice(0, split).trim().toLowerCase() || "node";
}

function decodeBase64Text(raw: string): string {
  const compact = raw.trim().replace(/-/g, "+").replace(/_/g, "/");
  if (!compact || typeof atob !== "function") {
    return "";
  }
  try {
    const padded = compact + "=".repeat((4 - (compact.length % 4)) % 4);
    return atob(padded);
  } catch {
    return "";
  }
}

/**
 * Host + port of one share link. Returns empty fields when the link hides them
 * (e.g. legacy fully-base64 `ss://` blobs) so an encoded credential string can
 * never end up rendered as an "address".
 */
export function linkEndpoint(link: string): { host: string; port: number } {
  const empty = { host: "", port: 0 };
  const trimmed = link.trim();
  const split = trimmed.indexOf("://");
  if (split < 0) {
    return empty;
  }
  const scheme = trimmed.slice(0, split).trim().toLowerCase();
  const body = trimmed.slice(split + 3).split("#")[0].split("?")[0];
  if (scheme === "vmess") {
    const decoded = decodeBase64Text(body);
    if (!decoded) {
      return empty;
    }
    try {
      const value = JSON.parse(decoded) as { add?: unknown; port?: unknown };
      const host = typeof value.add === "string" ? value.add.trim() : "";
      const port = Number(value.port);
      return { host, port: Number.isFinite(port) ? port : 0 };
    } catch {
      return empty;
    }
  }
  const authority = body.includes("@") ? body.slice(body.lastIndexOf("@") + 1) : body;
  if (!authority) {
    return empty;
  }
  if (authority.startsWith("[")) {
    const end = authority.indexOf("]");
    if (end < 0) {
      return empty;
    }
    const host = authority.slice(1, end);
    const rest = authority.slice(end + 1);
    const port = rest.startsWith(":") ? Number(rest.slice(1)) : 0;
    return { host, port: Number.isFinite(port) ? port : 0 };
  }
  const colon = authority.lastIndexOf(":");
  if (colon <= 0) {
    return empty;
  }
  const host = authority.slice(0, colon);
  const port = Number(authority.slice(colon + 1));
  if (!host || !Number.isFinite(port) || port <= 0) {
    return empty;
  }
  return { host, port };
}

export type NodeSource = "subscription" | "share";

/** Subscription URLs (`http(s)://`) land in their own group, share links in the other. */
export function nodeSource(link: string): NodeSource {
  const scheme = proxyProtocol(link);
  return scheme === "http" || scheme === "https" ? "subscription" : "share";
}

export interface ProxyNodeItem {
  index: number;
  link: string;
}

export interface ProxyNodeGroup {
  id: NodeSource;
  label: string;
  items: ProxyNodeItem[];
}

export function groupProxyNodes(links: readonly string[]): ProxyNodeGroup[] {
  const labels: Record<NodeSource, string> = {
    subscription: "订阅地址",
    share: "分享链接",
  };
  const groups: ProxyNodeGroup[] = [];
  links.forEach((link, index) => {
    const id = nodeSource(link);
    let group = groups.find((item) => item.id === id);
    if (!group) {
      group = { id, label: labels[id], items: [] };
      groups.push(group);
    }
    group.items.push({ index, link });
  });
  return groups;
}

export function formatRate(bps: number | undefined): string {
  const value = typeof bps === "number" && Number.isFinite(bps) && bps > 0 ? bps : 0;
  if (value < 1024) {
    return `${Math.round(value)} B/s`;
  }
  if (value < 1024 * 1024) {
    return `${(value / 1024).toFixed(1)} KB/s`;
  }
  return `${(value / (1024 * 1024)).toFixed(1)} MB/s`;
}

export interface ProxyWindowProps {
  config?: ProxyConfig;
  status?: ProxyStatus;
  logs?: ProxyLogLine[];
  systemProxy?: SystemProxyState;
  /** Live Wintun / TUN status; the host may pass it, standalone mode reads it. */
  tun?: TunStatus;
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
  tun?: Partial<TunStatus>;
}

interface TunActionResult {
  ok?: boolean;
  result?: { ok?: boolean; error?: string };
  tun?: Partial<TunStatus>;
}

interface DelayResult {
  ok?: boolean;
  probe?: { ok?: boolean; ms?: number; error?: string };
}

interface DelayProbe {
  ok: boolean;
  ms: number;
}

type ProxyTab = "detail" | "rules" | "subscription" | "settings";

const TABS: Array<{ id: ProxyTab; label: string }> = [
  { id: "detail", label: "节点详情" },
  { id: "rules", label: "分流规则" },
  { id: "subscription", label: "订阅管理" },
  { id: "settings", label: "连接与设置" },
];

async function proxyGet<T>(route: string): Promise<T> {
  return daemonGetJson<T>(route);
}

async function proxyPost<T>(route: string, body: unknown): Promise<T> {
  return daemonPostJson<T>(route, body ?? {});
}

function domainLines(text: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const raw of text.split(/\r?\n|,/)) {
    const value = raw.trim();
    if (!value || seen.has(value)) {
      continue;
    }
    seen.add(value);
    out.push(value);
  }
  return out;
}

export function ProxyWindow({
  config: externalConfig,
  status: externalStatus,
  logs: externalLogs,
  systemProxy: externalSystem,
  tun: externalTun,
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
  const [tun, setTun] = useState<TunStatus | null>(externalTun ?? null);
  const [linksText, setLinksText] = useState((externalConfig ?? DEFAULT_PROXY_CONFIG).linksText);
  const [ruleText, setRuleText] = useState(
    (externalConfig ?? DEFAULT_PROXY_CONFIG).ruleDomains.join("\n"),
  );
  const [portText, setPortText] = useState(String((externalConfig ?? DEFAULT_PROXY_CONFIG).port));
  const [notice, setNotice] = useState("");
  const [noticeError, setNoticeError] = useState(false);
  const [busy, setBusy] = useState(false);
  const [tab, setTab] = useState<ProxyTab>("detail");
  const [logsOpen, setLogsOpen] = useState(false);
  const [search, setSearch] = useState("");
  const [probes, setProbes] = useState<Record<number, DelayProbe>>({});
  const [testing, setTesting] = useState(false);
  const mounted = useRef(true);

  const links = useMemo(() => parseProxyLinks(config.linksText), [config.linksText]);
  const ruleDomains = useMemo(() => domainLines(ruleText), [ruleText]);
  const groups = useMemo(() => groupProxyNodes(links), [links]);
  const running = status.running;
  const activeIndex = config.active;
  const activeLink = links[activeIndex];
  const activeEndpoint = activeLink ? linkEndpoint(activeLink) : { host: "", port: 0 };
  const activeProbe = probes[activeIndex];
  const needle = search.trim().toLowerCase();
  const filteredGroups = useMemo(
    () =>
      groups
        .map((group) => ({
          ...group,
          items: group.items.filter((item) => {
            if (!needle) {
              return true;
            }
            const label = nodeLabel(item.link, item.index).toLowerCase();
            return label.includes(needle) || proxyProtocol(item.link).includes(needle);
          }),
        }))
        .filter((group) => group.items.length > 0),
    [groups, needle],
  );

  // External props stay the single source of truth whenever the host passes them.
  useEffect(() => {
    if (externalConfig) {
      setConfig(externalConfig);
      setLinksText(externalConfig.linksText);
      setRuleText(externalConfig.ruleDomains.join("\n"));
      setPortText(String(externalConfig.port));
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
    if (externalTun) {
      setTun(externalTun);
    }
  }, [externalTun]);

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

  const applyTun = (value: Partial<TunStatus> | undefined) => {
    if (!value) {
      return;
    }
    setTun({ supported: false, running: false, installed: false, ...value });
  };

  /** Single read of `/api/proxy/state`; keeps one source of truth in the daemon. */
  const refresh = async (silent = false) => {
    try {
      const payload = await proxyGet<ProxyStateResponse>("/api/proxy/state");
      const state = payload.state;
      if (!mounted.current) {
        return;
      }
      if (payload.tun) {
        applyTun(payload.tun);
      }
      if (!state) {
        return;
      }
      if (state.config) {
        const next: ProxyConfig = { ...DEFAULT_PROXY_CONFIG, ...state.config };
        setConfig(next);
        setLinksText(next.linksText);
        setRuleText(next.ruleDomains.join("\n"));
        setPortText(String(next.port));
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

  /** TUN 段：先落配置意图，再由核心真实开启 / 关闭 TUN 会话。 */
  const toggleTun = () => {
    const next = !config.tunEnabled;
    patch({ tunEnabled: next });
    if (!daemon) {
      return;
    }
    setBusy(true);
    proxyPost<TunActionResult>("/api/proxy/tun", { action: next ? "start" : "stop" })
      .then((payload) => {
        if (!mounted.current) {
          return;
        }
        applyTun(payload.tun);
        const result = payload.result;
        if (result && result.ok === false) {
          flash(
            next
              ? `TUN 未开启：${result.error || "核心未给出原因"}`
              : `TUN 未关闭：${result.error || "核心未给出原因"}`,
            true,
          );
          return;
        }
        flash(next ? "TUN 已开启" : "TUN 已关闭");
      })
      .catch((error: Error) => {
        if (mounted.current) {
          flash(`切换 TUN 失败：${error.message}`, true);
        }
      })
      .finally(() => {
        if (mounted.current) {
          setBusy(false);
        }
      });
  };

  const installWintun = () => {
    if (!daemon) {
      flash("未连接守护进程，无法安装驱动", true);
      return;
    }
    setBusy(true);
    proxyPost<TunActionResult>("/api/proxy/tun", { action: "install" })
      .then((payload) => {
        if (!mounted.current) {
          return;
        }
        applyTun(payload.tun);
        const result = payload.result;
        if (result && result.ok === false) {
          flash(`安装 Wintun 失败：${result.error || "核心未给出原因"}`, true);
          return;
        }
        flash("Wintun 驱动已安装");
      })
      .catch((error: Error) => {
        if (mounted.current) {
          flash(`安装 Wintun 失败：${error.message}`, true);
        }
      })
      .finally(() => {
        if (mounted.current) {
          setBusy(false);
        }
      });
  };

  /** TUN 要管理员权限：核心弹 UAC 重启本程序，用户点「否」如实提示。 */
  const requestElevation = () => {
    if (!daemon) {
      flash("未连接守护进程，无法提权重启", true);
      return;
    }
    setBusy(true);
    proxyPost<TunActionResult>("/api/proxy/tun", { action: "elevate" })
      .then((payload) => {
        if (!mounted.current) {
          return;
        }
        applyTun(payload.tun);
        const result = payload.result;
        if (result && result.ok === false) {
          flash(`提权重启未执行：${result.error || "核心未给出原因"}`, true);
          return;
        }
        flash("已请求管理员权限，确认后程序会重启");
      })
      .catch((error: Error) => {
        if (mounted.current) {
          flash(`提权重启失败：${error.message}`, true);
        }
      })
      .finally(() => {
        if (mounted.current) {
          setBusy(false);
        }
      });
  };

  /** 延迟探针口径：单节点请求返回后再落盘，失败如实记成「不可用」。 */
  const probeNode = async (index: number) => {
    if (!daemon) {
      return;
    }
    try {
      const payload = await proxyPost<DelayResult>("/api/proxy/delay", { index });
      if (!mounted.current) {
        return;
      }
      const probe = payload.probe;
      setProbes((current) => ({
        ...current,
        [index]: { ok: probe?.ok === true, ms: typeof probe?.ms === "number" ? probe.ms : 0 },
      }));
    } catch {
      if (mounted.current) {
        setProbes((current) => ({ ...current, [index]: { ok: false, ms: 0 } }));
      }
    }
  };

  const runSpeedTest = () => {
    if (!daemon) {
      flash("未连接守护进程，无法发起测速", true);
      return;
    }
    if (links.length === 0) {
      flash("节点池为空，先导入订阅或分享链接", true);
      return;
    }
    setTesting(true);
    const indices = links.map((_, index) => index);
    void Promise.all(indices.map((index) => probeNode(index))).finally(() => {
      if (mounted.current) {
        setTesting(false);
        flash(`测速完成（${indices.length} 个节点）`);
      }
    });
  };

  const probeActive = () => {
    if (!daemon) {
      flash("未连接守护进程，无法发起测速", true);
      return;
    }
    if (!activeLink) {
      return;
    }
    setTesting(true);
    void probeNode(activeIndex).finally(() => {
      if (mounted.current) {
        setTesting(false);
      }
    });
  };

  const saveRules = () => {
    patch({ ruleDomains, extraRules: config.extraRules });
    if (daemon) {
      flash("规则名单已保存");
    }
  };

  const addDomain = (raw: string) => {
    const merged = domainLines(`${ruleText}\n${raw}`);
    setRuleText(merged.join("\n"));
  };

  const removeDomain = (domain: string) => {
    setRuleText(ruleDomains.filter((item) => item !== domain).join("\n"));
  };

  const applyPort = () => {
    const port = Number(portText);
    if (!Number.isInteger(port) || port < 1 || port > 65535) {
      flash("端口必须是 1–65535 之间的整数", true);
      return;
    }
    patch({ port });
    if (daemon) {
      flash(`本地端口已设为 ${port}`);
    }
  };

  const importLinks = () => {
    // 用文本框里的最新内容解析：`links` 是已落盘配置的镜像，此刻还是旧的。
    const parsed = parseProxyLinks(linksText);
    patch({ linksText });
    onImportLinks?.(parsed);
    if (!daemon) {
      return;
    }
    const count = parsed.length;
    if (count === 0) {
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
          flash(`已导入 ${count} 个节点`);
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
    const count = parseProxyLinks(linksText).length;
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

  const selectNode = (index: number) => {
    if (index === activeIndex) {
      return;
    }
    patch({ active: index });
  };

  const delayText = (index: number): string => {
    const probe = probes[index];
    if (probe) {
      return probe.ok ? `${probe.ms} ms` : "不可用";
    }
    return testing ? "测速中" : "—";
  };

  const wintunState = (
    value: TunStatus,
  ): "missing" | "running" | "elevation" | "ready" | "unsupported" => {
    if (!value.supported) {
      return "unsupported";
    }
    if (!value.installed) {
      return "missing";
    }
    if (value.running) {
      return "running";
    }
    return value.needsElevation ? "elevation" : "ready";
  };

  const wintunLabel = (value: TunStatus): string => {
    switch (wintunState(value)) {
      case "unsupported":
        return "TUN 不可用";
      case "missing":
        return "Wintun 缺失";
      case "elevation":
        return "需管理员权限";
      case "running":
        return "Wintun 运行中";
      default:
        return "Wintun 已就绪";
    }
  };

  const exitLatency = activeProbe ? (activeProbe.ok ? `${activeProbe.ms} ms` : "不可用") : "—";

  const activeLinkLabel = links[activeIndex] ? nodeLabel(links[activeIndex], activeIndex) : "";

  return (
    <section className="lunac-proxy" aria-label="网络代理">
      <ProxyWorldMap
        running={running}
        exitCountry={status.exitCountry}
        activeNodeName={activeLinkLabel}
        latencyLabel={exitLatency}
        trafficBps={(status.uploadBps ?? 0) + (status.downloadBps ?? 0)}
      />
      <header className="lunac-proxy__head">
        <div className="lunac-proxy__bar-left">
          <span className="lunac-proxy__title">网络代理</span>
          <button
            type="button"
            className="lunac-proxy__power"
            data-running={running ? "true" : "false"}
            aria-label={running ? "停止代理" : "启动代理"}
            disabled={busy}
            onClick={toggleRunning}
          >
            <span className="lunac-proxy__power-dot" aria-hidden="true" />
            {running ? "已开启" : "已关闭"}
          </button>
          <div className="lunac-proxy__stats" aria-label="实时速率与出口">
            <span className="lunac-proxy__stat">↑ {formatRate(status.uploadBps)}</span>
            <span className="lunac-proxy__stat">↓ {formatRate(status.downloadBps)}</span>
            <span className="lunac-proxy__stat">出口 {status.exitCountry || "未知"}</span>
            <span className="lunac-proxy__stat">出口延迟 {exitLatency}</span>
          </div>
        </div>

        <div className="lunac-proxy__bar-mid">
          <div className="lunac-proxy__segments" role="group" aria-label="代理模式">
            <button
              type="button"
              className="lunac-proxy__segment"
              aria-pressed={config.mode === "rule"}
              data-active={config.mode === "rule" ? "true" : "false"}
              onClick={() => patch({ mode: "rule" })}
            >
              规则
            </button>
            <button
              type="button"
              className="lunac-proxy__segment"
              aria-pressed={config.mode === "global"}
              data-active={config.mode === "global" ? "true" : "false"}
              onClick={() => patch({ mode: "global" })}
            >
              全局
            </button>
            <button
              type="button"
              className="lunac-proxy__segment"
              aria-label="TUN 模式"
              aria-pressed={config.tunEnabled}
              data-active={config.tunEnabled ? "true" : "false"}
              disabled={busy}
              onClick={toggleTun}
            >
              TUN
            </button>
          </div>
          <label className="lunac-proxy__switch">
            <input
              type="checkbox"
              aria-label="系统代理"
              checked={system.enabled}
              onChange={toggleSystemProxy}
            />
            <span>系统代理</span>
          </label>
          {tun ? (
            <div className="lunac-proxy__wintun" data-state={wintunState(tun)}>
              <span className="lunac-proxy__wintun-badge">{wintunLabel(tun)}</span>
              {tun.supported && !tun.installed ? (
                <button
                  type="button"
                  className="lunac-proxy__action"
                  disabled={busy}
                  onClick={installWintun}
                >
                  安装 Wintun
                </button>
              ) : null}
              {tun.supported && tun.installed && tun.needsElevation ? (
                <button
                  type="button"
                  className="lunac-proxy__action"
                  disabled={busy}
                  onClick={requestElevation}
                >
                  提权重启
                </button>
              ) : null}
            </div>
          ) : null}
        </div>

        <div className="lunac-proxy__bar-right">
          <button
            type="button"
            className="lunac-proxy__action"
            onClick={() => setTab("subscription")}
          >
            导入订阅
          </button>
          <button
            type="button"
            className="lunac-proxy__action"
            disabled={testing}
            onClick={runSpeedTest}
          >
            测速
          </button>
          <button
            type="button"
            className="lunac-proxy__action"
            aria-pressed={logsOpen}
            data-active={logsOpen ? "true" : "false"}
            onClick={() => setLogsOpen((open) => !open)}
          >
            日志
          </button>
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
        </div>
      </header>

      <div className="lunac-proxy__body">
        <aside className="lunac-proxy__pool" aria-label="节点池">
          <input
            className="lunac-proxy__search"
            aria-label="搜索节点"
            placeholder="搜索节点"
            value={search}
            onChange={(event) => setSearch(event.target.value)}
          />
          <div className="lunac-proxy__pool-scroll">
            {filteredGroups.length === 0 ? (
              <div className="lunac-proxy__empty">
                {links.length === 0
                  ? "粘贴订阅或分享链接后在这里选择节点"
                  : "没有匹配的节点"}
              </div>
            ) : (
              filteredGroups.map((group) => (
                <div className="lunac-proxy__group" key={group.id}>
                  <div className="lunac-proxy__group-title">
                    {group.label}（{group.items.length}）
                  </div>
                  {group.items.map((item) => (
                    <button
                      type="button"
                      key={`${item.index}:${item.link}`}
                      className="lunac-proxy__card"
                      data-active={activeIndex === item.index ? "true" : "false"}
                      onClick={() => selectNode(item.index)}
                    >
                      <span className="lunac-proxy__card-tag">
                        {proxyProtocol(item.link)}
                      </span>
                      <span className="lunac-proxy__card-name">
                        {nodeLabel(item.link, item.index)}
                      </span>
                      <span className="lunac-proxy__card-delay">
                        {delayText(item.index)}
                      </span>
                    </button>
                  ))}
                </div>
              ))
            )}
          </div>
        </aside>

        <div className="lunac-proxy__panel">
          <div className="lunac-proxy__tabs" role="tablist" aria-label="代理面板">
            {TABS.map((item) => (
              <button
                type="button"
                key={item.id}
                role="tab"
                className="lunac-proxy__tab"
                aria-selected={tab === item.id}
                data-active={tab === item.id ? "true" : "false"}
                onClick={() => setTab(item.id)}
              >
                {item.label}
              </button>
            ))}
          </div>

          <div className="lunac-proxy__pane">
            {tab === "detail" ? (
              <div className="lunac-proxy__section" role="tabpanel" aria-label="节点详情">
                {activeLink ? (
                  <>
                    <div className="lunac-proxy__rows">
                      <div className="lunac-proxy__row">
                        <span className="lunac-proxy__label">名称</span>
                        <span className="lunac-proxy__value">
                          {nodeLabel(activeLink, activeIndex)}
                        </span>
                      </div>
                      <div className="lunac-proxy__row">
                        <span className="lunac-proxy__label">协议</span>
                        <span className="lunac-proxy__value">{proxyProtocol(activeLink)}</span>
                      </div>
                      <div className="lunac-proxy__row">
                        <span className="lunac-proxy__label">地址</span>
                        <span className="lunac-proxy__value">
                          {activeEndpoint.host || "未解析"}
                        </span>
                      </div>
                      <div className="lunac-proxy__row">
                        <span className="lunac-proxy__label">端口</span>
                        <span className="lunac-proxy__value">
                          {activeEndpoint.port > 0 ? activeEndpoint.port : "未解析"}
                        </span>
                      </div>
                      <div className="lunac-proxy__row">
                        <span className="lunac-proxy__label">延迟</span>
                        <span className="lunac-proxy__value">{delayText(activeIndex)}</span>
                      </div>
                      <div className="lunac-proxy__row">
                        <span className="lunac-proxy__label">来源</span>
                        <span className="lunac-proxy__value">
                          {nodeSource(activeLink) === "subscription" ? "订阅地址" : "分享链接"}
                        </span>
                      </div>
                    </div>
                    <div className="lunac-proxy__actions">
                      <button
                        type="button"
                        className="lunac-proxy__action"
                        disabled={!daemon || testing}
                        onClick={probeActive}
                      >
                        单节点测速
                      </button>
                    </div>
                    <p className="lunac-proxy__hint">
                      分享链接里的凭据不会显示在界面上；延迟由本机经该节点发起探针实测。
                    </p>
                  </>
                ) : (
                  <div className="lunac-proxy__empty">
                    还没有选中节点。在「订阅管理」里导入订阅或分享链接，再从左栏选择一个节点。
                  </div>
                )}
              </div>
            ) : null}

            {tab === "rules" ? (
              <div className="lunac-proxy__section" role="tabpanel" aria-label="分流规则">
                <div className="lunac-proxy__segments" role="group" aria-label="名单模式">
                  <button
                    type="button"
                    className="lunac-proxy__segment"
                    aria-pressed={config.ruleMode === "blacklist"}
                    data-active={config.ruleMode === "blacklist" ? "true" : "false"}
                    onClick={() => patch({ ruleMode: "blacklist" })}
                  >
                    黑名单直连
                  </button>
                  <button
                    type="button"
                    className="lunac-proxy__segment"
                    aria-pressed={config.ruleMode === "whitelist"}
                    data-active={config.ruleMode === "whitelist" ? "true" : "false"}
                    onClick={() => patch({ ruleMode: "whitelist" })}
                  >
                    白名单代理
                  </button>
                </div>

                <div className="lunac-proxy__chips">
                  {ruleDomains.length === 0 ? (
                    <span className="lunac-proxy__hint">名单为空</span>
                  ) : (
                    ruleDomains.map((domain) => (
                      <span className="lunac-proxy__chip" key={domain}>
                        <span className="lunac-proxy__chip-text">{domain}</span>
                        <button
                          type="button"
                          className="lunac-proxy__chip-remove"
                          aria-label={`移除 ${domain}`}
                          onClick={() => removeDomain(domain)}
                        >
                          ×
                        </button>
                      </span>
                    ))
                  )}
                </div>

                <input
                  className="lunac-proxy__input"
                  aria-label="添加规则域名"
                  placeholder="输入域名回车添加，逗号分隔可批量添加"
                  onKeyDown={(event) => {
                    if (event.key !== "Enter") {
                      return;
                    }
                    event.preventDefault();
                    const typed = event.currentTarget.value;
                    addDomain(typed);
                    event.currentTarget.value = "";
                  }}
                />

                <textarea
                  className="lunac-proxy__textarea"
                  aria-label="规则域名"
                  rows={5}
                  placeholder={"每行一个域名，例如：\ncn\nbaidu.com"}
                  value={ruleText}
                  onChange={(event) => setRuleText(event.target.value)}
                />

                <div className="lunac-proxy__actions">
                  <button type="button" className="lunac-proxy__action" onClick={saveRules}>
                    保存规则
                  </button>
                </div>

                <div className="lunac-proxy__rows">
                  <div className="lunac-proxy__row">
                    <span className="lunac-proxy__label">域名</span>
                    <span className="lunac-proxy__value">
                      黑名单命中直连，白名单命中走节点；其余按名单模式兜底。
                    </span>
                  </div>
                  <div className="lunac-proxy__row">
                    <span className="lunac-proxy__label">进程 / IP</span>
                    <span className="lunac-proxy__value">
                      进程与 IP 规则来自订阅 YAML 的 rules / rule-providers，本面板只维护域名名单。
                    </span>
                  </div>
                </div>
              </div>
            ) : null}

            {tab === "subscription" ? (
              <div className="lunac-proxy__section" role="tabpanel" aria-label="订阅管理">
                <textarea
                  className="lunac-proxy__textarea"
                  aria-label="代理链接"
                  rows={6}
                  placeholder={"粘贴订阅地址或分享链接，每行一条"}
                  value={linksText}
                  onChange={(event) => setLinksText(event.target.value)}
                />
                <div className="lunac-proxy__actions">
                  <button type="button" className="lunac-proxy__action" onClick={importLinks}>
                    导入链接
                  </button>
                  <button
                    type="button"
                    className="lunac-proxy__action"
                    onClick={updateSubscription}
                  >
                    更新订阅
                  </button>
                </div>
                <p className="lunac-proxy__hint">
                  已导入 {links.length} 个节点。Base64 订阅与 YAML 订阅由代理引擎解析。
                </p>
              </div>
            ) : null}

            {tab === "settings" ? (
              <div className="lunac-proxy__section" role="tabpanel" aria-label="连接与设置">
                <div className="lunac-proxy__rows">
                  <div className="lunac-proxy__row">
                    <span className="lunac-proxy__label">本地端口</span>
                    <span className="lunac-proxy__value">
                      HTTP 与 SOCKS5 共用同一个混合入站端口。
                    </span>
                  </div>
                </div>
                <div className="lunac-proxy__actions">
                  <input
                    className="lunac-proxy__input lunac-proxy__input--port"
                    aria-label="本地代理端口"
                    inputMode="numeric"
                    value={portText}
                    onChange={(event) => setPortText(event.target.value)}
                  />
                  <button type="button" className="lunac-proxy__action" onClick={applyPort}>
                    应用端口
                  </button>
                </div>

                <div className="lunac-proxy__rows">
                  <div className="lunac-proxy__row">
                    <span className="lunac-proxy__label">FakeIP</span>
                    <span className="lunac-proxy__value">
                      <label className="lunac-proxy__switch">
                        <input
                          type="checkbox"
                          aria-label="FakeIP"
                          checked={tun?.supported === true && tun.running}
                          disabled
                          readOnly
                        />
                        <span>
                          {tun?.supported === true && tun.running ? "随 TUN 会话启用" : "未启用"}
                        </span>
                      </label>
                    </span>
                  </div>
                  <div className="lunac-proxy__row">
                    <span className="lunac-proxy__label">说明</span>
                    <span className="lunac-proxy__value">
                      FakeIP 池由 TUN 会话接管（A 记录分配假地址、AAAA 回空），随 TUN 开关联动，无需单独设置。
                    </span>
                  </div>
                </div>

                <div className="lunac-proxy__rows">
                  <div className="lunac-proxy__row">
                    <span className="lunac-proxy__label">系统代理</span>
                    <span className="lunac-proxy__value">
                      {system.enabled
                        ? "原系统代理设置已备份，关闭时会自动恢复。"
                        : "开启前会备份现有系统代理设置。"}
                    </span>
                  </div>
                  {system.server ? (
                    <div className="lunac-proxy__row">
                      <span className="lunac-proxy__label">代理服务器</span>
                      <span className="lunac-proxy__value">{system.server}</span>
                    </div>
                  ) : null}
                </div>

                <div className="lunac-proxy__rows">
                  <div className="lunac-proxy__row">
                    <span className="lunac-proxy__label">活动连接</span>
                    <span className="lunac-proxy__value">
                      活动连接列表预留：等引擎上报连接表后在此列出。
                    </span>
                  </div>
                </div>
              </div>
            ) : null}
          </div>
        </div>

        {logsOpen ? (
          <aside className="lunac-proxy__drawer" aria-label="代理日志">
            <div className="lunac-proxy__drawer-head">
              <span className="lunac-proxy__drawer-title">日志</span>
              {daemon ? (
                <button
                  type="button"
                  className="lunac-proxy__action"
                  disabled={busy}
                  onClick={() => void refresh()}
                >
                  刷新
                </button>
              ) : null}
              <button
                type="button"
                className="lunac-proxy__action"
                aria-label="收起日志"
                onClick={() => setLogsOpen(false)}
              >
                收起
              </button>
            </div>
            <ul className="lunac-proxy__drawer-list">
              {logs.length === 0 ? (
                <li className="lunac-proxy__empty">暂无日志</li>
              ) : (
                logs.map((line, index) => (
                  <li className="lunac-proxy__drawer-line" key={`${index}:${line.text}`}>
                    {line.text}
                  </li>
                ))
              )}
            </ul>
          </aside>
        ) : null}
      </div>

      {notice ? (
        <div
          className="lunac-proxy__notice"
          role="status"
          data-error={noticeError ? "true" : "false"}
        >
          {notice}
        </div>
      ) : null}
    </section>
  );
}
