/**
 * Lazy host for the detached preview window controller.
 */
import { BrowserWindow } from "electron";
import path from "node:path";
import { DetachedPreviewWindowController, type DetachedPreviewPayload } from "../detachedPreviewWindow";
import { activeRendererEntry, resolveAssetIcon } from "./windowFactory";
import { bootState } from "./state";

export function getDetachedPreviews(): DetachedPreviewWindowController {
  if (!bootState.detachedPreviews) {
    bootState.detachedPreviews = new DetachedPreviewWindowController({
      preloadPath: path.join(__dirname, "../../preload/index.js"),
      icon: resolveAssetIcon(process.platform === "win32" ? "app_icon.ico" : "tray_icon.png"),
      devServerUrl: process.env.VITE_DEV_SERVER_URL,
      rendererEntry: activeRendererEntry,
      // The detached window hands its tab back to whichever renderer hosts the
      // preview workspace (the chat window); broadcasting keeps plugin re-hosts
      // working without hard-coding a window kind.
      notifyReattach: (payload: DetachedPreviewPayload) => {
        for (const win of BrowserWindow.getAllWindows()) {
          if (win.isDestroyed()) {
            continue;
          }
          try {
            win.webContents.send("lunac:preview-reattach", payload);
          } catch {
            // A window closing mid-broadcast is not an error.
          }
        }
      },
    });
  }
  return bootState.detachedPreviews;
}
