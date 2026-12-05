import { contextBridge, ipcRenderer, type IpcRendererEvent } from "electron";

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
  onWindowVisibility: (callback: (payload: WindowVisibility) => void): (() => void) => {
    const listener = (_event: IpcRendererEvent, payload: WindowVisibility) => callback(payload);
    ipcRenderer.on("window:visibility", listener);
    return () => ipcRenderer.removeListener("window:visibility", listener);
  },
  platform: process.platform,
  windowKind,
});
