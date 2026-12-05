/**
 * Top-left `AI 助手` advisory pill (EM-10).
 *
 * Empty: plain text. With alerts: a translucent severity badge that pops in on
 * the first alert, expands to icon + count on hover, and shows a severity table
 * with a 150ms hover bridge so moving from the pill to the table never flickers.
 */

import { useEffect, useRef, useState, useSyncExternalStore, type ReactNode } from "react";

import {
  advisoryColorToken,
  advisoryLabel,
  advisoryRank,
  ADVISORY_HOVER_BRIDGE_MS,
  type AdvisorySeverity,
  type AdvisorySnapshot,
  type AdvisoryStore,
} from "../../stores/advisoryStore";

export interface AdvisoryHeaderPillProps {
  store: AdvisoryStore;
  onOpenPanel?: () => void;
  onOpenSeverity?: (severity: AdvisorySeverity) => void;
  hoverBridgeMs?: number;
}

const SEVERITY_ORDER: AdvisorySeverity[] = ["critical", "warning", "info"];

function SeverityIcon({ severity }: { severity: AdvisorySeverity }) {
  return (
    <svg
      width="11"
      height="11"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2.2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <circle cx="12" cy="12" r="9" />
      {severity === "info" ? (
        <>
          <path d="M12 10v6" />
          <path d="M12 7h.01" />
        </>
      ) : (
        <>
          <path d="M12 7v6" />
          <path d="M12 17h.01" />
        </>
      )}
    </svg>
  );
}

export function AdvisoryHeaderPill({
  store,
  onOpenPanel,
  onOpenSeverity,
  hoverBridgeMs = ADVISORY_HOVER_BRIDGE_MS,
}: AdvisoryHeaderPillProps) {
  const snapshot = useSyncExternalStore(store.subscribe, store.getSnapshot);
  const [hovered, setHovered] = useState(false);
  const [tableVisible, setTableVisible] = useState(false);
  const [popping, setPopping] = useState(false);
  const bridge = useRef<ReturnType<typeof setTimeout> | null>(null);
  const popTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const previousCount = useRef(snapshot.items.length);

  useEffect(() => {
    if (previousCount.current === 0 && snapshot.items.length > 0) {
      setPopping(true);
      if (popTimer.current) {
        clearTimeout(popTimer.current);
      }
      popTimer.current = setTimeout(() => {
        popTimer.current = null;
        setPopping(false);
      }, 260);
    }
    previousCount.current = snapshot.items.length;
    if (snapshot.items.length === 0) {
      setHovered(false);
      setTableVisible(false);
    }
  }, [snapshot.items.length]);

  useEffect(() => {
    return () => {
      if (bridge.current) {
        clearTimeout(bridge.current);
      }
      if (popTimer.current) {
        clearTimeout(popTimer.current);
      }
    };
  }, []);

  if (snapshot.items.length === 0 || snapshot.items[0] === undefined) {
    return (
      <span className="lunac-advisory-pill__plain" data-testid="advisory-plain">
        AI 助手
      </span>
    );
  }

  const highest = store.highestSeverity ?? "info";
  const color = advisoryColorToken(highest);

  const cancelHide = () => {
    if (bridge.current) {
      clearTimeout(bridge.current);
      bridge.current = null;
    }
  };

  const show = () => {
    cancelHide();
    setHovered(true);
    setTableVisible(true);
  };

  const scheduleHide = () => {
    cancelHide();
    bridge.current = setTimeout(() => {
      bridge.current = null;
      setTableVisible(false);
      setHovered(false);
    }, hoverBridgeMs);
  };

  return (
    <div className="lunac-advisory-pill__wrap">
      <button
        type="button"
        className="lunac-advisory-pill"
        data-testid="advisory-pill"
        data-severity={highest}
        data-hovered={hovered ? "true" : "false"}
        data-popping={popping ? "true" : "false"}
        aria-label={`AI 助手，${snapshot.items.length} 条提醒`}
        aria-expanded={tableVisible}
        onClick={() => onOpenPanel?.()}
        onMouseEnter={show}
        onMouseLeave={scheduleHide}
        onFocus={show}
        onBlur={scheduleHide}
      >
        <span className="lunac-advisory-pill__label">AI 助手</span>
        <span
          className="lunac-advisory-pill__badge"
          style={{ backgroundColor: color }}
          data-testid="advisory-badge"
        >
          {hovered ? <SeverityIcon severity={highest} /> : null}
          <span className="lunac-advisory-pill__count">{snapshot.items.length}</span>
        </span>
      </button>

      {tableVisible ? (
        <div
          className="lunac-advisory-table"
          data-testid="advisory-table"
          role="menu"
          onMouseEnter={show}
          onMouseLeave={scheduleHide}
        >
          {SEVERITY_ORDER.filter((severity) => store.countFor(severity) > 0).map((severity) => (
            <button
              key={severity}
              type="button"
              role="menuitem"
              className="lunac-advisory-table__row"
              data-severity={severity}
              aria-label={`${advisoryLabel(severity)} ${store.countFor(severity)}`}
              onClick={() => {
                cancelHide();
                setTableVisible(false);
                onOpenSeverity?.(severity);
              }}
            >
              <span
                className="lunac-advisory-table__icon"
                style={{ color: advisoryColorToken(severity) }}
              >
                <SeverityIcon severity={severity} />
              </span>
              <span className="lunac-advisory-table__label">{advisoryLabel(severity)}</span>
              <span
                className="lunac-advisory-table__count"
                style={{ color: advisoryColorToken(severity) }}
              >
                · {store.countFor(severity)}
              </span>
            </button>
          ))}
        </div>
      ) : null}
    </div>
  );
}

/** Severity order helper shared with tests and the overlay. */
export function severityRows(snapshot: AdvisorySnapshot): AdvisorySeverity[] {
  return [...snapshot.items]
    .sort((left, right) => advisoryRank(left.severity) - advisoryRank(right.severity))
    .map((item) => item.severity)
    .filter((severity, index, all) => all.indexOf(severity) === index);
}

export function advisoryCountLabel(snapshot: AdvisorySnapshot): ReactNode {
  return `${snapshot.items.length} 条提醒`;
}
