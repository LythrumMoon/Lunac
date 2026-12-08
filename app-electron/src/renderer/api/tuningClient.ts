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
import type {
  TuningApi,
  TuningCondBlock,
  TuningCopy,
  TuningFilter,
  TuningMeter,
  TuningPreset,
  TuningProbe,
  TuningResponse,
  TuningState,
} from "../windows/plugins/TuningWindow";

type RecordValue = Record<string, unknown>;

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
