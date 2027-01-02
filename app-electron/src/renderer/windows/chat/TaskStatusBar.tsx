/**
 * Resident collapsible task bar docked directly above the composer.
 *
 * Mirrors the Antigravity checklist: one-line summary (status glyph, the item
 * currently in flight, progress counter), plus single background command
 * (`runningCommand`, kept for backwards compatibility) or multiple concurrent
 * background commands / persistent terminals (`runningCommands`). Expanding
 * reveals the full checklist and per-command summaries, elapsed time and stop
 * buttons. Renders nothing at all when idle.
 */

import { memo, useEffect, useState } from "react";

import { todoProgress, type TodoItem } from "./stream/TodoWidgets";

export interface RunningCommandItem {
  id: string;
  label: string;
  startedAt: number;
  kind?: "command" | "terminal" | "task";
}

export interface TaskStatusBarProps {
  todos?: readonly TodoItem[];
  runningCommand?: string | null;
  /** 多条并行后台命令 / 持久终端。 */
  runningCommands?: readonly RunningCommandItem[];
  /** 旧单条命令调用时不传参；多命令逐条停止时传入 id。 */
  onStopCommand?: (id?: string) => void;
}

/** Summaries longer than this are clipped with an ellipsis inside the capsule. */
const COMMAND_SUMMARY_LIMIT = 42;
/** Lists up to this length start expanded; longer lists start as one line. */
const AUTO_EXPAND_LIMIT = 6;

function summarizeCommand(command: string): string {
  const flat = command.replace(/\s+/g, " ").trim();
  if (flat.length <= COMMAND_SUMMARY_LIMIT) {
    return flat;
  }
  return `${flat.slice(0, COMMAND_SUMMARY_LIMIT - 1)}…`;
}

function kindLabel(kind: RunningCommandItem["kind"]): string {
  if (kind === "terminal") {
    return "终端";
  }
  if (kind === "task") {
    return "任务";
  }
  return "命令";
}

export function formatCommandElapsed(startedAt: number, now: number): string {
  if (!Number.isFinite(startedAt) || startedAt <= 0) {
    return "0s";
  }
  const seconds = Math.max(0, Math.floor((now - startedAt) / 1000));
  if (seconds < 60) {
    return `${seconds}s`;
  }
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) {
    return `${minutes}m ${String(seconds % 60).padStart(2, "0")}s`;
  }
  const hours = Math.floor(minutes / 60);
  return `${hours}h ${String(minutes % 60).padStart(2, "0")}m`;
}

function TaskStatusBarView({
  todos = [],
  runningCommand,
  runningCommands = [],
  onStopCommand,
}: TaskStatusBarProps) {
  const command = typeof runningCommand === "string" && runningCommand.trim().length > 0
    ? runningCommand.trim()
    : null;
  const commands = runningCommands.filter((item) => item.label.trim().length > 0);
  const [override, setOverride] = useState<boolean | null>(null);
  const [now, setNow] = useState(() => Date.now());

  useEffect(() => {
    if (commands.length === 0) {
      return;
    }
    setNow(Date.now());
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [commands.length]);

  if (todos.length === 0 && !command && commands.length === 0) {
    return null;
  }

  const progress = todoProgress(todos);
  const hasTodoList = todos.length > 0;
  const hasCommands = commands.length > 0;
  const hasAnyCommand = hasCommands || Boolean(command);
  // 默认展开只跟待办清单有关：只有后台命令 / 终端时先收成单行摘要，
  // 由用户点开再看逐条明细（与 taskStatusBar 的交互契约一致）。
  const open = override ?? (hasTodoList && todos.length <= AUTO_EXPAND_LIMIT);
  const heading =
    hasTodoList && hasAnyCommand
      ? "任务与后台命令"
      : hasTodoList
        ? progress.current || "任务清单"
        : "后台命令运行中";

  return (
    <section
      className="lunac-task-status-bar"
      data-testid="chat-task-status-bar"
      data-open={open ? "true" : "false"}
      data-running={command || hasCommands ? "true" : "false"}
      data-command-count={commands.length}
      aria-label="任务状态"
    >
      <div className="lunac-task-status-bar__head">
        <span className="lunac-task-status-bar__mark" aria-hidden="true">
          {(command || hasCommands) && !hasTodoList ? (
            <svg
              width="12"
              height="12"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
            >
              <path d="M6 8l-3 4l3 4" />
              <path d="M18 8l3 4l-3 4" />
              <path d="M14 5l-4 14" />
            </svg>
          ) : (
            <svg
              width="12"
              height="12"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
            >
              <path d="M4 6h16" />
              <path d="M4 12h10" />
              <path d="M4 18h7" />
            </svg>
          )}
        </span>
        <span className="lunac-task-status-bar__current" title={heading}>
          {heading}
        </span>
        {hasTodoList ? (
          <span className="lunac-task-status-bar__count">
            {progress.done}/{progress.total}
          </span>
        ) : null}
        {hasCommands ? (
          <span
            className="lunac-task-status-bar__commands-count"
            data-testid="task-status-commands-count"
          >
            后台运行 {commands.length} 项
          </span>
        ) : null}
        {command ? (
          <span className="lunac-task-status-bar__command-pill" data-running="true">
            <span className="lunac-task-status-bar__pulse" aria-hidden="true" />
            <span
              className="lunac-task-status-bar__command-summary"
              title={command}
              data-testid="task-status-command-summary"
            >
              {summarizeCommand(command)}
            </span>
            {onStopCommand ? (
              <button
                type="button"
                className="lunac-task-status-bar__stop"
                aria-label="中止后台命令"
                data-testid="task-status-stop"
                onClick={() => onStopCommand()}
              >
                中止
              </button>
            ) : null}
          </span>
        ) : null}
        <span className="lunac-task-status-bar__spacer" />
        <button
          type="button"
          className="lunac-task-status-bar__toggle"
          aria-expanded={open}
          aria-label={open ? "收起任务清单" : "展开任务清单"}
          data-testid="task-status-toggle"
          onClick={() => setOverride(!open)}
        >
          <svg
            className="lunac-task-status-bar__chevron"
            width="11"
            height="11"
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
        </button>
      </div>
      {open ? (
        <div className="lunac-task-status-bar__body">
          {hasTodoList ? (
            <ul className="lunac-task-status-bar__list" data-testid="task-status-list">
              {todos.map((todo, position) => (
                <li
                  key={`${position}:${todo.content}`}
                  className="lunac-task-status-bar__item"
                  data-status={todo.status}
                  data-testid={`task-status-item-${todo.status}`}
                >
                  <span className="lunac-task-status-bar__icon" aria-hidden="true">
                    {todo.status === "completed" ? (
                      <svg
                        width="13"
                        height="13"
                        viewBox="0 0 24 24"
                        fill="none"
                        stroke="currentColor"
                        strokeWidth="2"
                        strokeLinecap="round"
                        strokeLinejoin="round"
                      >
                        <circle cx="12" cy="12" r="9" />
                        <path d="M8 12.4l2.7 2.6L16 9.6" />
                      </svg>
                    ) : todo.status === "in_progress" ? (
                      <svg
                        className="lunac-task-status-bar__spinner"
                        width="13"
                        height="13"
                        viewBox="0 0 24 24"
                        fill="none"
                        stroke="currentColor"
                        strokeWidth="2"
                        strokeLinecap="round"
                        strokeLinejoin="round"
                      >
                        <circle cx="12" cy="12" r="9" />
                        <path d="M21 12a9 9 0 0 0-9-9" />
                      </svg>
                    ) : (
                      <svg
                        width="13"
                        height="13"
                        viewBox="0 0 24 24"
                        fill="none"
                        stroke="currentColor"
                        strokeWidth="2"
                        strokeLinecap="round"
                        strokeLinejoin="round"
                      >
                        <circle cx="12" cy="12" r="9" />
                      </svg>
                    )}
                  </span>
                  <span className="lunac-task-status-bar__text">
                    {todo.status === "in_progress" ? todo.activeForm?.trim() || todo.content : todo.content}
                  </span>
                </li>
              ))}
            </ul>
          ) : null}
          {hasCommands ? (
            <ul className="lunac-task-status-bar__commands" data-testid="task-status-commands-list">
              {commands.map((item) => (
                <li
                  key={item.id}
                  className="lunac-task-status-bar__command-line"
                  data-kind={item.kind ?? "command"}
                  data-testid={`task-status-command-item-${item.id}`}
                >
                  <span className="lunac-task-status-bar__command-label">
                    {kindLabel(item.kind)}
                  </span>
                  <code className="lunac-task-status-bar__command-text" title={item.label}>
                    {summarizeCommand(item.label)}
                  </code>
                  <span
                    className="lunac-task-status-bar__elapsed"
                    data-testid={`task-status-command-elapsed-${item.id}`}
                  >
                    {formatCommandElapsed(item.startedAt, now)}
                  </span>
                  {onStopCommand ? (
                    <button
                      type="button"
                      className="lunac-task-status-bar__stop"
                      aria-label={`停止 ${item.label}`}
                      data-testid={`task-status-command-stop-${item.id}`}
                      onClick={() => onStopCommand(item.id)}
                    >
                      停止
                    </button>
                  ) : null}
                </li>
              ))}
            </ul>
          ) : null}
          {command ? (
            <div className="lunac-task-status-bar__command-line" data-testid="task-status-command-line">
              <span className="lunac-task-status-bar__command-label">后台命令</span>
              <code className="lunac-task-status-bar__command-text">{command}</code>
            </div>
          ) : null}
        </div>
      ) : null}
    </section>
  );
}

/**
 * 挂在输入框上方每秒跳动：用 memo 隔开宿主因键入文字触发的重渲染，避免整个
 * 任务条（含后台命令计时）跟着输入框每个字符重画一遍。
 */
export const TaskStatusBar = memo(TaskStatusBarView);

