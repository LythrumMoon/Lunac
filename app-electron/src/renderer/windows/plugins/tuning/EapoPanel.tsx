import { useMemo, useRef, useState } from "react";
import { summarizeEapoText, type EapoSummary } from "../../../api/tuningClient";
import { type TuningApi } from "./types";

export interface EapoPanelProps {
  mode: "import" | "export";
  api: TuningApi | null;
  busy: boolean;
  error: string | null;
  draft: string;
  result: string;
  onDraftChange: (value: string) => void;
  onApply: () => void;
  onCopied: () => void;
  onClose: () => void;
}

/** 文件选择器接受的扩展名：Equalizer APO / AutoEQ / REW 导出的都是纯文本。 */
export const EAPO_ACCEPT = ".txt,.csv,.fr,text/plain";

export const EAPO_FILE_REJECT = "只支持 .txt / .csv / .fr 文本文件";
export const EAPO_FILE_EMPTY = "文件是空的，换一个 EAPO 配置文件";

export function hasAcceptedExtension(name: string): boolean {
  return /\.(txt|csv|fr)$/i.test(name.trim());
}

/** EAPO 文件 / 导出文本的结构化摘要：总增益 + 频段数 + 每条 Filter 的预览表。 */
export function EapoSummaryTable({ summary }: { summary: EapoSummary }) {
  const count = summary.filters.length;
  return (
    <div className="lunac-tuning__eapo-summary" data-testid="tuning-eapo-summary">
      <div className="lunac-tuning__eapo-summary-head">
        <span>{`前置增益 ${signed(summary.preampDb, 1, " dB")}`}</span>
        <span>{`频段 ${count}`}</span>
      </div>
      {count === 0 ? (
        <span className="lunac-tuning__effect-hint">还没有解析到 Filter 行</span>
      ) : (
        <div className="lunac-tuning__eapo-table" role="table" aria-label="EAPO 频段预览">
          <div className="lunac-tuning__eapo-row lunac-tuning__eapo-row--head" role="row">
            <span role="columnheader">#</span>
            <span role="columnheader">类型</span>
            <span role="columnheader">频点</span>
            <span role="columnheader">增益</span>
            <span role="columnheader">Q</span>
          </div>
          {summary.filters.map((filter, index) => (
            <div
              className="lunac-tuning__eapo-row"
              role="row"
              key={`${index}:${filter.kind}:${filter.freqHz ?? ""}`}
              data-on={filter.on ? "true" : "false"}
            >
              <span role="cell">{index + 1}</span>
              <span role="cell">{filter.kind || "—"}</span>
              <span role="cell">
                {filter.freqHz === null ? "—" : `${filter.freqHz} Hz`}
              </span>
              <span role="cell">{signed(filter.gainDb, 1, " dB")}</span>
              <span role="cell">{filter.q === null ? "—" : filter.q.toFixed(2)}</span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

export function signed(value: number | null, digits = 1, unit = ""): string {
  if (value === null || !Number.isFinite(value)) {
    return "—";
  }
  const fixed = value.toFixed(digits);
  return `${value > 0 ? "+" : ""}${fixed}${unit}`;
}

export function EapoPanel({
  mode,
  api,
  busy,
  error,
  draft,
  result,
  onDraftChange,
  onApply,
  onCopied,
  onClose,
}: EapoPanelProps) {
  const [copyState, setCopyState] = useState<"idle" | "copied" | "failed">("idle");
  const [saveState, setSaveState] = useState<"idle" | "saved" | "failed">("idle");
  const [localError, setLocalError] = useState<string | null>(null);
  const [fileName, setFileName] = useState("");
  const [dragOver, setDragOver] = useState(false);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const canImport = mode === "import" && Boolean(api?.importEapo) && !busy;
  const canExport = mode === "export" && Boolean(api?.exportEapo);
  const summary = useMemo<EapoSummary>(
    () => summarizeEapoText(mode === "export" ? result : draft),
    [mode, result, draft],
  );

  const loadFile = (file: File | null | undefined) => {
    setLocalError(null);
    if (!file) {
      return;
    }
    if (!hasAcceptedExtension(file.name)) {
      setLocalError(EAPO_FILE_REJECT);
      return;
    }
    const reader = new FileReader();
    reader.onload = () => {
      const text = typeof reader.result === "string" ? reader.result : "";
      if (!text.trim()) {
        setLocalError(EAPO_FILE_EMPTY);
        return;
      }
      setFileName(file.name);
      onDraftChange(text);
    };
    reader.onerror = () => setLocalError(EAPO_FILE_REJECT);
    reader.readAsText(file);
  };

  const saveText = () => {
    try {
      const blob = new Blob([result], { type: "text/plain;charset=utf-8" });
      const url = URL.createObjectURL(blob);
      const anchor = document.createElement("a");
      anchor.href = url;
      anchor.download = "eapo-tuning.txt";
      document.body.appendChild(anchor);
      anchor.click();
      anchor.remove();
      URL.revokeObjectURL(url);
      setSaveState("saved");
    } catch {
      setSaveState("failed");
    }
  };

  const copyText = () => {
    const clipboard = typeof navigator === "undefined" ? undefined : navigator.clipboard;
    if (!clipboard || typeof clipboard.writeText !== "function") {
      setCopyState("failed");
      return;
    }
    clipboard
      .writeText(result)
      .then(() => {
        setCopyState("copied");
        onCopied();
      })
      .catch(() => setCopyState("failed"));
  };

  const shownError = localError ?? error;

  return (
    <div className="lunac-tuning__overlay" role="dialog" aria-modal="true" aria-label="EAPO 导入导出">
      <section className="lunac-tuning__eapo-panel">
        <header className="lunac-tuning__panel-head">
          <div>
            <span className="lunac-tuning__kicker">EQUALIZER APO</span>
            <strong>{mode === "import" ? "导入 EAPO" : "导出 EAPO"}</strong>
          </div>
          <span className="lunac-tuning__spacer" />
          <button
            type="button"
            className="lunac-tuning__icon-button"
            aria-label="关闭 EAPO 面板"
            onClick={onClose}
          >
            <svg viewBox="0 0 24 24" aria-hidden="true">
              <path d="M6 6l12 12M18 6L6 18" />
            </svg>
          </button>
        </header>

        {mode === "import" ? (
          <>
            <div
              className="lunac-tuning__dropzone"
              data-drag={dragOver ? "true" : "false"}
              onDragOver={(event) => {
                event.preventDefault();
                setDragOver(true);
              }}
              onDragLeave={() => setDragOver(false)}
              onDrop={(event) => {
                event.preventDefault();
                setDragOver(false);
                loadFile(event.dataTransfer?.files?.[0]);
              }}
            >
              <input
                ref={fileInputRef}
                className="lunac-tuning__file-input"
                type="file"
                aria-label="选择 EAPO 文件"
                accept={EAPO_ACCEPT}
                onChange={(event) => {
                  loadFile(event.target.files?.[0]);
                  // 同一个文件连续选两次也要触发一次 onChange。
                  event.target.value = "";
                }}
              />
              <button
                type="button"
                className="lunac-tuning__glass-button"
                aria-label="选择 EAPO 文件"
                disabled={!canImport}
                onClick={() => fileInputRef.current?.click()}
              >
                选择文件
              </button>
              <span className="lunac-tuning__dropzone-hint">
                {fileName ? `已选：${fileName}` : "把 .txt / .csv / .fr 拖到这里，或点击选择"}
              </span>
            </div>

            <EapoSummaryTable summary={summary} />

            <details className="lunac-tuning__eapo-raw">
              <summary>查看原始文本</summary>
              <textarea
                className="lunac-tuning__eapo-text"
                aria-label="EAPO 文本"
                spellCheck={false}
                placeholder={"Preamp: -6.0 dB\nFilter: ON PK Fc 105 Hz Gain 3.0 dB Q 0.70"}
                value={draft}
                onChange={(event) => onDraftChange(event.target.value)}
              />
            </details>

            <div className="lunac-tuning__eapo-actions">
              <span className="lunac-tuning__effect-hint">
                {canImport ? "支持 Equalizer APO 与 AutoEQ 导出的文本文件" : "当前引擎未连接，导入不可用"}
              </span>
              <span className="lunac-tuning__spacer" />
              <button
                type="button"
                className="lunac-tuning__mini-button"
                aria-label="关闭"
                onClick={onClose}
              >
                关闭
              </button>
              <button
                type="button"
                className="lunac-tuning__glass-button lunac-tuning__glass-button--accent"
                aria-label="应用导入"
                data-testid="tuning-eapo-apply"
                disabled={!canImport || !draft.trim()}
                onClick={onApply}
              >
                {busy ? "解析中" : "应用导入"}
              </button>
            </div>
          </>
        ) : (
          <>
            <EapoSummaryTable summary={summary} />

            <details className="lunac-tuning__eapo-raw">
              <summary>查看原始文本</summary>
              <textarea
                className="lunac-tuning__eapo-text"
                aria-label="EAPO 导出文本"
                spellCheck={false}
                readOnly
                value={result}
              />
            </details>

            <div className="lunac-tuning__eapo-actions">
              <span className="lunac-tuning__effect-hint">
                {saveState === "saved"
                  ? "已保存为 eapo-tuning.txt"
                  : saveState === "failed"
                    ? "保存失败，请复制文本手动保存"
                    : copyState === "copied"
                      ? "已复制到剪贴板"
                      : copyState === "failed"
                        ? "剪贴板不可用，可先保存成文件"
                        : canExport
                          ? "可直接保存标准 .txt 粘贴进 Equalizer APO 配置"
                          : "当前引擎未连接，导出不可用"}
              </span>
              <span className="lunac-tuning__spacer" />
              <button
                type="button"
                className="lunac-tuning__mini-button"
                aria-label="关闭"
                onClick={onClose}
              >
                关闭
              </button>
              <button
                type="button"
                className="lunac-tuning__mini-button"
                aria-label="复制文本"
                data-testid="tuning-eapo-copy"
                disabled={!result}
                onClick={copyText}
              >
                {copyState === "copied" ? "已复制" : "复制文本"}
              </button>
              <button
                type="button"
                className="lunac-tuning__glass-button lunac-tuning__glass-button--accent"
                aria-label="保存 EAPO 文件"
                data-testid="tuning-eapo-download"
                disabled={!result}
                onClick={saveText}
              >
                {saveState === "saved" ? "已保存" : "保存为 .txt"}
              </button>
            </div>
          </>
        )}

        {shownError ? (
          <span className="lunac-tuning__eapo-error" data-testid="tuning-eapo-error">
            {shownError}
          </span>
        ) : null}
      </section>
    </div>
  );
}
