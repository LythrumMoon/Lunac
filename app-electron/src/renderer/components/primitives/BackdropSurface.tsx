/**
 * Unified three-layer backdrop surface (FE-1 primitive 3/4).
 *
 * The layer contract is fixed and must not be re-invented per surface:
 *   layer 0  `__base`  — solid `var(--lunac-surface)` / `var(--lunac-bg)`,
 *                        permanently `opacity: 1`, never follows the slider
 *                        (so "transparent wallpaper" never leaks the desktop);
 *   layer 1  `__media` — the wallpaper / frosted-glass layer and the ONLY layer
 *                        that eats `var(--lunac-bg-opacity)` (overridable via
 *                        the `opacity` prop);
 *   layer 2  `__scrim` — readability scrim on top, always fully opaque itself.
 *
 * Styles live in `styles/slices/11-primitives.css`; no colour literal here.
 */

import type { CSSProperties, ReactNode } from "react";

export interface BackdropSurfaceProps {
  /** Wallpaper image URL. Without it layer 1 renders as frosted glass only. */
  image?: string | null;
  /**
   * Override for layer 1's opacity. Defaults to `var(--lunac-bg-opacity)`.
   * Pass a number (0..1) or a CSS length-less value; layer 0 stays at 1.
   */
  opacity?: number | string;
  /** Blur radius for the frosted layer (px number or CSS length). */
  blur?: number | string;
  /** Extra class for per-surface tuning. */
  className?: string;
  /** Test hook, e.g. `music` / `chat` / `launcher-results`. */
  scope?: string;
  /** Content rendered above the three layers. */
  children?: ReactNode;
}

export function BackdropSurface({
  image,
  opacity,
  blur,
  className,
  scope,
  children,
}: BackdropSurfaceProps) {
  // `CSSProperties` has no index signature for custom properties, so the style
  // bag is built as a plain record and handed to React as-is.
  const style = {} as CSSProperties & Record<string, string | number>;
  if (opacity !== undefined) {
    style["--lunac-backdrop-opacity"] =
      typeof opacity === "number" ? String(opacity) : opacity;
  }
  if (blur !== undefined) {
    style["--lunac-backdrop-blur"] = typeof blur === "number" ? `${blur}px` : blur;
  }
  if (image) {
    style["--lunac-backdrop-image"] = `url("${image}")`;
  }

  const rootClass = ["lunac-backdrop-surface", className].filter(Boolean).join(" ");

  return (
    <div
      className={rootClass}
      style={style}
      data-testid="backdrop-surface"
      data-scope={scope ?? ""}
      data-has-image={image ? "true" : "false"}
    >
      <div
        className="lunac-backdrop-surface__base"
        data-testid="backdrop-base"
        aria-hidden="true"
      />
      <div
        className="lunac-backdrop-surface__media"
        data-testid="backdrop-media"
        aria-hidden="true"
      />
      <div
        className="lunac-backdrop-surface__scrim"
        data-testid="backdrop-scrim"
        aria-hidden="true"
      />
      {children ? (
        <div className="lunac-backdrop-surface__content">{children}</div>
      ) : null}
    </div>
  );
}
