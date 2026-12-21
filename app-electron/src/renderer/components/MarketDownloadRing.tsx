/**
 * Ring-shaped download progress control for the external plugin market.
 *
 * A 44px SVG ring shows the percentage (or, without a known `total`, a spinning
 * arc plus the downloaded byte count). The left-hand caption carries the live
 * speed and `downloaded / total`, hovering the ring swaps the centre label for a
 * pause / resume button, and the cancel button sits on the right at all times.
 *
 * This module also owns the shared market progress helpers (`formatByteSize`,
 * `percentText`, `formatSpeed`) and `useMarketInstallProgress`, which keeps
 * `downloaded` / `total` / `phase` / `paused` in sync with
 * `GET /api/market/installing` (400ms poll while a download is running) and
 * posts `POST /api/market/pause` / `POST /api/market/cancel`.
 */

import { useCallback, useEffect, useRef, useState } from "react";

import { daemonGetJson, daemonPostJson } from "../api/daemonBridge";
import type { MarketProgress } from "../windows/plugins/MarketWindow";

export const MARKET_INSTALLING_ROUTE = "/api/market/installing";
export const MARKET_PAUSE_ROUTE = "/api/market/pause";
export const MARKET_CANCEL_ROUTE = "/api/market/cancel";
/** Live-progress sampling cadence while a download is active. */
export const MARKET_POLL_MS = 400;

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

/** `bytesPerSecond` -> `2.4 MB/s`; empty when there is nothing to show yet. */
export function formatSpeed(bytesPerSecond: number): string {
  if (!Number.isFinite(bytesPerSecond) || bytesPerSecond <= 0) {
    return "";
  }
  return `${formatByteSize(bytesPerSecond)}/s`;
}

export interface MarketInstallLive {
  /** Latest daemon snapshot, or `null` before the first successful sample. */
  progress: MarketProgress | null;
  /** Bytes per second derived from two adjacent samples. */
  speed: number;
  /** Polls `GET /api/market/installing` once, right now. */
  refresh: () => Promise<MarketProgress | null>;
  /** `POST /api/market/pause` with `{ paused }`. */
  setPaused: (paused: boolean) => Promise<void>;
  /** `POST /api/market/cancel`. */
  cancel: () => Promise<void>;
}

/**
 * Keeps install progress in sync with the daemon: one check on mount, then a
 * 400ms poll for as long as a download is active (the WS stream is optional and
 * this HTTP snapshot is the reconnect-safe source of truth).
 */
export function useMarketInstallProgress(enabled: boolean): MarketInstallLive {
  const [progress, setProgress] = useState<MarketProgress | null>(null);
  const [speed, setSpeed] = useState(0);
  const sample = useRef<{ at: number; downloaded: number } | null>(null);
  const mounted = useRef(true);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const report = useCallback((next: MarketProgress) => {
    const now = Date.now();
    if (next.active && !next.paused) {
      const previous = sample.current;
      if (previous && now > previous.at) {
        const instant = ((next.downloaded - previous.downloaded) * 1000) / (now - previous.at);
        // Keep the last non-zero figure so one quiet sample does not flash 0.
        if (instant > 0) {
          setSpeed(instant);
        }
      }
      sample.current = { at: now, downloaded: next.downloaded };
    } else {
      sample.current = null;
      setSpeed(0);
    }
    setProgress(next);
  }, []);

  const refresh = useCallback(async (): Promise<MarketProgress | null> => {
    try {
      const payload = await daemonGetJson<{ progress?: MarketProgress }>(MARKET_INSTALLING_ROUTE);
      const next = payload?.progress;
      if (next && typeof next === "object" && mounted.current) {
        report(next);
        return next;
      }
    } catch (error) {
      // The daemon may still be starting up; the next poll retries.
      console.error("[market] 读取安装进度失败", error);
    }
    return null;
  }, [report]);

  const active = progress?.active === true;

  useEffect(() => {
    if (!enabled) {
      return;
    }
    void refresh();
  }, [enabled, refresh]);

  useEffect(() => {
    if (!enabled || !active) {
      return;
    }
    const timer = window.setInterval(() => {
      void refresh();
    }, MARKET_POLL_MS);
    return () => window.clearInterval(timer);
  }, [enabled, active, refresh]);

  const setPaused = useCallback(
    async (paused: boolean) => {
      setProgress((current) => (current ? { ...current, paused } : current));
      try {
        await daemonPostJson(MARKET_PAUSE_ROUTE, { paused });
      } catch (error) {
        console.error("[market] 暂停状态没能写入", error);
      }
      await refresh();
    },
    [refresh],
  );

  const cancel = useCallback(async () => {
    try {
      await daemonPostJson(MARKET_CANCEL_ROUTE, {});
    } catch (error) {
      console.error("[market] 取消请求没能送到", error);
    }
    await refresh();
  }, [refresh]);

  return { progress, speed, refresh, setPaused, cancel };
}

const RING_SIZE = 44;
const RING_RADIUS = 18;
const RING_STROKE = 4;
const RING_CIRCUMFERENCE = 2 * Math.PI * RING_RADIUS;

export interface MarketDownloadRingProps {
  downloaded: number;
  total: number;
  paused: boolean;
  /** Bytes per second; `0` hides the speed caption. */
  speed?: number;
  /** 连上之前（刚点下「下载」、还没拿到第一个字节）显示的文案，默认「连接中… 0%」。 */
  connecting?: string;
  /** Accessible name prefix, e.g. the plugin name. */
  label?: string;
  onPauseChange?: (paused: boolean) => void;
  onCancel?: () => void;
}

function PauseGlyph() {
  return (
    <svg viewBox="0 0 16 16" width="13" height="13" aria-hidden="true" focusable="false">
      <rect x="4" y="3" width="3" height="10" rx="1" fill="currentColor" />
      <rect x="9" y="3" width="3" height="10" rx="1" fill="currentColor" />
    </svg>
  );
}

function ResumeGlyph() {
  return (
    <svg viewBox="0 0 16 16" width="13" height="13" aria-hidden="true" focusable="false">
      <path
        d="M5 3.2v9.6a.6.6 0 0 0 .92.5l7-4.8a.6.6 0 0 0 0-1l-7-4.8A.6.6 0 0 0 5 3.2Z"
        fill="currentColor"
      />
    </svg>
  );
}

export function MarketDownloadRing({
  downloaded,
  total,
  paused,
  speed = 0,
  connecting = "连接中… 0%",
  label = "下载",
  onPauseChange,
  onCancel,
}: MarketDownloadRingProps) {
  const hasTotal = Number.isFinite(total) && total > 0;
  const ratio = hasTotal ? Math.max(0, Math.min(1, downloaded / total)) : 0;
  const percent = percentText(total, downloaded);
  const arc = hasTotal ? RING_CIRCUMFERENCE * ratio : RING_CIRCUMFERENCE * 0.28;
  // 还没有字节也没有总量时（刚点下「下载」的那一刻），中心与左侧文案都要能
  // 说明「正在连」而不是空着 —— 乐观进度就靠这一层。
  const waiting = !hasTotal && downloaded <= 0;
  const caption = [
    paused ? "" : formatSpeed(speed),
    hasTotal
      ? `${formatByteSize(downloaded)} / ${formatByteSize(total)}`
      : formatByteSize(downloaded),
  ]
    .filter(Boolean)
    .join(" · ");
  const captionText = waiting ? connecting : caption;
  const centerText = hasTotal ? percent : waiting ? "0%" : formatByteSize(downloaded);

  return (
    <span
      className="lunac-ring"
      role="group"
      aria-label={`${label}进度`}
      data-paused={paused ? "true" : "false"}
      data-indeterminate={hasTotal ? "false" : "true"}
    >
      <span className="lunac-ring__caption">{captionText}</span>
      <span className="lunac-ring__dial">
        <svg
          viewBox="0 0 44 44"
          width={RING_SIZE}
          height={RING_SIZE}
          aria-hidden="true"
          focusable="false"
        >
          <circle
            className="lunac-ring__track"
            cx="22"
            cy="22"
            r={RING_RADIUS}
            fill="none"
            strokeWidth={RING_STROKE}
          />
          <circle
            className="lunac-ring__value"
            cx="22"
            cy="22"
            r={RING_RADIUS}
            fill="none"
            strokeWidth={RING_STROKE}
            strokeLinecap="round"
            strokeDasharray={`${arc} ${RING_CIRCUMFERENCE}`}
          />
        </svg>
        <span className="lunac-ring__center">
          <span className="lunac-ring__text">{centerText}</span>
          <button
            type="button"
            className="lunac-ring__toggle"
            aria-label={`${paused ? "继续" : "暂停"} ${label}`}
            title={paused ? "继续下载" : "暂停下载"}
            onClick={() => onPauseChange?.(!paused)}
          >
            {paused ? <ResumeGlyph /> : <PauseGlyph />}
          </button>
        </span>
      </span>
      <button
        type="button"
        className="lunac-ring__cancel"
        aria-label={`取消 ${label}`}
        title="取消下载"
        onClick={() => onCancel?.()}
      >
        取消
      </button>
    </span>
  );
}