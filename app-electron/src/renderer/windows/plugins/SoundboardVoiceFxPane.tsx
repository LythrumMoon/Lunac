/**
 * A2 soundboard + A4 realtime voice-changer pane.
 *
 * Clips are cards: name, a play/stop button, a hotkey field, an independent
 * gain slider, the `本地监听` / `送入麦道` routing toggles and a delete action.
 * Import goes through the custom `FilePickerModal` (`.mp3` / `.wav` / `.ogg`).
 */

import { useCallback, useEffect, useState, type CSSProperties } from "react";

import {
  audioStudioApi,
  type SoundboardClip,
  type VoiceFxConfig,
  type VoiceFxPreset,
} from "../../api/audioStudioClient";
import { loadDaemonPickerEntries } from "../../api/daemonBridge";
import { FilePickerModal, type FilePickerListing } from "../chat/FilePickerModal";

import "../../styles/audioStudio.shared.css";
import "../../styles/audioStudio.soundboard.css";

export interface SoundboardVoiceFxPaneProps {
  /** Injectable for tests; defaults to the real daemon adapter. */
  api?: typeof audioStudioApi;
  /** External config override (e.g. the tuning window's cached state). */
  config?: VoiceFxConfig;
  /** Called with the authoritative config after every successful write. */
  onConfigChange?: (config: VoiceFxConfig) => void;
}

interface VoiceFxOption {
  id: string;
  label: string;
}

/** Fallback pill set; the daemon preset route replaces it when available. */
const FALLBACK_FX_PRESETS: readonly VoiceFxOption[] = [
  { id: "off", label: "关闭" },
  { id: "radio", label: "对讲机" },
  { id: "robot", label: "机器人" },
  { id: "hall", label: "大厅混响" },
  { id: "broadcast", label: "广播腔" },
  { id: "high", label: "高音" },
  { id: "low", label: "低沉" },
];

const EMPTY_FX_CONFIG: VoiceFxConfig = {
  enabled: false,
  preset: "off",
  pitchSemitones: 0,
  formantShift: 0,
  mix: 0,
  monitorLocal: false,
};

function loadEntries(path: string): Promise<FilePickerListing> {
  return loadDaemonPickerEntries(path);
}

function percentOf(value: number, min: number, max: number): number {
  if (max === min) {
    return 0;
  }
  return Math.round(((value - min) / (max - min)) * 100);
}

function formatSigned(value: number, unit: string): string {
  const rounded = Math.round(value * 100) / 100;
  const sign = rounded > 0 ? "+" : "";
  return `${sign}${rounded}${unit}`;
}

/* Compact right-column bento: only `--lunac-*` tokens, no literal colors. */
const BOARD_STYLE: CSSProperties = { gap: 10, padding: 12 };
const HEADER_STYLE: CSSProperties = { alignItems: "center", gap: 8 };
const SECTION_STYLE: CSSProperties = {
  display: "flex",
  flexDirection: "column",
  gap: 8,
  minWidth: 0,
  padding: "10px 10px 12px",
  border: "var(--lunac-border-width) solid var(--lunac-border)",
  borderRadius: "var(--lunac-radius)",
  background: "var(--lunac-audio-glass-deep)",
};
const SECTION_HEAD_STYLE: CSSProperties = { margin: 0 };
const TOGGLE_ROW_STYLE: CSSProperties = {
  display: "flex",
  flexWrap: "wrap",
  gap: 8,
  minWidth: 0,
};
const FIELD_STYLE: CSSProperties = {
  display: "flex",
  flexDirection: "column",
  gap: 6,
  minWidth: 0,
  margin: 0,
  padding: 0,
  border: 0,
};
const LEGEND_STYLE: CSSProperties = { padding: 0, marginBottom: 4 };
const PRESET_GRID_STYLE: CSSProperties = {
  display: "grid",
  gridTemplateColumns: "repeat(auto-fill, minmax(74px, 1fr))",
  gap: 6,
  minWidth: 0,
};
const SLIDER_STACK_STYLE: CSSProperties = {
  display: "flex",
  flexDirection: "column",
  gap: 6,
  minWidth: 0,
};
const SLIDER_ROW_STYLE: CSSProperties = {
  display: "flex",
  flexDirection: "column",
  gap: 2,
  minWidth: 0,
};
const SLIDER_HEAD_STYLE: CSSProperties = {
  display: "flex",
  alignItems: "center",
  justifyContent: "space-between",
  gap: 8,
  minWidth: 0,
};
const COMPACT_RANGE_STYLE: CSSProperties = { width: "100%", minWidth: 0, margin: 0 };
const PAD_PLAY_STYLE: CSSProperties = {
  display: "flex",
  flexDirection: "column",
  alignItems: "flex-start",
  gap: 2,
  width: "100%",
  minWidth: 0,
  padding: "6px 8px",
  borderRadius: "var(--lunac-radius-sm)",
  border: "var(--lunac-border-width) solid var(--lunac-border)",
  background: "var(--lunac-surface-raised)",
  color: "var(--lunac-text)",
  textAlign: "left",
  cursor: "pointer",
};
const PAD_NAME_STYLE: CSSProperties = {
  maxWidth: "100%",
  overflow: "hidden",
  textOverflow: "ellipsis",
  whiteSpace: "nowrap",
  fontSize: 12,
  fontWeight: 600,
};
const PAD_META_STYLE: CSSProperties = { fontSize: 10.5, color: "var(--lunac-text-muted)" };
const PAD_INPUT_STYLE: CSSProperties = {
  width: "100%",
  minWidth: 0,
  padding: "3px 6px",
  fontSize: 10.5,
  borderRadius: "var(--lunac-radius-sm)",
  border: "var(--lunac-border-width) solid var(--lunac-border)",
  background: "var(--lunac-surface-sunken)",
  color: "var(--lunac-text)",
};
const PAD_FOOT_STYLE: CSSProperties = {
  display: "flex",
  flexWrap: "wrap",
  gap: 4,
  minWidth: 0,
};
const PAD_DELETE_STYLE: CSSProperties = {
  padding: "3px 6px",
  borderRadius: 999,
  fontSize: 10.5,
  lineHeight: 1.2,
};

/** Capsule preset pill in the compact grid; highlight reads the accent token. */
function pillStyle(active: boolean): CSSProperties {
  return {
    padding: "5px 8px",
    borderRadius: 999,
    border:
      "var(--lunac-border-width) solid " +
      (active ? "rgba(var(--lunac-accent-rgb), 0.62)" : "var(--lunac-border)"),
    background: active ? "rgba(var(--lunac-accent-rgb), 0.18)" : "var(--lunac-surface-raised)",
    color: active ? "var(--lunac-text)" : "var(--lunac-text-muted)",
    fontFamily: "inherit",
    fontSize: 11.5,
    fontWeight: active ? 600 : 500,
    lineHeight: 1.25,
    textAlign: "center",
    whiteSpace: "nowrap",
    overflow: "hidden",
    textOverflow: "ellipsis",
    cursor: "pointer",
    transition:
      "background var(--lunac-motion-fast) var(--lunac-ease-out), " +
      "border-color var(--lunac-motion-fast) var(--lunac-ease-out)",
  };
}

/** Routing chip on a trigger pad (`本地监听` / `送入麦道`). */
function padChipStyle(active: boolean): CSSProperties {
  return {
    padding: "3px 6px",
    borderRadius: 999,
    border:
      "var(--lunac-border-width) solid " +
      (active ? "rgba(var(--lunac-accent-rgb), 0.55)" : "var(--lunac-border)"),
    background: active ? "rgba(var(--lunac-accent-rgb), 0.16)" : "transparent",
    color: active ? "var(--lunac-text)" : "var(--lunac-text-muted)",
    fontFamily: "inherit",
    fontSize: 10.5,
    lineHeight: 1.2,
    whiteSpace: "nowrap",
    cursor: "pointer",
  };
}

export function SoundboardVoiceFxPane({
  api = audioStudioApi,
  config: configProp,
  onConfigChange,
}: SoundboardVoiceFxPaneProps) {
  const [clips, setClips] = useState<SoundboardClip[]>([]);
  const [playingId, setPlayingId] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [lastDir, setLastDir] = useState<string | undefined>(undefined);

  const [presets, setPresets] = useState<VoiceFxOption[]>([...FALLBACK_FX_PRESETS]);
  const [fx, setFx] = useState<VoiceFxConfig>(configProp ?? EMPTY_FX_CONFIG);

  useEffect(() => {
    if (configProp) {
      setFx(configProp);
    }
  }, [configProp]);

  useEffect(() => {
    let active = true;
    setLoading(true);
    api
      .listSoundboardClips()
      .then((next) => {
        if (active) {
          setClips(next);
          setError(null);
        }
      })
      .catch(() => {
        if (active) {
          setError("读取音效板失败，请确认守护进程在线后重试。");
        }
      })
      .finally(() => {
        if (active) {
          setLoading(false);
        }
      });
    return () => {
      active = false;
    };
  }, [api]);

  useEffect(() => {
    let active = true;
    api
      .getVoiceFxPresets()
      .then((result) => {
        if (!active) {
          return;
        }
        if (result.presets.length > 0) {
          setPresets(
            result.presets.map((preset: VoiceFxPreset) => ({ id: preset.id, label: preset.name })),
          );
        }
        if (!configProp) {
          setFx(result.config);
        }
      })
      .catch(() => {
        /* Keep the fallback pills; the controls still edit locally. */
      });
    return () => {
      active = false;
    };
  }, [api, configProp]);

  const patchClip = useCallback(
    async (clip: SoundboardClip, patch: Partial<SoundboardClip>) => {
      setClips((current) =>
        current.map((item) => (item.id === clip.id ? { ...item, ...patch } : item)),
      );
      setBusy(true);
      try {
        setClips(await api.saveSoundboardClip({ ...clip, ...patch }));
        setError(null);
      } catch {
        setError("保存音效设置失败，请稍后重试。");
      } finally {
        setBusy(false);
      }
    },
    [api],
  );

  const handleAdd = useCallback(
    async (path: string) => {
      setLastDir(path.replace(/[\\/][^\\/]*$/, ""));
      const name = path.split(/[\\/]/).filter(Boolean).pop() ?? path;
      setBusy(true);
      try {
        setClips(
          await api.saveSoundboardClip({
            name,
            path,
            hotkey: "",
            gainDb: 0,
            monitorLocal: true,
            sendToMic: true,
          }),
        );
        setError(null);
      } catch {
        setError("添加音效失败，请确认文件格式为 mp3 / wav / ogg。");
      } finally {
        setBusy(false);
      }
    },
    [api],
  );

  const handleDelete = useCallback(
    async (id: string) => {
      setBusy(true);
      try {
        setClips(await api.deleteSoundboardClip(id));
        setPlayingId((current) => (current === id ? null : current));
        setError(null);
      } catch {
        setError("删除音效失败，请稍后重试。");
      } finally {
        setBusy(false);
      }
    },
    [api],
  );

  const handlePlay = useCallback(
    async (clip: SoundboardClip) => {
      setBusy(true);
      try {
        if (playingId === clip.id) {
          await api.stopSoundboard();
          setPlayingId(null);
        } else {
          await api.playSoundboardClip({
            clipId: clip.id,
            monitorLocal: clip.monitorLocal,
            sendToMic: clip.sendToMic,
          });
          setPlayingId(clip.id);
        }
        setError(null);
      } catch {
        setError("播放音效失败，请检查音效文件是否还存在。");
      } finally {
        setBusy(false);
      }
    },
    [api, playingId],
  );

  const handleStopAll = useCallback(async () => {
    setBusy(true);
    try {
      await api.stopSoundboard();
      setPlayingId(null);
      setError(null);
    } catch {
      setError("停止播放失败，请稍后重试。");
    } finally {
      setBusy(false);
    }
  }, [api]);

  const applyFx = useCallback(
    async (patch: Partial<VoiceFxConfig>) => {
      setFx((current) => ({ ...current, ...patch }));
      setBusy(true);
      try {
        const next = await api.setVoiceFxConfig(patch);
        setFx(next);
        setError(null);
        onConfigChange?.(next);
      } catch {
        setError("保存变声设置失败，请稍后重试。");
      } finally {
        setBusy(false);
      }
    },
    [api, onConfigChange],
  );

  const activePresetLabel = presets.find((item) => item.id === fx.preset)?.label ?? fx.preset;

  return (
    <section
      className="lunac-audio-studio lunac-audio-studio--board"
      aria-label="音效板与变声"
      style={BOARD_STYLE}
    >
      <header className="lunac-audio-studio__header" style={HEADER_STYLE}>
        <h3 className="lunac-audio-studio__title">变声与音效板</h3>
        <div className="lunac-audio-studio__header-actions">
          <button
            type="button"
            className="lunac-audio-studio__button lunac-audio-studio__button--primary"
            disabled={busy}
            onClick={() => setPickerOpen(true)}
          >
            添加音效
          </button>
          <button
            type="button"
            className="lunac-audio-studio__button"
            disabled={busy || playingId === null}
            onClick={() => void handleStopAll()}
          >
            全部停止
          </button>
        </div>
      </header>

      {error ? (
        <p className="lunac-audio-studio__error" role="alert">
          {error}
        </p>
      ) : null}

      {/* 上半：实时变声（紧凑胶囊网格 + 3 根收窄滑块） */}
      <div style={SECTION_STYLE}>
        <div className="lunac-audio-studio__section-head" style={SECTION_HEAD_STYLE}>
          <span className="lunac-audio-studio__card-title">实时变声</span>
          <span className="lunac-audio-studio__badge" data-tone={fx.enabled ? "success" : "muted"}>
            {fx.enabled ? activePresetLabel : "已关闭"}
          </span>
        </div>

        <div style={TOGGLE_ROW_STYLE}>
          <button
            type="button"
            className="lunac-audio-studio__toggle"
            role="switch"
            aria-checked={fx.enabled}
            aria-label="变声开关"
            disabled={busy}
            onClick={() => void applyFx({ enabled: !fx.enabled })}
          >
            <span className="lunac-audio-studio__toggle-track" aria-hidden="true">
              <span className="lunac-audio-studio__toggle-thumb" />
            </span>
            <span className="lunac-audio-studio__toggle-label">变声开关</span>
          </button>
          <button
            type="button"
            className="lunac-audio-studio__toggle"
            role="switch"
            aria-checked={fx.monitorLocal}
            aria-label="变声本地监听"
            disabled={busy}
            onClick={() => void applyFx({ monitorLocal: !fx.monitorLocal })}
          >
            <span className="lunac-audio-studio__toggle-track" aria-hidden="true">
              <span className="lunac-audio-studio__toggle-thumb" />
            </span>
            <span className="lunac-audio-studio__toggle-label">本地监听</span>
          </button>
        </div>

        <fieldset style={FIELD_STYLE}>
          <legend className="lunac-audio-studio__field-label" style={LEGEND_STYLE}>
            音色预设
          </legend>
          <div style={PRESET_GRID_STYLE} role="radiogroup" aria-label="音色预设">
            {presets.map((preset) => {
              const active = fx.preset === preset.id;
              return (
                <button
                  key={preset.id}
                  type="button"
                  role="radio"
                  aria-checked={active}
                  className="lunac-audio-studio__pill"
                  data-active={active}
                  disabled={busy}
                  style={pillStyle(active)}
                  onClick={() => void applyFx({ preset: preset.id })}
                >
                  {preset.label}
                </button>
              );
            })}
          </div>
        </fieldset>

        <div style={SLIDER_STACK_STYLE}>
          <div style={SLIDER_ROW_STYLE}>
            <div style={SLIDER_HEAD_STYLE}>
              <label className="lunac-audio-studio__field-label" htmlFor="lunac-fx-pitch">
                音高
              </label>
              <span className="lunac-audio-studio__field-value">
                {formatSigned(fx.pitchSemitones, " st")}
              </span>
            </div>
            <input
              id="lunac-fx-pitch"
              className="lunac-audio-studio__range"
              style={COMPACT_RANGE_STYLE}
              type="range"
              min={-12}
              max={12}
              step={1}
              value={fx.pitchSemitones}
              disabled={busy}
              aria-valuetext={formatSigned(fx.pitchSemitones, " st")}
              onChange={(event) => {
                const next = Number(event.currentTarget.value);
                setFx((current) => ({ ...current, pitchSemitones: next }));
              }}
              onPointerUp={(event) => {
                void applyFx({ pitchSemitones: Number(event.currentTarget.value) });
              }}
              onKeyUp={(event) => {
                void applyFx({ pitchSemitones: Number(event.currentTarget.value) });
              }}
            />
          </div>

          <div style={SLIDER_ROW_STYLE}>
            <div style={SLIDER_HEAD_STYLE}>
              <label className="lunac-audio-studio__field-label" htmlFor="lunac-fx-formant">
                共振峰
              </label>
              <span className="lunac-audio-studio__field-value">
                {formatSigned(fx.formantShift, "")}
              </span>
            </div>
            <input
              id="lunac-fx-formant"
              className="lunac-audio-studio__range"
              style={COMPACT_RANGE_STYLE}
              type="range"
              min={-1}
              max={1}
              step={0.05}
              value={fx.formantShift}
              disabled={busy}
              aria-valuetext={formatSigned(fx.formantShift, "")}
              onChange={(event) => {
                const next = Number(event.currentTarget.value);
                setFx((current) => ({ ...current, formantShift: next }));
              }}
              onPointerUp={(event) => {
                void applyFx({ formantShift: Number(event.currentTarget.value) });
              }}
              onKeyUp={(event) => {
                void applyFx({ formantShift: Number(event.currentTarget.value) });
              }}
            />
          </div>

          <div style={SLIDER_ROW_STYLE}>
            <div style={SLIDER_HEAD_STYLE}>
              <label className="lunac-audio-studio__field-label" htmlFor="lunac-fx-mix">
                干湿混合
              </label>
              <span className="lunac-audio-studio__field-value">{percentOf(fx.mix, 0, 1)}%</span>
            </div>
            <input
              id="lunac-fx-mix"
              className="lunac-audio-studio__range"
              style={COMPACT_RANGE_STYLE}
              type="range"
              min={0}
              max={100}
              step={1}
              value={percentOf(fx.mix, 0, 1)}
              disabled={busy}
              aria-valuetext={`${percentOf(fx.mix, 0, 1)}%`}
              onChange={(event) => {
                const next = Number(event.currentTarget.value) / 100;
                setFx((current) => ({ ...current, mix: next }));
              }}
              onPointerUp={(event) => {
                void applyFx({ mix: Number(event.currentTarget.value) / 100 });
              }}
              onKeyUp={(event) => {
                void applyFx({ mix: Number(event.currentTarget.value) / 100 });
              }}
            />
          </div>
        </div>
      </div>

      {/* 下半：音效板（2-3 列紧凑触发垫，一键试听 / 送入麦道） */}
      <div style={SECTION_STYLE}>
        <div className="lunac-audio-studio__section-head" style={SECTION_HEAD_STYLE}>
          <span className="lunac-audio-studio__card-title">音效板</span>
          <span className="lunac-audio-studio__card-meta">{clips.length} 个音效</span>
        </div>

        {loading ? (
          <p className="lunac-audio-studio__hint" role="status">
            正在读取音效板…
          </p>
        ) : clips.length === 0 ? (
          <p className="lunac-audio-studio__hint">
            音效板还是空的：点「添加音效」导入 mp3 / wav / ogg。
          </p>
        ) : (
          <div className="lunac-audio-studio__clip-grid">
            {clips.map((clip) => {
              const playing = playingId === clip.id;
              return (
                <article
                  key={clip.id}
                  className="lunac-audio-studio__clip"
                  data-playing={playing}
                >
                  <button
                    type="button"
                    className="lunac-audio-studio__button lunac-audio-studio__button--icon"
                    aria-label={playing ? `停止播放 ${clip.name}` : `播放 ${clip.name}`}
                    aria-pressed={playing}
                    disabled={busy}
                    style={PAD_PLAY_STYLE}
                    onClick={() => void handlePlay(clip)}
                  >
                    <span style={PAD_NAME_STYLE} title={clip.path}>
                      {clip.name}
                    </span>
                    <span style={PAD_META_STYLE}>
                      {playing ? "播放中" : formatSigned(clip.gainDb, " dB")}
                    </span>
                  </button>

                  <input
                    className="lunac-audio-studio__text"
                    style={PAD_INPUT_STYLE}
                    type="text"
                    value={clip.hotkey}
                    aria-label={`${clip.name} 快捷键`}
                    placeholder="快捷键"
                    disabled={busy}
                    onChange={(event) => {
                      const next = event.currentTarget.value;
                      setClips((current) =>
                        current.map((item) =>
                          item.id === clip.id ? { ...item, hotkey: next } : item,
                        ),
                      );
                    }}
                    onBlur={(event) => {
                      const next = event.currentTarget.value;
                      if (next !== clip.hotkey) {
                        void patchClip(clip, { hotkey: next });
                      }
                    }}
                  />

                  <input
                    id={`lunac-clip-gain-${clip.id}`}
                    className="lunac-audio-studio__range"
                    style={COMPACT_RANGE_STYLE}
                    type="range"
                    min={-24}
                    max={12}
                    step={1}
                    value={clip.gainDb}
                    aria-label={`${clip.name} 音效增益`}
                    aria-valuetext={formatSigned(clip.gainDb, " dB")}
                    disabled={busy}
                    onChange={(event) => {
                      const next = Number(event.currentTarget.value);
                      setClips((current) =>
                        current.map((item) =>
                          item.id === clip.id ? { ...item, gainDb: next } : item,
                        ),
                      );
                    }}
                    onPointerUp={(event) => {
                      void patchClip(clip, { gainDb: Number(event.currentTarget.value) });
                    }}
                    onKeyUp={(event) => {
                      void patchClip(clip, { gainDb: Number(event.currentTarget.value) });
                    }}
                  />

                  <div style={PAD_FOOT_STYLE}>
                    <button
                      type="button"
                      className="lunac-audio-studio__chip"
                      role="switch"
                      aria-checked={clip.monitorLocal}
                      aria-label={`${clip.name} 本地监听`}
                      title="本地监听"
                      style={padChipStyle(clip.monitorLocal)}
                      disabled={busy}
                      onClick={() => void patchClip(clip, { monitorLocal: !clip.monitorLocal })}
                    >
                      本地监听
                    </button>
                    <button
                      type="button"
                      className="lunac-audio-studio__chip"
                      role="switch"
                      aria-checked={clip.sendToMic}
                      aria-label={`${clip.name} 送入麦道`}
                      title="送入麦道"
                      style={padChipStyle(clip.sendToMic)}
                      disabled={busy}
                      onClick={() => void patchClip(clip, { sendToMic: !clip.sendToMic })}
                    >
                      送入麦道
                    </button>
                    <button
                      type="button"
                      className="lunac-audio-studio__button lunac-audio-studio__button--danger"
                      aria-label={`删除音效 ${clip.name}`}
                      style={PAD_DELETE_STYLE}
                      disabled={busy}
                      onClick={() => void handleDelete(clip.id)}
                    >
                      删除
                    </button>
                  </div>
                </article>
              );
            })}
          </div>
        )}
      </div>

      <FilePickerModal
        open={pickerOpen}
        title="添加音效"
        initialPath={lastDir}
        loadEntries={loadEntries}
        directoryMode={false}
        multiSelect={false}
        allowFolders={false}
        pickMode="file"
        onClose={() => setPickerOpen(false)}
        onAttach={(entries) => {
          const entry = entries[0];
          setPickerOpen(false);
          if (entry?.path) {
            void handleAdd(entry.path);
          }
        }}
      />
    </section>
  );
}

export default SoundboardVoiceFxPane;
