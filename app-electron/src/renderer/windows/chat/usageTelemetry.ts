/**
 * Turn / session usage telemetry shared by the composer usage bar (`ChatInputCard`)
 * and the Preview `上下文` tab (`ContextTab`).
 *
 * Three things live here so they can never disagree:
 *
 * 1. `TurnUsage` — the FULL breakdown of one turn (`output` / `reasoning` /
 *    cache read / cache creation / cost / duration). The agent reports these on
 *    its `result` / `usage` frames; before this module only `input` and
 *    `durationMs` reached the hover popover, so the other rows showed `—`.
 * 2. Two different token numbers, kept apart on purpose:
 *    `turnTotalTokens` = 本轮总消耗 (input + output + reasoning, a SUM over the
 *    turn), and `contextUsedTokens` = 当前上下文窗口占用 (the largest observed
 *    prompt, which is what a context window is measured against). Adding them
 *    up, or showing one under the other's label, is what made the toolbar, the
 *    left token bar, the right context bar and the tab disagree.
 * 3. `contextComposition()` — the four `上下文构成` buckets. Providers rarely
 *    report the exact split, so it is estimated from real byte counts (system
 *    prompt / tool schema from the agent `init` frame, history and tool output
 *    from the transcript) and then scaled onto the context window occupancy, so
 *    the buckets always sum to the number shown above them instead of sitting
 *    at `0` while the total is non-zero.
 *
 * Every value the agent reports is ABSOLUTE, never a delta, so merging takes the
 * maximum of two observations (see `docs/forbidden.md` §32).
 */

/** Roughly 4 characters per token, the same estimate the agent uses. */
export const CHARS_PER_TOKEN = 4;

/**
 * 历史会话的上下文兜底估算：中英混合文本约 2.2 字符 / token。
 *
 * 从历史记录打开会话时，实时流不会再补发一次 `tokenUsage.used`（恒为 0），
 * `chat.db` 里恢复出来的旧 turns 也未必带 `usage.totalTokens` —— 于是
 * `上下文` 面板显示「已用 0」的空态。这里按已加载 turns 的文本字符数估出
 * 真实量级的占用，只在实时用量为 0 时兜底使用。
 */
export const HISTORY_CHARS_PER_TOKEN = 2.2;

/** One turn seen as plain text, for the history-token estimate. */
export interface HistoryTurnText {
  user?: string;
  answer?: string;
  thinking?: string;
  /** Tool cards, only their rendered output counts. */
  actions?: readonly { output?: string | undefined }[];
}

/** Characters of one turn: question + answer + thinking + tool output. */
export function turnTextChars(turn: HistoryTurnText): number {
  const chars =
    (turn.user ?? "").length +
    (turn.answer ?? "").length +
    (turn.thinking ?? "").length +
    (turn.actions ?? []).reduce((sum, action) => sum + (action.output ?? "").length, 0);
  return Math.max(0, Math.trunc(chars));
}

/** Characters → estimated tokens (`ceil(chars / 2.2)`), 0 for empty text. */
export function turnTokensFromChars(chars: number): number {
  const value = Math.max(0, Math.trunc(chars));
  return value > 0 ? Math.ceil(value / HISTORY_CHARS_PER_TOKEN) : 0;
}

/** Estimated tokens of a single restored turn. */
export function estimateTurnTokens(turn: HistoryTurnText): number {
  return turnTokensFromChars(turnTextChars(turn));
}

/** Estimated context occupancy of a restored transcript (0 when it is empty). */
export function estimateHistoryTokens(turns: readonly HistoryTurnText[]): number {
  let chars = 0;
  for (const turn of turns) {
    chars += turnTextChars(turn);
  }
  return turnTokensFromChars(chars);
}

/** Full usage breakdown of one turn, all counts absolute. */
export interface TurnUsage {
  inputTokens: number;
  outputTokens: number;
  reasoningTokens: number;
  cacheReadTokens: number;
  cacheCreationTokens: number;
  /** 0..1 ratio of input tokens served from cache. */
  cacheHitRatio: number;
  estimatedCost?: number;
  durationMs?: number;
  /** 本轮总消耗 = input + output + reasoning. */
  totalTokens: number;
}

export const EMPTY_TURN_USAGE: TurnUsage = {
  inputTokens: 0,
  outputTokens: 0,
  reasoningTokens: 0,
  cacheReadTokens: 0,
  cacheCreationTokens: 0,
  cacheHitRatio: 0,
  totalTokens: 0,
};

/** `usage` / `result` payload shapes seen across providers. */
function record(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null ? (value as Record<string, unknown>) : null;
}

function count(record0: Record<string, unknown> | null, ...keys: string[]): number | undefined {
  if (!record0) {
    return undefined;
  }
  for (const key of keys) {
    const value = record0[key];
    if (typeof value === "number" && Number.isFinite(value) && value >= 0) {
      return Math.trunc(value);
    }
  }
  return undefined;
}

/**
 * Every record an agent frame might carry usage in, most specific first.
 * `result` frames nest it under `usage`, `usage_delta` / streaming frames use
 * `usageDelta`, and OpenAI-style payloads put reasoning and cached prompt
 * tokens in `*_details` sub-objects.
 */
function usageCandidates(ev: Record<string, unknown>): Record<string, unknown>[] {
  const out: Record<string, unknown>[] = [];
  const push = (value: unknown) => {
    const candidate = record(value);
    if (candidate) {
      out.push(candidate);
    }
  };
  push(ev.usage);
  push(ev.usageDelta);
  push(ev.tokenUsage);
  push(record(ev.message)?.usage);
  push(record(ev.result)?.usage);
  push(record(record(ev.result)?.message)?.usage);
  return out;
}

/**
 * The backend's compact per-request `usage_delta` payload uses short keys:
 * `{ in, out, read, create }`. Expand them into the canonical Anthropic-style
 * names once, so every consumer (turn breakdown and the context bar) sees the
 * same numbers instead of a frame that parses as "no usage at all".
 */
const SHORT_USAGE_KEYS: ReadonlyArray<readonly [string, string]> = [
  ["input_tokens", "in"],
  ["output_tokens", "out"],
  ["cache_read_input_tokens", "read"],
  ["cache_creation_input_tokens", "create"],
];

function expandShortUsageKeys(usage: Record<string, unknown>): Record<string, unknown> {
  let changed = false;
  const expanded: Record<string, unknown> = { ...usage };
  for (const [long, short] of SHORT_USAGE_KEYS) {
    if (expanded[long] === undefined && typeof usage[short] === "number") {
      expanded[long] = usage[short];
      changed = true;
    }
  }
  return changed ? expanded : usage;
}

/** Returns `ev` unchanged unless a `usage_delta` short-key payload needed expanding. */
export function canonicalUsageEvent(ev: Record<string, unknown>): Record<string, unknown> {
  const usage = record(ev.usage);
  if (!usage) {
    return ev;
  }
  const expanded = expandShortUsageKeys(usage);
  return expanded === usage ? ev : { ...ev, usage: expanded };
}

/** One frame's breakdown; `delta` marks a per-request `usage_delta` frame. */
export interface UsageBreakdown extends Partial<TurnUsage> {
  /** `outputTokens` came from a per-request frame and must be added, not maxed. */
  delta?: boolean;
}

/**
 * Extracts the full breakdown from one agent frame.
 *
 * Returns `null` when the frame carries no usage at all, so a caller can tell
 * "this frame is not a usage frame" from "this frame reports zeros".
 */
export function usageBreakdownFromAgentEvent(
  ev: Record<string, unknown>,
): UsageBreakdown | null {
  const canonical = canonicalUsageEvent(ev);
  const isDelta = ev.type === "usage_delta";
  let seen = false;
  const merged: UsageBreakdown = {};
  const absorb = (key: keyof TurnUsage, value: number | undefined) => {
    if (value === undefined) {
      return;
    }
    seen = true;
    const previous = merged[key];
    // Absolute counts only ever grow within a turn.
    merged[key] = typeof previous === "number" ? Math.max(previous, value) : value;
  };
  for (const usage of usageCandidates(canonical)) {
    const details = record(usage.completion_tokens_details) ?? record(usage.output_tokens_details);
    const promptDetails = record(usage.prompt_tokens_details);
    absorb("inputTokens", count(usage, "input_tokens", "inputTokens", "prompt_tokens"));
    absorb("outputTokens", count(usage, "output_tokens", "outputTokens", "completion_tokens"));
    absorb(
      "reasoningTokens",
      count(usage, "reasoning_tokens", "reasoningTokens") ??
        count(details, "reasoning_tokens", "reasoningTokens"),
    );
    absorb(
      "cacheReadTokens",
      count(usage, "cache_read_input_tokens", "cacheReadInputTokens", "cache_read_tokens") ??
        count(promptDetails, "cached_tokens", "cache_read_tokens"),
    );
    absorb(
      "cacheCreationTokens",
      count(usage, "cache_creation_input_tokens", "cacheCreationInputTokens"),
    );
    const cost = usage.estimated_cost ?? usage.estimatedCost ?? usage.cost ?? usage.total_cost_usd;
    if (typeof cost === "number" && Number.isFinite(cost) && cost >= 0) {
      seen = true;
      merged.estimatedCost = Math.max(merged.estimatedCost ?? 0, cost);
    }
    const duration = usage.duration_ms ?? usage.durationMs ?? ev.duration_ms ?? ev.durationMs;
    if (typeof duration === "number" && Number.isFinite(duration) && duration >= 0) {
      seen = true;
      merged.durationMs = Math.max(merged.durationMs ?? 0, Math.trunc(duration));
    }
  }
  if (!seen) {
    return null;
  }
  if (isDelta) {
    merged.delta = true;
  }
  return merged;
}

/** Cache hit ratio over the prompt side, `0` when nothing was reported. */
export function cacheHitRatioOf(usage: {
  inputTokens: number;
  cacheReadTokens: number;
  cacheCreationTokens: number;
}): number {
  const prompt =
    Math.max(0, usage.inputTokens) +
    Math.max(0, usage.cacheReadTokens) +
    Math.max(0, usage.cacheCreationTokens);
  if (prompt <= 0) {
    return 0;
  }
  return Math.min(1, Math.max(0, usage.cacheReadTokens / prompt));
}

/**
 * Merges one observation into a turn's breakdown. Absolute counts are kept by
 * maximum; a per-request `usage_delta` frame instead ADDS its output tokens,
 * because several LLM requests inside one turn each produce their own output.
 * Prompt-side tokens stay maximal (the latest request's context occupancy), and
 * the terminal `result` frame still wins through the same `max` rule.
 */
export function mergeTurnUsage(
  previous: TurnUsage | undefined,
  patch: UsageBreakdown | null,
): TurnUsage {
  const base = previous ?? EMPTY_TURN_USAGE;
  if (!patch) {
    return base;
  }
  const max = (left: number, right: number | undefined) =>
    right === undefined ? left : Math.max(left, right);
  const inputTokens = max(base.inputTokens, patch.inputTokens);
  // `usage_delta` is emitted once per request; sum those outputs rather than
  // throwing away every request but the largest one.
  const outputTokens = patch.delta
    ? base.outputTokens + Math.max(0, patch.outputTokens ?? 0)
    : max(base.outputTokens, patch.outputTokens);
  const reasoningTokens = max(base.reasoningTokens, patch.reasoningTokens);
  const cacheReadTokens = max(base.cacheReadTokens, patch.cacheReadTokens);
  const cacheCreationTokens = max(base.cacheCreationTokens, patch.cacheCreationTokens);
  return {
    inputTokens,
    outputTokens,
    reasoningTokens,
    cacheReadTokens,
    cacheCreationTokens,
    cacheHitRatio:
      patch.cacheHitRatio ??
      cacheHitRatioOf({ inputTokens, cacheReadTokens, cacheCreationTokens }),
    estimatedCost: patch.estimatedCost ?? base.estimatedCost,
    durationMs: patch.durationMs ?? base.durationMs,
    totalTokens: inputTokens + outputTokens + reasoningTokens,
  };
}

/** 本轮总消耗 for a breakdown; the single definition every surface uses. */
export function turnConsumptionTotal(usage?: TurnUsage | null): number {
  if (!usage) {
    return 0;
  }
  return Math.max(
    0,
    Math.trunc(usage.inputTokens + usage.outputTokens + usage.reasoningTokens),
  );
}

/** Reads a persisted `usage` blob back off a `chat.db` turn. */
export function turnUsageFromHistory(value: unknown): TurnUsage | undefined {
  const item = record(value);
  if (!item) {
    return undefined;
  }
  const inputTokens = count(item, "inputTokens", "input_tokens") ?? 0;
  const outputTokens = count(item, "outputTokens", "output_tokens") ?? 0;
  const reasoningTokens = count(item, "reasoningTokens", "reasoning_tokens") ?? 0;
  const cacheReadTokens = count(item, "cacheReadTokens", "cache_read_tokens") ?? 0;
  const cacheCreationTokens = count(item, "cacheCreationTokens", "cache_creation_tokens") ?? 0;
  if (
    inputTokens + outputTokens + reasoningTokens + cacheReadTokens + cacheCreationTokens ===
    0
  ) {
    return undefined;
  }
  const cost = item.estimatedCost;
  const duration = item.durationMs;
  return {
    inputTokens,
    outputTokens,
    reasoningTokens,
    cacheReadTokens,
    cacheCreationTokens,
    cacheHitRatio:
      typeof item.cacheHitRatio === "number" && Number.isFinite(item.cacheHitRatio)
        ? Math.min(1, Math.max(0, item.cacheHitRatio))
        : cacheHitRatioOf({ inputTokens, cacheReadTokens, cacheCreationTokens }),
    estimatedCost:
      typeof cost === "number" && Number.isFinite(cost) && cost >= 0 ? cost : undefined,
    durationMs:
      typeof duration === "number" && Number.isFinite(duration) && duration >= 0
        ? Math.trunc(duration)
        : undefined,
    totalTokens: inputTokens + outputTokens + reasoningTokens,
  };
}

/** The four `上下文构成` buckets, in display order. */
export interface ContextComposition {
  systemPrefixTokens: number;
  toolSchemaTokens: number;
  historyTokens: number;
  toolOutputTokens: number;
  /** Sum of the four buckets; equals the token total they were scaled onto. */
  totalTokens: number;
}

export interface ContextCompositionSource {
  /** Context-window occupancy the buckets are scaled onto (see module note 2). */
  contextTokens: number;
  systemPromptChars?: number;
  toolSchemaChars?: number;
  historyChars?: number;
  toolOutputChars?: number;
}

/**
 * Bucket weights used when a session has no measurable content yet (a restored
 * session whose transcript carries no tool output, for instance). They are still
 * a split of REAL context occupancy, never invented tokens.
 */
const FALLBACK_WEIGHTS = [0.08, 0.06, 0.62, 0.24] as const;

/**
 * Turns measured characters into the four composition buckets.
 *
 * Byte counts win when they exist (they are real evidence: the `init` frame's
 * system prompt / tool schema and the transcript's own text). The result is then
 * scaled onto `contextTokens` so the stacked bar and its `N 词元` header agree
 * with the上下文 numbers above it, and the remainder lands on the last bucket so
 * the four values sum exactly.
 */
export function contextComposition(source: ContextCompositionSource): ContextComposition {
  const contextTokens = Math.max(0, Math.trunc(source.contextTokens));
  const chars = [
    Math.max(0, Math.trunc(source.systemPromptChars ?? 0)),
    Math.max(0, Math.trunc(source.toolSchemaChars ?? 0)),
    Math.max(0, Math.trunc(source.historyChars ?? 0)),
    Math.max(0, Math.trunc(source.toolOutputChars ?? 0)),
  ];
  if (contextTokens <= 0) {
    return {
      systemPrefixTokens: 0,
      toolSchemaTokens: 0,
      historyTokens: 0,
      toolOutputTokens: 0,
      totalTokens: 0,
    };
  }
  const charTotal = chars.reduce((sum, value) => sum + value, 0);
  const weights =
    charTotal > 0 ? chars.map((value) => value / charTotal) : [...FALLBACK_WEIGHTS];
  const tokens = [
    Math.round(contextTokens * weights[0]),
    Math.round(contextTokens * weights[1]),
    Math.round(contextTokens * weights[2]),
    0,
  ];
  // The last bucket absorbs the rounding remainder so the sum is exact.
  tokens[3] = contextTokens - tokens[0] - tokens[1] - tokens[2];
  return {
    systemPrefixTokens: tokens[0],
    toolSchemaTokens: tokens[1],
    historyTokens: tokens[2],
    toolOutputTokens: tokens[3],
    totalTokens: contextTokens,
  };
}

/** One turn as the session summary needs to see it. */
export interface TurnTelemetrySource {
  user?: string;
  answer: string;
  usage?: TurnUsage;
  /** Characters of tool output rendered by this turn, when known. */
  toolOutputChars?: number;
}

export interface SessionTelemetry {
  inputTokens: number;
  outputTokens: number;
  reasoningTokens: number;
  cacheReadTokens: number;
  cacheCreationTokens: number;
  cacheHitRatio: number;
  estimatedCost?: number;
  /** 本轮总消耗 of the newest turn. */
  turnTotalTokens: number;
  /** 当前上下文窗口占用, passed through from the usage tracker. */
  contextUsedTokens: number;
  userMessages: number;
  assistantMessages: number;
  /** 消息数 = 用户消息 + 助手消息 (NOT the structured turn count). */
  messageCount: number;
  composition: ContextComposition;
}

export interface SessionTelemetryInput {
  turns: readonly TurnTelemetrySource[];
  /** Context-window occupancy from the token usage tracker. */
  contextUsedTokens: number;
  /** Character counts captured from the agent `init` frame. */
  systemPromptChars?: number;
  toolSchemaChars?: number;
}

/**
 * Aggregates a session's turns into the numbers both the composer capsule and
 * the `上下文` tab display, so the two can never drift apart.
 */
export function sessionTelemetry(input: SessionTelemetryInput): SessionTelemetry {
  const turns = input.turns;
  let inputTokens = 0;
  let outputTokens = 0;
  let reasoningTokens = 0;
  let cacheReadTokens = 0;
  let cacheCreationTokens = 0;
  let estimatedCost: number | undefined;
  let historyChars = 0;
  let toolOutputChars = 0;
  let userMessages = 0;
  let assistantMessages = 0;
  for (const turn of turns) {
    const usage = turn.usage;
    if (usage) {
      inputTokens += usage.inputTokens;
      outputTokens += usage.outputTokens;
      reasoningTokens += usage.reasoningTokens;
      cacheReadTokens += usage.cacheReadTokens;
      cacheCreationTokens += usage.cacheCreationTokens;
      if (usage.estimatedCost !== undefined) {
        estimatedCost = (estimatedCost ?? 0) + usage.estimatedCost;
      }
    }
    const question = (turn.user ?? "").trim();
    const answer = (turn.answer ?? "").trim();
    if (question) {
      userMessages += 1;
    }
    if (answer) {
      assistantMessages += 1;
    }
    historyChars += question.length + answer.length;
    toolOutputChars += Math.max(0, Math.trunc(turn.toolOutputChars ?? 0));
  }
  const lastTurn = turns[turns.length - 1];
  const composition = contextComposition({
    // Occupancy is measured on the prompt side, so fall back to it when the
    // tracker has not reported a window yet.
    contextTokens: Math.max(0, Math.trunc(input.contextUsedTokens)),
    systemPromptChars: input.systemPromptChars,
    toolSchemaChars: input.toolSchemaChars,
    historyChars,
    toolOutputChars,
  });
  return {
    inputTokens,
    outputTokens,
    reasoningTokens,
    cacheReadTokens,
    cacheCreationTokens,
    cacheHitRatio: cacheHitRatioOf({
      inputTokens,
      cacheReadTokens,
      cacheCreationTokens,
    }),
    estimatedCost,
    turnTotalTokens: turnConsumptionTotal(lastTurn?.usage),
    contextUsedTokens: Math.max(0, Math.trunc(input.contextUsedTokens)),
    userMessages,
    assistantMessages,
    messageCount: userMessages + assistantMessages,
    composition,
  };
}

/** Shortest form of an endpoint host: strips scheme, path and credentials. */
export function hostOfUrl(url?: string): string {
  const raw = (url ?? "").trim();
  if (!raw) {
    return "";
  }
  const withoutScheme = raw.replace(/^[a-zA-Z][a-zA-Z0-9+.-]*:\/\//, "");
  const authority = withoutScheme.split("/")[0] ?? "";
  const hostPort = authority.includes("@")
    ? authority.slice(authority.lastIndexOf("@") + 1)
    : authority;
  return hostPort.trim();
}

/**
 * 提供商 shown by the `上下文` tab: the profile's provider name, else the
 * endpoint host (`opencode.ai`, `api.deepseek.com`), else the profile name.
 *
 * Before this the tab read `activeModelProfile.provider` alone, which every
 * custom / OpenAI-compatible profile leaves empty — hence the permanent `—`.
 */
export function providerLabelFor(
  profile?: { provider?: string; url?: string; name?: string } | null,
): string | undefined {
  if (!profile) {
    return undefined;
  }
  const provider = (profile.provider ?? "").trim();
  if (provider) {
    return provider;
  }
  const host = hostOfUrl(profile.url);
  if (host) {
    return host;
  }
  const name = (profile.name ?? "").trim();
  return name || undefined;
}
