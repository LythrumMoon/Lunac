/**
 * Pure geometry / badge / persistence helpers behind the floating workspace
 * tree button. Kept in their own module so the React component stays a thin
 * view layer and these can be unit-tested without rendering anything.
 *
 * Re-exported from `FloatingWorkspaceDrawer.tsx`, which is the public entry.
 */

/** localStorage key for the button's relative position `{ rx, ry }`. */
export const FLOATING_TREE_POS_KEY = "lunac.preview.floatingTreePos.v2";
/** Edge of the square floating button, in px. */
export const FAB_SIZE = 38;
/** Minimum gap kept between a floating box and the container edges. */
export const FLOAT_MARGIN = 14;
/**
 * Top lane the button keeps clear of by default, so it starts below the path
 * bar (top-right of the content area) instead of covering it.
 */
export const FLOAT_TOP_OFFSET = 44;
/** Drawer width, in px. */
export const DRAWER_WIDTH = 360;
/** Cap on the drawer's own height, in px (`min(72%, 580px)`). */
export const DRAWER_MAX_HEIGHT = 580;
/** Pointer travel (px) above which a press counts as a drag, not a click. */
export const DRAG_CLICK_THRESHOLD = 4;

export interface FloatingPoint {
  x: number;
  y: number;
}
export interface FloatingSize {
  width: number;
  height: number;
}
export type DrawerQuadrant = "top-left" | "top-right" | "bottom-left" | "bottom-right";
export interface DrawerPlacement {
  left: number;
  top: number;
  quadrant: DrawerQuadrant;
}

function finite(value: unknown, fallback = 0): number {
  const numeric = typeof value === "number" ? value : Number(value);
  return Number.isFinite(numeric) ? numeric : fallback;
}

/**
 * Keep a floating box fully inside the render container: no edge may poke out.
 * A box larger than the container pins to the top-left and overflows.
 */
export function clampFloatingPos(
  pos: FloatingPoint,
  itemSize: FloatingSize,
  containerSize: FloatingSize,
  margin: number = FLOAT_MARGIN,
): FloatingPoint {
  const maxX = Math.max(margin, containerSize.width - itemSize.width - margin);
  const maxY = Math.max(margin, containerSize.height - itemSize.height - margin);
  return {
    x: Math.min(maxX, Math.max(margin, finite(pos.x, margin))),
    y: Math.min(maxY, Math.max(margin, finite(pos.y, margin))),
  };
}

/**
 * Pick the drawer's opening direction from the button's quadrant (top-left
 * button opens right/down, bottom-right opens left/up), then clamp so the
 * whole drawer still lands inside the container.
 */
export function computeDrawerPlacement(
  fabPos: FloatingPoint,
  fabSize: FloatingSize,
  drawerSize: FloatingSize,
  containerSize: FloatingSize,
  margin: number = FLOAT_MARGIN,
): DrawerPlacement {
  const openLeft = fabPos.x + fabSize.width / 2 > containerSize.width / 2;
  const openUp = fabPos.y + fabSize.height / 2 > containerSize.height / 2;
  const quadrant = `${openUp ? "bottom" : "top"}-${openLeft ? "right" : "left"}` as DrawerQuadrant;
  const preferredLeft = openLeft ? fabPos.x + fabSize.width - drawerSize.width : fabPos.x;
  const preferredTop = openUp ? fabPos.y + fabSize.height - drawerSize.height : fabPos.y;
  const { x, y } = clampFloatingPos(
    { x: preferredLeft, y: preferredTop },
    drawerSize,
    containerSize,
    margin,
  );
  return { left: x, top: y, quadrant };
}

/** Numeric half of a badge; anything above 99 renders `99+`. */
export function formatBadgeCount(count: number): string {
  const safe = Math.max(0, Math.round(finite(count)));
  return safe > 99 ? "99+" : String(safe);
}

/** `+N` / `-M` row of the two-line badge, each individually capped. */
export function formatBadgeDelta(prefix: "+" | "-", count: number): string {
  return `${prefix}${formatBadgeCount(count)}`;
}

/** Which of the four badge shapes the button shows. */
export type BadgeMode = "none" | "modified" | "deleted" | "both";

export function badgeModeFor(modifiedCount: number, deletedCount: number): BadgeMode {
  const modified = Math.max(0, Math.round(finite(modifiedCount)));
  const deleted = Math.max(0, Math.round(finite(deletedCount)));
  if (modified > 0 && deleted > 0) {
    return "both";
  }
  if (modified > 0) {
    return "modified";
  }
  return deleted > 0 ? "deleted" : "none";
}

/** Full Chinese tooltip: `文件树（更改 3 个 · 删除 2 个）`. */
export function floatingTreeTitle(modifiedCount: number, deletedCount: number): string {
  const modified = Math.max(0, Math.round(finite(modifiedCount)));
  const deleted = Math.max(0, Math.round(finite(deletedCount)));
  if (modified === 0 && deleted === 0) {
    return "文件树";
  }
  if (deleted === 0) {
    return `文件树（更改 ${modified} 个）`;
  }
  if (modified === 0) {
    return `文件树（删除 ${deleted} 个）`;
  }
  return `文件树（更改 ${modified} 个 · 删除 ${deleted} 个）`;
}

export interface StoredRatio {
  rx: number;
  ry: number;
}

/** Read the persisted `{ rx, ry }` ratio; `null` when absent or corrupt. */
export function readStoredRatio(): StoredRatio | null {
  if (typeof window === "undefined") {
    return null;
  }
  try {
    const raw = window.localStorage.getItem(FLOATING_TREE_POS_KEY);
    const parsed: unknown = raw ? JSON.parse(raw) : null;
    if (!parsed || typeof parsed !== "object") {
      return null;
    }
    const { rx, ry } = parsed as { rx?: unknown; ry?: unknown };
    const x = Number(rx);
    const y = Number(ry);
    if (!Number.isFinite(x) || !Number.isFinite(y)) {
      return null;
    }
    return { rx: Math.min(1, Math.max(0, x)), ry: Math.min(1, Math.max(0, y)) };
  } catch {
    return null;
  }
}

/** Persist the button's position as a ratio of the usable travel range. */
export function writeStoredRatio(pos: FloatingPoint, container: FloatingSize): void {
  if (typeof window === "undefined" || container.width <= 0 || container.height <= 0) {
    return;
  }
  try {
    const travelX = Math.max(1, container.width - FAB_SIZE - FLOAT_MARGIN * 2);
    const travelY = Math.max(1, container.height - FAB_SIZE - FLOAT_MARGIN - FLOAT_TOP_OFFSET);
    window.localStorage.setItem(
      FLOATING_TREE_POS_KEY,
      JSON.stringify({
        rx: Math.min(1, Math.max(0, (pos.x - FLOAT_MARGIN) / travelX)),
        ry: Math.min(1, Math.max(0, (pos.y - FLOAT_TOP_OFFSET) / travelY)),
      }),
    );
  } catch {
    // Persistence is best-effort; disabled storage must not break the button.
  }
}

/** Turn a stored ratio into pixels for the current container, already clamped. */
export function fabPosFromRatio(
  ratio: StoredRatio | null,
  container: FloatingSize,
): FloatingPoint {
  const maxX = Math.max(FLOAT_MARGIN, container.width - FAB_SIZE - FLOAT_MARGIN);
  const maxY = Math.max(FLOAT_TOP_OFFSET, container.height - FAB_SIZE - FLOAT_MARGIN);
  // Default (no stored ratio): top-right of the content area, below the path
  // bar — never over the top menu / tab strip.
  const stored = ratio
    ? {
        x: FLOAT_MARGIN + ratio.rx * Math.max(0, maxX - FLOAT_MARGIN),
        y: FLOAT_TOP_OFFSET + ratio.ry * Math.max(0, maxY - FLOAT_TOP_OFFSET),
      }
    : { x: maxX, y: FLOAT_TOP_OFFSET };
  const clamped = clampFloatingPos(
    stored,
    { width: FAB_SIZE, height: FAB_SIZE },
    container,
    FLOAT_MARGIN,
  );
  return { x: clamped.x, y: Math.min(maxY, Math.max(FLOAT_TOP_OFFSET, clamped.y)) };
}

/** Drawer size for a container: 360px wide, at most `min(72%, 580px)` tall. */
export function drawerSizeFor(container: FloatingSize, margin: number = FLOAT_MARGIN): FloatingSize {
  return {
    width: Math.max(0, Math.min(DRAWER_WIDTH, container.width - margin * 2)),
    height: Math.max(
      0,
      Math.min(
        DRAWER_MAX_HEIGHT,
        container.height * 0.72,
        Math.max(0, container.height - margin * 2),
      ),
    ),
  };
}
