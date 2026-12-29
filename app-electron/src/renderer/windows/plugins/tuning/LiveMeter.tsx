import { useEffect, useState } from "react";
import { DB_LABELS, EMPTY_METER, METER_HOT_DB, meterDbText, meterScalePercent, signedDb } from "./model";
import { type TuningMeter } from "./types";

export interface LiveMeterProps {
  meter: TuningMeter | null;
  autoPreamp: boolean;
  onToggleAutoPreamp: () => void;
}

export function MeterBar({
  channel,
  peakDb,
  rmsDb,
}: {
  channel: string;
  peakDb: number;
  rmsDb: number;
}) {
  const hot = Number.isFinite(peakDb) && peakDb >= METER_HOT_DB;
  return (
    <div
      className="lunac-tuning__meter-row"
      data-testid={`tuning-meter-${channel}`}
      data-hot={hot ? "true" : "false"}
    >
      <span className="lunac-tuning__meter-label">{channel}</span>
      <div className="lunac-tuning__meter-track" data-hot={hot ? "true" : "false"} aria-hidden="true">
        <span
          className="lunac-tuning__meter-rms"
          data-testid={`tuning-meter-${channel}-rms`}
          style={{ width: `${meterScalePercent(rmsDb)}%` }}
        />
        <span
          className="lunac-tuning__meter-peak"
          data-testid={`tuning-meter-${channel}-peak`}
          style={{ left: `calc(${meterScalePercent(peakDb)}% - 2px)` }}
        />
      </div>
      <span
        className="lunac-tuning__meter-readout"
        data-testid={`tuning-meter-${channel}-db`}
        data-hot={hot ? "true" : "false"}
      >
        {meterDbText(peakDb)}
      </span>
    </div>
  );
}

export function LiveMeter({ meter, autoPreamp, onToggleAutoPreamp }: LiveMeterProps) {
  const active = meter ?? EMPTY_METER;
  // 「削波 N」点击归零：记住点击那一刻的累计计数，只显示此后新增的削波。
  const [clearedAt, setClearedAt] = useState<number | null>(null);
  useEffect(() => {
    if (clearedAt !== null && active.clippedSamples < clearedAt) {
      setClearedAt(null);
    }
  }, [active.clippedSamples, clearedAt]);
  const visibleClips =
    clearedAt === null ? active.clippedSamples : Math.max(0, active.clippedSamples - clearedAt);
  const clipped = visibleClips > 0;
  return (
    <div className="lunac-tuning__meter" data-testid="tuning-meter" aria-label="实时电平表">
      <div className="lunac-tuning__meter-bars">
        <MeterBar channel="L" peakDb={active.peakDbL} rmsDb={active.rmsDbL} />
        <MeterBar channel="R" peakDb={active.peakDbR} rmsDb={active.rmsDbR} />
        <div className="lunac-tuning__meter-scale" aria-hidden="true">
          {DB_LABELS.map((label) => (
            <span key={label}>{label}</span>
          ))}
        </div>
      </div>
      <div className="lunac-tuning__meter-badges">
        <button
          type="button"
          className="lunac-tuning__meter-clip"
          data-testid="tuning-meter-clip"
          data-active={clipped ? "true" : "false"}
          aria-label="削波计数归零"
          title="点击归零削波计数"
          onClick={() => setClearedAt(active.clippedSamples)}
        >
          {clipped ? `削波 ${visibleClips}` : "削波 0"}
        </button>
        <button
          type="button"
          className="lunac-tuning__segmented-toggle"
          aria-label="自动防削波"
          aria-pressed={autoPreamp}
          data-testid="tuning-auto-preamp"
          data-active={autoPreamp ? "true" : "false"}
          onClick={onToggleAutoPreamp}
        >
          自动防削波
        </button>
        {autoPreamp ? (
          <span className="lunac-tuning__meter-reduction" data-testid="tuning-auto-preamp-db">
            {`Auto Preamp ${signedDb(-Math.abs(active.autoPreampReductionDb), 1)}`}
          </span>
        ) : null}
      </div>
    </div>
  );
}
