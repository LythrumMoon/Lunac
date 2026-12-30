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

import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from "react";

import { daemonPostJson } from "../../api/daemonBridge";
import { RegionCommentOverlay } from "./RegionCommentOverlay";
import {
  add as addComment,
  focus as focusComment,
  remove as removeComment,
  stageCommentCrop,
  update as updateComment,
  useCommentQueue,
  useFocusedCommentId,
  type PreviewComment,
} from "./commentQueue";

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

/** 从 data URL 载入一张可绘制到 canvas 的图片；失败返回 `null`。 */
function loadDrawableImage(src: string): Promise<HTMLImageElement | null> {
  return new Promise((resolve) => {
    if (typeof Image === "undefined" || !src) {
      resolve(null);
      return;
    }
    const image = new Image();
    image.onload = () => resolve(image);
    image.onerror = () => resolve(null);
    image.src = src;
  });
}

/**
 * 按归一化选区从原图裁出局部 PNG（data URL）。
 *
 * 裁切永远针对**原图**的自然像素，而不是屏幕上的缩放尺寸，所以 50% / 400%
 * 缩放下裁出来的局部图与框选区域完全一致。任何一步不可用（无 canvas、跨域
 * 污染、解码失败）都返回 `""`，由调用方降级为“只发位置 + 正文”。
 */
export async function cropImageRegionToDataUrl(
  src: string,
  normRect: { x: number; y: number; w: number; h: number },
  natural: { width: number; height: number } | null,
): Promise<string> {
  try {
    const image = await loadDrawableImage(src);
    if (!image) {
      return "";
    }
    const sourceWidth = image.naturalWidth || natural?.width || 0;
    const sourceHeight = image.naturalHeight || natural?.height || 0;
    if (sourceWidth <= 0 || sourceHeight <= 0) {
      return "";
    }
    const clamp = (value: number) => Math.min(1, Math.max(0, Number.isFinite(value) ? value : 0));
    const sx = Math.round(clamp(normRect.x) * sourceWidth);
    const sy = Math.round(clamp(normRect.y) * sourceHeight);
    const sw = Math.max(1, Math.round(clamp(normRect.w) * sourceWidth));
    const sh = Math.max(1, Math.round(clamp(normRect.h) * sourceHeight));
    if (typeof document === "undefined") {
      return "";
    }
    const canvas = document.createElement("canvas");
    canvas.width = Math.max(1, Math.min(sw, sourceWidth - sx || sw));
    canvas.height = Math.max(1, Math.min(sh, sourceHeight - sy || sh));
    const context = canvas.getContext("2d");
    if (!context) {
      return "";
    }
    context.drawImage(
      image,
      sx,
      sy,
      Math.min(sw, sourceWidth - sx || sw),
      Math.min(sh, sourceHeight - sy || sh),
      0,
      0,
      canvas.width,
      canvas.height,
    );
    const url = canvas.toDataURL("image/png");
    return url.startsWith("data:image/png") ? url : "";
  } catch (error) {
    console.warn("[preview] 裁剪局部图失败", error);
    return "";
  }
}

type ReadFilePreview = (path: string) => Promise<ImagePreviewPayload | null>;

function bridgeHost(): { readFilePreview?: ReadFilePreview } | undefined {
  if (typeof window === "undefined") {
    return undefined;
  }
  return (window as unknown as { lunac?: { readFilePreview?: ReadFilePreview } }).lunac;
}

/** Typing a space into a field must keep working while pan mode is armed. */
function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) {
    return false;
  }
  if (target.isContentEditable) {
    return true;
  }
  const tag = target.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
}

/** Space still activates a focused control; never swallow that keypress. */
function isActivatableTarget(target: EventTarget | null): boolean {
  return (
    target instanceof HTMLElement &&
    target.closest("button, a, summary, [role='button'], [role='link']") !== null
  );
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
  const [commentMode, setCommentMode] = useState(false);
  const comments = useCommentQueue();
  const focusedCommentId = useFocusedCommentId();
  const canvasRef = useRef<HTMLDivElement | null>(null);
  const imageRef = useRef<HTMLImageElement | null>(null);
  /** Latest effective zoom, read inside the non-passive wheel listener. */
  const zoomRef = useRef(1);
  /** Image point under the cursor when a wheel zoom started. */
  const anchorRef = useRef<{ clientX: number; clientY: number; fx: number; fy: number } | null>(
    null,
  );
  const panRef = useRef<{
    pointerId: number;
    startX: number;
    startY: number;
    scrollLeft: number;
    scrollTop: number;
  } | null>(null);
  const [panning, setPanning] = useState(false);
  const [spaceHeld, setSpaceHeld] = useState(false);
  const [scrollable, setScrollable] = useState(false);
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

  /** Latch the effective zoom for the native (non-React) wheel listener. */
  useEffect(() => {
    zoomRef.current = effectiveZoom;
  }, [effectiveZoom]);

  /** `scrollWidth > clientWidth || scrollHeight > clientHeight` drives the move cursor. */
  useEffect(() => {
    const element = canvasRef.current;
    if (!element) {
      return;
    }
    setScrollable(
      element.scrollWidth > element.clientWidth || element.scrollHeight > element.clientHeight,
    );
  }, [effectiveZoom, natural, state.status, viewport.height, viewport.width]);

  /**
   * Wheel zoom: a non-passive listener so the page never scrolls instead of
   * zooming. The growth is exponential, matching Photoshop's smooth ramp.
   */
  useEffect(() => {
    const element = canvasRef.current;
    if (!element || state.status !== "ready" || !natural) {
      return;
    }
    const onWheel = (event: WheelEvent) => {
      event.preventDefault();
      const delta = event.deltaMode === 1 ? event.deltaY * 16 : event.deltaY;
      if (!Number.isFinite(delta) || delta === 0) {
        return;
      }
      const current = zoomRef.current;
      const next = clampImageZoom(current * Math.exp(-delta * 0.0015));
      if (next === current) {
        return;
      }
      const image = imageRef.current;
      const box = image ? image.getBoundingClientRect() : null;
      if (box && box.width > 0 && box.height > 0) {
        // Remember which image point sits under the pointer; the scroll
        // correction below keeps it pinned there.
        anchorRef.current = {
          clientX: event.clientX,
          clientY: event.clientY,
          fx: (event.clientX - box.left) / box.width,
          fy: (event.clientY - box.top) / box.height,
        };
      }
      applyZoom(next);
    };
    element.addEventListener("wheel", onWheel, { passive: false });
    return () => element.removeEventListener("wheel", onWheel);
  }, [applyZoom, natural, state.status]);

  /** Re-anchor the pointer after the zoomed layout lands. */
  useEffect(() => {
    const anchor = anchorRef.current;
    if (!anchor) {
      return;
    }
    anchorRef.current = null;
    const element = canvasRef.current;
    const image = imageRef.current;
    if (!element || !image) {
      return;
    }
    // Deliberately not cancelled on re-run: a faster wheel burst must not drop
    // the correction of the previous step, or the anchor point drifts away.
    requestAnimationFrame(() => {
      const box = image.getBoundingClientRect();
      if (box.width <= 0 || box.height <= 0) {
        return;
      }
      const driftX = box.left + anchor.fx * box.width - anchor.clientX;
      const driftY = box.top + anchor.fy * box.height - anchor.clientY;
      if (driftX !== 0) {
        element.scrollLeft += driftX;
      }
      if (driftY !== 0) {
        element.scrollTop += driftY;
      }
    });
  }, [effectiveZoom, fit]);

  /** Space arms a temporary pan, so annotation stays reachable while zoomed. */
  useEffect(() => {
    if (state.status !== "ready") {
      return;
    }
    const isSpace = (event: KeyboardEvent) => event.code === "Space" || event.key === " ";
    const onKeyDown = (event: KeyboardEvent) => {
      if (!isSpace(event) || isEditableTarget(event.target)) {
        return;
      }
      setSpaceHeld(true);
      if (!isActivatableTarget(event.target)) {
        event.preventDefault();
      }
    };
    const onKeyUp = (event: KeyboardEvent) => {
      if (isSpace(event)) {
        setSpaceHeld(false);
      }
    };
    const onBlur = () => setSpaceHeld(false);
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("keyup", onKeyUp);
    window.addEventListener("blur", onBlur);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keyup", onKeyUp);
      window.removeEventListener("blur", onBlur);
    };
  }, [state.status]);

  /** Pan needs an overflowed canvas; a fitted image has nothing to drag. */
  const canPan = state.status === "ready" && scrollable;

  const panCursor =
    panning || (canPan && (!commentMode || spaceHeld)) ? ("move" as const) : undefined;

  const startPan = (event: ReactPointerEvent<HTMLDivElement>) => {
    const element = canvasRef.current;
    if (!element || !canPan || panRef.current) {
      return;
    }
    const middle = event.button === 1;
    const left = event.button === 0 && (spaceHeld || !commentMode);
    if (!middle && !left) {
      return;
    }
    event.preventDefault();
    panRef.current = {
      pointerId: event.pointerId,
      startX: event.clientX,
      startY: event.clientY,
      scrollLeft: element.scrollLeft,
      scrollTop: element.scrollTop,
    };
    setPanning(true);
    if (typeof element.setPointerCapture === "function") {
      try {
        element.setPointerCapture(event.pointerId);
      } catch {
        // Synthetic pointers cannot always be captured; the drag still works.
      }
    }
  };

  const movePan = (event: ReactPointerEvent<HTMLDivElement>) => {
    const element = canvasRef.current;
    const start = panRef.current;
    if (!element || !start || start.pointerId !== event.pointerId) {
      return;
    }
    element.scrollLeft = start.scrollLeft - (event.clientX - start.startX);
    element.scrollTop = start.scrollTop - (event.clientY - start.startY);
  };

  const endPan = (event: ReactPointerEvent<HTMLDivElement>) => {
    const element = canvasRef.current;
    const start = panRef.current;
    if (!start || start.pointerId !== event.pointerId) {
      return;
    }
    panRef.current = null;
    setPanning(false);
    if (element && typeof element.releasePointerCapture === "function") {
      try {
        element.releasePointerCapture(event.pointerId);
      } catch {
        // The pointer was already released.
      }
    }
  };

  /** Double click flips between 适应 and 100%, like every image viewer. */
  const toggleFitOrActual = () => {
    if (commentMode || state.status !== "ready") {
      return;
    }
    if (fit) {
      applyZoom(1);
      return;
    }
    setFit(true);
  };

  const reveal = () => {
    void daemonPostJson("/api/core/fs/reveal", { path }).catch(() => {});
  };

  /** 本图片上的全部批注，序号沿用全局队列顺序（与输入框列表一致）。 */
  const imageComments = useMemo(
    () =>
      comments
        .map((comment, index) => ({ comment, index: index + 1 }))
        .filter(
          (item): item is { comment: PreviewComment; index: number } =>
            item.comment.kind === "image" && item.comment.sourcePathOrUrl === path,
        ),
    [comments, path],
  );

  const handleCreateComment = useCallback(
    async ({
      normRect,
      text,
    }: {
      normRect: { x: number; y: number; w: number; h: number };
      text: string;
    }) => {
      const src = state.status === "ready" ? state.src : "";
      const dataUrl = src ? await cropImageRegionToDataUrl(src, normRect, natural) : "";
      const cropImagePath = dataUrl ? await stageCommentCrop(dataUrl) : "";
      addComment({
        kind: "image",
        sourcePathOrUrl: path,
        normRect,
        cropImagePath,
        text,
      });
    },
    [natural, path, state],
  );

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
        <button
          type="button"
          className="lunac-image-preview__button"
          aria-label="框选批注"
          title="框选批注"
          aria-pressed={commentMode}
          data-active={commentMode ? "true" : "false"}
          data-testid="image-preview-comment-toggle"
          disabled={!ready}
          onClick={() => setCommentMode((open) => !open)}
        >
          框选批注
        </button>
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
        style={panCursor ? { cursor: panCursor } : undefined}
        onPointerDown={startPan}
        onPointerMove={movePan}
        onPointerUp={endPan}
        onPointerCancel={endPan}
        onLostPointerCapture={() => {
          panRef.current = null;
          setPanning(false);
        }}
        onDoubleClick={toggleFitOrActual}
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
          <div
            className="lunac-image-preview__stage"
            data-testid="image-preview-stage"
            style={{ position: "relative", display: "inline-flex", flex: "0 0 auto" }}
          >
            <img
              className="lunac-image-preview__image"
              data-testid="image-preview-image"
              src={state.src}
              ref={imageRef}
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
            {commentMode ? (
              <RegionCommentOverlay
                data-testid="image-comment-overlay"
                style={spaceHeld ? { pointerEvents: "none" } : undefined}
                markers={imageComments.map(({ comment, index }) => ({
                  id: comment.id,
                  index,
                  normRect: comment.normRect,
                  text: comment.text,
                  focused: focusedCommentId === comment.id,
                }))}
                onCreate={handleCreateComment}
                onEdit={(id, text) => updateComment(id, { text })}
                onRemove={(id) => removeComment(id)}
                onSelectMarker={(id) => focusComment(id)}
              />
            ) : null}
          </div>
        ) : null}
      </div>
    </section>
  );
}
