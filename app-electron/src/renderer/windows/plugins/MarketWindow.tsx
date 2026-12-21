/**
 * Plugin market / resource hub window (EM-21): merged builtin + installed +
 * index rows, mirror-racing registry editor, install progress over the
 * `/ws/market` stream, and Resource Hub source import / delete.
 */

import { useEffect, useMemo, useRef, useState } from "react";

import { daemonGetJson, daemonPostJson } from "../../api/daemonBridge";
import {
  MarketDownloadRing,
  percentText,
  useMarketInstallProgress,
} from "../../components/MarketDownloadRing";

// One implementation of the byte / percentage formatting lives in
// `MarketDownloadRing`; re-exported here for existing call sites and tests.
export { formatByteSize, percentText } from "../../components/MarketDownloadRing";

export type MarketTab = "plugins" | "sources";
export type MarketFilter = "all" | "installed" | "available";

export interface MarketIndexEntry {
  id: string;
  name?: string;
  description?: string;
  version?: string;
  url: string;
  sha256?: string;
  icon?: string;
  homepage?: string;
  keywords?: string[];
}

export interface InstalledPlugin {
  id: string;
  name?: string;
  description?: string;
  version?: string;
  icon?: string;
  dir?: string;
  valid?: boolean;
  error?: string;
  deps?: number;
  permissions?: string[];
  hasSidecar?: boolean;
  enabled?: boolean;
}

export interface BuiltinPlugin {
  id: string;
  name: string;
  description?: string;
}

export interface MarketRow {
  id: string;
  name: string;
  description: string;
  icon: string;
  version: string;
  url: string;
  sha256: string;
  builtin: boolean;
  installed: boolean;
  valid: boolean;
  error: string;
  deps: number;
  permissions: string[];
  hasSidecar: boolean;
  enabled: boolean;
  update: boolean;
}

export interface MarketProgress {
  active: boolean;
  kind: string;
  id: string;
  phase: string;
  downloaded: number;
  total: number;
  paused: boolean;
  resumable?: boolean;
  index?: number;
  count?: number;
  message?: string;
  error?: string;
}

export interface PendingDownload {
  url: string;
  id?: string;
  downloaded: number;
  total?: number;
}

export interface MarketRegistry {
  indexUrl: string;
  mirrorPrefixes: string[];
  builtinPrefixes: boolean;
  jsdelivrFallback: boolean;
}

export interface ResourceSource {
  manifest: {
    id: string;
    name: string;
    version?: string;
    engine?: string;
  };
  warnings?: string[];
  installedAt?: number;
  rule?: unknown;
  script?: string;
}

export function mergeMarketRows(
  index: MarketIndexEntry[],
  installed: InstalledPlugin[],
  builtin: BuiltinPlugin[] = [],
): MarketRow[] {
  const rows: MarketRow[] = builtin.map((item) => ({
    id: item.id,
    name: item.name,
    description: item.description ?? "",
    icon: "",
    version: "",
    url: "",
    sha256: "",
    builtin: true,
    installed: true,
    valid: true,
    error: "",
    deps: 0,
    permissions: [],
    hasSidecar: false,
    enabled: true,
    update: false,
  }));
  const seen = new Set(rows.map((row) => row.id));
  const indexById = new Map(index.map((entry) => [entry.id, entry]));

  for (const plugin of installed) {
    if (seen.has(plugin.id)) {
      continue;
    }
    seen.add(plugin.id);
    const entry = indexById.get(plugin.id);
    const update =
      entry !== undefined &&
      (plugin.version === undefined ||
        plugin.version === "" ||
        entry.version === undefined ||
        entry.version === "" ||
        entry.version !== plugin.version);
    rows.push({
      id: plugin.id,
      name: plugin.name || plugin.id,
      description: plugin.description ?? "",
      icon: plugin.icon ?? "",
      version: plugin.version ?? "",
      url: update && entry ? entry.url : "",
      sha256: update && entry ? entry.sha256 ?? "" : "",
      builtin: false,
      installed: true,
      valid: plugin.valid ?? true,
      error: plugin.error ?? "",
      deps: plugin.deps ?? 0,
      permissions: plugin.permissions ?? [],
      hasSidecar: plugin.hasSidecar ?? false,
      enabled: plugin.enabled ?? true,
      update,
    });
  }

  for (const entry of index) {
    if (seen.has(entry.id)) {
      continue;
    }
    seen.add(entry.id);
    rows.push({
      id: entry.id,
      name: entry.name || entry.id,
      description: entry.description ?? "",
      icon: entry.icon ?? "",
      version: entry.version ?? "",
      url: entry.url,
      sha256: entry.sha256 ?? "",
      builtin: false,
      installed: false,
      valid: true,
      error: "",
      deps: 0,
      permissions: [],
      hasSidecar: false,
      enabled: true,
      update: false,
    });
  }
  return rows;
}

/**
 * Builtin runtime entries (`ocr`, `pet`) already ship with Lunac and are
 * installed from inside their own windows, so the external plugin market hides
 * them: the market lists only genuinely optional external plugins
 * (`reading`, `llama`, `convert`, …). `mergeMarketRows` stays untouched so the
 * merge contract keeps its unit tests.
 */
export const HIDDEN_MARKET_IDS: ReadonlyArray<string> = ["ocr", "pet"];

export function isHiddenMarketRow(row: { id: string }): boolean {
  return HIDDEN_MARKET_IDS.includes(row.id);
}

export function progressTitle(progress: MarketProgress): string {
  if (progress.phase === "extract") {
    return "解压";
  }
  if (progress.kind === "deps") {
    return (progress.index ?? 0) > 0
      ? `依赖 ${progress.index}/${progress.count}`
      : "依赖";
  }
  return "插件包";
}

/**
 * 安装失败的收口：后端已经给的是中文短句就原样用；万一漏过来一段英文报错栈
 * （`error sending request for url (…)`、`dns error` 之类），也收敛成一句人话
 * 而不是把整段栈甩到列表里（forbidden.md §禁用 6 #59）。
 */
export function friendlyInstallError(raw: string): string {
  const text = raw.trim();
  if (!text) {
    return "下载失败，请重试";
  }
  const lowered = text.toLowerCase();
  const network = [
    "error sending request",
    "dns error",
    "failed to lookup address",
    "connection refused",
    "connection reset",
    "connection closed",
    "timed out",
    "timeout",
    "tcp connect",
    "tls handshake",
    "invalid peer certificate",
    "broken pipe",
    "unexpected eof",
    "network is unreachable",
  ];
  if (network.some((needle) => lowered.includes(needle))) {
    return "网络请求失败，请检查代理或镜像源后重试";
  }
  const status = /HTTP\s+(\d{3})/.exec(text);
  if (status) {
    const code = Number(status[1]);
    if (code === 403 || code === 404 || code === 410) {
      return "下载地址已失效（文件不存在或没有访问权限）";
    }
    if (code === 429) {
      return "请求过于频繁（镜像源限流），请稍后重试";
    }
    if (code >= 500) {
      return "下载服务暂时不可用，请稍后重试";
    }
    return `下载失败（服务返回 ${code}），请稍后重试`;
  }
  if (/[\u4e00-\u9fff]/.test(text)) {
    return text;
  }
  return "下载失败，请检查网络、代理或镜像源后重试";
}

export function validateRegistry(indexUrl: string, mirrors: string[]): string | null {
  const url = indexUrl.trim();
  if (url && (!url.startsWith("https://") || !url.endsWith(".json"))) {
    return "索引地址必须是 https 且以 .json 结尾";
  }
  for (const mirror of mirrors) {
    const value = mirror.trim();
    if (!value) {
      continue;
    }
    if (!value.startsWith("https://") || !value.endsWith("/")) {
      return `镜像前缀必须是 https 开头并以 / 结尾：${value}`;
    }
  }
  if (mirrors.filter((mirror) => mirror.trim()).length > 16) {
    return "镜像前缀过多（上限 16）";
  }
  return null;
}

export interface MarketWindowProps {
  initialTab?: MarketTab;
  indexEntries?: MarketIndexEntry[];
  installedEntries?: InstalledPlugin[];
  builtinEntries?: BuiltinPlugin[];
  installedDir?: string;
  message?: string;
  messageError?: boolean;
  busyId?: string | null;
  progress?: MarketProgress;
  pending?: PendingDownload[];
  registry?: MarketRegistry;
  sources?: ResourceSource[];
  loading?: boolean;
  /** Set false to keep the window fully presentational (host owns the daemon). */
  standalone?: boolean;
  /** Embedded inside the settings pane: drop the own title bar / market tabs. */
  embedded?: boolean;
  onRescan?: () => void;
  onInstall?: (entry: MarketRow) => void;
  onUninstall?: (id: string) => void;
  onOpen?: (id: string) => void;
  onRuntime?: (id: string) => void;
  onPause?: (paused: boolean) => void;
  onCancel?: () => void;
  onSaveRegistry?: (registry: MarketRegistry) => void;
  onInstallSource?: (source: unknown, force: boolean) => void;
  onDeleteSource?: (id: string) => void;
  onClose?: () => void;
}

const DEFAULT_REGISTRY: MarketRegistry = {
  indexUrl: "",
  mirrorPrefixes: [],
  builtinPrefixes: true,
  jsdelivrFallback: true,
};

const INACTIVE_PROGRESS: MarketProgress = {
  active: false,
  kind: "",
  id: "",
  phase: "",
  downloaded: 0,
  total: 0,
  paused: false,
};

async function marketGet<T>(route: string): Promise<T> {
  return daemonGetJson<T>(route);
}

async function marketPost<T>(route: string, body: unknown): Promise<T> {
  return daemonPostJson<T>(route, body ?? {});
}

interface MarketIndexResponse {
  ok?: boolean;
  error?: string;
  entries?: MarketIndexEntry[];
}

interface MarketInstalledResponse {
  ok?: boolean;
  dir?: string;
  entries?: InstalledPlugin[];
}

interface MarketRegistryResponse {
  ok?: boolean;
  error?: string;
  config?: Partial<MarketRegistry>;
}

interface MarketSourcesResponse {
  ok?: boolean;
  sources?: ResourceSource[];
}

export function MarketWindow({
  initialTab = "plugins",
  indexEntries: externalIndex,
  installedEntries: externalInstalled,
  builtinEntries = [],
  installedDir: externalDir,
  message: externalMessage,
  messageError: externalMessageError,
  busyId: externalBusyId = null,
  progress: externalProgress,
  pending = [],
  registry: externalRegistry,
  sources: externalSources,
  loading: externalLoading = false,
  standalone = true,
  embedded = false,
  onRescan,
  onInstall,
  onUninstall,
  onOpen,
  onRuntime,
  onPause,
  onCancel,
  onSaveRegistry,
  onInstallSource,
  onDeleteSource,
  onClose,
}: MarketWindowProps) {
  const [tab, setTab] = useState<MarketTab>(initialTab);
  const [filter, setFilter] = useState<MarketFilter>("all");
  const [registryOpen, setRegistryOpen] = useState(false);
  const controlled =
    externalIndex !== undefined ||
    externalInstalled !== undefined ||
    externalRegistry !== undefined ||
    externalSources !== undefined;
  const daemon = standalone && !controlled;
  const [loadedIndex, setLoadedIndex] = useState<MarketIndexEntry[]>([]);
  const [loadedInstalled, setLoadedInstalled] = useState<InstalledPlugin[]>([]);
  const [loadedDir, setLoadedDir] = useState("");
  const [loadedRegistry, setLoadedRegistry] = useState<MarketRegistry>(DEFAULT_REGISTRY);
  const [loadedSources, setLoadedSources] = useState<ResourceSource[]>([]);
  const [loadedProgress, setLoadedProgress] = useState<MarketProgress>(INACTIVE_PROGRESS);
  const [loadedLoading, setLoadedLoading] = useState(false);
  const [notice, setNotice] = useState("");
  const [noticeError, setNoticeError] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);
  // 正在下载的那张卡片 id：进度圆环就渲染在它内部，不再有顶部独立进度卡。
  const [downloadingId, setDownloadingId] = useState<string | null>(null);
  const mounted = useRef(true);
  // `POST /api/market/install` blocks until the install finishes, so the only way
  // to see live bytes / phase / pause state is the daemon snapshot: sample
  // `GET /api/market/installing` on mount and every 400ms while it is active.
  const live = useMarketInstallProgress(daemon);

  const indexEntries = externalIndex ?? loadedIndex;
  const installedEntries = externalInstalled ?? loadedInstalled;
  const installedDir = externalDir ?? loadedDir;
  const registry = externalRegistry ?? loadedRegistry;
  const sources = externalSources ?? loadedSources;
  // Controlled hosts own `progress`; the daemon snapshot is the live source of
  // truth otherwise. A local `POST /api/market/install` keeps the optimistic
  // row before the first daemon sample lands, and the terminal `done` / `error`
  // notice wins over the (now inactive) snapshot.
  const liveProgress = daemon && !externalProgress ? live.progress : null;
  const shownProgress: MarketProgress = externalProgress
    ? externalProgress
    : liveProgress
      ? liveProgress.active
        ? { ...loadedProgress, ...liveProgress }
        : loadedProgress.phase === "done" || loadedProgress.phase === "error"
          ? loadedProgress
          : { ...loadedProgress, ...liveProgress }
      : loadedProgress;
  const loading = externalLoading || loadedLoading;
  const message = externalMessage ?? notice;
  const messageError = externalMessage !== undefined ? externalMessageError : noticeError;
  const activeBusyId = externalBusyId ?? busyId;

  const rows = useMemo(
    () => mergeMarketRows(indexEntries, installedEntries, builtinEntries),
    [indexEntries, installedEntries, builtinEntries],
  );
  const [indexUrl, setIndexUrl] = useState(registry.indexUrl);
  const [mirrors, setMirrors] = useState(registry.mirrorPrefixes.join("\n"));
  const [builtinPrefixes, setBuiltinPrefixes] = useState(registry.builtinPrefixes);
  const [jsdelivr, setJsdelivr] = useState(registry.jsdelivrFallback);
  const [registryNotice, setRegistryNotice] = useState("");
  const [sourceText, setSourceText] = useState("");
  const [forceSource, setForceSource] = useState(false);
  const [sourceError, setSourceError] = useState("");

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

  const refreshCatalog = async (silent = false) => {
    if (!silent) {
      setLoadedLoading(true);
    }
    try {
      const [indexPayload, installedPayload] = await Promise.all([
        marketGet<MarketIndexResponse>("/api/market/index"),
        marketGet<MarketInstalledResponse>("/api/market/installed"),
      ]);
      if (!mounted.current) {
        return;
      }
      setLoadedIndex(Array.isArray(indexPayload.entries) ? indexPayload.entries : []);
      setLoadedInstalled(
        Array.isArray(installedPayload.entries) ? installedPayload.entries : [],
      );
      if (typeof installedPayload.dir === "string") {
        setLoadedDir(installedPayload.dir);
      }
      if (indexPayload.ok === false && indexPayload.error && !silent) {
        flash(`市场索引拉取失败：${indexPayload.error}`, true);
      }
    } catch (error) {
      if (mounted.current && !silent) {
        flash(`读取市场目录失败：${(error as Error).message}`, true);
      }
    } finally {
      if (mounted.current) {
        setLoadedLoading(false);
      }
    }
  };

  const refreshSources = async () => {
    try {
      const payload = await marketGet<MarketSourcesResponse>("/api/market/resource-hub");
      if (mounted.current && Array.isArray(payload.sources)) {
        setLoadedSources(payload.sources);
      }
    } catch (error) {
      if (mounted.current) {
        flash(`读取资源来源失败：${(error as Error).message}`, true);
      }
    }
  };

  // Mount: catalog + installed packs + registry + sources in one shot.
  useEffect(() => {
    if (!daemon) {
      return;
    }
    let cancelled = false;
    (async () => {
      setLoadedLoading(true);
      try {
        const [indexPayload, installedPayload, registryPayload, sourcesPayload] =
          await Promise.all([
            marketGet<MarketIndexResponse>("/api/market/index"),
            marketGet<MarketInstalledResponse>("/api/market/installed"),
            marketGet<MarketRegistryResponse>("/api/market/registry"),
            marketGet<MarketSourcesResponse>("/api/market/resource-hub"),
          ]);
        if (cancelled || !mounted.current) {
          return;
        }
        setLoadedIndex(Array.isArray(indexPayload.entries) ? indexPayload.entries : []);
        setLoadedInstalled(
          Array.isArray(installedPayload.entries) ? installedPayload.entries : [],
        );
        if (typeof installedPayload.dir === "string") {
          setLoadedDir(installedPayload.dir);
        }
        if (registryPayload.config) {
          setLoadedRegistry({ ...DEFAULT_REGISTRY, ...registryPayload.config });
        }
        if (Array.isArray(sourcesPayload.sources)) {
          setLoadedSources(sourcesPayload.sources);
        }
        if (indexPayload.ok === false && indexPayload.error) {
          flash(`市场索引拉取失败：${indexPayload.error}`, true);
        }
      } catch (error) {
        if (!cancelled && mounted.current) {
          flash(`读取市场状态失败：${(error as Error).message}`, true);
        }
      } finally {
        if (!cancelled && mounted.current) {
          setLoadedLoading(false);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
    // Mount-only: the daemon is the initial source of truth for this window.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [daemon]);

  const visible = rows.filter((row) => {
    if (isHiddenMarketRow(row)) {
      return false;
    }
    if (filter === "installed") {
      return row.installed;
    }
    if (filter === "available") {
      return !row.installed;
    }
    return true;
  });

  const pendingFor = (row: MarketRow): PendingDownload | undefined =>
    pending.find((item) => (item.id && item.id === row.id) || (row.url && item.url === row.url));

  /** Pause / resume: the controlled prop wins, standalone posts to the daemon. */
  const togglePause = (paused: boolean) => {
    if (onPause) {
      onPause(paused);
      return;
    }
    if (daemon) {
      void live.setPaused(paused);
      return;
    }
    setLoadedProgress((current) => ({ ...current, paused }));
  };

  /** Cancel: the controlled prop wins, standalone asks the daemon to abort. */
  const requestCancel = () => {
    if (onCancel) {
      onCancel();
      return;
    }
    if (daemon) {
      void live.cancel();
    }
  };

  /**
   * 正在下载 / 装依赖的那一张卡片：圆环直接长在它自己内部（顶部不再另起一张
   * 独立进度卡）。`shownProgress` 的实时快照优先，其次是刚点下「下载」的乐观行。
   */
  const progressId = (() => {
    if (shownProgress.active) {
      return shownProgress.id || shownProgress.phase || "active";
    }
    return downloadingId;
  })();

  const progressFor = (row: MarketRow): MarketProgress | null =>
    progressId !== null && progressId === row.id ? shownProgress : null;
  /** 失败的卡片就地显示一句中文短提示 + 「重试」；错误不属于任何可见行时兜底到顶部。 */
  const errorText = shownProgress.phase === "error" ? shownProgress.error : "";
  const errorFor = (row: MarketRow): string =>
    errorText && shownProgress.id === row.id ? errorText : "";
  const orphanError =
    errorText && !visible.some((row) => row.id === shownProgress.id) ? errorText : "";

  const rescan = () => {
    onRescan?.();
    if (!daemon) {
      return;
    }
    void refreshCatalog().then(() => {
      if (mounted.current) {
        flash("已重新扫描插件目录与市场索引");
      }
    });
  };

  const install = (row: MarketRow) => {
    onInstall?.(row);
    if (!daemon) {
      return;
    }
    if (!row.url) {
      flash("这一项没有下载地址", true);
      return;
    }
    // 乐观进度：点下「下载」立刻在这张卡片里切圆环 + 「连接中… 0%」，
    // 不等后端拉索引 / 返回第一个字节（否则网络慢时要空等十几秒）。
    setBusyId(row.id);
    setDownloadingId(row.id);
    setLoadedProgress({
      ...INACTIVE_PROGRESS,
      active: true,
      id: row.id,
      phase: "connecting",
      message: "连接中…",
    });
    marketPost<{ ok?: boolean; id?: string; error?: string }>("/api/market/install", {
      url: row.url,
      sha256: row.sha256,
      id: row.id,
    })
      .then(async (payload) => {
        if (payload.ok === false || payload.error) {
          throw new Error(payload.error || "安装失败");
        }
        await refreshCatalog(true);
        if (mounted.current) {
          setDownloadingId(null);
          setLoadedProgress({
            ...INACTIVE_PROGRESS,
            phase: "done",
            id: payload.id ?? row.id,
            message: `已安装「${payload.id ?? row.id}」`,
          });
          flash(`已安装「${payload.id ?? row.id}」`);
        }
      })
      .catch((error: Error) => {
        if (mounted.current) {
          setDownloadingId(null);
          const text = friendlyInstallError(error.message);
          setLoadedProgress({ ...INACTIVE_PROGRESS, phase: "error", error: text });
          flash(`安装失败：${text}`, true);
        }
      })
      .finally(() => {
        if (mounted.current) {
          setBusyId(null);
        }
      });
  };

  const uninstall = (id: string) => {
    onUninstall?.(id);
    if (!daemon) {
      return;
    }
    setBusyId(id);
    marketPost<{ ok?: boolean; error?: string }>("/api/market/uninstall", { id })
      .then(async (payload) => {
        if (payload.ok === false || payload.error) {
          throw new Error(payload.error || "卸载失败");
        }
        await refreshCatalog(true);
        if (mounted.current) {
          flash(`已卸载「${id}」`);
        }
      })
      .catch((error: Error) => {
        if (mounted.current) {
          flash(`卸载失败：${error.message}`, true);
        }
      })
      .finally(() => {
        if (mounted.current) {
          setBusyId(null);
        }
      });
  };

  const saveRegistry = () => {
    const mirrorList = mirrors
      .split("\n")
      .map((line) => line.trim())
      .filter(Boolean);
    const error = validateRegistry(indexUrl, mirrorList);
    if (error) {
      setRegistryNotice(error);
      return;
    }
    setRegistryNotice("已保存市场源；点「重新扫描」生效");
    const next: MarketRegistry = {
      indexUrl: indexUrl.trim(),
      mirrorPrefixes: mirrorList,
      builtinPrefixes,
      jsdelivrFallback: jsdelivr,
    };
    onSaveRegistry?.(next);
    if (!daemon) {
      return;
    }
    marketPost<MarketRegistryResponse>("/api/market/registry", next)
      .then((payload) => {
        if (!mounted.current) {
          return;
        }
        if (payload.config) {
          setLoadedRegistry({ ...DEFAULT_REGISTRY, ...payload.config });
        }
        setRegistryNotice("已保存市场源；点「重新扫描」生效");
      })
      .catch((error: Error) => {
        if (mounted.current) {
          setRegistryNotice(`保存市场源失败：${error.message}`);
        }
      });
  };

  const importSource = () => {
    setSourceError("");
    let parsed: unknown;
    try {
      parsed = JSON.parse(sourceText);
    } catch (error) {
      setSourceError(`来源 JSON 解析失败：${(error as Error).message}`);
      return;
    }
    const manifest = (parsed as { manifest?: { id?: string; name?: string } })?.manifest;
    if (!manifest || typeof manifest.id !== "string" || !manifest.id) {
      setSourceError("缺少 manifest.id");
      return;
    }
    if (typeof manifest.name !== "string" || !manifest.name.trim()) {
      setSourceError("缺少 manifest.name");
      return;
    }
    onInstallSource?.(parsed, forceSource);
    if (!daemon) {
      setSourceText("");
      return;
    }
    marketPost<{ ok?: boolean; error?: string }>("/api/market/resource-hub/install", {
      source: parsed,
      force: forceSource,
    })
      .then(async (payload) => {
        if (payload.ok === false || payload.error) {
          throw new Error(payload.error || "导入失败");
        }
        await refreshSources();
        if (mounted.current) {
          setSourceText("");
          flash(`已导入来源「${manifest.name}」`);
        }
      })
      .catch((error: Error) => {
        if (mounted.current) {
          setSourceError(`导入失败：${error.message}`);
        }
      });
  };

  const deleteSource = (id: string) => {
    onDeleteSource?.(id);
    if (!daemon) {
      return;
    }
    marketPost<{ ok?: boolean; error?: string }>("/api/market/resource-hub/delete", { id })
      .then(async (payload) => {
        if (payload.ok === false || payload.error) {
          throw new Error(payload.error || "删除失败");
        }
        await refreshSources();
        if (mounted.current) {
          flash(`已删除来源「${id}」`);
        }
      })
      .catch((error: Error) => {
        if (mounted.current) {
          flash(`删除来源失败：${error.message}`, true);
        }
      });
  };

  return (
    <section
      className={embedded ? "lunac-market lunac-market--embedded" : "lunac-market"}
      aria-label="外置插件"
    >
      {embedded ? null : (
      <header className="lunac-market__head">
        <span className="lunac-settings-window__title">外置插件</span>
        <span className="lunac-settings-badge">
          已装 {rows.filter((row) => row.installed && !row.builtin).length}
        </span>
        <span className="lunac-settings-pane__spacer" />
        {onClose ? (
          <button
            type="button"
            className="lunac-settings-window__close"
            aria-label="关闭外置插件"
            onClick={onClose}
          >
            ×
          </button>
        ) : null}
      </header>
      )}

      {embedded ? null : (
      <nav className="lunac-market__tabs" aria-label="市场页签">
        <button
          type="button"
          data-active={tab === "plugins" ? "true" : "false"}
          onClick={() => setTab("plugins")}
        >
          插件
        </button>
        <button
          type="button"
          data-active={tab === "sources" ? "true" : "false"}
          onClick={() => setTab("sources")}
        >
          资源来源
        </button>
      </nav>
      )}

      {message ? (
        <div
          className="lunac-market__message"
          style={{ color: messageError ? "var(--lunac-danger)" : "var(--lunac-text-muted)" }}
          role="status"
        >
          {message}
        </div>
      ) : null}

      {tab === "plugins" ? (
        <div className="lunac-market__body">
          <div className="lunac-market__toolbar">
            <div className="lunac-market__filters" role="group" aria-label="插件筛选">
              {(
                [
                  ["all", "全部"],
                  ["installed", "已安装"],
                  ["available", "可安装"],
                ] as Array<[MarketFilter, string]>
              ).map(([key, label]) => (
                <button
                  key={key}
                  type="button"
                  className="lunac-market__pill"
                  data-active={filter === key ? "true" : "false"}
                  aria-pressed={filter === key}
                  onClick={() => setFilter(key)}
                >
                  {label}
                </button>
              ))}
            </div>
            <span className="lunac-settings-pane__spacer" />
            {loading ? <span className="lunac-settings-hint">加载中…</span> : null}
            <button type="button" className="lunac-settings-button" onClick={rescan}>
              重新扫描
            </button>
            <button
              type="button"
              className="lunac-settings-button"
              data-testid="market-registry-toggle"
              aria-expanded={registryOpen}
              data-active={registryOpen ? "true" : "false"}
              onClick={() => setRegistryOpen((open) => !open)}
            >
              镜像源
            </button>
          </div>

          {registryOpen ? (
            <section className="lunac-market__drawer" aria-label="市场源">
              <label className="lunac-market__field">
                <span>索引地址</span>
                <input
                  aria-label="索引地址"
                  value={indexUrl}
                  placeholder="https://raw.githubusercontent.com/.../index.json"
                  onChange={(event) => setIndexUrl(event.target.value)}
                />
              </label>
              <label className="lunac-market__field">
                <span>镜像前缀</span>
                <textarea
                  aria-label="镜像前缀"
                  rows={3}
                  value={mirrors}
                  placeholder="https://mirror.example.com/"
                  onChange={(event) => setMirrors(event.target.value)}
                />
              </label>
              <div className="lunac-settings-inline">
                <label className="lunac-market__check">
                  <input
                    type="checkbox"
                    checked={builtinPrefixes}
                    onChange={(event) => setBuiltinPrefixes(event.target.checked)}
                  />
                  内置加速器
                </label>
                <label className="lunac-market__check">
                  <input
                    type="checkbox"
                    checked={jsdelivr}
                    onChange={(event) => setJsdelivr(event.target.checked)}
                  />
                  jsDelivr 回退
                </label>
                <span className="lunac-settings-pane__spacer" />
                <button type="button" className="lunac-settings-button" onClick={saveRegistry}>
                  保存市场源
                </button>
              </div>
              <div className="lunac-market__location">
                <span>安装目录</span>
                <code>{installedDir || "<data>/plugins/<id>"}</code>
              </div>
              {registryNotice ? <div className="lunac-settings-hint">{registryNotice}</div> : null}
            </section>
          ) : null}

          {orphanError ? (
            <div className="lunac-market__message" role="alert" style={{ color: "var(--lunac-danger)" }}>
              {orphanError}
            </div>
          ) : shownProgress.phase === "done" && shownProgress.message ? (
            <div className="lunac-market__message">{shownProgress.message}</div>
          ) : null}

          {!shownProgress.active && pending.length > 0 ? (
            <div className="lunac-market__pending">
              有未完成的下载：{pending.map((item) => item.id || item.url).join("、")}
            </div>
          ) : null}
          {visible.length === 0 ? (
            <div className="lunac-settings-empty">市场里还没有可安装的插件</div>
          ) : (
            <ul className="lunac-market__list">
              {visible.map((row) => {
                const item = pendingFor(row);
                const percent =
                  item && item.total && item.total > 0
                    ? percentText(item.total, item.downloaded)
                    : "";
                const downloadLabel = item
                  ? `继续下载${percent ? ` (${percent})` : ""}`
                  : row.update
                    ? "更新"
                    : row.installed
                      ? "重装"
                      : "下载";
                const progress = progressFor(row);
                const rowError = errorFor(row);
                const meta = [
                  row.builtin ? "内置" : "",
                  row.version ? `v${row.version}` : "",
                  row.builtin ? "" : row.installed ? (row.valid ? "已安装" : "已损坏") : "可安装",
                  row.installed && !row.enabled ? "已停用" : "",
                  row.deps > 0 ? `依赖 ${row.deps} 个` : "",
                  row.permissions.length > 0 ? `能力 ${row.permissions.join(" / ")}` : "",
                ]
                  .filter(Boolean)
                  .join(" · ");
                return (
                  <li
                    key={row.id}
                    className="lunac-market__row"
                    data-invalid={row.installed && !row.valid ? "true" : "false"}
                    data-downloading={progress ? "true" : "false"}
                  >
                    <span className="lunac-market__icon" aria-hidden="true">
                      {row.icon || (
                        <svg viewBox="0 0 16 16" width="15" height="15">
                          <path
                            d="M2 5.5A1.5 1.5 0 0 1 3.5 4h2.2l1.1 1.4h5.7A1.5 1.5 0 0 1 14 6.9v5.6a1.5 1.5 0 0 1-1.5 1.5h-9A1.5 1.5 0 0 1 2 12.5v-7Z"
                            fill="none"
                            stroke="currentColor"
                            strokeWidth="1.1"
                          />
                        </svg>
                      )}
                    </span>
                    <div className="lunac-market__meta">
                      <div className="lunac-market__name">{row.name}</div>
                      {progress ? (
                        // 下载态：长描述整段收起，只留下「主标题 + 一行状态」。
                        <div className="lunac-market__desc lunac-market__desc--progress">
                          {progress.message || progressTitle(progress)}
                        </div>
                      ) : (
                        <div className="lunac-market__desc">
                          {row.description ? `${row.description}｜${meta}` : meta}
                        </div>
                      )}
                      {rowError ? (
                        <div className="lunac-market__error" role="alert">
                          {rowError}
                        </div>
                      ) : row.error ? (
                        <div className="lunac-market__error">{row.error}</div>
                      ) : null}
                    </div>
                    <div className="lunac-market__actions">
                      {progress ? (
                        <MarketDownloadRing
                          label={row.name}
                          downloaded={progress.downloaded}
                          total={progress.total}
                          paused={progress.paused}
                          speed={live.speed}
                          onPauseChange={(next) => togglePause(next)}
                          onCancel={() => requestCancel()}
                        />
                      ) : null}
                      {rowError && !row.builtin && row.url ? (
                        <button
                          type="button"
                          className="lunac-settings-button"
                          disabled={activeBusyId !== null}
                          onClick={() => install(row)}
                        >
                          重试
                        </button>
                      ) : null}
                      {activeBusyId === row.id && !progress ? (
                        <span className="lunac-settings-hint">处理中…</span>
                      ) : null}
                      {!row.builtin && row.url && !progress && !rowError ? (
                        <button
                          type="button"
                          className="lunac-settings-button"
                          disabled={activeBusyId !== null}
                          onClick={() => install(row)}
                        >
                          {downloadLabel}
                        </button>
                      ) : null}
                      {!row.builtin && row.installed && row.valid && row.hasSidecar ? (
                        <button
                          type="button"
                          className="lunac-settings-button"
                          onClick={() => onRuntime?.(row.id)}
                        >
                          运行时
                        </button>
                      ) : null}
                      {row.builtin || (row.installed && row.valid && row.id !== "local-model") ? (
                        <button
                          type="button"
                          className="lunac-settings-button"
                          onClick={() => onOpen?.(row.id)}
                        >
                          打开
                        </button>
                      ) : null}
                      {!row.builtin && row.installed ? (
                        <button
                          type="button"
                          className="lunac-settings-button lunac-settings-button--danger"
                          disabled={activeBusyId !== null}
                          onClick={() => uninstall(row.id)}
                        >
                          卸载
                        </button>
                      ) : null}
                    </div>
                  </li>
                );
              })}
            </ul>
          )}

        </div>
      ) : (
        <div className="lunac-market__body">
          {sources.length === 0 ? (
            <div className="lunac-settings-empty">还没有导入任何资源来源</div>
          ) : (
            <ul className="lunac-market__list">
              {sources.map((source) => (
                <li key={source.manifest.id} className="lunac-market__row">
                  <div className="lunac-market__meta">
                    <div className="lunac-market__name">{source.manifest.name}</div>
                    <div className="lunac-market__desc">
                      {[
                        source.manifest.version ? `v${source.manifest.version}` : "",
                        source.manifest.engine ?? "",
                        source.installedAt
                          ? new Date(source.installedAt * 1000).toLocaleString()
                          : "",
                      ]
                        .filter(Boolean)
                        .join(" · ")}
                    </div>
                    {source.warnings && source.warnings.length > 0 ? (
                      <div className="lunac-market__error">{source.warnings.join(" / ")}</div>
                    ) : null}
                  </div>
                  <div className="lunac-market__actions">
                    <button
                      type="button"
                      className="lunac-settings-button lunac-settings-button--danger"
                      aria-label={`删除来源 ${source.manifest.name}`}
                      onClick={() => deleteSource(source.manifest.id)}
                    >
                      删除
                    </button>
                  </div>
                </li>
              ))}
            </ul>
          )}

          <section className="lunac-settings-section" aria-label="导入来源">
            <h3>导入来源</h3>
            <textarea
              aria-label="来源 JSON"
              rows={5}
              placeholder='{"manifest":{"id":"demo","name":"Demo","version":"1.0.0","engine":"builtin"}}'
              value={sourceText}
              onChange={(event) => setSourceText(event.target.value)}
            />
            <div className="lunac-settings-inline">
              <label className="lunac-market__check">
                <input
                  type="checkbox"
                  checked={forceSource}
                  onChange={(event) => setForceSource(event.target.checked)}
                />
                覆盖同名来源
              </label>
              <span className="lunac-settings-pane__spacer" />
              <button type="button" className="lunac-settings-button" onClick={importSource}>
                导入来源
              </button>
            </div>
            {sourceError ? (
              <div className="lunac-market__error" role="alert">
                {sourceError}
              </div>
            ) : null}
          </section>
        </div>
      )}
    </section>
  );
}
