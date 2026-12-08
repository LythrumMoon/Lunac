import { contextBridge, ipcRenderer, webUtils, type IpcRendererEvent } from "electron";

export interface DaemonHandshake {
  port: number;
  token: string;
  pid: number;
}

export interface WindowVisibility {
  kind: string;
  visible: boolean;
}

const kindArg = process.argv.find((arg) => arg.startsWith("--lunac-window-kind="));
const windowKind = kindArg ? kindArg.slice("--lunac-window-kind=".length) : "launcher";

contextBridge.exposeInMainWorld("lunac", {
  getDaemon: (): Promise<DaemonHandshake | null> => ipcRenderer.invoke("lunac:daemon"),
  getDataDir: (): Promise<string> => ipcRenderer.invoke("lunac:data-dir"),
  getPendingExtensions: (): Promise<{ id: string; name?: string; status?: string }[]> =>
    ipcRenderer.invoke("lunac:pending-extensions"),
  readFilePreview: (
    filePath: string,
  ): Promise<{ kind: "text" | "image" | "binary"; content: string; size: number }> =>
    ipcRenderer.invoke("lunac:read-file-preview", filePath),
  registerHotkey: (combo: string): Promise<boolean> =>
    ipcRenderer.invoke("lunac:register-hotkey", combo),
  onWindowVisibility: (callback: (payload: WindowVisibility) => void): (() => void) => {
    const listener = (_event: IpcRendererEvent, payload: WindowVisibility) => callback(payload);
    ipcRenderer.on("window:visibility", listener);
    return () => ipcRenderer.removeListener("window:visibility", listener);
  },
  openWindow: (kind: string): Promise<boolean> => ipcRenderer.invoke("lunac:window", "open", kind),
  closeWindow: (kind: string): Promise<boolean> => ipcRenderer.invoke("lunac:window", "close", kind),
  // Item 3: launcher auto-hide into the tray after a plugin / app / file launch.
  hideLauncher: (): Promise<boolean> => ipcRenderer.invoke("lunac:hide-launcher"),
  toggleWindow: (kind: string): Promise<boolean> => ipcRenderer.invoke("lunac:window", "toggle", kind),
  minimizeWindow: (kind: string): Promise<boolean> =>
    ipcRenderer.invoke("lunac:window-minimize", kind),
  togglePinWindow: (kind: string): Promise<boolean> =>
    ipcRenderer.invoke("lunac:window-pin", kind),
  isWindowPinned: (kind: string): Promise<boolean> =>
    ipcRenderer.invoke("lunac:window-pinned", kind),
  resizeLauncher: (height: number, width?: number): Promise<boolean> =>
    ipcRenderer.invoke("lunac:resize-launcher", height, width),
  resizeMusicWindow: (mini: boolean): Promise<boolean> =>
    ipcRenderer.invoke("lunac:resize-music-window", mini),
  expandChatWindow: (expanded: boolean): Promise<boolean> =>
    ipcRenderer.invoke("lunac:expand-chat-window", expanded),
  onBenchmarkStream: (callback: (delta: string) => void): (() => void) => {
    const listener = (_event: IpcRendererEvent, payload: { delta?: string }) => {
      if (typeof payload?.delta === "string") {
        callback(payload.delta);
      }
    };
    ipcRenderer.on("benchmark:stream", listener);
    return () => ipcRenderer.removeListener("benchmark:stream", listener);
  },
  /**
   * Electron 32+ removed `File.path`; `webUtils.getPathForFile` is the only
   * zero-copy way to learn a dropped file's absolute local path.
   */
  getPathForFile: (file: File): string => {
    try {
      return webUtils.getPathForFile(file) ?? "";
    } catch {
      return "";
    }
  },
  platform: process.platform,
  windowKind,
});
