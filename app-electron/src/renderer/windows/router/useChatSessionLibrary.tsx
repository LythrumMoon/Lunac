/**
 * useChatSessionLibrary: ChatHost slice lifted verbatim out of `WindowRouter.tsx`.
 * Pure structural split  every statement keeps its original order and body.
 */

import { useCallback, useEffect } from "react";
import type { Dispatch, SetStateAction, RefObject } from "react";
import type { DaemonClient } from "../../api/daemonClient";
import type { UniversalSearchItem } from "../../components/UniversalSearch";
import type { ChatSessionMeta } from "../../stores/chatStore";
import type { ApprovalRequest } from "../chat/ApprovalDock";
import type { InputAttachment, TokenUsage } from "../chat/ChatInputCard";
import type { ChatTurn, TodoItem } from "../chat/ChatStream";
import type { ChangedFile } from "../chat/TurnChangedFilesDrawer";
import { IDLE_TOKEN_USAGE } from "../chat/tokenUsage";
import { historySessionBody, MID_TURN_SAVE_MS, turnsFromHistoryResponse } from "./agentEventHelpers";
import { allocateNextChatSlot } from "./sessionHelpers";

export interface useChatSessionLibraryDeps {
  activeSessionIdRef: RefObject<string>;
  bindSessionSlot: (sessionId: string, slot: string) => void;
  boundAnyRef: RefObject<boolean>;
  client: DaemonClient | null;
  eventQueuesRef: RefObject<Map<string, Record<string, unknown>[]>>;
  midTurnSaveRef: RefObject<Map<string, ReturnType<typeof setTimeout>>>;
  openSlotSocket: (slot: string) => WebSocket | null;
  restoreSessionTurnsRef: RefObject<((id: string, onlyWhenEmpty: boolean) => void) | null>;
  runningSessionIds: string[];
  runningSessionIdsRef: RefObject<string[]>;
  sessionBySlotRef: RefObject<Map<string, string>>;
  sessionSeqRef: RefObject<number>;
  sessions: ChatSessionMeta[];
  setActiveSessionId: Dispatch<SetStateAction<string>>;
  setApprovalRequests: Dispatch<SetStateAction<ApprovalRequest[]>>;
  setAttachments: Dispatch<SetStateAction<InputAttachment[]>>;
  setPinned: Dispatch<SetStateAction<boolean>>;
  setRunningSessionIds: Dispatch<SetStateAction<string[]>>;
  setSessions: Dispatch<SetStateAction<ChatSessionMeta[]>>;
  setTodos: Dispatch<SetStateAction<TodoItem[]>>;
  setTokenUsage: Dispatch<SetStateAction<TokenUsage>>;
  setValue: Dispatch<SetStateAction<string>>;
  slotBySessionRef: RefObject<Map<string, string>>;
  slotForSession: (id: string) => string;
  turnsBySessionRef: RefObject<Record<string, ChatTurn[]>>;
  upgradeBareModifiedFiles: (files: readonly string[], turnFiles: readonly ChangedFile[]) => string[];
  workspacePath: string;
  writeTurns: (patch: (current: Record<string, ChatTurn[]>) => Record<string, ChatTurn[]>) => void;
  wsBySlotRef: RefObject<Map<string, WebSocket>>;
}

export interface useChatSessionLibraryResult {
  deleteSession: (id: string) => void;
  onSearchSelect: (item: UniversalSearchItem) => void;
  persistSessionTurns: (id: string, next?: readonly ChatTurn[] | undefined) => void;
  scheduleMidTurnSave: (id: string) => void;
  selectSession: (id: string) => void;
  startNewSession: () => void;
  togglePinned: () => void;
}

export function useChatSessionLibrary({
  activeSessionIdRef,
  bindSessionSlot,
  boundAnyRef,
  client,
  eventQueuesRef,
  midTurnSaveRef,
  openSlotSocket,
  restoreSessionTurnsRef,
  runningSessionIds,
  runningSessionIdsRef,
  sessionBySlotRef,
  sessionSeqRef,
  sessions,
  setActiveSessionId,
  setApprovalRequests,
  setAttachments,
  setPinned,
  setRunningSessionIds,
  setSessions,
  setTodos,
  setTokenUsage,
  setValue,
  slotBySessionRef,
  slotForSession,
  turnsBySessionRef,
  upgradeBareModifiedFiles,
  workspacePath,
  writeTurns,
  wsBySlotRef,
}: useChatSessionLibraryDeps): useChatSessionLibraryResult {
  const onSearchSelect = useCallback((item: UniversalSearchItem) => {
    if (item.source === "session" && item.sessionId) {
      activeSessionIdRef.current = item.sessionId;
      setActiveSessionId(item.sessionId);
    }
  }, []);
  const selectSession = useCallback(
    (id: string) => {
      // 同 `startNewSession`：先同步 ref，事件路由才会立刻按新会话归位。
      activeSessionIdRef.current = id;
      setActiveSessionId(id);
      restoreSessionTurnsRef.current?.(id, true);
    },
    [],
  );
  const persistSessionTurns = useCallback(
    (id: string, next?: readonly ChatTurn[]) => {
      const staged = next ?? turnsBySessionRef.current[id] ?? [];
      if (!client || staged.length === 0) {
        return;
      }
      const meta = sessions.find((session) => session.id === id);
      // The status written to `chat.db` must be the LIVE one, never the one this
      // render closure saw: the terminal frame marks the session completed and
      // persists in the same handler, so `meta.status` was still `running` and
      // the finished conversation came back as `运行中` after the next refresh.
      const liveStatus: ChatSessionMeta["status"] = runningSessionIdsRef.current.includes(id)
        ? "running"
        : "completed";
      const body = historySessionBody(
        meta ?? {
          id,
          title: "新对话",
          slot: "",
          status: "completed",
          activity: "idle",
          createdAt: Date.now(),
          updatedAt: Date.now(),
          messageCount: 0,
          workspace: workspacePath ?? "",
          modifiedFiles: [],
          interruptedPrompt: "",
          retryCount: 0,
        },
        staged,
      );
      body.status = liveStatus;
      // A bare name from an old row must be upgraded to the full path the turn
      // really wrote, otherwise clicking it in the 会话 tree can never open.
      const stagedFiles = staged.flatMap((turn) => turn.files ?? []);
      body.modifiedFiles = upgradeBareModifiedFiles(
        Array.isArray(body.modifiedFiles) ? body.modifiedFiles.map(String) : [],
        stagedFiles,
      );
      // `keepalive` so a quit right after the turn's last frame does not cancel
      // the write. The client drops that flag again for a body over the
      // browser's keepalive budget (see `KEEPALIVE_BODY_MAX_BYTES`); the retry
      // below covers a rejection that slips through anyway, and the console
      // error is what makes a future loss visible instead of silent.
      client.postJsonKeepalive("/api/chat/history", body).catch((error: unknown) => {
        console.warn("[chat-history] keepalive write failed, retrying", error);
        client.postJson("/api/chat/history", body).catch((retryError: unknown) => {
          console.error(
            `[chat-history] transcript for ${id} was NOT persisted`,
            retryError,
          );
        });
      });
    },
    [client, sessions, upgradeBareModifiedFiles, workspacePath],
  );
  const scheduleMidTurnSave = useCallback(
    (id: string) => {
      if (!client) {
        return;
      }
      if (midTurnSaveRef.current.has(id)) {
        return;
      }
      midTurnSaveRef.current.set(
        id,
        setTimeout(() => {
          midTurnSaveRef.current.delete(id);
          persistSessionTurns(id);
        }, MID_TURN_SAVE_MS),
      );
    },
    [client, persistSessionTurns],
  );
  const restoreSessionTurns = useCallback(
    (id: string, onlyWhenEmpty: boolean) => {
      if (!client) {
        return;
      }
      // A session that is streaming right now owns its live transcript; every
      // other row (including one loaded after a restart) is fetched again so a
      // click always shows what `chat.db` actually holds.
      const streaming = runningSessionIds.includes(id);
      if (!streaming && onlyWhenEmpty && (turnsBySessionRef.current[id] ?? []).length > 0) {
        return;
      }
      const slot = slotForSession(id);
      if (slot) {
        boundAnyRef.current = true;
        openSlotSocket(slot);
      }
      // `GET /api/chat/history/:id` answers `{ ok, session }`, while a POST falls
      // through to the save path and returns nothing usable.
      client
        .getJson(`/api/chat/history/${encodeURIComponent(id)}`)
        .then((response) => {
          const restored = turnsFromHistoryResponse(response);
          if (restored.length === 0) {
            return;
          }
          writeTurns((current) => {
            // Never overwrite a transcript that grew while the request was in
            // flight (the socket can deliver the first turn during it).
            if ((current[id] ?? []).length > 0 || runningSessionIdsRef.current.includes(id)) {
              return current;
            }
            return { ...current, [id]: restored };
          });
        })
        .catch(() => {});
    },
    [client, openSlotSocket, runningSessionIds, slotForSession, writeTurns],
  );
  restoreSessionTurnsRef.current = restoreSessionTurns;
  const deleteSession = useCallback(
    (id: string) => {
      const remaining = sessions.filter((session) => session.id !== id);
      setSessions(remaining);
      writeTurns((current) => {
        const next = { ...current };
        delete next[id];
        return next;
      });
      setRunningSessionIds((current) => current.filter((item) => item !== id));
      eventQueuesRef.current.delete(id);
      const slot = slotBySessionRef.current.get(id) ?? "";
      if (slot) {
        const ws = wsBySlotRef.current.get(slot);
        if (ws) {
          ws.onmessage = null;
          ws.close();
          wsBySlotRef.current.delete(slot);
        }
        if (sessionBySlotRef.current.get(slot) === id) {
          sessionBySlotRef.current.delete(slot);
        }
        slotBySessionRef.current.delete(id);
      }
      if (id === activeSessionIdRef.current) {
        const nextUp = remaining.find((session) => session.status !== "completed") ?? remaining[0];
        if (nextUp) {
          activeSessionIdRef.current = nextUp.id;
          setActiveSessionId(nextUp.id);
        } else {
          // Nothing left: open a fresh empty conversation so the window never
          // stays bound to the row that was just removed.
          const freshId = `session-${Date.now()}-${++sessionSeqRef.current}`;
          const freshSlot = allocateNextChatSlot([
            ...slotBySessionRef.current.values(),
            ...remaining.map((session) => session.slot),
          ]);
          bindSessionSlot(freshId, freshSlot);
          setSessions((current) => [
            {
              id: freshId,
              title: "新对话",
              slot: freshSlot,
              status: "idle",
              activity: "idle",
              createdAt: Date.now(),
              updatedAt: Date.now(),
              messageCount: 0,
              workspace: workspacePath ?? "",
              modifiedFiles: [],
              interruptedPrompt: "",
              retryCount: 0,
            },
            ...current,
          ]);
          writeTurns((current) => ({ ...current, [freshId]: [] }));
          activeSessionIdRef.current = freshId;
          setActiveSessionId(freshId);
          openSlotSocket(freshSlot);
        }
      }
      client?.deleteJson(`/api/chat/history/${encodeURIComponent(id)}`).catch(() => {});
    },
    [bindSessionSlot, client, openSlotSocket, sessions, workspacePath, writeTurns],
  );
  useEffect(() => {
    const bridge = window.lunac;
    if (!bridge?.isWindowPinned) {
      return;
    }
    let active = true;
    bridge
      .isWindowPinned(bridge.windowKind ?? "chat")
      .then((value) => {
        if (active) {
          setPinned(Boolean(value));
        }
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, []);
  const togglePinned = useCallback(() => {
    const bridge = window.lunac;
    const kind = bridge?.windowKind ?? "chat";
    const request = bridge?.togglePinWindow?.(kind);
    if (request) {
      request.then((next) => setPinned(Boolean(next))).catch(() => {});
    } else {
      setPinned((current) => !current);
    }
  }, []);
  const startNewSession = useCallback(() => {
    const sessionId = `session-${Date.now()}-${++sessionSeqRef.current}`;
    const slot = allocateNextChatSlot([
      ...slotBySessionRef.current.values(),
      ...sessions.map((session) => session.slot),
    ]);
    bindSessionSlot(sessionId, slot);
    setSessions((current) => [
      {
        id: sessionId,
        title: "新对话",
        slot,
        status: "idle",
        activity: "idle",
        createdAt: Date.now(),
        updatedAt: Date.now(),
        messageCount: 0,
        workspace: workspacePath,
        modifiedFiles: [],
        interruptedPrompt: "",
        retryCount: 0,
      },
      ...current,
    ]);
    writeTurns((current) => ({ ...current, [sessionId]: [] }));
    // 同步 ref 再改 state：`openSlotSocket` 与事件路由都读 ref，慢一拍会把上一个
    // 会话的流式输出接到新会话上（双槽位输出必须严格隔离）。
    activeSessionIdRef.current = sessionId;
    setActiveSessionId(sessionId);
    // Only the composer of the new conversation is cleared.
    setValue("");
    setAttachments([]);
    setTokenUsage(IDLE_TOKEN_USAGE);
    setApprovalRequests([]);
    setTodos([]);
    openSlotSocket(slot);
  }, [bindSessionSlot, openSlotSocket, sessions, workspacePath, writeTurns]);

  return { deleteSession, onSearchSelect, persistSessionTurns, scheduleMidTurnSave, selectSession, startNewSession, togglePinned };
}
