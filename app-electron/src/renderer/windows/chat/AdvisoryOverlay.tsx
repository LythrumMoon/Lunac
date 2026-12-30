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

export function AdvisoryToast({ store, maxWidth }: AdvisoryToastProps) {
  const snapshot = useSyncExternalStore(store.subscribe, store.getSnapshot);
  const item = snapshot.activeToast;
  if (!item) {
    return null;
  }
  const color = advisoryColorToken(item.severity);
  // Every close path (×, 我已知晓, 不再提醒) removes the advisory itself so the
  // header pill badge decrements in the same tick.
  const acknowledge = () => store.dismiss(item.id);
  return (
    <div
      className="lunac-advisory-toast"
      data-testid="advisory-toast"
      data-severity={item.severity}
      style={maxWidth ? { maxWidth } : undefined}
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
          <button
            type="button"
            className="lunac-advisory-toast__close"
            aria-label="关闭"
            title="关闭"
            onClick={acknowledge}
          >
            ×
          </button>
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
            onClick={acknowledge}
          >
            我已知晓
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
  /** Hands the current advisory (title, detail, suggestion) to the main composer. */
  onAskAi?: (item: AdvisoryItem) => void;
  maxWidth?: number;
  maxHeight?: number;
}

type AdvisoryActionKind = "accept" | "ask" | "ack" | "mute";

function ActionGlyph({ kind }: { kind: AdvisoryActionKind }) {
  return (
    <svg
      width="13"
      height="13"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {kind === "accept" ? (
        <>
          <circle cx="12" cy="12" r="9" />
          <path d="M8 12.5l2.6 2.6L16 9.5" />
        </>
      ) : null}
      {kind === "ask" ? (
        <>
          <path d="M4 5h16v11H9l-5 4z" />
          <path d="M8.5 9h7M8.5 12.5h4" />
        </>
      ) : null}
      {kind === "ack" ? (
        <>
          <path d="M5 12.5l4.5 4.5L19 7" />
        </>
      ) : null}
      {kind === "mute" ? (
        <>
          <path d="M4 9.5h3.5L12 5v14l-4.5-4.5H4z" />
          <path d="M16.5 9.5l4 5M20.5 9.5l-4 5" />
        </>
      ) : null}
    </svg>
  );
}

function AdvisoryAction({
  kind,
  label,
  tone,
  onClick,
}: {
  kind: AdvisoryActionKind;
  label: string;
  tone?: "primary" | "danger";
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      className="lunac-advisory-questionnaire__action"
      data-tone={tone ?? "default"}
      aria-label={label}
      title={label}
      onClick={onClick}
    >
      <ActionGlyph kind={kind} />
      <span>{label}</span>
    </button>
  );
}

/** One plain-text block for the composer, capped so a huge stack stays readable. */
export function advisoryQuestionText(item: AdvisoryItem): string {
  const lines = [`${advisoryLabel(item.severity)}：${item.title}`];
  if (item.detail?.trim()) {
    lines.push(item.detail.trim());
  }
  if (item.suggestion?.trim()) {
    lines.push(`建议：${item.suggestion.trim()}`);
  }
  const body = lines.join("\n");
  return body.length > 2000 ? `${body.slice(0, 2000)}…` : body;
}

export function AdvisoryQuestionnaireOverlay({
  store,
  initialSeverity,
  initialItemId,
  onClose,
  onAskAi,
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

  // Every item dismisses locally; only actionable proposals and problems
  // escalate to the composer (`提问 AI`). A pure `info` note stays quiet.
  // Track 2A-5：模型侧 `PushNotification` 通知（级别默认 info）例外 —— 它本来
  // 就是「需要用户看见并追查」的那一类事件，因此一律提供「提问 AI」。
  const actionable =
    item.severity !== "info" ||
    Boolean(item.onAction || item.actionLabel) ||
    item.categoryKey.startsWith("push:");
  const offersAccept =
    item.severity === "info" && Boolean(item.onAction);
  const offersAsk = actionable && Boolean(onAskAi);

  return (
    <section
      className="lunac-advisory-questionnaire"
      data-testid="advisory-questionnaire"
      data-severity={item.severity}
      role="dialog"
      aria-modal="true"
      aria-label="AI 提醒"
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
          onClick={() => {
            // 关闭 keeps the advisory pending but silences today's popup, so the
            // same banner never re-opens by itself.
            store.dismissToast();
            onClose?.();
          }}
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
        {offersAccept ? (
          <AdvisoryAction
            kind="accept"
            label={item.actionLabel ?? "采纳建议"}
            tone="primary"
            onClick={() => {
              item.onAction?.();
              dismissCurrent(false);
            }}
          />
        ) : null}
        {offersAsk && onAskAi ? (
          <AdvisoryAction
            kind="ask"
            label="提问 AI"
            tone={item.severity === "critical" ? "danger" : "primary"}
            onClick={() => {
              onAskAi(item);
              dismissCurrent(false);
            }}
          />
        ) : null}
        <AdvisoryAction kind="ack" label="我已知悉" onClick={() => dismissCurrent(false)} />
        <AdvisoryAction kind="mute" label="不再提醒" onClick={() => dismissCurrent(true)} />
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
