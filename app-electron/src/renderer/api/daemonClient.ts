/**
 * Typed HTTP client for the loopback `lunac-daemon`.
 *
 * The daemon prints one `{port, token, pid}` handshake line; Electron's main
 * process forwards it through the preload bridge. Every request carries the
 * Bearer token. WebSocket URLs use `?token=` because the browser WebSocket API
 * cannot set an Authorization header.
 */

import type {
  AgentEventsResponse,
  AgentMutationResponse,
  AgentSendRequest,
  AgentSlot,
  AgentSlotsResponse,
  AgentStatusResponse,
  ApiErrorBody,
  DaemonHandshake,
  HealthResponse,
  MindProposal,
  MindProposalsEnvelope,
} from "./types";

/**
 * Largest body worth sending with `keepalive: true`.
 *
 * The spec caps the TOTAL body of every in-flight keepalive request at 64 KiB
 * (Chromium enforces it per page, Firefox at the same number). Past that the
 * fetch rejects immediately — it is not a network failure the caller can retry
 * after a delay, the request is never sent. A finished chat transcript is far
 * bigger than that (one turn carries the answer, thinking and every tool card),
 * so `keepalive` on that POST dropped exactly the newest answer while the
 * screen already showed it. Kept a little under the cap to leave room for the
 * headers counted on some builds.
 */
export const KEEPALIVE_BODY_MAX_BYTES = 60 * 1024;

/** UTF-8 byte length of a request body string (not `String.length`). */
function bodyByteLength(body: string): number {
  if (typeof TextEncoder !== "undefined") {
    return new TextEncoder().encode(body).length;
  }
  return Buffer.byteLength(body, "utf8");
}

export class DaemonError extends Error {
  readonly status: number;
  readonly body: unknown;

  constructor(status: number, body: unknown, message?: string) {
    super(message ?? `lunac-daemon request failed with ${status}`);
    this.name = "DaemonError";
    this.status = status;
    this.body = body;
  }
}

export interface DaemonClientOptions {
  handshake: DaemonHandshake;
  baseUrl?: string;
  fetchImpl?: typeof fetch;
}

export interface RequestOptions {
  method?: "GET" | "POST" | "PUT" | "DELETE";
  body?: unknown;
  signal?: AbortSignal;
  /** Let the request outlive the page (a quit right after a finished turn). */
  keepalive?: boolean;
}

/** M8 dual-snapshot rewind scope; mirrors `RewindMode` in `agent.rs`. */
export type RewindMode = "chat_only" | "files_only" | "both";

/** One file diff reported by `POST /api/agent/session/:id/rewind` (dry run). */
export interface RewindFileDiff {
  path: string;
  changed: boolean;
  existedTarget: boolean;
  targetSha256: string | null;
  currentSha256: string | null;
}

/** Transcript truncation preview of a rewind. */
export interface RewindChatPreview {
  currentTurns: number;
  targetTurns: number;
  currentMessages: number;
  targetMessages: number;
  messagesRemoved: number;
}

/** `dryRun: true` answer from the rewind route (no `ok` field in the body). */
export interface RewindPreview {
  turn: number;
  mode: RewindMode;
  dryRun: boolean;
  files: RewindFileDiff[];
  changedFiles: number;
  chat: RewindChatPreview;
  checkpointFilesSaved: number;
}

export interface RewindSessionRequest {
  /** 1-based turn number: keep the transcript through this user turn. */
  turn: number;
  mode?: RewindMode;
  dryRun?: boolean;
}

/** Non-dry-run answer: the preview plus what was actually restored. */
export interface RewindSessionResult extends RewindPreview {
  ok: true;
  filesRestored: number;
  /** Path of the protective pre-rewind snapshot (empty when unavailable). */
  preRewindBackup: string;
  rewind_restore_ms: number;
  preview: RewindPreview;
}

export interface ForkSessionRequest {
  /** 1-based turn number the new branch starts from. */
  turn: number;
  newSessionId?: string;
}

export interface ForkSessionResult {
  ok: true;
  sessionId: string;
  forkedFrom: string;
  turn: number;
  turns: number;
  messageCount: number;
  checkpointFilesCopied: number;
}

/** M9 subagent workspace mode as reported by `/api/agent/subagents/worktrees`. */
export type SubagentWorkspaceMode = "worktree" | "readonly";

/** Current merge state of one subagent worktree. */
export type WorktreeMergeStatus =
  | "running"
  | "pending"
  | "merged"
  | "conflict"
  | "readonly";

/** One structured conflict file reported by the M9 three-way merge. */
export interface WorktreeConflictReport {
  childId: string;
  path: string;
  /** `overlapping_edits` / `add_add` / `delete_modify` / `binary_or_unmergeable` / ... */
  reason: string;
  baseSha256: string;
  oursSha256: string;
  theirsSha256: string;
  /** Bounded conflict marker body; empty when the file is not text-mergeable. */
  conflictMarkers: string;
}

/** M9 worktree metrics snapshot (`WorktreeMetricsSnapshot`, camelCase). */
export interface WorktreeMetricsSnapshot {
  worktreeCreateMs: number;
  worktreeCleanupMs: number;
  orphanWorktreeReclaimed: number;
  mergeCleanCount: number;
  mergeConflictCount: number;
}

/** One subagent row plus its worktree / merge state. */
export interface SubagentWorktreeItem {
  childId: string;
  parentSessionId: string;
  role: string;
  profile: string;
  workspaceMode: SubagentWorkspaceMode;
  state: string;
  worktreePath: string;
  changedFiles: string[];
  appliedFiles: string[];
  mergeStatus: WorktreeMergeStatus;
  mergeError: string;
  conflicts: WorktreeConflictReport[];
  startedAtMs: number;
  finishedAtMs: number;
  elapsedMs: number;
  exitCode: number | null;
  error: string;
}

export interface SubagentWorktreesResponse {
  ok?: boolean;
  items?: SubagentWorktreeItem[];
  metrics?: WorktreeMetricsSnapshot;
}

/** F3：`/api/workspace/diff` 的一行差异（缺侧行号表示该侧没有这一行）。 */
export interface WorkspaceDiffLine {
  kind: "add" | "del" | "ctx";
  text: string;
  oldLine?: number;
  newLine?: number;
}

/**
 * F3：`POST /api/agent/{slot}/compact` 的结构化回执。
 *
 * `status: "idle"`（`idle: true`）表示该会话此刻没有运行中的 agent 子进程 ——
 * 这不是错误：上下文面板就地显示提示，绝不往对话流里插假助手气泡。
 */
export interface AgentCompactResponse {
  ok?: boolean;
  slot?: string;
  dispatched?: boolean;
  idle?: boolean;
  status?: "idle" | "dispatched" | string;
  message?: string;
  error?: string;
}

export interface WorkspaceDiffHunk {
  header?: string;
  lines: WorkspaceDiffLine[];
}

/** F3：`/api/workspace/diff` 的真实文件差异（基线 → 当前磁盘内容）。 */
export interface WorkspaceDiffResponse {
  ok?: boolean;
  error?: string;
  path?: string;
  workspace?: string;
  relativePath?: string | null;
  /** `A` 新增 / `M` 修改 / `D` 删除。 */
  status?: string;
  /** `baseline`（git HEAD 或检查点快照）或 `none`（确实是新文件）。 */
  source?: string;
  original?: string;
  modified?: string;
  additions?: number;
  deletions?: number;
  /** 1-based：`modified` 侧第一条改动行的行号（0 = 没有改动）。 */
  firstChangedLine?: number;
  truncated?: boolean;
  hunks?: WorkspaceDiffHunk[];
}

/** M10 三档路由槽位；空字符串 / 缺省 = 跟随当前模型。 */
export type RoutingTierId = "fast" | "balanced" | "deep";

export interface ModelRoutingTiers {
  fast?: string | null;
  balanced?: string | null;
  deep?: string | null;
}

/** 会话硬预算：80% 预警、100% 自动暂停。 */
export interface ModelRoutingBudget {
  maxCostCny?: number | null;
  maxTokens?: number | null;
}

/** `config/ai/routing.json` 的界面形状。 */
export interface ModelRoutingConfig {
  tiers: ModelRoutingTiers;
  /** 有序容灾降级链（模型 id），顺序即优先级。 */
  fallbackChain: string[];
  budget: ModelRoutingBudget;
  /** 力工（`balanced` 槽位）免深度思考：开着时执行类请求不带思考预算。 */
  workerNoThinking?: boolean;
}

export interface ModelRoutingSnapshot {
  ok?: boolean;
  /** 用户是否真的保存过配置（false = 读取到的是空默认值）。 */
  configured: boolean;
  config: ModelRoutingConfig;
  path: string;
}

export const EMPTY_MODEL_ROUTING: ModelRoutingConfig = {
  tiers: {},
  fallbackChain: [],
  budget: {},
};

function routingText(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

function routingOptionalNumber(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) && value > 0 ? value : null;
}

/** Normalizes a daemon payload into the pane's exact shape. */
export function normalizeModelRouting(value: unknown): ModelRoutingConfig {
  const record = value && typeof value === "object" ? (value as Record<string, unknown>) : {};
  const tiers = record.tiers && typeof record.tiers === "object"
    ? (record.tiers as Record<string, unknown>)
    : {};
  const budget = record.budget && typeof record.budget === "object"
    ? (record.budget as Record<string, unknown>)
    : {};
  const chain = Array.isArray(record.fallbackChain)
    ? record.fallbackChain
        .map((entry) => routingText(entry))
        .filter((entry, index, all) => entry.length > 0 && all.indexOf(entry) === index)
    : [];
  const config: ModelRoutingConfig = {
    tiers: {},
    fallbackChain: chain,
    budget: {},
  };
  for (const tier of ["fast", "balanced", "deep"] as const) {
    const id = routingText(tiers[tier]);
    if (id) {
      config.tiers[tier] = id;
    }
  }
  const maxCostCny = routingOptionalNumber(budget.maxCostCny);
  if (maxCostCny !== null) {
    config.budget.maxCostCny = maxCostCny;
  }
  const maxTokens = routingOptionalNumber(budget.maxTokens);
  if (maxTokens !== null) {
    config.budget.maxTokens = maxTokens;
  }
  if (record.workerNoThinking === true) {
    config.workerNoThinking = true;
  }
  return config;
}

export class DaemonClient {
  readonly handshake: DaemonHandshake;
  readonly baseUrl: string;
  private readonly fetchImpl: typeof fetch;

  constructor(options: DaemonClientOptions) {
    this.handshake = options.handshake;
    this.baseUrl = options.baseUrl ?? `http://127.0.0.1:${options.handshake.port}`;
    this.fetchImpl =
      options.fetchImpl ?? ((input, init) => globalThis.fetch(input, init));
  }

  get token(): string {
    return this.handshake.token;
  }

  private async request<T>(path: string, options: RequestOptions = {}): Promise<T> {
    const headers: Record<string, string> = {
      Authorization: `Bearer ${this.token}`,
      Accept: "application/json",
    };
    const body = options.body === undefined ? undefined : JSON.stringify(options.body);
    if (body !== undefined) {
      headers["Content-Type"] = "application/json";
    }
    // A body over the keepalive budget must NOT be sent with `keepalive`: the
    // browser would reject the whole request and the caller's `.catch` would
    // swallow it, so the write silently never happened. A normal POST is still
    // cancelled by a quit — but that only loses a save the user is about to
    // repeat, whereas a rejected keepalive loses it every single turn.
    const keepalive =
      options.keepalive === true &&
      (body === undefined || bodyByteLength(body) <= KEEPALIVE_BODY_MAX_BYTES);
    const response = await this.fetchImpl(`${this.baseUrl}${path}`, {
      method: options.method ?? "GET",
      headers,
      body,
      signal: options.signal,
      keepalive,
    });
    const text = await response.text();
    let parsed: unknown = text;
    if (text.length > 0) {
      try {
        parsed = JSON.parse(text);
      } catch {
        // Keep the raw text; the daemon always returns JSON on success.
      }
    }
    if (!response.ok) {
      const error = parsed as ApiErrorBody | undefined;
      throw new DaemonError(
        response.status,
        parsed,
        error && typeof error.error === "string" ? error.error : undefined,
      );
    }
    return parsed as T;
  }

  health(signal?: AbortSignal): Promise<HealthResponse> {
    return this.request<HealthResponse>("/health", { signal });
  }

  agentSlots(signal?: AbortSignal): Promise<AgentSlotsResponse> {
    return this.request<AgentSlotsResponse>("/api/agent/slots", { signal });
  }

  agentStatus(slot: AgentSlot, signal?: AbortSignal): Promise<AgentStatusResponse> {
    return this.request<AgentStatusResponse>(`/api/agent/${encodeURIComponent(slot)}/status`, {
      signal,
    });
  }

  agentStart(
    slot: AgentSlot,
    payload?: string | AgentSendRequest,
    signal?: AbortSignal,
  ): Promise<AgentMutationResponse> {
    const body = typeof payload === "string" ? { line: payload } : payload;
    return this.request<AgentMutationResponse>(`/api/agent/${encodeURIComponent(slot)}/start`, {
      method: "POST",
      body,
      signal,
    });
  }

  agentStop(slot: AgentSlot, signal?: AbortSignal): Promise<AgentMutationResponse> {
    return this.request<AgentMutationResponse>(`/api/agent/${encodeURIComponent(slot)}/stop`, {
      method: "POST",
      signal,
    });
  }

  agentSend(
    slot: AgentSlot,
    payload: string | AgentSendRequest,
    signal?: AbortSignal,
  ): Promise<AgentMutationResponse> {
    const body = typeof payload === "string" ? { line: payload } : payload;
    return this.request<AgentMutationResponse>(`/api/agent/${encodeURIComponent(slot)}/send`, {
      method: "POST",
      body,
      signal,
    });
  }

  /**
   * B6：请求后端压缩该 slot 的会话上下文；`focus` 是可选的关注点提示。
   *
   * `opts.sessionId` / `cwd` / `modelId` 让后端在会话空闲（没有运行中的
   * agent 子进程）时，也能带着该会话历史自动拉起一个 agent 完成压缩 ——
   * 只传 `focus` 时后端只知道「当前活着的那个槽」，历史会话根本压不了。
   */
  compactAgent(
    slot: string,
    focus?: string,
    opts?: { sessionId?: string | undefined; cwd?: string | undefined; modelId?: string | undefined },
  ): Promise<AgentCompactResponse> {
    const trimmed = focus?.trim();
    const body: Record<string, unknown> = {};
    if (trimmed) {
      body.focus = trimmed;
    }
    if (opts?.sessionId) {
      body.sessionId = opts.sessionId;
    }
    if (opts?.cwd) {
      body.cwd = opts.cwd;
    }
    if (opts?.modelId) {
      body.modelId = opts.modelId;
    }
    return this.request<AgentCompactResponse>(
      `/api/agent/${encodeURIComponent(slot)}/compact`,
      { method: "POST", body },
    );
  }

  agentApproval(
    slot: AgentSlot,
    payload: AgentSendRequest,
    signal?: AbortSignal,
  ): Promise<AgentMutationResponse> {
    return this.request<AgentMutationResponse>(
      `/api/agent/${encodeURIComponent(slot)}/approval`,
      { method: "POST", body: payload, signal },
    );
  }

  agentResume(
    slot: AgentSlot,
    payload: string | AgentSendRequest,
    signal?: AbortSignal,
  ): Promise<AgentMutationResponse> {
    const body = typeof payload === "string" ? { line: payload } : payload;
    return this.request<AgentMutationResponse>(`/api/agent/${encodeURIComponent(slot)}/resume`, {
      method: "POST",
      body,
      signal,
    });
  }

  agentEvents(slot: AgentSlot, signal?: AbortSignal): Promise<AgentEventsResponse> {
    return this.request<AgentEventsResponse>(`/api/agent/${encodeURIComponent(slot)}/events`, {
      signal,
    });
  }

  /**
   * M8 dual-snapshot rewind (`POST /api/agent/session/:id/rewind`).
   *
   * `dryRun: true` returns the preview only; `dryRun: false` performs the
   * rewind and also returns `filesRestored` / `preRewindBackup`. The daemon
   * accepts `turn` as a 1-based user-turn number.
   */
  rewindSession(
    sessionId: string,
    request: RewindSessionRequest & { dryRun: true },
    signal?: AbortSignal,
  ): Promise<RewindPreview>;
  rewindSession(
    sessionId: string,
    request: RewindSessionRequest,
    signal?: AbortSignal,
  ): Promise<RewindSessionResult>;
  rewindSession(
    sessionId: string,
    request: RewindSessionRequest,
    signal?: AbortSignal,
  ): Promise<RewindPreview | RewindSessionResult> {
    return this.request<RewindPreview | RewindSessionResult>(
      `/api/agent/session/${encodeURIComponent(sessionId)}/rewind`,
      {
        method: "POST",
        body: {
          turn: request.turn,
          mode: request.mode ?? "both",
          dryRun: request.dryRun ?? false,
        },
        signal,
      },
    );
  }

  /**
   * M8 fork (`POST /api/agent/session/:id/fork`): clones the transcript and
   * checkpoint state through `request.turn` into a distinct session id.
   */
  forkSession(
    sessionId: string,
    request: ForkSessionRequest,
    signal?: AbortSignal,
  ): Promise<ForkSessionResult> {
    const body: Record<string, unknown> = { turn: request.turn };
    if (request.newSessionId) {
      body.newSessionId = request.newSessionId;
    }
    return this.request<ForkSessionResult>(
      `/api/agent/session/${encodeURIComponent(sessionId)}/fork`,
      { method: "POST", body, signal },
    );
  }

  /**
   * M9 `GET /api/agent/subagents/worktrees`: read-only list of the current
   * parent session's subagents, their isolated worktree path, changed files,
   * merge status and structured conflict reports, plus the worktree metrics.
   */
  subagentWorktrees(
    parentSessionId?: string,
    signal?: AbortSignal,
  ): Promise<SubagentWorktreesResponse> {
    const parent = (parentSessionId ?? "").trim();
    const suffix = parent ? `?parentSessionId=${encodeURIComponent(parent)}` : "";
    return this.getJson<SubagentWorktreesResponse>(
      `/api/agent/subagents/worktrees${suffix}`,
      signal,
    );
  }

  getJson<T = Record<string, unknown>>(path: string, signal?: AbortSignal): Promise<T> {
    return this.request<T>(path, { method: "GET", signal });
  }

  postJson<T = Record<string, unknown>>(
    path: string,
    body?: unknown,
    signal?: AbortSignal,
  ): Promise<T> {
    return this.request<T>(path, { method: "POST", body, signal });
  }

  /**
   * POST that survives the window going away — used for the chat transcript,
   * where the final write happens on the turn's last frame and the user may
   * quit a moment later. A plain fetch is cancelled by that quit, which loses
   * exactly the newest answer.
   */
  postJsonKeepalive<T = Record<string, unknown>>(
    path: string,
    body?: unknown,
    signal?: AbortSignal,
  ): Promise<T> {
    return this.request<T>(path, { method: "POST", body, signal, keepalive: true });
  }

  deleteJson<T = Record<string, unknown>>(
    path: string,
    signal?: AbortSignal,
  ): Promise<T> {
    return this.request<T>(path, { method: "DELETE", signal });
  }

  coreSearch(query: string, signal?: AbortSignal): Promise<{
    ok?: boolean;
    query?: string;
    web?: { title?: string; url?: string };
    apps?: Array<{ name: string; path: string; icon?: string; source?: string }>;
    system?: Array<{
      id: string;
      kind?: string;
      titleZh?: string;
      titleEn?: string;
      target?: string;
      keywords?: string[];
    }>;
  }> {
    return this.getJson(`/api/core/search?q=${encodeURIComponent(query)}`, signal);
  }

  coreRecency(signal?: AbortSignal): Promise<{ ok?: boolean; entries?: Record<string, number> }> {
    return this.getJson("/api/core/recency", signal);
  }

  coreLaunch(
    path: string,
    id?: string,
    signal?: AbortSignal,
  ): Promise<{ ok?: boolean; path?: string; id?: string }> {
    // keepalive：收起/隐藏启动器窗口会把普通 fetch 掐断，启动请求必须活到发完。
    return this.postJsonKeepalive("/api/core/launch", id ? { path, id } : { path }, signal);
  }

  coreWorkspace(signal?: AbortSignal): Promise<{ ok?: boolean; path?: string; locked?: boolean }> {
    return this.getJson("/api/core/workspace", signal);
  }

  /**
   * F3：工作区真实文件差异（git HEAD / 检查点基线 → 逐行 hunk）。
   *
   * Review 面板在 `change_review` 只给计数时走这条路，拿到的永远是真实
   * `original` / `modified`，不会把「没有基线」退化成「整份文件全绿」。
   */
  workspaceDiff(
    path: string,
    workspace?: string,
    sessionId?: string,
    signal?: AbortSignal,
  ): Promise<WorkspaceDiffResponse> {
    const params = new URLSearchParams({ path });
    if (workspace) {
      params.set("workspace", workspace);
    }
    if (sessionId) {
      params.set("sessionId", sessionId);
    }
    return this.getJson(`/api/workspace/diff?${params.toString()}`, signal);
  }

  chatHistoryList(signal?: AbortSignal): Promise<{ ok?: boolean; sessions?: Array<Record<string, unknown>> }> {
    return this.getJson("/api/chat/history", signal);
  }

  settingsSnapshot(signal?: AbortSignal): Promise<Record<string, unknown>> {
    return this.getJson("/api/settings", signal);
  }

  aiSettings(signal?: AbortSignal): Promise<Record<string, unknown>> {
    return this.getJson("/api/ai/settings", signal);
  }

  aiModels(signal?: AbortSignal): Promise<Record<string, unknown>> {
    return this.getJson("/api/ai/models", signal);
  }

  /**
   * M10「分级路由与容灾」：与模型列表共用 `GET/POST /api/ai/models` 的
   * `routing` 字段（配置落盘到 `config/ai/routing.json`）。
   */
  async modelRouting(signal?: AbortSignal): Promise<ModelRoutingSnapshot> {
    const raw = (await this.aiModels(signal)) as {
      routing?: unknown;
      routingConfigured?: unknown;
      routingPath?: unknown;
    };
    return {
      ok: true,
      configured: raw.routingConfigured === true,
      config: normalizeModelRouting(raw.routing),
      path: routingText(raw.routingPath),
    };
  }

  async saveModelRouting(
    config: ModelRoutingConfig,
    signal?: AbortSignal,
  ): Promise<ModelRoutingSnapshot> {
    const raw = await this.postJson<{
      routing?: unknown;
      routingConfigured?: unknown;
      routingPath?: unknown;
    }>("/api/ai/models", { routing: config }, signal);
    return {
      ok: true,
      configured: raw.routingConfigured !== false,
      config: normalizeModelRouting(raw.routing ?? config),
      path: routingText(raw.routingPath),
    };
  }

  aiPersonas(signal?: AbortSignal): Promise<Record<string, unknown>> {
    return this.getJson("/api/ai/personas", signal);
  }

  /** Flattens the daemon's nested proposal envelope into a plain list. */
  async mindProposals(status = "pending", signal?: AbortSignal): Promise<MindProposal[]> {
    const envelope = await this.getJson<MindProposalsEnvelope>(
      `/api/mind/proposals?status=${encodeURIComponent(status)}`,
      signal,
    );
    const inner = envelope.proposals;
    if (Array.isArray(inner)) {
      return inner;
    }
    return Array.isArray(inner?.proposals) ? inner.proposals : [];
  }

  mindReview(
    id: string,
    approve: boolean,
    text?: string,
    signal?: AbortSignal,
  ): Promise<Record<string, unknown>> {
    return this.postJson("/api/mind/review", { id, approve, text }, signal);
  }

  mindEmbedStats(signal?: AbortSignal): Promise<Record<string, unknown>> {
    return this.getJson("/api/mind/embed-stats", signal);
  }

  mindReindex(signal?: AbortSignal): Promise<Record<string, unknown>> {
    return this.postJson("/api/mind/reindex", undefined, signal);
  }

  sandboxTree(rel = "", signal?: AbortSignal): Promise<Record<string, unknown>> {
    const suffix = rel ? `?path=${encodeURIComponent(rel)}` : "";
    return this.getJson(`/api/sandbox/tree${suffix}`, signal);
  }
}

export function agentWsUrl(
  handshake: DaemonHandshake,
  slot: AgentSlot,
  host = "127.0.0.1",
): string {
  return `ws://${host}:${handshake.port}/ws/agent/${encodeURIComponent(slot)}?token=${encodeURIComponent(handshake.token)}`;
}

export function eventsWsUrl(handshake: DaemonHandshake, host = "127.0.0.1"): string {
  return `ws://${host}:${handshake.port}/ws/events?token=${encodeURIComponent(handshake.token)}`;
}
