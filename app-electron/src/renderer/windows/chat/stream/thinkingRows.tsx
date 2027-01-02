import { memo, useEffect, useState } from "react";
import { type TimelineStepNote, type TimelineThinkingStep } from "../../../stores/chatStore";
import { coreSwitchNotice, type CoreModeEffective } from "../ChatInputCard";
import { ChatMarkdown } from "../ChatMarkdown";
import { summarizeThinking } from "./agentEventParsing";
import { isSubstantialRichNote } from "./answerStream";
import { formatElapsed } from "./formatters";

export interface InStreamThinkingProps {
  thinking?: string;
  completed: boolean;
  /** 模块 5：本轮生效内核，渲染为头部极小的模式角标。 */
  toolProfile?: CoreModeEffective;
  /**
   * 修复 2.2-B：思考开始时刻。`!completed` 时挂轻量计时器实时显示
   * `思考中... 12.4s`；完成/停止时由 `elapsedMs` 定格，不归零。
   */
  startedAt?: number;
  /** 修复 2.2-B：已定格的总耗时（完成/停止后的值）。 */
  elapsedMs?: number;
}

/**
 * 模块 5：本轮生效内核与上一轮不同时，在对话流顶部渲染的紧凑切换提示条。
 */
export function ModeSwitchNotice({
  mode,
  toolCount,
}: {
  mode: CoreModeEffective;
  toolCount?: number;
}) {
  return (
    <div
      className="lunac-turn-mode-switch"
      data-testid="turn-mode-switch"
      data-core={mode === "clean_core" ? "clean" : "heavy"}
      role="status"
    >
      <span className="lunac-turn-mode-switch__dot" aria-hidden="true" />
      <span className="lunac-turn-mode-switch__text">
        {coreSwitchNotice(mode, toolCount)}
      </span>
    </div>
  );
}

/**
 * Live reasoning block rendered INSIDE the active turn, under the user bubble
 * and above the actions: a `思考中...` line that stays one row until the user
 * expands it. Once the turn completes it retitles to `思考过程`.
 */
export function InStreamThinking({
  thinking,
  completed,
  startedAt,
  elapsedMs,
}: InStreamThinkingProps) {
  const [open, setOpen] = useState(false);
  const [tickMs, setTickMs] = useState(0);
  /**
   * 性能优化：思考计时器降至 250ms（展示精度 0.1s，视觉顺滑同时减少 60% 重绘），
   * 窗口隐藏时暂停更新，完成后立刻停表由 `elapsedMs` 定格。
   */
  useEffect(() => {
    if (completed || startedAt === undefined) {
      return;
    }
    setTickMs(Math.max(0, Date.now() - startedAt));
    const timer = window.setInterval(() => {
      if (typeof document !== "undefined" && document.hidden) {
        return;
      }
      setTickMs(Math.max(0, Date.now() - startedAt));
    }, 250);
    return () => window.clearInterval(timer);
  }, [completed, startedAt]);

  const text = thinking?.trim() ?? "";
  if (completed && !text) {
    return null;
  }
  const title = completed ? "思考过程" : "思考中...";
  const liveMs =
    completed || startedAt === undefined
      ? (elapsedMs ?? (startedAt === undefined ? undefined : tickMs))
      : tickMs;
  const elapsedLabel =
    liveMs !== undefined && Number.isFinite(liveMs) && liveMs > 0
      ? `${(liveMs / 1000).toFixed(1)}s`
      : "";
  return (
    <div
      className="lunac-turn-thinking"
      data-testid="turn-thinking"
      data-completed={completed ? "true" : "false"}
      data-open={open ? "true" : "false"}
    >
      <button
        type="button"
        className="lunac-turn-thinking__head"
        aria-expanded={open}
        aria-label={text ? `${title}，共 ${text.length} 字` : title}
        disabled={!text}
        onClick={() => setOpen((current) => !current)}
      >
        <span className="lunac-turn-thinking__pulse" aria-hidden="true" />
        <span className="lunac-turn-thinking__title">{title}</span>
        {elapsedLabel ? (
          <span className="lunac-turn-thinking__elapsed" data-testid="turn-thinking-elapsed">
            {elapsedLabel}
          </span>
        ) : null}
        {text && !open ? (
          <span className="lunac-turn-thinking__preview">{summarizeThinking(text, 60)}</span>
        ) : null}
        {text ? (
          <svg
            className="lunac-turn-thinking__chevron"
            width="10"
            height="10"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M6 9l6 6l6-6" />
          </svg>
        ) : null}
      </button>
      {open && text ? (
        <pre className="lunac-turn-thinking__body" data-testid="turn-thinking-body">
          {text}
        </pre>
      ) : null}
    </div>
  );
}

export interface TimelineThinkingPillProps {
  step: TimelineThinkingStep;
  running?: boolean;
}

/**
 * Collapsed `思考了 Xs` pill for one reasoning burst. The body stays hidden by
 * default and only mounts after the user expands it.
 */
export const TimelineThinkingPill = memo(function TimelineThinkingPill({
  step,
  running = false,
}: TimelineThinkingPillProps) {
  const [open, setOpen] = useState(false);
  const text = step.text.trim();
  const elapsed = formatElapsed(step.durationMs);
  // `formatElapsed(0)` is a real string, so the pill used to claim `思考了 0.0s`
  // whenever a summary frame stamped a zero duration. Only a measured, positive
  // burst may be presented as timed.
  const timed = step.durationMs !== undefined && step.durationMs > 0 && Boolean(elapsed);
  const title = timed ? `思考了 ${elapsed}` : running ? "思考中..." : "思考过程";
  return (
    <div
      className="lunac-chat-timeline__thinking"
      data-testid="timeline-thinking"
      data-open={open ? "true" : "false"}
      data-running={running ? "true" : "false"}
    >
      <button
        type="button"
        className="lunac-chat-timeline__thinking-head"
        aria-expanded={open}
        aria-label={`${title}${text ? "，展开思考内容" : ""}`}
        disabled={!text}
        onClick={() => setOpen((value) => !value)}
      >
        <span className="lunac-chat-timeline__thinking-dot" aria-hidden="true" />
        <span className="lunac-chat-timeline__thinking-title">{title}</span>
        {text ? (
          <svg
            className="lunac-chat-timeline__thinking-chevron"
            width="10"
            height="10"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M6 9l6 6l6-6" />
          </svg>
        ) : null}
      </button>
      {open && text ? (
        <pre
          className="lunac-chat-timeline__thinking-body"
          data-testid="timeline-thinking-body"
        >
          {text}
        </pre>
      ) : null}
    </div>
  );
});

/** Compact muted narration between tool calls; rich Markdown notes render structured prose. */
export const TimelineStepNoteRow = memo(function TimelineStepNoteRow({
  step,
}: {
  step: TimelineStepNote;
}) {
  const rich = isSubstantialRichNote(step.text);
  if (rich) {
    return (
      <div
        className="lunac-chat-step-note lunac-chat-step-note--rich"
        data-testid="timeline-step-note"
        data-rich="true"
        data-seq={step.seq}
      >
        <ChatMarkdown text={step.text} />
      </div>
    );
  }
  return (
    <div className="lunac-chat-step-note" data-testid="timeline-step-note" data-seq={step.seq}>
      {step.text}
    </div>
  );
});
