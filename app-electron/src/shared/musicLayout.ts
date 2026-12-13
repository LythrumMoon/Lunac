/**
 * Pure music-window geometry shared by the renderer (layout) and the Electron
 * main process (window sizing / docking). Kept dependency-free so both the
 * Vite renderer build and the CommonJS main build can use it.
 */

export interface Size {
  width: number;
  height: number;
}

export interface Rect extends Size {
  x: number;
  y: number;
}

/** Reference desktop used by the design spec: 280x280 at 2560x1440. */
export const MINI_PLAYER_REFERENCE: Size = { width: 2560, height: 1440 };
export const MINI_PLAYER_TARGET: Size = { width: 280, height: 280 };
export const MINI_PLAYER_MIN: Size = { width: 220, height: 220 };

/** Proportional rounded-square mini-player, clamped to a usable minimum. */
export function miniPlayerSize(workArea: Size): Size {
  const scale = Math.min(
    workArea.width / MINI_PLAYER_REFERENCE.width,
    workArea.height / MINI_PLAYER_REFERENCE.height,
  );
  const side = Math.max(
    MINI_PLAYER_MIN.width,
    Math.round(MINI_PLAYER_TARGET.width * scale),
  );
  return { width: side, height: side };
}

/**
 * Dock an auxiliary window (the independent play queue) beside its parent,
 * preferring the right edge and flipping left when the work area runs out.
 */
export function dockedQueueBounds(parent: Rect, size: Size, workArea: Rect): Rect {
  const gap = 8;
  let x = parent.x + parent.width + gap;
  if (x + size.width > workArea.x + workArea.width) {
    x = parent.x - size.width - gap;
  }
  x = Math.max(workArea.x, Math.min(x, workArea.x + workArea.width - size.width));
  const y = Math.max(workArea.y, Math.min(parent.y, workArea.y + workArea.height - size.height));
  return { x: Math.round(x), y: Math.round(y), width: size.width, height: size.height };
}
