/**
 * Chat-window width expansion for the Preview workspace (VP-08).
 *
 * Opening the preview pane grows the BrowserWindow outward instead of
 * squeezing the chat stream. The window shifts left when its right edge is
 * close to the monitor edge, and the caller falls back to the in-window split
 * when the work area is already fully covered. Collapsing restores the exact
 * bounds captured before the first expansion.
 */

export interface BoundsRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface BoundsTarget {
  getBounds(): BoundsRect;
  setBounds(bounds: BoundsRect): void;
}

export interface ChatWindowExpansionOptions {
  workAreaFor(bounds: BoundsRect): BoundsRect;
  expandBy?: number;
}

export interface ChatPreviewExpansionPlan {
  bounds: BoundsRect;
  expanded: boolean;
  shifted: number;
}

export interface ChatPreviewExpansionResult {
  expanded: boolean;
  fallback: boolean;
}

export const CHAT_PREVIEW_EXPAND_WIDTH = 420;

/**
 * Pure geometry: grow `bounds` by `expandBy` capped at the work area width.
 * When the grown right edge would cross the monitor edge, x moves left by the
 * overflow (never past the work-area origin).
 */
export function planChatPreviewExpansion(
  bounds: BoundsRect,
  workArea: BoundsRect,
  expandBy = CHAT_PREVIEW_EXPAND_WIDTH,
): ChatPreviewExpansionPlan {
  const delta = Math.max(0, Math.round(expandBy));
  const targetWidth = Math.min(bounds.width + delta, workArea.width);
  if (targetWidth <= bounds.width) {
    return { bounds: { ...bounds }, expanded: false, shifted: 0 };
  }
  const workRight = workArea.x + workArea.width;
  const overflow = bounds.x + targetWidth - workRight;
  const x = overflow > 0 ? Math.max(workArea.x, bounds.x - overflow) : bounds.x;
  return {
    bounds: { x, y: bounds.y, width: targetWidth, height: bounds.height },
    expanded: true,
    shifted: bounds.x - x,
  };
}

export class ChatWindowExpansion {
  private baseline: { x: number; width: number } | null = null;
  private readonly expandBy: number;

  constructor(private readonly options: ChatWindowExpansionOptions) {
    this.expandBy = options.expandBy ?? CHAT_PREVIEW_EXPAND_WIDTH;
  }

  setExpanded(target: BoundsTarget, expanded: boolean): ChatPreviewExpansionResult {
    const bounds = target.getBounds();
    const workArea = this.options.workAreaFor(bounds);

    if (expanded) {
      if (this.baseline) {
        return { expanded: true, fallback: false };
      }
      const plan = planChatPreviewExpansion(bounds, workArea, this.expandBy);
      if (!plan.expanded) {
        return { expanded: false, fallback: true };
      }
      this.baseline = { x: bounds.x, width: bounds.width };
      target.setBounds(plan.bounds);
      return { expanded: true, fallback: false };
    }

    if (!this.baseline) {
      return { expanded: false, fallback: false };
    }
    const width = Math.min(this.baseline.width, workArea.width);
    const maxX = workArea.x + workArea.width - width;
    const x = Math.max(workArea.x, Math.min(this.baseline.x, maxX));
    this.baseline = null;
    target.setBounds({ x, y: bounds.y, width, height: bounds.height });
    return { expanded: false, fallback: false };
  }

  reset(): void {
    this.baseline = null;
  }
}
