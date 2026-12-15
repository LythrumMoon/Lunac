/**
 * In-place approvals (EM-09): tool command cards plus the multi-page
 * `AskUserQuestion` flow. Stop stays visible while a request is pending.
 *
 * Item 3: several pending tool requests collapse into one paginated card with
 * `< 1 / N >` controls, batch `全部通过` / `全部拒绝`, and a per-page
 * `单个不再提醒` action. Every batch action falls back to looping `onSubmit`
 * when the host does not pass a dedicated callback.
 */

import { useEffect, useState } from "react";

export type ApprovalDecision = "allow" | "deny";

/** Batch decision applied to every pending tool request at once. */
export type ApprovalDockBatchAction = "allow" | "deny";

export interface ToolApproval {
  id: string;
  kind: "tool";
  title: string;
  command?: string;
  description?: string;
  /** Extra key-value facts (file paths, patterns, network targets). */
  details?: ReadonlyArray<{ label: string; value: string }>;
  /** Marked by the agent's own analysis; shown as a warning, never a bypass. */
  dangerous?: boolean;
  /** R4 AskAlways: even the automatic approval mode must show this card. */
  forceUserConfirmation?: boolean;
  /** Slot that produced the request; auto-approval must answer the right slot. */
  slot?: string;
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
  slot?: string;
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
  /** Batch actions; a loop over `onSubmit` is used when they are absent. */
  onAllowAll?: () => void;
  onDenyAll?: () => void;
  /** Per-request "allow this and stop asking again". */
  onAllowAlways?: (requestId: string) => void;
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

/** `< 1 / N >` pagination controls shared by the tool card header. */
function Pager({
  index,
  total,
  onPrev,
  onNext,
}: {
  index: number;
  total: number;
  onPrev: () => void;
  onNext: () => void;
}) {
  return (
    <div className="lunac-approval__pager" role="group" aria-label="审批分页">
      <button
        type="button"
        className="lunac-approval__pagebtn"
        aria-label="上一条"
        disabled={index <= 0}
        onClick={onPrev}
      >
        ‹
      </button>
      <span className="lunac-approval__pageindicator" aria-label="当前审批">
        {index + 1} / {total}
      </span>
      <button
        type="button"
        className="lunac-approval__pagebtn"
        aria-label="下一条"
        disabled={index >= total - 1}
        onClick={onNext}
      >
        ›
      </button>
    </div>
  );
}

function ToolCard({
  request,
  onSubmit,
  onAllowAlways,
  onStop,
  running,
  page,
  batch,
}: {
  request: ToolApproval;
  onSubmit?: ApprovalDockProps["onSubmit"];
  onAllowAlways?: (requestId: string) => void;
  onStop?: () => void;
  running: boolean;
  /** Present only when more than one request is pending. */
  page?: { index: number; total: number };
  /** Batch summary + `< 1 / N >` + 全部通过/拒绝, folded into the card header. */
  batch?: {
    total: number;
    onPrev: () => void;
    onNext: () => void;
    onAllowAll: () => void;
    onDenyAll: () => void;
  };
}) {
  return (
    <section
      className="lunac-approval"
      data-kind="tool"
      data-request-id={request.id}
      data-dangerous={request.dangerous ? "true" : "false"}
      data-paginated={page ? "true" : "false"}
    >
      <div className="lunac-approval__bar">
        <header className="lunac-approval__title">{request.title}</header>
        <span className="lunac-approval__spacer" />
        {batch ? (
          <span className="lunac-approval__batchcount">{batch.total} 条待审批命令</span>
        ) : null}
        {batch ? (
          <Pager
            index={page ? page.index : 0}
            total={batch.total}
            onPrev={batch.onPrev}
            onNext={batch.onNext}
          />
        ) : null}
        {batch ? (
          <span className="lunac-approval__batch">
            <button
              type="button"
              className="lunac-approval__bulk lunac-approval__bulk--allow"
              onClick={batch.onAllowAll}
            >
              全部通过
            </button>
            <button
              type="button"
              className="lunac-approval__bulk lunac-approval__bulk--deny"
              onClick={batch.onDenyAll}
            >
              全部拒绝
            </button>
          </span>
        ) : null}
      </div>
      {request.dangerous ? (
        <p className="lunac-approval__danger">
          该操作被判定为高风险，请逐条确认后手动允许；这里没有免确认选项。
        </p>
      ) : null}
      {request.command ? (
        <pre className="lunac-approval__command" aria-label="完整命令">
          {request.command}
        </pre>
      ) : null}
      {request.details && request.details.length > 0 ? (
        <dl className="lunac-approval__details">
          {request.details.map((detail) => (
            <div key={`${detail.label}:${detail.value}`} className="lunac-approval__detail">
              <dt>{detail.label}</dt>
              <dd>{detail.value}</dd>
            </div>
          ))}
        </dl>
      ) : null}
      {request.description ? (
        <p className="lunac-approval__description">{request.description}</p>
      ) : null}
      <div className="lunac-approval__actions">
        <button
          type="button"
          className="lunac-approval__deny"
          onClick={() => onSubmit?.(request.id, "deny")}
        >
          {page ? "单个拒绝" : "拒绝"}
        </button>
        <button
          type="button"
          className="lunac-approval__allow"
          onClick={() => onSubmit?.(request.id, "allow")}
        >
          {page ? "单个允许" : "允许"}
        </button>
        <button
          type="button"
          className="lunac-approval__always"
          onClick={() =>
            onAllowAlways
              ? onAllowAlways(request.id)
              : onSubmit?.(request.id, "allow", { alwaysAllow: true })
          }
        >
          单个不再提醒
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
  const total = request.pages.length;
  // Auto-clamp so a shrinking page list never leaves an empty card.
  const safeIndex = Math.min(pageIndex, Math.max(0, total - 1));
  const page = request.pages[safeIndex];
  if (!page) {
    return null;
  }
  const selected = answers[page.id] ?? [];
  const last = safeIndex === total - 1;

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
          {safeIndex + 1} / {total}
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
          disabled={safeIndex === 0}
          onClick={() => setPageIndex(Math.max(0, safeIndex - 1))}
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
            onClick={() => setPageIndex(Math.min(total - 1, safeIndex + 1))}
          >
            下一页
          </button>
        )}
        <StopButton onStop={onStop} running={running} />
      </div>
    </section>
  );
}

export function ApprovalDock({
  requests,
  running = false,
  onSubmit,
  onStop,
  onAllowAll,
  onDenyAll,
  onAllowAlways,
}: ApprovalDockProps) {
  const [pageIndex, setPageIndex] = useState(0);
  const toolRequests = requests.filter(
    (request): request is ToolApproval => request.kind === "tool",
  );
  const otherRequests = requests.filter((request) => request.kind !== "tool");
  const paged = toolRequests.length > 1;

  // Requests disappear as they are decided, so the page index must clamp.
  useEffect(() => {
    if (pageIndex > toolRequests.length - 1) {
      setPageIndex(Math.max(0, toolRequests.length - 1));
    }
  }, [pageIndex, toolRequests.length]);

  if (requests.length === 0) {
    return null;
  }

  const allowAll = () => {
    if (onAllowAll) {
      onAllowAll();
      return;
    }
    for (const request of toolRequests) {
      onSubmit?.(request.id, "allow");
    }
  };
  const denyAll = () => {
    if (onDenyAll) {
      onDenyAll();
      return;
    }
    for (const request of toolRequests) {
      onSubmit?.(request.id, "deny");
    }
  };
  const allowAlways = (requestId: string) => {
    if (onAllowAlways) {
      onAllowAlways(requestId);
      return;
    }
    onSubmit?.(requestId, "allow", { alwaysAllow: true });
  };

  const safeIndex = Math.min(pageIndex, Math.max(0, toolRequests.length - 1));
  const visibleTools = paged ? toolRequests.slice(safeIndex, safeIndex + 1) : toolRequests;
  // Batch 1: the `N 条待审批命令 + < 1 / N > + 全部通过/拒绝` strip used to float
  // above the cards; it now lives in the card's own header row.
  const batch = paged
    ? {
        total: toolRequests.length,
        onPrev: () => setPageIndex(Math.max(0, safeIndex - 1)),
        onNext: () => setPageIndex(Math.min(toolRequests.length - 1, safeIndex + 1)),
        onAllowAll: allowAll,
        onDenyAll: denyAll,
      }
    : undefined;

  return (
    <div className="lunac-approval-dock" aria-label="审批" data-paginated={paged ? "true" : "false"}>
      {visibleTools.map((request) => (
        <ToolCard
          key={request.id}
          request={request}
          onSubmit={onSubmit}
          onAllowAlways={allowAlways}
          onStop={onStop}
          running={running}
          page={paged ? { index: safeIndex, total: toolRequests.length } : undefined}
          batch={batch}
        />
      ))}
      {otherRequests.map((request) => (
        <QuestionCard
          key={request.id}
          request={request as QuestionApproval}
          onSubmit={onSubmit}
          onStop={onStop}
          running={running}
        />
      ))}
    </div>
  );
}
