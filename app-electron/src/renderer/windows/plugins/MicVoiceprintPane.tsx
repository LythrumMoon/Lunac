/**
 * A2 microphone chain + A3 owner-voiceprint isolation pane.
 *
 * The channel-conflict banner is the hard safety requirement from the roadmap:
 * the mic chain and the global output must never share one VB-Cable, so the
 * banner offers a one-click "pause global output" and the 2nd-cable hint.
 *
 * Enrollment lives in its own dialog with the 3 fixed sentences, a live input
 * level bar, a 0 -> 10 s net-speech progress bar and the quality score.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import {
  audioStudioApi,
  VOICEPRINT_FALLBACK_PROMPT,
  type DenoiseLevel,
  type MicDevice,
  type MicStatus,
  type VoiceprintMode,
  type VoiceprintPrompt,
  type VoiceprintStatus,
} from "../../api/audioStudioClient";
import { daemonGetJson } from "../../api/daemonBridge";
import {
  GAME_VOICE_MODES,
  MIXER_MASTER_MAX,
  MIXER_MASTER_MIN,
  normalizeGameVoiceMode,
  type GameVoiceMode,
} from "./tuning/types";

import "../../styles/audioStudio.shared.css";
import "../../styles/audioStudio.voiceprint.css";

export interface MicVoiceprintPaneProps {
  /** Injectable for tests; defaults to the real daemon adapter. */
  api?: typeof audioStudioApi;
  /**
   * Optional: pauses the global output when a single virtual cable is shared.
   * Omitted in standalone previews, where the button is hidden.
   */
  onPauseGlobalOutput?: () => void | Promise<void>;
  /** Live status pushed by the parent (polling stays outside this pane). */
  micStatus?: MicStatus;
  voiceprintStatus?: VoiceprintStatus;
  /** 父级托管的游戏语音混音模式（左右两块 UI 保持同步）；省略时自己读。 */
  gameVoiceMode?: GameVoiceMode;
  /** 切换模式后回调父级，让右侧音源合成器跟着变。 */
  onGameVoiceModeChange?: (mode: GameVoiceMode) => void;
  /**
   * 防开麦降音质（父级托管的全局路由开关）：关掉 Windows 通信自动压低其它音量。
   * 省略时该开关不渲染，保持独立预览向后兼容。
   */
  antiDucking?: boolean;
  onToggleAntiDucking?: () => void;
  /** Poll interval for the mic / voiceprint status, `0` disables polling. */
  pollIntervalMs?: number;
}

const DENOISE_OPTIONS: ReadonlyArray<{ value: DenoiseLevel; label: string }> = [
  { value: "off", label: "关闭" },
  { value: "rnnoise", label: "轻量降噪" },
  { value: "deepfilter", label: "深度降噪" },
];

const VOICEPRINT_MODE_OPTIONS: ReadonlyArray<{ value: VoiceprintMode; label: string }> = [
  { value: "gate", label: "声纹门控" },
  { value: "tse", label: "重叠人声分离" },
];

const EMPTY_MIC_STATUS: MicStatus = {
  enabled: false,
  running: false,
  inputDevice: null,
  virtualOutputDevice: null,
  denoiseLevel: "off",
  noiseGateDb: -45,
  gainDb: 0,
  channelConflict: false,
  conflictReason: null,
  inputLevelDb: -96,
  latencyMs: 0,
  underrunCount: 0,
  inputDevices: [],
  virtualOutputs: [],
};

const EMPTY_VOICEPRINT_STATUS: VoiceprintStatus = {
  enrolled: false,
  enabled: false,
  mode: "gate",
  threshold: 0.65,
  qualityScore: 0,
  snrDb: 0,
  netSpeechSecs: 0,
  similarity: 0,
  gateOpen: false,
  enrolling: false,
  enrollProgressSecs: 0,
  enrollLevelDb: -96,
  monitorIsolation: false,
};

/**
 * Live `mic_pipeline` telemetry the typed adapter drops on the floor: the
 * output-side level and whether an independent virtual cable is still free.
 * Read straight off `/api/tuning/mic/status` (the same route `getMicStatus`
 * hits) so the meters track the real pipeline instead of a frozen snapshot.
 */
interface MicTelemetry {
  outputLevelDb: number;
  virtualOutputAvailable: boolean | null;
  virtualOutputHint: string | null;
  excludedVirtualOutputs: readonly string[];
}

const EMPTY_TELEMETRY: MicTelemetry = {
  outputLevelDb: -96,
  virtualOutputAvailable: null,
  virtualOutputHint: null,
  excludedVirtualOutputs: [],
};

/** `CABLE In 16ch` is the endpoint the global output owns: never offer it here. */
const GLOBAL_OCCUPIED_CABLE = "cable in 16ch";

function readRecord(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" ? (value as Record<string, unknown>) : null;
}

function readTelemetry(raw: unknown): MicTelemetry {
  const source = readRecord(raw);
  if (!source) {
    return EMPTY_TELEMETRY;
  }
  const level = source.outputLevelDb ?? source.output_level_db;
  const available = source.virtualOutputAvailable ?? source.virtual_output_available;
  const hint = source.virtualOutputHint ?? source.virtual_output_hint;
  const excluded = source.excludedVirtualOutputs ?? source.excluded_virtual_outputs;
  return {
    outputLevelDb: typeof level === "number" && Number.isFinite(level) ? level : -96,
    virtualOutputAvailable: typeof available === "boolean" ? available : null,
    virtualOutputHint: typeof hint === "string" && hint.trim() ? hint.trim() : null,
    excludedVirtualOutputs: Array.isArray(excluded)
      ? excluded.filter((item): item is string => typeof item === "string")
      : [],
  };
}

/** `POST /api/tuning/mic/config` 里还没进 `MicStatus` 的两个混音字段。 */
type MicConfigPatch = Partial<MicStatus> & {
  gameVoiceMode?: GameVoiceMode;
  mixerMasterVolume?: number;
};

/** 从 daemon 的 `/api/tuning/mic/status` 原包里读出混音模式与总音量。 */
function readGameVoiceConfig(raw: unknown): { mode?: GameVoiceMode; volume?: number } {
  const root = readRecord(raw);
  if (!root) {
    return {};
  }
  const source = readRecord(root.status) ?? readRecord(root.mic) ?? root;
  const modeRaw = source.gameVoiceMode ?? source.game_voice_mode;
  const volumeRaw = source.mixerMasterVolume ?? source.mixer_master_volume;
  const next: { mode?: GameVoiceMode; volume?: number } = {};
  if (typeof modeRaw === "string" && modeRaw.trim()) {
    next.mode = normalizeGameVoiceMode(modeRaw);
  }
  const volume =
    typeof volumeRaw === "number"
      ? volumeRaw
      : typeof volumeRaw === "string" && volumeRaw.trim() !== ""
        ? Number(volumeRaw)
        : Number.NaN;
  if (Number.isFinite(volume)) {
    // daemon 以 0.0-1.5 的比例存 `mixerMasterVolume`，界面统一用 0-150%。
    next.volume = Math.max(
      MIXER_MASTER_MIN,
      Math.min(MIXER_MASTER_MAX, Math.round(volume * 100)),
    );
  }
  return next;
}

/** True when the global output already owns this virtual cable endpoint. */
function occupiedByGlobalOutput(device: MicDevice, excluded: readonly string[]): boolean {
  const keys = [device.id, device.name]
    .map((item) => item.trim().toLowerCase())
    .filter((item) => item.length > 0);
  if (keys.some((key) => key.includes(GLOBAL_OCCUPIED_CABLE))) {
    return true;
  }
  return excluded.some((item) => {
    const key = item.trim().toLowerCase();
    return key.length > 0 && keys.some((own) => own === key || own.includes(key));
  });
}

/** Map a dB level in [-60, 0] onto 0..100 for the level bars. */
function levelPercent(db: number): number {
  if (!Number.isFinite(db)) {
    return 0;
  }
  return Math.max(0, Math.min(100, ((db + 60) / 60) * 100));
}

function formatDb(db: number): string {
  return Number.isFinite(db) ? `${db.toFixed(1)} dB` : "--";
}

function deviceLabel(device: MicDevice | null, fallback: string): string {
  return device ? device.name : fallback;
}

/**
 * Custom dropdown (the WebView2 transparent window does not paint a native
 * `<select>` popup). The list stays in flow below the trigger so it never
 * introduces a second scroll container.
 */
function DeviceMenu({
  label,
  value,
  options,
  emptyLabel,
  disabled,
  onSelect,
}: {
  label: string;
  value: string | null;
  options: readonly MicDevice[];
  emptyLabel: string;
  disabled?: boolean;
  onSelect: (id: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const selected = options.find((item) => item.id === value) ?? null;
  const summary = deviceLabel(selected, value ?? emptyLabel);

  return (
    <div className="lunac-audio-studio__field">
      <span className="lunac-audio-studio__field-label">{label}</span>
      <div className="lunac-audio-studio__menu" data-open={open}>
        <button
          type="button"
          className="lunac-audio-studio__menu-trigger"
          aria-haspopup="listbox"
          aria-expanded={open}
          aria-label={`${label}：${summary}`}
          disabled={disabled || options.length === 0}
          onClick={() => setOpen((current) => !current)}
        >
          <span className="lunac-audio-studio__menu-value">{summary}</span>
          <svg
            className="lunac-audio-studio__menu-caret"
            viewBox="0 0 12 12"
            aria-hidden="true"
            focusable="false"
          >
            <path d="M2.5 4.5 L6 8 L9.5 4.5" />
          </svg>
        </button>
        {open ? (
          <div className="lunac-audio-studio__menu-list" role="listbox" aria-label={label}>
            {options.map((option) => (
              <button
                key={option.id}
                type="button"
                role="option"
                aria-selected={option.id === value}
                className="lunac-audio-studio__menu-option"
                data-active={option.id === value}
                onClick={() => {
                  setOpen(false);
                  onSelect(option.id);
                }}
              >
                <span className="lunac-audio-studio__menu-option-name">{option.name}</span>
                {option.isDefault ? (
                  <span className="lunac-audio-studio__menu-option-tag">默认设备</span>
                ) : null}
              </button>
            ))}
          </div>
        ) : null}
      </div>
    </div>
  );
}

export function MicVoiceprintPane({
  api = audioStudioApi,
  onPauseGlobalOutput,
  micStatus: micStatusProp,
  voiceprintStatus: voiceprintStatusProp,
  gameVoiceMode: gameVoiceModeProp,
  onGameVoiceModeChange,
  antiDucking,
  onToggleAntiDucking,
  pollIntervalMs = 500,
}: MicVoiceprintPaneProps) {
  const [micStatus, setMicStatus] = useState<MicStatus>(micStatusProp ?? EMPTY_MIC_STATUS);
  const [voiceprint, setVoiceprint] = useState<VoiceprintStatus>(
    voiceprintStatusProp ?? EMPTY_VOICEPRINT_STATUS,
  );
  const [prompt, setPrompt] = useState<VoiceprintPrompt>(VOICEPRINT_FALLBACK_PROMPT);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [paused, setPaused] = useState(false);
  const [enrollOpen, setEnrollOpen] = useState(false);
  const [telemetry, setTelemetry] = useState<MicTelemetry>(EMPTY_TELEMETRY);
  const [gameVoice, setGameVoice] = useState<{ mode: GameVoiceMode; volume: number }>({
    mode: gameVoiceModeProp ?? "isolated",
    // daemon 默认 `mixerMasterVolume = 0.8`，这里先在 80% 等着水合。
    volume: 80,
  });
  const gameVoiceModeRef = useRef<GameVoiceMode>(gameVoice.mode);
  gameVoiceModeRef.current = gameVoice.mode;
  const gameVoiceNotifyRef = useRef(onGameVoiceModeChange);
  gameVoiceNotifyRef.current = onGameVoiceModeChange;
  /**
   * 防止 500ms 轮询的旧 `GET` 回包把用户刚切好的输入设备 / 滑块覆盖回旧值：
   * 每次发起 `POST` 自增代次并记 `inFlightPatchesRef > 0`，轮询只接受同代次且无在途写时的回包。
   */
  const patchSeqRef = useRef(0);
  const inFlightPatchesRef = useRef(0);
  const micActiveRef = useRef(false);
  micActiveRef.current = Boolean(micStatus.enabled || voiceprint.enrolling);

  useEffect(() => {
    if (gameVoiceModeProp) {
      setGameVoice((current) =>
        current.mode === gameVoiceModeProp ? current : { ...current, mode: gameVoiceModeProp },
      );
    }
  }, [gameVoiceModeProp]);

  /** 把 daemon 回来的混音模式 / 总音量写回本地，并在模式变化时通知父级。 */
  const syncGameVoiceFromRaw = useCallback((raw: unknown) => {
    const next = readGameVoiceConfig(raw);
    setGameVoice((current) => {
      const mode = next.mode ?? current.mode;
      const volume = next.volume ?? current.volume;
      return mode === current.mode && volume === current.volume ? current : { mode, volume };
    });
    if (next.mode !== undefined && next.mode !== gameVoiceModeRef.current) {
      gameVoiceNotifyRef.current?.(next.mode);
    }
  }, []);

  // 父级已托管两份状态时不会进轮询，这里补一次混音模式的水合。
  useEffect(() => {
    if (!micStatusProp || !voiceprintStatusProp) {
      return;
    }
    let active = true;
    daemonGetJson<unknown>("/api/tuning/mic/status").then(
      (raw) => {
        if (active) {
          syncGameVoiceFromRaw(raw);
        }
      },
      () => undefined,
    );
    return () => {
      active = false;
    };
  }, [micStatusProp, voiceprintStatusProp, syncGameVoiceFromRaw]);

  useEffect(() => {
    if (micStatusProp) {
      setMicStatus(micStatusProp);
    }
  }, [micStatusProp]);

  useEffect(() => {
    if (micStatusProp) {
      return;
    }
    let active = true;
    api.getMicStatus().then(
      (next) => {
        if (active) {
          setMicStatus(next);
        }
      },
      () => undefined,
    );
    return () => {
      active = false;
    };
  }, [api, micStatusProp]);

  useEffect(() => {
    if (voiceprintStatusProp) {
      setVoiceprint(voiceprintStatusProp);
    }
  }, [voiceprintStatusProp]);

  useEffect(() => {
    let active = true;
    api
      .getVoiceprintPrompt()
      .then((result) => {
        if (active) {
          setPrompt(result);
        }
      })
      .catch(() => {
        /* The fallback sentences already match the backend spec. */
      });
    return () => {
      active = false;
    };
  }, [api]);

  useEffect(() => {
    if (pollIntervalMs <= 0 || typeof window === "undefined") {
      return;
    }
    // Only the panes rendered standalone (no pushed props) own the polling:
    // this is what keeps the two level meters and the latency readout live.
    if (micStatusProp && voiceprintStatusProp) {
      return;
    }
    let active = true;
    let timerId: number | null = null;
    let tickCount = 0;

    const scheduleNext = () => {
      if (!active) {
        return;
      }
      // 麦克风未启用且未在录入声纹时，自动把轮询拉长到 2000ms，大幅降低空闲 HTTP/重绘开销。
      const delay = micActiveRef.current ? pollIntervalMs : Math.max(pollIntervalMs, 2000);
      timerId = window.setTimeout(() => {
        timerId = null;
        tick();
      }, delay);
    };

    const tick = () => {
      if (!active) {
        return;
      }
      // 窗口最小化或切到后台时彻底暂停轮询与重绘，切回前台立刻恢复一次。
      if (typeof document !== "undefined" && document.hidden) {
        return;
      }
      if (inFlightPatchesRef.current > 0) {
        scheduleNext();
        return;
      }
      const snapshotSeq = patchSeqRef.current;
      const currentTick = tickCount++;
      const shouldPollVoiceprint =
        !voiceprintStatusProp && (currentTick === 0 || micActiveRef.current || currentTick % 3 === 0);

      if (!micStatusProp) {
        api.getMicStatus().then(
          (next) => {
            if (active && inFlightPatchesRef.current === 0 && patchSeqRef.current === snapshotSeq) {
              setMicStatus(next);
              const rawCandidate = next as unknown as Record<string, unknown>;
              if ("latencyMs" in rawCandidate || "xruns" in rawCandidate || "gameVoiceMode" in rawCandidate) {
                setTelemetry(readTelemetry(rawCandidate));
                syncGameVoiceFromRaw(rawCandidate);
              }
            }
          },
          () => undefined,
        );
      }
      if (shouldPollVoiceprint) {
        api.getVoiceprintStatus().then(
          (next) => {
            if (active && inFlightPatchesRef.current === 0 && patchSeqRef.current === snapshotSeq) {
              setVoiceprint(next);
            }
          },
          () => undefined,
        );
      }
      // 合并重复请求：仅首次水合、麦克风运行期或父级接管 micStatus 时才补充拉取原始遥测。
      if (currentTick === 0 || micStatusProp || (micActiveRef.current && currentTick % 2 === 0)) {
        daemonGetJson<unknown>("/api/tuning/mic/status").then(
          (raw) => {
            if (active && inFlightPatchesRef.current === 0 && patchSeqRef.current === snapshotSeq) {
              setTelemetry(readTelemetry(raw));
              syncGameVoiceFromRaw(raw);
            }
          },
          () => undefined,
        );
      }
      scheduleNext();
    };

    const onVisibilityChange = () => {
      if (!active || typeof document === "undefined") {
        return;
      }
      if (document.hidden) {
        if (timerId !== null) {
          window.clearTimeout(timerId);
          timerId = null;
        }
      } else {
        if (timerId !== null) {
          window.clearTimeout(timerId);
          timerId = null;
        }
        tick();
      }
    };

    tick();
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", onVisibilityChange);
    }
    return () => {
      active = false;
      if (timerId !== null) {
        window.clearTimeout(timerId);
        timerId = null;
      }
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisibilityChange);
      }
    };
  }, [api, micStatusProp, voiceprintStatusProp, pollIntervalMs, syncGameVoiceFromRaw]);

  const applyMicPatch = useCallback(
    async (patch: Partial<MicStatus>) => {
      patchSeqRef.current += 1;
      inFlightPatchesRef.current += 1;
      setMicStatus((current) => ({ ...current, ...patch }));
      setBusy(true);
      try {
        const next = await api.setMicConfig(patch);
        setMicStatus(next);
        setError(next.channelConflict && next.conflictReason ? next.conflictReason : null);
      } catch (err) {
        const detail = err instanceof Error && err.message.trim() ? err.message.trim() : "";
        setError(detail ? `保存麦克风设置失败：${detail}` : "保存麦克风设置失败，请稍后重试。");
      } finally {
        inFlightPatchesRef.current = Math.max(0, inFlightPatchesRef.current - 1);
        setBusy(false);
      }
    },
    [api],
  );

  const handleRefreshDevices = useCallback(async () => {
    setBusy(true);
    try {
      const next = await api.getMicStatus();
      setMicStatus(next);
      setError(null);
    } catch {
      setError("刷新音频设备列表失败，请确认守护进程在线。");
    } finally {
      setBusy(false);
    }
  }, [api]);

  /** 保存游戏语音混音模式 / 总音量（`POST /api/tuning/mic/config`）。 */
  const applyGameVoice = useCallback(
    async (patch: { gameVoiceMode?: GameVoiceMode; mixerMasterVolume?: number }) => {
      setGameVoice((current) => ({
        mode: patch.gameVoiceMode ?? current.mode,
        volume: patch.mixerMasterVolume ?? current.volume,
      }));
      setBusy(true);
      try {
        const body: MicConfigPatch = { ...patch };
        if (typeof patch.mixerMasterVolume === "number") {
          // 界面 0-150% → daemon 比例 0.0-1.5。
          body.mixerMasterVolume = patch.mixerMasterVolume / 100;
        }
        await api.setMicConfig(body);
        setError(null);
        if (patch.gameVoiceMode) {
          gameVoiceNotifyRef.current?.(patch.gameVoiceMode);
        }
      } catch {
        setError("保存游戏语音混音设置失败，请稍后重试。");
      } finally {
        setBusy(false);
      }
    },
    [api],
  );

  const applyVoiceprintPatch = useCallback(
    async (patch: { enabled?: boolean; mode?: VoiceprintMode; threshold?: number }) => {
      setVoiceprint((current) => ({ ...current, ...patch }));
      setBusy(true);
      try {
        setVoiceprint(await api.setVoiceprintConfig(patch));
        setError(null);
      } catch {
        setError("保存声纹隔离设置失败，请稍后重试。");
      } finally {
        setBusy(false);
      }
    },
    [api],
  );

  const handlePauseGlobal = useCallback(async () => {
    if (!onPauseGlobalOutput) {
      return;
    }
    setBusy(true);
    try {
      await onPauseGlobalOutput();
      setPaused(true);
      setError(null);
    } catch {
      setError("暂停全局输出没有成功，请手动在调音页关闭全局模式。");
    } finally {
      setBusy(false);
    }
  }, [onPauseGlobalOutput]);

  const handleDeleteVoiceprint = useCallback(async () => {
    setBusy(true);
    try {
      setVoiceprint(await api.deleteVoiceprint());
      setError(null);
    } catch {
      setError("清除声纹失败，请稍后重试。");
    } finally {
      setBusy(false);
    }
  }, [api]);

  const inputPercent = useMemo(() => levelPercent(micStatus.inputLevelDb), [micStatus.inputLevelDb]);
  const outputLevelDb = telemetry.outputLevelDb;
  const outputPercent = useMemo(() => levelPercent(outputLevelDb), [outputLevelDb]);
  const outputStyle = useMemo(() => ({ width: `${levelPercent(outputLevelDb)}%` }), [outputLevelDb]);
  const latencyLabel = micStatus.latencyMs > 0 ? `${micStatus.latencyMs.toFixed(0)} ms` : "--";
  // The global output owns `CABLE In 16ch`; offering it here would guarantee a
  // channel conflict, so it never reaches the dropdown.
  const virtualOptions = useMemo(
    () =>
      micStatus.virtualOutputs.filter(
        (device) => !occupiedByGlobalOutput(device, telemetry.excludedVirtualOutputs),
      ),
    [micStatus.virtualOutputs, telemetry.excludedVirtualOutputs],
  );
  const selectedVirtualOccupied = useMemo(() => {
    const selected = micStatus.virtualOutputDevice;
    if (!selected) {
      return false;
    }
    return micStatus.virtualOutputs.some(
      (device) =>
        device.id === selected && occupiedByGlobalOutput(device, telemetry.excludedVirtualOutputs),
    );
  }, [micStatus.virtualOutputDevice, micStatus.virtualOutputs, telemetry.excludedVirtualOutputs]);
  const virtualAvailable =
    telemetry.virtualOutputAvailable !== false && virtualOptions.length > 0 && !selectedVirtualOccupied;
  const localOnlyHint = selectedVirtualOccupied
    ? "当前虚拟通道已被全局输出占用，仅本地监听可用"
    : telemetry.virtualOutputHint
      ? `仅本地监听可用 · ${telemetry.virtualOutputHint}`
      : "仅本地监听可用：未检测到独立的虚拟麦通道";
  const similarStyle = useMemo(
    () => ({ width: `${Math.round(Math.max(0, Math.min(1, voiceprint.similarity)) * 100)}%` }),
    [voiceprint.similarity],
  );
  const inputStyle = useMemo(() => ({ width: `${levelPercent(micStatus.inputLevelDb)}%` }), [micStatus.inputLevelDb]);
  const thresholdStyle = useMemo(
    () => ({ left: `${Math.round(Math.max(0, Math.min(1, voiceprint.threshold)) * 100)}%` }),
    [voiceprint.threshold],
  );
  const similarityPercent = useMemo(
    () => Math.round(Math.max(0, Math.min(1, voiceprint.similarity)) * 100),
    [voiceprint.similarity],
  );
  const thresholdPercent = Math.round(voiceprint.threshold * 100);
  const denoiseLabel =
    DENOISE_OPTIONS.find((item) => item.value === micStatus.denoiseLevel)?.label ?? "关闭";
  const showConflict = micStatus.channelConflict && !paused;

  return (
    <section
      className="lunac-audio-studio lunac-audio-studio--mic"
      aria-label="麦克风与声纹"
      style={{ gap: 10, padding: 12 }}
    >
      <header className="lunac-audio-studio__header">
        <div className="lunac-audio-studio__heading">
          <h3 className="lunac-audio-studio__title">麦克风与主人物声纹</h3>
          <p className="lunac-audio-studio__subtitle">
            独立麦克风处理链：降噪 / 噪音门 / 增益，再按声纹把旁人说话压下去
          </p>
        </div>
        <div className="lunac-audio-studio__header-actions">
          <span
            className="lunac-audio-studio__badge"
            data-tone={micStatus.running ? "success" : micStatus.enabled ? "warning" : "muted"}
          >
            {micStatus.running ? "运行中" : micStatus.enabled ? "待启动" : "已关闭"}
          </span>
          <button
            type="button"
            className="lunac-audio-studio__toggle"
            role="switch"
            aria-checked={micStatus.enabled}
            aria-label="麦克风开关"
            disabled={busy}
            onClick={() => void applyMicPatch({ enabled: !micStatus.enabled })}
          >
            <span className="lunac-audio-studio__toggle-track" aria-hidden="true">
              <span className="lunac-audio-studio__toggle-thumb" />
            </span>
            <span className="lunac-audio-studio__toggle-label">麦克风开关</span>
          </button>
        </div>
      </header>

      {showConflict ? (
        <div className="lunac-audio-studio__banner" role="alert" data-tone="danger">
          <div className="lunac-audio-studio__banner-text">
            <strong className="lunac-audio-studio__banner-title">检测到虚拟通道冲突</strong>
            <p className="lunac-audio-studio__banner-desc">
              {micStatus.conflictReason ??
                "麦克风输出与全局输出正在共用同一条虚拟声道，队友会听到你的系统音乐和游戏声。"}
              {" "}建议先暂停全局输出，或安装第二条 VB-Cable 让输入/输出各自独占一条。
            </p>
          </div>
          {onPauseGlobalOutput ? (
            <button
              type="button"
              className="lunac-audio-studio__button lunac-audio-studio__button--danger"
              disabled={busy}
              onClick={() => void handlePauseGlobal()}
            >
              暂停全局输出
            </button>
          ) : null}
        </div>
      ) : null}

      {error ? (
        <p className="lunac-audio-studio__error" role="alert">
          {error}
        </p>
      ) : null}

      <div className="lunac-audio-studio__mic-grid">
        {/* 第 0 排（整宽）：输入 / 输出双实时电平 + 延迟 / 欠载紧凑指标 */}
        <div
          className="lunac-audio-studio__card"
          data-span="full"
          style={{ gap: 8, padding: "10px 12px" }}
        >
          <div className="lunac-audio-studio__card-head">
            <span className="lunac-audio-studio__card-title">实时电平</span>
            <span className="lunac-audio-studio__card-meta">链路延迟 {latencyLabel}</span>
          </div>
          <div className="lunac-audio-studio__meter-pair">
            <div className="lunac-audio-studio__field" style={{ gap: 4 }}>
              <div className="lunac-audio-studio__field-row">
                <span className="lunac-audio-studio__field-label">输入</span>
                <span className="lunac-audio-studio__field-value">
                  {formatDb(micStatus.inputLevelDb)}
                </span>
              </div>
              <div
                className="lunac-audio-studio__meter"
                role="meter"
                aria-label="麦克风输入电平"
                aria-valuemin={-60}
                aria-valuemax={0}
                aria-valuenow={Number.isFinite(micStatus.inputLevelDb) ? micStatus.inputLevelDb : -60}
                aria-valuetext={formatDb(micStatus.inputLevelDb)}
              >
                <span
                  className="lunac-audio-studio__meter-fill"
                  data-level={inputPercent}
                  style={inputStyle}
                />
              </div>
            </div>
            <div className="lunac-audio-studio__field" style={{ gap: 4 }}>
              <div className="lunac-audio-studio__field-row">
                <span className="lunac-audio-studio__field-label">输出（麦道）</span>
                <span className="lunac-audio-studio__field-value">
                  {formatDb(outputLevelDb)}
                </span>
              </div>
              <div
                className="lunac-audio-studio__meter"
                role="meter"
                aria-label="麦克风输出电平"
                aria-valuemin={-60}
                aria-valuemax={0}
                aria-valuenow={Number.isFinite(outputLevelDb) ? outputLevelDb : -60}
                aria-valuetext={formatDb(outputLevelDb)}
              >
                <span
                  className="lunac-audio-studio__meter-fill"
                  data-level={outputPercent}
                  style={outputStyle}
                />
              </div>
            </div>
          </div>
          <div className="lunac-audio-studio__facts">
            <div className="lunac-audio-studio__fact">
              <span className="lunac-audio-studio__fact-label">链路延迟</span>
              <span className="lunac-audio-studio__fact-value">{latencyLabel}</span>
            </div>
            <div className="lunac-audio-studio__fact">
              <span className="lunac-audio-studio__fact-label">欠载次数</span>
              <span
                className="lunac-audio-studio__fact-value"
                data-tone={micStatus.underrunCount > 0 ? "warning" : undefined}
              >
                {micStatus.underrunCount} 次
              </span>
            </div>
          </div>
        </div>

        {/* 第 1 排（2 列等宽）：物理麦克风 | 虚拟输出通道 */}
        <div className="lunac-audio-studio__card" style={{ gap: 6, padding: "10px 12px" }}>
          <div className="lunac-audio-studio__card-head">
            <span className="lunac-audio-studio__card-title">输入设备</span>
            <button
              type="button"
              className="lunac-audio-studio__button lunac-audio-studio__button--compact"
              disabled={busy}
              onClick={() => void handleRefreshDevices()}
            >
              刷新设备
            </button>
          </div>
          <DeviceMenu
            label="物理麦克风"
            value={micStatus.inputDevice}
            options={micStatus.inputDevices}
            emptyLabel={
              micStatus.inputDevices.length === 0
                ? "未检测到可用物理麦克风（请在系统声音中启用）"
                : "跟随系统默认麦克风"
            }
            disabled={busy}
            onSelect={(id) => void applyMicPatch({ inputDevice: id })}
          />
        </div>
        <div className="lunac-audio-studio__card" style={{ gap: 6, padding: "10px 12px" }}>
          {virtualAvailable ? (
            <DeviceMenu
              label="虚拟输出通道"
              value={micStatus.virtualOutputDevice}
              options={virtualOptions}
              emptyLabel="未选择虚拟通道"
              disabled={busy}
              onSelect={(id) => void applyMicPatch({ virtualOutputDevice: id })}
            />
          ) : (
            <>
              <span className="lunac-audio-studio__card-title">虚拟输出通道</span>
              <p className="lunac-audio-studio__hint">{localOnlyHint}</p>
            </>
          )}
        </div>

        {/* 第 2 排（整宽）：环境降噪三段式 */}
        <div
          className="lunac-audio-studio__card"
          data-span="full"
          style={{ gap: 8, padding: "10px 12px" }}
        >
          <div className="lunac-audio-studio__card-head">
            <span className="lunac-audio-studio__card-title">环境降噪</span>
            <span
              className="lunac-audio-studio__badge"
              data-tone={micStatus.denoiseLevel === "off" ? "muted" : "success"}
            >
              {denoiseLabel}
            </span>
          </div>
          <div className="lunac-audio-studio__segmented" role="radiogroup" aria-label="环境降噪">
            {DENOISE_OPTIONS.map((option) => (
              <button
                key={option.value}
                type="button"
                role="radio"
                aria-checked={micStatus.denoiseLevel === option.value}
                className="lunac-audio-studio__segment"
                data-active={micStatus.denoiseLevel === option.value}
                disabled={busy}
                onClick={() => void applyMicPatch({ denoiseLevel: option.value })}
              >
                {option.label}
              </button>
            ))}
          </div>
        </div>

        {/* 第 3 排（2 列等宽）：噪音门阈值 | 输入增益 */}
        <div className="lunac-audio-studio__card" style={{ gap: 6, padding: "10px 12px" }}>
          <div className="lunac-audio-studio__field">
            <div className="lunac-audio-studio__field-row">
              <label className="lunac-audio-studio__field-label" htmlFor="lunac-mic-gate">
                噪音门阈值
              </label>
              <span className="lunac-audio-studio__field-value">
                {formatDb(micStatus.noiseGateDb)}
              </span>
            </div>
            <input
              id="lunac-mic-gate"
              className="lunac-audio-studio__range"
              type="range"
              min={-80}
              max={0}
              step={1}
              value={micStatus.noiseGateDb}
              disabled={busy}
              onChange={(event) => {
                const next = Number(event.currentTarget.value);
                setMicStatus((current) => ({ ...current, noiseGateDb: next }));
              }}
              onPointerUp={(event) => {
                void applyMicPatch({ noiseGateDb: Number(event.currentTarget.value) });
              }}
              onKeyUp={(event) => {
                void applyMicPatch({ noiseGateDb: Number(event.currentTarget.value) });
              }}
            />
          </div>
        </div>

        <div className="lunac-audio-studio__card" style={{ gap: 6, padding: "10px 12px" }}>
          <div className="lunac-audio-studio__field">
            <div className="lunac-audio-studio__field-row">
              <label className="lunac-audio-studio__field-label" htmlFor="lunac-mic-gain">
                输入增益
              </label>
              <span className="lunac-audio-studio__field-value">{formatDb(micStatus.gainDb)}</span>
            </div>
            <input
              id="lunac-mic-gain"
              className="lunac-audio-studio__range"
              type="range"
              min={-24}
              max={24}
              step={1}
              value={micStatus.gainDb}
              disabled={busy}
              onChange={(event) => {
                const next = Number(event.currentTarget.value);
                setMicStatus((current) => ({ ...current, gainDb: next }));
              }}
              onPointerUp={(event) => {
                void applyMicPatch({ gainDb: Number(event.currentTarget.value) });
              }}
              onKeyUp={(event) => {
                void applyMicPatch({ gainDb: Number(event.currentTarget.value) });
              }}
            />
          </div>
        </div>

        {/* 第 4 排（整宽）：游戏语音与防干扰 —— 防开麦降音质 + 混音模式 */}
        <div
          className="lunac-audio-studio__card"
          data-span="full"
          data-testid="tuning-game-voice-card"
          style={{ gap: 8, padding: "10px 12px" }}
        >
          <div className="lunac-audio-studio__card-head">
            <span className="lunac-audio-studio__card-title">游戏语音与防干扰</span>
            <span
              className="lunac-audio-studio__badge"
              data-tone={gameVoice.mode === "isolated" ? "success" : "warning"}
            >
              {gameVoice.mode === "isolated" ? "纯净隔离" : "音源混音"}
            </span>
          </div>

          <div className="lunac-audio-studio__switch-row" data-testid="tuning-anti-ducking-card">
            <div className="lunac-audio-studio__switch-text">
              <span className="lunac-audio-studio__field-label">防开麦降音质</span>
              <span className="lunac-audio-studio__hint">
                禁止 Windows 在游戏开麦时自动压低 80% 音量
              </span>
            </div>
            <button
              type="button"
              className="lunac-audio-studio__toggle"
              role="switch"
              aria-checked={Boolean(antiDucking)}
              aria-label="防开麦降音质"
              data-testid="tuning-anti-ducking-switch"
              disabled={!onToggleAntiDucking}
              onClick={() => onToggleAntiDucking?.()}
            >
              <span className="lunac-audio-studio__toggle-track" aria-hidden="true">
                <span className="lunac-audio-studio__toggle-thumb" />
              </span>
              <span className="lunac-audio-studio__toggle-label">
                {antiDucking ? "已开启" : "已关闭"}
              </span>
            </button>
          </div>

          <div className="lunac-audio-studio__section-head" style={{ paddingTop: 8 }}>
            <span className="lunac-audio-studio__card-title">游戏语音混音模式</span>
            <span className="lunac-audio-studio__card-meta">
              {gameVoice.mode === "isolated" ? "只送出主人物声音" : "混入勾选的音源"}
            </span>
          </div>

          <div
            className="lunac-audio-studio__segmented"
            role="radiogroup"
            aria-label="游戏语音混音模式"
            data-testid="tuning-game-voice-switch"
          >
            {GAME_VOICE_MODES.map((option) => (
              <button
                key={option.id}
                type="button"
                role="radio"
                aria-checked={gameVoice.mode === option.id}
                className="lunac-audio-studio__segment"
                data-active={gameVoice.mode === option.id}
                disabled={busy}
                onClick={() => void applyGameVoice({ gameVoiceMode: option.id })}
              >
                {option.label}
              </button>
            ))}
          </div>

          <p className="lunac-audio-studio__hint">
            {gameVoice.mode === "isolated"
              ? "队友只听见你的声音，彻底隔绝游戏音效与系统音乐；蓝牙耳机建议配合独立麦克风保持 A2DP 高音质。"
              : "仅把右侧音源合成器中勾选“送入语音”的音乐 / 音效混入游戏语音，其他游戏声依然隔离。"}
          </p>

          {gameVoice.mode === "mixer" ? (
            <div className="lunac-audio-studio__field">
              <div className="lunac-audio-studio__field-row">
                <label className="lunac-audio-studio__field-label" htmlFor="lunac-mixer-master">
                  总混音音量
                </label>
                <span className="lunac-audio-studio__field-value">{`${gameVoice.volume}%`}</span>
              </div>
              <input
                id="lunac-mixer-master"
                className="lunac-audio-studio__range"
                type="range"
                min={MIXER_MASTER_MIN}
                max={MIXER_MASTER_MAX}
                step={1}
                value={gameVoice.volume}
                disabled={busy}
                aria-label="总混音音量"
                aria-valuetext={`${gameVoice.volume}%`}
                onChange={(event) => {
                  const next = Number(event.currentTarget.value);
                  setGameVoice((current) => ({ ...current, volume: next }));
                }}
                onPointerUp={(event) => {
                  void applyGameVoice({ mixerMasterVolume: Number(event.currentTarget.value) });
                }}
                onKeyUp={(event) => {
                  void applyGameVoice({ mixerMasterVolume: Number(event.currentTarget.value) });
                }}
              />
            </div>
          ) : null}
        </div>

        {/* 第 5 排（整宽）：主人物声纹隔离 —— 紧凑一行头 + 录入 / 状态区 */}
        <div
          className="lunac-audio-studio__card"
          data-span="full"
          style={{ gap: 8, padding: "10px 12px" }}
        >
          <div className="lunac-audio-studio__card-head">
            <span className="lunac-audio-studio__card-title">主人物声纹隔离</span>
            <span
              className="lunac-audio-studio__badge"
              data-tone={voiceprint.enrolled ? "success" : "muted"}
            >
              {voiceprint.enrolled ? "已录入声纹" : "尚未录入"}
            </span>
          </div>

        {voiceprint.enrolled ? (
          <div className="lunac-audio-studio__vp-grid">
            <div className="lunac-audio-studio__field-row" data-span="full">
              <button
                type="button"
                className="lunac-audio-studio__toggle"
                role="switch"
                aria-checked={voiceprint.enabled}
                aria-label="声纹隔离开关"
                disabled={busy}
                onClick={() => void applyVoiceprintPatch({ enabled: !voiceprint.enabled })}
              >
                <span className="lunac-audio-studio__toggle-track" aria-hidden="true">
                  <span className="lunac-audio-studio__toggle-thumb" />
                </span>
                <span className="lunac-audio-studio__toggle-label">声纹隔离</span>
              </button>
              <span
                className="lunac-audio-studio__badge"
                data-tone={voiceprint.gateOpen ? "success" : "muted"}
              >
                {voiceprint.gateOpen ? "门控开启" : "门控关闭"}
              </span>
            </div>

            <fieldset className="lunac-audio-studio__field">
              <legend className="lunac-audio-studio__field-label">隔离模式</legend>
              <div className="lunac-audio-studio__segmented" role="radiogroup" aria-label="隔离模式">
                {VOICEPRINT_MODE_OPTIONS.map((option) => (
                  <button
                    key={option.value}
                    type="button"
                    role="radio"
                    aria-checked={voiceprint.mode === option.value}
                    className="lunac-audio-studio__segment"
                    data-active={voiceprint.mode === option.value}
                    disabled={busy}
                    onClick={() => void applyVoiceprintPatch({ mode: option.value })}
                  >
                    {option.label}
                  </button>
                ))}
              </div>
              <p className="lunac-audio-studio__hint">
                声纹门控约 25-40ms，旁人说话自动平滑关门；重叠人声分离约 30-60ms，适合多人同时说话。
              </p>
            </fieldset>

            <div className="lunac-audio-studio__field">
              <div className="lunac-audio-studio__field-row">
                <label
                  className="lunac-audio-studio__field-label"
                  htmlFor="lunac-voiceprint-threshold"
                >
                  相似度阈值
                </label>
                <span className="lunac-audio-studio__field-value">{thresholdPercent}%</span>
              </div>
              <input
                id="lunac-voiceprint-threshold"
                className="lunac-audio-studio__range"
                type="range"
                min={0}
                max={100}
                step={1}
                value={thresholdPercent}
                disabled={busy}
                onChange={(event) => {
                  const next = Number(event.currentTarget.value) / 100;
                  setVoiceprint((current) => ({ ...current, threshold: next }));
                }}
                onPointerUp={(event) => {
                  void applyVoiceprintPatch({ threshold: Number(event.currentTarget.value) / 100 });
                }}
                onKeyUp={(event) => {
                  void applyVoiceprintPatch({ threshold: Number(event.currentTarget.value) / 100 });
                }}
              />
            </div>

            <div className="lunac-audio-studio__field" data-span="full" style={{ gap: 4 }}>
              <div className="lunac-audio-studio__field-row">
                <span className="lunac-audio-studio__field-label">实时相似度</span>
                <span className="lunac-audio-studio__field-value">{similarityPercent}%</span>
              </div>
              <div
                className="lunac-audio-studio__meter"
                role="meter"
                aria-label="声纹相似度"
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={similarityPercent}
                aria-valuetext={`${similarityPercent}%`}
              >
                <span
                  className="lunac-audio-studio__meter-fill"
                  data-level={similarityPercent}
                  style={similarStyle}
                />
                <span
                  className="lunac-audio-studio__meter-threshold"
                  data-at={thresholdPercent}
                  style={thresholdStyle}
                  aria-hidden="true"
                />
              </div>
            </div>

            <div className="lunac-audio-studio__facts" data-span="full">
              <div className="lunac-audio-studio__fact">
                <span className="lunac-audio-studio__fact-label">质量分</span>
                <span className="lunac-audio-studio__fact-value">
                  {voiceprint.qualityScore.toFixed(0)}
                </span>
              </div>
              <div className="lunac-audio-studio__fact">
                <span className="lunac-audio-studio__fact-label">信噪比</span>
                <span className="lunac-audio-studio__fact-value">{formatDb(voiceprint.snrDb)}</span>
              </div>
              <div className="lunac-audio-studio__fact">
                <span className="lunac-audio-studio__fact-label">有效净时长</span>
                <span className="lunac-audio-studio__fact-value">
                  {voiceprint.netSpeechSecs.toFixed(1)} s
                </span>
              </div>
            </div>

            <div className="lunac-audio-studio__field-row" data-span="full">
              <button
                type="button"
                className="lunac-audio-studio__button"
                disabled={busy}
                onClick={() => setEnrollOpen(true)}
              >
                重新录入主人物声纹
              </button>
              <button
                type="button"
                className="lunac-audio-studio__button"
                disabled={busy}
                onClick={() => void handleDeleteVoiceprint()}
              >
                清除声纹
              </button>
            </div>
          </div>
        ) : (
          <div className="lunac-audio-studio__field-row">
            <span className="lunac-audio-studio__hint" style={{ flex: "1 1 160px" }}>
              录入后展开相似度仪与阈值控制
            </span>
            <button
              type="button"
              className="lunac-audio-studio__button lunac-audio-studio__button--primary"
              disabled={busy}
              onClick={() => setEnrollOpen(true)}
            >
              录入主人物声纹
            </button>
          </div>
        )}
      </div>
      </div>

      {enrollOpen ? (
        <EnrollModal
          api={api}
          prompt={prompt}
          status={voiceprint}
          onStatus={setVoiceprint}
          onClose={() => setEnrollOpen(false)}
        />
      ) : null}
    </section>
  );
}

interface EnrollModalProps {
  api: typeof audioStudioApi;
  prompt: VoiceprintPrompt;
  status: VoiceprintStatus;
  onStatus: (status: VoiceprintStatus) => void;
  onClose: () => void;
}

function EnrollModal({ api, prompt, status, onStatus, onClose }: EnrollModalProps) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [quality, setQuality] = useState<number | null>(null);

  const sentences =
    prompt.sentences.length > 0 ? prompt.sentences : [...VOICEPRINT_FALLBACK_PROMPT.sentences];
  const progressPercent = Math.min(
    100,
    (status.enrollProgressSecs / 10) * 100,
  );
  const targetPercent = Math.min(
    100,
    (prompt.minNetSpeechSecs / 10) * 100,
  );
  const progressStyle = { width: `${progressPercent}%` };
  const targetStyle = { left: `${targetPercent}%` };
  const levelStyle = { width: `${levelPercent(status.enrollLevelDb)}%` };

  const start = useCallback(async () => {
    setBusy(true);
    setError(null);
    setQuality(null);
    try {
      onStatus(await api.startVoiceprintEnroll());
    } catch {
      setError("开始录入失败，请确认麦克风已开启后重试。");
    } finally {
      setBusy(false);
    }
  }, [api, onStatus]);

  const finish = useCallback(async () => {
    setBusy(true);
    setError(null);
    try {
      const result = await api.finishVoiceprintEnroll();
      onStatus(result.status);
      setQuality(result.status.qualityScore);
      if (!result.ok) {
        setError(result.error ?? "有效语音时长或信噪比不足，请重录一遍。");
      }
    } catch {
      setError("校验声纹失败，请稍后重试。");
    } finally {
      setBusy(false);
    }
  }, [api, onStatus]);

  const toggleMonitor = useCallback(async () => {
    setBusy(true);
    try {
      onStatus(
        await api.setVoiceprintConfig({ monitorIsolation: !status.monitorIsolation }),
      );
      setError(null);
    } catch {
      setError("切换实时回听失败，请稍后重试。");
    } finally {
      setBusy(false);
    }
  }, [api, onStatus, status.monitorIsolation]);

  return (
    <div className="lunac-audio-studio__overlay">
      <div
        className="lunac-audio-studio__modal"
        role="dialog"
        aria-modal="true"
        aria-label="主人物声纹录入"
      >
        <header className="lunac-audio-studio__modal-head">
          <div className="lunac-audio-studio__heading">
            <h3 className="lunac-audio-studio__title">主人物声纹录入</h3>
            <p className="lunac-audio-studio__subtitle">
              按下开始后自然朗读下面 3 句，覆盖四声、单元音、前后鼻音与擦音齿音
            </p>
          </div>
          <button
            type="button"
            className="lunac-audio-studio__button"
            aria-label="关闭声纹录入"
            onClick={onClose}
          >
            关闭
          </button>
        </header>

        <ol className="lunac-audio-studio__sentences">
          {sentences.map((sentence, index) => (
            <li key={sentence} className="lunac-audio-studio__sentence">
              <span className="lunac-audio-studio__sentence-index">第 {index + 1} 句</span>
              <span className="lunac-audio-studio__sentence-text">{sentence}</span>
            </li>
          ))}
        </ol>

        <div className="lunac-audio-studio__field">
          <div className="lunac-audio-studio__field-row">
            <span className="lunac-audio-studio__field-label">实时输入电平</span>
            <span className="lunac-audio-studio__field-value">
              {formatDb(status.enrollLevelDb)}
            </span>
          </div>
          <div
            className="lunac-audio-studio__meter"
            role="meter"
            aria-label="录入输入电平"
            aria-valuemin={-60}
            aria-valuemax={0}
            aria-valuenow={Number.isFinite(status.enrollLevelDb) ? status.enrollLevelDb : -60}
            aria-valuetext={formatDb(status.enrollLevelDb)}
          >
            <span
              className="lunac-audio-studio__meter-fill"
              data-level={levelPercent(status.enrollLevelDb)}
              style={levelStyle}
            />
          </div>
        </div>

        <div className="lunac-audio-studio__field">
          <div className="lunac-audio-studio__field-row">
            <span className="lunac-audio-studio__field-label">有效净时长</span>
            <span className="lunac-audio-studio__field-value">
              {status.enrollProgressSecs.toFixed(1)} s / 10 s
            </span>
          </div>
          <div
            className="lunac-audio-studio__meter"
            role="progressbar"
            aria-label="有效净时长进度"
            aria-valuemin={0}
            aria-valuemax={10}
            aria-valuenow={Math.min(10, status.enrollProgressSecs)}
            aria-valuetext={`${status.enrollProgressSecs.toFixed(1)} 秒`}
          >
            <span
              className="lunac-audio-studio__meter-fill"
              data-level={progressPercent}
              style={progressStyle}
            />
            <span
              className="lunac-audio-studio__meter-threshold"
              data-at={targetPercent}
              style={targetStyle}
              aria-hidden="true"
            />
          </div>
          <p className="lunac-audio-studio__hint">
            质量门禁：有效语音净时长不低于 {prompt.minNetSpeechSecs} 秒、无持续削波（上限 {prompt.maxClipCount} 次）、
            信噪比不低于 {prompt.minSnrDb} dB。
          </p>
        </div>

        <div className="lunac-audio-studio__facts">
          <div className="lunac-audio-studio__fact">
            <span className="lunac-audio-studio__fact-label">质量分</span>
            <span className="lunac-audio-studio__fact-value">
              {quality === null ? "--" : quality.toFixed(0)}
            </span>
          </div>
          <div className="lunac-audio-studio__fact">
            <span className="lunac-audio-studio__fact-label">信噪比</span>
            <span className="lunac-audio-studio__fact-value">{formatDb(status.snrDb)}</span>
          </div>
          <div className="lunac-audio-studio__fact">
            <span className="lunac-audio-studio__fact-label">状态</span>
            <span className="lunac-audio-studio__fact-value">
              {status.enrolled ? "已录入" : status.enrolling ? "录入中" : "未录入"}
            </span>
          </div>
        </div>

        {error ? (
          <p className="lunac-audio-studio__error" role="alert">
            {error}
          </p>
        ) : null}

        <footer className="lunac-audio-studio__modal-actions">
          <button
            type="button"
            className="lunac-audio-studio__toggle"
            role="switch"
            aria-checked={status.monitorIsolation}
            aria-label="实时回听隔离效果"
            disabled={busy}
            onClick={() => void toggleMonitor()}
          >
            <span className="lunac-audio-studio__toggle-track" aria-hidden="true">
              <span className="lunac-audio-studio__toggle-thumb" />
            </span>
            <span className="lunac-audio-studio__toggle-label">实时回听隔离效果</span>
          </button>
          <button
            type="button"
            className="lunac-audio-studio__button"
            disabled={busy}
            onClick={() => void start()}
          >
            开始录入
          </button>
          <button
            type="button"
            className="lunac-audio-studio__button lunac-audio-studio__button--primary"
            disabled={busy}
            onClick={() => void finish()}
          >
            完成并校验
          </button>
        </footer>
      </div>
    </div>
  );
}

export default MicVoiceprintPane;
