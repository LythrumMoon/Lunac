/**
 * Slice F1：对话流内 `Ctrl+F` 浮动查找条。
 *
 * 只作用于**当前对话的对话流**（`containerRef` 指向 `.lunac-chat-stream`），
 * 不接管 Monaco 编辑器自己的 `Ctrl+F`：焦点在 `.monaco-editor` 里时直接放行。
 *
 * 命中项**不改写 DOM**：对话流里的每个文本节点都由 React 持有，就地替换成
 * `<mark>` 会让 React 的引用失效——答案还在流式刷新时，那一段文字就会卡在
 * 过期内容上、甚至整段丢失。这里改成只读地把命中范围收集成 `Range`，再用
 * CSS Custom Highlight API 画高亮（不支持时退回纯滚动定位），所以反复查找
 * 永远不会破坏对话流。
 */

import { useCallback, useEffect, useMemo, useRef, useState, type RefObject } from "react";
import "../../styles/chat-find-bar.css";

export interface ChatFindBarProps {
  /** 对话流滚动容器；查找范围严格限定在它内部。 */
  containerRef: RefObject<HTMLElement | null>;
}

export interface FindPatternOptions {
  caseSensitive: boolean;
  wholeWord: boolean;
  regex: boolean;
}

/** 用户输入 → 正则；空串或非法正则返回 `null`（不提示、不报错）。 */
export function buildFindPattern(query: string, options: FindPatternOptions): RegExp | null {
  const raw = query;
  if (!raw) {
    return null;
  }
  const source = options.regex ? raw : raw.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const wrapped = options.wholeWord ? `\\b(?:${source})\\b` : source;
  try {
    return new RegExp(wrapped, options.caseSensitive ? "g" : "gi");
  } catch {
    return null;
  }
}

/** `CSS.highlights` 的最小形状（TS DOM lib 里还没有）。 */
interface HighlightRegistry {
  set(name: string, highlight: unknown): void;
  delete(name: string): void;
}

function highlightRegistry(): HighlightRegistry | null {
  const host = globalThis as unknown as { CSS?: { highlights?: HighlightRegistry } };
  const registry = host.CSS?.highlights;
  return registry && typeof registry.set === "function" ? registry : null;
}

function highlightConstructor(): (new (...ranges: Range[]) => unknown) | null {
  const host = globalThis as unknown as { Highlight?: new (...ranges: Range[]) => unknown };
  return typeof host.Highlight === "function" ? host.Highlight : null;
}

/**
 * 只读地收集命中范围：遍历文本节点、用正则算偏移，构建 `Range`。
 *
 * 完全不修改 DOM，所以 React 对文本节点的引用一直有效（流式答案继续刷新）。
 * 命中顺序按文档顺序，`<mark>` 换成了 `Range`，语义等价但零副作用。
 */
export function collectFindRanges(root: HTMLElement, pattern: RegExp): Range[] {
  const ranges: Range[] = [];
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  while (walker.nextNode()) {
    const node = walker.currentNode as Text;
    const text = node.nodeValue ?? "";
    if (!text.trim()) {
      continue;
    }
    // 查找条自己的文字不参与命中。
    if (node.parentElement?.closest(".lunac-chat-find") ?? null) {
      continue;
    }
    const scanner = new RegExp(
      pattern.source,
      pattern.flags.includes("g") ? pattern.flags : `${pattern.flags}g`,
    );
    let found: RegExpExecArray | null;
    while ((found = scanner.exec(text)) !== null) {
      if (found[0].length === 0) {
        scanner.lastIndex += 1;
        continue;
      }
      const range = document.createRange();
      range.setStart(node, found.index);
      range.setEnd(node, found.index + found[0].length);
      ranges.push(range);
    }
  }
  return ranges;
}

/** 把命中范围画成高亮（不支持 CSS Custom Highlight 时安静跳过）。 */
export function applyFindHighlights(
  container: HTMLElement,
  pattern: RegExp,
  activeIndex: number,
): Range[] {
  const ranges = collectFindRanges(container, pattern);
  const registry = highlightRegistry();
  const HighlightCtor = highlightConstructor();
  if (!registry || !HighlightCtor) {
    return ranges;
  }
  const active = ranges.length > 0 ? ranges[Math.max(0, Math.min(activeIndex, ranges.length - 1))] : null;
  registry.set("lunac-chat-find", new HighlightCtor(...ranges));
  if (active) {
    registry.set("lunac-chat-find-active", new HighlightCtor(active));
  } else {
    registry.delete("lunac-chat-find-active");
  }
  return ranges;
}

/** 关掉查找条时清干净高亮（不碰 DOM）。 */
export function clearFindHighlights(): void {
  const registry = highlightRegistry();
  if (!registry) {
    return;
  }
  registry.delete("lunac-chat-find");
  registry.delete("lunac-chat-find-active");
}

/** 把一个命中范围滚到对话流视野中间。 */
export function scrollRangeIntoView(container: HTMLElement, range: Range): void {
  // jsdom / 极端环境里 `Range` 没有布局方法；没有测量能力就安静跳过滚动，
  // 但命中计数与高亮照常工作。
  if (typeof range.getBoundingClientRect !== "function") {
    return;
  }
  const bounds = container.getBoundingClientRect();
  const target = range.getBoundingClientRect();
  const current = container.scrollTop;
  const offset = target.top - bounds.top;
  const delta = offset - bounds.height / 2 + target.height / 2;
  const next = Math.max(0, Math.min(container.scrollHeight - bounds.height, current + delta));
  if (!Number.isFinite(next) || Math.abs(next - current) < 1) {
    return;
  }
  if (typeof container.scrollTo === "function") {
    container.scrollTo({ top: next, behavior: "smooth" });
  } else {
    container.scrollTop = next;
  }
}

/** 焦点在 Monaco 编辑器里时让 Monaco 自己处理 `Ctrl+F`。 */
function focusIsInsideMonaco(): boolean {
  const active = document.activeElement as HTMLElement | null;
  return Boolean(active && typeof active.closest === "function" && active.closest(".monaco-editor"));
}

export function ChatFindBar({ containerRef }: ChatFindBarProps) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [caseSensitive, setCaseSensitive] = useState(false);
  const [wholeWord, setWholeWord] = useState(false);
  const [regex, setRegex] = useState(false);
  const [activeIndex, setActiveIndex] = useState(0);
  const [total, setTotal] = useState(0);
  const rangesRef = useRef<Range[]>([]);
  const inputRef = useRef<HTMLInputElement>(null);

  const pattern = useMemo(
    () => buildFindPattern(query, { caseSensitive, wholeWord, regex }),
    [query, caseSensitive, wholeWord, regex],
  );

  const close = useCallback(() => {
    setOpen(false);
    setQuery("");
    setTotal(0);
    setActiveIndex(0);
  }, []);

  // `Ctrl+F` 开、`Esc` 关。
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        if (open) {
          event.preventDefault();
          close();
        }
        return;
      }
      if (!(event.ctrlKey || event.metaKey) || event.key.toLowerCase() !== "f") {
        return;
      }
      const container = containerRef.current;
      if (!container || !container.isConnected) {
        return;
      }
      if (focusIsInsideMonaco()) {
        return;
      }
      event.preventDefault();
      setOpen(true);
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [close, containerRef, open]);

  useEffect(() => {
    if (open) {
      inputRef.current?.focus();
      inputRef.current?.select();
    }
  }, [open]);

  // 查询条件变化 → 重新收集命中；关闭时清掉高亮。
  useEffect(() => {
    const container = containerRef.current;
    if (!container) {
      return;
    }
    if (!open || !pattern) {
      clearFindHighlights();
      rangesRef.current = [];
      setTotal(0);
      setActiveIndex(0);
      return;
    }
    const ranges = applyFindHighlights(container, pattern, activeIndex);
    rangesRef.current = ranges;
    setTotal(ranges.length);
    setActiveIndex((current) => (ranges.length === 0 ? 0 : Math.min(current, ranges.length - 1)));
    // `activeIndex` 只在切换时变化，由下面那个 effect 负责重画高亮。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [containerRef, open, pattern]);

  // 当前命中项：重画高亮并滚到视野中间。
  useEffect(() => {
    const container = containerRef.current;
    const ranges = rangesRef.current;
    if (!container || !open || !pattern || ranges.length === 0) {
      return;
    }
    applyFindHighlights(container, pattern, activeIndex);
    const active = ranges[Math.max(0, Math.min(activeIndex, ranges.length - 1))];
    if (active) {
      scrollRangeIntoView(container, active);
    }
  }, [activeIndex, total, containerRef, open, pattern]);

  // 卸载 / 关闭时清掉高亮，避免残留染色。
  useEffect(() => () => clearFindHighlights(), []);

  const step = useCallback((delta: number) => {
    const size = rangesRef.current.length;
    if (size === 0) {
      return;
    }
    setActiveIndex((current) => (current + delta + size) % size);
  }, []);

  if (!open) {
    return null;
  }

  const counter = query ? (total === 0 ? "无匹配" : `${activeIndex + 1} / ${total}`) : "0 / 0";

  return (
    <div className="lunac-chat-find" data-testid="chat-find-bar" role="search" aria-label="在对话中查找">
      <input
        ref={inputRef}
        className="lunac-chat-find__input"
        data-testid="chat-find-input"
        type="text"
        value={query}
        placeholder="在对话中查找"
        aria-label="查找内容"
        spellCheck={false}
        onChange={(event) => {
          setQuery(event.target.value);
          setActiveIndex(0);
        }}
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            event.preventDefault();
            step(event.shiftKey ? -1 : 1);
          }
        }}
      />
      <span
        className="lunac-chat-find__counter"
        data-testid="chat-find-counter"
        data-empty={total === 0 ? "true" : "false"}
      >
        {counter}
      </span>
      <button
        type="button"
        className="lunac-chat-find__toggle"
        data-testid="chat-find-case"
        data-on={caseSensitive ? "true" : "false"}
        aria-pressed={caseSensitive}
        aria-label="区分大小写"
        title="区分大小写 (Aa)"
        onClick={() => setCaseSensitive((value) => !value)}
      >
        Aa
      </button>
      <button
        type="button"
        className="lunac-chat-find__toggle"
        data-testid="chat-find-word"
        data-on={wholeWord ? "true" : "false"}
        aria-pressed={wholeWord}
        aria-label="全字匹配"
        title="全字匹配 (ab)"
        onClick={() => setWholeWord((value) => !value)}
      >
        ab
      </button>
      <button
        type="button"
        className="lunac-chat-find__toggle"
        data-testid="chat-find-regex"
        data-on={regex ? "true" : "false"}
        aria-pressed={regex}
        aria-label="正则表达式"
        title="正则表达式 (.*)"
        onClick={() => setRegex((value) => !value)}
      >
        .*
      </button>
      <button
        type="button"
        className="lunac-chat-find__tool"
        data-testid="chat-find-prev"
        aria-label="上一个匹配"
        title="上一个 (Shift+Enter)"
        disabled={total === 0}
        onClick={() => step(-1)}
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
          focusable="false"
        >
          <path d="M12 19V5" />
          <path d="M6 11l6-6 6 6" />
        </svg>
      </button>
      <button
        type="button"
        className="lunac-chat-find__tool"
        data-testid="chat-find-next"
        aria-label="下一个匹配"
        title="下一个 (Enter)"
        disabled={total === 0}
        onClick={() => step(1)}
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
          focusable="false"
        >
          <path d="M12 5v14" />
          <path d="M6 13l6 6 6-6" />
        </svg>
      </button>
      <button
        type="button"
        className="lunac-chat-find__tool"
        data-testid="chat-find-close"
        aria-label="关闭查找"
        title="关闭 (Esc)"
        onClick={close}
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
          focusable="false"
        >
          <path d="M6 6l12 12" />
          <path d="M18 6L6 18" />
        </svg>
      </button>
    </div>
  );
}
