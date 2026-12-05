// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { ConvertWindow } from "../src/renderer/windows/plugins/ConvertWindow";
import { MemoWindow } from "../src/renderer/windows/plugins/MemoWindow";
import { OcrWindow, formatOcrElapsed, ocrReceipt } from "../src/renderer/windows/plugins/OcrWindow";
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
    fireEvent.click(screen.getByRole("button", { name: "webm" }));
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
  it("saves a memo and shows it in history", () => {
    const onSave = vi.fn();
    render(<MemoWindow initialDraft="hello memo" onSave={onSave} />);
    fireEvent.click(screen.getByRole("button", { name: "保存为备忘录" }));
    expect(onSave).toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "历史记录" }));
    expect(screen.getByText("hello memo")).toBeTruthy();
  });

  it("edits, copies, deletes and confirms clearing all", () => {
    const onDelete = vi.fn();
    const onClear = vi.fn();
    const onCopy = vi.fn();
    render(
      <MemoWindow
        initialEntries={[{ id: "m1", text: "saved text", tag: "#proj", ts: 1 }]}
        onDelete={onDelete}
        onClear={onClear}
        onCopy={onCopy}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "历史记录" }));
    fireEvent.click(screen.getByRole("button", { name: "复制" }));
    expect(onCopy).toHaveBeenCalledWith("saved text");
    fireEvent.click(screen.getByRole("button", { name: "编辑" }));
    expect((screen.getByLabelText("备忘录内容") as HTMLTextAreaElement).value).toBe("saved text");

    fireEvent.click(screen.getByRole("button", { name: "历史记录" }));
    fireEvent.click(screen.getByRole("button", { name: "删除" }));
    expect(onDelete).toHaveBeenCalledWith("m1");

    fireEvent.click(screen.getByRole("button", { name: "返回编辑" }));
    fireEvent.click(screen.getByRole("button", { name: "清空全部" }));
    expect(screen.getByRole("button", { name: "确定清空全部备忘录？" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "确定清空全部备忘录？" }));
    expect(onClear).toHaveBeenCalledTimes(1);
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
