/**
 * Unified "action with in-place progress" button (FE-1 primitive 4/4).
 *
 * idle  : a normal button (label + optional icon slot).
 * active: swaps in place to a compact ring progress indicator plus a cancel
 *         button; the long description is hidden so the row never reflows.
 * error : shows one concise Chinese sentence plus the optional recovery
 *         actions (for example "浏览器打开" / "重试").
 *
 * All colours come from `--lunac-*` tokens (see `11-primitives.css`).
 */

import type { ReactNode } from "react";

export interface ActionProgressButtonAction {
  label: string;
  onClick: () => void;
  /** Visual weight; `primary` is the suggested recovery. */
  tone?: "primary" | "default";
}

export interface ActionProgressButtonProps {
  label: string;
  /** Optional leading glyph (inline SVG); text labels are fine too. */
  icon?: ReactNode;
  /** Long description shown only while idle. */
  description?: string;
  onClick: () => void;
  /** In-place progress state. */
  active?: boolean;
  /** 0..1; omit (or NaN) for the indeterminate ring. */
  progress?: number;
  /** Compact caption beside the ring while active, e.g. "下载中". */
  activeLabel?: string;
  /** Label of the cancel button while active. */
  cancelLabel?: string;
  onCancel?: () => void;
  /** Concise Chinese error sentence (never a raw upstream error). */
  error?: string | null;
  /** Recovery actions rendered beside the error. */
  errorActions?: readonly ActionProgressButtonAction[];
  disabled?: boolean;
  className?: string;
  id?: string;
}

const RING_SIZE = 20;
const RING_RADIUS = 8;
const RING_STROKE = 2;
const RING_CIRCUMFERENCE = 2 * Math.PI * RING_RADIUS;

export function ActionProgressButton({
  label,
  icon,
  description,
  onClick,
  active = false,
  progress,
  activeLabel,
  cancelLabel = "取消",
  onCancel,
  error,
  errorActions,
  disabled = false,
  className,
  id,
}: ActionProgressButtonProps) {
  const hasProgress =
    typeof progress === "number" && Number.isFinite(progress) && progress >= 0;
  const ratio = hasProgress ? Math.max(0, Math.min(1, progress)) : 0;
  const arc = hasProgress ? RING_CIRCUMFERENCE * ratio : RING_CIRCUMFERENCE * 0.28;
  const percent = hasProgress ? `${Math.round(ratio * 100)}%` : "";

  const rootClass = [
    "lunac-action-progress",
    active ? "lunac-action-progress--active" : "",
    error ? "lunac-action-progress--error" : "",
    className ?? "",
  ]
    .filter(Boolean)
    .join(" ");

  if (active) {
    return (
      <div
        className={rootClass}
        id={id}
        data-testid="action-progress"
        data-state="active"
        role="group"
        aria-label={`${label}进行中`}
      >
        <span
          className="lunac-action-progress__ring"
          role="progressbar"
          aria-label={`${label}进度`}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={hasProgress ? Math.round(ratio * 100) : undefined}
          data-indeterminate={hasProgress ? "false" : "true"}
        >
          <svg
            viewBox={`0 0 ${RING_SIZE} ${RING_SIZE}`}
            width={RING_SIZE}
            height={RING_SIZE}
            aria-hidden="true"
            focusable="false"
          >
            <circle
              className="lunac-action-progress__ring-track"
              cx={RING_SIZE / 2}
              cy={RING_SIZE / 2}
              r={RING_RADIUS}
              fill="none"
              strokeWidth={RING_STROKE}
            />
            <circle
              className="lunac-action-progress__ring-value"
              cx={RING_SIZE / 2}
              cy={RING_SIZE / 2}
              r={RING_RADIUS}
              fill="none"
              strokeWidth={RING_STROKE}
              strokeLinecap="round"
              strokeDasharray={`${arc} ${RING_CIRCUMFERENCE}`}
            />
          </svg>
        </span>
        <span className="lunac-action-progress__caption">
          {activeLabel ?? label}
          {percent ? <span className="lunac-action-progress__percent">{percent}</span> : null}
        </span>
        <button
          type="button"
          className="lunac-action-progress__cancel"
          onClick={() => onCancel?.()}
        >
          {cancelLabel}
        </button>
      </div>
    );
  }

  if (error) {
    return (
      <div
        className={rootClass}
        id={id}
        data-testid="action-progress"
        data-state="error"
        role="group"
        aria-label={`${label}未完成`}
      >
        <p className="lunac-action-progress__error" role="alert">
          {error}
        </p>
        {errorActions && errorActions.length > 0 ? (
          <div className="lunac-action-progress__actions">
            {errorActions.map((action) => (
              <button
                key={action.label}
                type="button"
                className={
                  action.tone === "primary"
                    ? "lunac-action-progress__action lunac-action-progress__action--primary"
                    : "lunac-action-progress__action"
                }
                onClick={action.onClick}
              >
                {action.label}
              </button>
            ))}
          </div>
        ) : null}
      </div>
    );
  }

  return (
    <button
      id={id}
      type="button"
      className={rootClass}
      data-testid="action-progress"
      data-state="idle"
      disabled={disabled}
      onClick={onClick}
    >
      {icon ? (
        <span className="lunac-action-progress__icon" aria-hidden="true">
          {icon}
        </span>
      ) : null}
      <span className="lunac-action-progress__label">{label}</span>
      {description ? (
        <span className="lunac-action-progress__description">{description}</span>
      ) : null}
    </button>
  );
}
