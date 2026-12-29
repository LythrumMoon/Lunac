import { useEffect, useRef, useState } from "react";
import { AnsweredQuestionCard, answeredQuestions } from "./AnsweredQuestionCard";
import { formatActionSummary, type ChatAction } from "./agentEventParsing";
import { type CardTarget } from "./cardTarget";
import { formatActionIntent } from "./codeHighlight";
import { ACTIVE_TAIL_THROTTLE_MS, READ_ONLY_HARD_GATE_SUMMARY, READ_ONLY_HARD_GATE_TAG, isReadOnlyHardGateOutput, type ActionStreamProps } from "./chatStreamTypes";
import { CodeView, CommandLine } from "./codeBlocks";

/**
 * Neutral system-guard notice. The gate is an expected steering nudge, not a
 * failure, so it renders as a soft muted row instead of the red error block
 * the generic action output would give it.
 */
function ActionGuardNotice({ action, detail }: { action: ChatAction; detail: string }) {
  const [open, setOpen] = useState(false);
  return (
    <div
      className="lunac-action-guard"
      data-testid={`action-guard-${action.id}`}
      role="status"
    >
      <span className="lunac-action-guard__icon" aria-hidden="true">
        <svg
          width="12"
          height="12"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.8"
          strokeLinecap="round"
          strokeLinejoin="round"
          focusable="false"
        >
          <path d="M12 3l7 3v6c0 4-3 7-7 9c-4-2-7-5-7-9V6z" />
          <path d="M9.5 12.2l1.8 1.8l3.4-3.6" />
        </svg>
      </span>
      <span className="lunac-action-guard__text">{READ_ONLY_HARD_GATE_SUMMARY}</span>
      {detail ? (
        <button
          type="button"
          className="lunac-action-guard__toggle"
          aria-expanded={open}
          aria-label={open ? "收起闸门详情" : "展开闸门详情"}
          onClick={() => setOpen((value) => !value)}
        >
          {open ? "收起" : "详情"}
        </button>
      ) : null}
      {open && detail ? (
        <pre className="lunac-action-guard__detail" data-testid={`action-guard-detail-${action.id}`}>
          {detail}
        </pre>
      ) : null}
    </div>
  );
}

/** Antigravity-style compact action stream: one line per action, click to expand. */
export function ActionStream({ actions, onOpenDiff, onOpenCard }: ActionStreamProps) {
  const [openIds, setOpenIds] = useState<ReadonlySet<string>>(() => new Set());
  if (actions.length === 0) {
    return null;
  }
  const toggle = (id: string) => {
    setOpenIds((current) => {
      const next = new Set(current);
      if (next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
      }
      return next;
    });
  };
  return (
    <div className="lunac-action-stream" data-testid="action-stream">
      {actions.map((action) => {
        // 3.3-A：问完的提问动作换成极简折叠卡片，不再念「等待回答」+ 英文结果。
        if (
          action.tool === "AskUserQuestion" &&
          action.status !== "running" &&
          answeredQuestions(action).length > 0
        ) {
          return <AnsweredQuestionCard key={action.id} action={action} />;
        }
        const open = openIds.has(action.id);
        // 只读防空转闸门：后端的中性引导，不是失败，渲染成柔和的系统提示条。
        if (isReadOnlyHardGateOutput(action.output)) {
          const detail = (action.output ?? "").replace(READ_ONLY_HARD_GATE_TAG, "").trim();
          return <ActionGuardNotice key={action.id} action={action} detail={detail} />;
        }
        // A run row always expands to the real command + its tool_result.
        const body = open
          ? action.kind === "run"
            ? action.command || action.output
              ? null
              : action.raw
            : action.raw
          : undefined;
        return (
          <div
            key={action.id}
            className="lunac-action-row"
            data-kind={action.kind}
            data-status={action.status ?? "done"}
            data-open={open ? "true" : "false"}
          >
            <button
              type="button"
              className="lunac-action-row__summary"
              aria-expanded={open}
              aria-label={`${formatActionSummary(action)}${open ? "，收起" : "，展开"}`}
              onClick={() => toggle(action.id)}
            >
              <span className="lunac-action-row__dot" aria-hidden="true" />
              <span className="lunac-action-row__text">{formatActionSummary(action)}</span>
              {action.status === "running" ? (
                <span className="lunac-action-row__status" aria-hidden="true">
                  执行中
                </span>
              ) : action.status === "error" ? (
                <span className="lunac-action-row__status" data-error="true">
                  失败
                </span>
              ) : null}
              <svg
                className="lunac-action-row__chevron"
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
                <path d="M9 6l6 6l-6 6" />
              </svg>
            </button>
            {action.diffPath ? (
              <button
                type="button"
                className="lunac-action-row__diff"
                aria-label={`查看差异 ${action.target}`}
                data-card-type="file"
                onClick={() => {
                  const target: CardTarget = {
                    type: "file",
                    target: action.diffPath!,
                    line: action.diffLine,
                  };
                  if (onOpenCard) {
                    onOpenCard(target);
                  } else {
                    onOpenDiff?.(action.diffPath!, action.diffLine);
                  }
                }}
              >
                差异
              </button>
            ) : null}
            {action.kind === "run" && action.command && onOpenCard ? (
              <button
                type="button"
                className="lunac-action-row__command"
                aria-label={`查看命令 ${action.command}`}
                data-card-type="command"
                onClick={(event) => {
                  event.stopPropagation();
                  onOpenCard({ type: "command", target: action.command! });
                }}
              >
                命令
              </button>
            ) : null}
            {open ? (
              <span
                className="lunac-code-view__intent"
                data-testid={`action-intent-${action.id}`}
              >
                {formatActionIntent(action)}
              </span>
            ) : null}
            {open && action.command ? (
              <CommandLine
                command={action.command}
                className="lunac-action-row__raw"
                testId={`action-command-${action.id}`}
                ariaLabel="完整命令"
                lang="powershell"
              />
            ) : null}
            {open && action.output ? (
              <CommandLine
                command={action.output}
                className="lunac-action-row__raw lunac-action-row__output"
                testId={`action-output-${action.id}`}
                ariaLabel="执行输出"
                dataError={Boolean(action.isError)}
                lang="text"
                isOutput
              />
            ) : null}
            {body ? (
              <pre className="lunac-action-row__raw" data-testid={`action-raw-${action.id}`}>
                <CodeView raw={body} />
              </pre>
            ) : null}
          </div>
        );
      })}
    </div>
  );
}

/**
 * Leading + interval throttle. While `enabled` (the active tail), text is
 * published at most once per `throttleMs`; completed turns bypass it entirely.
 */
export function useThrottledText(
  text: string,
  enabled: boolean,
  throttleMs = ACTIVE_TAIL_THROTTLE_MS,
): string {
  const [display, setDisplay] = useState(text);
  const latest = useRef(text);
  const lastFlush = useRef(0);
  /** Text last handed to `setDisplay`; keeps an idle tick from repainting. */
  const lastFlushedText = useRef(text);
  latest.current = text;

  useEffect(() => {
    if (!enabled) {
      lastFlushedText.current = text;
      setDisplay(text);
      return;
    }
    const timer = setInterval(() => {
      // Background window: the stream keeps arriving but nothing is visible, so
      // every pending repaint is pure CPU. The `visibilitychange` handler below
      // catches up the moment the window comes back.
      if (typeof document !== "undefined" && document.hidden) {
        return;
      }
      // Nothing new since the last flush: skip the render entirely.
      if (latest.current === lastFlushedText.current) {
        return;
      }
      lastFlush.current = Date.now();
      lastFlushedText.current = latest.current;
      setDisplay(latest.current);
    }, throttleMs);
    return () => clearInterval(timer);
  }, [enabled, throttleMs]);

  useEffect(() => {
    if (!enabled) {
      return;
    }
    // A hidden window repaints for nobody: let `visibilitychange` catch up.
    if (typeof document !== "undefined" && document.hidden) {
      return;
    }
    const now = Date.now();
    if (now - lastFlush.current >= throttleMs) {
      lastFlush.current = now;
      lastFlushedText.current = text;
      setDisplay(text);
    }
  }, [enabled, text, throttleMs]);

  // Returning to the foreground publishes whatever accumulated while hidden.
  useEffect(() => {
    if (!enabled || typeof document === "undefined") {
      return;
    }
    const onVisibilityChange = () => {
      if (document.hidden || latest.current === lastFlushedText.current) {
        return;
      }
      lastFlush.current = Date.now();
      lastFlushedText.current = latest.current;
      setDisplay(latest.current);
    };
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => document.removeEventListener("visibilitychange", onVisibilityChange);
  }, [enabled]);

  return enabled ? display : text;
}
