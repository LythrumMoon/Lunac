/**
 * useChatTelemetry: ChatHost slice lifted verbatim out of `WindowRouter.tsx`.
 * Pure structural split  every statement keeps its original order and body.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { RefObject } from "react";
import type { DaemonClient } from "../../api/daemonClient";
import type { ChatSessionMeta } from "../../stores/chatStore";
import { contextUsagePercent, TokenUsage } from "../chat/ChatInputCard";
import type { ChatTurn } from "../chat/ChatStream";
import { buildSessionTree, shouldSummarizeTitle, normalizeModelTitle } from "../chat/sessionSummary";
import { sessionTelemetry, providerLabelFor, usageBreakdownFromAgentEvent, mergeTurnUsage, estimateHistoryTokens, estimateTurnTokens } from "../chat/usageTelemetry";
import type { SessionTelemetry } from "../chat/usageTelemetry";
import type { ContextTabData } from "../preview/ContextTab";
import type { WorkspaceProject } from "../preview/WorkspaceTree";
import type { ModelProfile } from "../settings/modelPresets";
import { tokenTotalsFromAgentEvent, ToolProfileInfo } from "./agentEventHelpers";

export interface useChatTelemetryDeps {
  activeModelProfile: ModelProfile | undefined;
  activeSessionId: string;
  activeSessionMeta: ChatSessionMeta | undefined;
  client: DaemonClient | null;
  contextChars: { systemPromptChars?: number | undefined; toolSchemaChars?: number | undefined; };
  running: boolean;
  sessions: ChatSessionMeta[];
  setSessionTurns: (id: string, patch: (current: ChatTurn[]) => ChatTurn[]) => void;
  tokenUsage: TokenUsage;
  toolProfiles: Record<string, ToolProfileInfo>;
  turns: ChatTurn[];
  turnsBySessionRef: RefObject<Record<string, ChatTurn[]>>;
  workspacePath: string;
}

/** 已上报的每轮词元；没有则 `undefined`，交给历史文本估算兜底。 */
function reportedTurnTokens(turn: ChatTurn): number | undefined {
  const reported = turn.usage?.totalTokens || turn.totalTokens || turn.tokens || 0;
  return reported > 0 ? reported : undefined;
}

export interface useChatTelemetryResult {
  activeSessionTitle: string;
  contextTabInfo: ContextTabData;
  displaySessions: ChatSessionMeta[];
  displaySessionsRef: RefObject<ChatSessionMeta[]>;
  mergeTurnUsageIntoLatest: (sessionId: string, ev: Record<string, unknown>) => void;
  sessionProjects: WorkspaceProject[];
  stampTurnTelemetry: (sessionId: string, ev: Record<string, unknown>) => void;
  telemetry: SessionTelemetry;
}

export function useChatTelemetry({
  activeModelProfile,
  activeSessionId,
  activeSessionMeta,
  client,
  contextChars,
  running,
  sessions,
  setSessionTurns,
  tokenUsage,
  toolProfiles,
  turns,
  turnsBySessionRef,
  workspacePath,
}: useChatTelemetryDeps): useChatTelemetryResult {
  /**
   * 历史会话兜底：从历史记录打开的会话不会再收到一次 `tokenUsage.used`
   * （恒为 0），`chat.db` 里恢复出来的 turns 也常常没带 `usage.totalTokens`。
   * 这时按已加载 turns 的文本量估算上下文占用并回填，否则「上下文」面板
   * 会一直显示已用 0 / 空态 —— 而对话其实已经很长了。
   */
  const historicTokens = useMemo(() => {
    if (tokenUsage.used > 0 || turns.length === 0) {
      return 0;
    }
    return estimateHistoryTokens(turns);
  }, [tokenUsage.used, turns]);
  const contextUsedTokens = tokenUsage.used > 0 ? tokenUsage.used : historicTokens;
  const telemetry = sessionTelemetry({
    turns,
    contextUsedTokens,
    systemPromptChars: contextChars.systemPromptChars,
    toolSchemaChars: contextChars.toolSchemaChars,
  });
  // 使用率与 `totalTokens` 必须同源：估算出的占用也要参与百分比换算。
  const usagePercent = contextUsagePercent({
    used: contextUsedTokens,
    limit: tokenUsage.limit,
  });
  const contextTabInfo: ContextTabData = {
    sessionId: activeSessionId,
    // 消息数 counts MESSAGES (user + assistant), never structured turns — the
    // 结构化轮次 row below is what shows the turn count.
    messageCount: telemetry.messageCount,
    provider: providerLabelFor(activeModelProfile),
    model: activeModelProfile?.model || activeModelProfile?.name,
    // Routing tier is host-decided; the tab only reports what `system:init` said.
    toolProfile: toolProfiles[activeSessionId]?.toolProfile,
    toolCount: toolProfiles[activeSessionId]?.toolCount,
    contextLimit: tokenUsage.limit,
    // 词元总数 is the context-window occupancy shown by the right Context bar,
    // so `使用率` above it always divides these same two numbers.
    totalTokens: telemetry.contextUsedTokens,
    usagePercent,
    inputTokens: telemetry.inputTokens,
    outputTokens: telemetry.outputTokens,
    reasoningTokens: telemetry.reasoningTokens,
    cacheReadTokens: telemetry.cacheReadTokens,
    userMessages: telemetry.userMessages,
    assistantMessages: telemetry.assistantMessages,
    cacheCreationTokens: telemetry.cacheCreationTokens,
    cacheHitRatio: telemetry.cacheHitRatio,
    estimatedCost: telemetry.estimatedCost,
    turnTotalTokens: telemetry.turnTotalTokens,
    systemPrefixTokens: telemetry.composition.systemPrefixTokens,
    toolSchemaTokens: telemetry.composition.toolSchemaTokens,
    historyTokens: telemetry.composition.historyTokens,
    toolOutputTokens: telemetry.composition.toolOutputTokens,
    createdAt: activeSessionMeta?.createdAt,
    lastActiveAt: activeSessionMeta?.updatedAt,
    turns: turns.map((turn) => ({
      id: turn.id,
      role: turn.user ? "user" : "assistant",
      summary: (turn.user || turn.answer).slice(0, 120),
      // B4：原文永远不截断，摘要才做 120 字截断。
      userText: turn.user,
      assistantText: turn.answer,
      // 历史会话缺 `tokens` 时按该轮文本估算，与上方占用同一套口径。
      tokens: reportedTurnTokens(turn) ?? (historicTokens > 0 ? estimateTurnTokens(turn) : undefined),
      durationMs: turn.durationMs,
    })),
    // B4：Raw JSON 视图看完整消息；同样不截断。
    messages: turns.flatMap((turn) => {
      const rows: { role: "user" | "assistant"; content: string; turnId: string; thinking?: string; timestamp?: number }[] = [];
      if (turn.user) {
        rows.push({
          role: "user",
          content: turn.user,
          turnId: turn.id,
          timestamp: turn.startedAtMs,
        });
      }
      if (turn.answer) {
        rows.push({
          role: "assistant",
          content: turn.answer,
          turnId: turn.id,
          thinking: turn.thinking,
          timestamp: turn.startedAtMs,
        });
      }
      return rows;
    }),
  };
  const stampTurnTelemetry = useCallback(
    (sessionId: string, ev: Record<string, unknown>) => {
      const { totalTokens, outputTokens } = tokenTotalsFromAgentEvent(ev);
      setSessionTurns(sessionId, (current) => {
        const last = current[current.length - 1];
        if (!last || last.durationMs !== undefined) {
          return current;
        }
        const startedAtMs = last.startedAtMs ?? Date.now();
        const durationMs = Math.max(100, Date.now() - startedAtMs);
        const tokens = totalTokens || last.totalTokens || last.tokens || 0;
        const perSecond = outputTokens || tokens;
        return [
          ...current.slice(0, -1),
          {
            ...last,
            revision: last.revision + 1,
            startedAtMs,
            durationMs,
            totalTokens: tokens || undefined,
            tokensPerSec:
              durationMs > 0 && perSecond > 0
                ? Number((perSecond / (durationMs / 1000)).toFixed(1))
                : last.tokensPerSec,
          },
        ];
      });
    },
    [setSessionTurns],
  );
  const mergeTurnUsageIntoLatest = useCallback(
    (sessionId: string, ev: Record<string, unknown>) => {
      const breakdown = usageBreakdownFromAgentEvent(ev);
      if (!breakdown) {
        return;
      }
      setSessionTurns(sessionId, (current) => {
        const last = current[current.length - 1];
        if (!last) {
          return current;
        }
        const usage = mergeTurnUsage(last.usage, breakdown);
        const toolOutputChars = (last.actions ?? []).reduce(
          (sum, action) => sum + (action.output ?? "").length,
          0,
        );
        return [
          ...current.slice(0, -1),
          {
            ...last,
            revision: last.revision + 1,
            usage,
            totalTokens: usage.totalTokens || last.totalTokens,
            toolOutputChars: toolOutputChars > 0 ? toolOutputChars : last.toolOutputChars,
          },
        ];
      });
    },
    [setSessionTurns],
  );

  /* --- statements #91..#95 stay in ChatHost --- */

  const [modelTitles, setModelTitles] = useState<Record<string, { title: string; turn: number }>>(
    {},
  );
  const titleSummarizedTurns = useRef<Record<string, number>>({});
  const sessionGlobalTitles = useMemo<Record<string, string>>(() => {
    const titles = buildSessionTree(
      sessions.map((session) => ({
        id: session.id,
        title: session.title,
        titleLocked: session.titleLocked,
        workspace: session.workspace,
      })),
      activeSessionId,
      (sessionId) =>
        sessionId === activeSessionId
          ? turns
          : turnsBySessionRef.current[sessionId] ?? [],
    );
    const map: Record<string, string> = {};
    for (const node of titles) {
      map[node.id] = node.title;
    }
    for (const session of sessions) {
      const summary = modelTitles[session.id];
      if (summary && !session.titleLocked) {
        map[session.id] = summary.title;
      }
    }
    return map;
  }, [sessions, activeSessionId, turns, modelTitles]);
  const displaySessions = useMemo<ChatSessionMeta[]>(
    () =>
      sessions.map((session) => {
        const title = sessionGlobalTitles[session.id];
        return title && title !== session.title ? { ...session, title } : session;
      }),
    [sessions, sessionGlobalTitles],
  );
  const displaySessionsRef = useRef<ChatSessionMeta[]>([]);
  displaySessionsRef.current = displaySessions;
  const activeSessionTitle =
    displaySessions.find((session) => session.id === activeSessionId)?.title ?? "";
  useEffect(() => {
    const session = sessions.find((item) => item.id === activeSessionId);
    if (!session || session.titleLocked || running) {
      return;
    }
    const turnCount = turns.length;
    const summarized = titleSummarizedTurns.current[activeSessionId] ?? 0;
    if (!shouldSummarizeTitle(turnCount, summarized)) {
      return;
    }
    if (!client) {
      return;
    }
    const sessionId = activeSessionId;
    const payload = {
      sessionId,
      turns: turns.slice(-6).map((turn) => ({
        user: turn.user ?? "",
        answer: turn.answer ?? "",
      })),
    };
    let cancelled = false;
    client
      .postJson("/api/chat/summarize-title", payload)
      .then((result: unknown) => {
        if (cancelled) return;
        const record = result as { ok?: boolean; title?: string; skipped?: string } | null;
        if (record?.skipped === "locked") {
          titleSummarizedTurns.current[sessionId] = turnCount;
          return;
        }
        if (!record?.ok || !record.title) {
          return;
        }
        const title = normalizeModelTitle(record.title);
        if (!title) {
          return;
        }
        // 仅在真正拿到有效标题后才标记完成，避免瞬时网络抖动导致永不重试。
        titleSummarizedTurns.current[sessionId] = turnCount;
        setModelTitles((current) => ({ ...current, [sessionId]: { title, turn: turnCount } }));
      })
      .catch(() => {
        // 离线 / 模型不可用：保持未总结态，下次回合可继续补齐。
      });
    return () => {
      cancelled = true;
    };
  }, [activeSessionId, client, running, sessions, turns]);
  const sessionProjects = useMemo<WorkspaceProject[]>(() => {
    const mappedSessions = sessions.map((session) => {
      const sessionTurns =
        session.id === activeSessionId
          ? turns
          : turnsBySessionRef.current[session.id] ?? [];
      const byKey = new Map<string, { path: string; status: "A" | "M" | "D"; additions: number; deletions: number }>();
      for (const turn of sessionTurns) {
        for (const file of turn.files ?? []) {
          const path = file.path.trim();
          if (!path) {
            continue;
          }
          // Windows paths are case-insensitive: `D:\a\B.ts` and `d:\a\b.ts` are
          // the same file and their line counts have to add up.
          const key = path.toLowerCase();
          const existing = byKey.get(key);
          if (!existing) {
            byKey.set(key, {
              path,
              status: file.status,
              additions: file.additions,
              deletions: file.deletions,
            });
            continue;
          }
          existing.status = file.status;
          existing.additions += file.additions;
          existing.deletions += file.deletions;
        }
      }
      // A session whose transcript has not been restored yet would otherwise
      // show up with no files at all, and the Preview `会话` tab filters exactly
      // those rows out — that is why the panel looked reset after every launch.
      // Fall back to the `modifiedFiles` column `chat.db` already carries.
      if (byKey.size === 0) {
        for (const raw of session.modifiedFiles ?? []) {
          const path = raw.trim();
          if (!path || byKey.has(path.toLowerCase())) {
            continue;
          }
          byKey.set(path.toLowerCase(), {
            path,
            status: "M",
            additions: 0,
            deletions: 0,
          });
        }
      }
      return {
        id: session.id,
        // The Preview 会话 tree shows the SAME whole-session title as the rail;
        // `sessionGlobalTitles` is the single source for both.
        title: sessionGlobalTitles[session.id] || session.title || "新对话",
        files: [...byKey.values()],
        // Level 2 of the Preview tree is per turn, so the real transcript goes
        // along instead of one lumped file row.
        turns: sessionTurns.map((turn) => ({
          id: turn.id,
          user: turn.user,
          answer: turn.answer,
          files: turn.files,
        })),
      };
    });
    const root = workspacePath || "";
    return [
      {
        id: root || "workspace",
        name: root.split(/[\\/]/).filter(Boolean).pop() || "工作区",
        workspace: root,
        sessions: mappedSessions,
      },
    ];
  }, [sessions, activeSessionId, turns, workspacePath, sessionGlobalTitles]);

  return { activeSessionTitle, contextTabInfo, displaySessions, displaySessionsRef, mergeTurnUsageIntoLatest, sessionProjects, stampTurnTelemetry, telemetry };
}
