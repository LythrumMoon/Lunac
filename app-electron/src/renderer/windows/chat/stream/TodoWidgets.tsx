/**
 * Todo surfaces: TodoWrite normalization, the docked task bar and the inline
 * checklist card rendered inside an assistant turn.
 *
 * Extracted verbatim from ChatStream.tsx (Slice M3) as a pure structural
 * split; every moved symbol keeps its original name, signature and body.
 */

import { useState } from "react";

export type TodoPriority = "high" | "normal" | "low";

export interface TodoItem {
  id?: string;
  content: string;
  status: "pending" | "in_progress" | "completed";
  activeForm?: string;
  priority?: TodoPriority;
  blockedBy?: string[];
  note?: string;
  /** 顶层自然语言阶段总结（挂在首条，向后兼容 chat.db 序列化）。 */
  summary?: string;
}

/** Normalize `TodoWrite` input into the compact task bar / Runboard model. */
export function todosFromToolInput(input: Record<string, unknown>): TodoItem[] {
  const source = Array.isArray(input.todos) ? input.todos : [];
  const listSummary =
    typeof input.summary === "string" && input.summary.trim() ? input.summary.trim() : undefined;
  const todos: TodoItem[] = [];
  for (const entry of source) {
    if (!entry || typeof entry !== "object") {
      continue;
    }
    const record = entry as Record<string, unknown>;
    const content = typeof record.content === "string" ? record.content.trim() : "";
    if (!content) {
      continue;
    }
    const status =
      record.status === "completed" || record.status === "in_progress"
        ? record.status
        : "pending";
    const rawPriority = typeof record.priority === "string" ? record.priority.trim().toLowerCase() : "";
    const priority: TodoPriority | undefined =
      rawPriority === "high" || rawPriority === "normal" || rawPriority === "low"
        ? rawPriority
        : undefined;
    const rawBlocked = Array.isArray(record.blocked_by)
      ? record.blocked_by
      : Array.isArray(record.blockedBy)
        ? record.blockedBy
        : [];
    const blockedBy = rawBlocked
      .filter((v): v is string => typeof v === "string" && v.trim().length > 0)
      .map((v) => v.trim());
    todos.push({
      id: typeof record.id === "string" && record.id.trim() ? record.id.trim() : undefined,
      content,
      status,
      activeForm: typeof record.activeForm === "string" ? record.activeForm : undefined,
      priority,
      blockedBy: blockedBy.length > 0 ? blockedBy : undefined,
      note: typeof record.note === "string" && record.note.trim() ? record.note.trim() : undefined,
      summary: todos.length === 0 ? listSummary : undefined,
    });
  }
  return todos;
}

/**
 * Progress + current task for the compact todo bar header.
 */
export function todoProgress(todos: readonly TodoItem[]): {
  done: number;
  total: number;
  current: string;
} {
  let done = 0;
  let current = "";
  for (const todo of todos) {
    if (todo.status === "completed") {
      done += 1;
    } else if (todo.status === "in_progress" && !current) {
      current = todo.activeForm?.trim() || todo.content;
    }
  }
  if (!current) {
    const next = todos.find((todo) => todo.status === "pending");
    current = next ? next.content : done === todos.length ? "全部完成" : "";
  }
  return { done, total: todos.length, current };
}

export interface TodoBarProps {
  todos: readonly TodoItem[];
  open?: boolean;
  defaultOpen?: boolean;
  onOpenChange?: (open: boolean) => void;
  onDismiss?: () => void;
}

/**
 * Compact collapsible task bar docked above the composer. Status marks are
 * inline SVG; no emoji, no native select.
 */
export function TodoBar({ todos, open, defaultOpen = false, onOpenChange, onDismiss }: TodoBarProps) {
  const [internalOpen, setInternalOpen] = useState(defaultOpen);
  const expanded = open ?? internalOpen;
  if (todos.length === 0) {
    return null;
  }
  const progress = todoProgress(todos);
  const toggle = () => {
    const next = !expanded;
    if (open === undefined) {
      setInternalOpen(next);
    }
    onOpenChange?.(next);
  };
  return (
    <section
      className="lunac-todo-bar"
      data-testid="todo-bar"
      data-open={expanded ? "true" : "false"}
      aria-label="任务进度"
    >
      <div className="lunac-todo-bar__head">
        <span className="lunac-todo-bar__mark" aria-hidden="true">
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
        </span>
        <button
          type="button"
          className="lunac-todo-bar__toggle"
          aria-expanded={expanded}
          aria-label={`任务进度 ${progress.done} / ${progress.total}`}
          onClick={toggle}
        >
          <span className="lunac-todo-bar__current" title={progress.current}>
            {progress.current || "任务"}
          </span>
          <span className="lunac-todo-bar__count">
            {progress.done} / {progress.total}
          </span>
          <svg
            className="lunac-todo-bar__chevron"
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
        </button>
        {onDismiss ? (
          <button
            type="button"
            className="lunac-todo-bar__dismiss"
            aria-label="收起任务进度"
            onClick={onDismiss}
          >
            <svg
              width="11"
              height="11"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              aria-hidden="true"
            >
              <path d="M6 6l12 12" />
              <path d="M18 6L6 18" />
            </svg>
          </button>
        ) : null}
      </div>
      {expanded ? (
        <ul className="lunac-todo-bar__list">
          {todos.map((todo, position) => (
            <li
              key={`${position}:${todo.content}`}
              className="lunac-todo-bar__item"
              data-status={todo.status}
            >
              <span className="lunac-todo-bar__icon" aria-hidden="true">
                {todo.status === "completed" ? (
                  <svg
                    width="12"
                    height="12"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="2.4"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                  >
                    <path d="M4 12l5 5L20 6" />
                  </svg>
                ) : todo.status === "in_progress" ? (
                  <svg
                    width="12"
                    height="12"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="2"
                    strokeLinecap="round"
                  >
                    <circle cx="12" cy="12" r="8" strokeDasharray="3 3" />
                    <path d="M12 8v4l3 2" />
                  </svg>
                ) : (
                  <svg
                    width="12"
                    height="12"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="2"
                  >
                    <circle cx="12" cy="12" r="8" />
                  </svg>
                )}
              </span>
              <span className="lunac-todo-bar__text">{todo.content}</span>
            </li>
          ))}
        </ul>
      ) : null}
    </section>
  );
}

/** Inline checklist icon: filled tick, animated ring, or open ring. */
function InlineTodoIcon({ status }: { status: TodoItem["status"] }) {
  if (status === "completed") {
    return (
      <svg
        width="13"
        height="13"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="2.4"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
      >
        <circle cx="12" cy="12" r="9" />
        <path d="M8 12.5l2.5 2.5L16 9.5" />
      </svg>
    );
  }
  if (status === "in_progress") {
    return (
      <svg
        className="lunac-inline-todo__spinner"
        width="13"
        height="13"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="2.2"
        strokeLinecap="round"
        aria-hidden="true"
      >
        <circle cx="12" cy="12" r="9" opacity="0.28" />
        <path d="M21 12a9 9 0 0 0-9-9" />
      </svg>
    );
  }
  return (
    <svg
      width="13"
      height="13"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      aria-hidden="true"
    >
      <circle cx="12" cy="12" r="9" />
    </svg>
  );
}

export interface InlineTodoCardProps {
  todos: readonly TodoItem[];
  /** True while the owning turn is still streaming. */
  streaming?: boolean;
  /** Overrides the automatic expand/collapse decision (used for the toggle). */
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
}

/**
 * Antigravity-style step card rendered INLINE inside the assistant turn.
 *
 * Expanded by default while the turn streams (top capsule shows `n/m 步` with a
 * live spinner plus the full checklist); once the turn finishes it collapses to
 * a single compact capsule right in the conversation stream, and clicking that
 * capsule re-opens it to review the past steps.
 */
export function InlineTodoCard({ todos, streaming = false, open, onOpenChange }: InlineTodoCardProps) {
  const [internalOpen, setInternalOpen] = useState<boolean | null>(null);
  if (todos.length === 0) {
    return null;
  }
  const progress = todoProgress(todos);
  const expanded = open ?? internalOpen ?? streaming;
  const toggle = () => {
    const next = !expanded;
    if (open === undefined) {
      setInternalOpen(next);
    }
    onOpenChange?.(next);
  };
  const done = progress.done === progress.total;
  const capsule = streaming
    ? `${progress.done}/${progress.total} 步`
    : `已完成 ${progress.done}/${progress.total} 步`;
  return (
    <section
      className="lunac-inline-todo"
      data-testid="inline-todo"
      data-open={expanded ? "true" : "false"}
      data-streaming={streaming ? "true" : "false"}
      aria-label="任务步骤"
    >
      <button
        type="button"
        className="lunac-inline-todo__capsule"
        aria-expanded={expanded}
        aria-label={`${capsule}${progress.current ? ` · ${progress.current}` : ""}`}
        onClick={toggle}
      >
        <span className="lunac-inline-todo__capsule-icon" aria-hidden="true">
          {streaming && !done ? (
            <svg
              className="lunac-inline-todo__spinner"
              width="12"
              height="12"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2.4"
              strokeLinecap="round"
            >
              <circle cx="12" cy="12" r="9" opacity="0.28" />
              <path d="M21 12a9 9 0 0 0-9-9" />
            </svg>
          ) : (
            <svg
              width="12"
              height="12"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2.2"
              strokeLinecap="round"
              strokeLinejoin="round"
            >
              <path d="M4 12.5l5 5L20 6.5" />
            </svg>
          )}
        </span>
        <span className="lunac-inline-todo__capsule-count">{capsule}</span>
        <svg
          className="lunac-inline-todo__chevron"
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
      {expanded ? (
        <ul className="lunac-inline-todo__list">
          {todos.map((todo, position) => (
            <li
              key={`${position}:${todo.content}`}
              className="lunac-inline-todo__item"
              data-status={todo.status}
            >
              <span className="lunac-inline-todo__icon" aria-hidden="true">
                <InlineTodoIcon status={todo.status} />
              </span>
              <span className="lunac-inline-todo__text">
                {todo.status === "in_progress" ? todo.activeForm?.trim() || todo.content : todo.content}
              </span>
            </li>
          ))}
        </ul>
      ) : null}
    </section>
  );
}
