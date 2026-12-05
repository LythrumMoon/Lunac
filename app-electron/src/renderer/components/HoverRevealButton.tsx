/**
 * Port of Flutter's `HoverRevealActionButton` (CMD-102 / CMD-109).
 *
 * Collapsed: a 28px icon-only button. Hover (or `lockedExpanded`): the two
 * half-frame traces sweep out from the left midpoint while the pill expands to
 * reveal the label, all on `180ms cubic-bezier(0.33, 1, 0.68, 1)`.
 */

import {
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type ReactNode,
} from "react";

export interface HoverRevealButtonProps {
  icon: ReactNode;
  label: string;
  tooltip?: string;
  onPressed?: () => void;
  iconColor?: string;
  labelColor?: string;
  hoverIconColor?: string;
  hoverLabelColor?: string;
  active?: boolean;
  lockedExpanded?: boolean;
  height?: number;
  radius?: number;
  className?: string;
}

function estimateLabelWidth(label: string): number {
  let width = 0;
  for (const character of label) {
    width += character.charCodeAt(0) > 0xff ? 11 : 6.2;
  }
  return Math.ceil(width);
}

export function HoverRevealButton({
  icon,
  label,
  tooltip,
  onPressed,
  iconColor,
  labelColor,
  hoverIconColor,
  hoverLabelColor,
  active = false,
  lockedExpanded = false,
  height = 28,
  radius = 6,
  className,
}: HoverRevealButtonProps) {
  const measureRef = useRef<HTMLSpanElement>(null);
  const [hovered, setHovered] = useState(false);
  const [measuredWidth, setMeasuredWidth] = useState(() => estimateLabelWidth(label));

  const expanded = lockedExpanded || hovered;

  useLayoutEffect(() => {
    const node = measureRef.current;
    if (!node) {
      return;
    }
    // jsdom reports 0 for every box; keep the deterministic estimate there.
    const width = node.getBoundingClientRect().width;
    setMeasuredWidth(width > 0 ? Math.ceil(width) : estimateLabelWidth(label));
  }, [label]);

  const restingIcon = iconColor ?? (active ? "var(--lunac-accent)" : "var(--lunac-text-dim)");
  const restingLabel = labelColor ?? (active ? "var(--lunac-accent)" : "var(--lunac-text-dim)");
  const iconTone = expanded ? hoverIconColor ?? "var(--lunac-text)" : restingIcon;
  const labelTone = expanded ? hoverLabelColor ?? "var(--lunac-text)" : restingLabel;

  const style = {
    "--lunac-hover-reveal-height": `${height}px`,
    "--lunac-hover-reveal-radius": `${radius}px`,
    "--lunac-hover-reveal-label-width": `${measuredWidth}px`,
  } as CSSProperties;

  return (
    <button
      type="button"
      className={className ? `lunac-hover-reveal ${className}` : "lunac-hover-reveal"}
      style={style}
      title={tooltip ?? label}
      aria-label={label}
      aria-pressed={active || undefined}
      disabled={onPressed === undefined}
      data-expanded={expanded ? "true" : "false"}
      data-active={active ? "true" : "false"}
      data-locked={lockedExpanded ? "true" : "false"}
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
      onFocus={() => setHovered(true)}
      onBlur={() => setHovered(false)}
      onClick={onPressed}
    >
      <span className="lunac-hover-reveal__trace lunac-hover-reveal__trace--top" aria-hidden="true" />
      <span
        className="lunac-hover-reveal__trace lunac-hover-reveal__trace--bottom"
        aria-hidden="true"
      />
      <span className="lunac-hover-reveal__icon" style={{ color: iconTone }} aria-hidden="true">
        {icon}
      </span>
      <span className="lunac-hover-reveal__label" style={{ color: labelTone }}>
        {label}
      </span>
      <span ref={measureRef} className="lunac-hover-reveal__measure" aria-hidden="true">
        {label}
      </span>
    </button>
  );
}
