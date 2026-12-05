/**
 * Plugin market / resource hub window (EM-21): merged builtin + installed +
 * index rows, mirror-racing registry editor, install progress over the
 * `/ws/market` stream, and Resource Hub source import / delete.
 */

import { useMemo, useState } from "react";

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

export function formatByteSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) {
    return "0 B";
  }
  if (bytes < 1024) {
    return `${Math.round(bytes)} B`;
  }
  const units = ["KB", "MB", "GB"];
  let value = bytes / 1024;
  let unit = units[0];
  for (let i = 1; i < units.length && value >= 1024; i += 1) {
    value /= 1024;
    unit = units[i];
  }
  return `${value.toFixed(1)} ${unit}`;
}

export function percentText(total: number, downloaded: number): string {
  if (total <= 0) {
    return "";
  }
  return `${Math.floor((downloaded / total) * 100)}%`;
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

export function MarketWindow({
  initialTab = "plugins",
  indexEntries = [],
  installedEntries = [],
  builtinEntries = [],
  installedDir = "",
  message = "",
  messageError = false,
  busyId = null,
  progress = { active: false, kind: "", id: "", phase: "", downloaded: 0, total: 0, paused: false },
  pending = [],
  registry = {
    indexUrl: "",
    mirrorPrefixes: [],
    builtinPrefixes: true,
    jsdelivrFallback: true,
  },
  sources = [],
  loading = false,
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

  const visible = rows.filter((row) => {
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
    onSaveRegistry?.({
      indexUrl: indexUrl.trim(),
      mirrorPrefixes: mirrorList,
      builtinPrefixes,
      jsdelivrFallback: jsdelivr,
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
    setSourceText("");
  };

  const progressPercent = percentText(progress.total, progress.downloaded);
  const progressWho = progress.id || progress.phase;

  return (
    <section className="lunac-market" aria-label="插件市场">
      <header className="lunac-market__head">
        <span className="lunac-settings-window__title">插件市场</span>
        <span className="lunac-settings-badge">
          已装 {rows.filter((row) => row.installed && !row.builtin).length}
        </span>
        <span className="lunac-settings-pane__spacer" />
        <button type="button" className="lunac-settings-button" onClick={() => onRescan?.()}>
          重新扫描
        </button>
        {onClose ? (
          <button
            type="button"
            className="lunac-settings-window__close"
            aria-label="关闭插件市场"
            onClick={onClose}
          >
            ×
          </button>
        ) : null}
      </header>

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
          <div className="lunac-market__location">
            <span>插件装在</span>
            <code>{installedDir || "<data>/plugins/<id>"}</code>
          </div>
          <div className="lunac-settings-hint">装谁 = 信任谁。</div>

          {progress.active ? (
            <div className="lunac-market__progress" role="group" aria-label="安装进度">
              <div className="lunac-market__progress-head">
                <span>
                  {progressTitle(progress)} · {progressWho} ·{" "}
                  {progress.paused ? "已暂停" : progressPercent || "下载中"} ·{" "}
                  {formatByteSize(progress.downloaded)}
                  {progress.total > 0 ? ` / ${formatByteSize(progress.total)}` : ""}
                </span>
                <span className="lunac-settings-pane__spacer" />
                <button
                  type="button"
                  className="lunac-settings-button"
                  onClick={() => onPause?.(!progress.paused)}
                >
                  {progress.paused ? "继续" : "暂停"}
                </button>
                <button type="button" className="lunac-settings-button" onClick={() => onCancel?.()}>
                  取消
                </button>
              </div>
              <div className="lunac-market__bar">
                <span
                  style={{
                    width:
                      progress.total > 0
                        ? `${Math.min(100, (progress.downloaded / progress.total) * 100)}%`
                        : "35%",
                  }}
                />
              </div>
            </div>
          ) : progress.error ? (
            <div className="lunac-market__message" style={{ color: "var(--lunac-danger)" }}>
              {progress.error}
            </div>
          ) : progress.phase === "done" && progress.message ? (
            <div className="lunac-market__message">{progress.message}</div>
          ) : null}

          {!progress.active && pending.length > 0 ? (
            <div className="lunac-market__pending">
              有未完成的下载：
              {pending.map((item) => item.id || item.url).join("、")} ——
              点「继续下载」接着下（重启不丢）
            </div>
          ) : null}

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
                className="lunac-settings-button"
                data-active={filter === key ? "true" : "false"}
                onClick={() => setFilter(key)}
              >
                {label}
              </button>
            ))}
            <span className="lunac-settings-pane__spacer" />
            {loading ? <span className="lunac-settings-hint">正在加载…</span> : null}
          </div>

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
                      <div className="lunac-market__desc">
                        {row.description ? `${row.description}｜${meta}` : meta}
                      </div>
                      {row.error ? <div className="lunac-market__error">{row.error}</div> : null}
                    </div>
                    <div className="lunac-market__actions">
                      {busyId === row.id ? (
                        <span className="lunac-settings-hint">处理中…</span>
                      ) : null}
                      {!row.builtin && row.url ? (
                        <button
                          type="button"
                          className="lunac-settings-button"
                          disabled={busyId !== null}
                          onClick={() => onInstall?.(row)}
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
                          disabled={busyId !== null}
                          onClick={() => onUninstall?.(row.id)}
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

          <div className="lunac-market__rescan">
            <button type="button" className="lunac-settings-button" onClick={() => onRescan?.()}>
              重新扫描市场
            </button>
          </div>

          <section className="lunac-settings-section" aria-label="市场源">
            <h3>市场源</h3>
            <label className="lunac-market__field">
              <span>索引地址（留空 = 用内置默认）</span>
              <input
                aria-label="索引地址"
                value={indexUrl}
                placeholder="https://raw.githubusercontent.com/.../index.json"
                onChange={(event) => setIndexUrl(event.target.value)}
              />
            </label>
            <label className="lunac-market__field">
              <span>镜像前缀（每行一个，按顺序尝试）</span>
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
                内置 GitHub 加速器
              </label>
              <label className="lunac-market__check">
                <input
                  type="checkbox"
                  checked={jsdelivr}
                  onChange={(event) => setJsdelivr(event.target.checked)}
                />
                jsDelivr 自动回退
              </label>
              <span className="lunac-settings-pane__spacer" />
              <button type="button" className="lunac-settings-button" onClick={saveRegistry}>
                保存市场源
              </button>
            </div>
            {registryNotice ? <div className="lunac-settings-hint">{registryNotice}</div> : null}
          </section>
        </div>
      ) : (
        <div className="lunac-market__body">
          <div className="lunac-settings-hint">
            资源来源存放在 ModuleData/resource-hub/sources；装谁 = 信任谁。
          </div>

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
                      onClick={() => onDeleteSource?.(source.manifest.id)}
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
