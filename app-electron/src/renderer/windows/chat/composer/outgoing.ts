/**
 * 引用芯片文案与出站消息拼装（引用上下文块 + 内联引用还原）。
 */

import {
  INLINE_REFERENCE_OPEN,
  expandInlineCommands,
  inlineReferenceToken,
  splitInlineReferences,
  type CommandChip,
  type QuoteChip,
} from "./types";

export const QUOTE_CHIP_LABEL_MAX = 60;
/** Longest passage embedded in the outgoing message. */
export const QUOTE_CONTEXT_MAX = 400;

export function quoteChipLabel(excerpt: string, max = QUOTE_CHIP_LABEL_MAX): string {
  const flat = excerpt.replace(/\s+/g, " ").trim();
  if (flat.length <= max) {
    return flat;
  }
  return `${flat.slice(0, Math.max(0, max - 3)).trimEnd()}...`;
}

export function quoteRoleLabel(role: QuoteChip["role"]): string {
  return role === "user" ? "用户" : "AI";
}

/**
 * Structured location context prepended to the outgoing message so the model
 * knows exactly which turn and passage a quote points at.
 *
 * `[引用自第 2 轮 AI 回复]: "..."`, one line block per quote, then a blank line.
 */
export function quoteContextBlock(quotes: readonly QuoteChip[]): string {
  if (quotes.length === 0) {
    return "";
  }
  const lines = quotes.map((quote) => {
    const passage = quote.excerpt.replace(/\s+/g, " ").trim().slice(0, QUOTE_CONTEXT_MAX);
    return `[引用自第 ${quote.turnIndex} 轮 ${quoteRoleLabel(quote.role)} 回复]: "${passage}"`;
  });
  return `${lines.join("\n")}\n\n`;
}

/** Full message body handed to `onSend`, quote context included. */
export function composeOutgoingMessage(
  value: string,
  quotes: readonly QuoteChip[] = [],
  commands: readonly CommandChip[] = [],
): string {
  const commandPrefix = commands.map((chip) => chip.command.trim()).filter(Boolean);
  const parts: string[] = [];
  const context = quoteContextBlock(quotes);
  if (context) {
    parts.push(context.trimEnd());
  }
  if (commandPrefix.length > 0) {
    parts.push(commandPrefix.join(" "));
  }
  // Inline references travel at their caret position: the token wrapper stays in
  // the outgoing text so the user bubble can render the same inline capsule.
  // Inline commands are expanded back to `/help` first so the backend and the
  // user bubble keep reading plain slash tokens.
  const body = expandInlineCommands(value).trim();
  if (body) {
    parts.push(body);
  }
  return parts.join("\n\n");
}

/**
 * Batch 3 / Quote-1：用户气泡从历史重新载入时用的还原。历史里那份 `user` 若已在
 * 发送时被展开成 `> [引用] 原文`（见 `promptTextWithInlineReferences`），气泡照旧
 * 渲染，同时补回 `[[ref]]…[[/ref]]` 令牌，`@` 芯片与「跳转」才不会在重开会话后
 * 退化成一个 `>`。已有令牌时原样返回。
 */
export function restoreInlineReferences(text: string): string {
  if (text.includes(INLINE_REFERENCE_OPEN)) {
    return text;
  }
  return text.replace(/^> \[引用\] (.+)$/gm, (_line, passage: string) =>
    inlineReferenceToken(passage),
  );
}

/**
 * Batch 3 / Quote-1：把正文里的内联 `[[ref]]…[[/ref]]` 令牌展开成模型可读的引用
 * 上下文（`> [引用] <原文>`）：内联令牌只服务于用户气泡的 `@` 芯片渲染，直接
 * 塞给模型会让引用原文淹没在裸标记里。没有令牌时原样返回。
 */
export function promptTextWithInlineReferences(text: string): string {
  const segments = splitInlineReferences(text);
  if (!segments.some((segment) => segment.kind === "ref")) {
    return text;
  }
  const parts: string[] = [];
  for (const segment of segments) {
    if (segment.kind === "text") {
      parts.push(segment.text);
      continue;
    }
    const passage = segment.excerpt.replace(/\s+/g, " ").trim();
    if (!passage) {
      continue;
    }
    const head = parts.join("").replace(/\s+$/, "");
    parts.length = 0;
    parts.push(head ? `${head}\n` : "", `> [引用] ${passage}\n`);
  }
  return parts
    .join("")
    .replace(/\n{3,}/g, "\n\n")
    .trim();
}
