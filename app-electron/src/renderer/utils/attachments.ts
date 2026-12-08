/**
 * Unified zero-copy attachment helpers.
 *
 * A dropped / picked file that already lives on disk is handed to the agent as
 * its real absolute path. Nothing is ever copied into a Lunac cache directory:
 * the model reads the original file in place.
 */

const IMAGE_EXTENSIONS = new Set([
  "png",
  "jpg",
  "jpeg",
  "gif",
  "webp",
  "bmp",
  "svg",
  "ico",
  "avif",
]);

/** Strip Windows extended-length prefixes so tools see a normal absolute path. */
export function normalizeAttachmentPath(raw: string): string {
  if (typeof raw !== "string") {
    return "";
  }
  let value = raw.trim();
  if (!value) {
    return "";
  }
  if (value.startsWith("\\\\?\\UNC\\")) {
    value = `\\\\${value.slice("\\\\?\\UNC\\".length)}`;
  } else if (value.startsWith("\\\\?\\")) {
    value = value.slice("\\\\?\\".length);
  }
  return value.trim();
}

/**
 * Resolve the exact local absolute path of a dropped / picked `File`.
 * Zero-copy: the returned path points at the original file on disk.
 */
export function resolveDroppedFilePath(file: File): string {
  if (!file) {
    return "";
  }
  let fromBridge = "";
  try {
    fromBridge = window.lunac?.getPathForFile?.(file) ?? "";
  } catch {
    fromBridge = "";
  }
  const normalizedBridge = normalizeAttachmentPath(fromBridge);
  if (normalizedBridge) {
    return normalizedBridge;
  }
  const legacy = normalizeAttachmentPath((file as { path?: string }).path ?? "");
  if (legacy) {
    return legacy;
  }
  return normalizeAttachmentPath(file.name ?? "");
}

/** True when the path or bare file name carries a common image extension. */
export function isImageFilePath(pathOrName: string): boolean {
  if (typeof pathOrName !== "string") {
    return false;
  }
  const normalized = normalizeAttachmentPath(pathOrName);
  if (!normalized) {
    return false;
  }
  const dot = normalized.lastIndexOf(".");
  if (dot < 0 || dot === normalized.length - 1) {
    return false;
  }
  return IMAGE_EXTENSIONS.has(normalized.slice(dot + 1).toLowerCase());
}

/**
 * Render attachments for the agent prompt with the exact full path, so the
 * model opens the file directly instead of searching the disk for it.
 */
export function formatAttachmentContextForAgent(
  attachments: ReadonlyArray<{ path: string; name: string }>,
): string {
  if (!attachments || attachments.length === 0) {
    return "";
  }
  const lines = attachments
    .map((attachment) => {
      const exactPath = normalizeAttachmentPath(attachment?.path ?? "");
      const fallbackName = normalizeAttachmentPath(attachment?.name ?? "");
      return exactPath || fallbackName;
    })
    .filter((value) => value.length > 0);
  if (lines.length === 0) {
    return "";
  }
  if (lines.length === 1) {
    return `附件（请直接读取该绝对路径，无需搜索磁盘）：${lines[0]}`;
  }
  const body = lines.map((line, index) => `${index + 1}. ${line}`).join("\n");
  return `附件（请直接读取以下绝对路径，无需搜索磁盘）：\n${body}`;
}
