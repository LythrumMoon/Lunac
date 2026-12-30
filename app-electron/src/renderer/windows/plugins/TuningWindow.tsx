/**
 * Peace Equalizer-inspired pro tuning console.
 *
 * Obsidian frosted glass, brushed moonlight silver controls and muted slate
 * moon-silver-blue accents. The surface is a three-column layout:
 *
 *   preset sidebar  |  parametric EQ matrix  |  utility column
 *
 * The top master strip hosts the preamp / bass / treble sliders and the master
 * DSP power switch. The frequency response graph and the metallic-knob effects
 * panel open as frosted-glass overlays. All edits are committed through the
 * `TuningApi` adapter (the daemon's real `lunac_core::tuning` engine) with a
 * pure-browser RBJ fallback when the daemon is offline.
 */

import { useMemo, useState } from "react";
import { useTuningApi } from "../../api/tuningClient";
import { FilePickerModal } from "../chat/FilePickerModal";
import { MicVoiceprintPane } from "./MicVoiceprintPane";
import { SoundboardVoiceFxPane } from "./SoundboardVoiceFxPane";
import { SpatialAudioPane } from "./SpatialAudioPane";
import { EapoPanel } from "./tuning/EapoPanel";
import { EffectsPanel } from "./tuning/EffectsPanel";
import { LiveMeter } from "./tuning/LiveMeter";
import { ResponseGraph } from "./tuning/ResponseGraph";
import { type TuningWindowProps } from "./tuning/contract";
import { formatDownloadSpeed, formatEngineFormat, formatMegabytes, isVirtualOutputName, readGlobalChannels } from "./tuning/model";
import { type BufferProfile, type GameVoiceMode } from "./tuning/types";

import { useTuningConsole } from "./tuning/useTuningConsole";
import { useGlobalRouting } from "./tuning/useGlobalRouting";
import type { TuningPaneContext } from "./tuning/context";
import { TuningTopBar } from "./tuning/TuningTopBar";
import { RoutingDevicesPane } from "./tuning/RoutingDevicesPane";
import { MasterStrip } from "./tuning/MasterStrip";
import { PresetSidebar } from "./tuning/PresetSidebar";
import { CoreMatrix } from "./tuning/CoreMatrix";
import { UtilityColumn } from "./tuning/UtilityColumn";
import "../../styles/tuning.css";

export * from "./tuning/types";
export * from "./tuning/model";
export * from "./tuning/graphMath";
export * from "./tuning/adapter";
export * from "./tuning/contract";
export * from "./tuning/DraftNumberInput";
export * from "./tuning/ResponseGraph";
export * from "./tuning/EffectsPanel";
export * from "./tuning/InlineResponseCurve";
export * from "./tuning/LiveMeter";
export * from "./tuning/EapoPanel";

export function TuningWindow(props: TuningWindowProps) {
  const {
    api,
    autoConnect = true,
    embedded = false,
    onClose,
    onPickFrFile,
  } = props;
  const automaticApi = useTuningApi(autoConnect && api === undefined);
  const activeApi = api === undefined ? automaticApi : api;
  const tune = useTuningConsole(props, activeApi);
  const routing = useGlobalRouting({
    api,
    automaticApi,
    activeApi,
    stateRef: tune.stateRef,
    flushCommit: tune.flushCommit,
    setStatus: tune.setStatus,
    windowActiveRef: tune.windowActiveRef,
  });
  const ctxBase = { ...tune, ...routing };
  // 游戏语音混音模式在左侧麦克风面板里改，右侧音源合成器要立刻跟着变。
  const [gameVoiceMode, setGameVoiceMode] = useState<GameVoiceMode>("isolated");
  const {
    activeStudioApi,
    applyEapoImport,
    audioApi,
    audioMode,
    audioModeRef,
    backendResponse,
    cancelDownload,
    changeConvolution,
    changeDelay,
    changePhase2,
    downloadOpen,
    downloadProgress,
    eapoBusy,
    eapoDraft,
    eapoError,
    eapoMode,
    eapoResult,
    effectsOpen,
    filePicker,
    flushCommit,
    globalStatus,
    graphOpen,
    meter,
    presetRows,
    probe,
    retryDownload,
    selectInternal,
    setAudioMode,
    setBand,
    setEapoDraft,
    setEapoError,
    setEapoMode,
    setEffectsOpen,
    setGraphOpen,
    setSpatialOpen,
    setVbcablePromptOpen,
    spatialOpen,
    startDownload,
    state,
    stateRef,
    status,
    subTab,
    targetBands,
    toggleAutoPreamp,
    toggleCopy,
    vbcablePromptOpen,
  } = ctxBase;

  const engineLabel = useMemo(() => {
    // 只信后端 / 探针报上来的真实值：全局模式下优先用 daemon 回传的实际流格式，
    // 取不到就显示 `—`（`formatEngineFormat` 负责），不再假造 48 kHz / 2 ch。
    const sampleRate =
      globalStatus?.outputSampleRate ||
      globalStatus?.inputSampleRate ||
      backendResponse?.sampleRate ||
      probe?.sampleRate;
    // 全局路由下 daemon 会同时报采集端（虚拟声卡录制）与播放端声道数：
    // 8 声道采集经混音写成 2 声道播放时显示 `96.0 kHz · 8→2 ch`。
    const { inputChannels, outputChannels } =
      audioMode === "global" ? readGlobalChannels(globalStatus) : {};
    const channels =
      inputChannels || outputChannels || backendResponse?.channels || probe?.channels;
    return formatEngineFormat(sampleRate, channels, outputChannels);
  }, [audioMode, backendResponse, probe, globalStatus]);

  const statusLabel =
    status === "online" ? "实时" : status === "loading" ? "连接中" : "离线预览";

  /** 内嵌频响曲线用的采样率：只信后端 / 探针报上来的真实值。 */
  const curveSampleRate =
    globalStatus?.outputSampleRate ||
    globalStatus?.inputSampleRate ||
    backendResponse?.sampleRate ||
    probe?.sampleRate ||
    48_000;

  const activeCustomPreset =
    presetRows.find(
      (row) => (row.id ?? row.name) === state.preset && !row.builtin,
    ) ?? null;

  const activeBufferProfile: BufferProfile = globalStatus?.bufferProfile ?? "standard";
  // Batch 14：扬声器下拉只列真实物理输出，虚拟声卡（CABLE / VB-Audio）永远不会
  // 混进来，也就不会出现「切扬声器自动跳回虚拟声卡」。
  const physicalOutputs = (globalStatus?.outputDevices ?? []).filter(
    (device) => !isVirtualOutputName(device.name) && !isVirtualOutputName(device.id),
  );
  const selectedDevice =
    physicalOutputs.find(
      (device) => device.id === globalStatus?.selectedOutput,
    ) ??
    physicalOutputs.find((device) => device.isDefault) ??
    physicalOutputs[0] ??
    null;

  const ctx: TuningPaneContext = {
    ...ctxBase,
    activeBufferProfile,
    activeCustomPreset,
    curveSampleRate,
    engineLabel,
    physicalOutputs,
    selectedDevice,
    statusLabel,
  };

  return (
    <section
      className="lunac-tuning"
      data-embedded={embedded ? "true" : "false"}
      aria-label="调音"
    >
      <TuningTopBar ctx={ctx} />

      {subTab === "routing" ? <RoutingDevicesPane ctx={ctx} /> : null}

      {subTab === "output" ? (
      <>
      <MasterStrip ctx={ctx} />

      <div className="lunac-tuning__body">
        <PresetSidebar ctx={ctx} />

        <CoreMatrix
          ctx={ctx}
          FrFilePicker={filePicker?.FilePickerModal ?? null}
          onPickFrFile={onPickFrFile}
          onPredictFrCurve={audioApi?.predictFrCurve ?? activeApi?.predictFrCurve ?? undefined}
        />

        <UtilityColumn ctx={ctx} />
      </div>

      {/* 实时电平表：DSP 开关打开后的音量显示区域放到底部整宽行（2026-12-09 用户口径） */}
      {activeApi?.getMeter && state.enabled ? (
        <div className="lunac-tuning__meter-slot">
          <LiveMeter
            meter={meter}
            autoPreamp={Boolean(state.autoPreamp)}
            onToggleAutoPreamp={toggleAutoPreamp}
          />
        </div>
      ) : null}
      </>
      ) : null}

      {subTab === "mic_fx" ? (
        <div
          className="lunac-tuning__subpanel lunac-tuning__bento"
          role="tabpanel"
          id="tuning-subpanel-mic_fx"
          aria-labelledby="tuning-subtab-mic_fx"
        >
          <div className="lunac-tuning__bento-cell">
            <MicVoiceprintPane
              api={activeStudioApi}
              onPauseGlobalOutput={selectInternal}
              gameVoiceMode={gameVoiceMode}
              onGameVoiceModeChange={setGameVoiceMode}
              antiDucking={globalStatus?.antiDucking ?? true}
              onToggleAntiDucking={ctx.toggleAntiDucking}
            />
          </div>
          <div className="lunac-tuning__bento-cell">
            <SoundboardVoiceFxPane api={activeStudioApi} gameVoiceMode={gameVoiceMode} />
          </div>
        </div>
      ) : null}

      {spatialOpen ? (
        <div
          className="lunac-tuning__overlay"
          role="dialog"
          aria-modal="true"
          aria-label="空间音效"
        >
          <section className="lunac-tuning__spatial-panel">
            <header className="lunac-tuning__panel-head">
              <div>
                <span className="lunac-tuning__kicker">SPATIAL 7.1</span>
                <strong>空间音效</strong>
              </div>
              <span className="lunac-tuning__spacer" />
              <button
                type="button"
                className="lunac-tuning__icon-button"
                aria-label="关闭空间音效"
                onClick={() => setSpatialOpen(false)}
              >
                <svg viewBox="0 0 24 24" aria-hidden="true">
                  <path d="M6 6l12 12M18 6L6 18" />
                </svg>
              </button>
            </header>
            <div className="lunac-tuning__spatial-body">
              <SpatialAudioPane api={activeStudioApi} />
            </div>
          </section>
        </div>
      ) : null}

      {graphOpen ? (
        <ResponseGraph
          bands={targetBands}
          state={state}
          probe={probe}
          backend={backendResponse}
          onBandChange={setBand}
          onCommit={() => flushCommit(stateRef.current)}
          onClose={() => setGraphOpen(false)}
          FrFilePicker={filePicker?.FilePickerModal ?? null}
          onPickFrFile={onPickFrFile}
          onPredictFrCurve={
            audioApi?.predictFrCurve ?? activeApi?.predictFrCurve ?? undefined
          }
        />
      ) : null}

      {effectsOpen ? (
        <EffectsPanel
          state={state}
          onDelayChange={changeDelay}
          onConvolutionChange={changeConvolution}
          onToggleCopy={toggleCopy}
          onPhase2Change={changePhase2}
          onClose={() => setEffectsOpen(false)}
        />
      ) : null}

      {vbcablePromptOpen ? (
        <div
          className="lunac-tuning__overlay"
          role="dialog"
          aria-modal="true"
          aria-label="未检测到虚拟声卡驱动"
        >
          <section className="lunac-tuning__overlay-card">
            <header className="lunac-tuning__panel-head">
              <div>
                <span className="lunac-tuning__kicker">VIRTUAL AUDIO CABLE</span>
                <strong>未检测到虚拟声卡驱动</strong>
              </div>
            </header>
            <p className="lunac-tuning__overlay-text">
              系统全局模式需要 VB-Audio Virtual Cable 接管系统混音输出。可以让 Lunac
              自动下载并安装驱动，稍后重启播放器即可生效。
            </p>
            <div className="lunac-tuning__overlay-actions">
              <button
                type="button"
                className="lunac-tuning__mini-button"
                aria-label="取消开启"
                onClick={() => {
                  setVbcablePromptOpen(false);
                  setAudioMode("internal");
                  audioModeRef.current = "internal";
                }}
              >
                取消开启
              </button>
              <button
                type="button"
                className="lunac-tuning__glass-button lunac-tuning__glass-button--accent"
                aria-label="自动下载"
                onClick={startDownload}
              >
                自动下载
              </button>
            </div>
          </section>
        </div>
      ) : null}

      {downloadOpen ? (
        <div
          className="lunac-tuning__overlay"
          role="dialog"
          aria-modal="true"
          aria-label="正在下载虚拟声卡驱动"
        >
          <section className="lunac-tuning__overlay-card">
            <header className="lunac-tuning__panel-head">
              <div>
                <span className="lunac-tuning__kicker">DRIVER DOWNLOAD</span>
                <strong>正在下载虚拟声卡驱动</strong>
              </div>
            </header>
            <span className="lunac-tuning__vbcable-file" data-testid="tuning-vbcable-file">
              {downloadProgress?.fileName || "VBCABLE_Driver_Pack.zip"}
            </span>
            <div
              className="lunac-tuning__vbcable-track"
              role="progressbar"
              aria-label="驱动下载进度"
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={Math.round(downloadProgress?.percent ?? 0)}
              data-testid="tuning-vbcable-progress"
            >
              <span
                className="lunac-tuning__vbcable-fill"
                style={{ width: `${Math.round(downloadProgress?.percent ?? 0)}%` }}
              />
            </div>
            <div className="lunac-tuning__vbcable-meta">
              <span data-testid="tuning-vbcable-percent">
                {`${Math.round(downloadProgress?.percent ?? 0)}%`}
              </span>
              <span data-testid="tuning-vbcable-speed">
                {formatDownloadSpeed(downloadProgress?.speedBytesPerSec ?? 0)}
              </span>
              <span>
                {`${formatMegabytes(downloadProgress?.downloadedBytes ?? 0)} / ${formatMegabytes(
                  downloadProgress?.totalBytes ?? 0,
                )} MB`}
              </span>
            </div>
            <div className="lunac-tuning__overlay-actions">
              <button
                type="button"
                className="lunac-tuning__mini-button"
                aria-label="取消下载"
                onClick={cancelDownload}
              >
                取消下载
              </button>
              {downloadProgress?.stage === "error" ? (
                <button
                  type="button"
                  className="lunac-tuning__glass-button lunac-tuning__glass-button--accent"
                  aria-label="重试下载"
                  onClick={retryDownload}
                >
                  重试下载
                </button>
              ) : null}
            </div>
          </section>
        </div>
      ) : null}

      {eapoMode ? (
        <EapoPanel
          mode={eapoMode}
          api={activeApi}
          busy={eapoBusy}
          error={eapoError}
          draft={eapoDraft}
          result={eapoResult}
          onDraftChange={setEapoDraft}
          onApply={applyEapoImport}
          onCopied={() => setEapoError(null)}
          onClose={() => setEapoMode(null)}
        />
      ) : null}
    </section>
  );
}


