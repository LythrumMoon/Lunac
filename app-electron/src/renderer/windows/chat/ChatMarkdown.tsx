/**
 * Render-once Markdown for chat answers (EM-08).
 *
 * Ports the subset Flutter's `chat_markdown.dart` actually renders: headings,
 * paragraphs, lists, quotes, dividers, fenced code, inline bold/italic/code,
 * clickable absolute-path and workspace-file pills, and URLs. Unknown syntax is
 * kept as plain text. No `dangerouslySetInnerHTML`, so selection and copy stay
 * native.
 */

import { Fragment, useMemo, type ReactNode } from "react";

import { canonicalPath } from "../../api/canonicalPath";
import { openUrlInSystemBrowser } from "../../utils/systemBrowser";
import { isLiveArtifactBlock, LiveArtifactCard } from "./LiveArtifactCard";

export type InlineKind = "text" | "bold" | "italic" | "code" | "path" | "filePath" | "url";

export interface InlineToken {
  kind: InlineKind;
  text: string;
}

export type BlockKind =
  | "paragraph"
  | "heading"
  | "bullet"
  | "ordered"
  | "list"
  | "code"
  | "quote"
  | "divider"
  | "table";

/** One list row with the indentation depth that produced it. */
export interface ListEntry {
  /** Leading whitespace width: deeper entries nest under the previous item. */
  indent: number;
  ordered: boolean;
  /** Explicit first number of an ordered run (`3.` -> 3). */
  start: number;
  text: string;
}

export interface MarkdownBlock {
  kind: BlockKind;
  text: string;
  level: number;
  language: string;
  items: string[];
  /** `list` only: every row with its indentation depth and numbering. */
  entries?: ListEntry[];
  /** `table` only: column headers. */
  header?: string[];
  /** `table` only: body rows, each already split into cells. */
  rows?: string[][];
}

const PATH_AT = /(?<![A-Za-z0-9])(?:[A-Za-z]:[\\/]|\\\\)[^\s<>"|?*]+/y;
const URL_AT = /https?:\/\/[^\s<>"`]+/iy;
const PATH_TAIL = /[.,;:!?，。；：！？、）)】」』]+$/;

const CODE_FILE_EXTENSIONS =
  "rs|dart|md|json|ps1|html|css|js|ts|tsx|jsx|py|toml|yaml|yml|txt|csv|sh|bat|" +
  "cfg|ini|svg|png|jpg|jpeg|gif|glb|kt|java|go|c|h|cpp|hpp";

const INLINE_FILE_PATH = new RegExp(
  `^(?:[\\w.\\-]+[\\\\/])*[\\w.\\-]+\\.(?:${CODE_FILE_EXTENSIONS})$`,
  "i",
);

export function trimPathTail(raw: string): string {
  return raw.replace(PATH_TAIL, "");
}

export function looksLikeInlineFilePath(raw: string): boolean {
  const text = raw.trim();
  if (!text || text.includes(" ")) {
    return false;
  }
  // Batch 1: a bare file name (`host.html`) carries no workspace hint, so it
  // stays ordinary inline code instead of a file card that the preview panel
  // has to reject as "outside the workspace".
  if (!/[\\/]/.test(text)) {
    return false;
  }
  if (INLINE_FILE_PATH.test(text)) {
    return true;
  }
  return /[\\/]/.test(text) && !text.includes("(") && !text.includes(")");
}

/**
 * Batch 1: inline path pills show only the file name; the full path moves to
 * the `title` tooltip so a long workspace path no longer floods the answer.
 */
export function compactPathLabel(path: string): string {
  const value = (path ?? "").trim().replace(/[\\/]+$/, "");
  if (!value) {
    return value;
  }
  const parts = value.split(/[\\/]/).filter(Boolean);
  return parts.length > 0 ? parts[parts.length - 1] : value;
}

export function canonicalChangedPath(path: string, workspace = ""): string {
  return canonicalPath(path, { workspace });
}

/** Split one line of Markdown into inline tokens. */
export function parseInline(source: string): InlineToken[] {
  const tokens: InlineToken[] = [];
  let buffer = "";

  const flush = () => {
    if (buffer) {
      tokens.push({ kind: "text", text: buffer });
      buffer = "";
    }
  };

  let index = 0;
  while (index < source.length) {
    const character = source[index];

    if (character === "`") {
      const end = source.indexOf("`", index + 1);
      if (end > index + 1) {
        const inner = source.slice(index + 1, end);
        const trimmed = inner.trim();
        PATH_AT.lastIndex = 0;
        const wholePath = PATH_AT.exec(trimmed);
        const isWholePath = wholePath !== null && wholePath.index === 0 && wholePath[0].length === trimmed.length;
        URL_AT.lastIndex = 0;
        const wholeUrl = URL_AT.exec(trimmed);
        const isWholeUrl = wholeUrl !== null && wholeUrl.index === 0 && wholeUrl[0].length === trimmed.length;
        flush();
        if (isWholePath) {
          tokens.push({ kind: "path", text: trimPathTail(trimmed) });
        } else if (isWholeUrl) {
          tokens.push({ kind: "url", text: trimPathTail(trimmed) });
        } else if (looksLikeInlineFilePath(trimmed)) {
          tokens.push({ kind: "filePath", text: trimmed });
        } else {
          tokens.push({ kind: "code", text: inner });
        }
        index = end + 1;
        continue;
      }
    }

    if ((character === "*" || character === "_") && source[index + 1] === character) {
      const end = source.indexOf(`${character}${character}`, index + 2);
      if (end > index + 2) {
        flush();
        tokens.push({ kind: "bold", text: source.slice(index + 2, end) });
        index = end + 2;
        continue;
      }
    }

    if (character === "*" || character === "_") {
      const end = source.indexOf(character, index + 1);
      const inner = end > index + 1 ? source.slice(index + 1, end) : "";
      if (end > index + 1 && inner.trim() === inner && !inner.startsWith(" ") && !inner.endsWith(" ")) {
        flush();
        tokens.push({ kind: "italic", text: inner });
        index = end + 1;
        continue;
      }
    }

    URL_AT.lastIndex = index;
    const url = URL_AT.exec(source);
    if (url && url.index === index) {
      const raw = trimPathTail(url[0]);
      if (raw.length >= 8) {
        flush();
        tokens.push({ kind: "url", text: raw });
        index += raw.length;
        continue;
      }
    }

    PATH_AT.lastIndex = index;
    const path = PATH_AT.exec(source);
    if (path && path.index === index) {
      const raw = trimPathTail(path[0]);
      if (raw.length >= 4) {
        flush();
        tokens.push({ kind: "path", text: raw });
        index += raw.length;
        continue;
      }
    }

    buffer += character;
    index += 1;
  }
  flush();
  return tokens;
}

const HEADING = /^(#{1,6})\s+(.*)$/;
const BULLET = /^[-*+]\s+(.*)$/;
const ORDERED = /^\d+[.)]\s+(.*)$/;
/** Leading whitespace of a line, before `trim()` throws the nesting away. */
const INDENT = /^[ \t]*/;
/** Ordered marker that keeps its explicit number so `<ol start>` can resume. */
const ORDERED_START = /^(\d+)[.)]\s+(.*)$/;
const DIVIDER = /^(?:-{3,}|\*{3,}|_{3,})$/;
/** A pipe-table row: must have at least one interior `|`. */
const TABLE_ROW = /^\|.*\|$/;
/** The `|---|---|:--:|` separator under a table header. */
const TABLE_DIVIDER = /^\|?\s*:?-+:?\s*(?:\|\s*:?-+:?\s*)*\|?\s*$/;

/** Width of a line's leading whitespace, tabs counted as four columns. */
export function lineIndent(line: string): number {
  const match = INDENT.exec(line);
  if (!match) {
    return 0;
  }
  let width = 0;
  for (const character of match[0]) {
    width += character === "\t" ? 4 : 1;
  }
  return width;
}

/**
 * Batch 1: one list row, or `null` when the line is not a list marker. The
 * indentation is preserved so nested rows nest instead of flattening, and an
 * ordered marker keeps its explicit number so `2.` / `3.` never restart at 1.
 */
export function listEntryForLine(line: string): ListEntry | null {
  const indent = lineIndent(line);
  const body = line.trim();
  const bullet = BULLET.exec(body);
  if (bullet) {
    return { indent, ordered: false, start: 1, text: bullet[1] };
  }
  const ordered = ORDERED_START.exec(body);
  if (ordered) {
    const start = Number.parseInt(ordered[1], 10);
    return {
      indent,
      ordered: true,
      start: Number.isFinite(start) && start > 0 ? start : 1,
      text: ordered[2],
    };
  }
  return null;
}

/** Split `| a | b |` into `["a", "b"]`, honouring `\|` escapes. */
function splitTableRow(line: string): string[] {
  const trimmed = line.trim().replace(/^\|/, "").replace(/\|$/, "");
  const cells: string[] = [];
  let buffer = "";
  for (let index = 0; index < trimmed.length; index += 1) {
    const character = trimmed[index];
    if (character === "\\" && trimmed[index + 1] === "|") {
      buffer += "|";
      index += 1;
      continue;
    }
    if (character === "|") {
      cells.push(buffer.trim());
      buffer = "";
      continue;
    }
    buffer += character;
  }
  cells.push(buffer.trim());
  return cells;
}

/** Line-based block parser for the Markdown subset. */
export function parseMarkdown(source: string): MarkdownBlock[] {
  const lines = source.replace(/\r\n/g, "\n").split("\n");
  const blocks: MarkdownBlock[] = [];
  let index = 0;

  const push = (kind: BlockKind, text = "", extra: Partial<MarkdownBlock> = {}) => {
    blocks.push({ kind, text, level: 0, language: "", items: [], ...extra });
  };

  while (index < lines.length) {
    const line = lines[index];
    const trimmed = line.trim();

    if (!trimmed) {
      index += 1;
      continue;
    }

    if (trimmed.startsWith("```")) {
      const language = trimmed.slice(3).trim();
      const code: string[] = [];
      index += 1;
      while (index < lines.length && !lines[index].trim().startsWith("```")) {
        code.push(lines[index]);
        index += 1;
      }
      index += 1;
      push("code", code.join("\n"), { language });
      continue;
    }

    const heading = HEADING.exec(trimmed);
    if (heading) {
      push("heading", heading[2], { level: heading[1].length });
      index += 1;
      continue;
    }

    if (DIVIDER.test(trimmed)) {
      push("divider");
      index += 1;
      continue;
    }

    if (trimmed.startsWith(">")) {
      const quote: string[] = [];
      while (index < lines.length && lines[index].trim().startsWith(">")) {
        quote.push(lines[index].trim().replace(/^>\s?/, ""));
        index += 1;
      }
      push("quote", quote.join("\n"));
      continue;
    }

    // Batch 1: `trim()` used to swallow every leading indent, which flattened
    // indented sub-items and reset a following `2.` / `3.` back to 1. The whole
    // run (nested rows included) is now collected with its indentation depth:
    // a flat run keeps the `bullet` / `ordered` block, a nested run becomes one
    // `list` block that renders real nested `<ul>` / `<ol start>` levels.
    const firstEntry = listEntryForLine(line);
    if (firstEntry) {
      const run: ListEntry[] = [firstEntry];
      index += 1;
      while (index < lines.length) {
        const next = listEntryForLine(lines[index]);
        if (!next) {
          break;
        }
        run.push(next);
        index += 1;
      }
      const nested = run.some((entry) => entry.indent > 0);
      const items = run.map((entry) => entry.text);
      if (nested) {
        push("list", "", { items, entries: run });
      } else {
        push(firstEntry.ordered ? "ordered" : "bullet", "", { items, entries: run });
      }
      continue;
    }

    // Pipe table: a header row, a `|---|` separator, then body rows. The
    // separator is what distinguishes a table from a paragraph that happens to
    // contain pipes, so a bare `a | b` line stays a paragraph.
    if (
      TABLE_ROW.test(trimmed) &&
      index + 1 < lines.length &&
      TABLE_DIVIDER.test(lines[index + 1].trim())
    ) {
      const header = splitTableRow(trimmed);
      const rows: string[][] = [];
      index += 2;
      while (index < lines.length && TABLE_ROW.test(lines[index].trim())) {
        rows.push(splitTableRow(lines[index].trim()));
        index += 1;
      }
      push("table", "", { header, rows });
      continue;
    }

    const paragraph: string[] = [line];
    index += 1;
    while (index < lines.length) {
      const next = lines[index];
      const nextTrimmed = next.trim();
      if (
        !nextTrimmed ||
        nextTrimmed.startsWith("```") ||
        HEADING.test(nextTrimmed) ||
        DIVIDER.test(nextTrimmed) ||
        nextTrimmed.startsWith(">") ||
        BULLET.test(nextTrimmed) ||
        ORDERED.test(nextTrimmed) ||
        // A table can start anywhere a paragraph can: without this the header
        // row would be swallowed into the previous paragraph.
        (TABLE_ROW.test(nextTrimmed) &&
          index + 1 < lines.length &&
          TABLE_DIVIDER.test(lines[index + 1].trim()))
      ) {
        break;
      }
      paragraph.push(next);
      index += 1;
    }
    push("paragraph", paragraph.join("\n"));
  }

  return blocks;
}

export interface ChatMarkdownProps {
  text: string;
  onOpenFile?: (path: string) => void;
  onOpenUrl?: (url: string) => void;
}

function InlineText({
  text,
  onOpenFile,
  onOpenUrl,
}: {
  text: string;
  onOpenFile?: (path: string) => void;
  onOpenUrl?: (url: string) => void;
}): ReactNode {
  const tokens = parseInline(text);
  return tokens.map((token, index) => {
    switch (token.kind) {
      case "bold":
        return <strong key={index}>{token.text}</strong>;
      case "italic":
        return <em key={index}>{token.text}</em>;
      case "code":
        return (
          <code key={index} className="lunac-md__code">
            {token.text}
          </code>
        );
      case "path":
      case "filePath":
        return (
          <button
            key={index}
            type="button"
            className="lunac-md__path"
            title={`在预览区打开 ${token.text}`}
            data-path={token.text}
            onClick={(event) => {
              event.stopPropagation();
              onOpenFile?.(token.text);
            }}
          >
            {compactPathLabel(token.text)}
          </button>
        );
      case "url":
        return (
          <span key={index} className="lunac-md__url-card" data-url={token.text}>
            <button
              type="button"
              className="lunac-md__url"
              title={`在预览区打开 ${token.text}（按住 Shift 用系统浏览器打开）`}
              onClick={(event) => {
                event.stopPropagation();
                // P1.1：click 落在预览工作区的 url 标签页，Shift 才丢给系统浏览器。
                if (event.shiftKey || event.ctrlKey || event.metaKey) {
                  openUrlInSystemBrowser(token.text);
                  return;
                }
                onOpenUrl?.(token.text);
              }}
              onAuxClick={(event) => {
                // Middle click: the browser habit is "open outside".
                if (event.button === 1) {
                  event.stopPropagation();
                  openUrlInSystemBrowser(token.text);
                }
              }}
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
                <path d="M10 13a5 5 0 0 0 7 0l3-3a5 5 0 0 0-7-7l-1.5 1.5" />
                <path d="M14 11a5 5 0 0 0-7 0l-3 3a5 5 0 0 0 7 7l1.5-1.5" />
              </svg>
              <span className="lunac-md__url-text">{token.text}</span>
            </button>
            <button
              type="button"
              className="lunac-md__url-open"
              title="在系统浏览器打开"
              aria-label="在系统浏览器打开"
              onClick={(event) => {
                event.stopPropagation();
                openUrlInSystemBrowser(token.text);
              }}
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
                <path d="M14 4h6v6" />
                <path d="M20 4l-8.5 8.5" />
                <path d="M18 14v4a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4" />
              </svg>
            </button>
          </span>
        );
      default:
        return <Fragment key={index}>{token.text}</Fragment>;
    }
  });
}

/**
 * Batch 1: nested list rows rendered as nested `<ul>` / `<ol>` levels. A deeper
 * indent opens a child list inside the previous item; an ordered run inside a
 * level keeps its own `<ol start>` so numbering continues instead of resetting.
 */
function renderListEntries(
  entries: readonly ListEntry[],
  onOpenFile?: (path: string) => void,
  onOpenUrl?: (url: string) => void,
): ReactNode {
  return renderListLevel(entries, 0, 0, onOpenFile, onOpenUrl);
}

function renderListLevel(
  entries: readonly ListEntry[],
  start: number,
  depth: number,
  onOpenFile?: (path: string) => void,
  onOpenUrl?: (url: string) => void,
): ReactNode {
  const rows: Array<{ entry: ListEntry; children: ListEntry[] }> = [];
  let index = start;
  const base = entries[start]?.indent ?? 0;
  while (index < entries.length) {
    const entry = entries[index];
    if (index > start && entry.indent < base) {
      break;
    }
    if (entry.indent > base) {
      // A deeper row belongs to the previous item; the caller consumed it.
      break;
    }
    const children: ListEntry[] = [];
    index += 1;
    while (index < entries.length && entries[index].indent > base) {
      children.push(entries[index]);
      index += 1;
    }
    rows.push({ entry, children });
  }
  const ordered = rows[0]?.entry.ordered ?? false;
  const listItems = rows.map((row, rowIndex) => (
    <li key={rowIndex}>
      <InlineText text={row.entry.text} onOpenFile={onOpenFile} onOpenUrl={onOpenUrl} />
      {row.children.length > 0 ? (
        <div className="lunac-md__list-child">
          {renderListLevel(row.children, 0, depth + 1, onOpenFile, onOpenUrl)}
        </div>
      ) : null}
    </li>
  ));
  if (ordered) {
    const first = rows[0]?.entry.start ?? 1;
    return (
      <ol className="lunac-md__list" start={first > 1 ? first : undefined}>
        {listItems}
      </ol>
    );
  }
  return <ul className="lunac-md__list">{listItems}</ul>;
}

export function ChatMarkdown({ text, onOpenFile, onOpenUrl }: ChatMarkdownProps) {
  // Streaming used to re-parse the whole answer for every delta: the parse is
  // O(length) and it ran dozens of times per reply, which is a visible slice of
  // the renderer's CPU while an answer is arriving.
  const blocks = useMemo(() => parseMarkdown(text), [text]);
  return (
    <div className="lunac-md" data-testid="chat-markdown">
      {blocks.map((block, index) => {
        switch (block.kind) {
          case "heading": {
            const Tag = (block.level <= 2 ? "h2" : "h3") as "h2" | "h3";
            return (
              <Tag key={index} className="lunac-md__heading" data-level={block.level}>
                <InlineText text={block.text} onOpenFile={onOpenFile} onOpenUrl={onOpenUrl} />
              </Tag>
            );
          }
          case "bullet":
            return (
              <ul key={index} className="lunac-md__list">
                {block.items.map((item, itemIndex) => (
                  <li key={itemIndex}>
                    <InlineText text={item} onOpenFile={onOpenFile} onOpenUrl={onOpenUrl} />
                  </li>
                ))}
              </ul>
            );
          case "ordered":
            return (
              <ol
                key={index}
                className="lunac-md__list"
                start={(block.entries?.[0]?.start ?? 1) > 1 ? block.entries?.[0]?.start : undefined}
              >
                {block.items.map((item, itemIndex) => (
                  <li key={itemIndex}>
                    <InlineText text={item} onOpenFile={onOpenFile} onOpenUrl={onOpenUrl} />
                  </li>
                ))}
              </ol>
            );
          case "list":
            return (
              <div key={index} className="lunac-md__list-tree" data-testid="chat-markdown-list">
                {renderListEntries(block.entries ?? [], onOpenFile, onOpenUrl)}
              </div>
            );
          case "code":
            if (isLiveArtifactBlock(block.language, block.text)) {
              return (
                <LiveArtifactCard
                  key={index}
                  language={block.language}
                  code={block.text}
                />
              );
            }
            return (
              <pre key={index} className="lunac-md__pre" data-language={block.language}>
                <code>{block.text}</code>
              </pre>
            );
          case "quote":
            return (
              <blockquote key={index} className="lunac-md__quote">
                <InlineText text={block.text} onOpenFile={onOpenFile} onOpenUrl={onOpenUrl} />
              </blockquote>
            );
          case "divider":
            return <hr key={index} className="lunac-md__divider" />;
          case "table": {
            const header = block.header ?? [];
            const rows = block.rows ?? [];
            return (
              <div key={index} className="lunac-md__table-wrap">
                <table className="lunac-md__table" data-testid="chat-markdown-table">
                  <thead>
                    <tr>
                      {header.map((cell, cellIndex) => (
                        <th key={cellIndex}>
                          <InlineText
                            text={cell}
                            onOpenFile={onOpenFile}
                            onOpenUrl={onOpenUrl}
                          />
                        </th>
                      ))}
                    </tr>
                  </thead>
                  <tbody>
                    {rows.map((row, rowIndex) => (
                      <tr key={rowIndex}>
                        {row.map((cell, cellIndex) => (
                          <td key={cellIndex}>
                            <InlineText
                              text={cell}
                              onOpenFile={onOpenFile}
                              onOpenUrl={onOpenUrl}
                            />
                          </td>
                        ))}
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            );
          }
          default:
            return (
              <p key={index} className="lunac-md__p">
                <InlineText text={block.text} onOpenFile={onOpenFile} onOpenUrl={onOpenUrl} />
              </p>
            );
        }
      })}
    </div>
  );
}
