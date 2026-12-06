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

/** Reference desktop used by the design spec: 800x120 at 2560x1440. */
export const MINI_PLAYER_REFERENCE: Size = { width: 2560, height: 1440 };
export const MINI_PLAYER_TARGET: Size = { width: 800, height: 120 };
export const MINI_PLAYER_MIN: Size = { width: 520, height: 96 };

/** Proportional mini-player size, clamped to a usable minimum. */
export function miniPlayerSize(workArea: Size): Size {
  const width = Math.max(
    MINI_PLAYER_MIN.width,
    Math.round((workArea.width * MINI_PLAYER_TARGET.width) / MINI_PLAYER_REFERENCE.width),
  );
  const height = Math.max(
    MINI_PLAYER_MIN.height,
    Math.round((workArea.height * MINI_PLAYER_TARGET.height) / MINI_PLAYER_REFERENCE.height),
  );
  return { width, height };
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
