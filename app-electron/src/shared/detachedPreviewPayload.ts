/**
 * F4: payload contract shared by the main process's detached preview window
 * controller and the renderer's `DetachedPreviewWindow` route. Kept pure (no
 * Electron, no DOM) so both sides and vitest can import it safely.
 */

/** Window kind advertised to the preload via `--lunac-window-kind=`. */
export const DETACHED_WINDOW_KIND = "preview-detached";
/** Default size of a torn-out preview window (DIP). */
export const DETACHED_DEFAULT_SIZE = { width: 960, height: 680 } as const;
/** Keep the frameless title bar / content usable on small displays. */
export const DETACHED_MIN_SIZE = { width: 420, height: 320 } as const;

/** Tab payload transferred from the main window into the detached one. */
export interface DetachedPreviewPayload {
  path?: string;
  title: string;
  kind: string;
  url?: string;
  line?: number;
  /**
   * Release point in CSS pixels of the main window's content. Optional so the
   * context-menu fallback (no drag) still opens a sensible window.
   */
  x?: number;
  y?: number;
}

/** Serialize the payload into the `preview-detached?` query string. */
export function detachedQuery(payload: DetachedPreviewPayload): string {
  const params = new URLSearchParams();
  params.set("title", String(payload.title ?? ""));
  params.set("kind", String(payload.kind ?? "file"));
  if (payload.path) {
    params.set("path", payload.path);
  }
  if (payload.url) {
    params.set("url", payload.url);
  }
  if (typeof payload.line === "number" && Number.isFinite(payload.line) && payload.line > 0) {
    params.set("line", String(Math.floor(payload.line)));
  }
  return params.toString();
}

/** Full hash route (`/preview-detached?...`) for a payload. */
export function detachedHash(payload: DetachedPreviewPayload): string {
  return `/preview-detached?${detachedQuery(payload)}`;
}

/** Parse the hash query back out inside the detached window's renderer. */
export function parseDetachedPayload(hash: string): DetachedPreviewPayload {
  const raw = (hash ?? "").replace(/^#/, "");
  const queryAt = raw.indexOf("?");
  const params = new URLSearchParams(queryAt >= 0 ? raw.slice(queryAt + 1) : "");
  const lineRaw = Number.parseInt(params.get("line") ?? "", 10);
  return {
    path: params.get("path") ?? "",
    title: params.get("title") ?? params.get("path") ?? "预览",
    kind: params.get("kind") ?? "file",
    url: params.get("url") ?? "",
    line: Number.isFinite(lineRaw) && lineRaw > 0 ? lineRaw : undefined,
  };
}

/** Accept only string-typed title/kind and finite coordinates. */
export function normalizeDetachedPayload(raw: unknown): DetachedPreviewPayload | null {
  if (!raw || typeof raw !== "object") {
    return null;
  }
  const record = raw as Record<string, unknown>;
  const path = typeof record.path === "string" ? record.path : "";
  const url = typeof record.url === "string" ? record.url : "";
  const kind = typeof record.kind === "string" && record.kind ? record.kind : "file";
  const title =
    typeof record.title === "string" && record.title.trim()
      ? record.title
      : path || url || "预览";
  if (!path && !url) {
    return null;
  }
  const line =
    typeof record.line === "number" && Number.isFinite(record.line) ? record.line : undefined;
  const x = typeof record.x === "number" && Number.isFinite(record.x) ? record.x : undefined;
  const y = typeof record.y === "number" && Number.isFinite(record.y) ? record.y : undefined;
  return { path, url, kind, title, line, x, y };
}

/** Key identifying the detached window that owns one tab payload. */
export function detachedKey(payload: DetachedPreviewPayload): string {
  return `${payload.kind}|${payload.path ?? ""}|${payload.url ?? ""}|${payload.title}`;
}
