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
  | "code"
  | "quote"
  | "divider"
  | "table";

export interface MarkdownBlock {
  kind: BlockKind;
  text: string;
  level: number;
  language: string;
  items: string[];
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
  if (INLINE_FILE_PATH.test(text)) {
    return true;
  }
  return /[\\/]/.test(text) && !text.includes("(") && !text.includes(")");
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
const DIVIDER = /^(?:-{3,}|\*{3,}|_{3,})$/;
/** A pipe-table row: must have at least one interior `|`. */
const TABLE_ROW = /^\|.*\|$/;
/** The `|---|---|:--:|` separator under a table header. */
const TABLE_DIVIDER = /^\|?\s*:?-+:?\s*(?:\|\s*:?-+:?\s*)*\|?\s*$/;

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

    if (BULLET.test(trimmed)) {
      const items: string[] = [];
      while (index < lines.length && BULLET.test(lines[index].trim())) {
        items.push(BULLET.exec(lines[index].trim())![1]);
        index += 1;
      }
      push("bullet", "", { items });
      continue;
    }

    if (ORDERED.test(trimmed)) {
      const items: string[] = [];
      while (index < lines.length && ORDERED.test(lines[index].trim())) {
        items.push(ORDERED.exec(lines[index].trim())![1]);
        index += 1;
      }
      push("ordered", "", { items });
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
            onClick={(event) => {
              event.stopPropagation();
              onOpenFile?.(token.text);
            }}
          >
            {token.text}
          </button>
        );
      case "url":
        return (
          <button
            key={index}
            type="button"
            className="lunac-md__url"
            title={token.text}
            onClick={(event) => {
              event.stopPropagation();
              onOpenUrl?.(token.text);
            }}
          >
            {token.text}
          </button>
        );
      default:
        return <Fragment key={index}>{token.text}</Fragment>;
    }
  });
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
              <ol key={index} className="lunac-md__list">
                {block.items.map((item, itemIndex) => (
                  <li key={itemIndex}>
                    <InlineText text={item} onOpenFile={onOpenFile} onOpenUrl={onOpenUrl} />
                  </li>
                ))}
              </ol>
            );
          case "code":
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
