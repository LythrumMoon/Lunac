/**
 * Converged micro-work-order card (EM-09).
 *
 * Shows the staged plan, a 5s dispatch countdown that pauses on hover, editable
 * subtasks and the immediate/raw/cancel actions. The checklist-only user bubble
 * keeps the original prompt behind a hover popover.
 */

import { useState, useSyncExternalStore } from "react";

import {
  seedItemText,
  subtaskBody,
  type ConvergedPlanController,
  type ConvergedSnapshot,
} from "./IntentOrchestrator";

export interface ConvergedTaskCardProps {
  controller: ConvergedPlanController;
  onHoverChanged?: (hovered: boolean) => void;
}

function snapshot(controller: ConvergedPlanController): ConvergedSnapshot {
  return controller.getSnapshot();
}

export function ConvergedTaskCard({ controller, onHoverChanged }: ConvergedTaskCardProps) {
  const state = useSyncExternalStore(controller.subscribe, () => snapshot(controller));
  const plan = state.plan;
  if (!plan) {
    return null;
  }
  const enabledCount = plan.subtasks.filter((subtask) => subtask.enabled).length;
  const badge = state.paused
    ? "已暂停 · 可继续补充发送"
    : `${state.secondsRemaining}s 后自动执行`;

  return (
    <section
      className="lunac-converged-card"
      data-paused={state.paused ? "true" : "false"}
      onMouseEnter={() => {
        controller.pauseCountdown();
        onHoverChanged?.(true);
      }}
      onMouseLeave={() => {
        controller.resumeCountdown();
        onHoverChanged?.(false);
      }}
    >
      <header className="lunac-converged-card__header">
        <svg
          width="15"
          height="15"
          viewBox="0 0 24 24"
          fill="none"
          stroke="var(--lunac-accent)"
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <path d="M12 3l1.8 5.2L19 10l-5.2 1.8L12 17l-1.8-5.2L5 10l5.2-1.8z" />
          <path d="M18 15l0.9 2.1L21 18l-2.1 0.9L18 21l-0.9-2.1L15 18l2.1-0.9z" />
        </svg>
        <span className="lunac-converged-card__title">
          已自动整理为 {enabledCount} 项微工单
        </span>
        <span className="lunac-converged-card__countdown" data-paused={state.paused}>
          {badge}
        </span>
      </header>

      <div className="lunac-converged-card__body">
        {plan.subtasks.map((subtask, index) => (
          <div
            key={subtask.id}
            className="lunac-converged-card__row"
            data-enabled={subtask.enabled ? "true" : "false"}
          >
            <button
              type="button"
              className="lunac-converged-card__check"
              aria-label={`${subtask.enabled ? "取消" : "启用"} ${subtask.title}`}
              aria-pressed={subtask.enabled}
              onClick={() => controller.toggleSubtask(subtask.id)}
            >
              {subtask.enabled ? "✓" : ""}
            </button>
            <span className="lunac-converged-card__index">{index + 1}.</span>
            {state.editing ? (
              <input
                className="lunac-converged-card__edit"
                aria-label={`编辑第 ${index + 1} 项`}
                defaultValue={subtaskBody(subtask)}
                onChange={(event) => controller.updateSubtaskDetail(subtask.id, event.target.value)}
              />
            ) : (
              <span className="lunac-converged-card__detail">{subtaskBody(subtask)}</span>
            )}
          </div>
        ))}
      </div>

      <footer className="lunac-converged-card__footer">
        <button
          type="button"
          className="lunac-converged-card__primary"
          onClick={() => controller.executeNow()}
        >
          立即执行
        </button>
        <button
          type="button"
          className="lunac-converged-card__action"
          onClick={() => controller.toggleEditing()}
        >
          {state.editing ? "完成编辑" : "编辑微调"}
        </button>
        <button
          type="button"
          className="lunac-converged-card__action"
          onClick={() => controller.sendRawNow()}
        >
          原样直发
        </button>
        <button
          type="button"
          className="lunac-converged-card__cancel"
          onClick={() => controller.cancel()}
        >
          取消
        </button>
      </footer>
    </section>
  );
}

export interface ChecklistUserBubbleProps {
  items: readonly string[];
  rawPrompt: string;
}

/** Checklist-only user bubble: the raw prompt appears only on hover. */
export function ChecklistUserBubble({ items, rawPrompt }: ChecklistUserBubbleProps) {
  const [hovered, setHovered] = useState(false);
  if (items.length === 0) {
    return null;
  }
  return (
    <div
      className="lunac-checklist-bubble"
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
    >
      <div className="lunac-checklist-bubble__title">微工单 · {items.length} 项</div>
      <ol className="lunac-checklist-bubble__list">
        {items.map((item, index) => (
          <li key={`${index}:${item}`}>{seedItemText(item)}</li>
        ))}
      </ol>
      {hovered && rawPrompt.trim() ? (
        <div className="lunac-checklist-bubble__raw" role="tooltip">
          <div className="lunac-checklist-bubble__raw-title">原始消息</div>
          <div className="lunac-checklist-bubble__raw-body">{rawPrompt}</div>
        </div>
      ) : null}
    </div>
  );
}
