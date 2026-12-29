import { type KeyboardEvent as ReactKeyboardEvent, useEffect, useRef, useState } from "react";
import { DraftNumberInput } from "./DraftNumberInput";
import { MAX_DELAY, clampBalance, clampDampingDb, clampDelay, clampMasterDb, clampMicroDelayUs, clampStereoWidth, clampUnit, signedDb } from "./model";
import { DEFAULT_LIMITER, DEFAULT_LOUDNESS, DEFAULT_SUB_BASS, DEFAULT_TUBE_WARMTH, type TuningState } from "./types";

/* ------------------------------------------------------------------------- */
/* Metallic-knob effects panel                                               */
/* ------------------------------------------------------------------------- */

export interface EffectsPanelProps {
  state: TuningState;
  onDelayChange: (value: number, commit?: boolean) => void;
  onConvolutionChange: (value: string | null, commit?: boolean) => void;
  onToggleCopy: (from: number, to: number) => void;
  onPhase2Change: (patch: Partial<TuningState>, commit?: boolean) => void;
  onClose: () => void;
}

export function EffectsPanel({
  state,
  onDelayChange,
  onConvolutionChange,
  onToggleCopy,
  onPhase2Change,
  onClose,
}: EffectsPanelProps) {
  const [drag, setDrag] = useState<{ startY: number; startValue: number } | null>(null);
  const stateRef = useRef(state);
  stateRef.current = state;

  useEffect(() => {
    if (!drag) {
      return;
    }
    const move = (event: PointerEvent) => {
      const delta = drag.startY - event.clientY;
      onDelayChange(clampDelay(drag.startValue + delta * 10));
    };
    const up = () => {
      setDrag(null);
      onDelayChange(stateRef.current.delayMs, true);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    return () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
  }, [drag, onDelayChange]);

  const rotation = -135 + (clampDelay(state.delayMs) / MAX_DELAY) * 270;
  const copy = (from: number, to: number) =>
    state.channelCopy.some((entry) => entry.from === from && entry.to === to);
  const balance = clampBalance(state.balance ?? 0);
  const crossfeedMode = state.crossfeedMode ?? "off";
  const stereoWidth = clampStereoWidth(state.stereoWidth ?? 1);
  const limiter = state.limiter ?? DEFAULT_LIMITER;
  const loudness = state.loudness ?? DEFAULT_LOUDNESS;
  const tubeWarmth = state.tubeWarmth ?? DEFAULT_TUBE_WARMTH;
  const subBass = state.subBass ?? DEFAULT_SUB_BASS;
  const stereoWidthLabel =
    stereoWidth < 0.995
      ? `${Math.round(stereoWidth * 100)}% 单声道`
      : stereoWidth > 1.005
        ? `${Math.round(stereoWidth * 100)}% 展宽`
        : "100% 原声";

  return (
    <div className="lunac-tuning__overlay" role="dialog" aria-modal="true" aria-label="效果器面板">
      <section className="lunac-tuning__effects-panel">
        <header className="lunac-tuning__panel-head">
          <div>
            <span className="lunac-tuning__kicker">METALLIC EFFECTS</span>
            <strong>效果器面板</strong>
          </div>
          <span className="lunac-tuning__spacer" />
          <button
            type="button"
            className="lunac-tuning__icon-button"
            aria-label="关闭效果器面板"
            onClick={onClose}
          >
            <svg viewBox="0 0 24 24" aria-hidden="true">
              <path d="M6 6l12 12M18 6L6 18" />
            </svg>
          </button>
        </header>

        <div className="lunac-tuning__effects-grid">
          <section className="lunac-tuning__effect-card">
            <span className="lunac-tuning__effect-label">延迟与声道对时</span>
            <div className="lunac-tuning__delay-knob-row">
              <div
                className="lunac-tuning__knob"
                role="slider"
                tabIndex={0}
                aria-label="全局延迟"
                aria-valuemin={0}
                aria-valuemax={MAX_DELAY}
                aria-valuenow={Math.round(state.delayMs)}
                data-testid="tuning-delay-knob"
                onPointerDown={(event) => {
                  event.preventDefault();
                  setDrag({ startY: event.clientY, startValue: state.delayMs });
                }}
                onContextMenu={(event) => {
                  event.preventDefault();
                  onDelayChange(0, true);
                }}
                onKeyDown={(event: ReactKeyboardEvent<HTMLDivElement>) => {
                  if (event.key === "ArrowUp" || event.key === "ArrowRight") {
                    event.preventDefault();
                    onDelayChange(clampDelay(state.delayMs + 10), true);
                  } else if (event.key === "ArrowDown" || event.key === "ArrowLeft") {
                    event.preventDefault();
                    onDelayChange(clampDelay(state.delayMs - 10), true);
                  }
                }}
              >
                <span
                  className="lunac-tuning__knob-dial"
                  style={{ transform: `rotate(${rotation}deg)` }}
                  aria-hidden="true"
                >
                  <span className="lunac-tuning__knob-marker" />
                </span>
              </div>
              <div className="lunac-tuning__delay-meta">
                <span className="lunac-tuning__effect-sublabel">全局延迟</span>
                <DraftNumberInput
                  className="lunac-tuning__delay-input"
                  aria-label="全局延迟数值"
                  min={0}
                  max={MAX_DELAY}
                  step={10}
                  value={Math.round(state.delayMs)}
                  clamp={clampDelay}
                  format={(v) => String(Math.round(v))}
                  onCommit={(next) => onDelayChange(clampDelay(next))}
                />
                <span className="lunac-tuning__effect-hint">上下拖动，右键归零</span>
              </div>
            </div>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">左声道延迟 us</span>
              <input
                className="lunac-tuning__range"
                aria-label="左声道延迟 us 滑杆"
                type="range"
                min={0}
                max={50_000}
                step={10}
                value={clampMicroDelayUs(state.leftDelayUs ?? 0)}
                onChange={(event) =>
                  onPhase2Change({
                    leftDelayUs: clampMicroDelayUs(Number(event.target.value)),
                  })
                }
              />
              <DraftNumberInput
                className="lunac-tuning__number"
                aria-label="左声道延迟数值"
                min={0}
                max={50_000}
                step={10}
                value={clampMicroDelayUs(state.leftDelayUs ?? 0)}
                clamp={clampMicroDelayUs}
                format={(v) => String(Math.round(v))}
                onCommit={(next) =>
                  onPhase2Change({ leftDelayUs: clampMicroDelayUs(next) })
                }
              />
            </div>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">右声道延迟 us</span>
              <input
                className="lunac-tuning__range"
                aria-label="右声道延迟 us 滑杆"
                type="range"
                min={0}
                max={50_000}
                step={10}
                value={clampMicroDelayUs(state.rightDelayUs ?? 0)}
                onChange={(event) =>
                  onPhase2Change({
                    rightDelayUs: clampMicroDelayUs(Number(event.target.value)),
                  })
                }
              />
              <DraftNumberInput
                className="lunac-tuning__number"
                aria-label="右声道延迟数值"
                min={0}
                max={50_000}
                step={10}
                value={clampMicroDelayUs(state.rightDelayUs ?? 0)}
                clamp={clampMicroDelayUs}
                format={(v) => String(Math.round(v))}
                onCommit={(next) =>
                  onPhase2Change({ rightDelayUs: clampMicroDelayUs(next) })
                }
              />
            </div>
            <span className="lunac-tuning__effect-hint">0 - 50000 us，用于耳机与音箱的声道对时</span>
          </section>

          <section className="lunac-tuning__effect-card">
            <span className="lunac-tuning__effect-label">声道复制与阻尼平衡</span>
            <div className="lunac-tuning__copy-matrix">
              <label className="lunac-tuning__check">
                <input
                  type="checkbox"
                  aria-label="声道复制 L R"
                  checked={copy(0, 1)}
                  onChange={() => onToggleCopy(0, 1)}
                />
                <span>L → R</span>
              </label>
              <label className="lunac-tuning__check">
                <input
                  type="checkbox"
                  aria-label="声道复制 R L"
                  checked={copy(1, 0)}
                  onChange={() => onToggleCopy(1, 0)}
                />
                <span>R → L</span>
              </label>
            </div>
            <span className="lunac-tuning__effect-sublabel">立体声平衡</span>
            <div className="lunac-tuning__phase-row">
              <input
                className="lunac-tuning__range"
                aria-label="立体声平衡"
                type="range"
                min={-1}
                max={1}
                step={0.01}
                value={balance}
                onChange={(event) =>
                  onPhase2Change({ balance: clampBalance(Number(event.target.value)) })
                }
              />
              <DraftNumberInput
                className="lunac-tuning__number"
                aria-label="立体声平衡数值"
                min={-1}
                max={1}
                step={0.05}
                value={balance}
                clamp={clampBalance}
                format={(v) => String(Number(v.toFixed(2)))}
                onCommit={(next) => onPhase2Change({ balance: clampBalance(next) })}
              />
              <span className="lunac-tuning__phase-value" data-testid="tuning-balance-value">
                {balance < -0.005 ? "偏左" : balance > 0.005 ? "偏右" : "居中"}
              </span>
            </div>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">左声道阻尼</span>
              <input
                className="lunac-tuning__range"
                aria-label="左声道阻尼"
                type="range"
                min={-30}
                max={0}
                step={0.5}
                value={clampDampingDb(state.leftDampingDb ?? 0)}
                onChange={(event) =>
                  onPhase2Change({
                    leftDampingDb: clampDampingDb(Number(event.target.value)),
                  })
                }
              />
              <span className="lunac-tuning__phase-value">
                {signedDb(clampDampingDb(state.leftDampingDb ?? 0), 1)}
              </span>
            </div>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">右声道阻尼</span>
              <input
                className="lunac-tuning__range"
                aria-label="右声道阻尼"
                type="range"
                min={-30}
                max={0}
                step={0.5}
                value={clampDampingDb(state.rightDampingDb ?? 0)}
                onChange={(event) =>
                  onPhase2Change({
                    rightDampingDb: clampDampingDb(Number(event.target.value)),
                  })
                }
              />
              <span className="lunac-tuning__phase-value">
                {signedDb(clampDampingDb(state.rightDampingDb ?? 0), 1)}
              </span>
            </div>
          </section>

          <section className="lunac-tuning__effect-card">
            <span className="lunac-tuning__effect-label">耳机交叉馈送 Crossfeed</span>
            <div
              className="lunac-tuning__segmented"
              role="radiogroup"
              aria-label="交叉馈送模式"
            >
              {(
                [
                  { id: "off", label: "关闭" },
                  { id: "jan_meier", label: "Jan Meier" },
                  { id: "chu_moy", label: "Chu Moy" },
                ] as const
              ).map((option) => (
                <button
                  key={option.id}
                  type="button"
                  role="radio"
                  aria-checked={crossfeedMode === option.id}
                  aria-label={`交叉馈送 ${option.label}`}
                  className="lunac-tuning__segment"
                  data-active={crossfeedMode === option.id ? "true" : "false"}
                  onClick={() => onPhase2Change({ crossfeedMode: option.id }, true)}
                >
                  {option.label}
                </button>
              ))}
            </div>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">交叉馈送强度</span>
              <input
                className="lunac-tuning__range"
                aria-label="交叉馈送强度"
                type="range"
                min={0}
                max={100}
                step={1}
                disabled={crossfeedMode === "off"}
                value={Math.round(clampUnit(state.crossfeedStrength ?? 0.5) * 100)}
                onChange={(event) =>
                  onPhase2Change({
                    crossfeedStrength: clampUnit(Number(event.target.value) / 100),
                  })
                }
              />
              <span className="lunac-tuning__phase-value">
                {Math.round(clampUnit(state.crossfeedStrength ?? 0.5) * 100)}%
              </span>
            </div>
            <span className="lunac-tuning__effect-sublabel">立体声加宽</span>
            <div className="lunac-tuning__phase-row">
              <input
                className="lunac-tuning__range"
                aria-label="立体声加宽"
                type="range"
                min={0}
                max={200}
                step={1}
                value={Math.round(stereoWidth * 100)}
                onChange={(event) =>
                  onPhase2Change({
                    stereoWidth: clampStereoWidth(Number(event.target.value) / 100),
                  })
                }
              />
              <span className="lunac-tuning__phase-value" data-testid="tuning-stereo-width-value">
                {stereoWidthLabel}
              </span>
            </div>
            <span className="lunac-tuning__effect-hint">0% 单声道，100% 原声，200% 展宽</span>
          </section>

          <section className="lunac-tuning__effect-card">
            <header className="lunac-tuning__effect-head">
              <span className="lunac-tuning__effect-label">限幅与动态压缩</span>
              <button
                type="button"
                className="lunac-tuning__segmented-toggle"
                aria-label="限幅与动态压缩开关"
                aria-pressed={limiter.enabled}
                data-active={limiter.enabled ? "true" : "false"}
                onClick={() =>
                  onPhase2Change({ limiter: { ...limiter, enabled: !limiter.enabled } }, true)
                }
              >
                {limiter.enabled ? "启用" : "旁通"}
              </button>
            </header>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">峰值天花板</span>
              <input
                className="lunac-tuning__range"
                aria-label="限幅峰值天花板"
                type="range"
                min={-6}
                max={0}
                step={0.1}
                disabled={!limiter.enabled}
                value={limiter.ceilingDb}
                onChange={(event) =>
                  onPhase2Change({
                    limiter: {
                      ...limiter,
                      ceilingDb: clampMasterDb(Number(event.target.value), -6, 0),
                    },
                  })
                }
              />
              <span className="lunac-tuning__phase-value">
                {signedDb(limiter.ceilingDb, 1)}
              </span>
            </div>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">压缩阈值</span>
              <input
                className="lunac-tuning__range"
                aria-label="限幅压缩阈值"
                type="range"
                min={-40}
                max={0}
                step={0.5}
                disabled={!limiter.enabled}
                value={limiter.thresholdDb}
                onChange={(event) =>
                  onPhase2Change({
                    limiter: {
                      ...limiter,
                      thresholdDb: clampMasterDb(Number(event.target.value), -40, 0),
                    },
                  })
                }
              />
              <span className="lunac-tuning__phase-value">
                {signedDb(limiter.thresholdDb, 1)}
              </span>
            </div>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">压缩比</span>
              <input
                className="lunac-tuning__range"
                aria-label="限幅压缩比"
                type="range"
                min={1}
                max={20}
                step={0.5}
                disabled={!limiter.enabled}
                value={limiter.ratio}
                onChange={(event) =>
                  onPhase2Change({
                    limiter: {
                      ...limiter,
                      ratio: clampMasterDb(Number(event.target.value), 1, 20),
                    },
                  })
                }
              />
              <span className="lunac-tuning__phase-value">{`${limiter.ratio.toFixed(1)} : 1`}</span>
            </div>
            <span className="lunac-tuning__effect-hint">阈值以上按压缩比收敛，天花板为绝对峰值</span>
          </section>

          <section className="lunac-tuning__effect-card">
            <span className="lunac-tuning__effect-label">IR 卷积</span>
            <div className="lunac-tuning__ir-row">
              <input
                className="lunac-tuning__text-input"
                aria-label="IR 卷积路径"
                placeholder="选择 .wav 脉冲响应"
                value={state.convolution ?? ""}
                onChange={(event) => onConvolutionChange(event.target.value)}
              />
              <button
                type="button"
                className="lunac-tuning__mini-button"
                aria-label="清除 IR"
                onClick={() => onConvolutionChange(null, true)}
              >
                清除
              </button>
            </div>
            <span className="lunac-tuning__effect-hint">单声道 WAV，采样率需与当前流一致</span>
          </section>

          <section className="lunac-tuning__effect-card">
            <header className="lunac-tuning__effect-head">
              <span className="lunac-tuning__effect-label">等响度补偿</span>
              <button
                type="button"
                className="lunac-tuning__segmented-toggle"
                aria-label="等响度补偿开关"
                aria-pressed={loudness.enabled}
                data-active={loudness.enabled ? "true" : "false"}
                onClick={() =>
                  onPhase2Change(
                    { loudness: { ...loudness, enabled: !loudness.enabled } },
                    true,
                  )
                }
              >
                {loudness.enabled ? "启用" : "旁通"}
              </button>
            </header>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">补偿强度</span>
              <input
                className="lunac-tuning__range"
                aria-label="等响度补偿强度"
                type="range"
                min={0}
                max={100}
                step={1}
                disabled={!loudness.enabled}
                value={Math.round(clampUnit(loudness.amount) * 100)}
                onChange={(event) =>
                  onPhase2Change({
                    loudness: {
                      ...loudness,
                      amount: clampUnit(Number(event.target.value) / 100),
                    },
                  })
                }
              />
              <span className="lunac-tuning__phase-value">
                {`${Math.round(clampUnit(loudness.amount) * 100)}%`}
              </span>
            </div>
            <span className="lunac-tuning__effect-hint">低电平下柔和补偿低频与高频听感</span>
          </section>

          <section className="lunac-tuning__effect-card">
            <header className="lunac-tuning__effect-head">
              <span className="lunac-tuning__effect-label">电子管温润染色</span>
              <button
                type="button"
                className="lunac-tuning__segmented-toggle"
                aria-label="电子管温润染色开关"
                aria-pressed={tubeWarmth.enabled}
                data-active={tubeWarmth.enabled ? "true" : "false"}
                onClick={() =>
                  onPhase2Change(
                    { tubeWarmth: { ...tubeWarmth, enabled: !tubeWarmth.enabled } },
                    true,
                  )
                }
              >
                {tubeWarmth.enabled ? "启用" : "旁通"}
              </button>
            </header>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">驱动量</span>
              <input
                className="lunac-tuning__range"
                aria-label="电子管驱动量"
                type="range"
                min={0}
                max={100}
                step={1}
                disabled={!tubeWarmth.enabled}
                value={Math.round(clampUnit(tubeWarmth.drive) * 100)}
                onChange={(event) =>
                  onPhase2Change({
                    tubeWarmth: {
                      ...tubeWarmth,
                      drive: clampUnit(Number(event.target.value) / 100),
                    },
                  })
                }
              />
              <span className="lunac-tuning__phase-value">
                {`${Math.round(clampUnit(tubeWarmth.drive) * 100)}%`}
              </span>
            </div>
            <span className="lunac-tuning__effect-hint">轻微不对称软削波，偶次谐波润色</span>
          </section>

          <section className="lunac-tuning__effect-card">
            <header className="lunac-tuning__effect-head">
              <span className="lunac-tuning__effect-label">超低频激励</span>
              <button
                type="button"
                className="lunac-tuning__segmented-toggle"
                aria-label="超低频激励开关"
                aria-pressed={subBass.enabled}
                data-active={subBass.enabled ? "true" : "false"}
                onClick={() =>
                  onPhase2Change({ subBass: { ...subBass, enabled: !subBass.enabled } }, true)
                }
              >
                {subBass.enabled ? "启用" : "旁通"}
              </button>
            </header>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">激励强度</span>
              <input
                className="lunac-tuning__range"
                aria-label="超低频激励强度"
                type="range"
                min={0}
                max={100}
                step={1}
                disabled={!subBass.enabled}
                value={Math.round(clampUnit(subBass.amount) * 100)}
                onChange={(event) =>
                  onPhase2Change({
                    subBass: {
                      ...subBass,
                      amount: clampUnit(Number(event.target.value) / 100),
                    },
                  })
                }
              />
              <span className="lunac-tuning__phase-value">
                {`${Math.round(clampUnit(subBass.amount) * 100)}%`}
              </span>
            </div>
            <div className="lunac-tuning__phase-row">
              <span className="lunac-tuning__phase-label">低通截止</span>
              <input
                className="lunac-tuning__range"
                aria-label="超低频低通截止"
                type="range"
                min={40}
                max={160}
                step={1}
                disabled={!subBass.enabled}
                value={subBass.cutoffHz}
                onChange={(event) =>
                  onPhase2Change({
                    subBass: {
                      ...subBass,
                      cutoffHz: clampMasterDb(Number(event.target.value), 40, 160),
                    },
                  })
                }
              />
              <span className="lunac-tuning__phase-value">{`${Math.round(subBass.cutoffHz)} Hz`}</span>
            </div>
            <span className="lunac-tuning__effect-hint">提升下潜而不轰头，截止频率缺省 85 Hz</span>
          </section>
        </div>
      </section>
    </div>
  );
}

/* ------------------------------------------------------------------------- */
/* Main window                                                               */
/* ------------------------------------------------------------------------- */
