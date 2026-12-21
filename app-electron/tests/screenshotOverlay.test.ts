// @vitest-environment jsdom
import { describe, expect, it } from "vitest";

import {
  MAX_CAPTURE_BYTES,
  OVERLAY_WINDOW_KIND,
  SCREENSHOT_DELAY_MS,
  ScreenshotOverlayController,
  captureBytes,
  overlayHtml,
  previewHtml,
} from "../src/main/screenshotOverlay";

const PNG_DATA_URL = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUg==";

describe("screenshot overlay main-process module", () => {
  it("rejects non-PNG payloads and reports a byte estimate for valid ones", () => {
    expect(captureBytes("")).toBe(-1);
    expect(captureBytes("data:image/jpeg;base64,AAAA")).toBe(-1);
    expect(captureBytes("data:image/png;base64,")).toBe(-1);
    // base64 长度 * 3/4 就是字节估算：一个 8 字符 body → 6 字节。
    expect(captureBytes("data:image/png;base64,AAAAAAAA")).toBe(6);
    expect(MAX_CAPTURE_BYTES).toBe(64 * 1024 * 1024);
  });

  it("embeds the frozen frame and the annotation toolbar in the overlay page", () => {
    const html = overlayHtml({ mode: "region", png: "AAAA" });
    expect(html).toContain("data:image/png;base64,AAAA");
    // 工具栏文案与工具清单必须都在（就地标注）。
    for (const label of ["矩形", "箭头", "画笔", "文字", "马赛克", "复制", "保存 PNG", "OCR 识别"]) {
      expect(html).toContain(label);
    }
    // 没有 `window.prompt`（Electron 不支持）也没有任何外部资源引用。
    expect(html).not.toContain("prompt(");
    expect(html).not.toContain("http://");
    expect(html).not.toContain("https://");
    // 颜色一律经 CSS 变量，规则区里不写散落的 rgba()。
    expect(html).toContain("var(--lunac-surface)");
  });

  it("marks window mode with a prompt hint and the preview page with the thumbnail", () => {
    expect(overlayHtml({ mode: "window", png: "AAAA" })).toContain("框选要截取的活动窗口");
    const preview = previewHtml(PNG_DATA_URL);
    expect(preview).toContain(PNG_DATA_URL);
    expect(preview).toContain("已复制到剪贴板");
  });

  it("fails gracefully when Electron is unavailable (no crash, plain error)", async () => {
    const controller = new ScreenshotOverlayController({
      root: "C:/tmp/root",
      // 显式给一个空实现，模拟无 Electron 的纯 Node 环境。
      electron: {},
      delayMs: SCREENSHOT_DELAY_MS,
      previewMs: 0,
    });
    const result = await controller.start("region", "ModuleData/screenshot/");
    expect(result.ok).toBe(false);
    expect(result.error).toBeTruthy();
    controller.dispose();
  });

  it("exposes a stable window kind for the preload commit bridge", () => {
    expect(OVERLAY_WINDOW_KIND).toBe("screenshot-overlay");
  });
});
