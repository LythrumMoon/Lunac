/**
 * Image data-URL helper shared by the file-preview IPC handlers.
 */
import { nativeImage } from "electron";
import { IMAGE_PREVIEW_MAX_WIDTH, decodeBmp32ToRgba, previewTargetSize } from "../filePreview";



/**
 * Decode the image bytes with Electron's bundled decoder and re-encode them as
 * a small PNG data URL.
 *
 * A 2K / 4K `.bmp` screenshot is a multi-megabyte base64 string that stalls the
 * renderer's `<img>`; scaling to 640px keeps the drawer preview instant. Returns
 * `null` when the bytes cannot be decoded or would not get smaller, so the
 * caller keeps its original-MIME fallback.
 */
export function lightImageDataUrl(bytes: Uint8Array): string | null {
  try {
    let image = nativeImage.createFromBuffer(Buffer.from(bytes));
    if (image.isEmpty()) {
      // Batch 11: a 32-bit `BI_BITFIELDS` clipboard BMP (all alpha bytes 0)
      // defeats the native decoder on Windows and used to fall through as a
      // solid black data URL. Decode BGRA by hand, force opaque alpha, then
      // hand Electron a bitmap it can re-encode as PNG.
      const decoded = decodeBmp32ToRgba(bytes);
      if (!decoded) {
        return null;
      }
      image = nativeImage.createFromBitmap(decoded.rgba, {
        width: decoded.width,
        height: decoded.height,
      });
      if (image.isEmpty()) {
        return null;
      }
    }
    // Batch 6（Attach-1）：按最长边（不只是宽度）等比缩放，高瘦截图也能缩；
    // BMP 解码后是位图，`toPNG()` 才压得出轻量 payload。
    const target = previewTargetSize(image.getSize(), IMAGE_PREVIEW_MAX_WIDTH);
    const light = target
      ? image.resize({ width: target.width, height: target.height, quality: "good" })
      : image;
    const png = light.toPNG();
    if (!png || png.length === 0) {
      return null;
    }
    return `data:image/png;base64,${png.toString("base64")}`;
  } catch {
    return null;
  }
}
