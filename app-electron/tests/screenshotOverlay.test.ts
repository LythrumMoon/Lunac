// @vitest-environment jsdom
import { describe, expect, it } from "vitest";

import {
  MAX_CAPTURE_BYTES,
  OVERLAY_BRIDGE_SENTINEL,
  OVERLAY_FRAME_CHANNEL,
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
    // Slice 3：工具矩阵是 3 列 × 2 行，六个工具都在。
    for (const label of ["矩形", "圆形", "箭头", "画笔", "文字", "马赛克"]) {
      expect(html).toContain(label);
    }
    // 复制 / 保存 PNG / OCR 识别 / 取消 按钮已彻底删除，只留撤销 / 清空 / 完成。
    expect(html).not.toContain("保存 PNG");
    expect(html).not.toContain("OCR 识别");
    expect(html).not.toContain("取消 (Esc)");
    expect(html).toContain("撤销");
    expect(html).toContain("清空");
    expect(html).toContain("完成");
    // 独立全屏绘图 Canvas（60fps 实时重绘）+ 自定义取色器。
    expect(html).toContain("drawCanvas");
    expect(html).toContain('pick.type = "color"');
    // 不再每帧 toDataURL 回写 sel 背景图。
    expect(html).not.toContain("sel.style.backgroundImage");
    // 紧凑矩形矩阵工具栏。
    expect(html).toContain("grid-template-columns:repeat(3,1fr)");
    expect(html).toContain("width:224px");
    // 没有 `window.prompt`（Electron 不支持）也没有任何外部资源引用。
    expect(html).not.toContain("prompt(");
    expect(html).not.toContain("http://");
    expect(html).not.toContain("https://");
    // 颜色一律经 CSS 变量，规则区里不写散落的 rgba()。
    expect(html).toContain("var(--lunac-surface)");
  });

  it("normalises the removed window mode into region and keeps the preview page", () => {
    // 「活动窗口」已并入「区域框选」：旧的 window 模式一律归一化成 region。
    expect(overlayHtml({ mode: "region", png: "AAAA" })).toContain("自动吸附应用窗口边界");
    const legacy = overlayHtml({ mode: "window", png: "AAAA" });
    expect(legacy).toContain("自动吸附应用窗口边界");
    expect(legacy).toContain('var BOOT_MODE = "region"');
    // 预热壳页面：不带任何内嵌大图。
    const shell = overlayHtml({ mode: "region", png: "" });
    expect(shell).toContain('id="frame" alt="" src=""');
    expect(shell).not.toContain("data:image/png;base64,");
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
      mode: "region",
    });
    expect(result?.mode).toBe("region");
    expect(saved[0]?.mode).toBe("region");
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
    // warmup 在没有 BrowserWindow 时也必须静默跳过（不抛错）。
    expect(() => controller.warmup()).not.toThrow();
    controller.dispose();
  });

  it("exposes a stable window kind for the preload commit bridge", () => {
    expect(OVERLAY_WINDOW_KIND).toBe("screenshot-overlay");
    expect(OVERLAY_FRAME_CHANNEL).toBe("lunac:shot-frame");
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
    // 没有预热窗时回退一次性流程：覆层页写到临时文件里，不塞巨长的 data: URL。
    expect(loaded[0]).toContain("lunac-shot-overlay-");
    expect(listeners.length).toBe(1);
    // Electron 33 签名：level 是数字，message 在第三个参数。
    listeners[0]({}, 1, `${OVERLAY_BRIDGE_SENTINEL}${JSON.stringify({ type: "cancel" })}`);
    expect(destroyed.length).toBe(1);
    expect(saved).toHaveLength(0);
    controller.dispose();
  });

  it("Slice 3: warmup builds a hidden shell window that start() feeds over IPC", async () => {
    const made: Array<{
      sent: Array<{ channel: string; payload: unknown }>;
      shown: number;
      hidden: number;
      destroyed: number;
      bounds: unknown;
      loadCalls: string[];
      listeners: Record<string, Array<(...args: unknown[]) => void>>;
    }> = [];
    class WarmWindow {
      state = {
        sent: [] as Array<{ channel: string; payload: unknown }>,
        shown: 0,
        hidden: 0,
        destroyed: 0,
        bounds: null as unknown,
        loadCalls: [] as string[],
        listeners: {} as Record<string, Array<(...args: unknown[]) => void>>,
      };
      webContents = {
        on: (channel: string, listener: (...args: unknown[]) => void) => {
          const bucket = this.state.listeners[channel] ?? [];
          bucket.push(listener);
          this.state.listeners[channel] = bucket;
        },
        send: (channel: string, payload: unknown) => {
          this.state.sent.push({ channel, payload });
        },
        focus: () => {},
      };
      constructor() {
        made.push(this.state);
      }
      loadURL = (url: string) => {
        this.state.loadCalls.push(url);
        return Promise.resolve();
      };
      loadFile = (file: string) => {
        this.state.loadCalls.push(file);
        return Promise.resolve();
      };
      setAlwaysOnTop = () => {};
      once = () => {};
      on = () => {};
      isDestroyed = () => this.state.destroyed > 0;
      setBounds = (bounds: unknown) => {
        this.state.bounds = bounds;
      };
      show = () => {
        this.state.shown += 1;
      };
      hide = () => {
        this.state.hidden += 1;
      };
      focus = () => {};
      destroy = () => {
        this.state.destroyed += 1;
      };
    }
    const save = () => ({ ok: true, path: "C:/tmp/root/shot.png" });
    const controller = new ScreenshotOverlayController({
      root: "C:/tmp/root",
      electron: {
        BrowserWindow: WarmWindow as unknown as never,
        screen: {
          getCursorScreenPoint: () => ({ x: 0, y: 0 }),
          getPrimaryDisplay: () => ({ bounds: { x: 0, y: 0, width: 1920, height: 1080 } }),
          getDisplayNearestPoint: () => ({
            id: 1,
            bounds: { x: 0, y: 0, width: 1920, height: 1080 },
            scaleFactor: 1,
          }),
        },
        desktopCapturer: {
          getSources: async () => [
            { display_id: "1", thumbnail: { toDataURL: () => PNG_DATA_URL } },
          ],
        },
      } as never,
      delayMs: 0,
      previewMs: 0,
      windowRects: async () => [{ x: 10, y: 20, w: 300, h: 200, title: "Lunac" }],
      save,
      notify: () => {},
    });

    // 预热：只建一个隐藏窗并加载一次极简壳页面（不写临时文件、不夹带大图）。
    controller.warmup();
    expect(made.length).toBe(1);
    const warm = made[0]!;
    expect(warm.loadCalls.length).toBe(1);
    expect(warm.loadCalls[0]).toContain("data:text/html");
    expect(warm.loadCalls[0]).not.toContain("lunac-shot-overlay-");
    expect(warm.shown).toBe(0);
    // 壳页面加载完成 → 可以推帧了。
    for (const listener of warm.listeners["did-finish-load"] ?? []) {
      listener();
    }

    const started = await controller.start("region", "ModuleData/screenshot/");
    expect(started.ok).toBe(true);
    // 复用预热窗：没有新建第二个窗口，也没有重新 loadFile。
    expect(made.length).toBe(1);
    expect(warm.loadCalls.length).toBe(1);
    expect(warm.sent.length).toBe(1);
    expect(warm.sent[0]!.channel).toBe("lunac:shot-frame");
    const frame = warm.sent[0]!.payload as {
      dataUrl: string;
      mode: string;
      windowRects: Array<{ x: number; y: number; w: number; h: number; title: string }>;
    };
    expect(frame.dataUrl).toBe(PNG_DATA_URL);
    expect(frame.mode).toBe("region");
    expect(frame.windowRects).toEqual([{ x: 10, y: 20, w: 300, h: 200, title: "Lunac" }]);
    expect(warm.shown).toBe(1);
    expect(warm.bounds).toEqual({ x: 0, y: 0, width: 1920, height: 1080 });

    // 取消：预热窗只隐藏不销毁，下一次截屏还能直接复用。
    controller.cancelOverlay();
    expect(warm.hidden).toBe(1);
    expect(warm.destroyed).toBe(0);

    // 旧的 window 模式归一化成 region 再推帧。
    await controller.start("window", "ModuleData/screenshot/");
    expect(warm.sent.length).toBe(2);
    expect((warm.sent[1]!.payload as { mode: string }).mode).toBe("region");

    // 只有退出应用（dispose）才真正销毁预热窗。
    controller.dispose();
    expect(warm.destroyed).toBe(1);
  });
});
