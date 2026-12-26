/** 主进程统一下载中心的窗口广播 / daemon 转发胶水（让 index.ts 保持薄接入）。 */

import { BrowserWindow } from "electron";
import type { DaemonHandshake } from "./daemon";
import type { DownloadEntry, DownloadSource, DownloadStartRequest } from "./downloadManager";

export function downloadSourceForKind(kind: string | undefined): DownloadSource {
  if (!kind) {
    return "browser";
  }
  if (kind === "pet" || kind === "pet-console" || kind.startsWith("plugin:pet")) {
    return "pet";
  }
  if (kind.includes("market")) {
    return "market";
  }
  return "browser";
}

export function broadcastDownloadEntries(entries: DownloadEntry[]): void {
  for (const win of BrowserWindow.getAllWindows()) {
    if (win.isDestroyed()) {
      continue;
    }
    try {
      win.webContents.send("lunac:downloads-updated", entries);
    } catch {
      // 刚销毁的窗口不打断下载广播。
    }
  }
}

export async function forwardDownloadStart(
  handshake: DaemonHandshake | null,
  payload: DownloadStartRequest,
): Promise<{ ok: boolean; id?: string; error?: string }> {
  if (!handshake) {
    return { ok: false, error: "daemon-unavailable" };
  }
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 8000);
  timer.unref?.();
  try {
    const response = await fetch(`http://127.0.0.1:${handshake.port}/api/downloads/start`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${handshake.token}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify(payload),
      signal: controller.signal,
    });
    const body = (await response.json().catch(() => ({}))) as {
      ok?: boolean;
      id?: string;
      error?: string;
    };
    if (response.ok && body.ok) {
      return { ok: true, id: typeof body.id === "string" ? body.id : undefined };
    }
    return {
      ok: false,
      error: typeof body.error === "string" ? body.error : "daemon-unavailable",
    };
  } catch {
    return { ok: false, error: "daemon-unavailable" };
  } finally {
    clearTimeout(timer);
  }
}
