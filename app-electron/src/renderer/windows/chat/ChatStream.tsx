/**
 * 1400px centered chat stream (EM-08).
 *
 * - completed turns are memoized by `turnId:revision`;
 * - the live tail is throttled to 60ms (~16fps) instead of a 60fps repaint;
 * - the stream only auto-loads earlier turns when the user scrolls upward to 0;
 * - hiding the stream or switching sessions unmounts the memoized list.
 */

import { useCallback, useContext, useEffect, useMemo, useRef, useState, type UIEvent } from "react";
import { ChatFindBar } from "./ChatFindBar";
import { MemoizedTurn } from "./stream/TurnView";
import { SelectionCapsule } from "./stream/UserMessage";
import { collectKnownPathsFromTurns, dispatchCardTarget, type CardTarget, type KnownPathTurnLike } from "./stream/cardTarget";
import { CHAT_READING_WIDTH, TurnHistoryActionsContext, shouldShowScrollBottom, type ChatSelection, type ChatStreamProps, type ResumableRunInfo } from "./stream/chatStreamTypes";
import { selectionFromRange } from "./stream/formatters";

import "../../styles/action-guard-notice.css";
// 气泡里的 `/指令` 胶囊与输入卡芯片栏共用同一套实现（见 ./slashCommandChips）。
export { UserCommandChip, renderUserCommandText } from "./slashCommandChips";
export type { TurnTerminalReason } from "../../stores/chatStore";

/* ------------------------------------------------------------------ */
/* Slice M3: the pure card-navigation, agent-event, todo, answer-card  */
/* and formatter helpers live in ./stream/*; they stay available from  */
/* this module through the re-exports below.                           */
/* ------------------------------------------------------------------ */

export type {
  CardTarget,
  CardTargetType,
  CardNavigationHandlers,
} from "./stream/cardTarget";
export {
  collectKnownPathsFromTurns,
  dispatchCardTarget,
  inferCardTarget,
  isPathInsideWorkspace,
  normalizeCardPath,
  resolveChatFilePath,
  workspaceAncestorDirectories,
} from "./stream/cardTarget";

export {
  SELECTION_EXCERPT_MAX,
  answerSuppressedByError,
  clipExcerpt,
  formatElapsed,
  formatTokenCount,
  normalizeSelectionText,
  selectionFromRange,
  splitCommandPaths,
} from "./stream/formatters";

export type { TodoItem, TodoBarProps, InlineTodoCardProps } from "./stream/TodoWidgets";
export {
  InlineTodoCard,
  TodoBar,
  todoProgress,
  todosFromToolInput,
} from "./stream/TodoWidgets";

export type { AnsweredQuestion } from "./stream/AnsweredQuestionCard";
export {
  AnsweredQuestionCard,
  answeredPreview,
  answeredQuestions,
  questionAnswerPairs,
} from "./stream/AnsweredQuestionCard";

export type {
  AgentEventKind,
  AgentEventPatch,
  ChatAction,
  ChatActionKind,
  ChatActionStatus,
} from "./stream/agentEventParsing";
export {
  actionLabelForTool,
  actionsFromAgentEvent,
  agentEventPatch,
  appendStreamedText,
  approvalRequestFromControl,
  cleanTarget,
  commandFromInput,
  eventHasToolUse,
  flattenToolResultText,
  formatActionSummary,
  legacyTextDelta,
  mergeChatActions,
  setChatTodoSink,
  summarizeThinking,
  toolResultsFromAgentEvent,
} from "./stream/agentEventParsing";

/* 切片 B1：抽离到 ./stream/* 的公开符号继续从本模块再导出。 */
export { ACTIVE_TAIL_THROTTLE_MS, CHAT_READING_WIDTH, READ_ONLY_HARD_GATE_SUMMARY, READ_ONLY_HARD_GATE_TAG, TurnHistoryActionsContext, isReadOnlyHardGateOutput, shouldShowScrollBottom, turnActions } from "./stream/chatStreamTypes";
export type { ActionStreamProps, ChatSelection, ChatStreamProps, ChatTurn, ChatTurnAttachment, ResumableRunInfo, TurnHistoryActions } from "./stream/chatStreamTypes";
export { CodeView, CommandLine } from "./stream/codeBlocks";
export type { CodeViewProps, CommandLineProps } from "./stream/codeBlocks";
export { ActionStream, useThrottledText } from "./stream/actionStream";
export { ChatErrorCard, TurnChangedFiles, TurnChangedFilesCompact, TurnWorkSummary, resolveBareFileNamesInMarkdown } from "./stream/turnSummary";
export type { ChatErrorCardProps, TurnChangedFilesProps, TurnWorkSummaryProps } from "./stream/turnSummary";
export { InStreamThinking, ModeSwitchNotice, TimelineStepNoteRow, TimelineThinkingPill } from "./stream/thinkingRows";
export type { InStreamThinkingProps, TimelineThinkingPillProps } from "./stream/thinkingRows";
export { ChatTimeline, TIMELINE_GROUP_TITLES, TimelineActionRow, TimelineFileChangeCard, coalesceConsecutiveThinking, groupTimelineSteps, summarizeTimelineCommand, timelineActionTitle, timelineStatusLabel, timelineStepIsLive, timelineSummaryLabel } from "./stream/ChatTimeline";
export type { ChatTimelineProps, TimelineGroup, TimelineGroupKind } from "./stream/ChatTimeline";
export { QUOTE_FLASH_ATTR, QUOTE_JUMP_HIGHLIGHT_CLASS, SelectionCapsule, USER_MESSAGE_COLLAPSE_CHARS, USER_MESSAGE_MAX_LINES, UserMessageText, jumpToQuotePassage, scrollToQuoteInContainer, shouldCollapseUserMessage } from "./stream/UserMessage";
export type { SelectionCapsuleProps } from "./stream/UserMessage";
export { ChatImageLightbox, LEGACY_ATTACHMENT_HEADER, TurnAttachments, isImageAttachmentPath, mergeTurnAttachments, readLocalImagePreview, splitLegacyAttachmentPrefix, useAttachmentThumbnail } from "./stream/turnAttachments";
export type { ChatImageLightboxProps, TurnAttachmentsProps } from "./stream/turnAttachments";

export interface InterruptedRunBarProps {
  run: ResumableRunInfo;
  resuming?: boolean;
  onResume: () => void;
  onDismiss: () => void;
}

/**
 * Compact resume bar for a turn the daemon lost mid-flight.
 *
 * The reported symptom: after a restart the newest conversation showed
 * 「已工作 · 2步」 over an empty answer with no way forward — the 400s command's
 * run id was gone and nothing offered to continue it. This bar is the entry
 * point: it names the step that was interrupted and re-attaches on one click.
 */
export function InterruptedRunBar({
  run,
  resuming = false,
  onResume,
  onDismiss,
}: InterruptedRunBarProps) {
  const step = run.lastStep?.trim() ?? "";
  return (
    <div className="lunac-interrupted-run" data-testid="interrupted-run-bar" role="status">
      <span className="lunac-interrupted-run__mark" aria-hidden="true" />
      <div className="lunac-interrupted-run__body">
        <div className="lunac-interrupted-run__title">检测到未完成的中断回合</div>
        <div className="lunac-interrupted-run__detail">
          {step ? `中断在：${step}` : "上一回合在执行途中被中断，可从这里继续。"}
        </div>
      </div>
      <div className="lunac-interrupted-run__actions">
        <button
          type="button"
          className="lunac-interrupted-run__action lunac-interrupted-run__action--primary"
          onClick={onResume}
          disabled={resuming}
        >
          {resuming ? "正在继续…" : "继续执行"}
        </button>
        <button
          type="button"
          className="lunac-interrupted-run__action"
          onClick={onDismiss}
          disabled={resuming}
        >
          忽略
        </button>
      </div>
    </div>
  );
}

export function ChatStream({
  sessionId,
  visible = true,
  turns,
  hasEarlier = false,
  loadingEarlier = false,
  onLoadEarlier,
  workspaceRoot = "",
  onOpenCard,
  onOpenCommand,
  onOpenFile,
  onOpenUrl,
  onOpenDiff,
  onOpenAttachmentFile,
  onCopy,
  onFork,
  onRewindTurn,
  onForkTurn,
  onRetryError,
  onOpenReview,
  onQuoteSelection,
  onSideChatSelection,
  onQuoteToMain,
  resumableRun = null,
  onResumeRun,
  onDismissResumableRun,
  resumingRun = false,
  runningCommands,
  onStopRunningCommand,
  onOpenTerminal,
}: ChatStreamProps) {
  const historyActions = useContext(TurnHistoryActionsContext);
  // Explicit props win (unit tests render the stream directly); the chat host
  // supplies the same callbacks through context, which `ChatWindow` does not
  // have to thread through its fixed prop list.
  const rewindTurn = onRewindTurn ?? historyActions?.onRewindTurn;
  const forkTurn = onForkTurn ?? historyActions?.onForkTurn;
  const scrollRef = useRef<HTMLDivElement>(null);
  const streamRef = useRef<HTMLDivElement>(null);
  const lastScrollTop = useRef(0);
  const [showBottom, setShowBottom] = useState(false);

  const lastTurnRevision = turns.length > 0 ? turns[turns.length - 1].revision : 0;

  /** 统一从当前滑动容器读取尺寸，复用同一个纯函数判断。 */
  const syncShowBottom = useCallback(
    (element: HTMLElement | null) => {
      setShowBottom(
        element
          ? shouldShowScrollBottom({
              hasTurns: turns.length > 0,
              scrollHeight: element.scrollHeight,
              clientHeight: element.clientHeight,
              scrollTop: element.scrollTop,
            })
          : false,
      );
    },
    [turns.length],
  );

  // 切换会话 / 轮次增删 / 最后一轮内容更新时立刻重算，空流或新会话直接置 false。
  useEffect(() => {
    syncShowBottom(scrollRef.current);
  }, [sessionId, turns.length, lastTurnRevision, syncShowBottom]);

  // 窗口尺寸变化（或预览分界线拖动）改变可视高度时同步重算。
  useEffect(() => {
    if (!visible) {
      return;
    }
    const element = scrollRef.current;
    if (!element || typeof ResizeObserver === "undefined") {
      return;
    }
    const observer = new ResizeObserver(() => syncShowBottom(element));
    observer.observe(element);
    return () => observer.disconnect();
  }, [visible, syncShowBottom]);
  const [epoch, setEpoch] = useState(0);
  const [selection, setSelection] = useState<
    (ChatSelection & { rect: { top: number; left: number; width: number } }) | null
  >(null);
  const selectionEnabled = Boolean(onQuoteSelection || onSideChatSelection);
  /** Batch C: every real path touched anywhere in this session. */
  const sessionKnownPaths = useMemo(
    () => collectKnownPathsFromTurns(turns as readonly KnownPathTurnLike[]),
    [turns],
  );

  useEffect(() => {
    // Switch/hide invalidates every memoized turn below this point.
    setEpoch((value) => value + 1);
  }, [sessionId, visible]);

  /**
   * Read the live selection, keep it only when it sits inside one `.lunac-chat-turn`,
   * and anchor the capsule just above its first line.
   */
  const readSelection = useCallback(() => {
    if (!selectionEnabled) {
      return;
    }
    const container = streamRef.current;
    const selectionObject = typeof window.getSelection === "function" ? window.getSelection() : null;
    if (!container || !selectionObject || selectionObject.isCollapsed) {
      setSelection(null);
      return;
    }
    const range = selectionObject.rangeCount > 0 ? selectionObject.getRangeAt(0) : null;
    const anchor = range?.commonAncestorContainer ?? null;
    if (!range || !anchor) {
      setSelection(null);
      return;
    }
    const anchorElement =
      anchor.nodeType === Node.ELEMENT_NODE ? (anchor as Element) : anchor.parentElement;
    const turnElement = anchorElement?.closest?.(".lunac-chat-turn") ?? null;
    if (!turnElement || !container.contains(turnElement)) {
      setSelection(null);
      return;
    }
    const turnId = turnElement.getAttribute("data-turn-id") ?? "";
    const position = turns.findIndex((turn) => turn.id === turnId);
    const turn = position >= 0 ? turns[position] : undefined;
    if (!turn) {
      setSelection(null);
      return;
    }
    const answerBody = turnElement.querySelector(".lunac-chat-turn__answer");
    const role: "user" | "assistant" =
      answerBody && answerBody.contains(range.commonAncestorContainer) ? "assistant" : "user";
    const next = selectionFromRange(range, turn.id, position + 1, role);
    if (!next) {
      setSelection(null);
      return;
    }
    const bounds = range.getBoundingClientRect?.();
    setSelection({
      ...next,
      rect: {
        top: bounds && Number.isFinite(bounds.top) ? bounds.top : 0,
        left: bounds && Number.isFinite(bounds.left) ? bounds.left : 0,
        width: bounds && Number.isFinite(bounds.width) ? bounds.width : 0,
      },
    });
  }, [selectionEnabled, turns]);

  // Live tracking: `selectionchange` covers keyboard/drag updates, `mouseup`
  // catches the release that ends a drag inside the stream.
  useEffect(() => {
    if (!selectionEnabled) {
      return;
    }
    const onMouseUp = () => readSelection();
    const ownerDocument = streamRef.current?.ownerDocument ?? (typeof document === "undefined" ? null : document);
    if (!ownerDocument) {
      return;
    }
    ownerDocument.addEventListener("mouseup", onMouseUp);
    ownerDocument.addEventListener("selectionchange", onMouseUp);
    return () => {
      ownerDocument.removeEventListener("mouseup", onMouseUp);
      ownerDocument.removeEventListener("selectionchange", onMouseUp);
    };
  }, [selectionEnabled, readSelection]);

  // Hide the capsule on Escape, on scroll, and on any outside mousedown.
  useEffect(() => {
    if (!selection) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setSelection(null);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [selection]);

  /**
   * 批次 1：Ctrl+L 对当前划词直接引用，不必先点胶囊。
   */
  useEffect(() => {
    if (!selectionEnabled || !onQuoteSelection) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (!(event.ctrlKey || event.metaKey) || event.altKey) {
        return;
      }
      if (event.key.toLowerCase() !== "l") {
        return;
      }
      readSelection();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [selectionEnabled, onQuoteSelection, readSelection]);

  /**
   * One router for every clickable card. A Preview host owns the final
   * file/directory/symbol/command/url routing; without one the legacy callbacks
   * keep working unchanged.
   */
  const navigateCard = useCallback(
    (target: CardTarget) => {
      dispatchCardTarget(target, {
        workspaceRoot,
        onOpenCard,
        onOpenFile,
        onOpenDiff,
        onOpenUrl,
        onOpenCommand,
      });
    },
    [workspaceRoot, onOpenCard, onOpenFile, onOpenDiff, onOpenUrl, onOpenCommand],
  );

  if (!visible) {
    return null;
  }

  const onScroll = (event: UIEvent<HTMLDivElement>) => {
    const element = event.currentTarget;
    const top = element.scrollTop;
    if (top <= 0 && top < lastScrollTop.current && hasEarlier && !loadingEarlier) {
      onLoadEarlier?.();
    }
    lastScrollTop.current = top;
    setShowBottom(
      shouldShowScrollBottom({
        hasTurns: turns.length > 0,
        scrollHeight: element.scrollHeight,
        clientHeight: element.clientHeight,
        scrollTop: top,
      }),
    );
    // The caption's anchor rect is page-space; scrolling invalidates it.
    setSelection(null);
  };

  const scrollToBottom = () => {
    const element = scrollRef.current;
    if (!element) {
      return;
    }
    if (typeof element.scrollTo === "function") {
      element.scrollTo({ top: element.scrollHeight, behavior: "smooth" });
    } else {
      element.scrollTop = element.scrollHeight;
    }
    lastScrollTop.current = element.scrollHeight;
    setShowBottom(false);
  };

  return (
    <div className="lunac-chat-stream-host">
      <ChatFindBar containerRef={streamRef} />
      <div
        className="lunac-chat-stream"
        data-session-id={sessionId}
        data-visible="true"
        ref={(node) => {
          scrollRef.current = node;
          streamRef.current = node;
        }}
        onScroll={onScroll}
        data-selection-capable={selectionEnabled ? "true" : "false"}
      >
      <div
        key={`${sessionId}:${epoch}`}
        className="lunac-chat-stream__inner"
        style={{ maxWidth: `${CHAT_READING_WIDTH}px` }}
      >
        {turns.map((turn, index) => (
          <MemoizedTurn
            // Key by turn id only: a revision bump (or the running → terminal
            // transition) is a prop refresh, not a new turn. Remounting would
            // throw away the timeline's user-opened state and force-fold it.
            key={turn.id}
            turn={turn}
            sessionId={sessionId}
            turnNumber={index + 1}
            sessionKnownPaths={sessionKnownPaths}
            onOpenFile={onOpenFile}
            onOpenUrl={onOpenUrl}
            onOpenDiff={onOpenDiff}
            onOpenCard={navigateCard}
            onOpenAttachmentFile={onOpenAttachmentFile}
            onCopy={onCopy}
            onFork={onFork}
            onRewindTurn={rewindTurn}
            onForkTurn={forkTurn}
            onRetryError={onRetryError}
            onOpenReview={onOpenReview}
            onQuoteToMain={onQuoteToMain}
            runningCommands={index === turns.length - 1 ? runningCommands : undefined}
            onStopRunningCommand={onStopRunningCommand}
            onOpenTerminal={onOpenTerminal}
          />
        ))}
        {/* Interrupted-turn resume entry point: docked under the last turn so it
            reads as part of the conversation that was cut off, not a toast. */}
        {resumableRun && (onResumeRun || onDismissResumableRun) ? (
          <InterruptedRunBar
            run={resumableRun}
            resuming={resumingRun}
            onResume={() => onResumeRun?.(resumableRun)}
            onDismiss={() => onDismissResumableRun?.(resumableRun)}
          />
        ) : null}
      </div>
      {selection && (onQuoteSelection || onSideChatSelection) ? (
        <SelectionCapsule
          excerpt={selection.excerpt}
          rect={selection.rect}
          onQuote={
            onQuoteSelection
              ? () => {
                  onQuoteSelection(selection);
                  setSelection(null);
                }
              : undefined
          }
          onSideChat={
            onSideChatSelection
              ? () => {
                  onSideChatSelection(selection);
                  setSelection(null);
                }
              : undefined
          }
          onDismiss={() => setSelection(null)}
        />
      ) : null}
      </div>
      {showBottom ? (
        <div className="lunac-chat-stream__bottom">
          <button
            type="button"
            className="lunac-chat-stream__bottom-button"
            aria-label="回到底部"
            title="回到底部"
            onClick={scrollToBottom}
          >
            <svg
              width="16"
              height="16"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
              focusable="false"
            >
              <path d="M12 5v14" />
              <path d="M6 13l6 6 6-6" />
            </svg>
          </button>
        </div>
      ) : null}
    </div>
  );
}
