/**
 * ChatHost: the chat surface's composition root.
 *
 * Slice B6 lifted every ChatHost slice of `WindowRouter.tsx` into the
 * `useChat*` hooks under `router/`. This module wires them back together in the
 * same order the monolith used and keeps only what belongs to no single slice:
 * the slot socket, the derived active-file set and the JSX.
 */

import { Suspense, useCallback, useEffect, useMemo, useRef, useSyncExternalStore } from "react";
import type { Dispatch, SetStateAction } from "react";

import { agentWsUrl } from "../../api/daemonClient";
import { buildUniversalSearchItems } from "../../components/UniversalSearch";
import type { UniversalSearchItem } from "../../components/UniversalSearch";
import type { ChatSessionMeta } from "../../stores/chatStore";
import { ChatWindow } from "../chat/ChatWindow";
import {
  inlineReferenceToken,
  insertInlineReferenceAtCaret,
  type InputAttachment,
} from "../chat/ChatInputCard";
import {
  scrollToQuoteInContainer,
  TurnHistoryActionsContext,
  type ChatSelection,
} from "../chat/ChatStream";
import { FilePickerModal } from "../chat/FilePickerModal";
import type { ChangedFile } from "../chat/TurnChangedFilesDrawer";
import { TurnRewindModal } from "../chat/TurnRewindModal";
import { worktreeConflictPrompt } from "../preview/WorktreePanel";
import { AiSettingsHost } from "../settings/AiSettingsHost";
import { WindowLoading } from "./hostShared";
import { PreviewHost } from "./PreviewHost";
import { useChatAgentStream } from "./useChatAgentStream";
import { useChatCoreState } from "./useChatCoreState";
import { useChatPreviewBridge } from "./useChatPreviewBridge";
import { useChatSessionLibrary } from "./useChatSessionLibrary";
import { useChatSettingsBridge } from "./useChatSettingsBridge";
import { useChatTelemetry } from "./useChatTelemetry";
import { useChatTurnActions } from "./useChatTurnActions";

export function ChatHost() {
  /*
   * Hook order is acyclic: `useChatCoreState` owns every piece of state, and the
   * bridges below read it. Three channels point back the other way (telemetry
   * owns the display-session mirror, the preview bridge owns `setPreviewOpen`,
   * the stream owns the agent-event sink), so they are late-bound through refs:
   * each one is written right after its producer runs and is only read inside a
   * callback, so a one-render-later wire is never observable.
   */
  const displaySessionsRef = useRef<ChatSessionMeta[]>([]);
  const previewSetOpenRef = useRef<Dispatch<SetStateAction<boolean>>>(() => undefined);
  const agentEventRef = useRef<(slot: string, ev: Record<string, unknown>) => void>(() => undefined);
  const setPreviewOpen: Dispatch<SetStateAction<boolean>> = (next) =>
    previewSetOpenRef.current(next);

  const {
    activeCoreMode, activeModelId, activeModelProfile, activePersonaId, activePetId,
    activeSessionId, activeSessionIdRef, activeSessionMeta, activeSlot, advisoryStore,
    aiSettingsOpen, aiSettingsTab, approvalAllowlistRef, approvalRequests, approvalRequestsRef,
    attachmentsRef, autoOpenPreviewRef, autoResumedRunIdsRef, auxRunningIds, bindSessionSlot,
    boundAnyRef, client, contextChars, coreModeRef, coreSwitchNotice,
    coreSwitchTimerRef, dismissedRunIds, eventQueuesRef, filePickerOpen, finalizeTurn,
    handshake, midTurnSaveRef, models, openSideChatSession, openSideChatWithQuote, personas,
    pinned, projectPickerOpen, recentlyEndedRef, respondToApprovalRef, restoreSessionTurnsRef,
    resumingRun, rewindTarget, runModeRef, running, runningSessionIds,
    runningSessionIdsRef, selfUpdateCheckRef, sessionBySlotRef, sessionSeqRef, sessions,
    setActiveModelId, setActivePersonaId, setActivePetId, setActiveSessionId, setAiSettingsOpen,
    setAiSettingsTab, setApprovalRequests, setAttachments, setAuxRunningIds, setContextChars,
    setCoreSwitchNotice, setDismissedRunIds, setFilePickerOpen, setModels, setPersonas,
    setPinned, setProjectPickerOpen, setResumingRun, setRewindTarget, setRunMode,
    setRunningSessionIds, setSessionRunning, setSessionTurns, setSessions, setSidebarOpen,
    setThinkingEffort, setTodos, setTokenUsage, setToolProfiles, setValue,
    setWorkspacePath, sideBoundKeyRef, sideChatOpen, sideChatRequest, sideController,
    sidebarOpen, slotBySessionRef, slotForSession, stoppedSessionIdsRef, thinkingEffort,
    thinkingStartedRef, todos, tokenUsage, toolProfiles, turnFileTouchedRef,
    turns, turnsBySessionRef, value, workspacePath, writeTurns,
    wsBySlotRef,
  } = useChatCoreState({ displaySessionsRef, setPreviewOpen });

  /*
   * The core slice keeps `attachments` / `runMode` in state and exposes them
   * through the render mirrors it keeps for the hooks; the input card reads the
   * same values from here.
   */
  const attachments = attachmentsRef.current;
  const runMode = runModeRef.current;

  const activeModifiedFiles = useMemo(
    () => sessions.find((session) => session.id === activeSessionId)?.modifiedFiles ?? [],
    [sessions, activeSessionId],
  );

  /**
   * 运行中命令的起始时间只认一次。缺 `startedAtMs` 的回合（恢复出来的旧回合等）
   * 若在渲染里用 `Date.now()` 兜底，输入框每次键入触发的重渲染都会把后台命令的
   * 计时重新归零。登记表按 action.id 记住首次看到的时刻，只在命令消失后清理。
   */
  const commandStartedAtRef = useRef<Map<string, number>>(new Map());
  const runningCommands = useMemo(() => {
    const liveIds = new Set<string>();
    const list = turns.flatMap((turn) =>
      (turn.actions ?? [])
        .filter((action) => action.status === "running" && (action.command || action.label))
        .map((action) => {
          liveIds.add(action.id);
          const remembered = commandStartedAtRef.current.get(action.id);
          const startedAt = remembered ?? turn.startedAtMs ?? Date.now();
          if (remembered === undefined) {
            commandStartedAtRef.current.set(action.id, startedAt);
          }
          return {
            id: action.id,
            label: action.command || action.label || "",
            startedAt,
            kind: action.command ? ("command" as const) : ("task" as const),
          };
        }),
    );
    for (const id of commandStartedAtRef.current.keys()) {
      if (!liveIds.has(id)) {
        commandStartedAtRef.current.delete(id);
      }
    }
    return list;
  }, [turns]);

  /**
   * A bare file name can never be opened: `chat.db` used to store `petWindow.ts`
   * instead of the path the tool really wrote. When the same turn carries the
   * full path, rewrite the recorded name to it so the next click works and the
   * 会话 tree keeps showing the short label while `title` holds the full path.
   */
  const upgradeBareModifiedFiles = useCallback(
    (files: readonly string[], turnFiles: readonly ChangedFile[]): string[] => {
      if (files.length === 0 && turnFiles.length === 0) {
        return [];
      }
      const fullByBareName = new Map<string, string>();
      for (const file of turnFiles) {
        const path = file.path.trim();
        if (!path) {
          continue;
        }
        const bare = (path.replace(/\\/g, "/").split("/").pop() ?? "").toLowerCase();
        if (bare && !fullByBareName.has(bare)) {
          fullByBareName.set(bare, path);
        }
      }
      const resolved: string[] = [];
      for (const raw of files) {
        const value = raw.trim();
        if (!value) {
          continue;
        }
        const isBare = !/[\\/]/.test(value);
        const upgraded = isBare ? (fullByBareName.get(value.toLowerCase()) ?? value) : value;
        if (!resolved.some((item) => item.toLowerCase() === upgraded.toLowerCase())) {
          resolved.push(upgraded);
        }
      }
      for (const file of turnFiles) {
        const path = file.path.trim();
        if (path && !resolved.some((item) => item.toLowerCase() === path.toLowerCase())) {
          resolved.push(path);
        }
      }
      return resolved;
    },
    [],
  );

  /**
   * 按 slot 记录已消费的最大事件序号：WebSocket 断连重连 / 窗口隐藏重显时携带
   * `after_seq=<lastSeq>` 断点续传，绝不丢帧也不重复渲染。
   */
  const lastSeqBySlotRef = useRef<Map<string, number>>(new Map());

  /**
   * Opens (once) the socket of a chat slot. Frames are routed by `slot`, so a
   * slot only ever writes into the session bound to it.
   */
  const openSlotSocket = useCallback(
    (slot: string): WebSocket | null => {
      if (!handshake || typeof WebSocket === "undefined" || !slot) {
        return null;
      }
      const existing = wsBySlotRef.current.get(slot);
      if (existing && existing.readyState !== 3) {
        return existing;
      }
      const baseWsUrl = agentWsUrl(handshake, slot);
      const lastSeq = lastSeqBySlotRef.current.get(slot);
      const wsUrl =
        typeof lastSeq === "number" && lastSeq > 0
          ? `${baseWsUrl}${baseWsUrl.includes("?") ? "&" : "?"}after_seq=${lastSeq}`
          : baseWsUrl;
      const ws = new WebSocket(wsUrl);
      ws.onmessage = (event) => {
        try {
          const parsed = JSON.parse(String(event.data)) as Record<string, unknown>;
          if (typeof parsed.seq === "number" && Number.isFinite(parsed.seq)) {
            const prev = lastSeqBySlotRef.current.get(slot) ?? 0;
            if (parsed.seq <= prev) {
              return;
            }
            lastSeqBySlotRef.current.set(slot, parsed.seq);
          }
          const ev = (parsed.event as Record<string, unknown> | undefined) ?? parsed;
          agentEventRef.current(slot, ev);
        } catch {
          // ignore malformed frame
        }
      };
      // Socket 瞬断不再草率把正在后台运行的会话判死：先向 daemon 对账，
      // 只有 daemon 确认槽位已不再运行时才收尾，否则 400ms 后携带 after_seq 自动重连。
      const markSocketClosed = () => {
        if (wsBySlotRef.current.get(slot) !== ws) {
          return;
        }
        wsBySlotRef.current.delete(slot);
        const sessionId = sessionBySlotRef.current.get(slot);
        if (!sessionId || stoppedSessionIdsRef.current.has(sessionId)) {
          return;
        }
        if (!runningSessionIdsRef.current.includes(sessionId)) {
          return;
        }
        if (client) {
          client
            .agentSlots()
            .then((result) => {
              const live = (result.slots ?? []).some(
                (item) => item.slot === slot && item.running === true,
              );
              if (live) {
                window.setTimeout(() => {
                  if (runningSessionIdsRef.current.includes(sessionId)) {
                    openSlotSocket(slot);
                  }
                }, 400);
              } else {
                finalizeTurn(sessionId, "exited");
                setSessionRunning(sessionId, false);
              }
            })
            .catch(() => {
              finalizeTurn(sessionId, "exited");
              setSessionRunning(sessionId, false);
            });
          return;
        }
        finalizeTurn(sessionId, "exited");
        setSessionRunning(sessionId, false);
      };
      ws.onclose = markSocketClosed;
      ws.onerror = markSocketClosed;
      wsBySlotRef.current.set(slot, ws);
      return ws;
    },
    [client, finalizeTurn, handshake, setSessionRunning],
  );

  // Every socket is closed on unmount so no slot leaks a live stream.
  useEffect(() => {
    const sockets = wsBySlotRef.current;
    return () => {
      for (const ws of sockets.values()) {
        ws.onmessage = null;
        ws.onclose = null;
        ws.onerror = null;
        ws.close();
      }
      sockets.clear();
    };
  }, []);

  const {
    activeSessionTitle, contextTabInfo, displaySessions, mergeTurnUsageIntoLatest,
    sessionProjects, stampTurnTelemetry, telemetry,
  } = useChatTelemetry({
    activeModelProfile, activeSessionId, activeSessionMeta, client, contextChars,
    running, sessions, setSessionTurns, tokenUsage, toolProfiles,
    turns, turnsBySessionRef, workspacePath,
  });
  displaySessionsRef.current = displaySessions;

  const {
    contextTabRequest, externalMountRequest, onPreviewOpenChange, openAttachmentInPreview,
    openCardInPreview, openContextTabInPreview, openReviewTabInPreview, openWorkstationTab,
    previewAttachment,
    previewAutoOpen, previewDismissedRef, previewFocusPath, previewNavigation, previewOpen,
    readReviewFile, reviewFocusRequest, reviewSessionFiles, reviewTabRequest, reviewTurnGroups,
    setPreviewOpen: setPreviewOpenFromBridge, setWorkstationActiveTab, workstationActiveTab,
    workstationTabRequest,
  } = useChatPreviewBridge({
    activeModifiedFiles, activeSessionMeta, autoOpenPreviewRef, turns, workspacePath,
  });
  previewSetOpenRef.current = setPreviewOpenFromBridge;

  const {
    deleteSession, onSearchSelect, persistSessionTurns, scheduleMidTurnSave, selectSession,
    startNewSession, togglePinned,
  } = useChatSessionLibrary({
    activeSessionIdRef, bindSessionSlot, boundAnyRef, client, eventQueuesRef,
    midTurnSaveRef, openSlotSocket, restoreSessionTurnsRef, runningSessionIds,
    runningSessionIdsRef, sessionBySlotRef, sessionSeqRef, sessions, setActiveSessionId,
    setApprovalRequests, setAttachments, setPinned, setRunningSessionIds, setSessions,
    setTodos, setTokenUsage, setValue, slotBySessionRef, slotForSession,
    turnsBySessionRef, upgradeBareModifiedFiles, workspacePath, writeTurns, wsBySlotRef,
  });

  const {
    activatePersona, bindProject, handleEffort, handleModel, handleModelThinkingEffort,
    handlePersona, handleRunMode, loadPickerEntries, openAiSettings, persistModels,
    persistPersonas, pushAdvisory, pushClassifiedError, rememberApprovalPattern,
  } = useChatSettingsBridge({
    activeModelId, activeSessionIdRef, advisoryStore, approvalAllowlistRef, bindSessionSlot,
    boundAnyRef, client, coreSwitchTimerRef, models, recentlyEndedRef,
    restoreSessionTurnsRef, runningSessionIdsRef, selfUpdateCheckRef, sessionBySlotRef,
    setActiveModelId, setActivePersonaId, setActivePetId, setActiveSessionId, setAiSettingsOpen,
    setAttachments, setAuxRunningIds, setModels, setPersonas, setRunMode,
    setRunningSessionIds, setSessionTurns, setSessions, setThinkingEffort, setValue,
    setWorkspacePath, slotBySessionRef, thinkingEffort,
  });

  const {
    handleAgentEventRef, refreshHistory, sessionSyncRef, touchSession,
  } = useChatAgentStream({
    activeSessionId, activeSessionIdRef, advisoryStore, autoOpenPreviewRef, client,
    coreSwitchTimerRef, eventQueuesRef, finalizeTurn, handshake, mergeTurnUsageIntoLatest,
    openSlotSocket, respondToApprovalRef, runModeRef, runningSessionIds, runningSessionIdsRef,
    scheduleMidTurnSave, selfUpdateCheckRef, sessionBySlotRef, setApprovalRequests,
    setContextChars, setCoreSwitchNotice, setSessionRunning, setSessionTurns, setSessions,
    setTodos, setTokenUsage, setToolProfiles, slotBySessionRef, stampTurnTelemetry,
    stoppedSessionIdsRef, thinkingStartedRef, turnFileTouchedRef, workspacePath,
  });
  agentEventRef.current = handleAgentEventRef.current;

  const {
    activeResumableRun, dismissInterruptedRun, handleCompactContext, handleRewindConfirmed,
    respondToApproval, resumeInterruptedRun, retryLast, send, stop, turnHistoryActions,
  } = useChatTurnActions({
    activeCoreMode, activeModelProfile, activeModifiedFiles, activeSessionId,
    activeSessionIdRef, activeSlot, advisoryStore, attachmentsRef, autoResumedRunIdsRef,
    bindSessionSlot, boundAnyRef, client, coreModeRef, dismissedRunIds, eventQueuesRef,
    finalizeTurn, handleEffort, handleRunMode, handshake, models,
    openSlotSocket, persistSessionTurns, previewDismissedRef, pushAdvisory, pushClassifiedError,
    refreshHistory, respondToApprovalRef, restoreSessionTurnsRef, resumingRun, rewindTarget,
    running, runningSessionIdsRef, sessionSeqRef, sessionSyncRef, sessions,
    setActiveSessionId, setApprovalRequests, setAttachments, setDismissedRunIds, setResumingRun,
    setRewindTarget, setSessionRunning, setSessionTurns, setSidebarOpen, setTodos,
    setValue, sideBoundKeyRef, sideChatOpen, sideController, slotBySessionRef,
    slotForSession, startNewSession, stoppedSessionIdsRef, toolProfiles, touchSession,
    turns, turnsBySessionRef, workspacePath, writeTurns,
  });

  // 侧对话列表随 controller 变化，搜索索引必须跟着它实时更新。
  const sideSnapshot = useSyncExternalStore(sideController.subscribe, sideController.getSnapshot);
  const searchItems = useMemo(() => {
    const sideChats = sideSnapshot.sessions.map((session) => {
      // 来源标题优先取会话栏的真实标题（`displaySessions`），与侧对话里记的旧值兜底。
      const sourceTitle =
        (session.sourceSessionId
          ? displaySessions.find((entry) => entry.id === session.sourceSessionId)?.title
          : undefined) ??
        session.sourceSessionTitle;
      return {
        id: session.id,
        title: session.title,
        ...(sourceTitle ? { sourceSessionTitle: sourceTitle } : {}),
        ...(session.tags && session.tags.length > 0 ? { tags: session.tags } : {}),
      };
    });
    return buildUniversalSearchItems({
      // 标题一律取会话栏用的 `displaySessions`，不再回落到 `chat.db` 里的原始标题。
      sessions: displaySessions.map((session) => ({
        id: session.id,
        title: session.title,
        workspace: session.workspace,
      })),
      sideChats,
    });
  }, [displaySessions, sideSnapshot]);

  /** 全局搜索里点中一条侧对话：直接聚焦到那条会话并展开预览面板。 */
  const handleSearchSelect = useCallback(
    (item: UniversalSearchItem) => {
      if (item.source === "side-chat" && item.sideChatId) {
        sideController.selectSession(item.sideChatId);
        openSideChatSession(item.sideChatId);
        return;
      }
      onSearchSelect(item);
    },
    [onSearchSelect, openSideChatSession, sideController],
  );

  const sessionsRef = useRef(sessions);
  sessionsRef.current = sessions;
  const touchSessionRef = useRef(touchSession);
  touchSessionRef.current = touchSession;

  /**
   * 后台命令的「停止」必须定点杀那条命令：经 tool_control 通知核心代理把它的
   * 进程树（Job Object）强制结束，而不是静默忽略 id；只有没带 id 时才整轮停止。
   */
  const stopRunningCommand = useCallback(
    (id?: string) => {
      if (!id) {
        stop();
        return;
      }
      const slot = activeSlot || slotForSession(activeSessionId);
      commandStartedAtRef.current.delete(id);
      setSessionTurns(activeSessionId, (current) =>
        current.map((turn) => ({
          ...turn,
          actions: turn.actions?.map((action) =>
            action.id === id ? { ...action, status: "done" as const } : action,
          ),
        })),
      );
      if (client && slot) {
        void client
          .agentSend(
            slot,
            JSON.stringify({ type: "tool_control", action: "stop", tool_use_id: id }),
          )
          .catch(() => {});
      }
    },
    [activeSessionId, activeSlot, client, setSessionTurns, slotForSession, stop],
  );

  /**
   * 重新进入 AI 窗口 / 从隐藏恢复时的后端对账：前端卸载后 `runningSessionIds`
   * 与 WebSocket 都不在了，但 daemon 里的 agent 进程可能仍在跑（包括后台命令）。
   * 这里向 daemon 查活着的槽位，恢复「会话 ↔ 槽位」绑定、运行态并重开事件
   * socket，让队列里堆积的帧重新流回前端；daemon 已没有活进程的 running 会话
   * 则翻回 completed，交给 autoResumeInterrupted 按 resumableRun 续跑。
   */
  const reconcileLiveSlots = useCallback(
    (settleDead = false): Promise<void> => {
      if (!client || typeof WebSocket === "undefined" || typeof client.agentSlots !== "function") {
        return Promise.resolve();
      }
      return client
        .agentSlots()
        .then((response) => {
        const raw = response as unknown as {
          slots?: Array<{
            slot?: string;
            running?: boolean;
            sessionId?: string | null;
            sessionStatus?: string;
          }>;
        };
        const liveSessions = new Set<string>();
        for (const item of raw.slots ?? []) {
          const slot = typeof item.slot === "string" ? item.slot : "";
          if (!slot || item.running !== true || !/^(main|chat\d+)$/.test(slot)) {
            continue;
          }
          const bound = typeof item.sessionId === "string" ? item.sessionId.trim() : "";
          const sessionId =
            bound ||
            sessionBySlotRef.current.get(slot) ||
            sessionsRef.current.find(
              (session) => session.slot === slot && session.status === "running",
            )?.id ||
            sessionsRef.current.find((session) => session.slot === slot)?.id ||
            "";
          if (!sessionId) {
            continue;
          }
          // 进程常驻 ≠ 回合在跑：只有 chat.db 里还写着 running / waiting_approval
          // 的绑定会话才需要恢复运行态并重开事件 socket（队列里积压的帧会重放）。
          const rawStatus = typeof item.sessionStatus === "string" ? item.sessionStatus : "";
          const liveTurn = rawStatus === "running" || rawStatus === "waiting_approval";
          if (!liveTurn) {
            continue;
          }
          liveSessions.add(sessionId);
          const alreadyRunning = runningSessionIdsRef.current.includes(sessionId);
          bindSessionSlot(sessionId, slot);
          boundAnyRef.current = true;
          if (!alreadyRunning) {
            setSessionRunning(sessionId, true);
            touchSessionRef.current(sessionId, { status: "running" });
          }
          openSlotSocket(slot);
        }
          for (const session of sessionsRef.current) {
            if (
              session.status === "running" &&
              !liveSessions.has(session.id) &&
              !runningSessionIdsRef.current.includes(session.id)
            ) {
              touchSessionRef.current(session.id, { status: "completed" });
            }
          }
          // 回到窗口时：前端还以为在跑、但 daemon 里已经没有这个回合（关窗时被
          // interrupt-active 掐掉，或隐藏期间被杀）⇒ 立刻收尾成 exited 并清掉运行态。
          // 随后 refreshHistory 会把 interrupted + resumableRun 拉回来，autoResume
          // 就能把被中断的回合重新拉起。
          if (settleDead) {
            for (const id of [...runningSessionIdsRef.current]) {
              if (liveSessions.has(id)) {
                continue;
              }
              finalizeTurn(id, "exited");
              setSessionRunning(id, false);
              touchSessionRef.current(id, { status: "completed" });
            }
          }
        })
        .catch(() => {});
    },
    [bindSessionSlot, client, finalizeTurn, openSlotSocket, setSessionRunning],
  );

  useEffect(() => {
    void reconcileLiveSlots(false);
  }, [reconcileLiveSlots]);

  useEffect(() => {
    const off = window.lunac?.onWindowVisibility?.((payload) => {
      if (payload.kind === "chat" && payload.visible) {
        // 隐藏 AI 插件窗口期间后端仍在后台持续执行：回到窗口时做无损对账，
        // 为仍在运行的槽位续连 WS（自动带 after_seq 补齐缺口帧），并温和刷新历史。
        void reconcileLiveSlots(false).then(() => refreshHistory());
      }
    });
    return () => off?.();
  }, [reconcileLiveSlots, refreshHistory]);

  return (
    <>
      <TurnHistoryActionsContext.Provider value={turnHistoryActions}>
      <ChatWindow
        sessionId={activeSessionId}
        sessions={displaySessions}
        activeSessionId={activeSessionId}
        // Every streaming conversation, so the `运行中` group stays accurate
        // while several slots run in parallel.
        runningSessionIds={[...runningSessionIds, ...auxRunningIds]}
        sidebarProps={{
          onNewSession: startNewSession,
          onSelectSession: selectSession,
          onDeleteSession: deleteSession,
          onOpenSettings: openAiSettings,
        }}
        turns={turns}
        value={value}
        onChange={setValue}
        onSend={send}
        onStop={stop}
        running={running}
        coreSwitchNotice={coreSwitchNotice}
        approvals={approvalRequests}
        onApproval={respondToApproval}
        todos={todos}
        onDismissTodos={() => setTodos([])}
        runningCommands={runningCommands}
        onStopRunningCommand={stopRunningCommand}
        sidebarOpen={sidebarOpen}
        onSidebarOpenChange={setSidebarOpen}
        inputProps={{
          attachments,
          onAddAttachment: () => setFilePickerOpen(true),
          onRemoveAttachment: (id) =>
            setAttachments((current) =>
              current.filter((attachment) => (attachment.id ?? attachment.path) !== id),
            ),
          onAttachFiles: (added: InputAttachment[]) =>
            setAttachments((current) => {
              const seen = new Set(current.map((item) => item.path));
              return [...current, ...added.filter((item) => !seen.has(item.path))];
            }),
          personas,
          activePersonaId,
          onSelectPersona: handlePersona,
          models,
          activeModelId,
          onSelectModel: handleModel,
          thinkingEffort,
          onThinkingEffortChange: handleEffort,
          onModelThinkingEffortChange: handleModelThinkingEffort,
          runMode,
          onRunModeChange: handleRunMode,
          tokenUsage,
          contextUsage: tokenUsage,
          usageDetails: {
            // Full breakdown of the newest turn: before this only `inputTokens`
            // and `durationMs` were passed, so output / reasoning / cache / cost
            // rows in the hover popover stayed at `—` forever.
            inputTokens: telemetry.inputTokens,
            outputTokens: telemetry.outputTokens,
            reasoningTokens: telemetry.reasoningTokens,
            cacheReadTokens: telemetry.cacheReadTokens,
            cacheCreationTokens: telemetry.cacheCreationTokens,
            cacheHitRatio: telemetry.cacheHitRatio,
            estimatedCost: telemetry.estimatedCost,
            durationMs: turns[turns.length - 1]?.durationMs,
          },
          onOpenContextTab: openContextTabInPreview,
          onOpenUsageSettings: () => {
            setAiSettingsTab("cost");
            setAiSettingsOpen(true);
          },
        }}
        searchItems={searchItems}
        onSearchSelect={handleSearchSelect}
        advisoryStore={advisoryStore}
        onAskAi={(text) => {
          /**
           * Track 2A-5：`提问 AI` 发来的是一条**结构化通知诊断消息**（稳定标记 +
           * JSON 载荷）。它必须**直接自动发送**给模型，而不是塞进输入框等用户
           * 再按回车。输入框里没发出去的草稿原样留着（`send` 会清空它）。
           */
          const draft = value;
          send(text);
          if (draft.trim()) {
            setValue(draft);
          }
        }}
        onRetryError={retryLast}
        resumableRun={activeResumableRun}
        onResumeRun={resumeInterruptedRun}
        onDismissResumableRun={dismissInterruptedRun}
        resumingRun={resumingRun}
        onOpenFile={openCardInPreview}
        onOpenAttachmentFile={openAttachmentInPreview}
        onOpenReview={openReviewTabInPreview}
        onAllowAll={() => {
          for (const request of approvalRequestsRef.current) {
            respondToApproval(request.id, "allow");
          }
        }}
        onDenyAll={() => {
          for (const request of approvalRequestsRef.current) {
            respondToApproval(request.id, "deny");
          }
        }}
        onAllowAlways={(requestId: string) => {
          const request = approvalRequestsRef.current.find((item) => item.id === requestId);
          rememberApprovalPattern(request);
          respondToApproval(requestId, "allow");
        }}
        pinned={pinned}
        onTogglePin={togglePinned}
        onAddProject={() => setProjectPickerOpen(true)}
        onSideChatQuote={(selection: ChatSelection) =>
          openSideChatWithQuote(selection.excerpt)
        }
        previewOpen={previewOpen}
        onPreviewOpenChange={onPreviewOpenChange}
        workstationActiveTab={workstationActiveTab}
        onOpenWorkstationTab={openWorkstationTab}
        preview={
          <PreviewHost
            modifiedFiles={activeModifiedFiles}
            focusPath={previewFocusPath}
            activeWorkspace={workspacePath}
            navigationTarget={previewNavigation}
            autoOpen={previewAutoOpen}
            externalPath={previewAttachment.path}
            externalRequestId={previewAttachment.nonce}
            externalMountRequest={externalMountRequest}
            projectRoot={workspacePath}
            sessionProjects={sessionProjects}
            loadDirectory={(path) => loadPickerEntries(path).then((listing) => listing.entries)}
            onSelectSession={selectSession}
            onOpenPicker={() => setFilePickerOpen(true)}
            onSwitchWorkspace={() => setProjectPickerOpen(true)}
            sideChat={{
              controller: sideController,
              onStop: () => client?.agentStop("side").catch(() => {}),
              onSync: () => sideController.syncContextNow(),
              // Batch 2A：侧对话的引用不再以纯文本塞进主输入框，而是和主对话
              // 划词引用同款的蓝色内联引用胶囊（`[[ref]]…[[/ref]]`），只清理掉
              // `侧对话引用：\n> ` 前缀，直接存干净的原文。
              onQuoteToMain: (text) => {
                const excerpt = (text ?? "")
                  .replace(/^\s*侧对话引用：\s*/, "")
                  .split("\n")
                  .map((line) => line.replace(/^\s*>\s?/, ""))
                  .join("\n")
                  .trim();
                if (!excerpt) {
                  return;
                }
                const token = inlineReferenceToken(excerpt);
                setValue((current) =>
                  current.includes(token)
                    ? current
                    : insertInlineReferenceAtCaret(current, token),
                );
              },
              // Batch 13：侧对话自己选模型、自己带来源会话；模型列表与主对话同源，
              // 但切换只写进侧对话自己的 `modelId`，绝不动主对话模型。
              models: models.map((model) => ({ id: model.id, name: model.name })),
              defaultModelId: activeModelId,
              sourceSessionId: activeSessionId,
              sourceSessionTitle: activeSessionTitle,
              onJumpToSource: (id: string, quoteText?: string) => {
                selectSession(id);
                if (!quoteText) {
                  return;
                }
                // Batch 2A：切完会话后等一帧，等新对话流渲染出来再定位那一段。
                requestAnimationFrame(() => {
                  const streamEl = document.querySelector<HTMLElement>(".lunac-chat-stream");
                  scrollToQuoteInContainer(streamEl, quoteText);
                });
              },
              // 侧对话的「用量」面板走与主对话同一条出口：AI 设置 → 用量与成本。
              onOpenUsageSettings: () => {
                setAiSettingsTab("cost");
                setAiSettingsOpen(true);
              },
            }}
            sideChatRequest={sideChatRequest}
            context={contextTabInfo}
            contextTabRequest={contextTabRequest}
            workstationTabRequest={workstationTabRequest}
            onActiveTabChange={setWorkstationActiveTab}
            reviewTabRequest={reviewTabRequest}
            reviewFocusRequest={reviewFocusRequest}
            reviewGroups={reviewTurnGroups}
            reviewFiles={reviewSessionFiles}
            reviewReadFile={readReviewFile}
            onOpenReviewFile={(path) => openCardInPreview(path)}
            sessionId={activeSessionId}
            onOpenFile={(path) => openCardInPreview(path)}
            onResolveWorktreeConflicts={(item) => send(worktreeConflictPrompt(item))}
            /* F3：面板入口 `silent` —— 状态只在上下文 tab 就地显示，不写对话流。 */
            onCompactContext={() => handleCompactContext(activeSessionId, undefined, true)}
          />
        }
        settingsView={
          aiSettingsOpen ? (
            <Suspense fallback={<WindowLoading />}>
              <AiSettingsHost
                client={client}
                onClose={() => {
                  setAiSettingsOpen(false);
                  setAiSettingsTab("model");
                }}
                initialTab={aiSettingsTab}
                models={models}
                activeModelId={activeModelId}
                onPersistModels={persistModels}
                personas={personas}
                activePersonaId={activePersonaId}
                activePetId={activePetId}
                onPersistPersonas={persistPersonas}
                onActivatePersona={activatePersona}
                onOpenSession={(sessionId) => {
                  // Batch 11：路线图「跳转原会话」——切到那条会话。
                  if (sessionId) {
                    selectSession(sessionId);
                    setAiSettingsOpen(false);
                  }
                }}
              />
            </Suspense>
          ) : null
        }
        onClose={() => window.lunac?.closeWindow("chat").catch(() => {})}
      />
      </TurnHistoryActionsContext.Provider>

      <TurnRewindModal
        key={rewindTarget ? `${rewindTarget.sessionId}:${rewindTarget.turn}` : "closed"}
        open={rewindTarget !== null}
        sessionId={rewindTarget?.sessionId ?? ""}
        turn={rewindTarget?.turn ?? 1}
        client={client}
        onClose={() => setRewindTarget(null)}
        onConfirmed={handleRewindConfirmed}
      />

      <FilePickerModal
        open={projectPickerOpen}
        title="添加项目"
        initialPath={workspacePath}
        quickPaths={workspacePath ? [{ label: "当前工作区", path: workspacePath }] : []}
        loadEntries={loadPickerEntries}
        multiSelect={false}
        allowFolders
        directoryMode
        onClose={() => setProjectPickerOpen(false)}
        onAttach={(entries) => {
          const target = entries.find((entry) => entry.isDir) ?? entries[0];
          if (target) {
            bindProject(target.path);
          }
        }}
      />

      <FilePickerModal
        open={filePickerOpen}
        initialPath={workspacePath}
        quickPaths={workspacePath ? [{ label: "工作区", path: workspacePath }] : []}
        loadEntries={loadPickerEntries}
        onClose={() => setFilePickerOpen(false)}
        onAttach={(entries) =>
          setAttachments((current) => {
            const seen = new Set(current.map((item) => item.path.toLowerCase()));
            const next = [...current];
            for (const entry of entries) {
              const key = entry.path.toLowerCase();
              if (seen.has(key)) {
                continue;
              }
              seen.add(key);
              next.push({ id: entry.path, path: entry.path, name: entry.name });
            }
            return next;
          })
        }
      />
    </>
  );
}
