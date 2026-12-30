/**
 * 独立插件式「全局下载中心」窗口（Wave 5B）。
 *
 * 复用 Lunac 插件窗口的暗玻璃壳层（共享 `WindowHeader` 置顶 / 最小化 / 关闭
 * 控件 + `--lunac-*` 令牌），把原本挤在浮窗 / 控制中心里的完整下载列表搬进
 * 一个可独立打开、可分类筛选的窗口：
 *   - 顶部分类标签：全部 / AI 助手 / 桌宠 / 调音 / 应用更新 / 市场；
 *   - 每条支持暂停 / 恢复 / 取消 / 定位文件 / 移除，顶部可清理已完成任务；
 *   - `Esc` 关闭窗口。
 *
 * 数据来自共享的 `useDownloadCenterFeed`（与右下角浮窗同一份状态机）。
 * 0 硬编码 hex、0 Emoji，图标全部是线性 SVG。
 */

import { useCallback, useEffect, useMemo, useState } from "react";

import { WindowHeader } from "../../components/WindowHeader";
import { formatSpeed } from "../../components/MarketDownloadRing";
import {
  DownloadRow,
  Glyph,
  ICON_CLEAR,
  ICON_DOWNLOAD,
} from "../../components/FloatingDownloadRow";
import { useDownloadCenterFeed } from "../../components/downloadCenterFeed";
import {
  DOWNLOAD_CENTER_WINDOW_KIND,
  DOWNLOAD_SCOPES,
  SCOPE_LABELS,
  consumeDownloadCenterScopeHandoff,
  filterDownloadsByScope,
  isActive,
  type DownloadScopeFilter,
} from "../../components/floatingDownloadCenterModel";
import "../../styles/floating-download-center.css";
import "../../styles/download-center-window.css";

const SCOPE_TABS: ReadonlyArray<{ id: DownloadScopeFilter; label: string }> = [
  { id: "all", label: "全部" },
  ...DOWNLOAD_SCOPES.map((scope) => ({ id: scope as DownloadScopeFilter, label: SCOPE_LABELS[scope] })),
];

function closeSelf(): void {
  const bridge = window.lunac;
  const kind = bridge?.windowKind || DOWNLOAD_CENTER_WINDOW_KIND;
  void bridge?.closeWindow?.(kind)?.catch?.(() => undefined);
}

export function DownloadCenterWindow() {
  // AI 助手侧栏入口会先落一份一次性初始分类，这里消费一次；否则看「全部」。
  const [scope, setScope] = useState<DownloadScopeFilter>(
    () => consumeDownloadCenterScopeHandoff() ?? "all",
  );
  const feed = useDownloadCenterFeed({ panelOpen: true, pollMs: 1000 });
  const { entries, activeCount, totalSpeedBytesPerSec, runAction, clearCompleted } = feed;

  const visible = useMemo(() => filterDownloadsByScope(entries, scope), [entries, scope]);
  const scopeCounts = useMemo(() => {
    const counts: Record<string, number> = { all: entries.length };
    for (const entry of entries) {
      counts[entry.scope] = (counts[entry.scope] ?? 0) + 1;
    }
    return counts;
  }, [entries]);

  const onKeyDown = useCallback((event: KeyboardEvent) => {
    if (event.key !== "Escape") {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    closeSelf();
  }, []);

  useEffect(() => {
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [onKeyDown]);

  const hasActive = activeCount > 0;
  const speedText = hasActive ? formatSpeed(totalSpeedBytesPerSec) : "";
  const completedCount = entries.filter((entry) => !isActive(entry)).length;
  const emptyText = scope === "all" ? "暂无下载任务" : `${SCOPE_LABELS[scope]}暂无下载任务`;

  return (
    <section
      className="lunac-download-window"
      aria-label="全局下载中心"
      data-testid="download-center-window"
      data-scope={scope}
    >
      <WindowHeader title="全局下载中心" />
      <header className="lunac-download-window__bar">
        <span className="lunac-download-window__title">
          <Glyph paths={ICON_DOWNLOAD} size={15} />
          全局下载中心
        </span>
        <nav className="lunac-download-window__tabs" role="tablist" aria-label="下载分类">
          {SCOPE_TABS.map((tab) => (
            <button
              key={tab.id}
              type="button"
              role="tab"
              aria-selected={scope === tab.id}
              className="lunac-download-window__tab"
              data-active={scope === tab.id ? "true" : "false"}
              data-testid={`download-scope-tab-${tab.id}`}
              onClick={() => setScope(tab.id)}
            >
              {tab.label}
              {(scopeCounts[tab.id] ?? 0) > 0 ? (
                <span className="lunac-download-window__tab-count">
                  {scopeCounts[tab.id]}
                </span>
              ) : null}
            </button>
          ))}
        </nav>
        <span className="lunac-download-window__spacer" />
        <span className="lunac-download-window__summary" data-testid="download-window-summary">
          {hasActive ? `${activeCount} 个进行中` : "暂无进行中的下载"}
          {speedText ? ` · ${speedText}` : ""}
        </span>
        <button
          type="button"
          className="lunac-download-window__tool"
          aria-label="清理已完成任务"
          title="清理已完成任务"
          disabled={completedCount === 0}
          data-testid="download-window-clear"
          onClick={() => void clearCompleted()}
        >
          <Glyph paths={ICON_CLEAR} size={14} />
          <span>清理已完成</span>
        </button>
      </header>
      <div className="lunac-download-window__body">
        {visible.length === 0 ? (
          <div className="lunac-download-window__empty" data-testid="download-window-empty">
            {emptyText}
          </div>
        ) : (
          <ul className="lunac-download-window__rows">
            {visible.map((entry) => (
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
  );
}

export default DownloadCenterWindow;
