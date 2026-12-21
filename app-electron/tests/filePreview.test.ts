import { describe, expect, it } from "vitest";

import {
  IMAGE_PREVIEW_MAX_WIDTH,
  MAX_IMAGE_PREVIEW_BYTES,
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
