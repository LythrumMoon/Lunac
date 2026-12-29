/**
 * One-shot prefill delivery to chat / toolbox windows.
 */
import { BrowserWindow } from "electron";
import { type WindowKind } from "../windowPool";
import { bootState } from "./state";


export function deliverPrefillTo(kind: WindowKind, channel: string, payload: unknown): boolean {
  const win = bootState.pool?.get(kind) as BrowserWindow | undefined;
  if (!win || win.isDestroyed() || win.webContents.isLoading()) {
    return false;
  }
  win.webContents.send(channel, payload);
  return true;
}
