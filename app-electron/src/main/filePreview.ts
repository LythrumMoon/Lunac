/**
 * File preview helpers shared by the `lunac:read-file-preview` IPC handler.
 *
 * Bug 8: `.bmp` files rendered as a blank box because a Win32 DIB dump (a
 * bitmap *without* the 14-byte `BM` container header) was sent to Chromium as
 * `data:image/bmp;base64,...`. Chromium only decodes a full BMP container, so
 * a DIB is wrapped in a synthesized header here and the payload is passed
 * through untouched when it is already a real BMP.
 */

import fs from "node:fs";

/** Container MIME for an image extension, or `null` for anything else. */
export function imageMimeForExtension(ext: string): string | null {
  switch (ext.toLowerCase()) {
    case ".png":
      return "image/png";
    case ".jpg":
    case ".jpeg":
    case ".jpe":
    case ".jfif":
      return "image/jpeg";
    case ".gif":
      return "image/gif";
    case ".webp":
      return "image/webp";
    case ".bmp":
    case ".dib":
      return "image/bmp";
    case ".avif":
      return "image/avif";
    case ".ico":
      return "image/x-icon";
    default:
      return null;
  }
}

/** Byte ceiling for the preview workspace's text viewer (`lunac:read-file-text`). */
export const FILE_TEXT_LIMIT_BYTES = 1024 * 1024;

/**
 * Byte ceiling for an inline image preview (`lunac:read-file-preview`).
 *
 * A 2K / 4K `.bmp` screenshot is tens of megabytes; the old 10 MB cut left the
 * attachment drawer with nothing to draw, which read as a black screen.
 */
export const MAX_IMAGE_PREVIEW_BYTES = 40 * 1024 * 1024;

/** Longest edge handed to the renderer; larger images are scaled down. */
export const IMAGE_PREVIEW_MAX_WIDTH = 640;

/** Target box for one preview downscale: the longest edge is capped. */
export interface PreviewTargetSize {
  width: number;
  height: number;
}

/**
 * Batch 6 (Attach-1): compute the size a preview copy should be re-encoded at.
 *
 * The longest edge — not just the width — drives the scale, so a tall skinny
 * screenshot is downscaled too. Returns `null` when the image already fits, so
 * callers skip the resize/re-encode pass entirely.
 */
export function previewTargetSize(
  size: PreviewTargetSize,
  maxEdge: number = IMAGE_PREVIEW_MAX_WIDTH,
): PreviewTargetSize | null {
  const width = Math.trunc(Number(size.width) || 0);
  const height = Math.trunc(Number(size.height) || 0);
  if (width <= 0 || height <= 0) {
    return null;
  }
  const cap = Math.max(1, Math.trunc(maxEdge));
  const longest = Math.max(width, height);
  if (longest <= cap) {
    return null;
  }
  const scale = cap / longest;
  return {
    width: Math.max(1, Math.round(width * scale)),
    height: Math.max(1, Math.round(height * scale)),
  };
}

/**
 * Bytes Chromium can actually decode for this extension.
 *
 * A `.bmp` that does not start with `BM` is a raw Win32 DIB dump: it gets the
 * 14-byte container header synthesized here. Everything else passes through.
 */
export function normalizeImageBytes(data: Uint8Array, ext: string): Uint8Array {
  const lower = ext.toLowerCase();
  if (lower === ".bmp" || lower === ".dib") {
    if (data[0] !== 0x42 || data[1] !== 0x4d) {
      return dibToBmpBuffer(data) ?? data;
    }
  }
  return data;
}

export interface FileTextPayload {
  kind: "text" | "binary" | "missing" | "directory";
  content: string;
  size: number;
  truncated: boolean;
}

/**
 * Whole-file text read for the preview workspace.
 *
 * `lunac:read-file-preview` stops at 4 KB because it feeds launcher thumbnails
 * and composer chips; opening a source file in the preview pane needs the real
 * body, so this reads up to `limit` bytes and reports truncation instead of
 * silently cutting the file at a quarter page.
 */
export function readFileTextSync(
  filePath: string,
  limit: number = FILE_TEXT_LIMIT_BYTES,
): FileTextPayload {
  if (!filePath || !fs.existsSync(filePath)) {
    return { kind: "missing", content: "", size: 0, truncated: false };
  }
  const stat = fs.statSync(filePath);
  if (stat.isDirectory()) {
    return { kind: "directory", content: "", size: 0, truncated: false };
  }
  const cap = Math.max(1, Math.trunc(limit));
  const length = Math.min(cap, stat.size);
  const fd = fs.openSync(filePath, "r");
  let slice: Buffer;
  try {
    const buf = Buffer.alloc(length);
    const read = fs.readSync(fd, buf, 0, length, 0);
    slice = buf.subarray(0, read);
  } finally {
    fs.closeSync(fd);
  }
  const truncated = stat.size > cap;
  // A NUL byte in the first block is the same heuristic `read-file-preview`
  // uses: the renderer cannot show binary noise as text.
  if (slice.includes(0)) {
    return {
      kind: "binary",
      content: `二进制文件 (${Math.max(1, Math.round(stat.size / 1024))} KB)`,
      size: stat.size,
      truncated: false,
    };
  }
  let content = slice.toString("utf8");
  if (content.charCodeAt(0) === 0xfeff) {
    content = content.slice(1);
  }
  return { kind: "text", content, size: stat.size, truncated };
}

/** True when the bytes start with the 14-byte `BM` bitmap container header. */
export function hasBmpHeader(data: Uint8Array): boolean {
  return data.length >= 14 && data[0] === 0x42 && data[1] === 0x4d; // "BM"
}

/** Decoded RGBA bitmap: `rgba` is straight RGBA (not premultiplied). */
export interface RgbaBitmap {
  width: number;
  height: number;
  rgba: Buffer;
}

/** Hard ceiling on either edge of a decoded BMP, to keep a hostile header from OOMing. */
const BMP_MAX_EDGE = 16384;
/** Hard ceiling on the pixel count (64 Mpx ≈ 256 MB RGBA) for the same reason. */
const BMP_MAX_PIXELS = 64 * 1024 * 1024;

/**
 * Batch 11: decode a 32-bit `BI_RGB` / `BI_BITFIELDS` BMP straight from bytes.
 *
 * Clipboard screenshots staged by the Win32 side are `BM` + 40-byte
 * `BITMAPINFOHEADER` + `bpp 32` + `compression 3 (BI_BITFIELDS)` with **every
 * alpha byte left at 0**. Electron's `nativeImage.createFromBuffer()` cannot
 * decode that flavour reliably on Windows and returns an empty image, and even
 * Chromium renders all-zero alpha as fully transparent — which read as a solid
 * black preview box. Decoding BGRA here and forcing alpha to 255 when the whole
 * bitmap declares itself transparent is what makes those previews visible.
 *
 * Returns `null` for anything that is not a 32-bit BMP (other depths keep the
 * native decoder) or that fails a bounds check.
 */
export function decodeBmp32ToRgba(bytes: Uint8Array): RgbaBitmap | null {
  // 14-byte file header + at least a 40-byte BITMAPINFOHEADER.
  if (bytes.length < 54 || bytes[0] !== 0x42 || bytes[1] !== 0x4d) {
    return null;
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const pixelOffset = view.getUint32(10, true);
  const headerSize = view.getUint32(14, true);
  if (headerSize < 40) {
    return null;
  }
  const rawWidth = view.getInt32(18, true);
  // A negative height means top-down: rows are stored first-row-first.
  const rawHeight = view.getInt32(22, true);
  const bitCount = view.getUint16(28, true);
  const compression = view.getUint32(30, true);
  if (bitCount !== 32 || (compression !== 0 && compression !== 3)) {
    return null;
  }
  const width = rawWidth;
  const topDown = rawHeight < 0;
  const height = Math.abs(rawHeight);
  if (width <= 0 || height <= 0) {
    return null;
  }
  if (width > BMP_MAX_EDGE || height > BMP_MAX_EDGE || width * height > BMP_MAX_PIXELS) {
    return null;
  }
  // 32bpp rows are always 4-byte aligned already; no padding term needed.
  const rowStride = width * 4;
  const needed = pixelOffset + rowStride * height;
  if (pixelOffset < 14 || needed > bytes.length) {
    return null;
  }
  const rgba = Buffer.alloc(rowStride * height);
  let sawAlpha = false;
  for (let y = 0; y < height; y += 1) {
    // Bottom-up rows are stored last-row-first, so the copy reverses the order.
    const srcRow = topDown ? y : height - 1 - y;
    let src = pixelOffset + srcRow * rowStride;
    let dst = y * rowStride;
    for (let x = 0; x < width; x += 1) {
      const b = bytes[src];
      const g = bytes[src + 1];
      const r = bytes[src + 2];
      const a = bytes[src + 3];
      if (a !== 0) {
        sawAlpha = true;
      }
      rgba[dst] = r;
      rgba[dst + 1] = g;
      rgba[dst + 2] = b;
      rgba[dst + 3] = a;
      src += 4;
      dst += 4;
    }
  }
  if (!sawAlpha) {
    // Whole bitmap is "transparent": Chromium would draw nothing. Treat it as opaque.
    for (let i = 3; i < rgba.length; i += 4) {
      rgba[i] = 255;
    }
  }
  return { width, height, rgba };
}

/**
 * Wrap a headerless Win32 DIB (`BITMAPINFOHEADER` or `BITMAPCOREHEADER`) in a
 * BMP container. Returns `null` for input that already has a header or that is
 * too short to describe a bitmap, so callers keep their existing fallback.
 */
export function dibToBmpBuffer(data: Uint8Array): Uint8Array | null {
  if (data.length < 16 || hasBmpHeader(data)) {
    return null;
  }
  const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
  const biSize = view.getUint32(0, true);
  let paletteEntries = 0;
  let paletteEntrySize = 4;
  let paletteOffset = 14 + biSize;
  if (biSize === 12) {
    // BITMAPCOREHEADER: 16-bit entries, bit count at offset 10.
    const bitCount = view.getUint16(10, true);
    paletteEntrySize = 3;
    paletteEntries = bitCount <= 8 ? 1 << bitCount : 0;
    paletteOffset = 14 + 12;
  } else if (biSize === 40 || biSize === 52 || biSize === 56 || biSize === 108 || biSize === 124) {
    const bitCount = view.getUint16(14, true);
    const compression = view.getUint32(16, true);
    const colorsUsed = view.getUint32(32, true);
    // Palette only exists for BI_RGB (0) / BI_BITFIELDS (3) with low depth.
    const palettized = bitCount <= 8 && (compression === 0 || compression === 3);
    paletteEntries = palettized ? colorsUsed || 1 << bitCount : 0;
  } else {
    return null;
  }
  const pixelOffset = paletteOffset + paletteEntries * paletteEntrySize;
  if (pixelOffset >= data.length) {
    return null;
  }
  const out = new Uint8Array(14 + data.length);
  const outView = new DataView(out.buffer);
  out[0] = 0x42; // B
  out[1] = 0x4d; // M
  outView.setUint32(2, out.length, true); // bfSize
  outView.setUint16(6, 0, true); // bfReserved1
  outView.setUint16(8, 0, true); // bfReserved2
  outView.setUint32(10, pixelOffset, true); // bfOffBits
  out.set(data, 14);
  return out;
}

/**
 * Content-Security-Policy for the renderer. `data:` images are required by the
 * attachment drawer previews (Bug 8), the toolbar icons and the tray previews.
 */
export const RENDERER_CSP = [
  "default-src 'self'",
  "img-src 'self' data: blob:",
  "media-src 'self' data: blob:",
  "font-src 'self' data:",
  "style-src 'self' 'unsafe-inline'",
  "script-src 'self' 'unsafe-inline' 'unsafe-eval'",
  "connect-src 'self' http://127.0.0.1:* http://localhost:* ws://127.0.0.1:* ws://localhost:*",
].join("; ");

/** `true` when a CSP string allows `data:` images. */
export function cspAllowsDataImages(csp: string): boolean {
  return /img-src[^;]*\bdata:/.test(csp);
}
