import type { BrowserWindow, Tray } from "electron";

import type { AudioEngineHandshake, AudioEngineProcess } from "../audioEngine";
import type { CollabOverlayController } from "../collabOverlay";
import type { DaemonProcess } from "../daemon";
import type { DetachedPreviewWindowController } from "../detachedPreviewWindow";
import type { DownloadManager } from "../downloadManager";
import type { HotUpdateCoordinator } from "../hotUpdate";
import type { PetWindowController } from "../petWindow";
import type { ChatPrefillPayload, ToolboxPrefillPayload } from "../prefill";
import type { ScreenshotOverlayController } from "../screenshotOverlay";
import type { SelfUpdateRunStatus } from "../selfSourceUpdate";
import type { WindowPool } from "../windowPool";

/**
 * Single source of truth for the mutable main-process state that used to be a
 * pile of module-level `let` bindings in `main/index.ts`. Behaviour is
 * unchanged: every reader / writer goes through the same properties, so the
 * "one writer per fact" invariant of the old file still holds.
 */
export const bootState = {
  daemon: null as DaemonProcess | null,
  daemonEnvRef: null as NodeJS.ProcessEnv | null,
  audioEngine: null as AudioEngineProcess | null,
  audioEngineStarting: null as Promise<AudioEngineHandshake | null> | null,
  hotUpdateRestarting: false,
  pool: null as WindowPool | null,
  tray: null as Tray | null,
  /** The combo the OS currently has bound ("" = registration failed / none). */
  registeredHotkey: "",
  quitting: false,
  petController: null as PetWindowController | null,
  petRawWindow: null as BrowserWindow | null,
  petContextMenuOpen: false,
  downloadManager: null as DownloadManager | null,
  screenshotOverlay: null as ScreenshotOverlayController | null,
  detachedPreviews: null as DetachedPreviewWindowController | null,
  hotUpdate: null as HotUpdateCoordinator | null,
  selfUpdateRun: {
    running: false,
    phase: "idle",
    logTail: [],
    lastError: null,
  } as SelfUpdateRunStatus,
  updateDownloadInFlight: false,
  collabOverlay: null as CollabOverlayController | null,
  petProactiveDrainTimer: null as ReturnType<typeof setInterval> | null,
  pendingChatPrefill: null as ChatPrefillPayload | null,
  pendingToolboxPrefill: null as ToolboxPrefillPayload | null,
};
