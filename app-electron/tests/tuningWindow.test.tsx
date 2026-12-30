// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  DEFAULT_TUNING,
  DraftNumberInput,
  TuningWindow,
  VBCABLE_POLL_MS,
  clampDelay,
  clampFrequency,
  clampTuningDb,
  computeFrequencyResponse,
  formatEngineFormat,
  friendlyDeviceName,
  graphX,
  graphY,
  type AudioRoutingMode,
  type GlobalAudioStatus,
  type TuningApi,
  type TuningMeter,
  type TuningProbe,
  type TuningResponse,
  type TuningState,
  type VbCableDownloadProgress,
} from "../src/renderer/windows/plugins/TuningWindow";
import { summarizeEapoText, summarizeFrText } from "../src/renderer/api/tuningClient";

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

function DraftHarness({
  initial,
  onCommit,
  clamp,
  ariaLabel,
}: {
  initial: number;
  onCommit: (next: number) => void;
  clamp?: (value: number) => number;
  ariaLabel: string;
}) {
  const [value, setValue] = useState(initial);
  return (
    <DraftNumberInput
      aria-label={ariaLabel}
      value={value}
      clamp={clamp}
      onCommit={(next) => {
        setValue(next);
        onCommit(next);
      }}
    />
  );
}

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

/** 三分页重构后：模式切换 / 设备 / 缓冲档位 / 诊断都在「路由与设备」分页。 */
function openRoutingTab() {
  fireEvent.click(screen.getByTestId("tuning-subtab-routing"));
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

  it("formats the real engine format and shows a dash when it is unknown", () => {
    expect(formatEngineFormat(48_000, 2)).toBe("48.0 kHz · 2 ch");
    expect(formatEngineFormat(44_100, 16)).toBe("44.1 kHz · 16 ch");
    expect(formatEngineFormat(null, null)).toBe("—");
    expect(formatEngineFormat(undefined, undefined)).toBe("—");
    expect(formatEngineFormat(0, 0)).toBe("—");
    expect(formatEngineFormat(96_000, null)).toBe("96.0 kHz");
  });

  it("aliases the 16-channel virtual cable and leaves other devices alone", () => {
    expect(friendlyDeviceName("CABLE-16ch")).toBe("Lunac 虚拟声卡（16ch）");
    expect(friendlyDeviceName("CABLE Output (VB-Audio Virtual Cable, 16ch)")).toBe(
      "Lunac 虚拟声卡（16ch）",
    );
    expect(friendlyDeviceName("CABLE Input (VB-Audio Virtual Cable)")).toBe(
      "CABLE Input (VB-Audio Virtual Cable)",
    );
    expect(friendlyDeviceName("扬声器 (Realtek Audio)")).toBe("扬声器 (Realtek Audio)");
    expect(friendlyDeviceName(null)).toBe("");
  });

  it("keeps free-form drafts editable while committing only parseable numbers", () => {
    const commits: number[] = [];
    render(
      <DraftHarness ariaLabel="gain draft" initial={0} onCommit={(next) => commits.push(next)} />,
    );
    const input = screen.getByLabelText("gain draft") as HTMLInputElement;
    expect(input.type).toBe("text");
    expect(input.inputMode).toBe("decimal");

    // 聚焦后可以完全删空，也可以只留一个负号 / 小数点（绝不回退成 0）。
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "" } });
    expect(input.value).toBe("");
    fireEvent.change(input, { target: { value: "-" } });
    expect(input.value).toBe("-");
    fireEvent.change(input, { target: { value: "-." } });
    expect(input.value).toBe("-.");
    expect(commits).toEqual([]);

    // 输入成合法数字时才提交。
    fireEvent.change(input, { target: { value: "-3.5" } });
    expect(commits).toEqual([-3.5]);

    // 失焦时把草稿格式化回外部值的展示形式。
    fireEvent.blur(input);
    expect(input.value).toBe("-3.5");
  });

  it("restores the last valid value on blur and cancels on Escape", () => {
    const commits: number[] = [];
    render(
      <DraftHarness ariaLabel="q draft" initial={1.2} onCommit={(next) => commits.push(next)} />,
    );
    const input = screen.getByLabelText("q draft") as HTMLInputElement;

    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "2.5" } });
    expect(commits).toEqual([2.5]);
    fireEvent.change(input, { target: { value: "" } });
    expect(input.value).toBe("");
    fireEvent.blur(input);
    // 空草稿回退到上一次有效值（并确保外部也一致）。
    expect(input.value).toBe("2.5");

    // Esc 取消本次编辑：回到聚焦时的原值。
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "9" } });
    fireEvent.keyDown(input, { key: "Escape" });
    expect(input.value).toBe("2.5");
  });

  it("clamps committed values through the provided clamp", () => {
    const commits: number[] = [];
    render(
      <DraftHarness
        ariaLabel="clamped draft"
        initial={0}
        clamp={clampTuningDb}
        onCommit={(next) => commits.push(next)}
      />,
    );
    const input = screen.getByLabelText("clamped draft") as HTMLInputElement;
    fireEvent.focus(input);
    fireEvent.change(input, { target: { value: "99" } });
    expect(commits).toEqual([30]);
  });

  it("summarises EAPO and FR text before importing", () => {
    const summary = summarizeEapoText(
      [
        "Preamp: -6.0 dB",
        "# a comment",
        "Filter 1: ON PK Fc 105 Hz Gain 3.0 dB Q 0.70",
        "Filter 2: OFF LSC Fc 62 Hz Gain -2.5 dB Q 0.707",
      ].join("\n"),
    );
    expect(summary.preampDb).toBe(-6);
    expect(summary.filters).toHaveLength(2);
    expect(summary.filters[0]).toMatchObject({
      kind: "PK",
      freqHz: 105,
      gainDb: 3,
      q: 0.7,
      on: true,
    });
    expect(summary.filters[1].on).toBe(false);

    const fr = summarizeFrText("20 -2\n1000 0\n10000,1.5\n# tail\n", 2);
    expect(fr.count).toBe(3);
    expect(fr.minFreqHz).toBe(20);
    expect(fr.maxFreqHz).toBe(10_000);
    expect(fr.preview).toHaveLength(2);
    expect(summarizeFrText("").count).toBe(0);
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
    // 内嵌频响曲线取代了旧的「频响曲线」按钮 + 弹窗入口。
    expect(screen.getByRole("img", { name: "实时频率响应曲线" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "耳机 FR 拟合" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "频响曲线" })).toBeNull();
    expect(screen.queryByRole("dialog", { name: "频响曲线" })).toBeNull();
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

  it("draws the response curve inline and edits bands from its control points", async () => {
    const api = makeApi();
    const onChange = vi.fn();
    const { container } = await renderOnline(api, { onChange });

    // 曲线内嵌在参数矩阵里，不再有弹窗。
    expect(screen.queryByRole("dialog", { name: "频响曲线" })).toBeNull();
    expect(screen.getByRole("img", { name: "实时频率响应曲线" })).toBeTruthy();
    expect(
      container.querySelector(".lunac-tuning__inline-curve-path")?.getAttribute("d"),
    ).toMatch(/^M/);
    expect(screen.getByRole("radio", { name: "频响纵轴 ±12 dB" })).toBeTruthy();
    expect(screen.getByRole("radio", { name: "频响纵轴 ±30 dB" })).toBeTruthy();

    // 两个轻量胶囊开关决定曲线是否叠加总增益 / 低高音。
    const preampPill = screen.getByRole("switch", { name: "包含总增益" });
    expect(preampPill.getAttribute("aria-checked")).toBe("true");
    fireEvent.click(preampPill);
    expect(screen.getByRole("switch", { name: "包含总增益" }).getAttribute("aria-checked")).toBe(
      "false",
    );
    expect(screen.getByRole("switch", { name: "包含低高音" }).getAttribute("aria-checked")).toBe(
      "true",
    );
    fireEvent.click(screen.getByRole("switch", { name: "包含低高音" }));
    expect(screen.getByRole("switch", { name: "包含低高音" }).getAttribute("aria-checked")).toBe(
      "false",
    );

    // 控制点与频段一一对应，双击即把该段增益归零。
    const dots = container.querySelectorAll(".lunac-tuning__inline-curve-dot");
    expect(dots).toHaveLength(2);
    fireEvent.doubleClick(dots[1]);
    expect(onChange).toHaveBeenCalled();
    expect((onChange.mock.calls.at(-1)?.[0] as TuningState).filters[1].gainDb).toBe(0);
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

    // 恢复默认改成二次确认：第一下只待命，第二下才真正清空整条链。
    fireEvent.click(screen.getByRole("button", { name: "恢复默认" }));
    expect(screen.getByRole("button", { name: "恢复默认" }).getAttribute("data-armed")).toBe(
      "true",
    );
    expect(api.reset).not.toHaveBeenCalled();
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

  it("imports an Equalizer APO file through the EAPO panel", async () => {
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

    const file = new File(
      ["Preamp: -1.5 dB\nFilter 1: ON PK Fc 105 Hz Gain 3.0 dB Q 0.70"],
      "eq.txt",
      { type: "text/plain" },
    );
    fireEvent.change(screen.getByLabelText("选择 EAPO 文件", { selector: "input" }), {
      target: { files: [file] },
    });

    // 结构化摘要（前置增益 + 频段数 + 预览表）先出现，用户不必读原始文本。
    await waitFor(() =>
      expect(screen.getByTestId("tuning-eapo-summary").textContent).toContain("前置增益 -1.5 dB"),
    );
    expect(screen.getByTestId("tuning-eapo-summary").textContent).toContain("105 Hz");

    fireEvent.click(screen.getByRole("button", { name: "应用导入" }));

    await waitFor(() =>
      expect(importEapo).toHaveBeenCalledWith(
        "Preamp: -1.5 dB\nFilter 1: ON PK Fc 105 Hz Gain 3.0 dB Q 0.70",
      ),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "EAPO 导入导出" })).toBeNull(),
    );
    expect((screen.getByLabelText("频段 1 频率") as HTMLInputElement).value).toBe("105");
  });

  it("exports the chain as an EAPO file, summarises it and copies it", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const createObjectURL = vi.fn().mockReturnValue("blob:eapo");
    const revokeObjectURL = vi.fn();
    Object.defineProperty(URL, "createObjectURL", {
      configurable: true,
      value: createObjectURL,
    });
    Object.defineProperty(URL, "revokeObjectURL", {
      configurable: true,
      value: revokeObjectURL,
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
      expect(screen.getByTestId("tuning-eapo-summary").textContent).toContain("频段 2"),
    );
    expect(exportEapo).toHaveBeenCalled();

    // 原文收在 <details> 里，不再默认摊给用户看。
    expect(
      (screen.getByLabelText("EAPO 导出文本") as HTMLTextAreaElement).value,
    ).toBe(eapoText);

    fireEvent.click(screen.getByRole("button", { name: "保存 EAPO 文件" }));
    await waitFor(() => expect(createObjectURL).toHaveBeenCalled());
    await waitFor(() => expect(screen.getByText("已保存为 eapo-tuning.txt")).toBeTruthy());

    fireEvent.click(screen.getByRole("button", { name: "复制文本" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(eapoText));
    await waitFor(() => expect(screen.getByTestId("tuning-eapo-copy").textContent).toBe("已复制"));
  });
});

describe("TuningWindow internal / global audio routing", () => {
  function makeGlobalStatus(
    mode: AudioRoutingMode,
    vbcableInstalled: boolean,
  ): GlobalAudioStatus {
    return {
      mode,
      vbcableInstalled,
      cableInputName: vbcableInstalled ? "CABLE Input (VB-Audio Virtual Cable)" : null,
      cableOutputName: vbcableInstalled ? "CABLE Output (VB-Audio Virtual Cable)" : null,
      // Batch 14: the picker only ever lists real physical speakers. The virtual
      // cable endpoints listed here on purpose prove the renderer filters them out.
      outputDevices: [
        { id: "cable-in", name: "CABLE Input (VB-Audio Virtual Cable)", isDefault: false },
        {
          id: "speakers",
          name: "Speakers (Realtek High Definition Audio)",
          isDefault: true,
        },
        { id: "headphones", name: "Headphones (USB Audio)", isDefault: false },
      ],
      selectedOutput: vbcableInstalled ? "speakers" : null,
      running: true,
      error: null,
    };
  }

  function makeProgress(
    patch: Partial<VbCableDownloadProgress> = {},
  ): VbCableDownloadProgress {
    return {
      active: true,
      stage: "downloading",
      fileName: "VBCABLE_Driver_Pack45.zip",
      downloadedBytes: 0,
      totalBytes: 0,
      percent: 0,
      speedBytesPerSec: 0,
      vbcableInstalled: false,
      error: null,
      ...patch,
    };
  }

  it("switches straight to global mode when VB-Cable is already installed", async () => {
    const setGlobalMode = vi
      .fn()
      .mockImplementation(async (mode: AudioRoutingMode) => makeGlobalStatus(mode, true));
    const api = makeApi({
      getGlobalStatus: vi.fn().mockResolvedValue(makeGlobalStatus("internal", true)),
      setGlobalMode,
    });
    await renderOnline(api);
    openRoutingTab();

    fireEvent.click(screen.getByRole("radio", { name: "全局" }));

    // Mode switch only: the device / buffer profile are left to the daemon.
    await waitFor(() => expect(setGlobalMode).toHaveBeenCalledWith("global"));
    await waitFor(() =>
      expect(screen.getByRole("radio", { name: "全局" }).getAttribute("aria-checked")).toBe(
        "true",
      ),
    );
    expect(screen.queryByRole("dialog")).toBeNull();
    // Batch 14：状态行轻量标注「系统入口已托管至 Lunac 虚拟声卡」。
    expect(screen.getByTestId("tuning-mode-hint").textContent).toContain("系统入口已托管至");
    expect(screen.getByTestId("tuning-mode-hint").textContent).toContain("CABLE Input");
  });

  it("opens the VB-Cable prompt when the driver is missing and stays internal on cancel", async () => {
    const setGlobalMode = vi.fn();
    const api = makeApi({
      getGlobalStatus: vi.fn().mockResolvedValue(makeGlobalStatus("internal", false)),
      setGlobalMode,
    });
    await renderOnline(api);
    openRoutingTab();

    fireEvent.click(screen.getByRole("radio", { name: "全局" }));

    const dialog = await screen.findByRole("dialog", { name: "未检测到虚拟声卡驱动" });
    expect(dialog).toBeTruthy();
    expect(screen.getByRole("button", { name: "自动下载" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "取消开启" })).toBeTruthy();
    expect(setGlobalMode).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "取消开启" }));

    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "未检测到虚拟声卡驱动" })).toBeNull(),
    );
    expect(screen.getByRole("radio", { name: "内部" }).getAttribute("aria-checked")).toBe(
      "true",
    );
    expect(setGlobalMode).not.toHaveBeenCalled();
  });

  it("shows a live cancellable download progress modal", async () => {
    const cancelVbCableDownload = vi.fn().mockResolvedValue({ ok: true, cancelled: true });
    const getVbCableProgress = vi.fn().mockResolvedValue(
      makeProgress({
        downloadedBytes: 12_500_000,
        totalBytes: 25_000_000,
        percent: 50,
        speedBytesPerSec: 2.5 * 1024 * 1024,
      }),
    );
    const api = makeApi({
      getGlobalStatus: vi.fn().mockResolvedValue(makeGlobalStatus("internal", false)),
      setGlobalMode: vi.fn(),
      startVbCableDownload: vi.fn().mockResolvedValue({ ok: true, started: true }),
      getVbCableProgress,
      cancelVbCableDownload,
    });
    await renderOnline(api);
    openRoutingTab();

    fireEvent.click(screen.getByRole("radio", { name: "全局" }));
    await screen.findByRole("dialog", { name: "未检测到虚拟声卡驱动" });
    fireEvent.click(screen.getByRole("button", { name: "自动下载" }));

    expect(api.startVbCableDownload).toHaveBeenCalled();
    const downloadDialog = screen.getByRole("dialog", { name: "正在下载虚拟声卡驱动" });
    expect(downloadDialog).toBeTruthy();
    expect(screen.queryByRole("dialog", { name: "未检测到虚拟声卡驱动" })).toBeNull();

    await waitFor(() => expect(getVbCableProgress).toHaveBeenCalled(), {
      timeout: VBCABLE_POLL_MS * 20,
    });

    const track = await screen.findByTestId("tuning-vbcable-progress");
    expect(track.getAttribute("aria-valuenow")).toBe("50");
    expect((track.firstElementChild as HTMLElement).style.width).toBe("50%");
    expect(screen.getByTestId("tuning-vbcable-file").textContent).toBe(
      "VBCABLE_Driver_Pack45.zip",
    );
    expect(screen.getByTestId("tuning-vbcable-percent").textContent).toBe("50%");
    expect(screen.getByTestId("tuning-vbcable-speed").textContent).toBe("2.50 MB/s");

    fireEvent.click(screen.getByRole("button", { name: "取消下载" }));
    expect(cancelVbCableDownload).toHaveBeenCalled();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("radio", { name: "内部" }).getAttribute("aria-checked")).toBe(
      "true",
    );
    expect(api.setGlobalMode as unknown as ReturnType<typeof vi.fn>).not.toHaveBeenCalled();
  });

  it("auto-activates global mode and syncs the chain once the download completes", async () => {
    const setGlobalMode = vi
      .fn()
      .mockImplementation(async (mode: AudioRoutingMode) => makeGlobalStatus(mode, true));
    const getVbCableProgress = vi.fn().mockResolvedValue(
      makeProgress({
        active: false,
        stage: "completed",
        downloadedBytes: 25_000_000,
        totalBytes: 25_000_000,
        percent: 100,
        vbcableInstalled: true,
      }),
    );
    const api = makeApi({
      getGlobalStatus: vi.fn().mockResolvedValue(makeGlobalStatus("internal", false)),
      setGlobalMode,
      startVbCableDownload: vi.fn().mockResolvedValue({ ok: true, started: true }),
      getVbCableProgress,
    });
    await renderOnline(api);
    openRoutingTab();

    fireEvent.click(screen.getByRole("radio", { name: "全局" }));
    await screen.findByRole("dialog", { name: "未检测到虚拟声卡驱动" });
    fireEvent.click(screen.getByRole("button", { name: "自动下载" }));

    await waitFor(() => expect(getVbCableProgress).toHaveBeenCalled(), {
      timeout: VBCABLE_POLL_MS * 20,
    });
    await new Promise((resolve) => setTimeout(resolve, VBCABLE_POLL_MS * 6));
    expect(setGlobalMode.mock.calls).toEqual([["global"]]);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("radio", { name: "全局" }).getAttribute("aria-checked")).toBe(
      "true",
    );
    expect(api.commitState).toHaveBeenLastCalledWith(
      expect.objectContaining({ preampDb: -1.5, filters: authoredState.filters }),
    );
  });

  it("renders the physical output picker, buffer profiles and telemetry in global mode", async () => {
    const setGlobalMode = vi
      .fn()
      .mockImplementation(async (mode: AudioRoutingMode) => makeGlobalStatus(mode, true));
    const api = makeApi({
      getGlobalStatus: vi.fn().mockResolvedValue(makeGlobalStatus("global", true)),
      setGlobalMode,
    });
    const { container } = await renderOnline(api);
    openRoutingTab();

    fireEvent.click(screen.getByRole("radio", { name: "全局" }));

    const speakers = await screen.findByRole("radio", {
      name: "Speakers (Realtek High Definition Audio)",
    });
    expect(speakers.getAttribute("aria-checked")).toBe("true");
    expect(container.querySelector("select")).toBeNull();

    expect(screen.getByRole("radiogroup", { name: "物理输出设备" })).toBeTruthy();
    // 虚拟声卡永远不会出现在物理输出选项里（否则一切扬声器就跳回虚拟声卡）。
    const headphones = screen.getByRole("radio", { name: "Headphones (USB Audio)" });
    expect(headphones).toBeTruthy();
    expect(screen.queryByRole("radio", { name: /CABLE Input/i })).toBeNull();

    // 点卡片直接切物理输出。
    fireEvent.click(headphones);
    await waitFor(() =>
      expect(setGlobalMode).toHaveBeenCalledWith("global", "headphones", "standard", expect.anything()),
    );

    expect(screen.getByTestId("tuning-buffer-switch")).toBeTruthy();
    expect(screen.getByRole("radio", { name: "标准" })).toBeTruthy();
    expect(screen.getByRole("radio", { name: "低延迟" })).toBeTruthy();
    expect(screen.getByTestId("tuning-latency-badge").textContent).toContain("ms");
    expect(screen.getByTestId("tuning-underrun-badge").textContent).toContain("断流");
  });

  it("dismisses routing alerts persistently and clears the topbar dot", async () => {
    window.localStorage.clear();
    const api = makeApi({
      getGlobalStatus: vi.fn().mockResolvedValue({
        ...makeGlobalStatus("global", true),
        micRiskWarning: "CABLE Output 被设成了默认麦克风，队友会听到系统音乐",
        bluetoothHfpRisk: true,
      }),
      setGlobalMode: vi.fn(),
    });
    const first = await renderOnline(api);
    openRoutingTab();

    expect(screen.getByTestId("tuning-routing-alert-dot")).toBeTruthy();
    expect(screen.getByTestId("tuning-routing-tab-dot")).toBeTruthy();
    expect(screen.getByTestId("tuning-routing-diagnostics").textContent).toContain(
      "麦克风串音提醒",
    );

    fireEvent.click(screen.getByTestId("tuning-alert-dismiss-mic-risk"));
    await waitFor(() => expect(screen.queryByText("麦克风串音提醒")).toBeNull());
    // 还剩蓝牙 HFP 一条未忽略 → 圆点仍在；忽略完最后一条才消失。
    expect(screen.getByTestId("tuning-routing-alert-dot")).toBeTruthy();

    fireEvent.click(screen.getByTestId("tuning-alert-dismiss-bluetooth-hfp"));
    await waitFor(() => expect(screen.queryByTestId("tuning-routing-alert-dot")).toBeNull());
    expect(screen.queryByTestId("tuning-routing-tab-dot")).toBeNull();
    expect(
      JSON.parse(window.localStorage.getItem("lunac.tuning.dismissedAlerts") ?? "[]"),
    ).toEqual(["mic-risk", "bluetooth-hfp"]);

    // 重新挂载：已忽略的提醒不再出现，但留了「恢复已忽略提醒」入口。
    first.unmount();
    await renderOnline(api);
    openRoutingTab();
    expect(screen.queryByText("麦克风串音提醒")).toBeNull();
    expect(screen.getByTestId("tuning-alert-restore")).toBeTruthy();

    fireEvent.click(screen.getByTestId("tuning-alert-restore"));
    await waitFor(() => expect(screen.getByText("麦克风串音提醒")).toBeTruthy());
    expect(screen.getByTestId("tuning-routing-alert-dot")).toBeTruthy();
    window.localStorage.clear();
  });

  it("orders the three sub tabs and switches the visible pane", async () => {
    const api = makeApi({
      getGlobalStatus: vi.fn().mockResolvedValue(makeGlobalStatus("internal", true)),
      setGlobalMode: vi.fn(),
    });
    const { container } = await renderOnline(api);

    // 三分页顺序固定：路由与设备 → 输出调音 → 输入与语音。
    expect(screen.getAllByRole("tab").map((tab) => tab.textContent)).toEqual([
      "路由与设备",
      "输出调音",
      "输入与语音",
    ]);
    // 默认停在「输出调音」：参数矩阵只在这一页渲染。
    expect(screen.getByTestId("tuning-subtab-output").getAttribute("aria-selected")).toBe("true");
    expect(container.querySelectorAll(".lunac-tuning__band")).toHaveLength(2);
    expect(container.querySelector("#tuning-subpanel-routing")).toBeNull();

    fireEvent.click(screen.getByTestId("tuning-subtab-routing"));
    expect(screen.getByTestId("tuning-subtab-routing").getAttribute("aria-selected")).toBe("true");
    expect(screen.getByTestId("tuning-subtab-output").getAttribute("aria-selected")).toBe("false");
    expect(container.querySelector("#tuning-subpanel-routing")).toBeTruthy();
    expect(container.querySelectorAll(".lunac-tuning__band")).toHaveLength(0);

    fireEvent.click(screen.getByTestId("tuning-subtab-mic_fx"));
    expect(screen.getByTestId("tuning-subtab-mic_fx").getAttribute("aria-selected")).toBe("true");
    expect(screen.getByTestId("tuning-subtab-routing").getAttribute("aria-selected")).toBe("false");
    expect(container.querySelector("#tuning-subpanel-mic_fx")).toBeTruthy();
    expect(container.querySelector("#tuning-subpanel-routing")).toBeNull();
  });

  it("keeps 不再提醒 buttons on the routing tab persisted across remounts", async () => {
    window.localStorage.clear();
    const api = makeApi({
      getGlobalStatus: vi.fn().mockResolvedValue({
        ...makeGlobalStatus("global", true),
        micRiskWarning: "CABLE Output 被设成了默认麦克风，队友会听到系统音乐",
      }),
      setGlobalMode: vi.fn(),
    });
    const first = await renderOnline(api);
    openRoutingTab();

    // 诊断卡里的「不再提醒」是带标题的无障碍名称按钮。
    const dismiss = screen.getByRole("button", { name: "不再提醒：麦克风串音提醒" });
    expect(dismiss.textContent).toBe("不再提醒");
    fireEvent.click(dismiss);

    await waitFor(() =>
      expect(screen.queryByRole("button", { name: "不再提醒：麦克风串音提醒" })).toBeNull(),
    );
    expect(
      JSON.parse(window.localStorage.getItem("lunac.tuning.dismissedAlerts") ?? "[]"),
    ).toContain("mic-risk");

    // 重新挂载后依然被忽略，并保留恢复入口。
    first.unmount();
    await renderOnline(api);
    openRoutingTab();
    expect(screen.queryByRole("button", { name: "不再提醒：麦克风串音提醒" })).toBeNull();
    expect(screen.getByTestId("tuning-alert-restore")).toBeTruthy();
    window.localStorage.clear();
  });

  it("toggles 防开麦降音质 from the 输入与语音 tab", async () => {
    const setGlobalMode = vi.fn().mockImplementation(async (mode: AudioRoutingMode) => ({
      ...makeGlobalStatus(mode, true),
      antiDucking: false,
    }));
    const api = makeApi({
      getGlobalStatus: vi
        .fn()
        .mockResolvedValue({ ...makeGlobalStatus("internal", true), antiDucking: true }),
      setGlobalMode,
    });
    await renderOnline(api);

    fireEvent.click(screen.getByTestId("tuning-subtab-mic_fx"));
    const antiDucking = screen.getByRole("switch", { name: "防开麦降音质" });
    expect(antiDucking.getAttribute("aria-checked")).toBe("true");

    fireEvent.click(antiDucking);
    await waitFor(() =>
      expect(setGlobalMode).toHaveBeenCalledWith("internal", "speakers", undefined, {
        antiDucking: false,
      }),
    );
    await waitFor(() =>
      expect(
        screen.getByRole("switch", { name: "防开麦降音质" }).getAttribute("aria-checked"),
      ).toBe("false"),
    );
  });

  it("imports a headphone FR file into the inline curve and plots the predicted curve", async () => {
    const predictFrCurve = vi.fn().mockResolvedValue([
      { freqHz: 20, headphoneDb: -2, eqDb: 0.5, predictedDb: -1 },
      { freqHz: 1_000, headphoneDb: 0, eqDb: 3.5, predictedDb: 3.5 },
      { freqHz: 10_000, headphoneDb: 1.5, eqDb: -1, predictedDb: 0.5 },
    ]);
    const api = makeApi({ predictFrCurve });
    const { container } = await renderOnline(api, {
      onPickFrFile: () => "20 -2\n1000 0\n10000 1.5",
    });

    // 「耳机 FR 拟合」在画布内部展开虚线导入槽，不再跳弹窗。
    fireEvent.click(screen.getByTestId("tuning-inline-fr-toggle"));
    expect(screen.getByTestId("tuning-inline-fr-drawer")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "选择耳机 FR 文件" }));

    await waitFor(() => expect(predictFrCurve).toHaveBeenCalled());
    expect(predictFrCurve).toHaveBeenCalledWith("20 -2\n1000 0\n10000 1.5", true, true);
    await waitFor(() =>
      expect(container.querySelector('[data-testid="tuning-inline-fr-predicted"]')).toBeTruthy(),
    );
    const predicted = container.querySelector('[data-testid="tuning-inline-fr-predicted"]');
    expect(predicted?.getAttribute("d")).toMatch(/^M/);
    expect(container.querySelector('[data-testid="tuning-inline-fr-raw"]')).toBeTruthy();
    expect(container.querySelector('[data-testid="tuning-inline-fr-eq"]')).toBeTruthy();
    expect(screen.getByRole("button", { name: "清除耳机 FR" })).toBeTruthy();
    expect(screen.getByLabelText("叠加预测合成曲线")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "清除耳机 FR" }));
    await waitFor(() =>
      expect(container.querySelector('[data-testid="tuning-inline-fr-predicted"]')).toBeNull(),
    );
    expect(screen.getByRole("button", { name: "选择耳机 FR 文件" })).toBeTruthy();
  });
});
