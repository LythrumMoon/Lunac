/** 统一下载中心的单行下载项 + 线性 SVG 图标。 */

import { formatByteSize, formatSpeed } from "./MarketDownloadRing";
import {
  SOURCE_LABELS,
  isActive,
  type DownloadAction,
  type UnifiedDownloadEntry,
} from "./floatingDownloadCenterModel";

export const ICON_DOWNLOAD = "M12 4v11|M7 11l5 5l5-5|M5 20h14";
export const ICON_PAUSE = "M8 5v14|M16 5v14";
export const ICON_RESUME = "M8 5l11 7l-11 7z";
export const ICON_CANCEL = "M6 6l12 12|M18 6L6 18";
export const ICON_FOLDER =
  "M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z";
export const ICON_REMOVE = "M4 7h16|M9 7V4h6v3|M6 7l1 13h10l1-13";
export const ICON_CLEAR = "M4 7h16|M9 7V4h6v3|M8 13l3 3l5-6";
export const ICON_COLLAPSE = "M6 15l6-6l6 6";

export function Glyph({ paths, size = 14 }: { paths: string; size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      {paths.split("|").map((d) => (
        <path key={d} d={d} />
      ))}
    </svg>
  );
}

const RING_RADIUS = 13;
const RING_CIRCUMFERENCE = 2 * Math.PI * RING_RADIUS;

export function DownloadRow({
  entry,
  onAction,
}: {
  entry: UnifiedDownloadEntry;
  onAction: (entry: UnifiedDownloadEntry, action: DownloadAction) => void;
}) {
  const hasTotal = entry.totalBytes > 0;
  const ratio = hasTotal ? Math.max(0, Math.min(1, entry.receivedBytes / entry.totalBytes)) : 0;
  const arc = hasTotal ? RING_CIRCUMFERENCE * ratio : RING_CIRCUMFERENCE * 0.26;
  const percent = hasTotal
    ? `${Math.floor(ratio * 100)}%`
    : entry.state === "downloading" || entry.state === "queued"
      ? "…"
      : "";
  const sizeText = hasTotal
    ? `${formatByteSize(entry.receivedBytes)} / ${formatByteSize(entry.totalBytes)}`
    : formatByteSize(entry.receivedBytes);
  const speedText = entry.state === "downloading" ? formatSpeed(entry.speedBytesPerSec) : "";
  const active = isActive(entry);
  const canPause = active;

  return (
    <li
      className="lunac-download-row"
      data-state={entry.state}
      data-source={entry.source}
      data-scope={entry.scope}
      data-testid={`download-item-${entry.id}`}
    >
      <span className="lunac-download-row__ring" aria-hidden="true">
        <svg viewBox="0 0 32 32" width="32" height="32">
          <circle
            className="lunac-download-row__ring-track"
            cx="16"
            cy="16"
            r={RING_RADIUS}
            fill="none"
            strokeWidth="3"
          />
          <circle
            className="lunac-download-row__ring-value"
            cx="16"
            cy="16"
            r={RING_RADIUS}
            fill="none"
            strokeWidth="3"
            strokeLinecap="round"
            strokeDasharray={`${arc} ${RING_CIRCUMFERENCE}`}
          />
        </svg>
        <span className="lunac-download-row__ring-text">{percent}</span>
      </span>
      <div className="lunac-download-row__body">
        <div className="lunac-download-row__name" title={entry.filename}>
          {entry.filename}
        </div>
        <div className="lunac-download-row__meta">
          <span className="lunac-download-row__tag" data-source={entry.source}>
            {SOURCE_LABELS[entry.source]}
          </span>
          <span className="lunac-download-row__size">{sizeText}</span>
          {speedText ? (
            <span className="lunac-download-row__speed">{speedText}</span>
          ) : entry.state === "queued" ? (
            <span className="lunac-download-row__state">排队中</span>
          ) : entry.state === "paused" ? (
            <span className="lunac-download-row__state">已暂停</span>
          ) : entry.state === "completed" ? (
            <span className="lunac-download-row__state">已完成</span>
          ) : entry.state === "cancelled" ? (
            <span className="lunac-download-row__state">已取消</span>
          ) : entry.state === "failed" ? (
            <span className="lunac-download-row__state">下载失败</span>
          ) : null}
        </div>
        {entry.error ? (
          <div className="lunac-download-row__error" role="alert">
            {entry.error}
          </div>
        ) : null}
      </div>
      <div className="lunac-download-row__actions">
        {canPause ? (
          <button
            type="button"
            className="lunac-download-row__action"
            aria-label={`${entry.state === "paused" ? "继续" : "暂停"} ${entry.filename}`}
            title={entry.state === "paused" ? "继续下载" : "暂停下载"}
            data-testid={`download-action-${entry.state === "paused" ? "resume" : "pause"}-${entry.id}`}
            onClick={() => onAction(entry, entry.state === "paused" ? "resume" : "pause")}
          >
            <Glyph paths={entry.state === "paused" ? ICON_RESUME : ICON_PAUSE} />
          </button>
        ) : null}
        {active ? (
          <button
            type="button"
            className="lunac-download-row__action"
            aria-label={`取消 ${entry.filename}`}
            title="取消下载"
            data-testid={`download-action-cancel-${entry.id}`}
            onClick={() => onAction(entry, "cancel")}
          >
            <Glyph paths={ICON_CANCEL} />
          </button>
        ) : null}
        {entry.savePath ? (
          <button
            type="button"
            className="lunac-download-row__action"
            aria-label={`在文件夹中显示 ${entry.filename}`}
            title="在文件夹中显示"
            data-testid={`download-action-reveal-${entry.id}`}
            onClick={() => onAction(entry, "reveal")}
          >
            <Glyph paths={ICON_FOLDER} />
          </button>
        ) : null}
        <button
          type="button"
          className="lunac-download-row__action"
          aria-label={`移除 ${entry.filename}`}
          title="移除记录"
          data-testid={`download-action-remove-${entry.id}`}
          onClick={() => onAction(entry, "remove")}
        >
          <Glyph paths={ICON_REMOVE} />
        </button>
      </div>
    </li>
  );
}
