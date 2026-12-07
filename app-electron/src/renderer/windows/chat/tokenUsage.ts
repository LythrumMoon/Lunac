/**
 * Session token usage accounting for the composer usage bar.
 *
 * The agent emits `usage` / `usage_delta` events with Anthropic-style token
 * fields. Keep the largest observed input context (it reflects the current
 * window) and use any advertised context window; otherwise fall back to the
 * product default so the idle state is always a clean `0% 0`.
 */

import { DEFAULT_CONTEXT_LIMIT, type TokenUsage } from "./ChatInputCard";

export const IDLE_TOKEN_USAGE: TokenUsage = { used: 0, limit: DEFAULT_CONTEXT_LIMIT };

function numberField(record: Record<string, unknown>, key: string): number {
  const value = record[key];
  return typeof value === "number" && Number.isFinite(value) && value > 0 ? Math.trunc(value) : 0;
}

function usageRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null ? (value as Record<string, unknown>) : null;
}

export function tokenUsageFromEvent(
  event: Record<string, unknown>,
  previous: TokenUsage = IDLE_TOKEN_USAGE,
): TokenUsage {
  const direct = usageRecord(event.usage) ?? usageRecord(event.usageDelta) ?? null;
  const nested = usageRecord(event.message)?.usage;
  const usage = direct ?? usageRecord(nested);
  if (!usage) {
    return previous;
  }
  const input =
    numberField(usage, "input_tokens") +
    numberField(usage, "cache_read_input_tokens") +
    numberField(usage, "cache_creation_input_tokens");
  const output = numberField(usage, "output_tokens");
  const total = numberField(usage, "total_tokens") || input + output;
  const limit =
    numberField(event, "context_window") ||
    numberField(event, "contextWindow") ||
    numberField(usage, "context_window") ||
    numberField(usage, "contextWindow") ||
    previous.limit ||
    DEFAULT_CONTEXT_LIMIT;
  return {
    used: Math.max(previous.used, total),
    limit,
  };
}
