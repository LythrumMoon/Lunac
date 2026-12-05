/**
 * Markdown preview (EM-13): block renderer with virtualized tables, KaTeX math,
 * clickable anchors and a raw/preview toggle.
 */

import { Fragment, useMemo, useState, type ReactNode } from "react";
import katex from "katex";
import "katex/dist/katex.min.css";

export type PreviewMarkdownKind =
  | "heading"
  | "paragraph"
  | "bullet"
  | "ordered"
  | "task"
  | "code"
  | "table"
  | "quote"
  | "divider"
  | "math";

export interface PreviewMarkdownBlock {
  kind: PreviewMarkdownKind;
  level: number;
  text: string;
  items: string[];
  lang: string;
  header: string[];
  rows: string[][];
  checked?: boolean[];
}

export type PreviewInlineKind = "text" | "bold" | "italic" | "code" | "link" | "math";

export interface PreviewInlineToken {
  kind: PreviewInlineKind;
  text: string;
  href?: string;
}

const FENCE = /^```(.*)$/;
const HEADING = /^(#{1,6})\s+(.*)$/;
const BULLET = /^[-*+]\s+(.*)$/;
const ORDERED = /^\d+[.)]\s+(.*)$/;
const TASK = /^[-*+]\s+\[([ xX])]\s+(.*)$/;
const DIVIDER = /^(?:-{3,}|\*{3,}|_{3,})$/;
const TABLE_SEPARATOR = /^\|?\s*:?-{3,}:?\s*(?:\|\s*:?-{3,}:?\s*)+\|?$/;

export function parsePreviewInline(source: string): PreviewInlineToken[] {
  const tokens: PreviewInlineToken[] = [];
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
        flush();
        tokens.push({ kind: "code", text: source.slice(index + 1, end) });
        index = end + 1;
        continue;
      }
    }

    if (character === "$") {
      const end = source.indexOf("$", index + 1);
      if (end > index + 1) {
        flush();
        tokens.push({ kind: "math", text: source.slice(index + 1, end) });
        index = end + 1;
        continue;
      }
    }

    if (character === "[") {
      const close = source.indexOf("](", index + 1);
      const end = close >= 0 ? source.indexOf(")", close + 2) : -1;
      if (close > 0 && end > close + 2) {
        flush();
        tokens.push({
          kind: "link",
          text: source.slice(index + 1, close),
          href: source.slice(close + 2, end),
        });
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
      if (end > index + 1 && inner.trim() === inner && !inner.startsWith(" ")) {
        flush();
        tokens.push({ kind: "italic", text: inner });
        index = end + 1;
        continue;
      }
    }

    buffer += character;
    index += 1;
  }
  flush();
  return tokens;
}

function splitTableRow(line: string): string[] {
  const trimmed = line.trim().replace(/^\|/, "").replace(/\|$/, "");
  return trimmed.split("|").map((cell) => cell.trim());
}

export function parsePreviewMarkdown(source: string): PreviewMarkdownBlock[] {
  const lines = source.replace(/\r\n/g, "\n").split("\n");
  const blocks: PreviewMarkdownBlock[] = [];
  let index = 0;

  const push = (block: Partial<PreviewMarkdownBlock> & { kind: PreviewMarkdownKind }) => {
    blocks.push({
      level: 0,
      text: "",
      items: [],
      lang: "",
      header: [],
      rows: [],
      ...block,
    });
  };

  while (index < lines.length) {
    const line = lines[index];
    const trimmed = line.trim();
    if (!trimmed) {
      index += 1;
      continue;
    }

    const fence = FENCE.exec(trimmed);
    if (fence) {
      const code: string[] = [];
      index += 1;
      while (index < lines.length && !lines[index].trim().startsWith("```")) {
        code.push(lines[index]);
        index += 1;
      }
      index += 1;
      push({ kind: "code", text: code.join("\n"), lang: fence[1].trim() });
      continue;
    }

    if (trimmed.startsWith("$$") && trimmed.endsWith("$$") && trimmed.length > 4) {
      push({ kind: "math", text: trimmed.slice(2, -2).trim() });
      index += 1;
      continue;
    }

    const heading = HEADING.exec(trimmed);
    if (heading) {
      push({ kind: "heading", level: heading[1].length, text: heading[2] });
      index += 1;
      continue;
    }

    if (DIVIDER.test(trimmed)) {
      push({ kind: "divider" });
      index += 1;
      continue;
    }

    if (trimmed.startsWith(">")) {
      const quote: string[] = [];
      while (index < lines.length && lines[index].trim().startsWith(">")) {
        quote.push(lines[index].trim().replace(/^>\s?/, ""));
        index += 1;
      }
      push({ kind: "quote", text: quote.join("\n") });
      continue;
    }

    if (trimmed.startsWith("|") && index + 1 < lines.length && TABLE_SEPARATOR.test(lines[index + 1].trim())) {
      const header = splitTableRow(trimmed);
      const rows: string[][] = [];
      index += 2;
      while (index < lines.length && lines[index].trim().startsWith("|")) {
        rows.push(splitTableRow(lines[index]));
        index += 1;
      }
      push({ kind: "table", header, rows });
      continue;
    }

    const task = TASK.exec(trimmed);
    if (task) {
      const items: string[] = [];
      const checked: boolean[] = [];
      while (index < lines.length) {
        const match = TASK.exec(lines[index].trim());
        if (!match) {
          break;
        }
        items.push(match[2]);
        checked.push(match[1].toLowerCase() === "x");
        index += 1;
      }
      push({ kind: "task", items, checked });
      continue;
    }

    if (BULLET.test(trimmed)) {
      const items: string[] = [];
      while (index < lines.length && BULLET.test(lines[index].trim())) {
        items.push(BULLET.exec(lines[index].trim())![1]);
        index += 1;
      }
      push({ kind: "bullet", items });
      continue;
    }

    if (ORDERED.test(trimmed)) {
      const items: string[] = [];
      while (index < lines.length && ORDERED.test(lines[index].trim())) {
        items.push(ORDERED.exec(lines[index].trim())![1]);
        index += 1;
      }
      push({ kind: "ordered", items });
      continue;
    }

    const paragraph = [line];
    index += 1;
    while (index < lines.length) {
      const next = lines[index].trim();
      if (
        !next ||
        FENCE.test(next) ||
        HEADING.test(next) ||
        DIVIDER.test(next) ||
        next.startsWith(">") ||
        next.startsWith("|") ||
        TASK.test(next) ||
        BULLET.test(next) ||
        ORDERED.test(next)
      ) {
        break;
      }
      paragraph.push(lines[index]);
      index += 1;
    }
    push({ kind: "paragraph", text: paragraph.join("\n") });
  }

  return blocks;
}

function renderMath(expression: string, displayMode: boolean): string {
  try {
    return katex.renderToString(expression, {
      displayMode,
      throwOnError: false,
      output: "html",
    });
  } catch {
    return "";
  }
}

function InlineMarkdown({
  text,
  onOpenLink,
}: {
  text: string;
  onOpenLink?: (href: string) => void;
}): ReactNode {
  const tokens = parsePreviewInline(text);
  return tokens.map((token, index) => {
    switch (token.kind) {
      case "bold":
        return <strong key={index}>{token.text}</strong>;
      case "italic":
        return <em key={index}>{token.text}</em>;
      case "code":
        return (
          <code key={index} className="lunac-markdown__code">
            {token.text}
          </code>
        );
      case "link":
        return (
          <a
            key={index}
            href={token.href}
            className="lunac-markdown__link"
            onClick={(event) => {
              event.preventDefault();
              onOpenLink?.(token.href ?? "");
            }}
          >
            {token.text}
          </a>
        );
      case "math":
        return (
          <span
            key={index}
            className="lunac-markdown__math"
            data-math={token.text}
            dangerouslySetInnerHTML={{ __html: renderMath(token.text, false) }}
          />
        );
      default:
        return <Fragment key={index}>{token.text}</Fragment>;
    }
  });
}

export interface VirtualizedTableProps {
  header: string[];
  rows: string[][];
  rowHeight?: number;
  overscan?: number;
  maxHeight?: number;
}

export function VirtualizedTable({
  header,
  rows,
  rowHeight = 28,
  overscan = 8,
  maxHeight = 320,
}: VirtualizedTableProps) {
  const [scrollTop, setScrollTop] = useState(0);
  const visibleCount = Math.max(1, Math.ceil(maxHeight / rowHeight)) + overscan * 2;
  const start = Math.max(0, Math.floor(scrollTop / rowHeight) - overscan);
  const end = Math.min(rows.length, start + visibleCount);
  const visible = rows.slice(start, end);

  return (
    <div
      className="lunac-markdown__table-wrap"
      data-virtualized="true"
      data-total-rows={rows.length}
      style={{ maxHeight }}
      onScroll={(event) => setScrollTop(event.currentTarget.scrollTop)}
    >
      <table className="lunac-markdown__table">
        <thead>
          <tr>
            {header.map((cell, index) => (
              <th key={index}>
                <InlineMarkdown text={cell} />
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {start > 0 ? (
            <tr aria-hidden="true">
              <td colSpan={header.length} style={{ height: start * rowHeight, padding: 0 }} />
            </tr>
          ) : null}
          {visible.map((row, rowIndex) => (
            <tr key={start + rowIndex} data-row-index={start + rowIndex}>
              {row.map((cell, cellIndex) => (
                <td key={cellIndex}>
                  <InlineMarkdown text={cell} />
                </td>
              ))}
            </tr>
          ))}
          {end < rows.length ? (
            <tr aria-hidden="true">
              <td
                colSpan={header.length}
                style={{ height: (rows.length - end) * rowHeight, padding: 0 }}
              />
            </tr>
          ) : null}
        </tbody>
      </table>
    </div>
  );
}

export interface MarkdownPreviewProps {
  text: string;
  mode?: "preview" | "raw";
  onModeChange?: (mode: "preview" | "raw") => void;
  onOpenLink?: (href: string) => void;
  maxTableHeight?: number;
}

export function MarkdownPreview({
  text,
  mode,
  onModeChange,
  onOpenLink,
  maxTableHeight = 320,
}: MarkdownPreviewProps) {
  const [internalMode, setInternalMode] = useState<"preview" | "raw">("preview");
  const activeMode = mode ?? internalMode;
  const blocks = useMemo(() => parsePreviewMarkdown(text), [text]);

  const setMode = (next: "preview" | "raw") => {
    if (mode === undefined) {
      setInternalMode(next);
    }
    onModeChange?.(next);
  };

  return (
    <section className="lunac-markdown-preview" data-mode={activeMode}>
      <header className="lunac-markdown-preview__head">
        <span className="lunac-markdown-preview__spacer" />
        <button
          type="button"
          data-active={activeMode === "preview" ? "true" : "false"}
          aria-pressed={activeMode === "preview"}
          onClick={() => setMode("preview")}
        >
          预览
        </button>
        <button
          type="button"
          data-active={activeMode === "raw" ? "true" : "false"}
          aria-pressed={activeMode === "raw"}
          onClick={() => setMode("raw")}
        >
          原文
        </button>
      </header>

      {activeMode === "raw" ? (
        <textarea
          className="lunac-markdown-preview__raw"
          aria-label="Markdown 原文"
          readOnly
          value={text}
        />
      ) : (
        <div className="lunac-markdown-preview__body">
          {blocks.map((block, index) => {
            switch (block.kind) {
              case "heading": {
                const Tag = (`h${Math.min(6, Math.max(1, block.level))}` as "h1" | "h2" | "h3" | "h4" | "h5" | "h6");
                return (
                  <Tag key={index} className="lunac-markdown-preview__heading">
                    <InlineMarkdown text={block.text} onOpenLink={onOpenLink} />
                  </Tag>
                );
              }
              case "code":
                return (
                  <pre key={index} className="lunac-markdown-preview__code" data-lang={block.lang}>
                    <code>{block.text}</code>
                  </pre>
                );
              case "quote":
                return (
                  <blockquote key={index} className="lunac-markdown-preview__quote">
                    <InlineMarkdown text={block.text} onOpenLink={onOpenLink} />
                  </blockquote>
                );
              case "divider":
                return <hr key={index} className="lunac-markdown-preview__rule" />;
              case "math":
                return (
                  <div
                    key={index}
                    className="lunac-markdown-preview__math-block"
                    dangerouslySetInnerHTML={{ __html: renderMath(block.text, true) }}
                  />
                );
              case "table":
                return (
                  <VirtualizedTable
                    key={index}
                    header={block.header}
                    rows={block.rows}
                    maxHeight={maxTableHeight}
                  />
                );
              case "task":
                return (
                  <ul key={index} className="lunac-markdown-preview__list">
                    {block.items.map((item, itemIndex) => (
                      <li key={itemIndex} className="lunac-markdown-preview__task">
                        <input
                          type="checkbox"
                          checked={block.checked?.[itemIndex] ?? false}
                          readOnly
                          aria-label={item}
                        />
                        <InlineMarkdown text={item} onOpenLink={onOpenLink} />
                      </li>
                    ))}
                  </ul>
                );
              case "bullet":
                return (
                  <ul key={index} className="lunac-markdown-preview__list">
                    {block.items.map((item, itemIndex) => (
                      <li key={itemIndex}>
                        <InlineMarkdown text={item} onOpenLink={onOpenLink} />
                      </li>
                    ))}
                  </ul>
                );
              case "ordered":
                return (
                  <ol key={index} className="lunac-markdown-preview__list">
                    {block.items.map((item, itemIndex) => (
                      <li key={itemIndex}>
                        <InlineMarkdown text={item} onOpenLink={onOpenLink} />
                      </li>
                    ))}
                  </ol>
                );
              default:
                return (
                  <p key={index} className="lunac-markdown-preview__p">
                    <InlineMarkdown text={block.text} onOpenLink={onOpenLink} />
                  </p>
                );
            }
          })}
        </div>
      )}
    </section>
  );
}
