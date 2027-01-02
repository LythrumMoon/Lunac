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
  /** 防开麦降音质：关掉 Windows 通信自动压低其它音量。 */
  antiDucking?: boolean;
  /** DAC 直通：低抖动原生采样率直传 USB DAC。 */
  dacDirect?: boolean;
  /** 当前系统默认采集设备（用于识别 `CABLE Output` 被误设默认麦）。 */
  defaultCaptureDevice?: string | null;
  /** 采集链路风险提示（`CABLE Output` 误设默认麦 / 蓝牙 HFP 降质）。 */
  micRiskWarning?: string | null;
  /** 蓝牙耳机当前落在免手持（HFP）降质通道。 */
  bluetoothHfpRisk?: boolean;
  /** VB-Cable 内部驱动采样率（Hz）。 */
  vbcableInternalRate?: number | null;
  /** 虚拟声卡与端点采样率错配告警文案。 */
  sampleRateMismatchWarning?: string | null;
}

/** 随 `POST /api/tuning/global/mode` 一起透传的路由防护开关。 */
export interface GlobalModeOptions {
  antiDucking?: boolean;
  dacDirect?: boolean;
}

/**
 * 一条路由诊断提醒：顶栏提示圆点与「路由与设备」页诊断中心共用同一份数据。
 * `signature` 是稳定签名，用户点「不再提醒」后写进 `localStorage` 持久化。
 */
export interface RoutingAlert {
  signature: string;
  title: string;
  detail: string;
}

/** 「不再提醒」持久化键：JSON 数组，元素为 {@link RoutingAlert.signature}。 */
export const DISMISSED_ALERTS_STORAGE_KEY = "lunac.tuning.dismissedAlerts";

/** 游戏语音混音模式：纯净隔离（默认）/ 音源混音（音量合成器）。 */
export type GameVoiceMode = "isolated" | "mixer";

export const GAME_VOICE_MODES: ReadonlyArray<{ id: GameVoiceMode; label: string }> = [
  { id: "isolated", label: "纯净隔离" },
  { id: "mixer", label: "音源混音" },
];

/** 音源混音总音量（百分比）允许范围。 */
export const MIXER_MASTER_MIN = 0;
export const MIXER_MASTER_MAX = 150;

/** 音效板单条音源增益（dB）允许范围。 */
export const SOUNDBOARD_GAIN_MIN = -24;
export const SOUNDBOARD_GAIN_MAX = 12;

/** 把 daemon 回来的 `gameVoiceMode`（可能是 snake_case）归一成两种模式之一。 */
export function normalizeGameVoiceMode(value: unknown): GameVoiceMode {
  return typeof value === "string" && value.trim().toLowerCase() === "mixer"
    ? "mixer"
    : "isolated";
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
    options?: GlobalModeOptions,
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
