/**
 * 全局统一下载中心浮窗（绿框悬浮按钮 + 360px 下载面板）。
 *
 * 数据来自 `useDownloadCenterFeed`（主进程 `window.lunac.listDownloads /
 * onDownloadsUpdated` + daemon `GET /api/downloads`）；只有存在活跃下载或
 * 面板打开时按 1s 低频轮询，空闲零开销。
 *
 * Wave 5B：没有进行中（downloading / queued / paused）也没有失败任务时直接
 * `return null`，右下角不再常驻占位；完整列表与分类筛选在独立窗口
 * `DownloadCenterWindow` 里。
 * 所有图标都是线性 SVG，颜色全部走 `--lunac-*` CSS 变量。
 */

import { useCallback, useState } from "react";

import { formatSpeed } from "./MarketDownloadRing";
import {
  DownloadRow,
  Glyph,
  ICON_CLEAR,
  ICON_COLLAPSE,
  ICON_DOWNLOAD,
} from "./FloatingDownloadRow";
import { useDownloadCenterFeed } from "./downloadCenterFeed";
import { hasLiveDownloads } from "./floatingDownloadCenterModel";
import "../styles/floating-download-center.css";

export type {
  DownloadAction,
  DownloadScope,
  DownloadScopeFilter,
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

export function FloatingDownloadCenter({
  variant = "floating",
  className,
  pollMs = 1000,
}: FloatingDownloadCenterProps) {
  const [open, setOpen] = useState(false);
  const feed = useDownloadCenterFeed({ panelOpen: open, pollMs });
  const { entries, activeCount, totalSpeedBytesPerSec, unreadCount, runAction, clearCompleted, clearUnread, refresh } =
    feed;

  const toggle = useCallback(() => {
    setOpen((current) => {
      const next = !current;
      if (next) {
        clearUnread();
        refresh();
      }
      return next;
    });
  }, [clearUnread, refresh]);

  // Wave 5B：无任务彻底隐藏 —— 空闲 / 仅已完成 / 仅已取消都不占位。
  if (!hasLiveDownloads(entries)) {
    return null;
  }

  const hasActive = activeCount > 0;
  const speedText = hasActive ? formatSpeed(totalSpeedBytesPerSec) : "";
  const badgeCount = hasActive ? activeCount : unreadCount;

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
                    key={`${entry.origin}:${entry.id}`}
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
