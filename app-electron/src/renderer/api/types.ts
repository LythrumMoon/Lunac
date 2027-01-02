/** Shared wire types for the loopback `lunac-daemon`. */

export interface DaemonHandshake {
  port: number;
  token: string;
  pid: number;
}

/** `main` / `pet` / `side` plus parallel chat slots (`chat1`, `chat2`, ...). */
export type AgentSlot = "main" | "pet" | "side" | `chat${number}` | (string & {});

export interface AgentEvent {
  type?: string;
  [key: string]: unknown;
}

export interface AgentHelloEvent {
  type: "hello";
  slot: string;
  running: boolean;
}

export type AgentSocketMessage = AgentHelloEvent | AgentEvent;

export interface AgentSlotInfo {
  slot: string;
  running: boolean;
  /** Bound session id (daemon in-memory binding), may be empty. */
  sessionId?: string;
  /** Raw status of the bound session row in chat.db (running / waiting_approval / completed / resumable). */
  sessionStatus?: string;
}

export interface AgentSlotsResponse {
  ok: boolean;
  slots: AgentSlotInfo[];
}

export interface AgentStatusResponse {
  ok: boolean;
  slot: string;
  running: boolean;
}

export interface AgentMutationResponse {
  ok: boolean;
  slot: string;
  error?: string;
}

export interface AgentEventsResponse {
  ok: boolean;
  slot: string;
  events: AgentEvent[];
}

export interface AgentSendRequest {
  /** Raw stream-json line. Mutually exclusive with the approval fields. */
  line?: string;
  /**
   * Session the daemon must persist this turn under. Without it the daemon
   * invents its own `chat0-<ts>` row and the sidebar shows the same
   * conversation twice (`运行中` + `静默中`).
   */
  sessionId?: string;
  /**
   * 模块 5：内核档位偏好（`clean_core` / `heavy_core`）。可选字段，`auto` 时
   * 不传，由宿主按模型能力与任务自行选路；后端仍以 `system:init` 的
   * `tool_profile` 为最终权威。
   */
  core_mode?: "clean_core" | "heavy_core";
  /**
   * 内核档位对应的后端工具档位（`clean_core` / `desktop_full`）。非空且与该
   * slot 当前生效档位不同时，daemon 会带着原 `sessionId` 重启该 slot
   * （写入 `LUNAC_TOOL_PROFILE`），同一会话内切档也不回退。
   */
  tool_profile?: string;
  request_id?: string;
  requestId?: string;
  behavior?: "allow" | "deny";
  updatedInput?: unknown;
}

export interface HealthResponse {
  status: string;
}

export interface ApiErrorBody {
  ok?: false;
  error?: string;
  [key: string]: unknown;
}

/** One `mind_proposals` row as exposed by `/api/mind/proposals`. */
export interface MindProposal {
  id: string;
  kind?: string;
  scope?: string;
  title?: string;
  body?: string;
  sourceEpisodeId?: string;
  surprise?: number;
  status?: string;
  createdMs?: number;
  targetPath?: string;
  beforeText?: string;
  afterText?: string;
  rationale?: string;
  sourceExcerpt?: string;
  novelty?: number;
}

/** The daemon nests the core JSON string: `{ok, proposals: {ok, proposals: [...]}}`. */
export interface MindProposalsEnvelope {
  ok?: boolean;
  proposals?: MindProposal[] | { ok?: boolean; proposals?: MindProposal[]; error?: string };
  error?: string;
}
