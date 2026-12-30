/**
 * useChatCoreState: ChatHost slice lifted verbatim out of `WindowRouter.tsx`.
 * Pure structural split  every statement keeps its original order and body.
 */

import { useCallback, useEffect, useRef, useState } from "react";
import type { Dispatch, SetStateAction, RefObject } from "react";
import type { DaemonClient } from "../../api/daemonClient";
import type { DaemonHandshake } from "../../api/types";
import { AdvisoryStore, notifySelfHotUpdate, runSelfHotUpdateFromAdvisory } from "../../stores/advisoryStore";
import type { ChatSessionMeta } from "../../stores/chatStore";
import type { ApprovalRequest } from "../chat/ApprovalDock";
import { TokenUsage, InputAttachment, ThinkingEffort, RunMode, CoreMode, CoreModeEffective, coreModeFromToolProfile } from "../chat/ChatInputCard";
import type { ChatTurn, TodoItem, TurnTerminalReason } from "../chat/ChatStream";
import { SideChatController } from "../chat/SideChatDrawer";
import { IDLE_TOKEN_USAGE } from "../chat/tokenUsage";
import type { PreviewSideChatRequest, PreviewAutoSurface } from "../preview/PreviewPanel";
import type { AiSettingsTab } from "../settings/AiSettingsWindow";
import type { PersonaEntry } from "../settings/PersonasPane";
import type { ModelProfile } from "../settings/modelPresets";
import type { ToolProfileInfo } from "./agentEventHelpers";
import { useDaemonConnection } from "./hostShared";
import { readCoreModePref } from "./sessionHelpers";

export interface useChatCoreStateDeps {
  displaySessionsRef: RefObject<ChatSessionMeta[]>;
  setPreviewOpen: Dispatch<SetStateAction<boolean>>;
}

export interface useChatCoreStateResult {
  activeCoreMode: CoreModeEffective;
  activeModelId: string;
  activeModelProfile: ModelProfile | undefined;
  activePersonaId: string;
  activePetId: string;
  activeSessionId: string;
  activeSessionIdRef: RefObject<string>;
  activeSessionMeta: ChatSessionMeta | undefined;
  activeSlot: string;
  advisoryStore: AdvisoryStore;
  aiSettingsOpen: boolean;
  aiSettingsTab: AiSettingsTab;
  approvalAllowlistRef: RefObject<Set<string>>;
  approvalRequests: ApprovalRequest[];
  approvalRequestsRef: RefObject<ApprovalRequest[]>;
  attachmentsRef: RefObject<InputAttachment[]>;
  autoOpenPreviewRef: RefObject<((surface: PreviewAutoSurface, path?: string | undefined) => void) | null>;
  autoResumedRunIdsRef: RefObject<Set<string>>;
  auxRunningIds: string[];
  bindSessionSlot: (sessionId: string, slot: string) => void;
  boundAnyRef: RefObject<boolean>;
  client: DaemonClient | null;
  contextChars: { systemPromptChars?: number | undefined; toolSchemaChars?: number | undefined; };
  coreModeRef: RefObject<CoreMode>;
  coreSwitchNotice: string;
  coreSwitchTimerRef: RefObject<number | null>;
  dismissedRunIds: string[];
  eventQueuesRef: RefObject<Map<string, Record<string, unknown>[]>>;
  filePickerOpen: boolean;
  finalizeTurn: (sessionId: string, reason: TurnTerminalReason) => void;
  handshake: DaemonHandshake | null;
  midTurnSaveRef: RefObject<Map<string, ReturnType<typeof setTimeout>>>;
  models: ModelProfile[];
  openSideChatSession: (sessionId: string) => void;
  openSideChatWithQuote: (text: string) => void;
  personas: PersonaEntry[];
  pinned: boolean;
  projectPickerOpen: boolean;
  recentlyEndedRef: RefObject<Map<string, number>>;
  respondToApprovalRef: RefObject<((requestId: string, decision: "allow" | "deny", updatedInput?: Record<string, unknown> | undefined, slotOverride?: string | undefined) => void) | null>;
  restoreSessionTurnsRef: RefObject<((id: string, onlyWhenEmpty: boolean) => void) | null>;
  resumingRun: boolean;
  rewindTarget: { sessionId: string; turn: number; } | null;
  runModeRef: RefObject<RunMode>;
  running: boolean;
  runningSessionIds: string[];
  runningSessionIdsRef: RefObject<string[]>;
  selfUpdateCheckRef: RefObject<() => void>;
  sessionBySlotRef: RefObject<Map<string, string>>;
  sessionSeqRef: RefObject<number>;
  sessions: ChatSessionMeta[];
  setActiveModelId: Dispatch<SetStateAction<string>>;
  setActivePersonaId: Dispatch<SetStateAction<string>>;
  setActivePetId: Dispatch<SetStateAction<string>>;
  setActiveSessionId: Dispatch<SetStateAction<string>>;
  setAiSettingsOpen: Dispatch<SetStateAction<boolean>>;
  setAiSettingsTab: Dispatch<SetStateAction<AiSettingsTab>>;
  setApprovalRequests: Dispatch<SetStateAction<ApprovalRequest[]>>;
  setAttachments: Dispatch<SetStateAction<InputAttachment[]>>;
  setAuxRunningIds: Dispatch<SetStateAction<string[]>>;
  setContextChars: Dispatch<SetStateAction<{ systemPromptChars?: number | undefined; toolSchemaChars?: number | undefined; }>>;
  setCoreSwitchNotice: Dispatch<SetStateAction<string>>;
  setDismissedRunIds: Dispatch<SetStateAction<string[]>>;
  setFilePickerOpen: Dispatch<SetStateAction<boolean>>;
  setModels: Dispatch<SetStateAction<ModelProfile[]>>;
  setPersonas: Dispatch<SetStateAction<PersonaEntry[]>>;
  setPinned: Dispatch<SetStateAction<boolean>>;
  setProjectPickerOpen: Dispatch<SetStateAction<boolean>>;
  setResumingRun: Dispatch<SetStateAction<boolean>>;
  setRewindTarget: Dispatch<SetStateAction<{ sessionId: string; turn: number; } | null>>;
  setRunMode: Dispatch<SetStateAction<RunMode>>;
  setRunningSessionIds: Dispatch<SetStateAction<string[]>>;
  setSessionRunning: (id: string, next: boolean) => void;
  setSessionTurns: (id: string, patch: (current: ChatTurn[]) => ChatTurn[]) => void;
  setSessions: Dispatch<SetStateAction<ChatSessionMeta[]>>;
  setSidebarOpen: Dispatch<SetStateAction<boolean>>;
  setThinkingEffort: Dispatch<SetStateAction<ThinkingEffort>>;
  setTodos: Dispatch<SetStateAction<TodoItem[]>>;
  setTokenUsage: Dispatch<SetStateAction<TokenUsage>>;
  setToolProfiles: Dispatch<SetStateAction<Record<string, ToolProfileInfo>>>;
  setValue: Dispatch<SetStateAction<string>>;
  setWorkspacePath: Dispatch<SetStateAction<string>>;
  sideBoundKeyRef: RefObject<string>;
  sideChatOpen: boolean;
  sideChatRequest: PreviewSideChatRequest | undefined;
  sideController: SideChatController;
  sidebarOpen: boolean;
  slotBySessionRef: RefObject<Map<string, string>>;
  slotForSession: (id: string) => string;
  stoppedSessionIdsRef: RefObject<Set<string>>;
  thinkingEffort: ThinkingEffort;
  thinkingStartedRef: RefObject<Map<string, number>>;
  todos: TodoItem[];
  tokenUsage: TokenUsage;
  toolProfiles: Record<string, ToolProfileInfo>;
  turnFileTouchedRef: RefObject<Set<string>>;
  turns: ChatTurn[];
  turnsBySessionRef: RefObject<Record<string, ChatTurn[]>>;
  value: string;
  workspacePath: string;
  writeTurns: (patch: (current: Record<string, ChatTurn[]>) => Record<string, ChatTurn[]>) => void;
  wsBySlotRef: RefObject<Map<string, WebSocket>>;
}

export function useChatCoreState({
  displaySessionsRef,
  setPreviewOpen,
}: useChatCoreStateDeps): useChatCoreStateResult {
  const { handshake, client } = useDaemonConnection();
  const [sessions, setSessions] = useState<ChatSessionMeta[]>([]);
  const [activeSessionId, setActiveSessionId] = useState<string>("main");
  const [turnsBySession, setTurnsBySession] = useState<Record<string, ChatTurn[]>>({});
  const [rewindTarget, setRewindTarget] = useState<{
    sessionId: string;
    turn: number;
  } | null>(null);
  const [value, setValue] = useState("");
  const [runningSessionIds, setRunningSessionIds] = useState<string[]>([]);
  const [auxRunningIds, setAuxRunningIds] = useState<string[]>([]);
  const [approvalRequests, setApprovalRequests] = useState<ApprovalRequest[]>([]);
  const approvalRequestsRef = useRef<ApprovalRequest[]>([]);
  approvalRequestsRef.current = approvalRequests;
  const approvalAllowlistRef = useRef<Set<string>>(new Set());
  const [todos, setTodos] = useState<TodoItem[]>([]);
  const [sidebarOpen, setSidebarOpen] = useState(true);
  const eventQueuesRef = useRef<Map<string, Record<string, unknown>[]>>(new Map());
  const midTurnSaveRef = useRef<Map<string, ReturnType<typeof setTimeout>>>(new Map());
  const thinkingStartedRef = useRef<Map<string, number>>(new Map());
  const wsBySlotRef = useRef<Map<string, WebSocket>>(new Map());
  const slotBySessionRef = useRef<Map<string, string>>(new Map());
  const sessionBySlotRef = useRef<Map<string, string>>(new Map());
  const boundAnyRef = useRef(false);
  const sessionSeqRef = useRef(0);
  const activeSessionIdRef = useRef(activeSessionId);
  activeSessionIdRef.current = activeSessionId;
  const [advisoryStore] = useState(
    () =>
      new AdvisoryStore({
        load: (key) =>
          typeof localStorage === "undefined" ? null : localStorage.getItem(key),
        save: (key, item) => {
          if (typeof localStorage !== "undefined") {
            localStorage.setItem(key, JSON.stringify(item));
          }
        },
      }),
  );
  const [aiSettingsOpen, setAiSettingsOpen] = useState(false);
  const [aiSettingsTab, setAiSettingsTab] = useState<AiSettingsTab>("model");
  const [filePickerOpen, setFilePickerOpen] = useState(false);
  const [projectPickerOpen, setProjectPickerOpen] = useState(false);
  const [workspacePath, setWorkspacePath] = useState("");
  const turnFileTouchedRef = useRef<Set<string>>(new Set());
  const selfUpdateCheckRef = useRef<() => void>(() => undefined);
  selfUpdateCheckRef.current = () => {
    const probe = window.lunac?.getSelfUpdateStatus;
    if (!probe) {
      return;
    }
    void Promise.resolve(probe(workspacePath || undefined))
      .then((snapshot) => {
        if (!snapshot?.found || snapshot.running) {
          return;
        }
        notifySelfHotUpdate(advisoryStore, snapshot, () => {
          void runSelfHotUpdateFromAdvisory(advisoryStore, async () => {
            const receipt = await window.lunac?.triggerSelfHotUpdate?.();
            return receipt ?? null;
          });
        });
      })
      .catch(() => undefined);
  };
  useEffect(() => {
    selfUpdateCheckRef.current();
  }, []);
  const [pinned, setPinned] = useState(false);
  const [tokenUsage, setTokenUsage] = useState<TokenUsage>(IDLE_TOKEN_USAGE);
  const [contextChars, setContextChars] = useState<{
    systemPromptChars?: number;
    toolSchemaChars?: number;
  }>({});
  const [toolProfiles, setToolProfiles] = useState<Record<string, ToolProfileInfo>>({});
  const [attachments, setAttachments] = useState<InputAttachment[]>([]);
  const attachmentsRef = useRef<InputAttachment[]>([]);
  attachmentsRef.current = attachments;
  const [personas, setPersonas] = useState<PersonaEntry[]>([]);
  const [models, setModels] = useState<ModelProfile[]>([]);
  const [activePersonaId, setActivePersonaId] = useState("");
  const [activePetId, setActivePetId] = useState("");
  const [activeModelId, setActiveModelId] = useState("");
  const [thinkingEffort, setThinkingEffort] = useState<ThinkingEffort>("medium");
  const [runMode, setRunMode] = useState<RunMode>("allowlist");
  const runModeRef = useRef<RunMode>("allowlist");
  runModeRef.current = runMode;
  const [coreMode] = useState<CoreMode>(() => readCoreModePref());
  const coreModeRef = useRef<CoreMode>(coreMode);
  coreModeRef.current = coreMode;
  const [coreSwitchNotice, setCoreSwitchNotice] = useState("");
  const coreSwitchTimerRef = useRef<number | null>(null);
  const respondToApprovalRef = useRef<
    | ((
        requestId: string,
        decision: "allow" | "deny",
        updatedInput?: Record<string, unknown>,
        slotOverride?: string,
      ) => void)
    | null
  >(null);
  const [sideChatOpen, setSideChatOpen] = useState(false);
  const [sideChatRequest, setSideChatRequest] = useState<PreviewSideChatRequest | undefined>(
    undefined,
  );
  const sideChatNonce = useRef(0);
  const openSideChatWithQuote = useCallback((text: string) => {
    sideChatNonce.current += 1;
    // Batch 13：从主对话引用时把「来源会话」记到当前侧对话会话上，
    // 引用芯片据此显示来源标题，并可一键跳回主会话。
    const sessionId = activeSessionIdRef.current;
    const sessionTitle =
      displaySessionsRef.current.find((session) => session.id === sessionId)?.title ?? "";
    const controller = sideControllerRef.current;
    if (controller) {
      // Slice 2：引用开一条新的侧对话——已经在框里的那条历史会话不被改写。
      const opened = controller.createSession({
        ...(sessionId ? { sourceSessionId: sessionId } : {}),
        ...(sessionTitle ? { sourceSessionTitle: sessionTitle } : {}),
      });
      setSideChatRequest({ text, nonce: sideChatNonce.current, sessionId: opened.id });
    } else {
      setSideChatRequest({ text, nonce: sideChatNonce.current });
    }
    setSideChatOpen(true);
    setPreviewOpen(true);
  }, []);
  const turnsBySessionRef = useRef(turnsBySession);
  turnsBySessionRef.current = turnsBySession;
  const sideControllerRef = useRef<SideChatController | null>(null);
  const sideBoundKeyRef = useRef("");
  if (sideControllerRef.current === null) {
    sideControllerRef.current = new SideChatController({
      contextSnapshot: () => ({
        messages: (turnsBySessionRef.current[activeSessionIdRef.current] ?? [])
          .filter((turn) => typeof turn.user === "string" && turn.user.trim().length > 0)
          .map((turn) => ({ role: "user", content: turn.user as string })),
      }),
    });
  }
  const sideController = sideControllerRef.current;
  /** Global search: focus one existing side chat and open its preview tab. */
  const openSideChatSession = useCallback((sessionId: string) => {
    const target = sessionId.trim();
    if (!target) {
      return;
    }
    sideControllerRef.current?.selectSession(target);
    sideChatNonce.current += 1;
    setSideChatRequest({ nonce: sideChatNonce.current, sessionId: target });
    setSideChatOpen(true);
    setPreviewOpen(true);
  }, []);
  const runningSessionIdsRef = useRef<string[]>(runningSessionIds);
  runningSessionIdsRef.current = runningSessionIds;
  const stoppedSessionIdsRef = useRef<Set<string>>(new Set());
  const recentlyEndedRef = useRef<Map<string, number>>(new Map());
  const setSessionRunning = useCallback((id: string, next: boolean) => {
    if (next) {
      // A real new turn clears any terminal stamp.
      recentlyEndedRef.current.delete(id);
    } else {
      recentlyEndedRef.current.set(id, Date.now());
    }
    const current = runningSessionIdsRef.current;
    if (current.includes(id) === next) {
      return;
    }
    const updated = next ? [...current, id] : current.filter((item) => item !== id);
    runningSessionIdsRef.current = updated;
    setRunningSessionIds(updated);
  }, []);
  const autoOpenPreviewRef = useRef<
    ((surface: PreviewAutoSurface, path?: string) => void) | null
  >(null);
  const restoreSessionTurnsRef = useRef<((id: string, onlyWhenEmpty: boolean) => void) | null>(null);
  const [dismissedRunIds, setDismissedRunIds] = useState<string[]>([]);
  const autoResumedRunIdsRef = useRef(new Set<string>());
  const [resumingRun, setResumingRun] = useState(false);
  const bindSessionSlot = useCallback((sessionId: string, slot: string) => {
    slotBySessionRef.current.set(sessionId, slot);
    sessionBySlotRef.current.set(slot, sessionId);
  }, []);
  const slotForSession = useCallback(
    (id: string): string =>
      slotBySessionRef.current.get(id) ??
      sessions.find((session) => session.id === id)?.slot ??
      "",
    [sessions],
  );
  const activeSlot = slotForSession(activeSessionId);
  const setSessionTurns = useCallback(
    (id: string, patch: (current: ChatTurn[]) => ChatTurn[]) => {
      // The mirror is written HERE, not on the next render: the terminal stream
      // frame appends the answer and persists the session in the same handler,
      // so a render-lagged mirror wrote the pre-answer snapshot to `chat.db`
      // (every stored turn kept `answer: ""`, and a history click showed the
      // questions with no replies).
      // The mirror is written HERE, not on the next render: the daemon pushes
      // the last delta and the terminal frame back to back, so both land in one
      // React batch and the `turn` persist inside the terminal frame runs
      // before that batch renders. A render-lagged mirror therefore saved the
      // pre-answer snapshot (`answer: ""` for every turn in `chat.db`), which
      // is why a restored session showed questions with no replies.
      const current = turnsBySessionRef.current;
      const previous = current[id] ?? [];
      const scoped = patch(previous);
      if (scoped === previous) {
        return;
      }
      const next = { ...current, [id]: scoped };
      turnsBySessionRef.current = next;
      setTurnsBySession(next);
    },
    [],
  );
  const finalizeTurn = useCallback(
    (sessionId: string, reason: TurnTerminalReason) => {
      setSessionTurns(sessionId, (current) => {
        const last = current[current.length - 1];
        if (!last || last.completed) {
          return current;
        }
        return [
          ...current.slice(0, -1),
          {
            ...last,
            revision: last.revision + 1,
            completed: true,
            terminalReason: reason,
            durationMs:
              last.durationMs ??
              Math.max(100, Date.now() - (last.startedAtMs ?? Date.now())),
            actions: last.actions?.map((action) =>
              action.status === "running"
                ? { ...action, status: action.isError ? "error" : "done" }
                : action,
            ),
            timelineSteps: last.timelineSteps?.map((step) =>
              step.kind === "action"
                ? {
                    ...step,
                    action: {
                      ...step.action,
                      status: step.action.isError ? "error" : "done",
                    },
                  }
                : step,
            ),
          },
        ];
      });
    },
    [setSessionTurns],
  );
  const writeTurns = useCallback(
    (patch: (current: Record<string, ChatTurn[]>) => Record<string, ChatTurn[]>) => {
      const next = patch(turnsBySessionRef.current);
      turnsBySessionRef.current = next;
      setTurnsBySession(next);
    },
    [],
  );
  const turns = turnsBySession[activeSessionId] ?? [];
  const running = runningSessionIds.includes(activeSessionId);
  const activeModelProfile = models.find((model) => model.id === activeModelId);
  const activeCoreMode: CoreModeEffective =
    coreModeFromToolProfile(toolProfiles[activeSessionId]?.toolProfile) ??
    (coreMode === "heavy_core" ? "heavy_core" : "clean_core");
  const activeSessionMeta = sessions.find((session) => session.id === activeSessionId);

  return { activeCoreMode, activeModelId, activeModelProfile, activePersonaId, activePetId, activeSessionId, activeSessionIdRef, activeSessionMeta, activeSlot, advisoryStore, aiSettingsOpen, aiSettingsTab, approvalAllowlistRef, approvalRequests, approvalRequestsRef, attachmentsRef, autoOpenPreviewRef, autoResumedRunIdsRef, auxRunningIds, bindSessionSlot, boundAnyRef, client, contextChars, coreModeRef, coreSwitchNotice, coreSwitchTimerRef, dismissedRunIds, eventQueuesRef, filePickerOpen, finalizeTurn, handshake, midTurnSaveRef, models, openSideChatSession, openSideChatWithQuote, personas, pinned, projectPickerOpen, recentlyEndedRef, respondToApprovalRef, restoreSessionTurnsRef, resumingRun, rewindTarget, runModeRef, running, runningSessionIds, runningSessionIdsRef, selfUpdateCheckRef, sessionBySlotRef, sessionSeqRef, sessions, setActiveModelId, setActivePersonaId, setActivePetId, setActiveSessionId, setAiSettingsOpen, setAiSettingsTab, setApprovalRequests, setAttachments, setAuxRunningIds, setContextChars, setCoreSwitchNotice, setDismissedRunIds, setFilePickerOpen, setModels, setPersonas, setPinned, setProjectPickerOpen, setResumingRun, setRewindTarget, setRunMode, setRunningSessionIds, setSessionRunning, setSessionTurns, setSessions, setSidebarOpen, setThinkingEffort, setTodos, setTokenUsage, setToolProfiles, setValue, setWorkspacePath, sideBoundKeyRef, sideChatOpen, sideChatRequest, sideController, sidebarOpen, slotBySessionRef, slotForSession, stoppedSessionIdsRef, thinkingEffort, thinkingStartedRef, todos, tokenUsage, toolProfiles, turnFileTouchedRef, turns, turnsBySessionRef, value, workspacePath, writeTurns, wsBySlotRef };
}
