/**
 * 附件领域逻辑：类型 / MIME 判定、大小校验与零拷贝预览读取。
 */

import { useEffect, useState } from "react";
import { daemonPostJson } from "../../../api/daemonBridge";
import { CODE_EXTENSIONS, extensionOfFile } from "./fileGlyphs";
import type { InputAttachment } from "./types";

const IMAGE_EXTENSIONS = new Set([
  ".png",
  ".jpg",
  ".jpeg",
  ".gif",
  ".bmp",
  ".webp",
  ".svg",
  ".ico",
  ".tif",
  ".tiff",
]);

export function isImagePath(path: string): boolean {
  const lower = path.trim().toLowerCase();
  const dot = lower.lastIndexOf(".");
  return dot >= 0 && IMAGE_EXTENSIONS.has(lower.slice(dot));
}

/**
 * 修复 1.2：按扩展名推断精确 MIME。以前统一写 `"image/*"`，下游把附件交给
 * 模型时无法判断真实类型，缩略图路径与 `path` 也对不上，图片在对话里显示成
 * 一个打不开的通配符附件。未知扩展名返回 `undefined`（不猜）。
 */
const IMAGE_MIME_BY_EXTENSION: Record<string, string> = {
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".webp": "image/webp",
  ".bmp": "image/bmp",
  ".gif": "image/gif",
  ".svg": "image/svg+xml",
  ".ico": "image/x-icon",
  ".tif": "image/tiff",
  ".tiff": "image/tiff",
};

export function imageMimeForPath(path: string): string | undefined {
  const lower = path.trim().toLowerCase();
  const dot = lower.lastIndexOf(".");
  if (dot < 0) {
    return undefined;
  }
  return IMAGE_MIME_BY_EXTENSION[lower.slice(dot)];
}

export function attachmentLabel(attachment: InputAttachment): string {
  if (attachment.name) {
    return attachment.name;
  }
  const normalized = attachment.path.replace(/\\/g, "/");
  const parts = normalized.split("/");
  return parts[parts.length - 1] || attachment.path;
}

/**
 * Image detection for dropped / pasted items: the MIME type and the data URL
 * win over the extension, so a screenshot pasted straight from the clipboard
 * still renders as a thumbnail.
 */
export function isImageAttachment(attachment: InputAttachment): boolean {
  const mime = attachment.mime?.trim().toLowerCase() ?? "";
  if (mime.startsWith("image/")) {
    return true;
  }
  const src = attachment.src?.trim().toLowerCase() ?? "";
  if (src.startsWith("data:image/")) {
    return true;
  }
  return isImagePath(attachment.path);
}

/** Thumbnail source: the in-memory data URL when present, else the file URL. */
export function attachmentSrc(attachment: InputAttachment): string {
  return attachment.src && attachment.src.trim() ? attachment.src : fileUrl(attachment.path);
}

/* ------------------------------------------------------------------ */
/* Batch 5：附件大小保护 / 同类型分类（纯函数，可单测）                */
/* ------------------------------------------------------------------ */

/** 单个附件上限：20 MB。 */
export const ATTACHMENT_MAX_SINGLE_BYTES = 20 * 1024 * 1024;
/** 一次对话里全部附件（已有 + 新增）的总上限：50 MB。 */
export const ATTACHMENT_MAX_TOTAL_BYTES = 50 * 1024 * 1024;

/** 人类可读大小：`1.4 MB` / `820 KB` / `12 B`。 */
export function formatByteSize(bytes: number): string {
  const value = Number.isFinite(bytes) && bytes > 0 ? bytes : 0;
  if (value < 1024) {
    return `${Math.round(value)} B`;
  }
  const kb = value / 1024;
  if (kb < 1024) {
    return `${Math.round(kb)} KB`;
  }
  const mb = kb / 1024;
  return `${Number(mb.toFixed(1))} MB`;
}

/** 附件分类：图片 / 代码 / 文档 / 其它。 */
export type AttachmentCategory = "image" | "code" | "document" | "other";

const DOCUMENT_EXTENSIONS = new Set([
  "pdf","doc","docx","txt","md","markdown","rtf","odt","pages","epub",
  "ppt","pptx","key","xls","xlsx","csv","tsv","ods","numbers","log",
]);

/** 按扩展名 / MIME 把附件落到四个类别之一。 */
export function attachmentCategory(attachment: InputAttachment): AttachmentCategory {
  if (isImageAttachment(attachment)) {
    return "image";
  }
  const ext = extensionOfFile(attachment.path) || extensionOfFile(attachment.name ?? "");
  if (CODE_EXTENSIONS.has(ext)) {
    return "code";
  }
  if (DOCUMENT_EXTENSIONS.has(ext)) {
    return "document";
  }
  return "other";
}

/**
 * Batch 5：按类别分组，保持首次出现的类别顺序与组内顺序，便于渲染叠卡。
 */
export function groupAttachmentsByCategory(
  attachments: readonly InputAttachment[],
): Array<{ category: AttachmentCategory; items: InputAttachment[] }> {
  const order: AttachmentCategory[] = [];
  const buckets = new Map<AttachmentCategory, InputAttachment[]>();
  for (const attachment of attachments) {
    const category = attachmentCategory(attachment);
    const bucket = buckets.get(category);
    if (bucket) {
      bucket.push(attachment);
    } else {
      buckets.set(category, [attachment]);
      order.push(category);
    }
  }
  return order.map((category) => ({
    category,
    items: buckets.get(category) ?? [],
  }));
}

export interface AttachmentSizeCheck {
  /** 通过大小校验、可以加入的附件。 */
  accepted: InputAttachment[];
  /** 被拦下的附件（超单文件 20 MB 或累计超 50 MB）。 */
  rejected: InputAttachment[];
  /** 友好的中文提示；全部通过时为空串。 */
  message: string;
}

/**
 * Batch 5：附件大小保护。
 *
 * 单文件 > 20 MB 直接拦下；`existing` + 本次新增的累计大小 > 50 MB 时，只
 * 接收还能装下的那些，其余拦下并给出提示，绝不撤销已有附件。
 */
export function validateAttachmentSizes(
  existing: readonly InputAttachment[],
  incoming: readonly InputAttachment[],
): AttachmentSizeCheck {
  const sizeOf = (attachment: InputAttachment): number =>
    typeof attachment.size === "number" && Number.isFinite(attachment.size) && attachment.size > 0
      ? attachment.size
      : 0;

  const accepted: InputAttachment[] = [];
  const rejected: InputAttachment[] = [];
  let total = existing.reduce((sum, item) => sum + sizeOf(item), 0);
  let oversizeCount = 0;
  let overTotalCount = 0;

  for (const attachment of incoming) {
    const size = sizeOf(attachment);
    if (size > ATTACHMENT_MAX_SINGLE_BYTES) {
      rejected.push(attachment);
      oversizeCount += 1;
      continue;
    }
    if (total + size > ATTACHMENT_MAX_TOTAL_BYTES) {
      rejected.push(attachment);
      overTotalCount += 1;
      continue;
    }
    total += size;
    accepted.push(attachment);
  }

  const parts: string[] = [];
  if (oversizeCount > 0) {
    parts.push(
      `${oversizeCount} 个附件超过单文件 ${formatByteSize(ATTACHMENT_MAX_SINGLE_BYTES)} 上限，已忽略`,
    );
  }
  if (overTotalCount > 0) {
    parts.push(
      `${overTotalCount} 个附件超过总大小 ${formatByteSize(ATTACHMENT_MAX_TOTAL_BYTES)} 上限，已忽略`,
    );
  }
  return { accepted, rejected, message: parts.length > 0 ? `${parts.join("；")}。` : "" };
}

/**
 * Batch 5：在系统文件管理器里定位附件。
 *
 * 顺序：显式回调 → `window.lunac.revealInFolder`（主进程原生
 * `shell.showItemInFolder`）→ daemon `/api/core/fs/reveal`。
 */
export function revealAttachmentInFileManager(path: string): void {
  const target = path.trim();
  if (!target) {
    return;
  }
  const bridge = (
    window as unknown as { lunac?: { revealInFolder?: (path: string) => Promise<boolean> } }
  ).lunac;
  if (bridge?.revealInFolder) {
    void bridge.revealInFolder(target).catch((cause: unknown) => {
      console.warn("[chat] revealInFolder 失败", cause);
    });
    return;
  }
  void daemonPostJson("/api/core/fs/reveal", { path: target }).catch((cause: unknown) => {
    console.warn("[chat] fs/reveal 失败", cause);
  });
}


/**
 * Electron puts the real absolute path on the dropped `File`; the plain name is
 * only a fallback for the browser sandbox.
 */
export function droppedFilePath(file: File): string {
  return normalizeLocalPath(resolveLocalFilePath(file)) || file.name;
}

/**
 * Exact absolute disk path for a dropped or pasted `File`.
 *
 * The preload bridge (`getPathForFile`) wins because it is the only source that
 * is correct in a sandboxed renderer; Electron's `File.path` is the fallback.
 * Returns `""` for a pure in-memory file (a pasted screenshot), which is the
 * only case that may be staged as a data URL.
 */
export function resolveLocalFilePath(file: File): string {
  const bridge = (
    window as unknown as {
      lunac?: { getPathForFile?: (f: File) => string };
    }
  ).lunac?.getPathForFile;
  let resolved = "";
  if (typeof bridge === "function") {
    try {
      resolved = bridge(file) ?? "";
    } catch {
      resolved = "";
    }
  }
  if (!resolved) {
    const withPath = file as File & { path?: string };
    resolved = typeof withPath.path === "string" ? withPath.path : "";
  }
  return resolved.trim();
}

/**
 * Drop the Windows extended-length prefix (`\\?\`, `\\?\UNC\`) so the path the
 * model receives is the plain one it can open in a single `Read` step.
 */
export function normalizeLocalPath(path: string): string {
  const value = path.trim().replace(/^"+|"+$/g, "");
  if (!value) {
    return "";
  }
  const unc = /^\\\\\?\\UNC\\(.+)$/i.exec(value);
  if (unc) {
    return `\\\\${unc[1]}`;
  }
  const plain = /^\\\\\?\\(.+)$/i.exec(value);
  if (plain) {
    return plain[1];
  }
  return value;
}

function readFileAsDataUrl(file: File): Promise<string | null> {
  if (typeof FileReader === "undefined") {
    return Promise.resolve(null);
  }
  return new Promise((resolve) => {
    const reader = new FileReader();
    reader.onload = () => resolve(typeof reader.result === "string" ? reader.result : null);
    reader.onerror = () => resolve(null);
    reader.readAsDataURL(file);
  });
}

/**
 * Persist a path-less pasted image and return its absolute disk path.
 *
 * A clipboard screenshot carries no path, so the turn used to reach the agent as
 * `- image.png` and the model searched its own folder for a file that was never
 * there. The main process writes the bytes into `cache/media/clipboard/` and hands
 * back the absolute path; the copy lives outside every workspace, so switching the
 * bound folder never orphans an attachment. Returns `""` when the bridge is absent
 * (browser / test harness) or the write fails, leaving the old fallback in place.
 */
export async function stagePastedImage(dataUrl: string, mime: string): Promise<string> {
  const bridge = (
    window as unknown as {
      lunac?: {
        stageClipboardImage?: (payload: {
          data: string;
          mime: string;
        }) => Promise<string | null>;
      };
    }
  ).lunac?.stageClipboardImage;
  if (typeof bridge !== "function" || !dataUrl || !mime) {
    return "";
  }
  try {
    const staged = await bridge({ data: dataUrl, mime });
    return typeof staged === "string" ? staged.trim() : "";
  } catch {
    return "";
  }
}

/**
 * 模块 5：把跨窗口预填带来的文件路径转成 composer 附件。图片用现有的
 * `readLocalImagePreview` 生成缩略图，读不到时退回 `file://` 兜底。
 */
export async function attachmentsFromPaths(
  paths: readonly string[],
  stamp = Date.now(),
): Promise<InputAttachment[]> {
  const next: InputAttachment[] = [];
  for (const [index, raw] of paths.entries()) {
    const path = normalizeLocalPath(raw);
    if (!path) {
      continue;
    }
    const name = path.split(/[\\/]/).pop() || path;
    const attachment: InputAttachment = {
      id: `prefill-${stamp}-${index}`,
      path,
      name,
    };
    if (isImagePath(path)) {
      // 修复 1.2：精确 MIME，绝不写通配符 `image/*`；`src` 优先用真实缩略图。
      const mime = imageMimeForPath(path);
      if (mime) {
        attachment.mime = mime;
      }
      const preview = await readLocalImagePreview(path);
      if (preview) {
        attachment.src = preview;
      }
    }
    next.push(attachment);
  }
  return next;
}

/**
 * Turn dropped or pasted `File` objects into composer attachments. Every file
 * type is accepted; images additionally carry a data URL so the thumbnail shows
 * up immediately.
 */
export async function attachmentsFromFiles(
  files: readonly File[],
  stamp = Date.now(),
): Promise<InputAttachment[]> {
  const next: InputAttachment[] = [];
  for (const [index, file] of files.entries()) {
    // Zero-copy: keep the real absolute path; only a file with NO disk path (a
    // pasted screenshot) falls back to its bare name plus a data URL.
    const path = droppedFilePath(file);
    const mime = file.type || undefined;
    const attachment: InputAttachment = {
      id: `att-${stamp}-${index}`,
      path,
      name: file.name || path,
      mime,
      size: typeof file.size === "number" ? file.size : undefined,
    };
    const hasDiskPath = normalizeLocalPath(path).length > 0 && path !== file.name;
    if (hasDiskPath) {
      // Nothing is copied into a Lunac folder: the model reads the original.
      next.push(attachment);
      continue;
    }
    if (mime?.toLowerCase().startsWith("image/")) {
      const src = await readFileAsDataUrl(file);
      if (src) {
        attachment.src = src;
        // No disk path: stage the bytes so the attachment carries a real absolute
        // path into the prompt instead of a bare `image.png`.
        const staged = await stagePastedImage(src, mime);
        if (staged) {
          attachment.path = staged;
        }
      }
    }
    next.push(attachment);
  }
  return next;
}

/** Files carried by a paste: clipboard items first, then the plain file list. */
export function filesFromClipboard(data: DataTransfer | null | undefined): File[] {
  if (!data) {
    return [];
  }
  const files: File[] = [];
  for (const item of Array.from(data.items ?? [])) {
    if (item.kind !== "file") {
      continue;
    }
    const file = item.getAsFile();
    if (file) {
      files.push(file);
    }
  }
  if (files.length === 0) {
    files.push(...Array.from(data.files ?? []));
  }
  return files;
}

export function fileUrl(path: string): string {
  const normalized = path.replace(/\\/g, "/");
  return `file:///${encodeURI(normalized).replace(/#/g, "%23")}`;
}

/** Exact square thumbnail size shared by the composer and the stream. */
export const ATTACHMENT_THUMB_SIZE = 42;

/**
 * Lazily read a zero-copy local image through the preload bridge. Returns
 * `null` when the file cannot be read (or the bridge is unavailable), so the
 * caller keeps its `file://` fallback instead of breaking the thumbnail.
 */
export async function readLocalImagePreview(path: string): Promise<string | null> {
  const target = path.trim();
  if (!target || /^(data|blob|https?):/i.test(target)) {
    return null;
  }
  const bridge = (
    window as unknown as {
      lunac?: { readFilePreview?: (path: string) => Promise<unknown> | unknown };
    }
  ).lunac?.readFilePreview;
  if (typeof bridge !== "function") {
    return null;
  }
  try {
    const result = await bridge(target);
    // Batch 1: the preload bridge resolves `{ kind, content, size }`, not a bare
    // string. Reading only strings made every local image (`.bmp` included)
    // preview as a blank box. Both shapes are accepted.
    if (typeof result === "string") {
      return result.trim() ? result : null;
    }
    if (result && typeof result === "object") {
      const payload = result as { kind?: unknown; content?: unknown };
      if (payload.kind === "image" && typeof payload.content === "string") {
        return payload.content.trim() ? payload.content : null;
      }
    }
    return null;
  } catch {
    return null;
  }
}

/**
 * Real preview source for one composer attachment: the in-memory data URL
 * first, then a lazy bridge read of the local file, then the `file://` URL.
 */
export function useAttachmentPreviewSrc(attachment: InputAttachment): string {
  const immediate = attachmentSrc(attachment);
  const hasInline = Boolean(attachment.src && attachment.src.trim());
  const [loaded, setLoaded] = useState<string | null>(null);
  useEffect(() => {
    if (hasInline) {
      setLoaded(null);
      return;
    }
    let alive = true;
    void readLocalImagePreview(attachment.path).then((value) => {
      if (alive && value) {
        setLoaded(value);
      }
    });
    return () => {
      alive = false;
    };
  }, [hasInline, attachment.path]);
  return loaded ?? immediate;
}
