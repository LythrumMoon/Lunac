/**
 * Audio tuning window (EM-19): 3-column layout with preamp/bass/treble, EQ bars,
 * filter slots, channel slots, global effects, presets and engine probes.
 */

import { useState } from "react";

export interface TuningFilter {
  id: string;
  kind: string;
  freq: number;
  gainDb: number;
  q: number;
}

export interface TuningState {
  preampDb: number;
  bassDb: number;
  trebleDb: number;
  delayMs: number;
  channelCopy: boolean;
  convolution: boolean;
  ifElse: boolean;
  channels: string[];
  filters: TuningFilter[];
  graphicEq: number[];
}

export interface TuningPreset {
  id: string;
  name: string;
}

export interface TuningProbe {
  sampleRate: number;
  channels: number;
  latencyMs: number;
  engine: string;
}

export const DEFAULT_TUNING: TuningState = {
  preampDb: 0,
  bassDb: 0,
  trebleDb: 0,
  delayMs: 0,
  channelCopy: false,
  convolution: false,
  ifElse: false,
  channels: ["L", "R"],
  filters: [],
  graphicEq: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
};

export function clampTuningDb(value: number): number {
  return Number.isFinite(value) ? Math.max(-24, Math.min(24, value)) : 0;
}

export function clampDelay(value: number): number {
  return Number.isFinite(value) ? Math.max(0, Math.min(5000, value)) : 0;
}

export interface TuningWindowProps {
  initialState?: TuningState;
  presets?: TuningPreset[];
  probe?: TuningProbe | null;
  onChange?: (patch: Partial<TuningState>) => void;
  onCommit?: (state: TuningState) => void;
  onProbe?: () => void | TuningProbe | Promise<TuningProbe>;
  onSavePreset?: (name: string) => void;
  onApplyPreset?: (id: string) => void;
  onClose?: () => void;
}

export function TuningWindow({
  initialState = DEFAULT_TUNING,
  presets = [],
  probe = null,
  onChange,
  onCommit,
  onProbe,
  onSavePreset,
  onApplyPreset,
  onClose,
}: TuningWindowProps) {
  const [state, setState] = useState<TuningState>(initialState);
  const [channel, setChannel] = useState(0);
  const [ab, setAb] = useState<"A" | "B">("A");
  const [probeResult, setProbeResult] = useState<TuningProbe | null>(probe);
  const [presetName, setPresetName] = useState("");

  const patch = (value: Partial<TuningState>) => {
    setState((current) => {
      const next = { ...current, ...value };
      onChange?.(value);
      return next;
    });
  };

  const addFilter = () => {
    const filters = [
      ...state.filters,
      { id: `filter-${Date.now()}`, kind: "peaking", freq: 1000, gainDb: 0, q: 1 },
    ];
    patch({ filters });
  };

  const removeFilter = (id: string) => {
    patch({ filters: state.filters.filter((filter) => filter.id !== id) });
  };

  const runProbe = async () => {
    const result = await onProbe?.();
    if (result && typeof result === "object") {
      setProbeResult(result);
    }
  };

  return (
    <section className="lunac-tuning" aria-label="调音">
      <header className="lunac-tuning__head">
        <span className="lunac-settings-window__title">调音</span>
        <span className="lunac-settings-pane__spacer" />
        <button type="button" className="lunac-settings-button" onClick={() => void runProbe()}>
          探测引擎
        </button>
        {probeResult ? (
          <span className="lunac-tuning__probe" data-testid="tuning-probe">
            {(probeResult.sampleRate / 1000).toFixed(1)} kHz · {probeResult.channels} ch ·{" "}
            {probeResult.latencyMs} ms
          </span>
        ) : null}
        {onClose ? (
          <button
            type="button"
            className="lunac-settings-window__close"
            aria-label="关闭调音"
            onClick={onClose}
          >
            ×
          </button>
        ) : null}
      </header>

      <div className="lunac-tuning__body">
        <aside className="lunac-tuning__left">
          <h3>预设</h3>
          <div className="lunac-settings-inline">
            <input
              aria-label="预设名称"
              placeholder="预设名称"
              value={presetName}
              onChange={(event) => setPresetName(event.target.value)}
            />
            <button
              type="button"
              className="lunac-settings-button"
              onClick={() => {
                if (presetName.trim()) {
                  onSavePreset?.(presetName.trim());
                  setPresetName("");
                }
              }}
            >
              保存
            </button>
          </div>
          <ul className="lunac-settings-list">
            {presets.map((preset) => (
              <li key={preset.id} className="lunac-settings-row">
                <span className="lunac-settings-row__title">{preset.name}</span>
                <button
                  type="button"
                  className="lunac-settings-button"
                  onClick={() => onApplyPreset?.(preset.id)}
                >
                  应用
                </button>
              </li>
            ))}
          </ul>
          <div className="lunac-settings-section">
            <h3>A-B 盲测</h3>
            <div className="lunac-settings-inline">
              {(["A", "B"] as const).map((slot) => (
                <button
                  key={slot}
                  type="button"
                  className="lunac-settings-button"
                  data-active={ab === slot ? "true" : "false"}
                  onClick={() => setAb(slot)}
                >
                  {slot}
                </button>
              ))}
            </div>
          </div>
        </aside>

        <div className="lunac-tuning__middle">
          {[
            ["总增益", "preampDb", state.preampDb],
            ["低音", "bassDb", state.bassDb],
            ["高音", "trebleDb", state.trebleDb],
          ].map(([label, key, value]) => (
            <label key={String(key)} className="lunac-tuning__slider">
              <span>{label}</span>
              <input
                aria-label={String(label)}
                type="range"
                min={-24}
                max={24}
                step={0.5}
                value={Number(value)}
                onChange={(event) =>
                  patch({ [String(key)]: clampTuningDb(Number(event.target.value)) } as Partial<TuningState>)
                }
              />
              <span>{Number(value).toFixed(1)} dB</span>
            </label>
          ))}

          <div className="lunac-tuning__eq" aria-label="频段柱">
            {state.graphicEq.map((value, index) => (
              <label key={index} className="lunac-tuning__eq-bar">
                <input
                  aria-label={`频段 ${index + 1}`}
                  type="range"
                  min={-12}
                  max={12}
                  step={1}
                  value={value}
                  onChange={(event) => {
                    const next = [...state.graphicEq];
                    next[index] = Number(event.target.value);
                    patch({ graphicEq: next });
                  }}
                />
              </label>
            ))}
          </div>

          <div className="lunac-settings-section">
            <h3>滤波器（{state.filters.length}）</h3>
            <ul className="lunac-settings-list">
              {state.filters.map((filter) => (
                <li key={filter.id} className="lunac-settings-row">
                  <span className="lunac-settings-row__title">{filter.kind}</span>
                  <span className="lunac-settings-row__subtitle">
                    {filter.freq} Hz · {filter.gainDb} dB · Q {filter.q}
                  </span>
                  <button
                    type="button"
                    className="lunac-settings-button lunac-settings-button--danger"
                    aria-label={`删除滤波器 ${filter.kind}`}
                    onClick={() => removeFilter(filter.id)}
                  >
                    删除
                  </button>
                </li>
              ))}
            </ul>
            <button type="button" className="lunac-settings-button" onClick={addFilter}>
              添加滤波器
            </button>
          </div>
        </div>

        <aside className="lunac-tuning__right">
          <h3>声道</h3>
          <div className="lunac-tuning__channels">
            {state.channels.map((name, index) => (
              <button
                key={name}
                type="button"
                className="lunac-settings-button"
                data-active={channel === index ? "true" : "false"}
                onClick={() => setChannel(index)}
              >
                {name}
              </button>
            ))}
          </div>
          <div className="lunac-settings-section">
            <h3>全局效果器</h3>
            <label className="lunac-tuning__slider">
              <span>延迟</span>
              <input
                aria-label="延迟"
                type="range"
                min={0}
                max={5000}
                step={10}
                value={state.delayMs}
                onChange={(event) => patch({ delayMs: clampDelay(Number(event.target.value)) })}
              />
              <span>{state.delayMs} ms</span>
            </label>
            <label className="lunac-settings-check">
              <input
                type="checkbox"
                aria-label="声道复制"
                checked={state.channelCopy}
                onChange={(event) => patch({ channelCopy: event.target.checked })}
              />
              <span>声道复制</span>
            </label>
            <label className="lunac-settings-check">
              <input
                type="checkbox"
                aria-label="卷积"
                checked={state.convolution}
                onChange={(event) => patch({ convolution: event.target.checked })}
              />
              <span>卷积</span>
            </label>
          </div>
          <button
            type="button"
            className="lunac-settings-button"
            onClick={() => onCommit?.(state)}
          >
            提交整条链
          </button>
        </aside>
      </div>
    </section>
  );
}
