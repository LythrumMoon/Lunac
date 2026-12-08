// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  DEFAULT_TUNING,
  TuningWindow,
  clampDelay,
  clampFrequency,
  clampTuningDb,
  computeFrequencyResponse,
  graphX,
  graphY,
  type TuningApi,
  type TuningMeter,
  type TuningProbe,
  type TuningResponse,
  type TuningState,
} from "../src/renderer/windows/plugins/TuningWindow";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

const probe: TuningProbe = {
  sampleRate: 48_000,
  channels: 2,
  latencyMs: 0,
  engine: "tuning-engine",
};

const authoredState: TuningState = {
  ...DEFAULT_TUNING,
  enabled: true,
  preset: "custom",
  preampDb: -1.5,
  bassDb: 2,
  trebleDb: -1,
  filters: [
    { id: "b1", kind: "peaking", freqHz: 125, gainDb: 3, q: 1.2, on: true },
    { id: "b2", kind: "low_shelf", freqHz: 62, gainDb: -2, q: 0.707, on: true },
  ],
  delayMs: 250,
  channelCopy: [{ from: 0, to: 1 }],
  convolution: "C:/irs/room.wav",
};

const response: TuningResponse = {
  points: [
    { freqHz: 20, db: -1.5 },
    { freqHz: 200, db: 3.1 },
    { freqHz: 20_000, db: -1 },
  ],
  peakDb: 3.1,
  sampleRate: 48_000,
  channels: 2,
};

function makeApi(overrides: Partial<TuningApi> = {}): TuningApi {
  return {
    getState: vi.fn().mockResolvedValue(authoredState),
    getPresets: vi.fn().mockResolvedValue([
      { id: "flat", name: "Flat", builtin: true },
      { id: "bass", name: "Bass", builtin: true },
      { id: "vocal", name: "Vocal", builtin: true },
      { id: "treble", name: "Treble", builtin: true },
      { id: "loudness", name: "Loudness", builtin: true },
      { id: "Warm", name: "Warm", builtin: false },
    ]),
    getProbe: vi.fn().mockResolvedValue(probe),
    getResponse: vi.fn().mockResolvedValue(response),
    commitState: vi.fn().mockImplementation(async (value: TuningState) => value),
    setEnabled: vi
      .fn()
      .mockImplementation(async (enabled: boolean) => ({ ...authoredState, enabled })),
    reset: vi.fn().mockResolvedValue({ ...DEFAULT_TUNING, enabled: true, preset: "flat" }),
    savePreset: vi
      .fn()
      .mockImplementation(async (name: string) => ({ ...authoredState, preset: name })),
    applyPreset: vi
      .fn()
      .mockImplementation(async (name: string) => ({ ...authoredState, preset: name })),
    deletePreset: vi.fn().mockResolvedValue(authoredState),
    ...overrides,
  };
}

async function renderOnline(api: TuningApi, props: Record<string, unknown> = {}) {
  const result = render(<TuningWindow api={api} autoConnect={false} {...props} />);
  await waitFor(() => expect(api.getState).toHaveBeenCalled());
  await waitFor(() => expect(screen.getByText("Warm")).toBeTruthy());
  return result;
}

describe("tuning helpers", () => {
  it("clamps gain, delay and frequency to the engine ranges", () => {
    expect(clampTuningDb(-100)).toBe(-30);
    expect(clampTuningDb(40)).toBe(30);
    expect(clampDelay(-5)).toBe(0);
    expect(clampDelay(9000)).toBe(5000);
    expect(clampFrequency(1)).toBe(20);
    expect(clampFrequency(30_000)).toBe(20_000);
  });

  it("computes a stable 240-point RBJ fallback curve", () => {
    const points = computeFrequencyResponse(
      [{ id: "f", kind: "peaking", freqHz: 1_000, gainDb: 6, q: 1, on: true }],
      { preampDb: -1, bassDb: 2, trebleDb: 0 },
      48_000,
      true,
      true,
    );
    expect(points).toHaveLength(240);
    expect(points[0].freqHz).toBeCloseTo(20, 6);
    expect(points[239].freqHz).toBeCloseTo(20_000, 0);
    const peak = points.reduce((value, point) => Math.max(value, point.db), -Infinity);
    expect(peak).toBeGreaterThan(3);
    expect(graphX(20)).toBeLessThan(graphX(20_000));
    expect(graphY(30)).toBeLessThan(graphY(-30));
  });
});

describe("TuningWindow Peace EQ console", () => {
  it("renders the master strip, 10 default bands and no A/B blind test", async () => {
    const api = makeApi({
      getState: vi.fn().mockResolvedValue({ ...authoredState, filters: [] }),
    });
    const { container } = await renderOnline(api);

    expect(screen.getByLabelText("总音量增益")).toBeTruthy();
    expect(screen.getByLabelText("低音增益")).toBeTruthy();
    expect(screen.getByLabelText("高音增益")).toBeTruthy();
    expect(screen.getByRole("button", { name: "DSP 开关" })).toBeTruthy();
    expect(screen.getByTestId("tuning-engine-badge").textContent).toContain("48.0 kHz · 2 ch");
    expect(screen.getByRole("button", { name: "频响曲线" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "效果器面板" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "恢复默认" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "整体 +1 dB" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "整体 -1 dB" })).toBeTruthy();

    expect(container.querySelectorAll(".lunac-tuning__band")).toHaveLength(10);
    expect((screen.getByLabelText("频段 1 频率") as HTMLInputElement).value).toBe("31");
    expect(screen.queryByText(/A \/ B/)).toBeNull();
    expect(container.textContent).not.toContain("盲测");
  });

  it("edits master sliders, band gain and the filter kind", async () => {
    const onChange = vi.fn();
    const { container } = await renderOnline(makeApi(), { onChange });

    fireEvent.change(screen.getByLabelText("总音量增益"), { target: { value: "4.5" } });
    expect(onChange.mock.calls.at(-1)?.[0]).toMatchObject({ preampDb: 4.5 });

    fireEvent.change(screen.getByLabelText("频段 1 增益"), { target: { value: "6" } });
    const edited = onChange.mock.calls.at(-1)?.[0] as TuningState;
    expect(edited.filters[0]).toMatchObject({ gainDb: 6, freqHz: 125 });

    fireEvent.click(screen.getByRole("button", { name: "滤波器类型 1" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "low_shelf" }));
    const kindEdit = onChange.mock.calls.at(-1)?.[0] as TuningState;
    expect(kindEdit.filters[0].kind).toBe("low_shelf");
    expect(container.querySelector(".lunac-tuning__kind-popover")).toBeNull();
  });

  it("adds/removes bands and toggles band power", async () => {
    const onChange = vi.fn();
    const { container } = await renderOnline(makeApi(), { onChange });

    fireEvent.click(screen.getByRole("button", { name: "+" }));
    expect(container.querySelectorAll(".lunac-tuning__band")).toHaveLength(3);

    fireEvent.click(screen.getByRole("button", { name: "-" }));
    expect(container.querySelectorAll(".lunac-tuning__band")).toHaveLength(2);

    fireEvent.click(screen.getByRole("button", { name: "频段 1 开关" }));
    const toggled = onChange.mock.calls.at(-1)?.[0] as TuningState;
    expect(toggled.filters[0].on).toBe(false);
  });

  it("targets per-channel ifElse filters when L or R is selected", async () => {
    const onChange = vi.fn();
    await renderOnline(makeApi(), { onChange });

    fireEvent.click(screen.getByRole("radio", { name: "左声道 (L)" }));
    fireEvent.change(screen.getByLabelText("频段 2 增益"), { target: { value: "8" } });
    const edited = onChange.mock.calls.at(-1)?.[0] as TuningState;
    expect(edited.ifElse[0]).toMatchObject({ channel: 0 });
    expect(edited.ifElse[0].then[1].gainDb).toBe(8);

    fireEvent.click(screen.getByRole("radio", { name: "右声道 (R)" }));
    expect(screen.getByRole("radio", { name: "右声道 (R)" }).getAttribute("aria-checked")).toBe(
      "true",
    );
  });

  it("opens the interactive frequency response graph", async () => {
    const api = makeApi();
    const onChange = vi.fn();
    const { container } = await renderOnline(api, { onChange });

    fireEvent.click(screen.getByRole("button", { name: "频响曲线" }));
    const dialog = screen.getByRole("dialog", { name: "频响曲线" });
    expect(dialog).toBeTruthy();
    expect(screen.getByTestId("tuning-response-graph")).toBeTruthy();
    expect(screen.getByTestId("tuning-peak-readout").textContent).toContain("dB");
    expect(container.querySelectorAll('[data-testid^="tuning-graph-dot-"]')).toHaveLength(2);
    expect(screen.getByLabelText("包含总增益")).toBeTruthy();
    expect(screen.getByLabelText("包含低高音")).toBeTruthy();

    await waitFor(() => expect(api.getResponse).toHaveBeenCalled());

    fireEvent.change(screen.getByLabelText("包含总增益"), { target: { checked: false } });
    fireEvent.pointerDown(screen.getByTestId("tuning-graph-dot-0"), {
      clientX: 220,
      clientY: 90,
    });
    fireEvent.pointerMove(window, { clientX: 260, clientY: 60 });
    fireEvent.pointerUp(window);
    expect(onChange).toHaveBeenCalled();
  });

  it("opens the metallic-knob effects panel and edits the global effects", async () => {
    const onChange = vi.fn();
    await renderOnline(makeApi(), { onChange });

    fireEvent.click(screen.getByRole("button", { name: "效果器面板" }));
    expect(screen.getByRole("dialog", { name: "效果器面板" })).toBeTruthy();
    expect(screen.getByTestId("tuning-delay-knob")).toBeTruthy();
    expect(screen.getByText("立体声平衡")).toBeTruthy();
    expect(screen.getByText("耳机交叉馈送 Crossfeed")).toBeTruthy();
    expect(screen.getByText("立体声加宽")).toBeTruthy();

    fireEvent.contextMenu(screen.getByTestId("tuning-delay-knob"));
    expect((onChange.mock.calls.at(-1)?.[0] as TuningState).delayMs).toBe(0);

    fireEvent.change(screen.getByLabelText("IR 卷积路径"), {
      target: { value: "C:/irs/hall.wav" },
    });
    expect((onChange.mock.calls.at(-1)?.[0] as TuningState).convolution).toBe("C:/irs/hall.wav");

    fireEvent.click(screen.getByLabelText("声道复制 R L"));
    const copied = onChange.mock.calls.at(-1)?.[0] as TuningState;
    expect(copied.channelCopy).toEqual(
      expect.arrayContaining([{ from: 0, to: 1 }, { from: 1, to: 0 }]),
    );
  });

  it("saves, applies and deletes presets through the tuning API", async () => {
    const api = makeApi();
    const onSavePreset = vi.fn();
    const onApplyPreset = vi.fn();
    await renderOnline(api, { onSavePreset, onApplyPreset });

    fireEvent.change(screen.getByLabelText("预设名称"), { target: { value: "Bright" } });
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    expect(onSavePreset).toHaveBeenCalledWith("Bright");
    expect(api.savePreset).toHaveBeenCalledWith("Bright", true);

    fireEvent.click(screen.getByRole("button", { name: "Warm" }));
    expect(onApplyPreset).toHaveBeenCalledWith("Warm");
    expect(api.applyPreset).toHaveBeenCalledWith("Warm");

    fireEvent.click(screen.getByRole("button", { name: "删除预设 Warm" }));
    expect(api.deletePreset).toHaveBeenCalledWith("Warm");
  });

  it("toggles master DSP, nudges all bands and resets the chain", async () => {
    const api = makeApi();
    const onChange = vi.fn();
    await renderOnline(api, { onChange });

    fireEvent.click(screen.getByRole("button", { name: "DSP 开关" }));
    expect(api.setEnabled).toHaveBeenCalledWith(false);

    fireEvent.click(screen.getByRole("button", { name: "整体 +1 dB" }));
    const nudged = onChange.mock.calls.at(-1)?.[0] as TuningState;
    expect(nudged.filters[0].gainDb).toBe(4);

    fireEvent.click(screen.getByRole("button", { name: "恢复默认" }));
    await waitFor(() => expect(api.reset).toHaveBeenCalled());
  });

  it("hides the inner header when embedded and keeps bottom clearance", () => {
    const { container } = render(
      <TuningWindow api={null} autoConnect={false} embedded />,
    );
    expect(container.querySelector(".lunac-tuning__head")).toBeNull();
    expect(container.querySelector('.lunac-tuning[data-embedded="true"]')).toBeTruthy();
    expect(screen.queryByRole("button", { name: "关闭调音" })).toBeNull();
  });

  it("stays usable offline with the local fallback", async () => {
    const onChange = vi.fn();
    const { container } = render(
      <TuningWindow
        api={null}
        autoConnect={false}
        initialState={{ ...DEFAULT_TUNING, enabled: true, preset: "bass" }}
        onChange={onChange}
      />,
    );
    expect(screen.getAllByText("离线预览").length).toBeGreaterThan(0);
    expect(container.querySelectorAll(".lunac-tuning__band")).toHaveLength(10);

    fireEvent.click(screen.getByRole("button", { name: "Flat" }));
    await waitFor(() => {
      const last = onChange.mock.calls.at(-1)?.[0] as TuningState | undefined;
      expect(last?.preset).toBe("flat");
    });
  });
});

describe("TuningWindow Phase 2 stereo and live meter", () => {
  const meter: TuningMeter = {
    peakL: 0.71,
    peakR: 0.32,
    rmsL: 0.25,
    rmsR: 0.12,
    peakDbL: -3,
    peakDbR: -9.9,
    rmsDbL: -12,
    rmsDbR: -18.4,
    clippedSamples: 4,
    autoPreampReductionDb: 2.5,
  };

  it("renders the Phase 2 effect controls and dispatches them through updateChain", async () => {
    const api = makeApi();
    const onChange = vi.fn();
    const { container } = await renderOnline(api, { onChange });

    fireEvent.click(screen.getByRole("button", { name: "效果器面板" }));
    expect(screen.getByRole("dialog", { name: "效果器面板" })).toBeTruthy();
    expect(screen.getByLabelText("立体声平衡")).toBeTruthy();
    expect(screen.getByLabelText("左声道阻尼")).toBeTruthy();
    expect(screen.getByLabelText("右声道阻尼")).toBeTruthy();
    expect(screen.getByLabelText("左声道延迟 us 滑杆")).toBeTruthy();
    expect(screen.getByLabelText("右声道延迟 us 滑杆")).toBeTruthy();
    expect(screen.getByLabelText("交叉馈送强度")).toBeTruthy();
    expect(screen.getByLabelText("立体声加宽")).toBeTruthy();
    expect(container.querySelector("select")).toBeNull();

    fireEvent.change(screen.getByLabelText("立体声平衡"), { target: { value: "-0.4" } });
    await waitFor(() =>
      expect(api.commitState).toHaveBeenLastCalledWith(
        expect.objectContaining({ balance: -0.4 }),
      ),
    );
    expect(onChange.mock.calls.at(-1)?.[0]).toMatchObject({ balance: -0.4 });

    fireEvent.click(screen.getByRole("radio", { name: "交叉馈送 Chu Moy" }));
    await waitFor(() =>
      expect(api.commitState).toHaveBeenLastCalledWith(
        expect.objectContaining({ crossfeedMode: "chu_moy" }),
      ),
    );
    expect(screen.getByRole("radio", { name: "交叉馈送 Chu Moy" }).getAttribute("aria-checked")).toBe(
      "true",
    );

    fireEvent.change(screen.getByLabelText("交叉馈送强度"), { target: { value: "80" } });
    await waitFor(() =>
      expect(api.commitState).toHaveBeenLastCalledWith(
        expect.objectContaining({ crossfeedStrength: 0.8 }),
      ),
    );

    fireEvent.change(screen.getByLabelText("立体声加宽"), { target: { value: "150" } });
    await waitFor(() =>
      expect(api.commitState).toHaveBeenLastCalledWith(
        expect.objectContaining({ stereoWidth: 1.5 }),
      ),
    );
    expect(screen.getByTestId("tuning-stereo-width-value").textContent).toContain("150%");

    fireEvent.change(screen.getByLabelText("右声道延迟数值"), { target: { value: "1250" } });
    await waitFor(() =>
      expect(api.commitState).toHaveBeenLastCalledWith(
        expect.objectContaining({ rightDelayUs: 1250 }),
      ),
    );
  });

  it("renders the live L/R meter with dB readout, clip and auto preamp badges", async () => {
    const getMeter = vi.fn().mockResolvedValue(meter);
    const api = makeApi({ getMeter });
    await renderOnline(api);

    await waitFor(() =>
      expect(screen.getByTestId("tuning-meter-L-db").textContent).toBe("-3.0"),
    );
    expect(screen.getByTestId("tuning-meter-R-db").textContent).toBe("-9.9");
    expect(getMeter).toHaveBeenCalled();
    expect(screen.getByTestId("tuning-meter-clip").getAttribute("data-active")).toBe("true");
    expect(screen.getByTestId("tuning-meter-clip").textContent).toContain("4");
    expect(screen.queryByTestId("tuning-auto-preamp-db")).toBeNull();

    fireEvent.click(screen.getByTestId("tuning-auto-preamp"));
    await waitFor(() => expect(screen.getByTestId("tuning-auto-preamp-db")).toBeTruthy());
    expect(screen.getByTestId("tuning-auto-preamp").getAttribute("aria-pressed")).toBe("true");
    expect(screen.getByTestId("tuning-auto-preamp-db").textContent).toContain("2.5");
  });

  it("stops polling the meter when the DSP chain is disabled", async () => {
    const getMeter = vi.fn().mockResolvedValue(meter);
    const setEnabled = vi
      .fn()
      .mockImplementation(async (enabled: boolean) => ({ ...authoredState, enabled }));
    const api = makeApi({ getMeter, setEnabled });
    await renderOnline(api);

    await waitFor(() =>
      expect(screen.getByTestId("tuning-meter-L-db").textContent).toBe("-3.0"),
    );

    fireEvent.click(screen.getByRole("button", { name: "DSP 开关" }));
    await waitFor(() => expect(setEnabled).toHaveBeenCalledWith(false));
    await waitFor(() => expect(screen.queryByTestId("tuning-meter")).toBeNull());

    const callsAfterDisable = getMeter.mock.calls.length;
    await new Promise((resolve) => setTimeout(resolve, 600));
    expect(getMeter.mock.calls.length).toBe(callsAfterDisable);

    fireEvent.click(screen.getByRole("button", { name: "DSP 开关" }));
    await waitFor(() => expect(setEnabled).toHaveBeenCalledWith(true));
    await waitFor(() => expect(screen.getByTestId("tuning-meter")).toBeTruthy());
  });

  it("imports Equalizer APO text through the EAPO panel", async () => {
    const importedState: TuningState = {
      ...authoredState,
      preset: "custom",
      filters: [{ id: "eapo-1", kind: "peaking", freqHz: 105, gainDb: 3, q: 0.7, on: true }],
    };
    const importEapo = vi.fn().mockResolvedValue({
      state: importedState,
      response: { ...response, peakDb: 3, points: [{ freqHz: 105, db: 3 }] },
    });
    const api = makeApi({ importEapo });
    await renderOnline(api);

    fireEvent.click(screen.getByRole("button", { name: "导入 EAPO" }));
    const dialog = screen.getByRole("dialog", { name: "EAPO 导入导出" });
    expect(dialog).toBeTruthy();

    fireEvent.change(screen.getByLabelText("EAPO 文本"), {
      target: { value: "Filter: ON PK Fc 105 Hz Gain 3.0 dB Q 0.70" },
    });
    fireEvent.click(screen.getByRole("button", { name: "应用导入" }));

    await waitFor(() =>
      expect(importEapo).toHaveBeenCalledWith("Filter: ON PK Fc 105 Hz Gain 3.0 dB Q 0.70"),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "EAPO 导入导出" })).toBeNull(),
    );
    expect((screen.getByLabelText("频段 1 频率") as HTMLInputElement).value).toBe("105");
  });

  it("exports the chain as Equalizer APO text and copies it", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const eapoText = [
      "Preamp: -1.5 dB",
      "Filter 1: ON PK Fc 125 Hz Gain 3.0 dB Q 1.20",
      "Filter 2: ON LSC Fc 62 Hz Gain -2.0 dB Q 0.707",
    ].join("\n");
    const exportEapo = vi.fn().mockResolvedValue(eapoText);
    const api = makeApi({ exportEapo });
    await renderOnline(api);

    fireEvent.click(screen.getByRole("button", { name: "导出 EAPO" }));
    await waitFor(() =>
      expect((screen.getByLabelText("EAPO 导出文本") as HTMLTextAreaElement).value).toBe(eapoText),
    );
    expect(exportEapo).toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "复制文本" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(eapoText));
    await waitFor(() => expect(screen.getByText("已复制到剪贴板")).toBeTruthy());
  });
});
