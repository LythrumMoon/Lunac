/**
 * Renderer adapter for the A1-A4 audio-studio routes (`lunac-daemon`
 * `routes/tuning.rs`): virtual 7.1 spatial audio, the standalone microphone
 * chain + soundboard, the owner-voiceprint isolation and the realtime voice
 * changer.
 *
 * Every route is reached through `daemonBridge` because the panes live inside
 * packaged Electron windows whose renderer origin is `file://`: a relative
 * `fetch` there has no origin and no Bearer token. `daemonBridge` only exposes
 * GET / POST helpers, so the two DELETE routes are built here from the same
 * loopback handshake (`window.lunac.getDaemon()`), keeping the resolution order
 * and the error shape identical.
 *
 * The daemon may answer `{ok, state}` envelopes with either camelCase or
 * snake_case keys. All normalization lives in this file so the React surfaces
 * only ever see one stable shape.
 */

import {
  DaemonBridgeError,
  daemonGetJson,
  daemonPostJson,
} from "./daemonBridge";
import type { DaemonHandshake } from "./types";

type RecordValue = Record<string, unknown>;

/* ------------------------------------------------------------------ */
/* Normalizers                                                         */
/* ------------------------------------------------------------------ */

function isRecord(value: unknown): value is RecordValue {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function asText(value: unknown, fallback = ""): string {
  return typeof value === "string" ? value : fallback;
}

function asNullableText(value: unknown): string | null {
  return typeof value === "string" && value.trim() ? value : null;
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

function clamp(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, value));
}

/** Read `camelCase` first, then `snake_case`, from one record. */
function pick(source: RecordValue, camel: string, snake: string): unknown {
  return camel in source ? source[camel] : source[snake];
}

/** Unwrap `{ok, state}` / `{ok, data}` / `{ok, ...payload}` envelopes. */
function unwrap(raw: unknown, keys: readonly string[]): RecordValue {
  if (!isRecord(raw)) {
    return {};
  }
  for (const key of keys) {
    const nested = raw[key];
    if (isRecord(nested)) {
      return nested;
    }
  }
  return raw;
}

/* ------------------------------------------------------------------ */
/* A1 Spatial audio                                                    */
/* ------------------------------------------------------------------ */

export interface SpatialPreset {
  id: string;
  name: string;
  description: string;
  channels: number;
  path: string | null;
  builtin: boolean;
}

export type SpatialMode = "stereo_virtual" | "native_71";

export interface SpatialConfig {
  enabled: boolean;
  mode: SpatialMode;
  hrirPath: string | null;
  presetId: string;
  wetDry: number;
}

function normalizeSpatialMode(value: unknown): SpatialMode {
  return typeof value === "string" && value.trim().toLowerCase().replace(/[\s-]+/g, "_") === "native_71"
    ? "native_71"
    : "stereo_virtual";
}

export function normalizeSpatialPreset(value: unknown, index: number): SpatialPreset | null {
  if (!isRecord(value)) {
    return null;
  }
  const name = asText(value.name ?? value.label, "");
  const path = asNullableText(value.path ?? value.hrirPath ?? value.hrir_path);
  const id = asText(value.id, path ?? (name || `hrir-${index}`));
  if (!id && !name) {
    return null;
  }
  return {
    id,
    name: name || id,
    description: asText(value.description ?? value.desc, ""),
    channels: Math.max(2, Math.round(asNumber(value.channels, 2))),
    path,
    builtin: asBoolean(value.builtin, path === null),
  };
}

export function normalizeSpatialConfig(raw: unknown): SpatialConfig {
  const source = unwrap(raw, ["config", "spatial", "state"]);
  return {
    enabled: asBoolean(pick(source, "enabled", "enabled"), false),
    mode: normalizeSpatialMode(pick(source, "mode", "mode")),
    hrirPath: asNullableText(pick(source, "hrirPath", "hrir_path")),
    presetId: asText(pick(source, "presetId", "preset_id"), "default"),
    wetDry: clamp(asNumber(pick(source, "wetDry", "wet_dry"), 1), 0, 1),
  };
}

/* ------------------------------------------------------------------ */
/* A2 Microphone + soundboard                                          */
/* ------------------------------------------------------------------ */

export interface MicDevice {
  id: string;
  name: string;
  isDefault: boolean;
}

export type DenoiseLevel = "off" | "rnnoise" | "deepfilter";

export interface MicStatus {
  enabled: boolean;
  running: boolean;
  inputDevice: string | null;
  virtualOutputDevice: string | null;
  denoiseLevel: DenoiseLevel;
  noiseGateDb: number;
  gainDb: number;
  channelConflict: boolean;
  conflictReason: string | null;
  inputLevelDb: number;
  latencyMs: number;
  underrunCount: number;
  inputDevices: MicDevice[];
  virtualOutputs: MicDevice[];
}

export interface SoundboardClip {
  id: string;
  name: string;
  path: string;
  hotkey: string;
  gainDb: number;
  monitorLocal: boolean;
  sendToMic: boolean;
}

function normalizeDenoiseLevel(value: unknown): DenoiseLevel {
  if (typeof value === "string") {
    const normalized = value.trim().toLowerCase().replace(/[\s-]+/g, "_");
    if (normalized === "rnnoise" || normalized === "light") {
      return "rnnoise";
    }
    if (normalized === "deepfilter" || normalized === "deep_filternet" || normalized === "deep") {
      return "deepfilter";
    }
  }
  return "off";
}

function normalizeDevices(value: unknown): MicDevice[] {
  if (!Array.isArray(value)) {
    return [];
  }
  return value
    .map((item, index) => {
      if (typeof item === "string") {
        const id = item.trim();
        return id ? { id, name: id, isDefault: index === 0 } : null;
      }
      if (!isRecord(item)) {
        return null;
      }
      const name = asText(item.name ?? item.label, "");
      const id = asText(item.id ?? item.deviceId ?? item.device_id, name);
      if (!id) {
        return null;
      }
      return {
        id,
        name: name || id,
        isDefault: asBoolean(item.isDefault ?? item.is_default ?? item.default, false),
      };
    })
    .filter((item): item is MicDevice => item !== null);
}

export function normalizeMicStatus(raw: unknown): MicStatus {
  const source = unwrap(raw, ["status", "mic", "state"]);
  return {
    enabled: asBoolean(pick(source, "enabled", "enabled"), false),
    running: asBoolean(pick(source, "running", "running"), false),
    inputDevice: asNullableText(pick(source, "inputDevice", "input_device")),
    virtualOutputDevice: asNullableText(
      pick(source, "virtualOutputDevice", "virtual_output_device"),
    ),
    denoiseLevel: normalizeDenoiseLevel(pick(source, "denoiseLevel", "denoise_level")),
    noiseGateDb: asNumber(pick(source, "noiseGateDb", "noise_gate_db"), -45),
    gainDb: asNumber(pick(source, "gainDb", "gain_db"), 0),
    channelConflict: asBoolean(pick(source, "channelConflict", "channel_conflict"), false),
    conflictReason: asNullableText(pick(source, "conflictReason", "conflict_reason")),
    inputLevelDb: asNumber(pick(source, "inputLevelDb", "input_level_db"), -96),
    latencyMs: asNumber(pick(source, "latencyMs", "latency_ms"), 0),
    underrunCount: Math.max(0, Math.round(asNumber(pick(source, "underrunCount", "underrun_count"), 0))),
    inputDevices: normalizeDevices(
      pick(source, "inputDevices", "input_devices") ?? source.devices,
    ),
    virtualOutputs: normalizeDevices(
      pick(source, "virtualOutputs", "virtual_outputs") ?? source.cableDevices,
    ),
  };
}

export function normalizeSoundboardClip(value: unknown, index: number): SoundboardClip | null {
  if (!isRecord(value)) {
    return null;
  }
  const path = asText(value.path, "");
  const name = asText(value.name ?? value.label, "");
  const id = asText(value.id, path || `clip-${index}`);
  if (!id) {
    return null;
  }
  return {
    id,
    name: name || id,
    path,
    hotkey: asText(value.hotkey ?? value.shortcut, ""),
    gainDb: asNumber(pick(value, "gainDb", "gain_db"), 0),
    monitorLocal: asBoolean(pick(value, "monitorLocal", "monitor_local"), false),
    sendToMic: asBoolean(pick(value, "sendToMic", "send_to_mic"), true),
  };
}

function normalizeClipList(raw: unknown): SoundboardClip[] {
  const source = unwrap(raw, ["payload", "data"]);
  const rows = Array.isArray(raw)
    ? raw
    : Array.isArray(source.clips)
      ? source.clips
      : Array.isArray(source.items)
        ? source.items
        : Array.isArray(source.soundboard)
          ? source.soundboard
          : [];
  return rows
    .map((item, index) => normalizeSoundboardClip(item, index))
    .filter((item): item is SoundboardClip => item !== null);
}

/* ------------------------------------------------------------------ */
/* A3 Voiceprint                                                       */
/* ------------------------------------------------------------------ */

export interface VoiceprintPrompt {
  sentences: string[];
  minNetSpeechSecs: number;
  maxClipCount: number;
  minSnrDb: number;
}

export type VoiceprintMode = "gate" | "tse";

export interface VoiceprintStatus {
  enrolled: boolean;
  enabled: boolean;
  mode: VoiceprintMode;
  threshold: number;
  qualityScore: number;
  snrDb: number;
  netSpeechSecs: number;
  similarity: number;
  gateOpen: boolean;
  enrolling: boolean;
  enrollProgressSecs: number;
  enrollLevelDb: number;
  monitorIsolation: boolean;
}

export interface VoiceprintConfigPatch {
  enabled?: boolean;
  mode?: VoiceprintMode;
  threshold?: number;
  monitorIsolation?: boolean;
}

/**
 * Offline fallback for the 3 fixed enrollment sentences, copied verbatim from
 * `BACKEND-EVOLUTION-ROADMAP.md` lines 332-334. The daemon prompt route is
 * authoritative; this only keeps the modal readable when the route is offline.
 */
export const VOICEPRINT_FALLBACK_SENTENCES: readonly string[] = [
  "今天天气晴朗，微风拂过山谷，我想测试一下自己的声音轮廓。",
  "清晨四点十分，星光洒在平静的海面上，顺便检查高频细节。",
  "注意！左边脚步声靠近，马上准备切换装备，确认通讯清晰无杂音。",
];

/** Enrollment quality gates from the same spec (>= 6 s net speech, 0 clips). */
export const VOICEPRINT_FALLBACK_PROMPT: VoiceprintPrompt = {
  sentences: [...VOICEPRINT_FALLBACK_SENTENCES],
  minNetSpeechSecs: 6,
  maxClipCount: 0,
  minSnrDb: 15,
};

function normalizeVoiceprintMode(value: unknown): VoiceprintMode {
  return typeof value === "string" && value.trim().toLowerCase() === "tse" ? "tse" : "gate";
}

export function normalizeVoiceprintPrompt(raw: unknown): VoiceprintPrompt {
  const source = unwrap(raw, ["prompt", "voiceprint", "state"]);
  const rows = Array.isArray(source.sentences) ? source.sentences : [];
  const sentences = rows
    .map((item) => {
      if (typeof item === "string") {
        return item.trim();
      }
      if (isRecord(item)) {
        return asText(item.text ?? item.sentence, "").trim();
      }
      return "";
    })
    .filter((item) => item.length > 0);
  return {
    sentences: sentences.length > 0 ? sentences : [...VOICEPRINT_FALLBACK_SENTENCES],
    minNetSpeechSecs: asNumber(
      pick(source, "minNetSpeechSecs", "min_net_speech_secs"),
      VOICEPRINT_FALLBACK_PROMPT.minNetSpeechSecs,
    ),
    maxClipCount: asNumber(
      pick(source, "maxClipCount", "max_clip_count"),
      VOICEPRINT_FALLBACK_PROMPT.maxClipCount,
    ),
    minSnrDb: asNumber(pick(source, "minSnrDb", "min_snr_db"), VOICEPRINT_FALLBACK_PROMPT.minSnrDb),
  };
}

export function normalizeVoiceprintStatus(raw: unknown): VoiceprintStatus {
  const source = unwrap(raw, ["status", "voiceprint", "state"]);
  return {
    enrolled: asBoolean(pick(source, "enrolled", "enrolled"), false),
    enabled: asBoolean(pick(source, "enabled", "enabled"), false),
    mode: normalizeVoiceprintMode(pick(source, "mode", "mode")),
    threshold: clamp(asNumber(pick(source, "threshold", "threshold"), 0.65), 0, 1),
    qualityScore: clamp(asNumber(pick(source, "qualityScore", "quality_score"), 0), 0, 100),
    snrDb: asNumber(pick(source, "snrDb", "snr_db"), 0),
    netSpeechSecs: Math.max(0, asNumber(pick(source, "netSpeechSecs", "net_speech_secs"), 0)),
    similarity: clamp(asNumber(pick(source, "similarity", "similarity"), 0), 0, 1),
    gateOpen: asBoolean(pick(source, "gateOpen", "gate_open"), false),
    enrolling: asBoolean(pick(source, "enrolling", "enrolling"), false),
    enrollProgressSecs: Math.max(
      0,
      asNumber(pick(source, "enrollProgressSecs", "enroll_progress_secs"), 0),
    ),
    enrollLevelDb: asNumber(pick(source, "enrollLevelDb", "enroll_level_db"), -96),
    monitorIsolation: asBoolean(pick(source, "monitorIsolation", "monitor_isolation"), false),
  };
}

/* ------------------------------------------------------------------ */
/* A4 Voice FX                                                         */
/* ------------------------------------------------------------------ */

export interface VoiceFxPreset {
  id: string;
  name: string;
  description: string;
  pitchSemitones: number;
  formantShift: number;
  mix: number;
}

export interface VoiceFxConfig {
  enabled: boolean;
  preset: string;
  pitchSemitones: number;
  formantShift: number;
  mix: number;
  monitorLocal: boolean;
}

export function normalizeVoiceFxPreset(value: unknown, index: number): VoiceFxPreset | null {
  if (typeof value === "string") {
    const name = value.trim();
    return name
      ? { id: name, name, description: "", pitchSemitones: 0, formantShift: 0, mix: 0 }
      : null;
  }
  if (!isRecord(value)) {
    return null;
  }
  const name = asText(value.name ?? value.label, "");
  const id = asText(value.id, name || `fx-${index}`);
  if (!id && !name) {
    return null;
  }
  return {
    id,
    name: name || id,
    description: asText(value.description ?? value.desc, ""),
    pitchSemitones: clamp(asNumber(pick(value, "pitchSemitones", "pitch_semitones"), 0), -24, 24),
    formantShift: clamp(asNumber(pick(value, "formantShift", "formant_shift"), 0), -2, 2),
    mix: clamp(asNumber(pick(value, "mix", "mix"), 0), 0, 1),
  };
}

export function normalizeVoiceFxConfig(raw: unknown): VoiceFxConfig {
  const source = unwrap(raw, ["config", "voiceFx", "voice_fx", "state"]);
  return {
    enabled: asBoolean(pick(source, "enabled", "enabled"), false),
    preset: asText(pick(source, "preset", "preset"), "off"),
    pitchSemitones: clamp(asNumber(pick(source, "pitchSemitones", "pitch_semitones"), 0), -24, 24),
    formantShift: clamp(asNumber(pick(source, "formantShift", "formant_shift"), 0), -2, 2),
    mix: clamp(asNumber(pick(source, "mix", "mix"), 0), 0, 1),
    monitorLocal: asBoolean(pick(source, "monitorLocal", "monitor_local"), false),
  };
}

/* ------------------------------------------------------------------ */
/* DELETE support (daemonBridge only ships GET / POST)                 */
/* ------------------------------------------------------------------ */

interface BridgeHost {
  deleteJson?: <T>(route: string) => Promise<T>;
  getDaemon?: () => Promise<DaemonHandshake & { url?: string }>;
}

function bridgeHost(): BridgeHost | undefined {
  if (typeof window === "undefined") {
    return undefined;
  }
  return (window as unknown as { lunac?: BridgeHost }).lunac;
}

async function resolveDeleteTarget(
  route: string,
): Promise<{ url: string; headers: Record<string, string> }> {
  const headers: Record<string, string> = { Accept: "application/json" };
  const getDaemon = bridgeHost()?.getDaemon;
  if (typeof getDaemon === "function") {
    try {
      const handshake = await getDaemon();
      if (handshake && typeof handshake === "object") {
        const base =
          typeof handshake.url === "string" && handshake.url
            ? handshake.url.replace(/\/$/, "")
            : `http://127.0.0.1:${handshake.port}`;
        if (typeof handshake.token === "string" && handshake.token) {
          headers.Authorization = `Bearer ${handshake.token}`;
        }
        return { url: `${base}${route}`, headers };
      }
    } catch {
      // Fall through to a relative request; a plain browser tab has no daemon.
    }
  }
  return { url: route, headers };
}

async function parseDeleteResponse<T>(response: Response): Promise<T> {
  let payload: unknown;
  if (typeof response.text === "function") {
    const text = await response.text();
    try {
      payload = text.length === 0 ? undefined : JSON.parse(text);
    } catch {
      payload = text;
    }
  }
  if (!response.ok) {
    const record = (payload ?? {}) as RecordValue;
    const message =
      typeof record.error === "string"
        ? record.error
        : typeof record.message === "string"
          ? record.message
          : undefined;
    throw new DaemonBridgeError(
      response.status,
      payload,
      message,
      typeof record.code === "string" ? record.code : undefined,
    );
  }
  return payload as T;
}

/** DELETE JSON, mirroring `daemonPostJson`'s handshake resolution. */
export async function daemonDeleteJson<T = unknown>(route: string): Promise<T> {
  const host = bridgeHost();
  const injected = host?.deleteJson;
  if (typeof injected === "function") {
    const result = await injected<T>(route);
    return (result ?? ({} as T)) as T;
  }
  const { url, headers } = await resolveDeleteTarget(route);
  const response = await fetch(url, { method: "DELETE", headers });
  return parseDeleteResponse<T>(response);
}

/* ------------------------------------------------------------------ */
/* Public API surface                                                  */
/* ------------------------------------------------------------------ */

export interface SoundboardClipDraft {
  id?: string;
  name: string;
  path: string;
  hotkey: string;
  gainDb: number;
  monitorLocal: boolean;
  sendToMic: boolean;
}

export interface SoundboardPlayOptions {
  clipId: string;
  monitorLocal: boolean;
  sendToMic: boolean;
}

function clampPatchNumbers(patch: Partial<SpatialConfig> & Partial<VoiceFxConfig>): void {
  if (typeof patch.wetDry === "number") {
    patch.wetDry = clamp(patch.wetDry, 0, 1);
  }
  if (typeof patch.mix === "number") {
    patch.mix = clamp(patch.mix, 0, 1);
  }
}

export const audioStudioApi = {
  /* A1 ------------------------------------------------------------- */
  async getSpatialPresets(): Promise<{ presets: SpatialPreset[]; config: SpatialConfig }> {
    const payload = await daemonGetJson<RecordValue>("/api/tuning/spatial/presets");
    const rows = Array.isArray(payload.presets)
      ? payload.presets
      : Array.isArray(payload.items)
        ? payload.items
        : Array.isArray(payload.hrir)
          ? payload.hrir
          : [];
    return {
      presets: rows
        .map((item, index) => normalizeSpatialPreset(item, index))
        .filter((item): item is SpatialPreset => item !== null),
      config: normalizeSpatialConfig(payload.config ?? payload.state ?? payload),
    };
  },
  async setSpatialConfig(patch: Partial<SpatialConfig>): Promise<SpatialConfig> {
    const body = { ...patch };
    clampPatchNumbers(body);
    return normalizeSpatialConfig(
      await daemonPostJson<RecordValue>("/api/tuning/spatial/config", body),
    );
  },

  /* A2 ------------------------------------------------------------- */
  async getMicStatus(): Promise<MicStatus> {
    return normalizeMicStatus(await daemonGetJson<RecordValue>("/api/tuning/mic/status"));
  },
  async setMicConfig(patch: Partial<MicStatus>): Promise<MicStatus> {
    const body: RecordValue = { ...patch };
    if (typeof patch.noiseGateDb === "number") {
      body.noiseGateDb = clamp(patch.noiseGateDb, -80, 0);
    }
    if (typeof patch.gainDb === "number") {
      body.gainDb = clamp(patch.gainDb, -24, 24);
    }
    return normalizeMicStatus(await daemonPostJson<RecordValue>("/api/tuning/mic/config", body));
  },
  async listSoundboardClips(): Promise<SoundboardClip[]> {
    return normalizeClipList(
      await daemonGetJson<RecordValue>("/api/tuning/soundboard/clips"),
    );
  },
  async saveSoundboardClip(
    clip: Omit<SoundboardClip, "id"> & { id?: string },
  ): Promise<SoundboardClip[]> {
    const body: RecordValue = {
      name: clip.name,
      path: clip.path,
      hotkey: clip.hotkey,
      gainDb: clip.gainDb,
      monitorLocal: clip.monitorLocal,
      sendToMic: clip.sendToMic,
    };
    if (clip.id) {
      body.id = clip.id;
    }
    return normalizeClipList(
      await daemonPostJson<RecordValue>("/api/tuning/soundboard/clips", body),
    );
  },
  async deleteSoundboardClip(id: string): Promise<SoundboardClip[]> {
    return normalizeClipList(
      await daemonDeleteJson<RecordValue>(
        `/api/tuning/soundboard/clips?id=${encodeURIComponent(id)}`,
      ),
    );
  },
  async playSoundboardClip(opts: SoundboardPlayOptions): Promise<boolean> {
    const payload = await daemonPostJson<RecordValue>("/api/tuning/soundboard/play", {
      clipId: opts.clipId,
      monitorLocal: opts.monitorLocal,
      sendToMic: opts.sendToMic,
    });
    return asBoolean(payload.ok, true);
  },
  async stopSoundboard(): Promise<boolean> {
    const payload = await daemonPostJson<RecordValue>("/api/tuning/soundboard/stop", {});
    return asBoolean(payload.ok, true);
  },

  /* A3 ------------------------------------------------------------- */
  async getVoiceprintPrompt(): Promise<VoiceprintPrompt> {
    return normalizeVoiceprintPrompt(
      await daemonGetJson<RecordValue>("/api/tuning/voiceprint/prompt"),
    );
  },
  async getVoiceprintStatus(): Promise<VoiceprintStatus> {
    return normalizeVoiceprintStatus(
      await daemonGetJson<RecordValue>("/api/tuning/voiceprint/status"),
    );
  },
  async startVoiceprintEnroll(): Promise<VoiceprintStatus> {
    return normalizeVoiceprintStatus(
      await daemonPostJson<RecordValue>("/api/tuning/voiceprint/enroll/start", {}),
    );
  },
  async finishVoiceprintEnroll(): Promise<{
    ok: boolean;
    status: VoiceprintStatus;
    error?: string;
  }> {
    const payload = await daemonPostJson<RecordValue>(
      "/api/tuning/voiceprint/enroll/finish",
      {},
    );
    const error = asNullableText(payload.error ?? payload.message);
    const result: { ok: boolean; status: VoiceprintStatus; error?: string } = {
      ok: asBoolean(payload.ok, error === null),
      status: normalizeVoiceprintStatus(payload),
    };
    if (error) {
      result.error = error;
    }
    return result;
  },
  async deleteVoiceprint(): Promise<VoiceprintStatus> {
    return normalizeVoiceprintStatus(
      await daemonDeleteJson<RecordValue>("/api/tuning/voiceprint"),
    );
  },
  async setVoiceprintConfig(patch: VoiceprintConfigPatch): Promise<VoiceprintStatus> {
    const body: RecordValue = { ...patch };
    if (typeof patch.threshold === "number") {
      body.threshold = clamp(patch.threshold, 0, 1);
    }
    return normalizeVoiceprintStatus(
      await daemonPostJson<RecordValue>("/api/tuning/voiceprint/config", body),
    );
  },

  /* A4 ------------------------------------------------------------- */
  async getVoiceFxPresets(): Promise<{ presets: VoiceFxPreset[]; config: VoiceFxConfig }> {
    const payload = await daemonGetJson<RecordValue>("/api/tuning/voice-fx/presets");
    const rows = Array.isArray(payload.presets)
      ? payload.presets
      : Array.isArray(payload.items)
        ? payload.items
        : [];
    return {
      presets: rows
        .map((item, index) => normalizeVoiceFxPreset(item, index))
        .filter((item): item is VoiceFxPreset => item !== null),
      config: normalizeVoiceFxConfig(payload.config ?? payload.state ?? payload),
    };
  },
  async setVoiceFxConfig(patch: Partial<VoiceFxConfig>): Promise<VoiceFxConfig> {
    const body = { ...patch };
    clampPatchNumbers(body);
    return normalizeVoiceFxConfig(
      await daemonPostJson<RecordValue>("/api/tuning/voice-fx/config", body),
    );
  },
};

export type AudioStudioApi = typeof audioStudioApi;
