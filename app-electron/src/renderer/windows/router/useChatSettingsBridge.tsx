/**
 * useChatSettingsBridge: ChatHost slice lifted verbatim out of `WindowRouter.tsx`.
 * Pure structural split  every statement keeps its original order and body.
 */

import { useCallback, useEffect } from "react";
import type { Dispatch, SetStateAction, RefObject } from "react";
import type { DaemonClient } from "../../api/daemonClient";
import { AdvisoryStore } from "../../stores/advisoryStore";
import type { ChatSessionMeta } from "../../stores/chatStore";
import type { ApprovalRequest } from "../chat/ApprovalDock";
import { thinkingEffortForModel, ThinkingEffort, RunMode, parseThinkingEffort, attachmentsFromPaths, InputAttachment } from "../chat/ChatInputCard";
import type { ChatTurn } from "../chat/ChatStream";
import type { FilePickerListing } from "../chat/FilePickerModal";
import type { AdvisoryInput } from "../chat/agentAdvisories";
import { classifyChatError } from "../chat/errorClassification";
import type { PersonaEntry } from "../settings/PersonasPane";
import { normalizeModelsSnapshot, ModelProfile } from "../settings/modelPresets";
import { parsePersonas, mergeLiveRunningIds, sessionsFromHistoryList, BENCHMARK_SESSION_ID, RESTORE_LANES, RESTORE_STAGGER_MS, RECENTLY_ENDED_MS } from "./sessionHelpers";

export interface useChatSettingsBridgeDeps {
  activeModelId: string;
  activeSessionIdRef: RefObject<string>;
  advisoryStore: AdvisoryStore;
  approvalAllowlistRef: RefObject<Set<string>>;
  bindSessionSlot: (sessionId: string, slot: string) => void;
  boundAnyRef: RefObject<boolean>;
  client: DaemonClient | null;
  coreSwitchTimerRef: RefObject<number | null>;
  models: ModelProfile[];
  recentlyEndedRef: RefObject<Map<string, number>>;
  restoreSessionTurnsRef: RefObject<((id: string, onlyWhenEmpty: boolean) => void) | null>;
  runningSessionIdsRef: RefObject<string[]>;
  selfUpdateCheckRef: RefObject<() => void>;
  sessionBySlotRef: RefObject<Map<string, string>>;
  setActiveModelId: Dispatch<SetStateAction<string>>;
  setActivePersonaId: Dispatch<SetStateAction<string>>;
  setActivePetId: Dispatch<SetStateAction<string>>;
  setActiveSessionId: Dispatch<SetStateAction<string>>;
  setAiSettingsOpen: Dispatch<SetStateAction<boolean>>;
  setAttachments: Dispatch<SetStateAction<InputAttachment[]>>;
  setAuxRunningIds: Dispatch<SetStateAction<string[]>>;
  setModels: Dispatch<SetStateAction<ModelProfile[]>>;
  setPersonas: Dispatch<SetStateAction<PersonaEntry[]>>;
  setRunMode: Dispatch<SetStateAction<RunMode>>;
  setRunningSessionIds: Dispatch<SetStateAction<string[]>>;
  setSessionTurns: (id: string, patch: (current: ChatTurn[]) => ChatTurn[]) => void;
  setSessions: Dispatch<SetStateAction<ChatSessionMeta[]>>;
  setThinkingEffort: Dispatch<SetStateAction<ThinkingEffort>>;
  setValue: Dispatch<SetStateAction<string>>;
  setWorkspacePath: Dispatch<SetStateAction<string>>;
  slotBySessionRef: RefObject<Map<string, string>>;
  thinkingEffort: ThinkingEffort;
}

export interface useChatSettingsBridgeResult {
  activatePersona: (scope: "ai" | "pet", id: string) => Promise<void>;
  bindProject: (path: string) => void;
  handleEffort: (effort: ThinkingEffort) => void;
  handleModel: (id: string) => void;
  handleModelThinkingEffort: (modelId: string, effort: ThinkingEffort) => void;
  handlePersona: (id: string) => void;
  handleRunMode: (mode: RunMode) => void;
  loadPickerEntries: (path: string) => Promise<FilePickerListing>;
  openAiSettings: () => void;
  persistModels: (next: ModelProfile[], activeId: string) => Promise<void>;
  persistPersonas: (next: PersonaEntry[], activeAiId: string) => Promise<void>;
  pushAdvisory: (input: AdvisoryInput) => void;
  pushClassifiedError: (title: string, raw: unknown) => void;
  rememberApprovalPattern: (request: ApprovalRequest | undefined) => void;
}

export function useChatSettingsBridge({
  activeModelId,
  activeSessionIdRef,
  advisoryStore,
  approvalAllowlistRef,
  bindSessionSlot,
  boundAnyRef,
  client,
  coreSwitchTimerRef,
  models,
  recentlyEndedRef,
  restoreSessionTurnsRef,
  runningSessionIdsRef,
  selfUpdateCheckRef,
  sessionBySlotRef,
  setActiveModelId,
  setActivePersonaId,
  setActivePetId,
  setActiveSessionId,
  setAiSettingsOpen,
  setAttachments,
  setAuxRunningIds,
  setModels,
  setPersonas,
  setRunMode,
  setRunningSessionIds,
  setSessionTurns,
  setSessions,
  setThinkingEffort,
  setValue,
  setWorkspacePath,
  slotBySessionRef,
  thinkingEffort,
}: useChatSettingsBridgeDeps): useChatSettingsBridgeResult {
  const openAiSettings = useCallback(() => setAiSettingsOpen(true), []);
  const pushAdvisory = useCallback(
    (input: AdvisoryInput) => advisoryStore.push(input),
    [advisoryStore],
  );
  const pushClassifiedError = useCallback(
    (title: string, raw: unknown) => {
      const classified = classifyChatError(raw instanceof Error ? raw.message : String(raw));
      pushAdvisory({
        id: `chat:${title}`,
        categoryKey: `chat:${title}`,
        severity: "warning",
        title,
        detail: classified.explanation,
        suggestion: classified.suggestion,
        technicalDetails: classified.technical,
      });
    },
    [pushAdvisory],
  );
  const saveChatSetting = useCallback(
    (patch: Record<string, unknown>, title: string) => {
      client
        ?.postJson("/api/ai/chat-settings", patch)
        .then(() => {
          pushAdvisory({
            id: `settings:${title}`,
            categoryKey: `settings:${title}`,
            severity: "info",
            title: `${title}已保存`,
            detail: "新一轮对话会使用最新设置。",
          });
        })
        .catch((error) => pushClassifiedError(`${title}未保存`, error));
    },
    [client, pushAdvisory, pushClassifiedError],
  );
  const saveModelSetting = useCallback(
    (patch: Record<string, unknown>, title: string) => {
      client
        ?.postJson("/api/ai/models", patch)
        .then(() => {
          pushAdvisory({
            id: `settings:${title}`,
            categoryKey: `settings:${title}`,
            severity: "info",
            title: `${title}已保存`,
            detail: "下一次启动 agent 时会带上最新配置。",
          });
        })
        .catch((error) => pushClassifiedError(`${title}未保存`, error));
    },
    [client, pushAdvisory, pushClassifiedError],
  );
  const reloadModels = useCallback(async () => {
    if (!client) {
      return;
    }
    const response = await client.getJson<{ models?: unknown; config?: unknown }>("/api/ai/models");
    const snapshot = normalizeModelsSnapshot(response.models ?? response.config);
    setModels(snapshot.savedModels);
    setActiveModelId(snapshot.activeModelId);
  }, [client]);
  const persistModels = useCallback(
    async (next: ModelProfile[], activeId: string) => {
      // Optimistic: the list and composer update before the round-trip so the
      // save never looks like a no-op.
      setModels(next);
      setActiveModelId(activeId);
      if (!client) {
        return;
      }
      try {
        const response = await client.postJson<{ models?: unknown }>("/api/ai/models", {
          savedModels: next,
          activeModelId: activeId,
        });
        const snapshot = normalizeModelsSnapshot(
          response.models ?? { savedModels: next, activeModelId: activeId },
        );
        setModels(snapshot.savedModels);
        setActiveModelId(snapshot.activeModelId);
        pushAdvisory({
          id: "settings:model",
          categoryKey: "settings:model",
          severity: "info",
          title: "模型已保存",
          detail: "模型列表与输入框已同步，下一回合生效。",
        });
      } catch (error) {
        pushClassifiedError("模型未保存", error);
        await reloadModels().catch(() => undefined);
      }
    },
    [client, pushAdvisory, pushClassifiedError, reloadModels],
  );
  const reloadPersonas = useCallback(async () => {
    if (!client) {
      return;
    }
    const response = await client.aiPersonas();
    const snapshot = parsePersonas(response.personas);
    setPersonas(snapshot.personas);
    setActivePersonaId(snapshot.activeAiId);
    setActivePetId(snapshot.activePetId);
  }, [client]);
  const persistPersonas = useCallback(
    async (next: PersonaEntry[], activeAiId: string) => {
      setPersonas(next);
      if (activeAiId) {
        setActivePersonaId(activeAiId);
      }
      if (!client) {
        return;
      }
      try {
        const response = await client.postJson<{ personas?: unknown }>("/api/ai/personas", {
          personas: next.map((persona) => ({
            id: persona.id,
            name: persona.name,
            scope: persona.scope,
            role: persona.role ?? "",
            prompt: persona.prompt,
          })),
          ...(activeAiId ? { activeAiId } : {}),
        });
        const snapshot = parsePersonas(response.personas);
        setPersonas(snapshot.personas);
        setActivePersonaId(snapshot.activeAiId);
        setActivePetId(snapshot.activePetId);
        pushAdvisory({
          id: "settings:persona",
          categoryKey: "settings:persona",
          severity: "info",
          title: "人格已保存",
          detail: "下一次启动 agent 时会加载新人格。",
        });
      } catch (error) {
        pushClassifiedError("人格未保存", error);
        await reloadPersonas().catch(() => undefined);
      }
    },
    [client, pushAdvisory, pushClassifiedError, reloadPersonas],
  );
  const activatePersona = useCallback(
    async (scope: "ai" | "pet", id: string) => {
      if (scope === "ai") {
        setActivePersonaId(id);
      } else {
        setActivePetId(id);
      }
      if (!client) {
        return;
      }
      try {
        const response = await client.postJson<{ personas?: unknown }>(
          "/api/ai/personas/activate",
          { scope, id },
        );
        const snapshot = parsePersonas(response.personas);
        setPersonas(snapshot.personas);
        setActivePersonaId(snapshot.activeAiId);
        setActivePetId(snapshot.activePetId);
        pushAdvisory({
          id: "settings:persona",
          categoryKey: "settings:persona",
          severity: "info",
          title: "人格已切换",
          detail: "下一次启动 agent 时会加载新人格。",
        });
      } catch (error) {
        pushClassifiedError("人格未保存", error);
        await reloadPersonas().catch(() => undefined);
      }
    },
    [client, pushAdvisory, pushClassifiedError, reloadPersonas],
  );
  const handlePersona = useCallback(
    (id: string) => {
      void activatePersona("ai", id);
    },
    [activatePersona],
  );
  const handleModel = useCallback(
    (id: string) => {
      void persistModels(models, id);
      // Batch 5 / Model-1：切模型就把思考力度切到该模型自己那份。
      const next = models.find((model) => model.id === id);
      if (next) {
        setThinkingEffort(thinkingEffortForModel(next, thinkingEffort));
      }
    },
    [persistModels, models, thinkingEffort],
  );
  const handleModelThinkingEffort = useCallback(
    (modelId: string, effort: ThinkingEffort) => {
      if (!models.some((model) => model.id === modelId)) {
        return;
      }
      const next = models.map((model) =>
        model.id === modelId ? { ...model, thinkingEffort: effort } : model,
      );
      // Batch 2 / 独立思考力度：只有改的是**当前激活模型**时才动会话级的
      // `thinkingEffort`；改别的模型不该把当前会话的档位一起带跑。
      if (modelId === activeModelId) {
        setThinkingEffort(effort);
      }
      void persistModels(next, activeModelId || next[0]?.id || "");
    },
    [activeModelId, models, persistModels],
  );
  const handleEffort = useCallback(
    (effort: ThinkingEffort) => {
      setThinkingEffort(effort);
      // 当前模型的思考力度跟随这一份全局改动，重启后回落到同一档。
      const active = models.find((model) => model.id === activeModelId);
      if (active) {
        const next = models.map((model) =>
          model.id === active.id ? { ...model, thinkingEffort: effort } : model,
        );
        void persistModels(next, activeModelId);
        return;
      }
      saveModelSetting({ thinkingEffort: effort }, "思考力度");
    },
    [activeModelId, models, persistModels, saveModelSetting],
  );
  const handleRunMode = useCallback(
    (mode: RunMode) => {
      setRunMode(mode);
      saveChatSetting({ runMode: mode }, "审批方式");
    },
    [saveChatSetting],
  );
  useEffect(
    () => () => {
      if (coreSwitchTimerRef.current !== null) {
        window.clearTimeout(coreSwitchTimerRef.current);
      }
    },
    [],
  );
  const rememberApprovalPattern = useCallback((request: ApprovalRequest | undefined) => {
    if (!request || request.kind !== "tool") {
      return;
    }
    const pattern = request.command?.trim() || request.title.replace(/^请求执行\s*/, "").trim();
    if (!pattern) {
      return;
    }
    approvalAllowlistRef.current.add(pattern);
  }, []);
  const loadPickerEntries = useCallback(
    async (path: string): Promise<FilePickerListing> => {
      if (!client) {
        return { path, entries: [], quick: [] };
      }
      const res = await client.getJson<{
        ok?: boolean;
        path?: string;
        parent?: string | null;
        entries?: Array<{ name?: string; path?: string; isDir?: boolean; size?: number }>;
        quick?: Array<{ label?: string; path?: string }>;
      }>(`/api/core/fs/list?path=${encodeURIComponent(path)}`);
      return {
        path: res.path ?? path,
        parent: res.parent ?? null,
        entries: (res.entries ?? [])
          .filter((entry) => typeof entry.path === "string")
          .map((entry) => ({
            name: entry.name ?? entry.path!,
            path: entry.path!,
            isDir: Boolean(entry.isDir),
            size: typeof entry.size === "number" ? entry.size : undefined,
          })),
        quick: (res.quick ?? [])
          .filter((entry) => typeof entry.path === "string")
          .map((entry) => ({ label: entry.label ?? entry.path!, path: entry.path! })),
      };
    },
    [client],
  );
  const bindProject = useCallback(
    (path: string) => {
      const target = path.trim();
      if (!target) {
        return;
      }
      setWorkspacePath(target);
      if (!client) {
        return;
      }
      client
        .postJson("/api/sandbox/workspace", { path: target })
        .then(() => {
          pushAdvisory({
            id: "workspace:project",
            categoryKey: "workspace:project",
            severity: "info",
            title: "已添加项目",
            detail: `${target} 已绑定为当前会话工作区。`,
          });
        })
        .catch((error) => pushClassifiedError("添加项目失败", error));
    },
    [client, pushAdvisory, pushClassifiedError],
  );
  useEffect(() => {
    if (!client) {
      return;
    }
    let cancelled = false;
    Promise.all([
      client.aiSettings().catch(() => ({} as Record<string, unknown>)),
      client.coreWorkspace().catch(() => ({ path: "" })),
    ])
      .then(([snapshot, workspace]) => {
        if (cancelled) {
          return;
        }
        setWorkspacePath(typeof workspace.path === "string" ? workspace.path : "");
        const modelSnapshot = normalizeModelsSnapshot(snapshot.models);
        setModels(modelSnapshot.savedModels);
        setActiveModelId(modelSnapshot.activeModelId);
        const personaSnapshot = parsePersonas(snapshot.personas);
        setPersonas(personaSnapshot.personas);
        setActivePersonaId(personaSnapshot.activeAiId);
        setActivePetId(personaSnapshot.activePetId);
        const chat = (snapshot.chat ?? {}) as Record<string, unknown>;
        setRunMode(chat.runMode === "manual" || chat.runMode === "auto" ? chat.runMode : "allowlist");
        // Batch 5 / Model-1：先取当前模型自己的力度，没有再回落顶层全局默认值。
        const fallbackEffort = parseThinkingEffort(modelSnapshot.thinkingEffort) ?? "medium";
        const activeEntry = modelSnapshot.savedModels.find(
          (model) => model.id === modelSnapshot.activeModelId,
        );
        setThinkingEffort(thinkingEffortForModel(activeEntry, fallbackEffort));
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [client]);
  useEffect(() => {
    const refresh = () => {
      client?.postJson("/api/agent/chat0/network-refresh").catch(() => {});
    };
    const off = window.lunac?.onWindowVisibility?.((payload) => {
      if (payload.kind === "chat" && !payload.visible) {
        refresh();
      }
      // 窗口重新聚焦：静默探一次本地源码仓库（去重后最多弹一条提醒）。
      if (payload.kind === "chat" && payload.visible) {
        selfUpdateCheckRef.current();
      }
    });
    return () => {
      off?.();
      // Destroyed/hidden AI surface: let the agent rebuild HTTP clients and
      // re-resolve DNS on its next request instead of restarting all of Lunac.
      refresh();
    };
  }, [client]);
  const applyChatPrefill = useCallback((payload: { text?: string; files?: string[] }) => {
    const text = typeof payload.text === "string" ? payload.text : "";
    const files = Array.isArray(payload.files)
      ? payload.files.filter((entry): entry is string => typeof entry === "string")
      : [];
    if (text.trim()) {
      setValue((current) => {
        const trimmed = text.trim();
        return current.trim() ? `${current}\n${trimmed}` : trimmed;
      });
    }
    if (files.length > 0) {
      void attachmentsFromPaths(files).then((added) => {
        if (added.length === 0) {
          return;
        }
        setAttachments((current) => {
          const seen = new Set(current.map((item) => item.path));
          return [...current, ...added.filter((item) => !seen.has(item.path))];
        });
      });
    }
  }, []);
  useEffect(() => {
    let cancelled = false;
    // 冷启动路径：Chat 窗口刚挂载时把主进程暂存的那一份拉取并消费一次。
    const pending = window.lunac?.consumeChatPrefill?.();
    if (pending && typeof pending.then === "function") {
      pending
        .then((payload) => {
          if (cancelled || !payload) {
            return;
          }
          applyChatPrefill(payload);
        })
        .catch(() => {});
    }
    // 热路径：Chat 窗口已存在时主进程直接 `webContents.send`。
    const off = window.lunac?.onChatPrefill?.((payload) => applyChatPrefill(payload));
    return () => {
      cancelled = true;
      off?.();
    };
  }, [applyChatPrefill]);
  useEffect(() => {
    if (!client) {
      return;
    }
    let cancelled = false;
    // The daemon is the only authority on what is actually live. A renderer    // reload while an agent keeps streaming left `runningSessionIds` empty, and
    // `sessionsFromHistoryList` (correctly) refuses to trust a stored `running`
    // — so the genuinely running conversation fell back to 静默中.
    // 进程常驻 ≠ 回合在跑：槽位上的 agent 进程在回合结束后仍然活着，
    // 只有 chat.db 里绑定会话还写着 running / waiting_approval，或老版本 daemon
    // 没带 sessionStatus 时，才把该会话当作正在进行。
    const liveSlots = client
      .agentSlots()
      .then((res) => {
        const live = new Set<string>();
        for (const item of Array.isArray(res.slots) ? res.slots : []) {
          if (!item || !item.running) {
            continue;
          }
          const sessionId = typeof item.sessionId === "string" ? item.sessionId : "";
          if (!sessionId) {
            continue;
          }
          const status = typeof item.sessionStatus === "string" ? item.sessionStatus : "";
          if (status === "running" || status === "waiting_approval" || !status) {
            live.add(sessionId);
          }
        }
        return live;
      })
      .catch(() => new Set<string>());
    liveSlots
      .then(async (runningSlots) => ({
        runningSlots,
        res: await client.chatHistoryList(),
      }))
      .then(({ runningSlots, res }) => {
        if (cancelled || !Array.isArray(res.sessions)) {
          return;
        }
        // A slot the daemon still reports as live right after a terminal frame
        // is teardown noise, not a running turn (see `mergeLiveRunningIds`).
        const liveIds = res.sessions
          .filter((item) => runningSlots.has(String(item.id ?? "")))
          .map((item, index) => String(item.id ?? `session-${index}`));
        const merged = mergeLiveRunningIds(
          runningSessionIdsRef.current,
          liveIds,
          recentlyEndedRef.current,
          Date.now(),
          RECENTLY_ENDED_MS,
        );
        const changed =
          merged.length !== runningSessionIdsRef.current.length ||
          merged.some((id, index) => id !== runningSessionIdsRef.current[index]);
        if (changed) {
          runningSessionIdsRef.current = merged;
          setRunningSessionIds(merged);
        }
        const mapped: ChatSessionMeta[] = sessionsFromHistoryList(
          res.sessions as Array<Record<string, unknown>>,
          runningSessionIdsRef.current,
        );
        // The first history entry is auto-selected on mount only; after that the
        // user's own conversation owns the active slot.
        const firstId = !boundAnyRef.current ? (mapped[0]?.id ?? "") : "";
        for (const session of mapped) {
          const reserved = [...sessionBySlotRef.current.values()].includes(session.slot);
          if (slotBySessionRef.current.has(session.id) || reserved) {
            continue;
          }
          if (session.id === firstId) {
            bindSessionSlot(session.id, session.slot);
            boundAnyRef.current = true;
          } else {
            slotBySessionRef.current.set(session.id, session.slot);
          }
        }
        setSessions(mapped);
        if (mapped.length > 0) {
          // Opening a persisted session on `chat0` on mount is safe; once a
          // conversation is bound, the mapping above is authoritative.
          const first = mapped[0].id;
          setActiveSessionId((prev) => {
            if (prev !== "main") {
              return prev;
            }
            // 同步 ref：随后的事件路由按 ref 判定「是否当前会话」。
            activeSessionIdRef.current = first;
            return first;
          });
          // Selecting it is not enough: without this the newest conversation
          // opened on an empty transcript after every restart.
          restoreSessionTurnsRef.current?.(first, false);
          // Only the first session used to be rehydrated, so every other
          // conversation kept an empty transcript — and with it an empty file
          // list in the Preview `会话` tab. Warm the rest too, two at a time so
          // a long history cannot flood the daemon at launch.
          const pending = mapped.slice(1).map((session) => session.id);
          const pump = () => {
            const next = pending.shift();
            if (!next) {
              return;
            }
            restoreSessionTurnsRef.current?.(next, true);
            window.setTimeout(pump, RESTORE_STAGGER_MS);
          };
          for (let lane = 0; lane < RESTORE_LANES; lane += 1) {
            window.setTimeout(pump, RESTORE_STAGGER_MS * (lane + 1));
          }
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [bindSessionSlot, client]);
  useEffect(() => {
    let buffer = "";
    let timer: number | null = null;
    // The benchmark stream is its own agent, never the active conversation.
    const benchmarkId = BENCHMARK_SESSION_ID;
    const flush = () => {
      const delta = buffer;
      buffer = "";
      timer = null;
      if (!delta) {
        return;
      }
      setSessionTurns(benchmarkId, (current) => {
        const last = current[current.length - 1];
        if (last && !last.completed) {
          return [
            ...current.slice(0, -1),
            { ...last, revision: last.revision + 1, answer: last.answer + delta },
          ];
        }
        return [...current, { id: "benchmark", revision: 0, answer: delta }];
      });
    };
    const off = window.lunac?.onBenchmarkStream((delta) => {
      setAuxRunningIds((current) =>
        current.includes(benchmarkId) ? current : [...current, benchmarkId],
      );
      buffer += delta;
      if (timer === null) {
        timer = window.setTimeout(flush, 60);
      }
    });
    return () => {
      off?.();
      if (timer !== null) {
        window.clearTimeout(timer);
      }
      setAuxRunningIds((current) => current.filter((item) => item !== benchmarkId));
    };
  }, [setSessionTurns]);

  return { activatePersona, bindProject, handleEffort, handleModel, handleModelThinkingEffort, handlePersona, handleRunMode, loadPickerEntries, openAiSettings, persistModels, persistPersonas, pushAdvisory, pushClassifiedError, rememberApprovalPattern };
}
