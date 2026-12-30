import { DEFAULT_FILTER_FREQS, DEFAULT_LIMITER, DEFAULT_LOUDNESS, DEFAULT_SUB_BASS, DEFAULT_TUBE_WARMTH, type GlobalAudioStatus, type TuningFilter, type TuningKind, type TuningMeter, type TuningPreset, type TuningState } from "./types";

export const MAX_BANDS = 32;
export const MIN_FREQ = 20;
export const MAX_FREQ = 20_000;
export const MAX_GAIN = 30;
export const MAX_DELAY = 5_000;
/**
 * 右上角引擎徽标：只有后端真的报上来的采样率 / 声道数才显示，取不到就是 `—`。
 *
 * 以前这里把「没量到」写成 `48.0 kHz · 2 ch`，看上去像实测值，用户按它选缓冲
 * 或排障就会被骗。
 */
/** 声道数归一：只接受正数，其余一律当「没量到」。 */
function positiveChannelCount(value?: number | null): number | null {
  return typeof value === "number" && Number.isFinite(value) && value > 0
    ? Math.round(value)
    : null;
}

/**
 * `channels` 是采集（输入）声道数，`outputChannels` 是播放（输出）声道数。
 *
 * 两者都拿到且不相等时显示 `96.0 kHz · 8→2 ch`（8 声道采集经虚拟声卡混成 2 声道
 * 播放）；否则退回单一声道数 `96.0 kHz · 2 ch`。只传两个参数的老调用方行为不变。
 */
export function formatEngineFormat(
  sampleRate?: number | null,
  channels?: number | null,
  outputChannels?: number | null,
): string {
  const rate =
    typeof sampleRate === "number" && Number.isFinite(sampleRate) && sampleRate > 0
      ? sampleRate
      : null;
  const count = positiveChannelCount(channels);
  const outputCount = positiveChannelCount(outputChannels);
  const parts: string[] = [];
  if (rate !== null) {
    parts.push(`${(rate / 1_000).toFixed(1)} kHz`);
  }
  if (count !== null && outputCount !== null && count !== outputCount) {
    parts.push(`${count}→${outputCount} ch`);
  } else {
    const single = count ?? outputCount;
    if (single !== null) {
      parts.push(`${single} ch`);
    }
  }
  return parts.length > 0 ? parts.join(" · ") : "—";
}

export interface GlobalStreamChannels {
  inputChannels?: number;
  outputChannels?: number;
}

/**
 * 全局路由的真实流声道数（采集端 / 播放端）。
 *
 * daemon 会在 `GET /api/tuning/global/status` 里回传 `inputChannels` /
 * `outputChannels`，但 `GlobalAudioStatus` 类型还没声明这两个字段，这里做一次
 * 容错读取：拿不到就是 `undefined`，绝不假造 2 ch。
 */
export function readGlobalChannels(
  status: GlobalAudioStatus | null | undefined,
): GlobalStreamChannels {
  const source = status as unknown as Record<string, unknown> | null | undefined;
  const read = (value: unknown): number | undefined => {
    const parsed =
      typeof value === "number" ? value : typeof value === "string" ? Number(value) : Number.NaN;
    const count = positiveChannelCount(parsed);
    return count === null ? undefined : count;
  };
  return {
    inputChannels: read(source?.inputChannels ?? source?.input_channels),
    outputChannels: read(source?.outputChannels ?? source?.output_channels),
  };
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

export type TuningChannelTarget = "all" | "left" | "right";

/** 右侧栏紧凑扬声器列表：每个音箱位映射到它负责的声道目标。 */
export const SPEAKER_TARGET_ROWS: ReadonlyArray<{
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

export const DEFAULT_PRESET_ROWS: TuningPreset[] = BUILTIN_PRESETS.map((preset) => ({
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
export const DB_LABELS = [-60, -48, -36, -24, -12, 0] as const;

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

export function presetSnapshot(name: string, enabled: boolean): TuningState | null {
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

export function kindIconPath(kind: string): string {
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
/* Small shared helpers                                                      */
/* ------------------------------------------------------------------------- */

export function mergePresetRows(rows: TuningPreset[]): TuningPreset[] {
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

export function bandsForState(state: TuningState, target: TuningChannelTarget): TuningFilter[] {
  const global = state.filters.length > 0 ? state.filters : defaultTuningBands();
  if (target === "all") {
    return global;
  }
  const channel = target === "left" ? 0 : 1;
  const block = state.ifElse.find((entry) => entry.channel === channel);
  return block && block.then.length > 0 ? block.then : global;
}

export function stateWithBands(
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
