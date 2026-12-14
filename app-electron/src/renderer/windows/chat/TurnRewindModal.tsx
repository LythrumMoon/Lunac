/**
 * M8 dual-snapshot rewind preview / confirm dialog.
 *
 * The daemon owns the two halves of a turn (`chat` + `files`). This dialog only
 * asks for a dry run first, shows exactly what would be truncated / restored,
 * then performs the real rewind. Every mode switch re-fetches its own preview
 * because `files_only` reports no file diffs and `chat_only` reports no
 * transcript truncation.
 */

import { useEffect, useMemo, useState } from "react";

import type {
  RewindFileDiff,
  RewindMode,
  RewindPreview,
  RewindSessionRequest,
  RewindSessionResult,
} from "../../api/daemonClient";

/** Minimal client surface the dialog needs; `DaemonClient` satisfies it. */
export interface TurnRewindClient {
  rewindSession(
    sessionId: string,
    request: RewindSessionRequest,
    signal?: AbortSignal,
  ): Promise<RewindPreview | RewindSessionResult>;
}

export interface TurnRewindModalProps {
  open: boolean;
  /** Session the rewind applies to. */
  sessionId: string;
  /** 1-based turn number the daemon expects. */
  turn: number;
  client: TurnRewindClient | null;
  onClose: () => void;
  /** Fired after `dryRun: false` succeeds, before the dialog closes. */
  onConfirmed?: (result: RewindSessionResult) => void;
}

export const REWIND_MODES: ReadonlyArray<{
  value: RewindMode;
  label: string;
  hint: string;
}> = [
  { value: "chat_only", label: "仅回滚对话", hint: "截断更晚的消息与轮次" },
  { value: "files_only", label: "仅恢复文件", hint: "按快照写回工作区文件" },
  { value: "both", label: "对话与文件同时回滚", hint: "两侧一起回到该轮" },
];

/** Friendly, non-technical copy for a failed preview request. */
export function rewindErrorMessage(error: unknown): string {
  const status =
    error && typeof error === "object" && "status" in error
      ? (error as { status?: unknown }).status
      : undefined;
  if (status === 404) {
    return "这一轮没有可用的快照，暂时无法回滚。";
  }
  if (status === 400) {
    return "这一轮的快照信息不完整，暂时无法回滚。";
  }
  return "读取回滚预览失败，请稍后重试。";
}

function fileStatus(diff: RewindFileDiff): "A" | "M" | "D" {
  // `existedTarget` describes the snapshot side: absent there means the rewind
  // deletes the current file. A snapshot file that is missing now is re-added.
  if (!diff.existedTarget) {
    return "D";
  }
  if (!diff.currentSha256) {
    return "A";
  }
  return "M";
}

export function fileBasename(path: string): string {
  const parts = (path ?? "").replace(/\\/g, "/").split("/").filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

const STATUS_LABEL: Record<"A" | "M" | "D", string> = {
  A: "新增",
  M: "修改",
  D: "删除",
};

export function TurnRewindModal({
  open,
  sessionId,
  turn,
  client,
  onClose,
  onConfirmed,
}: TurnRewindModalProps) {
  const [mode, setMode] = useState<RewindMode>("both");
  const [preview, setPreview] = useState<RewindPreview | null>(null);
  const [loading, setLoading] = useState(false);
  const [previewError, setPreviewError] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [submitError, setSubmitError] = useState("");

  // A fresh target always starts from the full `both` preview.
  useEffect(() => {
    if (!open) {
      return;
    }
    setMode("both");
    setPreview(null);
    setPreviewError("");
    setSubmitError("");
  }, [open, sessionId, turn]);

  // Escape closes the dialog but never while the real rewind is in flight.
  useEffect(() => {
    if (!open) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !submitting) {
        event.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [open, onClose, submitting]);

  // Dry-run preview: re-run for every mode switch.
  useEffect(() => {
    if (!open || !client || !sessionId || turn < 1) {
      return;
    }
    let cancelled = false;
    setLoading(true);
    setPreviewError("");
    client
      .rewindSession(sessionId, { turn, mode, dryRun: true })
      .then((result) => {
        if (!cancelled) {
          setPreview(result);
        }
      })
      .catch((error: unknown) => {
        if (!cancelled) {
          setPreview(null);
          setPreviewError(rewindErrorMessage(error));
        }
      })
      .finally(() => {
        if (!cancelled) {
          setLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [open, client, sessionId, turn, mode]);

  const includesChat = mode === "chat_only" || mode === "both";
  const includesFiles = mode === "files_only" || mode === "both";
  const changedFiles = useMemo(
    () => (preview?.files ?? []).filter((file) => file.changed),
    [preview],
  );

  const confirm = () => {
    if (!client || !preview || submitting) {
      return;
    }
    setSubmitting(true);
    setSubmitError("");
    client
      .rewindSession(sessionId, { turn, mode, dryRun: false })
      .then((result) => {
        onConfirmed?.(result as RewindSessionResult);
        onClose();
      })
      .catch(() => {
        setSubmitError("回滚没有完成，当前会话未改动。请稍后重试。");
      })
      .finally(() => {
        setSubmitting(false);
      });
  };

  if (!open) {
    return null;
  }

  return (
    <div
      className="lunac-turn-rewind"
      data-testid="turn-rewind-modal"
      onClick={() => {
        if (!submitting) {
          onClose();
        }
      }}
    >
      <section
        className="lunac-turn-rewind__panel"
        role="dialog"
        aria-modal="true"
        aria-labelledby="turn-rewind-title"
        onClick={(event) => event.stopPropagation()}
      >
        <header className="lunac-turn-rewind__head">
          <div className="lunac-turn-rewind__heading">
            <div id="turn-rewind-title" className="lunac-turn-rewind__title">
              回滚到此轮
            </div>
            <div className="lunac-turn-rewind__subtitle">
              第 {turn} 轮 · 对话与文件双快照
            </div>
          </div>
          <button
            type="button"
            className="lunac-turn-rewind__close"
            aria-label="关闭回滚弹窗"
            onClick={onClose}
          >
            <svg
              width="14"
              height="14"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.8"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <path d="M6 6l12 12M18 6L6 18" />
            </svg>
          </button>
        </header>

        <div className="lunac-turn-rewind__modes" role="radiogroup" aria-label="回滚范围">
          {REWIND_MODES.map((option) => (
            <button
              key={option.value}
              type="button"
              role="radio"
              aria-checked={mode === option.value}
              className="lunac-turn-rewind__mode"
              data-active={mode === option.value ? "true" : "false"}
              data-testid={`rewind-mode-${option.value}`}
              onClick={() => setMode(option.value)}
            >
              <span className="lunac-turn-rewind__mode-label">{option.label}</span>
              <span className="lunac-turn-rewind__mode-hint">{option.hint}</span>
            </button>
          ))}
        </div>

        <div className="lunac-turn-rewind__body">
          {previewError ? (
            <div
              className="lunac-turn-rewind__error"
              role="alert"
              data-testid="turn-rewind-error"
            >
              {previewError}
            </div>
          ) : loading || !preview ? (
            <div className="lunac-turn-rewind__loading" data-testid="turn-rewind-loading">
              正在读取回滚预览...
            </div>
          ) : (
            <>
              <section className="lunac-turn-rewind__section">
                <div className="lunac-turn-rewind__section-title">对话</div>
                {includesChat ? (
                  <p
                    className="lunac-turn-rewind__summary"
                    data-testid="turn-rewind-chat-summary"
                  >
                    将移除 {preview.chat.messagesRemoved} 条对话消息，保留前{" "}
                    {preview.chat.targetTurns} 轮（当前 {preview.chat.currentTurns} 轮）。
                  </p>
                ) : (
                  <p className="lunac-turn-rewind__summary">
                    仅恢复文件，对话记录保持不变。
                  </p>
                )}
              </section>

              <section className="lunac-turn-rewind__section">
                <div className="lunac-turn-rewind__section-title">
                  文件
                  {includesFiles && changedFiles.length > 0 ? (
                    <span className="lunac-turn-rewind__count">
                      {changedFiles.length} 个受影响文件
                    </span>
                  ) : null}
                </div>
                {!includesFiles ? (
                  <p className="lunac-turn-rewind__summary">仅回滚对话，无文件变更。</p>
                ) : changedFiles.length === 0 ? (
                  <p
                    className="lunac-turn-rewind__summary"
                    data-testid="turn-rewind-no-files"
                  >
                    无文件变更
                  </p>
                ) : (
                  <ul className="lunac-turn-rewind__files" data-testid="turn-rewind-files">
                    {changedFiles.map((file) => {
                      const status = fileStatus(file);
                      return (
                        <li key={file.path} className="lunac-turn-rewind__file">
                          <span
                            className="lunac-turn-rewind__badge"
                            data-status={status}
                            title={STATUS_LABEL[status]}
                          >
                            {status}
                          </span>
                          <span className="lunac-turn-rewind__file-text">
                            <span className="lunac-turn-rewind__file-name">
                              {fileBasename(file.path)}
                            </span>
                            <span className="lunac-turn-rewind__file-path" title={file.path}>
                              {file.path}
                            </span>
                          </span>
                          <span className="lunac-turn-rewind__file-status">
                            {STATUS_LABEL[status]}
                          </span>
                        </li>
                      );
                    })}
                  </ul>
                )}
              </section>
            </>
          )}
        </div>

        {submitError ? (
          <div className="lunac-turn-rewind__error" role="alert">
            {submitError}
          </div>
        ) : null}

        <footer className="lunac-turn-rewind__foot">
          <span className="lunac-turn-rewind__guard">回滚前会自动保存保护快照</span>
          <button
            type="button"
            className="lunac-turn-rewind__action"
            disabled={submitting}
            onClick={onClose}
          >
            取消
          </button>
          <button
            type="button"
            className="lunac-turn-rewind__action"
            data-primary="true"
            data-testid="turn-rewind-confirm"
            disabled={Boolean(previewError) || loading || !preview || submitting}
            onClick={confirm}
          >
            {submitting ? "正在回滚..." : "确认回滚"}
          </button>
        </footer>
      </section>
    </div>
  );
}
