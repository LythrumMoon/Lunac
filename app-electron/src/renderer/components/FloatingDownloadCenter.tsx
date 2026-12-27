/**
 * 全局统一下载中心浮窗（绿框悬浮按钮 + 360px 下载面板）。
 *
 * 聚合主进程 `window.lunac.listDownloads / onDownloadsUpdated` 与 daemon
 * `GET /api/downloads`；只有存在活跃下载或面板打开时按 1s 低频轮询，空闲零开销。
 * 所有图标都是线性 SVG，颜色全部走 `--lunac-*` CSS 变量。
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { daemonGetJson, daemonPostJson } from "../api/daemonBridge";
import { formatSpeed } from "./MarketDownloadRing";
import {
  DownloadRow,
  Glyph,
  ICON_CLEAR,
  ICON_COLLAPSE,
  ICON_DOWNLOAD,
} from "./FloatingDownloadRow";
import {
  buildUnifiedDownloads,
  daemonList,
  isActive,
  normalizeDownloadEntry,
  type DownloadAction,
  type DownloadState,
  type UnifiedDownloadEntry,
} from "./floatingDownloadCenterModel";
import "../styles/floating-download-center.css";

export type {
  DownloadAction,
  DownloadSource,
  DownloadState,
  UnifiedDownloadEntry,
} from "./floatingDownloadCenterModel";
export {
  buildUnifiedDownloads,
  normalizeDownloadEntry,
} from "./floatingDownloadCenterModel";

export interface FloatingDownloadCenterProps {
  variant?: "floating" | "inline";
  className?: string;
  pollMs?: number;
}

function mergeKey(origin: string, id: string): string {
  return `${origin}:${id}`;
}

export function FloatingDownloadCenter({
  variant = "floating",
  className,
  pollMs = 1000,
}: FloatingDownloadCenterProps) {
  const [electronEntries, setElectronEntries] = useState<UnifiedDownloadEntry[]>([]);
  const [daemonEntries, setDaemonEntries] = useState<UnifiedDownloadEntry[]>([]);
  const [open, setOpen] = useState(false);
  const [unreadIds, setUnreadIds] = useState<ReadonlySet<string>>(() => new Set());
  const knownRef = useRef<Map<string, DownloadState>>(new Map());
  const openRef = useRef(false);
  const mountedRef = useRef(true);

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
  const activeEntries = entries.filter(isActive);
  const activeCount = activeEntries.length;
  const hasActive = activeCount > 0;
  const totalSpeed = activeEntries.reduce(
    (sum, entry) => (entry.state === "downloading" ? sum + entry.speedBytesPerSec : sum),
    0,
  );
  const speedText = hasActive ? formatSpeed(totalSpeed) : "";
  const unreadCount = unreadIds.size;
  const badgeCount = activeCount > 0 ? activeCount : unreadCount;

  useEffect(() => {
    openRef.current = open;
    if (open) {
      setUnreadIds(new Set());
      void refreshDaemon();
    }
  }, [open, refreshDaemon]);

  useEffect(() => {
    if (!open && !hasActive) {
      return;
    }
    const timer = window.setInterval(() => {
      void refreshDaemon();
    }, pollMs);
    return () => window.clearInterval(timer);
  }, [open, hasActive, pollMs, refreshDaemon]);

  const toggle = useCallback(() => {
    setOpen((current) => {
      const next = !current;
      openRef.current = next;
      if (next) {
        setUnreadIds(new Set());
        void refreshDaemon();
      }
      return next;
    });
  }, [refreshDaemon]);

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

  const classes = [
    "lunac-download-center",
    variant === "inline" ? "lunac-download-center--inline" : "lunac-download-center--floating",
    className ?? "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div
      className={classes}
      data-open={open ? "true" : "false"}
      data-idle={!hasActive && unreadCount === 0 ? "true" : "false"}
    >
      {speedText ? (
        <span className="lunac-download-center__speed" data-testid="download-center-speed">
          {speedText}
        </span>
      ) : null}
      <button
        type="button"
        className="lunac-download-center__fab"
        data-testid="download-center-fab"
        aria-label="下载中心"
        aria-expanded={open}
        title={hasActive ? `下载中心 · ${activeCount} 个进行中` : "下载中心"}
        onClick={toggle}
      >
        <Glyph paths={ICON_DOWNLOAD} size={17} />
        {badgeCount > 0 ? (
          <span
            className="lunac-download-center__badge"
            data-tone={activeCount > 0 ? "active" : "unread"}
            data-testid="download-center-badge"
            aria-hidden="true"
          >
            {badgeCount > 99 ? "99+" : badgeCount}
          </span>
        ) : null}
      </button>
      {open ? (
        <section
          className="lunac-download-center__panel"
          data-testid="download-center-panel"
          aria-label="下载中心"
        >
          <header className="lunac-download-center__head">
            <span className="lunac-download-center__title">下载中心</span>
            <span className="lunac-download-center__summary">
              {hasActive ? `${activeCount} 个进行中` : "暂无进行中的下载"}
            </span>
            <span className="lunac-download-center__spacer" />
            <button
              type="button"
              className="lunac-download-center__tool"
              aria-label="清除已完成"
              title="清除已完成"
              data-testid="download-center-clear"
              onClick={() => void clearCompleted()}
            >
              <Glyph paths={ICON_CLEAR} />
            </button>
            <button
              type="button"
              className="lunac-download-center__tool"
              aria-label="收起下载中心"
              title="收起"
              data-testid="download-center-collapse"
              onClick={toggle}
            >
              <Glyph paths={ICON_COLLAPSE} />
            </button>
          </header>
          <div className="lunac-download-center__list">
            {entries.length === 0 ? (
              <div className="lunac-download-center__empty">暂无下载任务</div>
            ) : (
              <ul className="lunac-download-center__rows">
                {entries.map((entry) => (
                  <DownloadRow
                    key={mergeKey(entry.origin, entry.id)}
                    entry={entry}
                    onAction={runAction}
                  />
                ))}
              </ul>
            )}
          </div>
        </section>
      ) : null}
    </div>
  );
}

export default FloatingDownloadCenter;
