/**
 * 桌宠控制台 · voice 页签。
 * 阶段 1 · 域 A · 切片 A1b：从 `PetConsole.tsx` 原样迁出。
 */

import {
  petPost,
  formatVoiceBytes,
  DEFAULT_VOICE,
  VOICE_ENGINES,
  VOICE_LANGUAGES,
  VOICE_DEVICES,
  fillPercent,
} from "./types";
import type { VoiceStatus } from "./types";
import { Card, Dropdown, ToggleSwitch } from "./ui";
import type { PetConsoleCtx } from "./usePetConsoleCtx";

export function PetVoiceTab({ ctx }: { ctx: PetConsoleCtx }) {
  const {
    daemon, voiceDraft, setVoiceDraft, voiceExtra, setVoiceExtra, voiceRefAudioEdited,
    voiceState, setVoiceState, voiceDownloading, voiceError, setVoiceError, engineOpen,
    setEngineOpen, voiceLangOpen, setVoiceLangOpen, voiceDeviceOpen, setVoiceDeviceOpen,
    voiceMirror, setVoiceMirror, mounted, flash, installVoiceModel, openPicker, importVoiceZip,
    commitVoice, voiceService, copyVoiceModelDir, voiceRunning, voiceReady, voiceZipvoice,
    voiceAssetDir, voiceArchivePath, voiceArchiveReady, voiceExtracting,
  } = ctx;

  return (
          <>
            {voiceExtra.engine !== "edge-tts" && (voiceDownloading || voiceError || voiceState.assetsReady === false) ? (
              <section className="lunac-dependency-card lunac-pet-voice-dl" aria-label="语音模型下载">
                <div className="lunac-dependency-card__meta">
                  <div className="lunac-dependency-card__title">
                    {voiceZipvoice
                      ? "ZipVoice-Distill INT8 语音包（约 130 MB · 0 显存）"
                      : "GPT-SoVITS 语音运行包（约 3.16 GB）"}
                  </div>
                  <div className="lunac-dependency-card__desc">
                    {voiceExtracting
                      ? `正在后台流式解压到 ${voiceZipvoice ? "zipvoice" : "gsv"} 目录（已解压 ${formatVoiceBytes(voiceState.extractBytes)}）…`
                      : voiceError
                        ? voiceError
                        : voiceArchiveReady
                          ? `已检测到本地完整压缩包（${formatVoiceBytes(voiceState.archiveBytes)}）：${voiceState.archiveName || voiceArchivePath}，点「一键解压安装」即可完成安装`
                          : `8 线程并发下载 + 自动继承系统代理；解压目录：${voiceAssetDir}`}
                  </div>
                  <div className="lunac-pet-toolbar lunac-pet-voice-dl__actions">
                    <div className="lunac-pet-pills" role="group" aria-label="下载源">
                      <button
                        type="button"
                        className="lunac-pet-pill"
                        data-active={voiceMirror === "hf" ? "true" : "false"}
                        onClick={() => setVoiceMirror("hf")}
                      >
                        {voiceZipvoice ? "GitHub 直连" : "HuggingFace 直连"}
                      </button>
                      <button
                        type="button"
                        className="lunac-pet-pill"
                        data-active={voiceMirror === "hf-mirror" ? "true" : "false"}
                        onClick={() => setVoiceMirror("hf-mirror")}
                      >
                        {voiceZipvoice ? "加速镜像" : "HF 镜像源"}
                      </button>
                    </div>
                    <button
                      type="button"
                      className="lunac-pet-btn lunac-pet-btn--primary"
                      disabled={voiceDownloading || voiceExtracting}
                      onClick={() =>
                        voiceArchiveReady ? importVoiceZip(voiceArchivePath) : installVoiceModel()
                      }
                    >
                      {voiceExtracting
                        ? "正在解压…"
                        : voiceArchiveReady
                          ? "一键解压安装"
                          : voiceDownloading
                            ? "正在加入队列…"
                            : "8 线程高速下载"}
                    </button>
                    <button
                      type="button"
                      className="lunac-pet-btn"
                      disabled={voiceExtracting}
                      onClick={() => openPicker("voice-zip")}
                    >
                      {voiceExtracting
                        ? "正在导入…"
                        : voiceZipvoice
                          ? "导入本地包"
                          : "导入本地 .zip"}
                    </button>
                    <button type="button" className="lunac-pet-btn" onClick={copyVoiceModelDir}>
                      复制目录
                    </button>
                  </div>
                </div>
              </section>
            ) : null}
            <Card title="语音引擎与合成">
              <div className="lunac-pet-toolbar">
                <Dropdown
                  label={
                    VOICE_ENGINES.find((engine) => engine.id === voiceExtra.engine)?.label ??
                    "GPT-SoVITS（本地克隆）"
                  }
                  ariaLabel="语音引擎"
                  value={voiceExtra.engine}
                  options={VOICE_ENGINES}
                  open={engineOpen}
                  onToggle={() => setEngineOpen((open) => !open)}
                  onPick={(id) => {
                    setEngineOpen(false);
                    setVoiceExtra((prev) => ({ ...prev, engine: id }));
                    if (!daemon) {
                      return;
                    }
                    // 引擎一切换就静默落盘：`/api/pet/status` 按后端保存的引擎
                    // 返回 `assetsReady` / `archiveReady`，不同步就会一直显示「未安装」。
                    void petPost<{ ok?: boolean; status?: VoiceStatus }>("/api/pet/voice", {
                      engine: id === "gpt-sovits" ? "gpt_sovits" : id,
                    })
                      .then((payload) => {
                        if (!mounted.current) {
                          return;
                        }
                        setVoiceError("");
                        if (payload?.status) {
                          setVoiceState(payload.status);
                        }
                      })
                      .catch(() => undefined);
                  }}
                />
                <ToggleSwitch
                  on={voiceDraft.enabled}
                  label="朗读回复"
                  onChange={(next) => {
                    setVoiceDraft((prev) => ({ ...prev, enabled: next }));
                    if (!daemon) {
                      return;
                    }
                    // 立刻落盘 `pet-voice.json`：否则磁盘上停在 `enabled: false`
                    // 会让随后点「试听」被后端静默拒绝。
                    void petPost<{ ok?: boolean; status?: VoiceStatus }>(
                      "/api/pet/voice",
                      { enabled: next },
                    )
                      .then((payload) => {
                        if (mounted.current && payload?.status) {
                          setVoiceState(payload.status);
                        }
                      })
                      .catch(() => undefined);
                  }}
                />
                <span
                  className="lunac-pet-status"
                  data-ready={
                    voiceDraft.enabled && (voiceExtra.engine === "edge-tts" || voiceReady)
                      ? "true"
                      : "false"
                  }
                  title={voiceState.reasonText ?? ""}
                >
                  {!voiceDraft.enabled
                    ? "已关闭"
                    : voiceExtra.engine === "edge-tts"
                      ? "免下载就绪"
                      : voiceZipvoice
                        ? voiceState.assetsReady === true
                          ? voiceState.canSpeak === true
                            ? "已就绪"
                            : "待选音色"
                          : "未安装"
                        : voiceReady
                          ? "已就绪"
                          : voiceRunning
                            ? "已启动"
                            : "未启动"}
                </span>
                {voiceExtra.engine !== "edge-tts" && !voiceZipvoice ? (
                  <button
                    type="button"
                    className="lunac-pet-btn"
                    disabled={!voiceRunning && voiceState.assetsReady === false}
                    onClick={() => voiceService(voiceRunning ? "stop" : "start")}
                  >
                    {voiceRunning ? "停止" : "启动"}
                  </button>
                ) : null}
                <button
                  type="button"
                  className="lunac-pet-btn"
                  disabled={voiceExtra.engine !== "edge-tts" && voiceState.assetsReady === false}
                  onClick={() => voiceService("preview")}
                >
                  试听
                </button>
                {voiceExtra.engine !== "edge-tts" && !voiceZipvoice ? (
                  <ToggleSwitch
                    on={voiceExtra.autostart}
                    label="自动拉起"
                    onChange={(next) => setVoiceExtra({ ...voiceExtra, autostart: next })}
                  />
                ) : null}
              </div>
              {voiceExtra.engine !== "edge-tts" ? (
                <>
                  <div className="lunac-pet-field">
                    <span className="lunac-pet-field__label">参考音频</span>
                    <input
                      className="lunac-pet-input"
                      aria-label="参考音频"
                      placeholder="选择一个 wav"
                      value={voiceExtra.refAudio}
                      onChange={(event) => {
                        voiceRefAudioEdited.current = true;
                        setVoiceExtra({ ...voiceExtra, refAudio: event.target.value });
                      }}
                    />
                    <button
                      type="button"
                      className="lunac-pet-btn"
                      onClick={() => openPicker("voice")}
                    >
                      选择
                    </button>
                    {voiceExtra.refAudio ? (
                      <button
                        type="button"
                        className="lunac-pet-btn"
                        onClick={() => {
                          voiceRefAudioEdited.current = true;
                          setVoiceExtra({ ...voiceExtra, refAudio: "" });
                        }}
                      >
                        清空
                      </button>
                    ) : null}
                  </div>
                  <div className="lunac-pet-field">
                    <span className="lunac-pet-field__label">参考文本</span>
                    <input
                      className="lunac-pet-input"
                      aria-label="参考文本"
                      placeholder="参考音频里说的那句话"
                      value={voiceExtra.refText}
                      onChange={(event) =>
                        setVoiceExtra({ ...voiceExtra, refText: event.target.value })
                      }
                    />
                  </div>
                  <details className="lunac-pet-advanced">
                    <summary>高级参数</summary>
                    <div className="lunac-pet-toolbar">
                      <span className="lunac-pet-numline">
                        <span className="lunac-pet-numline__label">服务地址</span>
                        <input
                          className="lunac-pet-input"
                          aria-label="服务地址"
                          placeholder="http://127.0.0.1:9880"
                          value={voiceExtra.endpoint}
                          onChange={(event) =>
                            setVoiceExtra({ ...voiceExtra, endpoint: event.target.value })
                          }
                        />
                      </span>
                      <span className="lunac-pet-numline">
                        <span className="lunac-pet-numline__label">采样步数</span>
                        <input
                          className="lunac-pet-input lunac-pet-input--num"
                          type="number"
                          aria-label="采样步数"
                          value={voiceExtra.steps}
                          onChange={(event) =>
                            setVoiceExtra({ ...voiceExtra, steps: Number(event.target.value) })
                          }
                        />
                      </span>
                      <span className="lunac-pet-numline">
                        <span className="lunac-pet-numline__label">语言</span>
                        <Dropdown
                          label={
                            VOICE_LANGUAGES.find((l) => l.id === voiceExtra.language)?.label ??
                            voiceExtra.language
                          }
                          ariaLabel="语言"
                          value={voiceExtra.language}
                          options={VOICE_LANGUAGES}
                          open={voiceLangOpen}
                          onToggle={() => setVoiceLangOpen((o) => !o)}
                          onPick={(id) => {
                            setVoiceLangOpen(false);
                            setVoiceExtra({ ...voiceExtra, language: id });
                          }}
                        />
                      </span>
                      <span className="lunac-pet-numline">
                        <span className="lunac-pet-numline__label">设备</span>
                        <Dropdown
                          label={
                            VOICE_DEVICES.find((d) => d.id === voiceExtra.device)?.label ??
                            voiceExtra.device
                          }
                          ariaLabel="设备"
                          value={voiceExtra.device}
                          options={VOICE_DEVICES}
                          open={voiceDeviceOpen}
                          onToggle={() => setVoiceDeviceOpen((o) => !o)}
                          onPick={(id) => {
                            setVoiceDeviceOpen(false);
                            setVoiceExtra({ ...voiceExtra, device: id });
                          }}
                        />
                      </span>
                    </div>
                  </details>
                </>
              ) : (
                <div className="lunac-pet-note">
                  当前使用免下载系统语音引擎，可直接开启「朗读回复」并点击「试听」。
                </div>
              )}
              <details className="lunac-pet-advanced" open>
                <summary>朗读节奏</summary>
                <div className="lunac-pet-slider-line">
                  <span className="lunac-pet-slider-line__label">语音语速</span>
                  <input
                    className="lunac-pet-range"
                    type="range"
                    aria-label="语音语速"
                    min={0.5}
                    max={2}
                    step={0.1}
                    value={voiceDraft.rate}
                    style={{ ["--lunac-pet-fill" as string]: fillPercent(voiceDraft.rate, 0.5, 2) }}
                    onChange={(event) =>
                      setVoiceDraft({ ...voiceDraft, rate: Number(event.target.value) })
                    }
                  />
                  <span className="lunac-pet-slider-line__value">
                    {voiceDraft.rate.toFixed(1)}×
                  </span>
                </div>
                <div className="lunac-pet-slider-line">
                  <span className="lunac-pet-slider-line__label">语音音量</span>
                  <input
                    className="lunac-pet-range"
                    type="range"
                    aria-label="语音音量"
                    min={0}
                    max={1}
                    step={0.05}
                    value={voiceDraft.volume}
                    style={{ ["--lunac-pet-fill" as string]: fillPercent(voiceDraft.volume, 0, 1) }}
                    onChange={(event) =>
                      setVoiceDraft({ ...voiceDraft, volume: Number(event.target.value) })
                    }
                  />
                  <span className="lunac-pet-slider-line__value">
                    {Math.round(voiceDraft.volume * 100)}%
                  </span>
                </div>
                <div className="lunac-pet-slider-line">
                  <span className="lunac-pet-slider-line__label">打字速度</span>
                  <input
                    className="lunac-pet-range"
                    type="range"
                    aria-label="打字速度"
                    min={0.5}
                    max={8}
                    step={0.1}
                    value={voiceExtra.typingSpeed}
                    style={{
                      ["--lunac-pet-fill" as string]: fillPercent(voiceExtra.typingSpeed, 0.5, 8),
                    }}
                    onChange={(event) =>
                      setVoiceExtra({ ...voiceExtra, typingSpeed: Number(event.target.value) })
                    }
                  />
                  <span className="lunac-pet-slider-line__value">
                    {voiceExtra.typingSpeed.toFixed(1)} 字/秒
                  </span>
                </div>
              </details>
              <div className="lunac-pet-footer-bar">
                <button
                  type="button"
                  className="lunac-pet-btn"
                  onClick={() => {
                    setVoiceDraft({ ...DEFAULT_VOICE, enabled: voiceDraft.enabled });
                    setVoiceExtra((prev) => ({ ...prev, typingSpeed: 2.5 }));
                    flash("已恢复默认语速与音量");
                  }}
                >
                  恢复默认
                </button>
                <button
                  type="button"
                  className="lunac-pet-btn lunac-pet-btn--primary"
                  onClick={commitVoice}
                >
                  保存语音设置
                </button>
              </div>
            </Card>
          </>
  );
}
