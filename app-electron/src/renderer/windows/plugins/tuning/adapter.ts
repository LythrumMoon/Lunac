import { type ComponentType } from "react";
import { globalAudioApi } from "../../../api/tuningClient";
import { loadDaemonPickerEntries } from "../../../api/daemonBridge";
import { audioStudioApi, type AudioStudioApi } from "../../../api/audioStudioClient";
import { FilePickerModal, type FilePickerListing, type FilePickerModalProps } from "../../chat/FilePickerModal";
import { type TuningApi, type VbCableDownloadProgress } from "./types";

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
/** One functional area of the tuning window: 输出调音 / 麦克风与声效 两页。 */
export type TuningSubTab = "output" | "mic_fx";

export const TUNING_SUB_TABS: ReadonlyArray<{ id: TuningSubTab; label: string }> = [
  { id: "output", label: "输出调音" },
  { id: "mic_fx", label: "麦克风与声效" },
];

/** Merge an injected A1-A4 adapter over the real daemon client. */
export function resolveStudioApi(override?: Partial<AudioStudioApi>): AudioStudioApi {
  return override ? { ...audioStudioApi, ...override } : audioStudioApi;
}
