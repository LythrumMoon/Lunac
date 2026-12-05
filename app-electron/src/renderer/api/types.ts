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
