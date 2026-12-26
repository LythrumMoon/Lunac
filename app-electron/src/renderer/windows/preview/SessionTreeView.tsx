/**
 * 3-level collapsible session tree for the Preview workspace.
 *
 *   Level 1  session-wide summary title   (file-count badge, collapse arrow)
 *   Level 2  per-turn sub-title           (click = highlight / navigate)
 *   Level 3  files written in that turn   (A / M / D badge, +add / -del)
 *
 * Every level collapses independently, so a 30-turn session stays readable.
 * Only the active session starts expanded; the others stay folded. Sibling
 * turns share one indent, files step in once more — the same rhythm as the
 * file tree next to it, because these rows are a tree, not a timeline.
 *
 * Colours come from `--lunac-*` tokens only (`styles/tokens.css`); there is no
 * inline style and no emoji anywhere in here.
 */

import { useMemo, useState } from "react";

import type { SessionTreeNode, SummaryFile } from "../chat/sessionSummary";
import {
  diffLabel,
  fileCountLabel,
  initialExpansion,
  turnRowKey,
} from "../chat/sessionSummary";

export interface SessionTreeViewProps {
  nodes: readonly SessionTreeNode[];
  activeSessionId?: string | null;
  /**
   * Level-2 click. The row is highlighted locally AND handed to this callback
   * so the chat surface can scroll its own transcript to that turn.
   */
  onSelectTurn?: (sessionId: string, turnId: string) => void;
  /** Level-3 click: open the file (or its diff) in the preview pane. */
  onOpenFile?: (path: string, sessionId: string, turnId: string) => void;
  /**
   * F3：Level-3 的「在 Review 中定位」—— 打开该文件的 Review 视图并直接跳到
   * 后端算出的 `firstChangedLine`。不传则不渲染这个按钮。
   */
  onReviewFile?: (path: string, sessionId: string, turnId: string) => void;
  /** Level-1 click: switch the chat to that session. */
  onSelectSession?: (sessionId: string) => void;
  className?: string;
}

function Chevron({ open }: { open: boolean }) {
  return (
    <svg
      className="lunac-session-tree__chevron"
      data-open={open ? "true" : "false"}
      width="11"
      height="11"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2.2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M9 6l6 6l-6 6" />
    </svg>
  );
}

function FileIcon() {
  return (
    <svg
      className="lunac-session-tree__file-icon"
      width="11"
      height="11"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M6 3.5h7l5 5v12H6z" />
      <path d="M13 3.5v5h5" />
    </svg>
  );
}

/** `A` / `M` / `D` badge. The status letter is the label, never an emoji. */
function StatusBadge({ status }: { status: SummaryFile["status"] }) {
  return (
    <span className="lunac-session-tree__badge" data-status={status}>
      {status}
    </span>
  );
}

export function SessionTreeView({
  nodes,
  activeSessionId,
  onSelectTurn,
  onOpenFile,
  onReviewFile,
  onSelectSession,
  className,
}: SessionTreeViewProps) {
  const initial = useMemo(
    () => initialExpansion(nodes, activeSessionId),
    [nodes, activeSessionId],
  );
  /**
   * Two separate sets: opening a turn must not open its session and vice
   * versa. Seeded from `initialExpansion` once — the active session stays open
   * across re-renders rather than snapping shut when a turn streams in.
   */
  const [openSessions, setOpenSessions] = useState<Set<string>>(initial.sessions);
  const [openTurns, setOpenTurns] = useState<Set<string>>(initial.turns);
  const [pickedTurnKey, setPickedTurnKey] = useState<string>("");
  /**
   * The highlighted turn follows the live active session. A manual pick wins
   * only while it still belongs to that session, so switching conversations in
   * the rail never leaves an unrelated row highlighted.
   */
  const activeTurnKey = useMemo(() => {
    if (pickedTurnKey) {
      const [sessionId] = pickedTurnKey.split("::");
      if (!activeSessionId || sessionId === activeSessionId) {
        return pickedTurnKey;
      }
    }
    if (!activeSessionId) {
      return "";
    }
    // No manual pick yet: the newest turn of the active session is the one the
    // chat is showing, so that is the row that reads as current.
    const node = nodes.find((item) => item.id === activeSessionId);
    const last = node?.turns[node.turns.length - 1];
    return last ? turnRowKey(activeSessionId, last.id) : "";
  }, [pickedTurnKey, activeSessionId, nodes]);

  const toggleSession = (sessionId: string) => {
    setOpenSessions((current) => {
      const next = new Set(current);
      if (next.has(sessionId)) {
        next.delete(sessionId);
      } else {
        next.add(sessionId);
      }
      return next;
    });
  };

  const toggleTurn = (key: string) => {
    setOpenTurns((current) => {
      const next = new Set(current);
      if (next.has(key)) {
        next.delete(key);
      } else {
        next.add(key);
      }
      return next;
    });
  };

  if (nodes.length === 0) {
    return (
      <div className={["lunac-session-tree", className].filter(Boolean).join(" ")}>
        <div className="lunac-session-tree__empty">还没有会话</div>
      </div>
    );
  }

  return (
    <div className={["lunac-session-tree", className].filter(Boolean).join(" ")}>
      <div className="lunac-session-tree__head">
        <span className="lunac-session-tree__head-label">会话摘要</span>
        <span className="lunac-session-tree__head-count">{nodes.length}</span>
      </div>
      <div className="lunac-session-tree__body" role="tree" aria-label="会话摘要树">
        {nodes.map((node) => {
          const sessionOpen = openSessions.has(node.id);
          const isActive = node.id === activeSessionId;
          return (
            <div
              key={node.id}
              className="lunac-session-tree__session"
              role="treeitem"
              aria-expanded={sessionOpen ? "true" : "false"}
              aria-selected={isActive ? "true" : "false"}
              data-session-id={node.id}
              data-active={isActive ? "true" : "false"}
              data-open={sessionOpen ? "true" : "false"}
            >
              <div className="lunac-session-tree__row" data-level="1">
                <button
                  type="button"
                  className="lunac-session-tree__twisty"
                  aria-label={sessionOpen ? "折叠会话" : "展开会话"}
                  aria-expanded={sessionOpen ? "true" : "false"}
                  onClick={() => toggleSession(node.id)}
                >
                  <Chevron open={sessionOpen} />
                </button>
                <button
                  type="button"
                  className="lunac-session-tree__title"
                  title={node.title}
                  onClick={() => {
                    if (!sessionOpen) {
                      toggleSession(node.id);
                    }
                    onSelectSession?.(node.id);
                  }}
                >
                  {node.title}
                </button>
                <span className="lunac-session-tree__count" title={fileCountLabel(node.fileCount)}>
                  {fileCountLabel(node.fileCount)}
                </span>
              </div>
              {sessionOpen ? (
                <div className="lunac-session-tree__turns" role="group" aria-label={node.title}>
                  {node.turns.length === 0 ? (
                    <div className="lunac-session-tree__empty-turn">该会话还没有轮次</div>
                  ) : (
                    node.turns.map((turn) => {
                      const key = turnRowKey(node.id, turn.id);
                      const turnOpen = openTurns.has(key);
                      return (
                        <div
                          key={key}
                          className="lunac-session-tree__turn"
                          role="treeitem"
                          aria-expanded={turnOpen ? "true" : "false"}
                          aria-selected={activeTurnKey === key ? "true" : "false"}
                          data-turn-id={turn.id}
                          data-open={turnOpen ? "true" : "false"}
                          data-active={activeTurnKey === key ? "true" : "false"}
                        >
                          <div className="lunac-session-tree__row" data-level="2">
                            <button
                              type="button"
                              className="lunac-session-tree__twisty"
                              aria-label={turnOpen ? "折叠本轮文件" : "展开本轮文件"}
                              aria-expanded={turnOpen ? "true" : "false"}
                              onClick={() => toggleTurn(key)}
                            >
                              <Chevron open={turnOpen} />
                            </button>
                            <button
                              type="button"
                              className="lunac-session-tree__subtitle"
                              title={turn.title}
                              onClick={() => {
                                setPickedTurnKey(key);
                                onSelectTurn?.(node.id, turn.id);
                              }}
                            >
                              <span className="lunac-session-tree__turn-index">{turn.index}</span>
                              <span className="lunac-session-tree__subtitle-text">{turn.title}</span>
                            </button>
                            <span className="lunac-session-tree__count">
                              {turn.files.length > 0 ? turn.files.length : ""}
                            </span>
                          </div>
                          {turnOpen ? (
                            <div
                              className="lunac-session-tree__files"
                              role="group"
                              aria-label={turn.title}
                            >
                              {turn.files.length === 0 ? (
                                <div className="lunac-session-tree__empty-file">本轮没有修改文件</div>
                              ) : (
                                turn.files.map((file) => {
                                  const diff = diffLabel(file);
                                  return (
                                    <div
                                      key={`${key}::${file.path}`}
                                      className="lunac-session-tree__file-row"
                                    >
                                      <button
                                        type="button"
                                        className="lunac-session-tree__file"
                                        data-level="3"
                                        title={file.path}
                                        onClick={() =>
                                          onOpenFile?.(file.path, node.id, turn.id)
                                        }
                                      >
                                        <FileIcon />
                                        <span className="lunac-session-tree__file-name">
                                          {file.path.replace(/\\/g, "/").split("/").pop() ||
                                            file.path}
                                        </span>
                                        <StatusBadge status={file.status} />
                                        {diff ? (
                                          <span className="lunac-session-tree__diff">{diff}</span>
                                        ) : null}
                                      </button>
                                      {onReviewFile ? (
                                        <button
                                          type="button"
                                          className="lunac-session-tree__file-jump"
                                          data-testid="session-tree-review-jump"
                                          aria-label={`在 Review 中定位 ${file.path} 的第一处改动`}
                                          title="在 Review 中定位第一处改动"
                                          onClick={() =>
                                            onReviewFile(file.path, node.id, turn.id)
                                          }
                                        >
                                          <svg
                                            width="11"
                                            height="11"
                                            viewBox="0 0 24 24"
                                            fill="none"
                                            stroke="currentColor"
                                            strokeWidth="1.8"
                                            strokeLinecap="round"
                                            strokeLinejoin="round"
                                            aria-hidden="true"
                                          >
                                            <path d="M4 6h16M4 12h10M4 18h7" />
                                            <path d="M17 15l3 3l-3 3" />
                                          </svg>
                                        </button>
                                      ) : null}
                                    </div>
                                  );
                                })
                              )}
                            </div>
                          ) : null}
                        </div>
                      );
                    })
                  )}
                </div>
              ) : null}
            </div>
          );
        })}
      </div>
    </div>
  );
}
