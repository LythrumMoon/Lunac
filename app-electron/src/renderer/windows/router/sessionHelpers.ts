/**
 * Session-slot / history-list / preference helpers lifted out of
 * `WindowRouter.tsx` (Slice M2, lossless structural split). `WindowRouter.tsx`
 * re-exports every symbol that used to be exported from there.
 */

import type { ChatSessionMeta } from "../../stores/chatStore";
import type { CoreMode } from "../chat/ChatInputCard";
import type { ResumableRunInfo } from "../chat/ChatStream";
import type { LauncherResult } from "../launcher/ResultList";
import type { PersonaEntry } from "../settings/PersonasPane";

/** Dedicated agent slot name for a conversation; the daemon accepts any `chatN`. */
export const CHAT_SLOT_PATTERN = /^chat(\d+)$/;

/** Pseudo-session that owns the benchmark stream (it is not a chat slot). */
export const BENCHMARK_SESSION_ID = "benchmark";

/**
 * Lowest unused parallel chat slot. Slots already bound to a session or still
 * streaming are skipped, so `�½��Ի�` never reuses `chat0` while it is running.
 */
export function allocateNextChatSlot(usedSlots: Iterable<string | null | undefined>): string {
  const taken = new Set<string>();
  for (const slot of usedSlots) {
    if (typeof slot === "string" && CHAT_SLOT_PATTERN.test(slot)) {
      taken.add(slot);
    }
  }
  let index = 0;
  while (taken.has(`chat${index}`)) {
    index += 1;
  }
  return `chat${index}`;
}

/**
 * Upserts the session the user is currently chatting in so the history sidebar
 * lists it from the first message instead of waiting for persisted history.
 */
export function upsertSessionMeta(
  current: ChatSessionMeta[],
  patch: {
    id: string;
    workspace?: string;
    title?: string;
    status?: ChatSessionMeta["status"];
    activity?: ChatSessionMeta["activity"];
    modifiedFiles?: string[];
    messageCount?: number;
  },
  now = Date.now(),
): ChatSessionMeta[] {
  const index = current.findIndex((session) => session.id === patch.id);
  if (index < 0) {
    return [
      {
        id: patch.id,
        title: patch.title?.trim() || "�»Ự",
        slot: `chat${current.length}`,
        status: patch.status ?? "running",
        activity: patch.activity ?? "idle",
        createdAt: now,
        updatedAt: now,
        messageCount: patch.messageCount ?? (patch.title ? 1 : 0),
        workspace: patch.workspace ?? "",
        modifiedFiles: patch.modifiedFiles ?? [],
        interruptedPrompt: "",
        retryCount: 0,
      },
      ...current,
    ];
  }
  const existing = current[index];
  const copy = [...current];
  copy[index] = {
    ...existing,
    title: patch.title?.trim() ? patch.title.trim() : existing.title,
    status: patch.status ?? existing.status,
    activity: patch.activity ?? existing.activity,
    workspace: patch.workspace ?? existing.workspace,
    modifiedFiles: patch.modifiedFiles
      ? Array.from(new Set(patch.modifiedFiles.filter(Boolean)))
      : existing.modifiedFiles,
    messageCount: patch.messageCount ?? existing.messageCount,
    updatedAt: now,
  };
  return copy;
}

/**
 * Merges a `/api/agent/slots` poll's live ids into the renderer's running set.
 *
 * A finished turn stays in the daemon's slot registry for a moment while the
 * process tears down, so a poll landing right after `result` / `turn_end` used
 * to re-add the session and leave the composer stuck on `������` with the red
 * ֹͣ button. Any session whose turn ended within `graceMs` is therefore
 * dropped from the live set �� a genuinely new turn clears that stamp, so the
 * only thing ignored is teardown noise.
 */
export function mergeLiveRunningIds(
  current: readonly string[],
  live: readonly string[],
  endedAtMs: ReadonlyMap<string, number>,
  now: number,
  graceMs = 4000,
): string[] {
  const liveIds = live.filter((id) => {
    const endedAt = endedAtMs.get(id);
    return endedAt === undefined || now - endedAt > graceMs;
  });
  return [...current, ...liveIds.filter((id) => !current.includes(id))];
}

/**
 * Status a stored session may claim.
 *
 * `chat.db` keeps `status: "running"` when the app died mid-turn, and the
 * renderer's own save used to overwrite a finished row with a stale `running`.
 * A persisted `running` therefore only counts while this window really has the
 * session in `runningSessionIds`; otherwise the sidebar listed a finished
 * conversation as `������` until the next turn rewrote the row.
 */
export function sessionStatusFromHistory(
  rawStatus: unknown,
  liveRunning: boolean,
): ChatSessionMeta["status"] {
  if (rawStatus === "resumable") {
    return "resumable";
  }
  if (
    liveRunning &&
    (rawStatus === "running" || rawStatus === "waiting_approval")
  ) {
    return rawStatus;
  }
  return "completed";
}

/** Maps the daemon `/api/chat/history` payload onto sidebar session metadata. */
export function sessionsFromHistoryList(
  raw: Array<Record<string, unknown>>,
  liveRunningIds: readonly string[] = [],
): ChatSessionMeta[] {
  return raw.map((item, idx) => ({
    id: String(item.id ?? `session-${idx}`),
    title: String(item.title ?? "δ�����Ự"),
    // The daemon stores the slot it actually ran on; the index is only a
    // fallback for rows written before `slot` existed.
    slot: typeof item.slot === "string" && item.slot ? item.slot : `chat${idx}`,
    status: sessionStatusFromHistory(
      item.status,
      liveRunningIds.includes(String(item.id ?? `session-${idx}`)),
    ),
    activity: "idle",
    createdAt: typeof item.createdAt === "number" ? item.createdAt : Date.now(),
    updatedAt: typeof item.updatedAt === "number" ? item.updatedAt : Date.now(),
    messageCount: typeof item.messageCount === "number" ? item.messageCount : 0,
    workspace: typeof item.workspace === "string" ? item.workspace : "",
    modifiedFiles: Array.isArray(item.modifiedFiles) ? item.modifiedFiles.map(String) : [],
    interruptedPrompt: typeof item.interruptedPrompt === "string" ? item.interruptedPrompt : "",
    retryCount: 0,
    ...resumableRunFromHistory(item),
  }));
}

/**
 * `resumableRun` straight off the daemon's history payload, or `undefined`.
 *
 * The daemon stamps it when the turn journal still holds an unfinished run for
 * the session (a restart killed the turn mid-command). Anything malformed is
 * treated as absent: the bar must never render on a healthy session.
 */
export function resumableRunFromHistory(
  item: Record<string, unknown>,
): { resumableRun?: ResumableRunInfo } {
  const raw = item.resumableRun;
  if (!raw || typeof raw !== "object") {
    return {};
  }
  const source = raw as Record<string, unknown>;
  const runId = typeof source.runId === "string" ? source.runId.trim() : "";
  const sessionId = typeof source.sessionId === "string" ? source.sessionId : "";
  const lastStep = typeof source.lastStep === "string" ? source.lastStep : "";
  const interruptedAt =
    typeof source.interruptedAt === "number" ? source.interruptedAt : undefined;
  if (!runId && !lastStep && interruptedAt === undefined) {
    return {};
  }
  return {
    resumableRun: {
      ...(runId ? { runId } : {}),
      ...(sessionId ? { sessionId } : {}),
      ...(typeof source.turn === "number" ? { turn: source.turn } : {}),
      ...(lastStep ? { lastStep } : {}),
      ...(interruptedAt !== undefined ? { interruptedAt } : {}),
      ...(typeof source.status === "string" ? { status: source.status } : {}),
    },
  };
}

/** First entry per id wins; detailed search merges indexer and local results. */
export function dedupeById(results: readonly LauncherResult[]): LauncherResult[] {
  const seen = new Set<string>();
  const out: LauncherResult[] = [];
  for (const item of results) {
    if (seen.has(item.id)) {
      continue;
    }
    seen.add(item.id);
    out.push(item);
  }
  return out;
}

/**
 * Brief search (v2 parity): only built-in plugins, Start Menu `.lnk` / `.exe`
 * app hits (`kind === "app"`), and the web-search fallback row. System
 * catalog entries (`sys:*`) and general files belong to detailed search only.
 */
export function filterBriefSearchResults(
  dynamicResults: readonly LauncherResult[],
  builtinPlugins: readonly LauncherResult[],
): LauncherResult[] {
  return [
    ...builtinPlugins,
    ...dynamicResults.filter((item) => item.kind === "app" || item.kind === "web"),
  ];
}

export function parsePersonas(raw: unknown): {
  personas: PersonaEntry[];
  activeAiId: string;
  activePetId: string;
} {
  const record =
    raw && typeof raw === "object" && !Array.isArray(raw)
      ? (raw as Record<string, unknown>)
      : {};
  const source = Array.isArray(record.personas) ? record.personas : [];
  const personas: PersonaEntry[] = [];
  for (const item of source) {
    if (!item || typeof item !== "object") {
      continue;
    }
    const entry = item as Record<string, unknown>;
    const id = typeof entry.id === "string" ? entry.id : "";
    if (!id || personas.some((persona) => persona.id === id)) {
      continue;
    }
    const scope =
      entry.scope === "pet" || entry.scope === "both" ? entry.scope : "ai";
    personas.push({
      id,
      name: typeof entry.name === "string" && entry.name ? entry.name : id,
      scope,
      prompt: typeof entry.prompt === "string" ? entry.prompt : "",
      role: typeof entry.role === "string" ? entry.role : "",
      builtin: Boolean(entry.builtin),
    });
  }
  return {
    personas,
    activeAiId: typeof record.activeAiId === "string" ? record.activeAiId : "",
    activePetId: typeof record.activePetId === "string" ? record.activePetId : "",
  };
}

/** �ں˵�λƫ�õ� localStorage ����ֻ�ǽ���ƫ�ã�AI ������Ȼ��������� */
export const CORE_MODE_STORAGE_KEY = "lunac.chat.coreMode";

/** ��ȡ�־û����ں˵�λƫ�ã���������ֵ���Ϸ�ʱ���䵽 `auto`�� */
export function readCoreModePref(): CoreMode {
  try {
    const raw =
      typeof localStorage === "undefined"
        ? null
        : localStorage.getItem(CORE_MODE_STORAGE_KEY);
    return raw === "clean_core" || raw === "heavy_core" || raw === "auto" ? raw : "auto";
  } catch {
    return "auto";
  }
}

export function writeCoreModePref(mode: CoreMode): void {
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.setItem(CORE_MODE_STORAGE_KEY, mode);
    }
  } catch {
    // A renderer without storage keeps the in-memory preference.
  }
}

/**
 * Live session patch pushed from the socket into the history sidebar.
 * Lifted verbatim from `WindowRouter.tsx` together with `SessionSync` so the
 * chat host hooks under `router/` can share one declaration.
 */
export interface SessionSyncPatch {
  title?: string;
  status?: ChatSessionMeta["status"];
  workspace?: string;
  activity?: ChatSessionMeta["activity"];
  modifiedFiles?: string[];
  messageCount?: number;
}

export type SessionSync = (
  sessionId: string,
  patch: SessionSyncPatch,
  reason: "turn" | "event",
) => void;

/**
 * Transcript warm-up after launch.
 *
 * `restoreSessionTurns` is one HTTP round-trip per conversation. Firing one per
 * history row at once flooded the daemon (and its SQLite reader) on accounts
 * with dozens of sessions, so the warm-up runs in a couple of lanes with a gap
 * between requests. Both numbers are small on purpose: the visible session is
 * still restored immediately, ahead of this queue.
 */
export const RESTORE_LANES = 2;
export const RESTORE_STAGGER_MS = 120;
/**
 * Grace window after a turn's terminal frame during which the daemon's slot
 * poll may not resurrect the session as running (process teardown lag).
 */
export const RECENTLY_ENDED_MS = 4000;