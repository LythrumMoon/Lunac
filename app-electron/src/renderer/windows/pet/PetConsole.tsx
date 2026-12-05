/**
 * Desktop Pet Console (EM-17): model debug, hotkeys, preset motions, proactive
 * reactions, voice/ASR and the pet persona selector (`#selPetPersona`).
 */

import { useState } from "react";

export type PetTab = "debug" | "hotkey" | "motion" | "proactive" | "voice" | "persona";

export const PET_CONSOLE_TABS: ReadonlyArray<{ id: PetTab; label: string }> = [
  { id: "debug", label: "模型调试" },
  { id: "hotkey", label: "热键" },
  { id: "motion", label: "预设动作" },
  { id: "proactive", label: "主动反应" },
  { id: "voice", label: "语音朗读" },
  { id: "persona", label: "桌宠人格" },
];

export interface PetConfigState {
  image?: string;
  model?: string;
  scale?: number;
  rotation?: number;
  clickThrough?: boolean;
  topmost?: boolean;
  visible?: boolean;
  winW?: number;
  winH?: number;
}

export interface ProactiveSettings {
  enabled: boolean;
  intervalSec: number;
  dailyCap: number;
  pollSec: number;
  gapSec: number;
  diffThreshold: number;
}

export interface VoiceSettings {
  enabled: boolean;
  voice: string;
  rate: number;
  volume: number;
  asr: boolean;
}

export interface PetHotkeyEntry {
  id: string;
  label: string;
  combo: string;
}

export interface PetMotionEntry {
  id: string;
  name: string;
}

export interface PetPersonaOption {
  id: string;
  name: string;
  scope?: string;
}

export interface PetConsoleProps {
  initialTab?: PetTab;
  config?: PetConfigState;
  proactive?: ProactiveSettings;
  voice?: VoiceSettings;
  hotkeys?: PetHotkeyEntry[];
  motions?: PetMotionEntry[];
  personas?: PetPersonaOption[];
  activePetPersonaId?: string;
  startupHotkeyResume?: boolean;
  onClose?: () => void;
  onConfigChange?: (patch: PetConfigState) => void;
  onProactiveChange?: (settings: ProactiveSettings) => void;
  onVoiceChange?: (settings: VoiceSettings) => void;
  onHotkeyResumeChange?: (enabled: boolean) => void;
  onPersonaChange?: (id: string) => void;
  onRunMotion?: (id: string) => void;
  onPickModel?: () => void;
  onPickImage?: () => void;
}

const DEFAULT_PROACTIVE: ProactiveSettings = {
  enabled: false,
  intervalSec: 300,
  dailyCap: 20,
  pollSec: 45,
  gapSec: 90,
  diffThreshold: 0.15,
};

const DEFAULT_VOICE: VoiceSettings = {
  enabled: false,
  voice: "",
  rate: 1,
  volume: 1,
  asr: false,
};

export function PetConsole({
  initialTab = "debug",
  config = {},
  proactive = DEFAULT_PROACTIVE,
  voice = DEFAULT_VOICE,
  hotkeys = [],
  motions = [],
  personas = [],
  activePetPersonaId = "",
  startupHotkeyResume = true,
  onClose,
  onConfigChange,
  onProactiveChange,
  onVoiceChange,
  onHotkeyResumeChange,
  onPersonaChange,
  onRunMotion,
  onPickModel,
  onPickImage,
}: PetConsoleProps) {
  const [tab, setTab] = useState<PetTab>(initialTab);
  const [localConfig, setLocalConfig] = useState<PetConfigState>(config);
  const [proactiveDraft, setProactiveDraft] = useState<ProactiveSettings>(proactive);
  const [voiceDraft, setVoiceDraft] = useState<VoiceSettings>(voice);
  const [resume, setResume] = useState(startupHotkeyResume);
  const [personaId, setPersonaId] = useState(activePetPersonaId);

  const updateConfig = (patch: PetConfigState) => {
    const next = { ...localConfig, ...patch };
    setLocalConfig(next);
    onConfigChange?.(patch);
  };

  return (
    <section className="lunac-pet-console" aria-label="桌宠控制台">
      <header className="lunac-pet-console__head">
        <span className="lunac-pet-console__title">桌宠控制台</span>
        <span className="lunac-settings-pane__spacer" />
        {onClose ? (
          <button
            type="button"
            className="lunac-settings-window__close"
            aria-label="关闭桌宠控制台"
            onClick={onClose}
          >
            ×
          </button>
        ) : null}
      </header>
      <div className="lunac-pet-console__body">
        <nav className="lunac-settings-nav" aria-label="桌宠控制台分类">
          {PET_CONSOLE_TABS.map((item) => (
            <button
              key={item.id}
              type="button"
              className="lunac-settings-nav__item"
              data-active={tab === item.id ? "true" : "false"}
              aria-current={tab === item.id ? "page" : undefined}
              onClick={() => setTab(item.id)}
            >
              {item.label}
            </button>
          ))}
        </nav>

        <div className="lunac-pet-console__content" data-tab={tab}>
          {tab === "debug" ? (
            <div className="lunac-settings-pane__body">
              <div className="lunac-settings-section">
                <h3>形象</h3>
                <div className="lunac-settings-inline">
                  <label>
                    <span>Live2D 模型</span>
                    <input
                      aria-label="Live2D 模型"
                      value={localConfig.model ?? ""}
                      onChange={(event) => updateConfig({ model: event.target.value })}
                    />
                  </label>
                  <button type="button" className="lunac-settings-button" onClick={() => onPickModel?.()}>
                    选择模型
                  </button>
                </div>
                <div className="lunac-settings-inline">
                  <label>
                    <span>图片形象</span>
                    <input
                      aria-label="图片形象"
                      value={localConfig.image ?? ""}
                      onChange={(event) => updateConfig({ image: event.target.value })}
                    />
                  </label>
                  <button type="button" className="lunac-settings-button" onClick={() => onPickImage?.()}>
                    选择图片
                  </button>
                </div>
                <label className="lunac-settings-inline">
                  <span>缩放</span>
                  <input
                    aria-label="缩放"
                    type="range"
                    min={0.4}
                    max={2}
                    step={0.05}
                    value={localConfig.scale ?? 1}
                    onChange={(event) => updateConfig({ scale: Number(event.target.value) })}
                  />
                </label>
              </div>

              <div className="lunac-settings-section">
                <h3>窗口行为</h3>
                <label className="lunac-settings-check">
                  <input
                    type="checkbox"
                    aria-label="鼠标穿透"
                    checked={localConfig.clickThrough === true}
                    onChange={(event) => updateConfig({ clickThrough: event.target.checked })}
                  />
                  <span>鼠标穿透（控制台外无法关闭）</span>
                </label>
                <label className="lunac-settings-check">
                  <input
                    type="checkbox"
                    aria-label="窗口置顶"
                    checked={localConfig.topmost !== false}
                    onChange={(event) => updateConfig({ topmost: event.target.checked })}
                  />
                  <span>窗口置顶</span>
                </label>
                <label className="lunac-settings-check">
                  <input
                    type="checkbox"
                    aria-label="显示桌宠"
                    checked={localConfig.visible !== false}
                    onChange={(event) => updateConfig({ visible: event.target.checked })}
                  />
                  <span>显示桌宠</span>
                </label>
              </div>
            </div>
          ) : null}

          {tab === "hotkey" ? (
            <div className="lunac-settings-pane__body">
              <div className="lunac-settings-section">
                <h3>启动与热键</h3>
                <label className="lunac-settings-check">
                  <input
                    type="checkbox"
                    aria-label="启动时恢复热键"
                    checked={resume}
                    onChange={(event) => {
                      setResume(event.target.checked);
                      onHotkeyResumeChange?.(event.target.checked);
                    }}
                  />
                  <span>启动时恢复热键</span>
                </label>
                <ul className="lunac-settings-list">
                  {hotkeys.map((hotkey) => (
                    <li key={hotkey.id} className="lunac-settings-row">
                      <span className="lunac-settings-row__title">{hotkey.label}</span>
                      <span className="lunac-settings-row__subtitle">{hotkey.combo}</span>
                    </li>
                  ))}
                </ul>
              </div>
            </div>
          ) : null}

          {tab === "motion" ? (
            <div className="lunac-settings-pane__body">
              <div className="lunac-settings-section">
                <h3>预设动作</h3>
                {motions.length === 0 ? (
                  <div className="lunac-settings-empty">暂无预设动作</div>
                ) : (
                  <ul className="lunac-settings-list">
                    {motions.map((motion) => (
                      <li key={motion.id} className="lunac-settings-row">
                        <span className="lunac-settings-row__title">{motion.name}</span>
                        <button
                          type="button"
                          className="lunac-settings-button"
                          onClick={() => onRunMotion?.(motion.id)}
                        >
                          播放
                        </button>
                      </li>
                    ))}
                  </ul>
                )}
              </div>
            </div>
          ) : null}

          {tab === "proactive" ? (
            <div className="lunac-settings-pane__body">
              <div className="lunac-settings-section">
                <h3>主动反应</h3>
                <label className="lunac-settings-check">
                  <input
                    type="checkbox"
                    aria-label="启用主动反应"
                    checked={proactiveDraft.enabled}
                    onChange={(event) =>
                      setProactiveDraft({ ...proactiveDraft, enabled: event.target.checked })
                    }
                  />
                  <span>启用主动反应</span>
                </label>
                {[
                  ["间隔（秒）", "intervalSec", proactiveDraft.intervalSec],
                  ["每日上限", "dailyCap", proactiveDraft.dailyCap],
                  ["轮询（秒）", "pollSec", proactiveDraft.pollSec],
                  ["最短间隔（秒）", "gapSec", proactiveDraft.gapSec],
                ].map(([label, key, value]) => (
                  <label key={String(key)} className="lunac-settings-inline">
                    <span>{label}</span>
                    <input
                      aria-label={String(label)}
                      type="number"
                      value={Number(value)}
                      onChange={(event) =>
                        setProactiveDraft({
                          ...proactiveDraft,
                          [String(key)]: Number(event.target.value),
                        })
                      }
                    />
                  </label>
                ))}
                <label className="lunac-settings-inline">
                  <span>变化阈值</span>
                  <input
                    aria-label="变化阈值"
                    type="number"
                    step={0.01}
                    value={proactiveDraft.diffThreshold}
                    onChange={(event) =>
                      setProactiveDraft({ ...proactiveDraft, diffThreshold: Number(event.target.value) })
                    }
                  />
                </label>
                <button
                  type="button"
                  className="lunac-settings-button"
                  onClick={() => onProactiveChange?.(proactiveDraft)}
                >
                  保存主动反应
                </button>
              </div>
            </div>
          ) : null}

          {tab === "voice" ? (
            <div className="lunac-settings-pane__body">
              <div className="lunac-settings-section">
                <h3>语音朗读 / ASR</h3>
                <label className="lunac-settings-check">
                  <input
                    type="checkbox"
                    aria-label="启用语音朗读"
                    checked={voiceDraft.enabled}
                    onChange={(event) => setVoiceDraft({ ...voiceDraft, enabled: event.target.checked })}
                  />
                  <span>启用语音朗读</span>
                </label>
                <label className="lunac-settings-inline">
                  <span>语音</span>
                  <input
                    aria-label="语音"
                    value={voiceDraft.voice}
                    onChange={(event) => setVoiceDraft({ ...voiceDraft, voice: event.target.value })}
                  />
                </label>
                <label className="lunac-settings-check">
                  <input
                    type="checkbox"
                    aria-label="启用 ASR"
                    checked={voiceDraft.asr}
                    onChange={(event) => setVoiceDraft({ ...voiceDraft, asr: event.target.checked })}
                  />
                  <span>启用 ASR</span>
                </label>
                <button
                  type="button"
                  className="lunac-settings-button"
                  onClick={() => onVoiceChange?.(voiceDraft)}
                >
                  保存语音设置
                </button>
              </div>
            </div>
          ) : null}

          {tab === "persona" ? (
            <div className="lunac-settings-pane__body">
              <div className="lunac-settings-section">
                <h3>桌宠人格</h3>
                <label className="lunac-settings-inline">
                  <span>人格预设</span>
                  <select
                    id="selPetPersona"
                    aria-label="桌宠人格"
                    value={personaId}
                    onChange={(event) => {
                      setPersonaId(event.target.value);
                      onPersonaChange?.(event.target.value);
                    }}
                  >
                    <option value="">跟随当前 AI 人格</option>
                    {personas
                      .filter((persona) => !persona.scope || persona.scope === "pet" || persona.scope === "both")
                      .map((persona) => (
                        <option key={persona.id} value={persona.id}>
                          {persona.name}
                        </option>
                      ))}
                  </select>
                </label>
              </div>
            </div>
          ) : null}
        </div>
      </div>
    </section>
  );
}
