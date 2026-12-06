/**
 * 1400px centered chat stream (EM-08).
 *
 * - completed turns are memoized by `turnId:revision`;
 * - the live tail is throttled to 60ms (~16fps) instead of a 60fps repaint;
 * - the stream only auto-loads earlier turns when the user scrolls upward to 0;
 * - hiding the stream or switching sessions unmounts the memoized list.
 */

import {
  memo,
  useEffect,
  useRef,
  useState,
  type ReactNode,
  type UIEvent,
} from "react";

import { ChatMarkdown } from "./ChatMarkdown";
import type { ClassifiedChatError } from "./errorClassification";
import { TurnChangedFilesDrawer, type ChangedFile } from "./TurnChangedFilesDrawer";
import { TurnProcessCollapse } from "./TurnProcessCollapse";

export const CHAT_READING_WIDTH = 1400;
export const ACTIVE_TAIL_THROTTLE_MS = 60;
const BOTTOM_BUTTON_DISTANCE = 120;

/**
 * One compact action line. `raw` keeps the verbose tool / thinking text for
 * click-to-expand; `diffPath` / `diffLine` make edit lines jump to the diff.
 */
export type ChatActionKind = "analyze" | "edit" | "run" | "think";

export interface ChatAction {
  id: string;
  kind: ChatActionKind;
  target: string;
  raw?: string;
  additions?: number;
  deletions?: number;
  diffPath?: string;
  diffLine?: number;
}

export interface ChatTurn {
  id: string;
  revision: number;
  user?: string;
  answer: string;
  /** Verbose reasoning, default-collapsed into one action line. */
  thinking?: string;
  /** Structured tool actions, default-collapsed one-line summaries. */
  actions?: ChatAction[];
  process?: ReactNode;
  processCount?: number;
  files?: ChangedFile[];
  tokens?: number;
  tokensPerSecond?: number;
  elapsedMs?: number;
  completed?: boolean;
  /** Classified failure shown as a friendly, expandable card. */
  error?: ClassifiedChatError;
}

export interface ChatStreamProps {
  sessionId: string;
  visible?: boolean;
  turns: ChatTurn[];
  hasEarlier?: boolean;
  loadingEarlier?: boolean;
  onLoadEarlier?: () => void;
  onOpenFile?: (path: string) => void;
  onOpenUrl?: (url: string) => void;
  onOpenDiff?: (path: string, line?: number) => void;
  onCopy?: (turn: ChatTurn) => void;
  onFork?: (turn: ChatTurn) => void;
  onRetryError?: () => void;
}

/** Crisp one-line label for an action row. */
export function formatActionSummary(action: ChatAction): string {
  switch (action.kind) {
    case "analyze":
      return `已分析 ${action.target}`;
    case "edit": {
      const hasCounts = action.additions !== undefined || action.deletions !== undefined;
      const counts = hasCounts
        ? ` (+${Math.max(0, action.additions ?? 0)}/-${Math.max(0, action.deletions ?? 0)})`
        : "";
      return `已修改 ${action.target}${counts}`;
    }
    case "run":
      return `已运行 ${action.target}`;
    case "think":
      return `已思考 ${action.target}`;
    default:
      return action.target;
  }
}

/** First meaningful line of a thinking block, clipped for a single row. */
export function summarizeThinking(text: string, maxLength = 80): string {
  const first = text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .find((line) => line.length > 0);
  if (!first) {
    return "";
  }
  if (first.length <= maxLength) {
    return first;
  }
  return `${first.slice(0, Math.max(0, maxLength - 3)).trimEnd()}...`;
}

/** Thinking first, then explicit tool actions. */
export function turnActions(turn: ChatTurn): ChatAction[] {
  const actions: ChatAction[] = [];
  const thinking = turn.thinking?.trim();
  if (thinking) {
    actions.push({
      id: `${turn.id}:thinking`,
      kind: "think",
      target: summarizeThinking(thinking),
      raw: turn.thinking,
    });
  }
  actions.push(...(turn.actions ?? []));
  return actions;
}

function toolTarget(input: Record<string, unknown>, fallback: string): string {
  for (const key of ["file_path", "path", "command", "query", "url", "pattern"]) {
    const value = input[key];
    if (typeof value === "string" && value.trim()) {
      return value.trim();
    }
  }
  return fallback;
}

function actionKindForTool(name: string): ChatActionKind {
  const tool = name.toLowerCase();
  if (
    tool.includes("edit") ||
    tool.includes("write") ||
    tool.includes("patch") ||
    tool.includes("replace")
  ) {
    return "edit";
  }
  if (
    tool.includes("bash") ||
    tool.includes("shell") ||
    tool.includes("cmd") ||
    tool.includes("terminal") ||
    tool === "run"
  ) {
    return "run";
  }
  return "analyze";
}

/**
 * Fold a stream-json `tool_use` block into an action. Accepts the raw event,
 * a `content_block`, or an assistant message carrying content blocks.
 */
export function actionsFromAgentEvent(event: Record<string, unknown>): ChatAction[] {
  const blocks: Record<string, unknown>[] = [];
  const contentBlock = event.content_block;
  if (contentBlock && typeof contentBlock === "object") {
    blocks.push(contentBlock as Record<string, unknown>);
  }
  const message = event.message;
  if (message && typeof message === "object") {
    const content = (message as Record<string, unknown>).content;
    if (Array.isArray(content)) {
      for (const block of content) {
        if (block && typeof block === "object") {
          blocks.push(block as Record<string, unknown>);
        }
      }
    }
  }
  if (event.type === "tool_use") {
    blocks.push(event);
  }

  const actions: ChatAction[] = [];
  blocks.forEach((block, index) => {
    if (block.type !== "tool_use") {
      return;
    }
    const name = typeof block.name === "string" ? block.name : "Tool";
    const input =
      block.input && typeof block.input === "object"
        ? (block.input as Record<string, unknown>)
        : {};
    const target = toolTarget(input, name);
    const kind = actionKindForTool(name);
    const id =
      typeof block.id === "string" && block.id
        ? block.id
        : `tool:${name}:${target}:${index}`;
    actions.push({
      id,
      kind,
      target,
      raw: JSON.stringify(input, null, 2),
      diffPath: kind === "edit" && typeof input.file_path === "string" ? input.file_path : undefined,
    });
  });
  return actions;
}

/** Append actions without duplicating an id already present on the turn. */
export function mergeChatActions(
  existing: readonly ChatAction[] | undefined,
  incoming: readonly ChatAction[],
): ChatAction[] {
  const merged = [...(existing ?? [])];
  const seen = new Set(merged.map((action) => action.id));
  for (const action of incoming) {
    if (seen.has(action.id)) {
      continue;
    }
    seen.add(action.id);
    merged.push(action);
  }
  return merged;
}

export interface ActionStreamProps {
  actions: readonly ChatAction[];
  onOpenDiff?: (path: string, line?: number) => void;
}

/** Antigravity-style compact action stream: one line per action, click to expand. */
export function ActionStream({ actions, onOpenDiff }: ActionStreamProps) {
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
        const open = openIds.has(action.id);
        return (
          <div
            key={action.id}
            className="lunac-action-row"
            data-kind={action.kind}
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
                onClick={() => onOpenDiff?.(action.diffPath!, action.diffLine)}
              >
                差异
              </button>
            ) : null}
            {open && action.raw ? (
              <pre className="lunac-action-row__raw" data-testid={`action-raw-${action.id}`}>
                {action.raw}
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
  latest.current = text;

  useEffect(() => {
    if (!enabled) {
      setDisplay(text);
      return;
    }
    const timer = setInterval(() => {
      lastFlush.current = Date.now();
      setDisplay(latest.current);
    }, throttleMs);
    return () => clearInterval(timer);
  }, [enabled, throttleMs]);

  useEffect(() => {
    if (!enabled) {
      return;
    }
    const now = Date.now();
    if (now - lastFlush.current >= throttleMs) {
      lastFlush.current = now;
      setDisplay(text);
    }
  }, [enabled, text, throttleMs]);

  return enabled ? display : text;
}

function formatElapsed(ms: number | undefined): string {
  if (ms === undefined || !Number.isFinite(ms) || ms < 0) {
    return "";
  }
  if (ms < 60_000) {
    return `${(ms / 1000).toFixed(1)}s`;
  }
  const seconds = Math.floor(ms / 1000);
  return `${Math.floor(seconds / 60)}m ${String(seconds % 60).padStart(2, "0")}s`;
}

export interface ChatErrorCardProps {
  error: ClassifiedChatError;
  onRetry?: () => void;
}

/**
 * Friendly failure card: category + plain explanation + suggestion first, raw
 * stderr / HTTP body only inside the "技术详情" fold.
 */
export function ChatErrorCard({ error, onRetry }: ChatErrorCardProps) {
  const [detailsOpen, setDetailsOpen] = useState(false);
  return (
    <div className="lunac-chat-error" data-testid="chat-error-card" data-category={error.category}>
      <div className="lunac-chat-error__head">
        <span className="lunac-chat-error__icon" aria-hidden="true">
          <svg
            width="14"
            height="14"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
          >
            <path d="M12 3l9 17H3z" />
            <path d="M12 9v5" />
            <path d="M12 17h.01" />
          </svg>
        </span>
        <span className="lunac-chat-error__title">{error.title}</span>
        {onRetry ? (
          <button
            type="button"
            className="lunac-chat-error__retry"
            onClick={onRetry}
            aria-label="重试"
          >
            重试
          </button>
        ) : null}
      </div>
      <p className="lunac-chat-error__text">{error.explanation}</p>
      <p className="lunac-chat-error__suggestion">{error.suggestion}</p>
      {error.technical ? (
        <div className="lunac-chat-error__details">
          <button
            type="button"
            className="lunac-chat-error__details-toggle"
            aria-expanded={detailsOpen}
            onClick={() => setDetailsOpen((open) => !open)}
          >
            技术详情
            <svg
              width="10"
              height="10"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              aria-hidden="true"
            >
              <path d={detailsOpen ? "M6 15l6-6l6 6" : "M6 9l6 6l6-6"} />
            </svg>
          </button>
          {detailsOpen ? (
            <pre className="lunac-chat-error__technical">{error.technical}</pre>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

interface TurnViewProps {
  turn: ChatTurn;
  sessionId: string;
  onOpenFile?: (path: string) => void;
  onOpenUrl?: (url: string) => void;
  onOpenDiff?: (path: string, line?: number) => void;
  onCopy?: (turn: ChatTurn) => void;
  onFork?: (turn: ChatTurn) => void;
  onRetryError?: () => void;
}

function TurnView({
  turn,
  onOpenFile,
  onOpenUrl,
  onOpenDiff,
  onCopy,
  onFork,
  onRetryError,
}: TurnViewProps) {
  const answer = useThrottledText(turn.answer, !turn.completed);
  const actions = turnActions(turn);
  const stats: string[] = [];
  if (turn.tokens !== undefined) {
    stats.push(`${Math.max(0, Math.round(turn.tokens))} tokens`);
  }
  if (turn.tokensPerSecond !== undefined) {
    stats.push(`${turn.tokensPerSecond.toFixed(1)} tok/s`);
  }
  const elapsed = formatElapsed(turn.elapsedMs);
  if (elapsed) {
    stats.push(elapsed);
  }

  return (
    <article
      className="lunac-chat-turn"
      data-turn-id={turn.id}
      data-revision={turn.revision}
      data-completed={turn.completed ? "true" : "false"}
    >
      {turn.user ? <div className="lunac-chat-turn__user">{turn.user}</div> : null}
      {turn.error ? <ChatErrorCard error={turn.error} onRetry={onRetryError} /> : null}
      {turn.processCount && turn.processCount > 0 ? (
        <TurnProcessCollapse count={turn.processCount}>{turn.process}</TurnProcessCollapse>
      ) : null}
      <ActionStream actions={actions} onOpenDiff={onOpenDiff} />
      <div className="lunac-chat-turn__answer">
        <ChatMarkdown text={answer} onOpenFile={onOpenFile} onOpenUrl={onOpenUrl} />
      </div>
      {turn.files && turn.files.length > 0 ? (
        <TurnChangedFilesDrawer files={turn.files} onOpenFile={onOpenFile} />
      ) : null}
      {turn.completed ? (
        <footer className="lunac-chat-turn__footer">
          <button
            type="button"
            className="lunac-chat-turn__footer-action"
            aria-label={`复制回答 ${turn.id}`}
            onClick={() => onCopy?.(turn)}
          >
            Copy
          </button>
          <button
            type="button"
            className="lunac-chat-turn__footer-action"
            aria-label={`分叉回答 ${turn.id}`}
            onClick={() => onFork?.(turn)}
          >
            Fork
          </button>
          {stats.length > 0 ? (
            <span className="lunac-chat-turn__stats">· {stats.join(" · ")}</span>
          ) : null}
        </footer>
      ) : null}
    </article>
  );
}

const MemoizedTurn = memo(
  TurnView,
  (previous, next) =>
    previous.turn.id === next.turn.id &&
    previous.turn.revision === next.turn.revision &&
    previous.sessionId === next.sessionId &&
    previous.onOpenDiff === next.onOpenDiff &&
    previous.onRetryError === next.onRetryError,
);

export function ChatStream({
  sessionId,
  visible = true,
  turns,
  hasEarlier = false,
  loadingEarlier = false,
  onLoadEarlier,
  onOpenFile,
  onOpenUrl,
  onOpenDiff,
  onCopy,
  onFork,
  onRetryError,
}: ChatStreamProps) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const lastScrollTop = useRef(0);
  const [showBottom, setShowBottom] = useState(false);
  const [epoch, setEpoch] = useState(0);

  useEffect(() => {
    // Switch/hide invalidates every memoized turn below this point.
    setEpoch((value) => value + 1);
  }, [sessionId, visible]);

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
    const distance = element.scrollHeight - top - element.clientHeight;
    setShowBottom(distance > BOTTOM_BUTTON_DISTANCE);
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
    <div
      className="lunac-chat-stream"
      data-session-id={sessionId}
      data-visible="true"
      ref={scrollRef}
      onScroll={onScroll}
    >
      <div
        key={`${sessionId}:${epoch}`}
        className="lunac-chat-stream__inner"
        style={{ maxWidth: `${CHAT_READING_WIDTH}px` }}
      >
        {turns.map((turn) =>
          turn.completed ? (
            <MemoizedTurn
              key={`${turn.id}:${turn.revision}`}
              turn={turn}
              sessionId={sessionId}
              onOpenFile={onOpenFile}
              onOpenUrl={onOpenUrl}
              onOpenDiff={onOpenDiff}
              onCopy={onCopy}
              onFork={onFork}
              onRetryError={onRetryError}
            />
          ) : (
            <TurnView
              key={`${turn.id}:${turn.revision}`}
              turn={turn}
              sessionId={sessionId}
              onOpenFile={onOpenFile}
              onOpenUrl={onOpenUrl}
              onOpenDiff={onOpenDiff}
              onCopy={onCopy}
              onFork={onFork}
              onRetryError={onRetryError}
            />
          ),
        )}
      </div>
      {showBottom ? (
        <div className="lunac-chat-stream__bottom">
          <button
            type="button"
            className="lunac-chat-stream__bottom-button"
            aria-label="Scroll to Bottom"
            onClick={scrollToBottom}
          >
            Scroll to Bottom
          </button>
        </div>
      ) : null}
    </div>
  );
}
