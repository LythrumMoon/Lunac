/**
 * Thin `lunac-daemon` adapter for the tuning console.
 *
 * The daemon returns `{ok, state}` envelopes whose filter fields are camelCase
 * while the persisted core config is snake_case. This module is the single
 * place that normalizes both directions, so the React surface only ever sees
 * one stable shape.
 */

import { useEffect, useMemo, useState } from "react";

import { DaemonClient } from "./daemonClient";
import { daemonGetJson, daemonPostJson } from "./daemonBridge";
import {
  normalizeGameVoiceMode,
  type GameVoiceMode,
} from "../windows/plugins/tuning/types";
import type {
  AudioRoutingMode,
  BufferProfile,
  FrPredictionPoint,
  GlobalAudioStatus,
  GlobalModeOptions,
  TuningApi,
  TuningCondBlock,
  TuningCopy,
  TuningFilter,
  TuningMeter,
  TuningPreset,
  TuningProbe,
  TuningResponse,
  TuningState,
  VbCableDownloadProgress,
} from "../windows/plugins/TuningWindow";

type RecordValue = Record<string, unknown>;

function asText(value: unknown, fallback = ""): string {
  return typeof value === "string" ? value : fallback;
}

function asNullableText(value: unknown): string | null {
  return typeof value === "string" && value.trim() ? value : null;
}

function clampPercent(value: number): number {
  return Math.max(0, Math.min(100, value));
}

function normalizeRoutingMode(value: unknown): AudioRoutingMode {
  return typeof value === "string" && value.trim().toLowerCase() === "global"
    ? "global"
    : "internal";
}

function normalizeBufferProfile(value: unknown): BufferProfile {
  return typeof value === "string" && value.trim().toLowerCase().replace(/[\s-]+/g, "_") === "low_latency"
    ? "low_latency"
    : "standard";
}

function optionalNumber(value: unknown): number | undefined {
  if (typeof value === "number" && Number.isFinite(value)) {
    return value;
  }
  if (typeof value === "string" && value.trim() !== "") {
    const parsed = Number(value);
    if (Number.isFinite(parsed)) {
      return parsed;
    }
  }
  return undefined;
}

export function normalizeGlobalAudioStatus(raw: unknown): GlobalAudioStatus {
  const source = isRecord(raw) ? raw : {};
  const status = isRecord(source.status) ? source.status : source;
  const devicesSource = Array.isArray(status.outputDevices)
    ? status.outputDevices
    : Array.isArray(status.output_devices)
      ? status.output_devices
      : [];
  const outputDevices = devicesSource
    .map((item) => {
      if (!isRecord(item)) {
        return null;
      }
      const id = asText(item.id, asText(item.name));
      if (!id) {
        return null;
      }
      return {
        id,
        name: asText(item.name, id),
        isDefault: asBoolean(item.isDefault ?? item.is_default ?? item.default, false),
      };
    })
    .filter((item): item is { id: string; name: string; isDefault: boolean } => item !== null);
  return {
    mode: normalizeRoutingMode(status.mode),
    vbcableInstalled: asBoolean(
      status.vbcableInstalled ?? status.vbcable_installed ?? status.installed,
      false,
    ),
    cableInputName: asNullableText(status.cableInputName ?? status.cable_input_name),
    cableOutputName: asNullableText(status.cableOutputName ?? status.cable_output_name),
    outputDevices,
    selectedOutput: asNullableText(status.selectedOutput ?? status.selected_output),
    running: asBoolean(status.running, false),
    error: asNullableText(status.error),
    bufferProfile: normalizeBufferProfile(status.bufferProfile ?? status.buffer_profile),
    latencyMs: optionalNumber(status.latencyMs ?? status.latency_ms),
    underrunCount: optionalNumber(status.underrunCount ?? status.underrun_count),
    inputSampleRate: optionalNumber(status.inputSampleRate ?? status.input_sample_rate),
    outputSampleRate: optionalNumber(status.outputSampleRate ?? status.output_sample_rate),
    inputChannels: optionalNumber(status.inputChannels ?? status.input_channels),
    outputChannels: optionalNumber(status.outputChannels ?? status.output_channels),
    antiDucking: asBoolean(status.antiDucking ?? status.anti_ducking, false),
    dacDirect: asBoolean(status.dacDirect ?? status.dac_direct, false),
    defaultCaptureDevice: asNullableText(
      status.defaultCaptureDevice ?? status.default_capture_device,
    ),
    micRiskWarning: asNullableText(status.micRiskWarning ?? status.mic_risk_warning),
    bluetoothHfpRisk: asBoolean(status.bluetoothHfpRisk ?? status.bluetooth_hfp_risk, false),
    vbcableInternalRate: optionalNumber(
      status.vbcableInternalRate ?? status.vbcable_internal_rate,
    ) ?? null,
    sampleRateMismatchWarning: asNullableText(
      status.sampleRateMismatchWarning ?? status.sample_rate_mismatch_warning,
    ),
  };
}

/**
 * Headphone FR prediction rows. The daemon may answer `{points:[...]}`, a bare
 * array, or snake_case keys, so every shape folds into one list here.
 */
export function normalizeFrPrediction(raw: unknown): FrPredictionPoint[] {
  const source = isRecord(raw) ? raw : {};
  const rows = Array.isArray(raw)
    ? raw
    : Array.isArray(source.points)
      ? source.points
      : Array.isArray(source.curve)
        ? source.curve
        : Array.isArray(source.filter)
          ? source.filter
          : [];
  return rows
    .map((item) => {
      if (!isRecord(item)) {
        return null;
      }
      const freqHz = firstNumber(item, ["freqHz", "freq_hz", "freq"], Number.NaN);
      if (!Number.isFinite(freqHz) || freqHz <= 0) {
        return null;
      }
      const headphoneDb = firstNumber(item, ["headphoneDb", "headphone_db"], 0);
      const eqDb = firstNumber(item, ["eqDb", "eq_db"], 0);
      const predictedDb = firstNumber(
        item,
        ["predictedDb", "predicted_db"],
        headphoneDb + eqDb,
      );
      return { freqHz, headphoneDb, eqDb, predictedDb };
    })
    .filter((item): item is FrPredictionPoint => item !== null)
    .sort((a, b) => a.freqHz - b.freqHz);
}

/** Read one UTF-8 text file through the daemon fs core. */
export async function readDaemonTextFile(path: string): Promise<string> {
  const payload = await daemonPostJson<RecordValue>("/api/core/fs/read", { path });
  const nested = isRecord(payload.file) ? payload.file : payload;
  const text =
    nested.content ?? nested.text ?? nested.data ?? payload.content ?? payload.text;
  if (typeof text === "string") {
    return text;
  }
  return "";
}

/* ------------------------------------------------------------------ */
/* EAPO / headphone-FR file text summaries                             */
/* ------------------------------------------------------------------ */

/** 一条从 Equalizer APO 文本里解析出来的 Filter 行，只用于界面预览。 */
export interface EapoFilterPreview {
  /** `PK` / `LSC` / `HSC` / `LPQ` / …（原样保留，读不出来时为空字符串）。 */
  kind: string;
  freqHz: number | null;
  gainDb: number | null;
  q: number | null;
  on: boolean;
}

/** 导入前的结构化摘要：总增益、频段数与每一条 Filter 的预览。 */
export interface EapoSummary {
  preampDb: number | null;
  filters: EapoFilterPreview[];
}

const EAPO_FILTER_LINE = /^filter(?:\s*\d+)?\s*:\s*(on|off)\s+([a-z]*)\s*(.*)$/i;

function eapoNumber(rest: string, pattern: RegExp): number | null {
  const match = pattern.exec(rest);
  if (!match) {
    return null;
  }
  const value = Number(match[1]);
  return Number.isFinite(value) ? value : null;
}

/**
 * 解析 Equalizer APO / AutoEQ 文本的摘要（只读预览，权威解析仍在 daemon）。
 *
 * 界面不该让用户对着一个大黑文本框手改 `Filter 1: ON PK Fc …`，所以这里把
 * 文件内容压成「总增益 + 频段数 + 频点/增益/Q 预览表」。认不出的行直接跳过，
 * 真正的校验仍交给 `POST /api/tuning/eapo/import`。
 */
export function summarizeEapoText(text: string): EapoSummary {
  let preampDb: number | null = null;
  const filters: EapoFilterPreview[] = [];
  for (const raw of (text ?? "").split(/\r?\n/)) {
    const line = raw.trim();
    if (!line || line.startsWith("#")) {
      continue;
    }
    const preamp = /^preamp\s*:\s*([-+]?\d*\.?\d+)\s*db/i.exec(line);
    if (preamp) {
      const value = Number(preamp[1]);
      if (Number.isFinite(value)) {
        preampDb = value;
      }
      continue;
    }
    const filter = EAPO_FILTER_LINE.exec(line);
    if (!filter) {
      continue;
    }
    const rest = filter[3] ?? "";
    filters.push({
      on: filter[1].toLowerCase() === "on",
      kind: (filter[2] ?? "").toUpperCase(),
      freqHz: eapoNumber(rest, /\bfc\s+([-+]?\d*\.?\d+)\s*hz/i),
      gainDb: eapoNumber(rest, /\bgain\s+([-+]?\d*\.?\d+)\s*db/i),
      q: eapoNumber(rest, /\bq\s+([-+]?\d*\.?\d+)/i),
    });
  }
  return { preampDb, filters };
}

/** 耳机 FR 文件（`.txt` / `.csv` / `.fr`）里解析出的一条频响点。 */
export interface FrFilePoint {
  freqHz: number;
  db: number;
}

/** 耳机 FR 文件摘要：点数 + 频率范围 + 前若干个点（供预览表）。 */
export interface FrFileSummary {
  count: number;
  minFreqHz: number | null;
  maxFreqHz: number | null;
  preview: FrFilePoint[];
}

/**
 * 解析耳机 FR 文本（AutoEq / REW 风格：`频率 分贝` 两列，逗号或空白分隔）。
 *
 * 只接受正频率；表头、注释与多余列一律忽略。真实预测仍由 daemon 的
 * `POST /api/tuning/fr-predict` 负责，这里只是让导入前能看清选的是什么文件。
 */
export function summarizeFrText(text: string, previewLimit = 6): FrFileSummary {
  const points: FrFilePoint[] = [];
  for (const raw of (text ?? "").split(/\r?\n/)) {
    const line = raw.trim();
    if (!line || line.startsWith("#") || line.startsWith("//")) {
      continue;
    }
    const parts = line.split(/[,;\s]+/).filter(Boolean);
    if (parts.length < 2) {
      continue;
    }
    const freqHz = Number(parts[0]);
    const db = Number(parts[1]);
    if (!Number.isFinite(freqHz) || freqHz <= 0 || !Number.isFinite(db)) {
      continue;
    }
    points.push({ freqHz, db });
  }
  if (points.length === 0) {
    return { count: 0, minFreqHz: null, maxFreqHz: null, preview: [] };
  }
  let minFreqHz = Infinity;
  let maxFreqHz = -Infinity;
  for (const point of points) {
    minFreqHz = Math.min(minFreqHz, point.freqHz);
    maxFreqHz = Math.max(maxFreqHz, point.freqHz);
  }
  return {
    count: points.length,
    minFreqHz,
    maxFreqHz,
    preview: points.slice(0, Math.max(0, previewLimit)),
  };
}

/** Fold the three prediction columns into SVG-friendly `{freqHz, db}` points. */
export function pickFrCurve(
  points: FrPredictionPoint[],
  column: "headphoneDb" | "eqDb" | "predictedDb",
): { freqHz: number; db: number }[] {
  return points.map((point) => ({ freqHz: point.freqHz, db: point[column] }));
}

const DOWNLOAD_STAGES = [
  "idle",
  "downloading",
  "extracting",
  "installing",
  "completed",
  "cancelled",
  "error",
] as const;

function normalizeDownloadStage(value: unknown): VbCableDownloadProgress["stage"] {
  if (typeof value === "string") {
    const normalized = value.trim().toLowerCase();
    const match = DOWNLOAD_STAGES.find((stage) => stage === normalized);
    if (match) {
      return match;
    }
  }
  return "idle";
}

export function normalizeVbCableProgress(raw: unknown): VbCableDownloadProgress {
  const source = isRecord(raw) ? raw : {};
  const progress = isRecord(source.progress) ? source.progress : source;
  const downloadedBytes = Math.max(
    0,
    asNumber(progress.downloadedBytes ?? progress.downloaded_bytes, 0),
  );
  const totalBytes = Math.max(0, asNumber(progress.totalBytes ?? progress.total_bytes, 0));
  const computed = totalBytes > 0 ? (downloadedBytes / totalBytes) * 100 : 0;
  const percent = clampPercent(asNumber(progress.percent, computed));
  return {
    active: asBoolean(progress.active, false),
    stage: normalizeDownloadStage(progress.stage ?? progress.phase),
    fileName: asText(progress.fileName ?? progress.file_name ?? progress.filename, ""),
    downloadedBytes,
    totalBytes,
    percent: Number.isFinite(percent) ? percent : 0,
    speedBytesPerSec: Math.max(
      0,
      asNumber(progress.speedBytesPerSec ?? progress.speed_bytes_per_sec ?? progress.speed, 0),
    ),
    vbcableInstalled: asBoolean(
      progress.vbcableInstalled ?? progress.vbcable_installed ?? progress.installed,
      false,
    ),
    error: asNullableText(progress.error),
  };
}

function isRecord(value: unknown): value is RecordValue {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function asNumber(value: unknown, fallback = 0): number {
  if (typeof value === "number" && Number.isFinite(value)) {
    return value;
  }
  if (typeof value === "string" && value.trim() !== "") {
    const parsed = Number(value);
    if (Number.isFinite(parsed)) {
      return parsed;
    }
  }
  return fallback;
}

function firstNumber(source: RecordValue, keys: string[], fallback = 0): number {
  for (const key of keys) {
    if (key in source) {
      return asNumber(source[key], fallback);
    }
  }
  return fallback;
}

function asBoolean(value: unknown, fallback = false): boolean {
  if (typeof value === "boolean") {
    return value;
  }
  if (value === "true" || value === 1) {
    return true;
  }
  if (value === "false" || value === 0) {
    return false;
  }
  return fallback;
}

function channelNumber(value: unknown, fallback = 0): number {
  if (typeof value === "number" && Number.isFinite(value)) {
    return Math.max(0, Math.round(value));
  }
  if (typeof value === "string") {
    const normalized = value.trim().toLowerCase();
    if (normalized === "l" || normalized === "left") {
      return 0;
    }
    if (normalized === "r" || normalized === "right") {
      return 1;
    }
    const parsed = Number(normalized);
    if (Number.isFinite(parsed)) {
      return Math.max(0, Math.round(parsed));
    }
  }
  return fallback;
}

export function normalizeTuningFilter(
  value: unknown,
  index: number,
): TuningFilter {
  const source = isRecord(value) ? value : {};
  return {
    id:
      typeof source.id === "string" && source.id.trim()
        ? source.id
        : `band-${index}`,
    kind: typeof source.kind === "string" ? source.kind : "peaking",
    freqHz: firstNumber(source, ["freqHz", "freq_hz", "freq"], 1_000),
    gainDb: firstNumber(source, ["gainDb", "gain_db", "gain"], 0),
    q: firstNumber(source, ["q"], 0.707),
    on: asBoolean(source.on, true),
  };
}

export function normalizeTuningFilters(value: unknown): TuningFilter[] {
  return Array.isArray(value)
    ? value.map((item, index) => normalizeTuningFilter(item, index))
    : [];
}

function normalizeChannelCopy(value: unknown): TuningCopy[] {
  if (!Array.isArray(value)) {
    return [];
  }
  return value
    .map((item) => {
      if (!isRecord(item)) {
        return null;
      }
      return {
        from: channelNumber(item.from, 0),
        to: channelNumber(item.to, 1),
      };
    })
    .filter((item): item is TuningCopy => item !== null);
}

function clampRange(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, value));
}

export function normalizeCrossfeedMode(value: unknown): TuningState["crossfeedMode"] {
  if (typeof value !== "string") {
    return "off";
  }
  const normalized = value.trim().toLowerCase().replace(/[\s-]+/g, "_");
  if (normalized === "jan_meier" || normalized === "janmeier") {
    return "jan_meier";
  }
  if (normalized === "chu_moy" || normalized === "chumoy") {
    return "chu_moy";
  }
  return "off";
}

function normalizeIfElse(value: unknown): TuningCondBlock[] {
  if (!Array.isArray(value)) {
    return [];
  }
  return value
    .map((item) => {
      if (!isRecord(item)) {
        return null;
      }
      return {
        channel: channelNumber(item.channel, 0),
        then: normalizeTuningFilters(item.then),
        else: normalizeTuningFilters(item.else),
      };
    })
    .filter((item): item is TuningCondBlock => item !== null);
}

export function normalizeTuningState(raw: unknown): TuningState {
  const source = isRecord(raw) ? raw : {};
  return {
    enabled: asBoolean(source.enabled, false),
    preset: typeof source.preset === "string" ? source.preset : "flat",
    preampDb: firstNumber(source, ["preampDb", "preamp_db"], 0),
    bassDb: firstNumber(source, ["bassDb", "bass_db"], 0),
    trebleDb: firstNumber(source, ["trebleDb", "treble_db"], 0),
    filters: normalizeTuningFilters(source.filters),
    graphicEq: Array.isArray(source.graphicEq)
      ? source.graphicEq
      : Array.isArray(source.graphic_eq)
        ? source.graphic_eq
        : [],
    delayMs: firstNumber(source, ["delayMs", "delay_ms"], 0),
    channelCopy: normalizeChannelCopy(source.channelCopy ?? source.channel_copy),
    convolution:
      typeof source.convolution === "string" && source.convolution.trim()
        ? source.convolution
        : null,
    ifElse: normalizeIfElse(source.ifElse ?? source.if_else),
    balance: clampRange(firstNumber(source, ["balance"], 0), -1, 1),
    leftDampingDb: clampRange(
      firstNumber(source, ["leftDampingDb", "left_damping_db"], 0),
      -30,
      0,
    ),
    rightDampingDb: clampRange(
      firstNumber(source, ["rightDampingDb", "right_damping_db"], 0),
      -30,
      0,
    ),
    leftDelayUs: clampRange(
      firstNumber(source, ["leftDelayUs", "left_delay_us"], 0),
      0,
      50_000,
    ),
    rightDelayUs: clampRange(
      firstNumber(source, ["rightDelayUs", "right_delay_us"], 0),
      0,
      50_000,
    ),
    crossfeedMode: normalizeCrossfeedMode(
      source.crossfeedMode ?? source.crossfeed_mode,
    ),
    crossfeedStrength: clampRange(
      firstNumber(source, ["crossfeedStrength", "crossfeed_strength"], 0.5),
      0,
      1,
    ),
    stereoWidth: clampRange(
      firstNumber(source, ["stereoWidth", "stereo_width"], 1),
      0,
      2,
    ),
    autoPreamp: asBoolean(source.autoPreamp ?? source.auto_preamp, false),
  };
}

export function normalizeTuningMeter(raw: unknown): TuningMeter {
  const source = isRecord(raw) ? raw : {};
  return {
    peakL: firstNumber(source, ["peakL", "peak_l"], 0),
    peakR: firstNumber(source, ["peakR", "peak_r"], 0),
    rmsL: firstNumber(source, ["rmsL", "rms_l"], 0),
    rmsR: firstNumber(source, ["rmsR", "rms_r"], 0),
    peakDbL: firstNumber(source, ["peakDbL", "peak_db_l"], -96),
    peakDbR: firstNumber(source, ["peakDbR", "peak_db_r"], -96),
    rmsDbL: firstNumber(source, ["rmsDbL", "rms_db_l"], -96),
    rmsDbR: firstNumber(source, ["rmsDbR", "rms_db_r"], -96),
    clippedSamples: Math.max(
      0,
      Math.round(
        firstNumber(source, ["clippedSamples", "clipped_samples"], 0),
      ),
    ),
    autoPreampReductionDb: firstNumber(
      source,
      ["autoPreampReductionDb", "auto_preamp_reduction_db"],
      0,
    ),
  };
}

function parseEapoImport(payload: RecordValue): {
  state: TuningState;
  response?: TuningResponse;
} {
  const result: { state: TuningState; response?: TuningResponse } = {
    state: normalizeTuningState(payload.state),
  };
  if (isRecord(payload.response)) {
    result.response = parseResponse(payload.response);
  }
  return result;
}

function serializeFilter(filter: TuningFilter): RecordValue {
  return {
    id: filter.id,
    kind: filter.kind,
    freqHz: filter.freqHz,
    gainDb: filter.gainDb,
    q: filter.q,
    on: filter.on,
  };
}

export function serializeTuningState(state: TuningState): RecordValue {
  return {
    enabled: state.enabled,
    preset: state.preset,
    preampDb: state.preampDb,
    bassDb: state.bassDb,
    trebleDb: state.trebleDb,
    filters: state.filters.map(serializeFilter),
    graphicEq: state.graphicEq,
    delayMs: state.delayMs,
    channelCopy: state.channelCopy,
    convolution: state.convolution,
    ifElse: state.ifElse.map((block) => ({
      channel: block.channel,
      then: block.then.map(serializeFilter),
      else: block.else.map(serializeFilter),
    })),
    balance: state.balance ?? 0,
    leftDampingDb: state.leftDampingDb ?? 0,
    rightDampingDb: state.rightDampingDb ?? 0,
    leftDelayUs: state.leftDelayUs ?? 0,
    rightDelayUs: state.rightDelayUs ?? 0,
    crossfeedMode: state.crossfeedMode ?? "off",
    crossfeedStrength: state.crossfeedStrength ?? 0.5,
    stereoWidth: state.stereoWidth ?? 1,
    autoPreamp: state.autoPreamp ?? false,
  };
}

function parsePresets(payload: RecordValue): TuningPreset[] {
  const rows: TuningPreset[] = [];
  const seen = new Set<string>();
  const push = (name: unknown, builtin: boolean) => {
    if (typeof name !== "string" || !name.trim() || seen.has(name)) {
      return;
    }
    seen.add(name);
    rows.push({ id: name, name, builtin });
  };
  if (Array.isArray(payload.items)) {
    for (const item of payload.items) {
      if (isRecord(item)) {
        push(item.name, asBoolean(item.builtin, false));
      }
    }
  }
  if (Array.isArray(payload.presets)) {
    for (const item of payload.presets) {
      if (isRecord(item)) {
        push(item.name, asBoolean(item.builtin, true));
      } else {
        push(item, true);
      }
    }
  }
  if (Array.isArray(payload.userPresets)) {
    for (const item of payload.userPresets) {
      push(item, false);
    }
  }
  return rows;
}

function parseResponse(payload: RecordValue): TuningResponse {
  const pointsSource = Array.isArray(payload.points) ? payload.points : [];
  const points = pointsSource
    .map((item) => {
      if (!isRecord(item)) {
        return null;
      }
      const freqHz = firstNumber(item, ["freqHz", "freq_hz"], Number.NaN);
      const db = firstNumber(item, ["db"], Number.NaN);
      if (!Number.isFinite(freqHz) || !Number.isFinite(db)) {
        return null;
      }
      return { freqHz, db };
    })
    .filter((item): item is { freqHz: number; db: number } => item !== null);
  const peakDb = asNumber(payload.peakDb, points.reduce((peak, point) => Math.max(peak, point.db), 0));
  return {
    points,
    peakDb,
    sampleRate: asNumber(payload.sampleRate, 48_000),
    channels: Math.max(1, Math.round(asNumber(payload.channels, 2))),
  };
}

function parseProbe(payload: RecordValue): TuningProbe {
  return {
    sampleRate: asNumber(payload.sampleRate, 48_000),
    channels: Math.max(1, Math.round(asNumber(payload.channels, 2))),
    latencyMs: asNumber(payload.latencyMs, 0),
    engine: typeof payload.engine === "string" ? payload.engine : "tuning-engine",
  };
}

export function createTuningApi(client: DaemonClient): TuningApi {
  return {
    async getState() {
      const payload = await client.getJson<RecordValue>("/api/tuning/state");
      return normalizeTuningState(payload.state);
    },
    async commitState(state: TuningState) {
      const payload = await client.postJson<RecordValue>(
        "/api/tuning/state",
        serializeTuningState(state),
      );
      return normalizeTuningState(payload.state);
    },
    async setEnabled(enabled: boolean) {
      const payload = await client.postJson<RecordValue>("/api/tuning/enabled", { enabled });
      return normalizeTuningState(payload.state);
    },
    async reset() {
      const payload = await client.postJson<RecordValue>("/api/tuning/reset", {});
      return normalizeTuningState(payload.state);
    },
    async getResponse() {
      const payload = await client.getJson<RecordValue>("/api/tuning/response");
      return parseResponse(payload);
    },
    async getPresets() {
      const payload = await client.getJson<RecordValue>("/api/tuning/presets");
      return parsePresets(payload);
    },
    async savePreset(name: string, overwrite = false) {
      const payload = await client.postJson<RecordValue>("/api/tuning/presets", {
        name,
        overwrite,
      });
      return normalizeTuningState(payload.state);
    },
    async applyPreset(name: string) {
      const payload = await client.postJson<RecordValue>("/api/tuning/presets/apply", {
        name,
      });
      return normalizeTuningState(payload.state);
    },
    async deletePreset(name: string) {
      const payload = await client.deleteJson<RecordValue>(
        `/api/tuning/presets/${encodeURIComponent(name)}`,
      );
      return normalizeTuningState(payload.state);
    },
    async getProbe() {
      const payload = await client.getJson<RecordValue>("/api/tuning/probe");
      return parseProbe(payload);
    },
    async getMeter() {
      const payload = await client.getJson<RecordValue>("/api/tuning/meter");
      const source = isRecord(payload.meter)
        ? payload.meter
        : isRecord(payload.state)
          ? payload.state
          : payload;
      return normalizeTuningMeter(source);
    },
    async importEapo(text: string) {
      const payload = await client.postJson<RecordValue>("/api/tuning/eapo/import", {
        text,
      });
      return parseEapoImport(payload);
    },
    async exportEapo() {
      const payload = await client.getJson<RecordValue>("/api/tuning/eapo/export");
      const text =
        typeof payload.text === "string"
          ? payload.text
          : typeof payload.eapo === "string"
            ? payload.eapo
            : "";
      return text;
    },
  };
}

/** 单个运行中应用的音量合成器状态（`GET /api/tuning/mic/sessions`）。 */
export interface MicMixerApp {
  pid: number;
  name: string;
  isolatedFromMic?: boolean;
  mixEnabled?: boolean;
  /** 0.0-1.5 增益比例，与 daemon 的 `mixerMasterVolume` 同单位。 */
  mixVolume?: number;
}

/** `POST /api/tuning/mic/app-mix` 请求体：`volume` 同样是 0.0-1.5 比例。 */
export interface MicAppMixPayload {
  pid: number;
  name?: string;
  enabled: boolean;
  volume: number;
}

export interface MicSessions {
  gameVoiceMode: GameVoiceMode;
  /** 0.0-1.5 增益比例。 */
  mixerMasterVolume: number;
  activeApps: MicMixerApp[];
}

const MIC_MIX_VOLUME_MAX = 1.5;

/** 音量既有 0.0-1.5 比例也有 0-150 百分比的可能，统一收敛成比例。 */
function normalizeMixVolume(raw: unknown, fallback: number): number {
  const value =
    typeof raw === "number"
      ? raw
      : typeof raw === "string" && raw.trim()
        ? Number(raw)
        : Number.NaN;
  if (!Number.isFinite(value)) {
    return fallback;
  }
  const ratio = value > MIC_MIX_VOLUME_MAX ? value / 100 : value;
  return Math.max(0, Math.min(MIC_MIX_VOLUME_MAX, Math.round(ratio * 1000) / 1000));
}

function normalizeMicApp(raw: unknown): MicMixerApp | null {
  if (!isRecord(raw)) {
    return null;
  }
  const pidRaw = raw.pid;
  const pid =
    typeof pidRaw === "number"
      ? Math.round(pidRaw)
      : typeof pidRaw === "string" && pidRaw.trim()
        ? Math.round(Number(pidRaw))
        : Number.NaN;
  if (!Number.isFinite(pid)) {
    return null;
  }
  const app: MicMixerApp = {
    pid,
    name: asText(raw.name, `PID ${pid}`),
    mixEnabled: asBoolean(raw.mixEnabled ?? raw.mix_enabled, false),
    mixVolume: normalizeMixVolume(raw.mixVolume ?? raw.mix_volume, 1),
  };
  const isolated = raw.isolatedFromMic ?? raw.isolated_from_mic;
  if (typeof isolated === "boolean") {
    app.isolatedFromMic = isolated;
  }
  return app;
}

/** Normalize `GET /api/tuning/mic/sessions` into one stable shape (dedup by pid). */
export function normalizeMicSessions(raw: unknown): MicSessions {
  const root = isRecord(raw) ? raw : {};
  const source = isRecord(root.sessions) ? root.sessions : root;
  const appsRaw = Array.isArray(source.activeApps)
    ? source.activeApps
    : Array.isArray(source.active_apps)
      ? source.active_apps
      : [];
  const seen = new Set<number>();
  const activeApps: MicMixerApp[] = [];
  for (const entry of appsRaw) {
    const app = normalizeMicApp(entry);
    if (app && !seen.has(app.pid)) {
      seen.add(app.pid);
      activeApps.push(app);
    }
  }
  return {
    gameVoiceMode: normalizeGameVoiceMode(source.gameVoiceMode ?? source.game_voice_mode),
    mixerMasterVolume: normalizeMixVolume(
      source.mixerMasterVolume ?? source.mixer_master_volume,
      0.8,
    ),
    activeApps,
  };
}

/**
 * 游戏语音音量合成器（运行中应用音源）。
 *
 * 与 {@link globalAudioApi} 一样走 `daemonBridge`，打包后的 Electron 窗口只持有
 * `window.lunac.getDaemon()`，没有相对 `fetch` 的页面基址。
 */
export const micMixerApi = {
  async getMicSessions(): Promise<MicSessions> {
    return normalizeMicSessions(await daemonGetJson<RecordValue>("/api/tuning/mic/sessions"));
  },
  /** 写入单条应用的「混入语音」开关与独立音量；daemon 回更新后的会话表时顺带归一。 */
  async setMicAppMix(payload: MicAppMixPayload): Promise<MicSessions | null> {
    const body: RecordValue = {
      pid: Math.round(payload.pid),
      enabled: payload.enabled,
      volume: Math.max(
        0,
        Math.min(MIC_MIX_VOLUME_MAX, Math.round(payload.volume * 1000) / 1000),
      ),
    };
    if (typeof payload.name === "string" && payload.name) {
      body.name = payload.name;
    }
    const response = await daemonPostJson<RecordValue>("/api/tuning/mic/app-mix", body);
    // daemon 可能回更新后的会话表，也可能只回 `{ok}`：后者返回 null，交给调用方乐观态。
    return Array.isArray(response.activeApps) ? normalizeMicSessions(response) : null;
  },
};

/**
 * Global / system-wide audio routing adapter.
 *
 * These routes are consumed by packaged Electron windows that only hold
 * `window.lunac.getDaemon()`, so they go through `daemonBridge` (loopback port +
 * Bearer token) instead of a relative `fetch`.
 */
export const globalAudioApi = {
  async getGlobalStatus(): Promise<GlobalAudioStatus> {
    return normalizeGlobalAudioStatus(
      await daemonGetJson<RecordValue>("/api/tuning/global/status"),
    );
  },
  async setGlobalMode(
    mode: AudioRoutingMode,
    outputDevice?: string,
    bufferProfile?: BufferProfile,
    options?: GlobalModeOptions,
  ): Promise<GlobalAudioStatus> {
    const body: RecordValue = { mode };
    if (typeof outputDevice === "string" && outputDevice) {
      body.outputDevice = outputDevice;
    }
    if (bufferProfile) {
      body.bufferProfile = bufferProfile;
    }
    // 路由防护开关（防开麦降音质 / DAC 直通）逐字段透传，未指定就不发。
    if (options && typeof options.antiDucking === "boolean") {
      body.antiDucking = options.antiDucking;
    }
    if (options && typeof options.dacDirect === "boolean") {
      body.dacDirect = options.dacDirect;
    }
    return normalizeGlobalAudioStatus(
      await daemonPostJson<RecordValue>("/api/tuning/global/mode", body),
    );
  },
  /**
   * Batch 14：停桥并把 Windows 默认播放设备切回接管前的物理扬声器。
   * 退出应用（`before-quit`）与「退出全局模式」都走它。
   */
  async restoreGlobalAudio(): Promise<{ ok: boolean; restored: boolean }> {
    const response = await daemonPostJson<RecordValue>("/api/tuning/global/restore", {});
    return {
      ok: asBoolean(response.ok, true),
      restored: asBoolean(response.restored, false),
    };
  },
  /**
   * Predict `headphone FR + EQ` synergy. `frText` is the raw `.txt` FR import
   * (AutoEq / REW style), not a path — the renderer reads the file first.
   */
  async predictFrCurve(
    frText: string,
    includePreamp = true,
    includeShelves = true,
  ): Promise<FrPredictionPoint[]> {
    return normalizeFrPrediction(
      await daemonPostJson<RecordValue>("/api/tuning/fr-predict", {
        text: frText,
        includePreamp,
        includeShelves,
      }),
    );
  },
  async startVbCableDownload(): Promise<{ ok: boolean; started?: boolean }> {
    const payload = await daemonPostJson<RecordValue>("/api/tuning/vbcable/download", {});
    return { ok: asBoolean(payload.ok, true), started: asBoolean(payload.started, true) };
  },
  async getVbCableProgress(): Promise<VbCableDownloadProgress> {
    return normalizeVbCableProgress(
      await daemonGetJson<RecordValue>("/api/tuning/vbcable/progress"),
    );
  },
  async cancelVbCableDownload(): Promise<{ ok: boolean; cancelled?: boolean }> {
    const payload = await daemonPostJson<RecordValue>("/api/tuning/vbcable/cancel", {});
    return { ok: asBoolean(payload.ok, true), cancelled: asBoolean(payload.cancelled, true) };
  },
};

/** Resolve the process-wide daemon handshake once; `null` means offline. */
export function useTuningApi(enabled = true): TuningApi | null {
  const [client, setClient] = useState<DaemonClient | null>(null);

  useEffect(() => {
    if (!enabled) {
      setClient(null);
      return;
    }
    let active = true;
    const loader = typeof window === "undefined" ? undefined : window.lunac?.getDaemon;
    if (!loader) {
      setClient(null);
      return;
    }
    loader()
      .then((handshake) => {
        if (!active) {
          return;
        }
        if (handshake && handshake.port > 0 && handshake.token) {
          setClient(new DaemonClient({ handshake }));
        } else {
          setClient(null);
        }
      })
      .catch(() => {
        if (active) {
          setClient(null);
        }
      });
    return () => {
      active = false;
    };
  }, [enabled]);

  return useMemo(() => (client ? createTuningApi(client) : null), [client]);
}
