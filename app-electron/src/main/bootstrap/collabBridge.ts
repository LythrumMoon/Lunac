/**
 * Lazy collab overlay controller accessor.
 */
import { BrowserWindow } from "electron";
import {
  createElectronCollabOverlayController,
  type CollabOverlayController,
  type EmergencyStopReason,
} from "../collabOverlay";
import { bootState } from "./state";


/**
 * Phase 8 / Wave P8-2: the emergency stop is a broadcast — every renderer
 * (pet console, chat, launcher) learns about it in the same tick so no
 * automation keeps running behind a hidden overlay.
 */
function broadcastCollabEmergencyStop(reason: EmergencyStopReason): void {
  for (const win of BrowserWindow.getAllWindows()) {
    if (win.isDestroyed()) {
      continue;
    }
    win.webContents.send("lunac:collab-emergency-stop", reason);
  }
}

export function getCollabOverlay(): CollabOverlayController {
  if (!bootState.collabOverlay) {
    bootState.collabOverlay = createElectronCollabOverlayController();
    bootState.collabOverlay.registerEmergencyStop((reason) => broadcastCollabEmergencyStop(reason));
  }
  return bootState.collabOverlay;
}
