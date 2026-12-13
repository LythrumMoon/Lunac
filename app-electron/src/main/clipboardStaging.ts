/**
 * Clipboard image staging for chat attachments.
 *
 * A screenshot pasted into the composer has no disk path: `webUtils.getPathForFile`
 * returns `""` and the renderer only holds a data URL. The turn then reached the
 * agent as `- image.png` -- a bare name with no directory -- so the model searched
 * its own cwd (and the whole disk) instead of opening the file.
 *
 * The bytes are therefore written once, under their content hash, into
 * `<data root>/cache/media/clipboard/<hash>.<ext>` and the ABSOLUTE path travels
 * with the turn. That location is deliberate:
 *
 *   · it is NOT inside a workspace -- the user switches workspaces constantly and
 *     an attachment must not become unreadable the moment the bound folder changes;
 *   · it is the one directory `core-agent` exempts from the read guard
 *     (`is_clipboard_attachment_path`, CMD-119B), so `Read` / `OcrImage` /
 *     `ImageMeasure` can open the staged file at all;
 *   · the Rust daemon already stages `CF_DIB` screenshots there
 *     (`lunac-core::clipboard::staged_image_files`), so both paste routes share one
 *     rule instead of inventing a second cache.
 */

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

/** MIME -> extension. An unknown image type is refused rather than guessed. */
const IMAGE_MIME_EXT: Record<string, string> = {
  "image/png": "png",
  "image/jpeg": "jpg",
  "image/jpg": "jpg",
  "image/pjpeg": "jpg",
  "image/bmp": "bmp",
  "image/x-ms-bmp": "bmp",
  "image/webp": "webp",
  "image/gif": "gif",
  "image/tiff": "tiff",
  "image/avif": "avif",
  "image/x-icon": "ico",
  "image/vnd.microsoft.icon": "ico",
};

/** A pasted image larger than this is not staged; 32 MB is far past any clipboard. */
export const MAX_STAGED_IMAGE_BYTES = 32 * 1024 * 1024;

/** `<root>/cache/media/clipboard` -- the directory the agent may read (CMD-119B). */
export function clipboardStagingDir(root: string): string {
  return path.join(root, "cache", "media", "clipboard");
}

/** Extension for a supported image MIME, or `""` when the type is not an image. */
export function extensionForImageMime(mime: string): string {
  const key = mime.trim().toLowerCase();
  return IMAGE_MIME_EXT[key] ?? "";
}

/**
 * Decode the payload the renderer sends: either a full `data:<mime>;base64,...`
 * URL or a bare base64 body. Returns `null` for anything malformed or oversized.
 */
export function decodeImagePayload(data: string): Buffer | null {
  const raw = data.trim();
  if (!raw) {
    return null;
  }
  let body = raw;
  if (raw.startsWith("data:")) {
    const comma = raw.indexOf(",");
    if (comma < 0) {
      return null;
    }
    if (!raw.slice(0, comma).toLowerCase().includes(";base64")) {
      return null;
    }
    body = raw.slice(comma + 1);
  }
  if (!body) {
    return null;
  }
  let bytes: Buffer;
  try {
    bytes = Buffer.from(body, "base64");
  } catch {
    return null;
  }
  if (bytes.length === 0 || bytes.length > MAX_STAGED_IMAGE_BYTES) {
    return null;
  }
  return bytes;
}

/**
 * Write one pasted image into the clipboard cache and return its absolute path.
 *
 * Content-addressed: the same screenshot pasted twice reuses one file, which also
 * keeps a restored session pointing at a file that still exists. Writes go through
 * a `.tmp` sibling so a half-written BMP can never be read by the agent.
 */
export function stageClipboardImage(
  root: string,
  data: string,
  mime: string,
): string | null {
  const extension = extensionForImageMime(mime);
  if (!extension) {
    return null;
  }
  const bytes = decodeImagePayload(data);
  if (!bytes) {
    return null;
  }
  const hash = crypto.createHash("sha1").update(bytes).digest("hex").slice(0, 16);
  const dir = clipboardStagingDir(root);
  const target = path.join(dir, `${hash}.${extension}`);
  if (fs.existsSync(target)) {
    return target;
  }
  try {
    fs.mkdirSync(dir, { recursive: true });
    const tmp = `${target}.tmp`;
    fs.writeFileSync(tmp, bytes);
    fs.renameSync(tmp, target);
  } catch {
    return null;
  }
  return target;
}
