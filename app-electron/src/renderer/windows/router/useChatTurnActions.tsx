/**
 * useChatTurnActions: ChatHost slice lifted verbatim out of `WindowRouter.tsx`.
 * Pure structural split �� every statement keeps its original order and body.
 */

import { useCallback, useEffect, useMemo, useRef } from "react";
import type { Dispatch, SetStateAction, RefObject } from "react";
import { RewindSessionResult, agentWsUrl, DaemonClient } from "../../api/daemonClient";
import type { AgentSendRequest, DaemonHandshake } from "../../api/types";
import { AdvisoryStore } from "../../stores/advisoryStore";
import type { ChatSessionMeta, SessionActivity } from "../../stores/chatStore";
import type { ApprovalRequest } from "../chat/ApprovalDock";
import { recordForkRelation } from "../chat/BranchMiniMap";
import { promptTextWithInlineReferences, toolProfileForCoreMode, CoreMode, CoreModeEffective, InputAttachment, RunMode, ThinkingEffort } from "../chat/ChatInputCard";
import type { ResumableRunInfo, ChatTurn, ChatActionStatus, TodoItem, TurnTerminalReason } from "../chat/ChatStream";
import { SideChatController } from "../chat/SideChatDrawer";
import type { AdvisoryInput } from "../chat/agentAdvisories";
import { resolveLocalSlashCommand, buildHelpTurn, slashOutcomeNote } from "../chat/slashCommands";
import type { ModelProfile } from "../settings/modelPresets";
import { localNoteTurn, turnAttachmentsFromInput, withAttachmentContext, ToolProfileInfo } from "./agentEventHelpers";
import { allocateNextChatSlot, BENCHMARK_SESSION_ID, SessionSync } from "./sessionHelpers";

/**
 * 连接断开 / 拒绝类错误：`lunac-daemon` 崩溃或重启后端口失效，渲染层看到的
 * 典型报错（`Failed to fetch` / `ECONNREFUSED` / `NetworkError` / socket / 502）。
 */
function isDaemonDisconnectedError(error: unknown): boolean {
  const message = error instanceof Error ? error.message : String(error ?? "");
  const code = (error as { code?: unknown } | null)?.code;
  const text = `${message} ${typeof code === "string" ? code : ""}`;
  if (
    /Failed to fetch|fetch failed|ECONNREFUSED|ECONNRESET|ERR_CONNECTION|NetworkError|network error|socket|\b502\b/i.test(
      text,
    )
  ) {
    return true;
  }
  // `daemon` 只匹配「不可达」语义，别把业务错误（如 handshake 校验失败）误判成断连。
  return /daemon[^.\n]{0,24}(unavailable|unreachable|not reachable|offline|refused|not running|disconnected)/i.test(
    text,
  ) || /daemon\s*(未启动|不可达|已断开|连接失败)/.test(text);
}

/** `/goal …` 长期目标任务的执行协议标记。 */
const GOAL_PROTOCOL_HEADER = "[长期目标任务 /goal]";

/** 输入以 `/goal` 开头（后接空白或结束）时识别为长期自主目标任务。 */
export function isGoalCommand(prompt: string): boolean {
  return /^\/goal(?:\s|$)/i.test(prompt.trim());
}

/**
 * 把 `/goal <目标>` 包装成长期目标执行协议。
 *
 * 用户气泡仍显示原文 `/goal …`（调用方传进来的 `text` 不变），只有发给模型
 * 的正文带上协议 —— 否则模型会把长期目标当成一次普通提问，答完就停摆。
 * 非 `/goal` 输入原样返回。
 */
export function goalProtocolPrompt(prompt: string): string {
  const trimmed = prompt.trim();
  if (!isGoalCommand(trimmed)) {
    return prompt;
  }
  const goal = trimmed.replace(/^\/goal\s*/i, "").trim();
  if (!goal) {
    return prompt;
  }
  return [
    GOAL_PROTOCOL_HEADER,
    `目标：${goal}`,
    "",
    "执行协议（必须严格遵守）：",
    "1. 先把目标拆解成编号里程碑（M1、M2…），并用待办工具维护一份可勾选清单。",
    "2. 连续自主推进：每一轮都直接执行下一步实际动作（读文件 / 改代码 / 跑命令），不要停下来请示，也不要只给计划或建议。",
    "3. 遇到报错、测试失败或工具异常，自行定位原因并修复后继续，绝不把错误留给用户处理。",
    "4. 严禁中途停摆：全部里程碑跑通并完成验证（构建 / 测试 / 类型检查）之后，才允许给出最终总结汇报。",
    "5. 最终汇报：按里程碑逐项列出已完成的改动与验证结果（命令 + 关键输出），并说明遗留风险。",
    "",
    `现在开始执行目标：${goal}`,
  ].join("\n");
}

export interface useChatTurnActionsDeps {
  activeCoreMode: CoreModeEffective;
  activeModelProfile: ModelProfile | undefined;
  activeModifiedFiles: string[];
  activeSessionId: string;
  activeSessionIdRef: RefObject<string>;
  activeSlot: string;
  advisoryStore: AdvisoryStore;
  attachmentsRef: RefObject<InputAttachment[]>;
  autoResumedRunIdsRef: RefObject<Set<string>>;
  bindSessionSlot: (sessionId: string, slot: string) => void;
  boundAnyRef: RefObject<boolean>;
  client: DaemonClient | null;
  coreModeRef: RefObject<CoreMode>;
  dismissedRunIds: string[];
  eventQueuesRef: RefObject<Map<string, Record<string, unknown>[]>>;
  finalizeTurn: (sessionId: string, reason: TurnTerminalReason) => void;
  handleEffort: (effort: ThinkingEffort) => void;
  handleRunMode: (mode: RunMode) => void;
  handshake: DaemonHandshake | null;
  models: ModelProfile[];
  openSlotSocket: (slot: string) => WebSocket | null;
  persistSessionTurns: (id: string, next?: readonly ChatTurn[] | undefined) => void;
  previewDismissedRef: RefObject<boolean>;
  pushAdvisory: (input: AdvisoryInput) => void;
  pushClassifiedError: (title: string, raw: unknown) => void;
  /** 可选：主进程握手同步（断连后主动拉取新握手）。未注入时静默跳过。 */
  refresh?: (() => void) | undefined;
  refreshHistory: () => void;
  respondToApprovalRef: RefObject<((requestId: string, decision: "allow" | "deny", updatedInput?: Record<string, unknown> | undefined, slotOverride?: string | undefined) => void) | null>;
  restoreSessionTurnsRef: RefObject<((id: string, onlyWhenEmpty: boolean) => void) | null>;
  resumingRun: boolean;
  rewindTarget: { sessionId: string; turn: number; } | null;
  running: boolean;
  runningSessionIdsRef: RefObject<string[]>;
  sessionSeqRef: RefObject<number>;
  sessionSyncRef: RefObject<SessionSync | null>;
  sessions: ChatSessionMeta[];
  setActiveSessionId: Dispatch<SetStateAction<string>>;
  setApprovalRequests: Dispatch<SetStateAction<ApprovalRequest[]>>;
  setAttachments: Dispatch<SetStateAction<InputAttachment[]>>;
  setDismissedRunIds: Dispatch<SetStateAction<string[]>>;
  setResumingRun: Dispatch<SetStateAction<boolean>>;
  setRewindTarget: Dispatch<SetStateAction<{ sessionId: string; turn: number; } | null>>;
  setSessionRunning: (id: string, next: boolean) => void;
  setSessionTurns: (id: string, patch: (current: ChatTurn[]) => ChatTurn[]) => void;
  setSidebarOpen: Dispatch<SetStateAction<boolean>>;
  setTodos: Dispatch<SetStateAction<TodoItem[]>>;
  setValue: Dispatch<SetStateAction<string>>;
  sideBoundKeyRef: RefObject<string>;
  sideChatOpen: boolean;
  sideController: SideChatController;
  slotBySessionRef: RefObject<Map<string, string>>;
  slotForSession: (id: string) => string;
  startNewSession: () => void;
  stoppedSessionIdsRef: RefObject<Set<string>>;
  toolProfiles: Record<string, ToolProfileInfo>;
  touchSession: (sessionId: string, patch: Partial<Pick<ChatSessionMeta, "title" | "status" | "workspace">> & { activity?: SessionActivity | undefined; modifiedFiles?: string[] | undefined; messageCount?: number | undefined; }) => void;
  turns: ChatTurn[];
  turnsBySessionRef: RefObject<Record<string, ChatTurn[]>>;
  workspacePath: string;
  writeTurns: (patch: (current: Record<string, ChatTurn[]>) => Record<string, ChatTurn[]>) => void;
}

export interface useChatTurnActionsResult {
  activeResumableRun: { runId?: string | undefined; sessionId?: string | undefined; turn?: number | undefined; lastStep?: string | undefined; interruptedAt?: number | undefined; status?: string | undefined; } | null;
  dismissInterruptedRun: (run: ResumableRunInfo) => void;
  handleCompactContext: (targetSessionId?: string | undefined, focus?: string | undefined, silent?: boolean) => Promise<{ status: "idle" | "dispatched" | "failed"; message: string; }>;
  handleRewindConfirmed: (result: RewindSessionResult) => void;
  respondToApproval: (requestId: string, decision: "allow" | "deny", updatedInput?: Record<string, unknown> | undefined, slotOverride?: string | undefined) => void;
  resumeInterruptedRun: (run: ResumableRunInfo) => void;
  retryLast: () => void;
  send: (text: string) => void;
  stop: () => void;
  turnHistoryActions: { onRewindTurn?: undefined; onForkTurn?: undefined; } | { onRewindTurn: (turn: number) => void; onForkTurn: (turn: number) => void; };
}

export function useChatTurnActions({
  activeCoreMode,
  activeModelProfile,
  activeModifiedFiles,
  activeSessionId,
  activeSessionIdRef,
  activeSlot,
  advisoryStore,
  attachmentsRef,
  autoResumedRunIdsRef,
  bindSessionSlot,
  boundAnyRef,
  client,
  coreModeRef,
  dismissedRunIds,
  eventQueuesRef,
  finalizeTurn,
  handleEffort,
  handleRunMode,
  handshake,
  models,
  openSlotSocket,
  persistSessionTurns,
  previewDismissedRef,
  pushAdvisory,
  pushClassifiedError,
  refresh,
  refreshHistory,
  respondToApprovalRef,
  restoreSessionTurnsRef,
  resumingRun,
  rewindTarget,
  running,
  runningSessionIdsRef,
  sessionSeqRef,
  sessionSyncRef,
  sessions,
  setActiveSessionId,
  setApprovalRequests,
  setAttachments,
  setDismissedRunIds,
  setResumingRun,
  setRewindTarget,
  setSessionRunning,
  setSessionTurns,
  setSidebarOpen,
  setTodos,
  setValue,
  sideBoundKeyRef,
  sideChatOpen,
  sideController,
  slotBySessionRef,
  slotForSession,
  startNewSession,
  stoppedSessionIdsRef,
  toolProfiles,
  touchSession,
  turns,
  turnsBySessionRef,
  workspacePath,
  writeTurns,
}: useChatTurnActionsDeps): useChatTurnActionsResult {
  const handleRewindTurn = useCallback((turn: number) => {
    setRewindTarget({ sessionId: activeSessionIdRef.current, turn });
  }, []);
  const handleForkTurn = useCallback(
    (turn: number) => {
      const sourceId = activeSessionIdRef.current;
      if (!client || !sourceId || sourceId === "main") {
        return;
      }
      client
        .forkSession(sourceId, { turn })
        .then((result) => {
          recordForkRelation(sourceId, result.sessionId);
          // The daemon persisted the fork; refresh the sidebar first so the new
          // row exists, then switch to it and restore its transcript.
          refreshHistory();
          activeSessionIdRef.current = result.sessionId;
          setActiveSessionId(result.sessionId);
          setSidebarOpen(true);
          restoreSessionTurnsRef.current?.(result.sessionId, true);
          pushAdvisory({
            id: `session:fork:${result.sessionId}`,
            categoryKey: `session:fork:${result.sessionId}`,
            dedupKey: `session:fork:${result.sessionId}`,
            severity: "info",
            title: `已从第 ${turn} 轮创建新分支会话`,
            detail: "新分支拥有独立的对话与文件快照，原会话保持不变。",
          });
        })
        .catch((error: unknown) => pushClassifiedError("分支未创建", error));
    },
    [client, pushAdvisory, pushClassifiedError, refreshHistory],
  );
  const handleRewindConfirmed = useCallback(
    (result: RewindSessionResult) => {
      const target = rewindTarget;
      const sessionId = target?.sessionId ?? activeSessionIdRef.current;
      const includesChat = result.mode === "chat_only" || result.mode === "both";
      if (includesChat && sessionId) {
        writeTurns((current) => ({ ...current, [sessionId]: [] }));
        restoreSessionTurnsRef.current?.(sessionId, false);
      }
      refreshHistory();
      const title =
        result.mode === "files_only"
          ? "文件已恢复到该轮"
          : result.mode === "chat_only"
            ? "对话已回滚到该轮"
            : "对话与文件已回滚到该轮";
      const restored =
        result.mode === "chat_only"
          ? `已移除 ${result.preview?.chat?.messagesRemoved ?? 0} 条对话消息。`
          : result.mode === "files_only"
            ? `已恢复 ${result.filesRestored} 个文件。`
            : `已恢复 ${result.filesRestored} 个文件，并移除 ${
                result.preview?.chat?.messagesRemoved ?? 0
              } 条对话消息。`;
      pushAdvisory({
        id: `session:rewind:${sessionId}:${result.turn}`,
        categoryKey: `session:rewind:${sessionId}`,
        dedupKey: `session:rewind:${sessionId}:${result.turn}:${result.rewind_restore_ms}`,
        severity: "info",
        title,
        detail: result.preRewindBackup
          ? `${restored} 回滚前的状态已另存为保护快照。`
          : restored,
        technicalDetails: result.preRewindBackup
          ? `保护快照：${result.preRewindBackup}`
          : undefined,
      });
    },
    [pushAdvisory, refreshHistory, rewindTarget, writeTurns],
  );
  const turnHistoryActions = useMemo(
    () =>
      running
        ? {}
        : {
            onRewindTurn: handleRewindTurn,
            onForkTurn: handleForkTurn,
          },
    [handleForkTurn, handleRewindTurn, running],
  );
  useEffect(() => {
    sessionSyncRef.current = (sessionId, patch, reason) => {
      touchSession(sessionId, patch);
      if (reason === "turn") {
        // The assistant just finished: write the whole turn list (question,
        // answer, thinking, tool cards, files, attachments) to `chat.db`.
        persistSessionTurns(sessionId);
        refreshHistory();
      }
    };
    return () => {
      sessionSyncRef.current = null;
    };
  }, [touchSession, refreshHistory, persistSessionTurns]);
  const handleCompactContext = useCallback(
    async (
      targetSessionId?: string,
      focus?: string,
      silent = false,
    ): Promise<{ status: "dispatched" | "idle" | "failed"; message: string }> => {
      const sessionId = targetSessionId || activeSessionId;
      const push = (note: string) =>
        setSessionTurns(sessionId, (current) => [...current, localNoteTurn(note)]);
      const report = (
        status: "dispatched" | "idle" | "failed",
        message: string,
      ): { status: "dispatched" | "idle" | "failed"; message: string } => {
        if (!silent) {
          push(message);
        }
        return { status, message };
      };
      if (!client) {
        return report("failed", "尚未连接后端进程，无法压缩上下文。");
      }
      const trimmed = focus?.trim();
      // 空闲会话（历史会话 / 重启后还没发过消息）不再直接放弃：先给这次压缩
      // 分配并绑定一个槽位、把该槽的流打开，再把 sessionId / cwd / modelId
      // 一并交给后端，由它带着该会话的历史自动拉起 agent 完成压缩。
      let slot = slotForSession(sessionId);
      if (!slot) {
        slot = allocateNextChatSlot(slotBySessionRef.current.values());
        if (sessionId) {
          bindSessionSlot(sessionId, slot);
          boundAnyRef.current = true;
        }
      }
      openSlotSocket(slot);
      try {
        const result = await client.compactAgent(slot, focus, {
          sessionId,
          cwd: workspacePath,
          modelId: activeModelProfile?.id,
        });
        if (result?.error) {
          throw new Error(result.error);
        }
        // 空闲 / 未启动：结构化状态，不是失败。
        if (result?.idle === true || result?.status === "idle") {
          return report(
            "idle",
            result.message || "当前会话没有运行中的 agent，发送一条消息后可压缩上下文。",
          );
        }
        return report(
          "dispatched",
          trimmed ? `已发送上下文压缩请求（关注点：${trimmed}）。` : "已发送上下文压缩请求。",
        );
      } catch (error) {
        const reason = error instanceof Error ? error.message : String(error ?? "");
        report("failed", reason ? `上下文压缩失败：${reason}` : "上下文压缩失败，请重试。");
        return { status: "failed", message: reason || "上下文压缩失败" };
      }
    },
    [
      activeModelProfile,
      activeSessionId,
      bindSessionSlot,
      boundAnyRef,
      client,
      openSlotSocket,
      setSessionTurns,
      slotBySessionRef,
      slotForSession,
      workspacePath,
    ],
  );
  const send = useCallback(
    (text: string) => {
      /**
       * A brand-new chat starts on the placeholder id `main`. The daemon
       * persists under whatever id it is given, so `main` would collide with
       * the placeholder row and produce a second `chat0-<ts>` twin: mint a real
       * unique id before the very first send instead.
       */
      let targetSessionId = activeSessionId;
      if (!targetSessionId || targetSessionId === "main") {
        targetSessionId = `session-${Date.now()}-${++sessionSeqRef.current}`;
        // 同步 ref：紧跟其后的 `openSlotSocket` / `handleAgentEvent` 用的是 ref，
        // 只 setState 会让本轮的 slot 绑定与事件路由读到上一个会话 id。
        activeSessionIdRef.current = targetSessionId;
        setActiveSessionId(targetSessionId);
        setSidebarOpen(true);
      }
      const turnAttachments = turnAttachmentsFromInput(attachmentsRef.current);
      const composed = withAttachmentContext(text, attachmentsRef.current);
      // 批次 3 / Quote-1：内联 `[[ref]]…[[/ref]]` 令牌只服务于气泡里的 `@` 芯片，
      // 发给模型前必须展开成可读引用（`> [引用] 原文`），绝不丢引用原文，
      // 也绝不把裸标签交给模型。用户气泡仍用未展开的 `text`。
      const prompt = promptTextWithInlineReferences(composed).trim();
      if (!prompt) {
        return;
      }
      // A new turn resets "the user folded the preview away", so工具调用 can pull
      // it out again. Same round only: this is the only place it clears.
      previewDismissedRef.current = false;
      const local = resolveLocalSlashCommand(prompt, { turnId: `turn-${Date.now()}` });
      if (local.handled) {
        setValue(local.composer);
        switch (local.action.kind) {
          case "new":
            startNewSession();
            return;
          case "clear":
            return;
          case "help":
            setSessionTurns(targetSessionId, (current) => [
              ...current,
              buildHelpTurn(`help-${Date.now()}`),
            ]);
            return;
          case "sessions":
            setSidebarOpen(true);
            return;
          case "undo":
            setSessionTurns(targetSessionId, (current) => {
              let index = -1;
              for (let position = current.length - 1; position >= 0; position -= 1) {
                if (current[position].user) {
                  index = position;
                  break;
                }
              }
              return index < 0 ? current : current.slice(0, index);
            });
            return;
          case "mode":
            handleRunMode(local.action.mode);
            setSessionTurns(targetSessionId, (current) => [
              ...current,
              localNoteTurn(slashOutcomeNote(local.action)),
            ]);
            return;
          case "think":
            handleEffort(local.action.effort);
            setSessionTurns(targetSessionId, (current) => [
              ...current,
              localNoteTurn(slashOutcomeNote(local.action)),
            ]);
            return;
          case "compact":
            // B6：控制命令，不再当普通提问发给模型。失败原因由
            // `handleCompactContext` 写进对话流，这里只吞掉它抛出的 rejection。
            void handleCompactContext(targetSessionId, local.action.focus).catch(() => undefined);
            setValue("");
            return;
        }
      }
      setSessionTurns(targetSessionId, (current) => [
        ...current,
        {
          id: `turn-${Date.now()}`,
          revision: 0,
          // The bubble shows the user's own words; attachments render above it.
          user: text.trim() || prompt,
          attachments: turnAttachments.length > 0 ? turnAttachments : undefined,
          answer: "",
          timelineSteps: [],
          completed: false,
          // Turn telemetry: the elapsed time and tok/s are stamped when the
          // terminal frame arrives, never on the optimistic turn.
          startedAtMs: Date.now(),
          // 模块 5：先把当前生效内核记在回合上；`system:init` 到达后会以
          // 实时下发的 `tool_profile` 覆盖，并据此判断是否发生了切档。
          toolProfile: activeCoreMode,
          toolCount: toolProfiles[activeSessionId]?.toolCount,
        },
      ]);
      setValue("");
      setAttachments([]);
      // Persist the outgoing question immediately: the row must exist in
      // `chat.db` even if the app is closed before the answer arrives.
      persistSessionTurns(targetSessionId, [
        ...(turnsBySessionRef.current[targetSessionId] ?? []),
      ]);
      // The slot bound to this conversation; never a hardcoded `chat0`, so a
      // second conversation streams on its own agent in parallel.
      const slot =
        slotForSession(targetSessionId) ||
        allocateNextChatSlot(slotBySessionRef.current.values());
      if (targetSessionId) {
        bindSessionSlot(targetSessionId, slot);
        boundAnyRef.current = true;
      }
      // 仅当会话标题仍为空或默认占位时写入临时首句标题，绝不覆盖已总结或用户重命名的标题。
      const existingTitle = (
        sessions.find((item) => item.id === targetSessionId)?.title ?? ""
      ).trim();
      const shouldSeedTitle =
        !existingTitle || existingTitle === "新对话" || existingTitle === "未命名对话";
      touchSession(targetSessionId, {
        ...(shouldSeedTitle ? { title: prompt.replace(/\s+/g, " ").slice(0, 48) } : {}),
        status: "running",
        workspace: workspacePath ?? undefined,
        modifiedFiles: activeModifiedFiles,
      });
      // A fresh prompt reopens the stream: the previous 停止 must not keep
      // discarding the frames of the new turn.
      stoppedSessionIdsRef.current.delete(targetSessionId);
      setSessionRunning(targetSessionId, true);
      openSlotSocket(slot);
      if (!client) {
        return;
      }
      setTodos([]);
      // If the previous turn was stopped/aborted before producing any reply,
      // the daemon subprocess was killed and its in-memory history is empty.
      // Carry that unanswered user instruction into the outgoing prompt so
      // follow-ups like "重试一下" never lose context.
      const priorTurns = turnsBySessionRef.current[targetSessionId] ?? [];
      const prevTurn = priorTurns.length >= 2 ? priorTurns[priorTurns.length - 2] : undefined;
      const carryStoppedPrompt =
        prevTurn &&
        (prevTurn.terminalReason === "stopped" || prevTurn.terminalReason === "error") &&
        !prevTurn.answer.trim() &&
        Boolean(prevTurn.user?.trim());
      // `/goal …` 长期目标：气泡保留原文，发给模型的正文带上执行协议。
      const modelPrompt = goalProtocolPrompt(prompt);
      const outgoingPrompt = carryStoppedPrompt
        ? `[上一轮用户指令被提前停止，尚未收到回复]\n${promptTextWithInlineReferences(prevTurn!.user!.trim())}\n\n[当前用户消息]\n${modelPrompt}`
        : modelPrompt;
      // 断连提示只写一条：`agentStart` 失败后 `agentSend` 会跟着一起失败。
      let disconnectNoted = false;
      const noteDisconnect = (error: unknown): void => {
        if (disconnectNoted || !isDaemonDisconnectedError(error)) {
          return;
        }
        disconnectNoted = true;
        setSessionTurns(targetSessionId, (current) => [
          ...current,
          localNoteTurn("后台服务已断开，正在自动重连，请稍候重试…"),
        ]);
        // 主进程自动拉起新 daemon 后 port / token 会变，同步一次握手。
        refresh?.();
      };
      client
        .agentStart(slot, { sessionId: targetSessionId })
        .catch((error: unknown) => noteDisconnect(error))
        .finally(() => {
          client
            .agentSend(slot, {
              // The daemon must persist under THIS session id, otherwise it
              // invents its own `chat0-<ts>` row and the sidebar lists the same
              // conversation twice (`运行中` + `静默中`).
              sessionId: targetSessionId,
              // 模块 5：内核档位偏好作为可选字段透传（`auto` 时省略，由宿主选路）。
              core_mode: coreModeRef.current === "auto" ? undefined : coreModeRef.current,
              // 同一会话内切换 CleanCore / HeavyCore 时，后端带着原 sessionId
              // 重启该 slot 子进程并写入 LUNAC_TOOL_PROFILE，使选择真正生效。
              tool_profile: toolProfileForCoreMode(coreModeRef.current) || undefined,
              line: JSON.stringify({
                type: "user",
                message: { role: "user", content: outgoingPrompt },
              }),
            })
            .catch((error: unknown) => {
              noteDisconnect(error);
              setSessionRunning(targetSessionId, false);
            });
        });
      refreshHistory();
    },
    [
      activeSessionId,
      activeCoreMode,
      activeModifiedFiles,
      bindSessionSlot,
      client,
      handleEffort,
      handleRunMode,
      openSlotSocket,
      persistSessionTurns,
      refresh,
      refreshHistory,
      setSessionRunning,
      setSessionTurns,
      slotForSession,
      startNewSession,
      touchSession,
      toolProfiles,
      workspacePath,
      handleCompactContext,
    ],
  );
  const respondToApproval = useCallback(
    (
      requestId: string,
      decision: "allow" | "deny",
      updatedInput?: Record<string, unknown>,
      slotOverride?: string,
    ) => {
      setApprovalRequests((current) => current.filter((item) => item.id !== requestId));
      // Resolving an approval drops its iOS banner immediately, so the header
      // capsule badge never counts a request the user already answered.
      advisoryStore.dismiss(`approval:${requestId}`);
      if (!client) {
        return;
      }
      // Field names follow `/api/agent/:slot/approval` in the daemon:
      // request_id + decision, with an optional updated_input payload.
      client
        .agentApproval(slotOverride || activeSlot || "chat0", {
          request_id: requestId,
          requestId,
          decision,
          behavior: decision,
          updated_input: updatedInput,
          updatedInput,
        } as unknown as AgentSendRequest)
        .catch(() => {
          setSessionTurns(activeSessionId, (current) => [
            ...current,
            localNoteTurn(decision === "allow" ? "审批提交失败，请重试。" : "拒绝未送达，请重试。"),
          ]);
        });
    },
    [activeSessionId, activeSlot, advisoryStore, client, setSessionTurns],
  );
  respondToApprovalRef.current = respondToApproval;
  const stop = useCallback(() => {
    // Only the active conversation is stopped; other slots keep streaming.
    const sessionId = activeSessionId;
    // `agentStop` kills the daemon process, but frames that were already on the
    // wire keep arriving. Marking the session first is what makes the stream
    // actually stop: `handleAgentEvent` drops every non-terminal frame of a
    // stopped session instead of appending it to the bubble.
    stoppedSessionIdsRef.current.add(sessionId);
    setSessionRunning(sessionId, false);
    // Frames queued for this session must not be replayed after the stop.
    eventQueuesRef.current.delete(sessionId);
    setApprovalRequests([]);
    // Close the turn on screen right away: the terminal frame never arrives when
    // the process is killed, so the bubble used to keep its streaming state.
    // `stopped` freezes the breathing dot in the same tick and folds the whole
    // timeline into its `已停止` summary row.
    finalizeTurn(sessionId, "stopped");
    touchSession(sessionId, { status: "completed", activity: "idle" });
    persistSessionTurns(sessionId);
    if (activeSlot) {
      // 运行中的 shell 命令先逐条经 tool_control 定点强杀（核心代理按 tool_use_id
      // 找到进程树并终止 Job Object），再停 agent 进程；否则后台命令的进程树
      // 可能脱离回收，看起来「停止成功」实际还在跑。
      const runningIds = turns.flatMap((turn) =>
        (turn.actions ?? [])
          .filter((action) => action.status === "running" && (action.command || action.label))
          .map((action) => action.id),
      );
      for (const id of runningIds) {
        void client
          ?.agentSend(
            activeSlot,
            JSON.stringify({ type: "tool_control", action: "stop", tool_use_id: id }),
          )
          .catch(() => {});
      }
      const killAgent = () => {
        client?.agentStop(activeSlot).catch(() => {});
      };
      if (runningIds.length > 0) {
        // 给核心代理一个轮询拍（50ms）收到 tool_control 并杀树的时间。
        window.setTimeout(killAgent, 180);
      } else {
        killAgent();
      }
    }
  }, [
    activeSessionId,
    activeSlot,
    client,
    finalizeTurn,
    persistSessionTurns,
    setSessionRunning,
    touchSession,
    turns,
  ]);
  const retryLast = useCallback(() => {
    const last = [...turns].reverse().find((turn) => turn.user);
    if (last?.user) {
      send(last.user);
    }
  }, [turns, send]);
  const activeResumableRun = useMemo(() => {
    const session = sessions.find((item) => item.id === activeSessionId);
    const run = session?.resumableRun;
    if (!run) {
      return null;
    }
    // A bar dismissed from this window stays hidden for this run only.
    if (run.runId && dismissedRunIds.includes(run.runId)) {
      return null;
    }
    return run;
  }, [dismissedRunIds, activeSessionId, sessions]);
  const resumeInterruptedRun = useCallback(
    (run: ResumableRunInfo) => {
      if (!client || resumingRun) {
        return;
      }
      const slot = activeSlot || slotForSession(activeSessionId) || "chat0";
      // 续跑后的帧是从这个槽的 socket 流回来的：先绑定「会话 → 槽」并把流
      // 打开，否则 `resume-run` 成功了界面也收不到任何输出。
      if (activeSessionId) {
        bindSessionSlot(activeSessionId, slot);
        boundAnyRef.current = true;
        // 上一次的「停止」不能继续吞掉自愈续跑后的帧。
        stoppedSessionIdsRef.current.delete(activeSessionId);
      }
      openSlotSocket(slot);
      setResumingRun(true);
      const runId = run.runId ?? "";
      const body: Record<string, unknown> = {
        session_id: activeSessionId,
        run_id: runId,
      };
      client
        .postJson(`/api/agent/${encodeURIComponent(slot)}/resume-run`, body)
        .then(() => {
          setResumingRun(false);
          setSessionRunning(activeSessionId, true);
        })
        .catch(() => {
          setResumingRun(false);
          // No journal row survived (or the slot refused): continue in place by
          // sending the resume instruction as the next turn of this session.
          const last = [...turns].reverse().find((turn) => turn.user);
          const step = run.lastStep?.trim() ?? "";
          const prompt = `[resume] 上次长命令因重启中断，请检查现场状态后继续完成。${
            step ? `最后一步：${step}` : ""
          }${last?.user ? `\n原指令：${last.user}` : ""}`;
          send(prompt);
        });
    },
    [
      activeSessionId,
      activeSlot,
      bindSessionSlot,
      boundAnyRef,
      client,
      openSlotSocket,
      resumingRun,
      send,
      setSessionRunning,
      slotForSession,
      stoppedSessionIdsRef,
      turns,
    ],
  );
  const dismissInterruptedRun = useCallback((run: ResumableRunInfo) => {
    const runId = run.runId ?? "";
    if (!runId) {
      return;
    }
    setDismissedRunIds((ids) => (ids.includes(runId) ? ids : [...ids, runId]));
  }, []);
  const settleZombieTurns = useCallback(() => {
    const live = new Set(runningSessionIdsRef.current);
    live.add(BENCHMARK_SESSION_ID);
    writeTurns((current) => {
      let changed = false;
      const next: Record<string, ChatTurn[]> = {};
      for (const [sessionId, list] of Object.entries(current)) {
        if (live.has(sessionId) || !list.some((turn) => !turn.completed)) {
          next[sessionId] = list;
          continue;
        }
        changed = true;
        next[sessionId] = list.map<ChatTurn>((turn) => {
          if (turn.completed) {
            return turn;
          }
          return {
            ...turn,
            completed: true,
            terminalReason: "exited",
            actions: turn.actions?.map((action) =>
              action.status === "running"
                ? { ...action, status: "error" as ChatActionStatus, isError: true }
                : action,
            ),
          };
        });
      }
      return changed ? next : current;
    });
  }, [writeTurns]);
  const autoResumeInterrupted = useCallback(() => {
    if (!client || resumingRun) {
      return;
    }
    const session = sessions.find((item) => item.id === activeSessionId);
    const run = session?.resumableRun;
    if (!session || !run) {
      return;
    }
    if (session.status === "running" || session.status === "waiting_approval") {
      return;
    }
    const runId = run.runId || `${session.id}:${run.turn ?? 0}`;
    if (!runId || autoResumedRunIdsRef.current.has(runId)) {
      return;
    }
    if (dismissedRunIds.includes(runId)) {
      return;
    }
    autoResumedRunIdsRef.current.add(runId);
    resumeInterruptedRun(run);
  }, [activeSessionId, client, dismissedRunIds, resumingRun, resumeInterruptedRun, sessions]);
  useEffect(() => {
    const off = window.lunac?.onWindowVisibility?.((payload) => {
      if (payload.kind !== "chat" || !payload.visible) {
        return;
      }
      settleZombieTurns();
      autoResumeInterrupted();
    });
    return () => {
      off?.();
    };
  }, [autoResumeInterrupted, settleZombieTurns]);
  /**
   * 重启自愈：应用刚打开时窗口本来就是可见的，`onWindowVisibility` 不会再触发，
   * 而 `sessions` 是异步加载完成的 —— 所以必须在 `client` 就绪、会话列表到齐
   * 之后主动检查一次可续跑的 `resumableRun`。同一 `runId` 仍由
   * `autoResumedRunIdsRef` 去重，只会触发一次，不会死循环。
   */
  useEffect(() => {
    if (!client) {
      return;
    }
    // `activeSessionId` 尚未出现在已加载的会话列表里时还没有可续跑的对象。
    if (!sessions.some((item) => item.id === activeSessionId)) {
      return;
    }
    settleZombieTurns();
    autoResumeInterrupted();
  }, [client, sessions, activeSessionId, autoResumeInterrupted, settleZombieTurns]);
  const mainNoteRef = useRef<() => string>(() => "");
  mainNoteRef.current = () => {
    const turns = turnsBySessionRef.current[activeSessionIdRef.current] ?? [];
    return turns
      .filter((turn) => typeof turn.user === "string" && turn.user.trim().length > 0)
      .slice(-4)
      .map((turn) => {
        const question = (turn.user as string).trim().slice(0, 400);
        const finished = turn.completed !== false;
        const answer =
          finished && typeof turn.answer === "string" ? turn.answer.trim().slice(0, 400) : "";
        return `> 主对话：${question}${answer ? `\n> 回答：${answer}` : ""}`;
      })
      .join("\n");
  };
  useEffect(() => {
    sideController.setSender((text, meta) => {
      if (!client) {
        return false;
      }
      // 侧对话是主对话的旁支，但**上下文必须隔离**：绝不复用主会话的
      // `activeSessionId` 绑定 `side` 槽，每个侧对话线程各自一个
      // `side-<线程 id>`，否则切线程会把上一条线程的历史串进来。
      const sideSessionId = meta?.sessionId ? `side-${meta.sessionId}` : "side-default";
      const note = sideController.isSyncEnabled() ? mainNoteRef.current() : "";
      // 侧对话自己选中的模型走真实协议字段（对齐主对话传参），不再往正文里
      // 硬塞 `[侧对话模型]` 注记。
      const sideModel =
        (meta?.modelId
          ? models.find(
              (m) => m.id === meta.modelId || m.model === meta.modelId || m.name === meta.modelId,
            )
          : undefined) ?? activeModelProfile;
      const attachmentNote =
        meta?.attachments && meta.attachments.length > 0
          ? `[附件] ${meta.attachments
              .map((file) => file.path || file.name)
              .filter(Boolean)
              .join("、")}`
          : "";
      const notes = [note, attachmentNote].filter(Boolean).join("\n");
      const line = JSON.stringify({
        type: "user",
        message: {
          role: "user",
          content: notes ? `${text}\n\n${notes}` : text,
        },
      });
      sideController.syncContextNow();
      // 换线程或换模型时必须先停掉旧绑定：`side` 槽是长驻进程，不先停它会
      // 继续用上一条线程的历史与上一个模型作答。
      const sideKey = `${sideSessionId}|${sideModel?.model ?? ""}`;
      const boundKey = sideBoundKeyRef.current;
      const rebind = boundKey !== "" && boundKey !== sideKey;
      // `cwd` / `model` / `provider` 与主对话 `/start` 同一套参数；共享类型还没
      // 声明这三个可选字段，这里按 wire 形状透传。
      const startPayload = {
        sessionId: sideSessionId,
        ...(workspacePath ? { cwd: workspacePath } : {}),
        ...(sideModel ? { model: sideModel.model, provider: sideModel.provider } : {}),
      } as unknown as AgentSendRequest;
      const fail = (error: unknown) => {
        const message =
          error instanceof Error ? error.message : String(error ?? "未知错误");
        if (isDaemonDisconnectedError(error)) {
          // 侧对话同样不能把断连吞成裸错误：给明确的重连提示，但保留原始原因。
          sideController.finish(
            `（后台服务已断开，正在自动重连，请稍候重试… 原因：${message}）`,
          );
          refresh?.();
          return;
        }
        sideController.finish(`（侧对话发送失败：${message}）`);
      };
      void (async () => {
        if (rebind) {
          // allow-silent: 旧槽可能本来就没在运行，停止失败不该拦住新的一轮。
          await client.agentStop("side").catch(() => {});
        }
        await client.agentStart("side", startPayload);
        sideBoundKeyRef.current = sideKey;
        await client.agentSend("side", { line, sessionId: sideSessionId });
      })().catch(fail);
      return true;
    });
    return () => sideController.setSender(null);
  }, [client, sideController, models, activeModelProfile, refresh, workspacePath]);
  useEffect(() => {
    if (!sideChatOpen || !handshake || typeof WebSocket === "undefined") {
      return;
    }
    // The side slot has its own socket and transcript: main chat events never
    // flow through here and side events never touch `turns`.
    const ws = new WebSocket(agentWsUrl(handshake, "side"));
    ws.onmessage = (event) => {
      try {
        const parsed = JSON.parse(String(event.data)) as Record<string, unknown>;
        const ev = (parsed.event as Record<string, unknown> | undefined) ?? parsed;
        // Live frames come in two shapes: the daemon's own envelope
        // (`type: "delta" / "result"`) and raw stream-json
        // (`type: "stream_event"` with `event.delta.text`, `assistant` with
        // `message.content[].text`, `result` with `result`).
        const inner = (ev.event as Record<string, unknown> | undefined) ?? ev;
        const block = (inner.delta as Record<string, unknown> | undefined) ?? {};
        const message = (inner.message as Record<string, unknown> | undefined) ?? {};
        const content = Array.isArray(message.content) ? message.content : [];
        const blockText = content
          .map((item) =>
            item && typeof item === "object" && (item as { type?: string }).type === "text"
              ? String((item as { text?: unknown }).text ?? "")
              : "",
          )
          .join("");
        const text =
          typeof ev.delta === "string"
            ? ev.delta
            : typeof block.text === "string"
              ? block.text
              : typeof ev.text === "string"
                ? ev.text
                : blockText;
        if (text) {
          sideController.receiveDelta(text);
        }
        if (ev.type === "result" || ev.type === "turn_end" || inner.type === "result") {
          sideController.finish(
            typeof ev.result === "string"
              ? ev.result
              : typeof inner.result === "string"
                ? inner.result
                : undefined,
          );
        }
      } catch {
        // ignore malformed frame
      }
    };
    return () => {
      ws.onmessage = null;
      ws.close();
    };
  }, [handshake, sideChatOpen, sideController]);
  useEffect(() => () => sideController.dispose(), [sideController]);

  return { activeResumableRun, dismissInterruptedRun, handleCompactContext, handleRewindConfirmed, respondToApproval, resumeInterruptedRun, retryLast, send, stop, turnHistoryActions };
}
