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
import { TurnChangedFilesDrawer, type ChangedFile } from "./TurnChangedFilesDrawer";
import { TurnProcessCollapse } from "./TurnProcessCollapse";

export const CHAT_READING_WIDTH = 1400;
export const ACTIVE_TAIL_THROTTLE_MS = 60;
const BOTTOM_BUTTON_DISTANCE = 120;

export interface ChatTurn {
  id: string;
  revision: number;
  user?: string;
  answer: string;
  process?: ReactNode;
  processCount?: number;
  files?: ChangedFile[];
  tokens?: number;
  tokensPerSecond?: number;
  elapsedMs?: number;
  completed?: boolean;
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
  onCopy?: (turn: ChatTurn) => void;
  onFork?: (turn: ChatTurn) => void;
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

interface TurnViewProps {
  turn: ChatTurn;
  sessionId: string;
  onOpenFile?: (path: string) => void;
  onOpenUrl?: (url: string) => void;
  onCopy?: (turn: ChatTurn) => void;
  onFork?: (turn: ChatTurn) => void;
}

function TurnView({ turn, onOpenFile, onOpenUrl, onCopy, onFork }: TurnViewProps) {
  const answer = useThrottledText(turn.answer, !turn.completed);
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
      {turn.processCount && turn.processCount > 0 ? (
        <TurnProcessCollapse count={turn.processCount}>{turn.process}</TurnProcessCollapse>
      ) : null}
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
    previous.sessionId === next.sessionId,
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
  onCopy,
  onFork,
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
              onCopy={onCopy}
              onFork={onFork}
            />
          ) : (
            <TurnView
              key={`${turn.id}:${turn.revision}`}
              turn={turn}
              sessionId={sessionId}
              onOpenFile={onOpenFile}
              onOpenUrl={onOpenUrl}
              onCopy={onCopy}
              onFork={onFork}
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
