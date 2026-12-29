import { useState } from "react";
import { parseNumberedCodeLines, tokenizeCodeLine } from "./codeHighlight";
import { splitCommandPaths } from "./formatters";

export interface CommandLineProps {
  command: string;
  className?: string;
  testId?: string;
  ariaLabel?: string;
  dataError?: boolean;
  /** Source language drive the tokenizer (`ts`, `rs`, `json`, `text`, …). */
  lang?: string;
  /** Marks terminal stdout/stderr so it renders as plain text with status + copy bar. */
  isOutput?: boolean;
}

/** Hard cap on preview lines: a 5 000-line dump must not stall the stream. */
const CODE_VIEW_MAX_LINES = 200;

export interface CodeViewProps {
  raw: string;
  lang?: string;
}

/**
 * Line gutter + syntax colours. The gutter is `user-select: none` so copying
 * the block never drags line numbers into the clipboard.
 */
export function CodeView({ raw, lang }: CodeViewProps) {
  const lines = parseNumberedCodeLines(raw);
  const visible = lines.slice(0, CODE_VIEW_MAX_LINES);
  const hidden = lines.length - visible.length;
  return (
    <span className="lunac-code-view">
      {visible.map((line, index) => (
        <span className="lunac-code-view__row" key={index}>
          <span className="lunac-code-view__lineno" aria-hidden="true">
            {line.lineNo ?? ""}
          </span>
          <span className="lunac-code-view__code">
            {tokenizeCodeLine(line.text, lang).map((token, tokenIndex) => (
              <span
                key={tokenIndex}
                className="lunac-code-view__token"
                data-token={token.kind}
              >
                {token.text}
              </span>
            ))}
          </span>
        </span>
      ))}
      {hidden > 0 ? (
        <span className="lunac-code-view__row">
          <span className="lunac-code-view__lineno" aria-hidden="true" />
          <span className="lunac-code-view__code" data-truncated="true">
            {`… 其余 ${hidden} 行已折叠`}
          </span>
        </span>
      ) : null}
    </span>
  );
}

/** A payload gets the code view once it spans lines or carries a gutter. */
function prefersCodeView(command: string): boolean {
  return /[\r\n]/.test(command) || parseNumberedCodeLines(command)[0]?.lineNo != null;
}

/**
 * A read-only command / output block whose path tokens carry the semantic
 * yellow; multi-line / numbered payloads upgrade to the syntax-highlighted
 * code view with a right-aligned line gutter.
 */
export function CommandLine({
  command,
  className,
  testId,
  ariaLabel,
  dataError,
  lang,
  isOutput = false,
}: CommandLineProps) {
  const [copied, setCopied] = useState(false);
  const boxClass = className
    ? `lunac-chat-action__cmd ${className}`
    : "lunac-chat-action__cmd";
  const meta = {
    "data-testid": testId,
    "data-error": dataError ? "true" : undefined,
    "aria-label": ariaLabel,
  };
  const copyText = () => {
    try {
      void navigator.clipboard?.writeText(command);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1200);
    } catch {
      // Clipboard may be unavailable in headless tests.
    }
  };

  // Shell stdout/stderr (`lang === "text"` or `isOutput`): render plain readable
  // monospace text inside a modern terminal card — never run JS/PS syntax
  // highlighting over plain prose/tables.
  if (isOutput || lang === "text") {
    const rawLines = command.split(/\r?\n/);
    const visibleText =
      rawLines.length > CODE_VIEW_MAX_LINES
        ? `${rawLines.slice(0, CODE_VIEW_MAX_LINES).join("\n")}\n… 其余 ${rawLines.length - CODE_VIEW_MAX_LINES} 行已折叠`
        : command;
    return (
      <div className="lunac-term-card" data-error={dataError ? "true" : "false"}>
        <div className="lunac-term-card__head">
          <span className="lunac-term-card__label">{ariaLabel || "执行输出"}</span>
          <span
            className="lunac-term-card__badge"
            data-status={dataError ? "error" : "ok"}
          >
            {dataError ? "失败" : "完成"}
          </span>
          <button
            type="button"
            className="lunac-term-card__copy"
            onClick={copyText}
            title="复制输出"
          >
            {copied ? "已复制" : "复制"}
          </button>
        </div>
        <pre className={`${boxClass} lunac-term-card__plain`} {...meta}>
          {visibleText}
        </pre>
      </div>
    );
  }

  if (prefersCodeView(command)) {
    return (
      <div className="lunac-term-card" data-error={dataError ? "true" : "false"}>
        <div className="lunac-term-card__head">
          <span className="lunac-term-card__label">{ariaLabel || "完整命令"}</span>
          <button
            type="button"
            className="lunac-term-card__copy"
            onClick={copyText}
            title="复制命令"
          >
            {copied ? "已复制" : "复制"}
          </button>
        </div>
        <pre className={boxClass} {...meta}>
          <CodeView raw={command} lang={lang} />
        </pre>
      </div>
    );
  }
  const parts = splitCommandPaths(command);
  return (
    <pre className={boxClass} {...meta}>
      {parts.map((part, index) =>
        part.isPath ? (
          <span key={index} className="lunac-path">
            {part.text}
          </span>
        ) : (
          <span key={index}>{part.text}</span>
        ),
      )}
    </pre>
  );
}
