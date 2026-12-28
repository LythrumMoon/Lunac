/**
 * Peace Equalizer-inspired pro tuning console.
 *
 * Obsidian frosted glass, brushed moonlight silver controls and muted slate
 * moon-silver-blue accents. The surface is a three-column layout:
 *
 *   preset sidebar  |  parametric EQ matrix  |  utility column
 *
 * The top master strip hosts the preamp / bass / treble sliders and the master
 * DSP power switch. The frequency response graph and the metallic-knob effects
 * panel open as frosted-glass overlays. All edits are committed through the
 * `TuningApi` adapter (the daemon's real `lunac_core::tuning` engine) with a
 * pure-browser RBJ fallback when the daemon is offline.
 */

import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type ComponentType,
  type KeyboardEvent as ReactKeyboardEvent,
} from "react";

import {
  globalAudioApi,
  normalizeTuningMeter,
  normalizeTuningState,
  readDaemonTextFile,
  summarizeEapoText,
  summarizeFrText,
  useTuningApi,
  type EapoSummary,
  type FrFileSummary,
} from "../../api/tuningClient";
import { loadDaemonPickerEntries } from "../../api/daemonBridge";
import { useWindowActive } from "../../hooks/useWindowActive";
import {
  audioStudioApi,
  type AudioStudioApi,
} from "../../api/audioStudioClient";
import {
  FilePickerModal,
  type FilePickerListing,
  type FilePickerModalProps,
} from "../chat/FilePickerModal";
import { MicVoiceprintPane } from "./MicVoiceprintPane";
import { SoundboardVoiceFxPane } from "./SoundboardVoiceFxPane";
import { SpatialAudioPane, VirtualSpeakerMiniRadar } from "./SpatialAudioPane";
import "../../styles/tuning.css";

export const TUNING_KINDS = [
  "peaking",
  "low_shelf",
  "high_shelf",
  "low_pass",
  "high_pass",
  "band_pass",
  "notch",
  "all_pass",
  "low_pass_1",
  "high_pass_1",
] as const;

export type TuningKind = (typeof TUNING_KINDS)[number];

export const DEFAULT_FILTER_FREQS = [
  31, 62, 125, 250, 500, 1_000, 2_000, 4_000, 8_000, 16_000,
] as const;

export type AudioRoutingMode = "internal" | "global";

export interface GlobalOutputDevice {
  id: string;
  name: string;
  isDefault?: boolean;
}

export type BufferProfile = "standard" | "low_latency";

export interface GlobalAudioStatus {
  mode: AudioRoutingMode;
  vbcableInstalled: boolean;
  cableInputName?: string | null;
  cableOutputName?: string | null;
  outputDevices: GlobalOutputDevice[];
  selectedOutput?: string | null;
  running: boolean;
  error?: string | null;
  /** Buffer policy forwarded to `POST /api/tuning/global/mode`. */
  bufferProfile?: BufferProfile;
  /** Round-trip latency reported by the routing engine probe. */
  latencyMs?: number;
  /** Buffer underruns (xruns) counted since the global engine started. */
  underrunCount?: number;
  inputSampleRate?: number;
  outputSampleRate?: number;
}

/** One row of the headphone-FR prediction (`POST /api/tuning/fr-predict`). */
export interface FrPredictionPoint {
  freqHz: number;
  headphoneDb: number;
  eqDb: number;
  predictedDb: number;
}

export const BUFFER_PROFILES: ReadonlyArray<{ id: BufferProfile; label: string }> = [
  { id: "standard", label: "标准" },
  { id: "low_latency", label: "低延迟" },
];

export type VbCableDownloadStage =
  | "idle"
  | "downloading"
  | "extracting"
  | "installing"
  | "completed"
  | "cancelled"
  | "error";

export interface VbCableDownloadProgress {
  active: boolean;
  stage: VbCableDownloadStage;
  fileName: string;
  downloadedBytes: number;
  totalBytes: number;
  percent: number;
  speedBytesPerSec: number;
  vbcableInstalled: boolean;
  error?: string | null;
}

const MAX_BANDS = 32;
const MIN_FREQ = 20;
const MAX_FREQ = 20_000;
const MAX_GAIN = 30;
const MAX_DELAY = 5_000;
const GRAPH_WIDTH = 720;
const GRAPH_HEIGHT = 320;
const GRAPH_LEFT = 46;
const GRAPH_RIGHT = 18;
const GRAPH_TOP = 18;
const GRAPH_BOTTOM = 34;

const KIND_LABELS: Record<TuningKind, string> = {
  peaking: "峰值",
  low_shelf: "低架",
  high_shelf: "高架",
  low_pass: "低通",
  high_pass: "高通",
  band_pass: "带通",
  notch: "陷波",
  all_pass: "全通",
  low_pass_1: "一阶低通",
  high_pass_1: "一阶高通",
};

export interface TuningFilter {
  id: string;
  kind: string;
  freqHz: number;
  gainDb: number;
  q: number;
  on: boolean;
}

export interface TuningCopy {
  from: number;
  to: number;
}

export interface TuningCondBlock {
  channel: number;
  then: TuningFilter[];
  else: TuningFilter[];
}

export interface TuningState {
  enabled: boolean;
  preset: string;
  preampDb: number;
  bassDb: number;
  trebleDb: number;
  filters: TuningFilter[];
  graphicEq: unknown[];
  delayMs: number;
  channelCopy: TuningCopy[];
  convolution: string | null;
  ifElse: TuningCondBlock[];
  balance?: number;
  leftDampingDb?: number;
  rightDampingDb?: number;
  leftDelayUs?: number;
  rightDelayUs?: number;
  crossfeedMode?: TuningCrossfeedMode;
  crossfeedStrength?: number;
  stereoWidth?: number;
  autoPreamp?: boolean;
  limiter?: TuningLimiterConfig;
  loudness?: TuningLoudnessConfig;
  tubeWarmth?: TuningTubeWarmthConfig;
  subBass?: TuningSubBassConfig;
}

export type TuningCrossfeedMode = "off" | "jan_meier" | "chu_moy";

/** 限幅与动态压缩（对齐 `tuning-engine` 的 `LimiterConfig`）。 */
export interface TuningLimiterConfig {
  enabled: boolean;
  ceilingDb: number;
  thresholdDb: number;
  ratio: number;
}

/** 等响度补偿（对齐 `LoudnessConfig`）。 */
export interface TuningLoudnessConfig {
  enabled: boolean;
  amount: number;
}

/** 电子管温润染色（对齐 `TubeWarmthConfig`）。 */
export interface TuningTubeWarmthConfig {
  enabled: boolean;
  drive: number;
}

/** 超低频激励（对齐 `SubBassConfig`）。 */
export interface TuningSubBassConfig {
  enabled: boolean;
  amount: number;
  cutoffHz: number;
}

export const DEFAULT_LIMITER: TuningLimiterConfig = {
  enabled: false,
  ceilingDb: -0.5,
  thresholdDb: -12,
  ratio: 4,
};

export const DEFAULT_LOUDNESS: TuningLoudnessConfig = { enabled: false, amount: 0 };

export const DEFAULT_TUBE_WARMTH: TuningTubeWarmthConfig = { enabled: false, drive: 0 };

export const DEFAULT_SUB_BASS: TuningSubBassConfig = {
  enabled: false,
  amount: 0,
  cutoffHz: 85,
};

export interface TuningMeter {
  peakL: number;
  peakR: number;
  rmsL: number;
  rmsR: number;
  peakDbL: number;
  peakDbR: number;
  rmsDbL: number;
  rmsDbR: number;
  clippedSamples: number;
  autoPreampReductionDb: number;
}

export interface TuningPreset {
  id?: string;
  name: string;
  builtin?: boolean;
}

/**
 * 右上角引擎徽标：只有后端真的报上来的采样率 / 声道数才显示，取不到就是 `—`。
 *
 * 以前这里把「没量到」写成 `48.0 kHz · 2 ch`，看上去像实测值，用户按它选缓冲
 * 或排障就会被骗。
 */
export function formatEngineFormat(sampleRate?: number | null, channels?: number | null): string {
  const rate =
    typeof sampleRate === "number" && Number.isFinite(sampleRate) && sampleRate > 0
      ? sampleRate
      : null;
  const count =
    typeof channels === "number" && Number.isFinite(channels) && channels > 0
      ? Math.round(channels)
      : null;
  const parts: string[] = [];
  if (rate !== null) {
    parts.push(`${(rate / 1_000).toFixed(1)} kHz`);
  }
  if (count !== null) {
    parts.push(`${count} ch`);
  }
  return parts.length > 0 ? parts.join(" · ") : "—";
}

/**
 * 输出设备名的友好展示名。
 *
 * 底层设备 ID / 名称保持原样（`device.id` 仍然是 daemon 认的那个字符串），这里
 * 只做显示层的别名：16 声道虚拟声卡写成「Lunac 虚拟声卡（16ch）」，用户不必
 * 在系统里认出 `CABLE-16ch` 这种驱动内部名。
 */
export function friendlyDeviceName(name: string | null | undefined): string {
  const raw = typeof name === "string" ? name.trim() : "";
  if (!raw) {
    return "";
  }
  const lower = raw.toLowerCase();
  const isCable = lower.includes("cable") || lower.includes("vb-audio");
  if (isCable && /16\s*ch|16ch|cable-16/i.test(raw)) {
    return "Lunac 虚拟声卡（16ch）";
  }
  return raw;
}

/**
 * Batch 14：播放端点是不是 VB-Audio 虚拟声卡（两个方向都算）。
 *
 * 物理输出下拉里绝不能出现虚拟声卡：选中它等于把输出写回回环（直接啸叫），
 * 而且「切一次扬声器就自动跳回虚拟声卡」就是这么来的。后端已排一遍，
 * 前端再守一道。
 */
export function isVirtualOutputName(name: string | null | undefined): boolean {
  const lower = (name ?? "").trim().toLowerCase();
  return lower.includes("vb-audio") || lower.includes("cable");
}

/**
 * Batch 14：自由输入的受控数字草稿框（EQ `dB` / `Q` / `Hz`、Preamp、延迟、平衡、
 * 高低音…… 全部数字文本框都走它）。
 *
 * 为什么不用 `type="number"`：浏览器的 number 输入在内容被删空时 `value` 就变
 * `""`，旧写法立刻把 `Number("") === 0` 写回外部的 `value={...}` —— 用户刚想
 * 敲 `-`（负号）或 `.`（小数点）就被 0 顶回去，根本没法输。这里保持 `draft`
 * 字符串：
 *   · 聚焦编辑期间，`""` / `"-"` / `"."` / `"-."` / `"-0."` 等中间态自由存在，
 *     绝不在 `onChange` 时强制回退 0；
 *   · 只有能解析成合法有限数字（`/^[+-]?\d+(\.\d+)?$/`）时才 `onCommit(clamp(num))`
 *     更新外部 DSP 参数；外部值变化不回写正在编辑的草稿；
 *   · 失焦 / 回车：合法数字则 commit 并格式化，空值或只有符号则回退到上一次
 *     有效值（或 `fallback`）并退出编辑态；Esc 取消本次编辑回到原值。
 */
export interface DraftNumberInputProps {
  value: number;
  onCommit: (value: number) => void;
  /** 外部 clamp（超范围时夹回合法区间后再写回 DSP）。 */
  clamp?: (value: number) => number;
  /** 未聚焦时的展示格式（默认一位小数）。 */
  format?: (value: number) => string;
  className?: string;
  "aria-label": string;
  min?: number;
  max?: number;
  step?: number;
  disabled?: boolean;
  /** 清空 / 只输符号后失焦时回退的值（不给就用上一次有效值）。 */
  fallback?: number;
}

const DRAFT_NUMBER_PATTERN = /^[+-]?\d+(\.\d+)?$/;

export function DraftNumberInput({
  value,
  onCommit,
  clamp,
  format,
  className,
  min,
  max,
  step,
  disabled,
  fallback,
  ...aria
}: DraftNumberInputProps) {
  const display = format ? format(value) : String(Number(value.toFixed(1)));
  const [draft, setDraft] = useState(display);
  const [focused, setFocused] = useState(false);
  const lastValid = useRef(value);
  /** 聚焦那一刻的值：Esc 取消本次编辑就回到它。 */
  const focusStart = useRef(value);

  // 未聚焦时跟随外部值；聚焦编辑期间绝不覆写用户正在敲的草稿。
  useEffect(() => {
    if (!focused) {
      setDraft(display);
      lastValid.current = value;
    }
  }, [display, focused, value]);

  const normalize = (parsed: number) => (clamp ? clamp(parsed) : parsed);

  const commitDraft = (raw: string): number | null => {
    const trimmed = raw.trim();
    if (!DRAFT_NUMBER_PATTERN.test(trimmed)) {
      return null;
    }
    const parsed = Number(trimmed);
    if (!Number.isFinite(parsed)) {
      return null;
    }
    return normalize(parsed);
  };

  return (
    <input
      {...aria}
      className={className}
      type="text"
      inputMode="decimal"
      autoComplete="off"
      spellCheck={false}
      min={min}
      max={max}
      step={step}
      disabled={disabled}
      value={focused ? draft : display}
      onFocus={(event) => {
        setFocused(true);
        setDraft(event.target.value);
        lastValid.current = value;
        focusStart.current = value;
      }}
      onChange={(event) => {
        const next = event.target.value;
        setDraft(next);
        const committed = commitDraft(next);
        if (committed !== null) {
          lastValid.current = committed;
          onCommit(committed);
        }
      }}
      onBlur={() => {
        // Esc 已经退出编辑态：这次 blur 不得把草稿再提交一遍。
        if (!focused) {
          return;
        }
        const committed = commitDraft(draft) ?? lastValid.current ?? fallback ?? 0;
        if (commitDraft(draft) === null) {
          // 空 / 只有符号：回退到上一次有效值，并把它写回 DSP（不一致时）。
          onCommit(committed);
        }
        lastValid.current = committed;
        setFocused(false);
        setDraft(format ? format(committed) : String(Number(committed.toFixed(1))));
      }}
      onKeyDown={(event) => {
        if (event.key === "Enter") {
          event.currentTarget.blur();
          return;
        }
        if (event.key === "Escape") {
          // 取消本次编辑：回到聚焦时的原值并退出编辑态（不失焦也能看到结果）。
          event.preventDefault();
          event.stopPropagation();
          const original = focusStart.current;
          setDraft(format ? format(original) : String(Number(original.toFixed(1))));
          setFocused(false);
          if (original !== value) {
            onCommit(original);
          }
        }
      }}
    />
  );
}

export interface TuningProbe {
  sampleRate: number;
  channels: number;
  latencyMs: number;
  engine: string;
}

export interface FrequencyPoint {
  freqHz: number;
  db: number;
}

export interface TuningResponse {
  points: FrequencyPoint[];
  peakDb: number;
  sampleRate: number;
  channels: number;
}

export interface TuningApi {
  getState(): Promise<TuningState>;
  commitState(state: TuningState): Promise<TuningState>;
  setEnabled(enabled: boolean): Promise<TuningState>;
  reset(): Promise<TuningState>;
  getResponse(): Promise<TuningResponse>;
  getPresets(): Promise<TuningPreset[]>;
  savePreset(name: string, overwrite?: boolean): Promise<TuningState>;
  applyPreset(name: string): Promise<TuningState>;
  deletePreset(name: string): Promise<TuningState>;
  getProbe(): Promise<TuningProbe>;
  getMeter?: () => Promise<TuningMeter>;
  importEapo?: (text: string) => Promise<{ state: TuningState; response?: TuningResponse }>;
  exportEapo?: () => Promise<string>;
  /** Global / system-wide routing status (Virtual Audio Cable output). */
  getGlobalStatus?: () => Promise<GlobalAudioStatus>;
  /** Switch the DSP engine between the internal player and the system mixer. */
  setGlobalMode?: (
    mode: AudioRoutingMode,
    outputDevice?: string,
    bufferProfile?: BufferProfile,
  ) => Promise<GlobalAudioStatus>;
  /** Predict the headphone FR + EQ synergy curve from imported FR text. */
  predictFrCurve?: (
    frText: string,
    includePreamp?: boolean,
    includeShelves?: boolean,
  ) => Promise<FrPredictionPoint[]>;
  /** Kick off the VB-Cable driver download + install job. */
  startVbCableDownload?: () => Promise<{ ok: boolean; started?: boolean }>;
  /** Poll the live download / install progress. */
  getVbCableProgress?: () => Promise<VbCableDownloadProgress>;
  /** Cancel the running VB-Cable download job. */
  cancelVbCableDownload?: () => Promise<{ ok: boolean; cancelled?: boolean }>;
}

export type TuningChannelTarget = "all" | "left" | "right";

/** 右侧栏紧凑扬声器列表：每个音箱位映射到它负责的声道目标。 */
const SPEAKER_TARGET_ROWS: ReadonlyArray<{
  id: string;
  label: string;
  target: TuningChannelTarget;
}> = [
  { id: "all", label: "全部声道", target: "all" },
  { id: "fl", label: "左声道 (L)", target: "left" },
  { id: "fr", label: "右声道 (R)", target: "right" },
  { id: "fc", label: "中置 FC", target: "all" },
  { id: "sl", label: "左环绕 SL", target: "left" },
  { id: "sr", label: "右环绕 SR", target: "right" },
  { id: "bl", label: "左后置 BL", target: "left" },
  { id: "br", label: "右后置 BR", target: "right" },
];

export const BUILTIN_PRESETS: ReadonlyArray<{ id: string; name: string }> = [
  { id: "flat", name: "Flat" },
  { id: "bass", name: "Bass" },
  { id: "vocal", name: "Vocal" },
  { id: "treble", name: "Treble" },
  { id: "loudness", name: "Loudness" },
];

const DEFAULT_PRESET_ROWS: TuningPreset[] = BUILTIN_PRESETS.map((preset) => ({
  id: preset.id,
  name: preset.name,
  builtin: true,
}));

export function defaultTuningBands(): TuningFilter[] {
  return DEFAULT_FILTER_FREQS.map((freqHz) => ({
    id: `band-${freqHz}`,
    kind: "peaking",
    freqHz,
    gainDb: 0,
    q: 1,
    on: true,
  }));
}

export const DEFAULT_TUNING: TuningState = {
  enabled: false,
  preset: "flat",
  preampDb: 0,
  bassDb: 0,
  trebleDb: 0,
  filters: [],
  graphicEq: [],
  delayMs: 0,
  channelCopy: [],
  convolution: null,
  ifElse: [],
  balance: 0,
  leftDampingDb: 0,
  rightDampingDb: 0,
  leftDelayUs: 0,
  rightDelayUs: 0,
  crossfeedMode: "off",
  crossfeedStrength: 0.5,
  stereoWidth: 1,
  autoPreamp: false,
  limiter: { ...DEFAULT_LIMITER },
  loudness: { ...DEFAULT_LOUDNESS },
  tubeWarmth: { ...DEFAULT_TUBE_WARMTH },
  subBass: { ...DEFAULT_SUB_BASS },
};

export function clampTuningDb(value: number): number {
  return Number.isFinite(value) ? Math.max(-MAX_GAIN, Math.min(MAX_GAIN, value)) : 0;
}

export function clampMasterDb(value: number, min: number, max: number): number {
  return Number.isFinite(value) ? Math.max(min, Math.min(max, value)) : 0;
}

export function clampDelay(value: number): number {
  return Number.isFinite(value) ? Math.max(0, Math.min(MAX_DELAY, value)) : 0;
}

export function clampBalance(value: number): number {
  return Number.isFinite(value) ? Math.max(-1, Math.min(1, value)) : 0;
}

export function clampDampingDb(value: number): number {
  return Number.isFinite(value) ? Math.max(-30, Math.min(0, value)) : 0;
}

export function clampMicroDelayUs(value: number): number {
  return Number.isFinite(value) ? Math.max(0, Math.min(50_000, Math.round(value))) : 0;
}

export function clampUnit(value: number): number {
  return Number.isFinite(value) ? Math.max(0, Math.min(1, value)) : 0;
}

export function clampStereoWidth(value: number): number {
  return Number.isFinite(value) ? Math.max(0, Math.min(2, value)) : 1;
}

/** Human readable download speed for the VB-Cable progress modal. */
export function formatDownloadSpeed(bytesPerSec: number | undefined): string {
  const value = bytesPerSec ?? 0;
  if (!Number.isFinite(value) || value <= 0) {
    return "0 B/s";
  }
  if (value < 1024) {
    return `${Math.round(value)} B/s`;
  }
  return `${(value / (1024 * 1024)).toFixed(2)} MB/s`;
}

/** Megabyte count (1 MB = 1024 KB = 1048576 B) with one decimal. */
export function formatMegabytes(bytes: number | undefined): string {
  const value = bytes ?? 0;
  if (!Number.isFinite(value) || value <= 0) {
    return "0.0";
  }
  return (value / (1024 * 1024)).toFixed(1);
}

export const METER_FLOOR_DB = -60;
export const METER_POLL_MS = 250;

/** 电平表刻度：电平柱自左（静音 -60 dB）向右（0 dB）增长，刻度必须同向。 */
const DB_LABELS = [-60, -48, -36, -24, -12, 0] as const;

/** 接近 0 dB 时电平柱进入削波预警色。 */
export const METER_HOT_DB = -3;

export function meterScalePercent(db: number): number {
  if (!Number.isFinite(db)) {
    return 0;
  }
  if (db <= METER_FLOOR_DB) {
    return 0;
  }
  return Math.max(0, Math.min(100, ((db - METER_FLOOR_DB) / -METER_FLOOR_DB) * 100));
}

export function meterDbText(db: number): string {
  if (!Number.isFinite(db) || db <= METER_FLOOR_DB) {
    return "-inf";
  }
  return db.toFixed(1);
}

export const EMPTY_METER: TuningMeter = {
  peakL: 0,
  peakR: 0,
  rmsL: 0,
  rmsR: 0,
  peakDbL: METER_FLOOR_DB,
  peakDbR: METER_FLOOR_DB,
  rmsDbL: METER_FLOOR_DB,
  rmsDbR: METER_FLOOR_DB,
  clippedSamples: 0,
  autoPreampReductionDb: 0,
};

export function clampFrequency(value: number): number {
  return Number.isFinite(value) ? Math.max(MIN_FREQ, Math.min(MAX_FREQ, value)) : 1_000;
}

export function signedDb(value: number, digits = 1): string {
  const safe = Number.isFinite(value) ? value : 0;
  return `${safe > 0 ? "+" : ""}${safe.toFixed(digits)} dB`;
}

function presetSnapshot(name: string, enabled: boolean): TuningState | null {
  const base: TuningState = {
    ...DEFAULT_TUNING,
    enabled,
    preset: name,
    filters: [],
  };
  const band = (
    kind: TuningKind,
    freqHz: number,
    gainDb: number,
    q = 0.707,
  ): TuningFilter => ({
    id: `preset-${kind}-${freqHz}`,
    kind,
    freqHz,
    gainDb,
    q,
    on: true,
  });
  switch (name.toLowerCase()) {
    case "flat":
      return base;
    case "bass":
      return {
        ...base,
        preampDb: -6,
        filters: [band("low_shelf", 120, 6), band("high_shelf", 9_000, -2)],
      };
    case "vocal":
      return {
        ...base,
        preampDb: -4,
        filters: [
          band("peaking", 2_200, 4, 1.2),
          band("peaking", 350, -3, 1.4),
        ],
      };
    case "treble":
      return {
        ...base,
        preampDb: -5,
        filters: [band("high_shelf", 9_000, 5)],
      };
    case "loudness":
      return {
        ...base,
        preampDb: -6,
        filters: [
          band("low_shelf", 100, 6),
          band("high_shelf", 10_000, 4),
        ],
      };
    default:
      return null;
  }
}

function kindIconPath(kind: string): string {
  switch (kind) {
    case "low_shelf":
      return "M2 18 L8 18 C11 18 11 6 16 6 L22 6";
    case "high_shelf":
      return "M2 6 L8 6 C11 6 11 18 16 18 L22 18";
    case "low_pass":
      return "M2 6 L11 6 C15 6 15 18 22 18";
    case "high_pass":
      return "M2 18 L9 18 C13 18 13 6 22 6";
    case "band_pass":
      return "M2 18 C6 18 7 6 12 6 C17 6 18 18 22 18";
    case "notch":
      return "M2 6 C6 6 7 18 12 18 C17 18 18 6 22 6";
    case "all_pass":
      return "M2 12 C6 4 10 20 14 12 C18 4 20 20 22 12";
    case "low_pass_1":
      return "M2 7 L12 7 C16 7 16 17 22 17";
    case "high_pass_1":
      return "M2 17 L8 17 C13 17 13 7 22 7";
    case "peaking":
    default:
      return "M2 12 C6 4 10 4 12 12 C14 20 18 20 22 12";
  }
}

/* ------------------------------------------------------------------------- */
/* Client-side RBJ fallback                                                  */
/* ------------------------------------------------------------------------- */

interface BiquadCoefficients {
  b0: number;
  b1: number;
  b2: number;
  a1: number;
  a2: number;
}

function coefficientsFor(
  kind: string,
  freqHz: number,
  gainDb: number,
  q: number,
  sampleRate: number,
): BiquadCoefficients | null {
  if (!Number.isFinite(freqHz) || freqHz <= 0 || freqHz >= sampleRate / 2) {
    return null;
  }
  const w0 = (2 * Math.PI * freqHz) / sampleRate;
  const cw = Math.cos(w0);
  const sw = Math.sin(w0);
  if (kind === "low_pass_1" || kind === "high_pass_1") {
    const k = Math.tan((Math.PI * freqHz) / sampleRate);
    const d = 1 + k;
    const a1 = (k - 1) / d;
    if (kind === "low_pass_1") {
      return { b0: k / d, b1: k / d, b2: 0, a1, a2: 0 };
    }
    return { b0: 1 / d, b1: -1 / d, b2: 0, a1, a2: 0 };
  }
  if (!Number.isFinite(q) || q <= 0) {
    return null;
  }
  const alpha = sw / (2 * q);
  const a = kind === "peaking" || kind === "low_shelf" || kind === "high_shelf"
    ? Math.pow(10, gainDb / 40)
    : 1;
  let b0 = 1;
  let b1 = 0;
  let b2 = 0;
  let a0 = 1;
  let a1 = 0;
  let a2 = 0;
  switch (kind) {
    case "low_shelf": {
      const s = 2 * Math.sqrt(a) * alpha;
      b0 = a * (a + 1 - (a - 1) * cw + s);
      b1 = 2 * a * (a - 1 - (a + 1) * cw);
      b2 = a * (a + 1 - (a - 1) * cw - s);
      a0 = a + 1 + (a - 1) * cw + s;
      a1 = -2 * (a - 1 + (a + 1) * cw);
      a2 = a + 1 + (a - 1) * cw - s;
      break;
    }
    case "high_shelf": {
      const s = 2 * Math.sqrt(a) * alpha;
      b0 = a * (a + 1 + (a - 1) * cw + s);
      b1 = -2 * a * (a - 1 + (a + 1) * cw);
      b2 = a * (a + 1 + (a - 1) * cw - s);
      a0 = a + 1 - (a - 1) * cw + s;
      a1 = 2 * (a - 1 - (a + 1) * cw);
      a2 = a + 1 - (a - 1) * cw - s;
      break;
    }
    case "low_pass":
      b0 = (1 - cw) / 2;
      b1 = 1 - cw;
      b2 = (1 - cw) / 2;
      a0 = 1 + alpha;
      a1 = -2 * cw;
      a2 = 1 - alpha;
      break;
    case "high_pass":
      b0 = (1 + cw) / 2;
      b1 = -(1 + cw);
      b2 = (1 + cw) / 2;
      a0 = 1 + alpha;
      a1 = -2 * cw;
      a2 = 1 - alpha;
      break;
    case "band_pass":
      b0 = alpha;
      b1 = 0;
      b2 = -alpha;
      a0 = 1 + alpha;
      a1 = -2 * cw;
      a2 = 1 - alpha;
      break;
    case "notch":
      b0 = 1;
      b1 = -2 * cw;
      b2 = 1;
      a0 = 1 + alpha;
      a1 = -2 * cw;
      a2 = 1 - alpha;
      break;
    case "all_pass":
      b0 = 1 - alpha;
      b1 = -2 * cw;
      b2 = 1 + alpha;
      a0 = 1 + alpha;
      a1 = -2 * cw;
      a2 = 1 - alpha;
      break;
    case "peaking":
    default:
      b0 = 1 + alpha * a;
      b1 = -2 * cw;
      b2 = 1 - alpha * a;
      a0 = 1 + alpha / a;
      a1 = -2 * cw;
      a2 = 1 - alpha / a;
      break;
  }
  return { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 };
}

function magnitudeAt(coeff: BiquadCoefficients, freqHz: number, sampleRate: number): number {
  const w = (2 * Math.PI * freqHz) / sampleRate;
  const s1 = Math.sin(w);
  const c1 = Math.cos(w);
  const s2 = Math.sin(2 * w);
  const c2 = Math.cos(2 * w);
  const re = coeff.b0 + coeff.b1 * c1 + coeff.b2 * c2;
  const im = -(coeff.b1 * s1 + coeff.b2 * s2);
  const num = Math.hypot(re, im);
  const reD = 1 + coeff.a1 * c1 + coeff.a2 * c2;
  const imD = -(coeff.a1 * s1 + coeff.a2 * s2);
  const den = Math.hypot(reD, imD);
  return den <= 0 || num <= 0 ? 0 : num / den;
}

export function computeFrequencyResponse(
  filters: TuningFilter[],
  state: Pick<TuningState, "preampDb" | "bassDb" | "trebleDb">,
  sampleRate: number,
  includePreamp = true,
  includeShelves = true,
): FrequencyPoint[] {
  const coefficients = filters
    .filter((filter) => filter.on)
    .map((filter) =>
      coefficientsFor(filter.kind, filter.freqHz, filter.gainDb, filter.q, sampleRate),
    )
    .filter((coeff): coeff is BiquadCoefficients => coeff !== null);
  const shelves: BiquadCoefficients[] = [];
  if (includeShelves) {
    if (state.bassDb !== 0) {
      const coeff = coefficientsFor("low_shelf", 120, state.bassDb, 0.707, sampleRate);
      if (coeff) {
        shelves.push(coeff);
      }
    }
    if (state.trebleDb !== 0) {
      const coeff = coefficientsFor("high_shelf", 9_000, state.trebleDb, 0.707, sampleRate);
      if (coeff) {
        shelves.push(coeff);
      }
    }
  }
  const points: FrequencyPoint[] = [];
  for (let index = 0; index < 240; index += 1) {
    const freqHz = 20 * Math.pow(1_000, index / 239);
    let db = includePreamp ? state.preampDb : 0;
    for (const coeff of coefficients) {
      db += 20 * Math.log10(Math.max(1e-9, magnitudeAt(coeff, freqHz, sampleRate)));
    }
    for (const coeff of shelves) {
      db += 20 * Math.log10(Math.max(1e-9, magnitudeAt(coeff, freqHz, sampleRate)));
    }
    points.push({ freqHz, db });
  }
  return points;
}

/* ------------------------------------------------------------------------- */
/* Graph geometry                                                            */
/* ------------------------------------------------------------------------- */

const GRAPH_PLOT_WIDTH = GRAPH_WIDTH - GRAPH_LEFT - GRAPH_RIGHT;
const GRAPH_PLOT_HEIGHT = GRAPH_HEIGHT - GRAPH_TOP - GRAPH_BOTTOM;

export function graphX(freqHz: number): number {
  const ratio = Math.log(Math.max(MIN_FREQ, freqHz) / MIN_FREQ) / Math.log(MAX_FREQ / MIN_FREQ);
  return GRAPH_LEFT + Math.max(0, Math.min(1, ratio)) * GRAPH_PLOT_WIDTH;
}

export function graphY(db: number, range: number = MAX_GAIN): number {
  const clamped = Math.max(-range, Math.min(range, db));
  const ratio = (range - clamped) / (range * 2);
  return GRAPH_TOP + ratio * GRAPH_PLOT_HEIGHT;
}

export function graphPath(points: FrequencyPoint[], range: number = MAX_GAIN): string {
  if (points.length === 0) {
    return "";
  }
  return points
    .map(
      (point, index) =>
        `${index === 0 ? "M" : "L"}${graphX(point.freqHz).toFixed(2)} ${graphY(point.db, range).toFixed(2)}`,
    )
    .join(" ");
}

/* ------------------------------------------------------------------------- */
/* Small shared helpers                                                      */
/* ------------------------------------------------------------------------- */

function mergePresetRows(rows: TuningPreset[]): TuningPreset[] {
  const merged: TuningPreset[] = [];
  const seen = new Set<string>();
  for (const row of rows) {
    const builtin = BUILTIN_PRESETS.find(
      (preset) => preset.id === row.id || preset.id === row.name.toLowerCase(),
    );
    const id = builtin ? builtin.id : row.id ?? row.name;
    if (!id || seen.has(id)) {
      continue;
    }
    seen.add(id);
    merged.push({
      id,
      name: builtin ? builtin.name : row.name,
      builtin: Boolean(builtin || row.builtin),
    });
  }
  for (const preset of BUILTIN_PRESETS) {
    if (!seen.has(preset.id)) {
      seen.add(preset.id);
      merged.push({ id: preset.id, name: preset.name, builtin: true });
    }
  }
  return merged;
}

function bandsForState(state: TuningState, target: TuningChannelTarget): TuningFilter[] {
  const global = state.filters.length > 0 ? state.filters : defaultTuningBands();
  if (target === "all") {
    return global;
  }
  const channel = target === "left" ? 0 : 1;
  const block = state.ifElse.find((entry) => entry.channel === channel);
  return block && block.then.length > 0 ? block.then : global;
}

function stateWithBands(
  state: TuningState,
  target: TuningChannelTarget,
  nextBands: TuningFilter[],
): TuningState {
  if (target === "all") {
    return { ...state, filters: nextBands };
  }
  const channel = target === "left" ? 0 : 1;
  const existing = state.ifElse.findIndex((entry) => entry.channel === channel);
  const ifElse = state.ifElse.map((entry) => ({ ...entry }));
  if (existing >= 0) {
    ifElse[existing] = { ...ifElse[existing], then: nextBands };
  } else {
    ifElse.push({ channel, then: nextBands, else: [] });
  }
  return { ...state, ifElse };
}

/* ------------------------------------------------------------------------- */
/* Frequency response panel                                                  */
/* ------------------------------------------------------------------------- */

interface FrequencyResponsePanelProps {
  bands: TuningFilter[];
  state: TuningState;
  probe: TuningProbe | null;
  backend: TuningResponse | null;
  onBandChange: (index: number, patch: Partial<TuningFilter>) => void;
  onCommit: () => void;
  onClose: () => void;
  /** Custom picker chunk; `null` until loaded. */
  FrFilePicker?: ComponentType<FilePickerModalProps> | null;
  /** Test seam: replaces picker + daemon read with a canned FR text. */
  onPickFrFile?: () => string | null | Promise<string | null>;
  /** Predict `headphone FR + EQ`; absent means that route is offline. */
  onPredictFrCurve?: (
    frText: string,
    includePreamp: boolean,
    includeShelves: boolean,
  ) => Promise<FrPredictionPoint[]>;
}

export function ResponseGraph({
  bands,
  state,
  probe,
  backend,
  onBandChange,
  onCommit,
  onClose,
  FrFilePicker,
  onPickFrFile,
  onPredictFrCurve,
}: FrequencyResponsePanelProps) {
  const [includePreamp, setIncludePreamp] = useState(true);
  const [includeShelves, setIncludeShelves] = useState(true);
  const [dragIndex, setDragIndex] = useState<number | null>(null);
  const [frPoints, setFrPoints] = useState<FrPredictionPoint[]>([]);
  const [frName, setFrName] = useState("");
  const [frBusy, setFrBusy] = useState(false);
  const [frError, setFrError] = useState<string | null>(null);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [showRawFr, setShowRawFr] = useState(true);
  const [showEqCurve, setShowEqCurve] = useState(true);
  const [showPredicted, setShowPredicted] = useState(true);
  const [frSummary, setFrSummary] = useState<FrFileSummary | null>(null);
  const [frDragOver, setFrDragOver] = useState(false);
  const [frNotice, setFrNotice] = useState<string | null>(null);
  const [range, setRange] = useState<12 | 30>(12);
  const frInputRef = useRef<HTMLInputElement | null>(null);
  const svgRef = useRef<SVGSVGElement | null>(null);

  const sampleRate = backend?.sampleRate ?? probe?.sampleRate ?? 48_000;
  const channels = backend?.channels ?? probe?.channels ?? 2;
  const localPoints = useMemo(
    () =>
      computeFrequencyResponse(
        bands,
        state,
        sampleRate,
        includePreamp,
        includeShelves,
      ),
    [bands, state, sampleRate, includePreamp, includeShelves],
  );
  const points = useMemo(() => {
    if (dragIndex === null && includePreamp && includeShelves && backend?.points.length) {
      return backend.points;
    }
    return localPoints;
  }, [backend, dragIndex, includePreamp, includeShelves, localPoints]);
  const peak = points.reduce((value, point) => Math.max(value, point.db), -Infinity);

  useEffect(() => {
    if (dragIndex === null) {
      return;
    }
    const move = (event: PointerEvent) => {
      const rect = svgRef.current?.getBoundingClientRect();
      const width = rect && rect.width > 0 ? rect.width : GRAPH_WIDTH;
      const height = rect && rect.height > 0 ? rect.height : GRAPH_HEIGHT;
      const clientX = Number.isFinite(event.clientX)
        ? event.clientX
        : (rect?.left ?? 0) + width / 2;
      const clientY = Number.isFinite(event.clientY)
        ? event.clientY
        : (rect?.top ?? 0) + height / 2;
      const x = ((clientX - (rect?.left ?? 0)) / width) * GRAPH_WIDTH;
      const y = ((clientY - (rect?.top ?? 0)) / height) * GRAPH_HEIGHT;
      const xRatio = Math.max(0, Math.min(1, (x - GRAPH_LEFT) / GRAPH_PLOT_WIDTH));
      const yRatio = Math.max(0, Math.min(1, (y - GRAPH_TOP) / GRAPH_PLOT_HEIGHT));
      const freqHz = MIN_FREQ * Math.pow(MAX_FREQ / MIN_FREQ, xRatio);
      const gainDb = range - yRatio * range * 2;
      onBandChange(dragIndex, {
        freqHz: clampFrequency(Math.round(freqHz)),
        gainDb: clampTuningDb(Math.round(gainDb * 10) / 10),
      });
    };
    const up = () => {
      setDragIndex(null);
      onCommit();
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    return () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
  }, [dragIndex, onBandChange, onCommit, range]);

  const verticalGrid = [20, 50, 100, 200, 500, 1_000, 2_000, 5_000, 10_000, 20_000];
  const horizontalGrid =
    range === 12 ? [-12, -6, 0, 6, 12] : [-30, -20, -10, 0, 10, 20, 30];

  const rawFrCurve = useMemo(
    () => frPoints.map((point) => ({ freqHz: point.freqHz, db: point.headphoneDb })),
    [frPoints],
  );
  const eqCurve = useMemo(
    () => frPoints.map((point) => ({ freqHz: point.freqHz, db: point.eqDb })),
    [frPoints],
  );
  const predictedCurve = useMemo(
    () => frPoints.map((point) => ({ freqHz: point.freqHz, db: point.predictedDb })),
    [frPoints],
  );
  const frLoaded = frPoints.length > 0;

  const loadFrText = (text: string, name: string) => {
    const trimmed = text.trim();
    if (!trimmed) {
      setFrError("FR 文件为空，请换一个 .txt 频响文件");
      return;
    }
    if (!onPredictFrCurve) {
      setFrError("当前离线，无法预测合成曲线");
      return;
    }
    setFrBusy(true);
    setFrError(null);
    setFrNotice(null);
    const parsed = summarizeFrText(trimmed);
    setFrSummary(parsed.count > 0 ? parsed : null);
    onPredictFrCurve(trimmed, includePreamp, includeShelves)
      .then((next) => {
        if (next.length === 0) {
          setFrError("未能从该文件解析出频响点");
          return;
        }
        setFrPoints(next);
        setFrName(name);
      })
      .catch(() => setFrError("预测失败，请重新导入"))
      .finally(() => setFrBusy(false));
  };

  /** 拖进来的 / 选中的耳机 FR 文件：先读文本，再交给预测与摘要。 */
  const loadFrFile = async (file: File | null) => {
    setFrNotice(null);
    if (!file) {
      return;
    }
    if (!hasAcceptedExtension(file.name)) {
      setFrNotice(EAPO_FILE_REJECT);
      return;
    }
    try {
      const text = await file.text();
      setFrBusy(false);
      loadFrText(text, file.name);
    } catch {
      setFrNotice("读取文件失败，请重试");
    }
  };

  const readPickedFr = async (path: string) => {
    setFrBusy(true);
    setFrError(null);
    setFrNotice(null);
    try {
      const text = await readDaemonTextFile(path);
      setFrBusy(false);
      loadFrText(text, path.replace(/^.*[\\/]/, ""));
    } catch {
      setFrBusy(false);
      setFrError("读取文件失败，请重试");
    }
  };

  const pickFrFile = () => {
    if (onPickFrFile) {
      Promise.resolve(onPickFrFile())
        .then((text) => {
          if (typeof text === "string" && text.trim()) {
            loadFrText(text, "耳机 FR");
          }
        })
        .catch(() => setFrError("读取文件失败"));
      return;
    }
    // 走浏览器自己的文件选择器：WebView2 里原生打开对话框只在 ≤ 2 层手势内
    // 才可靠，所以次级 fallback 才轮到 daemon 目录列表。
    frInputRef.current?.click();
  };

  return (
    <div className="lunac-tuning__overlay" role="dialog" aria-modal="true" aria-label="频响曲线">
      <section className="lunac-tuning__graph-panel">
        <header className="lunac-tuning__panel-head">
          <div>
            <span className="lunac-tuning__kicker">FREQUENCY RESPONSE</span>
            <strong>频响曲线</strong>
          </div>
          <span className="lunac-tuning__spacer" />
          <span className="lunac-tuning__peak" data-testid="tuning-peak-readout">
            {signedDb(Number.isFinite(peak) ? peak : 0)}
          </span>
          <button
            type="button"
            className="lunac-tuning__icon-button"
            aria-label="关闭频响曲线"
            onClick={onClose}
          >
            <svg viewBox="0 0 24 24" aria-hidden="true">
              <path d="M6 6l12 12M18 6L6 18" />
            </svg>
          </button>
        </header>

        <div className="lunac-tuning__graph-tools">
          <input
            ref={frInputRef}
            className="lunac-tuning__file-input"
            type="file"
            aria-label="选择耳机 FR 文件"
            accept={EAPO_ACCEPT}
            onChange={(event) => {
              const file = event.target.files?.[0] ?? null;
              event.target.value = "";
              void loadFrFile(file);
            }}
          />
          <div
            className="lunac-tuning__graph-range"
            role="radiogroup"
            aria-label="频响纵轴范围"
          >
            {([12, 30] as const).map((option) => (
              <button
                key={option}
                type="button"
                role="radio"
                aria-checked={range === option}
                aria-label={`频响纵轴 ±${option} dB`}
                className="lunac-tuning__segment lunac-tuning__inline-curve-option"
                data-active={range === option ? "true" : "false"}
                onClick={() => setRange(option)}
              >
                {`±${option} dB`}
              </button>
            ))}
          </div>
          {frSummary ? (
            <span className="lunac-tuning__effect-hint" data-testid="tuning-fr-summary">
              {`${frSummary.count} 点 · ${Math.round(frSummary.minFreqHz ?? 0)} - ${Math.round(
                frSummary.maxFreqHz ?? 0,
              )} Hz`}
            </span>
          ) : null}
          {frLoaded ? (
            <button
              type="button"
              className="lunac-tuning__mini-button"
              aria-label="清除 FR"
              onClick={() => {
                setFrPoints([]);
                setFrName("");
                setFrError(null);
                setFrNotice(null);
                setFrSummary(null);
              }}
            >
              清除 FR
            </button>
          ) : null}
          {frLoaded ? (
            <>
              <label className="lunac-tuning__check">
                <input
                  type="checkbox"
                  aria-label="原始耳机 FR"
                  checked={showRawFr}
                  onChange={(event) => setShowRawFr(event.target.checked)}
                />
                <span>原始耳机 FR</span>
              </label>
              <label className="lunac-tuning__check">
                <input
                  type="checkbox"
                  aria-label="EQ 曲线"
                  checked={showEqCurve}
                  onChange={(event) => setShowEqCurve(event.target.checked)}
                />
                <span>EQ 曲线</span>
              </label>
              <label className="lunac-tuning__check">
                <input
                  type="checkbox"
                  aria-label="预测合成曲线"
                  checked={showPredicted}
                  onChange={(event) => setShowPredicted(event.target.checked)}
                />
                <span>预测合成曲线</span>
              </label>
              <span className="lunac-tuning__graph-source" data-testid="tuning-fr-source">
                {frName}
              </span>
            </>
          ) : null}
          {frError ? (
            <span className="lunac-tuning__graph-error" role="status">
              {frError}
            </span>
          ) : null}
          {frNotice ? (
            <span className="lunac-tuning__graph-error" role="status">
              {frNotice}
            </span>
          ) : null}
        </div>

        <div
          className="lunac-tuning__dropzone lunac-tuning__dropzone--bar"
          data-drag={frDragOver ? "true" : "false"}
          onDragOver={(event) => {
            event.preventDefault();
            setFrDragOver(true);
          }}
          onDragLeave={() => setFrDragOver(false)}
          onDrop={(event) => {
            event.preventDefault();
            setFrDragOver(false);
            void loadFrFile(event.dataTransfer?.files?.[0] ?? null);
          }}
        >
          <button
            type="button"
            className="lunac-tuning__mini-button"
            aria-label="导入耳机 FR"
            disabled={frBusy}
            onClick={pickFrFile}
          >
            {frBusy ? "解析中" : "导入耳机 FR"}
          </button>
          <span className="lunac-tuning__dropzone-hint">
            {frSummary
              ? `${frSummary.count} 个频响点，可直接拖入替换`
              : "拖入耳机 FR 文件（.txt / .csv / .fr）"}
          </span>
        </div>

        <div className="lunac-tuning__graph-body">
          <svg
            ref={svgRef}
            className="lunac-tuning__graph"
            viewBox={`0 0 ${GRAPH_WIDTH} ${GRAPH_HEIGHT}`}
            role="img"
            aria-label="交互式频率响应曲线"
            data-testid="tuning-response-graph"
          >
            <defs>
              {/* SVG id 刻意不带 `lunac-` 前缀（同 MusicWindow 的约定）：它们不是
                  CSS 类名，静态检查会把它当成「写了类名却没写样式」的钩子。 */}
              <linearGradient id="tuning-curve-grad" x1="0%" y1="0%" x2="100%" y2="0%">
                <stop offset="0%" stopColor="var(--lunac-tuning-slate)" />
                <stop offset="55%" stopColor="var(--lunac-tuning-silver)" />
                <stop offset="100%" stopColor="var(--lunac-tuning-slate-light)" />
              </linearGradient>
              <filter id="tuning-curve-glow" x="-20%" y="-40%" width="140%" height="180%">
                <feGaussianBlur stdDeviation="3" result="blur" />
                <feMerge>
                  <feMergeNode in="blur" />
                  <feMergeNode in="SourceGraphic" />
                </feMerge>
              </filter>
            </defs>

            <rect
              x={GRAPH_LEFT}
              y={GRAPH_TOP}
              width={GRAPH_PLOT_WIDTH}
              height={GRAPH_PLOT_HEIGHT}
              className="lunac-tuning__graph-bg"
            />

            {verticalGrid.map((freq) => (
              <line
                key={`v-${freq}`}
                x1={graphX(freq)}
                x2={graphX(freq)}
                y1={GRAPH_TOP}
                y2={GRAPH_TOP + GRAPH_PLOT_HEIGHT}
                className="lunac-tuning__graph-grid"
              />
            ))}
            {horizontalGrid.map((db) => (
              <g key={`h-${db}`}>
                <line
                  x1={GRAPH_LEFT}
                  x2={GRAPH_LEFT + GRAPH_PLOT_WIDTH}
                  y1={graphY(db, range)}
                  y2={graphY(db, range)}
                  className={
                    db === 0
                      ? "lunac-tuning__graph-grid lunac-tuning__graph-grid--zero"
                      : "lunac-tuning__graph-grid"
                  }
                />
                <text
                  x={GRAPH_LEFT - 8}
                  y={graphY(db, range) + 3}
                  className="lunac-tuning__graph-axis"
                  textAnchor="end"
                >
                  {db > 0 ? `+${db}` : db}
                </text>
              </g>
            ))}
            {verticalGrid.map((freq) => (
              <text
                key={`label-${freq}`}
                x={graphX(freq)}
                y={GRAPH_TOP + GRAPH_PLOT_HEIGHT + 18}
                className="lunac-tuning__graph-axis"
                textAnchor="middle"
              >
                {freq >= 1_000 ? `${freq / 1_000}k` : freq}
              </text>
            ))}

            <path
              d={graphPath(points, range)}
              className="lunac-tuning__graph-curve"
              filter="url(#tuning-curve-glow)"
            />

            {frLoaded && showRawFr ? (
              <path
                d={graphPath(rawFrCurve, range)}
                className="lunac-tuning__graph-curve lunac-tuning__graph-curve--raw"
                data-testid="tuning-curve-raw-fr"
              />
            ) : null}
            {frLoaded && showEqCurve ? (
              <path
                d={graphPath(eqCurve, range)}
                className="lunac-tuning__graph-curve lunac-tuning__graph-curve--eq"
                data-testid="tuning-curve-eq"
              />
            ) : null}
            {frLoaded && showPredicted ? (
              <path
                d={graphPath(predictedCurve, range)}
                className="lunac-tuning__graph-curve lunac-tuning__graph-curve--predicted"
                data-testid="tuning-curve-predicted"
              />
            ) : null}

            {bands.map((filter, index) => (
              <g key={filter.id}>
                <circle
                  cx={graphX(filter.freqHz)}
                  cy={graphY(filter.gainDb, range)}
                  r={7}
                  className="lunac-tuning__graph-dot"
                  data-testid={`tuning-graph-dot-${index}`}
                  onPointerDown={(event) => {
                    event.preventDefault();
                    setDragIndex(index);
                  }}
                />
                <circle
                  cx={graphX(filter.freqHz)}
                  cy={graphY(filter.gainDb, range)}
                  r={2.4}
                  className="lunac-tuning__graph-dot-core"
                  aria-hidden="true"
                />
              </g>
            ))}
          </svg>

          <footer className="lunac-tuning__graph-foot">
            <span>{`${(sampleRate / 1_000).toFixed(1)} kHz · ${channels} ch`}</span>
            <span className="lunac-tuning__spacer" />
            <label className="lunac-tuning__check">
              <input
                type="checkbox"
                checked={includePreamp}
                onChange={(event) => setIncludePreamp(event.target.checked)}
              />
              <span>包含总增益</span>
            </label>
            <label className="lunac-tuning__check">
              <input
                type="checkbox"
                checked={includeShelves}
                onChange={(event) => setIncludeShelves(event.target.checked)}
              />
              <span>包含低高音</span>
            </label>
          </footer>
        </div>
      </section>

      {FrFilePicker ? (
        <FrFilePicker
          open={pickerOpen}
          title="导入耳机 FR"
          initialPath="~/Downloads"
          loadEntries={loadTuningPickerEntries}
          directoryMode={false}
          multiSelect={false}
          allowFolders={false}
          pickMode="file"
          onClose={() => setPickerOpen(false)}
          onAttach={(entries) => {
            const entry = entries[0];
            setPickerOpen(false);
            if (entry?.path) {
              void readPickedFr(entry.path);
            }
          }}
        />
      ) : null}
    </div>
  );
}

/* ------------------------------------------------------------------------- */
/* Metallic-knob effects panel                                               */
/* ------------------------------------------------------------------------- */

interface EffectsPanelProps {
  state: TuningState;
  onDelayChange: (value: number, commit?: boolean) => void;
  onConvolutionChange: (value: string | null, commit?: boolean) => void;
  onToggleCopy: (from: number, to: number) => void;
  onPhase2Change: (patch: Partial<TuningState>, commit?: boolean) => void;
  onClose: () => void;
}

function EffectsPanel({
  state,
  onDelayChange,
  onConvolutionChange,
  onToggleCopy,
  onPhase2Change,
  onClose,
}: EffectsPanelProps) {
  const [drag, setDrag] = useState<{ startY: number; startValue: number } | null>(null);
  const stateRef = useRef(state);
  stateRef.current = state;

  useEffect(() => {
    if (!drag) {
      return;
    }
    const move = (event: PointerEvent) => {
      const delta = drag.startY - event.clientY;
      onDelayChange(clampDelay(drag.startValue + delta * 10));
    };
    const up = () => {
      setDrag(null);
      onDelayChange(stateRef.current.delayMs, true);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    return () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
  }, [drag, onDelayChange]);

  const rotation = -135 + (clampDelay(state.delayMs) / MAX_DELAY) * 270;
  const copy = (from: number, to: number) =>
    state.channelCopy.some((entry) => entry.from === from && entry.to === to);
  const balance = clampBalance(state.balance ?? 0);
  const crossfeedMode = state.crossfeedMode ?? "off";
  const stereoWidth = clampStereoWidth(state.stereoWidth ?? 1);
  const limiter = state.limiter ?? DEFAULT_LIMITER;
  const loudness = state.loudness ?? DEFAULT_LOUDNESS;
  const tubeWarmth = state.tubeWarmth ?? DEFAULT_TUBE_WARMTH;
  const subBass = state.subBass ?? DEFAULT_SUB_BASS;
  const stereoWidthLabel =
    stereoWidth < 0.995
      ? `${Math.round(stereoWidth * 100)}% 单声道`
      : stereoWidth > 1.005
        ? `${Math.round(stereoWidth * 100)}% 展宽`
        : "100% 原声";

  return (
    <div className="lunac-tuning__overlay" role="dialog" aria-modal="true" aria-label="效果器面板">
      <section className="lunac-tuning__effects-panel">
        <header className="lunac-tuning__panel-head">
          <div>
            <span className="lunac-tuning__kicker">METALLIC EFFECTS</span>
            <strong>效果器面板</strong>
          </div>
          <span className="lunac-tuning__spacer" />
          <button
            type="button"
            className="lunac-tuning__icon-button"
            aria-label="关闭效果器面板"
            onClick={onClose}
          >
            <svg viewBox="0 0 24 24" aria-hidden="true">
              <path d="M6 6l12 12M18 6L6 18" />
            </svg>
          </button>
        </header>

        <div className="lunac-tuning__effects-grid">
          <section className="lunac-tuning__effect-card">
            <span className="lunac-tuning__effect-label">延迟与声道对时</span>
            <div className="lunac-tuning__delay-knob-row">
              <div
                className="lunac-tuning__knob"
                role="slider"
                tabIndex={0}
                aria-label="全局延迟"
                aria-valuemin={0}
                aria-valuemax={MAX_DELAY}
                aria-valuenow={Math.round(state.delayMs)}
                data-testid="tuning-delay-knob"
                onPointerDown={(event) => {
                  event.preventDefault();
                  setDrag({ startY: event.clientY, startValue: state.delayMs });
                }}
                onContextMenu={(event) => {
                  event.preventDefault();
                  onDelayChange(0, true);
                }}
                onKeyDown={(event: ReactKeyboardEvent<HTMLDivElement>) => {
                  if (event.key === "ArrowUp" || event.key === "ArrowRight") {
                    event.preventDefault();
                    onDelayChange(clampDelay(state.delayMs + 10), true);
                  } else if (event.key === "ArrowDown" || event.key === "ArrowLeft") {
                    event.preventDefault();
                    onDelayChange(clampDelay(state.delayMs - 10), true);
                  }
                }}
              >
                <span
                  className="lunac-tuning__knob-dial"
                  style={{ transform: `rotate(${rotation}deg)` }}
                  aria-hidden="true"
                >
                  <span className="lunac-tuning__knob-marker" />
                </span>
              </div>
              <div className="lunac-tuning__delay-meta">
                <span className="lunac-tuning__effect-sublabel">全局延迟</span>
                <DraftNumberInput
                  className="lunac-tuning__delay-input"
                  aria-label="全局延迟数值"
                  min={0}
                  max={MAX_DELAY}
                  step={10}
                  value={Math.round(state.delayMs)}
                  clamp={clampDelay}
                  format={(v) => String(Math.round(v))}
                  onCommit={(next) => onDelayChange(clampDelay(next))}
                />
                <span className="lunac-tuning__effect-hint">上下拖动，右键归零</span>
              </div>
            </div>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">左声道延迟 us</span>
              <input
                className="lunac-tuning__range"
                aria-label="左声道延迟 us 滑杆"
                type="range"
                min={0}
                max={50_000}
                step={10}
                value={clampMicroDelayUs(state.leftDelayUs ?? 0)}
                onChange={(event) =>
                  onPhase2Change({
                    leftDelayUs: clampMicroDelayUs(Number(event.target.value)),
                  })
                }
              />
              <DraftNumberInput
                className="lunac-tuning__number"
                aria-label="左声道延迟数值"
                min={0}
                max={50_000}
                step={10}
                value={clampMicroDelayUs(state.leftDelayUs ?? 0)}
                clamp={clampMicroDelayUs}
                format={(v) => String(Math.round(v))}
                onCommit={(next) =>
                  onPhase2Change({ leftDelayUs: clampMicroDelayUs(next) })
                }
              />
            </div>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">右声道延迟 us</span>
              <input
                className="lunac-tuning__range"
                aria-label="右声道延迟 us 滑杆"
                type="range"
                min={0}
                max={50_000}
                step={10}
                value={clampMicroDelayUs(state.rightDelayUs ?? 0)}
                onChange={(event) =>
                  onPhase2Change({
                    rightDelayUs: clampMicroDelayUs(Number(event.target.value)),
                  })
                }
              />
              <DraftNumberInput
                className="lunac-tuning__number"
                aria-label="右声道延迟数值"
                min={0}
                max={50_000}
                step={10}
                value={clampMicroDelayUs(state.rightDelayUs ?? 0)}
                clamp={clampMicroDelayUs}
                format={(v) => String(Math.round(v))}
                onCommit={(next) =>
                  onPhase2Change({ rightDelayUs: clampMicroDelayUs(next) })
                }
              />
            </div>
            <span className="lunac-tuning__effect-hint">0 - 50000 us，用于耳机与音箱的声道对时</span>
          </section>

          <section className="lunac-tuning__effect-card">
            <span className="lunac-tuning__effect-label">声道复制与阻尼平衡</span>
            <div className="lunac-tuning__copy-matrix">
              <label className="lunac-tuning__check">
                <input
                  type="checkbox"
                  aria-label="声道复制 L R"
                  checked={copy(0, 1)}
                  onChange={() => onToggleCopy(0, 1)}
                />
                <span>L → R</span>
              </label>
              <label className="lunac-tuning__check">
                <input
                  type="checkbox"
                  aria-label="声道复制 R L"
                  checked={copy(1, 0)}
                  onChange={() => onToggleCopy(1, 0)}
                />
                <span>R → L</span>
              </label>
            </div>
            <span className="lunac-tuning__effect-sublabel">立体声平衡</span>
            <div className="lunac-tuning__phase-row">
              <input
                className="lunac-tuning__range"
                aria-label="立体声平衡"
                type="range"
                min={-1}
                max={1}
                step={0.01}
                value={balance}
                onChange={(event) =>
                  onPhase2Change({ balance: clampBalance(Number(event.target.value)) })
                }
              />
              <DraftNumberInput
                className="lunac-tuning__number"
                aria-label="立体声平衡数值"
                min={-1}
                max={1}
                step={0.05}
                value={balance}
                clamp={clampBalance}
                format={(v) => String(Number(v.toFixed(2)))}
                onCommit={(next) => onPhase2Change({ balance: clampBalance(next) })}
              />
              <span className="lunac-tuning__phase-value" data-testid="tuning-balance-value">
                {balance < -0.005 ? "偏左" : balance > 0.005 ? "偏右" : "居中"}
              </span>
            </div>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">左声道阻尼</span>
              <input
                className="lunac-tuning__range"
                aria-label="左声道阻尼"
                type="range"
                min={-30}
                max={0}
                step={0.5}
                value={clampDampingDb(state.leftDampingDb ?? 0)}
                onChange={(event) =>
                  onPhase2Change({
                    leftDampingDb: clampDampingDb(Number(event.target.value)),
                  })
                }
              />
              <span className="lunac-tuning__phase-value">
                {signedDb(clampDampingDb(state.leftDampingDb ?? 0), 1)}
              </span>
            </div>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">右声道阻尼</span>
              <input
                className="lunac-tuning__range"
                aria-label="右声道阻尼"
                type="range"
                min={-30}
                max={0}
                step={0.5}
                value={clampDampingDb(state.rightDampingDb ?? 0)}
                onChange={(event) =>
                  onPhase2Change({
                    rightDampingDb: clampDampingDb(Number(event.target.value)),
                  })
                }
              />
              <span className="lunac-tuning__phase-value">
                {signedDb(clampDampingDb(state.rightDampingDb ?? 0), 1)}
              </span>
            </div>
          </section>

          <section className="lunac-tuning__effect-card">
            <span className="lunac-tuning__effect-label">耳机交叉馈送 Crossfeed</span>
            <div
              className="lunac-tuning__segmented"
              role="radiogroup"
              aria-label="交叉馈送模式"
            >
              {(
                [
                  { id: "off", label: "关闭" },
                  { id: "jan_meier", label: "Jan Meier" },
                  { id: "chu_moy", label: "Chu Moy" },
                ] as const
              ).map((option) => (
                <button
                  key={option.id}
                  type="button"
                  role="radio"
                  aria-checked={crossfeedMode === option.id}
                  aria-label={`交叉馈送 ${option.label}`}
                  className="lunac-tuning__segment"
                  data-active={crossfeedMode === option.id ? "true" : "false"}
                  onClick={() => onPhase2Change({ crossfeedMode: option.id }, true)}
                >
                  {option.label}
                </button>
              ))}
            </div>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">交叉馈送强度</span>
              <input
                className="lunac-tuning__range"
                aria-label="交叉馈送强度"
                type="range"
                min={0}
                max={100}
                step={1}
                disabled={crossfeedMode === "off"}
                value={Math.round(clampUnit(state.crossfeedStrength ?? 0.5) * 100)}
                onChange={(event) =>
                  onPhase2Change({
                    crossfeedStrength: clampUnit(Number(event.target.value) / 100),
                  })
                }
              />
              <span className="lunac-tuning__phase-value">
                {Math.round(clampUnit(state.crossfeedStrength ?? 0.5) * 100)}%
              </span>
            </div>
            <span className="lunac-tuning__effect-sublabel">立体声加宽</span>
            <div className="lunac-tuning__phase-row">
              <input
                className="lunac-tuning__range"
                aria-label="立体声加宽"
                type="range"
                min={0}
                max={200}
                step={1}
                value={Math.round(stereoWidth * 100)}
                onChange={(event) =>
                  onPhase2Change({
                    stereoWidth: clampStereoWidth(Number(event.target.value) / 100),
                  })
                }
              />
              <span className="lunac-tuning__phase-value" data-testid="tuning-stereo-width-value">
                {stereoWidthLabel}
              </span>
            </div>
            <span className="lunac-tuning__effect-hint">0% 单声道，100% 原声，200% 展宽</span>
          </section>

          <section className="lunac-tuning__effect-card">
            <header className="lunac-tuning__effect-head">
              <span className="lunac-tuning__effect-label">限幅与动态压缩</span>
              <button
                type="button"
                className="lunac-tuning__segmented-toggle"
                aria-label="限幅与动态压缩开关"
                aria-pressed={limiter.enabled}
                data-active={limiter.enabled ? "true" : "false"}
                onClick={() =>
                  onPhase2Change({ limiter: { ...limiter, enabled: !limiter.enabled } }, true)
                }
              >
                {limiter.enabled ? "启用" : "旁通"}
              </button>
            </header>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">峰值天花板</span>
              <input
                className="lunac-tuning__range"
                aria-label="限幅峰值天花板"
                type="range"
                min={-6}
                max={0}
                step={0.1}
                disabled={!limiter.enabled}
                value={limiter.ceilingDb}
                onChange={(event) =>
                  onPhase2Change({
                    limiter: {
                      ...limiter,
                      ceilingDb: clampMasterDb(Number(event.target.value), -6, 0),
                    },
                  })
                }
              />
              <span className="lunac-tuning__phase-value">
                {signedDb(limiter.ceilingDb, 1)}
              </span>
            </div>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">压缩阈值</span>
              <input
                className="lunac-tuning__range"
                aria-label="限幅压缩阈值"
                type="range"
                min={-40}
                max={0}
                step={0.5}
                disabled={!limiter.enabled}
                value={limiter.thresholdDb}
                onChange={(event) =>
                  onPhase2Change({
                    limiter: {
                      ...limiter,
                      thresholdDb: clampMasterDb(Number(event.target.value), -40, 0),
                    },
                  })
                }
              />
              <span className="lunac-tuning__phase-value">
                {signedDb(limiter.thresholdDb, 1)}
              </span>
            </div>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">压缩比</span>
              <input
                className="lunac-tuning__range"
                aria-label="限幅压缩比"
                type="range"
                min={1}
                max={20}
                step={0.5}
                disabled={!limiter.enabled}
                value={limiter.ratio}
                onChange={(event) =>
                  onPhase2Change({
                    limiter: {
                      ...limiter,
                      ratio: clampMasterDb(Number(event.target.value), 1, 20),
                    },
                  })
                }
              />
              <span className="lunac-tuning__phase-value">{`${limiter.ratio.toFixed(1)} : 1`}</span>
            </div>
            <span className="lunac-tuning__effect-hint">阈值以上按压缩比收敛，天花板为绝对峰值</span>
          </section>

          <section className="lunac-tuning__effect-card">
            <span className="lunac-tuning__effect-label">IR 卷积</span>
            <div className="lunac-tuning__ir-row">
              <input
                className="lunac-tuning__text-input"
                aria-label="IR 卷积路径"
                placeholder="选择 .wav 脉冲响应"
                value={state.convolution ?? ""}
                onChange={(event) => onConvolutionChange(event.target.value)}
              />
              <button
                type="button"
                className="lunac-tuning__mini-button"
                aria-label="清除 IR"
                onClick={() => onConvolutionChange(null, true)}
              >
                清除
              </button>
            </div>
            <span className="lunac-tuning__effect-hint">单声道 WAV，采样率需与当前流一致</span>
          </section>

          <section className="lunac-tuning__effect-card">
            <header className="lunac-tuning__effect-head">
              <span className="lunac-tuning__effect-label">等响度补偿</span>
              <button
                type="button"
                className="lunac-tuning__segmented-toggle"
                aria-label="等响度补偿开关"
                aria-pressed={loudness.enabled}
                data-active={loudness.enabled ? "true" : "false"}
                onClick={() =>
                  onPhase2Change(
                    { loudness: { ...loudness, enabled: !loudness.enabled } },
                    true,
                  )
                }
              >
                {loudness.enabled ? "启用" : "旁通"}
              </button>
            </header>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">补偿强度</span>
              <input
                className="lunac-tuning__range"
                aria-label="等响度补偿强度"
                type="range"
                min={0}
                max={100}
                step={1}
                disabled={!loudness.enabled}
                value={Math.round(clampUnit(loudness.amount) * 100)}
                onChange={(event) =>
                  onPhase2Change({
                    loudness: {
                      ...loudness,
                      amount: clampUnit(Number(event.target.value) / 100),
                    },
                  })
                }
              />
              <span className="lunac-tuning__phase-value">
                {`${Math.round(clampUnit(loudness.amount) * 100)}%`}
              </span>
            </div>
            <span className="lunac-tuning__effect-hint">低电平下柔和补偿低频与高频听感</span>
          </section>

          <section className="lunac-tuning__effect-card">
            <header className="lunac-tuning__effect-head">
              <span className="lunac-tuning__effect-label">电子管温润染色</span>
              <button
                type="button"
                className="lunac-tuning__segmented-toggle"
                aria-label="电子管温润染色开关"
                aria-pressed={tubeWarmth.enabled}
                data-active={tubeWarmth.enabled ? "true" : "false"}
                onClick={() =>
                  onPhase2Change(
                    { tubeWarmth: { ...tubeWarmth, enabled: !tubeWarmth.enabled } },
                    true,
                  )
                }
              >
                {tubeWarmth.enabled ? "启用" : "旁通"}
              </button>
            </header>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">驱动量</span>
              <input
                className="lunac-tuning__range"
                aria-label="电子管驱动量"
                type="range"
                min={0}
                max={100}
                step={1}
                disabled={!tubeWarmth.enabled}
                value={Math.round(clampUnit(tubeWarmth.drive) * 100)}
                onChange={(event) =>
                  onPhase2Change({
                    tubeWarmth: {
                      ...tubeWarmth,
                      drive: clampUnit(Number(event.target.value) / 100),
                    },
                  })
                }
              />
              <span className="lunac-tuning__phase-value">
                {`${Math.round(clampUnit(tubeWarmth.drive) * 100)}%`}
              </span>
            </div>
            <span className="lunac-tuning__effect-hint">轻微不对称软削波，偶次谐波润色</span>
          </section>

          <section className="lunac-tuning__effect-card">
            <header className="lunac-tuning__effect-head">
              <span className="lunac-tuning__effect-label">超低频激励</span>
              <button
                type="button"
                className="lunac-tuning__segmented-toggle"
                aria-label="超低频激励开关"
                aria-pressed={subBass.enabled}
                data-active={subBass.enabled ? "true" : "false"}
                onClick={() =>
                  onPhase2Change({ subBass: { ...subBass, enabled: !subBass.enabled } }, true)
                }
              >
                {subBass.enabled ? "启用" : "旁通"}
              </button>
            </header>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">激励强度</span>
              <input
                className="lunac-tuning__range"
                aria-label="超低频激励强度"
                type="range"
                min={0}
                max={100}
                step={1}
                disabled={!subBass.enabled}
                value={Math.round(clampUnit(subBass.amount) * 100)}
                onChange={(event) =>
                  onPhase2Change({
                    subBass: {
                      ...subBass,
                      amount: clampUnit(Number(event.target.value) / 100),
                    },
                  })
                }
              />
              <span className="lunac-tuning__phase-value">
                {`${Math.round(clampUnit(subBass.amount) * 100)}%`}
              </span>
            </div>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">低通截止</span>
              <input
                className="lunac-tuning__range"
                aria-label="超低频低通截止"
                type="range"
                min={40}
                max={160}
                step={1}
                disabled={!subBass.enabled}
                value={subBass.cutoffHz}
                onChange={(event) =>
                  onPhase2Change({
                    subBass: {
                      ...subBass,
                      cutoffHz: clampMasterDb(Number(event.target.value), 40, 160),
                    },
                  })
                }
              />
              <span className="lunac-tuning__phase-value">{`${Math.round(subBass.cutoffHz)} Hz`}</span>
            </div>
            <span className="lunac-tuning__effect-hint">提升下潜而不轰头，截止频率缺省 85 Hz</span>
          </section>
        </div>
      </section>
    </div>
  );
}

/* ------------------------------------------------------------------------- */
/* Main window                                                               */
/* ------------------------------------------------------------------------- */

/* ------------------------------------------------------------------------- */
/* Inline live frequency response curve                                      */
/* ------------------------------------------------------------------------- */

const INLINE_W = 760;
const INLINE_H = 150;
const INLINE_PAD_X = 12;
const INLINE_PAD_Y = 14;
const INLINE_TIP_W = 186;
const INLINE_TIP_H = 40;

function inlineGraphX(freqHz: number, width: number = INLINE_W): number {
  const ratio =
    Math.log(Math.max(MIN_FREQ, freqHz) / MIN_FREQ) / Math.log(MAX_FREQ / MIN_FREQ);
  return INLINE_PAD_X + Math.max(0, Math.min(1, ratio)) * (width - INLINE_PAD_X * 2);
}

function inlineGraphY(db: number, range: number, height: number = INLINE_H): number {
  const clamped = Math.max(-range, Math.min(range, db));
  const ratio = (range - clamped) / (range * 2);
  return INLINE_PAD_Y + ratio * (height - INLINE_PAD_Y * 2);
}

function formatHzLabel(value: number): string {
  if (value >= 1_000) {
    const k = value / 1_000;
    return `${k >= 10 ? k.toFixed(0) : k.toFixed(1)} kHz`;
  }
  return `${Math.round(value)} Hz`;
}

interface InlineResponseCurveProps {
  bands: TuningFilter[];
  state: TuningState;
  sampleRate: number;
  onBandChange: (index: number, patch: Partial<TuningFilter>) => void;
  onOpenFull: () => void;
}

/**
 * 中央内嵌的精简频响曲线：默认 ±12 dB，可一键切到 ±30 dB；拖拽控制点改增益，
 * 在控制点上滚轮直接改 Q，悬停 / 拖拽时显示 Freq / dB / Q 精确读数。
 */
function InlineResponseCurve({
  bands,
  state,
  sampleRate,
  onBandChange,
  onOpenFull,
}: InlineResponseCurveProps) {
  const [range, setRange] = useState<12 | 30>(12);
  const [dragIndex, setDragIndex] = useState<number | null>(null);
  const [hoverIndex, setHoverIndex] = useState<number | null>(null);
  const [viewSize, setViewSize] = useState({ w: INLINE_W, h: INLINE_H });
  const svgRef = useRef<SVGSVGElement | null>(null);
  const canvasRef = useRef<HTMLDivElement | null>(null);

  // viewBox 始终等于容器真实像素尺寸：控制点永远是正圆，曲线不被拉伸。
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) {
      return;
    }
    const measure = () => {
      const rect = canvas.getBoundingClientRect();
      const w = Math.round(rect.width);
      const h = Math.round(rect.height);
      if (w > 0 && h > 0) {
        setViewSize((prev) => (prev.w === w && prev.h === h ? prev : { w, h }));
      }
    };
    measure();
    if (typeof ResizeObserver === "undefined") {
      window.addEventListener("resize", measure);
      return () => window.removeEventListener("resize", measure);
    }
    const observer = new ResizeObserver(measure);
    observer.observe(canvas);
    return () => observer.disconnect();
  }, []);

  const viewW = viewSize.w;
  const viewH = viewSize.h;
  const px = (freqHz: number) => inlineGraphX(freqHz, viewW);
  const py = (db: number) => inlineGraphY(db, range, viewH);

  const points = useMemo(
    () => computeFrequencyResponse(bands, state, sampleRate, true, true),
    [bands, state, sampleRate],
  );
  const curvePath = points
    .map(
      (point, index) =>
        `${index === 0 ? "M" : "L"}${px(point.freqHz).toFixed(2)} ${py(point.db).toFixed(2)}`,
    )
    .join(" ");

  useEffect(() => {
    if (dragIndex === null) {
      return;
    }
    const move = (event: PointerEvent) => {
      const svg = svgRef.current;
      if (!svg) {
        return;
      }
      const rect = svg.getBoundingClientRect();
      if (rect.height <= 0) {
        return;
      }
      const yRatio = (event.clientY - rect.top) / rect.height;
      const plotY = (yRatio * viewH - INLINE_PAD_Y) / Math.max(1, viewH - INLINE_PAD_Y * 2);
      onBandChange(dragIndex, { gainDb: clampTuningDb(range - plotY * range * 2) });
    };
    const up = () => setDragIndex(null);
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    return () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
  }, [dragIndex, onBandChange, range, viewH]);

  const readoutIndex = dragIndex ?? hoverIndex;
  const readout = readoutIndex === null ? null : bands[readoutIndex] ?? null;
  const readoutX = readout ? px(readout.freqHz) : 0;
  const readoutY = readout ? py(readout.gainDb) : 0;
  const tipX = Math.max(4, Math.min(viewW - INLINE_TIP_W - 4, readoutX + 12));
  const tipY = Math.max(2, Math.min(viewH - INLINE_TIP_H - 2, readoutY - INLINE_TIP_H - 8));

  return (
    <section className="lunac-tuning__inline-curve" aria-label="实时频响曲线">
      <header className="lunac-tuning__inline-curve-head">
        <span className="lunac-tuning__inline-curve-title">实时频响</span>
        <div
          className="lunac-tuning__inline-curve-range"
          role="radiogroup"
          aria-label="频响纵轴范围"
        >
          {([12, 30] as const).map((option) => (
            <button
              key={option}
              type="button"
              role="radio"
              aria-checked={range === option}
              aria-label={`频响纵轴 ±${option} dB`}
              className="lunac-tuning__segment lunac-tuning__inline-curve-option"
              data-active={range === option ? "true" : "false"}
              onClick={() => setRange(option)}
            >
              {`±${option} dB`}
            </button>
          ))}
        </div>
        <span className="lunac-tuning__spacer" />
        <button
          type="button"
          className="lunac-tuning__mini-button"
          aria-label="展开精调曲线"
          onClick={onOpenFull}
        >
          精调 / FR 拟合
        </button>
      </header>
      <div className="lunac-tuning__inline-curve-canvas" ref={canvasRef}>
        <svg
          ref={svgRef}
          className="lunac-tuning__inline-curve-svg"
          viewBox={`0 0 ${viewW} ${viewH}`}
          role="img"
          aria-label="实时频率响应曲线"
        >
          <rect
            className="lunac-tuning__inline-curve-bg"
            x={0}
            y={0}
            width={viewW}
            height={viewH}
          />
          {[-range, -range / 2, 0, range / 2, range].map((db) => (
            <line
              key={`db-${db}`}
              className={
                db === 0
                  ? "lunac-tuning__inline-curve-grid lunac-tuning__inline-curve-grid--zero"
                  : "lunac-tuning__inline-curve-grid"
              }
              x1={INLINE_PAD_X}
              x2={viewW - INLINE_PAD_X}
              y1={py(db)}
              y2={py(db)}
            />
          ))}
          {[100, 1_000, 10_000].map((freqHz) => (
            <line
              key={`freq-${freqHz}`}
              className="lunac-tuning__inline-curve-grid"
              x1={px(freqHz)}
              x2={px(freqHz)}
              y1={INLINE_PAD_Y}
              y2={viewH - INLINE_PAD_Y}
            />
          ))}
          <path className="lunac-tuning__inline-curve-path" d={curvePath} />
          {bands.map((band, index) => (
            <circle
              key={band.id}
              className="lunac-tuning__inline-curve-dot"
              data-on={band.on ? "true" : "false"}
              data-active={
                dragIndex === index || hoverIndex === index ? "true" : "false"
              }
              cx={px(band.freqHz)}
              cy={py(band.gainDb)}
              r={dragIndex === index || hoverIndex === index ? 6.5 : 4.5}
              onPointerEnter={() => setHoverIndex(index)}
              onPointerLeave={() =>
                setHoverIndex((current) => (current === index ? null : current))
              }
              onPointerDown={(event) => {
                event.preventDefault();
                setDragIndex(index);
              }}
              onDoubleClick={() => onBandChange(index, { gainDb: 0 })}
              onWheel={(event) => {
                const factor = event.deltaY > 0 ? 0.9 : 1.1;
                onBandChange(index, {
                  q: Math.max(0.1, Math.min(18, band.q * factor)),
                });
              }}
            />
          ))}
        </svg>
        {readout ? (
          <div
            className="lunac-tuning__inline-curve-tip"
            data-testid="tuning-inline-curve-tip"
            style={{
              left: `${((tipX / viewW) * 100).toFixed(2)}%`,
              top: `${((tipY / viewH) * 100).toFixed(2)}%`,
            }}
          >
            <span>{`${formatHzLabel(readout.freqHz)} / ${signedDb(readout.gainDb, 1)}`}</span>
            <span>{`Q ${readout.q.toFixed(2)}`}</span>
          </div>
        ) : null}
      </div>
    </section>
  );
}

interface LiveMeterProps {
  meter: TuningMeter | null;
  autoPreamp: boolean;
  onToggleAutoPreamp: () => void;
}

function MeterBar({
  channel,
  peakDb,
  rmsDb,
}: {
  channel: string;
  peakDb: number;
  rmsDb: number;
}) {
  const hot = Number.isFinite(peakDb) && peakDb >= METER_HOT_DB;
  return (
    <div
      className="lunac-tuning__meter-row"
      data-testid={`tuning-meter-${channel}`}
      data-hot={hot ? "true" : "false"}
    >
      <span className="lunac-tuning__meter-label">{channel}</span>
      <div className="lunac-tuning__meter-track" data-hot={hot ? "true" : "false"} aria-hidden="true">
        <span
          className="lunac-tuning__meter-rms"
          data-testid={`tuning-meter-${channel}-rms`}
          style={{ width: `${meterScalePercent(rmsDb)}%` }}
        />
        <span
          className="lunac-tuning__meter-peak"
          data-testid={`tuning-meter-${channel}-peak`}
          style={{ left: `calc(${meterScalePercent(peakDb)}% - 2px)` }}
        />
      </div>
      <span
        className="lunac-tuning__meter-readout"
        data-testid={`tuning-meter-${channel}-db`}
        data-hot={hot ? "true" : "false"}
      >
        {meterDbText(peakDb)}
      </span>
    </div>
  );
}

function LiveMeter({ meter, autoPreamp, onToggleAutoPreamp }: LiveMeterProps) {
  const active = meter ?? EMPTY_METER;
  // 「削波 N」点击归零：记住点击那一刻的累计计数，只显示此后新增的削波。
  const [clearedAt, setClearedAt] = useState<number | null>(null);
  useEffect(() => {
    if (clearedAt !== null && active.clippedSamples < clearedAt) {
      setClearedAt(null);
    }
  }, [active.clippedSamples, clearedAt]);
  const visibleClips =
    clearedAt === null ? active.clippedSamples : Math.max(0, active.clippedSamples - clearedAt);
  const clipped = visibleClips > 0;
  return (
    <div className="lunac-tuning__meter" data-testid="tuning-meter" aria-label="实时电平表">
      <div className="lunac-tuning__meter-bars">
        <MeterBar channel="L" peakDb={active.peakDbL} rmsDb={active.rmsDbL} />
        <MeterBar channel="R" peakDb={active.peakDbR} rmsDb={active.rmsDbR} />
        <div className="lunac-tuning__meter-scale" aria-hidden="true">
          {DB_LABELS.map((label) => (
            <span key={label}>{label}</span>
          ))}
        </div>
      </div>
      <div className="lunac-tuning__meter-badges">
        <button
          type="button"
          className="lunac-tuning__meter-clip"
          data-testid="tuning-meter-clip"
          data-active={clipped ? "true" : "false"}
          aria-label="削波计数归零"
          title="点击归零削波计数"
          onClick={() => setClearedAt(active.clippedSamples)}
        >
          {clipped ? `削波 ${visibleClips}` : "削波 0"}
        </button>
        <button
          type="button"
          className="lunac-tuning__segmented-toggle"
          aria-label="自动防削波"
          aria-pressed={autoPreamp}
          data-testid="tuning-auto-preamp"
          data-active={autoPreamp ? "true" : "false"}
          onClick={onToggleAutoPreamp}
        >
          自动防削波
        </button>
        {autoPreamp ? (
          <span className="lunac-tuning__meter-reduction" data-testid="tuning-auto-preamp-db">
            {`Auto Preamp ${signedDb(-Math.abs(active.autoPreampReductionDb), 1)}`}
          </span>
        ) : null}
      </div>
    </div>
  );
}

interface EapoPanelProps {
  mode: "import" | "export";
  api: TuningApi | null;
  busy: boolean;
  error: string | null;
  draft: string;
  result: string;
  onDraftChange: (value: string) => void;
  onApply: () => void;
  onCopied: () => void;
  onClose: () => void;
}

/** 文件选择器接受的扩展名：Equalizer APO / AutoEQ / REW 导出的都是纯文本。 */
const EAPO_ACCEPT = ".txt,.csv,.fr,text/plain";

const EAPO_FILE_REJECT = "只支持 .txt / .csv / .fr 文本文件";
const EAPO_FILE_EMPTY = "文件是空的，换一个 EAPO 配置文件";

function hasAcceptedExtension(name: string): boolean {
  return /\.(txt|csv|fr)$/i.test(name.trim());
}

/** EAPO 文件 / 导出文本的结构化摘要：总增益 + 频段数 + 每条 Filter 的预览表。 */
function EapoSummaryTable({ summary }: { summary: EapoSummary }) {
  const count = summary.filters.length;
  return (
    <div className="lunac-tuning__eapo-summary" data-testid="tuning-eapo-summary">
      <div className="lunac-tuning__eapo-summary-head">
        <span>{`前置增益 ${signed(summary.preampDb, 1, " dB")}`}</span>
        <span>{`频段 ${count}`}</span>
      </div>
      {count === 0 ? (
        <span className="lunac-tuning__effect-hint">还没有解析到 Filter 行</span>
      ) : (
        <div className="lunac-tuning__eapo-table" role="table" aria-label="EAPO 频段预览">
          <div className="lunac-tuning__eapo-row lunac-tuning__eapo-row--head" role="row">
            <span role="columnheader">#</span>
            <span role="columnheader">类型</span>
            <span role="columnheader">频点</span>
            <span role="columnheader">增益</span>
            <span role="columnheader">Q</span>
          </div>
          {summary.filters.map((filter, index) => (
            <div
              className="lunac-tuning__eapo-row"
              role="row"
              key={`${index}:${filter.kind}:${filter.freqHz ?? ""}`}
              data-on={filter.on ? "true" : "false"}
            >
              <span role="cell">{index + 1}</span>
              <span role="cell">{filter.kind || "—"}</span>
              <span role="cell">
                {filter.freqHz === null ? "—" : `${filter.freqHz} Hz`}
              </span>
              <span role="cell">{signed(filter.gainDb, 1, " dB")}</span>
              <span role="cell">{filter.q === null ? "—" : filter.q.toFixed(2)}</span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

function signed(value: number | null, digits = 1, unit = ""): string {
  if (value === null || !Number.isFinite(value)) {
    return "—";
  }
  const fixed = value.toFixed(digits);
  return `${value > 0 ? "+" : ""}${fixed}${unit}`;
}

function EapoPanel({
  mode,
  api,
  busy,
  error,
  draft,
  result,
  onDraftChange,
  onApply,
  onCopied,
  onClose,
}: EapoPanelProps) {
  const [copyState, setCopyState] = useState<"idle" | "copied" | "failed">("idle");
  const [saveState, setSaveState] = useState<"idle" | "saved" | "failed">("idle");
  const [localError, setLocalError] = useState<string | null>(null);
  const [fileName, setFileName] = useState("");
  const [dragOver, setDragOver] = useState(false);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const canImport = mode === "import" && Boolean(api?.importEapo) && !busy;
  const canExport = mode === "export" && Boolean(api?.exportEapo);
  const summary = useMemo<EapoSummary>(
    () => summarizeEapoText(mode === "export" ? result : draft),
    [mode, result, draft],
  );

  const loadFile = (file: File | null | undefined) => {
    setLocalError(null);
    if (!file) {
      return;
    }
    if (!hasAcceptedExtension(file.name)) {
      setLocalError(EAPO_FILE_REJECT);
      return;
    }
    const reader = new FileReader();
    reader.onload = () => {
      const text = typeof reader.result === "string" ? reader.result : "";
      if (!text.trim()) {
        setLocalError(EAPO_FILE_EMPTY);
        return;
      }
      setFileName(file.name);
      onDraftChange(text);
    };
    reader.onerror = () => setLocalError(EAPO_FILE_REJECT);
    reader.readAsText(file);
  };

  const saveText = () => {
    try {
      const blob = new Blob([result], { type: "text/plain;charset=utf-8" });
      const url = URL.createObjectURL(blob);
      const anchor = document.createElement("a");
      anchor.href = url;
      anchor.download = "eapo-tuning.txt";
      document.body.appendChild(anchor);
      anchor.click();
      anchor.remove();
      URL.revokeObjectURL(url);
      setSaveState("saved");
    } catch {
      setSaveState("failed");
    }
  };

  const copyText = () => {
    const clipboard = typeof navigator === "undefined" ? undefined : navigator.clipboard;
    if (!clipboard || typeof clipboard.writeText !== "function") {
      setCopyState("failed");
      return;
    }
    clipboard
      .writeText(result)
      .then(() => {
        setCopyState("copied");
        onCopied();
      })
      .catch(() => setCopyState("failed"));
  };

  const shownError = localError ?? error;

  return (
    <div className="lunac-tuning__overlay" role="dialog" aria-modal="true" aria-label="EAPO 导入导出">
      <section className="lunac-tuning__eapo-panel">
        <header className="lunac-tuning__panel-head">
          <div>
            <span className="lunac-tuning__kicker">EQUALIZER APO</span>
            <strong>{mode === "import" ? "导入 EAPO" : "导出 EAPO"}</strong>
          </div>
          <span className="lunac-tuning__spacer" />
          <button
            type="button"
            className="lunac-tuning__icon-button"
            aria-label="关闭 EAPO 面板"
            onClick={onClose}
          >
            <svg viewBox="0 0 24 24" aria-hidden="true">
              <path d="M6 6l12 12M18 6L6 18" />
            </svg>
          </button>
        </header>

        {mode === "import" ? (
          <>
            <div
              className="lunac-tuning__dropzone"
              data-drag={dragOver ? "true" : "false"}
              onDragOver={(event) => {
                event.preventDefault();
                setDragOver(true);
              }}
              onDragLeave={() => setDragOver(false)}
              onDrop={(event) => {
                event.preventDefault();
                setDragOver(false);
                loadFile(event.dataTransfer?.files?.[0]);
              }}
            >
              <input
                ref={fileInputRef}
                className="lunac-tuning__file-input"
                type="file"
                aria-label="选择 EAPO 文件"
                accept={EAPO_ACCEPT}
                onChange={(event) => {
                  loadFile(event.target.files?.[0]);
                  // 同一个文件连续选两次也要触发一次 onChange。
                  event.target.value = "";
                }}
              />
              <button
                type="button"
                className="lunac-tuning__glass-button"
                aria-label="选择 EAPO 文件"
                disabled={!canImport}
                onClick={() => fileInputRef.current?.click()}
              >
                选择文件
              </button>
              <span className="lunac-tuning__dropzone-hint">
                {fileName ? `已选：${fileName}` : "把 .txt / .csv / .fr 拖到这里，或点击选择"}
              </span>
            </div>

            <EapoSummaryTable summary={summary} />

            <details className="lunac-tuning__eapo-raw">
              <summary>查看原始文本</summary>
              <textarea
                className="lunac-tuning__eapo-text"
                aria-label="EAPO 文本"
                spellCheck={false}
                placeholder={"Preamp: -6.0 dB\nFilter: ON PK Fc 105 Hz Gain 3.0 dB Q 0.70"}
                value={draft}
                onChange={(event) => onDraftChange(event.target.value)}
              />
            </details>

            <div className="lunac-tuning__eapo-actions">
              <span className="lunac-tuning__effect-hint">
                {canImport ? "支持 Equalizer APO 与 AutoEQ 导出的文本文件" : "当前引擎未连接，导入不可用"}
              </span>
              <span className="lunac-tuning__spacer" />
              <button
                type="button"
                className="lunac-tuning__mini-button"
                aria-label="关闭"
                onClick={onClose}
              >
                关闭
              </button>
              <button
                type="button"
                className="lunac-tuning__glass-button lunac-tuning__glass-button--accent"
                aria-label="应用导入"
                data-testid="tuning-eapo-apply"
                disabled={!canImport || !draft.trim()}
                onClick={onApply}
              >
                {busy ? "解析中" : "应用导入"}
              </button>
            </div>
          </>
        ) : (
          <>
            <EapoSummaryTable summary={summary} />

            <details className="lunac-tuning__eapo-raw">
              <summary>查看原始文本</summary>
              <textarea
                className="lunac-tuning__eapo-text"
                aria-label="EAPO 导出文本"
                spellCheck={false}
                readOnly
                value={result}
              />
            </details>

            <div className="lunac-tuning__eapo-actions">
              <span className="lunac-tuning__effect-hint">
                {saveState === "saved"
                  ? "已保存为 eapo-tuning.txt"
                  : saveState === "failed"
                    ? "保存失败，请复制文本手动保存"
                    : copyState === "copied"
                      ? "已复制到剪贴板"
                      : copyState === "failed"
                        ? "剪贴板不可用，可先保存成文件"
                        : canExport
                          ? "可直接保存标准 .txt 粘贴进 Equalizer APO 配置"
                          : "当前引擎未连接，导出不可用"}
              </span>
              <span className="lunac-tuning__spacer" />
              <button
                type="button"
                className="lunac-tuning__mini-button"
                aria-label="关闭"
                onClick={onClose}
              >
                关闭
              </button>
              <button
                type="button"
                className="lunac-tuning__mini-button"
                aria-label="复制文本"
                data-testid="tuning-eapo-copy"
                disabled={!result}
                onClick={copyText}
              >
                {copyState === "copied" ? "已复制" : "复制文本"}
              </button>
              <button
                type="button"
                className="lunac-tuning__glass-button lunac-tuning__glass-button--accent"
                aria-label="保存 EAPO 文件"
                data-testid="tuning-eapo-download"
                disabled={!result}
                onClick={saveText}
              >
                {saveState === "saved" ? "已保存" : "保存为 .txt"}
              </button>
            </div>
          </>
        )}

        {shownError ? (
          <span className="lunac-tuning__eapo-error" data-testid="tuning-eapo-error">
            {shownError}
          </span>
        ) : null}
      </section>
    </div>
  );
}

/** Poll interval for the live VB-Cable download progress modal. */
export const VBCABLE_POLL_MS = 350;

const EMPTY_VBCABLE_PROGRESS: VbCableDownloadProgress = {
  active: false,
  stage: "idle",
  fileName: "",
  downloadedBytes: 0,
  totalBytes: 0,
  percent: 0,
  speedBytesPerSec: 0,
  vbcableInstalled: false,
  error: null,
};

/** Directory listing for the headphone-FR picker, served by the daemon fs core. */
async function loadTuningPickerEntries(path: string): Promise<FilePickerListing> {
  return loadDaemonPickerEntries(path);
}

/**
 * The picker is a static import now. Mixing `import()` with the static edge made
 * Rollup report the same module as both statically and dynamically imported, so
 * the loader resolves from the already-bundled module (it renders `null` while
 * closed, so nothing is mounted until the user opens it).
 */
export const loadTuningFilePicker = (): Promise<{
  FilePickerModal: ComponentType<FilePickerModalProps>;
}> => Promise.resolve({ FilePickerModal });

export function globalBridgeApi(): Partial<TuningApi> | null {
  if (typeof window === "undefined") {
    return null;
  }
  const loader = window.lunac?.getDaemon;
  if (typeof loader !== "function") {
    return null;
  }
  return {
    getGlobalStatus: () => globalAudioApi.getGlobalStatus(),
    setGlobalMode: (mode, outputDevice, bufferProfile) =>
      globalAudioApi.setGlobalMode(mode, outputDevice, bufferProfile),
    predictFrCurve: (frText, includePreamp, includeShelves) =>
      globalAudioApi.predictFrCurve(frText, includePreamp, includeShelves),
    startVbCableDownload: () => globalAudioApi.startVbCableDownload(),
    async getVbCableProgress() {
      try {
        return await globalAudioApi.getVbCableProgress();
      } catch {
        return { ...EMPTY_VBCABLE_PROGRESS };
      }
    },
    cancelVbCableDownload: () => globalAudioApi.cancelVbCableDownload(),
  };
}

function hasGlobalBridge(value: Partial<TuningApi> | null | undefined): boolean {
  return Boolean(
    value &&
      typeof value.getGlobalStatus === "function" &&
      typeof value.setGlobalMode === "function",
  );
}

export interface TuningWindowProps {
  initialState?: TuningState;
  presets?: TuningPreset[];
  probe?: TuningProbe | null;
  api?: TuningApi | null;
  autoConnect?: boolean;
  embedded?: boolean;
  onChange?: (state: TuningState) => void;
  onCommit?: (state: TuningState) => void;
  onSavePreset?: (name: string) => void;
  onApplyPreset?: (id: string) => void;
  onProbe?: () => void | TuningProbe | Promise<TuningProbe>;
  onClose?: () => void;
  /** Read a headphone FR text file for the frequency response graph. */
  onPickFrFile?: () => string | null | Promise<string | null>;
  /**
   * A1-A4 daemon adapter for the spatial / mic / soundboard sub-tabs. Defaults
   * to the real `audioStudioApi`; tests inject a mock here.
   */
  studioApi?: Partial<AudioStudioApi>;
}

/** One functional area of the tuning window: 输出调音 / 麦克风与声效 两页。 */
export type TuningSubTab = "output" | "mic_fx";

export const TUNING_SUB_TABS: ReadonlyArray<{ id: TuningSubTab; label: string }> = [
  { id: "output", label: "输出调音" },
  { id: "mic_fx", label: "麦克风与声效" },
];

/** Merge an injected A1-A4 adapter over the real daemon client. */
function resolveStudioApi(override?: Partial<AudioStudioApi>): AudioStudioApi {
  return override ? { ...audioStudioApi, ...override } : audioStudioApi;
}

export function TuningWindow({
  initialState = DEFAULT_TUNING,
  presets: initialPresets = [],
  probe: initialProbe = null,
  api,
  autoConnect = true,
  embedded = false,
  onChange,
  onCommit,
  onSavePreset,
  onApplyPreset,
  onProbe,
  onClose,
  onPickFrFile,
  studioApi,
}: TuningWindowProps) {
  const windowActive = useWindowActive();
  const windowActiveRef = useRef(windowActive);
  windowActiveRef.current = windowActive;
  const automaticApi = useTuningApi(autoConnect && api === undefined);
  const activeApi = api === undefined ? automaticApi : api;
  const firstApi = api === undefined ? null : api;
  const audioApi: Partial<TuningApi> | null =
    (firstApi && hasGlobalBridge(firstApi) ? firstApi : null) ??
    (automaticApi && hasGlobalBridge(automaticApi) ? automaticApi : null) ??
    globalBridgeApi();
  const audioApiRef = useRef<Partial<TuningApi> | null>(audioApi);
  audioApiRef.current = audioApi;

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
  const [audioMode, setAudioMode] = useState<AudioRoutingMode>("internal");
  const [globalStatus, setGlobalStatus] = useState<GlobalAudioStatus | null>(null);
  const [vbcablePromptOpen, setVbcablePromptOpen] = useState(false);
  const [downloadOpen, setDownloadOpen] = useState(false);
  const [downloadProgress, setDownloadProgress] =
    useState<VbCableDownloadProgress | null>(null);
  const [deviceMenuOpen, setDeviceMenuOpen] = useState(false);
  const [filePicker, setFilePicker] = useState<{
    FilePickerModal: ComponentType<FilePickerModalProps>;
  } | null>(null);
  const [subTab, setSubTab] = useState<TuningSubTab>("output");
  const [resetArmed, setResetArmed] = useState(false);
  const [spatialOpen, setSpatialOpen] = useState(false);
  const [dragBand, setDragBand] = useState<number | null>(null);
  const activeStudioApi = useMemo(
    () => resolveStudioApi(studioApi),
    [studioApi],
  );

  const stateRef = useRef(state);
  stateRef.current = state;
  const audioModeRef = useRef<AudioRoutingMode>("internal");
  audioModeRef.current = audioMode;
  const downloadPoll = useRef<number | null>(null);
  const downloadApplied = useRef(false);
  const deviceMenuRef = useRef<HTMLDivElement | null>(null);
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
      if (downloadPoll.current !== null) {
        window.clearInterval(downloadPoll.current);
        downloadPoll.current = null;
      }
    },
    [],
  );

  useEffect(() => {
    const client = audioApiRef.current;
    if (!client?.getGlobalStatus) {
      return;
    }
    let cancelled = false;
    client
      .getGlobalStatus()
      .then((status) => {
        if (cancelled) {
          return;
        }
        setGlobalStatus(status);
        setAudioMode(status.mode);
        audioModeRef.current = status.mode;
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [activeApi]);

  /**
   * 窗口重新获得焦点时重探一次真实流格式：用户可能在系统声音面板里换了
   * 输出设备 / 采样率，也可能刚把 VB-Cable 装上。取不到就什么都不改（前端
   * 落回 `—`），绝不补一个假值。
   */
  useEffect(() => {
    const client = audioApiRef.current;
    if (!client?.getGlobalStatus) {
      return;
    }
    let cancelled = false;
    const reprobe = () => {
      void client
        .getGlobalStatus?.()
        .then((status) => {
          if (cancelled || !status) {
            return;
          }
          setGlobalStatus(status);
          audioModeRef.current = status.mode;
        })
        .catch(() => {});
    };
    window.addEventListener("focus", reprobe);
    return () => {
      cancelled = true;
      window.removeEventListener("focus", reprobe);
    };
  }, [activeApi]);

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
    if (!deviceMenuOpen) {
      return;
    }
    const dismiss = (event: globalThis.MouseEvent) => {
      if (deviceMenuRef.current?.contains(event.target as Node)) {
        return;
      }
      setDeviceMenuOpen(false);
    };
    document.addEventListener("mousedown", dismiss);
    return () => document.removeEventListener("mousedown", dismiss);
  }, [deviceMenuOpen]);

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

  const syncChainToGlobal = () => {
    flushCommit(stateRef.current);
  };

  const activateGlobal = (outputDevice?: string, bufferProfile?: BufferProfile) => {
    const client = audioApiRef.current;
    setAudioMode("global");
    audioModeRef.current = "global";
    if (!client?.setGlobalMode) {
      syncChainToGlobal();
      return;
    }
    const call =
      outputDevice === undefined && bufferProfile === undefined
        ? client.setGlobalMode("global")
        : client.setGlobalMode("global", outputDevice, bufferProfile);
    call
      .then((next) => {
        setGlobalStatus(next);
        setAudioMode(next.mode);
        audioModeRef.current = next.mode;
        setStatus("online");
        syncChainToGlobal();
      })
      .catch(() => {
        setAudioMode("internal");
        audioModeRef.current = "internal";
      });
  };

  /**
   * 切设备 / 切模式后重新探测一次真实流格式：`sampleRate` / `channels` 只有
   * daemon 报上来才算数（取不到就显示 `—`）。
   */
  const reprobeGlobalFormat = () => {
    const client = audioApiRef.current;
    if (!client?.getGlobalStatus) {
      return;
    }
    void client
      .getGlobalStatus()
      .then((status) => {
        if (status) {
          setGlobalStatus(status);
        }
      })
      .catch(() => {});
  };

  /** Physical output device / buffer profile switches inside global mode. */
  const switchGlobalOutput = (
    outputDevice?: string,
    bufferProfile?: BufferProfile,
  ) => {
    setDeviceMenuOpen(false);
    const chosen = bufferProfile ?? globalStatus?.bufferProfile ?? "standard";
    setGlobalStatus((current) =>
      current
        ? {
            ...current,
            mode: "global",
            selectedOutput: outputDevice ?? current.selectedOutput ?? null,
            bufferProfile: chosen,
          }
        : current,
    );
    const client = audioApiRef.current;
    if (!client?.setGlobalMode) {
      return;
    }
    client
      .setGlobalMode("global", outputDevice ?? undefined, chosen)
      .then((next) => {
        setGlobalStatus(next);
        setAudioMode(next.mode);
        audioModeRef.current = next.mode;
        // 换设备 / 换缓冲档会改变真实流格式：再探一次 daemon 报上来的采样率。
        reprobeGlobalFormat();
      })
      .catch(() => {});
  };

  const stopDownloadPolling = () => {
    if (downloadPoll.current !== null) {
      window.clearInterval(downloadPoll.current);
      downloadPoll.current = null;
    }
  };

  const closeDownloadModal = () => {
    stopDownloadPolling();
    setDownloadOpen(false);
    setDownloadProgress(null);
  };

  const finishDownload = () => {
    stopDownloadPolling();
    downloadApplied.current = true;
    setDownloadOpen(false);
    setDownloadProgress(null);
    setAudioMode("global");
    audioModeRef.current = "global";
    // Re-activate with the freshly installed virtual cable so the chain keeps
    // flowing through the daemon in global mode.
    activateGlobal();
  };

  const pollDownload = () => {
    const client = audioApiRef.current;
    stopDownloadPolling();
    downloadPoll.current = window.setInterval(() => {
      if (!windowActiveRef.current) {
        return;
      }
      client
        ?.getVbCableProgress?.()
        .then((progress) => {
          setDownloadProgress(progress);
          if (progress.stage === "completed" && !downloadApplied.current) {
            finishDownload();
            return;
          }
          if (
            progress.stage === "error" ||
            progress.stage === "cancelled"
          ) {
            stopDownloadPolling();
          }
        })
        .catch(() => {});
    }, VBCABLE_POLL_MS);
  };

  const startDownload = () => {
    const client = audioApiRef.current;
    if (!client?.startVbCableDownload) {
      return;
    }
    downloadApplied.current = false;
    setVbcablePromptOpen(false);
    setDownloadOpen(true);
    setDownloadProgress({ ...EMPTY_VBCABLE_PROGRESS, active: true, stage: "downloading" });
    client.startVbCableDownload().catch(() => {});
    pollDownload();
  };

  const cancelDownload = () => {
    audioApiRef.current?.cancelVbCableDownload?.().catch(() => {});
    closeDownloadModal();
    setAudioMode("internal");
    audioModeRef.current = "internal";
  };

  const retryDownload = () => {
    startDownload();
  };

  const selectInternal = (): Promise<void> => {
    const client = audioApiRef.current;
    setAudioMode("internal");
    audioModeRef.current = "internal";
    if (!client?.setGlobalMode) {
      return Promise.resolve();
    }
    return client
      .setGlobalMode("internal")
      .then((next) => {
        setGlobalStatus(next);
        setAudioMode(next.mode);
        audioModeRef.current = next.mode;
      })
      .catch(() => {});
  };

  const selectGlobal = () => {
    const client = audioApiRef.current;
    if (!client?.getGlobalStatus) {
      activateGlobal();
      return;
    }
    client
      .getGlobalStatus()
      .then((status) => {
        setGlobalStatus(status);
        if (status.vbcableInstalled) {
          // Switching modes only: keep the trailing args out of the call so the
          // daemon falls back to its own current device / buffer profile.
          activateGlobal();
          return;
        }
        setVbcablePromptOpen(true);
      })
      .catch(() => setVbcablePromptOpen(true));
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

  const engineLabel = useMemo(() => {
    // 只信后端 / 探针报上来的真实值：全局模式下优先用 daemon 回传的实际流格式，
    // 取不到就显示 `—`（`formatEngineFormat` 负责），不再假造 48 kHz / 2 ch。
    const sampleRate =
      globalStatus?.outputSampleRate ||
      globalStatus?.inputSampleRate ||
      backendResponse?.sampleRate ||
      probe?.sampleRate;
    const channels = backendResponse?.channels ?? probe?.channels;
    return formatEngineFormat(sampleRate, channels);
  }, [backendResponse, probe, globalStatus]);

  const statusLabel =
    status === "online" ? "实时" : status === "loading" ? "连接中" : "离线预览";

  /** 内嵌频响曲线用的采样率：只信后端 / 探针报上来的真实值。 */
  const curveSampleRate =
    globalStatus?.outputSampleRate ||
    globalStatus?.inputSampleRate ||
    backendResponse?.sampleRate ||
    probe?.sampleRate ||
    48_000;

  const activeCustomPreset =
    presetRows.find(
      (row) => (row.id ?? row.name) === state.preset && !row.builtin,
    ) ?? null;

  const activeBufferProfile: BufferProfile = globalStatus?.bufferProfile ?? "standard";
  // Batch 14：扬声器下拉只列真实物理输出，虚拟声卡（CABLE / VB-Audio）永远不会
  // 混进来，也就不会出现「切扬声器自动跳回虚拟声卡」。
  const physicalOutputs = (globalStatus?.outputDevices ?? []).filter(
    (device) => !isVirtualOutputName(device.name) && !isVirtualOutputName(device.id),
  );
  const selectedDevice =
    physicalOutputs.find(
      (device) => device.id === globalStatus?.selectedOutput,
    ) ??
    physicalOutputs.find((device) => device.isDefault) ??
    physicalOutputs[0] ??
    null;

  return (
    <section
      className="lunac-tuning"
      data-embedded={embedded ? "true" : "false"}
      aria-label="调音"
    >
      {!embedded ? (
        <header className="lunac-tuning__head">
          <div>
            <span className="lunac-tuning__kicker">PRO PARAMETRIC EQ</span>
            <strong>调音</strong>
          </div>
          <span className="lunac-tuning__spacer" />
          <span className="lunac-tuning__status" data-testid="tuning-status-header">
            {statusLabel}
          </span>
          {onClose ? (
            <button
              type="button"
              className="lunac-tuning__icon-button"
              aria-label="关闭调音"
              onClick={onClose}
            >
              <svg viewBox="0 0 24 24" aria-hidden="true">
                <path d="M6 6l12 12M18 6L6 18" />
              </svg>
            </button>
          ) : null}
        </header>
      ) : null}

      <div className="lunac-tuning__topbar">
      <div
        className="lunac-tuning__subtabs"
        role="tablist"
        aria-label="调音功能区"
        data-testid="tuning-subtabs"
      >
        {TUNING_SUB_TABS.map((tab) => (
          <button
            key={tab.id}
            type="button"
            role="tab"
            id={`tuning-subtab-${tab.id}`}
            aria-selected={subTab === tab.id}
            aria-controls={`tuning-subpanel-${tab.id}`}
            className="lunac-tuning__subtab"
            data-active={subTab === tab.id ? "true" : "false"}
            data-testid={`tuning-subtab-${tab.id}`}
            onClick={() => setSubTab(tab.id)}
          >
            {tab.label}
          </button>
        ))}
      </div>

      <div className="lunac-tuning__mode-bar">
        <span className="lunac-tuning__mode-label">
          音频模式
          <em>Audio Routing</em>
        </span>
        <div
          className="lunac-tuning__mode-switch"
          role="radiogroup"
          aria-label="音频模式"
          data-mode={audioMode}
          data-testid="tuning-mode-switch"
        >
          <button
            type="button"
            role="radio"
            aria-label="内部"
            aria-checked={audioMode === "internal"}
            className="lunac-tuning__mode-option"
            data-active={audioMode === "internal" ? "true" : "false"}
            onClick={selectInternal}
          >
            内部
          </button>
          <button
            type="button"
            role="radio"
            aria-label="全局"
            aria-checked={audioMode === "global"}
            className="lunac-tuning__mode-option"
            data-active={audioMode === "global" ? "true" : "false"}
            onClick={selectGlobal}
          >
            全局
          </button>
        </div>
        <span className="lunac-tuning__mode-hint" data-testid="tuning-mode-hint">
          {audioMode === "global"
            ? `系统入口已托管至 ${
                friendlyDeviceName(globalStatus?.cableInputName) || "Lunac 虚拟声卡（16ch）"
              } · 回采 ${friendlyDeviceName(globalStatus?.cableOutputName) || "CABLE Output"}`
            : "Lunac 播放器 · 内部 DSP"}
        </span>
        {audioMode === "global" && physicalOutputs.length > 0 ? (
          <>
            <div
              className="lunac-tuning__device-picker"
              ref={deviceMenuRef}
              data-testid="tuning-output-picker"
            >
              <button
                type="button"
                className="lunac-tuning__device-button"
                aria-label="目标输出设备"
                aria-haspopup="listbox"
                aria-expanded={deviceMenuOpen}
                onClick={() => setDeviceMenuOpen((open) => !open)}
              >
                <svg
                  viewBox="0 0 24 24"
                  aria-hidden="true"
                  className="lunac-tuning__device-icon"
                >
                  <path d="M4 9.5h3l4.5-3.5v12L7 14.5H4z" />
                  <path d="M16.5 9a4 4 0 0 1 0 6" />
                </svg>
                <span className="lunac-tuning__device-name">
                  {friendlyDeviceName(selectedDevice?.name) || "选择输出设备"}
                </span>
                <svg
                  viewBox="0 0 24 24"
                  aria-hidden="true"
                  className="lunac-tuning__chevron"
                >
                  <path d="M6 9l6 6 6-6" />
                </svg>
              </button>
              {deviceMenuOpen ? (
                <div
                  className="lunac-tuning__device-menu"
                  role="listbox"
                  aria-label="目标输出设备列表"
                >
                  {physicalOutputs.map((device) => (
                    <button
                      key={device.id}
                      type="button"
                      role="option"
                      aria-selected={device.id === globalStatus?.selectedOutput}
                      aria-label={device.name}
                      className="lunac-tuning__device-option"
                      data-active={
                        device.id === globalStatus?.selectedOutput ? "true" : "false"
                      }
                      onClick={() =>
                        switchGlobalOutput(
                          device.id,
                          globalStatus?.bufferProfile ?? "standard",
                        )
                      }
                    >
                      <svg
                        viewBox="0 0 24 24"
                        aria-hidden="true"
                        className="lunac-tuning__device-icon"
                      >
                        <path d="M4 9.5h3l4.5-3.5v12L7 14.5H4z" />
                        <path d="M16.5 9a4 4 0 0 1 0 6" />
                      </svg>
                      <span>{friendlyDeviceName(device.name)}</span>
                      {device.isDefault ? (
                        <em className="lunac-tuning__device-tag">默认</em>
                      ) : null}
                    </button>
                  ))}
                </div>
              ) : null}
            </div>
            <div
              className="lunac-tuning__buffer-switch"
              role="radiogroup"
              aria-label="音频缓冲模式"
              data-testid="tuning-buffer-switch"
            >
              {BUFFER_PROFILES.map((profile) => (
                <button
                  key={profile.id}
                  type="button"
                  role="radio"
                  aria-label={profile.label}
                  aria-checked={activeBufferProfile === profile.id}
                  className="lunac-tuning__buffer-option"
                  data-active={activeBufferProfile === profile.id ? "true" : "false"}
                  onClick={() =>
                    switchGlobalOutput(
                      globalStatus?.selectedOutput ?? undefined,
                      profile.id,
                    )
                  }
                >
                  {profile.label}
                </button>
              ))}
            </div>
            <span className="lunac-tuning__telemetry" data-testid="tuning-latency-badge">
              {`${Math.round(globalStatus?.latencyMs ?? 0)} ms`}
            </span>
            <span className="lunac-tuning__telemetry" data-testid="tuning-underrun-badge">
              {`断流 ${globalStatus?.underrunCount ?? 0}`}
            </span>
          </>
        ) : null}
      </div>
      </div>

      {subTab === "output" ? (
      <>
      <div className="lunac-tuning__master" aria-label="总控">
        <div className="lunac-tuning__master-sliders">
          {(
            [
              { key: "preampDb", label: "总音量增益", sub: "Preamp", min: -30, max: 30 },
              { key: "bassDb", label: "低音增益", sub: "Bass", min: -20, max: 20 },
              { key: "trebleDb", label: "高音增益", sub: "Treble", min: -20, max: 20 },
            ] as const
          ).map((item) => {
            const value = state[item.key];
            return (
              <div key={item.key} className="lunac-tuning__master-row">
                <span className="lunac-tuning__master-label">
                  {item.label}
                  <em>{item.sub}</em>
                </span>
                <input
                  className="lunac-tuning__range"
                  aria-label={item.label}
                  type="range"
                  min={item.min}
                  max={item.max}
                  step={0.5}
                  value={value}
                  onChange={(event) =>
                    applyMaster({
                      [item.key]: clampMasterDb(
                        Number(event.target.value),
                        item.min,
                        item.max,
                      ),
                    })
                  }
                />
                <DraftNumberInput
                  className="lunac-tuning__number"
                  aria-label={`${item.label}数值`}
                  min={item.min}
                  max={item.max}
                  step={0.5}
                  value={value}
                  format={(v) => String(Number(v.toFixed(1)))}
                  clamp={(next) => clampMasterDb(next, item.min, item.max)}
                  onCommit={(next) =>
                    applyMaster({ [item.key]: clampMasterDb(next, item.min, item.max) })
                  }
                />
              </div>
            );
          })}
        </div>

        <span
          className="lunac-tuning__master-preamp"
          data-testid="tuning-auto-preamp-readout"
          data-on={state.autoPreamp ? "true" : "false"}
          title="Auto Preamp 当前补偿量"
        >
          <em>Auto Preamp</em>
          {signedDb(-Math.abs(meter?.autoPreampReductionDb ?? 0), 1)}
        </span>

        <div className="lunac-tuning__master-power">
          <button
            type="button"
            className="lunac-tuning__dsp-toggle"
            aria-label="DSP 开关"
            aria-pressed={state.enabled}
            data-on={state.enabled ? "true" : "false"}
            onClick={toggleDsp}
          >
            <span className="lunac-tuning__dsp-led" aria-hidden="true" />
            <span>DSP 开关</span>
          </button>
          <span className="lunac-tuning__engine-badge" data-testid="tuning-engine-badge">
            {engineLabel}
          </span>
          <span className="lunac-tuning__status" data-testid="tuning-status">
            {statusLabel}
          </span>
        </div>
      </div>

      <div className="lunac-tuning__body">
        <aside className="lunac-tuning__presets" aria-label="预设">
          <header className="lunac-tuning__column-head">
            <span className="lunac-tuning__kicker">PRESETS</span>
            <strong>预设</strong>
          </header>
          <ul className="lunac-tuning__preset-list" role="listbox" aria-label="调音预设">
            {presetRows.map((row) => {
              const id = row.id ?? row.name;
              const active = state.preset === id;
              return (
                <li key={id} role="option" aria-selected={active}>
                  <div className="lunac-tuning__preset-row" data-active={active ? "true" : "false"}>
                    <button
                      type="button"
                      className="lunac-tuning__preset-apply"
                      onClick={() => applyPreset(id, Boolean(row.builtin))}
                    >
                      {row.name}
                    </button>
                    {!row.builtin ? (
                      <button
                        type="button"
                        className="lunac-tuning__preset-delete"
                        aria-label={`删除预设 ${row.name}`}
                        onClick={() => deletePreset(id)}
                      >
                        ×
                      </button>
                    ) : null}
                  </div>
                </li>
              );
            })}
          </ul>
          <div className="lunac-tuning__preset-save">
            <input
              className="lunac-tuning__text-input"
              aria-label="预设名称"
              placeholder="另存为预设名称"
              value={presetName}
              onChange={(event) => setPresetName(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  savePreset();
                }
              }}
            />
            <button
              type="button"
              className="lunac-tuning__mini-button"
              aria-label="保存"
              title="另存为新预设"
              onClick={savePreset}
            >
              另存为
            </button>
          </div>
          <div className="lunac-tuning__preset-overwrite-row">
            <button
              type="button"
              className="lunac-tuning__glass-button lunac-tuning__preset-overwrite"
              aria-label="覆盖保存"
              title={
                activeCustomPreset
                  ? `覆盖保存到 ${activeCustomPreset.name}`
                  : "内置预设不可覆盖"
              }
              disabled={!activeCustomPreset}
              onClick={() => {
                if (activeCustomPreset) {
                  overwritePreset(activeCustomPreset.id ?? activeCustomPreset.name);
                }
              }}
            >
              覆盖保存
            </button>
          </div>
        </aside>

        <div className="lunac-tuning__core">
          <header className="lunac-tuning__core-head">
            <span className="lunac-tuning__kicker">PARAMETRIC MATRIX</span>
            <strong>参数均衡</strong>
            <span className="lunac-tuning__count">{targetBands.length} 段</span>
            <span className="lunac-tuning__spacer" />
            <button
              type="button"
              className="lunac-tuning__mini-button"
              aria-label="+"
              title="添加频段"
              onClick={addBand}
            >
              +
            </button>
            <button
              type="button"
              className="lunac-tuning__mini-button"
              aria-label="-"
              title="移除频段"
              onClick={removeBand}
            >
              -
            </button>
            <button
              type="button"
              className="lunac-tuning__icon-button lunac-tuning__reset-button"
              aria-label="恢复默认"
              title={resetArmed ? "再点一次确认恢复默认" : "恢复默认"}
              data-armed={resetArmed ? "true" : "false"}
              data-testid="tuning-reset"
              onClick={handleResetClick}
            >
              <svg viewBox="0 0 24 24" aria-hidden="true">
                <path d="M4.5 12a7.5 7.5 0 1 0 2.6-5.7" />
                <path d="M4 4.6V9h4.4" />
              </svg>
            </button>
            {resetArmed ? (
              <span className="lunac-tuning__reset-hint">再点一次确认</span>
            ) : null}
          </header>

          <InlineResponseCurve
            bands={targetBands}
            state={state}
            sampleRate={curveSampleRate}
            onBandChange={setBand}
            onOpenFull={() => setGraphOpen(true)}
          />

          <div className="lunac-tuning__matrix-wrap">
            <div
              className="lunac-tuning__matrix"
              data-bands={targetBands.length}
              data-fit={targetBands.length <= 14 ? "true" : "false"}
            >
              {targetBands.map((filter, index) => (
                <div
                  className="lunac-tuning__band"
                  key={filter.id}
                  data-dragging={dragBand === index ? "true" : "false"}
                  onDragOver={(event) => {
                    if (dragBand !== null) {
                      event.preventDefault();
                    }
                  }}
                  onDrop={(event) => {
                    event.preventDefault();
                    if (dragBand !== null && dragBand !== index) {
                      moveBand(dragBand, index);
                    }
                    setDragBand(null);
                  }}
                >
                  <span
                    className="lunac-tuning__band-handle"
                    draggable
                    role="button"
                    tabIndex={-1}
                    aria-label={`拖动调整频段 ${index + 1} 顺序`}
                    title="拖动调整频段顺序"
                    onDragStart={(event) => {
                      setDragBand(index);
                      event.dataTransfer.effectAllowed = "move";
                      event.dataTransfer.setData("text/plain", String(index));
                    }}
                    onDragEnd={() => setDragBand(null)}
                  >
                    <svg viewBox="0 0 24 24" aria-hidden="true">
                      <path d="M9 7h.01M15 7h.01M9 12h.01M15 12h.01M9 17h.01M15 17h.01" />
                    </svg>
                  </span>
                  <DraftNumberInput
                    className="lunac-tuning__band-freq"
                    aria-label={`频段 ${index + 1} 频率`}
                    min={MIN_FREQ}
                    max={MAX_FREQ}
                    step={1}
                    value={Math.round(filter.freqHz)}
                    clamp={clampFrequency}
                    format={(v) => String(Math.round(v))}
                    onCommit={(next) => setBand(index, { freqHz: clampFrequency(next) })}
                  />
                  <div className="lunac-tuning__fader">
                    <span className="lunac-tuning__fader-zero" aria-hidden="true" />
                    <input
                      className="lunac-tuning__fader-input"
                      aria-label={`频段 ${index + 1} 增益`}
                      type="range"
                      min={-MAX_GAIN}
                      max={MAX_GAIN}
                      step={0.5}
                      value={filter.gainDb}
                      onChange={(event) =>
                        setBand(index, { gainDb: clampTuningDb(Number(event.target.value)) })
                      }
                    />
                  </div>
                  <div className="lunac-tuning__band-values">
                    <label>
                      <span>dB</span>
                      <DraftNumberInput
                        aria-label={`频段 ${index + 1} 增益数值`}
                        min={-MAX_GAIN}
                        max={MAX_GAIN}
                        step={0.5}
                        value={filter.gainDb}
                        clamp={clampTuningDb}
                        format={(v) => String(Number(v.toFixed(1)))}
                        onCommit={(next) =>
                          setBand(index, { gainDb: clampTuningDb(next) })
                        }
                      />
                    </label>
                    <label>
                      <span>Q</span>
                      <DraftNumberInput
                        aria-label={`频段 ${index + 1} Q`}
                        min={0.1}
                        max={18}
                        step={0.1}
                        value={filter.q}
                        clamp={(next) => Math.min(18, Math.max(0.1, next))}
                        format={(v) => String(Number(v.toFixed(2)))}
                        onCommit={(next) => setBand(index, { q: next })}
                      />
                    </label>
                  </div>
                  <div className="lunac-tuning__band-kind">
                    <button
                      type="button"
                      className="lunac-tuning__kind-button"
                      aria-label={`滤波器类型 ${index + 1}`}
                      aria-expanded={openKind === index}
                      title={KIND_LABELS[(filter.kind as TuningKind) ?? "peaking"] ?? filter.kind}
                      onClick={() => setOpenKind(openKind === index ? null : index)}
                    >
                      <svg viewBox="0 0 24 24" aria-hidden="true">
                        <path d={kindIconPath(filter.kind)} />
                      </svg>
                    </button>
                    <button
                      type="button"
                      className="lunac-tuning__band-on"
                      aria-label={`频段 ${index + 1} 开关`}
                      aria-pressed={filter.on}
                      data-on={filter.on ? "true" : "false"}
                      onClick={() => toggleBand(index)}
                    />
                    {openKind === index ? (
                      <div
                        className="lunac-tuning__kind-popover"
                        role="menu"
                        aria-label={`选择滤波器类型 ${index + 1}`}
                      >
                        {TUNING_KINDS.map((kind) => (
                          <button
                            key={kind}
                            type="button"
                            role="menuitem"
                            aria-label={kind}
                            data-active={filter.kind === kind ? "true" : "false"}
                            onClick={() => {
                              setBand(index, { kind });
                              setOpenKind(null);
                            }}
                          >
                            <span>{kind}</span>
                            <em>{KIND_LABELS[kind]}</em>
                          </button>
                        ))}
                      </div>
                    ) : null}
                  </div>
                </div>
              ))}
            </div>
          </div>
        </div>

        <aside className="lunac-tuning__utility" aria-label="调音工具">
          <header className="lunac-tuning__column-head">
            <span className="lunac-tuning__kicker">UTILITY</span>
            <strong>工具</strong>
          </header>

          <div className="lunac-tuning__utility-scroll">
            <div className="lunac-tuning__channel-target">
              <span className="lunac-tuning__effect-label">声道目标</span>
              <VirtualSpeakerMiniRadar
                activeNodeId={radarSpeakerId}
                onSelectNode={(node) => {
                  setRadarSpeakerId(node ? node.id : null);
                  if (!node) {
                    setChannelTarget("all");
                    return;
                  }
                  setChannelTarget(
                    node.azimuthDeg < 0 ? "left" : node.azimuthDeg > 0 ? "right" : "all",
                  );
                }}
              />
              <div
                className="lunac-tuning__speaker-list"
                role="radiogroup"
                aria-label="声道目标"
              >
                {SPEAKER_TARGET_ROWS.map((row) => {
                  const active =
                    row.id === "all"
                      ? channelTarget === "all" && radarSpeakerId === null
                      : radarSpeakerId === row.id;
                  return (
                    <button
                      key={row.id}
                      type="button"
                      role="radio"
                      aria-checked={active}
                      aria-label={row.label}
                      className="lunac-tuning__speaker-option"
                      data-active={active ? "true" : "false"}
                      onClick={() => {
                        setRadarSpeakerId(row.id === "all" ? null : row.id);
                        setChannelTarget(row.target);
                      }}
                    >
                      {row.label}
                    </button>
                  );
                })}
              </div>
            </div>

            <div className="lunac-tuning__utility-spatial">
              <span className="lunac-tuning__effect-label">空间音效</span>
              <button
                type="button"
                className="lunac-tuning__glass-button lunac-tuning__spatial-toggle"
                aria-label="空间音效开关"
                data-active={spatialOpen ? "true" : "false"}
                data-testid="tuning-open-spatial"
                onClick={() => setSpatialOpen(true)}
              >
                空间音效 7.1
              </button>
            </div>
          </div>

          <div className="lunac-tuning__utility-foot">
            <div className="lunac-tuning__utility-stepper">
              <span className="lunac-tuning__effect-label">整体偏移</span>
              <div className="lunac-tuning__stepper-controls" role="group" aria-label="整体偏移">
                <button
                  type="button"
                  className="lunac-tuning__mini-button"
                  aria-label="整体 -1 dB"
                  title="整体 -1 dB"
                  onClick={() => nudgeAll(-1)}
                >
                  -1
                </button>
                <button
                  type="button"
                  className="lunac-tuning__mini-button"
                  aria-label="整体 +1 dB"
                  title="整体 +1 dB"
                  onClick={() => nudgeAll(1)}
                >
                  +1
                </button>
              </div>
            </div>

            <div className="lunac-tuning__utility-pair">
              <button
                type="button"
                className="lunac-tuning__glass-button"
                aria-label="导入 EAPO"
                title="导入 EAPO"
                data-testid="tuning-eapo-import"
                onClick={() => openEapo("import")}
              >
                导入
              </button>
              <button
                type="button"
                className="lunac-tuning__glass-button"
                aria-label="导出 EAPO"
                title="导出 EAPO"
                data-testid="tuning-eapo-export"
                onClick={() => openEapo("export")}
              >
                导出
              </button>
            </div>

            <div className="lunac-tuning__utility-buttons lunac-tuning__utility-buttons--prominent">
              <button
                type="button"
                className="lunac-tuning__glass-button lunac-tuning__glass-button--accent"
                data-testid="tuning-open-graph"
                onClick={() => setGraphOpen(true)}
              >
                频响曲线
              </button>
              <button
                type="button"
                className="lunac-tuning__glass-button lunac-tuning__glass-button--accent"
                data-testid="tuning-open-effects"
                onClick={() => setEffectsOpen(true)}
              >
                效果器面板
              </button>
            </div>
          </div>
        </aside>
      </div>

      {/* 实时电平表：DSP 开关打开后的音量显示区域放到底部整宽行（2026-12-09 用户口径） */}
      {activeApi?.getMeter && state.enabled ? (
        <div className="lunac-tuning__meter-slot">
          <LiveMeter
            meter={meter}
            autoPreamp={Boolean(state.autoPreamp)}
            onToggleAutoPreamp={toggleAutoPreamp}
          />
        </div>
      ) : null}
      </>
      ) : null}

      {subTab === "mic_fx" ? (
        <div
          className="lunac-tuning__subpanel lunac-tuning__bento"
          role="tabpanel"
          id="tuning-subpanel-mic_fx"
          aria-labelledby="tuning-subtab-mic_fx"
        >
          <div className="lunac-tuning__bento-cell">
            <MicVoiceprintPane
              api={activeStudioApi}
              onPauseGlobalOutput={selectInternal}
            />
          </div>
          <div className="lunac-tuning__bento-cell">
            <SoundboardVoiceFxPane api={activeStudioApi} />
          </div>
        </div>
      ) : null}

      {spatialOpen ? (
        <div
          className="lunac-tuning__overlay"
          role="dialog"
          aria-modal="true"
          aria-label="空间音效"
        >
          <section className="lunac-tuning__spatial-panel">
            <header className="lunac-tuning__panel-head">
              <div>
                <span className="lunac-tuning__kicker">SPATIAL 7.1</span>
                <strong>空间音效</strong>
              </div>
              <span className="lunac-tuning__spacer" />
              <button
                type="button"
                className="lunac-tuning__icon-button"
                aria-label="关闭空间音效"
                onClick={() => setSpatialOpen(false)}
              >
                <svg viewBox="0 0 24 24" aria-hidden="true">
                  <path d="M6 6l12 12M18 6L6 18" />
                </svg>
              </button>
            </header>
            <div className="lunac-tuning__spatial-body">
              <SpatialAudioPane api={activeStudioApi} />
            </div>
          </section>
        </div>
      ) : null}

      {graphOpen ? (
        <ResponseGraph
          bands={targetBands}
          state={state}
          probe={probe}
          backend={backendResponse}
          onBandChange={setBand}
          onCommit={() => flushCommit(stateRef.current)}
          onClose={() => setGraphOpen(false)}
          FrFilePicker={filePicker?.FilePickerModal ?? null}
          onPickFrFile={onPickFrFile}
          onPredictFrCurve={
            audioApi?.predictFrCurve ?? activeApi?.predictFrCurve ?? undefined
          }
        />
      ) : null}

      {effectsOpen ? (
        <EffectsPanel
          state={state}
          onDelayChange={changeDelay}
          onConvolutionChange={changeConvolution}
          onToggleCopy={toggleCopy}
          onPhase2Change={changePhase2}
          onClose={() => setEffectsOpen(false)}
        />
      ) : null}

      {vbcablePromptOpen ? (
        <div
          className="lunac-tuning__overlay"
          role="dialog"
          aria-modal="true"
          aria-label="未检测到虚拟声卡驱动"
        >
          <section className="lunac-tuning__overlay-card">
            <header className="lunac-tuning__panel-head">
              <div>
                <span className="lunac-tuning__kicker">VIRTUAL AUDIO CABLE</span>
                <strong>未检测到虚拟声卡驱动</strong>
              </div>
            </header>
            <p className="lunac-tuning__overlay-text">
              系统全局模式需要 VB-Audio Virtual Cable 接管系统混音输出。可以让 Lunac
              自动下载并安装驱动，稍后重启播放器即可生效。
            </p>
            <div className="lunac-tuning__overlay-actions">
              <button
                type="button"
                className="lunac-tuning__mini-button"
                aria-label="取消开启"
                onClick={() => {
                  setVbcablePromptOpen(false);
                  setAudioMode("internal");
                  audioModeRef.current = "internal";
                }}
              >
                取消开启
              </button>
              <button
                type="button"
                className="lunac-tuning__glass-button lunac-tuning__glass-button--accent"
                aria-label="自动下载"
                onClick={startDownload}
              >
                自动下载
              </button>
            </div>
          </section>
        </div>
      ) : null}

      {downloadOpen ? (
        <div
          className="lunac-tuning__overlay"
          role="dialog"
          aria-modal="true"
          aria-label="正在下载虚拟声卡驱动"
        >
          <section className="lunac-tuning__overlay-card">
            <header className="lunac-tuning__panel-head">
              <div>
                <span className="lunac-tuning__kicker">DRIVER DOWNLOAD</span>
                <strong>正在下载虚拟声卡驱动</strong>
              </div>
            </header>
            <span className="lunac-tuning__vbcable-file" data-testid="tuning-vbcable-file">
              {downloadProgress?.fileName || "VBCABLE_Driver_Pack.zip"}
            </span>
            <div
              className="lunac-tuning__vbcable-track"
              role="progressbar"
              aria-label="驱动下载进度"
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={Math.round(downloadProgress?.percent ?? 0)}
              data-testid="tuning-vbcable-progress"
            >
              <span
                className="lunac-tuning__vbcable-fill"
                style={{ width: `${Math.round(downloadProgress?.percent ?? 0)}%` }}
              />
            </div>
            <div className="lunac-tuning__vbcable-meta">
              <span data-testid="tuning-vbcable-percent">
                {`${Math.round(downloadProgress?.percent ?? 0)}%`}
              </span>
              <span data-testid="tuning-vbcable-speed">
                {formatDownloadSpeed(downloadProgress?.speedBytesPerSec ?? 0)}
              </span>
              <span>
                {`${formatMegabytes(downloadProgress?.downloadedBytes ?? 0)} / ${formatMegabytes(
                  downloadProgress?.totalBytes ?? 0,
                )} MB`}
              </span>
            </div>
            <div className="lunac-tuning__overlay-actions">
              <button
                type="button"
                className="lunac-tuning__mini-button"
                aria-label="取消下载"
                onClick={cancelDownload}
              >
                取消下载
              </button>
              {downloadProgress?.stage === "error" ? (
                <button
                  type="button"
                  className="lunac-tuning__glass-button lunac-tuning__glass-button--accent"
                  aria-label="重试下载"
                  onClick={retryDownload}
                >
                  重试下载
                </button>
              ) : null}
            </div>
          </section>
        </div>
      ) : null}

      {eapoMode ? (
        <EapoPanel
          mode={eapoMode}
          api={activeApi}
          busy={eapoBusy}
          error={eapoError}
          draft={eapoDraft}
          result={eapoResult}
          onDraftChange={setEapoDraft}
          onApply={applyEapoImport}
          onCopied={() => setEapoError(null)}
          onClose={() => setEapoMode(null)}
        />
      ) : null}
    </section>
  );
}
