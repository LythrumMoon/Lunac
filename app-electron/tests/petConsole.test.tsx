// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  PET_CONSOLE_TABS,
  PetConsole,
  chainStepDurations,
} from "../src/renderer/windows/pet/PetConsole";

// JSDOM has no layout engine; the Floating UI / matchMedia probes some shared
// chrome components read must exist before the first render.
if (!globalThis.matchMedia) {
  Object.defineProperty(globalThis, "matchMedia", {
    writable: true,
    value: (query: string) => ({
      matches: false,
      media: query,
      onchange: null,
      addEventListener: () => undefined,
      removeEventListener: () => undefined,
      addListener: () => undefined,
      removeListener: () => undefined,
      dispatchEvent: () => false,
    }),
  });
}

afterEach(() => {
  cleanup();
  delete (window as unknown as { lunac?: unknown }).lunac;
});

describe("PetConsole", () => {
  it("renders the six horizontal tabs and switches between them", () => {
    render(<PetConsole />);
    expect(PET_CONSOLE_TABS.map((tab) => tab.label)).toEqual([
      "调试",
      "热键",
      "动作",
      "主动",
      "语音",
      "人格",
    ]);
    for (const tab of PET_CONSOLE_TABS) {
      expect(screen.getByRole("tab", { name: tab.label })).toBeTruthy();
    }
    expect(screen.getByText(/参数（双击参数名恢复默认/)).toBeTruthy();
    fireEvent.click(screen.getByRole("tab", { name: "动作" }));
    expect(screen.getByTestId("motion-progress-bar")).toBeTruthy();
    fireEvent.click(screen.getByRole("tab", { name: "人格" }));
    expect(screen.getByLabelText("桌宠人格")).toBeTruthy();
    expect(document.querySelector("select")).toBeNull();
  });

  it("keeps the fixed transform panel above every tab and never uses a native select", () => {
    const { container } = render(
      <PetConsole config={{ model: "a.model3.json", scale: 1.25 }} />,
    );
    expect(screen.getByLabelText("模型文件夹")).toBeTruthy();
    expect(screen.getByText(/a\.model3\.json 缩放 1\.25 旋转 0°/)).toBeTruthy();
    for (const label of ["缩放", "旋转", "水平偏移", "垂直偏移"]) {
      expect(screen.getByLabelText(label)).toBeTruthy();
      expect(screen.getByLabelText(`${label}数值`)).toBeTruthy();
    }
    fireEvent.click(screen.getByRole("tab", { name: "语音" }));
    expect(container.querySelector("select")).toBeNull();
    expect(container.querySelector("option")).toBeNull();
  });

  it("opens the in-pet chatbar from the summary bar with a dispatch fallback", () => {
    const openPetChat = vi.fn().mockResolvedValue(true);
    (window as unknown as { lunac?: unknown }).lunac = { openPetChat };
    render(<PetConsole config={{ model: "a.model3.json" }} />);
    fireEvent.click(screen.getByLabelText("对话"));
    expect(openPetChat).toHaveBeenCalledTimes(1);

    cleanup();
    const dispatchPetMessage = vi.fn().mockResolvedValue(true);
    (window as unknown as { lunac?: unknown }).lunac = { dispatchPetMessage };
    render(<PetConsole config={{ model: "a.model3.json" }} />);
    fireEvent.click(screen.getByLabelText("对话"));
    expect(dispatchPetMessage).toHaveBeenCalledWith({ type: "chat-open" });
  });

  it("renders the top-right 置顶 / 最小化 / 关闭 window controls", () => {
    const onTogglePin = vi.fn();
    const onMinimize = vi.fn();
    const onClose = vi.fn();
    render(
      <PetConsole pinned onTogglePin={onTogglePin} onMinimize={onMinimize} onClose={onClose} />,
    );
    const header = document.querySelector(".lunac-window-header");
    expect(header?.getAttribute("data-pinned")).toBe("true");
    fireEvent.click(screen.getByLabelText("置顶"));
    fireEvent.click(screen.getByLabelText("最小化"));
    fireEvent.click(screen.getByLabelText("关闭"));
    expect(onTogglePin).toHaveBeenCalledTimes(1);
    expect(onMinimize).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("shows motion + chain progress bars and plays a motion into them", () => {
    const onRunMotion = vi.fn();
    render(
      <PetConsole
        motions={[{ id: "m1", name: "挥手", duration: 2 }]}
        chains={[{ id: "c1", name: "问候", steps: ["m1", "m2", "m1"] }]}
        onRunMotion={onRunMotion}
      />,
    );
    fireEvent.click(screen.getByRole("tab", { name: "动作" }));
    expect(screen.getByTestId("motion-progress-bar").textContent).toContain("当前无播放中动作");
    expect(screen.getByTestId("chain-progress-bar").textContent).toContain("当前无播放中动作链");
    expect(screen.getByTestId("chain-progress-bar").querySelector(".lunac-pet-progress__track"))
      .toBeTruthy();

    fireEvent.click(screen.getByLabelText("播放 挥手"));
    expect(onRunMotion).toHaveBeenCalledWith("m1");
    const bar = screen.getByTestId("motion-progress-bar");
    expect(bar.getAttribute("data-playing")).toBe("true");
    expect(bar.textContent).toContain("挥手");
    expect(bar.querySelector(".lunac-pet-progress__fill")).toBeTruthy();
    fireEvent.click(screen.getByLabelText("播放 挥手"));
    expect(screen.getByTestId("motion-progress-bar").getAttribute("data-playing")).toBe("false");

    fireEvent.click(screen.getByLabelText("播放 问候"));
    expect(screen.getByTestId("chain-progress-bar").getAttribute("data-playing")).toBe("true");
    expect(screen.getByTestId("chain-progress-bar").textContent).toContain("问候");
  });

  it("shows the real summed chain duration instead of a hardcoded 00:04", () => {
    render(
      <PetConsole
        motions={[
          { id: "m1", name: "微风A", duration: 36 },
          { id: "m2", name: "微风B", duration: 28 },
          { id: "m3", name: "微风C", duration: 20 },
        ]}
        chains={[{ id: "c1", name: "微风待机", steps: ["m1", "m2", "m3"] }]}
      />,
    );
    fireEvent.click(screen.getByRole("tab", { name: "动作" }));
    fireEvent.click(screen.getByLabelText("播放 微风待机"));
    const bar = screen.getByTestId("chain-progress-bar");
    expect(bar.textContent).toContain("00:00 / 01:24");
    expect(bar.textContent).not.toContain("00:04");

    // 显式 `delayMs`（毫秒）优先于动作自身时长。
    expect(
      chainStepDurations(
        { id: "c2", name: "显式", steps: [{ motion: "m1", delayMs: 5000 }, "m3"] },
        [{ id: "m3", name: "微风C", duration: 20 }],
      ),
    ).toEqual([5, 20]);
    // 都取不到就兜底 4 秒。
    expect(chainStepDurations({ id: "c3", name: "兜底", steps: ["unknown"] }, [])).toEqual([4]);
    expect(chainStepDurations(undefined, [])).toEqual([]);
  });

  it("filters debug parameters and resets a parameter on double-click", () => {
    const { container } = render(<PetConsole />);
    expect(screen.getByText("ParamAngleX")).toBeTruthy();
    fireEvent.change(screen.getByLabelText("筛选参数"), { target: { value: "mouth" } });
    expect(screen.queryByText("ParamAngleX")).toBeNull();
    expect(screen.getByText("ParamMouthOpenY")).toBeTruthy();

    fireEvent.change(screen.getByLabelText("ParamMouthOpenY值"), { target: { value: "0.8" } });
    expect((screen.getByLabelText("ParamMouthOpenY值") as HTMLInputElement).value).toBe("0.80");
    fireEvent.doubleClick(screen.getByText("ParamMouthOpenY"));
    expect((screen.getByLabelText("ParamMouthOpenY值") as HTMLInputElement).value).toBe("0.00");

    fireEvent.click(screen.getByLabelText("仅已修改"));
    expect(container.querySelector("select")).toBeNull();
  });

  it("edits hotkey rows with a custom dropdown and records a key combo", () => {
    const onHotkeysChange = vi.fn();
    render(
      <PetConsole
        hotkeys={[{ id: "h1", label: "摸头", combo: "", action: "motion" }]}
        onHotkeysChange={onHotkeysChange}
      />,
    );
    fireEvent.click(screen.getByRole("tab", { name: "热键" }));
    expect(screen.getByText("未选用")).toBeTruthy();

    const trigger = screen.getByLabelText("动作类型 摸头");
    expect(trigger.tagName).toBe("BUTTON");
    fireEvent.click(trigger);
    expect(screen.getByRole("listbox")).toBeTruthy();
    fireEvent.click(screen.getByRole("option", { name: "动作链" }));
    expect(onHotkeysChange.mock.calls.at(-1)?.[0][0]).toMatchObject({ action: "chain" });
    expect(screen.queryByRole("listbox")).toBeNull();

    const recorder = screen.getByLabelText("录制快捷键 摸头");
    fireEvent.click(recorder);
    fireEvent.keyDown(recorder, { key: "0", ctrlKey: true });
    expect(onHotkeysChange.mock.calls.at(-1)?.[0][0]).toMatchObject({ combo: "Ctrl+0" });

    fireEvent.click(screen.getByLabelText("删除热键"));
    expect(onHotkeysChange.mock.calls.at(-1)?.[0]).toEqual([]);
  });

  it("dispatches live motion / chain playback and formats Super combos", () => {
    const dispatchPetMessage = vi.fn().mockResolvedValue(true);
    const onHotkeysChange = vi.fn();
    (window as unknown as { lunac?: unknown }).lunac = { dispatchPetMessage };
    render(
      <PetConsole
        motions={[{ id: "m1", name: "挥手", duration: 2 }]}
        chains={[{ id: "c1", name: "问候", steps: ["m1"] }]}
        hotkeys={[{ id: "h1", label: "摸头", combo: "", action: "motion" }]}
        onHotkeysChange={onHotkeysChange}
      />,
    );
    fireEvent.click(screen.getByRole("tab", { name: "动作" }));
    fireEvent.click(screen.getByLabelText("播放 挥手"));
    expect(dispatchPetMessage).toHaveBeenCalledWith({ type: "play-motion", id: "m1" });
    fireEvent.click(screen.getByLabelText("播放 问候"));
    expect(dispatchPetMessage).toHaveBeenCalledWith({ type: "play-chain", id: "c1" });

    fireEvent.click(screen.getByRole("tab", { name: "热键" }));
    const recorder = screen.getByLabelText("录制快捷键 摸头");
    fireEvent.click(recorder);
    fireEvent.keyDown(recorder, { key: "0", metaKey: true });
    expect(onHotkeysChange.mock.calls.at(-1)?.[0][0]).toMatchObject({ combo: "Super+0" });
  });

  it("defaults every chain loop toggle to OFF and toggles on click", async () => {
    const postJson = vi.fn().mockResolvedValue({ ok: true });
    (window as unknown as { lunac?: unknown }).lunac = { postJson };
    render(
      <PetConsole
        chains={[
          { id: "c1", name: "微风待机", steps: ["m1", "m2", "m3"] },
          { id: "c2", name: "闲适张望", steps: ["m1", "m2"], loop: false },
        ]}
      />,
    );
    fireEvent.click(screen.getByRole("tab", { name: "动作" }));
    // Batch 31：进入动作页时循环按钮必须是关的（以前按 steps.length > 1 点亮）。
    for (const name of ["微风待机", "闲适张望"]) {
      const loopBtn = screen.getByLabelText(`循环 ${name}`);
      expect(loopBtn.getAttribute("aria-pressed")).toBe("false");
      expect(loopBtn.getAttribute("data-active")).toBe("false");
      expect((loopBtn as HTMLButtonElement).disabled).toBe(false);
    }

    const loopBtn = screen.getByLabelText("循环 微风待机");
    fireEvent.click(loopBtn);
    expect(loopBtn.getAttribute("aria-pressed")).toBe("true");
    expect(loopBtn.getAttribute("data-active")).toBe("true");
    await vi.waitFor(() => {
      expect(postJson).toHaveBeenCalledWith("/api/pet/chains", {
        chains: [
          { id: "c1", name: "微风待机", steps: ["m1", "m2", "m3"], loop: true },
          { id: "c2", name: "闲适张望", steps: ["m1", "m2"], loop: false },
        ],
      });
    });
    fireEvent.click(loopBtn);
    expect(loopBtn.getAttribute("aria-pressed")).toBe("false");
    expect(loopBtn.getAttribute("data-active")).toBe("false");
  });

  it("opens the Live2D display window after the daemon resolves a model", async () => {
    const postJson = vi.fn().mockResolvedValue({
      ok: true,
      resolvedModel: "D:/models/x/x.model3.json",
      valid: true,
    });
    const openPetWindow = vi.fn().mockResolvedValue(true);
    const updatePetWindow = vi.fn().mockResolvedValue(true);
    (window as unknown as { lunac?: unknown }).lunac = { postJson, openPetWindow, updatePetWindow };
    render(<PetConsole />);
    fireEvent.change(screen.getByLabelText("模型文件夹"), { target: { value: "D:/models/x" } });
    await vi.waitFor(() => {
      expect(openPetWindow).toHaveBeenCalledTimes(1);
    });
    const sent = openPetWindow.mock.calls[0][0] as { model?: string };
    expect(sent.model).toBe("D:/models/x/x.model3.json");
    expect(updatePetWindow).toHaveBeenCalledTimes(1);
  });

  it("never opens the display window for an invalid model folder", async () => {
    const postJson = vi.fn().mockResolvedValue({ ok: false, valid: false });
    const openPetWindow = vi.fn().mockResolvedValue(true);
    (window as unknown as { lunac?: unknown }).lunac = { postJson, openPetWindow };
    render(<PetConsole />);
    fireEvent.change(screen.getByLabelText("模型文件夹"), { target: { value: "D:/nope" } });
    await vi.waitFor(() => {
      expect(postJson).toHaveBeenCalledWith("/api/pet/config", { model: "D:/nope" });
    });
    expect(openPetWindow).not.toHaveBeenCalled();
  });

  it("toggles proactive / voice / persona settings", () => {
    const onVoice = vi.fn();
    const onPersona = vi.fn();
    const onProactive = vi.fn();
    render(
      <PetConsole
        personas={[{ id: "both1", name: "通用", scope: "both" }]}
        activePetPersonaId=""
        onVoiceChange={onVoice}
        onPersonaChange={onPersona}
        onProactiveChange={onProactive}
      />,
    );
    fireEvent.click(screen.getByRole("tab", { name: "主动" }));
    fireEvent.click(
      screen.getByRole("switch", { name: "开启主动搭话（改完立刻生效，不用保存）" }),
    );
    expect(onProactive.mock.calls[0][0]).toMatchObject({ enabled: true });

    fireEvent.click(screen.getByRole("tab", { name: "语音" }));
    fireEvent.click(screen.getByRole("switch", { name: "朗读回复" }));
    fireEvent.change(screen.getByLabelText("语音语速"), { target: { value: "1.4" } });
    fireEvent.click(screen.getByRole("button", { name: "保存语音设置" }));
    expect(onVoice.mock.calls[0][0]).toMatchObject({ enabled: true, rate: 1.4 });

    fireEvent.click(screen.getByRole("tab", { name: "人格" }));
    fireEvent.click(screen.getByLabelText("桌宠人格"));
    fireEvent.click(screen.getByRole("option", { name: "通用" }));
    expect(onPersona).toHaveBeenCalledWith("both1");
  });

  it("fires a demo collaboration highlight and keeps the toggle in localStorage", async () => {
    window.localStorage.clear();
    const showCollabHighlight = vi.fn().mockResolvedValue(true);
    (window as unknown as { lunac?: unknown }).lunac = { showCollabHighlight };
    render(<PetConsole standalone={false} />);
    fireEvent.click(screen.getByRole("tab", { name: "主动" }));

    const toggle = screen.getByRole("switch", { name: "覆层圈选提示" });
    expect(toggle.getAttribute("aria-checked")).toBe("true");
    fireEvent.click(screen.getByRole("button", { name: "测试覆层圈选" }));

    await vi.waitFor(() => {
      expect(screen.getByRole("status").textContent).toContain("按 Esc 急停");
    });
    const request = showCollabHighlight.mock.calls[0][0] as {
      rect: { width: number; height: number };
      durationMs?: number;
    };
    expect(request.rect.width).toBeGreaterThan(0);
    expect(request.durationMs).toBe(2200);

    // Off is persisted, and a disabled toggle refuses to paint anything.
    fireEvent.click(toggle);
    expect(window.localStorage.getItem("lunac.pet.proactiveOverlay")).toBe("false");
    fireEvent.click(screen.getByRole("button", { name: "测试覆层圈选" }));
    expect(showCollabHighlight).toHaveBeenCalledTimes(1);

  });

  it("saves the proactive talk frequency from the pill group", async () => {
    const postJson = vi.fn().mockResolvedValue({ ok: true, valid: true });
    (window as unknown as { lunac?: unknown }).lunac = { postJson };
    render(<PetConsole />);
    fireEvent.click(screen.getByRole("tab", { name: "主动" }));

    const group = screen.getByRole("group", { name: "主动搭话频次" });
    expect(Array.from(group.querySelectorAll("button")).length).toBe(4);
    expect(group.querySelector("select")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "频繁 (2分钟)" }));
    await vi.waitFor(() => {
      expect(postJson).toHaveBeenCalledWith("/api/pet/config", { proactiveCooldownSecs: 120 });
    });
    expect(screen.getByRole("button", { name: "频繁 (2分钟)" }).getAttribute("data-active")).toBe(
      "true",
    );
  });

  it("reports a privacy-blocked highlight and surfaces the emergency stop", async () => {
    window.localStorage.clear();
    const stopHandlers: ((reason: "escape" | "mouse_move" | "manual") => void)[] = [];
    const showCollabHighlight = vi.fn().mockResolvedValue(false);
    (window as unknown as { lunac?: unknown }).lunac = {
      showCollabHighlight,
      onCollabEmergencyStop: (callback: (reason: "escape" | "mouse_move" | "manual") => void) => {
        stopHandlers.push(callback);
        return () => {
          stopHandlers.length = 0;
        };
      },
    };
    render(<PetConsole standalone={false} />);
    fireEvent.click(screen.getByRole("tab", { name: "主动" }));
    fireEvent.click(screen.getByRole("button", { name: "测试覆层圈选" }));
    await vi.waitFor(() => {
      expect(screen.getByRole("status").textContent).toContain("隐私");
    });

    stopHandlers[0]?.("escape");
    await vi.waitFor(() => {
      expect(screen.getAllByRole("status").some((node) =>
        (node.textContent ?? "").includes("已急停覆层"),
      )).toBe(true);
    });
  });

  it("BATCH27: lists motions from the daemon's { ok, files } payload", async () => {
    // `/api/pet/motions` 回的是 `pet::motion_files_json` 的 `{ ok, files: [...] }`，
    // 不是 `{ motions: [...] }`；以前动作页永远停在「还没有动作」。
    const getJson = vi.fn(async (route: string) => {
      if (route === "/api/pet/motions") {
        return {
          ok: true,
          files: [
            { name: "lunac_charm_01_fan", path: "E:/m/lunac_charm_01_fan.motion3.json" },
            { name: "lunac_idle_wide", path: "E:/m/lunac_idle_wide.motion3.json" },
          ],
        };
      }
      return {};
    });
    (window as unknown as { lunac?: unknown }).lunac = { getJson };
    render(<PetConsole />);
    fireEvent.click(screen.getByRole("tab", { name: "动作" }));
    await vi.waitFor(() => {
      expect(screen.getByLabelText("播放 lunac_charm_01_fan")).toBeTruthy();
    });
    expect(screen.queryByText("还没有动作")).toBeNull();
    expect(screen.getByLabelText("播放 lunac_idle_wide")).toBeTruthy();
  });
});
