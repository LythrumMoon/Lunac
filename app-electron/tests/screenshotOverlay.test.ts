// @vitest-environment jsdom
import { describe, expect, it } from "vitest";

import {
  MAX_CAPTURE_BYTES,
  OVERLAY_BRIDGE_SENTINEL,
  OVERLAY_FRAME_CHANNEL,
  OVERLAY_WINDOW_KIND,
  PIN_MAX_OPACITY,
  PIN_MAX_SCALE,
  PIN_MAX_SCREEN_RATIO,
  PIN_MIN_OPACITY,
  PIN_MIN_SCALE,
  PIN_WINDOW_SENTINEL,
  SCREENSHOT_DELAY_MS,
  ScreenshotOverlayController,
  captureBytes,
  nativeHandleToDecimal,
  overlayHtml,
  pinWindowHtml,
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

  it("Slice A2: reads a native window handle as a decimal string, or null when unavailable", () => {
    // 64 位（8 字节小端）走 readBigUInt64LE。
    expect(
      nativeHandleToDecimal({ getNativeWindowHandle: () => ({ length: 8, readBigUInt64LE: () => BigInt("393216") }) }),
    ).toBe("393216");
    // 32 位（4 字节小端）走 readUInt32LE。
    expect(
      nativeHandleToDecimal({ getNativeWindowHandle: () => ({ length: 4, readUInt32LE: () => 456 }) }),
    ).toBe("456");
    // 测试桩没有 getNativeWindowHandle / 句柄读不出来：返回 null，调用方安全省略参数。
    expect(nativeHandleToDecimal({})).toBeNull();
    expect(nativeHandleToDecimal(null)).toBeNull();
    expect(nativeHandleToDecimal(undefined)).toBeNull();
    expect(nativeHandleToDecimal({ getNativeWindowHandle: () => ({ length: 0 }) })).toBeNull();
    expect(
      nativeHandleToDecimal({
        getNativeWindowHandle: () => {
          throw new Error("boom");
        },
      }),
    ).toBeNull();
  });

  it("Slice A2: exposes the Esc ladder, wheel layer switching and the multiline text box", () => {
    const html = overlayHtml({ mode: "region", png: "AAAA" });
    // Esc 阶梯第 3 级：绘图态按 Esc 回到框选截屏并提示已返回。
    expect(html).toContain("已返回截屏 · 拖动框选或单击窗口");
    // 右键矩阵工具栏底行的「返回截屏」按钮。
    expect(html).toContain("返回截屏");
    // 重叠 / 内嵌窗口滚轮切层：命中列表 + wheel 监听 + 层号提示。
    expect(html).toContain("function findSnapWindows");
    expect(html).toContain('window.addEventListener("wheel"');
    expect(html).toContain("滚轮切层 ");
    // 自适应多行 textarea（rows=1）+ 字号随线宽联动 + 150ms blur 宽限。
    expect(html).toContain('createElement("textarea")');
    expect(html).toContain("input.rows = 1");
    expect(html).toContain("Shift+Enter 换行");
    expect(html).toContain("openedAt");
    expect(html).toContain("if (lw >= 7) return 28;");
    // 多行文本按换行符逐行渲染（输出的 JS 里是转义后的 \\n）。
    expect(html).toContain('.split("\\n")');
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

  it("Slice A2: hands the overlay HWND to the window-rect provider instead of a PID", async () => {
    const calls: Array<string | undefined> = [];
    const throttled: boolean[] = [];
    const readyCallbacks: Array<() => void> = [];
    class HandleWindow {
      webContents = {
        on: () => {},
        send: () => {},
        focus: () => {},
        setBackgroundThrottling: (flag: boolean) => {
          throttled.push(flag);
        },
      };
      loadURL = () => Promise.resolve();
      loadFile = () => Promise.resolve();
      setAlwaysOnTop = () => {};
      once = (_channel: string, cb: () => void) => {
        readyCallbacks.push(cb);
      };
      on = () => {};
      isDestroyed = () => false;
      setBounds = () => {};
      show = () => {};
      hide = () => {};
      focus = () => {};
      destroy = () => {};
      getNativeWindowHandle = () => ({
        length: 8,
        readBigUInt64LE: () => BigInt("393216"),
      });
    }
    const controller = new ScreenshotOverlayController({
      root: "C:/tmp/root",
      electron: {
        BrowserWindow: HandleWindow as unknown as never,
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
      windowRects: async (excludeHwnd?: string) => {
        calls.push(excludeHwnd);
        return [];
      },
      save: () => ({ ok: true, path: "C:/tmp/root/shot.png" }),
      notify: () => {},
    });
    // 预热窗一创建就打开后台节流（隐藏态省电）。
    controller.warmup();
    expect(throttled).toEqual([true]);
    // 每次隐藏预热窗也重新打开节流。
    controller.cancelOverlay();
    expect(throttled).toEqual([true, true]);
    const started = await controller.start("region", "ModuleData/screenshot/");
    expect(started.ok).toBe(true);
    // 取窗口边界时给出去的是覆层窗的 HWND 十进制串，不是进程 PID。
    expect(calls[0]).toBe("393216");
    // 显示覆层前关掉后台节流（首帧照常绘制）。
    for (const cb of readyCallbacks) {
      cb();
    }
    expect(throttled).toEqual([true, true, false]);
    controller.dispose();
  });

  it("Wave 4A: adds a Pin button that hands the annotated PNG to the main process", () => {
    const html = overlayHtml({ mode: "region", png: "AAAA" });
    // 工具栏底行新增「贴图」按钮，与「完成」并列。
    expect(html).toContain("贴图");
    expect(html).toContain("贴到桌面");
    expect(html).toContain("onClick: pinSelection");
    // 导出逻辑抽成 renderSelectionPng，完成 / 贴图共用同一份裁剪与标注绘制。
    expect(html).toContain("function renderSelectionPng");
    expect(html).toContain("function pinSelection");
    expect(html).toContain('action: "pin"');
    // console 哨兵分片同样带上 action：preload 桥缺失时贴图也能回传。
    expect(html).toContain('action: payload.action || ""');
    // 贴图沿用 preload 桥（`__lunacShotCommit`），不再引入第二条桥。
    expect(html).toContain("__lunacShotCommit");
  });

  it("Wave 4A: pin window page wires drag, wheel zoom, Ctrl+wheel opacity, Esc/dblclick and copy", () => {
    const html = pinWindowHtml(PNG_DATA_URL);
    expect(html).toContain(PNG_DATA_URL);
    expect(html).toContain(PIN_WINDOW_SENTINEL);
    // 拖拽移动 / 滚轮缩放 / Ctrl+滚轮透明度 / 复制 / 关闭 全部走同一条哨兵通道。
    for (const gesture of [
      't: "grab"',
      't: "move"',
      't: "drop"',
      't: "zoom"',
      't: "opacity"',
      't: "copy"',
      't: "close"',
    ]) {
      expect(html).toContain(gesture);
    }
    expect(html).toContain('addEventListener("wheel"');
    expect(html).toContain("event.ctrlKey");
    expect(html).toContain('event.key === "Escape"');
    expect(html).toContain('addEventListener("dblclick"');
    expect(html).toContain('addEventListener("contextmenu"');
    // 悬停右上角微型操作栏 + 右键菜单都提供「复制」「关闭」。
    expect(html).toContain("复制图片");
    expect(html).toContain("关闭");
    expect(html).toContain("border-radius:10px");
    // 透明圆角窗：不写任何散落的 hex，规则一律引用 CSS 变量。
    expect(html).not.toMatch(/#[0-9a-fA-F]{3,6}\b/);
    expect(html).toContain("var(--lunac-pin-surface)");
    // 缩放 / 透明度 / 初始 80% 上限的边界常量。
    expect(PIN_MIN_SCALE).toBe(0.3);
    expect(PIN_MAX_SCALE).toBe(3);
    expect(PIN_MIN_OPACITY).toBe(0.25);
    expect(PIN_MAX_OPACITY).toBe(1);
    expect(PIN_MAX_SCREEN_RATIO).toBe(0.8);
  });

  it("Wave 4A: routes a pin commit to the pin dependency instead of saving to disk", async () => {
    const pinned: Array<{ dataUrl: string; width: number; height: number }> = [];
    const saved: string[] = [];
    const controller = new ScreenshotOverlayController({
      root: "C:/tmp/root",
      electron: {},
      delayMs: SCREENSHOT_DELAY_MS,
      previewMs: 0,
      save: (_root, _data, _dir) => ({ ok: true, path: "C:/tmp/root/shot.png" }),
      notify: (payload) => saved.push(payload.path),
      pin: (dataUrl, width, height) => pinned.push({ dataUrl, width, height }),
    });
    const result = await controller.commitOverlay({
      dataUrl: PNG_DATA_URL,
      width: 240,
      height: 160,
      action: "pin",
    });
    expect(result).toBeNull();
    expect(pinned).toEqual([{ dataUrl: PNG_DATA_URL, width: 240, height: 160 }]);
    // 贴图不落盘、不进历史。
    expect(saved).toHaveLength(0);
    // 常规提交照旧落盘并广播。
    const kept = await controller.commitOverlay({ dataUrl: PNG_DATA_URL, width: 10, height: 10 });
    expect(kept?.path).toBe("C:/tmp/root/shot.png");
    expect(saved).toHaveLength(1);
    controller.dispose();
  });

  it("Wave 4A: accepts a pin action over the console sentinel fallback (whole + chunked)", async () => {
    const listeners: Array<(...args: unknown[]) => void> = [];
    const pinned: Array<{ width: number; height: number }> = [];
    const saved: string[] = [];
    class PinWindow {
      webContents = {
        on: (channel: string, listener: (...args: unknown[]) => void) => {
          if (channel === "console-message") {
            listeners.push(listener);
          }
        },
        focus: () => {},
      };
      loadFile = () => Promise.resolve();
      loadURL = () => Promise.resolve();
      setAlwaysOnTop = () => {};
      once = () => {};
      on = () => {};
      isDestroyed = () => false;
      setBounds = () => {};
      show = () => {};
      focus = () => {};
      destroy = () => {};
    }
    const controller = new ScreenshotOverlayController({
      root: "C:/tmp/root",
      electron: {
        BrowserWindow: PinWindow as unknown as never,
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
            { display_id: "1", thumbnail: { toDataURL: () => PNG_DATA_URL } },
          ],
        },
      } as never,
      delayMs: 0,
      previewMs: 0,
      save: (_root, _data, _dir) => ({ ok: true, path: "C:/tmp/root/shot.png" }),
      notify: (payload) => saved.push(payload.path),
      pin: (_dataUrl, width, height) => pinned.push({ width, height }),
    });
    const started = await controller.start("region", "ModuleData/screenshot/");
    expect(started.ok).toBe(true);
    expect(listeners.length).toBe(1);
    // 整包哨兵带 action: "pin"。
    listeners[0]!(
      {},
      1,
      `${OVERLAY_BRIDGE_SENTINEL}${JSON.stringify({
        dataUrl: PNG_DATA_URL,
        width: 320,
        height: 200,
        action: "pin",
      })}`,
    );
    await Promise.resolve();
    // 分片哨兵同样把 action 传下去。
    listeners[0]!(
      {},
      1,
      `${OVERLAY_BRIDGE_SENTINEL}${JSON.stringify({
        type: "chunk",
        id: "pin-1",
        index: 0,
        total: 1,
        data: PNG_DATA_URL,
        width: 120,
        height: 90,
        ocr: false,
        action: "pin",
      })}`,
    );
    await Promise.resolve();
    expect(pinned).toEqual([
      { width: 320, height: 200 },
      { width: 120, height: 90 },
    ]);
    // 贴图走哨兵也不落盘。
    expect(saved).toHaveLength(0);
    controller.dispose();
  });
});
