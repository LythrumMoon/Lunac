/**
 * Flush-docked on-demand `待办 / 后台` strip (EM-09). Zero vertical margin:
 * the strip sits directly against the input card, and collapses to nothing
 * when both queues are empty.
 */

import type { ReactNode } from "react";

export type DockPanel = "todo" | "background";

export interface DockedStatusStripProps {
  todoCount?: number;
  backgroundCount?: number;
  active?: DockPanel | null;
  onToggle?: (panel: DockPanel) => void;
  todoContent?: ReactNode;
  backgroundContent?: ReactNode;
  onStop?: () => void;
}

export function DockedStatusStrip({
  todoCount = 0,
  backgroundCount = 0,
  active = null,
  onToggle,
  todoContent,
  backgroundContent,
  onStop,
}: DockedStatusStripProps) {
  if (todoCount <= 0 && backgroundCount <= 0) {
    return null;
  }
  return (
    <section className="lunac-dock-strip" data-active={active ?? "none"}>
      <div className="lunac-dock-strip__pills">
        {todoCount > 0 ? (
          <button
            type="button"
            className="lunac-dock-strip__pill"
            data-active={active === "todo" ? "true" : "false"}
            aria-pressed={active === "todo"}
            onClick={() => onToggle?.("todo")}
          >
            待办 <span className="lunac-dock-strip__count">{todoCount}</span>
          </button>
        ) : null}
        {backgroundCount > 0 ? (
          <button
            type="button"
            className="lunac-dock-strip__pill"
            data-active={active === "background" ? "true" : "false"}
            aria-pressed={active === "background"}
            onClick={() => onToggle?.("background")}
          >
            后台 <span className="lunac-dock-strip__count">{backgroundCount}</span>
          </button>
        ) : null}
        <span className="lunac-dock-strip__spacer" />
        {onStop ? (
          <button type="button" className="lunac-dock-strip__stop" aria-label="停止" onClick={onStop}>
            停止
          </button>
        ) : null}
      </div>
      {active === "todo" && todoContent ? (
        <div className="lunac-dock-strip__panel" data-panel="todo">
          {todoContent}
        </div>
      ) : null}
      {active === "background" && backgroundContent ? (
        <div className="lunac-dock-strip__panel" data-panel="background">
          {backgroundContent}
        </div>
      ) : null}
    </section>
  );
}
