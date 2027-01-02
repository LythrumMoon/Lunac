/**
 * useChatAgentStream: ChatHost slice lifted verbatim out of `WindowRouter.tsx`.
 * Pure structural split �� every statement keeps its original order and body.
 */

import { useCallback, useEffect, useRef } from "react";
import type { Dispatch, SetStateAction, RefObject } from "react";
import type { DaemonClient } from "../../api/daemonClient";
import type { DaemonHandshake } from "../../api/types";
import { AdvisoryStore } from "../../stores/advisoryStore";
import { appendTimelineStepNote, appendTimelineThinking, upsertTimelineAction, appendTimelineFileChange, ChatSessionMeta, SessionActivity } from "../../stores/chatStore";
import type { ApprovalRequest } from "../chat/ApprovalDock";
import { CoreModeEffective, coreSwitchNotice as coreSwitchNoticeText, coreModeFromToolProfile, RunMode, TokenUsage } from "../chat/ChatInputCard";
import { agentEventPatch, legacyTextDelta, ChatTurn, eventHasToolUse, mergeChatActions, approvalRequestFromControl, TodoItem, TurnTerminalReason } from "../chat/ChatStream";
import { todosFromAgentEvent } from "../chat/stream/agentEventParsing";
import {
  applyAnswerStreamFrame,
  isVerifyReminderEvent,
  resolveCompletedAnswer,
} from "../chat/stream/answerStream";
import { advisoryFromAgentEvent } from "../chat/agentAdvisories";
import { classifyChatError, isFatalChatError } from "../chat/errorClassification";
import { tokenUsageFromEvent } from "../chat/tokenUsage";
import { canonicalUsageEvent } from "../chat/usageTelemetry";
import type { PreviewAutoSurface } from "../preview/PreviewPanel";
import { softNudgeNoteFromAgentEvent, terminalReasonFromAgentEvent, fileChangesForTurn, mergeChangedFiles, CORE_SWITCH_NOTICE_MS, toolNamesForTurn, previewSurfaceForTool, toolProfileFromAgentEvent, contextCharsFromAgentEvent, isTerminalAgentEvent, ToolProfileInfo } from "./agentEventHelpers";
import { upsertSessionMeta, sessionsFromHistoryList, SessionSync } from "./sessionHelpers";

export interface useChatAgentStreamDeps {
  activeSessionId: string;
  activeSessionIdRef: RefObject<string>;
  advisoryStore: AdvisoryStore;
  autoOpenPreviewRef: RefObject<((surface: PreviewAutoSurface, path?: string | undefined) => void) | null>;
  client: DaemonClient | null;
  coreSwitchTimerRef: RefObject<number | null>;
  eventQueuesRef: RefObject<Map<string, Record<string, unknown>[]>>;
  finalizeTurn: (sessionId: string, reason: TurnTerminalReason) => void;
  handshake: DaemonHandshake | null;
  mergeTurnUsageIntoLatest: (sessionId: string, ev: Record<string, unknown>) => void;
  openSlotSocket: (slot: string) => WebSocket | null;
  respondToApprovalRef: RefObject<((requestId: string, decision: "allow" | "deny", updatedInput?: Record<string, unknown> | undefined, slotOverride?: string | undefined) => void) | null>;
  runModeRef: RefObject<RunMode>;
  runningSessionIds: string[];
  runningSessionIdsRef: RefObject<string[]>;
  scheduleMidTurnSave: (id: string) => void;
  selfUpdateCheckRef: RefObject<() => void>;
  sessionBySlotRef: RefObject<Map<string, string>>;
  setApprovalRequests: Dispatch<SetStateAction<ApprovalRequest[]>>;
  setContextChars: Dispatch<SetStateAction<{ systemPromptChars?: number | undefined; toolSchemaChars?: number | undefined; }>>;
  setCoreSwitchNotice: Dispatch<SetStateAction<string>>;
  setSessionRunning: (id: string, next: boolean) => void;
  setSessionTurns: (id: string, patch: (current: ChatTurn[]) => ChatTurn[]) => void;
  setSessions: Dispatch<SetStateAction<ChatSessionMeta[]>>;
  setTodos: Dispatch<SetStateAction<TodoItem[]>>;
  setTokenUsage: Dispatch<SetStateAction<TokenUsage>>;
  setToolProfiles: Dispatch<SetStateAction<Record<string, ToolProfileInfo>>>;
  slotBySessionRef: RefObject<Map<string, string>>;
  stampTurnTelemetry: (sessionId: string, ev: Record<string, unknown>) => void;
  stoppedSessionIdsRef: RefObject<Set<string>>;
  thinkingStartedRef: RefObject<Map<string, number>>;
  turnFileTouchedRef: RefObject<Set<string>>;
  workspacePath: string;
}

export interface useChatAgentStreamResult {
  handleAgentEventRef: RefObject<(slot: string, ev: Record<string, unknown>) => void>;
  refreshHistory: () => void;
  sessionSyncRef: RefObject<SessionSync | null>;
  touchSession: (sessionId: string, patch: Partial<Pick<ChatSessionMeta, "status" | "title" | "workspace">> & { activity?: SessionActivity | undefined; modifiedFiles?: string[] | undefined; messageCount?: number | undefined; }) => void;
}

export function useChatAgentStream({
  activeSessionId,
  activeSessionIdRef,
  advisoryStore,
  autoOpenPreviewRef,
  client,
  coreSwitchTimerRef,
  eventQueuesRef,
  finalizeTurn,
  handshake,
  mergeTurnUsageIntoLatest,
  openSlotSocket,
  respondToApprovalRef,
  runModeRef,
  runningSessionIds,
  runningSessionIdsRef,
  scheduleMidTurnSave,
  selfUpdateCheckRef,
  sessionBySlotRef,
  setApprovalRequests,
  setContextChars,
  setCoreSwitchNotice,
  setSessionRunning,
  setSessionTurns,
  setSessions,
  setTodos,
  setTokenUsage,
  setToolProfiles,
  slotBySessionRef,
  stampTurnTelemetry,
  stoppedSessionIdsRef,
  thinkingStartedRef,
  turnFileTouchedRef,
  workspacePath,
}: useChatAgentStreamDeps): useChatAgentStreamResult {
  const sessionSyncRef = useRef<SessionSync | null>(null);
  const handleAgentEventRef = useRef<(slot: string, ev: Record<string, unknown>) => void>(
    () => {},
  );
  useEffect(() => {
    if (!handshake || typeof WebSocket === "undefined") {
      return;
    }
    // Reconnect every slot that is currently bound to a session.
    const bound = new Set<string>(slotBySessionRef.current.values());
    for (const id of [...runningSessionIds, activeSessionId]) {
      const slot = slotBySessionRef.current.get(id);
      if (slot) {
        bound.add(slot);
      }
    }
    for (const slot of bound) {
      openSlotSocket(slot);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [handshake, openSlotSocket]);
  const drainAgentEvents = useCallback(
    (sessionId: string, queue: Record<string, unknown>[]) => {
      while (queue.length > 0) {
        const ev = queue.shift()!;
        if (isVerifyReminderEvent(ev)) {
          // 收到收尾核验补跑提醒时，若正文主回答已产出则立即锁定，避免随后的
          // 核验工具调用把整篇主报告降级进过程区。
          setSessionTurns(sessionId, (current) => {
            const last = current[current.length - 1];
            if (!last || !(last.answer ?? "").trim()) {
              return current;
            }
            return [
              ...current.slice(0, -1),
              {
                ...last,
                revision: last.revision + 1,
                verificationLocked: true,
              },
            ];
          });
          continue;
        }
        const softNote = softNudgeNoteFromAgentEvent(ev);
        if (softNote) {
          // Soft nudge / circuit messages stay inside the collapsed timeline.
          setSessionTurns(sessionId, (current) => {
            const last = current[current.length - 1];
            if (!last) {
              return current;
            }
            return [
              ...current.slice(0, -1),
              {
                ...last,
                revision: last.revision + 1,
                timelineSteps: appendTimelineStepNote(last.timelineSteps, softNote),
              },
            ];
          });
        }
        const patch = agentEventPatch(ev);
        if (!patch) {
          continue;
        }
        setSessionTurns(sessionId, (current) => {
          const last = current[current.length - 1];
          if (patch.completed) {
            const note = legacyTextDelta(ev);
            const failed =
              ev.type === "error" ||
              (Object.prototype.hasOwnProperty.call(ev, "subtype") &&
                ev.subtype !== "success" &&
                ev.subtype !== "paused" &&
                ev.subtype !== "interrupted");
            const rawFailure =
              typeof ev.result === "string" && ev.result.trim()
                ? ev.result
                : typeof ev.error === "string" && ev.error.trim()
                  ? ev.error
                  : "请求未完成";
            const candidate = failed ? classifyChatError(rawFailure) : undefined;
            const classified = candidate && isFatalChatError(candidate) ? candidate : undefined;
            const terminalReason = terminalReasonFromAgentEvent(ev, Boolean(classified));
            if (!last) {
              return current;
            }
            // `patch.text` also carries the answer when the daemon sends one
            // `assistant` frame that ends the turn: without it the terminal
            // branch overwrote the reply with `""` whenever nothing streamed.
            // A trailing `step_note` left in the timeline is the last output the
            // model produced: on a clean finish with an empty answer buffer it
            // is promoted back into the answer bubble.
            const resolved = resolveCompletedAnswer(last, {
              text: patch.text,
              result: patch.result,
              legacyNote: note,
              allowPromotion:
                !failed &&
                (terminalReason === "completed" ||
                  terminalReason === "stopped" ||
                  terminalReason === "paused"),
            });
            const answer = resolved.answer;
            const completedTimelineSteps = resolved.timelineSteps;
            thinkingStartedRef.current.delete(sessionId);
            return [
              ...current.slice(0, -1),
              {
                ...last,
                revision: last.revision + 1,
                answer,
                verificationNote: resolved.verificationNote ?? last.verificationNote,
                completed: true,
                terminalReason,
                actions: last.actions?.map((action) =>
                  action.status === "running"
                    ? { ...action, status: action.isError ? "error" : "done" }
                    : action,
                ),
                timelineSteps: completedTimelineSteps?.map((step) =>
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
                error: classified ?? last.error,
              },
            ];
          }
          if (!last) {
            return current;
          }
          const next: ChatTurn = { ...last, revision: last.revision + 1 };
          let timelineSteps = last.timelineSteps;
          if (patch.thinking) {
            next.thinking = (last.thinking ?? "") + patch.thinking;
            const startedAt = thinkingStartedRef.current.get(sessionId) ?? Date.now();
            thinkingStartedRef.current.set(sessionId, startedAt);
            // Only carry forward a positive duration when the tail step itself
            // is the open thinking burst; never leak an older burst's duration
            // across a tool action into a brand-new thinking burst.
            const tailStep = timelineSteps?.[timelineSteps.length - 1];
            const carriedDuration =
              tailStep && tailStep.kind === "thinking" && (tailStep.durationMs ?? 0) > 0
                ? tailStep.durationMs
                : undefined;
            timelineSteps = appendTimelineThinking(
              timelineSteps,
              patch.thinking,
              Math.max(carriedDuration ?? 0, Date.now() - startedAt),
            );
          }
          // 回答缓冲 + 过程旁白交给纯函数处理：`assistant` 整包帧按块顺序拆分后，
          // 只有最后一个 tool_use 之前的文本降级为 step_note，其后的文本留在
          // answer 气泡；流式 tool_use start 帧仍把此刻累积的文本整体降级。
          const reconciled = applyAnswerStreamFrame(
            {
              answer: last.answer ?? "",
              timelineSteps,
              verificationLocked: last.verificationLocked,
              verificationNote: last.verificationNote,
            },
            patch,
            ev,
          );
          next.answer = reconciled.answer;
          next.verificationLocked = reconciled.verificationLocked;
          next.verificationNote = reconciled.verificationNote;
          timelineSteps = reconciled.timelineSteps;
          // A tool call closes the reasoning burst.
          if (eventHasToolUse(ev)) {
            thinkingStartedRef.current.delete(sessionId);
          }
          const incomingActions = patch.actions ?? [];
          if (incomingActions.length > 0) {
            next.actions = mergeChatActions(last.actions, incomingActions);
            for (const actionPatch of incomingActions) {
              const mergedAction = next.actions.find((action) => action.id === actionPatch.id);
              if (mergedAction) {
                timelineSteps = upsertTimelineAction(timelineSteps, mergedAction);
              }
            }
          }
          // `Write` / `Edit` / `ApplyPatch` land in the same `turn.files` the
          // transcript, the Preview `会话` tab and `chat.db` all read.
          const changes = fileChangesForTurn(ev);
          if (changes.length > 0) {
            turnFileTouchedRef.current.add(sessionId);
            next.files = mergeChangedFiles(last.files, changes);
            for (const change of changes) {
              const key = change.path.replace(/\\/g, "/").toLowerCase();
              const row = next.files.find(
                (file) => file.path.replace(/\\/g, "/").toLowerCase() === key,
              );
              timelineSteps = appendTimelineFileChange(timelineSteps, row ?? change);
            }
          }
          if (timelineSteps && timelineSteps.length > 0) {
            next.timelineSteps = timelineSteps;
          }
          if (patch.text || patch.thinking || (patch.actions?.length ?? 0) > 0) {
            scheduleMidTurnSave(sessionId);
          }
          return [...current.slice(0, -1), next];
        });
      }
    },
    [setSessionTurns, scheduleMidTurnSave],
  );
  const applyCoreProfileToLatestTurn = useCallback(
    (
      sessionId: string,
      effective: CoreModeEffective,
      toolCount?: number,
    ): boolean => {
      let switched = false;
      setSessionTurns(sessionId, (current) => {
        const last = current[current.length - 1];
        if (!last) {
          return current;
        }
        // 上一轮实际生效的内核（跳过本轮自己）；没有基线就不提醒。
        let previous: CoreModeEffective | undefined;
        for (let position = current.length - 2; position >= 0; position -= 1) {
          if (current[position].toolProfile) {
            previous = current[position].toolProfile;
            break;
          }
        }
        const baseline = previous;
        switched = Boolean(baseline) && baseline !== effective;
        const next: ChatTurn = {
          ...last,
          toolProfile: effective,
          toolCount: toolCount ?? last.toolCount,
          modeSwitchedFrom: switched ? baseline : undefined,
        };
        return [...current.slice(0, -1), next];
      });
      return switched;
    },
    [setSessionTurns],
  );
  const flashCoreSwitch = useCallback(
    (effective: CoreModeEffective, toolCount?: number) => {
      setCoreSwitchNotice(coreSwitchNoticeText(effective, toolCount));
      if (coreSwitchTimerRef.current !== null) {
        window.clearTimeout(coreSwitchTimerRef.current);
      }
      coreSwitchTimerRef.current = window.setTimeout(() => {
        setCoreSwitchNotice("");
        coreSwitchTimerRef.current = null;
      }, CORE_SWITCH_NOTICE_MS);
    },
    [],
  );
  const pendingFileAutoOpenRef = useRef<Map<string, string>>(new Map());
  handleAgentEventRef.current = (slot, ev) => {
    // 严格按 slot -> sessionId 映射归属，禁止未绑定槽位盲落当前激活会话（根除跨会话串台）。
    const sessionId = sessionBySlotRef.current.get(slot) ?? "";
    if (!sessionId) {
      return;
    }
    // The user pressed 停止 for this conversation: everything still in flight is
    // a leftover. Dropping it here (before the transcript queue) is what makes
    // the stream actually stop; the terminal frame of a killed process never
    // arrives, so waiting for one left the bubble streaming forever.
    if (stoppedSessionIdsRef.current.has(sessionId)) {
      // Stays set until the user sends the next prompt: a late `result` frame
      // from the killed process must not reopen the stream either.
      return;
    }
    const isActive = sessionId === activeSessionIdRef.current;
    // 会话级 TodoWrite 严格写入归属 sessionId 的最新回合，彻底消除全局 chatTodoSink 串台。
    const eventTodos = todosFromAgentEvent(ev);
    if (eventTodos && eventTodos.length > 0) {
      setSessionTurns(sessionId, (current) => {
        if (current.length === 0) return current;
        const last = current[current.length - 1];
        return [...current.slice(0, -1), { ...last, todos: eventTodos }];
      });
      if (isActive) {
        setTodos(eventTodos);
      }
    }
    if (isActive) {
      // The backend's `usage_delta` uses the short `{in,out,read,create}` shape;
      // expand it before the generic token counter reads long field names.
      setTokenUsage((current) => tokenUsageFromEvent(canonicalUsageEvent(ev), current));
      // 写文件类工具先在 tool_use 登记路径，等 tool_result 落盘后再自动拉出并刷新预览，
      // 避免抢跑读盘导致 404 或旧内容需要手动刷新。
      const evType = typeof ev.type === "string" ? ev.type : "";
      for (const toolName of toolNamesForTurn(ev)) {
        const surface = previewSurfaceForTool(toolName);
        if (!surface) {
          continue;
        }
        if (surface === "files") {
          const changes = fileChangesForTurn(ev);
          const targetPath = changes[changes.length - 1]?.path;
          if (targetPath) {
            pendingFileAutoOpenRef.current.set(sessionId, targetPath);
          }
          if (evType === "tool_result") {
            const readyPath = targetPath ?? pendingFileAutoOpenRef.current.get(sessionId);
            pendingFileAutoOpenRef.current.delete(sessionId);
            autoOpenPreviewRef.current?.("files", readyPath);
          }
        } else {
          autoOpenPreviewRef.current?.(surface);
        }
        break;
      }
      if (evType === "tool_result") {
        const pendingPath = pendingFileAutoOpenRef.current.get(sessionId);
        if (pendingPath) {
          pendingFileAutoOpenRef.current.delete(sessionId);
          autoOpenPreviewRef.current?.("files", pendingPath);
        }
      }
    }
    // Routing tier + top-level tool count from `system:init`. Kept for every
    // slot, like the prompt-side character counts below.
    const initProfile = toolProfileFromAgentEvent(ev);
    if (initProfile) {
      setToolProfiles((current) => {
        const previous = current[sessionId] ?? {};
        return {
          ...current,
          [sessionId]: {
            toolProfile: initProfile.toolProfile ?? previous.toolProfile,
            toolCount: initProfile.toolCount ?? previous.toolCount,
          },
        };
      });
      // 模块 5：后端实时下发的 `tool_profile` 是唯一权威。把它记到当前回合上，
      // 与上一轮比较后给出切换提醒（提示条 + 胶囊脉冲 + 顶部轻提示）。
      const effective = coreModeFromToolProfile(initProfile.toolProfile);
      const toolCount = initProfile.toolCount;
      if (effective) {
        // `setSessionTurns` reads the mirror synchronously, so the returned
        // boolean is already resolved when the patch has been applied.
        const switched = applyCoreProfileToLatestTurn(sessionId, effective, toolCount);
        if (switched && sessionId === activeSessionIdRef.current) {
          flashCoreSwitch(effective, toolCount);
        }
      }
    }
    // Prompt-side byte counts of the `system` / `init` frame: real evidence for
    // two of the 上下文构成 buckets. Captured for every slot, not only the
    // active one, so switching conversations does not blank the composition.
    const initChars = contextCharsFromAgentEvent(ev);
    if (initChars.systemPromptChars || initChars.toolSchemaChars) {
      setContextChars((current) => ({
        systemPromptChars: initChars.systemPromptChars ?? current.systemPromptChars,
        toolSchemaChars: initChars.toolSchemaChars ?? current.toolSchemaChars,
      }));
    }
    // Every usage-bearing frame updates the full breakdown of this session's
    // newest turn, whichever slot it arrived on.
    mergeTurnUsageIntoLatest(sessionId, ev);
    const advisory = advisoryFromAgentEvent(ev);
    if (advisory) {
      advisoryStore.push(advisory);
    }
    if (ev.type === "control_request") {
      const approval = approvalRequestFromControl(ev);
      if (approval) {
        approval.slot = slot;
        // Auto mode auto-approves ordinary requests, but SecurityGuard AskAlways
        // (`force_user_confirmation`) must still reach the user.
        if (
          runModeRef.current === "auto" &&
          approval.kind === "tool" &&
          !approval.forceUserConfirmation
        ) {
          respondToApprovalRef.current?.(approval.id, "allow", undefined, slot);
          setSessionRunning(sessionId, true);
          return;
        }
        if (isActive) {
          setApprovalRequests((current) =>
            current.some((item) => item.id === approval.id) ? current : [...current, approval],
          );
        }
      }
      setSessionRunning(sessionId, true);
      return;
    }
    // The patch is applied in order by a per-session queue so deltas that
    // arrive before the optimistic turn commits still land on the right turn.
    const queue = eventQueuesRef.current.get(sessionId) ?? [];
    eventQueuesRef.current.set(sessionId, queue);
    queue.push(ev);
    drainAgentEvents(sessionId, queue);
    // `agentEventPatch` already reports `done` for `result` / `turn_end`, so a
    // terminal frame is detected even when it arrives with an unusual `type`.
    const terminalPatch = agentEventPatch(ev);
    const latestTurnJustCompleted = Boolean(terminalPatch?.done);
    if (isTerminalAgentEvent(ev) || latestTurnJustCompleted) {
      // Pause / exit / error frames have no transcript patch of their own, so
      // close the open turn here with its explicit terminal reason. Only a
      // system-fatal error may mark the turn as `error`.
      const terminalRaw =
        (typeof ev.result === "string" && ev.result.trim()) ||
        (typeof ev.error === "string" && ev.error.trim()) ||
        (typeof ev.message === "string" && ev.message.trim()) ||
        "请求未完成";
      const terminalFatal =
        ev.type === "error"
          ? isFatalChatError(classifyChatError(terminalRaw))
          : Boolean(terminalPatch?.failed);
      finalizeTurn(
        sessionId,
        terminalReasonFromAgentEvent(ev, terminalFatal),
      );
      // Turn telemetry is stamped exactly once, on the first terminal frame.
      stampTurnTelemetry(sessionId, ev);
      setSessionRunning(sessionId, false);
      // 每轮 Agent 正常结束：本轮改过文件（或正处于源码工作区）才静默探一次源码
      // 更新，命中新提交就往 AI 通知中心推一条去重提醒。
      if (turnFileTouchedRef.current.delete(sessionId)) {
        selfUpdateCheckRef.current();
      }
      // Session bookkeeping lives in a ref so the socket effect can stay
      // mounted on the handshake alone.
      sessionSyncRef.current?.(sessionId, { status: "completed", activity: "idle" }, "turn");
      return;
    }
    // A trailing frame after completion must never flip a finished session
    // back to `运行中`.
    if (!runningSessionIdsRef.current.includes(sessionId)) {
      return;
    }
    if (ev.type === "thinking" || ev.type === "thinking_delta") {
      sessionSyncRef.current?.(sessionId, { status: "running", activity: "thinking" }, "event");
    } else if (ev.type === "tool_use" || ev.type === "tool_result") {
      sessionSyncRef.current?.(
        sessionId,
        {
          status: "running",
          activity: ev.type === "tool_use" ? "editing" : "running_cmd",
        },
        "event",
      );
    }
  };
  // `TodoWrite` 已改为在 `handleAgentEventRef` 内按 `sessionId` 隔离写入回合，不再订阅全局 chatTodoSink。
  const touchSession = useCallback(
    (
      sessionId: string,
      patch: Partial<Pick<ChatSessionMeta, "title" | "status" | "workspace">> & {
        activity?: ChatSessionMeta["activity"];
        modifiedFiles?: string[];
        messageCount?: number;
      },
    ) => {
      setSessions((current) =>
        upsertSessionMeta(current, {
          ...patch,
          id: sessionId,
          workspace: patch.workspace ?? workspacePath ?? "",
        }),
      );
    },
    [workspacePath],
  );
  const refreshHistory = useCallback(() => {
    client
      ?.chatHistoryList()
      .then((res) => {
        if (!Array.isArray(res.sessions)) {
          return;
        }
        // `chat.db` may still say `running` for a session this window already
        // finished (the daemon only flips that row when it observes `result`).
        // Only sessions actually streaming here keep the live status.
        const mapped = sessionsFromHistoryList(res.sessions, runningSessionIdsRef.current);
        setSessions((current) => {
          // Keep the live (unsaved) session visible while it is still running.
          // A live row is dropped as soon as `chat.db` returns the same id OR
          // the same slot: the daemon's own `chat0-<ts>` twin of a running
          // session used to show up a second time as `静默中`.
          const persistedIds = new Set(mapped.map((item) => item.id));
          const persistedSlots = new Set(mapped.map((item) => item.slot).filter(Boolean));
          const live = current.filter(
            (session) =>
              session.status === "running" &&
              !persistedIds.has(session.id) &&
              !persistedSlots.has(session.slot),
          );
          return [...live, ...mapped];
        });
      })
      .catch(() => {});
  }, [client]);

  return { handleAgentEventRef, refreshHistory, sessionSyncRef, touchSession };
}
