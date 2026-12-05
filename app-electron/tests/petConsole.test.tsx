// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { PET_CONSOLE_TABS, PetConsole } from "../src/renderer/windows/pet/PetConsole";

afterEach(cleanup);

describe("PetConsole", () => {
  it("shows all six tabs and wires click-through / window behavior", () => {
    const onConfig = vi.fn();
    render(
      <PetConsole
        config={{ model: "a.model3.json", clickThrough: false, topmost: true, visible: true }}
        onConfigChange={onConfig}
      />,
    );
    expect(PET_CONSOLE_TABS).toHaveLength(6);
    for (const tab of PET_CONSOLE_TABS) {
      expect(screen.getByRole("button", { name: tab.label })).toBeTruthy();
    }
    fireEvent.click(screen.getByLabelText("鼠标穿透"));
    expect(onConfig).toHaveBeenCalledWith({ clickThrough: true });
    fireEvent.click(screen.getByLabelText("窗口置顶"));
    expect(onConfig).toHaveBeenCalledWith({ topmost: false });
    fireEvent.click(screen.getByLabelText("显示桌宠"));
    expect(onConfig).toHaveBeenCalledWith({ visible: false });

    fireEvent.change(screen.getByLabelText("Live2D 模型"), {
      target: { value: "b.model3.json" },
    });
    expect(onConfig).toHaveBeenCalledWith({ model: "b.model3.json" });
  });

  it("resumes startup hotkeys, runs motions and saves proactive settings", () => {
    const onResume = vi.fn();
    const onMotion = vi.fn();
    const onProactive = vi.fn();
    render(
      <PetConsole
        hotkeys={[{ id: "h1", label: "摸头", combo: "Ctrl+1" }]}
        motions={[{ id: "m1", name: "挥手" }]}
        onHotkeyResumeChange={onResume}
        onRunMotion={onMotion}
        onProactiveChange={onProactive}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "热键" }));
    expect(screen.getByText("Ctrl+1")).toBeTruthy();
    fireEvent.click(screen.getByLabelText("启动时恢复热键"));
    expect(onResume).toHaveBeenCalledWith(false);

    fireEvent.click(screen.getByRole("button", { name: "预设动作" }));
    fireEvent.click(screen.getByRole("button", { name: "播放" }));
    expect(onMotion).toHaveBeenCalledWith("m1");

    fireEvent.click(screen.getByRole("button", { name: "主动反应" }));
    fireEvent.click(screen.getByLabelText("启用主动反应"));
    fireEvent.change(screen.getByLabelText("间隔（秒）"), { target: { value: "120" } });
    fireEvent.click(screen.getByRole("button", { name: "保存主动反应" }));
    expect(onProactive).toHaveBeenCalled();
    expect(onProactive.mock.calls[0][0]).toMatchObject({ enabled: true, intervalSec: 120 });
  });

  it("saves voice/ASR and switches the pet persona", () => {
    const onVoice = vi.fn();
    const onPersona = vi.fn();
    render(
      <PetConsole
        personas={[
          { id: "pet1", name: "小月", scope: "pet" },
          { id: "both1", name: "通用", scope: "both" },
          { id: "ai1", name: "主 AI", scope: "ai" },
        ]}
        activePetPersonaId="pet1"
        onVoiceChange={onVoice}
        onPersonaChange={onPersona}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "语音朗读" }));
    fireEvent.click(screen.getByLabelText("启用语音朗读"));
    fireEvent.change(screen.getByLabelText("语音"), { target: { value: "zh-CN-Xiaoxiao" } });
    fireEvent.click(screen.getByLabelText("启用 ASR"));
    fireEvent.click(screen.getByRole("button", { name: "保存语音设置" }));
    expect(onVoice.mock.calls[0][0]).toMatchObject({
      enabled: true,
      voice: "zh-CN-Xiaoxiao",
      asr: true,
    });

    fireEvent.click(screen.getByRole("button", { name: "桌宠人格" }));
    const select = screen.getByLabelText("桌宠人格") as HTMLSelectElement;
    expect(select.value).toBe("pet1");
    expect(screen.queryByRole("option", { name: "主 AI" })).toBeNull();
    fireEvent.change(select, { target: { value: "both1" } });
    expect(onPersona).toHaveBeenCalledWith("both1");
  });
});
