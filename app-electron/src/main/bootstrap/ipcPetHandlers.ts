/**
 * Pet IPC: open/close/config, live state, capture preview, incremental pet messages.
 */
import { ipcMain } from "electron";
import {
  PetLiveState,
  dispatchPetMessage,
  hidePetByUser,
  openPetChat,
  openPetWindow,
  petLiveSnapshot,
  petStateFields,
  publishPetState,
  updatePetWindow,
} from "./petState";
import { sanitizePetConfig } from "./petConfig";
import { bootState } from "./state";

export function registerPetIpcHandlers(): void {
  ipcMain.handle("lunac:pet-open", (_event, config?: unknown): boolean => openPetWindow(config));
  ipcMain.handle("lunac:pet-close", (): boolean => {
    // 关闭 = 用户隐藏：广播显隐 + 停掉运行中的桌宠会话，不留后台空转。
    hidePetByUser();
    return true;
  });
  ipcMain.handle("lunac:pet-update-config", (_event, patch?: unknown): boolean =>
    updatePetWindow(patch),
  );
  ipcMain.handle("lunac:pet-get-live-state", (): PetLiveState => petLiveSnapshot());
  ipcMain.handle("lunac:pet-capture-preview", async (): Promise<string | null> => {
    const win = bootState.petRawWindow;
    if (!bootState.petController?.isOpen || !win || win.isDestroyed()) {
      return null;
    }
    try {
      const image = await win.webContents.capturePage();
      if (!image || image.isEmpty()) {
        return null;
      }
      const { width, height } = image.getSize();
      const targetWidth = 320;
      const scaled =
        width > targetWidth && height > 0
          ? image.resize({
              width: targetWidth,
              height: Math.max(1, Math.round((height * targetWidth) / width)),
              quality: "good",
            })
          : image;
      return scaled.toDataURL();
    } catch {
      return null;
    }
  });
  ipcMain.handle("lunac:pet-incremental", (_event, message?: unknown): boolean => {
    if (!message || typeof message !== "object") {
      return false;
    }
    const source = message as { kind?: unknown; payload?: unknown };
    const kind = typeof source.kind === "string" ? source.kind : "";
    if (!bootState.petController?.isOpen) {
      return false;
    }
    if (kind === "setTransform") {
      const patch = sanitizePetConfig(source.payload);
      const applied = bootState.petController.setTransform(patch);
      publishPetState(petStateFields(patch), false);
      return applied;
    }
    if (kind === "setParam" && source.payload && typeof source.payload === "object") {
      return bootState.petController.setParam(source.payload as Record<string, number>);
    }
    if (kind === "updateHotkeys" && Array.isArray(source.payload)) {
      return bootState.petController.updateHotkeys(source.payload);
    }
    if (kind === "updateMotions" && Array.isArray(source.payload)) {
      return bootState.petController.updateMotions(source.payload);
    }
    return false;
  });
  ipcMain.handle("lunac:pet-dispatch", (_event, message?: unknown): boolean =>
    dispatchPetMessage(message),
  );
  ipcMain.handle("lunac:pet-chat-open", (): boolean => openPetChat());
}
