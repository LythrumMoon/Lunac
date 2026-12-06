/**
 * Renderer-side window router: mounts each surface and wires it to the live
 * `lunac-daemon` HTTP/WS client (VP-01). Keeps the benchmark stream hook intact.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { DaemonClient, agentWsUrl } from "../api/daemonClient";
import type { DaemonHandshake } from "../api/types";
import type { ChatSessionMeta } from "../stores/chatStore";
import { ChatWindow } from "./chat/ChatWindow";
import type { ChatTurn } from "./chat/ChatStream";
import { LauncherWindow } from "./launcher/LauncherWindow";
import type { LauncherResult } from "./launcher/ResultList";
import { PetConsole } from "./pet/PetConsole";
import { ConvertWindow } from "./plugins/ConvertWindow";
import { MarketWindow } from "./plugins/MarketWindow";
import { MemoWindow } from "./plugins/MemoWindow";
import { MusicWindow } from "./plugins/MusicWindow";
import { OcrWindow } from "./plugins/OcrWindow";
import { PluginConsoleWindow } from "./plugins/PluginConsoleWindow";
import { ProxyWindow } from "./plugins/ProxyWindow";
import { TuningWindow } from "./plugins/TuningWindow";
import { PreviewPanel } from "./preview/PreviewPanel";
import type { WorkspaceProject } from "./preview/WorkspaceTree";
import { SettingsWindow } from "./settings/SettingsWindow";
import { pluginIdOf, routeWindow } from "./windowRoutes";

const BUILTIN_PLUGINS: ReadonlyArray<LauncherResult & { windowTarget: string }> = [
  {
    id: "plugin:chat",
    kind: "plugin",
    title: "AI 助手",
    subtitle: "多会话代码与桌面智能体工作台",
    keywords: ["ai", "chat", "agent", "助手", "对话"],
    score: 120,
    windowTarget: "chat",
  },
  {
    id: "plugin:preview",
    kind: "plugin",
    title: "预览工作区",
    subtitle: "Monaco 代码编辑、Diff 审阅与终端",
    keywords: ["preview", "sandbox", "code", "diff", "terminal", "预览", "终端"],
    score: 110,
    windowTarget: "preview",
  },
  {
    id: "plugin:pet",
    kind: "plugin",
    title: "桌面宠物",
    subtitle: "Live2D 桌宠控制台与人格同步",
    keywords: ["pet", "live2d", "桌宠", "宠物"],
    score: 105,
    windowTarget: "pet-console",
  },
  {
    id: "plugin:music",
    kind: "plugin",
    title: "音乐播放器",
    subtitle: "本地音乐、在线播放与 Spotify",
    keywords: ["music", "spotify", "音乐", "播放"],
    score: 100,
    windowTarget: "music",
  },
  {
    id: "plugin:proxy",
    kind: "plugin",
    title: "网络代理",
    subtitle: "代理规则、系统代理与流量日志",
    keywords: ["proxy", "vpn", "代理", "网络"],
    score: 95,
    windowTarget: "plugin:proxy",
  },
  {
    id: "plugin:tuning",
    kind: "plugin",
    title: "音频与系统调优",
    subtitle: "EQ 均衡器、滤波器与探测面板",
    keywords: ["tuning", "eq", "audio", "调优", "音频"],
    score: 90,
    windowTarget: "plugin:tuning",
  },
  {
    id: "plugin:ocr",
    kind: "plugin",
    title: "双轨文字识别 OCR",
    subtitle: "本地 WinRT 极速识别与高精度云端",
    keywords: ["ocr", "text", "识别", "截图"],
    score: 88,
    windowTarget: "plugin:ocr",
  },
  {
    id: "plugin:convert",
    kind: "plugin",
    title: "格式转换",
    subtitle: "图片、音频、视频与文档批量转换",
    keywords: ["convert", "ffmpeg", "转换"],
    score: 85,
    windowTarget: "plugin:convert",
  },
  {
    id: "plugin:memo",
    kind: "plugin",
    title: "随手便签",
    subtitle: "快速记录与历史剪贴归档",
    keywords: ["memo", "note", "便签", "笔记"],
    score: 82,
    windowTarget: "plugin:memo",
  },
  {
    id: "plugin:market",
    kind: "plugin",
    title: "能力市场与插件",
    subtitle: "镜像竞速安装与资源中心",
    keywords: ["market", "plugin", "pack", "市场", "插件"],
    score: 80,
    windowTarget: "plugin:market",
  },
  {
    id: "plugin:settings",
    kind: "action",
    title: "全局设置",
    subtitle: "外观主题、快捷键、AI 模型与认知图谱",
    keywords: ["settings", "config", "theme", "设置", "主题"],
    score: 78,
    windowTarget: "settings",
  },
];

function useDaemonConnection(): { handshake: DaemonHandshake | null; client: DaemonClient | null } {
  const [handshake, setHandshake] = useState<DaemonHandshake | null>(null);

  useEffect(() => {
    let active = true;
    const loader = window.lunac?.getDaemon;
    if (!loader) {
      return;
    }
    loader()
      .then((info) => {
        if (active && info && info.port > 0 && info.token) {
          setHandshake(info);
        }
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, []);

  const client = useMemo(() => {
    if (!handshake) {
      return null;
    }
    const sameOriginProxy =
      typeof window !== "undefined" &&
      window.location.protocol.startsWith("http") &&
      window.location.search.includes("daemonPort=");
    return new DaemonClient({
      handshake,
      baseUrl: sameOriginProxy ? "" : undefined,
    });
  }, [handshake]);

  return { handshake, client };
}

function LauncherHost() {
  const { client } = useDaemonConnection();
  const [query, setQuery] = useState("");
  const [dynamicResults, setDynamicResults] = useState<LauncherResult[]>([]);
  const [recentIds, setRecentIds] = useState<string[]>([]);
  const [settingsOpen, setSettingsOpen] = useState(false);

  useEffect(() => {
    if (!client) {
      return;
    }
    let cancelled = false;
    client
      .coreRecency()
      .then((res) => {
        if (cancelled || !res.entries) {
          return;
        }
        const sorted = Object.entries(res.entries)
          .sort((a, b) => Number(b[1] ?? 0) - Number(a[1] ?? 0))
          .map(([id]) => id);
        setRecentIds(sorted);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [client]);

  useEffect(() => {
    if (!client) {
      return;
    }
    let cancelled = false;
    const timer = window.setTimeout(() => {
      client
        .coreSearch(query)
        .then((res) => {
          if (cancelled) {
            return;
          }
          const next: LauncherResult[] = [];
          for (const app of res.apps ?? []) {
            next.push({
              id: `app:${app.path}`,
              kind: "app",
              title: app.name,
              subtitle: app.path,
              path: app.path,
              icon: app.icon,
              score: 70,
            });
          }
          for (const item of res.system ?? []) {
            next.push({
              id: `sys:${item.id}`,
              kind: "action",
              title: item.titleZh || item.titleEn || item.id,
              subtitle: item.target || item.kind || "系统命令",
              path: item.target,
              keywords: item.keywords,
              score: 60,
            });
          }
          if (query.trim() && res.web?.url) {
            next.push({
              id: `web:${query.trim()}`,
              kind: "web",
              title: `使用 ${res.web.title ?? "默认搜索引擎"} 搜索「${query.trim()}」`,
              subtitle: res.web.url,
              path: res.web.url,
              score: 10,
            });
          }
          setDynamicResults(next);
        })
        .catch(() => {});
    }, 60);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [client, query]);

  const results = useMemo<LauncherResult[]>(
    () => [...BUILTIN_PLUGINS, ...dynamicResults],
    [dynamicResults],
  );

  const handleActivate = useCallback(
    (item: LauncherResult) => {
      const builtin = BUILTIN_PLUGINS.find((entry) => entry.id === item.id);
      if (builtin) {
        if (builtin.windowTarget === "settings") {
          setSettingsOpen(true);
          return;
        }
        window.lunac?.openWindow(builtin.windowTarget).catch(() => {});
        return;
      }
      if (item.path && client) {
        client.coreLaunch(item.path).catch(() => {});
      }
    },
    [client],
  );

  return (
    <LauncherWindow
      results={results}
      recentIds={recentIds}
      query={query}
      onQueryChange={setQuery}
      onActivateResult={handleActivate}
      onClose={() => window.lunac?.closeWindow("launcher").catch(() => {})}
      settingsOpen={settingsOpen}
      onSettingsOpenChange={setSettingsOpen}
      settingsContent={<SettingsHost onClose={() => setSettingsOpen(false)} />}
    />
  );
}

function ChatHost() {
  const { handshake, client } = useDaemonConnection();
  const [sessions, setSessions] = useState<ChatSessionMeta[]>([]);
  const [activeSessionId, setActiveSessionId] = useState<string>("main");
  const [turns, setTurns] = useState<ChatTurn[]>([]);
  const [value, setValue] = useState("");
  const [running, setRunning] = useState(false);
  const wsRef = useRef<WebSocket | null>(null);

  useEffect(() => {
    if (!client) {
      return;
    }
    let cancelled = false;
    client
      .chatHistoryList()
      .then((res) => {
        if (cancelled || !Array.isArray(res.sessions)) {
          return;
        }
        const mapped: ChatSessionMeta[] = res.sessions.map((item, idx) => ({
          id: String(item.id ?? `session-${idx}`),
          title: String(item.title ?? "未命名会话"),
          slot: `chat${idx}`,
          status:
            item.status === "running" ||
            item.status === "waiting_approval" ||
            item.status === "resumable"
              ? item.status
              : "completed",
          activity: "idle",
          createdAt: typeof item.createdAt === "number" ? item.createdAt : Date.now(),
          updatedAt: typeof item.updatedAt === "number" ? item.updatedAt : Date.now(),
          messageCount: typeof item.messageCount === "number" ? item.messageCount : 0,
          workspace: typeof item.workspace === "string" ? item.workspace : "",
          modifiedFiles: Array.isArray(item.modifiedFiles)
            ? item.modifiedFiles.map(String)
            : [],
          interruptedPrompt:
            typeof item.interruptedPrompt === "string" ? item.interruptedPrompt : "",
          retryCount: 0,
        }));
        setSessions(mapped);
        if (mapped.length > 0) {
          setActiveSessionId((prev) => (prev === "main" ? mapped[0].id : prev));
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [client]);

  useEffect(() => {
    let buffer = "";
    let timer: number | null = null;
    const flush = () => {
      const delta = buffer;
      buffer = "";
      timer = null;
      if (!delta) {
        return;
      }
      setTurns((current) => {
        const last = current[current.length - 1];
        if (last && !last.completed) {
          return [
            ...current.slice(0, -1),
            { ...last, revision: last.revision + 1, answer: last.answer + delta },
          ];
        }
        return [...current, { id: "benchmark", revision: 0, answer: delta }];
      });
    };
    const off = window.lunac?.onBenchmarkStream((delta) => {
      buffer += delta;
      if (timer === null) {
        timer = window.setTimeout(flush, 60);
      }
    });
    return () => {
      off?.();
      if (timer !== null) {
        window.clearTimeout(timer);
      }
    };
  }, []);

  useEffect(() => {
    if (!handshake || typeof WebSocket === "undefined") {
      return;
    }
    const ws = new WebSocket(agentWsUrl(handshake, "chat0"));
    wsRef.current = ws;
    ws.onmessage = (event) => {
      try {
        const parsed = JSON.parse(String(event.data)) as Record<string, unknown>;
        const ev = (parsed.event as Record<string, unknown> | undefined) ?? parsed;
        const text =
          typeof ev.delta === "string"
            ? ev.delta
            : typeof ev.text === "string"
              ? ev.text
              : "";
        if (text) {
          setTurns((current) => {
            const last = current[current.length - 1];
            if (last && !last.completed) {
              return [
                ...current.slice(0, -1),
                { ...last, revision: last.revision + 1, answer: last.answer + text },
              ];
            }
            return [...current, { id: `turn-${Date.now()}`, revision: 0, answer: text }];
          });
        }
        if (ev.type === "result" || ev.type === "turn_end" || ev.subtype === "success") {
          setRunning(false);
          setTurns((current) => {
            if (current.length === 0) return current;
            const last = current[current.length - 1];
            return [...current.slice(0, -1), { ...last, completed: true }];
          });
        }
      } catch {
        // ignore malformed frame
      }
    };
    return () => {
      ws.close();
      wsRef.current = null;
    };
  }, [handshake]);

  const send = useCallback(
    (text: string) => {
      const prompt = text.trim();
      if (!prompt) {
        return;
      }
      setTurns((current) => [
        ...current,
        { id: `turn-${Date.now()}`, revision: 0, user: prompt, answer: "", completed: false },
      ]);
      setValue("");
      if (!client) {
        return;
      }
      setRunning(true);
      client
        .agentStart("chat0")
        .catch(() => {})
        .finally(() => {
          client
            .agentSend("chat0", {
              line: JSON.stringify({
                type: "user",
                message: { role: "user", content: prompt },
              }),
            })
            .catch(() => setRunning(false));
        });
    },
    [client],
  );

  const stop = useCallback(() => {
    setRunning(false);
    client?.agentStop("chat0").catch(() => {});
  }, [client]);

  return (
    <ChatWindow
      sessionId={activeSessionId}
      sessions={sessions}
      activeSessionId={activeSessionId}
      runningSessionIds={running ? [activeSessionId] : []}
      sidebarProps={{
        onNewSession: () => {
          const nextId = `session-${Date.now()}`;
          setActiveSessionId(nextId);
          setTurns([]);
        },
        onSelectSession: (id) => setActiveSessionId(id),
        onOpenSettings: () => window.lunac?.openWindow("settings").catch(() => {}),
      }}
      turns={turns}
      value={value}
      onChange={setValue}
      onSend={send}
      onStop={stop}
      running={running}
      preview={<PreviewHost />}
      onClose={() => window.lunac?.closeWindow("chat").catch(() => {})}
    />
  );
}

function PetHost() {
  return <PetConsole />;
}

function PreviewHost() {
  const { client } = useDaemonConnection();
  const [projects, setProjects] = useState<WorkspaceProject[]>([]);

  useEffect(() => {
    if (!client) {
      return;
    }
    let cancelled = false;
    Promise.all([client.coreWorkspace().catch(() => ({ path: "" })), client.sandboxTree().catch(() => ({}))])
      .then(([ws, tree]) => {
        if (cancelled) {
          return;
        }
        const rootPath = ws.path || "工作区";
        const entries = Array.isArray((tree as { entries?: unknown[] }).entries)
          ? ((tree as { entries: Array<{ path?: string; name?: string }> }).entries)
          : [];
        const files = entries
          .map((e) => e.path || e.name || "")
          .filter(Boolean)
          .slice(0, 60);
        setProjects([
          {
            id: rootPath,
            name: rootPath.split(/[\\/]/).filter(Boolean).pop() || "工作区",
            workspace: rootPath,
            sessions: [
              {
                id: "workspace-files",
                title: "当前工作区文件",
                files: files.map((filePath) => ({
                  path: filePath,
                  additions: 0,
                  deletions: 0,
                })),
              },
            ],
          },
        ]);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [client]);

  return <PreviewPanel projects={projects} />;
}

const SEARCH_ENGINES = [
  { id: "google", label: "Google" },
  { id: "bing", label: "Bing" },
  { id: "duckduckgo", label: "DuckDuckGo" },
  { id: "baidu", label: "百度" },
  { id: "perplexity", label: "Perplexity" },
] as const;

function SettingsHost({ onClose }: { onClose?: () => void }) {
  const { client } = useDaemonConnection();
  const [autoStart, setAutoStart] = useState(false);
  const [hotkey, setHotkey] = useState("Alt+Space");
  const [autoUpdate, setAutoUpdate] = useState(true);
  const [searchEngine, setSearchEngine] = useState("google");
  const [packs, setPacks] = useState<Array<{ id: string; name?: string; version?: string }>>([]);
  const [statusNote, setStatusNote] = useState("");

  useEffect(() => {
    if (!client) {
      return;
    }
    let cancelled = false;
    client
      .settingsSnapshot()
      .then((snap) => {
        if (cancelled) return;
        const asObj = snap.autoStart as { enabled?: boolean } | undefined;
        if (typeof asObj?.enabled === "boolean") setAutoStart(asObj.enabled);
        const hkObj = snap.hotkey as { combo?: string } | undefined;
        if (typeof hkObj?.combo === "string" && hkObj.combo) setHotkey(hkObj.combo);
        const upObj = snap.update as { autoCheck?: boolean } | undefined;
        if (typeof upObj?.autoCheck === "boolean") setAutoUpdate(upObj.autoCheck);
        const se = snap.searchEngine;
        if (typeof se === "string" && se) setSearchEngine(se);
      })
      .catch(() => {});
    client
      .getJson<{ packs?: Array<{ id: string; name?: string; version?: string }> }>("/api/ai/packs")
      .then((res) => {
        if (!cancelled && Array.isArray(res.packs)) {
          setPacks(res.packs);
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [client]);

  const toggleAutoStart = () => {
    const next = !autoStart;
    setAutoStart(next);
    client?.postJson("/api/settings/auto-start", { enabled: next }).catch(() => {});
  };

  const saveHotkey = () => {
    const trimmed = hotkey.trim();
    if (!trimmed) return;
    setStatusNote("已保存热键");
    client?.postJson("/api/settings/hotkey", { combo: trimmed }).catch(() => {});
    window.setTimeout(() => setStatusNote(""), 1800);
  };

  const toggleAutoUpdate = () => {
    const next = !autoUpdate;
    setAutoUpdate(next);
    client?.postJson("/api/settings/update", { autoCheck: next }).catch(() => {});
  };

  const selectEngine = (engine: string) => {
    setSearchEngine(engine);
    client?.postJson("/api/settings/search-engine", { engine }).catch(() => {});
  };

  const generalContent = (
    <section className="lunac-settings-pane">
      <header className="lunac-settings-pane__head">
        <h2>常规</h2>
      </header>
      <div className="lunac-settings-pane__body lunac-settings-pane__body--open">
        <div className="lunac-settings-open-row">
          <span className="lunac-settings-row__label">热键设置</span>
          <span className="lunac-settings-row__actions">
            <input
              className="lunac-settings-hotkey-btn"
              aria-label="全局热键"
              value={hotkey}
              onChange={(e) => setHotkey(e.target.value)}
              onBlur={saveHotkey}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  saveHotkey();
                }
              }}
            />
          </span>
        </div>
        <div className="lunac-settings-hint">点按钮后按组合键；Esc 取消。</div>

        <label className="lunac-settings-open-row">
          <span className="lunac-settings-row__label">开机自启</span>
          <span className="lunac-switch" data-checked={autoStart ? "true" : "false"}>
            <input type="checkbox" checked={autoStart} onChange={toggleAutoStart} />
            <span className="lunac-switch__thumb" />
          </span>
        </label>

        <div className="lunac-settings-open-row">
          <span className="lunac-settings-row__label">更新</span>
          <span className="lunac-settings-row__actions">
            <span className="lunac-settings-version">当前版本 2.0.0</span>
            <button type="button" className="lunac-settings-pill-btn" onClick={saveHotkey}>
              检查更新
            </button>
          </span>
        </div>

        <label className="lunac-settings-open-row">
          <span className="lunac-settings-row__label">自动更新</span>
          <span className="lunac-switch" data-checked={autoUpdate ? "true" : "false"}>
            <input type="checkbox" checked={autoUpdate} onChange={toggleAutoUpdate} />
            <span className="lunac-switch__thumb" />
          </span>
        </label>
        <div className="lunac-settings-hint">开启后启动时自动检查并在有新版本时安装重启。</div>
        <div className="lunac-settings-hint">安装包下载到 D:\Lunac\cache\update。</div>

        <div className="lunac-settings-open-row lunac-settings-open-row--spaced">
          <span className="lunac-settings-row__label">数据目录</span>
          <span className="lunac-settings-version">D:\Lunac</span>
        </div>
        <div className="lunac-settings-hint">配置 / 索引缓存 / 使用频次都在这里。</div>
        {statusNote ? <div className="lunac-settings-note">{statusNote}</div> : null}
      </div>
    </section>
  );

  const searchContent = (
    <section className="lunac-settings-pane">
      <header className="lunac-settings-pane__head">
        <h2>搜索</h2>
      </header>
      <div className="lunac-settings-pane__body">
        <div className="lunac-settings-group">
          <div className="lunac-settings-group__title">默认网页搜索引擎</div>
          <div className="lunac-settings-chips" role="radiogroup" aria-label="默认搜索引擎">
            {SEARCH_ENGINES.map((engine) => (
              <button
                key={engine.id}
                type="button"
                role="radio"
                aria-checked={searchEngine === engine.id}
                className="lunac-settings-chip"
                data-active={searchEngine === engine.id ? "true" : "false"}
                onClick={() => selectEngine(engine.id)}
              >
                {engine.label}
              </button>
            ))}
          </div>
        </div>
      </div>
    </section>
  );

  const pluginsContent = (
    <section className="lunac-settings-pane">
      <header className="lunac-settings-pane__head">
        <h2>插件</h2>
      </header>
      <div className="lunac-settings-pane__body">
        <div className="lunac-settings-group">
          <div className="lunac-settings-group__title">内置模块</div>
          {BUILTIN_PLUGINS.filter((p) => p.windowTarget !== "settings").map((plugin) => (
            <div key={plugin.id} className="lunac-settings-row">
              <span className="lunac-settings-row__meta">
                <span className="lunac-settings-row__label">{plugin.title}</span>
                <span className="lunac-settings-row__desc">{plugin.subtitle}</span>
              </span>
              <button
                type="button"
                className="lunac-btn"
                onClick={() => window.lunac?.openWindow(plugin.windowTarget).catch(() => {})}
              >
                打开
              </button>
            </div>
          ))}
        </div>
        <div className="lunac-settings-group">
          <div className="lunac-settings-group__title">已安装能力包（{packs.length}）</div>
          {packs.length === 0 ? (
            <div className="lunac-settings-note">暂无外部能力包，可在「能力市场与插件」中安装。</div>
          ) : (
            packs.map((pack) => (
              <div key={pack.id} className="lunac-settings-row">
                <span className="lunac-settings-row__meta">
                  <span className="lunac-settings-row__label">{pack.name ?? pack.id}</span>
                  <span className="lunac-settings-row__desc">{pack.version ?? "local"}</span>
                </span>
              </div>
            ))
          )}
        </div>
      </div>
    </section>
  );

  return (
    <SettingsWindow
      generalContent={generalContent}
      searchContent={searchContent}
      pluginsContent={pluginsContent}
      onClose={onClose ?? (() => window.lunac?.closeWindow("settings").catch(() => {}))}
    />
  );
}

function PluginHost({ id }: { id: string }) {
  switch (routeWindow(`plugin:${id}`)) {
    case "memo":
      return <MemoWindow />;
    case "ocr":
      return <OcrWindow />;
    case "convert":
      return <ConvertWindow />;
    case "proxy":
      return <ProxyWindow />;
    case "tuning":
      return <TuningWindow />;
    case "market":
      return <MarketWindow />;
    case "music":
      return <MusicWindow />;
    case "preview":
      return <PreviewPanel />;
    default:
      return <PluginConsoleWindow pluginId={id} />;
  }
}

export function WindowRouter({ kind, pluginId }: { kind: string; pluginId?: string }) {
  const route = routeWindow(kind);
  switch (route) {
    case "launcher":
      return <LauncherHost />;
    case "chat":
      return <ChatHost />;
    case "settings":
      return <SettingsHost />;
    case "pet-console":
      return <PetHost />;
    case "preview":
      return <PreviewHost />;
    case "music":
      return <MusicWindow />;
    case "plugin-console":
      return <PluginHost id={pluginId ?? pluginIdOf(kind)} />;
    case "memo":
    case "ocr":
    case "convert":
    case "proxy":
    case "tuning":
    case "market":
      return <PluginHost id={route} />;
    default:
      return <LauncherHost />;
  }
}
