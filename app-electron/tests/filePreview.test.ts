import { describe, expect, it } from "vitest";

import {
  IMAGE_PREVIEW_MAX_WIDTH,
  MAX_IMAGE_PREVIEW_BYTES,
  decodeBmp32ToRgba,
  dibToBmpBuffer,
  imageMimeForExtension,
  normalizeImageBytes,
  previewTargetSize,
} from "../src/main/filePreview";

/** Minimal headerless BITMAPINFOHEADER DIB (24bpp, 2x2 pixels). */
function tinyDib(): Uint8Array {
  const header = new Uint8Array(40);
  const view = new DataView(header.buffer);
  view.setUint32(0, 40, true); // biSize = BITMAPINFOHEADER
  view.setInt32(4, 2, true); // biWidth
  view.setInt32(8, 2, true); // biHeight
  view.setUint16(12, 1, true); // biPlanes
  view.setUint16(14, 24, true); // biBitCount — no palette
  view.setUint32(16, 0, true); // BI_RGB
  const pixels = new Uint8Array(16);
  const out = new Uint8Array(header.length + pixels.length);
  out.set(header, 0);
  out.set(pixels, header.length);
  return out;
}

describe("imageMimeForExtension", () => {
  it("maps .bmp and .dib to the BMP container MIME", () => {
    expect(imageMimeForExtension(".bmp")).toBe("image/bmp");
    expect(imageMimeForExtension(".DIB")).toBe("image/bmp");
    expect(imageMimeForExtension(".bmp")).not.toBe("image/*");
  });

  it("returns null for unknown extensions instead of guessing", () => {
    expect(imageMimeForExtension(".unknown")).toBeNull();
    expect(imageMimeForExtension("")).toBeNull();
  });
});

describe("dibToBmpBuffer", () => {
  it("wraps a headerless DIB in a real BM container Chromium can decode", () => {
    const dib = tinyDib();
    const bmp = dibToBmpBuffer(dib);
    expect(bmp).not.toBeNull();
    expect(bmp!.length).toBe(dib.length + 14);
    expect(bmp![0]).toBe(0x42);
    expect(bmp![1]).toBe(0x4d);
    // bfSize covers the whole synthesized file, bfOffBits points past the headers.
    expect(new DataView(bmp!.buffer).getUint32(2, true)).toBe(dib.length + 14);
    expect(new DataView(bmp!.buffer).getUint32(10, true)).toBe(40 + 14);
  });

  it("refuses input that already carries a BM header", () => {
    const alreadyBmp = new Uint8Array(64);
    alreadyBmp[0] = 0x42;
    alreadyBmp[1] = 0x4d;
    expect(dibToBmpBuffer(alreadyBmp)).toBeNull();
  });

  it("refuses bytes too short to describe a bitmap", () => {
    expect(dibToBmpBuffer(new Uint8Array(8))).toBeNull();
  });
});

describe("normalizeImageBytes", () => {
  it("turns a .dib dump into a decodable BMP and leaves real BMPs untouched", () => {
    const dib = tinyDib();
    const fixed = normalizeImageBytes(dib, ".dib");
    expect(fixed[0]).toBe(0x42);
    expect(fixed[1]).toBe(0x4d);

    const bmp = fixed;
    expect(normalizeImageBytes(bmp, ".bmp")).toBe(bmp);
  });

  it("passes non-BMP formats straight through", () => {
    const png = new Uint8Array([0x89, 0x50, 0x4e, 0x47]);
    expect(normalizeImageBytes(png, ".png")).toBe(png);
  });
});

describe("previewTargetSize", () => {
  it("caps a 4K .bmp screenshot by its longest edge", () => {
    expect(previewTargetSize({ width: 3840, height: 2160 })).toEqual({
      width: 640,
      height: 360,
    });
  });

  it("downscales a tall skinny capture by height, not width", () => {
    expect(previewTargetSize({ width: 200, height: 1280 })).toEqual({
      width: 100,
      height: 640,
    });
  });

  it("returns null when the image already fits so the caller skips the resize", () => {
    expect(previewTargetSize({ width: IMAGE_PREVIEW_MAX_WIDTH, height: 400 })).toBeNull();
    expect(previewTargetSize({ width: 320, height: 200 })).toBeNull();
  });

  it("returns null for degenerate sizes instead of dividing by zero", () => {
    expect(previewTargetSize({ width: 0, height: 0 })).toBeNull();
    expect(previewTargetSize({ width: -4, height: 100 })).toBeNull();
  });
});

describe("MAX_IMAGE_PREVIEW_BYTES", () => {
  it("keeps a multi-megabyte .bmp screenshot inside the ceiling", () => {
    expect(MAX_IMAGE_PREVIEW_BYTES).toBeGreaterThanOrEqual(32 * 1024 * 1024);
  });
});

/**
 * Build a 32-bit `BI_BITFIELDS` BMP matching what the Win32 clipboard dumper
 * writes: `BM` + 40-byte BITMAPINFOHEADER + masks + BGRA rows.
 */
function bmp32(
  width: number,
  height: number,
  options: { topDown?: boolean; alpha?: number } = {},
): Uint8Array {
  const alpha = options.alpha ?? 0;
  const headerSize = 40;
  const pixelOffset = 14 + headerSize;
  const rowStride = width * 4;
  const out = new Uint8Array(pixelOffset + rowStride * height);
  const view = new DataView(out.buffer);
  out[0] = 0x42; // B
  out[1] = 0x4d; // M
  view.setUint32(2, out.length, true); // bfSize
  view.setUint32(10, pixelOffset, true); // bfOffBits
  view.setUint32(14, headerSize, true); // biSize
  view.setInt32(18, width, true); // biWidth
  view.setInt32(22, options.topDown ? -height : height, true); // biHeight
  view.setUint16(26, 1, true); // biPlanes
  view.setUint16(28, 32, true); // biBitCount
  view.setUint32(30, 3, true); // BI_BITFIELDS
  view.setUint32(34, out.length - pixelOffset, true); // biSizeImage
  for (let y = 0; y < height; y += 1) {
    for (let x = 0; x < width; x += 1) {
      const at = pixelOffset + y * rowStride + x * 4;
      out[at] = 0x30 + x; // B
      out[at + 1] = 0x40 + y; // G
      out[at + 2] = 0x50; // R
      out[at + 3] = alpha;
    }
  }
  return out;
}

describe("decodeBmp32ToRgba", () => {
  it("decodes an all-zero-alpha BI_BITFIELDS BMP as opaque RGBA", () => {
    const decoded = decodeBmp32ToRgba(bmp32(3, 2));
    expect(decoded).not.toBeNull();
    expect(decoded!.width).toBe(3);
    expect(decoded!.height).toBe(2);
    expect(decoded!.rgba.length).toBe(3 * 2 * 4);
    // Every alpha byte is forced opaque, so Chromium draws instead of black.
    for (let i = 3; i < decoded!.rgba.length; i += 4) {
      expect(decoded!.rgba[i]).toBe(255);
    }
    // Bottom-up storage: the first output row is the last stored row (y = 1).
    expect(Array.from(decoded!.rgba.subarray(0, 4))).toEqual([0x50, 0x40 + 1, 0x30, 255]);
    // Last output row is stored row 0.
    const last = decoded!.rgba.length - 4;
    expect(Array.from(decoded!.rgba.subarray(last, last + 4))).toEqual([0x50, 0x40, 0x30 + 2, 255]);
  });

  it("decodes a top-down (negative height) BMP with rows in stored order", () => {
    const decoded = decodeBmp32ToRgba(bmp32(2, 2, { topDown: true, alpha: 0 }));
    expect(decoded).not.toBeNull();
    expect(decoded!.height).toBe(2);
    // Top-down: output row 0 is stored row 0 (y = 0), so no vertical flip.
    expect(Array.from(decoded!.rgba.subarray(0, 4))).toEqual([0x50, 0x40, 0x30, 255]);
    const last = decoded!.rgba.length - 4;
    expect(Array.from(decoded!.rgba.subarray(last, last + 4))).toEqual([0x50, 0x41, 0x31, 255]);
  });

  it("keeps a real alpha channel when at least one pixel is opaque", () => {
    const bytes = bmp32(1, 1, { alpha: 128 });
    const decoded = decodeBmp32ToRgba(bytes);
    expect(decoded?.rgba[3]).toBe(128);
  });

  it("refuses non-32-bit, truncated and hostile headers instead of reading out of bounds", () => {
    const good = bmp32(2, 2);
    expect(decodeBmp32ToRgba(good.subarray(0, good.length - 4))).toBeNull();
    expect(decodeBmp32ToRgba(new Uint8Array(8))).toBeNull();
    const png = new Uint8Array([0x89, 0x50, 0x4e, 0x47]);
    expect(decodeBmp32ToRgba(png)).toBeNull();
    const hostile = bmp32(2, 2);
    new DataView(hostile.buffer).setInt32(18, 0x7fffffff, true);
    expect(decodeBmp32ToRgba(hostile)).toBeNull();
  });
});
