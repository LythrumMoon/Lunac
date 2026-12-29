/** 调音台视图分区（结构拆分自 TuningWindow.tsx）。 */

import { DraftNumberInput } from "./DraftNumberInput";
import { clampMasterDb, signedDb } from "./model";

import type { TuningPaneContext } from "./context";

export function MasterStrip({ ctx }: { ctx: TuningPaneContext }) {
  const {
    applyMaster,
    engineLabel,
    meter,
    next,
    onChange,
    onCommit,
    state,
    statusLabel,
    toggleDsp,
  } = ctx;

  return (
    <>
      <div className="lunac-tuning__master" aria-label="总控">
        <div className="lunac-tuning__master-sliders">
          {(
            [
              { key: "preampDb", label: "总音量增益", sub: "Preamp", min: -30, max: 30 },
              { key: "bassDb", label: "低音增益", sub: "Bass", min: -20, max: 20 },
              { key: "trebleDb", label: "高音增益", sub: "Treble", min: -20, max: 20 },
            ] as const
          ).map((item) => {
            const value = state[item.key];
            return (
              <div key={item.key} className="lunac-tuning__master-row">
                <span className="lunac-tuning__master-label">
                  {item.label}
                  <em>{item.sub}</em>
                </span>
                <input
                  className="lunac-tuning__range"
                  aria-label={item.label}
                  type="range"
                  min={item.min}
                  max={item.max}
                  step={0.5}
                  value={value}
                  onChange={(event) =>
                    applyMaster({
                      [item.key]: clampMasterDb(
                        Number(event.target.value),
                        item.min,
                        item.max,
                      ),
                    })
                  }
                />
                <DraftNumberInput
                  className="lunac-tuning__number"
                  aria-label={`${item.label}数值`}
                  min={item.min}
                  max={item.max}
                  step={0.5}
                  value={value}
                  format={(v) => String(Number(v.toFixed(1)))}
                  clamp={(next) => clampMasterDb(next, item.min, item.max)}
                  onCommit={(next) =>
                    applyMaster({ [item.key]: clampMasterDb(next, item.min, item.max) })
                  }
                />
              </div>
            );
          })}
        </div>

        <span
          className="lunac-tuning__master-preamp"
          data-testid="tuning-auto-preamp-readout"
          data-on={state.autoPreamp ? "true" : "false"}
          title="Auto Preamp 当前补偿量"
        >
          <em>Auto Preamp</em>
          {signedDb(-Math.abs(meter?.autoPreampReductionDb ?? 0), 1)}
        </span>

        <div className="lunac-tuning__master-power">
          <button
            type="button"
            className="lunac-tuning__dsp-toggle"
            aria-label="DSP 开关"
            aria-pressed={state.enabled}
            data-on={state.enabled ? "true" : "false"}
            onClick={toggleDsp}
          >
            <span className="lunac-tuning__dsp-led" aria-hidden="true" />
            <span>DSP 开关</span>
          </button>
          <span className="lunac-tuning__engine-badge" data-testid="tuning-engine-badge">
            {engineLabel}
          </span>
          <span className="lunac-tuning__status" data-testid="tuning-status">
            {statusLabel}
          </span>
        </div>
      </div>
    </>
  );
}
