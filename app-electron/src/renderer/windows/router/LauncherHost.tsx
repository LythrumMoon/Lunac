/**
 * `LauncherHost` — the launcher window surface: search, recency, activation
 * routing and AI handoff. Lifted out of `WindowRouter.tsx` (Slice G4-2, lossless).
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import {
  LauncherWindow,
  hideLauncherWindow,
  type LauncherDetailScope,
} from "../launcher/LauncherWindow";
import {
  buildEmptyQueryResults,
  MAX_VISIBLE_ROWS,
  type LauncherResult,
} from "../launcher/ResultList";
import type { CustomLaunchEntry } from "../launcher/customLaunches";

import { useDaemonConnection } from "./hostShared";
import { dedupeById, filterBriefSearchResults } from "./sessionHelpers";
import { BUILTIN_PLUGINS, SettingsHost } from "./SettingsHost";

export function LauncherHost() {
  const { client, refresh } = useDaemonConnection();
  const [query, setQuery] = useState("");
  /** 显式触发一次「重新搜索」（唤出复核结果为空 / 握手自愈后兜底）。 */
  const [searchRetryTick, setSearchRetryTick] = useState(0);
  const [dynamicResults, setDynamicResults] = useState<LauncherResult[]>([]);
  const [fileResults, setFileResults] = useState<LauncherResult[]>([]);
  const [recentIds, setRecentIds] = useState<string[]>([]);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [detailedSearch, setDetailedSearch] = useState(false);
  const [detailScope, setDetailScope] = useState<LauncherDetailScope>("all");
  const [detailedRefresh, setDetailedRefresh] = useState(0);
  const [attachedFiles, setAttachedFiles] = useState<string[]>([]);
  /** Batch 27：LauncherWindow 按结果区高度回传的可见行数（默认紧凑五行）。 */
  const [launcherVisibleRows, setLauncherVisibleRows] = useState(MAX_VISIBLE_ROWS);
  /** 模块 5：交接预填后清空搜索栏与附件条（递增令牌，按键传给 LauncherWindow）。 */
  const [clearToken, setClearToken] = useState(0);
  const iconCache = useRef(new Map<string, string | null>());

  const clearLauncherQuery = useCallback(() => {
    setQuery("");
    setAttachedFiles([]);
    setClearToken((count) => count + 1);
  }, []);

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

  /**
   * 自动「刷新握手续搜」的去重键：`<port>|<token>|<query>`。
   * 同一个 client + 同一个 query 只允许自动续搜一次 —— 否则「失败 → refresh →
   * tick++ → 再失败」会变成死循环。换成新握手（新 port）后自然重新放行一次。
   */
  const autoRetryKey = useRef<string>("");

  useEffect(() => {
    if (!client) {
      return;
    }
    let cancelled = false;
    const run = () => {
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
        .catch((error: unknown) => {
          // 绝不静默吞掉：搜索失败说明手里的握手可能已过期（热更新热切 / daemon
          // 重启换了新 port + token）。先核对最新握手，再兜底重搜一次。
          console.error("[launcher] 检索失败", error);
          if (cancelled) {
            return;
          }
          const key = `${client.handshake.port}|${client.handshake.token}|${query}`;
          if (autoRetryKey.current === key) {
            // 这份握手 + 这个词已经自动续搜过一次：不再自激。
            return;
          }
          autoRetryKey.current = key;
          void refresh()
            .catch(() => null)
            .then(() => {
              if (!cancelled) {
                // 握手变了 → `client` 变更会自动起新一轮搜索；握手相同也允许延迟
                // 重搜一次，避免瞬时抖动把列表卡空。
                setSearchRetryTick((tick) => tick + 1);
              }
            });
        });
    };
    const timer = window.setTimeout(run, 60);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [client, query, refresh, searchRetryTick]);

  /** 当前结果列表（唤出复核用 ref，免得订阅跟着每次搜索重绑）。 */
  const dynamicResultsRef = useRef<LauncherResult[]>([]);
  dynamicResultsRef.current = dynamicResults;

  /**
   * 唤出复核 + 空结果自愈：`Alt+Space` 重新唤出 Launcher（或窗口拿回焦点）时，
   * 先轻量核对握手（daemon 可能刚被热切 / 重启过），再在「一条应用都没有」时
   * 强制重新搜索 + 重拉最近使用，避免常驻窗口长期卡在旧空列表上。
   */
  useEffect(() => {
    const recheck = () => {
      void refresh().catch(() => null);
      const hasApp = dynamicResultsRef.current.some((item) => item.kind === "app");
      if (!hasApp) {
        setSearchRetryTick((tick) => tick + 1);
        loadRecency();
      }
    };
    const unsubscribe = window.lunac?.onWindowVisibility?.((payload) => {
      if (payload?.kind === "launcher" && payload.visible) {
        recheck();
      }
    });
    window.addEventListener("focus", recheck);
    return () => {
      unsubscribe?.();
      window.removeEventListener("focus", recheck);
    };
  }, [refresh, loadRecency]);

  // Bug 6: detailed search always queries the full file index. An empty query
  // returns the recent / indexed files instead of clearing the list.
  useEffect(() => {
    if (
      !client ||
      !detailedSearch ||
      detailScope === "apps" ||
      detailScope === "commands" ||
      detailScope === "web" ||
      detailScope === "settings"
    ) {
      setFileResults([]);
      return;
    }
    let cancelled = false;
    const limit = query.trim() ? 60 : 40;
    const timer = window.setTimeout(
      () => {
        client
          .getJson<{
            ok?: boolean;
            items?: Array<{
              title?: string;
              subtitle?: string;
              path?: string;
              fileKind?: string;
              modified?: number;
              mtime?: number;
            }>;
          }>(`/api/core/files?q=${encodeURIComponent(query.trim())}&limit=${limit}`)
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
                  modified: item.modified ?? item.mtime,
                  score: 40,
                })),
            );
          })
          .catch(() => {
            if (!cancelled) {
              setFileResults([]);
            }
          });
      },
      query.trim() ? 80 : 0,
    );
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [client, detailedSearch, detailScope, query, detailedRefresh]);

  const results = useMemo<LauncherResult[]>(() => {
    if (query.trim().length === 0) {
      // Batch 27：窗口被拉高时，AI / 网页两行上面最多填满 `visibleRows - 2` 条。
      return buildEmptyQueryResults(
        recentIds,
        dynamicResults,
        BUILTIN_PLUGINS,
        Math.max(4, launcherVisibleRows - 2),
      );
    }
    let merged: LauncherResult[];
    if (detailedSearch) {
      if (detailScope === "files") {
        // Files scope shows the whole index, not just query matches.
        merged = dedupeById([
          ...dynamicResults.filter((item) => item.kind === "file"),
          ...fileResults,
        ]);
      } else if (detailScope === "apps") {
        merged = [...BUILTIN_PLUGINS, ...dynamicResults.filter((item) => item.kind === "app")];
      } else if (detailScope === "settings") {
        merged = [
          ...BUILTIN_PLUGINS.filter((item) => item.windowTarget === "settings"),
          ...dynamicResults.filter((item) => item.path?.startsWith("ms-settings:")),
        ];
      } else if (detailScope === "system") {
        merged = dynamicResults.filter(
          (item) =>
            item.id.startsWith("sys:") ||
            item.kind === "calculator" ||
            item.kind === "clipboard",
        );
      } else if (detailScope === "web") {
        merged = dynamicResults.filter((item) => item.kind === "web");
      } else if (detailScope === "commands") {
        merged = [
          ...BUILTIN_PLUGINS,
          ...dynamicResults.filter((item) => item.kind === "action" || item.kind === "web"),
        ];
      } else {
        merged = dedupeById([...BUILTIN_PLUGINS, ...dynamicResults, ...fileResults]);
      }
    } else {
      merged = filterBriefSearchResults(dynamicResults, BUILTIN_PLUGINS);
    }
    return merged;
  }, [
    detailScope,
    detailedSearch,
    dynamicResults,
    fileResults,
    query,
    recentIds,
    launcherVisibleRows,
  ]);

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

  /**
   * 修复 1.2：交接给 AI 插件的附件必须是真实落盘路径。剪贴板里的图片由宿主
   * 先落盘到 `cache/media/clipboard/`（`/api/core/clipboard` 的 `images`），
   * 这里只放行绝对路径；裸文件名（如 `image.png`）会让 AI 窗口读不到文件。
   */
  const realAttachmentPaths = useCallback((files: readonly string[]) => {
    const out: string[] = [];
    for (const raw of files) {
      const path = (raw ?? "").trim();
      if (!path) {
        continue;
      }
      const absolute = /^[a-zA-Z]:[\\/]/.test(path) || path.startsWith("\\\\") || path.startsWith("/");
      if (!absolute) {
        continue;
      }
      if (!out.includes(path)) {
        out.push(path);
      }
    }
    return out;
  }, []);

  /**
   * 修复 1.2：先把预填内容（含剪贴板落盘后的真实路径）交给 AI 窗口，**等 IPC
   * 落地**再开窗。原来 `handoffChatPrefill` 与 `openWindow("chat")` 并发发出，
   * 新窗口常常先挂载后收到数据，于是正文/附件整段丢失。
   */
  const handoffToChat = useCallback(
    async (payload: { text: string; files: string[] }) => {
      const files = realAttachmentPaths(payload.files);
      const text = payload.text.trim();
      if (typeof window !== "undefined" && typeof window.dispatchEvent === "function") {
        window.dispatchEvent(
          new CustomEvent("lunac:chat-prefill", { detail: { text, files } }),
        );
      }
      try {
        await window.lunac?.handoffChatPrefill?.({ text, files });
      } catch {
        // 主进程交接失败不该拦住开窗：窗口自身仍会拉取待处理预填。
      }
      return { text, files };
    },
    [realAttachmentPaths],
  );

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
    async (item: LauncherResult) => {
      // Bug 4 / Bug 8: smart attachment rows route into the right tool. The AI
      // row only pre-fills the composer and never auto-sends.
      if (item.id === "smart:ocr" || item.id === "smart:convert") {
        const tab = item.id === "smart:ocr" ? "ocr" : "convert";
        const files = attachedFiles.filter(Boolean);
        const text = query.trim();
        if (typeof window !== "undefined" && typeof window.dispatchEvent === "function") {
          window.dispatchEvent(
            new CustomEvent("lunac:toolbox", {
              detail: { tab, files, query: text },
            }),
          );
        }
        // 模块 5：工具箱是另一个 BrowserWindow，`CustomEvent` 跨不了窗口，必须
        // 经主进程直传（目标窗口已就绪会立即收到事件，否则由它挂载后拉取）。
        window.lunac?.handoffToolboxPrefill?.({ tab, query: text, files })?.catch?.(() => {});
        clearLauncherQuery();
        window.lunac?.openWindow("plugin:toolbox").catch(() => {});
        // Item 3: opening a plugin dismisses the launcher.
        hideLauncherWindow();
        return;
      }
      // Batch 8（Memo-1）：命中备忘录的结果卡片 → 打开随手便签继续编辑。
      if (item.id.startsWith("memo:")) {
        window.lunac?.openWindow("plugin:toolbox").catch(() => {});
        hideLauncherWindow();
        return;
      }
      if (item.id === "smart:ask-ai") {
        const files = attachedFiles.filter(Boolean);
        const text = query.trim();
        clearLauncherQuery();
        // 修复 1.2：先等预填真正送达主进程，再开窗，消除 IPC 竞态。
        await handoffToChat({ text, files });
        await window.lunac?.openWindow("chat")?.catch(() => {});
        // Item 3: opening the AI plugin window dismisses the launcher.
        hideLauncherWindow();
        return;
      }
      const recencyId = item.id.startsWith("sys:")
        ? item.path?.startsWith("ms-settings:")
          ? `setting:${item.path}`
          : `action:${item.path ?? item.id.slice(4)}`
        : item.id;
      if (item.id === "fixed:web-search") {
        if (item.path && client) {
          client.coreLaunch(item.path, "web-home").catch((error: unknown) => {
            console.error("[launcher] 启动失败", item.path, error);
          });
          hideLauncherWindow();
        }
        return;
      }
      const builtin = BUILTIN_PLUGINS.find((entry) => entry.id === item.id);
      if (builtin) {
        if (builtin.windowTarget === "settings") {
          setSettingsOpen(true);
          return;
        }
        // 模块 5：内置「AI 助手」带文字或附件进入时，同样把内容预填到输入框
        // （只预填，绝不自动发送），并清空搜索栏。
        if (builtin.windowTarget === "chat") {
          const files = attachedFiles.filter(Boolean);
          const text = query.trim();
          if (text || files.length > 0) {
            clearLauncherQuery();
            // 修复 1.2：等预填落地后再开窗，附件路径先经真实落盘校验。
            await handoffToChat({ text, files });
          }
        }
        await window.lunac?.openWindow(builtin.windowTarget)?.catch(() => {});
        // Item 3: builtin plugin windows dismiss the launcher.
        hideLauncherWindow();
        return;
      }
      if (item.path && client) {
        client
          .coreLaunch(item.path, recencyId)
          .then(() => {
            loadRecency();
            // 打开应用后清空搜索词（与打开内置插件一致）：否则下次 Alt+Space
            // 唤出仍卡在旧词 / 旧空结果上。
            clearLauncherQuery();
          })
          .catch((error: unknown) => {
            console.error("[launcher] 启动失败", item.path, error);
          })
          // Item 3: launching an app or opening a file dismisses the launcher.
          .finally(() => {
            hideLauncherWindow();
          });
      }
    },
    [client, loadRecency, attachedFiles, query, clearLauncherQuery, handoffToChat],
  );

  const handleReveal = useCallback(
    (item: LauncherResult) => {
      const target = item.path;
      if (!target || !client || /^https?:/i.test(target)) {
        return;
      }
      const slash = Math.max(target.lastIndexOf("\\"), target.lastIndexOf("/"));
      const directory = slash > 0 ? target.slice(0, slash) : target;
      client.coreLaunch(directory).catch((error: unknown) => {
        console.error("[launcher] 启动失败", directory, error);
      });
    },
    [client],
  );

  const handleSendToAi = useCallback((item: LauncherResult) => {
    const payload = item.path ?? item.title;
    void navigator.clipboard?.writeText(payload).catch(() => {});
    window.lunac?.openWindow("chat").catch(() => {});
  }, []);

  /**
   * 批次 1：自定义启动项统一走宿主 `coreLaunch`（目标 + 可选参数拼成一条命令），
   * 启动成功后刷新 MRU 并收起启动器，和普通应用启动保持同一套收尾动作。
   */
  const handleLaunchCustom = useCallback(
    (command: string, entry: CustomLaunchEntry) => {
      if (!client || !command.trim()) {
        return;
      }
      client
        .coreLaunch(command, entry.id)
        .then(() => {
          loadRecency();
          // 与普通应用启动保持一致：成功启动后清空搜索词。
          clearLauncherQuery();
        })
        .catch((error: unknown) => {
          console.error("[launcher] 启动失败", command, error);
        })
        .finally(() => {
          hideLauncherWindow();
        });
    },
    [client, loadRecency, clearLauncherQuery],
  );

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
      onLaunchCustom={handleLaunchCustom}
      onDetailedSearchChange={(active, scope) => {
        setDetailedSearch(active);
        setDetailScope(scope);
      }}
      onRefreshDetailedSearch={() => setDetailedRefresh((count) => count + 1)}
      onVisibleRowsChange={setLauncherVisibleRows}
      onOpenSettings={() => setSettingsOpen(true)}
      onOpenFile={(filePath) => {
        if (client && filePath) {
          // `coreLaunch` 是宿主的关键副作用，失败必须留痕，不允许静默吞掉。
          client.coreLaunch(filePath).catch((error: unknown) => {
            console.error("[launcher] 启动失败", filePath, error);
          });
        }
      }}
      onAttachedFilesChange={setAttachedFiles}
      onClose={() => window.lunac?.closeWindow("launcher").catch(() => {})}
      settingsOpen={settingsOpen}
      onSettingsOpenChange={setSettingsOpen}
      clearToken={clearToken}
      settingsContent={<SettingsHost onClose={() => setSettingsOpen(false)} />}
    />
  );
}
