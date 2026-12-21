// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { ConvertWindow } from "../src/renderer/windows/plugins/ConvertWindow";
import { MemoWindow } from "../src/renderer/windows/plugins/MemoWindow";
import { OcrWindow, formatOcrElapsed, ocrReceipt } from "../src/renderer/windows/plugins/OcrWindow";
import {
  ScreenshotPane,
  SHOT_MODES,
  SHOT_TOOLS,
  DEFAULT_SHOT_DIR,
  keyComboFromEvent,
} from "../src/renderer/windows/plugins/ScreenshotPane";
import { PluginConsoleWindow } from "../src/renderer/windows/plugins/PluginConsoleWindow";

afterEach(cleanup);

describe("OcrWindow", () => {
  it("shows engine receipt, tracks and copy action", () => {
    const onTrack = vi.fn();
    const onCopy = vi.fn();
    render(
      <OcrWindow
        imagePath="D:/p/a.png"
        result={{ text: "hello", engine: "winrt", elapsedMs: 42 }}
        onTrackChange={onTrack}
        onCopy={onCopy}
      />,
    );
    expect(screen.getByText("WinRT · 42ms")).toBeTruthy();
    expect((screen.getByLabelText("识别结果") as HTMLTextAreaElement).value).toBe("hello");
    fireEvent.click(screen.getByRole("button", { name: "高精度云端 (AI Vision)" }));
    expect(onTrack).toHaveBeenCalledWith("vision");
    fireEvent.click(screen.getByRole("button", { name: "复制结果" }));
    expect(onCopy).toHaveBeenCalledWith("hello");
  });

  it("formats elapsed values and error receipts", () => {
    expect(formatOcrElapsed(42)).toBe("42ms");
    expect(formatOcrElapsed(1800)).toBe("1.8s");
    expect(formatOcrElapsed(0)).toBe("");
    expect(ocrReceipt("vision", { engine: "cloud", elapsedMs: 1800 })).toBe("AI Vision · 1.8s");
    expect(ocrReceipt("winrt", { error: "no image" })).toBe("WinRT");
  });

  it("wires screenshot, clipboard, file and recognize", () => {
    const onScreenshot = vi.fn();
    const onClipboard = vi.fn();
    const onPick = vi.fn();
    const onRecognize = vi.fn();
    render(
      <OcrWindow
        imagePath="D:/p/a.png"
        onScreenshot={onScreenshot}
        onClipboard={onClipboard}
        onPickFile={onPick}
        onRecognize={onRecognize}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "截屏识别" }));
    fireEvent.click(screen.getByRole("button", { name: "识别剪贴板" }));
    fireEvent.click(screen.getByRole("button", { name: "选择文件" }));
    fireEvent.click(screen.getByRole("button", { name: "开始识别" }));
    expect(onScreenshot).toHaveBeenCalledTimes(1);
    expect(onClipboard).toHaveBeenCalledTimes(1);
    expect(onPick).toHaveBeenCalledTimes(1);
    expect(onRecognize).toHaveBeenCalledTimes(1);
  });
});

describe("ConvertWindow", () => {
  it("switches tabs/targets and starts a conversion", () => {
    const onTab = vi.fn();
    const onTarget = vi.fn();
    const onConvert = vi.fn();
    render(
      <ConvertWindow
        inputPath="D:/p/a.pdf"
        onTabChange={onTab}
        onTargetChange={onTarget}
        onConvert={onConvert}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "视频格式转换" }));
    expect(onTab).toHaveBeenCalledWith("video");
    expect(onTarget).toHaveBeenCalledWith("mp4");
    fireEvent.click(screen.getByRole("button", { name: ".webm" }));
    expect(onTarget).toHaveBeenCalledWith("webm");
    fireEvent.click(screen.getByRole("button", { name: "开始转换" }));
    expect(onConvert).toHaveBeenCalledWith("D:/p/a.pdf", "webm");
  });

  it("shows progress and cancel while busy", () => {
    const onCancel = vi.fn();
    render(
      <ConvertWindow inputPath="D:/p/a.mp4" progress={42} busy status="转换中…" onCancel={onCancel} />,
    );
    expect(screen.getByText("42%")).toBeTruthy();
    expect(screen.getByText("转换中…")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "取消" }));
    expect(onCancel).toHaveBeenCalledTimes(1);
  });
});

describe("MemoWindow", () => {
  it("saves a memo and shows it in the side list", () => {
    const onSave = vi.fn();
    render(<MemoWindow initialDraft="hello memo" onSave={onSave} />);
    fireEvent.click(screen.getByRole("button", { name: "保存为备忘录" }));
    expect(onSave).toHaveBeenCalled();
    expect(screen.getByText("hello memo")).toBeTruthy();
  });

  it("writes keywords into the saved entry", () => {
    const onSave = vi.fn();
    render(<MemoWindow initialDraft="weekly report" onSave={onSave} />);
    fireEvent.change(screen.getByLabelText("触发关键词"), { target: { value: "周报, weekly" } });
    fireEvent.click(screen.getByRole("button", { name: "保存为备忘录" }));
    expect(onSave.mock.calls[0][0].keywords).toEqual(["周报", "weekly"]);
  });

  it("edits, copies, pins, deletes and confirms clearing all", () => {
    const onDelete = vi.fn();
    const onClear = vi.fn();
    const onCopy = vi.fn();
    render(
      <MemoWindow
        initialEntries={[{ id: "m1", text: "saved text", keywords: ["k1"], ts: 1 }]}
        onDelete={onDelete}
        onClear={onClear}
        onCopy={onCopy}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "复制" }));
    expect(onCopy).toHaveBeenCalledWith("saved text");
    fireEvent.click(screen.getByRole("button", { name: "编辑" }));
    expect((screen.getByLabelText("备忘录内容") as HTMLTextAreaElement).value).toBe("saved text");
    expect((screen.getByLabelText("触发关键词") as HTMLInputElement).value).toBe("k1");
    fireEvent.click(screen.getByRole("button", { name: "置顶" }));
    expect(screen.getByRole("button", { name: "取消置顶" })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "删除" }));
    expect(onDelete).toHaveBeenCalledWith("m1");

    fireEvent.click(screen.getByRole("button", { name: "清空全部" }));
    expect(screen.getByRole("button", { name: "确定清空全部备忘录？" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "确定清空全部备忘录？" }));
    expect(onClear).toHaveBeenCalledTimes(1);
  });
});

describe("ScreenshotPane", () => {
  it("offers every mode and keeps a minimal one-row top bar", () => {
    const onSendToOcr = vi.fn();
    render(<ScreenshotPane showHead={false} onSendToOcr={onSendToOcr} />);
    expect(SHOT_MODES.map((mode) => mode.id)).toEqual([
      "fullscreen",
      "window",
      "region",
      "delayed",
    ]);
    expect(SHOT_TOOLS.map((tool) => tool.id)).toEqual([
      "rect",
      "arrow",
      "pen",
      "text",
      "mosaic",
    ]);
    expect(DEFAULT_SHOT_DIR).toBe("ModuleData/screenshot/");
    // 顶栏只留四个入口：搜索历史 / 热键设定 / 保存目录 / 开始截屏。
    expect(screen.getByRole("button", { name: "搜索历史" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "热键设定" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "保存目录" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "开始截屏" })).toBeTruthy();
    // 「标注工具」整排已经移除（标注在截屏覆层里做）。
    expect(screen.queryByRole("button", { name: "箭头" })).toBeNull();
    expect(screen.queryByRole("button", { name: "清空标注" })).toBeNull();
    expect(screen.queryByLabelText("截屏热键")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "区域框选" }));
    fireEvent.click(screen.getByRole("button", { name: "延时截屏" }));
    expect(screen.getByRole("button", { name: "5s" })).toBeTruthy();

    // 没有选中历史记录时动作条保持禁用，避免空路径送进 OCR。
    for (const name of ["复制", "打开位置", "直达 OCR", "删除"]) {
      expect((screen.getByRole("button", { name }) as HTMLButtonElement).disabled).toBe(true);
    }
  });

  it("records a hotkey by pressing keys inside the hotkey dialog", () => {
    render(<ScreenshotPane showHead={false} />);
    fireEvent.click(screen.getByRole("button", { name: "热键设定" }));
    const dialog = screen.getByRole("dialog", { name: "热键设定" });
    expect(within(dialog).getByText("区域截屏")).toBeTruthy();
    expect(within(dialog).getByText("全屏截屏")).toBeTruthy();
    expect(within(dialog).getByText("活动窗口")).toBeTruthy();
    expect(within(dialog).getByText("延时截屏")).toBeTruthy();

    const region = within(dialog).getByRole("button", { name: "区域截屏 热键" });
    fireEvent.click(region);
    expect(region.textContent).toContain("按下组合键");
    fireEvent.keyDown(window, { key: "s", ctrlKey: true, altKey: true });
    expect(within(dialog).getByRole("button", { name: "区域截屏 热键" }).textContent).toBe(
      "Ctrl+Alt+S",
    );

    // Esc 取消本次录入，原值保持不变。
    const fullscreen = within(dialog).getByRole("button", { name: "全屏截屏 热键" });
    const before = fullscreen.textContent;
    fireEvent.click(fullscreen);
    expect(fullscreen.textContent).toContain("按下组合键");
    fireEvent.keyDown(window, { key: "Escape" });
    expect(within(dialog).getByRole("button", { name: "全屏截屏 热键" }).textContent).toBe(before);
  });

  it("filters the history list by keyword", () => {
    window.localStorage.setItem(
      "lunac.shot.history",
      JSON.stringify([
        { path: "D:/shots/alpha.png", at: 1, width: 800, height: 600, mode: "fullscreen" },
        { path: "D:/shots/beta.png", at: 2, width: 1024, height: 768, mode: "fullscreen" },
      ]),
    );
    render(<ScreenshotPane showHead={false} />);
    expect(screen.getByText("alpha.png")).toBeTruthy();
    expect(screen.getByText("beta.png")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "搜索历史" }));
    fireEvent.change(screen.getByLabelText("搜索历史"), { target: { value: "beta" } });
    expect(screen.queryByText("alpha.png")).toBeNull();
    expect(screen.getByText("beta.png")).toBeTruthy();
    expect(screen.getByText("beta.png").closest("button")?.textContent).toContain("1024×768");
    window.localStorage.clear();
  });

  it("normalises a captured keydown into a combo string", () => {
    expect(
      keyComboFromEvent({ key: "s", ctrlKey: true, altKey: true, shiftKey: false, metaKey: false }),
    ).toBe("Ctrl+Alt+S");
    expect(
      keyComboFromEvent({ key: "Control", ctrlKey: true, altKey: false, shiftKey: false, metaKey: false }),
    ).toBe("");
    // 没有修饰键的裸键不算热键，避免把单字母绑成全局快捷键。
    expect(
      keyComboFromEvent({ key: "s", ctrlKey: false, altKey: false, shiftKey: false, metaKey: false }),
    ).toBe("");
  });
});

describe("PluginConsoleWindow", () => {
  it("starts/stops, sends stdio calls and HTTP requests", () => {
    const onStart = vi.fn();
    const onStop = vi.fn();
    const onCall = vi.fn();
    const onHttp = vi.fn();
    const { rerender } = render(
      <PluginConsoleWindow pluginId="demo" onStart={onStart} onStop={onStop} onCall={onCall} onHttp={onHttp} />,
    );
    fireEvent.click(screen.getByRole("button", { name: "启动" }));
    expect(onStart).toHaveBeenCalledTimes(1);
    fireEvent.change(screen.getByLabelText("方法"), { target: { value: "ping" } });
    fireEvent.change(screen.getByLabelText("参数 JSON"), { target: { value: '{"x":1}' } });
    fireEvent.click(screen.getByRole("button", { name: "调用" }));
    expect(onCall).toHaveBeenCalledWith("ping", { x: 1 });

    fireEvent.change(screen.getByLabelText("HTTP 方法"), { target: { value: "POST" } });
    fireEvent.change(screen.getByLabelText("HTTP 路径"), { target: { value: "/echo" } });
    fireEvent.change(screen.getByLabelText("HTTP 端口"), { target: { value: "8123" } });
    fireEvent.click(screen.getByRole("button", { name: "发送" }));
    expect(onHttp).toHaveBeenCalledWith("POST", "/echo", "", 8123);

    rerender(
      <PluginConsoleWindow
        pluginId="demo"
        status={{ id: "demo", running: true, pid: 42, trusted: true }}
        events={[{ type: "ready", payload: { port: 8123 } }]}
        onStop={onStop}
      />,
    );
    expect(screen.getByText(/pid 42/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "停止" }));
    expect(onStop).toHaveBeenCalledTimes(1);
    expect(screen.getByText("ready")).toBeTruthy();
  });
});
