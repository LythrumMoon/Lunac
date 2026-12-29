import { useEffect, useMemo, useRef, useState } from "react";
import { computeFrequencyResponse } from "./graphMath";
import { MAX_FREQ, MIN_FREQ, clampTuningDb, signedDb } from "./model";
import { type TuningFilter, type TuningState } from "./types";

/* ------------------------------------------------------------------------- */
/* Inline live frequency response curve                                      */
/* ------------------------------------------------------------------------- */

export const INLINE_W = 760;
export const INLINE_H = 150;
export const INLINE_PAD_X = 12;
export const INLINE_PAD_Y = 14;
export const INLINE_TIP_W = 186;
export const INLINE_TIP_H = 40;

export function inlineGraphX(freqHz: number, width: number = INLINE_W): number {
  const ratio =
    Math.log(Math.max(MIN_FREQ, freqHz) / MIN_FREQ) / Math.log(MAX_FREQ / MIN_FREQ);
  return INLINE_PAD_X + Math.max(0, Math.min(1, ratio)) * (width - INLINE_PAD_X * 2);
}

export function inlineGraphY(db: number, range: number, height: number = INLINE_H): number {
  const clamped = Math.max(-range, Math.min(range, db));
  const ratio = (range - clamped) / (range * 2);
  return INLINE_PAD_Y + ratio * (height - INLINE_PAD_Y * 2);
}

export function formatHzLabel(value: number): string {
  if (value >= 1_000) {
    const k = value / 1_000;
    return `${k >= 10 ? k.toFixed(0) : k.toFixed(1)} kHz`;
  }
  return `${Math.round(value)} Hz`;
}

export interface InlineResponseCurveProps {
  bands: TuningFilter[];
  state: TuningState;
  sampleRate: number;
  onBandChange: (index: number, patch: Partial<TuningFilter>) => void;
  onOpenFull: () => void;
}

/**
 * 中央内嵌的精简频响曲线：默认 ±12 dB，可一键切到 ±30 dB；拖拽控制点改增益，
 * 在控制点上滚轮直接改 Q，悬停 / 拖拽时显示 Freq / dB / Q 精确读数。
 */
export function InlineResponseCurve({
  bands,
  state,
  sampleRate,
  onBandChange,
  onOpenFull,
}: InlineResponseCurveProps) {
  const [range, setRange] = useState<12 | 30>(12);
  const [dragIndex, setDragIndex] = useState<number | null>(null);
  const [hoverIndex, setHoverIndex] = useState<number | null>(null);
  const [viewSize, setViewSize] = useState({ w: INLINE_W, h: INLINE_H });
  const svgRef = useRef<SVGSVGElement | null>(null);
  const canvasRef = useRef<HTMLDivElement | null>(null);

  // viewBox 始终等于容器真实像素尺寸：控制点永远是正圆，曲线不被拉伸。
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) {
      return;
    }
    const measure = () => {
      const rect = canvas.getBoundingClientRect();
      const w = Math.round(rect.width);
      const h = Math.round(rect.height);
      if (w > 0 && h > 0) {
        setViewSize((prev) => (prev.w === w && prev.h === h ? prev : { w, h }));
      }
    };
    measure();
    if (typeof ResizeObserver === "undefined") {
      window.addEventListener("resize", measure);
      return () => window.removeEventListener("resize", measure);
    }
    const observer = new ResizeObserver(measure);
    observer.observe(canvas);
    return () => observer.disconnect();
  }, []);

  const viewW = viewSize.w;
  const viewH = viewSize.h;
  const px = (freqHz: number) => inlineGraphX(freqHz, viewW);
  const py = (db: number) => inlineGraphY(db, range, viewH);

  const points = useMemo(
    () => computeFrequencyResponse(bands, state, sampleRate, true, true),
    [bands, state, sampleRate],
  );
  const curvePath = points
    .map(
      (point, index) =>
        `${index === 0 ? "M" : "L"}${px(point.freqHz).toFixed(2)} ${py(point.db).toFixed(2)}`,
    )
    .join(" ");

  useEffect(() => {
    if (dragIndex === null) {
      return;
    }
    const move = (event: PointerEvent) => {
      const svg = svgRef.current;
      if (!svg) {
        return;
      }
      const rect = svg.getBoundingClientRect();
      if (rect.height <= 0) {
        return;
      }
      const yRatio = (event.clientY - rect.top) / rect.height;
      const plotY = (yRatio * viewH - INLINE_PAD_Y) / Math.max(1, viewH - INLINE_PAD_Y * 2);
      onBandChange(dragIndex, { gainDb: clampTuningDb(range - plotY * range * 2) });
    };
    const up = () => setDragIndex(null);
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    return () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
  }, [dragIndex, onBandChange, range, viewH]);

  const readoutIndex = dragIndex ?? hoverIndex;
  const readout = readoutIndex === null ? null : bands[readoutIndex] ?? null;
  const readoutX = readout ? px(readout.freqHz) : 0;
  const readoutY = readout ? py(readout.gainDb) : 0;
  const tipX = Math.max(4, Math.min(viewW - INLINE_TIP_W - 4, readoutX + 12));
  const tipY = Math.max(2, Math.min(viewH - INLINE_TIP_H - 2, readoutY - INLINE_TIP_H - 8));

  return (
    <section className="lunac-tuning__inline-curve" aria-label="实时频响曲线">
      <header className="lunac-tuning__inline-curve-head">
        <span className="lunac-tuning__inline-curve-title">实时频响</span>
        <div
          className="lunac-tuning__inline-curve-range"
          role="radiogroup"
          aria-label="频响纵轴范围"
        >
          {([12, 30] as const).map((option) => (
            <button
              key={option}
              type="button"
              role="radio"
              aria-checked={range === option}
              aria-label={`频响纵轴 ±${option} dB`}
              className="lunac-tuning__segment lunac-tuning__inline-curve-option"
              data-active={range === option ? "true" : "false"}
              onClick={() => setRange(option)}
            >
              {`±${option} dB`}
            </button>
          ))}
        </div>
        <span className="lunac-tuning__spacer" />
        <button
          type="button"
          className="lunac-tuning__mini-button"
          aria-label="展开精调曲线"
          onClick={onOpenFull}
        >
          精调 / FR 拟合
        </button>
      </header>
      <div className="lunac-tuning__inline-curve-canvas" ref={canvasRef}>
        <svg
          ref={svgRef}
          className="lunac-tuning__inline-curve-svg"
          viewBox={`0 0 ${viewW} ${viewH}`}
          role="img"
          aria-label="实时频率响应曲线"
        >
          <rect
            className="lunac-tuning__inline-curve-bg"
            x={0}
            y={0}
            width={viewW}
            height={viewH}
          />
          {[-range, -range / 2, 0, range / 2, range].map((db) => (
            <line
              key={`db-${db}`}
              className={
                db === 0
                  ? "lunac-tuning__inline-curve-grid lunac-tuning__inline-curve-grid--zero"
                  : "lunac-tuning__inline-curve-grid"
              }
              x1={INLINE_PAD_X}
              x2={viewW - INLINE_PAD_X}
              y1={py(db)}
              y2={py(db)}
            />
          ))}
          {[100, 1_000, 10_000].map((freqHz) => (
            <line
              key={`freq-${freqHz}`}
              className="lunac-tuning__inline-curve-grid"
              x1={px(freqHz)}
              x2={px(freqHz)}
              y1={INLINE_PAD_Y}
              y2={viewH - INLINE_PAD_Y}
            />
          ))}
          <path className="lunac-tuning__inline-curve-path" d={curvePath} />
          {bands.map((band, index) => (
            <circle
              key={band.id}
              className="lunac-tuning__inline-curve-dot"
              data-on={band.on ? "true" : "false"}
              data-active={
                dragIndex === index || hoverIndex === index ? "true" : "false"
              }
              cx={px(band.freqHz)}
              cy={py(band.gainDb)}
              r={dragIndex === index || hoverIndex === index ? 6.5 : 4.5}
              onPointerEnter={() => setHoverIndex(index)}
              onPointerLeave={() =>
                setHoverIndex((current) => (current === index ? null : current))
              }
              onPointerDown={(event) => {
                event.preventDefault();
                setDragIndex(index);
              }}
              onDoubleClick={() => onBandChange(index, { gainDb: 0 })}
              onWheel={(event) => {
                const factor = event.deltaY > 0 ? 0.9 : 1.1;
                onBandChange(index, {
                  q: Math.max(0.1, Math.min(18, band.q * factor)),
                });
              }}
            />
          ))}
        </svg>
        {readout ? (
          <div
            className="lunac-tuning__inline-curve-tip"
            data-testid="tuning-inline-curve-tip"
            style={{
              left: `${((tipX / viewW) * 100).toFixed(2)}%`,
              top: `${((tipY / viewH) * 100).toFixed(2)}%`,
            }}
          >
            <span>{`${formatHzLabel(readout.freqHz)} / ${signedDb(readout.gainDb, 1)}`}</span>
            <span>{`Q ${readout.q.toFixed(2)}`}</span>
          </div>
        ) : null}
      </div>
    </section>
  );
}
