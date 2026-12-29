/**
 * 桌宠控制台配置域：变换 / 模型 / 主动反应的落盘、本地快照与文件选择。
 * 阶段 1 · 域 A · 切片 A1b：从 `PetConsole.tsx` 原样迁出。
 */

import { useEffect, useRef } from "react";

import {
  normalizePetThinkingEffort,
  effortLabel,
  petGet,
  petPost,
  petBridge,
  writeProactiveOverlay,
  PROACTIVE_OVERLAY_DEMO_RECT,
  PROACTIVE_OVERLAY_DEMO_MS,
  DEFAULT_PROACTIVE,
  DEFAULT_VOICE,
  voiceEngineId,
  VOICE_DEFAULTS,
  hasOwn,
} from "./types";
import type {
  PetThinkingEffort,
  PetConfigState,
  VoiceSettings,
  PetStateResponse,
  VoiceStatus,
  PetConfigResponse,
  PetLiveStatePayload,
  PetBridge,
  PickerKind,
  PetConsoleProps,
} from "./types";
import { usePetConsoleState } from "./usePetConsoleState";

export function usePetConsoleConfig(
  props: PetConsoleProps,
  core: ReturnType<typeof usePetConsoleState>,
) {
  const { onConfigChange, onProactiveChange, onPickModel, onPickImage } = props;
  const {
    tab, daemon, localConfig, setLocalConfig, proactiveDraft, setProactiveDraft,
    setProactiveCooldownSecs, setVoiceDraft, setVoiceExtra, voiceRefAudioEdited, setVoiceState,
    setResume, setPersonaId, picker, setPicker, setLastDir, proactiveOverlay,
    setProactiveOverlay, setOverlayStop, setPetEffort, proactiveTestBusy, setProactiveTestBusy,
    setProactiveLast, setProactiveLive, setVoiceError, setModelScanTick, setPlayingMotion,
    setPlayingChain, setVoiceImporting, setProactiveDnd, setProactiveScenes, mounted, flash,
    reportFailure, applyProactiveLive, syncProactiveLive,
  } = core;

  /**
   * Mirrors the persisted config into the Live2D display window. Without a
   * usable `model` / `image` there is nothing to show, so the window is left
   * alone instead of opening empty.
   */
  const syncPetWindow = (next: PetConfigState) => {
    const bridge = petBridge();
    if (!bridge) {
      return;
    }
    // 隐藏走真实关闭：留着一个「隐藏但还活着」的窗口会让 isOpen 与 visible 长期打架。
    if (next.visible === false) {
      const closed = bridge.closePetWindow?.();
      if (closed) {
        closed.catch(() => undefined);
      }
      return;
    }
    // 块 ②：用户显式打开桌宠 —— 只发一次 `openPetWindow`（主进程侧已保证
    // `visible: true`），不再并发 `updatePetWindow` 与异步配置回读竞态；也不被
    // 尚未水合完的 `hasLook` 拦下。
    if (next.visible === true) {
      const open = bridge.openPetWindow?.({ ...next, visible: true });
      if (open) {
        open.catch(() => undefined);
      }
      return;
    }
    const hasLook = Boolean((next.model ?? "").trim() || (next.image ?? "").trim());
    if (!hasLook) {
      return;
    }
    const open = bridge.openPetWindow?.(next);
    if (open) {
      open.catch(() => undefined);
    }
    const update = bridge.updatePetWindow?.(next);
    if (update) {
      update.catch(() => undefined);
    }
  };

  /**
   * `POST /api/pet/config` answers with the stored config and, for a model
   * folder, the `.model3.json` the daemon resolved. The display window is
   * opened only after that answer, so an invalid folder never pops one up.
   */
  const saveConfig = (patch: PetConfigState, okText: string, silent = false) => {
    if (!daemon) {
      return;
    }
    petPost<PetConfigResponse>("/api/pet/config", patch)
      .then((payload) => {
        if (!mounted.current) {
          return;
        }
        const resolved = payload?.resolvedModel ?? payload?.config?.model ?? patch.model;
        const nextConfig: PetConfigState = {
          ...localConfig,
          ...patch,
          ...(payload?.config ?? {}),
          ...(resolved && !payload?.config?.model ? { model: resolved } : {}),
        };
        setLocalConfig((current) => ({ ...current, ...nextConfig }));
        if (hasOwn(patch, "model")) {
          setModelScanTick((tick) => tick + 1);
        }
        if (payload?.valid !== false) {
          syncPetWindow(nextConfig);
        }
        if (!silent) {
          flash(okText);
        }
      })
      .catch((error: Error) => reportFailure("保存桌宠设置", error));
  };

  /**
   * Pet V4 切片 D：把「正在循环播放的动作 / 动作链」ID 持久化到 `pet-state.json`
   * （`activeLoopMotionId` / `activeLoopChainId`），下次启动 Lunac / 打开桌宠插件时
   * 显示窗据此自动续播；传 `null` = 清空（停止播放）。
   */
  const saveLoopState = (motionId: string | null, chainId: string | null) => {
    const patch: PetConfigState = {
      activeLoopMotionId: motionId ?? "",
      activeLoopChainId: chainId ?? "",
    };
    setLocalConfig((current) => ({ ...current, ...patch }));
    if (!daemon) {
      return;
    }
    saveConfig(patch, "已记住循环播放状态", true);
  };

  // Mount: one read of `/api/pet/status` seeds config, proactive, voice, persona.
  useEffect(() => {
    if (!daemon) {
      return;
    }
    let cancelled = false;
    (async () => {
      try {
        const payload = await petGet<PetStateResponse>("/api/pet/status");
        if (cancelled || !mounted.current) {
          return;
        }
        if (payload.config) {
          setLocalConfig(payload.config);
          setPetEffort(normalizePetThinkingEffort(payload.config.petThinkingEffort));
          // Pet V4 切片 D：回读上次的循环播放状态（重新打开控制台 / 下次启动时恢复）。
          if (String(payload.config.activeLoopMotionId ?? "").trim()) {
            setPlayingMotion(String(payload.config.activeLoopMotionId).trim());
          }
          if (String(payload.config.activeLoopChainId ?? "").trim()) {
            setPlayingChain(String(payload.config.activeLoopChainId).trim());
          }
          // Batch 13：进入控制台时，若上次是「显示中」且已经有可用形象，
          // 立刻把显示窗拉起来（宿主已在 `lunac:window` 里试过一次，这里兜底
          // 配置来自 daemon、宿主当时还没有 model / image 的情况）。
          const loaded = payload.config;
          if (loaded.visible !== false && ((loaded.model ?? "").trim() || (loaded.image ?? "").trim())) {
            const bridge = petBridge();
            const opened = bridge?.openPetWindow?.(loaded);
            if (opened) {
              opened.catch(() => undefined);
            }
          }
        }
        if (payload.proactive) {
          setProactiveDraft({ ...DEFAULT_PROACTIVE, ...payload.proactive });
          // 切片 H3：勿扰与场景触发器是用户改过就要记住的偏好，挂载时一并回填。
          const proactiveRaw = payload.proactive as { dnd?: unknown; scenes?: unknown };
          if (typeof proactiveRaw.dnd === "boolean") {
            setProactiveDnd(proactiveRaw.dnd);
          }
          if (
            proactiveRaw.scenes &&
            typeof proactiveRaw.scenes === "object" &&
            !Array.isArray(proactiveRaw.scenes)
          ) {
            const loadedScenes: Record<string, boolean> = {};
            for (const [id, value] of Object.entries(
              proactiveRaw.scenes as Record<string, unknown>,
            )) {
              if (typeof value === "boolean") {
                loadedScenes[id] = value;
              }
            }
            if (Object.keys(loadedScenes).length > 0) {
              setProactiveScenes((prev) => ({ ...prev, ...loadedScenes }));
            }
          }
          // 切片 1：覆层圈选开关落在 `proactive.overlayHighlight` 里，挂载时回填；
          // localStorage 仍同步写一份，兼容老版本的偏好。
          const loadedOverlay = (payload.proactive as { overlayHighlight?: unknown })
            .overlayHighlight;
          if (typeof loadedOverlay === "boolean") {
            setProactiveOverlay(loadedOverlay);
            writeProactiveOverlay(loadedOverlay);
          }
        }
        // Batch A：冷却秒数可能挂在顶层（`config.proactiveCooldownSecs`），
        // 也可能写在 `proactive.cooldownSecs` 里，两处都认。
        const loadedCooldown = Number(
          payload.config?.proactiveCooldownSecs ??
            (payload.proactive as { cooldownSecs?: number } | undefined)?.cooldownSecs,
        );
        if (Number.isFinite(loadedCooldown) && loadedCooldown > 0) {
          setProactiveCooldownSecs(Math.round(loadedCooldown));
        }
        // 切片 V1：重开控制台时必须把磁盘上的语音配置整份回填。以前只写了
        // `voiceDraft`（开关 / 语速 / 音量），漏掉 `voiceExtra`（参考音频、参考
        // 文本、引擎、端点、步数、语言、设备、自启动），于是空默认值把正确配置
        // 重置掉，再点试听/保存还会把 `config/pet/voice.json` 覆盖清空。
        const savedVoice = payload.voice as
          | (Partial<VoiceSettings> & Record<string, unknown>)
          | undefined;
        const savedStatus = payload.voiceStatus as
          | (VoiceStatus & Record<string, unknown>)
          | undefined;
        if (payload.voiceStatus) {
          setVoiceState(payload.voiceStatus);
        }
        if (savedVoice || savedStatus) {
          const readText = (...values: unknown[]): string => {
            for (const value of values) {
              if (typeof value === "string" && value.trim()) {
                return value;
              }
            }
            return "";
          };
          const readPositive = (...values: unknown[]): number | undefined => {
            for (const value of values) {
              if (typeof value === "boolean" || value === null || value === undefined || value === "") {
                continue;
              }
              const num = typeof value === "number" ? value : Number(value);
              if (Number.isFinite(num) && num > 0) {
                return num;
              }
            }
            return undefined;
          };
          const draft: VoiceSettings = { ...DEFAULT_VOICE, ...(savedVoice ?? {}) };
          if (typeof savedVoice?.enabled !== "boolean" && typeof savedStatus?.enabled === "boolean") {
            draft.enabled = savedStatus.enabled;
          }
          const statusRate = readPositive(savedStatus?.speed);
          if (typeof savedVoice?.rate !== "number" && statusRate !== undefined) {
            draft.rate = statusRate;
          }
          const statusVolume = readPositive(savedStatus?.volume);
          if (typeof savedVoice?.volume !== "number" && statusVolume !== undefined) {
            draft.volume = statusVolume;
          }
          setVoiceDraft(draft);

          const extraPatch: Partial<typeof VOICE_DEFAULTS> = {};
          const savedEngineId = voiceEngineId(
            readText(savedVoice?.engine, savedStatus?.engine),
          );
          if (savedEngineId) {
            extraPatch.engine = savedEngineId;
          }
          const savedRefAudio = readText(savedVoice?.refAudio, savedStatus?.referenceAudio);
          if (savedRefAudio) {
            extraPatch.refAudio = savedRefAudio;
          }
          const savedRefText = readText(savedVoice?.refText, savedStatus?.referenceText);
          if (savedRefText) {
            extraPatch.refText = savedRefText;
          }
          const savedEndpoint = readText(savedVoice?.endpoint, savedStatus?.serverUrl);
          if (savedEndpoint) {
            extraPatch.endpoint = savedEndpoint;
          }
          const savedSteps = readPositive(savedVoice?.steps, savedStatus?.sampleSteps);
          if (savedSteps !== undefined) {
            extraPatch.steps = savedSteps;
          }
          const savedLanguage = readText(savedVoice?.language, savedStatus?.textLang);
          if (savedLanguage) {
            extraPatch.language = savedLanguage;
          }
          const savedDevice = readText(savedVoice?.device, savedStatus?.device);
          if (savedDevice) {
            extraPatch.device = savedDevice;
          }
          const savedAutoStart =
            typeof savedVoice?.autostart === "boolean"
              ? savedVoice.autostart
              : typeof savedVoice?.autoStart === "boolean"
                ? savedVoice.autoStart
                : typeof savedStatus?.autoStart === "boolean"
                  ? savedStatus.autoStart
                  : undefined;
          if (savedAutoStart !== undefined) {
            extraPatch.autostart = savedAutoStart;
          }
          const savedTypingSpeed = readPositive(savedVoice?.typingSpeed);
          if (savedTypingSpeed !== undefined) {
            extraPatch.typingSpeed = savedTypingSpeed;
          }
          if (Object.keys(extraPatch).length > 0) {
            setVoiceExtra((current) => ({ ...current, ...extraPatch }));
          }
        }
        if (payload.persona) {
          setPersonaId(payload.persona.activePetPersonaId ?? "");
          if (typeof payload.persona.startupHotkeyResume === "boolean") {
            setResume(payload.persona.startupHotkeyResume);
          }
        }
      } catch (error) {
        if (!cancelled) {
          reportFailure("读取桌宠状态", error);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
    // Mount-only: the daemon is the initial source of truth for this window.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [daemon]);

  /**
   * 切片 1：桌宠全量快照落盘（防抖 300ms）。
   *
   * 变换滑块 / 参数 / 热键 / 动作这些增量改动以前只推显示窗、不落盘，隐藏桌宠再
   * 重新显示就丢回默认值。这里把连续改动攒成一份补丁，300ms 后一次性
   * `POST /api/pet/config`；收到隐藏事件时立即补一枪。
   */
  const snapshotTimer = useRef<number | null>(null);
  const pendingSnapshot = useRef<Record<string, unknown>>({});
  const flushPetSnapshot = () => {
    if (snapshotTimer.current !== null) {
      window.clearTimeout(snapshotTimer.current);
      snapshotTimer.current = null;
    }
    const patch = pendingSnapshot.current;
    pendingSnapshot.current = {};
    if (!daemon || Object.keys(patch).length === 0) {
      return;
    }
    petPost<{ ok?: boolean }>("/api/pet/config", patch).catch(() => undefined);
  };
  const queuePetSnapshot = (patch: Record<string, unknown>, immediate = false) => {
    const previous = pendingSnapshot.current;
    const nextPatch: Record<string, unknown> = { ...previous, ...patch };
    // `params` 是逐项累加的字典：直接展开会把先前的项冲掉。
    if (
      previous.params &&
      patch.params &&
      typeof previous.params === "object" &&
      typeof patch.params === "object"
    ) {
      nextPatch.params = {
        ...(previous.params as Record<string, unknown>),
        ...(patch.params as Record<string, unknown>),
      };
    }
    pendingSnapshot.current = nextPatch;
    if (snapshotTimer.current !== null) {
      window.clearTimeout(snapshotTimer.current);
      snapshotTimer.current = null;
    }
    if (immediate) {
      flushPetSnapshot();
      return;
    }
    snapshotTimer.current = window.setTimeout(() => {
      snapshotTimer.current = null;
      flushPetSnapshot();
    }, 300);
  };
  // 切片 1：切页签 / 关窗卸掉组件前，把还没等到的快照补发出去。
  useEffect(() => () => flushPetSnapshot(), []);

  const updateConfig = (patch: PetConfigState) => {
    const next = { ...localConfig, ...patch };
    setLocalConfig(next);
    onConfigChange?.(patch);
    const isLook = hasOwn(patch, "model") || hasOwn(patch, "image");
    // Live transforms (scale / rotation / offsets) go straight to the display
    // window as an incremental update; only a look or an explicit flag change
    // is persisted and may reload the model.
    if (!isLook && !("clickThrough" in patch) && !("visible" in patch) && !("topmost" in patch)) {
      const bridge = petBridge();
      const incremental = bridge?.applyPetIncremental?.({
        kind: "setTransform",
        payload: {
          scale: next.scale,
          rotation: next.rotation,
          offsetX: next.offsetX,
          offsetY: next.offsetY,
        },
      });
      // 切片 1：变换改动也防抖落盘，隐藏 / 重启后不丢回默认值。
      queuePetSnapshot({
        scale: next.scale,
        rotation: next.rotation,
        offsetX: next.offsetX,
        offsetY: next.offsetY,
      });
      if (incremental) {
        incremental.catch(() => undefined);
        return;
      }
      syncPetWindow(next);
      return;
    }
    if (isLook && !daemon) {
      syncPetWindow(next);
      return;
    }
    saveConfig(patch, "已保存模型设置");
  };

  const openPicker = (kind: PickerKind) => {
    // A host-supplied callback still wins; the built-in picker is the fallback.
    if (kind === "model" && onPickModel) {
      onPickModel();
      return;
    }
    if (kind === "image" && onPickImage) {
      onPickImage();
      return;
    }
    setPicker(kind);
  };

  const applyPicked = (path: string) => {
    const kind = picker;
    setPicker(null);
    if (!kind || !path) {
      return;
    }
    setLastDir(path.replace(/[\\/][^\\/]*$/, ""));
    if (kind === "voice") {
      voiceRefAudioEdited.current = true;
      setVoiceExtra((current) => ({ ...current, refAudio: path }));
      return;
    }
    if (kind === "voice-zip") {
      if (!daemon) return;
      importVoiceZip(path);
      return;
    }
    updateConfig(kind === "model" ? { model: path } : { image: path });
  };

  const commitProactive = (enabled: boolean) => {
    const next = { ...proactiveDraft, enabled };
    setProactiveDraft(next);
    onProactiveChange?.(next);
    if (!daemon) {
      flash(enabled ? "已开启主动搭话" : "已关闭主动搭话");
      return;
    }
    // 切片 1：用回包的 `live` 立刻对齐倒计时，不等下一轮轮询。
    petPost<{ live?: unknown }>("/api/pet/proactive", next)
      .then((payload) => {
        if (mounted.current) {
          applyProactiveLive(payload?.live);
          flash(enabled ? "已开启主动搭话" : "已关闭主动搭话");
        }
      })
      .catch((error: Error) => reportFailure("保存主动反应", error));
  };

  /**
   * 切片 1：切频次 —— 先落 canonical 配置（v1 语义），同时把 `cooldownSecs` 写进
   * `proactive` 段（daemon 重启时的启动回灌才拿得到这一档），并用回包的 `live`
   * 立刻对齐倒计时。
   */
  const commitProactiveCooldown = (secs: number, label: string) => {
    setProactiveCooldownSecs(secs);
    saveConfig({ proactiveCooldownSecs: secs }, label);
    if (!daemon) {
      return;
    }
    petPost<{ live?: unknown }>("/api/pet/proactive", { cooldownSecs: secs })
      .then((payload) => {
        if (mounted.current) {
          applyProactiveLive(payload?.live);
        }
      })
      .catch((error: Error) => reportFailure("切换主动搭话频次", error));
  };

  const commitProactiveOverlay = (next: boolean) => {
    setProactiveOverlay(next);
    writeProactiveOverlay(next);
    flash(next ? "已开启覆层圈选提示" : "已关闭覆层圈选提示");
    if (daemon) {
      // 切片 1：覆层圈选是主动反应的一部分 —— 同步进 `proactive.overlayHighlight` 落盘。
      void petPost("/api/pet/proactive", { overlayHighlight: next }).catch(() => undefined);
    }
  };

  /**
   * Batch 21: 桌宠思考力度上限（`off` / `low` / `medium`）。
   *
   * 只改桌宠那一槽的思考力度 —— 落 `petThinkingEffort` 进 pet 配置，
   * 主聊天的模型配置一个字节都不动（后端在 `/api/agent/pet/resume` 那一轮
   * 按轮覆盖 `thinking`）。
   */
  const commitPetEffort = (next: PetThinkingEffort) => {
    setPetEffort(next);
    saveConfig({ petThinkingEffort: next }, `桌宠思考力度已设为「${effortLabel(next)}」`);
  };

  /**
   * 切片 1：「测试主动反应」里的覆层圈选演示 —— 一圈 2.2s 自动隐去的柔和框选，
   * 两次触发之间什么都不留，空闲 GPU 仍是 0%。被隐私黑名单拦下时如实报出来。
   */
  const demoProactiveOverlay = (bridge: PetBridge | undefined) => {
    const show = bridge?.showCollabHighlight;
    if (typeof show !== "function") {
      flash("当前窗口不支持覆层圈选", true);
      return;
    }
    void show
      .call(bridge, {
        rect: PROACTIVE_OVERLAY_DEMO_RECT,
        label: "桌宠正在看你",
        durationMs: PROACTIVE_OVERLAY_DEMO_MS,
      })
      .then((shown) => {
        if (!mounted.current) {
          return;
        }
        const ok = shown === true;
        // A refused request is a privacy blacklist hit, never a silent no-op.
        flash(
          ok ? "已触发一次主动反应（气泡 + 覆层圈选）" : "已拦下：该窗口受隐私保护",
          !ok,
        );
      })
      .catch((error: Error) => reportFailure("触发覆层圈选", error));
  };

  /**
   * Batch 21: 端到端测一遍主动搭话 —— 后端产出一条 `test` 事件（绕开冷却），
   * 控制台拿到事件正文就直接 `dispatchPetMessage({ type: "say" })` 投到气泡。
   * 切片 1：开了覆层圈选就顺带演示一圈，整条链路一颗按钮测完。
   */
  const testProactive = () => {
    if (proactiveTestBusy) {
      return;
    }
    setProactiveTestBusy(true);
    petPost<{ ok?: boolean; event?: { message?: string } }>("/api/pet/proactive/test", {})
      .then((payload) => {
        if (!mounted.current) {
          return;
        }
        const message = payload?.event?.message ?? "";
        if (!message) {
          flash("主动搭话没有返回消息", true);
          return;
        }
        setProactiveLast(message);
        const bridge = petBridge();
        const dispatched = bridge?.dispatchPetMessage?.({ type: "say", text: message });
        if (dispatched) {
          dispatched.catch(() => undefined);
        }
        // 切片 1：一次点击测完整条链路 —— 开了覆层圈选就同步演示圈选（不再另开一颗按钮）。
        if (proactiveOverlay) {
          demoProactiveOverlay(bridge);
        } else {
          flash("已触发一次主动搭话");
        }
        syncProactiveLive();
      })
      .catch((error: Error) => reportFailure("测试主动搭话", error))
      .finally(() => {
        if (mounted.current) {
          setProactiveTestBusy(false);
        }
      });
  };

  useEffect(() => {
    const unsubscribe = petBridge()?.onCollabEmergencyStop?.((reason) => {
      if (mounted.current) {
        setOverlayStop(reason === "escape" ? "已急停覆层（Esc）" : "已急停覆层");
      }
    });
    return () => {
      unsubscribe?.();
    };
  }, []);

  // Batch 20 — 「显示桌宠」必须反映真实显示窗状态：从托盘 / 显示窗右键菜单隐藏后
  // 主进程会推一次 `window:visibility`，这里立刻把 `config.visible` 对上。
  useEffect(() => {
    const unsubscribe = petBridge()?.onWindowVisibility?.((payload) => {
      if (!mounted.current || payload?.kind !== "pet") {
        return;
      }
      const visible = payload.visible !== false;
      setLocalConfig((current) =>
        current.visible === visible ? current : { ...current, visible },
      );
    });
    return () => {
      unsubscribe?.();
    };
  }, []);

  // Pet V5：三端状态单一真源。主进程广播（显隐 / 位置尺寸 / 变换 / 循环动作）到达
  // 即校准本窗口；挂载与获焦时再主动拉一次实时状态，避免滑块停在旧值。
  useEffect(() => {
    const bridge = petBridge();
    const applyLive = (payload: PetLiveStatePayload | null) => {
      if (!payload || !mounted.current) {
        return;
      }
      const patch: PetConfigState = { visible: payload.visible !== false };
      if (typeof payload.clickThrough === "boolean") {
        patch.clickThrough = payload.clickThrough;
      }
      for (const key of ["scale", "rotation", "offsetX", "offsetY"] as const) {
        const value = payload[key];
        if (typeof value === "number" && Number.isFinite(value)) {
          patch[key] = value;
        }
      }
      setLocalConfig((current) => ({ ...current, ...patch }));
      // 切片 1：收到隐藏事件立刻把现场快照（变换 + 循环动作 + 已攒的补丁）补落盘。
      if (payload.visible === false) {
        const snapshot: Record<string, unknown> = {};
        for (const key of ["scale", "rotation", "offsetX", "offsetY"] as const) {
          const value = payload[key];
          if (typeof value === "number" && Number.isFinite(value)) {
            snapshot[key] = value;
          }
        }
        if (typeof payload.activeLoopMotionId === "string") {
          snapshot.activeLoopMotionId = payload.activeLoopMotionId;
        }
        if (typeof payload.activeLoopChainId === "string") {
          snapshot.activeLoopChainId = payload.activeLoopChainId;
        }
        queuePetSnapshot(snapshot, true);
      }
    };
    const syncNow = () => {
      const pending = bridge?.getPetLiveState?.();
      if (pending) {
        pending.then((state) => applyLive(state ?? null)).catch(() => undefined);
      }
    };
    const unsubscribe = bridge?.onPetStateSync?.(applyLive);
    syncNow();
    window.addEventListener("focus", syncNow);
    return () => {
      unsubscribe?.();
      window.removeEventListener("focus", syncNow);
    };
  }, []);

  // 切片 1：真倒计时。「主动」页签打开且 daemon 在线时，本地每秒自减一格
  // （不依赖网络），每 10s 向 `/api/pet/proactive/events` 校一次时 —— 既不会卡住，
  // 也不会出现大于当前档位的异常跳变。停用（`enabled === false`）时不再自减。
  useEffect(() => {
    if (!daemon || tab !== "proactive") {
      return;
    }
    syncProactiveLive();
    const ticker = window.setInterval(() => {
      setProactiveLive((current) =>
        current && current.enabled !== false && current.nextTriggerInSecs !== null
          ? { ...current, nextTriggerInSecs: Math.max(0, current.nextTriggerInSecs - 1) }
          : current,
      );
    }, 1000);
    const resync = window.setInterval(syncProactiveLive, 10000);
    return () => {
      window.clearInterval(ticker);
      window.clearInterval(resync);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [daemon, tab]);

  /**
   * 后台流式解压本地语音大包（gsv 目录）：`archivePath` 为空时后端自动选
   * `extensions/market/pet/gsv` 下扫到的完整 `.zip`。进度由下面的轮询回报。
   */
  const importVoiceZip = (archivePath?: string) => {
    if (!daemon) {
      return;
    }
    setVoiceImporting(true);
    setVoiceError("");
    const body = archivePath ? { archivePath } : {};
    void petPost<{ ok?: boolean; status?: VoiceStatus; error?: string }>(
      "/api/pet/voice/import-zip",
      body,
    )
      .then((res) => {
        if (!mounted.current) return;
        if (res.ok === false) {
          setVoiceImporting(false);
          setVoiceError(res.error || "解压本地压缩包失败");
          return;
        }
        if (res.status) setVoiceState(res.status);
      })
      .catch((err: Error) => {
        if (mounted.current) {
          setVoiceImporting(false);
          setVoiceError(err.message || "解压压缩包失败");
        }
      });
  };

  return {
    syncPetWindow,
    saveConfig,
    saveLoopState,
    snapshotTimer,
    pendingSnapshot,
    flushPetSnapshot,
    queuePetSnapshot,
    updateConfig,
    openPicker,
    applyPicked,
    commitProactive,
    commitProactiveCooldown,
    commitProactiveOverlay,
    commitPetEffort,
    demoProactiveOverlay,
    testProactive,
    importVoiceZip,
  };
}
