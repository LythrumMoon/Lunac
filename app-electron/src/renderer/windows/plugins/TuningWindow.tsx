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
  type KeyboardEvent as ReactKeyboardEvent,
} from "react";

import {
  normalizeTuningMeter,
  normalizeTuningState,
  useTuningApi,
} from "../../api/tuningClient";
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

const MAX_BANDS = 16;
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
}

export type TuningCrossfeedMode = "off" | "jan_meier" | "chu_moy";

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
}

export type TuningChannelTarget = "all" | "left" | "right";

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

export const METER_FLOOR_DB = -60;
export const METER_POLL_MS = 250;

const DB_LABELS = [0, -12, -24, -36, -48, -60] as const;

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

export function graphY(db: number): number {
  const ratio = (MAX_GAIN - Math.max(-MAX_GAIN, Math.min(MAX_GAIN, db))) / (MAX_GAIN * 2);
  return GRAPH_TOP + ratio * GRAPH_PLOT_HEIGHT;
}

export function graphPath(points: FrequencyPoint[]): string {
  if (points.length === 0) {
    return "";
  }
  return points
    .map((point, index) => `${index === 0 ? "M" : "L"}${graphX(point.freqHz).toFixed(2)} ${graphY(point.db).toFixed(2)}`)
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
}

function FrequencyResponsePanel({
  bands,
  state,
  probe,
  backend,
  onBandChange,
  onCommit,
  onClose,
}: FrequencyResponsePanelProps) {
  const [includePreamp, setIncludePreamp] = useState(true);
  const [includeShelves, setIncludeShelves] = useState(true);
  const [dragIndex, setDragIndex] = useState<number | null>(null);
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
      const gainDb = MAX_GAIN - yRatio * MAX_GAIN * 2;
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
  }, [dragIndex, onBandChange, onCommit]);

  const verticalGrid = [20, 50, 100, 200, 500, 1_000, 2_000, 5_000, 10_000, 20_000];
  const horizontalGrid = [-30, -20, -10, 0, 10, 20, 30];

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
              <linearGradient id="lunac-tuning-curve" x1="0%" y1="0%" x2="100%" y2="0%">
                <stop offset="0%" stopColor="#7f93aa" />
                <stop offset="55%" stopColor="#dce2ea" />
                <stop offset="100%" stopColor="#9bb0c7" />
              </linearGradient>
              <filter id="lunac-tuning-glow" x="-20%" y="-40%" width="140%" height="180%">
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
                  y1={graphY(db)}
                  y2={graphY(db)}
                  className={
                    db === 0
                      ? "lunac-tuning__graph-grid lunac-tuning__graph-grid--zero"
                      : "lunac-tuning__graph-grid"
                  }
                />
                <text
                  x={GRAPH_LEFT - 8}
                  y={graphY(db) + 3}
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
              d={graphPath(points)}
              className="lunac-tuning__graph-curve"
              filter="url(#lunac-tuning-glow)"
            />

            {bands.map((filter, index) => (
              <g key={filter.id}>
                <circle
                  cx={graphX(filter.freqHz)}
                  cy={graphY(filter.gainDb)}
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
                  cy={graphY(filter.gainDb)}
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
            <span className="lunac-tuning__effect-label">全局延迟</span>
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
            <input
              className="lunac-tuning__delay-input"
              aria-label="全局延迟数值"
              type="number"
              min={0}
              max={MAX_DELAY}
              step={10}
              value={Math.round(state.delayMs)}
              onChange={(event) => onDelayChange(clampDelay(Number(event.target.value)))}
            />
            <span className="lunac-tuning__effect-hint">上下拖动调节，右键归零</span>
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
            <span className="lunac-tuning__effect-label">声道复制路由矩阵</span>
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
          </section>

          <section className="lunac-tuning__effect-card lunac-tuning__effect-card--planned">
            <span className="lunac-tuning__effect-label">立体声平衡</span>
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
              <input
                className="lunac-tuning__number"
                aria-label="立体声平衡数值"
                type="number"
                min={-1}
                max={1}
                step={0.05}
                value={Number(balance.toFixed(2))}
                onChange={(event) =>
                  onPhase2Change({ balance: clampBalance(Number(event.target.value)) })
                }
              />
              <span className="lunac-tuning__effect-hint">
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
            <span className="lunac-tuning__effect-label">声道微延迟</span>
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
              <input
                className="lunac-tuning__number"
                aria-label="左声道延迟数值"
                type="number"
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
              <input
                className="lunac-tuning__number"
                aria-label="右声道延迟数值"
                type="number"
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
            </div>
            <span className="lunac-tuning__effect-hint">0 - 50000 us，用于耳机与音箱的声道对时</span>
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
          </section>

          <section className="lunac-tuning__effect-card">
            <span className="lunac-tuning__effect-label">立体声加宽</span>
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
        </div>
      </section>
    </div>
  );
}

/* ------------------------------------------------------------------------- */
/* Main window                                                               */
/* ------------------------------------------------------------------------- */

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
  return (
    <div className="lunac-tuning__meter-row" data-testid={`tuning-meter-${channel}`}>
      <span className="lunac-tuning__meter-label">{channel}</span>
      <div className="lunac-tuning__meter-track" aria-hidden="true">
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
      >
        {meterDbText(peakDb)}
      </span>
    </div>
  );
}

function LiveMeter({ meter, autoPreamp, onToggleAutoPreamp }: LiveMeterProps) {
  const active = meter ?? EMPTY_METER;
  const clipped = active.clippedSamples > 0;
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
        <span
          className="lunac-tuning__meter-clip"
          data-testid="tuning-meter-clip"
          data-active={clipped ? "true" : "false"}
        >
          {clipped ? `削波 ${active.clippedSamples}` : "削波 0"}
        </span>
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
  const canImport = mode === "import" && Boolean(api?.importEapo) && !busy;
  const canExport = mode === "export" && Boolean(api?.exportEapo);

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
            <textarea
              className="lunac-tuning__eapo-text"
              aria-label="EAPO 文本"
              spellCheck={false}
              placeholder={"Preamp: -6.0 dB\nFilter: ON PK Fc 105 Hz Gain 3.0 dB Q 0.70"}
              value={draft}
              onChange={(event) => onDraftChange(event.target.value)}
            />
            <div className="lunac-tuning__eapo-actions">
              <span className="lunac-tuning__effect-hint">
                {canImport ? "支持 Equalizer APO 与 AutoEQ 导出的 .txt" : "当前引擎未连接，导入不可用"}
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
            <textarea
              className="lunac-tuning__eapo-text"
              aria-label="EAPO 导出文本"
              spellCheck={false}
              readOnly
              value={result}
            />
            <div className="lunac-tuning__eapo-actions">
              <span className="lunac-tuning__effect-hint">
                {copyState === "copied"
                  ? "已复制到剪贴板"
                  : copyState === "failed"
                    ? "剪贴板不可用，请手动选择文本"
                    : canExport
                      ? "双击全选后可粘贴到 Equalizer APO 配置"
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
                className="lunac-tuning__glass-button lunac-tuning__glass-button--accent"
                aria-label="复制文本"
                data-testid="tuning-eapo-copy"
                disabled={!result}
                onClick={copyText}
              >
                {copyState === "copied" ? "已复制" : "复制文本"}
              </button>
            </div>
          </>
        )}

        {error ? (
          <span className="lunac-tuning__eapo-error" data-testid="tuning-eapo-error">
            {error}
          </span>
        ) : null}
      </section>
    </div>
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
}: TuningWindowProps) {
  const automaticApi = useTuningApi(autoConnect && api === undefined);
  const activeApi = api === undefined ? automaticApi : api;

  const [state, setState] = useState<TuningState>(initialState);
  const [presetRows, setPresetRows] = useState<TuningPreset[]>(() =>
    mergePresetRows([...DEFAULT_PRESET_ROWS, ...initialPresets]),
  );
  const [probe, setProbe] = useState<TuningProbe | null>(initialProbe);
  const [status, setStatus] = useState<"loading" | "online" | "offline">("loading");
  const [presetName, setPresetName] = useState("");
  const [channelTarget, setChannelTarget] = useState<TuningChannelTarget>("all");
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
    if (!meterPolling || !client || !readMeter) {
      return;
    }
    let cancelled = false;
    const tick = () => {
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
  }, [meterPolling, activeApi]);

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
    const sampleRate = backendResponse?.sampleRate ?? probe?.sampleRate ?? 48_000;
    const channels = backendResponse?.channels ?? probe?.channels ?? 2;
    return `${(sampleRate / 1_000).toFixed(1)} kHz · ${channels} ch`;
  }, [backendResponse, probe]);

  const statusLabel =
    status === "online" ? "实时" : status === "loading" ? "连接中" : "离线预览";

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
                <input
                  className="lunac-tuning__number"
                  aria-label={`${item.label}数值`}
                  type="number"
                  min={item.min}
                  max={item.max}
                  step={0.5}
                  value={Number(value.toFixed(1))}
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
              </div>
            );
          })}
        </div>

        {activeApi?.getMeter && state.enabled ? (
          <div className="lunac-tuning__meter-slot">
            <LiveMeter
              meter={meter}
              autoPreamp={Boolean(state.autoPreamp)}
              onToggleAutoPreamp={toggleAutoPreamp}
            />
          </div>
        ) : null}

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
              placeholder="预设名称"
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
              onClick={savePreset}
            >
              保存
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
          </header>

          <div className="lunac-tuning__matrix-wrap">
            <div className="lunac-tuning__matrix" data-bands={targetBands.length}>
              {targetBands.map((filter, index) => (
                <div className="lunac-tuning__band" key={filter.id}>
                  <input
                    className="lunac-tuning__band-freq"
                    aria-label={`频段 ${index + 1} 频率`}
                    type="number"
                    min={MIN_FREQ}
                    max={MAX_FREQ}
                    step={1}
                    value={Math.round(filter.freqHz)}
                    onChange={(event) =>
                      setBand(index, { freqHz: clampFrequency(Number(event.target.value)) })
                    }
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
                    <span className="lunac-tuning__fader-value">{signedDb(filter.gainDb, 0)}</span>
                  </div>
                  <div className="lunac-tuning__band-values">
                    <label>
                      <span>dB</span>
                      <input
                        aria-label={`频段 ${index + 1} 增益数值`}
                        type="number"
                        min={-MAX_GAIN}
                        max={MAX_GAIN}
                        step={0.5}
                        value={Number(filter.gainDb.toFixed(1))}
                        onChange={(event) =>
                          setBand(index, {
                            gainDb: clampTuningDb(Number(event.target.value)),
                          })
                        }
                      />
                    </label>
                    <label>
                      <span>Q</span>
                      <input
                        aria-label={`频段 ${index + 1} Q`}
                        type="number"
                        min={0.1}
                        max={18}
                        step={0.1}
                        value={Number(filter.q.toFixed(2))}
                        onChange={(event) =>
                          setBand(index, { q: Number(event.target.value) })
                        }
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

          <div className="lunac-tuning__utility-buttons">
            <button
              type="button"
              className="lunac-tuning__glass-button"
              aria-label="恢复默认"
              onClick={resetConsole}
            >
              恢复默认
            </button>
            <button
              type="button"
              className="lunac-tuning__glass-button"
              aria-label="整体 +1 dB"
              onClick={() => nudgeAll(1)}
            >
              整体 +1 dB
            </button>
            <button
              type="button"
              className="lunac-tuning__glass-button"
              aria-label="整体 -1 dB"
              onClick={() => nudgeAll(-1)}
            >
              整体 -1 dB
            </button>
            <button
              type="button"
              className="lunac-tuning__glass-button"
              aria-label="导入 EAPO"
              data-testid="tuning-eapo-import"
              onClick={() => openEapo("import")}
            >
              导入 EAPO
            </button>
            <button
              type="button"
              className="lunac-tuning__glass-button"
              aria-label="导出 EAPO"
              data-testid="tuning-eapo-export"
              onClick={() => openEapo("export")}
            >
              导出 EAPO
            </button>
          </div>

          <div className="lunac-tuning__channel-target">
            <span className="lunac-tuning__effect-label">声道目标</span>
            <div role="radiogroup" aria-label="声道目标">
              {(
                [
                  { id: "all", label: "全部声道" },
                  { id: "left", label: "左声道 (L)" },
                  { id: "right", label: "右声道 (R)" },
                ] as const
              ).map((target) => (
                <button
                  key={target.id}
                  type="button"
                  role="radio"
                  aria-checked={channelTarget === target.id}
                  aria-label={target.label}
                  className="lunac-tuning__segment"
                  data-active={channelTarget === target.id ? "true" : "false"}
                  onClick={() => setChannelTarget(target.id)}
                >
                  {target.label}
                </button>
              ))}
            </div>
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
        </aside>
      </div>

      {graphOpen ? (
        <FrequencyResponsePanel
          bands={targetBands}
          state={state}
          probe={probe}
          backend={backendResponse}
          onBandChange={setBand}
          onCommit={() => flushCommit(stateRef.current)}
          onClose={() => setGraphOpen(false)}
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
