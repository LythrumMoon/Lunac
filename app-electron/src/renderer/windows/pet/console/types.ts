/**
 * 桌宠控制台共享契约：公开类型、常量与纯工具函数。
 *
 * 阶段 1 · 域 A · 切片 A1b：从 `windows/pet/PetConsole.tsx` 原样迁出，
 * 由主壳重新导出，保证外部调用方与测试零破坏。
 */

import { daemonGetJson, daemonPostJson, loadDaemonPickerEntries } from "../../../api/daemonBridge";
import type { FilePickerListing } from "../../chat/FilePickerModal";
import type { PetPersonaRecord } from "../PetPersonaEditorModal";

export type PetTab =
  | "debug"
  | "hotkey"
  | "motion"
  | "proactive"
  | "voice"
  | "persona"
  | "history"
  | "touch"
  | "ui"
  | "accessory";

export const PET_CONSOLE_TABS: ReadonlyArray<{ id: PetTab; label: string }> = [
  { id: "debug", label: "调试" },
  { id: "hotkey", label: "热键" },
  { id: "motion", label: "动作" },
  { id: "proactive", label: "主动" },
  { id: "voice", label: "语音" },
  { id: "persona", label: "人格与对话" },
  { id: "touch", label: "触碰" },
  { id: "ui", label: "外观" },
  { id: "accessory", label: "挂件" },
];

/** 挂件的动态参数驱动规则（仅 Live2D 挂件生效）。 */
export interface PetAccessoryDynamicRule {
  paramId: string;
  mode: "sine" | "followHead" | "followMouth" | "followMouse";
  amplitude: number;
  speed: number;
}

/** 主模型事件与挂件动作 / 表情的联动条目（仅 Live2D 挂件生效）。 */
export interface PetAccessoryEventLink {
  event: "touch" | "speak" | "motion";
  motion?: string;
  expression?: string;
}

/** 独立挂件：Live2D 模型或静态图片贴图。 */
export interface PetAccessoryItem {
  id: string;
  name: string;
  kind: "live2d" | "image";
  path: string;
  visible: boolean;
  layer: "front" | "back";
  anchor: "followMain" | "independent";
  offsetX: number;
  offsetY: number;
  scale: number;
  rotation: number;
  opacity: number;
  idleMotion?: string;
  motions?: string[];
  expressions?: string[];
  params?: Record<string, number>;
  dynamicRules?: PetAccessoryDynamicRule[];
  eventLinks?: PetAccessoryEventLink[];
}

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
export type { PetPersonaSuggestion } from "../PetPersonaSuggestions";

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

export async function petGet<T>(route: string): Promise<T> {
  return daemonGetJson<T>(route);
}

export async function petPost<T>(route: string, body: unknown): Promise<T> {
  return daemonPostJson<T>(route, body ?? {});
}


export interface PetStateResponse {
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
export interface PetConfigResponse {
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

export interface MarketInstalledResponse {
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
export type PetLiveStatePayload = {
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
export type PetBridge = {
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

export function petBridge(): PetBridge | undefined {
  return (window.lunac as unknown as PetBridge | undefined) ?? undefined;
}

/** 倒计时格式：`01:42`（分:秒）。 */
export function formatCountdown(secs: number): string {
  const total = Math.max(0, Math.round(secs));
  const mm = Math.floor(total / 60);
  const ss = total % 60;
  return `${String(mm).padStart(2, "0")}:${String(ss).padStart(2, "0")}`;
}

/** unix 秒 → 本地 `HH:MM:SS`。 */
export function formatClock(epochSecs: number): string {
  const date = new Date(epochSecs * 1000);
  const pad = (value: number) => String(value).padStart(2, "0");
  return `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

/**
 * 补充点 #2：倒计时被挡住时的原因文案；没被挡住返回 `null`（照常显示倒计时）。
 * 后端 `blockedReason` 的口径见 `lunac-daemon` 的 `proactive_blocked_reason`。
 */
export function proactiveBlockedLabel(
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
export const PROACTIVE_OVERLAY_STORAGE_KEY = "lunac.pet.proactiveOverlay";

export function readProactiveOverlay(): boolean {
  try {
    return window.localStorage.getItem(PROACTIVE_OVERLAY_STORAGE_KEY) !== "false";
  } catch {
    return true;
  }
}

export function writeProactiveOverlay(next: boolean): void {
  try {
    window.localStorage.setItem(PROACTIVE_OVERLAY_STORAGE_KEY, next ? "true" : "false");
  } catch {
    // A renderer without storage keeps the in-memory value only.
  }
}

/** Demo highlight geometry in DIP on the primary display, plus its lifetime. */
export const PROACTIVE_OVERLAY_DEMO_RECT = { x: 320, y: 220, width: 360, height: 180 };
export const PROACTIVE_OVERLAY_DEMO_MS = 2200;

export const DEFAULT_PROACTIVE: ProactiveSettings = {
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
export const PET_PROACTIVE_COOLDOWN_DEFAULT = 300;

export const DEFAULT_VOICE: VoiceSettings = {
  enabled: false,
  voice: "",
  rate: 1,
  volume: 1,
  asr: false,
};

/** The eight hotkey action kinds; the custom dropdown lists exactly these. */
export const HOTKEY_ACTIONS: ReadonlyArray<{ id: string; label: string }> = [
  { id: "expression", label: "表情" },
  { id: "motion", label: "动作" },
  { id: "chain", label: "动作链" },
  { id: "toggleVisible", label: "切换显示" },
  { id: "toggleClickThrough", label: "切换穿透" },
  { id: "resetParams", label: "重置形变" },
  { id: "speak", label: "朗读" },
  { id: "custom", label: "自定义" },
];

export const VOICE_ENGINES: ReadonlyArray<{ id: string; label: string }> = [
  { id: "zipvoice", label: "ZipVoice-Distill INT8（轻量 CPU · ~130MB）" },
  { id: "gpt-sovits", label: "GPT-SoVITS（本地克隆）" },
  { id: "edge-tts", label: "Edge / 系统语音（免下载）" },
];

/**
 * 面板引擎 id ↔ 后端 `pet_voice` 引擎名：`gpt_sovits` ↔ `gpt-sovits`；
 * `zipvoice`（含 `zipvoice-distill` 别名）与 `edge-tts` 原样透传，不再被吞成 gsv。
 */
export function voiceEngineId(raw: unknown): string {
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

export const VOICE_LANGUAGES: ReadonlyArray<{ id: string; label: string }> = [
  { id: "all_zh", label: "中文 (all_zh)" },
  { id: "all_en", label: "英文 (all_en)" },
  { id: "auto", label: "自动识别 (auto)" },
];

export const VOICE_DEVICES: ReadonlyArray<{ id: string; label: string }> = [
  { id: "vulkan", label: "独显加速 (Vulkan)" },
  { id: "cpu", label: "纯处理器 (CPU)" },
];

export const PROACTIVE_SCENES: ReadonlyArray<{ id: string; label: string; desc: string }> = [
  { id: "buildDone", label: "代码构建完成", desc: "长耗时编译或测试结束时提醒" },
  { id: "idleRemind", label: "久坐提醒", desc: "长时间连续工作后轻声提示休息" },
  { id: "windowSwitch", label: "专注窗口切换", desc: "切换到新项目或全屏阅读时感知" },
  { id: "downloadDone", label: "下载完成通知", desc: "大文件或模型包下完时主动探头" },
  { id: "highLoad", label: "系统高负载预警", desc: "CPU / 内存异常飙升时轻提示" },
];

export const VOICE_DEFAULTS = {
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
export const FALLBACK_PARAMS: ReadonlyArray<{ id: string; name: string; value: number }> = [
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
export const PARAMS_RETRY_DELAYS = [200, 600, 1500, 3000];

export interface ParamRow {
  id: string;
  name: string;
  value: number;
  def: number;
}

export interface ParamAlias {
  alias?: string;
  note?: string;
}

/** Which picker is open; `voice` imports the GPT-SoVITS reference wav. */
export type PickerKind = "model" | "image" | "voice" | "voice-zip";

export function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

export function fillPercent(value: number, min: number, max: number): string {
  const span = max - min || 1;
  return `${clamp(((value - min) / span) * 100, 0, 100)}%`;
}

export function pad2(value: number): string {
  return String(Math.floor(value)).padStart(2, "0");
}

export function clockOf(seconds: number): string {
  return `${pad2(seconds / 60)}:${pad2(seconds % 60)}`;
}

export function comboOf(event: {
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

export function hasOwn<T extends object>(record: T, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(record, key);
}
