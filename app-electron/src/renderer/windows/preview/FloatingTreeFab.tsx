/**
 * The 36x36 floating button and its stacked numeric badge.
 *
 * Three layers (方案 A): the fixed-size frosted disc, the linear folder icon,
 * and the badge layer that the theme colours — green for edits, red for
 * deletions, a compact two-row `+N/-M` block when both are present.
 */
import type { RefObject } from "react";
import {
  FAB_SIZE,
  FLOAT_MARGIN,
  badgeModeFor,
  floatingTreeTitle,
  formatBadgeCount,
  formatBadgeDelta,
  type FloatingPoint,
} from "./floatingWorkspaceGeometry";
import { ICON_FOLDER, StrokeIcon } from "./FloatingTreeChrome";

export interface FloatingTreeFabProps {
  buttonRef: RefObject<HTMLButtonElement | null>;
  pos: FloatingPoint;
  open: boolean;
  modifiedCount: number;
  deletedCount: number;
  onPointerDown: (event: React.MouseEvent<HTMLButtonElement>) => void;
  onToggle: () => void;
}

export function FloatingTreeFab({
  buttonRef,
  pos,
  open,
  modifiedCount,
  deletedCount,
  onPointerDown,
  onToggle,
}: FloatingTreeFabProps) {
  const badgeMode = badgeModeFor(modifiedCount, deletedCount);
  const title = floatingTreeTitle(modifiedCount, deletedCount);
  return (
    <button
      type="button"
      ref={buttonRef}
      className="lunac-float-tree__fab"
      data-testid="floating-workspace-tree-fab"
      data-open={open ? "true" : "false"}
      data-badge={badgeMode}
      aria-label={title}
      aria-expanded={open}
      title={title}
      style={{
        left: `${pos.x}px`,
        top: `${pos.y}px`,
        width: `${FAB_SIZE}px`,
        height: `${FAB_SIZE}px`,
        ["--lunac-float-margin" as string]: `${FLOAT_MARGIN}px`,
      }}
      onMouseDown={onPointerDown}
      onKeyDown={(event) => {
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          onToggle();
        }
      }}
    >
      <StrokeIcon d={ICON_FOLDER} size={16} />
      {badgeMode === "none" ? null : (
        <span className="lunac-float-tree__badge" data-mode={badgeMode} aria-hidden="true">
          {badgeMode === "both" ? (
            <>
              <span className="lunac-float-tree__badge-row" data-tone="success">
                {formatBadgeDelta("+", modifiedCount)}
              </span>
              <span className="lunac-float-tree__badge-row" data-tone="danger">
                {formatBadgeDelta("-", deletedCount)}
              </span>
            </>
          ) : (
            <span
              className="lunac-float-tree__badge-row"
              data-tone={badgeMode === "modified" ? "success" : "danger"}
            >
              {formatBadgeCount(badgeMode === "modified" ? modifiedCount : deletedCount)}
            </span>
          )}
        </span>
      )}
    </button>
  );
}

export default FloatingTreeFab;
