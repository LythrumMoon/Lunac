/**
 * Desktop Pet Console (EM-17): model transform debug, hotkeys, preset motions
 * and motion chains, proactive reactions, voice (GPT-SoVITS) and the pet
 * persona cards (Pet V4: 独立人格库 + `PetPersonaEditorModal` 弹窗).
 *
 * Layout is a single vertical column — header, fixed transform panel, the six
 * horizontal tabs, then a scrollable pane — styled by `styles/pet.css`.
 */

import { useEffect, useRef, useState, type ReactNode } from "react";

import "../../styles/pet.css";

import { daemonGetJson, daemonPostJson, loadDaemonPickerEntries } from "../../api/daemonBridge";
import { useWindowActive } from "../../hooks/useWindowActive";
import {
  MarketDownloadRing,
  useMarketInstallProgress,
} from "../../components/MarketDownloadRing";
import { FloatingDownloadCenter } from "../../components/FloatingDownloadCenter";
import { WindowHeader } from "../../components/WindowHeader";
import { openUrlInSystemBrowser } from "../../utils/systemBrowser";
import { FilePickerModal, type FilePickerListing } from "../chat/FilePickerModal";
import { PetHistoryPanel } from "./PetHistoryPanel";
import { PetPersonaSuggestions } from "./PetPersonaSuggestions";
import { PetTouchZonePane } from "./PetTouchZonePane";
import { PetUiSkinPane } from "./PetUiSkinPane";
import {
  PetPersonaEditorModal,
  type PetPersonaRecord,
} from "./PetPersonaEditorModal";

export type PetTab =
  | "debug"
  | "hotkey"
  | "motion"
  | "proactive"
  | "voice"
  | "persona"
  | "history"
  | "touch"
  | "ui";

export const PET_CONSOLE_TABS: ReadonlyArray<{ id: PetTab; label: string }> = [
  { id: "debug", label: "调试" },
  { id: "hotkey", label: "热键" },
  { id: "motion", label: "动作" },
  { id: "proactive", label: "主动" },
  { id: "voice", label: "语音" },
  { id: "persona", label: "人格与对话" },
  { id: "touch", label: "触碰" },
  { id: "ui", label: "外观" },
];

/** 切片 W5：「人格与对话」中枢内部的 4 个子页签。 */
export type PetHubTab = "profile" | "history" | "memory" | "evolve";

export const PET_HUB_SUBTABS: ReadonlyArray<{ id: PetHubTab; label: string }> = [
  { id: "profile", label: "设定与提示词" },
  { id: "history", label: "对话记录" },
  { id: "memory", label: "长期记忆" },
  { id: "evolve", label: "自举演进" },
];

export type PetThinkingEffort = "off" | "low" | "medium";

/** Batch 21: the pet chat's thinking-effort cap — `off` / `low` / `medium`. */
export const PET_THINKING_EFFORTS: ReadonlyArray<{ id: PetThinkingEffort; label: string }> = [
  { id: "off", label: "关闭" },
  { id: "low", label: "低" },
  { id: "medium", label: "中" },
];

/** Circular normaliser: unknown / missing values fall back to `low`. */
export function normalizePetThinkingEffort(value: unknown): PetThinkingEffort {
  const raw = typeof value === "string" ? value.trim().toLowerCase() : "";
  return raw === "off" || raw === "medium" ? raw : "low";
}

/** Human label for a thinking-effort tier (used in the toast / status line). */
export function effortLabel(effort: PetThinkingEffort): string {
  return PET_THINKING_EFFORTS.find((item) => item.id === effort)?.label ?? "低";
}

export interface PetConfigState {
  image?: string;
  model?: string;
  scale?: number;
  rotation?: number;
  offsetX?: number;
  offsetY?: number;
  clickThrough?: boolean;
  topmost?: boolean;
  visible?: boolean;
  winW?: number;
  winH?: number;
  /** Batch 21: 桌宠对话的思考力度上限（不影响主聊天的模型配置）。 */
  petThinkingEffort?: PetThinkingEffort;
  /** Batch A: 主动搭话冷却秒数（「主动」页签的频次胶囊）。 */
  proactiveCooldownSecs?: number;
  /** Pet V4 切片 D：正在循环播放的动作 ID（落 `pet-state.json`，停止播放时清空）。 */
  activeLoopMotionId?: string;
  /** Pet V4 切片 D：正在循环播放的动作链 ID（落 `pet-state.json`，停止播放时清空）。 */
  activeLoopChainId?: string;
}

export interface ProactiveSettings {
  enabled: boolean;
  intervalSec: number;
  dailyCap: number;
  pollSec: number;
  gapSec: number;
  diffThreshold: number;
}

export interface VoiceSettings {
  enabled: boolean;
  voice: string;
  rate: number;
  volume: number;
  asr: boolean;
}

export interface PetHotkeyEntry {
  id: string;
  label: string;
  combo: string;
  action?: string;
  actionId?: string;
  enabled?: boolean;
}

export interface PetMotionEntry {
  id: string;
  name: string;
  /** Seconds; the progress bar falls back to a nominal length. */
  duration?: number;
  loop?: boolean;
}

export interface PetChainEntry {
  id: string;
  name: string;
  steps?: Array<string | PetChainStep>;
  /** Batch 31：默认 OFF（`Boolean(chain.loop)`），只有显式 `loop: true` 才高亮。 */
  loop?: boolean;
}

/**
 * 动作链的一步。`host.html` 落盘的是 `{ motion, index, delayMs }` 形状，
 * 旧版 daemon 链里的步骤则是纯动作名/下标；这里两种都收。
 */
export interface PetChainStep {
  motion?: string;
  motionId?: string;
  group?: string;
  index?: number;
  delayMs?: number;
  durationMs?: number;
  ms?: number;
  hardMs?: number;
}

/**
 * 每一步的真实时长（秒）：优先显式 `delayMs` / `durationMs`（毫秒转秒），
 * 其次匹配到的动作自身 `duration`，都没有就兜底 4 秒。
 * 之前进度条把总时长硬编码成 4 秒，`36s+28s+20s=84s` 的链只显示 `00:04`。
 */
export function chainStepDurations(
  chain: PetChainEntry | undefined,
  motions: PetMotionEntry[],
): number[] {
  const steps = chain?.steps ?? [];
  return steps.map((raw) => {
    const step: PetChainStep = typeof raw === "string" ? { motion: raw } : (raw ?? {});
    const explicit = Number(step.durationMs ?? step.delayMs ?? step.ms);
    if (Number.isFinite(explicit) && explicit > 0) {
      return explicit / 1000;
    }
    const named = String(
      step.motion ?? step.motionId ?? (typeof raw === "string" ? raw : ""),
    ).trim();
    const matched = named
      ? motions.find((item) => item.id === named || item.name === named)
      : undefined;
    const fromMotion = Number(matched?.duration);
    if (Number.isFinite(fromMotion) && fromMotion > 0) {
      return fromMotion;
    }
    return 4;
  });
}

/**
 * 桌宠人格（Pet V4 起独立存储，`GET /api/pet/personas` 直接下发该结构）。
 * `scope` 只为兼容旧调用方保留。
 */
export interface PetPersonaOption extends PetPersonaRecord {
  scope?: string;
}

/** 切片 S3：人格「提示词自举建议」已抽成独立子模块，这里只做类型转出。 */
export type { PetPersonaSuggestion } from "./PetPersonaSuggestions";

export interface PetConsoleProps {
  initialTab?: PetTab;
  config?: PetConfigState;
  proactive?: ProactiveSettings;
  voice?: VoiceSettings;
  hotkeys?: PetHotkeyEntry[];
  motions?: PetMotionEntry[];
  chains?: PetChainEntry[];
  personas?: PetPersonaOption[];
  activePetPersonaId?: string;
  startupHotkeyResume?: boolean;
  /** Set false to keep the console fully presentational (host owns the daemon). */
  standalone?: boolean;
  /** Top-right `置顶` control state, owned by the host window. */
  pinned?: boolean;
  onTogglePin?: () => void;
  onMinimize?: () => void;
  onClose?: () => void;
  onConfigChange?: (patch: PetConfigState) => void;
  onProactiveChange?: (settings: ProactiveSettings) => void;
  onVoiceChange?: (settings: VoiceSettings) => void;
  onHotkeyResumeChange?: (enabled: boolean) => void;
  onPersonaChange?: (id: string) => void;
  onRunMotion?: (id: string) => void;
  onRunChain?: (id: string) => void;
  onHotkeysChange?: (hotkeys: PetHotkeyEntry[]) => void;
  onPickModel?: () => void;
  onPickImage?: () => void;
}

/** Directory listing for `FilePickerModal`, served by the daemon fs core. */
export async function loadPetPickerEntries(path: string): Promise<FilePickerListing> {
  return loadDaemonPickerEntries(path);
}

async function petGet<T>(route: string): Promise<T> {
  return daemonGetJson<T>(route);
}

async function petPost<T>(route: string, body: unknown): Promise<T> {
  return daemonPostJson<T>(route, body ?? {});
}


interface PetStateResponse {
  ok?: boolean;
  config?: PetConfigState;
  proactive?: ProactiveSettings;
  voice?: VoiceSettings;
  voiceStatus?: VoiceStatus;
  persona?: { activePetPersonaId?: string; startupHotkeyResume?: boolean };
}

/** `pet_voice::status_json` — GPT-SoVITS 运行包 / 服务体检。 */
export interface VoiceStatus {
  /** 后端 `pet_voice` 引擎名：`gpt_sovits` / `zipvoice` / `edge-tts`。 */
  engine?: string;
  /**
   * 切片 V1：`/api/pet/status` 的 `voiceStatus` 同时带出 `config/pet/voice.json`
   * 里磁盘已保存的语音配置，重新打开控制台时用它回填语音页（含 `voiceExtra`），
   * 否则参考音频 / 参考文本 / 引擎 / 端点等会被空默认值重置。
   */
  enabled?: boolean;
  speed?: number;
  volume?: number;
  referenceAudio?: string;
  referenceText?: string;
  sampleSteps?: number;
  textLang?: string;
  device?: string;
  autoStart?: boolean;
  assetsReady?: boolean;
  serverReady?: boolean;
  canSpeak?: boolean;
  reason?: string;
  reasonText?: string;
  serverUrl?: string;
  modelDir?: string;
  assetDir?: string;
  /** 后端下发的运行包下载页（唯一权威来源，前端不另写一份 URL）。 */
  githubUrl?: string;
  /** 后端下发的模型权重下载页。 */
  hfUrl?: string;
  /** gsv 目录下扫到的本地完整 `.zip`（体积 > 100 MB + EOCD 尾标记）。 */
  archiveReady?: boolean;
  archivePath?: string;
  archiveName?: string;
  archiveBytes?: number;
  /** 后台流式解压（16 GiB 上限）的运行态与进度。 */
  extractRunning?: boolean;
  extractName?: string;
  extractTotalBytes?: number;
  extractBytes?: number;
  extractError?: string;
}

/** Answer of `POST /api/pet/config`; the daemon may report a resolved model. */
interface PetConfigResponse {
  ok?: boolean;
  config?: PetConfigState;
  /** Absolute `.model3.json` the daemon resolved from a model folder. */
  resolvedModel?: string;
  /** Path exists and the daemon accepted it. */
  valid?: boolean;
}

/** The external `pet` plugin carries the Live2D Cubism Core runtime. */
export const PET_ENGINE_PLUGIN_ID = "pet";

/**
 * 「用系统浏览器打开」的落地地址。
 *
 * 不在这里写死 URL：后端 `pet_voice::status_json` 已经把运行包下载页
 * （`githubUrl`）与模型权重页（`hfUrl`）一起下发，前端再抄一份就是
 * `docs/forbidden.md` 的「同一个值不得有两份实现」。两条都拿不到时返回空串，
 * 按钮干脆不渲染（宁可不显示，也不给一个会 404 的死链）。
 */
export function voiceManualUrl(voiceState: VoiceStatus): string {
  return (voiceState.githubUrl ?? "").trim() || (voiceState.hfUrl ?? "").trim();
}

/** 压缩包 / 已解压体积的人读表示（1 GB 以上保留两位小数）。 */
export function formatVoiceBytes(bytes: number | undefined): string {
  const value = Number(bytes ?? 0);
  if (!Number.isFinite(value) || value <= 0) {
    return "0 MB";
  }
  if (value >= 1024 ** 3) {
    return `${(value / 1024 ** 3).toFixed(2)} GB`;
  }
  return `${Math.max(1, Math.round(value / 1024 ** 2))} MB`;
}

interface MarketInstalledResponse {
  ok?: boolean;
  entries?: Array<{ id?: string; installed?: boolean }>;
}

/** True when `GET /api/market/installed` lists the `pet` runtime pack. */
export async function isPetEngineInstalled(): Promise<boolean> {
  const payload = await petGet<MarketInstalledResponse>("/api/market/installed");
  const entries = Array.isArray(payload.entries) ? payload.entries : [];
  return entries.some((entry) => entry.id === PET_ENGINE_PLUGIN_ID && entry.installed !== false);
}

/** Pet V5：主进程广播的桌宠实时状态（显隐 / 位置尺寸 / 变换 / 循环动作）。 */
type PetLiveStatePayload = {
  visible?: boolean;
  scale?: number;
  rotation?: number;
  offsetX?: number;
  offsetY?: number;
  /** 环形菜单 / 右键菜单切换穿透后会广播回来，用来刷新本窗口的按钮态。 */
  clickThrough?: boolean;
  activeLoopMotionId?: string;
  activeLoopChainId?: string;
  updatedAt?: number;
};

/** The preload bridge exposes the Live2D display window as optional methods. */
type PetBridge = {
  openPetWindow?: (config: unknown) => Promise<unknown>;
  closePetWindow?: () => Promise<unknown>;
  updatePetWindow?: (config: unknown) => Promise<unknown>;
  /** Pet V5：桌宠状态单一真源广播与实时状态查询。 */
  onPetStateSync?: (callback: (payload: PetLiveStatePayload) => void) => () => void;
  getPetLiveState?: () => Promise<PetLiveStatePayload | null>;
  /** Incremental live update — never reloads the model. */
  applyPetIncremental?: (message: {
    kind: "setTransform" | "setParam" | "updateHotkeys" | "updateMotions";
    payload?: unknown;
  }) => Promise<unknown>;
  /** `text` carries the bubble body for `{ type: "say" }` (Batch 21 proactive test). */
  dispatchPetMessage?: (message: {
    type: string;
    id?: string;
    text?: string;
  }) => Promise<unknown>;
  /** B-PET-3: focuses / opens the in-pet chatbar. */
  openPetChat?: () => Promise<unknown>;
  /** Phase 8: transparent collaboration overlay highlight (auto-hides). */
  showCollabHighlight?: (request: {
    rect: { x: number; y: number; width: number; height: number };
    label?: string;
    durationMs?: number;
    coordSpace?: "physical" | "dip";
    windowInfo?: { processName?: string; title?: string };
  }) => Promise<unknown>;
  clearCollabHighlight?: () => Promise<unknown>;
  /** Esc / pointer-move / manual emergency stop pushed from the main process. */
  onCollabEmergencyStop?: (
    callback: (reason: "escape" | "mouse_move" | "manual") => void,
  ) => () => void;
  /**
   * Batch 20: window show / hide notifications from the main process. The pet
   * display window is closed by the tray item and by its own context menu, so
   * without this the 「显示桌宠」 pill kept reporting the stale state.
   */
  /**
   * 切片 P2：主进程扫完模型参数表后广播 `lunac:pet-params-ready`，
   * 控制台收到就自动重拉 `GET /api/pet/params`（preload 没预留时走可选链）。
   */
  onPetParamsReady?: (callback: () => void) => () => void;
  onWindowVisibility?: (
    callback: (payload: { kind?: string; visible?: boolean }) => void,
  ) => () => void;
};

function petBridge(): PetBridge | undefined {
  return (window.lunac as unknown as PetBridge | undefined) ?? undefined;
}

/** 倒计时格式：`01:42`（分:秒）。 */
function formatCountdown(secs: number): string {
  const total = Math.max(0, Math.round(secs));
  const mm = Math.floor(total / 60);
  const ss = total % 60;
  return `${String(mm).padStart(2, "0")}:${String(ss).padStart(2, "0")}`;
}

/** unix 秒 → 本地 `HH:MM:SS`。 */
function formatClock(epochSecs: number): string {
  const date = new Date(epochSecs * 1000);
  const pad = (value: number) => String(value).padStart(2, "0");
  return `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

/**
 * 补充点 #2：倒计时被挡住时的原因文案；没被挡住返回 `null`（照常显示倒计时）。
 * 后端 `blockedReason` 的口径见 `lunac-daemon` 的 `proactive_blocked_reason`。
 */
function proactiveBlockedLabel(
  reason: "dnd" | "typing" | "hidden" | null | undefined,
): string | null {
  if (reason === "typing") {
    return "输入避让中";
  }
  if (reason === "dnd") {
    return "专注勿扰中";
  }
  if (reason === "hidden") {
    return "桌宠已隐藏";
  }
  return null;
}

/** Proactive-overlay toggle is a renderer preference, so it lives in localStorage. */
const PROACTIVE_OVERLAY_STORAGE_KEY = "lunac.pet.proactiveOverlay";

function readProactiveOverlay(): boolean {
  try {
    return window.localStorage.getItem(PROACTIVE_OVERLAY_STORAGE_KEY) !== "false";
  } catch {
    return true;
  }
}

function writeProactiveOverlay(next: boolean): void {
  try {
    window.localStorage.setItem(PROACTIVE_OVERLAY_STORAGE_KEY, next ? "true" : "false");
  } catch {
    // A renderer without storage keeps the in-memory value only.
  }
}

/** Demo highlight geometry in DIP on the primary display, plus its lifetime. */
const PROACTIVE_OVERLAY_DEMO_RECT = { x: 320, y: 220, width: 360, height: 180 };
const PROACTIVE_OVERLAY_DEMO_MS = 2200;

const DEFAULT_PROACTIVE: ProactiveSettings = {
  enabled: false,
  intervalSec: 300,
  dailyCap: 20,
  pollSec: 45,
  gapSec: 90,
  diffThreshold: 0.15,
};

/**
 * Batch A：主动搭话的冷却频次档位。用胶囊按钮（不是原生 select），
 * 点击即写入 `proactiveCooldownSecs`，直接决定多久才主动说一句话。
 */
export const PET_PROACTIVE_FREQUENCIES: ReadonlyArray<{ secs: number; label: string }> = [
  { secs: 120, label: "频繁 (2分钟)" },
  { secs: 300, label: "适中 (5分钟)" },
  { secs: 900, label: "安静 (15分钟)" },
  { secs: 1800, label: "极少 (30分钟)" },
];

/** 默认冷却：5 分钟，对应上面「适中」档。 */
const PET_PROACTIVE_COOLDOWN_DEFAULT = 300;

const DEFAULT_VOICE: VoiceSettings = {
  enabled: false,
  voice: "",
  rate: 1,
  volume: 1,
  asr: false,
};

/** The eight hotkey action kinds; the custom dropdown lists exactly these. */
const HOTKEY_ACTIONS: ReadonlyArray<{ id: string; label: string }> = [
  { id: "expression", label: "表情" },
  { id: "motion", label: "动作" },
  { id: "chain", label: "动作链" },
  { id: "toggleVisible", label: "切换显示" },
  { id: "toggleClickThrough", label: "切换穿透" },
  { id: "resetParams", label: "重置形变" },
  { id: "speak", label: "朗读" },
  { id: "custom", label: "自定义" },
];

const VOICE_ENGINES: ReadonlyArray<{ id: string; label: string }> = [
  { id: "zipvoice", label: "ZipVoice-Distill INT8（轻量 CPU · ~130MB）" },
  { id: "gpt-sovits", label: "GPT-SoVITS（本地克隆）" },
  { id: "edge-tts", label: "Edge / 系统语音（免下载）" },
];

/**
 * 面板引擎 id ↔ 后端 `pet_voice` 引擎名：`gpt_sovits` ↔ `gpt-sovits`；
 * `zipvoice`（含 `zipvoice-distill` 别名）与 `edge-tts` 原样透传，不再被吞成 gsv。
 */
function voiceEngineId(raw: unknown): string {
  const value = String(raw ?? "").trim().toLowerCase();
  if (value === "zipvoice" || value === "zipvoice-distill" || value === "zipvoice_distill") {
    return "zipvoice";
  }
  if (value === "edge-tts" || value === "edge_tts" || value === "edge") {
    return "edge-tts";
  }
  if (value === "gpt_sovits" || value === "gpt-sovits") {
    return "gpt-sovits";
  }
  return value;
}

const VOICE_LANGUAGES: ReadonlyArray<{ id: string; label: string }> = [
  { id: "all_zh", label: "中文 (all_zh)" },
  { id: "all_en", label: "英文 (all_en)" },
  { id: "auto", label: "自动识别 (auto)" },
];

const VOICE_DEVICES: ReadonlyArray<{ id: string; label: string }> = [
  { id: "vulkan", label: "独显加速 (Vulkan)" },
  { id: "cpu", label: "纯处理器 (CPU)" },
];

const PROACTIVE_SCENES: ReadonlyArray<{ id: string; label: string; desc: string }> = [
  { id: "buildDone", label: "代码构建完成", desc: "长耗时编译或测试结束时提醒" },
  { id: "idleRemind", label: "久坐提醒", desc: "长时间连续工作后轻声提示休息" },
  { id: "windowSwitch", label: "专注窗口切换", desc: "切换到新项目或全屏阅读时感知" },
  { id: "downloadDone", label: "下载完成通知", desc: "大文件或模型包下完时主动探头" },
  { id: "highLoad", label: "系统高负载预警", desc: "CPU / 内存异常飙升时轻提示" },
];

const VOICE_DEFAULTS = {
  engine: "gpt-sovits",
  endpoint: "http://127.0.0.1:9880",
  refAudio: "",
  refText: "",
  steps: 4,
  language: "all_zh",
  device: "vulkan",
  autostart: true,
  typingSpeed: 2.5,
};

/** Fallback parameter set used when the daemon has no model loaded yet. */
const FALLBACK_PARAMS: ReadonlyArray<{ id: string; name: string; value: number }> = [
  { id: "ParamAngleX", name: "ParamAngleX", value: 0 },
  { id: "ParamAngleY", name: "ParamAngleY", value: 0 },
  { id: "ParamAngleZ", name: "ParamAngleZ", value: 0 },
  { id: "ParamEyeLOpen", name: "ParamEyeLOpen", value: 1 },
  { id: "ParamEyeROpen", name: "ParamEyeROpen", value: 1 },
  { id: "ParamEyeBallX", name: "ParamEyeBallX", value: 0 },
  { id: "ParamEyeBallY", name: "ParamEyeBallY", value: 0 },
  { id: "ParamBrowLY", name: "ParamBrowLY", value: 0 },
  { id: "ParamBrowRY", name: "ParamBrowRY", value: 0 },
  { id: "ParamMouthOpenY", name: "ParamMouthOpenY", value: 0 },
  { id: "ParamMouthForm", name: "ParamMouthForm", value: 0 },
  { id: "ParamBodyAngleX", name: "ParamBodyAngleX", value: 0 },
];

/**
 * 切片 P2：调试参数的有限次延迟重试节奏（首次 200ms 同旧行为，之后补三次）。
 * 模型刚绑定时 daemon 还没扫完参数表，拿回数据就停，不再永久空列表。
 */
const PARAMS_RETRY_DELAYS = [200, 600, 1500, 3000];

interface ParamRow {
  id: string;
  name: string;
  value: number;
  def: number;
}

interface ParamAlias {
  alias?: string;
  note?: string;
}

/** Which picker is open; `voice` imports the GPT-SoVITS reference wav. */
type PickerKind = "model" | "image" | "voice" | "voice-zip";

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

function fillPercent(value: number, min: number, max: number): string {
  const span = max - min || 1;
  return `${clamp(((value - min) / span) * 100, 0, 100)}%`;
}

function pad2(value: number): string {
  return String(Math.floor(value)).padStart(2, "0");
}

function clockOf(seconds: number): string {
  return `${pad2(seconds / 60)}:${pad2(seconds % 60)}`;
}

function comboOf(event: {
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  metaKey: boolean;
  key: string;
}): string | null {
  if (["Control", "Alt", "Shift", "Meta", "Escape"].includes(event.key)) {
    return null;
  }
  const parts: string[] = [];
  if (event.ctrlKey) parts.push("Ctrl");
  if (event.altKey) parts.push("Alt");
  if (event.shiftKey) parts.push("Shift");
  if (event.metaKey) parts.push("Super");
  parts.push(event.key.length === 1 ? event.key.toUpperCase() : event.key);
  return parts.join("+");
}

function hasOwn<T extends object>(record: T, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(record, key);
}

/* ------------------------------------------------------------------ */
/* Inline SVG icon set (no emoji anywhere in this window)              */
/* ------------------------------------------------------------------ */

function Glyph({ children }: { children: ReactNode }) {
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.9"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {children}
    </svg>
  );
}

const PencilIcon = () => (
  <Glyph>
    <path d="M4 20h4l10-10-4-4L4 16v4z" />
    <path d="M13.5 6.5l4 4" />
  </Glyph>
);

const PlayIcon = () => (
  <Glyph>
    <path d="M8 5.5l10 6.5-10 6.5z" fill="currentColor" />
  </Glyph>
);

const StopIcon = () => (
  <Glyph>
    <rect x="7" y="7" width="10" height="10" rx="1.5" fill="currentColor" />
  </Glyph>
);

const LoopIcon = () => (
  <Glyph>
    <path d="M4 9h13a3 3 0 0 1 0 6h-2" />
    <path d="M7 6L4 9l3 3" />
    <path d="M20 15H7a3 3 0 0 1 0-6h2" />
    <path d="M17 18l3-3-3-3" />
  </Glyph>
);

const TrashIcon = () => (
  <Glyph>
    <path d="M4 7h16" />
    <path d="M9 7V5h6v2" />
    <path d="M6 7l1 13h10l1-13" />
    <path d="M10 11v6M14 11v6" />
  </Glyph>
);

const PlusIcon = () => (
  <Glyph>
    <path d="M12 5v14M5 12h14" />
  </Glyph>
);

const EyeIcon = ({ off = false }: { off?: boolean }) => (
  <Glyph>
    <path d="M2 12s3.5-6 10-6 10 6 10 6-3.5 6-10 6-10-6-10-6z" />
    <circle cx="12" cy="12" r="2.6" />
    {off ? <path d="M4 20L20 4" /> : null}
  </Glyph>
);

const CursorIcon = ({ off = false }: { off?: boolean }) => (
  <Glyph>
    <path d="M6 3l12 8-5 1.6-2 5.4z" fill="currentColor" stroke="none" />
    {off ? <path d="M4 20L20 4" /> : null}
  </Glyph>
);

/** B-PET-3: opens the in-pet chatbar (dialogue bubble, not an emoji). */
const ChatIcon = () => (
  <Glyph>
    <path d="M4 5h16v11H9l-5 4z" />
    <path d="M8 9h8M8 12.5h5" />
  </Glyph>
);

const CaretIcon = () => (
  <Glyph>
    <path d="M6 9l6 6 6-6" />
  </Glyph>
);

/* ------------------------------------------------------------------ */
/* Small building blocks                                               */
/* ------------------------------------------------------------------ */

function ToggleSwitch({
  on,
  label,
  hideLabel = false,
  onChange,
}: {
  on: boolean;
  label?: string;
  hideLabel?: boolean;
  onChange: (next: boolean) => void;
}) {
  return (
    <button
      type="button"
      className="lunac-pet-switch"
      role="switch"
      aria-checked={on}
      aria-label={label}
      data-on={on ? "true" : "false"}
      onClick={() => onChange(!on)}
    >
      <span className="lunac-pet-switch__track" aria-hidden="true">
        <span className="lunac-pet-switch__knob" />
      </span>
      {label && !hideLabel ? <span className="lunac-pet-switch__text">{label}</span> : null}
    </button>
  );
}

function PillToggle({
  active,
  label,
  icon,
  onClick,
}: {
  active: boolean;
  label: string;
  icon: ReactNode;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      className="lunac-pet-pill"
      role="switch"
      aria-checked={active}
      aria-label={label}
      data-active={active ? "true" : "false"}
      onClick={onClick}
    >
      {icon}
      <span>{label}</span>
    </button>
  );
}

/** `role="listbox"` dropdown button + popover; never a native `<select>`. */
function Dropdown({
  label,
  ariaLabel,
  value,
  options,
  open,
  onToggle,
  onPick,
}: {
  label: string;
  ariaLabel: string;
  value: string;
  options: ReadonlyArray<{ id: string; label: string }>;
  open: boolean;
  onToggle: () => void;
  onPick: (id: string) => void;
}) {
  return (
    <div className="lunac-pet-dropdown">
      <button
        type="button"
        className="lunac-pet-dropdown__trigger"
        aria-label={ariaLabel}
        aria-haspopup="listbox"
        aria-expanded={open ? "true" : "false"}
        onClick={onToggle}
      >
        <span className="lunac-pet-dropdown__value">{label}</span>
        <span className="lunac-pet-dropdown__caret">
          <CaretIcon />
        </span>
      </button>
      {open ? (
        <ul className="lunac-pet-dropdown__list" role="listbox" aria-label={`${ariaLabel}选项`}>
          {options.map((option) => (
            <li
              key={option.id || "__none"}
              role="option"
              aria-selected={option.id === value ? "true" : "false"}
              className="lunac-pet-dropdown__option"
              onClick={() => onPick(option.id)}
            >
              {option.label}
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}

function RangeSlider({
  label,
  value,
  min,
  max,
  step,
  digits,
  onChange,
}: {
  label: string;
  value: number;
  min: number;
  max: number;
  step: number;
  digits: number;
  onChange: (next: number) => void;
}) {
  return (
    <div className="lunac-pet-field">
      <span className="lunac-pet-field__label">{label}</span>
      <input
        className="lunac-pet-range"
        type="range"
        aria-label={label}
        min={min}
        max={max}
        step={step}
        value={value}
        style={{ ["--lunac-pet-fill" as string]: fillPercent(value, min, max) }}
        onChange={(event) => onChange(Number(event.target.value))}
      />
      <input
        className="lunac-pet-input lunac-pet-input--num"
        type="number"
        aria-label={`${label}数值`}
        min={min}
        max={max}
        step={step}
        value={value.toFixed(digits)}
        onChange={(event) => {
          const next = Number(event.target.value);
          if (Number.isFinite(next)) {
            onChange(clamp(next, min, max));
          }
        }}
      />
    </div>
  );
}

function Card({
  title,
  children,
  testId,
}: {
  title: string;
  children: ReactNode;
  testId?: string;
}) {
  return (
    <div className="lunac-pet-card" data-testid={testId}>
      <div className="lunac-pet-card__head">
        <h3 className="lunac-pet-card__title">{title}</h3>
      </div>
      {children}
    </div>
  );
}

function TopTransformPanel({
  config,
  onChange,
  onImport,
}: {
  config: PetConfigState;
  onChange: (patch: PetConfigState) => void;
  onImport: () => void;
}) {
  const scale = config.scale ?? 1;
  const rotation = config.rotation ?? 0;
  const offsetX = config.offsetX ?? 0;
  const offsetY = config.offsetY ?? 0;
  return (
    <div className="lunac-pet-panel">
      <div className="lunac-pet-panel__row">
        <span className="lunac-pet-panel__label">模型文件夹</span>
        <input
          className="lunac-pet-input"
          aria-label="模型文件夹"
          placeholder="选择 Live2D 模型文件夹"
          value={config.model ?? ""}
          onChange={(event) => onChange({ model: event.target.value })}
        />
        <button type="button" className="lunac-pet-btn lunac-pet-btn--primary" onClick={onImport}>
          导入
        </button>
      </div>
      <div className="lunac-pet-panel__row">
        <span className="lunac-pet-panel__summary">
          {`${config.model || "未选择模型"} 缩放 ${scale.toFixed(2)} 旋转 ${rotation}°`}
        </span>
        <div className="lunac-pet-panel__toggles">
          <PillToggle
            active={config.visible !== false}
            label="显示桌宠"
            icon={<EyeIcon off={config.visible === false} />}
            onClick={() => onChange({ visible: config.visible === false })}
          />
          <PillToggle
            active={config.clickThrough === true}
            label="鼠标穿透"
            icon={<CursorIcon off={config.clickThrough !== true} />}
            onClick={() => onChange({ clickThrough: config.clickThrough !== true })}
          />
          <button
            type="button"
            className="lunac-pet-pill"
            aria-label="对话"
            onClick={() => {
              const bridge = petBridge();
              const opened = bridge?.openPetChat?.();
              if (opened) {
                opened.catch(() => undefined);
                return;
              }
              const dispatched = bridge?.dispatchPetMessage?.({ type: "chat-open" });
              if (dispatched) {
                dispatched.catch(() => undefined);
              }
            }}
          >
            <ChatIcon />
            <span>对话</span>
          </button>
        </div>
      </div>
      <div className="lunac-pet-grid">
        <RangeSlider
          label="缩放"
          value={scale}
          min={0.4}
          max={8}
          step={0.01}
          digits={2}
          onChange={(next) => onChange({ scale: next })}
        />
        <RangeSlider
          label="旋转"
          value={rotation}
          min={-180}
          max={180}
          step={1}
          digits={0}
          onChange={(next) => onChange({ rotation: next })}
        />
        <RangeSlider
          label="水平偏移"
          value={offsetX}
          min={-1000}
          max={1000}
          step={1}
          digits={0}
          onChange={(next) => onChange({ offsetX: next })}
        />
        <RangeSlider
          label="垂直偏移"
          value={offsetY}
          min={-1000}
          max={1000}
          step={1}
          digits={0}
          onChange={(next) => onChange({ offsetY: next })}
        />
      </div>
    </div>
  );
}

export function PetConsole({
  initialTab = "debug",
  config: externalConfig,
  proactive: externalProactive,
  voice: externalVoice,
  hotkeys: externalHotkeys = [],
  motions = [],
  chains = [],
  personas = [],
  activePetPersonaId: externalPersonaId,
  startupHotkeyResume: externalResume,
  standalone = true,
  pinned = false,
  onTogglePin,
  onMinimize,
  onClose,
  onConfigChange,
  onProactiveChange,
  onVoiceChange,
  onHotkeyResumeChange,
  onPersonaChange,
  onRunMotion,
  onRunChain,
  onHotkeysChange,
  onPickModel,
  onPickImage,
}: PetConsoleProps) {
  const windowActive = useWindowActive();
  // 切片 W5：旧调用方的 `initialTab === "history"` 落进「人格与对话」中枢的对话记录子页签。
  const [tab, setTab] = useState<PetTab>(initialTab === "history" ? "persona" : initialTab);
  const [hubTab, setHubTab] = useState<PetHubTab>(
    initialTab === "history" ? "history" : "profile",
  );
  const controlled =
    externalConfig !== undefined ||
    externalProactive !== undefined ||
    externalVoice !== undefined ||
    externalPersonaId !== undefined ||
    externalResume !== undefined;
  const daemon = standalone && !controlled;
  const [localConfig, setLocalConfig] = useState<PetConfigState>(externalConfig ?? {});
  const [proactiveDraft, setProactiveDraft] = useState<ProactiveSettings>(
    externalProactive ?? DEFAULT_PROACTIVE,
  );
  /** Batch A：主动搭话冷却秒数（控制台「主动」页签的频次胶囊）。 */
  const [proactiveCooldownSecs, setProactiveCooldownSecs] = useState<number>(
    PET_PROACTIVE_COOLDOWN_DEFAULT,
  );
  const [voiceDraft, setVoiceDraft] = useState<VoiceSettings>(externalVoice ?? DEFAULT_VOICE);
  const [voiceExtra, setVoiceExtra] = useState(VOICE_DEFAULTS);
  /**
   * 切片 V1：用户是否显式改过参考音频（手输 / 选文件 / 点清空）。
   * 只有显式改过时，空值才允许下发给后端把磁盘上的 `referenceAudio` 清掉；
   * 否则空值只是「还没回填」，下发会把已保存的参考音频覆盖清空。
   */
  const voiceRefAudioEdited = useRef(false);
  const [voiceState, setVoiceState] = useState<VoiceStatus>({});
  const [resume, setResume] = useState(externalResume ?? true);
  const [personaId, setPersonaId] = useState(externalPersonaId ?? "");
  const [daemonPersonas, setDaemonPersonas] = useState<PetPersonaOption[]>([]);
  /** 切片 W5：「人格与对话」中枢里的长期记忆编辑态（按人格独立保存）。 */
  const [petMemory, setPetMemory] = useState("");
  const [petMemoryLoading, setPetMemoryLoading] = useState(false);
  const [petMemorySaving, setPetMemorySaving] = useState(false);
  /** Pet V4：桌宠人格独立弹窗（`null` = 关闭；`{ persona: null }` = 新增）。 */
  const [personaEditor, setPersonaEditor] = useState<{
    persona: PetPersonaOption | null;
  } | null>(null);
  const [picker, setPicker] = useState<PickerKind | null>(null);
  const [lastDir, setLastDir] = useState("");
  const [notice, setNotice] = useState("");
  const [noticeError, setNoticeError] = useState(false);
  const [proactiveOverlay, setProactiveOverlay] = useState<boolean>(readProactiveOverlay);
  const [overlayStop, setOverlayStop] = useState("");
  // Batch 21: 桌宠思考力度上限 + 主动搭话测试的最近一条事件。
  const [petEffort, setPetEffort] = useState<PetThinkingEffort>(
    normalizePetThinkingEffort(externalConfig?.petThinkingEffort),
  );
  const [proactiveTestBusy, setProactiveTestBusy] = useState(false);
  const [proactiveLast, setProactiveLast] = useState("");
  /** Pet V5：后端算出的真实倒计时（`nextTriggerInSecs` / `lastFiredAt`）。 */
  const [proactiveLive, setProactiveLive] = useState<{
    nextTriggerInSecs: number | null;
    lastFiredAt: number | null;
    lastReason: string;
    /** 切片 1：引擎当前冷却档位（用于兜住倒计时不出现越界跳变）。 */
    cooldownSecs: number | null;
    /** 切片 1：引擎当前开关（关着时本地不再自减倒计时）。 */
    enabled: boolean | null;
    /**
     * 补充点 #2：倒计时被什么挡住（`typing` 输入避让 / `dnd` 专注勿扰 /
     * `hidden` 桌宠已隐藏）。非空时界面显示原因而不是死卡在 `00:00`。
     */
    blockedReason?: "dnd" | "typing" | "hidden" | null;
  } | null>(null);
  // Live2D runtime readiness: `null` = still checking, so no card flashes in.
  const [engineReady, setEngineReady] = useState<boolean | null>(null);
  const [engineNotice, setEngineNotice] = useState("");
  // 语音运行包（GPT-SoVITS）的一体式下载：乐观切入进度态 + 失败时才给兜底出口。
  const [voiceDownloading, setVoiceDownloading] = useState(false);
  const [voiceError, setVoiceError] = useState("");
  // 本次下载是否已在后端快照里露过面（用来区分「还没开始」和「已经结束」）。
  const voiceSawProgress = useRef(false);
  // 用户自己点了取消：收尾时不能再把「仍然没就绪」当成失败摆在脸上。
  const voiceCancelledByUser = useRef(false);
  const live = useMarketInstallProgress(daemon && windowActive);
  const [params, setParams] = useState<ParamRow[]>([]);
  /** 切片 P2：手动刷新 / 广播重拉的计数器，一变就重跑参数读取 effect。 */
  const [paramsReload, setParamsReload] = useState(0);
  const [modelScanTick, setModelScanTick] = useState(0);
  const [aliases, setAliases] = useState<Record<string, ParamAlias>>({});
  const [aliasEditing, setAliasEditing] = useState<string | null>(null);
  const [paramQuery, setParamQuery] = useState("");
  const [onlyChanged, setOnlyChanged] = useState(false);
  const [hotkeyRows, setHotkeyRows] = useState<PetHotkeyEntry[]>(externalHotkeys);
  const [recordingKey, setRecordingKey] = useState<string | null>(null);
  const [openActionFor, setOpenActionFor] = useState<string | null>(null);
  const [playingMotion, setPlayingMotion] = useState<string | null>(null);
  const [playingChain, setPlayingChain] = useState<string | null>(null);
  const [progress, setProgress] = useState({ elapsed: 0, step: 0 });
  const [daemonMotions, setDaemonMotions] = useState<PetMotionEntry[]>([]);
  const [daemonChains, setDaemonChains] = useState<PetChainEntry[]>([]);
  /** Batch 31：动作链「循环」开关的本地覆盖表（默认 OFF，用户点了才 ON）。 */
  const [chainLoops, setChainLoops] = useState<Record<string, boolean>>({});
  /** Pet V4 切片 D：动作「循环」开关的本地覆盖表（与 `chainLoops` 同口径）。 */
  const [motionLoops, setMotionLoops] = useState<Record<string, boolean>>({});
  const [engineOpen, setEngineOpen] = useState(false);
  const [voiceLangOpen, setVoiceLangOpen] = useState(false);
  const [voiceDeviceOpen, setVoiceDeviceOpen] = useState(false);
  const [voiceMirror, setVoiceMirror] = useState<"hf" | "hf-mirror">("hf");
  const [voiceImporting, setVoiceImporting] = useState(false);
  // 后端状态里的引擎名回灌到下拉（`gpt_sovits` → `gpt-sovits`，`zipvoice` 原样）：
  // 少了这一步，盘上存的 `zipvoice` 会被面板当成默认的 gpt-sovits 再存回去。
  useEffect(() => {
    const engine = voiceEngineId(voiceState.engine);
    if (!engine) {
      return;
    }
    setVoiceExtra((current) => (current.engine === engine ? current : { ...current, engine }));
  }, [voiceState.engine]);
  const modelPath = (localConfig.model ?? "").trim();
  const hasModel = modelPath.length > 0;
  const [proactiveDnd, setProactiveDnd] = useState(true);
  const [proactiveScenes, setProactiveScenes] = useState<Record<string, boolean>>({
    buildDone: true,
    idleRemind: true,
    windowSwitch: false,
    downloadDone: true,
    highLoad: false,
  });
  const motionList = daemonMotions.length > 0 ? daemonMotions : motions;
  const chainList = daemonChains.length > 0 ? daemonChains : chains;
  const activeMotion = motionList.find((item) => item.id === playingMotion) ?? null;
  const activeChain = chainList.find((item) => item.id === playingChain) ?? null;
  /** 「循环」开关的真实取值：本地覆盖表优先，没点过才回落到条目自带的 `loop`。 */
  const motionLoopsOn = (motion: PetMotionEntry) =>
    motionLoops[motion.id] ?? Boolean(motion.loop);
  const chainLoopsOn = (chain: PetChainEntry) =>
    chainLoops[chain.id] ?? Boolean(chain.loop);
  // 真实时长（逐步 + 总计）：之前总时长硬编码 4 秒，长链只显示 00:04。
  const activeChainDurations = chainStepDurations(
    activeChain ?? undefined,
    motionList,
  );
  const activeChainTotal =
    activeChainDurations.reduce((sum, item) => sum + item, 0) || 4;
  const activeChainDurationKey = activeChainDurations.join(",");
  const mounted = useRef(true);

  useEffect(() => {
    if (externalConfig) {
      setLocalConfig(externalConfig);
    }
  }, [externalConfig]);
  useEffect(() => {
    if (externalProactive) {
      setProactiveDraft(externalProactive);
    }
  }, [externalProactive]);
  useEffect(() => {
    if (externalVoice) {
      setVoiceDraft(externalVoice);
    }
  }, [externalVoice]);
  useEffect(() => {
    if (externalResume !== undefined) {
      setResume(externalResume);
    }
  }, [externalResume]);
  useEffect(() => {
    if (externalPersonaId !== undefined) {
      setPersonaId(externalPersonaId);
    }
  }, [externalPersonaId]);
  /**
   * 切片 W5：切到「长期记忆」子页签或切换人格时，拉该人格的长期记忆内容
   * （`GET /api/pet/memory?personaId=<id>`）；离开该子页签清空本地草稿。
   */
  useEffect(() => {
    if (tab !== "persona" || hubTab !== "memory" || !personaId) {
      setPetMemory("");
      return undefined;
    }
    let cancelled = false;
    setPetMemoryLoading(true);
    petGet<{ content?: string }>(`/api/pet/memory?personaId=${encodeURIComponent(personaId)}`)
      .then((payload) => {
        if (!cancelled) {
          setPetMemory(typeof payload?.content === "string" ? payload.content : "");
        }
      })
      .catch(() => {
        if (!cancelled) {
          setPetMemory("");
        }
      })
      .finally(() => {
        if (!cancelled) {
          setPetMemoryLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tab, hubTab, personaId]);
  useEffect(() => {
    // The `= []` default creates a fresh array every render; only a host that
    // actually passes hotkeys may replace the local (daemon-owned) rows.
    if (externalHotkeys.length > 0) {
      setHotkeyRows(externalHotkeys);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [externalHotkeys]);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const flash = (text: string, isError = false) => {
    setNotice(text);
    setNoticeError(isError);
  };

  /**
   * Log the technical failure for diagnostics, but keep the status line free of
   * raw status codes / URLs / exception classes (forbidden.md §6 #59).
   */
  const reportFailure = (action: string, error: unknown) => {
    console.error(`[pet-console] ${action}`, error);
    if (mounted.current) {
      flash("操作未能完成，请检查模型或服务状态后重试", true);
    }
  };

  /**
   * 切片 1：把 daemon 回包（`proactive/events` 或 `POST /api/pet/proactive` 的 `live`）
   * 归一成面板状态 —— 倒计时永远收敛在 `0..=cooldownSecs`，不会出现比当前档位还大
   * 的异常跳变；档位与开关也顺带跟后端对齐。
   */
  const applyProactiveLive = (raw: unknown) => {
    if (!raw || typeof raw !== "object" || !mounted.current) {
      return;
    }
    const source = raw as Record<string, unknown>;
    const cooldown =
      typeof source.cooldownSecs === "number" && Number.isFinite(source.cooldownSecs)
        ? Math.max(0, Math.round(source.cooldownSecs))
        : null;
    const nextRaw =
      typeof source.nextTriggerInSecs === "number" && Number.isFinite(source.nextTriggerInSecs)
        ? Math.max(0, Math.round(source.nextTriggerInSecs))
        : null;
    const next =
      nextRaw === null
        ? null
        : cooldown === null
          ? nextRaw
          : Math.min(nextRaw, cooldown);
    const blockedRaw = source.blockedReason;
    const blockedReason =
      blockedRaw === "typing" || blockedRaw === "dnd" || blockedRaw === "hidden"
        ? blockedRaw
        : null;
    setProactiveLive({
      nextTriggerInSecs: next,
      lastFiredAt: typeof source.lastFiredAt === "number" ? source.lastFiredAt : null,
      lastReason: typeof source.lastReason === "string" ? source.lastReason : "",
      cooldownSecs: cooldown,
      enabled: typeof source.enabled === "boolean" ? source.enabled : null,
      blockedReason,
    });
    if (cooldown !== null) {
      setProactiveCooldownSecs((current) => (current === cooldown ? current : cooldown));
    }
  };

  /** 切片 1：向 daemon 校一次时（每 10s 一次），把面板倒计时拉回权威值。 */
  const syncProactiveLive = () => {
    if (!daemon) {
      return;
    }
    petGet<Record<string, unknown>>("/api/pet/proactive/events")
      .then((payload) => {
        applyProactiveLive(payload);
      })
      .catch(() => undefined);
  };

  /**
   * Live2D runtime check: the `pet` pack carries the Cubism Core. A missing
   * daemon (plain browser tab, presentational host) leaves the console working
   * and this card hidden instead of blocking the window.
   */
  useEffect(() => {
    if (!daemon) {
      return;
    }
    let cancelled = false;
    isPetEngineInstalled()
      .then((ready) => {
        if (!cancelled && mounted.current) {
          setEngineReady(ready);
        }
      })
      .catch(() => {
        if (!cancelled && mounted.current) {
          setEngineReady(true);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [daemon]);

  /** One-click install of the `pet` runtime pack from inside the console. */
  const installEngine = () => {
    setEngineNotice("");
    void petPost<{ ok?: boolean; error?: string }>("/api/market/install", {
      id: PET_ENGINE_PLUGIN_ID,
    })
      .then(async (payload) => {
        if (payload.ok === false) {
          throw new Error(payload.error || "安装未完成");
        }
        const ready = await isPetEngineInstalled();
        if (!mounted.current) {
          return;
        }
        setEngineReady(ready);
        if (!ready) {
          setEngineNotice("安装已结束，但引擎仍未就绪；可再试一次");
        }
      })
      .catch((error: unknown) => {
        console.error("[pet-console] 安装 Live2D 引擎", error);
        if (mounted.current) {
          setEngineNotice("这次没能装上；请检查网络后重试");
        }
      });
  };

  /**
   * Batch R2：直接走 `POST /api/pet/voice/download`（后端 8 线程 Range 并发 +
   * 系统代理 + 302 Xet CDN 跟随 + 接入统一下载中心悬浮球），彻底绕开旧版 1 GiB
   * 解压上限与单流退避。
   */
  const installVoiceModel = () => {
    setVoiceError("");
    voiceCancelledByUser.current = false;
    if (!daemon) {
      setVoiceError("当前环境不能下载语音运行包");
      return;
    }
    setVoiceDownloading(true);
    void petPost<{ ok?: boolean; id?: string; saveDir?: string; error?: string }>(
      "/api/pet/voice/download",
      { mirror: voiceMirror, engine: voiceExtra.engine },
    )
      .then((payload) => {
        if (payload.ok === false) {
          throw new Error(payload.error || "下载未能开始");
        }
        if (!mounted.current) {
          return;
        }
        setVoiceDownloading(false);
        flash("已加入 8 线程高速下载队列，可在右下角下载中心查看实时速度");
      })
      .catch((error: unknown) => {
        console.error("[pet-console] 下载语音模型", error);
        if (mounted.current) {
          setVoiceDownloading(false);
          const raw = error instanceof Error ? error.message : "";
          setVoiceError(
            raw && /[\u4e00-\u9fff]/.test(raw)
              ? raw
              : "下载未能启动，请检查网络/代理或切换镜像源后重试",
          );
        }
      });
  };

  // 后台线程跑完（成功 / 失败）时把语音下载态收掉：`/api/market/installing`
  // 一旦不再是活的 `deps` 任务，界面就该回到按钮（失败另外留一句原因）。
  useEffect(() => {
    if (!voiceDownloading) {
      voiceSawProgress.current = false;
      return;
    }
    const progress = live.progress;
    if (!progress) {
      return;
    }
    if (progress.active && progress.id === PET_ENGINE_PLUGIN_ID && progress.kind === "deps") {
      voiceSawProgress.current = true;
      return;
    }
    if (!voiceSawProgress.current) {
      // 本次任务还没在快照里出现过：既不能提前收掉，也不能抢别人的进度环。
      return;
    }
    if (progress.phase === "error" && progress.error) {
      setVoiceError(progress.error);
    }
    setVoiceDownloading(false);
  }, [voiceDownloading, live.progress]);

  // 下载收尾后再读一次 `/api/pet/status`：运行包落地后 gsv_server / .gguf 就位，
  // 语音页的「缺少 gsv_server」提示才会消失。只在「刚才还在下载」这一次触发，
  // 挂载时不重复发请求。
  const voiceWasDownloading = useRef(false);
  useEffect(() => {
    const finished = voiceWasDownloading.current && !voiceDownloading;
    voiceWasDownloading.current = voiceDownloading;
    if (!finished || !daemon) {
      return;
    }
    let cancelled = false;
    petGet<PetStateResponse>("/api/pet/status")
      .then((payload) => {
        if (cancelled || !mounted.current) {
          return;
        }
        if (payload?.voiceStatus) {
          setVoiceState(payload.voiceStatus);
        }
        // 依赖下载已经结束，但运行包仍未就绪：不许静静地回到按钮，说句实话
        // （若已有更具体的后端报错，不覆盖它）。
        if (payload?.voiceStatus?.assetsReady === false && !voiceCancelledByUser.current) {
          setVoiceError(
            (prev) =>
              prev ||
              (payload.voiceStatus?.archiveReady
                ? "已检测到本地完整压缩包，点「一键解压安装」即可完成安装"
                : "依赖下载已结束，但语音运行包仍未就绪，请检查目录或改用浏览器下载"),
          );
        }
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [daemon, voiceDownloading]);

  /**
   * Mirrors the persisted config into the Live2D display window. Without a
   * usable `model` / `image` there is nothing to show, so the window is left
   * alone instead of opening empty.
   */
  const syncPetWindow = (next: PetConfigState) => {
    const hasLook = Boolean((next.model ?? "").trim() || (next.image ?? "").trim());
    if (!hasLook) {
      return;
    }
    const bridge = petBridge();
    if (!bridge) {
      return;
    }
    // 隐藏走真实关闭：留着一个「隐藏但还活着」的窗口会让 isOpen 与 visible 长期打架。
    if (next.visible === false) {
      const closed = bridge.closePetWindow?.();
      if (closed) {
        closed.catch(() => undefined);
      }
      return;
    }
    const open = bridge.openPetWindow?.(next);
    if (open) {
      open.catch(() => undefined);
    }
    const update = bridge.updatePetWindow?.(next);
    if (update) {
      update.catch(() => undefined);
    }
  };

  /**
   * `POST /api/pet/config` answers with the stored config and, for a model
   * folder, the `.model3.json` the daemon resolved. The display window is
   * opened only after that answer, so an invalid folder never pops one up.
   */
  const saveConfig = (patch: PetConfigState, okText: string, silent = false) => {
    if (!daemon) {
      return;
    }
    petPost<PetConfigResponse>("/api/pet/config", patch)
      .then((payload) => {
        if (!mounted.current) {
          return;
        }
        const resolved = payload?.resolvedModel ?? payload?.config?.model ?? patch.model;
        const nextConfig: PetConfigState = {
          ...localConfig,
          ...patch,
          ...(payload?.config ?? {}),
          ...(resolved && !payload?.config?.model ? { model: resolved } : {}),
        };
        setLocalConfig((current) => ({ ...current, ...nextConfig }));
        if (hasOwn(patch, "model")) {
          setModelScanTick((tick) => tick + 1);
        }
        if (payload?.valid !== false) {
          syncPetWindow(nextConfig);
        }
        if (!silent) {
          flash(okText);
        }
      })
      .catch((error: Error) => reportFailure("保存桌宠设置", error));
  };

  /**
   * Pet V4 切片 D：把「正在循环播放的动作 / 动作链」ID 持久化到 `pet-state.json`
   * （`activeLoopMotionId` / `activeLoopChainId`），下次启动 Lunac / 打开桌宠插件时
   * 显示窗据此自动续播；传 `null` = 清空（停止播放）。
   */
  const saveLoopState = (motionId: string | null, chainId: string | null) => {
    const patch: PetConfigState = {
      activeLoopMotionId: motionId ?? "",
      activeLoopChainId: chainId ?? "",
    };
    setLocalConfig((current) => ({ ...current, ...patch }));
    if (!daemon) {
      return;
    }
    saveConfig(patch, "已记住循环播放状态", true);
  };

  // Mount: one read of `/api/pet/status` seeds config, proactive, voice, persona.
  useEffect(() => {
    if (!daemon) {
      return;
    }
    let cancelled = false;
    (async () => {
      try {
        const payload = await petGet<PetStateResponse>("/api/pet/status");
        if (cancelled || !mounted.current) {
          return;
        }
        if (payload.config) {
          setLocalConfig(payload.config);
          setPetEffort(normalizePetThinkingEffort(payload.config.petThinkingEffort));
          // Pet V4 切片 D：回读上次的循环播放状态（重新打开控制台 / 下次启动时恢复）。
          if (String(payload.config.activeLoopMotionId ?? "").trim()) {
            setPlayingMotion(String(payload.config.activeLoopMotionId).trim());
          }
          if (String(payload.config.activeLoopChainId ?? "").trim()) {
            setPlayingChain(String(payload.config.activeLoopChainId).trim());
          }
          // Batch 13：进入控制台时，若上次是「显示中」且已经有可用形象，
          // 立刻把显示窗拉起来（宿主已在 `lunac:window` 里试过一次，这里兜底
          // 配置来自 daemon、宿主当时还没有 model / image 的情况）。
          const loaded = payload.config;
          if (loaded.visible !== false && ((loaded.model ?? "").trim() || (loaded.image ?? "").trim())) {
            const bridge = petBridge();
            const opened = bridge?.openPetWindow?.(loaded);
            if (opened) {
              opened.catch(() => undefined);
            }
          }
        }
        if (payload.proactive) {
          setProactiveDraft({ ...DEFAULT_PROACTIVE, ...payload.proactive });
          // 切片 H3：勿扰与场景触发器是用户改过就要记住的偏好，挂载时一并回填。
          const proactiveRaw = payload.proactive as { dnd?: unknown; scenes?: unknown };
          if (typeof proactiveRaw.dnd === "boolean") {
            setProactiveDnd(proactiveRaw.dnd);
          }
          if (
            proactiveRaw.scenes &&
            typeof proactiveRaw.scenes === "object" &&
            !Array.isArray(proactiveRaw.scenes)
          ) {
            const loadedScenes: Record<string, boolean> = {};
            for (const [id, value] of Object.entries(
              proactiveRaw.scenes as Record<string, unknown>,
            )) {
              if (typeof value === "boolean") {
                loadedScenes[id] = value;
              }
            }
            if (Object.keys(loadedScenes).length > 0) {
              setProactiveScenes((prev) => ({ ...prev, ...loadedScenes }));
            }
          }
          // 切片 1：覆层圈选开关落在 `proactive.overlayHighlight` 里，挂载时回填；
          // localStorage 仍同步写一份，兼容老版本的偏好。
          const loadedOverlay = (payload.proactive as { overlayHighlight?: unknown })
            .overlayHighlight;
          if (typeof loadedOverlay === "boolean") {
            setProactiveOverlay(loadedOverlay);
            writeProactiveOverlay(loadedOverlay);
          }
        }
        // Batch A：冷却秒数可能挂在顶层（`config.proactiveCooldownSecs`），
        // 也可能写在 `proactive.cooldownSecs` 里，两处都认。
        const loadedCooldown = Number(
          payload.config?.proactiveCooldownSecs ??
            (payload.proactive as { cooldownSecs?: number } | undefined)?.cooldownSecs,
        );
        if (Number.isFinite(loadedCooldown) && loadedCooldown > 0) {
          setProactiveCooldownSecs(Math.round(loadedCooldown));
        }
        // 切片 V1：重开控制台时必须把磁盘上的语音配置整份回填。以前只写了
        // `voiceDraft`（开关 / 语速 / 音量），漏掉 `voiceExtra`（参考音频、参考
        // 文本、引擎、端点、步数、语言、设备、自启动），于是空默认值把正确配置
        // 重置掉，再点试听/保存还会把 `config/pet/voice.json` 覆盖清空。
        const savedVoice = payload.voice as
          | (Partial<VoiceSettings> & Record<string, unknown>)
          | undefined;
        const savedStatus = payload.voiceStatus as
          | (VoiceStatus & Record<string, unknown>)
          | undefined;
        if (payload.voiceStatus) {
          setVoiceState(payload.voiceStatus);
        }
        if (savedVoice || savedStatus) {
          const readText = (...values: unknown[]): string => {
            for (const value of values) {
              if (typeof value === "string" && value.trim()) {
                return value;
              }
            }
            return "";
          };
          const readPositive = (...values: unknown[]): number | undefined => {
            for (const value of values) {
              if (typeof value === "boolean" || value === null || value === undefined || value === "") {
                continue;
              }
              const num = typeof value === "number" ? value : Number(value);
              if (Number.isFinite(num) && num > 0) {
                return num;
              }
            }
            return undefined;
          };
          const draft: VoiceSettings = { ...DEFAULT_VOICE, ...(savedVoice ?? {}) };
          if (typeof savedVoice?.enabled !== "boolean" && typeof savedStatus?.enabled === "boolean") {
            draft.enabled = savedStatus.enabled;
          }
          const statusRate = readPositive(savedStatus?.speed);
          if (typeof savedVoice?.rate !== "number" && statusRate !== undefined) {
            draft.rate = statusRate;
          }
          const statusVolume = readPositive(savedStatus?.volume);
          if (typeof savedVoice?.volume !== "number" && statusVolume !== undefined) {
            draft.volume = statusVolume;
          }
          setVoiceDraft(draft);

          const extraPatch: Partial<typeof VOICE_DEFAULTS> = {};
          const savedEngineId = voiceEngineId(
            readText(savedVoice?.engine, savedStatus?.engine),
          );
          if (savedEngineId) {
            extraPatch.engine = savedEngineId;
          }
          const savedRefAudio = readText(savedVoice?.refAudio, savedStatus?.referenceAudio);
          if (savedRefAudio) {
            extraPatch.refAudio = savedRefAudio;
          }
          const savedRefText = readText(savedVoice?.refText, savedStatus?.referenceText);
          if (savedRefText) {
            extraPatch.refText = savedRefText;
          }
          const savedEndpoint = readText(savedVoice?.endpoint, savedStatus?.serverUrl);
          if (savedEndpoint) {
            extraPatch.endpoint = savedEndpoint;
          }
          const savedSteps = readPositive(savedVoice?.steps, savedStatus?.sampleSteps);
          if (savedSteps !== undefined) {
            extraPatch.steps = savedSteps;
          }
          const savedLanguage = readText(savedVoice?.language, savedStatus?.textLang);
          if (savedLanguage) {
            extraPatch.language = savedLanguage;
          }
          const savedDevice = readText(savedVoice?.device, savedStatus?.device);
          if (savedDevice) {
            extraPatch.device = savedDevice;
          }
          const savedAutoStart =
            typeof savedVoice?.autostart === "boolean"
              ? savedVoice.autostart
              : typeof savedVoice?.autoStart === "boolean"
                ? savedVoice.autoStart
                : typeof savedStatus?.autoStart === "boolean"
                  ? savedStatus.autoStart
                  : undefined;
          if (savedAutoStart !== undefined) {
            extraPatch.autostart = savedAutoStart;
          }
          const savedTypingSpeed = readPositive(savedVoice?.typingSpeed);
          if (savedTypingSpeed !== undefined) {
            extraPatch.typingSpeed = savedTypingSpeed;
          }
          if (Object.keys(extraPatch).length > 0) {
            setVoiceExtra((current) => ({ ...current, ...extraPatch }));
          }
        }
        if (payload.persona) {
          setPersonaId(payload.persona.activePetPersonaId ?? "");
          if (typeof payload.persona.startupHotkeyResume === "boolean") {
            setResume(payload.persona.startupHotkeyResume);
          }
        }
      } catch (error) {
        if (!cancelled) {
          reportFailure("读取桌宠状态", error);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
    // Mount-only: the daemon is the initial source of truth for this window.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [daemon]);

  /**
   * 切片 1：桌宠全量快照落盘（防抖 300ms）。
   *
   * 变换滑块 / 参数 / 热键 / 动作这些增量改动以前只推显示窗、不落盘，隐藏桌宠再
   * 重新显示就丢回默认值。这里把连续改动攒成一份补丁，300ms 后一次性
   * `POST /api/pet/config`；收到隐藏事件时立即补一枪。
   */
  const snapshotTimer = useRef<number | null>(null);
  const pendingSnapshot = useRef<Record<string, unknown>>({});
  const flushPetSnapshot = () => {
    if (snapshotTimer.current !== null) {
      window.clearTimeout(snapshotTimer.current);
      snapshotTimer.current = null;
    }
    const patch = pendingSnapshot.current;
    pendingSnapshot.current = {};
    if (!daemon || Object.keys(patch).length === 0) {
      return;
    }
    petPost<{ ok?: boolean }>("/api/pet/config", patch).catch(() => undefined);
  };
  const queuePetSnapshot = (patch: Record<string, unknown>, immediate = false) => {
    const previous = pendingSnapshot.current;
    const nextPatch: Record<string, unknown> = { ...previous, ...patch };
    // `params` 是逐项累加的字典：直接展开会把先前的项冲掉。
    if (
      previous.params &&
      patch.params &&
      typeof previous.params === "object" &&
      typeof patch.params === "object"
    ) {
      nextPatch.params = {
        ...(previous.params as Record<string, unknown>),
        ...(patch.params as Record<string, unknown>),
      };
    }
    pendingSnapshot.current = nextPatch;
    if (snapshotTimer.current !== null) {
      window.clearTimeout(snapshotTimer.current);
      snapshotTimer.current = null;
    }
    if (immediate) {
      flushPetSnapshot();
      return;
    }
    snapshotTimer.current = window.setTimeout(() => {
      snapshotTimer.current = null;
      flushPetSnapshot();
    }, 300);
  };
  // 切片 1：切页签 / 关窗卸掉组件前，把还没等到的快照补发出去。
  useEffect(() => () => flushPetSnapshot(), []);

  const updateConfig = (patch: PetConfigState) => {
    const next = { ...localConfig, ...patch };
    setLocalConfig(next);
    onConfigChange?.(patch);
    const isLook = hasOwn(patch, "model") || hasOwn(patch, "image");
    // Live transforms (scale / rotation / offsets) go straight to the display
    // window as an incremental update; only a look or an explicit flag change
    // is persisted and may reload the model.
    if (!isLook && !("clickThrough" in patch) && !("visible" in patch) && !("topmost" in patch)) {
      const bridge = petBridge();
      const incremental = bridge?.applyPetIncremental?.({
        kind: "setTransform",
        payload: {
          scale: next.scale,
          rotation: next.rotation,
          offsetX: next.offsetX,
          offsetY: next.offsetY,
        },
      });
      // 切片 1：变换改动也防抖落盘，隐藏 / 重启后不丢回默认值。
      queuePetSnapshot({
        scale: next.scale,
        rotation: next.rotation,
        offsetX: next.offsetX,
        offsetY: next.offsetY,
      });
      if (incremental) {
        incremental.catch(() => undefined);
        return;
      }
      syncPetWindow(next);
      return;
    }
    if (isLook && !daemon) {
      syncPetWindow(next);
      return;
    }
    saveConfig(patch, "已保存模型设置");
  };

  const openPicker = (kind: PickerKind) => {
    // A host-supplied callback still wins; the built-in picker is the fallback.
    if (kind === "model" && onPickModel) {
      onPickModel();
      return;
    }
    if (kind === "image" && onPickImage) {
      onPickImage();
      return;
    }
    setPicker(kind);
  };

  const applyPicked = (path: string) => {
    const kind = picker;
    setPicker(null);
    if (!kind || !path) {
      return;
    }
    setLastDir(path.replace(/[\\/][^\\/]*$/, ""));
    if (kind === "voice") {
      voiceRefAudioEdited.current = true;
      setVoiceExtra((current) => ({ ...current, refAudio: path }));
      return;
    }
    if (kind === "voice-zip") {
      if (!daemon) return;
      importVoiceZip(path);
      return;
    }
    updateConfig(kind === "model" ? { model: path } : { image: path });
  };

  const commitProactive = (enabled: boolean) => {
    const next = { ...proactiveDraft, enabled };
    setProactiveDraft(next);
    onProactiveChange?.(next);
    if (!daemon) {
      flash(enabled ? "已开启主动搭话" : "已关闭主动搭话");
      return;
    }
    // 切片 1：用回包的 `live` 立刻对齐倒计时，不等下一轮轮询。
    petPost<{ live?: unknown }>("/api/pet/proactive", next)
      .then((payload) => {
        if (mounted.current) {
          applyProactiveLive(payload?.live);
          flash(enabled ? "已开启主动搭话" : "已关闭主动搭话");
        }
      })
      .catch((error: Error) => reportFailure("保存主动反应", error));
  };

  /**
   * 切片 1：切频次 —— 先落 canonical 配置（v1 语义），同时把 `cooldownSecs` 写进
   * `proactive` 段（daemon 重启时的启动回灌才拿得到这一档），并用回包的 `live`
   * 立刻对齐倒计时。
   */
  const commitProactiveCooldown = (secs: number, label: string) => {
    setProactiveCooldownSecs(secs);
    saveConfig({ proactiveCooldownSecs: secs }, label);
    if (!daemon) {
      return;
    }
    petPost<{ live?: unknown }>("/api/pet/proactive", { cooldownSecs: secs })
      .then((payload) => {
        if (mounted.current) {
          applyProactiveLive(payload?.live);
        }
      })
      .catch((error: Error) => reportFailure("切换主动搭话频次", error));
  };

  const commitProactiveOverlay = (next: boolean) => {
    setProactiveOverlay(next);
    writeProactiveOverlay(next);
    flash(next ? "已开启覆层圈选提示" : "已关闭覆层圈选提示");
    if (daemon) {
      // 切片 1：覆层圈选是主动反应的一部分 —— 同步进 `proactive.overlayHighlight` 落盘。
      void petPost("/api/pet/proactive", { overlayHighlight: next }).catch(() => undefined);
    }
  };

  /**
   * Batch 21: 桌宠思考力度上限（`off` / `low` / `medium`）。
   *
   * 只改桌宠那一槽的思考力度 —— 落 `petThinkingEffort` 进 pet 配置，
   * 主聊天的模型配置一个字节都不动（后端在 `/api/agent/pet/resume` 那一轮
   * 按轮覆盖 `thinking`）。
   */
  const commitPetEffort = (next: PetThinkingEffort) => {
    setPetEffort(next);
    saveConfig({ petThinkingEffort: next }, `桌宠思考力度已设为「${effortLabel(next)}」`);
  };

  /**
   * 切片 1：「测试主动反应」里的覆层圈选演示 —— 一圈 2.2s 自动隐去的柔和框选，
   * 两次触发之间什么都不留，空闲 GPU 仍是 0%。被隐私黑名单拦下时如实报出来。
   */
  const demoProactiveOverlay = (bridge: PetBridge | undefined) => {
    const show = bridge?.showCollabHighlight;
    if (typeof show !== "function") {
      flash("当前窗口不支持覆层圈选", true);
      return;
    }
    void show
      .call(bridge, {
        rect: PROACTIVE_OVERLAY_DEMO_RECT,
        label: "桌宠正在看你",
        durationMs: PROACTIVE_OVERLAY_DEMO_MS,
      })
      .then((shown) => {
        if (!mounted.current) {
          return;
        }
        const ok = shown === true;
        // A refused request is a privacy blacklist hit, never a silent no-op.
        flash(
          ok ? "已触发一次主动反应（气泡 + 覆层圈选）" : "已拦下：该窗口受隐私保护",
          !ok,
        );
      })
      .catch((error: Error) => reportFailure("触发覆层圈选", error));
  };

  /**
   * Batch 21: 端到端测一遍主动搭话 —— 后端产出一条 `test` 事件（绕开冷却），
   * 控制台拿到事件正文就直接 `dispatchPetMessage({ type: "say" })` 投到气泡。
   * 切片 1：开了覆层圈选就顺带演示一圈，整条链路一颗按钮测完。
   */
  const testProactive = () => {
    if (proactiveTestBusy) {
      return;
    }
    setProactiveTestBusy(true);
    petPost<{ ok?: boolean; event?: { message?: string } }>("/api/pet/proactive/test", {})
      .then((payload) => {
        if (!mounted.current) {
          return;
        }
        const message = payload?.event?.message ?? "";
        if (!message) {
          flash("主动搭话没有返回消息", true);
          return;
        }
        setProactiveLast(message);
        const bridge = petBridge();
        const dispatched = bridge?.dispatchPetMessage?.({ type: "say", text: message });
        if (dispatched) {
          dispatched.catch(() => undefined);
        }
        // 切片 1：一次点击测完整条链路 —— 开了覆层圈选就同步演示圈选（不再另开一颗按钮）。
        if (proactiveOverlay) {
          demoProactiveOverlay(bridge);
        } else {
          flash("已触发一次主动搭话");
        }
        syncProactiveLive();
      })
      .catch((error: Error) => reportFailure("测试主动搭话", error))
      .finally(() => {
        if (mounted.current) {
          setProactiveTestBusy(false);
        }
      });
  };

  useEffect(() => {
    const unsubscribe = petBridge()?.onCollabEmergencyStop?.((reason) => {
      if (mounted.current) {
        setOverlayStop(reason === "escape" ? "已急停覆层（Esc）" : "已急停覆层");
      }
    });
    return () => {
      unsubscribe?.();
    };
  }, []);

  // Batch 20 — 「显示桌宠」必须反映真实显示窗状态：从托盘 / 显示窗右键菜单隐藏后
  // 主进程会推一次 `window:visibility`，这里立刻把 `config.visible` 对上。
  useEffect(() => {
    const unsubscribe = petBridge()?.onWindowVisibility?.((payload) => {
      if (!mounted.current || payload?.kind !== "pet") {
        return;
      }
      const visible = payload.visible !== false;
      setLocalConfig((current) =>
        current.visible === visible ? current : { ...current, visible },
      );
    });
    return () => {
      unsubscribe?.();
    };
  }, []);

  // Pet V5：三端状态单一真源。主进程广播（显隐 / 位置尺寸 / 变换 / 循环动作）到达
  // 即校准本窗口；挂载与获焦时再主动拉一次实时状态，避免滑块停在旧值。
  useEffect(() => {
    const bridge = petBridge();
    const applyLive = (payload: PetLiveStatePayload | null) => {
      if (!payload || !mounted.current) {
        return;
      }
      const patch: PetConfigState = { visible: payload.visible !== false };
      if (typeof payload.clickThrough === "boolean") {
        patch.clickThrough = payload.clickThrough;
      }
      for (const key of ["scale", "rotation", "offsetX", "offsetY"] as const) {
        const value = payload[key];
        if (typeof value === "number" && Number.isFinite(value)) {
          patch[key] = value;
        }
      }
      setLocalConfig((current) => ({ ...current, ...patch }));
      // 切片 1：收到隐藏事件立刻把现场快照（变换 + 循环动作 + 已攒的补丁）补落盘。
      if (payload.visible === false) {
        const snapshot: Record<string, unknown> = {};
        for (const key of ["scale", "rotation", "offsetX", "offsetY"] as const) {
          const value = payload[key];
          if (typeof value === "number" && Number.isFinite(value)) {
            snapshot[key] = value;
          }
        }
        if (typeof payload.activeLoopMotionId === "string") {
          snapshot.activeLoopMotionId = payload.activeLoopMotionId;
        }
        if (typeof payload.activeLoopChainId === "string") {
          snapshot.activeLoopChainId = payload.activeLoopChainId;
        }
        queuePetSnapshot(snapshot, true);
      }
    };
    const syncNow = () => {
      const pending = bridge?.getPetLiveState?.();
      if (pending) {
        pending.then((state) => applyLive(state ?? null)).catch(() => undefined);
      }
    };
    const unsubscribe = bridge?.onPetStateSync?.(applyLive);
    syncNow();
    window.addEventListener("focus", syncNow);
    return () => {
      unsubscribe?.();
      window.removeEventListener("focus", syncNow);
    };
  }, []);

  // 切片 1：真倒计时。「主动」页签打开且 daemon 在线时，本地每秒自减一格
  // （不依赖网络），每 10s 向 `/api/pet/proactive/events` 校一次时 —— 既不会卡住，
  // 也不会出现大于当前档位的异常跳变。停用（`enabled === false`）时不再自减。
  useEffect(() => {
    if (!daemon || tab !== "proactive") {
      return;
    }
    syncProactiveLive();
    const ticker = window.setInterval(() => {
      setProactiveLive((current) =>
        current && current.enabled !== false && current.nextTriggerInSecs !== null
          ? { ...current, nextTriggerInSecs: Math.max(0, current.nextTriggerInSecs - 1) }
          : current,
      );
    }, 1000);
    const resync = window.setInterval(syncProactiveLive, 10000);
    return () => {
      window.clearInterval(ticker);
      window.clearInterval(resync);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [daemon, tab]);

  const commitVoice = () => {
    onVoiceChange?.(voiceDraft);
    if (!daemon) {
      flash("已保存语音设置");
      return;
    }
    petPost("/api/pet/voice", { ...voiceDraft, ...voiceExtraPayload() })
      .then(() => {
        if (mounted.current) {
          flash("已保存语音设置");
        }
      })
      .catch((error: Error) => reportFailure("保存语音设置", error));
  };

  /**
   * 切片 V1：空字符串的 `refAudio` 不能下发给后端——`voice_config_patch` 会把它
   * 当成有效值写进 `config/pet/voice.json`，把磁盘上已保存的参考音频清空。
   * 挂载已完整回填，只有非空（已保存或用户显式填写）时才下发该字段。
   */
  const voiceExtraPayload = () => {
    const payload: Record<string, unknown> = { ...voiceExtra };
    if (!String(voiceExtra.refAudio ?? "").trim() && !voiceRefAudioEdited.current) {
      delete payload.refAudio;
    }
    return payload;
  };

  const voiceService = (action: "start" | "stop" | "preview") => {
    if (!daemon) {
      const texts = { start: "已请求启动服务", stop: "已停止服务", preview: "正在试听" };
      flash(texts[action]);
      return;
    }
    petPost<{
      status?: VoiceStatus;
      message?: string;
      speak?: { ok?: boolean; error?: string };
    }>("/api/pet/voice/service", {
      action,
      ...voiceExtraPayload(),
    })
      .then((payload) => {
        if (!mounted.current) {
          return;
        }
        if (payload?.status) {
          setVoiceState(payload.status);
        }
        // 试听是真跑一遍合成：后端 `speak.ok === false` 必须原样报错，
        // 不能再显示「正在试听语音」把失败盖过去。
        const speak = payload?.speak;
        if (action === "preview" && speak && speak.ok === false) {
          flash(speak.error || payload.message || "试听失败", true);
          return;
        }
        const texts = { start: "已启动语音服务", stop: "已停止语音服务", preview: "正在试听" };
        flash(payload?.message || texts[action]);
      })
      .catch((error: Error) => reportFailure("语音服务操作", error));
  };

  /**
   * 后台流式解压本地语音大包（gsv 目录）：`archivePath` 为空时后端自动选
   * `extensions/market/pet/gsv` 下扫到的完整 `.zip`。进度由下面的轮询回报。
   */
  const importVoiceZip = (archivePath?: string) => {
    if (!daemon) {
      return;
    }
    setVoiceImporting(true);
    setVoiceError("");
    const body = archivePath ? { archivePath } : {};
    void petPost<{ ok?: boolean; status?: VoiceStatus; error?: string }>(
      "/api/pet/voice/import-zip",
      body,
    )
      .then((res) => {
        if (!mounted.current) return;
        if (res.ok === false) {
          setVoiceImporting(false);
          setVoiceError(res.error || "解压本地压缩包失败");
          return;
        }
        if (res.status) setVoiceState(res.status);
      })
      .catch((err: Error) => {
        if (mounted.current) {
          setVoiceImporting(false);
          setVoiceError(err.message || "解压压缩包失败");
        }
      });
  };

  // 解压期间每秒读一次状态：体积进度与收尾（成功 / 失败原因）都跟后端走。
  useEffect(() => {
    if (!voiceImporting || !daemon) {
      return;
    }
    const timer = window.setInterval(() => {
      petGet<PetStateResponse>("/api/pet/status")
        .then((payload) => {
          if (!mounted.current || !payload?.voiceStatus) return;
          const next = payload.voiceStatus;
          setVoiceState(next);
          if (next.extractRunning) return;
          window.clearInterval(timer);
          setVoiceImporting(false);
          if (next.extractError) {
            setVoiceError(next.extractError);
          } else if (next.assetsReady === false) {
            setVoiceError("解压已结束，但语音运行包仍未就绪");
          } else {
            flash("已解压并导入本地语音模型包");
          }
        })
        .catch(() => undefined);
    }, 1000);
    return () => window.clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [daemon, voiceImporting]);

  // 后台解压期间（可能是别处触发，界面没有 `voiceImporting` 记录）自动轮询：
  // `/api/pet/status` 的 `extractRunning` 落回 false 就停，顺带把 `assetsReady` /
  // `archiveReady` 刷到最新，好让「一键解压安装」卡片即时收起。
  useEffect(() => {
    if (!daemon) {
      return;
    }
    if (voiceState.extractRunning !== true && !voiceImporting) {
      return;
    }
    let stopped = false;
    const timer = window.setInterval(() => {
      petGet<PetStateResponse>("/api/pet/status")
        .then((payload) => {
          if (stopped || !mounted.current || !payload?.voiceStatus) {
            return;
          }
          const next = payload.voiceStatus;
          setVoiceState(next);
          if (next.extractRunning === true) {
            return;
          }
          stopped = true;
          window.clearInterval(timer);
          if (next.assetsReady === true) {
            flash("语音运行包已解压就绪");
          }
        })
        .catch(() => undefined);
    }, 1500);
    return () => {
      stopped = true;
      window.clearInterval(timer);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [daemon, voiceState.extractRunning, voiceImporting]);

  /**
   * The `pet` plugin manifest only declares `live2dcubismcore.min.js` (Live2D
   * JS core), NOT the external GPT-SoVITS / gsv.cpp runtime or `.gguf` weights.
   * Show the real directory and source links instead of re-downloading Live2D.
   */
  const copyVoiceModelDir = () => {
    const dir =
      voiceState.modelDir ||
      voiceState.assetDir ||
      (voiceEngineId(voiceExtra.engine) === "zipvoice"
        ? "extensions/market/pet/zipvoice"
        : "extensions/market/pet/gsv");
    void navigator.clipboard?.writeText(dir).then(
      () => flash("已复制模型目录路径"),
      () => flash(dir),
    );
  };

  /** 切片 W5：保存当前人格的长期记忆（`POST /api/pet/memory`）。 */
  const savePetMemory = () => {
    if (!personaId || petMemorySaving) {
      return;
    }
    setPetMemorySaving(true);
    petPost<{ ok?: boolean; error?: string }>("/api/pet/memory", {
      personaId,
      content: petMemory,
    })
      .then((payload) => {
        if (!mounted.current) {
          return;
        }
        if (payload?.ok === false) {
          flash(payload.error || "保存长期记忆失败", true);
          return;
        }
        flash("已保存桌宠长期记忆");
      })
      .catch((error: unknown) => {
        if (mounted.current) {
          flash(error instanceof Error ? error.message : "保存长期记忆失败", true);
        }
      })
      .finally(() => {
        if (mounted.current) {
          setPetMemorySaving(false);
        }
      });
  };

  /** 切片 W5：清空当前人格的长期记忆（写入空串，不影响对话记录）。 */
  const clearPetMemory = () => {
    if (!personaId || petMemorySaving) {
      return;
    }
    setPetMemorySaving(true);
    petPost<{ ok?: boolean; error?: string }>("/api/pet/memory", { personaId, content: "" })
      .then((payload) => {
        if (!mounted.current) {
          return;
        }
        if (payload?.ok === false) {
          flash(payload.error || "清空长期记忆失败", true);
          return;
        }
        setPetMemory("");
        flash("已清空桌宠长期记忆");
      })
      .catch((error: unknown) => {
        if (mounted.current) {
          flash(error instanceof Error ? error.message : "清空长期记忆失败", true);
        }
      })
      .finally(() => {
        if (mounted.current) {
          setPetMemorySaving(false);
        }
      });
  };

  const commitPersona = (id: string) => {
    setPersonaId(id);
    onPersonaChange?.(id);
    if (!daemon) {
      return;
    }
    petPost("/api/pet/persona", { activePetPersonaId: id })
      .then(() => {
        if (mounted.current) {
          flash(id ? "已切换桌宠人格" : "已改为跟随当前 AI 人格");
        }
      })
      .catch((error: Error) => reportFailure("切换桌宠人格", error));
  };

  const commitResume = (enabled: boolean) => {
    setResume(enabled);
    onHotkeyResumeChange?.(enabled);
    if (!daemon) {
      return;
    }
    petPost("/api/pet/persona", { startupHotkeyResume: enabled })
      .then(() => {
        if (mounted.current) {
          flash(enabled ? "已启用启动时恢复热键" : "已关闭启动时恢复热键");
        }
      })
      .catch((error: Error) => reportFailure("保存热键设置", error));
  };

  const mergedPersonas = daemonPersonas.length > 0 ? daemonPersonas : personas;
  /** 切片 W5：中枢里当前选中的桌宠人格（`personaId` 为空时可能为 null）。 */
  const activePersona = mergedPersonas.find((item) => item.id === personaId) ?? null;

  /**
   * Pet V4：桌宠人格独立存储（`config/pet/personas.json`），
   * 弹窗保存 / 删除之后由这里重新拉一遍权威列表。
   */
  const reloadPetPersonas = () => {
    petGet<{ personas?: PetPersonaOption[]; store?: { personas?: PetPersonaOption[] } }>(
      "/api/pet/personas",
    )
      .then((payload) => {
        const list = Array.isArray(payload?.personas)
          ? payload.personas
          : payload?.store?.personas ?? [];
        if (mounted.current) {
          setDaemonPersonas(list);
        }
      })
      .catch(() => undefined);
  };

  // Personas / param aliases: one best-effort read per route.
  useEffect(() => {
    if (!daemon) {
      return;
    }
    let cancelled = false;
    (async () => {
      const read = async <T,>(route: string): Promise<T | null> => {
        try {
          return await petGet<T>(route);
        } catch {
          return null;
        }
      };
      const aiPersonasRes = await read<{
        store?: { personas?: PetPersonaOption[]; presets?: PetPersonaOption[] };
        personas?: { personas?: PetPersonaOption[]; presets?: PetPersonaOption[] } | PetPersonaOption[];
      }>("/api/pet/personas");
      if (!cancelled && mounted.current && aiPersonasRes) {
        const list =
          aiPersonasRes.store?.personas ??
          aiPersonasRes.store?.presets ??
          (Array.isArray(aiPersonasRes.personas)
            ? aiPersonasRes.personas
            : aiPersonasRes.personas?.personas ?? aiPersonasRes.personas?.presets) ??
          [];
        if (Array.isArray(list) && list.length > 0) {
          setDaemonPersonas(list);
        }
      }
      const aliasPayload = await read<{ aliases?: Record<string, ParamAlias> }>(
        "/api/pet/param-aliases",
      );
      if (cancelled || !mounted.current) {
        return;
      }
      if (aliasPayload?.aliases && typeof aliasPayload.aliases === "object") {
        setAliases(aliasPayload.aliases);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [daemon]);

  // Debug params follow the selected model: no model → empty list, never stale
  // default sliders; a fresh import (path or scan tick) re-reads the params.
  //
  // 切片 P2：模型刚绑定时 daemon 可能还没扫完参数表，旧逻辑只试一次就永久停在
  // 「没有匹配的参数」。现在按 200 → 600 → 1500 → 3000ms 有限次延迟重试，
  // 一旦拿回数据立刻停；主进程广播 / 手动刷新按钮也会重置这条链。
  useEffect(() => {
    if (!modelPath) {
      setParams([]);
      return;
    }
    if (!daemon) {
      setParams(FALLBACK_PARAMS.map((param) => ({ ...param, def: param.value })));
      return;
    }
    let cancelled = false;
    let timer = 0;
    const attempt = (step: number) => {
      timer = window.setTimeout(() => {
        petGet<{ params?: Array<{ id?: string; name?: string; value?: number; def?: number }> }>(
          "/api/pet/params",
        )
          .then((paramPayload) => {
            if (cancelled || !mounted.current) {
              return;
            }
            if (Array.isArray(paramPayload?.params) && paramPayload.params.length > 0) {
              setParams(
                paramPayload.params.map((param, index) => {
                  const id = param.id ?? param.name ?? `param-${index}`;
                  const value = Number(param.value ?? 0);
                  return {
                    id,
                    name: param.name ?? id,
                    value,
                    def: Number(param.def ?? value),
                  };
                }),
              );
              return;
            }
            setParams([]);
            if (step + 1 < PARAMS_RETRY_DELAYS.length) {
              attempt(step + 1);
            }
          })
          .catch(() => {
            if (cancelled || !mounted.current) {
              return;
            }
            if (step + 1 < PARAMS_RETRY_DELAYS.length) {
              attempt(step + 1);
              return;
            }
            setParams(FALLBACK_PARAMS.map((param) => ({ ...param, def: param.value })));
          });
      }, PARAMS_RETRY_DELAYS[step]);
    };
    attempt(0);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [daemon, modelPath, modelScanTick, paramsReload]);

  // 切片 P2：主进程扫完参数表后的广播（`lunac:pet-params-ready`）→ 自动重拉。
  useEffect(() => {
    const reload = () => setParamsReload((tick) => tick + 1);
    const offBridge = petBridge()?.onPetParamsReady?.(reload);
    window.addEventListener("lunac:pet-params-ready", reload);
    return () => {
      if (typeof offBridge === "function") {
        offBridge();
      }
      window.removeEventListener("lunac:pet-params-ready", reload);
    };
  }, []);

  // Hotkeys / motions rescanned whenever the model path or import tick changes.
  useEffect(() => {
    if (!daemon) {
      return;
    }
    if (!modelPath) {
      setHotkeyRows([]);
      return;
    }
    let cancelled = false;
    const timer = window.setTimeout(() => {
      petGet<{ hotkeys?: PetHotkeyEntry[] }>("/api/pet/hotkeys")
        .then((payload) => {
          if (!cancelled && mounted.current) {
            setHotkeyRows(Array.isArray(payload?.hotkeys) ? payload.hotkeys : []);
          }
        })
        .catch(() => undefined);
    }, 200);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [daemon, modelPath, modelScanTick]);

  useEffect(() => {
    if (!daemon) {
      return;
    }
    if (!modelPath) {
      setDaemonMotions([]);
      return;
    }
    let cancelled = false;
    const timer = window.setTimeout(() => {
      // Batch 27：`/api/pet/motions` 回的是 `{ ok, files: [{ path, name }] }`
      // （`pet::motion_files_json`），不是 `{ motions: [...] }`。以前只读 `motions`
      // 字段，`Array.isArray(undefined)` 恒假，动作页永远停在「还没有动作」。
      petGet<{ motions?: PetMotionEntry[]; files?: Array<{ path?: string; name?: string }> }>(
        "/api/pet/motions",
      )
        .then((payload) => {
          if (cancelled || !mounted.current) {
            return;
          }
          if (Array.isArray(payload?.motions)) {
            setDaemonMotions(payload.motions);
            return;
          }
          if (Array.isArray(payload?.files)) {
            setDaemonMotions(
              payload.files
                .map((file) => ({
                  id: file.path ?? file.name ?? "",
                  name: file.name ?? file.path ?? "",
                }))
                .filter((entry) => entry.id.length > 0),
            );
          }
        })
        .catch(() => undefined);
    }, 200);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [daemon, modelPath, modelScanTick]);

  useEffect(() => {
    if (!daemon) {
      return;
    }
    let cancelled = false;
    petGet<{ chains?: PetChainEntry[] }>("/api/pet/chains")
      .then((payload) => {
        if (!cancelled && mounted.current && Array.isArray(payload?.chains)) {
          setDaemonChains(payload.chains);
        }
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [daemon]);

  const postParam = (row: ParamRow, value: number) => {
    setParams((current) =>
      current.map((item) => (item.id === row.id ? { ...item, value } : item)),
    );
    // 切片 1：参数改动同样进快照，隐藏 / 重启后不丢。
    queuePetSnapshot({ params: { [row.name]: value } });
    const bridge = petBridge();
    // 增量更新：只推这一个参数，不重挂模型。
    const incremental = bridge?.applyPetIncremental?.({
      kind: "setParam",
      payload: { [row.name]: value },
    });
    if (incremental) {
      incremental.catch(() => undefined);
    } else {
      bridge?.updatePetWindow?.({ params: { [row.name]: value } })?.catch(() => undefined);
    }
    if (!daemon) {
      return;
    }
    petPost("/api/pet/params", { id: row.id, name: row.name, value }).catch((error: Error) =>
      reportFailure("写入参数", error),
    );
  };

  const commitAlias = (row: ParamRow, patch: ParamAlias) => {
    const next = { ...aliases, [row.id]: { ...aliases[row.id], ...patch } };
    setAliases(next);
    setAliasEditing(null);
    if (!daemon) {
      return;
    }
    petPost("/api/pet/param-aliases", { id: row.id, ...patch }).catch(() => undefined);
  };

  const resetParam = (row: ParamRow) => {
    postParam(row, row.def);
    flash(`已恢复 ${row.name} 默认值`);
  };

  const resetAllParams = () => {
    params.forEach((row) => postParam(row, row.def));
    flash("已重置全部参数");
  };

  const persistHotkeys = (rows: PetHotkeyEntry[]) => {
    setHotkeyRows(rows);
    onHotkeysChange?.(rows);
    // 切片 1：热键表也进快照（daemon 侧会过滤派生字段，不会反过来覆盖磁盘那份）。
    queuePetSnapshot({ hotkeys: rows });
    const bridge = petBridge();
    const incremental = bridge?.applyPetIncremental?.({ kind: "updateHotkeys", payload: rows });
    if (incremental) {
      incremental.catch(() => undefined);
    }
    if (!daemon) {
      return;
    }
    petPost("/api/pet/hotkeys", { hotkeys: rows }).catch((error: Error) =>
      reportFailure("保存热键", error),
    );
  };

  const patchHotkey = (id: string, patch: Partial<PetHotkeyEntry>) => {
    persistHotkeys(hotkeyRows.map((row) => (row.id === id ? { ...row, ...patch } : row)));
  };

  const recordCombo = (id: string, event: React.KeyboardEvent<HTMLButtonElement>) => {
    if (recordingKey !== id) {
      return;
    }
    event.preventDefault();
    if (event.key === "Escape") {
      setRecordingKey(null);
      return;
    }
    const combo = comboOf(event);
    if (combo) {
      setRecordingKey(null);
      patchHotkey(id, { combo });
    }
  };

  const visibleParams = params.filter((row) => {
    if (onlyChanged && Math.abs(row.value - row.def) < 0.0001) {
      return false;
    }
    const query = paramQuery.trim().toLowerCase();
    if (!query) {
      return true;
    }
    const alias = aliases[row.id];
    return (
      row.name.toLowerCase().includes(query) ||
      (alias?.alias ?? "").toLowerCase().includes(query) ||
      (alias?.note ?? "").toLowerCase().includes(query)
    );
  });

  /**
   * Pet V4 切片 D：动作「循环」开关 —— 本地立刻翻转（UI 立刻响应），并同步
   * `daemonMotions` 里那条的 `loop` 字段。
   */
  const toggleMotionLoop = (motion: PetMotionEntry) => {
    const next = !motionLoopsOn(motion);
    setMotionLoops((current) => ({ ...current, [motion.id]: next }));
    setDaemonMotions((current) =>
      current.map((item) => (item.id === motion.id ? { ...item, loop: next } : item)),
    );
    // 正在播这条动作时，翻转循环要落盘：下次启动 / 打开桌宠据此自动续播。
    if (playingMotion === motion.id) {
      saveLoopState(next ? motion.id : null, null);
    }
    flash(`动作 ${motion.name} 循环已${next ? "开启" : "关闭"}`);
  };

  const runMotion = (motion: PetMotionEntry) => {
    if (playingMotion === motion.id) {
      setPlayingMotion(null);
      setProgress({ elapsed: 0, step: 0 });
      // 停止播放 ⇒ 清空 `pet-state.json` 里记着的循环动作 ID。
      saveLoopState(null, null);
      flash(`已停止动作 ${motion.name}`);
      return;
    }
    setPlayingMotion(motion.id);
    setProgress({ elapsed: 0, step: 0 });
    // 开循环才持久化 ID；播一次性的动作要把上一次的循环标记清掉。
    saveLoopState(motionLoopsOn(motion) ? motion.id : null, null);
    onRunMotion?.(motion.id);
    // B-PET-2: the console has no Live2D handle — tell the live display window
    // to play it (id falls back to the display name for daemon-sourced rows).
    petBridge()
      ?.dispatchPetMessage?.({ type: "play-motion", id: motion.id || motion.name })
      ?.catch(() => undefined);
    if (!daemon) {
      flash(`已播放动作 ${motion.name}`);
      return;
    }
    petPost("/api/pet/config", { motion: motion.id }).catch((error: Error) =>
      reportFailure("播放动作", error),
    );
  };

  // Batch 31：循环开关 —— 本地状态立刻翻转（UI 立刻响应），再把整张链表的
  // `loop` 字段落盘到 `/api/pet/chains`（daemon 写回 `lunac.pet.json` 的 `chains`）。
  const toggleChainLoop = (chain: PetChainEntry) => {
    const next = !chainLoopsOn(chain);
    setChainLoops((current) => ({ ...current, [chain.id]: next }));
    const nextChains = chainList.map((item) =>
      item.id === chain.id ? { ...item, loop: next } : { ...item, loop: Boolean(item.loop) },
    );
    setDaemonChains(nextChains);
    // Pet V4 切片 D：正在播这条链时，循环开关的翻转要落盘（下次启动自动续播）。
    if (playingChain === chain.id) {
      saveLoopState(null, next ? chain.id : null);
    }
    if (!daemon) {
      flash(`动作链 ${chain.name} 循环已${next ? "开启" : "关闭"}`);
      return;
    }
    petPost<{ ok?: boolean; error?: string }>("/api/pet/chains", { chains: nextChains })
      .then((answer) => {
        // daemon 在「模型为空或不存在」时也是 200 + `ok: false`，不能当成功。
        if (answer?.ok === false) {
          throw new Error(answer.error ?? "保存动作链失败");
        }
        flash(`动作链 ${chain.name} 循环已${next ? "开启" : "关闭"}`);
      })
      .catch((error: Error) => {
        setChainLoops((current) => {
          const reverted = { ...current };
          delete reverted[chain.id];
          return reverted;
        });
        setDaemonChains(chainList);
        // 落盘失败 ⇒ 把「循环播放中」的标记一起撤掉，别让下次启动去续播一条没存的链。
        if (playingChain === chain.id) {
          saveLoopState(null, null);
        }
        reportFailure("切换动作链循环", error);
      });
  };

  const runChain = (chain: PetChainEntry) => {
    if (playingChain === chain.id) {
      setPlayingChain(null);
      setProgress({ elapsed: 0, step: 0 });
      // 停止也要通知桌宠窗，否则显示窗那侧的链定时器还在跑下一步。
      petBridge()?.dispatchPetMessage?.({ type: "chains-stop" })?.catch(() => undefined);
      // 停止播放 ⇒ 清空 `pet-state.json` 里记着的循环动作链 ID。
      saveLoopState(null, null);
      flash(`已停止动作链 ${chain.name}`);
      return;
    }
    setPlayingChain(chain.id);
    setProgress({ elapsed: 0, step: 0 });
    // 开循环才持久化 ID；播一次性的链要把上一次的循环标记清掉。
    saveLoopState(null, chainLoopsOn(chain) ? chain.id : null);
    onRunChain?.(chain.id);
    petBridge()
      ?.dispatchPetMessage?.({ type: "play-chain", id: chain.id || chain.name })
      ?.catch(() => undefined);
    if (!daemon) {
      flash(`已播放动作链 ${chain.name}`);
      return;
    }
    petPost("/api/pet/config", { chain: chain.id }).catch((error: Error) =>
      reportFailure("播放动作链", error),
    );
  };

  // Playback tick: drives both progress bars while something is running.
  useEffect(() => {
    if (!windowActive || (!playingMotion && !playingChain)) {
      return;
    }
    const total = playingMotion ? (activeMotion?.duration ?? 4) : activeChainTotal;
    // 动作链：每步按真实时长累加定位步骤（1-based），不再把总时长硬编码 4 秒。
    const cumulative: number[] = [];
    let acc = 0;
    for (const duration of activeChainDurations) {
      acc += duration;
      cumulative.push(acc);
    }
    const stepCount = activeChainDurations.length;
    const chainIsLooping = playingChain
      ? (chainLoops[playingChain] ?? Boolean(activeChain?.loop))
      : false;
    let elapsed = 0;
    const timer = window.setInterval(() => {
      elapsed += 0.2;
      if (playingMotion) {
        if (total > 0 && elapsed >= total) {
          elapsed = 0;
        }
        setProgress({ elapsed, step: 0 });
        return;
      }
      if (total > 0 && elapsed >= total) {
        elapsed = 0;
        if (!chainIsLooping) {
          // 播完（未开循环）：停掉并复位，而不是把 elapsed 永远卡在 4 秒外。
          window.clearInterval(timer);
          setProgress({ elapsed: 0, step: 0 });
          setPlayingChain(null);
          return;
        }
        setProgress({ elapsed: 0, step: 1 });
        return;
      }
      let step = stepCount;
      for (let i = 0; i < cumulative.length; i += 1) {
        if (elapsed < cumulative[i]) {
          step = i + 1;
          break;
        }
      }
      setProgress({ elapsed, step });
    }, 200);
    return () => window.clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [
    windowActive,
    playingMotion,
    playingChain,
    activeMotion?.duration,
    activeChainTotal,
    activeChainDurationKey,
    chainLoops,
    activeChain?.loop,
  ]);

  // The engine pack is installing while the daemon reports an active `pet` job;
  // until then the card offers the one-click install button.
  const engineInstalling =
    live.progress?.active === true &&
    live.progress.id === PET_ENGINE_PLUGIN_ID &&
    live.progress.kind !== "deps";
  const voiceRunning = voiceState.serverReady === true;
  const voiceReady = voiceRunning && voiceState.canSpeak === true;
  /** 当前选中的引擎 id（`zipvoice` 走无头 CLI：没有常驻服务，也没有「启动/停止」）。 */
  const voiceEngine = voiceEngineId(voiceExtra.engine);
  const voiceZipvoice = voiceEngine === "zipvoice";
  /** ZipVoice 的资产目录（后端没回状态时的兜底路径）。 */
  const voiceAssetDir =
    voiceState.modelDir ||
    voiceState.assetDir ||
    (voiceZipvoice ? "extensions/market/pet/zipvoice" : "extensions/market/pet/gsv");
  // 本地已有完整 `.zip` 但还没解压：卡片改说「一键解压安装」。
  const voiceArchivePath = (voiceState.archivePath ?? "").trim();
  const voiceArchiveReady =
    voiceState.archiveReady === true && voiceState.assetsReady === false && voiceArchivePath.length > 0;
  const voiceExtracting = voiceImporting || voiceState.extractRunning === true;
  // 只在语音包自己的依赖任务活跃（`kind = "deps"`）时挂进度快照：引擎包的
  // 安装共用同一个 `pet` id，不能抢这只环。
  const voiceProgress =
    live.progress?.active === true &&
    live.progress.id === PET_ENGINE_PLUGIN_ID &&
    live.progress.kind === "deps"
      ? live.progress
      : null;
  const engineCard =
    daemon && engineReady === false ? (
      <section className="lunac-dependency-card" aria-label="Live2D 引擎安装">
        <div className="lunac-dependency-card__meta">
          <div className="lunac-dependency-card__title">Live2D 渲染引擎未就绪</div>
          <div className="lunac-dependency-card__desc">
            桌宠需要 Live2D Cubism Core 才能渲染模型；一键装完就能回到控制台。
          </div>
          {engineNotice ? (
            <div className="lunac-dependency-card__note" role="alert">
              {engineNotice}
            </div>
          ) : null}
        </div>
        <span className="lunac-settings-pane__spacer" />
        {engineInstalling && live.progress ? (
          <MarketDownloadRing
            label="Live2D 引擎"
            downloaded={live.progress.downloaded}
            total={live.progress.total}
            paused={live.progress.paused}
            speed={live.speed}
            onPauseChange={(next) => void live.setPaused(next)}
            onCancel={() => void live.cancel()}
          />
        ) : (
          <button type="button" className="lunac-pet-btn" onClick={() => installEngine()}>
            一键安装
          </button>
        )}
      </section>
    ) : null;

  /**
   * 切片 S3：专注模式关掉后后端快照里可能还残留上一次的 `blockedReason: "dnd"`，
   * 本地先把这种情况当成「没被挡住」，不再误显示「专注勿扰中」。
   */
  const liveBlockedReason =
    !proactiveDnd && proactiveLive?.blockedReason === "dnd"
      ? null
      : (proactiveLive?.blockedReason ?? null);

  return (
    <section className="lunac-pet-console" aria-label="桌宠控制台">
      <WindowHeader
        title="桌宠控制台"
        pinned={pinned}
        onTogglePin={onTogglePin}
        onMinimize={onMinimize}
        onClose={onClose}
      />
      <div className="lunac-pet-download-bar">
        <FloatingDownloadCenter variant="inline" />
      </div>
      <TopTransformPanel
        config={localConfig}
        onChange={updateConfig}
        onImport={() => openPicker("model")}
      />
      {engineCard}
      <nav className="lunac-pet-tabs" aria-label="桌宠控制台分类">
        {PET_CONSOLE_TABS.map((item) => (
          <button
            key={item.id}
            type="button"
            className="lunac-pet-tabs__item"
            role="tab"
            data-active={tab === item.id ? "true" : "false"}
            aria-selected={tab === item.id ? "true" : "false"}
            aria-current={tab === item.id ? "page" : undefined}
            onClick={() => setTab(item.id)}
          >
            {item.label}
          </button>
        ))}
      </nav>
      <div className="lunac-pet-content" data-tab={tab} role="tabpanel">
        {tab === "debug" ? (
          <div className="lunac-pet-card" data-testid="param-card">
            <div className="lunac-pet-card__head">
              <h3 className="lunac-pet-card__title">
                参数（双击参数名恢复默认；点铅笔写别名 / 说明）
              </h3>
            </div>
            {hasModel ? (
              <>
            <div className="lunac-pet-toolbar">
              <input
                className="lunac-pet-input lunac-pet-input--search"
                placeholder="筛选参数名 / 别名…"
                aria-label="筛选参数"
                value={paramQuery}
                onChange={(event) => setParamQuery(event.target.value)}
              />
              <button
                type="button"
                className="lunac-pet-icon-btn"
                aria-label="重新读取参数"
                title="重新读取参数"
                data-testid="params-refresh"
                onClick={() => setParamsReload((tick) => tick + 1)}
              >
                <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
                  <path
                    d="M13.2 8a5.2 5.2 0 1 1-1.7-3.8"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="1.3"
                    strokeLinecap="round"
                  />
                  <path
                    d="M13.2 2.6v2.9h-2.9"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="1.3"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                  />
                </svg>
              </button>
              <button
                type="button"
                className="lunac-pet-pill"
                role="switch"
                aria-checked={onlyChanged}
                aria-label="仅已修改"
                data-active={onlyChanged ? "true" : "false"}
                onClick={() => setOnlyChanged((on) => !on)}
              >
                <span className="lunac-pet-pill__dot" aria-hidden="true" />
                <span>仅已修改</span>
              </button>
              <button type="button" className="lunac-pet-btn" onClick={resetAllParams}>
                重置全部
              </button>
            </div>
            <div className="lunac-pet-rows">
              {visibleParams.length === 0 ? (
                <div className="lunac-pet-empty">没有匹配的参数</div>
              ) : (
                visibleParams.map((row) => {
                  const alias = aliases[row.id];
                  return (
                    <div key={row.id} className="lunac-pet-rows">
                      <div className="lunac-pet-row">
                        <button
                          type="button"
                          className="lunac-pet-icon-btn"
                          aria-label={`编辑别名 ${row.name}`}
                          title="写别名 / 说明"
                          onClick={() =>
                            setAliasEditing((current) => (current === row.id ? null : row.id))
                          }
                        >
                          <PencilIcon />
                        </button>
                        <span
                          className="lunac-pet-row__name"
                          title={`${row.name} · 双击恢复默认`}
                          onDoubleClick={() => resetParam(row)}
                        >
                          {alias?.alias ? `${alias.alias}（${row.name}）` : row.name}
                        </span>
                        <input
                          className="lunac-pet-range"
                          type="range"
                          aria-label={`${row.name}滑杆`}
                          min={-30}
                          max={30}
                          step={0.1}
                          value={row.value}
                          style={{
                            ["--lunac-pet-fill" as string]: fillPercent(row.value, -30, 30),
                          }}
                          onChange={(event) => postParam(row, Number(event.target.value))}
                        />
                        <input
                          className="lunac-pet-input lunac-pet-input--num"
                          type="number"
                          aria-label={`${row.name}值`}
                          step={0.1}
                          value={row.value.toFixed(2)}
                          onChange={(event) => {
                            const next = Number(event.target.value);
                            if (Number.isFinite(next)) {
                              postParam(row, next);
                            }
                          }}
                        />
                      </div>
                      {aliasEditing === row.id ? (
                        <div className="lunac-pet-alias-editor">
                          <input
                            className="lunac-pet-input"
                            aria-label={`别名 ${row.name}`}
                            placeholder="别名，例如 微笑"
                            defaultValue={alias?.alias ?? ""}
                            onChange={(event) =>
                              setAliases((current) => ({
                                ...current,
                                [row.id]: { ...current[row.id], alias: event.target.value },
                              }))
                            }
                          />
                          <input
                            className="lunac-pet-input"
                            aria-label={`说明 ${row.name}`}
                            placeholder="说明"
                            defaultValue={alias?.note ?? ""}
                            onChange={(event) =>
                              setAliases((current) => ({
                                ...current,
                                [row.id]: { ...current[row.id], note: event.target.value },
                              }))
                            }
                          />
                          <button
                            type="button"
                            className="lunac-pet-btn lunac-pet-btn--primary"
                            onClick={() => commitAlias(row, aliases[row.id] ?? {})}
                          >
                            保存
                          </button>
                        </div>
                      ) : null}
                    </div>
                  );
                })
              )}
            </div>
              </>
            ) : (
              <div className="lunac-pet-empty">未选择模型</div>
            )}
          </div>
        ) : null}
        {tab === "hotkey" ? (
          <Card title="热键（点快捷键录制，Esc 取消）">
            <div className="lunac-pet-toolbar">
              <button
                type="button"
                className="lunac-pet-btn lunac-pet-btn--primary"
                onClick={() =>
                  persistHotkeys([
                    ...hotkeyRows,
                    {
                      id: `hk-${hotkeyRows.length + 1}-${Date.now()}`,
                      label: `热键 ${hotkeyRows.length + 1}`,
                      combo: "",
                      action: "motion",
                      enabled: true,
                    },
                  ])
                }
              >
                <PlusIcon />
                新增热键
              </button>
              <button
                type="button"
                className="lunac-pet-btn"
                onClick={() =>
                  persistHotkeys(hotkeyRows.map((row) => ({ ...row, enabled: false })))
                }
              >
                全部关闭
              </button>
              <ToggleSwitch on={resume} label="开机自动恢复热键状态" onChange={commitResume} />
              <span className="lunac-pet-note lunac-pet-note--inline">
                改完即时保存（lunac.pet.json）。
              </span>
            </div>
            <div className="lunac-pet-rows">
              {hotkeyRows.length === 0 ? (
                <div className="lunac-pet-empty">还没有热键</div>
              ) : (
                hotkeyRows.map((row) => (
                  <div key={row.id} className="lunac-pet-row">
                    <input
                      className="lunac-pet-input lunac-pet-input--name"
                      aria-label={`热键名称 ${row.label}`}
                      value={row.label}
                      onChange={(event) => patchHotkey(row.id, { label: event.target.value })}
                    />
                    <Dropdown
                      label={
                        HOTKEY_ACTIONS.find((action) => action.id === (row.action ?? "motion"))
                          ?.label ?? "动作"
                      }
                      ariaLabel={`动作类型 ${row.label}`}
                      value={row.action ?? "motion"}
                      options={HOTKEY_ACTIONS}
                      open={openActionFor === row.id}
                      onToggle={() =>
                        setOpenActionFor((current) => (current === row.id ? null : row.id))
                      }
                      onPick={(id) => {
                        setOpenActionFor(null);
                        patchHotkey(row.id, { action: id });
                      }}
                    />
                    <button
                      type="button"
                      className="lunac-pet-key"
                      aria-label={`录制快捷键 ${row.label}`}
                      data-recording={recordingKey === row.id ? "true" : "false"}
                      onClick={() => setRecordingKey(row.id)}
                      onKeyDown={(event) => recordCombo(row.id, event)}
                    >
                      {recordingKey === row.id ? "按下按键…" : row.combo || "未选用"}
                    </button>
                    <ToggleSwitch
                      on={row.enabled !== false}
                      label={`启用 ${row.label}`}
                      onChange={(next) => patchHotkey(row.id, { enabled: next })}
                    />
                    <button
                      type="button"
                      className="lunac-pet-icon-btn lunac-pet-icon-btn--danger"
                      aria-label="删除热键"
                      title="删除热键"
                      onClick={() =>
                        persistHotkeys(hotkeyRows.filter((item) => item.id !== row.id))
                      }
                    >
                      <TrashIcon />
                    </button>
                  </div>
                ))
              )}
            </div>
            <div className="lunac-pet-note">
              动作类型共 8 种；文件夹里的 *.vtube.json 会在导入模型时自动带进来。
            </div>
          </Card>
        ) : null}
        {tab === "motion" ? (
          <>
            <Card title="动作（点行内的播放 / 循环 / 编辑图标操作）">
              <div className="lunac-pet-toolbar">
                <button type="button" className="lunac-pet-btn">
                  新建动作
                </button>
                <span className="lunac-pet-note lunac-pet-note--inline">
                  循环 / 编辑 / 停止都在每行右侧的图标里；物理参数默认就写进新动作。
                </span>
              </div>
              <div
                className="lunac-pet-progress"
                data-testid="motion-progress-bar"
                data-playing={playingMotion ? "true" : "false"}
              >
                <div className="lunac-pet-progress__head">
                  <span className="lunac-pet-progress__name">
                    {activeMotion?.name ?? "当前无播放中动作"}
                  </span>
                  <span className="lunac-pet-progress__time">
                    {clockOf(progress.elapsed)} / {clockOf(activeMotion?.duration ?? 4)}
                  </span>
                </div>
                <div className="lunac-pet-progress__track">
                  <div
                    className="lunac-pet-progress__fill"
                    data-animating={playingMotion ? "true" : "false"}
                    style={{
                      width: playingMotion
                        ? fillPercent(progress.elapsed, 0, activeMotion?.duration ?? 4)
                        : "0%",
                    }}
                  />
                </div>
              </div>
              <div className="lunac-pet-rows">
                {motionList.length === 0 ? (
                  <div className="lunac-pet-empty">还没有动作</div>
                ) : (
                  motionList.map((motion, index) => (
                    <div
                      key={motion.id}
                      className="lunac-pet-row"
                      data-playing={playingMotion === motion.id ? "true" : "false"}
                    >
                      <span className="lunac-pet-row__name">
                        {motion.name} #{index + 1}
                      </span>
                      <div className="lunac-pet-row__actions">
                        <button
                          type="button"
                          className="lunac-pet-icon-btn"
                          aria-label={`播放 ${motion.name}`}
                          data-active={playingMotion === motion.id ? "true" : "false"}
                          onClick={() => runMotion(motion)}
                        >
                          {playingMotion === motion.id ? <StopIcon /> : <PlayIcon />}
                        </button>
                        <button
                          type="button"
                          className="lunac-pet-icon-btn"
                          aria-label={`循环 ${motion.name}`}
                          aria-pressed={motionLoopsOn(motion)}
                          data-active={motionLoopsOn(motion) ? "true" : "false"}
                          onClick={() => toggleMotionLoop(motion)}
                        >
                          <LoopIcon />
                        </button>
                        <button
                          type="button"
                          className="lunac-pet-icon-btn"
                          aria-label={`编辑 ${motion.name}`}
                          onClick={() => flash(`编辑动作 ${motion.name}`)}
                        >
                          <PencilIcon />
                        </button>
                      </div>
                    </div>
                  ))
                )}
              </div>
              <div className="lunac-pet-note">
                动作来自模型目录下的 *.motion3.json；「编辑」里有参数链。
              </div>
            </Card>
            <Card title="动作链（把多个动作串起来）">
              <div className="lunac-pet-toolbar">
                <button type="button" className="lunac-pet-btn">
                  新建动作链
                </button>
                <span className="lunac-pet-note lunac-pet-note--inline">
                  每行同样只有播放 / 循环 / 编辑三个图标（再点播放就是停止）。
                </span>
              </div>
              <div
                className="lunac-pet-progress"
                data-testid="chain-progress-bar"
                data-playing={playingChain ? "true" : "false"}
              >
                <div className="lunac-pet-progress__head">
                  <span className="lunac-pet-progress__name">
                    {activeChain?.name ?? "当前无播放中动作链"}
                  </span>
                  <span className="lunac-pet-progress__step">
                    步骤 {progress.step}/{activeChain?.steps?.length ?? 0}
                  </span>
                  <span className="lunac-pet-progress__time">
                    {clockOf(progress.elapsed)} / {clockOf(activeChainTotal)}
                  </span>
                </div>
                <div className="lunac-pet-progress__track">
                  <div
                    className="lunac-pet-progress__fill"
                    data-animating={playingChain ? "true" : "false"}
                    style={{
                      width: playingChain ? fillPercent(progress.elapsed, 0, activeChainTotal) : "0%",
                    }}
                  />
                </div>
              </div>
              <div className="lunac-pet-rows">
                {chainList.length === 0 ? (
                  <div className="lunac-pet-empty">还没有动作链</div>
                ) : (
                  chainList.map((chain, index) => (
                    <div
                      key={chain.id}
                      className="lunac-pet-row"
                      data-playing={playingChain === chain.id ? "true" : "false"}
                    >
                      <span className="lunac-pet-row__name">
                        {chain.name} #{index + 1}
                      </span>
                      <div className="lunac-pet-row__actions">
                        <button
                          type="button"
                          className="lunac-pet-icon-btn"
                          aria-label={`播放 ${chain.name}`}
                          data-active={playingChain === chain.id ? "true" : "false"}
                          onClick={() => runChain(chain)}
                        >
                          {playingChain === chain.id ? <StopIcon /> : <PlayIcon />}
                        </button>
                        <button
                          type="button"
                          className="lunac-pet-icon-btn"
                          aria-label={`循环 ${chain.name}`}
                          aria-pressed={chainLoops[chain.id] ?? Boolean(chain.loop)}
                          data-active={
                            (chainLoops[chain.id] ?? Boolean(chain.loop)) ? "true" : "false"
                          }
                          onClick={() => toggleChainLoop(chain)}
                        >
                          <LoopIcon />
                        </button>
                        <button
                          type="button"
                          className="lunac-pet-icon-btn"
                          aria-label={`编辑 ${chain.name}`}
                          onClick={() => flash(`编辑动作链 ${chain.name}`)}
                        >
                          <PencilIcon />
                        </button>
                      </div>
                    </div>
                  ))
                )}
              </div>
              <div className="lunac-pet-note">
                动作链随模型文件夹一起保存（lunac.pet.json 的 chains 段）。
              </div>
            </Card>
          </>
        ) : null}
        {tab === "proactive" ? (
          <div className="lunac-pet-bento">
            <Card title="主动反应总控">
              <div className="lunac-pet-row">
                <ToggleSwitch
                  on={proactiveDraft.enabled}
                  label="开启主动搭话（即时生效）"
                  onChange={commitProactive}
                />
                <span className="lunac-pet-status" data-ready={proactiveDraft.enabled ? "true" : "false"}>
                  {!proactiveDraft.enabled
                    ? "已静默"
                    : localConfig.visible === false
                      ? "已暂停 · 桌宠未显示"
                      : (proactiveBlockedLabel(liveBlockedReason) ??
                        (proactiveLive && proactiveLive.nextTriggerInSecs !== null
                          ? proactiveLive.nextTriggerInSecs > 0
                            ? `运行中 · 下次搭话 ${formatCountdown(proactiveLive.nextTriggerInSecs)}`
                            : "运行中 · 即将触发"
                          : `运行中 · 冷却 ${proactiveCooldownSecs}s`))}
                </span>
              </div>
              <div className="lunac-pet-field">
                <span className="lunac-pet-field__label">搭话频次</span>
                <div className="lunac-pet-pills" role="group" aria-label="主动搭话频次">
                  {PET_PROACTIVE_FREQUENCIES.map((item) => (
                    <button
                      key={item.secs}
                      type="button"
                      className="lunac-pet-pill"
                      data-active={proactiveCooldownSecs === item.secs ? "true" : "false"}
                      aria-pressed={proactiveCooldownSecs === item.secs}
                      onClick={() => {
                        commitProactiveCooldown(item.secs, item.label);
                      }}
                    >
                      {item.label}
                    </button>
                  ))}
                </div>
              </div>
              <div className="lunac-pet-row">
                <ToggleSwitch
                  on={proactiveDnd}
                  label="专注模式（全屏/游戏时自动免打扰）"
                  onChange={(next) => {
                    setProactiveDnd(next);
                    flash(next ? "已开启专注模式" : "已关闭专注模式");
                    if (daemon) {
                      void petPost("/api/pet/proactive", { dnd: next }).catch(() => undefined);
                    }
                  }}
                />
              </div>
              <div className="lunac-pet-row">
                <ToggleSwitch
                  on={proactiveOverlay}
                  label="视觉反馈（触发时同步圈选屏幕焦点）"
                  onChange={commitProactiveOverlay}
                />
                <button
                  type="button"
                  className="lunac-pet-btn lunac-pet-btn--primary"
                  onClick={testProactive}
                  disabled={proactiveTestBusy}
                >
                  测试主动反应
                </button>
              </div>
              {overlayStop || proactiveLast ? (
                <div className="lunac-pet-note" role="status">
                  {proactiveLast ? `最近一次：${proactiveLast}` : overlayStop}
                </div>
              ) : proactiveLive && proactiveLive.lastFiredAt ? (
                <div className="lunac-pet-note" role="status">
                  {`最近触发：${formatClock(proactiveLive.lastFiredAt)}${
                    proactiveLive.lastReason === "heartbeat" ? " · 主动搭话" : ""
                  }`}
                </div>
              ) : (
                <div className="lunac-pet-note">
                  事件驱动 + 零空闲差分哨兵；圈选提示只在触发时短暂出现，按 Esc 急停。
                </div>
              )}
            </Card>
            <Card title="场景触发器">
              <div className="lunac-pet-scene-list">
                {PROACTIVE_SCENES.map((scene) => (
                  <div key={scene.id} className="lunac-pet-scene-row">
                    <div className="lunac-pet-scene-row__meta">
                      <span className="lunac-pet-scene-row__title">{scene.label}</span>
                      <span className="lunac-pet-scene-row__desc">{scene.desc}</span>
                    </div>
                    <ToggleSwitch
                      on={proactiveScenes[scene.id] !== false}
                      label={scene.label}
                      hideLabel
                      onChange={(next) => {
                        const nextScenes = { ...proactiveScenes, [scene.id]: next };
                        setProactiveScenes(nextScenes);
                        flash(`${scene.label}已${next ? "开启" : "关闭"}`);
                        if (daemon) {
                          void petPost("/api/pet/proactive", { scenes: nextScenes }).catch(
                            () => undefined,
                          );
                        }
                      }}
                    />
                  </div>
                ))}
              </div>
            </Card>
          </div>
        ) : null}
        {tab === "voice" ? (
          <>
            {voiceExtra.engine !== "edge-tts" && (voiceDownloading || voiceError || voiceState.assetsReady === false) ? (
              <section className="lunac-dependency-card lunac-pet-voice-dl" aria-label="语音模型下载">
                <div className="lunac-dependency-card__meta">
                  <div className="lunac-dependency-card__title">
                    {voiceZipvoice
                      ? "ZipVoice-Distill INT8 语音包（约 130 MB · 0 显存）"
                      : "GPT-SoVITS 语音运行包（约 3.16 GB）"}
                  </div>
                  <div className="lunac-dependency-card__desc">
                    {voiceExtracting
                      ? `正在后台流式解压到 ${voiceZipvoice ? "zipvoice" : "gsv"} 目录（已解压 ${formatVoiceBytes(voiceState.extractBytes)}）…`
                      : voiceError
                        ? voiceError
                        : voiceArchiveReady
                          ? `已检测到本地完整压缩包（${formatVoiceBytes(voiceState.archiveBytes)}）：${voiceState.archiveName || voiceArchivePath}，点「一键解压安装」即可完成安装`
                          : `8 线程并发下载 + 自动继承系统代理；解压目录：${voiceAssetDir}`}
                  </div>
                  <div className="lunac-pet-toolbar lunac-pet-voice-dl__actions">
                    <div className="lunac-pet-pills" role="group" aria-label="下载源">
                      <button
                        type="button"
                        className="lunac-pet-pill"
                        data-active={voiceMirror === "hf" ? "true" : "false"}
                        onClick={() => setVoiceMirror("hf")}
                      >
                        {voiceZipvoice ? "GitHub 直连" : "HuggingFace 直连"}
                      </button>
                      <button
                        type="button"
                        className="lunac-pet-pill"
                        data-active={voiceMirror === "hf-mirror" ? "true" : "false"}
                        onClick={() => setVoiceMirror("hf-mirror")}
                      >
                        {voiceZipvoice ? "加速镜像" : "HF 镜像源"}
                      </button>
                    </div>
                    <button
                      type="button"
                      className="lunac-pet-btn lunac-pet-btn--primary"
                      disabled={voiceDownloading || voiceExtracting}
                      onClick={() =>
                        voiceArchiveReady ? importVoiceZip(voiceArchivePath) : installVoiceModel()
                      }
                    >
                      {voiceExtracting
                        ? "正在解压…"
                        : voiceArchiveReady
                          ? "一键解压安装"
                          : voiceDownloading
                            ? "正在加入队列…"
                            : "8 线程高速下载"}
                    </button>
                    <button
                      type="button"
                      className="lunac-pet-btn"
                      disabled={voiceExtracting}
                      onClick={() => openPicker("voice-zip")}
                    >
                      {voiceExtracting
                        ? "正在导入…"
                        : voiceZipvoice
                          ? "导入本地包"
                          : "导入本地 .zip"}
                    </button>
                    <button type="button" className="lunac-pet-btn" onClick={copyVoiceModelDir}>
                      复制目录
                    </button>
                  </div>
                </div>
              </section>
            ) : null}
            <Card title="语音引擎与合成">
              <div className="lunac-pet-toolbar">
                <Dropdown
                  label={
                    VOICE_ENGINES.find((engine) => engine.id === voiceExtra.engine)?.label ??
                    "GPT-SoVITS（本地克隆）"
                  }
                  ariaLabel="语音引擎"
                  value={voiceExtra.engine}
                  options={VOICE_ENGINES}
                  open={engineOpen}
                  onToggle={() => setEngineOpen((open) => !open)}
                  onPick={(id) => {
                    setEngineOpen(false);
                    setVoiceExtra((prev) => ({ ...prev, engine: id }));
                    if (!daemon) {
                      return;
                    }
                    // 引擎一切换就静默落盘：`/api/pet/status` 按后端保存的引擎
                    // 返回 `assetsReady` / `archiveReady`，不同步就会一直显示「未安装」。
                    void petPost<{ ok?: boolean; status?: VoiceStatus }>("/api/pet/voice", {
                      engine: id === "gpt-sovits" ? "gpt_sovits" : id,
                    })
                      .then((payload) => {
                        if (!mounted.current) {
                          return;
                        }
                        setVoiceError("");
                        if (payload?.status) {
                          setVoiceState(payload.status);
                        }
                      })
                      .catch(() => undefined);
                  }}
                />
                <ToggleSwitch
                  on={voiceDraft.enabled}
                  label="朗读回复"
                  onChange={(next) => {
                    setVoiceDraft((prev) => ({ ...prev, enabled: next }));
                    if (!daemon) {
                      return;
                    }
                    // 立刻落盘 `pet-voice.json`：否则磁盘上停在 `enabled: false`
                    // 会让随后点「试听」被后端静默拒绝。
                    void petPost<{ ok?: boolean; status?: VoiceStatus }>(
                      "/api/pet/voice",
                      { enabled: next },
                    )
                      .then((payload) => {
                        if (mounted.current && payload?.status) {
                          setVoiceState(payload.status);
                        }
                      })
                      .catch(() => undefined);
                  }}
                />
                <span
                  className="lunac-pet-status"
                  data-ready={
                    voiceDraft.enabled && (voiceExtra.engine === "edge-tts" || voiceReady)
                      ? "true"
                      : "false"
                  }
                  title={voiceState.reasonText ?? ""}
                >
                  {!voiceDraft.enabled
                    ? "已关闭"
                    : voiceExtra.engine === "edge-tts"
                      ? "免下载就绪"
                      : voiceZipvoice
                        ? voiceState.assetsReady === true
                          ? voiceState.canSpeak === true
                            ? "已就绪"
                            : "待选音色"
                          : "未安装"
                        : voiceReady
                          ? "已就绪"
                          : voiceRunning
                            ? "已启动"
                            : "未启动"}
                </span>
                {voiceExtra.engine !== "edge-tts" && !voiceZipvoice ? (
                  <button
                    type="button"
                    className="lunac-pet-btn"
                    disabled={!voiceRunning && voiceState.assetsReady === false}
                    onClick={() => voiceService(voiceRunning ? "stop" : "start")}
                  >
                    {voiceRunning ? "停止" : "启动"}
                  </button>
                ) : null}
                <button
                  type="button"
                  className="lunac-pet-btn"
                  disabled={voiceExtra.engine !== "edge-tts" && voiceState.assetsReady === false}
                  onClick={() => voiceService("preview")}
                >
                  试听
                </button>
                {voiceExtra.engine !== "edge-tts" && !voiceZipvoice ? (
                  <ToggleSwitch
                    on={voiceExtra.autostart}
                    label="自动拉起"
                    onChange={(next) => setVoiceExtra({ ...voiceExtra, autostart: next })}
                  />
                ) : null}
              </div>
              {voiceExtra.engine !== "edge-tts" ? (
                <>
                  <div className="lunac-pet-field">
                    <span className="lunac-pet-field__label">参考音频</span>
                    <input
                      className="lunac-pet-input"
                      aria-label="参考音频"
                      placeholder="选择一个 wav"
                      value={voiceExtra.refAudio}
                      onChange={(event) => {
                        voiceRefAudioEdited.current = true;
                        setVoiceExtra({ ...voiceExtra, refAudio: event.target.value });
                      }}
                    />
                    <button
                      type="button"
                      className="lunac-pet-btn"
                      onClick={() => openPicker("voice")}
                    >
                      选择
                    </button>
                    {voiceExtra.refAudio ? (
                      <button
                        type="button"
                        className="lunac-pet-btn"
                        onClick={() => {
                          voiceRefAudioEdited.current = true;
                          setVoiceExtra({ ...voiceExtra, refAudio: "" });
                        }}
                      >
                        清空
                      </button>
                    ) : null}
                  </div>
                  <div className="lunac-pet-field">
                    <span className="lunac-pet-field__label">参考文本</span>
                    <input
                      className="lunac-pet-input"
                      aria-label="参考文本"
                      placeholder="参考音频里说的那句话"
                      value={voiceExtra.refText}
                      onChange={(event) =>
                        setVoiceExtra({ ...voiceExtra, refText: event.target.value })
                      }
                    />
                  </div>
                  <details className="lunac-pet-advanced">
                    <summary>高级参数</summary>
                    <div className="lunac-pet-toolbar">
                      <span className="lunac-pet-numline">
                        <span className="lunac-pet-numline__label">服务地址</span>
                        <input
                          className="lunac-pet-input"
                          aria-label="服务地址"
                          placeholder="http://127.0.0.1:9880"
                          value={voiceExtra.endpoint}
                          onChange={(event) =>
                            setVoiceExtra({ ...voiceExtra, endpoint: event.target.value })
                          }
                        />
                      </span>
                      <span className="lunac-pet-numline">
                        <span className="lunac-pet-numline__label">采样步数</span>
                        <input
                          className="lunac-pet-input lunac-pet-input--num"
                          type="number"
                          aria-label="采样步数"
                          value={voiceExtra.steps}
                          onChange={(event) =>
                            setVoiceExtra({ ...voiceExtra, steps: Number(event.target.value) })
                          }
                        />
                      </span>
                      <span className="lunac-pet-numline">
                        <span className="lunac-pet-numline__label">语言</span>
                        <Dropdown
                          label={
                            VOICE_LANGUAGES.find((l) => l.id === voiceExtra.language)?.label ??
                            voiceExtra.language
                          }
                          ariaLabel="语言"
                          value={voiceExtra.language}
                          options={VOICE_LANGUAGES}
                          open={voiceLangOpen}
                          onToggle={() => setVoiceLangOpen((o) => !o)}
                          onPick={(id) => {
                            setVoiceLangOpen(false);
                            setVoiceExtra({ ...voiceExtra, language: id });
                          }}
                        />
                      </span>
                      <span className="lunac-pet-numline">
                        <span className="lunac-pet-numline__label">设备</span>
                        <Dropdown
                          label={
                            VOICE_DEVICES.find((d) => d.id === voiceExtra.device)?.label ??
                            voiceExtra.device
                          }
                          ariaLabel="设备"
                          value={voiceExtra.device}
                          options={VOICE_DEVICES}
                          open={voiceDeviceOpen}
                          onToggle={() => setVoiceDeviceOpen((o) => !o)}
                          onPick={(id) => {
                            setVoiceDeviceOpen(false);
                            setVoiceExtra({ ...voiceExtra, device: id });
                          }}
                        />
                      </span>
                    </div>
                  </details>
                </>
              ) : (
                <div className="lunac-pet-note">
                  当前使用免下载系统语音引擎，可直接开启「朗读回复」并点击「试听」。
                </div>
              )}
              <details className="lunac-pet-advanced" open>
                <summary>朗读节奏</summary>
                <div className="lunac-pet-slider-line">
                  <span className="lunac-pet-slider-line__label">语音语速</span>
                  <input
                    className="lunac-pet-range"
                    type="range"
                    aria-label="语音语速"
                    min={0.5}
                    max={2}
                    step={0.1}
                    value={voiceDraft.rate}
                    style={{ ["--lunac-pet-fill" as string]: fillPercent(voiceDraft.rate, 0.5, 2) }}
                    onChange={(event) =>
                      setVoiceDraft({ ...voiceDraft, rate: Number(event.target.value) })
                    }
                  />
                  <span className="lunac-pet-slider-line__value">
                    {voiceDraft.rate.toFixed(1)}×
                  </span>
                </div>
                <div className="lunac-pet-slider-line">
                  <span className="lunac-pet-slider-line__label">语音音量</span>
                  <input
                    className="lunac-pet-range"
                    type="range"
                    aria-label="语音音量"
                    min={0}
                    max={1}
                    step={0.05}
                    value={voiceDraft.volume}
                    style={{ ["--lunac-pet-fill" as string]: fillPercent(voiceDraft.volume, 0, 1) }}
                    onChange={(event) =>
                      setVoiceDraft({ ...voiceDraft, volume: Number(event.target.value) })
                    }
                  />
                  <span className="lunac-pet-slider-line__value">
                    {Math.round(voiceDraft.volume * 100)}%
                  </span>
                </div>
                <div className="lunac-pet-slider-line">
                  <span className="lunac-pet-slider-line__label">打字速度</span>
                  <input
                    className="lunac-pet-range"
                    type="range"
                    aria-label="打字速度"
                    min={0.5}
                    max={8}
                    step={0.1}
                    value={voiceExtra.typingSpeed}
                    style={{
                      ["--lunac-pet-fill" as string]: fillPercent(voiceExtra.typingSpeed, 0.5, 8),
                    }}
                    onChange={(event) =>
                      setVoiceExtra({ ...voiceExtra, typingSpeed: Number(event.target.value) })
                    }
                  />
                  <span className="lunac-pet-slider-line__value">
                    {voiceExtra.typingSpeed.toFixed(1)} 字/秒
                  </span>
                </div>
              </details>
              <div className="lunac-pet-footer-bar">
                <button
                  type="button"
                  className="lunac-pet-btn"
                  onClick={() => {
                    setVoiceDraft({ ...DEFAULT_VOICE, enabled: voiceDraft.enabled });
                    setVoiceExtra((prev) => ({ ...prev, typingSpeed: 2.5 }));
                    flash("已恢复默认语速与音量");
                  }}
                >
                  恢复默认
                </button>
                <button
                  type="button"
                  className="lunac-pet-btn lunac-pet-btn--primary"
                  onClick={commitVoice}
                >
                  保存语音设置
                </button>
              </div>
            </Card>
          </>
        ) : null}
        {tab === "persona" ? (
          <div className="lunac-pet-hub" data-testid="pet-persona-hub">
            <aside className="lunac-pet-hub__rail" aria-label="桌宠人格列表">
              <button
                type="button"
                className="lunac-pet-btn lunac-pet-btn--primary"
                aria-label="新增桌宠人格预设"
                onClick={() => setPersonaEditor({ persona: null })}
              >
                + 新增预设
              </button>
              <div className="lunac-pet-hub__rail-list">
                {mergedPersonas.map((persona) => (
                  <div key={persona.id} className="lunac-pet-hub__rail-item">
                    <button
                      type="button"
                      className="lunac-pet-hub__rail-btn"
                      data-active={personaId === persona.id ? "true" : "false"}
                      aria-label={`切换到桌宠人格 ${persona.name}`}
                      aria-pressed={personaId === persona.id}
                      onClick={() => commitPersona(persona.id)}
                    >
                      <span className="lunac-pet-hub__rail-name" title={persona.name}>
                        {persona.name}
                      </span>
                    </button>
                    <button
                      type="button"
                      className="lunac-pet-hub__rail-edit"
                      aria-label={`编辑桌宠人格 ${persona.name}`}
                      title="编辑桌宠人格"
                      onClick={(event) => {
                        event.stopPropagation();
                        setPersonaEditor({ persona });
                      }}
                    >
                      <PencilIcon />
                    </button>
                  </div>
                ))}
              </div>
            </aside>
            <section className="lunac-pet-hub__main">
              <div
                className="lunac-pet-hub__subtabs"
                role="tablist"
                aria-label="人格与对话子页签"
              >
                {PET_HUB_SUBTABS.map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    role="tab"
                    className="lunac-pet-hub__subtab"
                    data-active={hubTab === item.id ? "true" : "false"}
                    aria-selected={hubTab === item.id}
                    onClick={() => setHubTab(item.id)}
                  >
                    {item.label}
                  </button>
                ))}
              </div>
              {hubTab === "profile" ? (
                <div className="lunac-pet-hub__pane" data-testid="pet-hub-profile">
                  <div className="lunac-pet-hub__persona-head">
                    <h3 className="lunac-pet-hub__persona-name">
                      {activePersona?.name ?? "跟随当前 AI 人格"}
                    </h3>
                    <button
                      type="button"
                      className="lunac-pet-btn lunac-pet-btn--primary"
                      aria-label="编辑当前人格"
                      disabled={!activePersona}
                      onClick={() => {
                        if (activePersona) {
                          setPersonaEditor({ persona: activePersona });
                        }
                      }}
                    >
                      编辑当前人格
                    </button>
                  </div>
                  <div className="lunac-pet-note">
                    {activePersona?.description?.trim() || "暂无简介"}
                  </div>
                  <div className="lunac-pet-field">
                    <span className="lunac-pet-field__label">提示词摘要</span>
                    <div className="lunac-pet-hub__prompt">
                      {activePersona?.prompt?.trim() || "尚未填写人格提示词"}
                    </div>
                  </div>
                  <div className="lunac-pet-field lunac-pet-field--spaced">
                    <span className="lunac-pet-field__label">桌宠思考力度</span>
                    <div
                      className="lunac-pet-pills"
                      role="group"
                      aria-label="桌宠思考力度"
                      data-effort={petEffort}
                    >
                      {PET_THINKING_EFFORTS.map((item) => (
                        <button
                          key={item.id}
                          type="button"
                          className="lunac-pet-pill"
                          data-active={petEffort === item.id ? "true" : "false"}
                          aria-pressed={petEffort === item.id}
                          onClick={() => commitPetEffort(item.id)}
                        >
                          {item.label}
                        </button>
                      ))}
                    </div>
                  </div>
                </div>
              ) : null}
              {hubTab === "history" ? (
                <div
                  className="lunac-pet-hub__pane lunac-pet-hub__pane--fill"
                  data-testid="pet-hub-history"
                >
                  <PetHistoryPanel personaId={personaId} embedded onNotice={flash} />
                </div>
              ) : null}
              {hubTab === "memory" ? (
                <div className="lunac-pet-hub__pane" data-testid="pet-hub-memory">
                  <div className="lunac-pet-note">
                    长期记忆按桌宠人格独立保存；清空对话记录不会影响此处的长期记忆。
                  </div>
                  <textarea
                    className="lunac-pet-persona-modal__textarea"
                    aria-label="桌宠长期记忆"
                    rows={10}
                    value={petMemory}
                    disabled={petMemoryLoading || !personaId}
                    placeholder={petMemoryLoading ? "正在读取长期记忆…" : "写下要长期记住的事…"}
                    onChange={(event) => setPetMemory(event.target.value)}
                  />
                  <div className="lunac-pet-toolbar">
                    <button
                      type="button"
                      className="lunac-pet-btn lunac-pet-btn--primary"
                      disabled={!personaId || petMemoryLoading || petMemorySaving}
                      onClick={savePetMemory}
                    >
                      {petMemorySaving ? "保存中…" : "保存记忆"}
                    </button>
                    <button
                      type="button"
                      className="lunac-pet-btn lunac-pet-btn--danger"
                      disabled={!personaId || petMemoryLoading || petMemorySaving}
                      onClick={clearPetMemory}
                    >
                      清空记忆
                    </button>
                    {petMemoryLoading ? (
                      <span className="lunac-pet-note">加载中…</span>
                    ) : null}
                  </div>
                </div>
              ) : null}
              {hubTab === "evolve" ? (
                <div className="lunac-pet-hub__pane" data-testid="pet-hub-evolve">
                  <PetPersonaSuggestions
                    personaId={personaId}
                    personaName={activePersona?.name}
                    onNotice={flash}
                    onAdopted={reloadPetPersonas}
                  />
                </div>
              ) : null}
            </section>
          </div>
        ) : null}
        {tab === "touch" ? <PetTouchZonePane onNotice={flash} /> : null}
        {tab === "ui" ? <PetUiSkinPane onNotice={flash} /> : null}
      </div>
      {notice ? (
        <div className="lunac-pet-notice" role="status" data-error={noticeError ? "true" : "false"}>
          {notice}
        </div>
      ) : null}
      <PetPersonaEditorModal
        open={personaEditor !== null}
        persona={personaEditor?.persona ?? null}
        onClose={() => setPersonaEditor(null)}
        onSaved={(saved) => {
          flash(`已保存桌宠人格「${saved.name}」`);
          reloadPetPersonas();
        }}
        onDeleted={(id) => {
          const remaining = mergedPersonas.filter((item) => item.id !== id);
          setDaemonPersonas(remaining);
          flash("已删除桌宠人格");
          if (personaId === id) {
            commitPersona(remaining[0]?.id ?? "");
          }
        }}
      />
      <FilePickerModal
        open={picker !== null}
        title={
          picker === "voice"
            ? "选择参考音频"
            : picker === "voice-zip"
              ? voiceZipvoice
                ? "选择本地 ZipVoice 语音包 (.zip / .tar.bz2)"
                : "选择本地 GPT-SoVITS 压缩包 (.zip)"
              : picker === "image"
                ? "选择图片形象"
                : "选择 Live2D 模型"
        }
        initialPath={lastDir}
        loadEntries={loadPetPickerEntries}
        directoryMode={false}
        multiSelect={false}
        // A Live2D model may be picked either as a model folder or as the
        // `.model3.json` inside it; the daemon resolves the folder for us.
        allowFolders={picker === "model"}
        pickMode="file"
        onClose={() => setPicker(null)}
        onAttach={(entries) => applyPicked(entries[0]?.path ?? "")}
      />
    </section>
  );
}
