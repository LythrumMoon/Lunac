/**
 * 用量 / 上下文数字格式化与进度换算。
 */

import type { TokenUsage } from "./types";

export const DEFAULT_CONTEXT_LIMIT = 200_000;

export function contextUsagePercent(usage?: TokenUsage): number {
  if (!usage || usage.used <= 0) {
    return 0;
  }
  const limit = Math.max(1, Math.trunc(usage.limit ?? DEFAULT_CONTEXT_LIMIT));
  return Math.max(0, Math.min(100, Math.round((usage.used / limit) * 100)));
}

export function formatTokenCount(value: number): string {
  const count = Math.max(0, Math.trunc(Number.isFinite(value) ? value : 0));
  if (count < 1000) {
    return String(count);
  }
  if (count < 1_000_000) {
    return `${(count / 1000).toFixed(count < 100_000 ? 1 : 0)}k`;
  }
  return `${(count / 1_000_000).toFixed(1)}m`;
}

/** `1.2s` / `2m 3s`; unknown durations stay a plain dash. */
export function formatUsageDuration(value?: number): string {
  if (value === undefined || !Number.isFinite(value) || value < 0) {
    return "—";
  }
  if (value < 1000) {
    return `${Math.round(value)}ms`;
  }
  const seconds = value / 1000;
  if (seconds < 60) {
    return `${seconds.toFixed(1)}s`;
  }
  const minutes = Math.floor(seconds / 60);
  const rest = Math.round(seconds % 60);
  return `${minutes}m ${rest}s`;
}

/** Unknown token counts stay a dash so a missing host metric is never `0`. */
export function formatUsageTokens(value?: number): string {
  return value === undefined ? "—" : formatTokenCount(value);
}

/** Cache hit ratio, defined as 0..1 but tolerant of an already-scaled percent. */
export function formatCacheHitRatio(value?: number): string {
  if (value === undefined || !Number.isFinite(value) || value < 0) {
    return "—";
  }
  const percent = value <= 1 ? value * 100 : value;
  return `${Number(percent.toFixed(1))}%`;
}

/** Estimated cost in the currency unit reported by the host. */
export function formatEstimatedCost(value?: number): string {
  if (value === undefined || !Number.isFinite(value) || value < 0) {
    return "—";
  }
  return `$${value.toFixed(value >= 1 ? 2 : 4)}`;
}
