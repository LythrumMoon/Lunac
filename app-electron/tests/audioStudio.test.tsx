// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  VOICEPRINT_FALLBACK_PROMPT,
  type AudioStudioApi,
  type MicStatus,
  type SoundboardClip,
  type SpatialConfig,
  type SpatialPreset,
  type VoiceFxConfig,
  type VoiceFxPreset,
  type VoiceprintPrompt,
  type VoiceprintStatus,
} from "../src/renderer/api/audioStudioClient";
import {
  DEFAULT_TUNING,
  TuningWindow,
  type GlobalAudioStatus,
} from "../src/renderer/windows/plugins/TuningWindow";
import { globalAudioApi } from "../src/renderer/api/tuningClient";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

const spatialPresets: SpatialPreset[] = [
  { id: "default", name: "内置默认", description: "宽声场", channels: 2, path: null, builtin: true },
  { id: "studio", name: "录音棚", description: "近场", channels: 2, path: null, builtin: true },
];

const spatialConfig: SpatialConfig = {
  enabled: false,
  mode: "stereo_virtual",
  hrirPath: null,
  presetId: "default",
  wetDry: 1,
};

const micStatus: MicStatus = {
  enabled: false,
  running: false,
  inputDevice: "mic-1",
  virtualOutputDevice: "cable-1",
  denoiseLevel: "off",
  noiseGateDb: -45,
  gainDb: 0,
  channelConflict: false,
  conflictReason: null,
  inputLevelDb: -40,
  latencyMs: 12,
  underrunCount: 0,
  inputDevices: [{ id: "mic-1", name: "麦克风 1", isDefault: true }],
  virtualOutputs: [{ id: "cable-1", name: "CABLE Input", isDefault: true }],
};

const voiceprintStatus: VoiceprintStatus = {
  enrolled: false,
  enabled: false,
  mode: "gate",
  threshold: 0.65,
  qualityScore: 0,
  snrDb: 0,
  netSpeechSecs: 0,
  similarity: 0,
  gateOpen: false,
  enrolling: false,
  enrollProgressSecs: 0,
  enrollLevelDb: -96,
  monitorIsolation: false,
};

const clips: SoundboardClip[] = [
  {
    id: "clip-1",
    name: "掌声",
    path: "C:/clips/applause.mp3",
    hotkey: "Ctrl+1",
    gainDb: 0,
    monitorLocal: true,
    sendToMic: true,
  },
  {
    id: "clip-2",
    name: "笑声",
    path: "C:/clips/laugh.wav",
    hotkey: "Ctrl+2",
    gainDb: -3,
    monitorLocal: false,
    sendToMic: true,
  },
];

const voiceFxPresets: VoiceFxPreset[] = [
  { id: "off", name: "关闭", description: "", pitchSemitones: 0, formantShift: 0, mix: 0 },
  { id: "robot", name: "机器人", description: "", pitchSemitones: -3, formantShift: 0, mix: 1 },
];

const voiceFxConfig: VoiceFxConfig = {
  enabled: false,
  preset: "off",
  pitchSemitones: 0,
  formantShift: 0,
  mix: 0,
  monitorLocal: false,
};

/** Mocked A1-A4 adapter; every route resolves against the canned state above. */
function createStudioApi(overrides: Partial<AudioStudioApi> = {}) {
  const api = {
    getSpatialPresets: vi.fn().mockResolvedValue({
      presets: spatialPresets,
      config: spatialConfig,
    }),
    setSpatialConfig: vi
      .fn()
      .mockImplementation((patch: Partial<SpatialConfig>) =>
        Promise.resolve({ ...spatialConfig, ...patch }),
      ),
    getMicStatus: vi.fn().mockResolvedValue(micStatus),
    setMicConfig: vi.fn().mockImplementation((patch: Partial<MicStatus>) =>
      Promise.resolve({ ...micStatus, ...patch }),
    ),
    listSoundboardClips: vi.fn().mockResolvedValue(clips),
    saveSoundboardClip: vi.fn().mockResolvedValue(clips),
    deleteSoundboardClip: vi.fn().mockResolvedValue(clips),
    playSoundboardClip: vi.fn().mockResolvedValue(true),
    stopSoundboard: vi.fn().mockResolvedValue(true),
    getVoiceprintPrompt: vi.fn().mockResolvedValue(VOICEPRINT_FALLBACK_PROMPT as VoiceprintPrompt),
    getVoiceprintStatus: vi.fn().mockResolvedValue(voiceprintStatus),
    startVoiceprintEnroll: vi.fn().mockResolvedValue(voiceprintStatus),
    finishVoiceprintEnroll: vi.fn().mockResolvedValue({ ok: true, status: voiceprintStatus }),
    deleteVoiceprint: vi.fn().mockResolvedValue(voiceprintStatus),
    setVoiceprintConfig: vi
      .fn()
      .mockImplementation((patch: Record<string, unknown>) =>
        Promise.resolve({ ...voiceprintStatus, ...patch }),
      ),
    getVoiceFxPresets: vi.fn().mockResolvedValue({ presets: voiceFxPresets, config: voiceFxConfig }),
    setVoiceFxConfig: vi.fn().mockImplementation((patch: Partial<VoiceFxConfig>) =>
      Promise.resolve({ ...voiceFxConfig, ...patch }),
    ),
    ...overrides,
  };
  return api as typeof api & AudioStudioApi;
}

function renderWindow(studioApi: AudioStudioApi) {
  return render(
    <TuningWindow api={null} autoConnect={false} studioApi={studioApi} />,
  );
}

describe("TuningWindow A1-A4 sub-tabs", () => {
  it("renders the four sub-tabs with 输出调音 active by default", () => {
    renderWindow(createStudioApi());
    const bar = screen.getByRole("tablist", { name: "调音功能区" });
    const tabs = within(bar).getAllByRole("tab");
    expect(tabs.map((tab) => tab.textContent)).toEqual([
      "输出调音",
      "空间音效 7.1",
      "麦克风与声纹",
      "音效板与变声",
    ]);
    expect(within(bar).getByRole("tab", { name: "输出调音" }).getAttribute("aria-selected")).toBe(
      "true",
    );
    // Default tab keeps the existing output console intact.
    expect(screen.getByTestId("tuning-open-graph")).toBeTruthy();
    expect(screen.getByTestId("tuning-open-effects")).toBeTruthy();
  });

  it("switches through 空间音效 7.1 / 麦克风与声纹 / 音效板与变声 and back", async () => {
    renderWindow(createStudioApi());

    fireEvent.click(screen.getByRole("tab", { name: "空间音效 7.1" }));
    expect(screen.getByRole("tab", { name: "空间音效 7.1" }).getAttribute("aria-selected")).toBe(
      "true",
    );
    expect(screen.getByRole("region", { name: "空间音效 7.1" })).toBeTruthy();
    expect(screen.queryByTestId("tuning-open-graph")).toBeNull();

    fireEvent.click(screen.getByRole("tab", { name: "麦克风与声纹" }));
    expect(screen.getByRole("region", { name: "麦克风与声纹" })).toBeTruthy();

    fireEvent.click(screen.getByRole("tab", { name: "音效板与变声" }));
    expect(screen.getByRole("region", { name: "音效板与变声" })).toBeTruthy();
    await screen.findByText("掌声");

    fireEvent.click(screen.getByRole("tab", { name: "输出调音" }));
    expect(screen.getByTestId("tuning-open-graph")).toBeTruthy();
    expect(screen.queryByRole("region", { name: "音效板与变声" })).toBeNull();
  });
});

describe("SpatialAudioPane (A1)", () => {
  it("toggles enable, switches render mode and selects an HRIR preset", async () => {
    const api = createStudioApi();
    render(<TuningWindow api={null} autoConnect={false} studioApi={api} />);
    fireEvent.click(screen.getByRole("tab", { name: "空间音效 7.1" }));

    const toggle = await screen.findByRole("switch", { name: "空间音效开关" });
    fireEvent.click(toggle);
    await waitFor(() => expect(api.setSpatialConfig).toHaveBeenCalledWith({ enabled: true }));

    fireEvent.click(screen.getByRole("radio", { name: "原生 7.1 双耳" }));
    await waitFor(() => expect(api.setSpatialConfig).toHaveBeenCalledWith({ mode: "native_71" }));

    fireEvent.click(screen.getByRole("radio", { name: "立体声虚拟环绕" }));
    await waitFor(() => expect(api.setSpatialConfig).toHaveBeenCalledWith({ mode: "stereo_virtual" }));

    fireEvent.click(await screen.findByTitle("近场"));
    await waitFor(() =>
      expect(api.setSpatialConfig).toHaveBeenCalledWith({ presetId: "studio", hrirPath: null }),
    );
  });
});

describe("MicVoiceprintPane (A2/A3)", () => {
  it("shows the channel-conflict banner and pauses global output back to internal", async () => {
    const modeCalls: string[] = [];
    const api = createStudioApi({
      getMicStatus: vi
        .fn()
        .mockResolvedValue({ ...micStatus, channelConflict: true, conflictReason: null }),
    });
    const tuningApi = {
      getState: vi.fn().mockResolvedValue(DEFAULT_TUNING),
      commitState: vi.fn().mockResolvedValue(DEFAULT_TUNING),
      setEnabled: vi.fn().mockResolvedValue(DEFAULT_TUNING),
      reset: vi.fn().mockResolvedValue(DEFAULT_TUNING),
      getResponse: vi.fn().mockRejectedValue(new Error("offline")),
      getPresets: vi.fn().mockResolvedValue([]),
      savePreset: vi.fn().mockResolvedValue(DEFAULT_TUNING),
      applyPreset: vi.fn().mockResolvedValue(DEFAULT_TUNING),
      deletePreset: vi.fn().mockResolvedValue(DEFAULT_TUNING),
      getProbe: vi.fn().mockResolvedValue(null),
    };

    // The window reads the global bridge straight off `window.lunac.getDaemon`
    // (no cache), so the handshake is free to return a stub every time.
    (window as unknown as { lunac?: unknown }).lunac = {
      getDaemon: () => Promise.resolve({ port: 0, token: "" }),
    };
    // `api` below has no global bridge, so the window falls back to the real
    // `globalAudioApi`; stub exactly that one route.
    vi.spyOn(globalAudioApi, "setGlobalMode").mockImplementation(
      async (mode: string, _device?: string, _buffer?: string) => {
        modeCalls.push(mode);
        return {
          mode,
          vbcableInstalled: true,
          outputDevices: [],
          running: mode === "global",
        } as GlobalAudioStatus;
      },
    );

    render(<TuningWindow api={tuningApi} autoConnect={false} studioApi={api} />);
    fireEvent.click(screen.getByRole("tab", { name: "麦克风与声纹" }));

    // Entering the tab reads the mic status route, which reports the conflict.
    await waitFor(() => expect(api.getMicStatus).toHaveBeenCalled());
    expect(await screen.findByText("检测到虚拟通道冲突")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "暂停全局输出" }));
    await waitFor(() => expect(modeCalls).toEqual(["internal"]));
    await waitFor(() =>
      expect(screen.queryByText("检测到虚拟通道冲突")).toBeNull(),
    );
  });

  it("renders zero native select elements", async () => {
    const api = createStudioApi();
    const { container } = render(
      <TuningWindow api={null} autoConnect={false} studioApi={api} />,
    );
    for (const label of ["空间音效 7.1", "麦克风与声纹", "音效板与变声", "输出调音"]) {
      fireEvent.click(screen.getByRole("tab", { name: label }));
      expect(container.querySelectorAll("select")).toHaveLength(0);
    }
  });

  it("opens the enrollment dialog with the 3 fixed sentences and its quality gate", async () => {
    const api = createStudioApi();
    render(<TuningWindow api={null} autoConnect={false} studioApi={api} />);
    fireEvent.click(screen.getByRole("tab", { name: "麦克风与声纹" }));

    fireEvent.click(await screen.findByRole("button", { name: "录入主人物声纹" }));
    const dialog = await screen.findByRole("dialog", { name: "主人物声纹录入" });
    const sentenceItems = dialog.querySelectorAll(".lunac-audio-studio__sentence-text");
    expect(Array.from(sentenceItems).map((node) => node.textContent)).toEqual([
      "今天天气晴朗，微风拂过山谷，我想测试一下自己的声音轮廓。",
      "清晨四点十分，星光洒在平静的海面上，顺便检查高频细节。",
      "注意！左边脚步声靠近，马上准备切换装备，确认通讯清晰无杂音。",
    ]);
    expect(dialog.textContent).toContain("质量门禁");
    expect(within(dialog).getByRole("button", { name: "开始录入" })).toBeTruthy();
    expect(within(dialog).getByRole("button", { name: "完成并校验" })).toBeTruthy();
  });
});

describe("SoundboardVoiceFxPane (A2/A4)", () => {
  it("renders clips and plays one through playSoundboardClip", async () => {
    const api = createStudioApi();
    render(<TuningWindow api={null} autoConnect={false} studioApi={api} />);
    fireEvent.click(screen.getByRole("tab", { name: "音效板与变声" }));

    await screen.findByText("掌声");
    expect(screen.getByText("笑声")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "播放 掌声" }));
    await waitFor(() =>
      expect(api.playSoundboardClip).toHaveBeenCalledWith({
        clipId: "clip-1",
        monitorLocal: true,
        sendToMic: true,
      }),
    );
  });

  it("switches a voice-changer preset through setVoiceFxConfig", async () => {
    const api = createStudioApi();
    render(<TuningWindow api={null} autoConnect={false} studioApi={api} />);
    fireEvent.click(screen.getByRole("tab", { name: "音效板与变声" }));

    const group = await screen.findByRole("radiogroup", { name: "音色预设" });
    fireEvent.click(within(group).getByRole("radio", { name: "机器人" }));
    await waitFor(() => expect(api.setVoiceFxConfig).toHaveBeenCalledWith({ preset: "robot" }));
  });
});
