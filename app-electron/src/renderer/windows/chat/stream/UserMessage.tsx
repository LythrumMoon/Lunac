import { useLayoutEffect, useRef, useState } from "react";
import { QuoteRefIcon, inlineReferenceLabel, splitInlineReferences } from "../ChatInputCard";
import { renderUserCommandText } from "../slashCommandChips";
import { NotificationDiagnosticCard } from "./NotificationDiagnosticCard";
import { parseNotificationDiagnostic } from "../notificationDiagnostic";

/**
 * 批次 1：用户消息气泡里的行内引用胶囊。引用段落按位置内嵌，左侧带引用
 * 类型 icon，悬浮在上方弹出暗色圆角气泡显示完整原文。
 */
/** 用户消息气泡默认最多展示的行数；超过后折叠并显示「展开全部 / 收起」。 */
export const USER_MESSAGE_MAX_LINES = 6;

const USER_MESSAGE_TOGGLE_CHEVRON = (
  <svg
    className="lunac-chat-turn__user-toggle-chevron"
    width="12"
    height="12"
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.8"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    <path d="M6 9l6 6 6-6" />
  </svg>
);

/** 显式换行是否已超过 6 行（渲染前即可判定的快速路径）。 */
function explicitLineCount(text: string): number {
  return text.split(/\r\n|\r|\n/).length;
}

/** Batch 5：用户消息超过 6 行或超过 360 字符就需要折叠。 */
export const USER_MESSAGE_COLLAPSE_CHARS = 360;

export function shouldCollapseUserMessage(text: string): boolean {
  if (explicitLineCount(text) > USER_MESSAGE_MAX_LINES) {
    return true;
  }
  return text.length > USER_MESSAGE_COLLAPSE_CHARS;
}

/**
 * 用户消息气泡：**结构化「通知诊断消息」**（`提问 AI` 自动发出，见
 * `notificationDiagnostic.ts`）渲染成专属诊断卡片，其余一律走原来的纯文本气泡。
 */
export function UserMessageText({ text }: { text: string }) {
  const diagnostic = parseNotificationDiagnostic(text);
  if (diagnostic) {
    return <NotificationDiagnosticCard payload={diagnostic} />;
  }
  return <UserMessagePlainText text={text} />;
}

function UserMessagePlainText({ text }: { text: string }) {
  const [expanded, setExpanded] = useState(false);
  // 记录「按当前文本量过的高度是否超 6 行」；text 变化时旧测量自动失效，
  // 先以未截断态渲染再在 layout effect 里测量真实行高。
  const [measured, setMeasured] = useState<{ text: string; overflow: boolean }>({
    text: "",
    overflow: false,
  });
  const bodyRef = useRef<HTMLDivElement | null>(null);
  const explicitOverflow = shouldCollapseUserMessage(text);
  const measuredOverflow = measured.text === text && measured.overflow;
  const collapsible = explicitOverflow || measuredOverflow;

  useLayoutEffect(() => {
    if (explicitOverflow) {
      return;
    }
    const node = bodyRef.current;
    if (!node) {
      return;
    }
    const height = node.getBoundingClientRect?.().height ?? 0;
    if (!(height > 0)) {
      return;
    }
    const style = window.getComputedStyle(node);
    const lineHeight =
      Number.parseFloat(style.lineHeight) ||
      (Number.parseFloat(style.fontSize) || 13) * 1.45;
    if (lineHeight > 0 && height > lineHeight * USER_MESSAGE_MAX_LINES + 1) {
      setMeasured({ text, overflow: true });
    }
  }, [text, explicitOverflow]);

  const segments = splitInlineReferences(text);
  const body = (
    <>
      {segments.map((segment, index) =>
        segment.kind === "text" ? (
          // 正文里的 `/指令` 令牌升级成图标胶囊，其余文字照常排布。
          <span key={`t${index}`}>{renderUserCommandText(segment.text)}</span>
        ) : (
          <span
            key={`r${index}`}
            className="lunac-inline-ref lunac-inline-ref--sent"
            data-testid="sent-inline-ref"
            // 批次 3 / Quote-1：完整原文挂在属性上，引用「跳转」才能按原文命中
            // 这条消息（气泡里只显示截断摘要）。
            data-ref-excerpt={segment.excerpt}
          >
            <span className="lunac-inline-ref__capsule" title={segment.excerpt}>
              {QuoteRefIcon}
              <span className="lunac-inline-ref__text">
                {inlineReferenceLabel(segment.excerpt)}
              </span>
            </span>
            <span className="lunac-inline-ref__bubble" role="tooltip">
              {segment.excerpt}
            </span>
          </span>
        ),
      )}
    </>
  );

  return (
    <div
      className="lunac-chat-turn__user-content"
      data-collapsible={collapsible ? "true" : "false"}
      data-expanded={expanded ? "true" : "false"}
    >
      <div
        ref={bodyRef}
        className={
          collapsible && !expanded
            ? "lunac-chat-turn__user-text lunac-chat-turn__user-text--clamped"
            : "lunac-chat-turn__user-text"
        }
        data-testid="user-message-text"
      >
        {body}
      </div>
      {collapsible ? (
        <button
          type="button"
          className="lunac-chat-turn__user-toggle"
          aria-expanded={expanded}
          data-testid="user-msg-collapse-toggle"
          onClick={() => setExpanded((value) => !value)}
        >
          <span>{expanded ? "收起" : "展开全部"}</span>
          {USER_MESSAGE_TOGGLE_CHEVRON}
        </button>
      ) : null}
    </div>
  );
}

/** 引用「跳转」时在对话流节点上挂的短时高亮 class（约 1.6s 脉冲）。 */
export const QUOTE_JUMP_HIGHLIGHT_CLASS = "lunac-quote-jump-highlight";

const QUOTE_JUMP_MS = 1600;

/** 该节点（含子树、含输入框里的 `@` 芯片原文）归一化后是否包含引用原文。 */
function containsPassage(element: HTMLElement, needle: string): boolean {
  const raw = [
    element.textContent ?? "",
    ...Array.from(element.querySelectorAll("[data-ref-excerpt]")).map(
      (node) => node.getAttribute("data-ref-excerpt") ?? "",
    ),
  ].join(" ");
  return raw.replace(/\s+/g, " ").includes(needle);
}

/** 向上找真正滚动的祖先容器（`.lunac-chat-stream` 本身）。 */
function scrollHostOf(element: HTMLElement): HTMLElement | null {
  let node: HTMLElement | null = element.parentElement;
  let fallback: HTMLElement | null = null;
  while (node) {
    const overflowY = window.getComputedStyle(node).overflowY;
    const scrollable = node.scrollHeight > node.clientHeight;
    if (
      scrollable &&
      (overflowY === "auto" || overflowY === "scroll" || overflowY === "overlay")
    ) {
      return node;
    }
    if (scrollable) {
      fallback = node;
    }
    node = node.parentElement;
  }
  return fallback;
}

/**
 * Batch 3 / Quote-1：在对话流里找到含该引用原文的节点并高亮跳转过去。
 *
 * 这里不走浏览器自带的整页滚动定位（它会把外层容器一起滚，抖掉用户正在读的
 * 位置），而是用滚动容器的 `scrollTop` + `getBoundingClientRect()` 自己算目标
 * 位置，把命中节点滚到容器视口约 1/3 处并挂 1.6s 高亮脉冲。找不到返回 `false`。
 */
export function jumpToQuotePassage(root: HTMLElement, excerpt: string): boolean {
  const needle = (excerpt ?? "").replace(/\s+/g, " ").trim();
  if (!needle) {
    return false;
  }
  // 命中的节点里取「最小的那个」：最贴近原文的那一段，而不是整个消息列表。
  let highlight: HTMLElement | null = null;
  let smallest = Number.POSITIVE_INFINITY;
  for (const element of Array.from(root.querySelectorAll<HTMLElement>("*"))) {
    if (!containsPassage(element, needle)) {
      continue;
    }
    const size = (element.textContent ?? "").length;
    if (size < smallest) {
      smallest = size;
      highlight = element;
    }
  }
  if (!highlight) {
    return false;
  }
  const scroller = scrollHostOf(highlight);
  if (!scroller) {
    return false;
  }
  const containerRect = scroller.getBoundingClientRect();
  const targetRect = highlight.getBoundingClientRect();
  const offsetInScroller = targetRect.top - containerRect.top + scroller.scrollTop;
  const maxTop = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
  const desired = Math.max(
    0,
    Math.min(offsetInScroller - scroller.clientHeight / 3, maxTop),
  );
  if (typeof scroller.scrollTo === "function") {
    scroller.scrollTo({ top: desired, behavior: "smooth" });
  } else {
    scroller.scrollTop = desired;
  }
  const target = highlight;
  target.classList.remove(QUOTE_JUMP_HIGHLIGHT_CLASS);
  // 强制回流，保证连续两次跳转同一段也能重新播放动画。
  void target.offsetWidth;
  target.classList.add(QUOTE_JUMP_HIGHLIGHT_CLASS);
  window.setTimeout(() => {
    target.classList.remove(QUOTE_JUMP_HIGHLIGHT_CLASS);
  }, QUOTE_JUMP_MS);
  return true;
}

/** 精准段落跳转的短时高亮属性与时长（1.8s）。 */
export const QUOTE_FLASH_ATTR = "data-quote-flash";

const QUOTE_FLASH_MS = 1800;

/** 锚点最多取前 24 个字符：够唯一，又不会被换行/省略号打散。 */
const QUOTE_ANCHOR_MAX = 24;

const QUOTE_BLOCK_TAGS = new Set([
  "P",
  "LI",
  "PRE",
  "BLOCKQUOTE",
  "H1",
  "H2",
  "H3",
  "H4",
  "H5",
  "H6",
  "TR",
  "DIV",
]);

/**
 * Batch 2A：把引用原文精确定位到对话流里的那一个段落并滚到视口中央。
 *
 * 走 `createTreeWalker` 找文本节点，向上取最近的块级祖先（`p` / `li` / …），
 * 用最近可滚动容器的 `scrollTop` 定位（**不用 `scrollIntoView`**：它会连带滚
 * 外层容器，抖掉用户正在读的位置），再给该块挂 1.8s 的 `data-quote-flash`。
 * 找不到或容器为空返回 `null`。
 */
export function scrollToQuoteInContainer(
  container: HTMLElement | null,
  quoteText: string,
): HTMLElement | null {
  if (!container) {
    return null;
  }
  const anchor = (quoteText ?? "").replace(/\s+/g, " ").trim().slice(0, QUOTE_ANCHOR_MAX);
  if (!anchor) {
    return null;
  }
  const doc = container.ownerDocument ?? document;
  const walker = doc.createTreeWalker(container, NodeFilter.SHOW_TEXT);
  let hit: HTMLElement | null = null;
  let node = walker.nextNode();
  while (node) {
    const text = (node.textContent ?? "").replace(/\s+/g, " ");
    if (text.includes(anchor)) {
      let block: HTMLElement | null =
        node.parentElement instanceof HTMLElement ? node.parentElement : null;
      while (block && block !== container && !QUOTE_BLOCK_TAGS.has(block.tagName)) {
        block = block.parentElement;
      }
      hit = block && block !== container ? block : (node.parentElement as HTMLElement | null);
      break;
    }
    node = walker.nextNode();
  }
  if (!hit) {
    return null;
  }
  const scroller = scrollHostOf(hit);
  if (scroller) {
    const containerRect = scroller.getBoundingClientRect();
    const targetRect = hit.getBoundingClientRect();
    const offsetInScroller = targetRect.top - containerRect.top + scroller.scrollTop;
    const maxTop = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
    const desired = Math.max(
      0,
      Math.min(offsetInScroller - scroller.clientHeight / 2, maxTop),
    );
    if (typeof scroller.scrollTo === "function") {
      scroller.scrollTo({ top: desired, behavior: "smooth" });
    } else {
      scroller.scrollTop = desired;
    }
  }
  const flashTarget = hit;
  flashTarget.setAttribute(QUOTE_FLASH_ATTR, "true");
  window.setTimeout(() => {
    flashTarget.removeAttribute(QUOTE_FLASH_ATTR);
  }, QUOTE_FLASH_MS);
  return flashTarget;
}

export interface SelectionCapsuleProps {
  excerpt: string;
  rect: { top: number; left: number; width: number };
  onQuote?: () => void;
  onSideChat?: () => void;
  onDismiss: () => void;
}

/**
 * Dark floating capsule above a highlighted passage: `引用` drops a structured
 * quote chip into the composer, `侧对话` hands the passage to the side chat tab
 * in the preview workspace. Inline SVG only.
 */
export function SelectionCapsule({
  excerpt,
  rect,
  onQuote,
  onSideChat,
  onDismiss,
}: SelectionCapsuleProps) {
  const left = Math.max(8, rect.left + rect.width / 2);
  const top = Math.max(8, rect.top - 8);
  return (
    <div
      className="lunac-selection-capsule"
      data-testid="selection-capsule"
      style={{ top, left, transform: "translate(-50%, -100%)" }}
      role="toolbar"
      aria-label="选中文字操作"
    >
      {onQuote ? (
        <button
          type="button"
          className="lunac-selection-capsule__action"
          aria-label="引用这段文字"
          title={excerpt}
          onMouseDown={(event) => event.preventDefault()}
          onClick={onQuote}
        >
          <svg
            width="12"
            height="12"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M9 7H6a2 2 0 0 0-2 2v3a2 2 0 0 0 2 2h1v2a2 2 0 0 1-2 2" />
            <path d="M19 7h-3a2 2 0 0 0-2 2v3a2 2 0 0 0 2 2h1v2a2 2 0 0 1-2 2" />
          </svg>
          <span>引用 Ctrl+L</span>
        </button>
      ) : null}
      {onSideChat ? (
        <button
          type="button"
          className="lunac-selection-capsule__action"
          aria-label="在侧对话中继续"
          onMouseDown={(event) => event.preventDefault()}
          onClick={onSideChat}
        >
          <svg
            width="12"
            height="12"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <rect x="3" y="4" width="18" height="16" rx="2" />
            <path d="M12 4v16" />
            <path d="M16 9h2" />
            <path d="M16 13h2" />
          </svg>
          <span>侧对话</span>
        </button>
      ) : null}
      <button
        type="button"
        className="lunac-selection-capsule__close"
        aria-label="关闭选中操作"
        onMouseDown={(event) => event.preventDefault()}
        onClick={onDismiss}
      >
        <svg
          width="10"
          height="10"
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
    </div>
  );
}
