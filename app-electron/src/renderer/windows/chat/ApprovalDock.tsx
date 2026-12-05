/**
 * In-place approvals (EM-09): tool command cards plus the multi-page
 * `AskUserQuestion` flow. Stop stays visible while a request is pending.
 */

import { useState } from "react";

export type ApprovalDecision = "allow" | "deny";

export interface ToolApproval {
  id: string;
  kind: "tool";
  title: string;
  command?: string;
  description?: string;
}

export interface QuestionOption {
  id: string;
  label: string;
  description?: string;
}

export interface QuestionPage {
  id: string;
  title: string;
  options: QuestionOption[];
  multiple?: boolean;
}

export interface QuestionApproval {
  id: string;
  kind: "question";
  title: string;
  pages: QuestionPage[];
}

export type ApprovalRequest = ToolApproval | QuestionApproval;

export interface ApprovalDockProps {
  requests: ApprovalRequest[];
  running?: boolean;
  onSubmit?: (
    requestId: string,
    decision: ApprovalDecision,
    updatedInput?: Record<string, unknown>,
  ) => void;
  onStop?: () => void;
}

function StopButton({ onStop, running }: { onStop?: () => void; running: boolean }) {
  if (!onStop) {
    return null;
  }
  return (
    <button
      type="button"
      className="lunac-approval__stop"
      aria-label="停止"
      data-running={running ? "true" : "false"}
      onClick={onStop}
    >
      停止
    </button>
  );
}

function ToolCard({
  request,
  onSubmit,
  onStop,
  running,
}: {
  request: ToolApproval;
  onSubmit?: ApprovalDockProps["onSubmit"];
  onStop?: () => void;
  running: boolean;
}) {
  return (
    <section className="lunac-approval" data-kind="tool" data-request-id={request.id}>
      <header className="lunac-approval__title">{request.title}</header>
      {request.command ? <pre className="lunac-approval__command">{request.command}</pre> : null}
      {request.description ? (
        <p className="lunac-approval__description">{request.description}</p>
      ) : null}
      <div className="lunac-approval__actions">
        <button
          type="button"
          className="lunac-approval__deny"
          onClick={() => onSubmit?.(request.id, "deny")}
        >
          拒绝
        </button>
        <button
          type="button"
          className="lunac-approval__allow"
          onClick={() => onSubmit?.(request.id, "allow")}
        >
          允许
        </button>
        <StopButton onStop={onStop} running={running} />
      </div>
    </section>
  );
}

function QuestionCard({
  request,
  onSubmit,
  onStop,
  running,
}: {
  request: QuestionApproval;
  onSubmit?: ApprovalDockProps["onSubmit"];
  onStop?: () => void;
  running: boolean;
}) {
  const [pageIndex, setPageIndex] = useState(0);
  const [answers, setAnswers] = useState<Record<string, string[]>>({});
  const page = request.pages[pageIndex];
  if (!page) {
    return null;
  }
  const selected = answers[page.id] ?? [];
  const last = pageIndex === request.pages.length - 1;

  const toggle = (optionId: string) => {
    setAnswers((current) => {
      const existing = current[page.id] ?? [];
      const next = page.multiple
        ? existing.includes(optionId)
          ? existing.filter((id) => id !== optionId)
          : [...existing, optionId]
        : [optionId];
      return { ...current, [page.id]: next };
    });
  };

  return (
    <section className="lunac-approval" data-kind="question" data-request-id={request.id}>
      <header className="lunac-approval__title">{request.title}</header>
      <div className="lunac-approval__page">
        <span className="lunac-approval__page-title">{page.title}</span>
        <span className="lunac-approval__page-index">
          {pageIndex + 1} / {request.pages.length}
        </span>
      </div>
      <div className="lunac-approval__options" role="group" aria-label={page.title}>
        {page.options.map((option) => (
          <button
            key={option.id}
            type="button"
            className="lunac-approval__option"
            aria-pressed={selected.includes(option.id)}
            data-active={selected.includes(option.id) ? "true" : "false"}
            onClick={() => toggle(option.id)}
          >
            <span className="lunac-approval__option-label">{option.label}</span>
            {option.description ? (
              <span className="lunac-approval__option-desc">{option.description}</span>
            ) : null}
          </button>
        ))}
      </div>
      <div className="lunac-approval__actions">
        <button
          type="button"
          className="lunac-approval__back"
          disabled={pageIndex === 0}
          onClick={() => setPageIndex((index) => Math.max(0, index - 1))}
        >
          上一页
        </button>
        {last ? (
          <button
            type="button"
            className="lunac-approval__allow"
            disabled={selected.length === 0}
            onClick={() => onSubmit?.(request.id, "allow", { answers })}
          >
            提交
          </button>
        ) : (
          <button
            type="button"
            className="lunac-approval__allow"
            onClick={() => setPageIndex((index) => Math.min(request.pages.length - 1, index + 1))}
          >
            下一页
          </button>
        )}
        <StopButton onStop={onStop} running={running} />
      </div>
    </section>
  );
}

export function ApprovalDock({ requests, running = false, onSubmit, onStop }: ApprovalDockProps) {
  if (requests.length === 0) {
    return null;
  }
  return (
    <div className="lunac-approval-dock" aria-label="审批">
      {requests.map((request) =>
        request.kind === "tool" ? (
          <ToolCard
            key={request.id}
            request={request}
            onSubmit={onSubmit}
            onStop={onStop}
            running={running}
          />
        ) : (
          <QuestionCard
            key={request.id}
            request={request}
            onSubmit={onSubmit}
            onStop={onStop}
            running={running}
          />
        ),
      )}
    </div>
  );
}
