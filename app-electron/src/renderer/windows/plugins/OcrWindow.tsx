/**
 * Dual-track OCR window (EM-20): local WinRT / cloud AI Vision, image preview,
 * track segmented control, engine receipt and copy result.
 */

import { useState } from "react";

export type OcrTrack = "winrt" | "vision";

export interface OcrResult {
  text?: string;
  lines?: string[];
  engine?: string;
  elapsedMs?: number;
  error?: string;
}

export const OCR_TRACK_LABEL: Record<OcrTrack, string> = {
  winrt: "本地极速 (WinRT)",
  vision: "高精度云端 (AI Vision)",
};

export function ocrEngineLabel(engine: string | undefined): string {
  switch ((engine ?? "").trim().toLowerCase()) {
    case "winrt":
      return "WinRT";
    case "vision":
    case "cloud":
      return "AI Vision";
    default:
      return (engine ?? "").trim();
  }
}

export function formatOcrElapsed(ms: number | undefined): string {
  if (!ms || ms <= 0) {
    return "";
  }
  return ms < 1000 ? `${ms}ms` : `${(ms / 1000).toFixed(1)}s`;
}

export function ocrReceipt(track: OcrTrack, result: OcrResult): string {
  const engine = ocrEngineLabel(result.engine) || ocrEngineLabel(track);
  const elapsed = formatOcrElapsed(result.elapsedMs);
  return elapsed ? `${engine} · ${elapsed}` : engine;
}

export interface OcrWindowProps {
  imagePath?: string;
  result?: OcrResult;
  track?: OcrTrack;
  status?: string;
  busy?: boolean;
  onTrackChange?: (track: OcrTrack) => void;
  onPickFile?: () => void;
  onScreenshot?: () => void;
  onClipboard?: () => void;
  onRecognize?: () => void;
  onCopy?: (text: string) => void;
  onClose?: () => void;
  /** Bug 10: inside the toolbox the shared WindowHeader owns the title bar. */
  showHead?: boolean;
}

export function OcrWindow({
  imagePath = "",
  result = {},
  track: initialTrack = "winrt",
  status = "本地极速 (WinRT) · 零下载 · 中/英/日/韩/俄",
  busy = false,
  onTrackChange,
  onPickFile,
  onScreenshot,
  onClipboard,
  onRecognize,
  onCopy,
  onClose,
  showHead = true,
}: OcrWindowProps) {
  const [track, setTrack] = useState<OcrTrack>(initialTrack);
  const text = result.text ?? result.lines?.join("\n") ?? "";
  const receipt = result.error ? `失败: ${result.error}` : ocrReceipt(track, result);

  const chooseTrack = (next: OcrTrack) => {
    setTrack(next);
    onTrackChange?.(next);
  };

  return (
    <section className="lunac-ocr" aria-label="OCR 识别">
      {showHead ? (
        <header className="lunac-ocr__head">
          <span className="lunac-settings-window__title">OCR 识别</span>
          <span className="lunac-settings-pane__spacer" />
          {onClose ? (
            <button type="button" className="lunac-settings-window__close" aria-label="关闭 OCR" onClick={onClose}>
              ×
            </button>
          ) : null}
        </header>
      ) : null}
      <div className="lunac-ocr__body">
        <div className="lunac-ocr__left">
          <div className="lunac-ocr__preview">
            {imagePath ? (
              <img src={imagePath.startsWith("file:") ? imagePath : `file:///${imagePath.replace(/\\/g, "/")}`} alt="待识别图片" />
            ) : (
              <span>暂无图片</span>
            )}
          </div>
          <div className="lunac-ocr__actions">
            <button type="button" className="lunac-settings-button" onClick={() => onScreenshot?.()}>
              截屏识别
            </button>
            <button type="button" className="lunac-settings-button" onClick={() => onClipboard?.()}>
              识别剪贴板
            </button>
            <button type="button" className="lunac-settings-button" onClick={() => onPickFile?.()}>
              选择文件
            </button>
            <button
              type="button"
              className="lunac-settings-button"
              disabled={!imagePath || busy}
              onClick={() => onRecognize?.()}
            >
              {busy ? "识别中…" : "开始识别"}
            </button>
          </div>
        </div>

        <div className="lunac-ocr__right">
          <div className="lunac-ocr__tracks" role="group" aria-label="识别轨道">
            {(["winrt", "vision"] as OcrTrack[]).map((item) => (
              <button
                key={item}
                type="button"
                className="lunac-settings-button"
                data-active={track === item ? "true" : "false"}
                aria-pressed={track === item}
                onClick={() => chooseTrack(item)}
              >
                {OCR_TRACK_LABEL[item]}
              </button>
            ))}
          </div>
          <div className="lunac-ocr__status" role="status">
            {receipt}
          </div>
          <div className="lunac-ocr__result-head">
            <span>{status}</span>
            <span className="lunac-settings-pane__spacer" />
            <button
              type="button"
              className="lunac-settings-button"
              disabled={!text}
              onClick={() => onCopy?.(text)}
            >
              复制结果
            </button>
          </div>
          <textarea
            className="lunac-ocr__text"
            aria-label="识别结果"
            readOnly
            placeholder="识别结果显示在这里…"
            value={text}
          />
        </div>
      </div>
    </section>
  );
}
