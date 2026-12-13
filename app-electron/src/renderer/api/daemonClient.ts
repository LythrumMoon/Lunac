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

  agentStart(slot: AgentSlot, signal?: AbortSignal): Promise<AgentMutationResponse> {
    return this.request<AgentMutationResponse>(`/api/agent/${encodeURIComponent(slot)}/start`, {
      method: "POST",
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
    return this.postJson("/api/core/launch", id ? { path, id } : { path }, signal);
  }

  coreWorkspace(signal?: AbortSignal): Promise<{ ok?: boolean; path?: string; locked?: boolean }> {
    return this.getJson("/api/core/workspace", signal);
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
