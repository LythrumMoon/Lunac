/**
 * Renderer-side daemon bridge for components that are not handed a
 * `DaemonClient` (the file picker, the preview panel and the packaged plugins).
 *
 * In a packaged Electron window the renderer is loaded from
 * `file://.../dist/renderer/index.html`, so a bare relative `fetch("/api/...")`
 * cannot reach the loopback daemon: `file://` has no HTTP origin and therefore
 * throws `TypeError: Failed to fetch`. It would also miss the mandatory
 * `Authorization: Bearer <token>` header. The only thing the preload bridge
 * guarantees is `window.lunac.getDaemon()`, which hands out the loopback
 * handshake `{ port, token, pid }`, so every request is built from that.
 *
 * Resolution order (kept identical for GET and POST):
 *  1. `window.lunac.getJson` / `window.lunac.postJson` when present (test mocks
 *     and any embedder that injects its own client).
 *  2. `window.lunac.getDaemon()` -> `http://127.0.0.1:<port><route>` + Bearer.
 *  3. A plain relative `fetch` for a dev browser tab without the preload.
 */

import type { DaemonHandshake } from "./types";
import type { FilePickerEntry, FilePickerListing, FilePickerQuickPath } from "../windows/chat/FilePickerModal";

/** The subset of the preload bridge this module understands. */
interface LunacBridgeHost {
  getJson?: <T>(route: string) => Promise<T>;
  postJson?: <T>(route: string, body: unknown) => Promise<T>;
  getDaemon?: () => Promise<DaemonHandshake & { url?: string }>;
}

function bridgeHost(): LunacBridgeHost | undefined {
  if (typeof window === "undefined") {
    return undefined;
  }
  return (window as unknown as { lunac?: LunacBridgeHost }).lunac;
}

/**
 * Error raised for a non-2xx daemon response. It keeps `status` first-class so
 * callers such as `FilePickerModal` can still detect `403` / `PERMISSION_DENIED`
 * exactly like they did with `DaemonError`.
 */
export class DaemonBridgeError extends Error {
  readonly status: number;
  readonly code?: string;
  readonly body: unknown;

  constructor(status: number, body: unknown, message?: string, code?: string) {
    super(message ?? `lunac-daemon request failed with ${status}`);
    this.name = "DaemonBridgeError";
    this.status = status;
    this.body = body;
    this.code = code;
  }
}

interface ResolvedTarget {
  url: string;
  headers: Record<string, string>;
}

async function resolveTarget(route: string): Promise<ResolvedTarget> {
  const headers: Record<string, string> = { Accept: "application/json" };
  const host = bridgeHost();
  const getDaemon = host?.getDaemon;
  if (typeof getDaemon === "function") {
    try {
      const handshake = await getDaemon();
      if (handshake && typeof handshake === "object") {
        const base =
          typeof handshake.url === "string" && handshake.url
            ? handshake.url.replace(/\/$/, "")
            : `http://127.0.0.1:${handshake.port}`;
        if (typeof handshake.token === "string" && handshake.token) {
          headers.Authorization = `Bearer ${handshake.token}`;
        }
        return { url: `${base}${route}`, headers };
      }
    } catch {
      // Fall through to a relative request; a plain browser tab has no daemon.
    }
  }
  return { url: route, headers };
}
function parseBody(text: string): unknown {
  if (text.length === 0) {
    return undefined;
  }
  try {
    return JSON.parse(text);
  } catch {
    return text;
  }
}

async function readResponse<T>(response: Response): Promise<T> {
  let payload: unknown;
  if (typeof response.text === "function") {
    payload = parseBody(await response.text());
  } else if (typeof response.json === "function") {
    payload = await response.json().catch(() => undefined);
  }
  if (!response.ok) {
    const record = (payload ?? {}) as { error?: unknown; message?: unknown; code?: unknown };
    const message =
      typeof record.error === "string"
        ? record.error
        : typeof record.message === "string"
          ? record.message
          : undefined;
    const code = typeof record.code === "string" ? record.code : undefined;
    throw new DaemonBridgeError(response.status, payload, message, code);
  }
  return payload as T;
}

/** GET JSON from the daemon, resolving the loopback handshake when available. */
export async function daemonGetJson<T = unknown>(route: string): Promise<T> {
  const host = bridgeHost();
  const injected = host?.getJson;
  if (typeof injected === "function") {
    const result = await injected<T>(route);
    return (result ?? ({} as T)) as T;
  }
  const { url, headers } = await resolveTarget(route);
  const response = await fetch(url, { headers });
  return readResponse<T>(response);
}

/** POST JSON to the daemon, resolving the loopback handshake when available. */
export async function daemonPostJson<T = unknown>(route: string, body?: unknown): Promise<T> {
  const host = bridgeHost();
  const injected = host?.postJson;
  if (typeof injected === "function") {
    const result = await injected<T>(route, body);
    return (result ?? ({} as T)) as T;
  }
  const { url, headers } = await resolveTarget(route);
  if (body !== undefined) {
    headers["Content-Type"] = "application/json";
  }
  const response = await fetch(url, {
    method: "POST",
    headers,
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  return readResponse<T>(response);
}

/**
 * 退出音乐插件时让 daemon 停播（`POST /api/music/pause`）。
 *
 * 隐藏窗口不会停掉 daemon 里的 rodio 播放线程，所以关窗 / 切走音乐插件时
 * 主动补一枪。短超时 + 永不抛错：daemon 不在或很慢都不能拖慢关窗。
 */
export async function pauseDaemonMusic(timeoutMs = 600): Promise<boolean> {
  const host = bridgeHost();
  if (host?.postJson) {
    try {
      await host.postJson("/api/music/pause", {});
      return true;
    } catch {
      return false;
    }
  }
  let timer: ReturnType<typeof setTimeout> | null = null;
  const controller = typeof AbortController === "undefined" ? null : new AbortController();
  if (controller) {
    timer = setTimeout(() => controller.abort(), timeoutMs);
  }
  try {
    const { url, headers } = await resolveTarget("/api/music/pause");
    const response = await fetch(url, {
      method: "POST",
      headers: { ...headers, "Content-Type": "application/json" },
      body: "{}",
      ...(controller ? { signal: controller.signal } : {}),
    });
    return response.ok;
  } catch {
    return false;
  } finally {
    if (timer !== null) {
      clearTimeout(timer);
    }
  }
}

interface RawListingEntry {
  name?: unknown;
  path?: unknown;
  isDir?: unknown;
  isDirectory?: unknown;
  dir?: unknown;
  size?: unknown;
  modified?: unknown;
  modifiedMs?: unknown;
}

interface RawListing {
  ok?: boolean;
  error?: string;
  code?: string;
  path?: unknown;
  parent?: unknown;
  entries?: unknown;
  quick?: unknown;
  drives?: unknown;
}

function normalizeQuick(value: unknown): FilePickerQuickPath[] | undefined {
  if (!Array.isArray(value)) {
    return undefined;
  }
  const out: FilePickerQuickPath[] = [];
  for (const item of value) {
    if (!item || typeof item !== "object") {
      continue;
    }
    const record = item as { label?: unknown; path?: unknown };
    if (typeof record.path !== "string" || !record.path) {
      continue;
    }
    out.push({
      label: typeof record.label === "string" && record.label ? record.label : record.path,
      path: record.path,
    });
  }
  return out.length > 0 ? out : undefined;
}

function normalizeEntries(value: unknown): FilePickerEntry[] {
  if (!Array.isArray(value)) {
    return [];
  }
  const out: FilePickerEntry[] = [];
  for (const item of value) {
    if (!item || typeof item !== "object") {
      continue;
    }
    const record = item as RawListingEntry;
    const path = typeof record.path === "string" ? record.path : "";
    const name =
      typeof record.name === "string" && record.name
        ? record.name
        : path.split(/[\\/]/).filter(Boolean).pop() ?? "";
    if (!path && !name) {
      continue;
    }
    const isDir =
      typeof record.isDir === "boolean"
        ? record.isDir
        : typeof record.isDirectory === "boolean"
          ? record.isDirectory
          : record.dir === true;
    const entry: FilePickerEntry = { name, path, isDir };
    if (typeof record.size === "number") {
      entry.size = record.size;
    }
    const modified =
      typeof record.modified === "number" ? record.modified : record.modifiedMs;
    if (typeof modified === "number") {
      entry.modified = modified;
    }
    out.push(entry);
  }
  return out;
}

/**
 * Lists one directory through the daemon and normalizes the response into the
 * `FilePickerListing` shape the modal consumes.
 */
export async function loadDaemonPickerEntries(path: string): Promise<FilePickerListing> {
  const raw = await daemonGetJson<RawListing>(`/api/core/fs/list?path=${encodeURIComponent(path)}`);
  const payload = (raw ?? {}) as RawListing;
  if (payload.ok === false) {
    throw new DaemonBridgeError(
      200,
      payload,
      payload.error ?? "无法读取目录",
      payload.code,
    );
  }
  return {
    path: typeof payload.path === "string" && payload.path ? payload.path : path,
    parent: typeof payload.parent === "string" ? payload.parent : null,
    entries: normalizeEntries(payload.entries),
    quick: normalizeQuick(payload.quick),
    drives: normalizeQuick(payload.drives),
  };
}

/**
 * 取一个本地媒体文件的原始字节（音乐插件本地播放的响度估算用）。
 *
 * 播放本身仍由 daemon 的 rodio 负责，这里只读一份分析数据：同一个 loopback
 * 基础地址 + Bearer token，只是期望二进制响应而不是 JSON。
 */
export async function daemonFetchBytes(route: string): Promise<Uint8Array | null> {
  try {
    const { url, headers } = await resolveTarget(route);
    const response = await fetch(url, { headers });
    if (!response.ok) {
      return null;
    }
    const buffer = await response.arrayBuffer();
    return buffer.byteLength > 0 ? new Uint8Array(buffer) : null;
  } catch {
    return null;
  }
}