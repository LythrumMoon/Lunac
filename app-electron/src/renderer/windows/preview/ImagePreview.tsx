/**
 * Native image viewer for the Preview Workspace.
 *
 * Monaco renders text: handing it a `.png` or a ShareX screenshot `.bmp` only
 * produces binary gibberish. Every image path therefore gets this viewer
 * instead. Bytes come from `window.lunac.readFilePreview`, which already
 * repairs headerless Win32 DIB dumps (Bug 8) and returns a `data:` URL for
 * `kind === "image"`; `file:///` is only the fallback when the preload bridge
 * is missing (plain browser tab in dev).
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { daemonPostJson } from "../../api/daemonBridge";

/** Extensions the native viewer claims; everything else keeps Monaco. */
const IMAGE_EXTENSIONS = [
  ".bmp",
  ".dib",
  ".png",
  ".jpg",
  ".jpeg",
  ".jpe",
  ".jfif",
  ".gif",
  ".webp",
  ".avif",
  ".svg",
  ".ico",
] as const;

/** Zoom stops: the buttons step through them, 适应 / 100% jump directly. */
export const IMAGE_ZOOM_MIN = 0.05;
export const IMAGE_ZOOM_MAX = 16;
export const IMAGE_ZOOM_STEP = 1.25;

/**
 * `true` when the path points at a raster/vector image the viewer can draw.
 * The query string and fragment are stripped so `shot.bmp?v=2` still matches.
 */
export function isPreviewImagePath(path: string): boolean {
  const value = (path ?? "").trim();
  if (!value) {
    return false;
  }
  const clean = value.split(/[?#]/, 1)[0].replace(/\\/g, "/");
  const name = clean.slice(clean.lastIndexOf("/") + 1).toLowerCase();
  const dot = name.lastIndexOf(".");
  if (dot <= 0) {
    return false;
  }
  const ext = name.slice(dot);
  return (IMAGE_EXTENSIONS as readonly string[]).includes(ext);
}

/** File name shown in the viewer header. */
export function imageFileName(path: string): string {
  const clean = (path ?? "").replace(/[?#].*$/, "").replace(/\\/g, "/").replace(/\/+$/, "");
  const name = clean.slice(clean.lastIndexOf("/") + 1);
  return name || path || "";
}

/** `file:///` URL for a local path, used only without the preload bridge. */
export function fileUrlForPath(path: string): string {
  const normalized = (path ?? "").replace(/\\/g, "/");
  if (/^[a-zA-Z]:\//.test(normalized)) {
    return `file:///${encodeURI(normalized)}`;
  }
  if (/^\/\//.test(normalized)) {
    return `file:${encodeURI(normalized)}`;
  }
  return `file://${encodeURI(normalized)}`;
}

export function clampImageZoom(value: number): number {
  if (!Number.isFinite(value)) {
    return 1;
  }
  return Math.min(IMAGE_ZOOM_MAX, Math.max(IMAGE_ZOOM_MIN, value));
}

/** One `+` / `-` step from the current zoom, rounded to a readable percent. */
export function stepImageZoom(current: number, direction: 1 | -1): number {
  const raw = direction > 0 ? current * IMAGE_ZOOM_STEP : current / IMAGE_ZOOM_STEP;
  return clampImageZoom(Math.round(raw * 100) / 100);
}

/** Header label: `100%`, `62%`, `12%` -- never a noisy decimal. */
export function formatImageZoom(zoom: number): string {
  return `${Math.round(clampImageZoom(zoom) * 100)}%`;
}

interface ImagePreviewPayload {
  kind?: string;
  content?: string;
  size?: number;
}

type ReadFilePreview = (path: string) => Promise<ImagePreviewPayload | null>;

function bridgeHost(): { readFilePreview?: ReadFilePreview } | undefined {
  if (typeof window === "undefined") {
    return undefined;
  }
  return (window as unknown as { lunac?: { readFilePreview?: ReadFilePreview } }).lunac;
}

export interface ImagePreviewProps {
  path: string;
  className?: string;
}

type LoadState =
  | { status: "loading" }
  | { status: "ready"; src: string }
  | { status: "error"; message: string };

/**
 * Image viewer: header with name / natural size / zoom, and a scrollable
 * checkerboard canvas. Zoom is a multiplier on the *natural* pixel size, so
 * `100%` always means one image pixel per CSS pixel.
 */
export function ImagePreview({ path, className }: ImagePreviewProps) {
  const [state, setState] = useState<LoadState>({ status: "loading" });
  const [natural, setNatural] = useState<{ width: number; height: number } | null>(null);
  const [zoom, setZoom] = useState(1);
  const [fit, setFit] = useState(true);
  const canvasRef = useRef<HTMLDivElement | null>(null);
  const [viewport, setViewport] = useState<{ width: number; height: number }>({
    width: 0,
    height: 0,
  });

  useEffect(() => {
    let alive = true;
    setState({ status: "loading" });
    setNatural(null);
    setZoom(1);
    setFit(true);

    const read = bridgeHost()?.readFilePreview;
    if (typeof read !== "function") {
      // No preload bridge (dev browser tab): let Chromium read the file itself.
      setState({ status: "ready", src: fileUrlForPath(path) });
      return () => {
        alive = false;
      };
    }

    void (async () => {
      try {
        const preview = await read(path);
        if (!alive) {
          return;
        }
        if (preview && preview.kind === "image" && typeof preview.content === "string") {
          if (preview.content) {
            setState({ status: "ready", src: preview.content });
            return;
          }
        }
        setState({
          status: "error",
          message:
            preview?.kind === "binary"
              ? "此文件不是可解码的图片"
              : "无法解码这张图片",
        });
      } catch (error) {
        if (!alive) {
          return;
        }
        setState({
          status: "error",
          message: error instanceof Error && error.message ? error.message : "无法读取图片",
        });
      }
    })();

    return () => {
      alive = false;
    };
  }, [path]);

  /** Viewport size drives 适应 mode; ResizeObserver covers sidebar resizes. */
  useEffect(() => {
    const element = canvasRef.current;
    if (!element) {
      return;
    }
    const measure = () =>
      setViewport({ width: element.clientWidth, height: element.clientHeight });
    measure();
    if (typeof ResizeObserver === "function") {
      const observer = new ResizeObserver(measure);
      observer.observe(element);
      return () => observer.disconnect();
    }
    window.addEventListener("resize", measure);
    return () => window.removeEventListener("resize", measure);
  }, []);

  const fitZoom = useMemo(() => {
    if (!natural || viewport.width <= 0 || viewport.height <= 0) {
      return 1;
    }
    const padding = 32;
    const scale = Math.min(
      (viewport.width - padding) / natural.width,
      (viewport.height - padding) / natural.height,
    );
    // Never upscale on 适应: a small icon stays crisp at 100%.
    return clampImageZoom(Math.min(1, scale > 0 ? scale : 1));
  }, [natural, viewport.height, viewport.width]);

  const effectiveZoom = fit ? fitZoom : zoom;

  const applyZoom = useCallback((next: number) => {
    setFit(false);
    setZoom(clampImageZoom(next));
  }, []);

  const zoomIn = () => applyZoom(stepImageZoom(effectiveZoom, 1));
  const zoomOut = () => applyZoom(stepImageZoom(effectiveZoom, -1));

  const reveal = () => {
    void daemonPostJson("/api/core/fs/reveal", { path }).catch(() => {});
  };

  const ready = state.status === "ready";
  const displayWidth = natural ? Math.max(1, Math.round(natural.width * effectiveZoom)) : 0;
  const displayHeight = natural ? Math.max(1, Math.round(natural.height * effectiveZoom)) : 0;

  return (
    <section
      className={className ? `lunac-image-preview ${className}` : "lunac-image-preview"}
      data-testid="image-preview"
      data-path={path}
      data-status={state.status}
    >
      <header className="lunac-image-preview__bar">
        <span className="lunac-image-preview__name" title={path}>
          {imageFileName(path)}
        </span>
        <span className="lunac-image-preview__size" data-testid="image-preview-size">
          {natural ? `${natural.width} × ${natural.height}` : ""}
        </span>
        <span className="lunac-image-preview__spacer" />
        <div className="lunac-image-preview__zoom" role="group" aria-label="缩放">
          <button
            type="button"
            className="lunac-image-preview__button"
            aria-label="适应窗口"
            aria-pressed={fit}
            data-active={fit ? "true" : "false"}
            disabled={!ready}
            onClick={() => setFit(true)}
          >
            适应
          </button>
          <button
            type="button"
            className="lunac-image-preview__button"
            aria-label="实际大小"
            aria-pressed={!fit && Math.round(zoom * 100) === 100}
            data-active={!fit && Math.round(zoom * 100) === 100 ? "true" : "false"}
            disabled={!ready}
            onClick={() => applyZoom(1)}
          >
            100%
          </button>
          <button
            type="button"
            className="lunac-image-preview__button"
            aria-label="缩小"
            disabled={!ready}
            onClick={zoomOut}
          >
            -
          </button>
          <span className="lunac-image-preview__zoom-value" data-testid="image-preview-zoom">
            {formatImageZoom(effectiveZoom)}
          </span>
          <button
            type="button"
            className="lunac-image-preview__button"
            aria-label="放大"
            disabled={!ready}
            onClick={zoomIn}
          >
            +
          </button>
        </div>
        <button
          type="button"
          className="lunac-image-preview__button lunac-image-preview__reveal"
          aria-label="打开文件目录"
          onClick={reveal}
        >
          打开文件目录
        </button>
      </header>

      <div
        className="lunac-image-preview__canvas"
        data-testid="image-preview-canvas"
        ref={canvasRef}
      >
        {state.status === "loading" ? (
          <div className="lunac-image-preview__state">正在载入图片</div>
        ) : null}
        {state.status === "error" ? (
          <div
            className="lunac-image-preview__state lunac-image-preview__state--error"
            role="alert"
            data-testid="image-preview-error"
          >
            <span>{state.message}</span>
            <span className="lunac-image-preview__state-path">{path}</span>
            <button
              type="button"
              className="lunac-image-preview__button"
              aria-label="打开文件目录"
              onClick={reveal}
            >
              打开文件目录
            </button>
          </div>
        ) : null}
        {ready ? (
          <img
            className="lunac-image-preview__image"
            data-testid="image-preview-image"
            src={state.src}
            alt={imageFileName(path)}
            draggable={false}
            style={
              natural ? { width: `${displayWidth}px`, height: `${displayHeight}px` } : undefined
            }
            onLoad={(event) => {
              const image = event.currentTarget;
              if (image.naturalWidth > 0 && image.naturalHeight > 0) {
                setNatural({ width: image.naturalWidth, height: image.naturalHeight });
              }
            }}
            onError={() => setState({ status: "error", message: "无法解码这张图片" })}
          />
        ) : null}
      </div>
    </section>
  );
}
