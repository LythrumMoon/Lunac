/**
 * Track C · 通用「区域框选 Comment」覆层。
 *
 * 一个不依赖具体预览类型的透明层：图片预览挂在渲染出来的 `<img>` 上，网页
 * 预览挂在 `<webview>` 上，两边用同一套交互与同一套归一化坐标。
 *
 * 坐标一律归一化到 `0..1`，任何缩放 / 拉伸（适应窗口、缩放按钮、窗口 resize）
 * 都不会让已有批注框漂移；只有 DOM 覆层的像素几何在渲染时临时换算，并通过
 * `pixelRect` 回传给调用方（网页预览要用它调 `webview.capturePage(rect)`）。
 *
 * 颜色与对比描边写在组件内的 `style` 对象里，全部走 `--lunac-*` 变量与
 * `color-mix`，不引入十六进制色值；几何与交互态基线（box-sizing、过渡、
 * `:focus-visible`）落在 `styles/slices/05-chat-window-preview.css` 的
 * `.lunac-region-comment*` 规则里。拖拽光标固定 `crosshair`（禁 grab / grabbing）。
 */

import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type MouseEvent as ReactMouseEvent,
} from "react";

export interface NormRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface PixelRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** 覆层上要渲染的一条已有批注（序号 1 基，与队列顺序一致）。 */
export interface RegionCommentMarker {
  id: string;
  index: number;
  normRect: NormRect;
  text?: string;
  focused?: boolean;
}

export interface RegionCommentCreatePayload {
  /** 归一化区域（0..1），与缩放无关。 */
  normRect: NormRect;
  /** 同一块区域在覆层里的像素几何，供 `capturePage` / 高亮定位。 */
  pixelRect: PixelRect;
  text: string;
}

export interface RegionCommentOverlayProps {
  markers?: readonly RegionCommentMarker[];
  onCreate: (payload: RegionCommentCreatePayload) => void | Promise<void>;
  onEdit?: (id: string, text: string) => void;
  onRemove?: (id: string) => void;
  onSelectMarker?: (id: string) => void;
  /** 覆层提示文案，缺省为拖拽说明。 */
  hint?: string;
  className?: string;
  style?: CSSProperties;
  "data-testid"?: string;
}

/** 选区最小边长（像素）：小于它视为误点，不弹批注浮窗。 */
export const REGION_MIN_SELECTION_PX = 4;

/** 归一化坐标钳到 `0..1`。 */
export function clampNorm(value: number): number {
  if (!Number.isFinite(value)) {
    return 0;
  }
  return Math.min(1, Math.max(0, value));
}

/** 两个 0..1 点 -> 归一化矩形（自动处理反向拖拽）。 */
export function normRectFromPoints(
  ax: number,
  ay: number,
  bx: number,
  by: number,
): NormRect {
  const left = clampNorm(Math.min(ax, bx));
  const top = clampNorm(Math.min(ay, by));
  const right = clampNorm(Math.max(ax, bx));
  const bottom = clampNorm(Math.max(ay, by));
  return { x: left, y: top, w: Math.max(0, right - left), h: Math.max(0, bottom - top) };
}

/** 归一化矩形 -> 覆层像素矩形。 */
export function pixelRectOf(
  rect: NormRect,
  size: { width: number; height: number },
): PixelRect {
  const width = Math.max(0, size.width);
  const height = Math.max(0, size.height);
  return {
    x: clampNorm(rect.x) * width,
    y: clampNorm(rect.y) * height,
    w: clampNorm(rect.w) * width,
    h: clampNorm(rect.h) * height,
  };
}

export function isUsableSelection(pixelRect: PixelRect): boolean {
  return pixelRect.w >= REGION_MIN_SELECTION_PX && pixelRect.h >= REGION_MIN_SELECTION_PX;
}

interface EditorState {
  mode: "create" | "edit";
  id?: string;
  normRect: NormRect;
  pixelRect: PixelRect;
  text: string;
}

const EDITOR_WIDTH = 236;
const EDITOR_HEIGHT = 118;
const BADGE_SIZE = 18;

const OVERLAY_STYLE: CSSProperties = {
  position: "absolute",
  inset: 0,
  zIndex: 6,
  cursor: "crosshair",
  userSelect: "none",
  touchAction: "none",
};

const SELECTION_STYLE: CSSProperties = {
  position: "absolute",
  border: "1.5px solid var(--lunac-accent)",
  background:
    "color-mix(in srgb, var(--lunac-accent) 18%, color-mix(in srgb, var(--lunac-bg, var(--lunac-background)) 22%, transparent))",
  boxShadow: "0 0 0 1.5px var(--lunac-bg, var(--lunac-background)), inset 0 0 0 1px var(--lunac-bg, var(--lunac-background))",
  borderRadius: "2px",
  pointerEvents: "none",
};

const MARKER_STYLE: CSSProperties = {
  position: "absolute",
  padding: 0,
  border: "1.5px solid var(--lunac-accent)",
  background:
    "color-mix(in srgb, var(--lunac-accent) 18%, color-mix(in srgb, var(--lunac-bg, var(--lunac-background)) 22%, transparent))",
  boxShadow: "0 0 0 1.5px var(--lunac-bg, var(--lunac-background)), inset 0 0 0 1px var(--lunac-bg, var(--lunac-background))",
  borderRadius: "2px",
  cursor: "pointer",
  appearance: "none",
};

const MARKER_FOCUSED_STYLE: CSSProperties = {
  borderColor: "var(--lunac-accent)",
  background: "rgba(var(--lunac-accent-rgb), 0.22)",
  boxShadow: "0 0 0 1.5px var(--lunac-bg, var(--lunac-background)), 0 0 0 3.5px var(--lunac-accent)",
};

const BADGE_STYLE: CSSProperties = {
  position: "absolute",
  top: 0,
  left: 0,
  display: "flex",
  alignItems: "center",
  justifyContent: "center",
  width: `${BADGE_SIZE}px`,
  height: `${BADGE_SIZE}px`,
  borderRadius: "0 0 4px 0",
  background: "var(--lunac-accent)",
  boxShadow: "0 0 0 1.5px var(--lunac-bg, var(--lunac-background))",
  color: "var(--lunac-surface)",
  fontSize: "11px",
  fontWeight: 600,
  lineHeight: 1,
  pointerEvents: "none",
};

const EDITOR_STYLE: CSSProperties = {
  position: "absolute",
  zIndex: 8,
  display: "flex",
  flexDirection: "column",
  gap: "6px",
  width: `${EDITOR_WIDTH}px`,
  padding: "8px",
  border: "1px solid var(--lunac-border)",
  borderRadius: "var(--lunac-radius-sm)",
  background: "var(--lunac-surface-raised)",
  boxShadow:
    "0 0 0 1px var(--lunac-border), 0 12px 28px color-mix(in srgb, var(--lunac-bg, var(--lunac-background)) 75%, transparent)",
};

const TEXTAREA_STYLE: CSSProperties = {
  width: "100%",
  minHeight: "46px",
  padding: "6px 8px",
  border: "1px solid var(--lunac-border)",
  borderRadius: "var(--lunac-radius-sm)",
  background: "var(--lunac-surface)",
  color: "var(--lunac-text)",
  font: "inherit",
  fontSize: "12px",
  lineHeight: 1.45,
  resize: "none",
};

const ACTIONS_STYLE: CSSProperties = {
  display: "flex",
  alignItems: "center",
  justifyContent: "flex-end",
  gap: "6px",
};

function buttonStyle(tone: "ghost" | "primary" | "danger"): CSSProperties {
  if (tone === "primary") {
    return {
      padding: "3px 10px",
      border: "1px solid rgba(var(--lunac-accent-rgb), 0.5)",
      borderRadius: "var(--lunac-radius-sm)",
      background: "rgba(var(--lunac-accent-rgb), 0.16)",
      color: "var(--lunac-text)",
      fontSize: "11.5px",
      cursor: "pointer",
    };
  }
  if (tone === "danger") {
    return {
      padding: "3px 10px",
      border: "1px solid var(--lunac-border)",
      borderRadius: "var(--lunac-radius-sm)",
      background: "transparent",
      color: "var(--lunac-danger)",
      fontSize: "11.5px",
      cursor: "pointer",
    };
  }
  return {
    padding: "3px 10px",
    border: "1px solid var(--lunac-border)",
    borderRadius: "var(--lunac-radius-sm)",
    background: "transparent",
    color: "var(--lunac-text-dim)",
    fontSize: "11.5px",
    cursor: "pointer",
  };
}

const HINT_STYLE: CSSProperties = {
  position: "absolute",
  top: "6px",
  left: "6px",
  zIndex: 7,
  padding: "2px 8px",
  borderRadius: "999px",
  background: "color-mix(in srgb, var(--lunac-bg, var(--lunac-background)) 86%, transparent)",
  color: "var(--lunac-text)",
  border: "1px solid var(--lunac-border)",
  boxShadow: "0 2px 10px color-mix(in srgb, var(--lunac-bg, var(--lunac-background)) 65%, transparent)",
  fontSize: "11px",
  lineHeight: 1.4,
  pointerEvents: "none",
};

function insideEditor(target: EventTarget | null): boolean {
  return target instanceof Element && target.closest("[data-comment-ui='true']") !== null;
}

/**
 * 通用框选批注层：拖拽拉出矩形 → 松手弹出批注浮窗 → 确认 / 取消 / 编辑 / 删除。
 */
export function RegionCommentOverlay({
  markers = [],
  onCreate,
  onEdit,
  onRemove,
  onSelectMarker,
  hint = "拖拽框选区域以添加批注",
  className,
  style,
  ...rest
}: RegionCommentOverlayProps) {
  const rootRef = useRef<HTMLDivElement | null>(null);
  const draftRef = useRef<{ ax: number; ay: number; bx: number; by: number } | null>(null);
  const [draft, setDraft] = useState<{ ax: number; ay: number; bx: number; by: number } | null>(
    null,
  );
  const [editor, setEditor] = useState<EditorState | null>(null);
  const [size, setSize] = useState<{ width: number; height: number }>({ width: 0, height: 0 });

  const measure = useCallback((): { width: number; height: number } => {
    const element = rootRef.current;
    if (!element) {
      return { width: 0, height: 0 };
    }
    const box = element.getBoundingClientRect();
    const next = { width: box.width, height: box.height };
    setSize((prev) => (prev.width === next.width && prev.height === next.height ? prev : next));
    return next;
  }, []);

  useEffect(() => {
    const element = rootRef.current;
    if (!element || typeof ResizeObserver !== "function") {
      return;
    }
    const observer = new ResizeObserver(() => {
      measure();
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, [measure]);

  const pointToNorm = useCallback((clientX: number, clientY: number) => {
    const element = rootRef.current;
    if (!element) {
      return { x: 0, y: 0 };
    }
    const box = element.getBoundingClientRect();
    const width = box.width > 0 ? box.width : 1;
    const height = box.height > 0 ? box.height : 1;
    return {
      x: clampNorm((clientX - box.left) / width),
      y: clampNorm((clientY - box.top) / height),
    };
  }, []);

  const closeEditor = useCallback(() => {
    setEditor(null);
  }, []);

  const openCreateEditor = useCallback(
    (points: { ax: number; ay: number; bx: number; by: number }) => {
      const box = measure();
      // 拖拽过程中记录的是归一化点，直接换算回像素即可（窗口缩放也不会错位）。
      const pixelRect = {
        x: Math.min(points.ax, points.bx) * box.width,
        y: Math.min(points.ay, points.by) * box.height,
        w: Math.abs(points.bx - points.ax) * box.width,
        h: Math.abs(points.by - points.ay) * box.height,
      };
      if (!isUsableSelection(pixelRect)) {
        return;
      }
      const normRect = normRectFromPoints(points.ax, points.ay, points.bx, points.by);
      setEditor({ mode: "create", normRect, pixelRect, text: "" });
    },
    [measure],
  );

  /** 拖拽期间的 document 级监听：松手在覆层外也能正常收尾。 */
  const dragging = draft !== null;
  useEffect(() => {
    if (!dragging) {
      return;
    }
    const onMove = (event: MouseEvent) => {
      const norm = pointToNorm(event.clientX, event.clientY);
      const current = draftRef.current;
      if (!current) {
        return;
      }
      const next = { ...current, bx: norm.x, by: norm.y };
      draftRef.current = next;
      setDraft(next);
    };
    const onUp = (event: MouseEvent) => {
      const current = draftRef.current;
      draftRef.current = null;
      setDraft(null);
      if (!current) {
        return;
      }
      const norm = pointToNorm(event.clientX, event.clientY);
      openCreateEditor({ ...current, bx: norm.x, by: norm.y });
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    return () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
  }, [dragging, openCreateEditor, pointToNorm]);

  const startDrag = (event: ReactMouseEvent<HTMLDivElement>) => {
    if (event.button !== 0 || insideEditor(event.target)) {
      return;
    }
    event.preventDefault();
    measure();
    const norm = pointToNorm(event.clientX, event.clientY);
    const next = { ax: norm.x, ay: norm.y, bx: norm.x, by: norm.y };
    draftRef.current = next;
    setDraft(next);
    setEditor(null);
  };

  const openMarkerEditor = (marker: RegionCommentMarker) => {
    const box = measure();
    const pixelRect = pixelRectOf(marker.normRect, box);
    setEditor({
      mode: "edit",
      id: marker.id,
      normRect: marker.normRect,
      pixelRect,
      text: marker.text ?? "",
    });
  };

  const confirmEditor = () => {
    if (!editor) {
      return;
    }
    const text = editor.text.trim();
    if (editor.mode === "create") {
      if (!text) {
        return;
      }
      const payload: RegionCommentCreatePayload = {
        normRect: editor.normRect,
        pixelRect: editor.pixelRect,
        text,
      };
      setEditor(null);
      void Promise.resolve(onCreate(payload)).catch((error: unknown) => {
        console.warn("[preview] 新建批注失败", error);
      });
      return;
    }
    if (editor.id) {
      onEdit?.(editor.id, text);
    }
    setEditor(null);
  };

  const removeEditorTarget = () => {
    if (!editor) {
      return;
    }
    if (editor.mode === "edit" && editor.id) {
      onRemove?.(editor.id);
    }
    setEditor(null);
  };

  const draftRect = useMemo<PixelRect | null>(() => {
    if (!draft) {
      return null;
    }
    return pixelRectOf(normRectFromPoints(draft.ax, draft.ay, draft.bx, draft.by), size);
  }, [draft, size]);

  const editorPosition = useMemo<CSSProperties | null>(() => {
    if (!editor) {
      return null;
    }
    const maxLeft = Math.max(6, size.width - EDITOR_WIDTH - 6);
    const maxTop = Math.max(6, size.height - EDITOR_HEIGHT - 6);
    const left = Math.min(maxLeft, Math.max(6, editor.pixelRect.x));
    const below = editor.pixelRect.y + editor.pixelRect.h + 8;
    const top = below <= maxTop ? below : Math.max(6, editor.pixelRect.y - EDITOR_HEIGHT - 8);
    return { ...EDITOR_STYLE, left: `${left}px`, top: `${top}px` };
  }, [editor, size.height, size.width]);

  return (
    <div
      ref={rootRef}
      className={
        className ? `lunac-region-comment ${className}` : "lunac-region-comment"
      }
      data-testid={rest["data-testid"] ?? "region-comment-overlay"}
      data-mode="comment"
      style={{ ...OVERLAY_STYLE, ...style }}
      onMouseDown={startDrag}
    >
      <span style={HINT_STYLE} data-testid="region-comment-hint">
        {hint}
      </span>

      {markers.map((marker) => (
        <button
          key={marker.id}
          type="button"
          data-comment-ui="true"
          data-testid={`region-comment-marker-${marker.index}`}
          data-focused={marker.focused ? "true" : "false"}
          className="lunac-region-comment__marker"
          aria-label={`批注 ${marker.index}`}
          title={marker.text ? `${marker.index}. ${marker.text}` : `批注 ${marker.index}`}
          style={{
            ...MARKER_STYLE,
            ...(marker.focused ? MARKER_FOCUSED_STYLE : null),
            left: `${clampNorm(marker.normRect.x) * 100}%`,
            top: `${clampNorm(marker.normRect.y) * 100}%`,
            width: `${clampNorm(marker.normRect.w) * 100}%`,
            height: `${clampNorm(marker.normRect.h) * 100}%`,
          }}
          onMouseDown={(event) => event.stopPropagation()}
          onClick={(event) => {
            event.stopPropagation();
            onSelectMarker?.(marker.id);
            openMarkerEditor(marker);
          }}
        >
          <span style={BADGE_STYLE} aria-hidden="true">
            {marker.index}
          </span>
        </button>
      ))}

      {draftRect ? (
        <span
          data-testid="region-comment-draft"
          style={{
            ...SELECTION_STYLE,
            left: `${draftRect.x}px`,
            top: `${draftRect.y}px`,
            width: `${draftRect.w}px`,
            height: `${draftRect.h}px`,
          }}
        />
      ) : null}

      {editor && editorPosition ? (
        <div
          data-comment-ui="true"
          className="lunac-region-comment__editor"
          role="dialog"
          aria-label={editor.mode === "create" ? "新建批注" : "编辑批注"}
          data-testid="region-comment-editor"
          style={editorPosition}
          onMouseDown={(event) => event.stopPropagation()}
        >
          <textarea
            style={TEXTAREA_STYLE}
            data-testid="region-comment-input"
            aria-label="批注内容"
            placeholder="描述这个区域的问题或修改意见"
            value={editor.text}
            spellCheck={false}
            autoFocus
            onChange={(event) => {
              const next = event.target.value;
              setEditor((prev) => (prev ? { ...prev, text: next } : prev));
            }}
            onKeyDown={(event) => {
              if (event.key === "Escape") {
                event.preventDefault();
                event.stopPropagation();
                closeEditor();
                return;
              }
              if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
                event.preventDefault();
                confirmEditor();
              }
            }}
          />
          <div style={ACTIONS_STYLE}>
            {editor.mode === "edit" ? (
              <button
                type="button"
                data-testid="region-comment-delete"
                style={buttonStyle("danger")}
                onClick={removeEditorTarget}
              >
                删除
              </button>
            ) : null}
            <button
              type="button"
              data-testid="region-comment-cancel"
              style={buttonStyle("ghost")}
              onClick={closeEditor}
            >
              取消
            </button>
            <button
              type="button"
              data-testid="region-comment-confirm"
              style={buttonStyle("primary")}
              disabled={!editor.text.trim()}
              onClick={confirmEditor}
            >
              确认
            </button>
          </div>
        </div>
      ) : null}
    </div>
  );
}

export function normRectToPixels(
  rect: NormRect,
  size: { width: number; height: number },
): PixelRect {
  return pixelRectOf(rect, size);
}

