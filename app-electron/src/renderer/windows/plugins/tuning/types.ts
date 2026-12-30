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
  inputChannels?: number;
  outputChannels?: number;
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

export const KIND_LABELS: Record<TuningKind, string> = {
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
