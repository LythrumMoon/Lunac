import { useEffect, useState, type CSSProperties } from "react";
import { DB_LABELS, EMPTY_METER, METER_HOT_DB, meterDbText, meterScalePercent, signedDb } from "./model";
import { type TuningMeter } from "./types";

export interface LiveMeterProps {
  meter: TuningMeter | null;
  autoPreamp: boolean;
  onToggleAutoPreamp: () => void;
  /**
   * 引擎实际声道数（可选）。省略时从电平表字段里嗅探；
   * 只有 `> 2`（7.1 模式）才在主条左侧嵌入多声道活跃度微矩阵。
   */
  channels?: number;
}

/** 主输出条：单行 4 列网格，右侧控制区与 L / R 轨道逐行严格对齐。 */
const SHELL_STYLE: CSSProperties = {
  display: "grid",
  alignItems: "center",
  columnGap: 12,
  width: "100%",
  minWidth: 0,
};

const GRID_STYLE: CSSProperties = {
  display: "grid",
  gridTemplateColumns: "10px minmax(0, 1fr) 46px auto",
  alignItems: "center",
  columnGap: 8,
  rowGap: 5,
  width: "100%",
  minWidth: 0,
};

const LABEL_STYLE: CSSProperties = {
  justifySelf: "start",
  flex: "none",
};

const TRACK_STYLE: CSSProperties = {
  width: "100%",
  minWidth: 0,
  flex: "none",
};

const READOUT_STYLE: CSSProperties = {
  justifySelf: "end",
  flex: "none",
  textAlign: "right",
};

const BADGE_CELL_STYLE: CSSProperties = {
  display: "flex",
  alignItems: "center",
  justifyContent: "flex-end",
  gap: 4,
  minWidth: 0,
  whiteSpace: "nowrap",
};

const SCALE_STYLE: CSSProperties = {
  gridColumn: "2 / 3",
  gridRow: "3",
  padding: 0,
  minWidth: 0,
};

const MATRIX_STYLE: CSSProperties = {
  display: "grid",
  gridTemplateColumns: "repeat(8, auto)",
  alignItems: "end",
  columnGap: 4,
  width: "max-content",
};

const MATRIX_COL_STYLE: CSSProperties = {
  display: "flex",
  alignItems: "center",
  flexDirection: "column",
  gap: 2,
};

const MATRIX_RAIL_STYLE: CSSProperties = {
  display: "flex",
  alignItems: "flex-end",
  width: 5,
  height: 24,
  overflow: "hidden",
  borderRadius: 3,
  background: "rgba(var(--lunac-tuning-ink-rgb), 0.72)",
  boxShadow: "inset 0 0 0 1px rgba(var(--lunac-tuning-silver-rgb), 0.1)",
};

const MATRIX_FILL_STYLE: CSSProperties = {
  display: "block",
  width: "100%",
  borderRadius: 3,
  background:
    "linear-gradient(0deg, rgba(var(--lunac-accent-rgb), 0.78), rgba(var(--lunac-info-rgb), 0.5))",
};

const MATRIX_LABEL_STYLE: CSSProperties = {
  color: "var(--lunac-tuning-slate-light)",
  fontFamily: "inherit",
  fontSize: 7,
  lineHeight: 1,
  letterSpacing: "0.04em",
};

/** 7.1 八声道微矩阵：极简竖向指示柱，按左右半球复用主条电平（零额外请求）。 */
const MATRIX_CHANNELS: ReadonlyArray<{ id: string; side: "L" | "R" | "mix" }> = [
  { id: "FL", side: "L" },
  { id: "FR", side: "R" },
  { id: "FC", side: "mix" },
  { id: "LFE", side: "mix" },
  { id: "SL", side: "L" },
  { id: "SR", side: "R" },
  { id: "BL", side: "L" },
  { id: "BR", side: "R" },
];

function ChannelActivityMatrix({ rmsDbL, rmsDbR }: { rmsDbL: number; rmsDbR: number }) {
  const left = meterScalePercent(rmsDbL);
  const right = meterScalePercent(rmsDbR);
  const mixed = Math.max(left, right);
  return (
    <div
      className="lunac-tuning__meter-matrix"
      style={MATRIX_STYLE}
      aria-hidden="true"
      data-testid="tuning-meter-matrix"
    >
      {MATRIX_CHANNELS.map((channel) => {
        const level = channel.side === "L" ? left : channel.side === "R" ? right : mixed;
        return (
          <span key={channel.id} style={MATRIX_COL_STYLE}>
            <span style={MATRIX_RAIL_STYLE}>
              <span style={{ ...MATRIX_FILL_STYLE, height: `${level}%` }} />
            </span>
            <span style={MATRIX_LABEL_STYLE}>{channel.id}</span>
          </span>
        );
      })}
    </div>
  );
}

/** 一条声道的三个网格单元格：标签 / 轨道（RMS 填充 + 峰值保持线）/ dB 读数。 */
function MeterCells({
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
    <>
      <span className="lunac-tuning__meter-label" style={LABEL_STYLE}>
        {channel}
      </span>
      <div
        className="lunac-tuning__meter-track"
        data-testid={`tuning-meter-${channel}`}
        data-hot={hot ? "true" : "false"}
        aria-hidden="true"
        style={TRACK_STYLE}
      >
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
        style={READOUT_STYLE}
      >
        {meterDbText(peakDb)}
      </span>
    </>
  );
}

/** 独立行的裸声道条（对外导出，兼容既有调用方）。 */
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
      data-hot={hot ? "true" : "false"}
    >
      <MeterCells channel={channel} peakDb={peakDb} rmsDb={rmsDb} />
    </div>
  );
}

/** 引擎声道数：显式 props 优先，其次从电平表载荷嗅探，默认立体声。 */
function readMeterChannels(meter: TuningMeter | null, explicit?: number): number {
  const fromProp = Number(explicit);
  if (Number.isFinite(fromProp) && fromProp > 2) {
    return Math.round(fromProp);
  }
  if (!meter) {
    return 2;
  }
  const payload = meter as unknown as { channels?: unknown; channelCount?: unknown };
  const raw = Number(payload.channels ?? payload.channelCount);
  return Number.isFinite(raw) && raw > 2 ? Math.round(raw) : 2;
}

export function LiveMeter({ meter, autoPreamp, onToggleAutoPreamp, channels }: LiveMeterProps) {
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
  const channelCount = readMeterChannels(meter, channels);
  const shellStyle: CSSProperties = {
    ...SHELL_STYLE,
    gridTemplateColumns: channelCount > 2 ? "auto minmax(0, 1fr)" : "minmax(0, 1fr)",
  };

  return (
    <div
      className="lunac-tuning__meter"
      data-testid="tuning-meter"
      data-channels={channelCount}
      aria-label="实时电平表"
      style={shellStyle}
    >
      {channelCount > 2 ? (
        <ChannelActivityMatrix rmsDbL={active.rmsDbL} rmsDbR={active.rmsDbR} />
      ) : null}

      <div className="lunac-tuning__meter-bars" style={GRID_STYLE}>
        <MeterCells channel="L" peakDb={active.peakDbL} rmsDb={active.rmsDbL} />
        <span data-hot={clipped ? "true" : "false"} style={BADGE_CELL_STYLE}>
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
        </span>

        <MeterCells channel="R" peakDb={active.peakDbR} rmsDb={active.rmsDbR} />
        <span style={BADGE_CELL_STYLE}>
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
              {signedDb(-Math.abs(active.autoPreampReductionDb), 1)}
            </span>
          ) : null}
        </span>

        <div className="lunac-tuning__meter-scale" aria-hidden="true" style={SCALE_STYLE}>
          {DB_LABELS.map((label) => (
            <span key={label}>{label}</span>
          ))}
        </div>
      </div>
    </div>
  );
}
