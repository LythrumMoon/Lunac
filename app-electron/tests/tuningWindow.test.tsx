// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  DEFAULT_TUNING,
  TuningWindow,
  clampDelay,
  clampTuningDb,
} from "../src/renderer/windows/plugins/TuningWindow";

afterEach(cleanup);

describe("tuning helpers", () => {
  it("clamps gain and delay", () => {
    expect(clampTuningDb(-100)).toBe(-24);
    expect(clampTuningDb(30)).toBe(24);
    expect(clampDelay(-5)).toBe(0);
    expect(clampDelay(9000)).toBe(5000);
  });
});

describe("TuningWindow", () => {
  it("edits sliders/EQ and commits the chain", () => {
    const onChange = vi.fn();
    const onCommit = vi.fn();
    render(<TuningWindow onChange={onChange} onCommit={onCommit} />);
    fireEvent.change(screen.getByLabelText("低音"), { target: { value: "3.5" } });
    expect(onChange).toHaveBeenCalledWith({ bassDb: 3.5 });
    expect(screen.getByText("3.5 dB")).toBeTruthy();

    fireEvent.change(screen.getByLabelText("频段 1"), { target: { value: "6" } });
    expect(onChange).toHaveBeenCalledWith({
      graphicEq: [6, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    });

    fireEvent.click(screen.getByRole("button", { name: "提交整条链" }));
    expect(onCommit).toHaveBeenCalled();
    expect(onCommit.mock.calls[0][0]).toMatchObject({ bassDb: 3.5 });
  });

  it("adds/removes filters and switches channel slots", () => {
    render(<TuningWindow initialState={DEFAULT_TUNING} />);
    expect(screen.getByText("滤波器（0）")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "添加滤波器" }));
    expect(screen.getByText("滤波器（1）")).toBeTruthy();
    expect(screen.getByText("peaking")).toBeTruthy();
    fireEvent.click(screen.getByLabelText("删除滤波器 peaking"));
    expect(screen.getByText("滤波器（0）")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "R" }));
    expect(screen.getByRole("button", { name: "R" }).getAttribute("data-active")).toBe("true");
  });

  it("saves/applies presets, toggles A/B and runs the probe", async () => {
    const onSavePreset = vi.fn();
    const onApplyPreset = vi.fn();
    const onProbe = vi.fn().mockResolvedValue({
      sampleRate: 48000,
      channels: 2,
      latencyMs: 12,
      engine: "tuning-engine",
    });
    render(
      <TuningWindow
        presets={[{ id: "p1", name: "Warm" }]}
        onSavePreset={onSavePreset}
        onApplyPreset={onApplyPreset}
        onProbe={onProbe}
      />,
    );
    fireEvent.change(screen.getByLabelText("预设名称"), { target: { value: "Bright" } });
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    expect(onSavePreset).toHaveBeenCalledWith("Bright");

    const row = screen.getByText("Warm").closest("li")!;
    fireEvent.click(row.querySelector("button")!);
    expect(onApplyPreset).toHaveBeenCalledWith("p1");

    fireEvent.click(screen.getByRole("button", { name: "B" }));
    expect(screen.getByRole("button", { name: "B" }).getAttribute("data-active")).toBe("true");

    fireEvent.click(screen.getByRole("button", { name: "探测引擎" }));
    expect(await screen.findByTestId("tuning-probe")).toBeTruthy();
    expect(screen.getByTestId("tuning-probe").textContent).toContain("48.0 kHz");
    expect(screen.getByTestId("tuning-probe").textContent).toContain("12 ms");
  });

  it("edits global delay and effects", () => {
    const onChange = vi.fn();
    render(<TuningWindow onChange={onChange} />);
    fireEvent.change(screen.getByLabelText("延迟"), { target: { value: "250" } });
    expect(onChange).toHaveBeenCalledWith({ delayMs: 250 });
    fireEvent.click(screen.getByLabelText("声道复制"));
    expect(onChange).toHaveBeenCalledWith({ channelCopy: true });
    fireEvent.click(screen.getByLabelText("卷积"));
    expect(onChange).toHaveBeenCalledWith({ convolution: true });
  });
});
