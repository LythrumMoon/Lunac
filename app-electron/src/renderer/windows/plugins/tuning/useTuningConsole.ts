/**
 * 调音台核心状态机：状态、副作用、频段编辑、预设与 EAPO 导入导出。
 * 纯结构拆分自 TuningWindow.tsx，行为与原实现保持一致。
 */

import { type ComponentType, useEffect, useMemo, useRef, useState } from "react";
import { normalizeTuningMeter, normalizeTuningState } from "../../../api/tuningClient";
import { useWindowActive } from "../../../hooks/useWindowActive";
import { FilePickerModal, type FilePickerModalProps } from "../../chat/FilePickerModal";
import {
  loadTuningFilePicker,
  readDismissedAlerts,
  resolveStudioApi,
  writeDismissedAlerts,
  type TuningSubTab,
} from "./adapter";
import { type TuningWindowProps } from "./contract";
import { DEFAULT_PRESET_ROWS, DEFAULT_TUNING, MAX_BANDS, METER_POLL_MS, bandsForState, clampDelay, clampFrequency, clampTuningDb, mergePresetRows, presetSnapshot, stateWithBands, type TuningChannelTarget } from "./model";
import { type TuningApi, type TuningFilter, type TuningMeter, type TuningPreset, type TuningProbe, type TuningResponse, type TuningState } from "./types";

export function useTuningConsole(
  props: TuningWindowProps,
  activeApi: TuningApi | null,
): TuningConsole {
  const {
    api,
    embedded = false,
    presets: initialPresets = [],
    probe: initialProbe = null,
    initialState = DEFAULT_TUNING,
    onApplyPreset,
    onChange,
    onClose,
    onCommit,
    onPickFrFile,
    onProbe,
    onSavePreset,
    studioApi,
  } = props;

  const windowActive = useWindowActive();
  const windowActiveRef = useRef(windowActive);
  windowActiveRef.current = windowActive;
  const [state, setState] = useState<TuningState>(initialState);
  const [presetRows, setPresetRows] = useState<TuningPreset[]>(() =>
    mergePresetRows([...DEFAULT_PRESET_ROWS, ...initialPresets]),
  );
  const [probe, setProbe] = useState<TuningProbe | null>(initialProbe);
  const [status, setStatus] = useState<"loading" | "online" | "offline">("loading");
  const [presetName, setPresetName] = useState("");
  const [channelTarget, setChannelTarget] = useState<TuningChannelTarget>("all");
  /** Node picked on the mini radar; kept in sync with `channelTarget`. */
  const [radarSpeakerId, setRadarSpeakerId] = useState<string | null>(null);
  const [openKind, setOpenKind] = useState<number | null>(null);
  const [graphOpen, setGraphOpen] = useState(false);
  const [effectsOpen, setEffectsOpen] = useState(false);
  const [backendResponse, setBackendResponse] = useState<TuningResponse | null>(null);
  const [backendRefresh, setBackendRefresh] = useState(0);
  const [localPresets, setLocalPresets] = useState<Record<string, TuningState>>({});
  const [meter, setMeter] = useState<TuningMeter | null>(null);
  const [eapoMode, setEapoMode] = useState<"import" | "export" | null>(null);
  const [eapoDraft, setEapoDraft] = useState("");
  const [eapoResult, setEapoResult] = useState("");
  const [eapoBusy, setEapoBusy] = useState(false);
  const [eapoError, setEapoError] = useState<string | null>(null);
  const [filePicker, setFilePicker] = useState<{
    FilePickerModal: ComponentType<FilePickerModalProps>;
  } | null>(null);
  const [subTab, setSubTab] = useState<TuningSubTab>("output");
  /** 已「不再提醒」的路由诊断签名：持久化在 localStorage，切页/重开都不再弹。 */
  const [dismissedAlerts, setDismissedAlerts] = useState<string[]>(() =>
    readDismissedAlerts(),
  );
  const [resetArmed, setResetArmed] = useState(false);
  const [spatialOpen, setSpatialOpen] = useState(false);
  const [dragBand, setDragBand] = useState<number | null>(null);
  const activeStudioApi = useMemo(
    () => resolveStudioApi(studioApi),
    [studioApi],
  );

  const stateRef = useRef(state);
  stateRef.current = state;
  const apiRef = useRef<TuningApi | null>(activeApi);
  apiRef.current = activeApi;
  const commitTimer = useRef<number | null>(null);
  const bandSeq = useRef(0);
  useEffect(() => {
    if (!activeApi) {
      setStatus("offline");
      return;
    }
    let cancelled = false;
    setStatus("loading");
    Promise.all([
      activeApi.getState(),
      activeApi.getPresets().catch(() => [] as TuningPreset[]),
      activeApi.getProbe().catch(() => null),
    ])
      .then(([loaded, presetList, probeInfo]) => {
        if (cancelled) {
          return;
        }
        stateRef.current = loaded;
        setState(loaded);
        setPresetRows(mergePresetRows([...DEFAULT_PRESET_ROWS, ...presetList]));
        if (probeInfo) {
          setProbe(probeInfo);
        }
        setStatus("online");
      })
      .catch(() => {
        if (!cancelled) {
          setStatus("offline");
        }
      });
    return () => {
      cancelled = true;
    };
  }, [activeApi]);

  useEffect(() => {
    if (activeApi) {
      return;
    }
    let cancelled = false;
    const result = onProbe?.();
    if (result && typeof result === "object" && "then" in result) {
      Promise.resolve(result)
        .then((value) => {
          if (!cancelled && value) {
            setProbe(value);
          }
        })
        .catch(() => {});
    } else if (result) {
      setProbe(result);
    }
    return () => {
      cancelled = true;
    };
  }, [activeApi, onProbe]);
  useEffect(
    () => () => {
      if (commitTimer.current !== null) {
        window.clearTimeout(commitTimer.current);
      }
    },
    [],
  );
  useEffect(() => {
    if (!graphOpen || filePicker) {
      return;
    }
    let cancelled = false;
    loadTuningFilePicker()
      .then((chunk) => {
        if (!cancelled) {
          setFilePicker({ FilePickerModal: chunk.FilePickerModal });
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [graphOpen, filePicker]);
  useEffect(() => {
    if (!graphOpen || !activeApi) {
      return;
    }
    let cancelled = false;
    activeApi
      .getResponse()
      .then((response) => {
        if (!cancelled) {
          setBackendResponse(response);
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [graphOpen, activeApi, backendRefresh]);
  const meterPolling = Boolean(state.enabled && activeApi?.getMeter);

  useEffect(() => {
    const client = activeApi;
    const readMeter = client?.getMeter;
    if (!meterPolling || !client || !readMeter || !windowActive) {
      return;
    }
    let cancelled = false;
    const tick = () => {
      // 窗口隐藏 / 最小化时电平表没人看：不建定时器、不发请求。
      if (!windowActiveRef.current) {
        return;
      }
      readMeter.call(client)
        .then((next) => {
          if (!cancelled) {
            setMeter(normalizeTuningMeter(next));
          }
        })
        .catch(() => {});
    };
    tick();
    const timer = window.setInterval(tick, METER_POLL_MS);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [meterPolling, activeApi, windowActive]);
  const flushCommit = (next: TuningState) => {
    const client = apiRef.current;
    if (!client) {
      return;
    }
    client
      .commitState(next)
      .then(() => {
        setStatus("online");
        setBackendRefresh((value) => value + 1);
      })
      .catch(() => setStatus("offline"));
  };

  const applyState = (next: TuningState, immediate = false) => {
    stateRef.current = next;
    setState(next);
    onChange?.(next);
    onCommit?.(next);
    if (commitTimer.current !== null) {
      window.clearTimeout(commitTimer.current);
      commitTimer.current = null;
    }
    if (immediate) {
      flushCommit(next);
      return;
    }
    const snapshot = next;
    commitTimer.current = window.setTimeout(() => {
      commitTimer.current = null;
      flushCommit(snapshot);
    }, 180);
  };

  const targetBands = bandsForState(state, channelTarget);

  const setBand = (index: number, patch: Partial<TuningFilter>) => {
    const current = stateRef.current;
    const bands = bandsForState(current, channelTarget);
    const safe = { ...patch };
    if (safe.freqHz !== undefined) {
      safe.freqHz = clampFrequency(safe.freqHz);
    }
    if (safe.gainDb !== undefined) {
      safe.gainDb = clampTuningDb(safe.gainDb);
    }
    if (safe.q !== undefined) {
      safe.q = Number.isFinite(safe.q) && safe.q > 0 ? safe.q : 0.707;
    }
    const next = bands.map((band, bandIndex) =>
      bandIndex === index ? { ...band, ...safe } : band,
    );
    applyState({
      ...stateWithBands(current, channelTarget, next),
      preset: "custom",
    });
  };

  const addBand = () => {
    const current = stateRef.current;
    const bands = bandsForState(current, channelTarget);
    if (bands.length >= MAX_BANDS) {
      return;
    }
    bandSeq.current += 1;
    const next = [
      ...bands,
      {
        id: `band-custom-${Date.now()}-${bandSeq.current}`,
        kind: "peaking",
        freqHz: 1_000,
        gainDb: 0,
        q: 1,
        on: true,
      },
    ];
    applyState(
      {
        ...stateWithBands(current, channelTarget, next),
        preset: "custom",
      },
      true,
    );
  };

  const removeBand = () => {
    const current = stateRef.current;
    const bands = bandsForState(current, channelTarget);
    if (bands.length <= 1) {
      return;
    }
    applyState(
      {
        ...stateWithBands(current, channelTarget, bands.slice(0, -1)),
        preset: "custom",
      },
      true,
    );
  };

  /** 拖拽排序：把 `from` 段移动到 `to` 位置（频段顺序即落盘顺序）。 */
  const moveBand = (from: number, to: number) => {
    const current = stateRef.current;
    const bands = bandsForState(current, channelTarget);
    if (from === to || from < 0 || to < 0 || from >= bands.length || to >= bands.length) {
      return;
    }
    const next = [...bands];
    const moved = next[from];
    if (!moved) {
      return;
    }
    next.splice(from, 1);
    next.splice(to, 0, moved);
    applyState(
      { ...stateWithBands(current, channelTarget, next), preset: "custom" },
      true,
    );
  };

  useEffect(() => {
    if (!resetArmed) {
      return;
    }
    const timer = window.setTimeout(() => setResetArmed(false), 3_200);
    return () => window.clearTimeout(timer);
  }, [resetArmed]);

  /** 恢复默认：二次确认，避免手滑把整条链清空。 */
  const handleResetClick = () => {
    if (!resetArmed) {
      setResetArmed(true);
      return;
    }
    setResetArmed(false);
    resetConsole();
  };

  const applyMaster = (patch: Partial<TuningState>) => {
    applyState({ ...stateRef.current, ...patch, preset: "custom" });
  };

  const toggleDsp = () => {
    const next = { ...stateRef.current, enabled: !stateRef.current.enabled };
    stateRef.current = next;
    setState(next);
    onChange?.(next);
    onCommit?.(next);
    const client = apiRef.current;
    if (!client) {
      return;
    }
    client
      .setEnabled(next.enabled)
      .then((saved) => {
        stateRef.current = saved;
        setState(saved);
        setStatus("online");
      })
      .catch(() => setStatus("offline"));
  };

  const resetConsole = () => {
    const client = apiRef.current;
    if (client) {
      client
        .reset()
        .then((saved) => {
          stateRef.current = saved;
          setState(saved);
          onCommit?.(saved);
          setStatus("online");
          setBackendRefresh((value) => value + 1);
        })
        .catch(() => setStatus("offline"));
      return;
    }
    applyState({ ...DEFAULT_TUNING, enabled: stateRef.current.enabled }, true);
  };

  const nudgeAll = (delta: number) => {
    const current = stateRef.current;
    const bands = bandsForState(current, channelTarget).map((band) => ({
      ...band,
      gainDb: clampTuningDb(band.gainDb + delta),
    }));
    applyState(
      {
        ...stateWithBands(current, channelTarget, bands),
        preset: "custom",
      },
      true,
    );
  };

  const refreshPresets = () => {
    const client = apiRef.current;
    if (!client) {
      return;
    }
    client
      .getPresets()
      .then((rows) => setPresetRows(mergePresetRows([...DEFAULT_PRESET_ROWS, ...rows])))
      .catch(() => {});
  };

  const applyPreset = (id: string, builtin: boolean) => {
    onApplyPreset?.(id);
    const client = apiRef.current;
    if (client) {
      client
        .applyPreset(id)
        .then((saved) => {
          stateRef.current = saved;
          setState(saved);
          onCommit?.(saved);
          setStatus("online");
          setBackendRefresh((value) => value + 1);
        })
        .catch(() => setStatus("offline"));
      return;
    }
    const offline =
      (builtin ? presetSnapshot(id, stateRef.current.enabled) : null) ??
      localPresets[id] ??
      null;
    if (offline) {
      const next = { ...offline, enabled: stateRef.current.enabled };
      applyState(next, true);
    } else {
      applyState({ ...stateRef.current, preset: id }, true);
    }
  };

  const savePreset = () => {
    const name = presetName.trim();
    if (!name) {
      return;
    }
    onSavePreset?.(name);
    setPresetName("");
    const client = apiRef.current;
    if (client) {
      client
        .savePreset(name, true)
        .then((saved) => {
          stateRef.current = saved;
          setState(saved);
          refreshPresets();
          setStatus("online");
        })
        .catch(() => setStatus("offline"));
      return;
    }
    setLocalPresets((current) => ({
      ...current,
      [name]: { ...stateRef.current, preset: name },
    }));
    setPresetRows((current) =>
      mergePresetRows([...current, { id: name, name, builtin: false }]),
    );
    applyState({ ...stateRef.current, preset: name }, true);
  };

  const deletePreset = (id: string) => {
    const client = apiRef.current;
    if (client) {
      client
        .deletePreset(id)
        .then((saved) => {
          stateRef.current = saved;
          setState(saved);
          refreshPresets();
          setStatus("online");
        })
        .catch(() => setStatus("offline"));
      return;
    }
    setLocalPresets((current) => {
      const next = { ...current };
      delete next[id];
      return next;
    });
    setPresetRows((current) => current.filter((row) => row.id !== id));
    if (stateRef.current.preset === id) {
      applyState({ ...stateRef.current, preset: "custom" }, true);
    }
  };

  /** 覆盖保存当前自定义预设：把面板上的整条链写回同名预设。 */
  const overwritePreset = (id: string) => {
    const row = presetRows.find((entry) => (entry.id ?? entry.name) === id);
    const name = row?.name ?? id;
    const client = apiRef.current;
    if (client) {
      client
        .savePreset(name, true)
        .then((saved) => {
          stateRef.current = saved;
          setState(saved);
          refreshPresets();
          setStatus("online");
        })
        .catch(() => setStatus("offline"));
      return;
    }
    setLocalPresets((current) => ({
      ...current,
      [id]: { ...stateRef.current, preset: id },
    }));
    applyState({ ...stateRef.current, preset: id }, true);
  };

  const changeDelay = (value: number, commit = false) => {
    const next = {
      ...stateRef.current,
      delayMs: clampDelay(value),
      preset: "custom",
    };
    applyState(next, commit);
  };

  const changeConvolution = (value: string | null, commit = false) => {
    const next = {
      ...stateRef.current,
      convolution: value && value.trim() ? value.trim() : null,
      preset: "custom",
    };
    applyState(next, commit);
  };

  const toggleCopy = (from: number, to: number) => {
    const current = stateRef.current;
    const exists = current.channelCopy.some(
      (entry) => entry.from === from && entry.to === to,
    );
    const channelCopy = exists
      ? current.channelCopy.filter((entry) => !(entry.from === from && entry.to === to))
      : [...current.channelCopy, { from, to }];
    applyState({ ...current, channelCopy, preset: "custom" }, true);
  };

  const changePhase2 = (patch: Partial<TuningState>, commit = false) => {
    applyState({ ...stateRef.current, ...patch, preset: "custom" }, commit);
  };

  const toggleAutoPreamp = () => {
    changePhase2({ autoPreamp: !stateRef.current.autoPreamp }, true);
  };

  const openEapo = (mode: "import" | "export") => {
    setEapoError(null);
    setEapoMode(mode);
    if (mode === "import") {
      setEapoDraft("");
      setEapoResult("");
      return;
    }
    setEapoResult("");
    const client = apiRef.current;
    if (!client?.exportEapo) {
      setEapoError("当前引擎未提供 EAPO 导出");
      return;
    }
    client
      .exportEapo()
      .then((text) => setEapoResult(text))
      .catch(() => setEapoError("导出失败"));
  };

  const applyEapoImport = () => {
    const client = apiRef.current;
    const text = eapoDraft.trim();
    if (!client?.importEapo || !text) {
      return;
    }
    setEapoBusy(true);
    setEapoError(null);
    client
      .importEapo(text)
      .then((result) => {
        const saved = normalizeTuningState({
          ...result.state,
          enabled: stateRef.current.enabled,
        });
        stateRef.current = saved;
        setState(saved);
        onChange?.(saved);
        onCommit?.(saved);
        if (result.response) {
          setBackendResponse(result.response);
        }
        setBackendRefresh((value) => value + 1);
        setStatus("online");
        setEapoMode(null);
        setEapoDraft("");
      })
      .catch(() => setEapoError("导入失败，请检查 EAPO 文本格式"))
      .finally(() => setEapoBusy(false));
  };

  const toggleBand = (index: number) => {
    setBand(index, { on: !targetBands[index]?.on });
  };

  /** 「不再提醒」：写进 localStorage 并立刻从诊断中心与顶栏圆点里消失。 */
  const dismissAlert = (signature: string) => {
    if (dismissedAlerts.includes(signature)) {
      return;
    }
    const next = [...dismissedAlerts, signature];
    setDismissedAlerts(next);
    writeDismissedAlerts(next);
  };

  /** 「恢复已忽略提醒」：清空持久化列表，提醒重新回到诊断中心。 */
  const restoreDismissedAlerts = () => {
    setDismissedAlerts([]);
    writeDismissedAlerts([]);
  };

  return {
    activeStudioApi,
    addBand,
    api,
    applyEapoImport,
    applyMaster,
    applyPreset,
    backendResponse,
    changeConvolution,
    changeDelay,
    changePhase2,
    channelTarget,
    deletePreset,
    dismissedAlerts,
    dismissAlert,
    dragBand,
    eapoBusy,
    eapoDraft,
    eapoError,
    eapoMode,
    eapoResult,
    effectsOpen,
    embedded,
    filePicker,
    flushCommit,
    graphOpen,
    handleResetClick,
    meter,
    moveBand,
    nudgeAll,
    onChange,
    onClose,
    onCommit,
    onPickFrFile,
    openEapo,
    openKind,
    overwritePreset,
    presetName,
    presetRows,
    probe,
    radarSpeakerId,
    removeBand,
    resetArmed,
    restoreDismissedAlerts,
    savePreset,
    setBand,
    setChannelTarget,
    setDragBand,
    setEapoDraft,
    setEapoError,
    setEapoMode,
    setEffectsOpen,
    setGraphOpen,
    setOpenKind,
    setPresetName,
    setRadarSpeakerId,
    setSpatialOpen,
    setStatus,
    setSubTab,
    spatialOpen,
    state,
    stateRef,
    status,
    subTab,
    targetBands,
    toggleAutoPreamp,
    toggleBand,
    toggleCopy,
    toggleDsp,
    windowActiveRef,
  };
}

export type TuningConsole = ReturnType<typeof useTuningConsole>;
