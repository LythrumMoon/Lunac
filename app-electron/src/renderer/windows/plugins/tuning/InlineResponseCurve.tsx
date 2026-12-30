import {
  type ComponentType,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { readDaemonTextFile, summarizeFrText, type FrFileSummary } from "../../../api/tuningClient";
import { type FilePickerModalProps } from "../../chat/FilePickerModal";
import { EAPO_ACCEPT, EAPO_FILE_REJECT, hasAcceptedExtension } from "./EapoPanel";
import { loadTuningPickerEntries } from "./adapter";
import { computeFrequencyResponse } from "./graphMath";
import { MAX_FREQ, MIN_FREQ, clampTuningDb, signedDb } from "./model";
import {
  type FrPredictionPoint,
  type TuningFilter,
  type TuningState,
} from "./types";

/* ------------------------------------------------------------------------- */
/* Inline live frequency response curve                                       */
/* ------------------------------------------------------------------------- */

export const INLINE_W = 760;
export const INLINE_H = 220;
export const INLINE_PAD_LEFT = 36;
export const INLINE_PAD_RIGHT = 12;
export const INLINE_PAD_TOP = 12;
export const INLINE_PAD_BOTTOM = 22;
export const INLINE_TIP_W = 186;
export const INLINE_TIP_H = 40;

/** 横轴频率网格：20 Hz – 20 kHz 对数刻度。 */
const INLINE_FREQ_GRID = [20, 50, 100, 200, 500, 1_000, 2_000, 5_000, 10_000, 20_000];
/** 纵轴 dB 刻度：±12 dB 与 ±30 dB 两档。 */
const INLINE_DB_GRID: Record<12 | 30, number[]> = {
  12: [-12, -6, 0, 6, 12],
  30: [-20, -10, 0, 10, 20],
};

export function inlineGraphX(freqHz: number, width: number = INLINE_W): number {
  const ratio =
    Math.log(Math.max(MIN_FREQ, freqHz) / MIN_FREQ) / Math.log(MAX_FREQ / MIN_FREQ);
  const plotWidth = Math.max(1, width - INLINE_PAD_LEFT - INLINE_PAD_RIGHT);
  return INLINE_PAD_LEFT + Math.max(0, Math.min(1, ratio)) * plotWidth;
}

export function inlineGraphY(db: number, range: number, height: number = INLINE_H): number {
  const clamped = Math.max(-range, Math.min(range, db));
  const ratio = (range - clamped) / (range * 2);
  const plotHeight = Math.max(1, height - INLINE_PAD_TOP - INLINE_PAD_BOTTOM);
  return INLINE_PAD_TOP + ratio * plotHeight;
}

export function formatHzLabel(value: number): string {
  if (value >= 1_000) {
    const k = value / 1_000;
    return `${k >= 10 ? k.toFixed(0) : k.toFixed(1)} kHz`;
  }
  return `${Math.round(value)} Hz`;
}

function frequencyTickLabel(freqHz: number): string {
  return freqHz >= 1_000 ? `${freqHz / 1_000}k` : String(freqHz);
}

export interface InlineResponseCurveProps {
  bands: TuningFilter[];
  state: TuningState;
  sampleRate: number;
  onBandChange: (index: number, patch: Partial<TuningFilter>) => void;
  /** 拖拽松手提交一次（交给上层的防抖落盘）。 */
  onCommit?: () => void;
  /** 兼容旧调用方（原「精调」弹窗入口）；主画布本身已能叠加耳机 FR。 */
  onOpenFull?: () => void;
  /** 自定义文件选择器块；`null` 表示尚未加载。 */
  FrFilePicker?: ComponentType<FilePickerModalProps> | null;
  /** 测试接缝：直接返回一段耳机 FR 文本，跳过系统文件选择。 */
  onPickFrFile?: () => string | null | Promise<string | null>;
  /** 预测 `耳机 FR + EQ`；缺省表示离线，不做合成预测。 */
  onPredictFrCurve?: (
    frText: string,
    includePreamp: boolean,
    includeShelves: boolean,
  ) => Promise<FrPredictionPoint[]>;
}

/**
 * 中央唯一的主频响画布：完整的 ±12 / ±30 dB 纵轴刻度 + 20 Hz–20 kHz 频率网格，
 * 拖拽控制点改增益、滚轮改 Q、悬停显示精确读数；顶部两个轻量胶囊开关决定
 * 曲线是否叠加总增益 / 低高音；「耳机 FR 拟合」在画布内部展开虚线导入槽，
 * 导入的耳机 FR 直接叠加在同一条画布上，不用离开主界面就能边看 FR 边拖推子。
 */
export function InlineResponseCurve({
  bands,
  state,
  sampleRate,
  onBandChange,
  onCommit,
  FrFilePicker = null,
  onPickFrFile,
  onPredictFrCurve,
}: InlineResponseCurveProps) {
  const [range, setRange] = useState<12 | 30>(12);
  const [dragIndex, setDragIndex] = useState<number | null>(null);
  const [hoverIndex, setHoverIndex] = useState<number | null>(null);
  const [viewSize, setViewSize] = useState({ w: INLINE_W, h: INLINE_H });
  const [includePreamp, setIncludePreamp] = useState(true);
  const [includeShelves, setIncludeShelves] = useState(true);
  const [frDrawerOpen, setFrDrawerOpen] = useState(false);
  const [frPoints, setFrPoints] = useState<FrPredictionPoint[]>([]);
  const [frName, setFrName] = useState("");
  const [frBusy, setFrBusy] = useState(false);
  const [frError, setFrError] = useState<string | null>(null);
  const [frNotice, setFrNotice] = useState<string | null>(null);
  const [frSummary, setFrSummary] = useState<FrFileSummary | null>(null);
  const [frDragOver, setFrDragOver] = useState(false);
  const [showRawFr, setShowRawFr] = useState(true);
  const [showEqCurve, setShowEqCurve] = useState(true);
  const [showPredicted, setShowPredicted] = useState(true);
  const [pickerOpen, setPickerOpen] = useState(false);
  const svgRef = useRef<SVGSVGElement | null>(null);
  const canvasRef = useRef<HTMLDivElement | null>(null);
  const frInputRef = useRef<HTMLInputElement | null>(null);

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
    () => computeFrequencyResponse(bands, state, sampleRate, includePreamp, includeShelves),
    [bands, state, sampleRate, includePreamp, includeShelves],
  );
  const curvePath = points
    .map(
      (point, index) =>
        `${index === 0 ? "M" : "L"}${px(point.freqHz).toFixed(2)} ${py(point.db).toFixed(2)}`,
    )
    .join(" ");

  const frLoaded = frPoints.length > 0;
  const frCurvePath = (pick: (point: FrPredictionPoint) => number) =>
    frPoints
      .map(
        (point, index) =>
          `${index === 0 ? "M" : "L"}${px(point.freqHz).toFixed(2)} ${py(pick(point)).toFixed(2)}`,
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
      const plotHeight = Math.max(1, viewH - INLINE_PAD_TOP - INLINE_PAD_BOTTOM);
      const plotY = (yRatio * viewH - INLINE_PAD_TOP) / plotHeight;
      onBandChange(dragIndex, { gainDb: clampTuningDb(range - plotY * range * 2) });
    };
    const up = () => {
      setDragIndex(null);
      onCommit?.();
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    return () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
  }, [dragIndex, onBandChange, onCommit, range, viewH]);

  /* --------------------------- 耳机 FR 导入 --------------------------- */

  const loadFrText = (text: string, name: string) => {
    const trimmed = text.trim();
    if (!trimmed) {
      setFrError("FR 文件为空，请换一个 .txt 频响文件");
      return;
    }
    if (!onPredictFrCurve) {
      setFrError("当前离线，无法预测合成曲线");
      return;
    }
    setFrBusy(true);
    setFrError(null);
    setFrNotice(null);
    const parsed = summarizeFrText(trimmed);
    setFrSummary(parsed.count > 0 ? parsed : null);
    onPredictFrCurve(trimmed, includePreamp, includeShelves)
      .then((next) => {
        if (next.length === 0) {
          setFrError("未能从该文件解析出频响点");
          return;
        }
        setFrPoints(next);
        setFrName(name);
      })
      .catch(() => setFrError("预测失败，请重新导入"))
      .finally(() => setFrBusy(false));
  };

  /** 拖进来的 / 选中的耳机 FR 文件：先读文本，再交给预测与摘要。 */
  const loadFrFile = async (file: File | null) => {
    setFrNotice(null);
    if (!file) {
      return;
    }
    if (!hasAcceptedExtension(file.name)) {
      setFrNotice(EAPO_FILE_REJECT);
      return;
    }
    try {
      const text = await file.text();
      setFrBusy(false);
      loadFrText(text, file.name);
    } catch {
      setFrNotice("读取文件失败，请重试");
    }
  };

  const readPickedFr = async (path: string) => {
    setFrBusy(true);
    setFrError(null);
    setFrNotice(null);
    try {
      const text = await readDaemonTextFile(path);
      setFrBusy(false);
      loadFrText(text, path.replace(/^.*[\\/]/, ""));
    } catch {
      setFrBusy(false);
      setFrError("读取文件失败，请重试");
    }
  };

  const pickFrFile = () => {
    if (onPickFrFile) {
      Promise.resolve(onPickFrFile())
        .then((text) => {
          if (typeof text === "string" && text.trim()) {
            loadFrText(text, "耳机 FR");
          }
        })
        .catch(() => setFrError("读取文件失败"));
      return;
    }
    if (FrFilePicker) {
      setPickerOpen(true);
      return;
    }
    frInputRef.current?.click();
  };

  const clearFr = () => {
    setFrPoints([]);
    setFrName("");
    setFrError(null);
    setFrNotice(null);
    setFrSummary(null);
  };

  /* ----------------------------- 读数浮标 ----------------------------- */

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
        <button
          type="button"
          role="switch"
          aria-checked={includePreamp}
          className="lunac-tuning__inline-curve-pill"
          data-active={includePreamp ? "true" : "false"}
          title="曲线叠加总增益（Preamp）"
          onClick={() => setIncludePreamp((on) => !on)}
        >
          包含总增益
        </button>
        <button
          type="button"
          role="switch"
          aria-checked={includeShelves}
          className="lunac-tuning__inline-curve-pill"
          data-active={includeShelves ? "true" : "false"}
          title="曲线叠加低高音搁架（Bass / Treble）"
          onClick={() => setIncludeShelves((on) => !on)}
        >
          包含低高音
        </button>
        <span className="lunac-tuning__spacer" />
        <button
          type="button"
          className="lunac-tuning__mini-button lunac-tuning__inline-curve-fr-toggle"
          aria-label="耳机 FR 拟合"
          aria-expanded={frDrawerOpen}
          data-active={frDrawerOpen ? "true" : "false"}
          data-testid="tuning-inline-fr-toggle"
          onClick={() => setFrDrawerOpen((open) => !open)}
        >
          耳机 FR 拟合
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
          {INLINE_DB_GRID[range].map((db) => (
            <g key={`db-${db}`}>
              <line
                className={
                  db === 0
                    ? "lunac-tuning__inline-curve-grid lunac-tuning__inline-curve-grid--zero"
                    : "lunac-tuning__inline-curve-grid"
                }
                x1={INLINE_PAD_LEFT}
                x2={viewW - INLINE_PAD_RIGHT}
                y1={py(db)}
                y2={py(db)}
              />
              <text
                className="lunac-tuning__inline-curve-axis"
                x={INLINE_PAD_LEFT - 6}
                y={py(db) + 3}
                textAnchor="end"
              >
                {db > 0 ? `+${db}` : db}
              </text>
            </g>
          ))}
          {INLINE_FREQ_GRID.map((freqHz) => (
            <g key={`freq-${freqHz}`}>
              <line
                className="lunac-tuning__inline-curve-grid"
                x1={px(freqHz)}
                x2={px(freqHz)}
                y1={INLINE_PAD_TOP}
                y2={viewH - INLINE_PAD_BOTTOM}
              />
              <text
                className="lunac-tuning__inline-curve-axis"
                x={px(freqHz)}
                y={viewH - 6}
                textAnchor={
                  freqHz === INLINE_FREQ_GRID[0]
                    ? "start"
                    : freqHz === INLINE_FREQ_GRID[INLINE_FREQ_GRID.length - 1]
                      ? "end"
                      : "middle"
                }
              >
                {frequencyTickLabel(freqHz)}
              </text>
            </g>
          ))}
          <path className="lunac-tuning__inline-curve-path" d={curvePath} />
          {frLoaded && showRawFr ? (
            <path
              className="lunac-tuning__inline-curve-path lunac-tuning__inline-curve-path--raw"
              data-testid="tuning-inline-fr-raw"
              d={frCurvePath((point) => point.headphoneDb)}
            />
          ) : null}
          {frLoaded && showEqCurve ? (
            <path
              className="lunac-tuning__inline-curve-path lunac-tuning__inline-curve-path--eq"
              data-testid="tuning-inline-fr-eq"
              d={frCurvePath((point) => point.eqDb)}
            />
          ) : null}
          {frLoaded && showPredicted ? (
            <path
              className="lunac-tuning__inline-curve-path lunac-tuning__inline-curve-path--predicted"
              data-testid="tuning-inline-fr-predicted"
              d={frCurvePath((point) => point.predictedDb)}
            />
          ) : null}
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
              onDoubleClick={() => {
                onBandChange(index, { gainDb: 0 });
                onCommit?.();
              }}
              onWheel={(event) => {
                const factor = event.deltaY > 0 ? 0.9 : 1.1;
                onBandChange(index, {
                  q: Math.max(0.1, Math.min(18, band.q * factor)),
                });
              }}
            />
          ))}
        </svg>
        {frDrawerOpen ? (
          <div
            className="lunac-tuning__fr-drawer"
            data-drag={frDragOver ? "true" : "false"}
            data-testid="tuning-inline-fr-drawer"
            onDragOver={(event) => {
              event.preventDefault();
              setFrDragOver(true);
            }}
            onDragLeave={() => setFrDragOver(false)}
            onDrop={(event) => {
              event.preventDefault();
              setFrDragOver(false);
              void loadFrFile(event.dataTransfer?.files?.[0] ?? null);
            }}
          >
            <input
              ref={frInputRef}
              className="lunac-tuning__file-input"
              type="file"
              aria-label="耳机 FR 文件输入"
              accept={EAPO_ACCEPT}
              onChange={(event) => {
                const file = event.target.files?.[0] ?? null;
                event.target.value = "";
                void loadFrFile(file);
              }}
            />
            {frLoaded ? (
              <>
                <div className="lunac-tuning__fr-drawer-head">
                  <span
                    className="lunac-tuning__fr-drawer-file"
                    data-testid="tuning-inline-fr-file"
                  >
                    {frName}
                  </span>
                  {frSummary ? (
                    <span className="lunac-tuning__fr-drawer-meta">
                      {`${frSummary.count} 点`}
                    </span>
                  ) : null}
                  <span className="lunac-tuning__spacer" />
                  <button
                    type="button"
                    className="lunac-tuning__mini-button"
                    aria-label="更换耳机 FR"
                    disabled={frBusy}
                    onClick={pickFrFile}
                  >
                    {frBusy ? "解析中" : "更换"}
                  </button>
                  <button
                    type="button"
                    className="lunac-tuning__mini-button"
                    aria-label="清除耳机 FR"
                    onClick={clearFr}
                  >
                    清除
                  </button>
                </div>
                <div className="lunac-tuning__fr-drawer-row">
                  <label className="lunac-tuning__check">
                    <input
                      type="checkbox"
                      aria-label="叠加原始耳机 FR"
                      checked={showRawFr}
                      onChange={(event) => setShowRawFr(event.target.checked)}
                    />
                    <span>原始 FR</span>
                  </label>
                  <label className="lunac-tuning__check">
                    <input
                      type="checkbox"
                      aria-label="叠加 EQ 曲线"
                      checked={showEqCurve}
                      onChange={(event) => setShowEqCurve(event.target.checked)}
                    />
                    <span>EQ</span>
                  </label>
                  <label className="lunac-tuning__check">
                    <input
                      type="checkbox"
                      aria-label="叠加预测合成曲线"
                      checked={showPredicted}
                      onChange={(event) => setShowPredicted(event.target.checked)}
                    />
                    <span>预测</span>
                  </label>
                </div>
              </>
            ) : (
              <div className="lunac-tuning__fr-drawer-head">
                <button
                  type="button"
                  className="lunac-tuning__mini-button"
                  aria-label="选择耳机 FR 文件"
                  disabled={frBusy}
                  onClick={pickFrFile}
                >
                  {frBusy ? "解析中" : "选择 FR 文件"}
                </button>
                <span className="lunac-tuning__fr-drawer-hint">
                  拖入 .txt / .csv / .fr 耳机频响
                </span>
              </div>
            )}
            {frError ? (
              <span className="lunac-tuning__fr-drawer-error" role="status">
                {frError}
              </span>
            ) : null}
            {frNotice ? (
              <span className="lunac-tuning__fr-drawer-error" role="status">
                {frNotice}
              </span>
            ) : null}
          </div>
        ) : null}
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
      {FrFilePicker ? (
        <FrFilePicker
          open={pickerOpen}
          title="导入耳机 FR"
          initialPath="~/Downloads"
          loadEntries={loadTuningPickerEntries}
          directoryMode={false}
          multiSelect={false}
          allowFolders={false}
          pickMode="file"
          onClose={() => setPickerOpen(false)}
          onAttach={(entries) => {
            const entry = entries[0];
            setPickerOpen(false);
            if (entry?.path) {
              void readPickedFr(entry.path);
            }
          }}
        />
      ) : null}
    </section>
  );
}
