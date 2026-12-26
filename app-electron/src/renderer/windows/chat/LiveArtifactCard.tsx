/**
 * Interactive Live Artifact Sandbox Card: renders fenced `html` or `svg`
 * blocks inside a strictly sandboxed `<iframe sandbox="allow-scripts">` with
 * Preview/Source toggle, Copy, Expand height, and 1-click Pop-out into a
 * standalone detached preview window.
 *
 * Strictly linear SVG icons, zero Emoji.
 */

import { useMemo, useState } from "react";

export interface LiveArtifactCardProps {
  language: string;
  code: string;
}

export function isLiveArtifactBlock(language: string, code: string): boolean {
  const lang = (language ?? "").trim().toLowerCase();
  const body = (code ?? "").trim();
  if (body.length < 32) {
    return false;
  }
  if (lang === "svg") {
    return /<svg[\s>]/i.test(body);
  }
  if (lang === "html" || lang === "htm") {
    return /<[a-z][\s\S]*>/i.test(body);
  }
  return false;
}

export function buildArtifactSrcDoc(language: string, code: string): string {
  const lang = (language ?? "").trim().toLowerCase();
  const trimmed = code.trim();
  if (lang === "svg") {
    return `<!doctype html><html><head><meta charset="utf-8"><style>
      html,body{margin:0;padding:12px;background:#14161a;color:#e8eaee;display:flex;align-items:center;justify-content:center;min-height:100vh;box-sizing:border-box;font-family:system-ui,-apple-system,sans-serif;}
      svg{max-width:100%;height:auto;}
    </style></head><body>${trimmed}</body></html>`;
  }
  if (/<!doctype\s+html|<html[\s>]/i.test(trimmed)) {
    return trimmed;
  }
  return `<!doctype html><html><head><meta charset="utf-8"><style>
    html,body{margin:0;padding:14px;background:#14161a;color:#e8eaee;font-family:system-ui,-apple-system,sans-serif;line-height:1.5;box-sizing:border-box;}
    button,input,select{font:inherit;}
  </style></head><body>${trimmed}</body></html>`;
}

export function LiveArtifactCard({ language, code }: LiveArtifactCardProps) {
  const [mode, setMode] = useState<"preview" | "source">("preview");
  const [expanded, setExpanded] = useState(false);
  const [copied, setCopied] = useState(false);

  const normalizedLang = (language ?? "").trim().toLowerCase();
  const label = normalizedLang === "svg" ? "矢量预览 · SVG" : "交互预览 · HTML";
  const srcDoc = useMemo(() => buildArtifactSrcDoc(normalizedLang, code), [normalizedLang, code]);

  const copySource = async () => {
    try {
      await navigator.clipboard?.writeText?.(code);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    } catch {
      // Clipboard may be unavailable in headless tests.
    }
  };

  const popOut = () => {
    const dataUrl = `data:text/html;charset=utf-8,${encodeURIComponent(srcDoc)}`;
    void window.lunac?.detachPreviewTab?.({
      kind: "url",
      title: label,
      url: dataUrl,
    });
  };

  return (
    <div className="lunac-artifact" data-testid="live-artifact-card" data-mode={mode}>
      <div className="lunac-artifact__bar">
        <span className="lunac-artifact__title">
          <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            <rect x="3" y="4" width="18" height="16" rx="2" />
            <path d="M9 10l-2 2l2 2" />
            <path d="M15 10l2 2l-2 2" />
          </svg>
          <span>{label}</span>
        </span>
        <span className="lunac-artifact__spacer" />
        <div className="lunac-artifact__actions">
          <button
            type="button"
            className="lunac-artifact__btn"
            data-active={mode === "preview" ? "true" : "false"}
            onClick={() => setMode("preview")}
          >
            预览
          </button>
          <button
            type="button"
            className="lunac-artifact__btn"
            data-active={mode === "source" ? "true" : "false"}
            onClick={() => setMode("source")}
          >
            源码
          </button>
          <button
            type="button"
            className="lunac-artifact__btn"
            onClick={() => setExpanded((current) => !current)}
          >
            {expanded ? "收窄" : "展开"}
          </button>
          <button
            type="button"
            className="lunac-artifact__btn"
            onClick={() => void copySource()}
          >
            {copied ? "已复制" : "复制"}
          </button>
          {window.lunac?.detachPreviewTab ? (
            <button
              type="button"
              className="lunac-artifact__btn"
              title="拖出为独立悬浮预览窗口"
              onClick={popOut}
            >
              独立窗
            </button>
          ) : null}
        </div>
      </div>

      {mode === "preview" ? (
        <iframe
          className="lunac-artifact__frame"
          data-expanded={expanded ? "true" : "false"}
          title={label}
          sandbox="allow-scripts"
          srcDoc={srcDoc}
        />
      ) : (
        <pre className="lunac-md__pre lunac-artifact__code" data-language={language}>
          <code>{code}</code>
        </pre>
      )}
    </div>
  );
}
