/**
 * 桌宠控制台动作域：语音、长期记忆、人格、参数、热键、动作与动作链。
 * 阶段 1 · 域 A · 切片 A1b：从 `PetConsole.tsx` 原样迁出。
 */

import { useEffect } from "react";

import {
  petGet,
  petPost,
  petBridge,
  voiceEngineId,
  FALLBACK_PARAMS,
  PARAMS_RETRY_DELAYS,
  comboOf,
} from "./types";
import type {
  PetHotkeyEntry,
  PetMotionEntry,
  PetChainEntry,
  PetPersonaOption,
  PetStateResponse,
  VoiceStatus,
  ParamRow,
  ParamAlias,
  PetConsoleProps,
} from "./types";
import { usePetConsoleState } from "./usePetConsoleState";
import { usePetConsoleConfig } from "./usePetConsoleConfig";

export function usePetConsoleActions(
  props: PetConsoleProps,
  core: ReturnType<typeof usePetConsoleState>,
  config: ReturnType<typeof usePetConsoleConfig>,
) {
  const {
    personas = [],
    onVoiceChange,
    onHotkeyResumeChange,
    onPersonaChange,
    onRunMotion,
    onRunChain,
    onHotkeysChange,
  } = props;
  const {
    windowActive, daemon, voiceDraft, voiceExtra, voiceRefAudioEdited, voiceState,
    setVoiceState, setResume, personaId, setPersonaId, daemonPersonas, setDaemonPersonas,
    petMemory, setPetMemory, petMemorySaving, setPetMemorySaving, setVoiceError, params,
    setParams, paramsReload, setParamsReload, modelScanTick, aliases, setAliases,
    setAliasEditing, paramQuery, onlyChanged, hotkeyRows, setHotkeyRows, recordingKey,
    setRecordingKey, playingMotion, setPlayingMotion, playingChain, setPlayingChain,
    setProgress, setDaemonMotions, setDaemonChains, chainLoops, setChainLoops, setMotionLoops,
    voiceImporting, setVoiceImporting, modelPath, chainList, activeMotion, activeChain,
    motionLoopsOn, chainLoopsOn, activeChainDurations, activeChainTotal,
    activeChainDurationKey, mounted, flash, reportFailure,
  } = core;
  const {
    saveLoopState, queuePetSnapshot,
  } = config;

  const commitVoice = () => {
    onVoiceChange?.(voiceDraft);
    if (!daemon) {
      flash("已保存语音设置");
      return;
    }
    petPost("/api/pet/voice", { ...voiceDraft, ...voiceExtraPayload() })
      .then(() => {
        if (mounted.current) {
          flash("已保存语音设置");
        }
      })
      .catch((error: Error) => reportFailure("保存语音设置", error));
  };

  /**
   * 切片 V1：空字符串的 `refAudio` 不能下发给后端——`voice_config_patch` 会把它
   * 当成有效值写进 `config/pet/voice.json`，把磁盘上已保存的参考音频清空。
   * 挂载已完整回填，只有非空（已保存或用户显式填写）时才下发该字段。
   */
  const voiceExtraPayload = () => {
    const payload: Record<string, unknown> = { ...voiceExtra };
    if (!String(voiceExtra.refAudio ?? "").trim() && !voiceRefAudioEdited.current) {
      delete payload.refAudio;
    }
    return payload;
  };

  const voiceService = (action: "start" | "stop" | "preview") => {
    if (!daemon) {
      const texts = { start: "已请求启动服务", stop: "已停止服务", preview: "正在试听" };
      flash(texts[action]);
      return;
    }
    petPost<{
      status?: VoiceStatus;
      message?: string;
      speak?: { ok?: boolean; error?: string };
    }>("/api/pet/voice/service", {
      action,
      ...voiceExtraPayload(),
    })
      .then((payload) => {
        if (!mounted.current) {
          return;
        }
        if (payload?.status) {
          setVoiceState(payload.status);
        }
        // 试听是真跑一遍合成：后端 `speak.ok === false` 必须原样报错，
        // 不能再显示「正在试听语音」把失败盖过去。
        const speak = payload?.speak;
        if (action === "preview" && speak && speak.ok === false) {
          flash(speak.error || payload.message || "试听失败", true);
          return;
        }
        const texts = { start: "已启动语音服务", stop: "已停止语音服务", preview: "正在试听" };
        flash(payload?.message || texts[action]);
      })
      .catch((error: Error) => reportFailure("语音服务操作", error));
  };


  // 解压期间每秒读一次状态：体积进度与收尾（成功 / 失败原因）都跟后端走。
  useEffect(() => {
    if (!voiceImporting || !daemon) {
      return;
    }
    const timer = window.setInterval(() => {
      petGet<PetStateResponse>("/api/pet/status")
        .then((payload) => {
          if (!mounted.current || !payload?.voiceStatus) return;
          const next = payload.voiceStatus;
          setVoiceState(next);
          if (next.extractRunning) return;
          window.clearInterval(timer);
          setVoiceImporting(false);
          if (next.extractError) {
            setVoiceError(next.extractError);
          } else if (next.assetsReady === false) {
            setVoiceError("解压已结束，但语音运行包仍未就绪");
          } else {
            flash("已解压并导入本地语音模型包");
          }
        })
        .catch(() => undefined);
    }, 1000);
    return () => window.clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [daemon, voiceImporting]);

  // 后台解压期间（可能是别处触发，界面没有 `voiceImporting` 记录）自动轮询：
  // `/api/pet/status` 的 `extractRunning` 落回 false 就停，顺带把 `assetsReady` /
  // `archiveReady` 刷到最新，好让「一键解压安装」卡片即时收起。
  useEffect(() => {
    if (!daemon) {
      return;
    }
    if (voiceState.extractRunning !== true && !voiceImporting) {
      return;
    }
    let stopped = false;
    const timer = window.setInterval(() => {
      petGet<PetStateResponse>("/api/pet/status")
        .then((payload) => {
          if (stopped || !mounted.current || !payload?.voiceStatus) {
            return;
          }
          const next = payload.voiceStatus;
          setVoiceState(next);
          if (next.extractRunning === true) {
            return;
          }
          stopped = true;
          window.clearInterval(timer);
          if (next.assetsReady === true) {
            flash("语音运行包已解压就绪");
          }
        })
        .catch(() => undefined);
    }, 1500);
    return () => {
      stopped = true;
      window.clearInterval(timer);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [daemon, voiceState.extractRunning, voiceImporting]);

  /**
   * The `pet` plugin manifest only declares `live2dcubismcore.min.js` (Live2D
   * JS core), NOT the external GPT-SoVITS / gsv.cpp runtime or `.gguf` weights.
   * Show the real directory and source links instead of re-downloading Live2D.
   */
  const copyVoiceModelDir = () => {
    const dir =
      voiceState.modelDir ||
      voiceState.assetDir ||
      (voiceEngineId(voiceExtra.engine) === "zipvoice"
        ? "extensions/market/pet/zipvoice"
        : "extensions/market/pet/gsv");
    void navigator.clipboard?.writeText(dir).then(
      () => flash("已复制模型目录路径"),
      () => flash(dir),
    );
  };

  /** 切片 W5：保存当前人格的长期记忆（`POST /api/pet/memory`）。 */
  const savePetMemory = () => {
    if (!personaId || petMemorySaving) {
      return;
    }
    setPetMemorySaving(true);
    petPost<{ ok?: boolean; error?: string }>("/api/pet/memory", {
      personaId,
      content: petMemory,
    })
      .then((payload) => {
        if (!mounted.current) {
          return;
        }
        if (payload?.ok === false) {
          flash(payload.error || "保存长期记忆失败", true);
          return;
        }
        flash("已保存桌宠长期记忆");
      })
      .catch((error: unknown) => {
        if (mounted.current) {
          flash(error instanceof Error ? error.message : "保存长期记忆失败", true);
        }
      })
      .finally(() => {
        if (mounted.current) {
          setPetMemorySaving(false);
        }
      });
  };

  /** 切片 W5：清空当前人格的长期记忆（写入空串，不影响对话记录）。 */
  const clearPetMemory = () => {
    if (!personaId || petMemorySaving) {
      return;
    }
    setPetMemorySaving(true);
    petPost<{ ok?: boolean; error?: string }>("/api/pet/memory", { personaId, content: "" })
      .then((payload) => {
        if (!mounted.current) {
          return;
        }
        if (payload?.ok === false) {
          flash(payload.error || "清空长期记忆失败", true);
          return;
        }
        setPetMemory("");
        flash("已清空桌宠长期记忆");
      })
      .catch((error: unknown) => {
        if (mounted.current) {
          flash(error instanceof Error ? error.message : "清空长期记忆失败", true);
        }
      })
      .finally(() => {
        if (mounted.current) {
          setPetMemorySaving(false);
        }
      });
  };

  const commitPersona = (id: string) => {
    setPersonaId(id);
    onPersonaChange?.(id);
    if (!daemon) {
      return;
    }
    petPost("/api/pet/persona", { activePetPersonaId: id })
      .then(() => {
        if (mounted.current) {
          flash(id ? "已切换桌宠人格" : "已改为跟随当前 AI 人格");
        }
      })
      .catch((error: Error) => reportFailure("切换桌宠人格", error));
  };

  const commitResume = (enabled: boolean) => {
    setResume(enabled);
    onHotkeyResumeChange?.(enabled);
    if (!daemon) {
      return;
    }
    petPost("/api/pet/persona", { startupHotkeyResume: enabled })
      .then(() => {
        if (mounted.current) {
          flash(enabled ? "已启用启动时恢复热键" : "已关闭启动时恢复热键");
        }
      })
      .catch((error: Error) => reportFailure("保存热键设置", error));
  };

  const mergedPersonas = daemonPersonas.length > 0 ? daemonPersonas : personas;
  /** 切片 W5：中枢里当前选中的桌宠人格（`personaId` 为空时可能为 null）。 */
  const activePersona = mergedPersonas.find((item) => item.id === personaId) ?? null;

  /**
   * Pet V4：桌宠人格独立存储（`config/pet/personas.json`），
   * 弹窗保存 / 删除之后由这里重新拉一遍权威列表。
   */
  const reloadPetPersonas = () => {
    petGet<{ personas?: PetPersonaOption[]; store?: { personas?: PetPersonaOption[] } }>(
      "/api/pet/personas",
    )
      .then((payload) => {
        const list = Array.isArray(payload?.personas)
          ? payload.personas
          : payload?.store?.personas ?? [];
        if (mounted.current) {
          setDaemonPersonas(list);
        }
      })
      .catch(() => undefined);
  };

  // Personas / param aliases: one best-effort read per route.
  useEffect(() => {
    if (!daemon) {
      return;
    }
    let cancelled = false;
    (async () => {
      const read = async <T,>(route: string): Promise<T | null> => {
        try {
          return await petGet<T>(route);
        } catch {
          return null;
        }
      };
      const aiPersonasRes = await read<{
        store?: { personas?: PetPersonaOption[]; presets?: PetPersonaOption[] };
        personas?: { personas?: PetPersonaOption[]; presets?: PetPersonaOption[] } | PetPersonaOption[];
      }>("/api/pet/personas");
      if (!cancelled && mounted.current && aiPersonasRes) {
        const list =
          aiPersonasRes.store?.personas ??
          aiPersonasRes.store?.presets ??
          (Array.isArray(aiPersonasRes.personas)
            ? aiPersonasRes.personas
            : aiPersonasRes.personas?.personas ?? aiPersonasRes.personas?.presets) ??
          [];
        if (Array.isArray(list) && list.length > 0) {
          setDaemonPersonas(list);
        }
      }
      const aliasPayload = await read<{ aliases?: Record<string, ParamAlias> }>(
        "/api/pet/param-aliases",
      );
      if (cancelled || !mounted.current) {
        return;
      }
      if (aliasPayload?.aliases && typeof aliasPayload.aliases === "object") {
        setAliases(aliasPayload.aliases);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [daemon]);

  // Debug params follow the selected model: no model → empty list, never stale
  // default sliders; a fresh import (path or scan tick) re-reads the params.
  //
  // 切片 P2：模型刚绑定时 daemon 可能还没扫完参数表，旧逻辑只试一次就永久停在
  // 「没有匹配的参数」。现在按 200 → 600 → 1500 → 3000ms 有限次延迟重试，
  // 一旦拿回数据立刻停；主进程广播 / 手动刷新按钮也会重置这条链。
  useEffect(() => {
    if (!modelPath) {
      setParams([]);
      return;
    }
    if (!daemon) {
      setParams(FALLBACK_PARAMS.map((param) => ({ ...param, def: param.value })));
      return;
    }
    let cancelled = false;
    let timer = 0;
    const attempt = (step: number) => {
      timer = window.setTimeout(() => {
        petGet<{ params?: Array<{ id?: string; name?: string; value?: number; def?: number }> }>(
          "/api/pet/params",
        )
          .then((paramPayload) => {
            if (cancelled || !mounted.current) {
              return;
            }
            if (Array.isArray(paramPayload?.params) && paramPayload.params.length > 0) {
              setParams(
                paramPayload.params.map((param, index) => {
                  const id = param.id ?? param.name ?? `param-${index}`;
                  const value = Number(param.value ?? 0);
                  return {
                    id,
                    name: param.name ?? id,
                    value,
                    def: Number(param.def ?? value),
                  };
                }),
              );
              return;
            }
            setParams([]);
            if (step + 1 < PARAMS_RETRY_DELAYS.length) {
              attempt(step + 1);
            }
          })
          .catch(() => {
            if (cancelled || !mounted.current) {
              return;
            }
            if (step + 1 < PARAMS_RETRY_DELAYS.length) {
              attempt(step + 1);
              return;
            }
            setParams(FALLBACK_PARAMS.map((param) => ({ ...param, def: param.value })));
          });
      }, PARAMS_RETRY_DELAYS[step]);
    };
    attempt(0);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [daemon, modelPath, modelScanTick, paramsReload]);

  // 切片 P2：主进程扫完参数表后的广播（`lunac:pet-params-ready`）→ 自动重拉。
  useEffect(() => {
    const reload = () => setParamsReload((tick) => tick + 1);
    const offBridge = petBridge()?.onPetParamsReady?.(reload);
    window.addEventListener("lunac:pet-params-ready", reload);
    return () => {
      if (typeof offBridge === "function") {
        offBridge();
      }
      window.removeEventListener("lunac:pet-params-ready", reload);
    };
  }, []);

  // Hotkeys / motions rescanned whenever the model path or import tick changes.
  useEffect(() => {
    if (!daemon) {
      return;
    }
    if (!modelPath) {
      setHotkeyRows([]);
      return;
    }
    let cancelled = false;
    const timer = window.setTimeout(() => {
      petGet<{ hotkeys?: PetHotkeyEntry[] }>("/api/pet/hotkeys")
        .then((payload) => {
          if (!cancelled && mounted.current) {
            setHotkeyRows(Array.isArray(payload?.hotkeys) ? payload.hotkeys : []);
          }
        })
        .catch(() => undefined);
    }, 200);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [daemon, modelPath, modelScanTick]);

  useEffect(() => {
    if (!daemon) {
      return;
    }
    if (!modelPath) {
      setDaemonMotions([]);
      return;
    }
    let cancelled = false;
    const timer = window.setTimeout(() => {
      // Batch 27：`/api/pet/motions` 回的是 `{ ok, files: [{ path, name }] }`
      // （`pet::motion_files_json`），不是 `{ motions: [...] }`。以前只读 `motions`
      // 字段，`Array.isArray(undefined)` 恒假，动作页永远停在「还没有动作」。
      petGet<{ motions?: PetMotionEntry[]; files?: Array<{ path?: string; name?: string }> }>(
        "/api/pet/motions",
      )
        .then((payload) => {
          if (cancelled || !mounted.current) {
            return;
          }
          if (Array.isArray(payload?.motions)) {
            setDaemonMotions(payload.motions);
            return;
          }
          if (Array.isArray(payload?.files)) {
            setDaemonMotions(
              payload.files
                .map((file) => ({
                  id: file.path ?? file.name ?? "",
                  name: file.name ?? file.path ?? "",
                }))
                .filter((entry) => entry.id.length > 0),
            );
          }
        })
        .catch(() => undefined);
    }, 200);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [daemon, modelPath, modelScanTick]);

  useEffect(() => {
    if (!daemon) {
      return;
    }
    let cancelled = false;
    petGet<{ chains?: PetChainEntry[] }>("/api/pet/chains")
      .then((payload) => {
        if (!cancelled && mounted.current && Array.isArray(payload?.chains)) {
          setDaemonChains(payload.chains);
        }
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [daemon]);

  const postParam = (row: ParamRow, value: number) => {
    setParams((current) =>
      current.map((item) => (item.id === row.id ? { ...item, value } : item)),
    );
    // 切片 1：参数改动同样进快照，隐藏 / 重启后不丢。
    queuePetSnapshot({ params: { [row.name]: value } });
    const bridge = petBridge();
    // 增量更新：只推这一个参数，不重挂模型。
    const incremental = bridge?.applyPetIncremental?.({
      kind: "setParam",
      payload: { [row.name]: value },
    });
    if (incremental) {
      incremental.catch(() => undefined);
    } else {
      bridge?.updatePetWindow?.({ params: { [row.name]: value } })?.catch(() => undefined);
    }
    if (!daemon) {
      return;
    }
    petPost("/api/pet/params", { id: row.id, name: row.name, value }).catch((error: Error) =>
      reportFailure("写入参数", error),
    );
  };

  const commitAlias = (row: ParamRow, patch: ParamAlias) => {
    const next = { ...aliases, [row.id]: { ...aliases[row.id], ...patch } };
    setAliases(next);
    setAliasEditing(null);
    if (!daemon) {
      return;
    }
    petPost("/api/pet/param-aliases", { id: row.id, ...patch }).catch(() => undefined);
  };

  const resetParam = (row: ParamRow) => {
    postParam(row, row.def);
    flash(`已恢复 ${row.name} 默认值`);
  };

  const resetAllParams = () => {
    params.forEach((row) => postParam(row, row.def));
    flash("已重置全部参数");
  };

  const persistHotkeys = (rows: PetHotkeyEntry[]) => {
    setHotkeyRows(rows);
    onHotkeysChange?.(rows);
    // 切片 1：热键表也进快照（daemon 侧会过滤派生字段，不会反过来覆盖磁盘那份）。
    queuePetSnapshot({ hotkeys: rows });
    const bridge = petBridge();
    const incremental = bridge?.applyPetIncremental?.({ kind: "updateHotkeys", payload: rows });
    if (incremental) {
      incremental.catch(() => undefined);
    }
    if (!daemon) {
      return;
    }
    petPost("/api/pet/hotkeys", { hotkeys: rows }).catch((error: Error) =>
      reportFailure("保存热键", error),
    );
  };

  const patchHotkey = (id: string, patch: Partial<PetHotkeyEntry>) => {
    persistHotkeys(hotkeyRows.map((row) => (row.id === id ? { ...row, ...patch } : row)));
  };

  const recordCombo = (id: string, event: React.KeyboardEvent<HTMLButtonElement>) => {
    if (recordingKey !== id) {
      return;
    }
    event.preventDefault();
    if (event.key === "Escape") {
      setRecordingKey(null);
      return;
    }
    const combo = comboOf(event);
    if (combo) {
      setRecordingKey(null);
      patchHotkey(id, { combo });
    }
  };

  const visibleParams = params.filter((row) => {
    if (onlyChanged && Math.abs(row.value - row.def) < 0.0001) {
      return false;
    }
    const query = paramQuery.trim().toLowerCase();
    if (!query) {
      return true;
    }
    const alias = aliases[row.id];
    return (
      row.name.toLowerCase().includes(query) ||
      (alias?.alias ?? "").toLowerCase().includes(query) ||
      (alias?.note ?? "").toLowerCase().includes(query)
    );
  });

  /**
   * Pet V4 切片 D：动作「循环」开关 —— 本地立刻翻转（UI 立刻响应），并同步
   * `daemonMotions` 里那条的 `loop` 字段。
   */
  const toggleMotionLoop = (motion: PetMotionEntry) => {
    const next = !motionLoopsOn(motion);
    setMotionLoops((current) => ({ ...current, [motion.id]: next }));
    setDaemonMotions((current) =>
      current.map((item) => (item.id === motion.id ? { ...item, loop: next } : item)),
    );
    // 正在播这条动作时，翻转循环要落盘：下次启动 / 打开桌宠据此自动续播。
    if (playingMotion === motion.id) {
      saveLoopState(next ? motion.id : null, null);
    }
    flash(`动作 ${motion.name} 循环已${next ? "开启" : "关闭"}`);
  };

  const runMotion = (motion: PetMotionEntry) => {
    if (playingMotion === motion.id) {
      setPlayingMotion(null);
      setProgress({ elapsed: 0, step: 0 });
      // 停止播放 ⇒ 清空 `pet-state.json` 里记着的循环动作 ID。
      saveLoopState(null, null);
      flash(`已停止动作 ${motion.name}`);
      return;
    }
    setPlayingMotion(motion.id);
    setProgress({ elapsed: 0, step: 0 });
    // 开循环才持久化 ID；播一次性的动作要把上一次的循环标记清掉。
    saveLoopState(motionLoopsOn(motion) ? motion.id : null, null);
    onRunMotion?.(motion.id);
    // B-PET-2: the console has no Live2D handle — tell the live display window
    // to play it (id falls back to the display name for daemon-sourced rows).
    petBridge()
      ?.dispatchPetMessage?.({ type: "play-motion", id: motion.id || motion.name })
      ?.catch(() => undefined);
    if (!daemon) {
      flash(`已播放动作 ${motion.name}`);
      return;
    }
    petPost("/api/pet/config", { motion: motion.id }).catch((error: Error) =>
      reportFailure("播放动作", error),
    );
  };

  // Batch 31：循环开关 —— 本地状态立刻翻转（UI 立刻响应），再把整张链表的
  // `loop` 字段落盘到 `/api/pet/chains`（daemon 写回 `lunac.pet.json` 的 `chains`）。
  const toggleChainLoop = (chain: PetChainEntry) => {
    const next = !chainLoopsOn(chain);
    setChainLoops((current) => ({ ...current, [chain.id]: next }));
    const nextChains = chainList.map((item) =>
      item.id === chain.id ? { ...item, loop: next } : { ...item, loop: Boolean(item.loop) },
    );
    setDaemonChains(nextChains);
    // Pet V4 切片 D：正在播这条链时，循环开关的翻转要落盘（下次启动自动续播）。
    if (playingChain === chain.id) {
      saveLoopState(null, next ? chain.id : null);
    }
    if (!daemon) {
      flash(`动作链 ${chain.name} 循环已${next ? "开启" : "关闭"}`);
      return;
    }
    petPost<{ ok?: boolean; error?: string }>("/api/pet/chains", { chains: nextChains })
      .then((answer) => {
        // daemon 在「模型为空或不存在」时也是 200 + `ok: false`，不能当成功。
        if (answer?.ok === false) {
          throw new Error(answer.error ?? "保存动作链失败");
        }
        flash(`动作链 ${chain.name} 循环已${next ? "开启" : "关闭"}`);
      })
      .catch((error: Error) => {
        setChainLoops((current) => {
          const reverted = { ...current };
          delete reverted[chain.id];
          return reverted;
        });
        setDaemonChains(chainList);
        // 落盘失败 ⇒ 把「循环播放中」的标记一起撤掉，别让下次启动去续播一条没存的链。
        if (playingChain === chain.id) {
          saveLoopState(null, null);
        }
        reportFailure("切换动作链循环", error);
      });
  };

  const runChain = (chain: PetChainEntry) => {
    if (playingChain === chain.id) {
      setPlayingChain(null);
      setProgress({ elapsed: 0, step: 0 });
      // 停止也要通知桌宠窗，否则显示窗那侧的链定时器还在跑下一步。
      petBridge()?.dispatchPetMessage?.({ type: "chains-stop" })?.catch(() => undefined);
      // 停止播放 ⇒ 清空 `pet-state.json` 里记着的循环动作链 ID。
      saveLoopState(null, null);
      flash(`已停止动作链 ${chain.name}`);
      return;
    }
    setPlayingChain(chain.id);
    setProgress({ elapsed: 0, step: 0 });
    // 开循环才持久化 ID；播一次性的链要把上一次的循环标记清掉。
    saveLoopState(null, chainLoopsOn(chain) ? chain.id : null);
    onRunChain?.(chain.id);
    petBridge()
      ?.dispatchPetMessage?.({ type: "play-chain", id: chain.id || chain.name })
      ?.catch(() => undefined);
    if (!daemon) {
      flash(`已播放动作链 ${chain.name}`);
      return;
    }
    petPost("/api/pet/config", { chain: chain.id }).catch((error: Error) =>
      reportFailure("播放动作链", error),
    );
  };

  // Playback tick: drives both progress bars while something is running.
  useEffect(() => {
    if (!windowActive || (!playingMotion && !playingChain)) {
      return;
    }
    const total = playingMotion ? (activeMotion?.duration ?? 4) : activeChainTotal;
    // 动作链：每步按真实时长累加定位步骤（1-based），不再把总时长硬编码 4 秒。
    const cumulative: number[] = [];
    let acc = 0;
    for (const duration of activeChainDurations) {
      acc += duration;
      cumulative.push(acc);
    }
    const stepCount = activeChainDurations.length;
    const chainIsLooping = playingChain
      ? (chainLoops[playingChain] ?? Boolean(activeChain?.loop))
      : false;
    let elapsed = 0;
    const timer = window.setInterval(() => {
      elapsed += 0.2;
      if (playingMotion) {
        if (total > 0 && elapsed >= total) {
          elapsed = 0;
        }
        setProgress({ elapsed, step: 0 });
        return;
      }
      if (total > 0 && elapsed >= total) {
        elapsed = 0;
        if (!chainIsLooping) {
          // 播完（未开循环）：停掉并复位，而不是把 elapsed 永远卡在 4 秒外。
          window.clearInterval(timer);
          setProgress({ elapsed: 0, step: 0 });
          setPlayingChain(null);
          return;
        }
        setProgress({ elapsed: 0, step: 1 });
        return;
      }
      let step = stepCount;
      for (let i = 0; i < cumulative.length; i += 1) {
        if (elapsed < cumulative[i]) {
          step = i + 1;
          break;
        }
      }
      setProgress({ elapsed, step });
    }, 200);
    return () => window.clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [
    windowActive,
    playingMotion,
    playingChain,
    activeMotion?.duration,
    activeChainTotal,
    activeChainDurationKey,
    chainLoops,
    activeChain?.loop,
  ]);

  return {
    commitVoice,
    voiceExtraPayload,
    voiceService,
    copyVoiceModelDir,
    savePetMemory,
    clearPetMemory,
    commitPersona,
    commitResume,
    mergedPersonas,
    activePersona,
    reloadPetPersonas,
    postParam,
    commitAlias,
    resetParam,
    resetAllParams,
    persistHotkeys,
    patchHotkey,
    recordCombo,
    visibleParams,
    toggleMotionLoop,
    runMotion,
    toggleChainLoop,
    runChain,
  };
}
