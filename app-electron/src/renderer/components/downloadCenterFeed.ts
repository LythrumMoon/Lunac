/**
 * 统一下载中心的数据引擎（Wave 5B）。
 *
 * 右下角浮窗与独立「全局下载中心」窗口共用同一份订阅 / 轮询 / 动作路由，
 * 避免两处各写一份状态机（单真源：主进程 `listDownloads / onDownloadsUpdated`
 * + daemon `GET /api/downloads`）。
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { daemonGetJson, daemonPostJson } from "../api/daemonBridge";
import {
  buildUnifiedDownloads,
  daemonList,
  isActive,
  normalizeDownloadEntry,
  type DownloadAction,
  type DownloadState,
  type UnifiedDownloadEntry,
} from "./floatingDownloadCenterModel";

export interface DownloadCenterFeedOptions {
  /** 面板 / 窗口是否处于打开状态：打开期间新完成的任务不计未读。 */
  panelOpen?: boolean;
  /** 活跃任务轮询间隔（毫秒），空闲时零开销。 */
  pollMs?: number;
}

export interface DownloadCenterFeed {
  entries: UnifiedDownloadEntry[];
  activeCount: number;
  totalSpeedBytesPerSec: number;
  unreadCount: number;
  clearUnread: () => void;
  refresh: () => void;
  runAction: (entry: UnifiedDownloadEntry, action: DownloadAction) => Promise<void>;
  clearCompleted: () => Promise<void>;
}

function mergeKey(origin: string, id: string): string {
  return `${origin}:${id}`;
}

export function useDownloadCenterFeed({
  panelOpen = false,
  pollMs = 1000,
}: DownloadCenterFeedOptions = {}): DownloadCenterFeed {
  const [electronEntries, setElectronEntries] = useState<UnifiedDownloadEntry[]>([]);
  const [daemonEntries, setDaemonEntries] = useState<UnifiedDownloadEntry[]>([]);
  const [unreadIds, setUnreadIds] = useState<ReadonlySet<string>>(() => new Set());
  const knownRef = useRef<Map<string, DownloadState>>(new Map());
  const openRef = useRef(panelOpen);
  const mountedRef = useRef(true);

  useEffect(() => {
    openRef.current = panelOpen;
  }, [panelOpen]);

  const ingest = useCallback((origin: "electron" | "daemon", rawEntries: unknown[]) => {
    const normalized = rawEntries
      .map((raw) => normalizeDownloadEntry(raw, origin))
      .filter((entry): entry is UnifiedDownloadEntry => entry !== null);
    const newIds: string[] = [];
    for (const entry of normalized) {
      const key = mergeKey(origin, entry.id);
      const previous = knownRef.current.get(key);
      const finished =
        entry.state === "completed" || entry.state === "failed" || entry.state === "cancelled";
      if (previous && previous !== entry.state && finished && !openRef.current) {
        newIds.push(key);
      }
      knownRef.current.set(key, entry.state);
    }
    setUnreadIds((current) => {
      const next = new Set(current);
      let changed = false;
      for (const entry of normalized) {
        const key = mergeKey(origin, entry.id);
        if (isActive(entry) && next.delete(key)) {
          changed = true;
        }
      }
      for (const id of newIds) {
        if (!next.has(id)) {
          next.add(id);
          changed = true;
        }
      }
      return changed ? next : current;
    });
    if (origin === "electron") {
      setElectronEntries(normalized);
    } else {
      setDaemonEntries(normalized);
    }
  }, []);

  const refreshDaemon = useCallback(async () => {
    try {
      const payload = await daemonGetJson<unknown>("/api/downloads");
      if (!mountedRef.current) {
        return;
      }
      ingest("daemon", daemonList(payload));
    } catch {
      // daemon 尚未启动 / 测试环境无后端：保留上一次快照，下次轮询再试。
    }
  }, [ingest]);

  useEffect(() => {
    mountedRef.current = true;
    const bridge = window.lunac;
    const unsubscribe = bridge?.onDownloadsUpdated?.((entries) => {
      if (mountedRef.current) {
        ingest("electron", Array.isArray(entries) ? entries : []);
      }
    });
    if (bridge?.listDownloads) {
      bridge
        .listDownloads()
        .then((entries) => {
          if (mountedRef.current) {
            ingest("electron", Array.isArray(entries) ? entries : []);
          }
        })
        .catch(() => undefined);
    }
    void refreshDaemon();
    return () => {
      mountedRef.current = false;
      unsubscribe?.();
    };
  }, [ingest, refreshDaemon]);

  const entries = useMemo(
    () => buildUnifiedDownloads(electronEntries, daemonEntries),
    [electronEntries, daemonEntries],
  );
  const activeCount = useMemo(() => entries.filter(isActive).length, [entries]);
  const totalSpeedBytesPerSec = useMemo(
    () =>
      entries.reduce(
        (sum, entry) => (entry.state === "downloading" ? sum + entry.speedBytesPerSec : sum),
        0,
      ),
    [entries],
  );
  const hasActive = activeCount > 0;

  useEffect(() => {
    if (panelOpen) {
      setUnreadIds(new Set());
      void refreshDaemon();
    }
  }, [panelOpen, refreshDaemon]);

  useEffect(() => {
    if (!panelOpen && !hasActive) {
      return;
    }
    const timer = window.setInterval(() => {
      void refreshDaemon();
    }, pollMs);
    return () => window.clearInterval(timer);
  }, [panelOpen, hasActive, pollMs, refreshDaemon]);

  const runAction = useCallback(
    async (entry: UnifiedDownloadEntry, action: DownloadAction) => {
      if (entry.origin === "electron") {
        try {
          await window.lunac?.downloadsAction?.({ id: entry.id, action });
        } catch {
          // 主进程已退出 / 窗口正在关闭：保持当前快照。
        }
        return;
      }
      if (action === "reveal" || action === "open") {
        if (entry.savePath) {
          await window.lunac?.revealInFolder?.(entry.savePath).catch(() => undefined);
        }
        return;
      }
      if (action === "pause" || action === "resume") {
        const route =
          entry.source === "market"
            ? action === "pause"
              ? "/api/market/install/pause"
              : "/api/market/install/resume"
            : entry.source === "pet"
              ? action === "pause"
                ? "/api/pet/voice/download/pause"
                : "/api/pet/voice/download/resume"
              : "/api/downloads/action";
        try {
          await daemonPostJson(
            route,
            route === "/api/downloads/action" ? { id: entry.id, action } : { id: entry.id },
          );
        } catch {
          // daemon 不在时保留当前快照，下一次轮询恢复真相。
        }
        void refreshDaemon();
        return;
      }
      try {
        await daemonPostJson("/api/downloads/action", { id: entry.id, action });
      } catch {
        // daemon 不在时列表保持不变，下一次轮询恢复真相。
      }
      void refreshDaemon();
    },
    [refreshDaemon],
  );

  const clearCompleted = useCallback(async () => {
    const keepActive = (entry: UnifiedDownloadEntry) => isActive(entry);
    setElectronEntries((current) => current.filter(keepActive));
    setDaemonEntries((current) => current.filter(keepActive));
    setUnreadIds(new Set());
    try {
      await window.lunac?.downloadsAction?.({ id: "", action: "clear_completed" });
    } catch {
      // 主进程不在时静默忽略。
    }
    try {
      await daemonPostJson("/api/downloads/action", { id: "", action: "clear_completed" });
    } catch {
      // daemon 不在时静默忽略。
    }
    void refreshDaemon();
  }, [refreshDaemon]);

  const clearUnread = useCallback(() => setUnreadIds(new Set()), []);
  const refresh = useCallback(() => void refreshDaemon(), [refreshDaemon]);

  return {
    entries,
    activeCount,
    totalSpeedBytesPerSec,
    unreadCount: unreadIds.size,
    clearUnread,
    refresh,
    runAction,
    clearCompleted,
  };
}
