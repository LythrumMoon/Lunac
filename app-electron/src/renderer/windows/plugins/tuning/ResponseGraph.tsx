import { type ComponentType, useEffect, useMemo, useRef, useState } from "react";
import { readDaemonTextFile, summarizeFrText, type FrFileSummary } from "../../../api/tuningClient";
import { type FilePickerModalProps } from "../../chat/FilePickerModal";
import { EAPO_ACCEPT, EAPO_FILE_REJECT, hasAcceptedExtension } from "./EapoPanel";
import { loadTuningPickerEntries } from "./adapter";
import { GRAPH_HEIGHT, GRAPH_LEFT, GRAPH_PLOT_HEIGHT, GRAPH_PLOT_WIDTH, GRAPH_TOP, GRAPH_WIDTH, computeFrequencyResponse, graphPath, graphX, graphY } from "./graphMath";
import { MAX_FREQ, MIN_FREQ, clampFrequency, clampTuningDb, signedDb } from "./model";
import { type FrPredictionPoint, type TuningFilter, type TuningProbe, type TuningResponse, type TuningState } from "./types";

/* ------------------------------------------------------------------------- */
/* Frequency response panel                                                  */
/* ------------------------------------------------------------------------- */

export interface FrequencyResponsePanelProps {
  bands: TuningFilter[];
  state: TuningState;
  probe: TuningProbe | null;
  backend: TuningResponse | null;
  onBandChange: (index: number, patch: Partial<TuningFilter>) => void;
  onCommit: () => void;
  onClose: () => void;
  /** Custom picker chunk; `null` until loaded. */
  FrFilePicker?: ComponentType<FilePickerModalProps> | null;
  /** Test seam: replaces picker + daemon read with a canned FR text. */
  onPickFrFile?: () => string | null | Promise<string | null>;
  /** Predict `headphone FR + EQ`; absent means that route is offline. */
  onPredictFrCurve?: (
    frText: string,
    includePreamp: boolean,
    includeShelves: boolean,
  ) => Promise<FrPredictionPoint[]>;
}

export function ResponseGraph({
  bands,
  state,
  probe,
  backend,
  onBandChange,
  onCommit,
  onClose,
  FrFilePicker,
  onPickFrFile,
  onPredictFrCurve,
}: FrequencyResponsePanelProps) {
  const [includePreamp, setIncludePreamp] = useState(true);
  const [includeShelves, setIncludeShelves] = useState(true);
  const [dragIndex, setDragIndex] = useState<number | null>(null);
  const [frPoints, setFrPoints] = useState<FrPredictionPoint[]>([]);
  const [frName, setFrName] = useState("");
  const [frBusy, setFrBusy] = useState(false);
  const [frError, setFrError] = useState<string | null>(null);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [showRawFr, setShowRawFr] = useState(true);
  const [showEqCurve, setShowEqCurve] = useState(true);
  const [showPredicted, setShowPredicted] = useState(true);
  const [frSummary, setFrSummary] = useState<FrFileSummary | null>(null);
  const [frDragOver, setFrDragOver] = useState(false);
  const [frNotice, setFrNotice] = useState<string | null>(null);
  const [range, setRange] = useState<12 | 30>(12);
  const frInputRef = useRef<HTMLInputElement | null>(null);
  const svgRef = useRef<SVGSVGElement | null>(null);

  const sampleRate = backend?.sampleRate ?? probe?.sampleRate ?? 48_000;
  const channels = backend?.channels ?? probe?.channels ?? 2;
  const localPoints = useMemo(
    () =>
      computeFrequencyResponse(
        bands,
        state,
        sampleRate,
        includePreamp,
        includeShelves,
      ),
    [bands, state, sampleRate, includePreamp, includeShelves],
  );
  const points = useMemo(() => {
    if (dragIndex === null && includePreamp && includeShelves && backend?.points.length) {
      return backend.points;
    }
    return localPoints;
  }, [backend, dragIndex, includePreamp, includeShelves, localPoints]);
  const peak = points.reduce((value, point) => Math.max(value, point.db), -Infinity);

  useEffect(() => {
    if (dragIndex === null) {
      return;
    }
    const move = (event: PointerEvent) => {
      const rect = svgRef.current?.getBoundingClientRect();
      const width = rect && rect.width > 0 ? rect.width : GRAPH_WIDTH;
      const height = rect && rect.height > 0 ? rect.height : GRAPH_HEIGHT;
      const clientX = Number.isFinite(event.clientX)
        ? event.clientX
        : (rect?.left ?? 0) + width / 2;
      const clientY = Number.isFinite(event.clientY)
        ? event.clientY
        : (rect?.top ?? 0) + height / 2;
      const x = ((clientX - (rect?.left ?? 0)) / width) * GRAPH_WIDTH;
      const y = ((clientY - (rect?.top ?? 0)) / height) * GRAPH_HEIGHT;
      const xRatio = Math.max(0, Math.min(1, (x - GRAPH_LEFT) / GRAPH_PLOT_WIDTH));
      const yRatio = Math.max(0, Math.min(1, (y - GRAPH_TOP) / GRAPH_PLOT_HEIGHT));
      const freqHz = MIN_FREQ * Math.pow(MAX_FREQ / MIN_FREQ, xRatio);
      const gainDb = range - yRatio * range * 2;
      onBandChange(dragIndex, {
        freqHz: clampFrequency(Math.round(freqHz)),
        gainDb: clampTuningDb(Math.round(gainDb * 10) / 10),
      });
    };
    const up = () => {
      setDragIndex(null);
      onCommit();
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    return () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
  }, [dragIndex, onBandChange, onCommit, range]);

  const verticalGrid = [20, 50, 100, 200, 500, 1_000, 2_000, 5_000, 10_000, 20_000];
  const horizontalGrid =
    range === 12 ? [-12, -6, 0, 6, 12] : [-30, -20, -10, 0, 10, 20, 30];

  const rawFrCurve = useMemo(
    () => frPoints.map((point) => ({ freqHz: point.freqHz, db: point.headphoneDb })),
    [frPoints],
  );
  const eqCurve = useMemo(
    () => frPoints.map((point) => ({ freqHz: point.freqHz, db: point.eqDb })),
    [frPoints],
  );
  const predictedCurve = useMemo(
    () => frPoints.map((point) => ({ freqHz: point.freqHz, db: point.predictedDb })),
    [frPoints],
  );
  const frLoaded = frPoints.length > 0;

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
    // 走浏览器自己的文件选择器：WebView2 里原生打开对话框只在 ≤ 2 层手势内
    // 才可靠，所以次级 fallback 才轮到 daemon 目录列表。
    frInputRef.current?.click();
  };

  return (
    <div className="lunac-tuning__overlay" role="dialog" aria-modal="true" aria-label="频响曲线">
      <section className="lunac-tuning__graph-panel">
        <header className="lunac-tuning__panel-head">
          <div>
            <span className="lunac-tuning__kicker">FREQUENCY RESPONSE</span>
            <strong>频响曲线</strong>
          </div>
          <span className="lunac-tuning__spacer" />
          <span className="lunac-tuning__peak" data-testid="tuning-peak-readout">
            {signedDb(Number.isFinite(peak) ? peak : 0)}
          </span>
          <button
            type="button"
            className="lunac-tuning__icon-button"
            aria-label="关闭频响曲线"
            onClick={onClose}
          >
            <svg viewBox="0 0 24 24" aria-hidden="true">
              <path d="M6 6l12 12M18 6L6 18" />
            </svg>
          </button>
        </header>

        <div className="lunac-tuning__graph-tools">
          <input
            ref={frInputRef}
            className="lunac-tuning__file-input"
            type="file"
            aria-label="选择耳机 FR 文件"
            accept={EAPO_ACCEPT}
            onChange={(event) => {
              const file = event.target.files?.[0] ?? null;
              event.target.value = "";
              void loadFrFile(file);
            }}
          />
          <div
            className="lunac-tuning__graph-range"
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
          {frSummary ? (
            <span className="lunac-tuning__effect-hint" data-testid="tuning-fr-summary">
              {`${frSummary.count} 点 · ${Math.round(frSummary.minFreqHz ?? 0)} - ${Math.round(
                frSummary.maxFreqHz ?? 0,
              )} Hz`}
            </span>
          ) : null}
          {frLoaded ? (
            <button
              type="button"
              className="lunac-tuning__mini-button"
              aria-label="清除 FR"
              onClick={() => {
                setFrPoints([]);
                setFrName("");
                setFrError(null);
                setFrNotice(null);
                setFrSummary(null);
              }}
            >
              清除 FR
            </button>
          ) : null}
          {frLoaded ? (
            <>
              <label className="lunac-tuning__check">
                <input
                  type="checkbox"
                  aria-label="原始耳机 FR"
                  checked={showRawFr}
                  onChange={(event) => setShowRawFr(event.target.checked)}
                />
                <span>原始耳机 FR</span>
              </label>
              <label className="lunac-tuning__check">
                <input
                  type="checkbox"
                  aria-label="EQ 曲线"
                  checked={showEqCurve}
                  onChange={(event) => setShowEqCurve(event.target.checked)}
                />
                <span>EQ 曲线</span>
              </label>
              <label className="lunac-tuning__check">
                <input
                  type="checkbox"
                  aria-label="预测合成曲线"
                  checked={showPredicted}
                  onChange={(event) => setShowPredicted(event.target.checked)}
                />
                <span>预测合成曲线</span>
              </label>
              <span className="lunac-tuning__graph-source" data-testid="tuning-fr-source">
                {frName}
              </span>
            </>
          ) : null}
          {frError ? (
            <span className="lunac-tuning__graph-error" role="status">
              {frError}
            </span>
          ) : null}
          {frNotice ? (
            <span className="lunac-tuning__graph-error" role="status">
              {frNotice}
            </span>
          ) : null}
        </div>

        <div
          className="lunac-tuning__dropzone lunac-tuning__dropzone--bar"
          data-drag={frDragOver ? "true" : "false"}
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
          <button
            type="button"
            className="lunac-tuning__mini-button"
            aria-label="导入耳机 FR"
            disabled={frBusy}
            onClick={pickFrFile}
          >
            {frBusy ? "解析中" : "导入耳机 FR"}
          </button>
          <span className="lunac-tuning__dropzone-hint">
            {frSummary
              ? `${frSummary.count} 个频响点，可直接拖入替换`
              : "拖入耳机 FR 文件（.txt / .csv / .fr）"}
          </span>
        </div>

        <div className="lunac-tuning__graph-body">
          <svg
            ref={svgRef}
            className="lunac-tuning__graph"
            viewBox={`0 0 ${GRAPH_WIDTH} ${GRAPH_HEIGHT}`}
            role="img"
            aria-label="交互式频率响应曲线"
            data-testid="tuning-response-graph"
          >
            <defs>
              {/* SVG id 刻意不带 `lunac-` 前缀（同 MusicWindow 的约定）：它们不是
                  CSS 类名，静态检查会把它当成「写了类名却没写样式」的钩子。 */}
              <linearGradient id="tuning-curve-grad" x1="0%" y1="0%" x2="100%" y2="0%">
                <stop offset="0%" stopColor="var(--lunac-tuning-slate)" />
                <stop offset="55%" stopColor="var(--lunac-tuning-silver)" />
                <stop offset="100%" stopColor="var(--lunac-tuning-slate-light)" />
              </linearGradient>
              <filter id="tuning-curve-glow" x="-20%" y="-40%" width="140%" height="180%">
                <feGaussianBlur stdDeviation="3" result="blur" />
                <feMerge>
                  <feMergeNode in="blur" />
                  <feMergeNode in="SourceGraphic" />
                </feMerge>
              </filter>
            </defs>

            <rect
              x={GRAPH_LEFT}
              y={GRAPH_TOP}
              width={GRAPH_PLOT_WIDTH}
              height={GRAPH_PLOT_HEIGHT}
              className="lunac-tuning__graph-bg"
            />

            {verticalGrid.map((freq) => (
              <line
                key={`v-${freq}`}
                x1={graphX(freq)}
                x2={graphX(freq)}
                y1={GRAPH_TOP}
                y2={GRAPH_TOP + GRAPH_PLOT_HEIGHT}
                className="lunac-tuning__graph-grid"
              />
            ))}
            {horizontalGrid.map((db) => (
              <g key={`h-${db}`}>
                <line
                  x1={GRAPH_LEFT}
                  x2={GRAPH_LEFT + GRAPH_PLOT_WIDTH}
                  y1={graphY(db, range)}
                  y2={graphY(db, range)}
                  className={
                    db === 0
                      ? "lunac-tuning__graph-grid lunac-tuning__graph-grid--zero"
                      : "lunac-tuning__graph-grid"
                  }
                />
                <text
                  x={GRAPH_LEFT - 8}
                  y={graphY(db, range) + 3}
                  className="lunac-tuning__graph-axis"
                  textAnchor="end"
                >
                  {db > 0 ? `+${db}` : db}
                </text>
              </g>
            ))}
            {verticalGrid.map((freq) => (
              <text
                key={`label-${freq}`}
                x={graphX(freq)}
                y={GRAPH_TOP + GRAPH_PLOT_HEIGHT + 18}
                className="lunac-tuning__graph-axis"
                textAnchor="middle"
              >
                {freq >= 1_000 ? `${freq / 1_000}k` : freq}
              </text>
            ))}

            <path
              d={graphPath(points, range)}
              className="lunac-tuning__graph-curve"
              filter="url(#tuning-curve-glow)"
            />

            {frLoaded && showRawFr ? (
              <path
                d={graphPath(rawFrCurve, range)}
                className="lunac-tuning__graph-curve lunac-tuning__graph-curve--raw"
                data-testid="tuning-curve-raw-fr"
              />
            ) : null}
            {frLoaded && showEqCurve ? (
              <path
                d={graphPath(eqCurve, range)}
                className="lunac-tuning__graph-curve lunac-tuning__graph-curve--eq"
                data-testid="tuning-curve-eq"
              />
            ) : null}
            {frLoaded && showPredicted ? (
              <path
                d={graphPath(predictedCurve, range)}
                className="lunac-tuning__graph-curve lunac-tuning__graph-curve--predicted"
                data-testid="tuning-curve-predicted"
              />
            ) : null}

            {bands.map((filter, index) => (
              <g key={filter.id}>
                <circle
                  cx={graphX(filter.freqHz)}
                  cy={graphY(filter.gainDb, range)}
                  r={7}
                  className="lunac-tuning__graph-dot"
                  data-testid={`tuning-graph-dot-${index}`}
                  onPointerDown={(event) => {
                    event.preventDefault();
                    setDragIndex(index);
                  }}
                />
                <circle
                  cx={graphX(filter.freqHz)}
                  cy={graphY(filter.gainDb, range)}
                  r={2.4}
                  className="lunac-tuning__graph-dot-core"
                  aria-hidden="true"
                />
              </g>
            ))}
          </svg>

          <footer className="lunac-tuning__graph-foot">
            <span>{`${(sampleRate / 1_000).toFixed(1)} kHz · ${channels} ch`}</span>
            <span className="lunac-tuning__spacer" />
            <label className="lunac-tuning__check">
              <input
                type="checkbox"
                checked={includePreamp}
                onChange={(event) => setIncludePreamp(event.target.checked)}
              />
              <span>包含总增益</span>
            </label>
            <label className="lunac-tuning__check">
              <input
                type="checkbox"
                checked={includeShelves}
                onChange={(event) => setIncludeShelves(event.target.checked)}
              />
              <span>包含低高音</span>
            </label>
          </footer>
        </div>
      </section>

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
    </div>
  );
}
