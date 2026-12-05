/**
 * File convert window (EM-20): PDF / video / audio-extract / audio / image tabs,
 * target pills, input/output columns and progress.
 */

import { useState } from "react";

export type ConvertTab = "pdf" | "video" | "extract" | "audio" | "image";

export interface ConvertTabDef {
  id: ConvertTab;
  label: string;
  targets: string[];
}

export const CONVERT_TABS: ReadonlyArray<ConvertTabDef> = [
  { id: "pdf", label: "PDF 转换", targets: ["docx", "pptx", "xlsx", "png"] },
  { id: "video", label: "视频格式转换", targets: ["mp4", "mkv", "webm", "avi", "mov", "gif"] },
  { id: "extract", label: "视频音频提取", targets: ["mp3", "wav", "flac", "m4a", "aac", "ogg"] },
  { id: "audio", label: "音频格式转换", targets: ["mp3", "wav", "flac", "m4a", "aac", "ogg"] },
  { id: "image", label: "图片格式转换", targets: ["png", "jpg", "webp", "bmp", "tiff", "gif"] },
];

export function targetsForTab(tab: ConvertTab): string[] {
  return CONVERT_TABS.find((item) => item.id === tab)?.targets ?? [];
}

export interface ConvertPlan {
  kind?: string;
  targets?: string[];
  error?: string;
  engine?: string;
  engineFound?: boolean;
}

export interface ConvertWindowProps {
  initialTab?: ConvertTab;
  inputPath?: string;
  outputPath?: string;
  plan?: ConvertPlan | null;
  target?: string;
  progress?: number;
  status?: string;
  busy?: boolean;
  engineReady?: boolean;
  onTabChange?: (tab: ConvertTab) => void;
  onTargetChange?: (target: string) => void;
  onPickInput?: () => void;
  onPickOutput?: () => void;
  onConvert?: (input: string, target: string) => void;
  onCancel?: () => void;
  onClose?: () => void;
}

export function ConvertWindow({
  initialTab = "pdf",
  inputPath = "",
  outputPath = "",
  plan = null,
  target: initialTarget,
  progress = 0,
  status,
  busy = false,
  engineReady = true,
  onTabChange,
  onTargetChange,
  onPickInput,
  onPickOutput,
  onConvert,
  onCancel,
  onClose,
}: ConvertWindowProps) {
  const [tab, setTab] = useState<ConvertTab>(initialTab);
  const [target, setTarget] = useState(
    initialTarget ?? targetsForTab(initialTab)[0] ?? "",
  );
  const targets = targetsForTab(tab);

  const chooseTab = (next: ConvertTab) => {
    setTab(next);
    const first = targetsForTab(next)[0] ?? "";
    setTarget(first);
    onTabChange?.(next);
    onTargetChange?.(first);
  };

  const chooseTarget = (value: string) => {
    setTarget(value);
    onTargetChange?.(value);
  };

  const message = status ?? (plan?.error || (busy ? "转换中…" : "选择文件与目标格式后开始"));

  return (
    <section className="lunac-convert" aria-label="文件转换">
      <header className="lunac-convert__head">
        <span className="lunac-settings-window__title">文件转换</span>
        <span className="lunac-settings-pane__spacer" />
        <span className="lunac-settings-badge">{engineReady ? "引擎就绪" : "引擎缺失"}</span>
        {onClose ? (
          <button type="button" className="lunac-settings-window__close" aria-label="关闭文件转换" onClick={onClose}>
            ×
          </button>
        ) : null}
      </header>

      <div className="lunac-convert__body">
        <nav className="lunac-convert__tabs" aria-label="转换类型">
          {CONVERT_TABS.map((item) => (
            <button
              key={item.id}
              type="button"
              className="lunac-convert__tab"
              data-active={tab === item.id ? "true" : "false"}
              onClick={() => chooseTab(item.id)}
            >
              {item.label}
            </button>
          ))}
        </nav>

        <div className="lunac-convert__columns">
          <div className="lunac-convert__column">
            <h3>输入</h3>
            <div className="lunac-ocr__tracks" role="group" aria-label="目标格式">
              {targets.map((value) => (
                <button
                  key={value}
                  type="button"
                  className="lunac-settings-button"
                  data-active={target === value ? "true" : "false"}
                  onClick={() => chooseTarget(value)}
                >
                  {value}
                </button>
              ))}
            </div>
            <button type="button" className="lunac-convert__picker" onClick={() => onPickInput?.()}>
              {inputPath || "点击选择源文件"}
            </button>
          </div>

          <div className="lunac-convert__arrow" aria-hidden="true">
            →
          </div>

          <div className="lunac-convert__column">
            <h3>输出</h3>
            <div className="lunac-settings-inline">
              <span className="lunac-settings-badge">.{target}</span>
              <button type="button" className="lunac-settings-button" onClick={() => onPickOutput?.()}>
                选择目录
              </button>
            </div>
            <div className="lunac-convert__picker">{outputPath || "默认保存到源文件目录"}</div>
          </div>
        </div>

        <div className="lunac-convert__progress">
          <div className="lunac-convert__bar">
            <span style={{ width: `${Math.max(0, Math.min(100, progress))}%` }} />
          </div>
          <span>{Math.round(progress)}%</span>
          {busy ? (
            <button type="button" className="lunac-settings-button" onClick={() => onCancel?.()}>
              取消
            </button>
          ) : (
            <button
              type="button"
              className="lunac-settings-button"
              disabled={!inputPath || !target || !engineReady}
              onClick={() => onConvert?.(inputPath, target)}
            >
              开始转换
            </button>
          )}
        </div>

        <div className="lunac-convert__message" role="status">
          {message}
        </div>
      </div>
    </section>
  );
}
