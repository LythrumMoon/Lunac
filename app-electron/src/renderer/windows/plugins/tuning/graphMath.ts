import { MAX_FREQ, MAX_GAIN, MIN_FREQ } from "./model";
import { type FrequencyPoint, type TuningFilter, type TuningState } from "./types";

export const GRAPH_WIDTH = 720;
export const GRAPH_HEIGHT = 320;
export const GRAPH_LEFT = 46;
export const GRAPH_RIGHT = 18;
export const GRAPH_TOP = 18;
export const GRAPH_BOTTOM = 34;
/* ------------------------------------------------------------------------- */
/* Client-side RBJ fallback                                                  */
/* ------------------------------------------------------------------------- */

export interface BiquadCoefficients {
  b0: number;
  b1: number;
  b2: number;
  a1: number;
  a2: number;
}

export function coefficientsFor(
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

export function magnitudeAt(coeff: BiquadCoefficients, freqHz: number, sampleRate: number): number {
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

export const GRAPH_PLOT_WIDTH = GRAPH_WIDTH - GRAPH_LEFT - GRAPH_RIGHT;
export const GRAPH_PLOT_HEIGHT = GRAPH_HEIGHT - GRAPH_TOP - GRAPH_BOTTOM;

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
