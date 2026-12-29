/**
 * 桌宠控制台状态底座：所有 `useState` / `useRef` 与挂载期配置回填。
 * 阶段 1 · 域 A · 切片 A1b：从 `PetConsole.tsx` 原样迁出。
 */

import { useEffect, useRef, useState } from "react";

import { useMarketInstallProgress } from "../../../components/MarketDownloadRing";
import { useWindowActive } from "../../../hooks/useWindowActive";

import {
  normalizePetThinkingEffort,
  chainStepDurations,
  petGet,
  petPost,
  PET_ENGINE_PLUGIN_ID,
  isPetEngineInstalled,
  readProactiveOverlay,
  DEFAULT_PROACTIVE,
  PET_PROACTIVE_COOLDOWN_DEFAULT,
  DEFAULT_VOICE,
  voiceEngineId,
  VOICE_DEFAULTS,
} from "./types";
import type {
  PetTab,
  PetHubTab,
  PetThinkingEffort,
  PetConfigState,
  ProactiveSettings,
  VoiceSettings,
  PetHotkeyEntry,
  PetMotionEntry,
  PetChainEntry,
  PetPersonaOption,
  PetStateResponse,
  VoiceStatus,
  ParamRow,
  ParamAlias,
  PickerKind,
  PetConsoleProps,
} from "./types";

export function usePetConsoleState(props: PetConsoleProps) {
  const {
    initialTab = "debug",
    config: externalConfig,
    proactive: externalProactive,
    voice: externalVoice,
    hotkeys: externalHotkeys = [],
    motions = [],
    chains = [],
    activePetPersonaId: externalPersonaId,
    startupHotkeyResume: externalResume,
    standalone = true,
  } = props;

  const windowActive = useWindowActive();
  // 切片 W5：旧调用方的 `initialTab === "history"` 落进「人格与对话」中枢的对话记录子页签。
  const [tab, setTab] = useState<PetTab>(initialTab === "history" ? "persona" : initialTab);
  const [hubTab, setHubTab] = useState<PetHubTab>(
    initialTab === "history" ? "history" : "profile",
  );
  const controlled =
    externalConfig !== undefined ||
    externalProactive !== undefined ||
    externalVoice !== undefined ||
    externalPersonaId !== undefined ||
    externalResume !== undefined;
  const daemon = standalone && !controlled;
  const [localConfig, setLocalConfig] = useState<PetConfigState>(externalConfig ?? {});
  const [proactiveDraft, setProactiveDraft] = useState<ProactiveSettings>(
    externalProactive ?? DEFAULT_PROACTIVE,
  );
  /** Batch A：主动搭话冷却秒数（控制台「主动」页签的频次胶囊）。 */
  const [proactiveCooldownSecs, setProactiveCooldownSecs] = useState<number>(
    PET_PROACTIVE_COOLDOWN_DEFAULT,
  );
  const [voiceDraft, setVoiceDraft] = useState<VoiceSettings>(externalVoice ?? DEFAULT_VOICE);
  const [voiceExtra, setVoiceExtra] = useState(VOICE_DEFAULTS);
  /**
   * 切片 V1：用户是否显式改过参考音频（手输 / 选文件 / 点清空）。
   * 只有显式改过时，空值才允许下发给后端把磁盘上的 `referenceAudio` 清掉；
   * 否则空值只是「还没回填」，下发会把已保存的参考音频覆盖清空。
   */
  const voiceRefAudioEdited = useRef(false);
  const [voiceState, setVoiceState] = useState<VoiceStatus>({});
  const [resume, setResume] = useState(externalResume ?? true);
  const [personaId, setPersonaId] = useState(externalPersonaId ?? "");
  const [daemonPersonas, setDaemonPersonas] = useState<PetPersonaOption[]>([]);
  /** 切片 W5：「人格与对话」中枢里的长期记忆编辑态（按人格独立保存）。 */
  const [petMemory, setPetMemory] = useState("");
  const [petMemoryLoading, setPetMemoryLoading] = useState(false);
  const [petMemorySaving, setPetMemorySaving] = useState(false);
  /** Pet V4：桌宠人格独立弹窗（`null` = 关闭；`{ persona: null }` = 新增）。 */
  const [personaEditor, setPersonaEditor] = useState<{
    persona: PetPersonaOption | null;
  } | null>(null);
  const [picker, setPicker] = useState<PickerKind | null>(null);
  const [lastDir, setLastDir] = useState("");
  const [notice, setNotice] = useState("");
  const [noticeError, setNoticeError] = useState(false);
  const [proactiveOverlay, setProactiveOverlay] = useState<boolean>(readProactiveOverlay);
  const [overlayStop, setOverlayStop] = useState("");
  // Batch 21: 桌宠思考力度上限 + 主动搭话测试的最近一条事件。
  const [petEffort, setPetEffort] = useState<PetThinkingEffort>(
    normalizePetThinkingEffort(externalConfig?.petThinkingEffort),
  );
  const [proactiveTestBusy, setProactiveTestBusy] = useState(false);
  const [proactiveLast, setProactiveLast] = useState("");
  /** Pet V5：后端算出的真实倒计时（`nextTriggerInSecs` / `lastFiredAt`）。 */
  const [proactiveLive, setProactiveLive] = useState<{
    nextTriggerInSecs: number | null;
    lastFiredAt: number | null;
    lastReason: string;
    /** 切片 1：引擎当前冷却档位（用于兜住倒计时不出现越界跳变）。 */
    cooldownSecs: number | null;
    /** 切片 1：引擎当前开关（关着时本地不再自减倒计时）。 */
    enabled: boolean | null;
    /**
     * 补充点 #2：倒计时被什么挡住（`typing` 输入避让 / `dnd` 专注勿扰 /
     * `hidden` 桌宠已隐藏）。非空时界面显示原因而不是死卡在 `00:00`。
     */
    blockedReason?: "dnd" | "typing" | "hidden" | null;
  } | null>(null);
  // Live2D runtime readiness: `null` = still checking, so no card flashes in.
  const [engineReady, setEngineReady] = useState<boolean | null>(null);
  const [engineNotice, setEngineNotice] = useState("");
  // 语音运行包（GPT-SoVITS）的一体式下载：乐观切入进度态 + 失败时才给兜底出口。
  const [voiceDownloading, setVoiceDownloading] = useState(false);
  const [voiceError, setVoiceError] = useState("");
  // 本次下载是否已在后端快照里露过面（用来区分「还没开始」和「已经结束」）。
  const voiceSawProgress = useRef(false);
  // 用户自己点了取消：收尾时不能再把「仍然没就绪」当成失败摆在脸上。
  const voiceCancelledByUser = useRef(false);
  const live = useMarketInstallProgress(daemon && windowActive);
  const [params, setParams] = useState<ParamRow[]>([]);
  /** 切片 P2：手动刷新 / 广播重拉的计数器，一变就重跑参数读取 effect。 */
  const [paramsReload, setParamsReload] = useState(0);
  const [modelScanTick, setModelScanTick] = useState(0);
  const [aliases, setAliases] = useState<Record<string, ParamAlias>>({});
  const [aliasEditing, setAliasEditing] = useState<string | null>(null);
  const [paramQuery, setParamQuery] = useState("");
  const [onlyChanged, setOnlyChanged] = useState(false);
  const [hotkeyRows, setHotkeyRows] = useState<PetHotkeyEntry[]>(externalHotkeys);
  const [recordingKey, setRecordingKey] = useState<string | null>(null);
  const [openActionFor, setOpenActionFor] = useState<string | null>(null);
  const [playingMotion, setPlayingMotion] = useState<string | null>(null);
  const [playingChain, setPlayingChain] = useState<string | null>(null);
  const [progress, setProgress] = useState({ elapsed: 0, step: 0 });
  const [daemonMotions, setDaemonMotions] = useState<PetMotionEntry[]>([]);
  const [daemonChains, setDaemonChains] = useState<PetChainEntry[]>([]);
  /** Batch 31：动作链「循环」开关的本地覆盖表（默认 OFF，用户点了才 ON）。 */
  const [chainLoops, setChainLoops] = useState<Record<string, boolean>>({});
  /** Pet V4 切片 D：动作「循环」开关的本地覆盖表（与 `chainLoops` 同口径）。 */
  const [motionLoops, setMotionLoops] = useState<Record<string, boolean>>({});
  const [engineOpen, setEngineOpen] = useState(false);
  const [voiceLangOpen, setVoiceLangOpen] = useState(false);
  const [voiceDeviceOpen, setVoiceDeviceOpen] = useState(false);
  const [voiceMirror, setVoiceMirror] = useState<"hf" | "hf-mirror">("hf");
  const [voiceImporting, setVoiceImporting] = useState(false);
  // 后端状态里的引擎名回灌到下拉（`gpt_sovits` → `gpt-sovits`，`zipvoice` 原样）：
  // 少了这一步，盘上存的 `zipvoice` 会被面板当成默认的 gpt-sovits 再存回去。
  useEffect(() => {
    const engine = voiceEngineId(voiceState.engine);
    if (!engine) {
      return;
    }
    setVoiceExtra((current) => (current.engine === engine ? current : { ...current, engine }));
  }, [voiceState.engine]);
  const modelPath = (localConfig.model ?? "").trim();
  const hasModel = modelPath.length > 0;
  const [proactiveDnd, setProactiveDnd] = useState(true);
  const [proactiveScenes, setProactiveScenes] = useState<Record<string, boolean>>({
    buildDone: true,
    idleRemind: true,
    windowSwitch: false,
    downloadDone: true,
    highLoad: false,
  });
  const motionList = daemonMotions.length > 0 ? daemonMotions : motions;
  const chainList = daemonChains.length > 0 ? daemonChains : chains;
  const activeMotion = motionList.find((item) => item.id === playingMotion) ?? null;
  const activeChain = chainList.find((item) => item.id === playingChain) ?? null;
  /** 「循环」开关的真实取值：本地覆盖表优先，没点过才回落到条目自带的 `loop`。 */
  const motionLoopsOn = (motion: PetMotionEntry) =>
    motionLoops[motion.id] ?? Boolean(motion.loop);
  const chainLoopsOn = (chain: PetChainEntry) =>
    chainLoops[chain.id] ?? Boolean(chain.loop);
  // 真实时长（逐步 + 总计）：之前总时长硬编码 4 秒，长链只显示 00:04。
  const activeChainDurations = chainStepDurations(
    activeChain ?? undefined,
    motionList,
  );
  const activeChainTotal =
    activeChainDurations.reduce((sum, item) => sum + item, 0) || 4;
  const activeChainDurationKey = activeChainDurations.join(",");
  const mounted = useRef(true);

  useEffect(() => {
    if (externalConfig) {
      setLocalConfig(externalConfig);
    }
  }, [externalConfig]);
  useEffect(() => {
    if (externalProactive) {
      setProactiveDraft(externalProactive);
    }
  }, [externalProactive]);
  useEffect(() => {
    if (externalVoice) {
      setVoiceDraft(externalVoice);
    }
  }, [externalVoice]);
  useEffect(() => {
    if (externalResume !== undefined) {
      setResume(externalResume);
    }
  }, [externalResume]);
  useEffect(() => {
    if (externalPersonaId !== undefined) {
      setPersonaId(externalPersonaId);
    }
  }, [externalPersonaId]);
  /**
   * 切片 W5：切到「长期记忆」子页签或切换人格时，拉该人格的长期记忆内容
   * （`GET /api/pet/memory?personaId=<id>`）；离开该子页签清空本地草稿。
   */
  useEffect(() => {
    if (tab !== "persona" || hubTab !== "memory" || !personaId) {
      setPetMemory("");
      return undefined;
    }
    let cancelled = false;
    setPetMemoryLoading(true);
    petGet<{ content?: string }>(`/api/pet/memory?personaId=${encodeURIComponent(personaId)}`)
      .then((payload) => {
        if (!cancelled) {
          setPetMemory(typeof payload?.content === "string" ? payload.content : "");
        }
      })
      .catch(() => {
        if (!cancelled) {
          setPetMemory("");
        }
      })
      .finally(() => {
        if (!cancelled) {
          setPetMemoryLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tab, hubTab, personaId]);
  useEffect(() => {
    // The `= []` default creates a fresh array every render; only a host that
    // actually passes hotkeys may replace the local (daemon-owned) rows.
    if (externalHotkeys.length > 0) {
      setHotkeyRows(externalHotkeys);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [externalHotkeys]);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const flash = (text: string, isError = false) => {
    setNotice(text);
    setNoticeError(isError);
  };

  /**
   * Log the technical failure for diagnostics, but keep the status line free of
   * raw status codes / URLs / exception classes (forbidden.md §6 #59).
   */
  const reportFailure = (action: string, error: unknown) => {
    console.error(`[pet-console] ${action}`, error);
    if (mounted.current) {
      flash("操作未能完成，请检查模型或服务状态后重试", true);
    }
  };

  /**
   * 切片 1：把 daemon 回包（`proactive/events` 或 `POST /api/pet/proactive` 的 `live`）
   * 归一成面板状态 —— 倒计时永远收敛在 `0..=cooldownSecs`，不会出现比当前档位还大
   * 的异常跳变；档位与开关也顺带跟后端对齐。
   */
  const applyProactiveLive = (raw: unknown) => {
    if (!raw || typeof raw !== "object" || !mounted.current) {
      return;
    }
    const source = raw as Record<string, unknown>;
    const cooldown =
      typeof source.cooldownSecs === "number" && Number.isFinite(source.cooldownSecs)
        ? Math.max(0, Math.round(source.cooldownSecs))
        : null;
    const nextRaw =
      typeof source.nextTriggerInSecs === "number" && Number.isFinite(source.nextTriggerInSecs)
        ? Math.max(0, Math.round(source.nextTriggerInSecs))
        : null;
    const next =
      nextRaw === null
        ? null
        : cooldown === null
          ? nextRaw
          : Math.min(nextRaw, cooldown);
    const blockedRaw = source.blockedReason;
    const blockedReason =
      blockedRaw === "typing" || blockedRaw === "dnd" || blockedRaw === "hidden"
        ? blockedRaw
        : null;
    setProactiveLive({
      nextTriggerInSecs: next,
      lastFiredAt: typeof source.lastFiredAt === "number" ? source.lastFiredAt : null,
      lastReason: typeof source.lastReason === "string" ? source.lastReason : "",
      cooldownSecs: cooldown,
      enabled: typeof source.enabled === "boolean" ? source.enabled : null,
      blockedReason,
    });
    if (cooldown !== null) {
      setProactiveCooldownSecs((current) => (current === cooldown ? current : cooldown));
    }
  };

  /** 切片 1：向 daemon 校一次时（每 10s 一次），把面板倒计时拉回权威值。 */
  const syncProactiveLive = () => {
    if (!daemon) {
      return;
    }
    petGet<Record<string, unknown>>("/api/pet/proactive/events")
      .then((payload) => {
        applyProactiveLive(payload);
      })
      .catch(() => undefined);
  };

  /**
   * Live2D runtime check: the `pet` pack carries the Cubism Core. A missing
   * daemon (plain browser tab, presentational host) leaves the console working
   * and this card hidden instead of blocking the window.
   */
  useEffect(() => {
    if (!daemon) {
      return;
    }
    let cancelled = false;
    isPetEngineInstalled()
      .then((ready) => {
        if (!cancelled && mounted.current) {
          setEngineReady(ready);
        }
      })
      .catch(() => {
        if (!cancelled && mounted.current) {
          setEngineReady(true);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [daemon]);

  /** One-click install of the `pet` runtime pack from inside the console. */
  const installEngine = () => {
    setEngineNotice("");
    void petPost<{ ok?: boolean; error?: string }>("/api/market/install", {
      id: PET_ENGINE_PLUGIN_ID,
    })
      .then(async (payload) => {
        if (payload.ok === false) {
          throw new Error(payload.error || "安装未完成");
        }
        const ready = await isPetEngineInstalled();
        if (!mounted.current) {
          return;
        }
        setEngineReady(ready);
        if (!ready) {
          setEngineNotice("安装已结束，但引擎仍未就绪；可再试一次");
        }
      })
      .catch((error: unknown) => {
        console.error("[pet-console] 安装 Live2D 引擎", error);
        if (mounted.current) {
          setEngineNotice("这次没能装上；请检查网络后重试");
        }
      });
  };

  /**
   * Batch R2：直接走 `POST /api/pet/voice/download`（后端 8 线程 Range 并发 +
   * 系统代理 + 302 Xet CDN 跟随 + 接入统一下载中心悬浮球），彻底绕开旧版 1 GiB
   * 解压上限与单流退避。
   */
  const installVoiceModel = () => {
    setVoiceError("");
    voiceCancelledByUser.current = false;
    if (!daemon) {
      setVoiceError("当前环境不能下载语音运行包");
      return;
    }
    setVoiceDownloading(true);
    void petPost<{ ok?: boolean; id?: string; saveDir?: string; error?: string }>(
      "/api/pet/voice/download",
      { mirror: voiceMirror, engine: voiceExtra.engine },
    )
      .then((payload) => {
        if (payload.ok === false) {
          throw new Error(payload.error || "下载未能开始");
        }
        if (!mounted.current) {
          return;
        }
        setVoiceDownloading(false);
        flash("已加入 8 线程高速下载队列，可在右下角下载中心查看实时速度");
      })
      .catch((error: unknown) => {
        console.error("[pet-console] 下载语音模型", error);
        if (mounted.current) {
          setVoiceDownloading(false);
          const raw = error instanceof Error ? error.message : "";
          setVoiceError(
            raw && /[\u4e00-\u9fff]/.test(raw)
              ? raw
              : "下载未能启动，请检查网络/代理或切换镜像源后重试",
          );
        }
      });
  };

  // 后台线程跑完（成功 / 失败）时把语音下载态收掉：`/api/market/installing`
  // 一旦不再是活的 `deps` 任务，界面就该回到按钮（失败另外留一句原因）。
  useEffect(() => {
    if (!voiceDownloading) {
      voiceSawProgress.current = false;
      return;
    }
    const progress = live.progress;
    if (!progress) {
      return;
    }
    if (progress.active && progress.id === PET_ENGINE_PLUGIN_ID && progress.kind === "deps") {
      voiceSawProgress.current = true;
      return;
    }
    if (!voiceSawProgress.current) {
      // 本次任务还没在快照里出现过：既不能提前收掉，也不能抢别人的进度环。
      return;
    }
    if (progress.phase === "error" && progress.error) {
      setVoiceError(progress.error);
    }
    setVoiceDownloading(false);
  }, [voiceDownloading, live.progress]);

  // 下载收尾后再读一次 `/api/pet/status`：运行包落地后 gsv_server / .gguf 就位，
  // 语音页的「缺少 gsv_server」提示才会消失。只在「刚才还在下载」这一次触发，
  // 挂载时不重复发请求。
  const voiceWasDownloading = useRef(false);
  useEffect(() => {
    const finished = voiceWasDownloading.current && !voiceDownloading;
    voiceWasDownloading.current = voiceDownloading;
    if (!finished || !daemon) {
      return;
    }
    let cancelled = false;
    petGet<PetStateResponse>("/api/pet/status")
      .then((payload) => {
        if (cancelled || !mounted.current) {
          return;
        }
        if (payload?.voiceStatus) {
          setVoiceState(payload.voiceStatus);
        }
        // 依赖下载已经结束，但运行包仍未就绪：不许静静地回到按钮，说句实话
        // （若已有更具体的后端报错，不覆盖它）。
        if (payload?.voiceStatus?.assetsReady === false && !voiceCancelledByUser.current) {
          setVoiceError(
            (prev) =>
              prev ||
              (payload.voiceStatus?.archiveReady
                ? "已检测到本地完整压缩包，点「一键解压安装」即可完成安装"
                : "依赖下载已结束，但语音运行包仍未就绪，请检查目录或改用浏览器下载"),
          );
        }
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [daemon, voiceDownloading]);

  return {
    windowActive,
    tab,
    setTab,
    hubTab,
    setHubTab,
    controlled,
    daemon,
    localConfig,
    setLocalConfig,
    proactiveDraft,
    setProactiveDraft,
    proactiveCooldownSecs,
    setProactiveCooldownSecs,
    voiceDraft,
    setVoiceDraft,
    voiceExtra,
    setVoiceExtra,
    voiceRefAudioEdited,
    voiceState,
    setVoiceState,
    resume,
    setResume,
    personaId,
    setPersonaId,
    daemonPersonas,
    setDaemonPersonas,
    petMemory,
    setPetMemory,
    petMemoryLoading,
    setPetMemoryLoading,
    petMemorySaving,
    setPetMemorySaving,
    personaEditor,
    setPersonaEditor,
    picker,
    setPicker,
    lastDir,
    setLastDir,
    notice,
    setNotice,
    noticeError,
    setNoticeError,
    proactiveOverlay,
    setProactiveOverlay,
    overlayStop,
    setOverlayStop,
    petEffort,
    setPetEffort,
    proactiveTestBusy,
    setProactiveTestBusy,
    proactiveLast,
    setProactiveLast,
    proactiveLive,
    setProactiveLive,
    engineReady,
    setEngineReady,
    engineNotice,
    setEngineNotice,
    voiceDownloading,
    setVoiceDownloading,
    voiceError,
    setVoiceError,
    voiceSawProgress,
    voiceCancelledByUser,
    live,
    params,
    setParams,
    paramsReload,
    setParamsReload,
    modelScanTick,
    setModelScanTick,
    aliases,
    setAliases,
    aliasEditing,
    setAliasEditing,
    paramQuery,
    setParamQuery,
    onlyChanged,
    setOnlyChanged,
    hotkeyRows,
    setHotkeyRows,
    recordingKey,
    setRecordingKey,
    openActionFor,
    setOpenActionFor,
    playingMotion,
    setPlayingMotion,
    playingChain,
    setPlayingChain,
    progress,
    setProgress,
    daemonMotions,
    setDaemonMotions,
    daemonChains,
    setDaemonChains,
    chainLoops,
    setChainLoops,
    motionLoops,
    setMotionLoops,
    engineOpen,
    setEngineOpen,
    voiceLangOpen,
    setVoiceLangOpen,
    voiceDeviceOpen,
    setVoiceDeviceOpen,
    voiceMirror,
    setVoiceMirror,
    voiceImporting,
    setVoiceImporting,
    modelPath,
    hasModel,
    proactiveDnd,
    setProactiveDnd,
    proactiveScenes,
    setProactiveScenes,
    motionList,
    chainList,
    activeMotion,
    activeChain,
    motionLoopsOn,
    chainLoopsOn,
    activeChainDurations,
    activeChainTotal,
    activeChainDurationKey,
    mounted,
    flash,
    reportFailure,
    applyProactiveLive,
    syncProactiveLive,
    installEngine,
    installVoiceModel,
    voiceWasDownloading,
  };
}
