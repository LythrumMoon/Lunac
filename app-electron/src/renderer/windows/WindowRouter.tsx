/**
 * Renderer-side window router: mounts each surface and wires it to the live
 * `lunac-daemon` HTTP/WS client (VP-01). Keeps the benchmark stream hook intact.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { DaemonClient, agentWsUrl } from "../api/daemonClient";
import type { DaemonHandshake } from "../api/types";
import {
  buildUniversalSearchItems,
  type ChangeReviewFile,
  type ChangeReviewLine,
  type UniversalSearchItem,
} from "../components/UniversalSearch";
import { AdvisoryStore } from "../stores/advisoryStore";
import type { ChatSessionMeta } from "../stores/chatStore";
import {
  advisoryFromAgentEvent,
  type AdvisoryInput,
} from "./chat/agentAdvisories";
import { ChatWindow } from "./chat/ChatWindow";
import {
  actionsFromAgentEvent,
  mergeChatActions,
  type ChatTurn,
} from "./chat/ChatStream";
import {
  type InputAttachment,
  type RunMode,
  type ThinkingEffort,
  type TokenUsage,
} from "./chat/ChatInputCard";
import { IDLE_TOKEN_USAGE, tokenUsageFromEvent } from "./chat/tokenUsage";
import { classifyChatError } from "./chat/errorClassification";
import {
  FilePickerModal,
  type FilePickerListing,
} from "./chat/FilePickerModal";
import { SideChatController, SideChatDrawer } from "./chat/SideChatDrawer";
import { LauncherWindow, type LauncherDetailScope } from "./launcher/LauncherWindow";
import {
  buildEmptyQueryResults,
  type LauncherResult,
} from "./launcher/ResultList";
import { PetConsole } from "./pet/PetConsole";
import { MarketWindow } from "./plugins/MarketWindow";
import { MusicWindow } from "./plugins/MusicWindow";
import { MusicQueueWindow } from "./plugins/MusicQueueWindow";
import { PluginConsoleWindow } from "./plugins/PluginConsoleWindow";
import { ProxyWindow } from "./plugins/ProxyWindow";
import { ToolboxWindow } from "./plugins/ToolboxWindow";
import { TuningWindow } from "./plugins/TuningWindow";
import type { ComputerUseDataSource, ComputerUseSession } from "./preview/ComputerUsePanel";
import { PreviewPanel } from "./preview/PreviewPanel";
import { TerminalView } from "./preview/TerminalView";
import type { WorkspaceProject } from "./preview/WorkspaceTree";
import { AiSettingsHost } from "./settings/AiSettingsHost";
import { normalizeModelsSnapshot, type ModelProfile } from "./settings/modelPresets";
import type { PersonaEntry } from "./settings/PersonasPane";
import { SettingsWindow } from "./settings/SettingsWindow";
import { pluginIdOf, routeWindow } from "./windowRoutes";

const BUILTIN_PLUGINS: ReadonlyArray<LauncherResult & { windowTarget: string }> = [
  {
    id: "plugin:chat",
    kind: "plugin",
    title: "AI 助手",
    subtitle: "多会话代码智能体、预览工作区与 AI 设置",
    keywords: ["ai", "chat", "agent", "preview", "diff", "terminal", "助手", "对话", "预览", "终端", "zs"],
    score: 120,
    windowTarget: "chat",
  },
  {
    id: "plugin:pet",
    kind: "plugin",
    title: "桌面宠物",
    subtitle: "Live2D 桌宠控制台与人格同步",
    keywords: ["pet", "live2d", "桌宠", "宠物", "dp", "zhuochong", "zmcw"],
    score: 105,
    windowTarget: "pet-console",
  },
  {
    id: "plugin:music",
    kind: "plugin",
    title: "音乐",
    subtitle: "本地/在线播放器、Spotify 与音频调优 EQ",
    keywords: ["music", "spotify", "tuning", "eq", "audio", "音乐", "播放", "调优", "调频", "音频"],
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
    id: "plugin:toolbox",
    kind: "plugin",
    title: "效率工具箱",
    subtitle: "双轨文字识别 OCR、格式转换与随手便签",
    keywords: ["toolbox", "ocr", "convert", "memo", "note", "工具箱", "识别", "转换", "便签"],
    score: 90,
    iconKey: "plugin:ocr",
    windowTarget: "plugin:toolbox",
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
  const [fileResults, setFileResults] = useState<LauncherResult[]>([]);
  const [recentIds, setRecentIds] = useState<string[]>([]);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [detailedSearch, setDetailedSearch] = useState(false);
  const [detailScope, setDetailScope] = useState<LauncherDetailScope>("all");
  const iconCache = useRef(new Map<string, string | null>());

  const loadRecency = useCallback(() => {
    if (!client) {
      return () => {};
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

  useEffect(() => loadRecency(), [loadRecency]);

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

  useEffect(() => {
    if (!client || !detailedSearch || !query.trim() || detailScope === "apps" || detailScope === "commands") {
      setFileResults([]);
      return;
    }
    let cancelled = false;
    const timer = window.setTimeout(() => {
      client
        .getJson<{
          ok?: boolean;
          items?: Array<{ title?: string; subtitle?: string; path?: string; fileKind?: string }>;
        }>(`/api/core/files?q=${encodeURIComponent(query.trim())}&limit=30`)
        .then((res) => {
          if (cancelled) {
            return;
          }
          setFileResults(
            (res.items ?? [])
              .filter((item) => item.path || item.title)
              .map((item) => ({
                id: `file:${item.path ?? item.title}`,
                kind: "file" as const,
                title: item.title ?? item.path ?? "",
                subtitle: item.subtitle ?? item.path,
                path: item.path,
                keywords: item.fileKind ? [item.fileKind] : [],
                score: 40,
              })),
          );
        })
        .catch(() => {
          if (!cancelled) {
            setFileResults([]);
          }
        });
    }, 80);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [client, detailedSearch, detailScope, query]);

  const results = useMemo<LauncherResult[]>(() => {
    if (query.trim().length === 0) {
      return buildEmptyQueryResults(recentIds, dynamicResults, BUILTIN_PLUGINS);
    }
    let merged: LauncherResult[] = [
      ...BUILTIN_PLUGINS,
      ...dynamicResults,
      ...(detailedSearch ? fileResults : []),
    ];
    if (detailedSearch) {
      if (detailScope === "files") {
        merged = fileResults;
      } else if (detailScope === "apps") {
        merged = [...BUILTIN_PLUGINS, ...dynamicResults.filter((item) => item.kind === "app")];
      } else if (detailScope === "commands") {
        merged = [
          ...BUILTIN_PLUGINS,
          ...dynamicResults.filter((item) => item.kind === "action" || item.kind === "web"),
        ];
      }
    }
    return merged;
  }, [detailScope, detailedSearch, dynamicResults, fileResults, query, recentIds]);

  const handleReadClipboard = useCallback(async () => {
    if (!client) {
      return null;
    }
    try {
      return await client.getJson<{ text?: string; files?: string[]; images?: string[] }>(
        "/api/core/clipboard",
      );
    } catch {
      return null;
    }
  }, [client]);

  const handleLoadIcon = useCallback(
    async (path: string): Promise<string | null> => {
      if (iconCache.current.has(path)) {
        return iconCache.current.get(path) ?? null;
      }
      if (!client) {
        return null;
      }
      try {
        const res = await client.getJson<{ icon?: string | null }>(
          `/api/core/icon?path=${encodeURIComponent(path)}`,
        );
        const icon = res.icon ?? null;
        iconCache.current.set(path, icon);
        return icon;
      } catch {
        iconCache.current.set(path, null);
        return null;
      }
    },
    [client],
  );

  const handleActivate = useCallback(
    (item: LauncherResult) => {
      const recencyId = item.id.startsWith("sys:")
        ? item.path?.startsWith("ms-settings:")
          ? `setting:${item.path}`
          : `action:${item.path ?? item.id.slice(4)}`
        : item.id;
      if (item.id === "fixed:web-search") {
        if (item.path && client) {
          client.coreLaunch(item.path, "web-home").catch(() => {});
        }
        return;
      }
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
        client
          .coreLaunch(item.path, recencyId)
          .then(() => {
            loadRecency();
          })
          .catch(() => {});
      }
    },
    [client, loadRecency],
  );

  const handleReveal = useCallback(
    (item: LauncherResult) => {
      const target = item.path;
      if (!target || !client || /^https?:/i.test(target)) {
        return;
      }
      const slash = Math.max(target.lastIndexOf("\\"), target.lastIndexOf("/"));
      const directory = slash > 0 ? target.slice(0, slash) : target;
      client.coreLaunch(directory).catch(() => {});
    },
    [client],
  );

  const handleSendToAi = useCallback((item: LauncherResult) => {
    const payload = item.path ?? item.title;
    void navigator.clipboard?.writeText(payload).catch(() => {});
    window.lunac?.openWindow("chat").catch(() => {});
  }, []);

  const handleRemoveRecent = useCallback(
    (item: LauncherResult) => {
      setRecentIds((current) =>
        current.filter(
          (entry) =>
            entry !== item.id &&
            (!item.path || (entry !== `app:${item.path}` && entry !== `file:${item.path}`)),
        ),
      );
      client?.postJson("/api/core/recency/remove", { id: item.id }).catch(() => {});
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
      onReadClipboard={handleReadClipboard}
      onLoadIcon={handleLoadIcon}
      onRevealResult={handleReveal}
      onSendToAi={handleSendToAi}
      onRemoveRecent={handleRemoveRecent}
      onDetailedSearchChange={(active, scope) => {
        setDetailedSearch(active);
        setDetailScope(scope);
      }}
      onOpenFile={(filePath) => {
        if (client && filePath) {
          client.coreLaunch(filePath).catch(() => {});
        }
      }}
      onClose={() => window.lunac?.closeWindow("launcher").catch(() => {})}
      settingsOpen={settingsOpen}
      onSettingsOpenChange={setSettingsOpen}
      settingsContent={<SettingsHost onClose={() => setSettingsOpen(false)} />}
    />
  );
}

function parsePersonas(raw: unknown): {
  personas: PersonaEntry[];
  activeAiId: string;
  activePetId: string;
} {
  const record =
    raw && typeof raw === "object" && !Array.isArray(raw)
      ? (raw as Record<string, unknown>)
      : {};
  const source = Array.isArray(record.personas) ? record.personas : [];
  const personas: PersonaEntry[] = [];
  for (const item of source) {
    if (!item || typeof item !== "object") {
      continue;
    }
    const entry = item as Record<string, unknown>;
    const id = typeof entry.id === "string" ? entry.id : "";
    if (!id || personas.some((persona) => persona.id === id)) {
      continue;
    }
    const scope =
      entry.scope === "pet" || entry.scope === "both" ? entry.scope : "ai";
    personas.push({
      id,
      name: typeof entry.name === "string" && entry.name ? entry.name : id,
      scope,
      prompt: typeof entry.prompt === "string" ? entry.prompt : "",
      role: typeof entry.role === "string" ? entry.role : "",
      builtin: Boolean(entry.builtin),
    });
  }
  return {
    personas,
    activeAiId: typeof record.activeAiId === "string" ? record.activeAiId : "",
    activePetId: typeof record.activePetId === "string" ? record.activePetId : "",
  };
}

function ChatHost() {
  const { handshake, client } = useDaemonConnection();
  const [sessions, setSessions] = useState<ChatSessionMeta[]>([]);
  const [activeSessionId, setActiveSessionId] = useState<string>("main");
  const [turns, setTurns] = useState<ChatTurn[]>([]);
  const [value, setValue] = useState("");
  const [running, setRunning] = useState(false);
  const wsRef = useRef<WebSocket | null>(null);
  const [advisoryStore] = useState(
    () =>
      new AdvisoryStore({
        load: (key) =>
          typeof localStorage === "undefined" ? null : localStorage.getItem(key),
        save: (key, item) => {
          if (typeof localStorage !== "undefined") {
            localStorage.setItem(key, JSON.stringify(item));
          }
        },
      }),
  );
  const [aiSettingsOpen, setAiSettingsOpen] = useState(false);
  const [filePickerOpen, setFilePickerOpen] = useState(false);
  const [projectPickerOpen, setProjectPickerOpen] = useState(false);
  const [workspacePath, setWorkspacePath] = useState("");
  const [pinned, setPinned] = useState(false);
  const [tokenUsage, setTokenUsage] = useState<TokenUsage>(IDLE_TOKEN_USAGE);
  const [attachments, setAttachments] = useState<InputAttachment[]>([]);
  const [personas, setPersonas] = useState<PersonaEntry[]>([]);
  const [models, setModels] = useState<ModelProfile[]>([]);
  const [activePersonaId, setActivePersonaId] = useState("");
  const [activePetId, setActivePetId] = useState("");
  const [activeModelId, setActiveModelId] = useState("");
  const [thinkingEffort, setThinkingEffort] = useState<ThinkingEffort>("medium");
  const [runMode, setRunMode] = useState<RunMode>("allowlist");
  const [sideChatOpen, setSideChatOpen] = useState(false);

  // The side-question session owns its own controller/transcript; it only ever
  // reads a snapshot of the main turns and never writes back into them.
  const turnsRef = useRef(turns);
  turnsRef.current = turns;
  const sideControllerRef = useRef<SideChatController | null>(null);
  if (sideControllerRef.current === null) {
    sideControllerRef.current = new SideChatController({
      contextSnapshot: () => ({
        messages: turnsRef.current
          .filter((turn) => typeof turn.user === "string" && turn.user.trim().length > 0)
          .map((turn) => ({ role: "user", content: turn.user as string })),
      }),
    });
  }
  const sideController = sideControllerRef.current;

  const searchItems = useMemo(
    () =>
      buildUniversalSearchItems({
        sessions: sessions.map((session) => ({
          id: session.id,
          title: session.title,
          workspace: session.workspace,
        })),
      }),
    [sessions],
  );

  const activeModifiedFiles = useMemo(
    () => sessions.find((session) => session.id === activeSessionId)?.modifiedFiles ?? [],
    [sessions, activeSessionId],
  );

  const onSearchSelect = useCallback((item: UniversalSearchItem) => {
    if (item.source === "session" && item.sessionId) {
      setActiveSessionId(item.sessionId);
    }
  }, []);

  useEffect(() => {
    const bridge = window.lunac;
    if (!bridge?.isWindowPinned) {
      return;
    }
    let active = true;
    bridge
      .isWindowPinned(bridge.windowKind ?? "chat")
      .then((value) => {
        if (active) {
          setPinned(Boolean(value));
        }
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, []);

  const togglePinned = useCallback(() => {
    const bridge = window.lunac;
    const kind = bridge?.windowKind ?? "chat";
    const request = bridge?.togglePinWindow?.(kind);
    if (request) {
      request.then((next) => setPinned(Boolean(next))).catch(() => {});
    } else {
      setPinned((current) => !current);
    }
  }, []);

  const startNewSession = useCallback(() => {
    setActiveSessionId(`session-${Date.now()}`);
    setTurns([]);
    setTokenUsage(IDLE_TOKEN_USAGE);
  }, []);

  const openAiSettings = useCallback(() => setAiSettingsOpen(true), []);

  const pushAdvisory = useCallback(
    (input: AdvisoryInput) => advisoryStore.push(input),
    [advisoryStore],
  );

  const pushClassifiedError = useCallback(
    (title: string, raw: unknown) => {
      const classified = classifyChatError(raw instanceof Error ? raw.message : String(raw));
      pushAdvisory({
        id: `chat:${title}`,
        categoryKey: `chat:${title}`,
        severity: "warning",
        title,
        detail: classified.explanation,
        suggestion: classified.suggestion,
        technicalDetails: classified.technical,
      });
    },
    [pushAdvisory],
  );

  const saveChatSetting = useCallback(
    (patch: Record<string, unknown>, title: string) => {
      client
        ?.postJson("/api/ai/chat-settings", patch)
        .then(() => {
          pushAdvisory({
            id: `settings:${title}`,
            categoryKey: `settings:${title}`,
            severity: "info",
            title: `${title}已保存`,
            detail: "新一轮对话会使用最新设置。",
          });
        })
        .catch((error) => pushClassifiedError(`${title}未保存`, error));
    },
    [client, pushAdvisory, pushClassifiedError],
  );

  const saveModelSetting = useCallback(
    (patch: Record<string, unknown>, title: string) => {
      client
        ?.postJson("/api/ai/models", patch)
        .then(() => {
          pushAdvisory({
            id: `settings:${title}`,
            categoryKey: `settings:${title}`,
            severity: "info",
            title: `${title}已保存`,
            detail: "下一次启动 agent 时会带上最新配置。",
          });
        })
        .catch((error) => pushClassifiedError(`${title}未保存`, error));
    },
    [client, pushAdvisory, pushClassifiedError],
  );

  const reloadModels = useCallback(async () => {
    if (!client) {
      return;
    }
    const response = await client.getJson<{ models?: unknown; config?: unknown }>("/api/ai/models");
    const snapshot = normalizeModelsSnapshot(response.models ?? response.config);
    setModels(snapshot.savedModels);
    setActiveModelId(snapshot.activeModelId);
  }, [client]);

  const persistModels = useCallback(
    async (next: ModelProfile[], activeId: string) => {
      // Optimistic: the list and composer update before the round-trip so the
      // save never looks like a no-op.
      setModels(next);
      setActiveModelId(activeId);
      if (!client) {
        return;
      }
      try {
        const response = await client.postJson<{ models?: unknown }>("/api/ai/models", {
          savedModels: next,
          activeModelId: activeId,
        });
        const snapshot = normalizeModelsSnapshot(
          response.models ?? { savedModels: next, activeModelId: activeId },
        );
        setModels(snapshot.savedModels);
        setActiveModelId(snapshot.activeModelId);
        pushAdvisory({
          id: "settings:model",
          categoryKey: "settings:model",
          severity: "info",
          title: "模型已保存",
          detail: "模型列表与输入框已同步，下一回合生效。",
        });
      } catch (error) {
        pushClassifiedError("模型未保存", error);
        await reloadModels().catch(() => undefined);
      }
    },
    [client, pushAdvisory, pushClassifiedError, reloadModels],
  );

  const reloadPersonas = useCallback(async () => {
    if (!client) {
      return;
    }
    const response = await client.aiPersonas();
    const snapshot = parsePersonas(response.personas);
    setPersonas(snapshot.personas);
    setActivePersonaId(snapshot.activeAiId);
    setActivePetId(snapshot.activePetId);
  }, [client]);

  const persistPersonas = useCallback(
    async (next: PersonaEntry[], activeAiId: string) => {
      setPersonas(next);
      if (activeAiId) {
        setActivePersonaId(activeAiId);
      }
      if (!client) {
        return;
      }
      try {
        const response = await client.postJson<{ personas?: unknown }>("/api/ai/personas", {
          personas: next.map((persona) => ({
            id: persona.id,
            name: persona.name,
            scope: persona.scope,
            role: persona.role ?? "",
            prompt: persona.prompt,
          })),
          ...(activeAiId ? { activeAiId } : {}),
        });
        const snapshot = parsePersonas(response.personas);
        setPersonas(snapshot.personas);
        setActivePersonaId(snapshot.activeAiId);
        setActivePetId(snapshot.activePetId);
        pushAdvisory({
          id: "settings:persona",
          categoryKey: "settings:persona",
          severity: "info",
          title: "人格已保存",
          detail: "下一次启动 agent 时会加载新人格。",
        });
      } catch (error) {
        pushClassifiedError("人格未保存", error);
        await reloadPersonas().catch(() => undefined);
      }
    },
    [client, pushAdvisory, pushClassifiedError, reloadPersonas],
  );

  const activatePersona = useCallback(
    async (scope: "ai" | "pet", id: string) => {
      if (scope === "ai") {
        setActivePersonaId(id);
      } else {
        setActivePetId(id);
      }
      if (!client) {
        return;
      }
      try {
        const response = await client.postJson<{ personas?: unknown }>(
          "/api/ai/personas/activate",
          { scope, id },
        );
        const snapshot = parsePersonas(response.personas);
        setPersonas(snapshot.personas);
        setActivePersonaId(snapshot.activeAiId);
        setActivePetId(snapshot.activePetId);
        pushAdvisory({
          id: "settings:persona",
          categoryKey: "settings:persona",
          severity: "info",
          title: "人格已切换",
          detail: "下一次启动 agent 时会加载新人格。",
        });
      } catch (error) {
        pushClassifiedError("人格未保存", error);
        await reloadPersonas().catch(() => undefined);
      }
    },
    [client, pushAdvisory, pushClassifiedError, reloadPersonas],
  );

  const handlePersona = useCallback(
    (id: string) => {
      void activatePersona("ai", id);
    },
    [activatePersona],
  );

  const handleModel = useCallback(
    (id: string) => {
      void persistModels(models, id);
    },
    [persistModels, models],
  );

  const handleEffort = useCallback(
    (effort: ThinkingEffort) => {
      setThinkingEffort(effort);
      saveModelSetting({ thinkingEffort: effort }, "思考力度");
    },
    [saveModelSetting],
  );

  const handleRunMode = useCallback(
    (mode: RunMode) => {
      setRunMode(mode);
      saveChatSetting({ runMode: mode }, "审批方式");
    },
    [saveChatSetting],
  );

  const loadPickerEntries = useCallback(
    async (path: string): Promise<FilePickerListing> => {
      if (!client) {
        return { path, entries: [], quick: [] };
      }
      const res = await client.getJson<{
        ok?: boolean;
        path?: string;
        parent?: string | null;
        entries?: Array<{ name?: string; path?: string; isDir?: boolean; size?: number }>;
        quick?: Array<{ label?: string; path?: string }>;
      }>(`/api/core/fs/list?path=${encodeURIComponent(path)}`);
      return {
        path: res.path ?? path,
        parent: res.parent ?? null,
        entries: (res.entries ?? [])
          .filter((entry) => typeof entry.path === "string")
          .map((entry) => ({
            name: entry.name ?? entry.path!,
            path: entry.path!,
            isDir: Boolean(entry.isDir),
            size: typeof entry.size === "number" ? entry.size : undefined,
          })),
        quick: (res.quick ?? [])
          .filter((entry) => typeof entry.path === "string")
          .map((entry) => ({ label: entry.label ?? entry.path!, path: entry.path! })),
      };
    },
    [client],
  );

  const bindProject = useCallback(
    (path: string) => {
      const target = path.trim();
      if (!target) {
        return;
      }
      setWorkspacePath(target);
      if (!client) {
        return;
      }
      client
        .postJson("/api/sandbox/workspace", { path: target })
        .then(() => {
          pushAdvisory({
            id: "workspace:project",
            categoryKey: "workspace:project",
            severity: "info",
            title: "已添加项目",
            detail: `${target} 已绑定为当前会话工作区。`,
          });
        })
        .catch((error) => pushClassifiedError("添加项目失败", error));
    },
    [client, pushAdvisory, pushClassifiedError],
  );

  useEffect(() => {
    if (!client) {
      return;
    }
    let cancelled = false;
    Promise.all([
      client.aiSettings().catch(() => ({} as Record<string, unknown>)),
      client.coreWorkspace().catch(() => ({ path: "" })),
    ])
      .then(([snapshot, workspace]) => {
        if (cancelled) {
          return;
        }
        setWorkspacePath(typeof workspace.path === "string" ? workspace.path : "");
        const modelSnapshot = normalizeModelsSnapshot(snapshot.models);
        setModels(modelSnapshot.savedModels);
        setActiveModelId(modelSnapshot.activeModelId);
        const personaSnapshot = parsePersonas(snapshot.personas);
        setPersonas(personaSnapshot.personas);
        setActivePersonaId(personaSnapshot.activeAiId);
        setActivePetId(personaSnapshot.activePetId);
        const chat = (snapshot.chat ?? {}) as Record<string, unknown>;
        setRunMode(chat.runMode === "manual" || chat.runMode === "auto" ? chat.runMode : "allowlist");
        const effort = modelSnapshot.thinkingEffort.toLowerCase();
        setThinkingEffort(
          effort === "off" || effort === "low" || effort === "high" ? effort : "medium",
        );
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [client]);

  useEffect(() => {
    const refresh = () => {
      client?.postJson("/api/agent/chat0/network-refresh").catch(() => {});
    };
    const off = window.lunac?.onWindowVisibility?.((payload) => {
      if (payload.kind === "chat" && !payload.visible) {
        refresh();
      }
    });
    return () => {
      off?.();
      // Destroyed/hidden AI surface: let the agent rebuild HTTP clients and
      // re-resolve DNS on its next request instead of restarting all of Lunac.
      refresh();
    };
  }, [client]);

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
        setTokenUsage((current) => tokenUsageFromEvent(ev, current));
        const advisory = advisoryFromAgentEvent(ev);
        if (advisory) {
          advisoryStore.push(advisory);
        }
        const actions = actionsFromAgentEvent(ev);
        if (actions.length > 0) {
          setTurns((current) => {
            const last = current[current.length - 1];
            if (!last) {
              return current;
            }
            return [
              ...current.slice(0, -1),
              {
                ...last,
                revision: last.revision + 1,
                actions: mergeChatActions(last.actions, actions),
              },
            ];
          });
        }
        if (ev.type === "result" || ev.type === "turn_end" || ev.subtype === "success") {
          setRunning(false);
          const failed =
            ev.type === "result" && ev.subtype !== "success" && ev.subtype !== "paused";
          const classified = failed
            ? classifyChatError(
                typeof ev.result === "string" && ev.result.trim()
                  ? ev.result
                  : "请求未完成",
              )
            : undefined;
          setTurns((current) => {
            if (current.length === 0) return current;
            const last = current[current.length - 1];
            return [
              ...current.slice(0, -1),
              { ...last, completed: true, error: classified ?? last.error },
            ];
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

  const retryLast = useCallback(() => {
    const last = [...turns].reverse().find((turn) => turn.user);
    if (last?.user) {
      send(last.user);
    }
  }, [turns, send]);

  useEffect(() => {
    sideController.setSender((text) => {
      if (!client) {
        return false;
      }
      client
        .agentStart("side")
        .catch(() => {})
        .finally(() => {
          client
            .agentSend("side", {
              line: JSON.stringify({
                type: "user",
                message: { role: "user", content: text },
              }),
            })
            .catch(() => sideController.finish("（侧对话发送失败）"));
        });
      return true;
    });
    return () => sideController.setSender(null);
  }, [client, sideController]);

  useEffect(() => {
    if (!sideChatOpen || !handshake || typeof WebSocket === "undefined") {
      return;
    }
    // The side slot has its own socket and transcript: main chat events never
    // flow through here and side events never touch `turns`.
    const ws = new WebSocket(agentWsUrl(handshake, "side"));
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
          sideController.receiveDelta(text);
        }
        if (ev.type === "result" || ev.type === "turn_end" || ev.subtype === "success") {
          sideController.finish(typeof ev.result === "string" ? ev.result : undefined);
        }
      } catch {
        // ignore malformed frame
      }
    };
    return () => {
      ws.onmessage = null;
      ws.close();
    };
  }, [handshake, sideChatOpen, sideController]);

  useEffect(() => () => sideController.dispose(), [sideController]);

  return (
    <>
      <ChatWindow
        sessionId={activeSessionId}
        sessions={sessions}
        activeSessionId={activeSessionId}
        runningSessionIds={running ? [activeSessionId] : []}
        sidebarProps={{
          onNewSession: startNewSession,
          onSelectSession: (id) => setActiveSessionId(id),
          onOpenSettings: openAiSettings,
        }}
        turns={turns}
        value={value}
        onChange={setValue}
        onSend={send}
        onStop={stop}
        running={running}
        inputProps={{
          attachments,
          onAddAttachment: () => setFilePickerOpen(true),
          onRemoveAttachment: (id) =>
            setAttachments((current) =>
              current.filter((attachment) => (attachment.id ?? attachment.path) !== id),
            ),
          personas,
          activePersonaId,
          onSelectPersona: handlePersona,
          models,
          activeModelId,
          onSelectModel: handleModel,
          thinkingEffort,
          onThinkingEffortChange: handleEffort,
          runMode,
          onRunModeChange: handleRunMode,
          tokenUsage,
        }}
        searchItems={searchItems}
        onSearchSelect={onSearchSelect}
        advisoryStore={advisoryStore}
        onRetryError={retryLast}
        pinned={pinned}
        onTogglePin={togglePinned}
        onAddProject={() => setProjectPickerOpen(true)}
        sideChatOpen={sideChatOpen}
        onOpenSideChat={() => setSideChatOpen((open) => !open)}
        preview={
          <PreviewHost
            modifiedFiles={activeModifiedFiles}
            projectRoot={workspacePath}
            loadDirectory={(path) => loadPickerEntries(path).then((listing) => listing.entries)}
            onNewSession={startNewSession}
            onOpenSettings={openAiSettings}
            onSelectSession={(id) => setActiveSessionId(id)}
          />
        }
        sideChat={
          sideChatOpen ? (
            <SideChatDrawer
              controller={sideController}
              onClose={() => setSideChatOpen(false)}
              onStop={() => client?.agentStop("side").catch(() => {})}
              onSync={() => sideController.syncContextNow()}
              onQuoteToMain={(text) =>
                setValue((current) => (current ? `${current}\n${text}` : text))
              }
            />
          ) : null
        }
        settingsView={
          aiSettingsOpen ? (
            <AiSettingsHost
              client={client}
              onClose={() => setAiSettingsOpen(false)}
              models={models}
              activeModelId={activeModelId}
              onPersistModels={persistModels}
              personas={personas}
              activePersonaId={activePersonaId}
              activePetId={activePetId}
              onPersistPersonas={persistPersonas}
              onActivatePersona={activatePersona}
            />
          ) : null
        }
        onClose={() => window.lunac?.closeWindow("chat").catch(() => {})}
      />

      <FilePickerModal
        open={projectPickerOpen}
        title="添加项目"
        initialPath={workspacePath}
        quickPaths={workspacePath ? [{ label: "当前工作区", path: workspacePath }] : []}
        loadEntries={loadPickerEntries}
        multiSelect={false}
        allowFolders
        directoryMode
        onClose={() => setProjectPickerOpen(false)}
        onAttach={(entries) => {
          const target = entries.find((entry) => entry.isDir) ?? entries[0];
          if (target) {
            bindProject(target.path);
          }
        }}
      />

      <FilePickerModal
        open={filePickerOpen}
        initialPath={workspacePath}
        quickPaths={workspacePath ? [{ label: "工作区", path: workspacePath }] : []}
        loadEntries={loadPickerEntries}
        onClose={() => setFilePickerOpen(false)}
        onAttach={(entries) =>
          setAttachments((current) => {
            const seen = new Set(current.map((item) => item.path.toLowerCase()));
            const next = [...current];
            for (const entry of entries) {
              const key = entry.path.toLowerCase();
              if (seen.has(key)) {
                continue;
              }
              seen.add(key);
              next.push({ id: entry.path, path: entry.path, name: entry.name });
            }
            return next;
          })
        }
      />
    </>
  );
}

function PetHost() {
  return <PetConsole />;
}

interface PreviewHostProps {
  modifiedFiles?: readonly string[];
  projectRoot?: string;
  loadDirectory?: (path: string) => Promise<Array<{ name: string; path: string; isDir: boolean }>>;
  onNewSession?: () => void;
  onOpenSettings?: () => void;
  onSelectSession?: (sessionId: string) => void;
}

function PreviewHost({
  modifiedFiles = [],
  projectRoot = "",
  loadDirectory,
  onNewSession,
  onOpenSettings,
  onSelectSession,
}: PreviewHostProps) {
  const { handshake, client } = useDaemonConnection();
  const [projects, setProjects] = useState<WorkspaceProject[]>([]);
  const [hunks, setHunks] = useState<ChangeReviewFile[]>([]);

  const computerUse = useMemo<ComputerUseDataSource | undefined>(() => {
    if (!client) {
      return undefined;
    }
    return {
      list: async () => {
        const response = await client.getJson<{
          ok?: boolean;
          sessions?: ComputerUseSession[];
        }>("/api/computer-use/list");
        return (response.sessions ?? []).filter(
          (session): session is ComputerUseSession =>
            typeof session === "object" &&
            session !== null &&
            typeof (session as { sessionId?: unknown }).sessionId === "string",
        );
      },
      frame: (sessionId) =>
        client.getJson<ComputerUseSession>(
          `/api/computer-use/frame?session=${encodeURIComponent(sessionId)}`,
        ),
      control: (sessionId, action) =>
        client.postJson("/api/computer-use/control", { session: sessionId, ...action }),
      readImage: async (path) => {
        const preview = await window.lunac?.readFilePreview?.(path);
        return preview?.kind === "image" ? preview.content : null;
      },
    };
  }, [client]);

  useEffect(() => {
    if (!client || modifiedFiles.length === 0) {
      setHunks([]);
      return;
    }
    let cancelled = false;
    const paths = modifiedFiles.slice(0, 24);
    Promise.all(
      paths.map(async (path) => {
        try {
          const diff = await client.getJson<{
            ok?: boolean;
            lines?: Array<{
              kind?: string;
              text?: string;
              old_line?: number | null;
              new_line?: number | null;
            }>;
          }>(`/api/review/diff?session=&path=${encodeURIComponent(path)}`);
          if (!diff?.ok || !Array.isArray(diff.lines)) {
            return null;
          }
          const lines: ChangeReviewLine[] = diff.lines.map((line) => ({
            kind: line.kind,
            text: line.text,
            oldLine: line.old_line ?? undefined,
            newLine: line.new_line ?? undefined,
          }));
          return { path, lines } satisfies ChangeReviewFile;
        } catch {
          return null;
        }
      }),
    ).then((entries) => {
      if (!cancelled) {
        setHunks(
          entries.filter(
            (entry): entry is { path: string; lines: ChangeReviewLine[] } => entry !== null,
          ),
        );
      }
    });
    return () => {
      cancelled = true;
    };
  }, [client, modifiedFiles]);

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
  }, [client, projectRoot]);

  return (
    <PreviewPanel
      projects={projects}
      projectRoot={projectRoot}
      loadDirectory={loadDirectory}
      searchHunks={hunks}
      onOpenSession={onSelectSession}
      onNewSession={onNewSession}
      onOpenSettings={onOpenSettings}
      computerUse={computerUse}
      renderTerminal={
        handshake
          ? (visible, terminalId) => (
              <TerminalView
                sessionId={terminalId}
                handshake={handshake}
                visible={visible}
                className="lunac-preview-terminal__xterm"
              />
            )
          : undefined
      }
    />
  );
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

  const [recordingHotkey, setRecordingHotkey] = useState(false);
  const [liveHotkeyPreview, setLiveHotkeyPreview] = useState("");
  const [dataDir, setDataDir] = useState<string>("");

  useEffect(() => {
    const getDataDir = (window.lunac as { getDataDir?: () => Promise<string> } | undefined)
      ?.getDataDir;
    if (getDataDir) {
      getDataDir()
        .then((dir) => {
          if (dir) setDataDir(dir);
        })
        .catch(() => {});
    }
  }, []);

  const toggleAutoStart = () => {
    const next = !autoStart;
    setAutoStart(next);
    client?.postJson("/api/settings/auto-start", { enabled: next }).catch(() => {});
  };

  const commitHotkey = useCallback(
    (combo: string) => {
      const trimmed = combo.trim();
      if (!trimmed) return;
      setHotkey(trimmed);
      setRecordingHotkey(false);
      setLiveHotkeyPreview("");
      setStatusNote(`已保存热键 ${trimmed}`);
      client?.postJson("/api/settings/hotkey", { combo: trimmed }).catch(() => {});
      const reg = (window.lunac as { registerHotkey?: (c: string) => Promise<boolean> } | undefined)
        ?.registerHotkey;
      if (reg) {
        void reg(trimmed);
      }
      window.setTimeout(() => setStatusNote(""), 1800);
    },
    [client],
  );

  useEffect(() => {
    if (!recordingHotkey) {
      return;
    }
    const formatKey = (e: KeyboardEvent): { mods: string[]; key: string } => {
      const mods: string[] = [];
      if (e.ctrlKey) mods.push("Ctrl");
      if (e.altKey) mods.push("Alt");
      if (e.shiftKey) mods.push("Shift");
      if (e.metaKey) mods.push("Super");
      let key = "";
      if (!["Control", "Alt", "Shift", "Meta"].includes(e.key)) {
        if (e.key === " ") key = "Space";
        else if (e.key.length === 1) key = e.key.toUpperCase();
        else key = e.key;
      }
      return { mods, key };
    };
    const onKeyDown = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();
      if (e.key === "Escape") {
        setRecordingHotkey(false);
        setLiveHotkeyPreview("");
        return;
      }
      const { mods, key } = formatKey(e);
      if (key) {
        const combo = [...mods, key].join("+");
        commitHotkey(combo);
      } else if (mods.length > 0) {
        setLiveHotkeyPreview(`${mods.join("+")}+...`);
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [recordingHotkey, commitHotkey]);

  const checkUpdate = () => {
    setStatusNote("已是最新版本 2.0.0");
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
            <button
              type="button"
              className="lunac-settings-hotkey-btn"
              data-recording={recordingHotkey ? "true" : "false"}
              aria-label="全局热键"
              onClick={() => {
                setRecordingHotkey((prev) => !prev);
                setLiveHotkeyPreview("");
              }}
            >
              {recordingHotkey ? liveHotkeyPreview || "请按组合键..." : hotkey}
            </button>
          </span>
        </div>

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
            <button type="button" className="lunac-settings-pill-btn" onClick={checkUpdate}>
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

        <div className="lunac-settings-open-row lunac-settings-open-row--spaced">
          <span className="lunac-settings-row__label">数据目录</span>
          <span className="lunac-settings-version">{dataDir || "当前安装目录"}</span>
        </div>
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
          <div className="lunac-settings-group__title">能力市场与已安装能力包（{packs.length}）</div>
          <div className="lunac-settings-row">
            <span className="lunac-settings-row__meta">
              <span className="lunac-settings-row__label">能力市场</span>
              <span className="lunac-settings-row__desc">镜像竞速安装插件、技能包与外部依赖</span>
            </span>
            <button
              type="button"
              className="lunac-btn"
              onClick={() => window.lunac?.openWindow("plugin:market").catch(() => {})}
            >
              打开市场
            </button>
          </div>
          {packs.length === 0 ? (
            <div className="lunac-settings-note">暂无外部能力包。</div>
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
  if (id === "toolbox") {
    return <ToolboxWindow initialTab="ocr" />;
  }
  switch (routeWindow(`plugin:${id}`)) {
    case "memo":
      return <ToolboxWindow initialTab="memo" />;
    case "ocr":
      return <ToolboxWindow initialTab="ocr" />;
    case "convert":
      return <ToolboxWindow initialTab="convert" />;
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
    case "music-queue":
      return <MusicQueueWindow />;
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
