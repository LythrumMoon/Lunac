/**
 * A1 - virtual spatial audio (7.1 binaural rendering) pane.
 *
 * Renders the spatial enable switch, the stereo-virtual / native-7.1 mode
 * choice, the wet/dry blend, an SVG 7.1 speaker ring around the listener head
 * and the HRIR preset grid (built-in + imported `.wav` impulse files through
 * the custom `FilePickerModal`).
 */

import { useCallback, useEffect, useMemo, useState } from "react";

import {
  audioStudioApi,
  type SpatialConfig,
  type SpatialMode,
  type SpatialPreset,
} from "../../api/audioStudioClient";
import { loadDaemonPickerEntries } from "../../api/daemonBridge";
import { FilePickerModal, type FilePickerListing } from "../chat/FilePickerModal";

import "../../styles/audioStudio.shared.css";
import "../../styles/audioStudio.spatial.css";

export interface SpatialAudioPaneProps {
  /** Injectable for tests; defaults to the real daemon adapter. */
  api?: typeof audioStudioApi;
  /** External config override (e.g. the tuning window's cached state). */
  config?: SpatialConfig;
  /** Called with the authoritative config after every successful write. */
  onConfigChange?: (config: SpatialConfig) => void;
}

interface SpeakerNode {
  key: string;
  label: string;
  angleDeg: number;
  lfe?: boolean;
}

/** Clockwise from front; 0deg points straight ahead of the listener. */
const SPEAKERS: readonly SpeakerNode[] = [
  { key: "fl", label: "FL", angleDeg: -30 },
  { key: "fr", label: "FR", angleDeg: 30 },
  { key: "fc", label: "FC", angleDeg: 0 },
  { key: "lfe", label: "LFE", angleDeg: 0, lfe: true },
  { key: "sl", label: "SL", angleDeg: -90 },
  { key: "sr", label: "SR", angleDeg: 90 },
  { key: "bl", label: "BL", angleDeg: -150 },
  { key: "br", label: "BR", angleDeg: 150 },
];

const MODE_OPTIONS: ReadonlyArray<{ value: SpatialMode; label: string }> = [
  { value: "stereo_virtual", label: "立体声虚拟环绕" },
  { value: "native_71", label: "原生 7.1 双耳" },
];

const RING_CENTER = 120;
const RING_RADIUS = 86;
const LFE_RADIUS = 34;

function speakerPoint(angleDeg: number, radius: number): { x: number; y: number } {
  const radians = (angleDeg * Math.PI) / 180;
  // Screen coordinates: negative Y is "in front", X grows to the right.
  return {
    x: RING_CENTER + Math.sin(radians) * radius,
    y: RING_CENTER - Math.cos(radians) * radius,
  };
}

function loadEntries(path: string): Promise<FilePickerListing> {
  return loadDaemonPickerEntries(path);
}

function percent(value: number): number {
  return Math.round(Math.max(0, Math.min(1, value)) * 100);
}

function presetIdOf(preset: SpatialPreset): string {
  return preset.id || preset.path || preset.name;
}

const EMPTY_CONFIG: SpatialConfig = {
  enabled: false,
  mode: "stereo_virtual",
  hrirPath: null,
  presetId: "default",
  wetDry: 1,
};

export function SpatialAudioPane({
  api = audioStudioApi,
  config: configProp,
  onConfigChange,
}: SpatialAudioPaneProps) {
  const [presets, setPresets] = useState<SpatialPreset[]>([]);
  const [config, setConfig] = useState<SpatialConfig>(configProp ?? EMPTY_CONFIG);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [lastDir, setLastDir] = useState<string | undefined>(undefined);

  useEffect(() => {
    if (configProp) {
      setConfig(configProp);
    }
  }, [configProp]);

  useEffect(() => {
    let active = true;
    setLoading(true);
    api
      .getSpatialPresets()
      .then((result) => {
        if (!active) {
          return;
        }
        setPresets(result.presets);
        if (!configProp) {
          setConfig(result.config);
        }
        setError(null);
      })
      .catch(() => {
        if (active) {
          setError("读取空间音效预设失败，请确认守护进程在线后重试。");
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
  }, [api, configProp]);

  const applyPatch = useCallback(
    async (patch: Partial<SpatialConfig>) => {
      setConfig((current) => ({ ...current, ...patch }));
      setBusy(true);
      try {
        const next = await api.setSpatialConfig(patch);
        setConfig(next);
        setError(null);
        onConfigChange?.(next);
      } catch {
        setError("保存空间音效设置失败，请稍后重试。");
      } finally {
        setBusy(false);
      }
    },
    [api, onConfigChange],
  );

  const handleImport = useCallback(
    async (path: string) => {
      setLastDir(path.replace(/[\\/][^\\/]*$/, ""));
      const name = path.split(/[\\/]/).filter(Boolean).pop() ?? path;
      const imported: SpatialPreset = {
        id: path,
        name,
        description: "本地导入的 HRIR 脉冲响应",
        channels: 2,
        path,
        builtin: false,
      };
      setPresets((current) => [...current.filter((item) => item.path !== path), imported]);
      await applyPatch({ hrirPath: path, presetId: path });
    },
    [applyPatch],
  );

  const activePreset = useMemo(
    () => presets.find((item) => presetIdOf(item) === config.presetId) ?? null,
    [presets, config.presetId],
  );

  const modeLabel = config.mode === "native_71" ? "原生 7.1 双耳" : "立体声虚拟环绕";
  const wetDryPercent = percent(config.wetDry);

  return (
    <section className="lunac-audio-studio lunac-audio-studio--spatial" aria-label="空间音效 7.1">
      <header className="lunac-audio-studio__header">
        <div className="lunac-audio-studio__heading">
          <h3 className="lunac-audio-studio__title">空间音效 7.1</h3>
          <p className="lunac-audio-studio__subtitle">
            HRIR 双耳卷积，把多声道声场折叠进任意一副立体声耳机
          </p>
        </div>
        <div className="lunac-audio-studio__header-actions">
          <span
            className="lunac-audio-studio__badge"
            data-tone={config.enabled ? "success" : "muted"}
          >
            {config.enabled ? "已启用" : "已关闭"}
          </span>
          <button
            type="button"
            className="lunac-audio-studio__toggle"
            role="switch"
            aria-checked={config.enabled}
            aria-label="空间音效开关"
            disabled={busy}
            onClick={() => void applyPatch({ enabled: !config.enabled })}
          >
            <span className="lunac-audio-studio__toggle-track" aria-hidden="true">
              <span className="lunac-audio-studio__toggle-thumb" />
            </span>
            <span className="lunac-audio-studio__toggle-label">空间音效开关</span>
          </button>
        </div>
      </header>

      {error ? (
        <p className="lunac-audio-studio__error" role="alert">
          {error}
        </p>
      ) : null}

      <div className="lunac-audio-studio__grid">
        <div className="lunac-audio-studio__card">
          <div className="lunac-audio-studio__card-head">
            <span className="lunac-audio-studio__card-title">扬声器布局</span>
            <span className="lunac-audio-studio__card-meta">{modeLabel}</span>
          </div>
          <svg
            className="lunac-audio-studio__ring"
            viewBox="0 0 240 240"
            role="img"
            aria-label="7.1 扬声器环形布局示意图"
          >
            <circle
              className="lunac-audio-studio__ring-track"
              cx={RING_CENTER}
              cy={RING_CENTER}
              r={RING_RADIUS}
            />
            <circle
              className="lunac-audio-studio__ring-track-inner"
              cx={RING_CENTER}
              cy={RING_CENTER}
              r={RING_RADIUS - 18}
            />
            <g className="lunac-audio-studio__head">
              <circle cx={RING_CENTER} cy={RING_CENTER} r={17} />
              <path d={`M ${RING_CENTER - 8} ${RING_CENTER + 4} a 8 8 0 0 0 16 0`} />
              <path d={`M ${RING_CENTER - 5} ${RING_CENTER - 6} h 3`} />
              <path d={`M ${RING_CENTER + 2} ${RING_CENTER - 6} h 3`} />
            </g>
            <text
              className="lunac-audio-studio__ring-caption"
              x={RING_CENTER}
              y={RING_CENTER + 46}
              textAnchor="middle"
            >
              听者
            </text>
            {SPEAKERS.map((speaker) => {
              const radius = speaker.lfe ? LFE_RADIUS : RING_RADIUS;
              const point = speakerPoint(speaker.angleDeg, radius);
              return (
                <g
                  key={speaker.key}
                  className="lunac-audio-studio__speaker"
                  data-active={config.enabled}
                  data-mode={config.mode}
                >
                  <circle cx={point.x} cy={point.y} r={speaker.lfe ? 13 : 15} />
                  <text x={point.x} y={point.y + 4} textAnchor="middle">
                    {speaker.label}
                  </text>
                </g>
              );
            })}
          </svg>
          <p className="lunac-audio-studio__hint">
            立体声虚拟环绕可配合免费 VB-Cable 2 声道输出；原生 7.1 双耳需要游戏侧把输出设为 7.1 声道。
          </p>
        </div>

        <div className="lunac-audio-studio__controls">
          <fieldset className="lunac-audio-studio__field">
            <legend className="lunac-audio-studio__field-label">渲染模式</legend>
            <div className="lunac-audio-studio__segmented" role="radiogroup" aria-label="渲染模式">
              {MODE_OPTIONS.map((option) => (
                <button
                  key={option.value}
                  type="button"
                  role="radio"
                  aria-checked={config.mode === option.value}
                  className="lunac-audio-studio__segment"
                  data-active={config.mode === option.value}
                  disabled={busy}
                  onClick={() => void applyPatch({ mode: option.value })}
                >
                  {option.label}
                </button>
              ))}
            </div>
          </fieldset>

          <div className="lunac-audio-studio__field">
            <div className="lunac-audio-studio__field-row">
              <label className="lunac-audio-studio__field-label" htmlFor="lunac-spatial-wetdry">
                Wet / Dry 混合
              </label>
              <span className="lunac-audio-studio__field-value">{wetDryPercent}%</span>
            </div>
            <input
              id="lunac-spatial-wetdry"
              className="lunac-audio-studio__range"
              type="range"
              min={0}
              max={100}
              step={1}
              value={wetDryPercent}
              disabled={busy}
              aria-valuetext={`${wetDryPercent}%`}
              onChange={(event) => {
                const next = Number(event.currentTarget.value) / 100;
                setConfig((current) => ({ ...current, wetDry: next }));
              }}
              onPointerUp={(event) => {
                void applyPatch({ wetDry: Number(event.currentTarget.value) / 100 });
              }}
              onKeyUp={(event) => {
                void applyPatch({ wetDry: Number(event.currentTarget.value) / 100 });
              }}
            />
            <div className="lunac-audio-studio__range-scale" aria-hidden="true">
              <span>0%</span>
              <span>100%</span>
            </div>
          </div>

          <div className="lunac-audio-studio__facts">
            <div className="lunac-audio-studio__fact">
              <span className="lunac-audio-studio__fact-label">当前预设</span>
              <span className="lunac-audio-studio__fact-value">
                {activePreset?.name ?? "内置默认"}
              </span>
            </div>
            <div className="lunac-audio-studio__fact">
              <span className="lunac-audio-studio__fact-label">脉冲通道</span>
              <span className="lunac-audio-studio__fact-value">
                {activePreset ? `${activePreset.channels} 声道` : "2 声道"}
              </span>
            </div>
          </div>
        </div>
      </div>

      <div className="lunac-audio-studio__section-head">
        <span className="lunac-audio-studio__card-title">HRIR 预设</span>
        <button
          type="button"
          className="lunac-audio-studio__button"
          disabled={busy}
          onClick={() => setPickerOpen(true)}
        >
          导入 HRIR (.wav)
        </button>
      </div>

      {loading ? (
        <p className="lunac-audio-studio__hint" role="status">
          正在读取预设列表…
        </p>
      ) : presets.length === 0 ? (
        <p className="lunac-audio-studio__hint">
          还没有可用的 HRIR 脉冲库：内置默认卷积照常工作，导入本地 .wav 即可获得更精确的方位感。
        </p>
      ) : (
        <div className="lunac-audio-studio__preset-grid" role="list">
          {presets.map((preset) => {
            const id = presetIdOf(preset);
            return (
              <button
                key={id}
                type="button"
                role="listitem"
                className="lunac-audio-studio__preset"
                data-active={config.presetId === id}
                disabled={busy}
                title={preset.path ?? preset.description}
                onClick={() => void applyPatch({ presetId: id, hrirPath: preset.path })}
              >
                <span className="lunac-audio-studio__preset-name">{preset.name}</span>
                <span className="lunac-audio-studio__preset-meta">
                  {preset.builtin ? "内置" : "已导入"} · {preset.channels} 声道
                </span>
                {preset.description ? (
                  <span className="lunac-audio-studio__preset-desc">{preset.description}</span>
                ) : null}
              </button>
            );
          })}
        </div>
      )}

      <FilePickerModal
        open={pickerOpen}
        title="导入 HRIR 脉冲响应"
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
            void handleImport(entry.path);
          }
        }}
      />
    </section>
  );
}

export default SpatialAudioPane;
