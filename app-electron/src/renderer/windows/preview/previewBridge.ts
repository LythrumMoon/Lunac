/** Daemon / clipboard glue shared by the preview menus and file operations. */

import { daemonPostJson } from "../../api/daemonBridge";

/** Daemon POST for the file-operation menu, loopback handshake aware. */
export async function postDaemon(route: string, body: Record<string, unknown>): Promise<void> {
  await daemonPostJson(route, body);
}

export async function copyTextToClipboard(text: string): Promise<void> {
  try {
    await navigator.clipboard?.writeText?.(text);
  } catch {
    // Clipboard access can be blocked; the menu item then simply does nothing.
  }
}
