/**
 * Advisory floating pieces (EM-10): the 3s hover-pausable toast banner and the
 * paged questionnaire overlay that walks one advisory at a time.
 */

import { useEffect, useState, useSyncExternalStore } from "react";

import {
  advisoryColorToken,
  advisoryLabel,
  type AdvisoryItem,
  type AdvisorySeverity,
  type AdvisoryStore,
} from "../../stores/advisoryStore";

export interface AdvisoryToastProps {
  store: AdvisoryStore;
  maxWidth?: number;
}

function SeverityGlyph({ severity }: { severity: AdvisorySeverity }) {
  return (
    <svg
      width="13"
      height="13"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2.2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <circle cx="12" cy="12" r="9" />
      <path d={severity === "info" ? "M12 10v6" : "M12 7v6"} />
      <path d="M12 17h.01" />
    </svg>
  );
}

export function AdvisoryToast({ store, maxWidth = 420 }: AdvisoryToastProps) {
  const snapshot = useSyncExternalStore(store.subscribe, store.getSnapshot);
  const item = snapshot.activeToast;
  if (!item) {
    return null;
  }
  const color = advisoryColorToken(item.severity);
  return (
    <div
      className="lunac-advisory-toast"
      data-testid="advisory-toast"
      data-severity={item.severity}
      style={{ maxWidth }}
      onMouseEnter={() => store.pauseToastTimer()}
      onMouseLeave={() => store.resumeToastTimer()}
    >
      <span className="lunac-advisory-toast__rail" style={{ backgroundColor: color }} />
      <div className="lunac-advisory-toast__body">
        <div className="lunac-advisory-toast__head">
          <span style={{ color }}>
            <SeverityGlyph severity={item.severity} />
          </span>
          <span className="lunac-advisory-toast__title">{item.title}</span>
        </div>
        {item.detail ? <div className="lunac-advisory-toast__detail">{item.detail}</div> : null}
        <div className="lunac-advisory-toast__actions">
          <button
            type="button"
            className="lunac-advisory-toast__action"
            onClick={() => store.muteCategory(item.categoryKey)}
          >
            不再提醒
          </button>
          <button
            type="button"
            className="lunac-advisory-toast__action"
            onClick={() => store.dismissToast()}
          >
            关闭
          </button>
        </div>
      </div>
    </div>
  );
}

export interface AdvisoryQuestionnaireOverlayProps {
  store: AdvisoryStore;
  initialSeverity?: AdvisorySeverity;
  initialItemId?: string;
  onClose?: () => void;
  maxWidth?: number;
  maxHeight?: number;
}

export function AdvisoryQuestionnaireOverlay({
  store,
  initialSeverity,
  initialItemId,
  onClose,
  maxWidth = 1400,
  maxHeight = 320,
}: AdvisoryQuestionnaireOverlayProps) {
  const snapshot = useSyncExternalStore(store.subscribe, store.getSnapshot);
  const items = snapshot.items;
  const [index, setIndex] = useState(() => resolveInitialIndex(items, initialSeverity, initialItemId));
  const [pivotId, setPivotId] = useState<string | null>(initialItemId ?? null);

  useEffect(() => {
    if (items.length === 0) {
      return;
    }
    if (pivotId) {
      const found = items.findIndex((item) => item.id === pivotId);
      if (found >= 0) {
        setIndex(found);
        return;
      }
      setPivotId(null);
    }
    setIndex((current) => Math.min(current, items.length - 1));
  }, [items, pivotId]);

  if (items.length === 0) {
    return null;
  }
  const safeIndex = Math.max(0, Math.min(index, items.length - 1));
  const item = items[safeIndex];
  const color = advisoryColorToken(item.severity);
  const last = safeIndex === items.length - 1;

  const dismissCurrent = (mute = false) => {
    if (mute) {
      store.muteCategory(item.categoryKey);
    }
    store.dismiss(item.id);
    setPivotId(null);
    setIndex((current) => Math.max(0, Math.min(current, Math.max(0, items.length - 2))));
    if (items.length <= 1) {
      onClose?.();
    }
  };

  return (
    <section
      className="lunac-advisory-questionnaire"
      data-testid="advisory-questionnaire"
      style={{ maxWidth, maxHeight }}
    >
      <header className="lunac-advisory-questionnaire__head">
        <span
          className="lunac-advisory-questionnaire__severity"
          style={{ color, borderColor: color }}
        >
          {advisoryLabel(item.severity)}
        </span>
        {item.count > 1 ? (
          <span className="lunac-advisory-questionnaire__count">× {item.count}</span>
        ) : null}
        <span className="lunac-advisory-questionnaire__spacer" />
        <button
          type="button"
          className="lunac-advisory-questionnaire__pager"
          aria-label="上一条"
          disabled={safeIndex === 0}
          onClick={() => {
            setPivotId(null);
            setIndex((current) => Math.max(0, current - 1));
          }}
        >
          ←
        </button>
        <span className="lunac-advisory-questionnaire__pager-label">
          {safeIndex + 1} / {items.length}
        </span>
        <button
          type="button"
          className="lunac-advisory-questionnaire__pager"
          aria-label="下一条"
          disabled={last}
          onClick={() => {
            setPivotId(null);
            setIndex((current) => Math.min(items.length - 1, current + 1));
          }}
        >
          →
        </button>
        <button
          type="button"
          className="lunac-advisory-questionnaire__pager"
          aria-label="关闭"
          onClick={() => onClose?.()}
        >
          ×
        </button>
      </header>
      <h3 className="lunac-advisory-questionnaire__title">{item.title}</h3>
      {item.detail ? (
        <div className="lunac-advisory-questionnaire__detail">{item.detail}</div>
      ) : null}
      {item.suggestion ? (
        <div className="lunac-advisory-questionnaire__suggestion">{item.suggestion}</div>
      ) : null}
      {item.technicalDetails ? (
        <details className="lunac-advisory-questionnaire__technical">
          <summary>技术详情</summary>
          <pre>{item.technicalDetails}</pre>
        </details>
      ) : null}
      <footer className="lunac-advisory-questionnaire__actions">
        {item.actionLabel && item.onAction ? (
          <button
            type="button"
            className="lunac-advisory-questionnaire__action"
            onClick={() => {
              item.onAction?.();
              dismissCurrent(false);
            }}
          >
            {item.actionLabel}
          </button>
        ) : null}
        <button
          type="button"
          className="lunac-advisory-questionnaire__action"
          onClick={() => dismissCurrent(true)}
        >
          不再提醒
        </button>
        <button
          type="button"
          className="lunac-advisory-questionnaire__action"
          onClick={() => dismissCurrent(false)}
        >
          忽略当前
        </button>
      </footer>
    </section>
  );
}

function resolveInitialIndex(
  items: readonly AdvisoryItem[],
  severity?: AdvisorySeverity,
  id?: string,
): number {
  if (id) {
    const byId = items.findIndex((item) => item.id === id);
    if (byId >= 0) {
      return byId;
    }
  }
  if (severity) {
    const bySeverity = items.findIndex((item) => item.severity === severity);
    if (bySeverity >= 0) {
      return bySeverity;
    }
  }
  return 0;
}
