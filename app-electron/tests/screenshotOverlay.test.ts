// @vitest-environment jsdom
import { describe, expect, it } from "vitest";

import {
  MAX_CAPTURE_BYTES,
  OVERLAY_BRIDGE_SENTINEL,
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

  it("BATCH15: falls back to a chunked console sentinel when the preload bridge is absent", () => {
    const html = overlayHtml({ mode: "region", png: "AAAA" });
    // 回传必须有一条不依赖 preload 桥的兜底通道。
    expect(html).toContain(OVERLAY_BRIDGE_SENTINEL);
    expect(html).toContain("__lunacShotCommit");
    expect(html).toContain("__lunacShotCancel");
    expect(html).toContain('type: "chunk"');
  });

  it("BATCH15: tags every saved payload with the screenshot mode", async () => {
    const saved: Array<{ path: string; mode?: string }> = [];
    const controller = new ScreenshotOverlayController({
      root: "C:/tmp/root",
      electron: {},
      delayMs: SCREENSHOT_DELAY_MS,
      previewMs: 0,
      save: (_root, _data, _dir) => ({ ok: true, path: "C:/tmp/root/shot.png" }),
      notify: (payload) => saved.push({ path: payload.path, mode: payload.mode }),
    });
    const result = await controller.persist(PNG_DATA_URL, 10, 10, "ModuleData/screenshot/", {
      mode: "window",
    });
    expect(result?.mode).toBe("window");
    expect(saved[0]?.mode).toBe("window");
    controller.dispose();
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

  it("BATCH27: accepts the Electron 33 (event, level, message) console sentinel", async () => {
    // Electron 33.4.11 传 `(event, level: number, message, line, sourceId)`；
    // 旧写法 `(event, details: { message })` 会把整条哨兵吞掉。
    const listeners: Array<(...args: unknown[]) => void> = [];
    const loaded: string[] = [];
    const destroyed: string[] = [];
    class FakeBrowserWindow {
      webContents = {
        on: (channel: string, listener: (...args: unknown[]) => void) => {
          if (channel === "console-message") {
            listeners.push(listener);
          }
        },
        focus: () => {},
      };
      loadFile = (file: string) => {
        loaded.push(file);
        return Promise.resolve();
      };
      loadURL = (url: string) => {
        loaded.push(url);
        return Promise.resolve();
      };
      setAlwaysOnTop = () => {};
      once = () => {};
      on = () => {};
      isDestroyed = () => false;
      setBounds = () => {};
      show = () => {};
      focus = () => {};
      destroy = () => destroyed.push("destroy");
    }
    const saved: string[] = [];
    const controller = new ScreenshotOverlayController({
      root: "C:/tmp/root",
      electron: {
        BrowserWindow: FakeBrowserWindow as unknown as never,
        screen: {
          getCursorScreenPoint: () => ({ x: 0, y: 0 }),
          getDisplayNearestPoint: () => ({
            id: 1,
            bounds: { x: 0, y: 0, width: 100, height: 100 },
            scaleFactor: 1,
          }),
        },
        desktopCapturer: {
          getSources: async () => [
            {
              display_id: "1",
              thumbnail: { toDataURL: () => PNG_DATA_URL },
            },
          ],
        },
      } as never,
      delayMs: 0,
      previewMs: 0,
      save: (_root, _data, _dir) => ({ ok: true, path: "C:/tmp/root/shot.png" }),
      notify: (payload) => saved.push(payload.path),
    });
    const started = await controller.start("region", "ModuleData/screenshot/");
    expect(started.ok).toBe(true);
    expect(loaded.length).toBe(1);
    // 覆层页写到临时文件里，不再塞进一条巨长的 data: URL。
    expect(loaded[0]).toContain("lunac-shot-overlay-");
    expect(listeners.length).toBe(1);
    // Electron 33 签名：level 是数字，message 在第三个参数。
    listeners[0]({}, 1, `${OVERLAY_BRIDGE_SENTINEL}${JSON.stringify({ type: "cancel" })}`);
    expect(destroyed.length).toBe(1);
    expect(saved).toHaveLength(0);
    controller.dispose();
  });
});
