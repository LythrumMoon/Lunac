/**
 * 引用浮窗的视口坐标定位（Batch 1 · 需求 7）。
 *
 * 输入卡正文区是 `overflow-y: auto` 的滚动容器，`position: absolute` 的浮窗
 * 会被它的裁剪框切掉。这里把浮窗改成 `position: fixed` 并用锚点胶囊的
 * `getBoundingClientRect()` 算出「正上方」的坐标，从而完整浮出父容器。
 */

import type { CSSProperties } from "react";

/** 浮窗与锚点胶囊之间的垂直间隙，与旧 CSS 的 `calc(100% + 6px)` 对齐。 */
const GAP = 6;
/** 视口安全边距，避免浮窗贴边被窗口切掉。 */
const VIEWPORT_MARGIN = 8;

export interface PopoverAnchorRect {
  left: number;
  top: number;
  width: number;
}

export interface PopoverViewport {
  width: number;
  height: number;
}

/**
 * 把浮窗钉在锚点正上方、水平左对齐（窄屏时向左回拉）。
 * 返回的样式永远是 `position: fixed` + 高 `z-index`，不受父级 `overflow` 影响。
 */
export function fixedPopoverStyle(
  anchor: PopoverAnchorRect | null,
  viewport: PopoverViewport,
  preferredWidth?: number,
): CSSProperties {
  const width = Math.min(preferredWidth ?? 320, Math.max(160, viewport.width - VIEWPORT_MARGIN * 2));
  const rawLeft = anchor ? anchor.left : VIEWPORT_MARGIN;
  const left = Math.max(
    VIEWPORT_MARGIN,
    Math.min(rawLeft, Math.max(VIEWPORT_MARGIN, viewport.width - width - VIEWPORT_MARGIN)),
  );
  const bottom = anchor
    ? Math.max(VIEWPORT_MARGIN, viewport.height - anchor.top + GAP)
    : VIEWPORT_MARGIN;
  return {
    position: "fixed",
    left: `${left}px`,
    bottom: `${bottom}px`,
    width: `${width}px`,
    zIndex: 90,
  };
}

/** 从锚点元素读出可用于定位的矩形；元素不存在时返回 `null`。 */
export function anchorRectOf(element: Element | null): PopoverAnchorRect | null {
  if (!element) {
    return null;
  }
  const rect = element.getBoundingClientRect();
  return { left: rect.left, top: rect.top, width: rect.width };
}
