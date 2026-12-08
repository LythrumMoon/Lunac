/**
 * Flush-docked on-demand `后台` strip (EM-09). Zero vertical margin: the strip
 * sits directly against the input card and collapses to nothing when the
 * background queue is empty.
 *
 * Todo deliberately has no place here any more: progress lives inline inside
 * the conversation turn (see ChatStream), never above the composer.
 */

import type { ReactNode } from "react";

export type DockPanel = "background";

export interface DockedStatusStripProps {
  backgroundCount?: number;
  active?: DockPanel | null;
  onToggle?: (panel: DockPanel) => void;
  backgroundContent?: ReactNode;
  onStop?: () => void;
}

export function DockedStatusStrip({
  backgroundCount = 0,
  active = null,
  onToggle,
  backgroundContent,
  onStop,
}: DockedStatusStripProps) {
  if (backgroundCount <= 0) {
    return null;
  }
  return (
    <section className="lunac-dock-strip" data-active={active ?? "none"}>
      <div className="lunac-dock-strip__pills">
        <button
          type="button"
          className="lunac-dock-strip__pill"
          data-active={active === "background" ? "true" : "false"}
          aria-pressed={active === "background"}
          onClick={() => onToggle?.("background")}
        >
          后台 <span className="lunac-dock-strip__count">{backgroundCount}</span>
        </button>
        <span className="lunac-dock-strip__spacer" />
        {onStop ? (
          <button type="button" className="lunac-dock-strip__stop" aria-label="停止" onClick={onStop}>
            停止
          </button>
        ) : null}
      </div>
      {active === "background" && backgroundContent ? (
        <div className="lunac-dock-strip__panel" data-panel="background">
          {backgroundContent}
        </div>
      ) : null}
    </section>
  );
}
