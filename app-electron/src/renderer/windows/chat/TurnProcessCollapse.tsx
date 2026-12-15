/**
 * Lazy `执行过程 · N 项` bar. Collapsed means the children are not rendered at
 * all (0 DOM nodes), matching Flutter's on-demand process section.
 */

import { useState, type ReactNode } from "react";

export interface TurnProcessCollapseProps {
  count: number;
  children?: ReactNode;
  defaultOpen?: boolean;
  label?: string;
  /** 模块 5：执行过程折叠栏头部附带的极小模式角标（`CleanCore` / `HeavyCore`）。 */
  coreBadge?: string;
}

export function TurnProcessCollapse({
  count,
  children,
  defaultOpen = false,
  label = "执行过程",
  coreBadge,
}: TurnProcessCollapseProps) {
  const [open, setOpen] = useState(defaultOpen);
  if (count <= 0) {
    return null;
  }
  return (
    <section className="lunac-turn-process" data-open={open ? "true" : "false"}>
      <button
        type="button"
        className="lunac-turn-process__bar"
        aria-expanded={open}
        onClick={() => setOpen((value) => !value)}
      >
        <svg
          className="lunac-turn-process__chevron"
          width="12"
          height="12"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <path d="M9 6l6 6l-6 6" />
        </svg>
        <span>
          {label} · {count} 项
        </span>
        {coreBadge ? (
          <span className="lunac-turn-thinking__core" data-testid="process-core-badge">
            {coreBadge}
          </span>
        ) : null}
      </button>
      {open ? (
        <div className="lunac-turn-process__content" data-testid="turn-process-content">
          {children}
        </div>
      ) : null}
    </section>
  );
}
