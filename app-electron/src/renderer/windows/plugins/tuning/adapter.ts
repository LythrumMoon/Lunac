import { type ComponentType } from "react";
import { globalAudioApi, micMixerApi } from "../../../api/tuningClient";
import { loadDaemonPickerEntries } from "../../../api/daemonBridge";
import { audioStudioApi, type AudioStudioApi } from "../../../api/audioStudioClient";
import { FilePickerModal, type FilePickerListing, type FilePickerModalProps } from "../../chat/FilePickerModal";
import { readGlobalChannels } from "./model";
import {
  DISMISSED_ALERTS_STORAGE_KEY,
  type AudioRoutingMode,
  type GlobalAudioStatus,
  type RoutingAlert,
  type TuningApi,
  type VbCableDownloadProgress,
} from "./types";

/** Poll interval for the live VB-Cable download progress modal. */
export const VBCABLE_POLL_MS = 350;

export const EMPTY_VBCABLE_PROGRESS: VbCableDownloadProgress = {
  active: false,
  stage: "idle",
  fileName: "",
  downloadedBytes: 0,
  totalBytes: 0,
  percent: 0,
  speedBytesPerSec: 0,
  vbcableInstalled: false,
  error: null,
};

/** Directory listing for the headphone-FR picker, served by the daemon fs core. */
export async function loadTuningPickerEntries(path: string): Promise<FilePickerListing> {
  return loadDaemonPickerEntries(path);
}

/**
 * The picker is a static import now. Mixing `import()` with the static edge made
 * Rollup report the same module as both statically and dynamically imported, so
 * the loader resolves from the already-bundled module (it renders `null` while
 * closed, so nothing is mounted until the user opens it).
 */
export const loadTuningFilePicker = (): Promise<{
  FilePickerModal: ComponentType<FilePickerModalProps>;
}> => Promise.resolve({ FilePickerModal });

export function globalBridgeApi(): Partial<TuningApi> | null {
  if (typeof window === "undefined") {
    return null;
  }
  const loader = window.lunac?.getDaemon;
  if (typeof loader !== "function") {
    return null;
  }
  return {
    getGlobalStatus: () => globalAudioApi.getGlobalStatus(),
    setGlobalMode: (mode, outputDevice, bufferProfile, options) =>
      globalAudioApi.setGlobalMode(mode, outputDevice, bufferProfile, options),
    predictFrCurve: (frText, includePreamp, includeShelves) =>
      globalAudioApi.predictFrCurve(frText, includePreamp, includeShelves),
    startVbCableDownload: () => globalAudioApi.startVbCableDownload(),
    async getVbCableProgress() {
      try {
        return await globalAudioApi.getVbCableProgress();
      } catch {
        return { ...EMPTY_VBCABLE_PROGRESS };
      }
    },
    cancelVbCableDownload: () => globalAudioApi.cancelVbCableDownload(),
  };
}

export function hasGlobalBridge(value: Partial<TuningApi> | null | undefined): boolean {
  return Boolean(
    value &&
      typeof value.getGlobalStatus === "function" &&
      typeof value.setGlobalMode === "function",
  );
}
/** One functional area of the tuning window: 路由与设备 / 输出调音 / 输入与语音 三页。 */
export type TuningSubTab = "routing" | "output" | "mic_fx";

export const TUNING_SUB_TABS: ReadonlyArray<{ id: TuningSubTab; label: string }> = [
  { id: "routing", label: "路由与设备" },
  { id: "output", label: "输出调音" },
  { id: "mic_fx", label: "输入与语音" },
];

/** 四类路由诊断提醒的稳定签名。 */
export const ROUTING_ALERT_SIGNATURES = {
  sampleRateMismatch: "sample-rate-mismatch",
  micRisk: "mic-risk",
  bluetoothHfp: "bluetooth-hfp",
  cableChannels: "cable-2ch",
} as const;

/** 汇总当前链路的路由诊断提醒（顺序：采样率错配 → 串音 → 蓝牙 HFP → 7.1 录制声道）。 */
export function buildRoutingAlerts(
  audioMode: AudioRoutingMode,
  globalStatus: GlobalAudioStatus | null | undefined,
): RoutingAlert[] {
  const alerts: RoutingAlert[] = [];
  if (audioMode === "global" && globalStatus?.sampleRateMismatchWarning) {
    alerts.push({
      signature: ROUTING_ALERT_SIGNATURES.sampleRateMismatch,
      title: "采样率错配（闷音 / 电音风险）",
      detail: globalStatus.sampleRateMismatchWarning,
    });
  }
  const micRiskWarning = globalStatus?.micRiskWarning;
  if (micRiskWarning) {
    alerts.push({
      signature: ROUTING_ALERT_SIGNATURES.micRisk,
      title: "麦克风串音提醒",
      detail: micRiskWarning,
    });
  }
  if (globalStatus?.bluetoothHfpRisk) {
    alerts.push({
      signature: ROUTING_ALERT_SIGNATURES.bluetoothHfp,
      title: "蓝牙 HFP 降质提醒",
      detail:
        "蓝牙耳机当前落在免手持通话通道，音质会明显下降；改用独立麦克风可保持 A2DP 高音质。",
    });
  }
  // 16ch 虚拟声卡的录制端（CABLE Output）在 Windows 里默认可能还是 2 声道，
  // 这时 7.1 采集拿不到 8 声道，需要引导用户去系统声音面板里改。
  const cableInputIs16ch = (globalStatus?.cableInputName ?? "")
    .toLowerCase()
    .includes("16ch");
  const cableChannelMismatch =
    audioMode === "global" &&
    cableInputIs16ch &&
    readGlobalChannels(globalStatus).inputChannels === 2;
  if (cableChannelMismatch) {
    alerts.push({
      signature: ROUTING_ALERT_SIGNATURES.cableChannels,
      title: "7.1 录制声道提示",
      detail:
        "录制端 CABLE Output 当前为 2ch，如需原生 7.1 采集请在 Windows 声音 → 录制属性中改为 8 通道。",
    });
  }
  return alerts;
}

/** 读取已「不再提醒」的提醒签名（坏数据 / 隐私模式一律按空数组处理）。 */
export function readDismissedAlerts(): string[] {
  if (typeof window === "undefined") {
    return [];
  }
  try {
    const raw = window.localStorage.getItem(DISMISSED_ALERTS_STORAGE_KEY);
    if (!raw) {
      return [];
    }
    const parsed: unknown = JSON.parse(raw);
    return Array.isArray(parsed)
      ? parsed.filter((entry): entry is string => typeof entry === "string")
      : [];
  } catch {
    return [];
  }
}

/** 落盘已忽略的提醒签名（失败不抛，最多本次会话内失效）。 */
export function writeDismissedAlerts(signatures: string[]): void {
  if (typeof window === "undefined") {
    return;
  }
  try {
    window.localStorage.setItem(
      DISMISSED_ALERTS_STORAGE_KEY,
      JSON.stringify(signatures),
    );
  } catch {
    /* 隐私模式 / 配额满：忽略，下次打开再提示即可 */
  }
}

/** A1-A4 音频工作室客户端 + 语音音量合成器（`/api/tuning/mic/sessions` / `app-mix`）。 */
export type TuningStudioApi = AudioStudioApi & typeof micMixerApi;

/** Merge an injected A1-A4 adapter over the real daemon client. */
export function resolveStudioApi(override?: Partial<TuningStudioApi>): TuningStudioApi {
  const base: TuningStudioApi = { ...audioStudioApi, ...micMixerApi };
  return override ? { ...base, ...override } : base;
}
