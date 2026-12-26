/**
 * 全局统一下载中心（Electron 主进程侧）：接管 `defaultSession` 的
 * `will-download`，记录进度 / 速度并在 ~250ms 节流内广播 + 暴露 IPC。
 */

import { shell } from "electron";
import type { DownloadItem, IpcMain, Session, WebContents } from "electron";
import fs from "node:fs";
import path from "node:path";

export type DownloadState = "downloading" | "paused" | "completed" | "failed" | "cancelled";
export type DownloadSource = "browser" | "pet" | "market" | "agent";
export type DownloadAction =
  | "pause" | "resume" | "cancel" | "reveal" | "open" | "remove" | "clear_completed";

export interface DownloadEntry {
  id: string;
  filename: string;
  url: string;
  savePath: string;
  receivedBytes: number;
  totalBytes: number;
  speedBytesPerSec: number;
  state: DownloadState;
  source: DownloadSource;
  createdAt: number; updatedAt: number;
  error?: string;
}

export interface DownloadStartRequest {
  url: string; filename?: string; saveDir?: string; source?: string;
}

export interface DownloadActionResult { ok: boolean; error?: string; }

export interface DownloadManagerOptions {
  downloadsDir: () => string;
  resolveSource?: (webContents: WebContents | null, url: string) => DownloadSource;
  broadcast: (entries: DownloadEntry[]) => void;
  /** 转发给 daemon 的 `/api/downloads/start`（多线程高速下载）。 */
  forwardStart?: (
    request: DownloadStartRequest,
  ) => Promise<{ ok: boolean; id?: string; error?: string }>;
}

function sanitizeFilename(raw: string): string {
  const cleaned = (raw || "download.bin")
    .trim()
    .replace(/[<>:"/\\|?*\u0000-\u001f]/g, "_")
    .replace(/^[.\s]+|[.\s]+$/g, "");
  return cleaned || "download.bin";
}

function uniqueSavePath(dir: string, filename: string): string {
  let candidate = path.join(dir, filename);
  if (!fs.existsSync(candidate)) {
    return candidate;
  }
  const ext = path.extname(filename);
  const stem = filename.slice(0, filename.length - ext.length) || "download";
  for (let index = 1; index < 10_000; index += 1) {
    candidate = path.join(dir, `${stem} (${index})${ext}`);
    if (!fs.existsSync(candidate)) {
      return candidate;
    }
  }
  return path.join(dir, `${stem}-${Date.now()}${ext}`);
}

function asSource(value: unknown, fallback: DownloadSource = "browser"): DownloadSource {
  return value === "browser" || value === "pet" || value === "market" || value === "agent"
    ? value
    : fallback;
}

export class DownloadManager {
  private readonly entries = new Map<string, DownloadEntry>();
  private readonly items = new Map<string, DownloadItem>();
  private readonly samples = new Map<string, { at: number; bytes: number }>();
  private session: Session | null = null;
  private broadcastTimer: NodeJS.Timeout | null = null;
  private seq = 1;

  constructor(private readonly options: DownloadManagerOptions) {}

  attachSession(session: Session): void {
    if (this.session === session) {
      return;
    }
    this.session = session;
    session.on("will-download", (_event, item, webContents) => {
      this.track(item, webContents);
    });
  }

  registerIpc(ipc: IpcMain): void {
    ipc.handle("lunac:downloads-list", () => this.list());
    ipc.handle("lunac:downloads-action", (_event, raw?: unknown) => this.handleAction(raw));
    ipc.handle("lunac:downloads-start", (_event, raw?: unknown) => this.start(raw));
  }

  list(): DownloadEntry[] {
    const rank = (state: DownloadState): number =>
      state === "downloading" ? 0 : state === "paused" ? 1 : 2;
    return [...this.entries.values()]
      .map((entry) => ({ ...entry }))
      .sort((a, b) => rank(a.state) - rank(b.state) || b.updatedAt - a.updatedAt);
  }

  private track(item: DownloadItem, webContents: WebContents | null): void {
    const filename = sanitizeFilename(item.getFilename());
    const id = `electron-${Date.now()}-${this.seq++}`;
    const url = item.getURL();
    const source = asSource(this.options.resolveSource?.(webContents, url), "browser");
    let savePath = "";
    try {
      const dir = this.options.downloadsDir();
      fs.mkdirSync(dir, { recursive: true });
      savePath = uniqueSavePath(dir, filename);
      item.setSavePath(savePath);
    } catch {
      savePath = item.getSavePath() || "";
    }
    const now = Date.now();
    const entry: DownloadEntry = {
      id,
      filename,
      url,
      savePath,
      receivedBytes: item.getReceivedBytes(),
      totalBytes: item.getTotalBytes(),
      speedBytesPerSec: 0,
      state: "downloading",
      source,
      createdAt: now,
      updatedAt: now,
    };
    this.entries.set(id, entry);
    this.items.set(id, item);
    item.on("updated", (_event, state) => {
      const current = this.entries.get(id);
      if (!current) {
        return;
      }
      const at = Date.now();
      const received = item.getReceivedBytes();
      const total = item.getTotalBytes();
      if (state === "interrupted") {
        current.state = item.isPaused() ? "paused" : "failed";
        current.speedBytesPerSec = 0;
        if (!item.isPaused()) {
          current.error = "下载中断";
        }
        this.samples.delete(id);
      } else if (state === "progressing") {
        if (item.isPaused()) {
          current.state = "paused";
          current.speedBytesPerSec = 0;
          this.samples.delete(id);
        } else {
          current.state = "downloading";
          const previous = this.samples.get(id);
          if (previous) {
            const elapsed = (at - previous.at) / 1000;
            if (elapsed >= 0.2) {
              const speed = (received - previous.bytes) / elapsed;
              if (speed >= 0) {
                current.speedBytesPerSec = Math.round(speed);
              }
              this.samples.set(id, { at, bytes: received });
            }
          } else {
            this.samples.set(id, { at, bytes: received });
          }
        }
      } else if (state === "completed") {
        current.state = "completed";
        current.speedBytesPerSec = 0;
        this.items.delete(id);
        this.samples.delete(id);
      } else if (state === "cancelled") {
        current.state = "cancelled";
        current.speedBytesPerSec = 0;
        this.items.delete(id);
        this.samples.delete(id);
      }
      current.receivedBytes = received;
      if (total > 0) {
        current.totalBytes = total;
      }
      current.updatedAt = at;
      this.scheduleBroadcast();
    });
    item.on("done", (_event, state) => {
      const current = this.entries.get(id);
      if (!current) {
        return;
      }
      const at = Date.now();
      current.receivedBytes = item.getReceivedBytes();
      const total = item.getTotalBytes();
      if (total > 0) {
        current.totalBytes = total;
      }
      if (state === "completed") {
        current.state = "completed";
        current.receivedBytes = current.totalBytes || current.receivedBytes;
        current.speedBytesPerSec = 0;
      } else if (state === "cancelled") {
        current.state = "cancelled";
        current.speedBytesPerSec = 0;
      } else {
        current.state = "failed";
        current.speedBytesPerSec = 0;
        current.error = current.error || "下载失败";
      }
      current.updatedAt = at;
      this.items.delete(id);
      this.samples.delete(id);
      this.scheduleBroadcast();
    });
    this.scheduleBroadcast();
  }

  private scheduleBroadcast(): void {
    if (this.broadcastTimer) {
      return;
    }
    this.broadcastTimer = setTimeout(() => {
      this.broadcastTimer = null;
      this.options.broadcast(this.list());
    }, 250);
    this.broadcastTimer.unref?.();
  }

  private async handleAction(raw: unknown): Promise<DownloadActionResult> {
    if (!raw || typeof raw !== "object") {
      return { ok: false, error: "动作参数格式不正确" };
    }
    const payload = raw as { id?: unknown; action?: unknown };
    const action = typeof payload.action === "string" ? payload.action : "";
    const id = typeof payload.id === "string" ? payload.id : "";
    if (action === "clear_completed") {
      for (const [key, entry] of this.entries) {
        if (entry.state !== "downloading" && entry.state !== "paused") {
          this.items.get(key)?.cancel();
          this.items.delete(key);
          this.samples.delete(key);
          this.entries.delete(key);
        }
      }
      this.scheduleBroadcast();
      return { ok: true };
    }
    const entry = this.entries.get(id);
    if (!entry) {
      return { ok: false, error: "下载任务不存在" };
    }
    const item = this.items.get(id);
    switch (action) {
      case "pause":
        item?.pause();
        entry.state = "paused";
        entry.speedBytesPerSec = 0;
        this.samples.delete(id);
        break;
      case "resume":
        item?.resume();
        entry.state = "downloading";
        break;
      case "cancel":
        item?.cancel();
        entry.state = "cancelled";
        entry.speedBytesPerSec = 0;
        this.items.delete(id);
        this.samples.delete(id);
        break;
      case "reveal":
        if (!entry.savePath || !fs.existsSync(entry.savePath)) {
          return { ok: false, error: "文件尚未生成" };
        }
        shell.showItemInFolder(entry.savePath);
        return { ok: true };
      case "open": {
        if (!entry.savePath || !fs.existsSync(entry.savePath)) {
          return { ok: false, error: "文件尚未生成" };
        }
        const error = await shell.openPath(entry.savePath);
        return { ok: !error, error: error || undefined };
      }
      case "remove":
        if (item && (entry.state === "downloading" || entry.state === "paused")) {
          item.cancel();
        }
        this.items.delete(id);
        this.samples.delete(id);
        this.entries.delete(id);
        break;
      default:
        return { ok: false, error: "不支持的下载动作" };
    }
    entry.updatedAt = Date.now();
    this.scheduleBroadcast();
    return { ok: true };
  }

  private async start(raw: unknown): Promise<{ ok: boolean; id?: string; error?: string }> {
    if (!raw || typeof raw !== "object") {
      return { ok: false, error: "下载参数格式不正确" };
    }
    const payload = raw as Record<string, unknown>;
    const url = typeof payload.url === "string" ? payload.url.trim() : "";
    if (!/^https?:\/\//i.test(url)) {
      return { ok: false, error: "只支持 http / https 下载地址" };
    }
    const request: DownloadStartRequest = {
      url,
      filename: typeof payload.filename === "string" ? payload.filename : undefined,
      saveDir:
        typeof payload.saveDir === "string"
          ? payload.saveDir
          : typeof payload.save_dir === "string"
            ? payload.save_dir
            : undefined,
      source: asSource(payload.source, "agent"),
    };
    if (this.options.forwardStart) {
      try {
        const result = await this.options.forwardStart(request);
        if (result?.ok) {
          return result;
        }
        if (result?.error && result.error !== "daemon-unavailable") {
          return result;
        }
      } catch {
        // 落到 Electron 原生下载通道。
      }
    }
    if (this.session) {
      try {
        this.session.downloadURL(url);
        return { ok: true };
      } catch (error) {
        return { ok: false, error: error instanceof Error ? error.message : String(error) };
      }
    }
    return { ok: false, error: "下载服务不可用" };
  }
}
