/**
 * `SettingsHost` — settings window (general / search / plugins panes). Lifted
 * verbatim out of `WindowRouter.tsx` (Step 5, lossless). `BUILTIN_PLUGINS`
 * moved along with it: the launcher search and the settings plugin pane both
 * read that table, and a host under `router/` must not import the router
 * back (keeps the module graph acyclic), so the table lives here and
 * `WindowRouter.tsx` imports it.
 */

import { lazy, Suspense, useCallback, useEffect, useState } from "react";

import type { LauncherResult } from "../launcher/ResultList";
import { SelfUpdateRow } from "../settings/SelfUpdateRow";
import { useDaemonConnection, WindowLoading } from "./hostShared";

const MarketWindow = lazy(() =>
  import("../plugins/MarketWindow").then((m) => ({ default: m.MarketWindow })),
);
const SettingsWindow = lazy(() =>
  import("../settings/SettingsWindow").then((m) => ({ default: m.SettingsWindow })),
);

export const BUILTIN_PLUGINS: ReadonlyArray<LauncherResult & { windowTarget: string }> = [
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

const SEARCH_ENGINES = [
  { id: "google", label: "Google" },
  { id: "bing", label: "Bing" },
  { id: "duckduckgo", label: "DuckDuckGo" },
  { id: "baidu", label: "百度" },
  { id: "perplexity", label: "Perplexity" },
] as const;

/** 设置 → 插件 的三个子页签（外置插件直接内嵌，不再另开窗口）。 */
type PluginPaneTab = "builtin" | "external" | "sources";

export function SettingsHost({ onClose }: { onClose?: () => void }) {
  const { client } = useDaemonConnection();
  const [autoStart, setAutoStart] = useState(false);
  const [autoStartMechanism, setAutoStartMechanism] = useState<string>("none");
  // Matches `lunac-core::hotkey::DEFAULT_HOTKEY`; `Alt+Space` cannot be
  // registered (it is the Windows system menu) and only ever showed a wrong value.
  const [hotkey, setHotkey] = useState("Ctrl+Alt+Space");
  const [autoUpdate, setAutoUpdate] = useState(true);
  const [searchEngine, setSearchEngine] = useState("google");
  const [statusNote, setStatusNote] = useState("");
  /** Batch 11：最近一次统一检测结果（发行版 + 本地源码热更新）。 */
  const [unifiedUpdate, setUnifiedUpdate] = useState<LunacUnifiedUpdateSnapshot | null>(null);
  /** 设置 → 插件：内置模块 / 外置插件 / 资源来源 三个子页签。 */
  const [pluginPane, setPluginPane] = useState<PluginPaneTab>("builtin");

  useEffect(() => {
    if (!client) {
      return;
    }
    let cancelled = false;
    client
      .settingsSnapshot()
      .then((snap) => {
        if (cancelled) return;
        const asObj = snap.autoStart as { enabled?: boolean; mechanism?: string } | undefined;
        if (typeof asObj?.enabled === "boolean") setAutoStart(asObj.enabled);
        if (typeof asObj?.mechanism === "string") setAutoStartMechanism(asObj.mechanism);
        const hkObj = snap.hotkey as { combo?: string } | undefined;
        if (typeof hkObj?.combo === "string" && hkObj.combo) setHotkey(hkObj.combo);
        const upObj = snap.update as { autoCheck?: boolean } | undefined;
        if (typeof upObj?.autoCheck === "boolean") setAutoUpdate(upObj.autoCheck);
        const se = snap.searchEngine;
        if (typeof se === "string" && se) setSearchEngine(se);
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

  const refreshAutoStart = useCallback(() => {
    if (!client) return;
    client
      .settingsSnapshot()
      .then((snap) => {
        const asObj = snap.autoStart as { enabled?: boolean; mechanism?: string } | undefined;
        if (typeof asObj?.enabled === "boolean") setAutoStart(asObj.enabled);
        if (typeof asObj?.mechanism === "string") setAutoStartMechanism(asObj.mechanism);
      })
      .catch(() => {});
  }, [client]);

  const toggleAutoStart = () => {
    const next = !autoStart;
    setAutoStart(next);
    client
      ?.postJson("/api/settings/auto-start", { enabled: next })
      .then(() => refreshAutoStart())
      .catch(() => {});
  };

  const upgradeAutoStartTask = () => {
    setStatusNote("正在请求创建登录计划任务...");
    client
      ?.postJson("/api/settings/auto-start", { enabled: true })
      .then(() => {
        refreshAutoStart();
        setStatusNote("已更新开机自启方式");
      })
      .catch(() => setStatusNote("提权取消或失败，仍使用 Run 兜底"));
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
        // Registration is the part that can actually fail (combo taken by another
        // app). Say so instead of claiming a save the OS refused.
        void reg(trimmed)
          .then((registered) => {
            if (registered === false) {
              setStatusNote(`热键 ${trimmed} 注册失败，已被其他程序占用`);
            }
          })
          .catch(() => undefined);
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
    const request = window.lunac?.checkUpdates;
    if (!request) {
      // No update service is wired yet. Say so instead of claiming a version.
      setStatusNote("当前版本暂未接入在线更新检查");
      window.setTimeout(() => setStatusNote(""), 2400);
      return;
    }
    setStatusNote("正在检查更新...");
    void request({ force: true })
      .then((snapshot) => {
        setUnifiedUpdate(snapshot ?? null);
        if (snapshot?.release?.hasUpdate) {
          setStatusNote(`发现新版本 ${snapshot.release.latestVersion ?? ""}`.trim());
        } else if (snapshot?.devSource?.hasUpdate) {
          setStatusNote("检测到本地源码有可热更新改动");
        } else if (snapshot?.release?.error) {
          setStatusNote(`检查失败：${snapshot.release.error}`);
        } else if (snapshot?.release?.currentVersion) {
          setStatusNote(`已是最新版本 ${snapshot.release.currentVersion}`);
        } else {
          setStatusNote("已完成更新检查");
        }
      })
      .catch(() => setStatusNote("更新检查未能完成，请检查网络后重试"))
      .finally(() => window.setTimeout(() => setStatusNote(""), 3200));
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

        <div className="lunac-settings-open-row">
          <span className="lunac-settings-row__label">
            开机自启
            {autoStart && autoStartMechanism === "run" ? (
              <span className="lunac-settings-row__hint">Run 兜底</span>
            ) : autoStart && (autoStartMechanism === "task" || autoStartMechanism === "both") ? (
              <span className="lunac-settings-row__hint">计划任务</span>
            ) : null}
          </span>
          <span className="lunac-settings-row__actions">
            {autoStart && autoStartMechanism === "run" ? (
              <button
                type="button"
                className="lunac-settings-pill-btn"
                onClick={upgradeAutoStartTask}
              >
                升级提速
              </button>
            ) : null}
            <label className="lunac-switch" data-checked={autoStart ? "true" : "false"}>
              <input type="checkbox" checked={autoStart} onChange={toggleAutoStart} />
              <span className="lunac-switch__thumb" />
            </label>
          </span>
        </div>

        {/* Batch 11 + 16：统一合并为单行「更新」区，不再重复出现两行和两个检查按钮。 */}
        <SelfUpdateRow
          releaseHasUpdate={Boolean(unifiedUpdate?.release?.hasUpdate)}
          releaseLatestVersion={unifiedUpdate?.release?.latestVersion ?? null}
          onCheckUpdate={checkUpdate}
          onDownloadRelease={() => {
            void window.lunac?.downloadUpdate?.();
          }}
          onRestart={() => {
            void window.lunac?.relaunchApp?.();
          }}
        />

        <label className="lunac-settings-open-row">
          <span className="lunac-settings-row__label">自动更新</span>
          <span className="lunac-switch" data-checked={autoUpdate ? "true" : "false"}>
            <input type="checkbox" checked={autoUpdate} onChange={toggleAutoUpdate} />
            <span className="lunac-switch__thumb" />
          </span>
        </label>

        <details className="lunac-settings-details">
          <summary>详情与开发者信息</summary>
          <div className="lunac-settings-details__body">
            <div className="lunac-settings-open-row">
              <span className="lunac-settings-row__label">当前版本</span>
              <span className="lunac-settings-version">2.0.0</span>
            </div>
            <div className="lunac-settings-open-row">
              <span className="lunac-settings-row__label">数据目录</span>
              <span className="lunac-settings-version">{dataDir || "当前安装目录"}</span>
            </div>
          </div>
        </details>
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
        <nav className="lunac-settings-chips" role="tablist" aria-label="插件分类">
          {(
            [
              ["builtin", "内置模块"],
              ["external", "外置插件"],
              ["sources", "资源来源"],
            ] as Array<[PluginPaneTab, string]>
          ).map(([key, label]) => (
            <button
              key={key}
              type="button"
              role="tab"
              aria-selected={pluginPane === key}
              className="lunac-settings-chip"
              data-active={pluginPane === key ? "true" : "false"}
              onClick={() => setPluginPane(key)}
            >
              {label}
            </button>
          ))}
        </nav>

        {pluginPane === "builtin" ? (
        <div className="lunac-settings-group">
          <div className="lunac-settings-group__title">
            内置模块（{BUILTIN_PLUGINS.filter((p) => p.windowTarget !== "settings").length}）
          </div>
          {BUILTIN_PLUGINS.filter((p) => p.windowTarget !== "settings").map((plugin) => (
            <div key={plugin.id} className="lunac-settings-row">
              <span className="lunac-settings-row__meta">
                <span className="lunac-settings-row__label">{plugin.title}</span>
                <span className="lunac-settings-row__desc">{plugin.subtitle}</span>
              </span>
              <button
                type="button"
                className="lunac-settings-pill-btn"
                onClick={() => window.lunac?.openWindow(plugin.windowTarget).catch(() => {})}
              >
                打开
              </button>
            </div>
          ))}
        </div>
        ) : (
          // The market never opens a second window any more: it renders inline
          // and keeps `plugin:market` routed for external hand-offs.
          <Suspense fallback={<WindowLoading />}>
            <MarketWindow embedded initialTab={pluginPane === "sources" ? "sources" : "plugins"} />
          </Suspense>
        )}
      </div>
    </section>
  );

  return (
    <Suspense fallback={<WindowLoading />}>
      <SettingsWindow
        generalContent={generalContent}
        searchContent={searchContent}
        pluginsContent={pluginsContent}
        onClose={onClose ?? (() => window.lunac?.closeWindow("settings").catch(() => {}))}
      />
    </Suspense>
  );
}
