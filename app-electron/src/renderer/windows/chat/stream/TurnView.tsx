import { memo, useCallback, useMemo, useState } from "react";
import { coreModeLabel, restoreInlineReferences } from "../ChatInputCard";
import { ChatMarkdown } from "../ChatMarkdown";
import { TurnProcessCollapse } from "../TurnProcessCollapse";
import { exportAnswerHtml, exportAnswerMarkdown } from "../answerExport";
import { isFatalChatError } from "../errorClassification";
import { InStreamRunboard } from "./InStreamRunboard";
import type { RunningCommandItem } from "../TaskStatusBar";
import { collectKnownPathsFromTurns, inferCardTarget, resolveChatFilePath, type CardTarget, type KnownPathTurnLike } from "./cardTarget";
import { answerSuppressedByError, formatElapsed, formatTokenCount } from "./formatters";
import { ChatTimeline } from "./ChatTimeline";
import { UserMessageText } from "./UserMessage";
import { useThrottledText } from "./actionStream";
import { turnActions, type ChatTurn, type ChatTurnAttachment } from "./chatStreamTypes";
import { InStreamThinking, ModeSwitchNotice } from "./thinkingRows";
import { ChatImageLightbox, TurnAttachments, mergeTurnAttachments, splitLegacyAttachmentPrefix } from "./turnAttachments";
import { ChatErrorCard, EMPTY_KNOWN_PATHS, TurnChangedFiles, TurnWorkSummary, resolveBareFileNamesInMarkdown } from "./turnSummary";

interface TurnViewProps {
  turn: ChatTurn;
  sessionId: string;
  /** 1-based turn number sent to the daemon rewind / fork routes. */
  turnNumber: number;
  /** Batch C: session-wide real paths, keyed by lower-case basename. */
  sessionKnownPaths?: ReadonlyMap<string, string>;
  onOpenFile?: (path: string) => void;
  onOpenUrl?: (url: string) => void;
  onOpenDiff?: (path: string, line?: number) => void;
  onOpenCard?: (target: CardTarget) => void;
  onOpenAttachmentFile?: (path: string) => void;
  onCopy?: (turn: ChatTurn) => void;
  onFork?: (turn: ChatTurn) => void;
  onRewindTurn?: (turn: number, turnData: ChatTurn) => void;
  onForkTurn?: (turn: number, turnData: ChatTurn) => void;
  onRetryError?: () => void;
  /** 修复 2.1-A：`Review` 按钮 → 预览区 `Review` 标签页。 */
  onOpenReview?: (path?: string) => void;
  /** Batch 2B：侧对话「引用到主对话」回调；不传则不渲染按钮。 */
  onQuoteToMain?: (turn: ChatTurn) => void;
  /** 仅注入当前活跃回合的流内后台命令槽。 */
  runningCommands?: readonly RunningCommandItem[];
  onStopRunningCommand?: (toolUseId?: string) => void;
  onOpenTerminal?: () => void;
}

function TurnView({
  turn,
  turnNumber,
  sessionKnownPaths,
  onOpenFile,
  onOpenUrl,
  onOpenDiff,
  onOpenCard,
  onOpenAttachmentFile,
  onCopy,
  onFork,
  onRewindTurn,
  onForkTurn,
  onRetryError,
  onOpenReview,
  onQuoteToMain,
  runningCommands,
  onStopRunningCommand,
  onOpenTerminal,
}: TurnViewProps) {
  const answer = useThrottledText(turn.answer, !turn.completed);
  const actions = turnActions(turn);
  /** Batch C: real paths touched by this turn only, keyed by lower-case basename. */
  const turnKnownPaths = useMemo(
    () => collectKnownPathsFromTurns([turn as KnownPathTurnLike]),
    [turn],
  );
  const sessionPaths = sessionKnownPaths ?? EMPTY_KNOWN_PATHS;
  /** Batch C: restore a bare file name emitted by the model to its real path. */
  const resolveBarePath = useCallback(
    (path: string) => resolveChatFilePath(path, turnKnownPaths, sessionPaths),
    [turnKnownPaths, sessionPaths],
  );
  /** Batch C: the answer text with bare file names rewritten to real paths. */
  const linkedAnswer = useMemo(
    () => resolveBareFileNamesInMarkdown(answer, resolveBarePath),
    [answer, resolveBarePath],
  );
  /** Every file-shaped click becomes a typed `file` target when a host listens. */
  const openFileCard = useCallback(
    (path: string) => {
      const resolved = resolveBarePath(path);
      if (onOpenCard) {
        onOpenCard({ type: "file", target: resolved });
        return;
      }
      onOpenFile?.(resolved);
    },
    [onOpenCard, onOpenFile, resolveBarePath],
  );
  /** Markdown paths infer directory vs file; explicit cards pass `file`. */
  const openInferredCard = useCallback(
    (path: string) => {
      const resolved = resolveBarePath(path);
      if (onOpenCard) {
        onOpenCard(inferCardTarget(resolved));
        return;
      }
      onOpenFile?.(resolved);
    },
    [onOpenCard, onOpenFile, resolveBarePath],
  );
  const openDiffCard = useCallback(
    (path: string, line?: number) => {
      const resolved = resolveBarePath(path);
      if (onOpenCard) {
        onOpenCard({ type: "file", target: resolved, line });
        return;
      }
      onOpenDiff?.(resolved, line);
    },
    [onOpenCard, onOpenDiff, resolveBarePath],
  );
  const cleaned = splitLegacyAttachmentPrefix(turn.user ?? "");
  // 批次 3 / Quote-1：历史里那份 `user` 可能已被展开成 `> [引用] 原文`（发给模型
  // 的口径），气泡侧补回 `@` 令牌，重开会话也还是芯片、也能「跳转」。
  const bubbleText = restoreInlineReferences(cleaned.text);
  const attachments = mergeTurnAttachments(turn.attachments, cleaned.attachments);
  const [lightbox, setLightbox] = useState<ChatTurnAttachment | null>(null);
  const [copied, setCopied] = useState(false);
  const [exportOpen, setExportOpen] = useState(false);
  const [verifyOpen, setVerifyOpen] = useState(false);
  // Answer-toolbar stats: numbers + unit only, empty pills are omitted.
  const tokenText = formatTokenCount(turn.totalTokens ?? turn.tokens);
  const speedText =
    turn.tokensPerSec !== undefined && Number.isFinite(turn.tokensPerSec)
      ? `${turn.tokensPerSec.toFixed(1)} tok/s`
      : turn.tokensPerSecond !== undefined && Number.isFinite(turn.tokensPerSecond)
        ? `${turn.tokensPerSecond.toFixed(1)} tok/s`
        : "";
  const durationText = formatElapsed(turn.durationMs ?? turn.elapsedMs);
  const timelineSteps = turn.timelineSteps ?? [];
  const hasTimeline = timelineSteps.length > 0;
  /**
   * 修复 2.2-A：空暂停/中断回合不渲染底部操作栏（复制/回滚/分支/耗时），
   * 让视觉直接衔接下一条用户消息。判据是「没有任何实质产出」。
   */
  const emptyInterruptedTurn =
    (turn.terminalReason === "paused" ||
      turn.terminalReason === "stopped" ||
      turn.terminalReason === "exited") &&
    !turn.answer.trim() &&
    !(turn.actions?.length) &&
    !(turn.thinking ?? "").trim();
  // Only system-fatal errors render a retry card; recoverable tool errors stay
  // in the timeline and never suppress a valid assistant reply.
  const fatalError =
    turn.error && isFatalChatError(turn.error) ? turn.error : undefined;
  const showAnswer = !answerSuppressedByError(answer, fatalError);

  return (
    <article
      className="lunac-chat-turn"
      data-turn-id={turn.id}
      data-revision={turn.revision}
      data-completed={turn.completed ? "true" : "false"}
    >
      {turn.modeSwitchedFrom && turn.toolProfile ? (
        <ModeSwitchNotice mode={turn.toolProfile} toolCount={turn.toolCount} />
      ) : null}
      {attachments.length > 0 ? (
        <TurnAttachments
          attachments={attachments}
          onOpenImage={(attachment) => setLightbox(attachment)}
          onOpenFile={(path) => onOpenAttachmentFile?.(path)}
        />
      ) : null}
      {bubbleText ? (
        <div className="lunac-chat-turn__user">
          <UserMessageText text={bubbleText} />
        </div>
      ) : null}
      {lightbox ? (
        <ChatImageLightbox attachment={lightbox} onClose={() => setLightbox(null)} />
      ) : null}
      {hasTimeline ? null : (
        <InStreamThinking
          thinking={turn.thinking}
          completed={Boolean(turn.completed)}
          toolProfile={turn.toolProfile}
          // 修复 2.2-B：思考开始时刻 + 已定格耗时，实时秒数据此走。
          startedAt={turn.startedAtMs}
          elapsedMs={turn.durationMs ?? turn.elapsedMs}
        />
      )}
      {hasTimeline ? (
        <ChatTimeline
          steps={timelineSteps}
          running={!turn.completed}
          terminalReason={turn.terminalReason ?? (fatalError ? "error" : undefined)}
          durationMs={turn.durationMs ?? turn.elapsedMs}
          collapsible
          onOpenFile={openFileCard}
          onOpenDiff={openDiffCard}
          onOpenCard={onOpenCard}
          toolProfile={turn.toolProfile}
        />
      ) : null}
      {fatalError ? <ChatErrorCard error={fatalError} onRetry={onRetryError} /> : null}
      {turn.processCount && turn.processCount > 0 ? (
        <TurnProcessCollapse
          count={turn.processCount}
          coreBadge={turn.toolProfile ? coreModeLabel(turn.toolProfile) : undefined}
        >
          {turn.process}
        </TurnProcessCollapse>
      ) : null}
      {hasTimeline ? null : (
        <TurnWorkSummary
          actions={actions}
          running={!turn.completed}
          durationMs={turn.durationMs ?? turn.elapsedMs}
          onOpenDiff={openDiffCard}
          onOpenCard={onOpenCard}
        />
      )}
      {(turn.todos && turn.todos.length > 0) || (runningCommands && runningCommands.length > 0) ? (
        <InStreamRunboard
          todos={turn.todos}
          runningCommands={runningCommands}
          streaming={!turn.completed}
          onStopCommand={onStopRunningCommand}
          onOpenTerminal={onOpenTerminal}
        />
      ) : null}
      {showAnswer ? (
        <div className="lunac-chat-turn__answer">
          <ChatMarkdown
            text={linkedAnswer}
            onOpenFile={openInferredCard}
            onOpenUrl={(url) => {
              if (onOpenCard) {
                onOpenCard({ type: "url", target: url });
                return;
              }
              onOpenUrl?.(url);
            }}
          />
        </div>
      ) : null}
      {turn.verificationNote?.trim() ? (
        <div className="lunac-verify-bar" data-testid="turn-verification-bar">
          <button
            type="button"
            className="lunac-verify-bar__head"
            aria-expanded={verifyOpen}
            onClick={() => setVerifyOpen((v) => !v)}
          >
            <span className="lunac-verify-bar__badge">
              <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                <polyline points="20 6 9 17 4 12" />
              </svg>
              <span>收尾核验</span>
            </span>
            <span className="lunac-verify-bar__preview">
              {turn.verificationNote.trim().replace(/\s+/g, " ").slice(0, 96)}
            </span>
            <span className="lunac-verify-bar__toggle">{verifyOpen ? "收起" : "展开"}</span>
          </button>
          {verifyOpen ? (
            <div className="lunac-verify-bar__body">
              <ChatMarkdown
                text={turn.verificationNote}
                onOpenFile={openInferredCard}
                onOpenUrl={(url) => {
                  if (onOpenCard) {
                    onOpenCard({ type: "url", target: url });
                    return;
                  }
                  onOpenUrl?.(url);
                }}
              />
            </div>
          ) : null}
        </div>
      ) : null}
      {turn.files && turn.files.length > 0 ? (
        <TurnChangedFiles
          files={turn.files}
          onOpenFile={openFileCard}
          onOpenReview={onOpenReview}
        />
      ) : null}
      {turn.completed && !emptyInterruptedTurn ? (
        <footer className="lunac-chat-turn__toolbar" data-testid="turn-toolbar" role="toolbar" aria-label="回答操作">
          <button
            type="button"
            className="lunac-chat-turn__tool lunac-chat-turn__tool--labeled"
            aria-label="复制"
            title="复制"
            onClick={() => {
              onCopy?.(turn);
              setCopied(true);
              window.setTimeout(() => setCopied(false), 1500);
            }}
          >
            {copied ? (
              <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.1" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                <polyline points="20 6 9 17 4 12" />
              </svg>
            ) : (
              <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                <rect x="9" y="9" width="11" height="11" rx="2" />
                <path d="M5 15V5a2 2 0 0 1 2-2h8" />
              </svg>
            )}
            <span>{copied ? "已复制" : "复制"}</span>
          </button>
          {onForkTurn ? null : (
            <button
              type="button"
              className="lunac-chat-turn__tool"
              aria-label="分支"
              title="分支"
              onClick={() => onFork?.(turn)}
            >
              <svg
                width="13"
                height="13"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="1.8"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <circle cx="6" cy="5" r="2.2" />
                <circle cx="6" cy="19" r="2.2" />
                <circle cx="18" cy="9" r="2.2" />
                <path d="M6 7.2v9.6" />
                <path d="M18 11.2c0 3-2.4 4.4-5.4 4.8" />
              </svg>
            </button>
          )}
          {onRewindTurn ? (
            <button
              type="button"
              className="lunac-chat-turn__tool lunac-chat-turn__tool--labeled"
              aria-label="回滚到此轮"
              title="回滚到此轮"
              data-testid="turn-rewind-btn"
              onClick={() => onRewindTurn(turnNumber, turn)}
            >
              <svg
                width="13"
                height="13"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="1.8"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <path d="M9 14L4 9l5-5" />
                <path d="M4 9h9.5a5.5 5.5 0 0 1 0 11H8" />
              </svg>
              <span>回滚</span>
            </button>
          ) : null}
          {onForkTurn ? (
            <button
              type="button"
              className="lunac-chat-turn__tool lunac-chat-turn__tool--labeled"
              aria-label="从此轮分支"
              title="从此轮分支"
              data-testid="turn-fork-btn"
              onClick={() => onForkTurn(turnNumber, turn)}
            >
              <svg
                width="13"
                height="13"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="1.8"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <circle cx="6" cy="5" r="2.2" />
                <circle cx="6" cy="19" r="2.2" />
                <circle cx="18" cy="9" r="2.2" />
                <path d="M6 7.2v9.6" />
                <path d="M18 11.2c0 3-2.4 4.4-5.4 4.8" />
              </svg>
              <span>分支</span>
            </button>
          ) : null}
          {turn.answer.trim() ? (
            <div className="lunac-export-menu">
              <button
                type="button"
                className="lunac-chat-turn__tool lunac-chat-turn__tool--labeled"
                aria-expanded={exportOpen}
                aria-label="导出回答"
                title="导出回答"
                onClick={() => setExportOpen((v) => !v)}
              >
                <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                  <path d="M12 3v12" />
                  <path d="m7 10 5 5 5-5" />
                  <path d="M5 20h14" />
                </svg>
                <span>导出</span>
              </button>
              {exportOpen ? (
                <div className="lunac-export-menu__pop" role="menu">
                  <button
                    type="button"
                    role="menuitem"
                    onClick={() => {
                      setExportOpen(false);
                      exportAnswerMarkdown((turn.user ?? "").slice(0, 32), turn.user ?? "", turn.answer);
                    }}
                  >
                    Markdown (.md)
                  </button>
                  <button
                    type="button"
                    role="menuitem"
                    onClick={() => {
                      setExportOpen(false);
                      exportAnswerHtml((turn.user ?? "").slice(0, 32), turn.user ?? "", turn.answer);
                    }}
                  >
                    排版文档 (.html)
                  </button>
                  <button
                    type="button"
                    role="menuitem"
                    onClick={() => {
                      setExportOpen(false);
                      void navigator.clipboard?.writeText?.(turn.answer).catch(() => {});
                    }}
                  >
                    复制纯文本
                  </button>
                </div>
              ) : null}
            </div>
          ) : null}
          {tokenText ? (
            <span className="lunac-chat-turn__stat" data-testid="turn-stat-tokens">
              {tokenText}
            </span>
          ) : null}
          {speedText ? (
            <span className="lunac-chat-turn__stat" data-testid="turn-stat-speed">
              {speedText}
            </span>
          ) : null}
          {durationText ? (
            <span className="lunac-chat-turn__stat" data-testid="turn-stat-duration">
              {durationText}
            </span>
          ) : null}
        </footer>
      ) : null}
      {onQuoteToMain && turn.completed !== false && turn.answer.trim() ? (
        <div className="lunac-chat-turn__quote-row">
          <button
            type="button"
            className="lunac-side-chat__quote"
            data-testid="turn-quote-to-main"
            aria-label="引用到主对话"
            title="引用到主对话"
            onClick={() => onQuoteToMain(turn)}
          >
            引用到主对话
          </button>
        </div>
      ) : null}
    </article>
  );
}

export const MemoizedTurn = memo(
  TurnView,
  (previous, next) =>
    // Every revision produces a fresh turn object, so object identity already
    // covers answer / thinking / timeline / terminalReason / error changes.
    // Callbacks are compared too, otherwise a host re-render would render a
    // stale card. Keeping ONE component type here is what preserves the
    // timeline's user-opened state across the running → terminal transition.
    previous.turn === next.turn &&
    previous.sessionId === next.sessionId &&
    previous.turnNumber === next.turnNumber &&
    previous.sessionKnownPaths === next.sessionKnownPaths &&
    previous.onOpenFile === next.onOpenFile &&
    previous.onOpenUrl === next.onOpenUrl &&
    previous.onOpenDiff === next.onOpenDiff &&
    previous.onOpenCard === next.onOpenCard &&
    previous.onOpenAttachmentFile === next.onOpenAttachmentFile &&
    previous.onCopy === next.onCopy &&
    previous.onFork === next.onFork &&
    previous.onRewindTurn === next.onRewindTurn &&
    previous.onForkTurn === next.onForkTurn &&
    previous.onRetryError === next.onRetryError &&
    previous.onQuoteToMain === next.onQuoteToMain,
);
