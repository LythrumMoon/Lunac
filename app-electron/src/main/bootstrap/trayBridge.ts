/**
 * Tray icon factory and the global-hotkey launcher entry point.
 */
import { app, Menu, Tray } from "electron";
import { toggleLauncher } from "../windowPool";
import { resolveAssetIcon } from "./windowFactory";
import { hidePetByUser, openPetWindow } from "./petState";
import { bootState } from "./state";


/** The one callback every hotkey registration shares. */
export function launchFromHotkey(): void {
  if (bootState.pool) {
    toggleLauncher(bootState.pool);
  }
}

export function createTray(): Tray {
  const icon = resolveAssetIcon("tray_icon.png");
  const tray = new Tray(icon);
  tray.setToolTip("Lunac");
  tray.setContextMenu(
    Menu.buildFromTemplate([
      { label: "显示 Lunac", click: () => bootState.pool?.open("launcher") },
      { label: "显示宠物", click: () => openPetWindow() },
      { label: "隐藏宠物", click: () => hidePetByUser() },
      { type: "separator" },
      { label: "退出 Lunac", click: () => app.quit() },
    ]),
  );
  tray.on("click", () => {
    if (bootState.pool) {
      toggleLauncher(bootState.pool);
    }
  });
  return tray;
}
