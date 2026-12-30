/**
 * Top workspace universal search (VP-09).
 *
 * One instant index over four sources:
 *   - session titles (chat.db)
 *   - workspace files (file-index)
 *   - built-in commands (Review / Open File / Terminal / Browser / Side Question)
 *   - modified file line hunks (change_review -> jump straight to the diff line)
 *
 * Ctrl+P opens the overlay; ArrowUp / ArrowDown / Enter drive it from the
 * keyboard, Escape closes it.
 */

import { useEffect, useMemo, useRef, useState } from "react";

export type UniversalSearchSource = "session" | "file" | "command" | "hunk" | "side-chat";

export type BuiltinCommandId =
  | "review"
  | "open-file"
  | "terminal"
  | "browser"
  | "side-question";

export interface UniversalSearchItem {
  id: string;
  source: UniversalSearchSource;
  title: string;
  subtitle?: string;
  keywords?: string;
  path?: string;
  line?: number;
  sessionId?: string;
  command?: BuiltinCommandId;
  /** Side-chat session this row indexes (Batch 13). */
  sideChatId?: string;
}

/** One persisted side-chat session, as indexed by universal search. */
export interface UniversalSearchSideChat {
  id: string;
  title: string;
  sourceSessionTitle?: string;
  /** User labels attached to the side chat; matched as search keywords. */
  tags?: readonly string[];
}

export interface UniversalSearchSession {
  id: string;
  title: string;
  workspace?: string;
}

export interface UniversalSearchFile {
  path: string;
  title?: string;
}

/** One `change_review` diff row, normalised to camelCase for the renderer. */
export interface ChangeReviewLine {
  kind?: string;
  text?: string;
  oldLine?: number;
  newLine?: number;
}

/** One file's `change_review` snapshot, ready to be indexed by line. */
export interface ChangeReviewFile {
  path: string;
  lines?: readonly ChangeReviewLine[];
}

export interface UniversalSearchSources {
  sessions?: readonly UniversalSearchSession[];
  files?: readonly UniversalSearchFile[];
  hunks?: readonly ChangeReviewFile[];
  sideChats?: readonly UniversalSearchSideChat[];
  /** Built-in commands are included unless explicitly disabled. */
  includeCommands?: boolean;
}

export const SOURCE_LABELS: Record<UniversalSearchSource, string> = {
  session: "会话",
  file: "文件",
  command: "命令",
  hunk: "改动",
  "side-chat": "侧对话",
};

const SOURCE_ORDER: Record<UniversalSearchSource, number> = {
  command: 4,
  session: 3,
  "side-chat": 3,
  file: 2,
  hunk: 1,
};

export const BUILTIN_COMMANDS: readonly UniversalSearchItem[] = [
  {
    id: "command:review",
    source: "command",
    title: "Review",
    subtitle: "审阅当前改动",
    command: "review",
    keywords: "diff 差异 审阅 review",
  },
  {
    id: "command:open-file",
    source: "command",
    title: "Open File",
    subtitle: "打开工作区文件",
    command: "open-file",
    keywords: "file 文件 打开 open",
  },
  {
    id: "command:terminal",
    source: "command",
    title: "Terminal",
    subtitle: "打开终端",
    command: "terminal",
    keywords: "shell 终端 命令 terminal",
  },
  {
    id: "command:browser",
    source: "command",
    title: "Browser",
    subtitle: "打开浏览器预览",
    command: "browser",
    keywords: "web 浏览器 网页 browser",
  },
  {
    id: "command:side-question",
    source: "command",
    title: "Side Question",
    subtitle: "在旁问中继续",
    command: "side-question",
    keywords: "side chat 旁问 追问 question",
  },
];

export function basename(path: string): string {
  const normalized = path.replace(/\\/g, "/").replace(/\/+$/, "");
  const index = normalized.lastIndexOf("/");
  return index >= 0 ? normalized.slice(index + 1) : normalized;
}

/** Flatten every source into one searchable list. */
export function buildUniversalSearchItems(
  sources: UniversalSearchSources = {},
): UniversalSearchItem[] {
  const items: UniversalSearchItem[] = [];
  const seen = new Set<string>();
  const push = (item: UniversalSearchItem) => {
    if (seen.has(item.id)) {
      return;
    }
    seen.add(item.id);
    items.push(item);
  };

  for (const session of sources.sessions ?? []) {
    const title = session.title.trim();
    if (!title) {
      continue;
    }
    push({
      id: `session:${session.id}`,
      source: "session",
      title,
      subtitle: session.workspace,
      sessionId: session.id,
      keywords: "会话 session",
    });
  }

  for (const sideChat of sources.sideChats ?? []) {
    const title = (sideChat.title ?? "").trim();
    if (!title) {
      continue;
    }
    const tags = (sideChat.tags ?? []).map((tag) => tag.trim()).filter(Boolean);
    const tagLine = tags.map((tag) => `#${tag}`).join(" ");
    const origin = sideChat.sourceSessionTitle
      ? `来自：${sideChat.sourceSessionTitle}`
      : "侧对话";
    push({
      id: `side-chat:${sideChat.id}`,
      source: "side-chat",
      title,
      subtitle: tagLine ? `${origin} · ${tagLine}` : origin,
      sideChatId: sideChat.id,
      keywords: ["侧对话 旁问 side chat", ...tags].join(" "),
    });
  }

  for (const file of sources.files ?? []) {
    const path = file.path.trim();
    if (!path) {
      continue;
    }
    push({
      id: `file:${path}`,
      source: "file",
      title: file.title?.trim() || basename(path),
      subtitle: path,
      path,
      keywords: "文件 file",
    });
  }

  if (sources.includeCommands !== false) {
    for (const command of BUILTIN_COMMANDS) {
      push({ ...command });
    }
  }

  for (const file of sources.hunks ?? []) {
    const path = file.path.trim();
    if (!path) {
      continue;
    }
    (file.lines ?? []).forEach((line, index) => {
      if (!line.kind || line.kind === "same") {
        return;
      }
      const text = (line.text ?? "").trim();
      if (!text) {
        return;
      }
      const lineNo = line.newLine ?? line.oldLine ?? index + 1;
      const sign = line.kind === "add" ? "+" : "-";
      push({
        id: `hunk:${path}:${lineNo}:${sign}:${index}`,
        source: "hunk",
        title: `${sign}${text.length > 120 ? `${text.slice(0, 117)}...` : text}`,
        subtitle: `${basename(path)}:${lineNo}`,
        keywords: `${path} ${sign === "+" ? "新增 added" : "删除 removed"}`,
        path,
        line: lineNo,
      });
    });
  }

  return items;
}

/**
 * Relevance score for one item. Zero means "does not match".
 * Every query token must appear somewhere in the item; title hits outrank
 * subtitle / path / keyword hits.
 */
export function scoreUniversalSearchItem(item: UniversalSearchItem, query: string): number {
  const needle = query.trim().toLowerCase();
  if (!needle) {
    return 1;
  }
  const title = item.title.toLowerCase();
  const subtitle = (item.subtitle ?? "").toLowerCase();
  const path = (item.path ?? "").toLowerCase();
  const keywords = (item.keywords ?? "").toLowerCase();
  const haystack = `${title} ${subtitle} ${path} ${keywords}`;
  const tokens = needle.split(/\s+/).filter(Boolean);
  if (!tokens.every((token) => haystack.includes(token))) {
    return 0;
  }

  let score = 10;
  if (title === needle) {
    score = 100;
  } else if (title.startsWith(needle)) {
    score = 80;
  } else if (title.includes(needle)) {
    score = 60;
  } else if (subtitle.includes(needle)) {
    score = 40;
  } else if (path.includes(needle)) {
    score = 30;
  } else if (keywords.includes(needle)) {
    score = 20;
  }
  if (tokens.length > 1 && tokens.every((token) => title.includes(token))) {
    score += 5;
  }
  return score + SOURCE_ORDER[item.source];
}

/** Filter + rank, preserving the source list order for an empty query. */
export function filterUniversalSearch(
  items: readonly UniversalSearchItem[],
  query: string,
): UniversalSearchItem[] {
  if (!query.trim()) {
    return [...items];
  }
  return items
    .map((item) => ({ item, score: scoreUniversalSearchItem(item, query) }))
    .filter((entry) => entry.score > 0)
    .sort((a, b) => b.score - a.score || a.item.title.localeCompare(b.item.title))
    .map((entry) => entry.item);
}

export function isUniversalSearchShortcut(
  event: Pick<KeyboardEvent, "key" | "ctrlKey" | "metaKey" | "altKey">,
): boolean {
  return (event.ctrlKey || event.metaKey) && !event.altKey && event.key.toLowerCase() === "p";
}

/** Window-level Ctrl+P / Cmd+P binding. The latest callback is always used. */
export function useUniversalSearchShortcut(onOpen: () => void, enabled = true): void {
  const latest = useRef(onOpen);
  latest.current = onOpen;
  useEffect(() => {
    if (!enabled || typeof window === "undefined") {
      return;
    }
    const handler = (event: KeyboardEvent) => {
      if (!isUniversalSearchShortcut(event)) {
        return;
      }
      event.preventDefault();
      latest.current();
    };
    window.addEventListener("keydown", handler);
    return () => window.removeEventListener("keydown", handler);
  }, [enabled]);
}

export interface UniversalSearchTriggerProps {
  onPressed: () => void;
  disabled?: boolean;
  className?: string;
  /** Visible placeholder text; the accessible name stays `全局搜索`. */
  label?: string;
}

export function UniversalSearchTrigger({
  onPressed,
  disabled = false,
  className,
  label = "搜索",
}: UniversalSearchTriggerProps) {
  return (
    <button
      type="button"
      className={
        className ? `lunac-universal-search-trigger ${className}` : "lunac-universal-search-trigger"
      }
      aria-label="全局搜索"
      disabled={disabled}
      onClick={onPressed}
    >
      <svg
        width="13"
        height="13"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
      >
        <circle cx="11" cy="11" r="7" />
        <path d="M16.5 16.5L21 21" />
      </svg>
      <span className="lunac-universal-search-trigger__label">{label}</span>
      <kbd className="lunac-universal-search-trigger__hint">Ctrl+P</kbd>
    </button>
  );
}

export interface UniversalSearchProps {
  open: boolean;
  items: readonly UniversalSearchItem[];
  onClose: () => void;
  onSelect: (item: UniversalSearchItem) => void;
  placeholder?: string;
  emptyLabel?: string;
  /**
   * `container` keeps the dimmed backdrop and the dialog inside the nearest
   * positioned ancestor (Preview workspace / chat column) instead of covering
   * the whole window.
   */
  scope?: "container" | "viewport";
}

export function UniversalSearch({
  open,
  items,
  onClose,
  onSelect,
  placeholder = "搜索会话、文件、命令与改动...",
  emptyLabel = "没有匹配结果",
  scope = "viewport",
}: UniversalSearchProps) {
  const [query, setQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const results = useMemo(() => filterUniversalSearch(items, query), [items, query]);
  const boundedIndex = results.length === 0 ? 0 : Math.min(activeIndex, results.length - 1);
  const active = results[boundedIndex];

  useEffect(() => {
    if (!open) {
      return;
    }
    setQuery("");
    setActiveIndex(0);
    inputRef.current?.focus();
  }, [open]);

  useEffect(() => {
    setActiveIndex(0);
  }, [query]);

  if (!open) {
    return null;
  }

  const choose = (item: UniversalSearchItem | undefined) => {
    if (!item) {
      return;
    }
    onSelect(item);
    onClose();
  };

  return (
    <div
      className="lunac-universal-search"
      data-scope={scope}
      role="dialog"
      aria-modal="true"
      aria-label="全局搜索"
    >
      <button
        type="button"
        className="lunac-universal-search__backdrop"
        aria-label="关闭搜索"
        onClick={onClose}
      />
      <div className="lunac-universal-search__panel">
        <div className="lunac-universal-search__field">
          <svg
            width="14"
            height="14"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <circle cx="11" cy="11" r="7" />
            <path d="M16.5 16.5L21 21" />
          </svg>
          <input
            ref={inputRef}
            className="lunac-universal-search__input"
            role="combobox"
            aria-label="全局搜索输入"
            aria-expanded="true"
            aria-controls="universal-search-results"
            aria-autocomplete="list"
            placeholder={placeholder}
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "ArrowDown") {
                event.preventDefault();
                setActiveIndex((index) => Math.min(results.length - 1, index + 1));
              } else if (event.key === "ArrowUp") {
                event.preventDefault();
                setActiveIndex((index) => Math.max(0, index - 1));
              } else if (event.key === "Enter") {
                event.preventDefault();
                choose(active);
              } else if (event.key === "Escape") {
                event.preventDefault();
                onClose();
              }
            }}
          />
          <kbd className="lunac-universal-search__hint">Esc</kbd>
        </div>
        <ul
          id="universal-search-results"
          role="listbox"
          aria-label="搜索结果"
          className="lunac-universal-search__results"
        >
          {results.length === 0 ? (
            <li className="lunac-universal-search__empty">{emptyLabel}</li>
          ) : (
            results.map((item, index) => (
              <li key={item.id} role="option" aria-selected={index === boundedIndex}>
                <button
                  type="button"
                  className="lunac-universal-search__result"
                  data-active={index === boundedIndex ? "true" : "false"}
                  onMouseEnter={() => setActiveIndex(index)}
                  onClick={() => choose(item)}
                >
                  <span
                    className="lunac-universal-search__badge"
                    data-source={item.source}
                  >
                    {SOURCE_LABELS[item.source]}
                  </span>
                  <span className="lunac-universal-search__text">
                    <span className="lunac-universal-search__title">{item.title}</span>
                    {item.subtitle ? (
                      <span className="lunac-universal-search__subtitle">{item.subtitle}</span>
                    ) : null}
                  </span>
                </button>
              </li>
            ))
          )}
        </ul>
      </div>
    </div>
  );
}
