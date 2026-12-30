/** 调音台视图分区（结构拆分自 TuningWindow.tsx）。 */

import { type ComponentType } from "react";
import { type FilePickerModalProps } from "../../chat/FilePickerModal";
import { DraftNumberInput } from "./DraftNumberInput";
import { InlineResponseCurve } from "./InlineResponseCurve";
import { MAX_FREQ, MAX_GAIN, MIN_FREQ, clampFrequency, clampTuningDb, kindIconPath } from "./model";
import {
  KIND_LABELS,
  TUNING_KINDS,
  type FrPredictionPoint,
  type TuningKind,
} from "./types";

import type { TuningPaneContext } from "./context";

export interface CoreMatrixProps {
  ctx: TuningPaneContext;
  /** 耳机 FR 自定义文件选择器；`null` 表示尚未加载或测试未注入。 */
  FrFilePicker?: ComponentType<FilePickerModalProps> | null;
  onPickFrFile?: () => string | null | Promise<string | null>;
  onPredictFrCurve?: (
    frText: string,
    includePreamp: boolean,
    includeShelves: boolean,
  ) => Promise<FrPredictionPoint[]>;
}

export function CoreMatrix({ ctx, FrFilePicker, onPickFrFile, onPredictFrCurve }: CoreMatrixProps) {
  const {
    addBand,
    curveSampleRate,
    dragBand,
    handleResetClick,
    moveBand,
    next,
    onChange,
    onCommit,
    openKind,
    removeBand,
    resetArmed,
    setBand,
    setDragBand,
    setOpenKind,
    state,
    stateRef,
    targetBands,
    toggleBand,
  } = ctx;

  return (
    <>
        <div className="lunac-tuning__core">
          <header className="lunac-tuning__core-head">
            <span className="lunac-tuning__kicker">PARAMETRIC MATRIX</span>
            <strong>参数均衡</strong>
            <span className="lunac-tuning__count">{targetBands.length} 段</span>
            <span className="lunac-tuning__spacer" />
            <button
              type="button"
              className="lunac-tuning__mini-button"
              aria-label="+"
              title="添加频段"
              onClick={addBand}
            >
              +
            </button>
            <button
              type="button"
              className="lunac-tuning__mini-button"
              aria-label="-"
              title="移除频段"
              onClick={removeBand}
            >
              -
            </button>
            <button
              type="button"
              className="lunac-tuning__icon-button lunac-tuning__reset-button"
              aria-label="恢复默认"
              title={resetArmed ? "再点一次确认恢复默认" : "恢复默认"}
              data-armed={resetArmed ? "true" : "false"}
              data-testid="tuning-reset"
              onClick={handleResetClick}
            >
              <svg viewBox="0 0 24 24" aria-hidden="true">
                <path d="M4.5 12a7.5 7.5 0 1 0 2.6-5.7" />
                <path d="M4 4.6V9h4.4" />
              </svg>
            </button>
            {resetArmed ? (
              <span className="lunac-tuning__reset-hint">再点一次确认</span>
            ) : null}
          </header>

          <InlineResponseCurve
            bands={targetBands}
            state={state}
            sampleRate={curveSampleRate}
            onBandChange={setBand}
            onCommit={() => onCommit?.(stateRef.current)}
            FrFilePicker={FrFilePicker}
            onPickFrFile={onPickFrFile}
            onPredictFrCurve={onPredictFrCurve}
          />

          <div className="lunac-tuning__matrix-wrap">
            <div
              className="lunac-tuning__matrix"
              data-bands={targetBands.length}
              data-fit={targetBands.length <= 14 ? "true" : "false"}
            >
              {targetBands.map((filter, index) => (
                <div
                  className="lunac-tuning__band"
                  key={filter.id}
                  data-dragging={dragBand === index ? "true" : "false"}
                  onDragOver={(event) => {
                    if (dragBand !== null) {
                      event.preventDefault();
                    }
                  }}
                  onDrop={(event) => {
                    event.preventDefault();
                    if (dragBand !== null && dragBand !== index) {
                      moveBand(dragBand, index);
                    }
                    setDragBand(null);
                  }}
                >
                  <span
                    className="lunac-tuning__band-handle"
                    draggable
                    role="button"
                    tabIndex={-1}
                    aria-label={`拖动调整频段 ${index + 1} 顺序`}
                    title="拖动调整频段顺序"
                    onDragStart={(event) => {
                      setDragBand(index);
                      event.dataTransfer.effectAllowed = "move";
                      event.dataTransfer.setData("text/plain", String(index));
                    }}
                    onDragEnd={() => setDragBand(null)}
                  >
                    <svg viewBox="0 0 24 24" aria-hidden="true">
                      <path d="M9 7h.01M15 7h.01M9 12h.01M15 12h.01M9 17h.01M15 17h.01" />
                    </svg>
                  </span>
                  <DraftNumberInput
                    className="lunac-tuning__band-freq"
                    aria-label={`频段 ${index + 1} 频率`}
                    min={MIN_FREQ}
                    max={MAX_FREQ}
                    step={1}
                    value={Math.round(filter.freqHz)}
                    clamp={clampFrequency}
                    format={(v) => String(Math.round(v))}
                    onCommit={(next) => setBand(index, { freqHz: clampFrequency(next) })}
                  />
                  <div className="lunac-tuning__fader">
                    <span className="lunac-tuning__fader-zero" aria-hidden="true" />
                    <input
                      className="lunac-tuning__fader-input"
                      aria-label={`频段 ${index + 1} 增益`}
                      type="range"
                      min={-MAX_GAIN}
                      max={MAX_GAIN}
                      step={0.5}
                      value={filter.gainDb}
                      onChange={(event) =>
                        setBand(index, { gainDb: clampTuningDb(Number(event.target.value)) })
                      }
                    />
                  </div>
                  <div className="lunac-tuning__band-values">
                    <label>
                      <span>dB</span>
                      <DraftNumberInput
                        aria-label={`频段 ${index + 1} 增益数值`}
                        min={-MAX_GAIN}
                        max={MAX_GAIN}
                        step={0.5}
                        value={filter.gainDb}
                        clamp={clampTuningDb}
                        format={(v) => String(Number(v.toFixed(1)))}
                        onCommit={(next) =>
                          setBand(index, { gainDb: clampTuningDb(next) })
                        }
                      />
                    </label>
                    <label>
                      <span>Q</span>
                      <DraftNumberInput
                        aria-label={`频段 ${index + 1} Q`}
                        min={0.1}
                        max={18}
                        step={0.1}
                        value={filter.q}
                        clamp={(next) => Math.min(18, Math.max(0.1, next))}
                        format={(v) => String(Number(v.toFixed(2)))}
                        onCommit={(next) => setBand(index, { q: next })}
                      />
                    </label>
                  </div>
                  <div className="lunac-tuning__band-kind">
                    <button
                      type="button"
                      className="lunac-tuning__kind-button"
                      aria-label={`滤波器类型 ${index + 1}`}
                      aria-expanded={openKind === index}
                      title={KIND_LABELS[(filter.kind as TuningKind) ?? "peaking"] ?? filter.kind}
                      onClick={() => setOpenKind(openKind === index ? null : index)}
                    >
                      <svg viewBox="0 0 24 24" aria-hidden="true">
                        <path d={kindIconPath(filter.kind)} />
                      </svg>
                    </button>
                    <button
                      type="button"
                      className="lunac-tuning__band-on"
                      aria-label={`频段 ${index + 1} 开关`}
                      aria-pressed={filter.on}
                      data-on={filter.on ? "true" : "false"}
                      onClick={() => toggleBand(index)}
                    />
                    {openKind === index ? (
                      <div
                        className="lunac-tuning__kind-popover"
                        role="menu"
                        aria-label={`选择滤波器类型 ${index + 1}`}
                      >
                        {TUNING_KINDS.map((kind) => (
                          <button
                            key={kind}
                            type="button"
                            role="menuitem"
                            aria-label={kind}
                            data-active={filter.kind === kind ? "true" : "false"}
                            onClick={() => {
                              setBand(index, { kind });
                              setOpenKind(null);
                            }}
                          >
                            <span>{kind}</span>
                            <em>{KIND_LABELS[kind]}</em>
                          </button>
                        ))}
                      </div>
                    ) : null}
                  </div>
                </div>
              ))}
            </div>
          </div>
        </div>
    </>
  );
}
