/**
 * Raised chat input card (EM-09).
 *
 * Top-left persona switcher, image thumbnails (including BMP), quote / command
 * chips, six-line textarea, slash-command palette, and the bottom toolbar with
 * +, one combined `model · effort` pill, Run Mode, and Send/Stop. Every picker
 * opens the same v2 centered card inside the chat column.
 */

import {
  Fragment,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type DragEvent,
  type HTMLAttributes,
  type ReactNode,
} from "react";
import { daemonPostJson } from "../../api/daemonBridge";
import { anchorRectOf, fixedPopoverStyle } from "./inlineRefAnchor";
import { WalkieTalkieButton } from "./WalkieTalkieButton";
import {
  allSlashWorkflows,
  runEcosystemWorkflowAction,
} from "./slashWorkflows";
import {
  CommandChipIcon,
  SLASH_COMMANDS,
  SlashChipRow,
  findSlashCommandTokens,
  findSlashPalette,
  matchSlashCommands,
  slashChipBehindCaret,
  slashCommandEdit,
  type SlashCommand,
} from "./slashCommandChips";

// 斜杠指令的光标判定、令牌识别与胶囊芯片渲染都在独立子模块
// `./slashCommandChips` 里；本模块只留状态与回调接线。既有调用方（含单测）
// 仍然可以从这里拿到同一批工具。
export {
  CommandChipIcon,
  SLASH_COMMANDS,
  SlashChipRow,
  findSlashCommandTokens,
  findSlashPalette,
  knownSlashCommandNames,
  matchSlashCommands,
  slashChipBehindCaret,
  slashCommandEdit,
  splitSlashCommands,
  type SlashChipTarget,
  type SlashCommand,
  type SlashCommandEdit,
  type SlashCommandSegment,
  type SlashCommandToken,
  type SlashPaletteState,
} from "./slashCommandChips";

export type ThinkingEffort = "off" | "low" | "medium" | "high";
export type RunMode = "manual" | "allowlist" | "auto";

/**
 * 模块 5：内核档位偏好。`auto` 让宿主按模型能力与任务切档，另外两档是用户
 * 显式指定的 Core。
 */
export type CoreMode = "auto" | "clean_core" | "heavy_core";

/** 实际生效的内核（后端 `system:init` 下发的 `tool_profile` 映射后的两档）。 */
export type CoreModeEffective = "clean_core" | "heavy_core";

export const CLEAN_CORE_TOOL_COUNT = 8;
export const HEAVY_CORE_TOOL_COUNT = 24;

/**
 * 后端 `system:init` 的 `tool_profile` → 界面上的内核名。
 *
 * 以实时下发值为准：`clean_core` 是 CleanCore，`guided_core` / `desktop_full`
 * 都是 HeavyCore 系；未知值返回 `undefined`，由调用方保留上一次的判断。
 */
export function coreModeFromToolProfile(
  profile?: string | null,
): CoreModeEffective | undefined {
  const value = (profile ?? "").trim();
  if (!value) {
    return undefined;
  }
  return value === "clean_core" ? "clean_core" : "heavy_core";
}

/**
 * 内核档位偏好 → 后端 `tool_profile` 环境变量值（发消息时随请求体下传）。
 * `auto` 不指定（由宿主选路），`clean_core` / `heavy_core` 显式指定。
 */
export function toolProfileForCoreMode(mode?: CoreMode | null): string {
  if (mode === "clean_core") {
    return "clean_core";
  }
  if (mode === "heavy_core") {
    return "desktop_full";
  }
  return "";
}

/** 内核名称：`CleanCore` / `HeavyCore`。 */
export function coreModeLabel(mode: CoreModeEffective): string {
  return mode === "clean_core" ? "CleanCore" : "HeavyCore";
}

/**
 * 对话流顶部的模式切换提示条文案。
 *
 * `toolCount` 取后端下发的真实工具数，缺省用该内核的标准数量。
 */
export function coreSwitchNotice(mode: CoreModeEffective, toolCount?: number): string {
  if (mode === "clean_core") {
    const count = Math.max(0, Math.trunc(toolCount ?? CLEAN_CORE_TOOL_COUNT));
    return `已切换至 CleanCore · 极简原生核心模式（${count} 个工具）`;
  }
  const count = Math.max(0, Math.trunc(toolCount ?? HEAVY_CORE_TOOL_COUNT));
  return `已切换至 HeavyCore · 启用完整工具与增强护栏（${count} 个工具）`;
}

export interface InputAttachment {
  id?: string;
  path: string;
  name?: string;
  /** MIME type when the attachment came from a drop or a paste. */
  mime?: string;
  /** Data URL for pasted / dropped images that carry no readable path. */
  src?: string;
  /** Byte size when the browser reported one; used for the hover title. */
  size?: number;
}

export interface PersonaOption {
  id: string;
  name: string;
}

export interface ModelOption {
  id: string;
  name: string;
  /** Batch 5 / Model-1：该模型自己的思考力度（空 = 回退到全局默认值）。 */
  thinkingEffort?: string;
}

export interface TokenUsage {
  used: number;
  limit?: number;
}

/**
 * Per-session usage facts shown by the left hover capsule.
 *
 * Token fields are absolute counts. `cacheHitRatio` is a 0..1 ratio and
 * `durationMs` is the wall-clock duration of the latest completed turn.
 */
export interface UsageDetails {
  inputTokens?: number;
  outputTokens?: number;
  reasoningTokens?: number;
  cacheReadTokens?: number;
  cacheCreationTokens?: number;
  cacheHitRatio?: number;
  estimatedCost?: number;
  durationMs?: number;
}

/**
 * 本轮总消耗 = input + output + reasoning of the latest turn.
 *
 * Kept apart from the context-window occupancy on purpose: the left slot names
 * this number and the right slot names the occupancy, so the two bars, the
 * turn toolbar and the `上下文` tab can never disagree about what a token count
 * means.
 */
export function turnUsageTotal(details?: UsageDetails): number {
  if (!details) {
    return 0;
  }
  const sum =
    Math.max(0, Math.trunc(details.inputTokens ?? 0)) +
    Math.max(0, Math.trunc(details.outputTokens ?? 0)) +
    Math.max(0, Math.trunc(details.reasoningTokens ?? 0));
  return sum;
}

/** A passage quoted out of the chat stream, shown as a removable chip. */
export interface QuoteChip {
  id: string;
  turnId?: string;
  /** 1-based turn index the passage came from. */
  turnIndex: number;
  role: "user" | "assistant";
  excerpt: string;
}

/** A slash command staged as a chip instead of plain text. */
export interface CommandChip {
  id: string;
  command: string;
}

/**
 * Antigravity-style inline reference: a passage quoted straight into the
 * composer text at the caret position, shown as an icon chip.
 */
export interface InlineReference {
  id: string;
  excerpt: string;
  /** Short origin label, e.g. `第 2 轮 AI`. */
  source?: string;
}

/** Token wrapper embedded in the composer value; one passage per token. */
export const INLINE_REFERENCE_OPEN = "[[ref]]";
export const INLINE_REFERENCE_CLOSE = "[[/ref]]";
const INLINE_REFERENCE_PATTERN = /\[\[ref\]\]([\s\S]*?)\[\[\/ref\]\]/g;

export function inlineReferenceToken(excerpt: string): string {
  const flat = excerpt.replace(/\s+/g, " ").trim().replace(/\[\[/g, "[ [");
  return `${INLINE_REFERENCE_OPEN}${flat}${INLINE_REFERENCE_CLOSE}`;
}

export type InlineReferenceSegment =
  | { kind: "text"; text: string }
  | { kind: "ref"; excerpt: string };

/** Split a message into plain text and inline reference passages, in order. */
export function splitInlineReferences(text: string): InlineReferenceSegment[] {
  const segments: InlineReferenceSegment[] = [];
  const pattern = new RegExp(INLINE_REFERENCE_PATTERN.source, "g");
  let cursor = 0;
  let match: RegExpExecArray | null = null;
  while ((match = pattern.exec(text)) !== null) {
    if (match.index > cursor) {
      segments.push({ kind: "text", text: text.slice(cursor, match.index) });
    }
    segments.push({ kind: "ref", excerpt: match[1].trim() });
    cursor = match.index + match[0].length;
  }
  if (cursor < text.length) {
    segments.push({ kind: "text", text: text.slice(cursor) });
  }
  return segments;
}

/** Every inline reference passage in the value, in order. */
export function inlineReferencesOf(text: string): string[] {
  return splitInlineReferences(text)
    .filter((segment): segment is { kind: "ref"; excerpt: string } => segment.kind === "ref")
    .map((segment) => segment.excerpt);
}

/** Replace the nth inline reference token with plain text (or another token). */
export function replaceInlineReference(text: string, index: number, replacement: string): string {
  const pattern = new RegExp(INLINE_REFERENCE_PATTERN.source, "g");
  let match: RegExpExecArray | null = null;
  let current = 0;
  while ((match = pattern.exec(text)) !== null) {
    if (current === index) {
      return `${text.slice(0, match.index)}${replacement}${text.slice(match.index + match[0].length)}`;
    }
    current += 1;
  }
  return text;
}

/** Drop the nth inline reference token entirely. */
export function removeInlineReference(text: string, index: number): string {
  return replaceInlineReference(text, index, "");
}

/* ------------------------------------------------------------------ */
/* 内联编辑器：正文 DOM ↔ value 序列化、光标坐标与光标处插入            */
/* ------------------------------------------------------------------ */

/** 正文里一枚芯片的标记属性；序列化时整块还原成一枚 `[[ref]]` 令牌。 */
const INLINE_REF_ATTR = "data-inline-ref";
const INLINE_REF_EXCERPT_ATTR = "data-ref-excerpt";

interface InlineEditorSpan {
  node: Node;
  /** 该片段在序列化字符串里的起止偏移。 */
  start: number;
  end: number;
  /** 序列化后的文本：文本节点是原文，芯片是整枚令牌，`<br>` 是换行。 */
  text: string;
}

/**
 * 把正文编辑区按文档顺序拆成「文本 / 芯片 / 换行」片段，并同步算出每个片段
 * 在 `value` 里的偏移。浏览器拆开的多个文本节点自然首尾相接。
 */
function inlineEditorSpans(root: Node): InlineEditorSpan[] {
  const spans: InlineEditorSpan[] = [];
  let cursor = 0;
  const push = (node: Node, text: string) => {
    spans.push({ node, start: cursor, end: cursor + text.length, text });
    cursor += text.length;
  };
  const walk = (parent: Node) => {
    for (const child of Array.from(parent.childNodes)) {
      if (child.nodeType === Node.TEXT_NODE) {
        push(child, (child as Text).data);
        continue;
      }
      if (child.nodeType !== Node.ELEMENT_NODE) {
        continue;
      }
      const element = child as HTMLElement;
      const excerpt = element.getAttribute(INLINE_REF_EXCERPT_ATTR);
      if (element.hasAttribute(INLINE_REF_ATTR) && excerpt !== null) {
        // 芯片整体不可拆分；它内部悬浮的编辑小窗不参与序列化。
        push(element, inlineReferenceToken(excerpt));
        continue;
      }
      if (element.tagName === "BR") {
        push(element, "\n");
        continue;
      }
      // 浏览器（拖拽 / IME）偶尔把一段正文包进 `<div>` / `<p>` 块：块与块之间本来
      // 就是换行，不补回来会被无声吞掉。块首（或紧跟 `<br>` 之后）不重复补，
      // 空块也不会凭空多出换行。
      if (element.tagName === "DIV" || element.tagName === "P") {
        const last = spans[spans.length - 1];
        if (last && !last.text.endsWith("\n")) {
          push(element, "\n");
        }
      }
      walk(element);
    }
  };
  walk(root);
  return spans;
}

/** 把正文编辑区的 DOM 还原成 `value`（芯片还原成 `[[ref]]…[[/ref]]` 令牌）。 */
export function serializeInlineEditor(root: Node): string {
  return inlineEditorSpans(root)
    .map((span) => span.text)
    .join("");
}

/** 光标当前在 `value` 里的偏移；光标不在正文里（或落进芯片）时返回 `null`。 */
export function caretOffsetInEditor(root: HTMLElement): number | null {
  const selection = window.getSelection();
  if (!selection || selection.rangeCount === 0) {
    return null;
  }
  const range = selection.getRangeAt(0);
  const container = range.startContainer;
  if (container !== root && !root.contains(container)) {
    return null;
  }
  const host =
    container.nodeType === Node.ELEMENT_NODE
      ? (container as Element)
      : container.parentElement;
  if (host?.closest(`[${INLINE_REF_ATTR}]`)) {
    return null;
  }
  const probe = document.createRange();
  probe.selectNodeContents(root);
  probe.setEnd(range.startContainer, range.startOffset);
  return serializeInlineEditor(probe.cloneContents()).length;
}

/** 把光标放回 `value` 偏移对应的位置（正文被外部改写后重建 DOM 时用）。 */
export function restoreCaretInEditor(root: HTMLElement, offset: number): void {
  const selection = window.getSelection();
  if (!selection) {
    return;
  }
  const place = (node: Node, position: number) => {
    try {
      selection.collapse(node, position);
    } catch {
      // 已分离的节点 / 不支持选区的主机环境。
    }
  };
  const spans = inlineEditorSpans(root);
  const target = Math.max(0, Math.trunc(offset));
  for (const span of spans) {
    if (target > span.end) {
      continue;
    }
    if (span.node.nodeType === Node.TEXT_NODE) {
      place(span.node, Math.max(0, target - span.start));
      return;
    }
    // 芯片与换行都是原子片段：光标只能落在它们前后。
    const parent = span.node.parentNode;
    if (!parent) {
      continue;
    }
    const index = Array.from(parent.childNodes).indexOf(span.node as ChildNode);
    place(parent, target <= span.start ? index : index + 1);
    return;
  }
  const last = spans[spans.length - 1];
  if (last && last.node.nodeType === Node.TEXT_NODE) {
    place(last.node, (last.node as Text).data.length);
    return;
  }
  place(root, root.childNodes.length);
}

/**
 * 记忆正文光标：编辑器每次位置变动都记下「光标在 `value` 里的偏移」，
 * 划词「引用 Ctrl+L」因此直接插在用户正在写的位置，而不是永远追加到末尾。
 */
let composerCaret: number | null = null;

export function rememberComposerCaret(offset: number | null): void {
  composerCaret = offset;
}

/** 在正文当前光标处插入一枚内联引用令牌（光标缺失或越界时退到末尾）。 */
export function insertInlineReferenceAtCaret(
  value: string,
  token: string,
  caret: number | null = composerCaret,
): string {
  if (!token) {
    return value;
  }
  const raw = caret === null || !Number.isFinite(caret) ? value.length : caret;
  const at = Math.max(0, Math.min(value.length, Math.trunc(raw)));
  const head = value.slice(0, at);
  const tail = value.slice(at);
  const before = head.length > 0 && !/\s$/.test(head) ? " " : "";
  const after = tail.length > 0 && !/^\s/.test(tail) ? " " : "";
  return `${head}${before}${token}${after}${tail}`;
}

/** 在光标处插入纯文本（`Shift+Enter` 换行 / 纯文本粘贴），不引入外部富文本。 */
function insertPlainTextAtCaret(root: HTMLElement, text: string): boolean {
  const selection = window.getSelection();
  if (!selection || selection.rangeCount === 0) {
    return false;
  }
  const range = selection.getRangeAt(0);
  if (!root.contains(range.commonAncestorContainer)) {
    return false;
  }
  const host =
    range.commonAncestorContainer.nodeType === Node.ELEMENT_NODE
      ? (range.commonAncestorContainer as Element)
      : range.commonAncestorContainer.parentElement;
  if (host?.closest(`[${INLINE_REF_ATTR}]`)) {
    return false;
  }
  range.deleteContents();
  const node = document.createTextNode(text);
  range.insertNode(node);
  const after = document.createRange();
  after.setStart(node, text.length);
  after.collapse(true);
  selection.removeAllRanges();
  selection.addRange(after);
  return true;
}

/**
 * 光标紧贴一枚芯片右侧时返回它的令牌区间（`Backspace` 整枚删掉，
 * 而不是让浏览器吃掉半个不可编辑节点）。
 */
function chipSpanBehindCaret(root: HTMLElement): { start: number; end: number } | null {
  const selection = window.getSelection();
  if (!selection || selection.rangeCount === 0) {
    return null;
  }
  const range = selection.getRangeAt(0);
  if (!range.collapsed || !root.contains(range.startContainer)) {
    return null;
  }
  const container = range.startContainer;
  let chip: HTMLElement | null = null;
  if (container.nodeType === Node.TEXT_NODE) {
    if (range.startOffset > 0) {
      return null;
    }
    let prev: Node | null = container.previousSibling;
    while (prev && prev.nodeType === Node.TEXT_NODE && !(prev as Text).data) {
      prev = prev.previousSibling;
    }
    chip =
      prev && prev.nodeType === Node.ELEMENT_NODE && (prev as HTMLElement).hasAttribute(INLINE_REF_ATTR)
        ? (prev as HTMLElement)
        : null;
  } else if (container.nodeType === Node.ELEMENT_NODE && range.startOffset > 0) {
    const before = container.childNodes[range.startOffset - 1] ?? null;
    chip =
      before &&
      before.nodeType === Node.ELEMENT_NODE &&
      (before as HTMLElement).hasAttribute(INLINE_REF_ATTR)
        ? (before as HTMLElement)
        : null;
  }
  if (!chip) {
    return null;
  }
  const span = inlineEditorSpans(root).find((item) => item.node === chip);
  return span ? { start: span.start, end: span.end } : null;
}

/** Chip label keeps the passage readable but short; the excerpt itself is kept whole. */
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
  const body = value.trim();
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

export const DEFAULT_CONTEXT_LIMIT = 200_000;

export function contextUsagePercent(usage?: TokenUsage): number {
  if (!usage || usage.used <= 0) {
    return 0;
  }
  const limit = Math.max(1, Math.trunc(usage.limit ?? DEFAULT_CONTEXT_LIMIT));
  return Math.max(0, Math.min(100, Math.round((usage.used / limit) * 100)));
}

export function formatTokenCount(value: number): string {
  const count = Math.max(0, Math.trunc(Number.isFinite(value) ? value : 0));
  if (count < 1000) {
    return String(count);
  }
  if (count < 1_000_000) {
    return `${(count / 1000).toFixed(count < 100_000 ? 1 : 0)}k`;
  }
  return `${(count / 1_000_000).toFixed(1)}m`;
}

/** `1.2s` / `2m 3s`; unknown durations stay a plain dash. */
export function formatUsageDuration(value?: number): string {
  if (value === undefined || !Number.isFinite(value) || value < 0) {
    return "—";
  }
  if (value < 1000) {
    return `${Math.round(value)}ms`;
  }
  const seconds = value / 1000;
  if (seconds < 60) {
    return `${seconds.toFixed(1)}s`;
  }
  const minutes = Math.floor(seconds / 60);
  const rest = Math.round(seconds % 60);
  return `${minutes}m ${rest}s`;
}

/** Unknown token counts stay a dash so a missing host metric is never `0`. */
function formatUsageTokens(value?: number): string {
  return value === undefined ? "—" : formatTokenCount(value);
}

/** Cache hit ratio, defined as 0..1 but tolerant of an already-scaled percent. */
export function formatCacheHitRatio(value?: number): string {
  if (value === undefined || !Number.isFinite(value) || value < 0) {
    return "—";
  }
  const percent = value <= 1 ? value * 100 : value;
  return `${Number(percent.toFixed(1))}%`;
}

/** Estimated cost in the currency unit reported by the host. */
export function formatEstimatedCost(value?: number): string {
  if (value === undefined || !Number.isFinite(value) || value < 0) {
    return "—";
  }
  return `$${value.toFixed(value >= 1 ? 2 : 4)}`;
}

export interface ChatInputCardProps {
  value: string;
  onChange: (value: string) => void;
  onSend?: (value: string) => void;
  onStop?: () => void;
  running?: boolean;
  attachments?: readonly InputAttachment[];
  onAddAttachment?: () => void;
  onAddProject?: () => void;
  onOpenArena?: () => void;
  onOpenKnowledge?: () => void;
  onOpenMemory?: () => void;
  onRemoveAttachment?: (id: string) => void;
  /**
   * Batch 5：点击附件卡片「在文件管理器中打开」。缺省时走
   * `window.lunac.revealInFolder`，再退到 daemon 的 `/api/core/fs/reveal`。
   */
  onRevealAttachment?: (path: string) => void;
  /** Files dropped onto the card or pasted with Ctrl+V. */
  onAttachFiles?: (attachments: InputAttachment[]) => void;
  personas?: readonly PersonaOption[];
  activePersonaId?: string;
  onSelectPersona?: (id: string) => void;
  models?: readonly ModelOption[];
  activeModelId?: string;
  onSelectModel?: (id: string) => void;
  thinkingEffort?: ThinkingEffort;
  onThinkingEffortChange?: (effort: ThinkingEffort) => void;
  /**
   * Batch 5 / Model-1：按模型 id 独立改思考力度。传了它，弹窗里的分段只改
   * **那一行模型**；没传则退化为旧的全局回调。
   */
  onModelThinkingEffortChange?: (modelId: string, effort: ThinkingEffort) => void;
  runMode?: RunMode;
  onRunModeChange?: (mode: RunMode) => void;
  /** Opens the universal workspace search from the input toolbar. */
  onOpenSearch?: () => void;
  /** Toggles the independent side-question drawer. */
  sideChatOpen?: boolean;
  onOpenSideChat?: () => void;
  /** Real session token usage shown in the left half of the dual slot. */
  tokenUsage?: TokenUsage;
  /** Context-window occupancy shown in the right half; defaults to `tokenUsage`. */
  contextUsage?: TokenUsage;
  /** Input / output / reasoning / cache / cost / duration for the hover panel. */
  usageDetails?: UsageDetails;
  /** Right hover capsule: opens the 上下文 tab in the preview workspace. */
  onOpenContextTab?: () => void;
  /** Batch 5 / UI-2：用量面板里的「查看详细用量」→「AI 设置 → 用量与成本」。 */
  onOpenUsageSettings?: () => void;
  /** Passages quoted from the stream, rendered as chips above the textarea. */
  quotes?: readonly QuoteChip[];
  onRemoveQuote?: (id: string) => void;
  /** Slash commands staged as chips. */
  commands?: readonly CommandChip[];
  onRemoveCommand?: (id: string) => void;
  /** Batch 3 / Quote-1：内联 `@` 引用面板的「跳转」，交给对话流定位原文。 */
  onJumpToQuote?: (excerpt: string) => void;
  minLines?: number;
  /**
   * Batch 2B：侧对话内嵌模式。隐藏主对话专属元素（用量 / 上下文双进度条、
   * 人格胶囊、审批方式胶囊），并收紧输入区高度；其余（蓝色引用胶囊、附件
   * 芯片、模型切换器、发送 / 停止）与主对话完全同款。
   */
  compactSide?: boolean;
  /** 侧对话右下角的可选插槽（如「同步主上下文」icon 开关），位于发送按钮左侧。 */
  trailingSlot?: ReactNode;
}

export const RUN_MODE_DESCRIPTIONS: Readonly<Record<RunMode, string>> = {
  allowlist: "白名单内的工具自动放行，其余写入与命令仍逐次询问。",
  manual: "每一次写入、命令与网络访问都会先询问你。",
  auto: "完全自动执行，不再逐次询问；请只在可信工作区使用。",
};

export const THINKING_EFFORTS: ReadonlyArray<{ id: ThinkingEffort; label: string }> = [
  { id: "off", label: "关" },
  { id: "low", label: "低" },
  { id: "medium", label: "中" },
  { id: "high", label: "高" },
];

/** Effort always renders as `思考 关 / 思考 低 / 思考 中 / 思考 高`, pill and pager alike. */
export function effortLabel(effort: ThinkingEffort): string {
  const row = THINKING_EFFORTS.find((item) => item.id === effort);
  return `思考 ${row?.label ?? "中"}`;
}

/** 未知 / 空字符串 → `undefined`，由调用方决定回落值。 */
export function parseThinkingEffort(value?: string | null): ThinkingEffort | undefined {
  const text = (value ?? "").trim().toLowerCase();
  return text === "off" || text === "low" || text === "medium" || text === "high"
    ? text
    : undefined;
}

/** Batch 5 / Model-1：某个模型自己的思考力度；没存过就回退到全局默认值。 */
export function thinkingEffortForModel(
  model?: Pick<ModelOption, "thinkingEffort"> | null,
  fallback: ThinkingEffort = "medium",
): ThinkingEffort {
  return parseThinkingEffort(model?.thinkingEffort) ?? fallback;
}

/**
 * Batch 2 / 独立思考力度：模型选择弹窗里某一行的选中档位。
 *
 * - 该模型自己存过 `thinkingEffort` → 用它；
 * - 否则只有**当前激活模型**才回落到全局 `thinkingEffort`；
 * - 未激活且没单独设过的模型 → `undefined`（未覆盖态，一个档位都不亮）。
 *
 * 这样改了模型 A 的档位，模型 B 不会跟着一起亮。
 */
export function modelRowEffort(
  model: Pick<ModelOption, "thinkingEffort"> | null | undefined,
  isActive: boolean,
  globalEffort: ThinkingEffort = "medium",
): ThinkingEffort | undefined {
  return parseThinkingEffort(model?.thinkingEffort) ?? (isActive ? globalEffort : undefined);
}

/** Batch 5 / UI-2：底栏左侧胶囊文案（用量 + 缓存命中率）。 */
export const USAGE_CAPSULE_LABEL = "用量";
/** Batch 5 / UI-2：底栏右侧胶囊文案。 */
export const CONTEXT_CAPSULE_LABEL = "上下文";
/** Batch 5 / UI-2：用量独立面板里跳去设置页的入口。 */
export const USAGE_DETAIL_ENTRY_LABEL = "查看详细用量";

export const RUN_MODES: ReadonlyArray<{ id: RunMode; label: string }> = [
  { id: "allowlist", label: "白名单" },
  { id: "manual", label: "逐次询问" },
  { id: "auto", label: "完全自动" },
];

const IMAGE_EXTENSIONS = new Set([
  ".png",
  ".jpg",
  ".jpeg",
  ".gif",
  ".bmp",
  ".webp",
  ".svg",
  ".ico",
  ".tif",
  ".tiff",
]);

export function isImagePath(path: string): boolean {
  const lower = path.trim().toLowerCase();
  const dot = lower.lastIndexOf(".");
  return dot >= 0 && IMAGE_EXTENSIONS.has(lower.slice(dot));
}

/**
 * 修复 1.2：按扩展名推断精确 MIME。以前统一写 `"image/*"`，下游把附件交给
 * 模型时无法判断真实类型，缩略图路径与 `path` 也对不上，图片在对话里显示成
 * 一个打不开的通配符附件。未知扩展名返回 `undefined`（不猜）。
 */
const IMAGE_MIME_BY_EXTENSION: Record<string, string> = {
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".webp": "image/webp",
  ".bmp": "image/bmp",
  ".gif": "image/gif",
  ".svg": "image/svg+xml",
  ".ico": "image/x-icon",
  ".tif": "image/tiff",
  ".tiff": "image/tiff",
};

export function imageMimeForPath(path: string): string | undefined {
  const lower = path.trim().toLowerCase();
  const dot = lower.lastIndexOf(".");
  if (dot < 0) {
    return undefined;
  }
  return IMAGE_MIME_BY_EXTENSION[lower.slice(dot)];
}

export function attachmentLabel(attachment: InputAttachment): string {
  if (attachment.name) {
    return attachment.name;
  }
  const normalized = attachment.path.replace(/\\/g, "/");
  const parts = normalized.split("/");
  return parts[parts.length - 1] || attachment.path;
}

/**
 * Image detection for dropped / pasted items: the MIME type and the data URL
 * win over the extension, so a screenshot pasted straight from the clipboard
 * still renders as a thumbnail.
 */
export function isImageAttachment(attachment: InputAttachment): boolean {
  const mime = attachment.mime?.trim().toLowerCase() ?? "";
  if (mime.startsWith("image/")) {
    return true;
  }
  const src = attachment.src?.trim().toLowerCase() ?? "";
  if (src.startsWith("data:image/")) {
    return true;
  }
  return isImagePath(attachment.path);
}

/** Thumbnail source: the in-memory data URL when present, else the file URL. */
export function attachmentSrc(attachment: InputAttachment): string {
  return attachment.src && attachment.src.trim() ? attachment.src : fileUrl(attachment.path);
}

/* ------------------------------------------------------------------ */
/* Batch 5：附件大小保护 / 同类型分类（纯函数，可单测）                */
/* ------------------------------------------------------------------ */

/** 单个附件上限：20 MB。 */
export const ATTACHMENT_MAX_SINGLE_BYTES = 20 * 1024 * 1024;
/** 一次对话里全部附件（已有 + 新增）的总上限：50 MB。 */
export const ATTACHMENT_MAX_TOTAL_BYTES = 50 * 1024 * 1024;

/** 人类可读大小：`1.4 MB` / `820 KB` / `12 B`。 */
export function formatByteSize(bytes: number): string {
  const value = Number.isFinite(bytes) && bytes > 0 ? bytes : 0;
  if (value < 1024) {
    return `${Math.round(value)} B`;
  }
  const kb = value / 1024;
  if (kb < 1024) {
    return `${Math.round(kb)} KB`;
  }
  const mb = kb / 1024;
  return `${Number(mb.toFixed(1))} MB`;
}

/** 附件分类：图片 / 代码 / 文档 / 其它。 */
export type AttachmentCategory = "image" | "code" | "document" | "other";

const DOCUMENT_EXTENSIONS = new Set([
  "pdf","doc","docx","txt","md","markdown","rtf","odt","pages","epub",
  "ppt","pptx","key","xls","xlsx","csv","tsv","ods","numbers","log",
]);

/** 按扩展名 / MIME 把附件落到四个类别之一。 */
export function attachmentCategory(attachment: InputAttachment): AttachmentCategory {
  if (isImageAttachment(attachment)) {
    return "image";
  }
  const ext = extensionOfFile(attachment.path) || extensionOfFile(attachment.name ?? "");
  if (CODE_EXTENSIONS.has(ext)) {
    return "code";
  }
  if (DOCUMENT_EXTENSIONS.has(ext)) {
    return "document";
  }
  return "other";
}

/**
 * Batch 5：按类别分组，保持首次出现的类别顺序与组内顺序，便于渲染叠卡。
 */
export function groupAttachmentsByCategory(
  attachments: readonly InputAttachment[],
): Array<{ category: AttachmentCategory; items: InputAttachment[] }> {
  const order: AttachmentCategory[] = [];
  const buckets = new Map<AttachmentCategory, InputAttachment[]>();
  for (const attachment of attachments) {
    const category = attachmentCategory(attachment);
    const bucket = buckets.get(category);
    if (bucket) {
      bucket.push(attachment);
    } else {
      buckets.set(category, [attachment]);
      order.push(category);
    }
  }
  return order.map((category) => ({
    category,
    items: buckets.get(category) ?? [],
  }));
}

export interface AttachmentSizeCheck {
  /** 通过大小校验、可以加入的附件。 */
  accepted: InputAttachment[];
  /** 被拦下的附件（超单文件 20 MB 或累计超 50 MB）。 */
  rejected: InputAttachment[];
  /** 友好的中文提示；全部通过时为空串。 */
  message: string;
}

/**
 * Batch 5：附件大小保护。
 *
 * 单文件 > 20 MB 直接拦下；`existing` + 本次新增的累计大小 > 50 MB 时，只
 * 接收还能装下的那些，其余拦下并给出提示，绝不撤销已有附件。
 */
export function validateAttachmentSizes(
  existing: readonly InputAttachment[],
  incoming: readonly InputAttachment[],
): AttachmentSizeCheck {
  const sizeOf = (attachment: InputAttachment): number =>
    typeof attachment.size === "number" && Number.isFinite(attachment.size) && attachment.size > 0
      ? attachment.size
      : 0;

  const accepted: InputAttachment[] = [];
  const rejected: InputAttachment[] = [];
  let total = existing.reduce((sum, item) => sum + sizeOf(item), 0);
  let oversizeCount = 0;
  let overTotalCount = 0;

  for (const attachment of incoming) {
    const size = sizeOf(attachment);
    if (size > ATTACHMENT_MAX_SINGLE_BYTES) {
      rejected.push(attachment);
      oversizeCount += 1;
      continue;
    }
    if (total + size > ATTACHMENT_MAX_TOTAL_BYTES) {
      rejected.push(attachment);
      overTotalCount += 1;
      continue;
    }
    total += size;
    accepted.push(attachment);
  }

  const parts: string[] = [];
  if (oversizeCount > 0) {
    parts.push(
      `${oversizeCount} 个附件超过单文件 ${formatByteSize(ATTACHMENT_MAX_SINGLE_BYTES)} 上限，已忽略`,
    );
  }
  if (overTotalCount > 0) {
    parts.push(
      `${overTotalCount} 个附件超过总大小 ${formatByteSize(ATTACHMENT_MAX_TOTAL_BYTES)} 上限，已忽略`,
    );
  }
  return { accepted, rejected, message: parts.length > 0 ? `${parts.join("；")}。` : "" };
}

/**
 * Batch 5：在系统文件管理器里定位附件。
 *
 * 顺序：显式回调 → `window.lunac.revealInFolder`（主进程原生
 * `shell.showItemInFolder`）→ daemon `/api/core/fs/reveal`。
 */
export function revealAttachmentInFileManager(path: string): void {
  const target = path.trim();
  if (!target) {
    return;
  }
  const bridge = (
    window as unknown as { lunac?: { revealInFolder?: (path: string) => Promise<boolean> } }
  ).lunac;
  if (bridge?.revealInFolder) {
    void bridge.revealInFolder(target).catch((cause: unknown) => {
      console.warn("[chat] revealInFolder 失败", cause);
    });
    return;
  }
  void daemonPostJson("/api/core/fs/reveal", { path: target }).catch((cause: unknown) => {
    console.warn("[chat] fs/reveal 失败", cause);
  });
}


/**
 * Electron puts the real absolute path on the dropped `File`; the plain name is
 * only a fallback for the browser sandbox.
 */
export function droppedFilePath(file: File): string {
  return normalizeLocalPath(resolveLocalFilePath(file)) || file.name;
}

/**
 * Exact absolute disk path for a dropped or pasted `File`.
 *
 * The preload bridge (`getPathForFile`) wins because it is the only source that
 * is correct in a sandboxed renderer; Electron's `File.path` is the fallback.
 * Returns `""` for a pure in-memory file (a pasted screenshot), which is the
 * only case that may be staged as a data URL.
 */
export function resolveLocalFilePath(file: File): string {
  const bridge = (
    window as unknown as {
      lunac?: { getPathForFile?: (f: File) => string };
    }
  ).lunac?.getPathForFile;
  let resolved = "";
  if (typeof bridge === "function") {
    try {
      resolved = bridge(file) ?? "";
    } catch {
      resolved = "";
    }
  }
  if (!resolved) {
    const withPath = file as File & { path?: string };
    resolved = typeof withPath.path === "string" ? withPath.path : "";
  }
  return resolved.trim();
}

/**
 * Drop the Windows extended-length prefix (`\\?\`, `\\?\UNC\`) so the path the
 * model receives is the plain one it can open in a single `Read` step.
 */
export function normalizeLocalPath(path: string): string {
  const value = path.trim().replace(/^"+|"+$/g, "");
  if (!value) {
    return "";
  }
  const unc = /^\\\\\?\\UNC\\(.+)$/i.exec(value);
  if (unc) {
    return `\\\\${unc[1]}`;
  }
  const plain = /^\\\\\?\\(.+)$/i.exec(value);
  if (plain) {
    return plain[1];
  }
  return value;
}

function readFileAsDataUrl(file: File): Promise<string | null> {
  if (typeof FileReader === "undefined") {
    return Promise.resolve(null);
  }
  return new Promise((resolve) => {
    const reader = new FileReader();
    reader.onload = () => resolve(typeof reader.result === "string" ? reader.result : null);
    reader.onerror = () => resolve(null);
    reader.readAsDataURL(file);
  });
}

/**
 * Persist a path-less pasted image and return its absolute disk path.
 *
 * A clipboard screenshot carries no path, so the turn used to reach the agent as
 * `- image.png` and the model searched its own folder for a file that was never
 * there. The main process writes the bytes into `cache/media/clipboard/` and hands
 * back the absolute path; the copy lives outside every workspace, so switching the
 * bound folder never orphans an attachment. Returns `""` when the bridge is absent
 * (browser / test harness) or the write fails, leaving the old fallback in place.
 */
export async function stagePastedImage(dataUrl: string, mime: string): Promise<string> {
  const bridge = (
    window as unknown as {
      lunac?: {
        stageClipboardImage?: (payload: {
          data: string;
          mime: string;
        }) => Promise<string | null>;
      };
    }
  ).lunac?.stageClipboardImage;
  if (typeof bridge !== "function" || !dataUrl || !mime) {
    return "";
  }
  try {
    const staged = await bridge({ data: dataUrl, mime });
    return typeof staged === "string" ? staged.trim() : "";
  } catch {
    return "";
  }
}

/**
 * 模块 5：把跨窗口预填带来的文件路径转成 composer 附件。图片用现有的
 * `readLocalImagePreview` 生成缩略图，读不到时退回 `file://` 兜底。
 */
export async function attachmentsFromPaths(
  paths: readonly string[],
  stamp = Date.now(),
): Promise<InputAttachment[]> {
  const next: InputAttachment[] = [];
  for (const [index, raw] of paths.entries()) {
    const path = normalizeLocalPath(raw);
    if (!path) {
      continue;
    }
    const name = path.split(/[\\/]/).pop() || path;
    const attachment: InputAttachment = {
      id: `prefill-${stamp}-${index}`,
      path,
      name,
    };
    if (isImagePath(path)) {
      // 修复 1.2：精确 MIME，绝不写通配符 `image/*`；`src` 优先用真实缩略图。
      const mime = imageMimeForPath(path);
      if (mime) {
        attachment.mime = mime;
      }
      const preview = await readLocalImagePreview(path);
      if (preview) {
        attachment.src = preview;
      }
    }
    next.push(attachment);
  }
  return next;
}

/**
 * Turn dropped or pasted `File` objects into composer attachments. Every file
 * type is accepted; images additionally carry a data URL so the thumbnail shows
 * up immediately.
 */
export async function attachmentsFromFiles(
  files: readonly File[],
  stamp = Date.now(),
): Promise<InputAttachment[]> {
  const next: InputAttachment[] = [];
  for (const [index, file] of files.entries()) {
    // Zero-copy: keep the real absolute path; only a file with NO disk path (a
    // pasted screenshot) falls back to its bare name plus a data URL.
    const path = droppedFilePath(file);
    const mime = file.type || undefined;
    const attachment: InputAttachment = {
      id: `att-${stamp}-${index}`,
      path,
      name: file.name || path,
      mime,
      size: typeof file.size === "number" ? file.size : undefined,
    };
    const hasDiskPath = normalizeLocalPath(path).length > 0 && path !== file.name;
    if (hasDiskPath) {
      // Nothing is copied into a Lunac folder: the model reads the original.
      next.push(attachment);
      continue;
    }
    if (mime?.toLowerCase().startsWith("image/")) {
      const src = await readFileAsDataUrl(file);
      if (src) {
        attachment.src = src;
        // No disk path: stage the bytes so the attachment carries a real absolute
        // path into the prompt instead of a bare `image.png`.
        const staged = await stagePastedImage(src, mime);
        if (staged) {
          attachment.path = staged;
        }
      }
    }
    next.push(attachment);
  }
  return next;
}

/** Files carried by a paste: clipboard items first, then the plain file list. */
export function filesFromClipboard(data: DataTransfer | null | undefined): File[] {
  if (!data) {
    return [];
  }
  const files: File[] = [];
  for (const item of Array.from(data.items ?? [])) {
    if (item.kind !== "file") {
      continue;
    }
    const file = item.getAsFile();
    if (file) {
      files.push(file);
    }
  }
  if (files.length === 0) {
    files.push(...Array.from(data.files ?? []));
  }
  return files;
}

export function fileUrl(path: string): string {
  const normalized = path.replace(/\\/g, "/");
  return `file:///${encodeURI(normalized).replace(/#/g, "%23")}`;
}

/** Exact square thumbnail size shared by the composer and the stream. */
export const ATTACHMENT_THUMB_SIZE = 42;

/**
 * Lazily read a zero-copy local image through the preload bridge. Returns
 * `null` when the file cannot be read (or the bridge is unavailable), so the
 * caller keeps its `file://` fallback instead of breaking the thumbnail.
 */
export async function readLocalImagePreview(path: string): Promise<string | null> {
  const target = path.trim();
  if (!target || /^(data|blob|https?):/i.test(target)) {
    return null;
  }
  const bridge = (
    window as unknown as {
      lunac?: { readFilePreview?: (path: string) => Promise<unknown> | unknown };
    }
  ).lunac?.readFilePreview;
  if (typeof bridge !== "function") {
    return null;
  }
  try {
    const result = await bridge(target);
    // Batch 1: the preload bridge resolves `{ kind, content, size }`, not a bare
    // string. Reading only strings made every local image (`.bmp` included)
    // preview as a blank box. Both shapes are accepted.
    if (typeof result === "string") {
      return result.trim() ? result : null;
    }
    if (result && typeof result === "object") {
      const payload = result as { kind?: unknown; content?: unknown };
      if (payload.kind === "image" && typeof payload.content === "string") {
        return payload.content.trim() ? payload.content : null;
      }
    }
    return null;
  } catch {
    return null;
  }
}

/**
 * Real preview source for one composer attachment: the in-memory data URL
 * first, then a lazy bridge read of the local file, then the `file://` URL.
 */
export function useAttachmentPreviewSrc(attachment: InputAttachment): string {
  const immediate = attachmentSrc(attachment);
  const hasInline = Boolean(attachment.src && attachment.src.trim());
  const [loaded, setLoaded] = useState<string | null>(null);
  useEffect(() => {
    if (hasInline) {
      setLoaded(null);
      return;
    }
    let alive = true;
    void readLocalImagePreview(attachment.path).then((value) => {
      if (alive && value) {
        setLoaded(value);
      }
    });
    return () => {
      alive = false;
    };
  }, [hasInline, attachment.path]);
  return loaded ?? immediate;
}

/** `42x42` composer thumbnail that lazily resolves its local image preview. */
function ComposerThumb({
  attachment,
  label,
  onRemove,
  onOpen,
}: {
  attachment: InputAttachment;
  label: string;
  onRemove?: () => void;
  onOpen?: (src: string) => void;
}) {
  const src = useAttachmentPreviewSrc(attachment);
  return (
    <>
      <button
        type="button"
        className="lunac-input-card__thumb-open"
        data-testid="attachment-thumb-open"
        aria-label={`预览图片 ${label}`}
        onClick={() => onOpen?.(src)}
      >
        <img
          data-testid="attachment-thumb"
          src={src}
          alt={label}
          width={ATTACHMENT_THUMB_SIZE}
          height={ATTACHMENT_THUMB_SIZE}
        />
      </button>
      {onRemove ? (
        <button
          type="button"
          className="lunac-input-card__thumb-remove"
          aria-label={`移除附件 ${label}`}
          onClick={(event) => {
            event.stopPropagation();
            onRemove();
          }}
        >
          {CloseGlyph}
        </button>
      ) : null}
    </>
  );
}

export interface ComposerAttachmentCardProps {
  attachment: InputAttachment;
  onRemove?: (id: string) => void;
  onOpenImage?: (payload: { src: string; label: string; title: string }) => void;
  onReveal?: (path: string) => void;
  testIdPrefix?: boolean;
}

/**
 * Batch 5：输入卡里的单张附件卡片（图片 = 缩略图，其它 = 文件卡）。
 * 叠卡展开窗与附件条共用同一份渲染，保证两处样式完全一致。
 */
export function ComposerAttachmentCard({
  attachment,
  onRemove,
  onOpenImage,
  onReveal,
  testIdPrefix = true,
}: ComposerAttachmentCardProps) {
  const label = attachmentLabel(attachment);
  const id = attachment.id ?? attachment.path;
  const title = attachment.size
    ? `${attachment.path} · ${formatByteSize(attachment.size)}`
    : attachment.path;
  if (isImageAttachment(attachment)) {
    return (
      <span
        className="lunac-input-card__thumb"
        data-testid={testIdPrefix ? "attachment-thumb-wrap" : "attachment-stack-thumb-wrap"}
        title={title}
      >
        <ComposerThumb
          attachment={attachment}
          label={label}
          onRemove={onRemove ? () => onRemove(id) : undefined}
          onOpen={(src) => onOpenImage?.({ src, label, title: attachment.path })}
        />
      </span>
    );
  }
  return (
    <span
      className="lunac-input-card__filecard"
      data-testid={testIdPrefix ? "attachment-pill" : "attachment-stack-pill"}
      title={title}
      role="button"
      tabIndex={0}
      aria-label={`在文件管理器中显示 ${label}`}
      onClick={() => {
        if (attachment.path) {
          onReveal?.(attachment.path);
        }
      }}
      onKeyDown={(event) => {
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          if (attachment.path) {
            onReveal?.(attachment.path);
          }
        }
      }}
    >
      <span className="lunac-input-card__filecard-icon" aria-hidden="true">
        {fileTypeGlyph(attachment)}
      </span>
      <span className="lunac-input-card__filecard-name">{label}</span>
      {onRemove ? (
        <button
          type="button"
          className="lunac-input-card__filecard-remove"
          aria-label={`移除附件 ${label}`}
          onClick={(event) => {
            event.stopPropagation();
            onRemove(id);
          }}
        >
          {CloseGlyph}
        </button>
      ) : null}
    </span>
  );
}

export interface AttachmentStackProps {
  items: readonly InputAttachment[];
  onRemove?: (id: string) => void;
  onOpenImage?: (payload: { src: string; label: string; title: string }) => void;
  onReveal?: (path: string) => void;
  /** `composer` = 输入卡附件条；`stream` = 对话流附件条。 */
  variant?: "composer" | "stream";
}

/**
 * Batch 5 + Matrix Overhaul：同类型多附件 → 微错位叠卡 + 右下角 `×N` 角标。
 * - 悬浮预览带 160ms 防抖关闭 + 底部透明桥接区，鼠标上移进浮窗绝不闪消；
 * - 点击触发器切换「固定展开态（pinned）」，与悬浮彻底解耦，点外部或 Esc 收起；
 * - 多图采用 1×2 / 2×2 / 3×2 / 3×3 自适应矩阵网格，不再竖向死堆。
 */
export function AttachmentStack({
  items,
  onRemove,
  onOpenImage,
  onReveal,
  variant = "composer",
}: AttachmentStackProps) {
  const [hoverOpen, setHoverOpen] = useState(false);
  const [pinnedOpen, setPinnedOpen] = useState(false);
  const closeTimerRef = useRef<number | null>(null);
  const rootRef = useRef<HTMLSpanElement | null>(null);
  const open = pinnedOpen || hoverOpen;
  const count = items.length;
  const preview = items.slice(0, 3);
  const matrixCols = count <= 1 ? 1 : count <= 4 ? 2 : 3;

  const cancelClose = () => {
    if (closeTimerRef.current !== null) {
      window.clearTimeout(closeTimerRef.current);
      closeTimerRef.current = null;
    }
  };

  const scheduleHoverClose = () => {
    cancelClose();
    if (pinnedOpen) return;
    closeTimerRef.current = window.setTimeout(() => {
      setHoverOpen(false);
      closeTimerRef.current = null;
    }, 180);
  };

  useEffect(() => {
    if (!pinnedOpen) return;
    const onPointerDown = (ev: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(ev.target as Node | null)) {
        setPinnedOpen(false);
        setHoverOpen(false);
      }
    };
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        setPinnedOpen(false);
        setHoverOpen(false);
      }
    };
    window.addEventListener("mousedown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      window.removeEventListener("mousedown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [pinnedOpen]);

  useEffect(() => () => cancelClose(), []);

  return (
    <span
      ref={rootRef}
      className="lunac-attachment-stack"
      data-testid="attachment-stack"
      data-count={count}
      data-variant={variant}
      data-pinned={pinnedOpen ? "true" : "false"}
      onMouseEnter={() => {
        cancelClose();
        setHoverOpen(true);
      }}
      onMouseLeave={scheduleHoverClose}
    >
      <button
        type="button"
        className="lunac-attachment-stack__trigger"
        data-testid="attachment-stack-trigger"
        aria-label={`展开 ${count} 个同类附件`}
        aria-expanded={open}
        onClick={(ev) => {
          ev.stopPropagation();
          cancelClose();
          setPinnedOpen((prev) => {
            const next = !prev;
            if (!next) setHoverOpen(false);
            return next;
          });
        }}
      >
        {preview.map((attachment, index) => (
          <span
            key={attachment.id ?? `${attachment.path}:${index}`}
            className="lunac-attachment-stack__layer"
            data-index={index}
            aria-hidden="true"
          >
            {isImageAttachment(attachment) ? (
              <StackThumb attachment={attachment} />
            ) : (
              <span className="lunac-attachment-stack__fileicon">{fileTypeGlyph(attachment)}</span>
            )}
          </span>
        ))}
        <span className="lunac-attachment-stack__badge" data-testid="attachment-stack-badge">
          ×{count}
        </span>
      </button>
      {open ? (
        <span
          className="lunac-attachment-stack__popover lunac-attachment-stack__popover--matrix"
          data-testid="attachment-stack-popover"
          data-cols={matrixCols}
          onMouseEnter={() => {
            cancelClose();
            setHoverOpen(true);
          }}
          onMouseLeave={scheduleHoverClose}
        >
          {items.map((attachment, index) => (
            <ComposerAttachmentCard
              key={attachment.id ?? `${attachment.path}:${index}`}
              attachment={attachment}
              onRemove={onRemove}
              onOpenImage={onOpenImage}
              onReveal={onReveal}
              testIdPrefix={false}
            />
          ))}
        </span>
      ) : null}
    </span>
  );
}

/** 叠卡表层的静态缩略图（不参与交互，纯视觉）。 */
function StackThumb({ attachment }: { attachment: InputAttachment }) {
  const src = useAttachmentPreviewSrc(attachment);
  return (
    <img
      className="lunac-attachment-stack__img"
      src={src}
      alt=""
      width={ATTACHMENT_THUMB_SIZE}
      height={ATTACHMENT_THUMB_SIZE}
      aria-hidden="true"
    />
  );
}

export interface ComposerImageLightboxProps {
  src: string;
  label: string;
  title?: string;
  onClose: () => void;
}

/**
 * Batch 1: the composer thumbnail used to be a dead image. It now opens the
 * same in-chat lightbox as the stream attachments; Esc or a backdrop click
 * closes it.
 */
export function ComposerImageLightbox({ src, label, title, onClose }: ComposerImageLightboxProps) {
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onClose]);
  return (
    <div
      className="lunac-chat-lightbox"
      data-testid="composer-lightbox"
      role="dialog"
      aria-modal="false"
      aria-label={`图片预览 ${label}`}
      onClick={onClose}
    >
      <div className="lunac-chat-lightbox__panel" onClick={(event) => event.stopPropagation()}>
        <header className="lunac-chat-lightbox__head">
          <span className="lunac-chat-lightbox__name" title={title}>
            {label}
          </span>
          <button
            type="button"
            className="lunac-chat-lightbox__close"
            aria-label="关闭图片预览"
            onClick={onClose}
          >
            ×
          </button>
        </header>
        <div className="lunac-chat-lightbox__stage">
          <img src={src} alt={label} />
        </div>
        {title ? (
          <div className="lunac-chat-lightbox__path" title={title}>
            {title}
          </div>
        ) : null}
      </div>
    </div>
  );
}

/**
 * Row subtitle in the model card: the provider prefix when the id carries one
 * (`openai:gpt-5` -> `OpenAI`), otherwise plain `自定义模型`.
 */
export function modelRowSubtitle(id: string): string {
  const separator = id.indexOf(":");
  if (separator <= 0) {
    return "自定义模型";
  }
  const provider = id.slice(0, separator).trim();
  return provider ? `${provider.slice(0, 1).toUpperCase()}${provider.slice(1)}` : "自定义模型";
}

const CloseGlyph = (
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
);

const ChevronGlyph = (
  <svg
    width="11"
    height="11"
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    strokeWidth="2"
    aria-hidden="true"
  >
    <path d="M6 9l6 6l6-6" />
  </svg>
);

const DOC_GLYPH = (
  <>
    <path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z" />
    <path d="M14 3v5h5" />
  </>
);

const CODE_GLYPH = (
  <>
    <path d="M9 8l-4 4l4 4" />
    <path d="M15 8l4 4l-4 4" />
  </>
);

const TABLE_GLYPH = (
  <>
    <rect x="4" y="4" width="16" height="16" rx="2" />
    <path d="M4 10h16" />
    <path d="M4 15h16" />
    <path d="M10 4v16" />
  </>
);

const ARCHIVE_GLYPH = (
  <>
    <rect x="4" y="4" width="16" height="5" rx="1" />
    <path d="M6 9v10a1 1 0 0 0 1 1h10a1 1 0 0 0 1-1V9" />
    <path d="M10 13h4" />
  </>
);

const MEDIA_GLYPH = (
  <>
    <rect x="3" y="5" width="18" height="14" rx="2" />
    <path d="M10 9l5 3l-5 3z" />
  </>
);

const CODE_EXTENSIONS = new Set([
  "js","jsx","ts","tsx","mjs","cjs","json","py","rs","go","java","kt","c","h","cpp","hpp",
  "cs","rb","php","swift","sh","bash","ps1","cmd","bat","html","htm","css","scss","less",
  "vue","svelte","sql","yml","yaml","toml","xml","ini","config","gradle",
]);
const TABLE_EXTENSIONS = new Set(["xls", "xlsx", "csv", "tsv", "ods", "numbers"]);
const ARCHIVE_EXTENSIONS = new Set([
  "zip","rar","7z","tar","gz","bz2","xz","iso","cab","jar","apk","msi","dmg",
]);
const MEDIA_EXTENSIONS = new Set([
  "mp3","wav","flac","aac","m4a","ogg","opus","wma","mp4","mkv","avi","mov","webm",
  "flv","wmv","m4v","ts","srt","vtt",
]);

function extensionOfFile(path: string): string {
  const flat = path.trim().replace(/\\/g, "/");
  const name = flat.slice(flat.lastIndexOf("/") + 1);
  const dot = name.lastIndexOf(".");
  if (dot <= 0 || dot === name.length - 1) {
    return "";
  }
  return name.slice(dot + 1).toLowerCase();
}

/** Square vertical-card type icon: one monochrome SVG per file class. */
export function fileTypeGlyph(attachment: InputAttachment): ReactNode {
  const ext =
    extensionOfFile(attachment.path) || extensionOfFile(attachment.name ?? "");
  let paths: ReactNode = DOC_GLYPH;
  if (TABLE_EXTENSIONS.has(ext)) {
    paths = TABLE_GLYPH;
  } else if (ARCHIVE_EXTENSIONS.has(ext)) {
    paths = ARCHIVE_GLYPH;
  } else if (MEDIA_EXTENSIONS.has(ext)) {
    paths = MEDIA_GLYPH;
  } else if (CODE_EXTENSIONS.has(ext)) {
    paths = CODE_GLYPH;
  }
  return (
    <svg
      width="22"
      height="22"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.7"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {paths}
    </svg>
  );
}

export interface V2ModalCardProps {
  title: string;
  onClose: () => void;
  /** One-line note under the rows; omitted means no note. */
  hint?: string;
  testId?: string;
  children: ReactNode;
}

/**
 * The one modal shape every composer picker uses: a scrim inside the chat
 * column, a bordered card centered on it, a clean title, radio rows, and a
 * single `关闭` foot button.
 */
export function V2ModalCard({ title, onClose, hint, testId, children }: V2ModalCardProps) {
  return (
    <div className="lunac-v2-modal-backdrop lunac-composer-modal" onClick={onClose}>
      <div
        className="lunac-v2-modal lunac-composer-modal__card"
        role="dialog"
        aria-modal="true"
        aria-label={title}
        data-testid={testId ?? "composer-modal"}
        onClick={(event) => event.stopPropagation()}
      >
        <div className="lunac-v2-modal__title">{title}</div>
        <div className="lunac-v2-modal__list">{children}</div>
        {hint ? <div className="lunac-v2-modal__hint">{hint}</div> : null}
        <div className="lunac-v2-modal__foot">
          <button type="button" className="lunac-v2-modal__close" onClick={onClose}>
            关闭
          </button>
        </div>
      </div>
    </div>
  );
}

export interface InlineReferenceChipProps {
  excerpt: string;
  editing?: boolean;
  onOpen?: () => void;
  onEdit?: (next: string) => void;
  onToBody?: () => void;
  onDelete?: () => void;
  /** Batch 3 / Quote-1：在当前对话流里定位并高亮这条引用的原文。 */
  onJump?: () => void;
  onClose?: () => void;
}

/** Left-hand quote glyph shared by composer chips and sent message bubbles. */
export const QuoteRefIcon = (
  <svg
    className="lunac-inline-ref__icon"
    width="11"
    height="11"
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
);

/**
 * 2.5-A：内联引用芯片左侧的 `@` 标记。纯字形，不是 emoji，跟代码蓝底色配套。
 */
export const AtRefGlyph = (
  <span className="lunac-inline-ref__at" aria-hidden="true">
    @
  </span>
);

/** Short label for the capsule; the full passage lives in the hover bubble. */
export function inlineReferenceLabel(excerpt: string): string {
  return quoteChipLabel(excerpt, 28);
}

/**
 * 2.5-A：代码蓝内联 `@` 引用芯片 + 正上方悬浮编辑小窗。
 *
 * 芯片本身只占正文里的一小段（`@` + 截断摘要），右侧是无背景的 `×`。
 * 悬停时在芯片正上方（`bottom: calc(100% + 6px)`）浮出小窗显示完整原文，
 * 点击后同一位置换成编辑框，失焦 / 回车即保存并收起。
 */
export function InlineReferenceChip({
  excerpt,
  editing = false,
  onOpen,
  onEdit,
  onToBody,
  onDelete,
  onJump,
  onClose,
}: InlineReferenceChipProps) {
  const [draft, setDraft] = useState(excerpt);
  const [hover, setHover] = useState(false);
  const anchorRef = useRef<HTMLSpanElement | null>(null);
  const [popoverStyle, setPopoverStyle] = useState<CSSProperties | null>(null);
  useEffect(() => {
    if (editing) {
      setDraft(excerpt);
    }
  }, [editing, excerpt]);
  const open = editing || hover;
  // 浮窗走 position: fixed，用锚点实时坐标定位，父级 overflow 再也裁不到它。
  useEffect(() => {
    if (!open) {
      setPopoverStyle(null);
      return;
    }
    const measure = () => {
      setPopoverStyle(
        fixedPopoverStyle(anchorRectOf(anchorRef.current), {
          width: window.innerWidth,
          height: window.innerHeight,
        }),
      );
    };
    measure();
    window.addEventListener("scroll", measure, true);
    window.addEventListener("resize", measure);
    return () => {
      window.removeEventListener("scroll", measure, true);
      window.removeEventListener("resize", measure);
    };
  }, [open]);
  const commit = () => {
    const next = draft.trim();
    if (next && next !== excerpt) {
      onEdit?.(next);
    }
    onClose?.();
  };
  return (
    <span
      className="lunac-inline-ref"
      ref={anchorRef}
      data-inline-ref="true"
      data-ref-excerpt={excerpt}
      data-editing={editing ? "true" : "false"}
      data-open={open ? "true" : "false"}
      contentEditable={false}
      suppressContentEditableWarning
      onMouseEnter={() => setHover(true)}
      onMouseLeave={() => setHover(false)}
    >
      <button
        type="button"
        className="lunac-inline-ref__capsule"
        data-testid="inline-ref-capsule"
        aria-label={`引用 ${inlineReferenceLabel(excerpt)}`}
        aria-expanded={open}
        onClick={onOpen}
      >
        {AtRefGlyph}
        <span className="lunac-inline-ref__text">{inlineReferenceLabel(excerpt)}</span>
      </button>
      {onDelete ? (
        <button
          type="button"
          className="lunac-inline-ref__close"
          data-testid="inline-ref-close"
          aria-label={`移除引用 ${inlineReferenceLabel(excerpt)}`}
          onClick={onDelete}
        >
          ×
        </button>
      ) : null}
      {open ? (
        <span
          className="lunac-inline-ref__popover"
          data-testid="inline-ref-popover"
          role="dialog"
          aria-label="引用原文"
          style={popoverStyle ?? undefined}
        >
          {editing ? (
            <>
              <textarea
                className="lunac-inline-ref__input"
                data-testid="inline-ref-editor"
                aria-label="引用文本"
                rows={3}
                value={draft}
                onChange={(event) => setDraft(event.target.value)}
                onBlur={commit}
                onKeyDown={(event) => {
                  if (event.key === "Enter" && !event.shiftKey) {
                    event.preventDefault();
                    commit();
                  }
                  if (event.key === "Escape") {
                    onClose?.();
                  }
                }}
              />
              <span className="lunac-inline-ref__actions">
                <button
                  type="button"
                  className="lunac-inline-ref__action"
                  onClick={() => {
                    onEdit?.(draft.trim());
                    onClose?.();
                  }}
                >
                  保存
                </button>
                <button type="button" className="lunac-inline-ref__action" onClick={onToBody}>
                  转为正文
                </button>
                {onJump ? (
                  <button
                    type="button"
                    className="lunac-inline-ref__action lunac-inline-ref__action--quiet"
                    data-testid="inline-ref-jump"
                    onClick={() => {
                      onJump();
                      onClose?.();
                    }}
                  >
                    跳转
                  </button>
                ) : null}
              </span>
            </>
          ) : (
            <span className="lunac-inline-ref__full" data-testid="inline-ref-full">
              {excerpt}
            </span>
          )}
        </span>
      ) : null}
    </span>
  );
}

export function ChatInputCard({
  value,
  onChange,
  onSend,
  onStop,
  running = false,
  attachments = [],
  onAddAttachment,
  onAddProject,
  onOpenArena,
  onOpenKnowledge,
  onOpenMemory,
  onRemoveAttachment,
  onRevealAttachment,
  onAttachFiles,
  personas = [],
  activePersonaId,
  onSelectPersona,
  models = [],
  activeModelId,
  onSelectModel,
  thinkingEffort = "medium",
  onThinkingEffortChange,
  onModelThinkingEffortChange,
  runMode = "allowlist",
  onRunModeChange,
  tokenUsage,
  contextUsage,
  usageDetails,
  onOpenContextTab,
  onOpenUsageSettings,
  quotes = [],
  onRemoveQuote,
  commands = [],
  onRemoveCommand,
  onJumpToQuote,
  minLines = 6,
  compactSide = false,
  trailingSlot,
}: ChatInputCardProps) {
  const [personaOpen, setPersonaOpen] = useState(false);
  const [modelOpen, setModelOpen] = useState(false);
  const [runModeOpen, setRunModeOpen] = useState(false);
  const [dragging, setDragging] = useState(false);
  // Batch 1: clicking a composer thumbnail opens the shared image lightbox.
  const [imagePreview, setImagePreview] = useState<{
    src: string;
    label: string;
    title?: string;
  } | null>(null);
  const [usagePopoverOpen, setUsagePopoverOpen] = useState(false);
  /** Batch 5：被大小校验拦下时的轻量提示文案（不阻塞已有附件）。 */
  const [attachNotice, setAttachNotice] = useState("");
  /** Batch 5：同类型多附件 → 按类别分组，组内 >1 渲染成叠卡。 */
  const attachmentGroups = useMemo(() => groupAttachmentsByCategory(attachments), [attachments]);
  const reveal = useCallback(
    (path: string) => {
      if (onRevealAttachment) {
        onRevealAttachment(path);
        return;
      }
      revealAttachmentInFileManager(path);
    },
    [onRevealAttachment],
  );
  const usageSlotRef = useRef<HTMLDivElement | null>(null);
  const usageCapsuleRef = useRef<HTMLButtonElement | null>(null);
  const [addContextOpen, setAddContextOpen] = useState(false);
  /**
   * 正文当前光标（在 `value` 里的偏移）。斜杠面板与「第 0 位 Backspace 删芯片」
   * 都按真实光标判定，而不是永远假设光标在行尾。
   */
  const [caretIndex, setCaretIndex] = useState<number | null>(null);
  const slashMatches = useMemo(() => {
    const workflows = allSlashWorkflows().map((wf) => ({
      name: wf.command,
      description: wf.description,
    }));
    return matchSlashCommands(
      value,
      [...SLASH_COMMANDS, ...workflows],
      caretIndex ?? undefined,
    );
  }, [value, caretIndex]);
  const palette = useMemo(
    () => findSlashPalette(value, caretIndex ?? undefined),
    [value, caretIndex],
  );
  /** 正文里已识别的 `/指令` 令牌：直接升级成同款图标胶囊芯片。 */
  const valueCommands = useMemo(() => findSlashCommandTokens(value), [value]);
  /**
   * 2.5-A：正文区是 contentEditable 富文本，文字与代码蓝 `@` 芯片同行混排。
   * `[[ref]]…[[/ref]]` 令牌只活在 `value` 里，界面上永远看不到裸标记。
   */
  const editorRef = useRef<HTMLDivElement | null>(null);
  const [rendered, setRendered] = useState(value);
  const [editorEpoch, setEditorEpoch] = useState(0);
  const [editingRef, setEditingRef] = useState<number | null>(null);
  /**
   * 当前 DOM 里那份正文对应的 `value`：初始就是挂载值，之后每次用户输入都由
   * 我们序列化后写回。父级回声与它相等 → 不重建，光标因此不跳。
   */
  const typedValue = useRef<string | null>(value);
  /** 重建 DOM 之后要把光标放回的偏移（整枚删芯片时用）。 */
  const pendingCaret = useRef<number | null>(null);
  const composing = useRef(false);
  const editorFocused = useRef(false);
  const renderedSegments = useMemo(() => splitInlineReferences(rendered), [rendered]);
  /** 每个正文段落在引用序号里的下标：只有 ref 段落有值，其余是 -1。 */
  const refOrdinals = useMemo(() => {
    let ordinal = 0;
    return renderedSegments.map((segment) => (segment.kind === "ref" ? ordinal++ : -1));
  }, [renderedSegments]);
  const inlineRefCount = renderedSegments.filter(
    (segment) => segment.kind === "ref",
  ).length;

  useEffect(() => {
    if (editingRef !== null && editingRef >= inlineRefCount) {
      setEditingRef(null);
    }
  }, [editingRef, inlineRefCount]);

  // 只有「正文被外部改写」才重建编辑区；用户打字时 DOM 归浏览器所有。
  useEffect(() => {
    if (value === typedValue.current) {
      return;
    }
    typedValue.current = value;
    setRendered(value);
    setEditorEpoch((epoch) => epoch + 1);
    // 正文被外部改写后旧光标作废，面板暂时按行尾判定，等下一次选区回报。
    setCaretIndex(null);
  }, [value]);

  useEffect(() => {
    const editor = editorRef.current;
    const pending = pendingCaret.current;
    pendingCaret.current = null;
    if (!editor || !editorFocused.current) {
      return;
    }
    editor.focus();
    restoreCaretInEditor(editor, pending ?? serializeInlineEditor(editor).length);
  }, [editorEpoch]);

  useEffect(() => {
    const onSelectionChange = () => {
      const editor = editorRef.current;
      if (!editor || !editor.contains(window.getSelection()?.anchorNode ?? null)) {
        return;
      }
      const offset = caretOffsetInEditor(editor);
      rememberComposerCaret(offset);
      setCaretIndex((prev) => (prev === offset ? prev : offset));
    };
    document.addEventListener("selectionchange", onSelectionChange);
    return () => {
      document.removeEventListener("selectionchange", onSelectionChange);
      rememberComposerCaret(null);
    };
  }, []);

  /**
   * Batch 5 / UI-2：用量独立面板只在聚焦 / 激活期间存在。
   * 点击面板外或按 Esc 自动收起（Esc 顺手把焦点还给胶囊）。
   */
  useEffect(() => {
    if (!usagePopoverOpen) {
      return;
    }
    const onPointerDown = (event: MouseEvent) => {
      const target = event.target as Node | null;
      if (target && usageSlotRef.current?.contains(target)) {
        return;
      }
      setUsagePopoverOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") {
        return;
      }
      event.stopPropagation();
      setUsagePopoverOpen(false);
      usageCapsuleRef.current?.focus();
    };
    document.addEventListener("mousedown", onPointerDown, true);
    document.addEventListener("keydown", onKeyDown, true);
    return () => {
      document.removeEventListener("mousedown", onPointerDown, true);
      document.removeEventListener("keydown", onKeyDown, true);
    };
  }, [usagePopoverOpen]);

  const persona = personas.find((item) => item.id === activePersonaId);
  const model = models.find((item) => item.id === activeModelId);
  const runModeLabel = RUN_MODES.find((item) => item.id === runMode)?.label ?? "白名单";
  const currentEffortLabel = effortLabel(thinkingEffort);
  const usageUsed = Math.max(0, Math.trunc(tokenUsage?.used ?? 0));
  /**
   * The left slot reports 本轮总消耗 when a breakdown arrived, otherwise it falls
   * back to the context occupancy so an idle composer still shows a number.
   */
  const turnTotal = turnUsageTotal(usageDetails);
  const hasTurnUsage = turnTotal > 0;
  /**
   * Batch 2 / UI-1：左侧进度条 = 缓存命中率比例（0..100），不再拿
   * `turnTotal / usageLimit` 当进度 —— 那个分母是上下文窗口，比例常年只有几个点，
   * 看不出命中多少。没有 `cacheHitRatio` 时按 0 画。
   */
  const cacheHitPercent = Math.round(
    Math.min(1, Math.max(0, Number.isFinite(usageDetails?.cacheHitRatio)
      ? (usageDetails?.cacheHitRatio as number)
      : 0)) * 100,
  );
  /**
   * 右侧上下文进度条仍按「当前上下文窗口占用 / 上下文窗口上限」画；两条 bar 各有
   * 各自的口径，不再共用同一个分母。
   */
  const contextPercent = contextUsagePercent(contextUsage ?? tokenUsage);
  const contextUsed = Math.max(0, Math.trunc((contextUsage ?? tokenUsage)?.used ?? 0));
  const contextLimit = Math.max(
    1,
    Math.trunc((contextUsage ?? tokenUsage)?.limit ?? DEFAULT_CONTEXT_LIMIT),
  );
  // Batch 2B：仅带引用胶囊或仅带附件也能发送（侧对话与主对话一致）。
  const canSend =
    value.trim().length > 0 || quotes.length > 0 || commands.length > 0 || attachments.length > 0;

  const send = () => {
    if (!canSend) {
      return;
    }
    onSend?.(composeOutgoingMessage(value, quotes, commands));
  };

  const closeAll = () => {
    setPersonaOpen(false);
    setModelOpen(false);
    setRunModeOpen(false);
  };

  const ingestFiles = (files: readonly File[]) => {
    if (!onAttachFiles || files.length === 0) {
      return;
    }
    void attachmentsFromFiles(files).then((added) => {
      if (added.length === 0) {
        return;
      }
      // Batch 5：单文件 20 MB / 累计 50 MB 大小保护，超限只拦下自己并给提示。
      const check = validateAttachmentSizes(attachments, added);
      setAttachNotice(check.message);
      if (check.accepted.length > 0) {
        onAttachFiles(check.accepted);
      }
    });
  };

  /** 把正文 DOM 序列化回 `value` 并通知父级，同时记住光标位置。 */
  const syncFromEditor = () => {
    const editor = editorRef.current;
    if (!editor) {
      return;
    }
    const offset = caretOffsetInEditor(editor);
    rememberComposerCaret(offset);
    setCaretIndex((prev) => (prev === offset ? prev : offset));
    const next = serializeInlineEditor(editor);
    if (next === value) {
      return;
    }
    typedValue.current = next;
    onChange(next);
  };

  const rememberCaret = () => {
    const editor = editorRef.current;
    if (editor) {
      const offset = caretOffsetInEditor(editor);
      rememberComposerCaret(offset);
      setCaretIndex((prev) => (prev === offset ? prev : offset));
    }
  };

  /**
   * 确认一条斜杠指令：替换区间与副作用种类由 `slashCommandEdit` 判定，这里只
   * 负责把新正文回写并派发面板 / 生态动作。
   */
  const commitSlashCommand = (command: SlashCommand) => {
    const edit = slashCommandEdit(value, palette, command);
    onChange(edit.next);
    if (edit.kind === "panel") {
      if (edit.panel === "arena") {
        onOpenArena?.();
      } else if (edit.panel === "memory") {
        onOpenMemory?.();
      } else {
        onOpenKnowledge?.();
      }
      return;
    }
    if (edit.kind === "ecosystem") {
      void runEcosystemWorkflowAction(edit.ecosystem);
    }
  };

  /** 就地改写 / 转正文 / 移除第 `index` 枚引用令牌。 */
  const replaceRef = (index: number, replacement: string) => {
    onChange(replaceInlineReference(value, index, replacement));
    setEditingRef(null);
  };

  /** 切片 3：运行中仍可把消息排进待发送队列，发送按钮因此常驻。 */
  const sendButton = (
    <button
      type="button"
      className="lunac-input-card__send lunac-icon-submit"
      aria-label="发送"
      title={running ? "加入待发送队列" : "发送"}
      data-queued={running ? "true" : "false"}
      disabled={!canSend}
      onClick={send}
    >
      <svg
        width="14"
        height="14"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="2.3"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
      >
        <path d="M12 19V5M5 12l7-7 7 7" />
      </svg>
    </button>
  );

  return (
    <section
      className={
        compactSide ? "lunac-input-card lunac-input-card--compact-side" : "lunac-input-card"
      }
      aria-label="对话输入"
      data-dragging={dragging ? "true" : "false"}
      onDragOver={(event) => {
        if (Array.from(event.dataTransfer?.types ?? []).includes("Files")) {
          event.preventDefault();
          setDragging(true);
        }
      }}
      onDragLeave={(event) => {
        const next = event.relatedTarget as Node | null;
        if (!next || !event.currentTarget.contains(next)) {
          setDragging(false);
        }
      }}
      onDrop={(event: DragEvent<HTMLElement>) => {
        event.preventDefault();
        setDragging(false);
        ingestFiles(Array.from(event.dataTransfer?.files ?? []));
      }}
      onPaste={(event) => {
        // Ctrl+V anywhere on the card (not only in the textarea) attaches files.
        const files = filesFromClipboard(event.clipboardData);
        if (files.length === 0) {
          return;
        }
        event.preventDefault();
        ingestFiles(files);
      }}
    >
      <div className="lunac-input-card__top lunac-input-card__top--divided">
        {attachments.length > 0 ? (
          <div className="lunac-input-card__attach-strip" data-testid="composer-attachments">
            {attachmentGroups.map((group) => {
              const category = group.category;
              if (group.items.length === 1) {
                return (
                  <ComposerAttachmentCard
                    key={`${category}:${group.items[0].id ?? group.items[0].path}`}
                    attachment={group.items[0]}
                    onRemove={onRemoveAttachment}
                    onOpenImage={setImagePreview}
                    onReveal={reveal}
                  />
                );
              }
              return (
                <AttachmentStack
                  key={category}
                  items={group.items}
                  onRemove={onRemoveAttachment}
                  onOpenImage={setImagePreview}
                  onReveal={reveal}
                  variant="composer"
                />
              );
            })}
          </div>
        ) : null}
        {attachNotice ? (
          <span className="lunac-input-card__attach-notice" data-testid="attachment-size-notice">
            {attachNotice}
          </span>
        ) : null}
        <span className="lunac-input-card__spacer" />
        {compactSide ? null : (
        <div className="lunac-input-card__menu-wrap">
          <button
            type="button"
            className="lunac-input-card__persona lunac-ag-pill"
            aria-label="人格"
            aria-expanded={personaOpen}
            onClick={() => {
              closeAll();
              setPersonaOpen((open) => !open);
            }}
          >
            <svg
              width="13"
              height="13"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.9"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <circle cx="12" cy="8" r="4" />
              <path d="M5 20a7 7 0 0 1 14 0" />
            </svg>
            <span className="lunac-ag-pill__primary">{persona?.name ?? "人格"}</span>
            {ChevronGlyph}
          </button>
          {personaOpen ? (
            <V2ModalCard title="人格预设" testId="composer-persona-modal" onClose={() => setPersonaOpen(false)}>
              {personas.length === 0 ? (
                <span className="lunac-input-card__menu-empty">暂无预设</span>
              ) : (
                personas.map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    role="menuitem"
                    className="lunac-v2-modal__row"
                    data-active={item.id === activePersonaId ? "true" : "false"}
                    onClick={() => {
                      onSelectPersona?.(item.id);
                      setPersonaOpen(false);
                    }}
                  >
                    <span className="lunac-v2-modal__radio" />
                    <span className="lunac-v2-modal__name">{item.name}</span>
                  </button>
                ))
              )}
            </V2ModalCard>
          ) : null}
        </div>
        )}
      </div>

      {quotes.length > 0 || commands.length > 0 || valueCommands.length > 0 ? (
        <div className="lunac-input-card__chips" data-testid="composer-chips" aria-label="已附加内容">
          {quotes.map((quote) => (
            <span
              key={quote.id}
              className="lunac-composer-chip lunac-composer-chip--quote"
              data-testid="composer-quote-chip"
              data-turn-index={quote.turnIndex}
              title={`引用自第 ${quote.turnIndex} 轮：${quote.excerpt}`}
              role={onJumpToQuote ? "button" : undefined}
              tabIndex={onJumpToQuote ? 0 : undefined}
              onClick={onJumpToQuote ? () => onJumpToQuote(quote.excerpt) : undefined}
              onKeyDown={
                onJumpToQuote
                  ? (event) => {
                      if (event.key === "Enter" || event.key === " ") {
                        event.preventDefault();
                        onJumpToQuote(quote.excerpt);
                      }
                    }
                  : undefined
              }
            >
              <svg
                className="lunac-composer-chip__icon"
                width="11"
                height="11"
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
              <span className="lunac-composer-chip__text">{quoteChipLabel(quote.excerpt)}</span>
              <span className="lunac-composer-chip__meta">
                第 {quote.turnIndex} 轮 · {quoteRoleLabel(quote.role)}
              </span>
              {onRemoveQuote ? (
                <button
                  type="button"
                  className="lunac-composer-chip__remove"
                  aria-label={`移除引用 ${quoteChipLabel(quote.excerpt, 24)}`}
                  onClick={(event) => {
                    event.stopPropagation();
                    onRemoveQuote(quote.id);
                  }}
                >
                  {CloseGlyph}
                </button>
              ) : null}
            </span>
          ))}
          {commands.map((chip) => (
            <span
              key={chip.id}
              className="lunac-composer-chip lunac-composer-chip--command"
              data-testid="composer-command-chip"
            >
              <CommandChipIcon name={chip.command} />
              <span className="lunac-composer-chip__text">{chip.command}</span>
              {onRemoveCommand ? (
                <button
                  type="button"
                  className="lunac-composer-chip__remove"
                  aria-label={`移除命令 ${chip.command}`}
                  onClick={() => onRemoveCommand(chip.id)}
                >
                  {CloseGlyph}
                </button>
              ) : null}
            </span>
          ))}
          {/*
            SlashChip：选中斜杠指令后，正文里的 `/指令` 令牌在芯片栏里升级成一枚
            原子胶囊（纯线性 12×12 图标 + 指令名 + × 删除键），与引用芯片同排。
          */}
          <SlashChipRow
            tokens={valueCommands}
            onRemove={(token) =>
              onChange(`${value.slice(0, token.start)}${value.slice(token.endWithSpace)}`)
            }
          />
        </div>
      ) : null}

      {slashMatches.length > 0 ? (
        <div
          className="lunac-input-card__slash lunac-input-card__slash--floating"
          role="listbox"
          aria-label="斜杠命令"
        >
          {slashMatches.map((command) => {
            // 面板里每一项都带同款 12×12 纯线性图标，和选中后的胶囊一一对应。
            return (
              <button
                key={command.name}
                type="button"
                role="option"
                aria-selected="false"
                onClick={() => commitSlashCommand(command)}
              >
                <CommandChipIcon name={command.name} />
                <span className="lunac-input-card__slash-name">{command.name}</span>
                <span className="lunac-input-card__slash-desc">{command.description}</span>
              </button>
            );
          })}
        </div>
      ) : null}

      <div
        key={editorEpoch}
        ref={editorRef}
        className="lunac-input-card__editor"
        role="textbox"
        aria-label={compactSide ? "侧对话输入" : "消息"}
        aria-multiline="true"
        tabIndex={0}
        contentEditable
        suppressContentEditableWarning
        data-testid="composer-editor"
        data-placeholder="随便问..."
        data-empty={value.trim().length > 0 ? "false" : "true"}
        {...({ rows: minLines } as unknown as HTMLAttributes<HTMLDivElement>)}
        onInput={() => {
          // 输入法候选还没上屏时不回写，避免打断拼写。
          if (!composing.current) {
            syncFromEditor();
          }
        }}
        onCompositionStart={() => {
          composing.current = true;
        }}
        onCompositionEnd={() => {
          composing.current = false;
          syncFromEditor();
        }}
        onFocus={() => {
          editorFocused.current = true;
        }}
        onBlur={() => {
          editorFocused.current = false;
        }}
        onClick={rememberCaret}
        onMouseUp={rememberCaret}
        onSelect={rememberCaret}
        onKeyUp={rememberCaret}
        onPaste={(event) => {
          const files = filesFromClipboard(event.clipboardData);
          if (files.length > 0) {
            event.stopPropagation();
            event.preventDefault();
            ingestFiles(files);
            return;
          }
          // 纯文本一律按纯文本插入：外部富文本不许把样式带进正文。
          const text = event.clipboardData?.getData?.("text/plain");
          if (typeof text !== "string") {
            return;
          }
          event.preventDefault();
          const editor = editorRef.current;
          if (editor && insertPlainTextAtCaret(editor, text)) {
            syncFromEditor();
          }
        }}
        onKeyDown={(event) => {
          if (event.key === "Backspace" && !event.shiftKey) {
            const editor = editorRef.current;
            const span = editor ? chipSpanBehindCaret(editor) : null;
            if (editor && span) {
              // 光标紧贴芯片右侧：Backspace 整枚删掉引用，而不是半个节点。
              event.preventDefault();
              const current = serializeInlineEditor(editor);
              pendingCaret.current = span.start;
              onChange(`${current.slice(0, span.start)}${current.slice(span.end)}`);
              return;
            }
            // 光标位于正文第 0 位：一次 Backspace 整块删掉最后一枚斜杠指令芯片。
            const caretOffset = editor ? caretOffsetInEditor(editor) : null;
            const chipTarget = editor
              ? slashChipBehindCaret(value, commands, caretOffset, Boolean(onRemoveCommand))
              : null;
            if (chipTarget) {
              event.preventDefault();
              if (chipTarget.kind === "prop") {
                onRemoveCommand?.(chipTarget.id);
              } else {
                pendingCaret.current = 0;
                onChange(`${value.slice(0, chipTarget.start)}${value.slice(chipTarget.end)}`);
              }
              return;
            }
          }
          if (event.key === "Enter") {
            // 输入法候选上屏中的回车是「确认候选」，不是发送。
            if (composing.current || event.nativeEvent.isComposing) {
              return;
            }
            event.preventDefault();
            if (event.shiftKey) {
              const editor = editorRef.current;
              if (editor && insertPlainTextAtCaret(editor, "\n")) {
                syncFromEditor();
              }
              return;
            }
            // 斜杠面板开着时，回车 = 确认第一条匹配指令，而不是把半截令牌发出去。
            if (palette && slashMatches.length > 0) {
              commitSlashCommand(slashMatches[0]);
              return;
            }
            send();
          }
        }}
      >
        {renderedSegments.map((segment, index) =>
          segment.kind === "text" ? (
            <Fragment key={`text-${index}`}>{segment.text}</Fragment>
          ) : (
            <InlineReferenceChip
              key={`ref-${index}:${segment.excerpt}`}
              excerpt={segment.excerpt}
              editing={editingRef === refOrdinals[index]}
              onOpen={() =>
                setEditingRef(editingRef === refOrdinals[index] ? null : refOrdinals[index])
              }
              onEdit={(next) =>
                replaceRef(refOrdinals[index], next.trim() ? inlineReferenceToken(next) : "")
              }
              onToBody={() => replaceRef(refOrdinals[index], segment.excerpt)}
              onDelete={() => replaceRef(refOrdinals[index], "")}
              onJump={
                onJumpToQuote ? () => onJumpToQuote(segment.excerpt) : undefined
              }
              onClose={() => setEditingRef(null)}
            />
          ),
        )}
      </div>

      {compactSide ? null : (
      <div
        className="lunac-input-card__dualslot"
        data-testid="composer-usage-bar"
        data-percent={cacheHitPercent}
        aria-label={`缓存命中率 ${cacheHitPercent}%`}
        title={`本轮总消耗 ${formatTokenCount(turnTotal)} · 缓存命中率 ${cacheHitPercent}% · 上下文窗口占用 ${formatTokenCount(contextUsed)} / ${formatTokenCount(contextLimit)}（${contextPercent}%）`}
      >
        <div
          className="lunac-input-card__slot lunac-input-card__slot--left"
          data-testid="composer-usage-left"
          data-percent={cacheHitPercent}
          data-mode={hasTurnUsage ? "turn" : "context"}
          ref={usageSlotRef}
        >
          <button
            type="button"
            ref={usageCapsuleRef}
            className="lunac-input-card__usage-capsule lunac-input-card__usage-capsule--left"
            data-testid="composer-usage-capsule-left"
            data-active={usagePopoverOpen ? "true" : "false"}
            aria-label={`用量 缓存命中率 ${formatCacheHitRatio(usageDetails?.cacheHitRatio)} · 总 Tokens ${formatTokenCount(hasTurnUsage ? turnTotal : usageUsed)}`}
            aria-expanded={usagePopoverOpen}
            onClick={() => {
              closeAll();
              setUsagePopoverOpen((open) => !open);
            }}
          >
            {USAGE_CAPSULE_LABEL}
          </button>
          <div
            className="lunac-input-card__usage-track"
            role="progressbar"
            aria-label="缓存命中率"
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={cacheHitPercent}
          >
            <span
              className="lunac-input-card__usage-fill"
              style={{ width: `${cacheHitPercent}%` }}
            />
          </div>
          <span
            className="lunac-input-card__usage-cache"
            data-testid="composer-usage-left-cache"
            title={`缓存命中率 ${formatCacheHitRatio(usageDetails?.cacheHitRatio)}`}
          >
            {formatCacheHitRatio(usageDetails?.cacheHitRatio)}
          </span>
          <span
            className="lunac-input-card__usage-count"
            data-testid="composer-usage-left-count"
            title={
              hasTurnUsage
                ? `本轮总消耗 ${formatTokenCount(turnTotal)}（输入 + 输出 + 推理）`
                : `当前上下文窗口占用 ${formatTokenCount(usageUsed)}`
            }
          >
            {formatTokenCount(hasTurnUsage ? turnTotal : usageUsed)}
          </span>
          {usagePopoverOpen ? (
            <div
              className="lunac-input-card__usage-popover"
              data-testid="composer-usage-popover"
              role="dialog"
              aria-label="用量明细"
            >
              <div className="lunac-input-card__usage-popover-title">本轮用量</div>
              <div
                className="lunac-input-card__usage-popover-total"
                data-testid="composer-usage-popover-total"
              >
                <span className="lunac-input-card__usage-popover-label">本轮总消耗</span>
                <span className="lunac-input-card__usage-popover-value">
                  {formatUsageTokens(hasTurnUsage ? turnTotal : usageDetails ? 0 : undefined)}
                </span>
              </div>
              <div className="lunac-input-card__usage-popover-grid">
                <span className="lunac-input-card__usage-popover-item">
                  <span className="lunac-input-card__usage-popover-label">输入</span>
                  <span className="lunac-input-card__usage-popover-value">
                    {formatUsageTokens(usageDetails?.inputTokens)}
                  </span>
                </span>
                <span className="lunac-input-card__usage-popover-item">
                  <span className="lunac-input-card__usage-popover-label">输出</span>
                  <span className="lunac-input-card__usage-popover-value">
                    {formatUsageTokens(usageDetails?.outputTokens)}
                  </span>
                </span>
                <span className="lunac-input-card__usage-popover-item">
                  <span className="lunac-input-card__usage-popover-label">推理</span>
                  <span className="lunac-input-card__usage-popover-value">
                    {formatUsageTokens(usageDetails?.reasoningTokens)}
                  </span>
                </span>
                <span className="lunac-input-card__usage-popover-item">
                  <span className="lunac-input-card__usage-popover-label">缓存读取</span>
                  <span className="lunac-input-card__usage-popover-value">
                    {formatUsageTokens(usageDetails?.cacheReadTokens)}
                  </span>
                </span>
                <span className="lunac-input-card__usage-popover-item">
                  <span className="lunac-input-card__usage-popover-label">缓存写入</span>
                  <span className="lunac-input-card__usage-popover-value">
                    {formatUsageTokens(usageDetails?.cacheCreationTokens)}
                  </span>
                </span>
                <span className="lunac-input-card__usage-popover-item">
                  <span className="lunac-input-card__usage-popover-label">缓存命中</span>
                  <span className="lunac-input-card__usage-popover-value">
                    {formatCacheHitRatio(usageDetails?.cacheHitRatio)}
                  </span>
                </span>
                <span className="lunac-input-card__usage-popover-item">
                  <span className="lunac-input-card__usage-popover-label">预估费用</span>
                  <span className="lunac-input-card__usage-popover-value">
                    {formatEstimatedCost(usageDetails?.estimatedCost)}
                  </span>
                </span>
                <span className="lunac-input-card__usage-popover-item">
                  <span className="lunac-input-card__usage-popover-label">耗时</span>
                  <span className="lunac-input-card__usage-popover-value">
                    {formatUsageDuration(usageDetails?.durationMs)}
                  </span>
                </span>
              </div>
              <button
                type="button"
                className="lunac-input-card__usage-popover-entry"
                data-testid="composer-usage-detail-entry"
                onClick={() => {
                  setUsagePopoverOpen(false);
                  onOpenUsageSettings?.();
                }}
              >
                {USAGE_DETAIL_ENTRY_LABEL}
              </button>
            </div>
          ) : null}
        </div>
        <div
          className="lunac-input-card__slot lunac-input-card__slot--middle"
          data-testid="composer-usage-middle"
          aria-hidden="true"
        />
        <div
          className="lunac-input-card__slot lunac-input-card__slot--right"
          data-testid="composer-usage-right"
          data-percent={contextPercent}
        >
          <span className="lunac-input-card__usage-count">
            {formatTokenCount(contextUsed)}
            <span className="lunac-input-card__usage-limit">
              {" / "}
              {formatTokenCount(contextLimit)}
            </span>
          </span>
          <span className="lunac-input-card__usage-percent">{contextPercent}%</span>
          <div
            className="lunac-input-card__usage-track"
            role="progressbar"
            aria-label="上下文占用"
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={contextPercent}
          >
            <span
              className="lunac-input-card__usage-fill"
              style={{ width: `${contextPercent}%` }}
            />
          </div>
          <button
            type="button"
            className="lunac-input-card__usage-capsule lunac-input-card__usage-capsule--right"
            data-testid="composer-usage-capsule-right"
            aria-label="打开上下文标签页"
            title="打开上下文"
            onClick={() => onOpenContextTab?.()}
          >
            {CONTEXT_CAPSULE_LABEL}
          </button>
        </div>
      </div>
      )}

      <div className="lunac-input-card__toolbar">
        <div className="lunac-input-card__menu-wrap">
          <button
            type="button"
            className="lunac-input-card__icon-button"
            data-active={addContextOpen ? "true" : "false"}
            aria-label="添加上下文"
            aria-expanded={addContextOpen}
            title="添加上下文（文件 / 文件夹 / 最近下载 / 屏幕 / 知识空间 / 记忆 / 对照）"
            onClick={() => {
              closeAll();
              setAddContextOpen((open) => !open);
            }}
          >
            <svg
              width="15"
              height="15"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              aria-hidden="true"
            >
              <path d="M12 5v14" />
              <path d="M5 12h14" />
            </svg>
          </button>
          {addContextOpen ? (
            <div className="lunac-add-ctx-menu" role="menu" aria-label="添加上下文">
              <div className="lunac-add-ctx-menu__title">添加上下文</div>
              <button
                type="button"
                role="menuitem"
                className="lunac-add-ctx-menu__item"
                onClick={() => {
                  setAddContextOpen(false);
                  onAddAttachment?.();
                }}
              >
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                  <path d="M21.44 11.05l-9.19 9.19a6 6 0 0 1-8.49-8.49l9.19-9.19a4 4 0 0 1 5.66 5.66l-9.2 9.19a2 2 0 0 1-2.83-2.83l8.49-8.48" />
                </svg>
                <span>文件</span>
              </button>
              {onAddProject ? (
                <button
                  type="button"
                  role="menuitem"
                  className="lunac-add-ctx-menu__item"
                  onClick={() => {
                    setAddContextOpen(false);
                    onAddProject();
                  }}
                >
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <path d="M3 6h7l2 2h9v11H3z" />
                  </svg>
                  <span>文件夹</span>
                </button>
              ) : null}
              <button
                type="button"
                role="menuitem"
                className="lunac-add-ctx-menu__item"
                onClick={async () => {
                  setAddContextOpen(false);
                  try {
                    const list = (await window.lunac?.downloads?.list?.()) ?? [];
                    const latest = list.find((item) => item.savePath) ?? list[0];
                    if (latest?.savePath && onAttachFiles) {
                      onAttachFiles([latest.savePath]);
                    } else if (latest) {
                      onChange(`${value ? `${value}\n` : ""}[最近下载] ${latest.filename}\n`);
                    }
                  } catch {
                    // Ignore when downloads API is unavailable.
                  }
                }}
              >
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                  <path d="M12 3v12" />
                  <path d="M7 10l5 5l5-5" />
                  <path d="M5 20h14" />
                </svg>
                <span>最近下载</span>
              </button>
              <button
                type="button"
                role="menuitem"
                className="lunac-add-ctx-menu__item"
                onClick={async () => {
                  setAddContextOpen(false);
                  try {
                    const handshake = await window.lunac?.getDaemon?.();
                    if (handshake?.port) {
                      const res = await fetch(`http://127.0.0.1:${handshake.port}/api/screenshot/active-window`, {
                        headers: handshake.token ? { Authorization: `Bearer ${handshake.token}` } : undefined,
                      });
                      if (res.ok) {
                        const cap = (await res.json()) as { path?: string; title?: string };
                        if (cap?.path && onAttachFiles) {
                          onAttachFiles([cap.path]);
                          return;
                        }
                      }
                    }
                  } catch {
                    // Fallback to text prompt.
                  }
                  onChange(`${value ? `${value}\n` : ""}[请查看当前屏幕窗口并结合视觉模型分析]\n`);
                }}
              >
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                  <rect x="2" y="3" width="20" height="14" rx="2" />
                  <path d="M8 21h8M12 17v4" />
                </svg>
                <span>当前窗口</span>
              </button>
              <div className="lunac-add-ctx-menu__sep" />
              {onOpenKnowledge ? (
                <button
                  type="button"
                  role="menuitem"
                  className="lunac-add-ctx-menu__item"
                  onClick={() => {
                    setAddContextOpen(false);
                    onOpenKnowledge();
                  }}
                >
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <path d="M4 19.5A2.5 2.5 0 0 1 6.5 17H20" />
                    <path d="M6.5 2H20v20H6.5A2.5 2.5 0 0 1 4 19.5v-15A2.5 2.5 0 0 1 6.5 2z" />
                  </svg>
                  <span>知识空间</span>
                </button>
              ) : null}
              {onOpenMemory ? (
                <button
                  type="button"
                  role="menuitem"
                  className="lunac-add-ctx-menu__item"
                  onClick={() => {
                    setAddContextOpen(false);
                    onOpenMemory();
                  }}
                >
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <circle cx="12" cy="12" r="3" />
                    <path d="M12 3v3M12 18v3M3 12h3M18 12h3" />
                  </svg>
                  <span>长期记忆</span>
                </button>
              ) : null}
              {onOpenArena ? (
                <button
                  type="button"
                  role="menuitem"
                  className="lunac-add-ctx-menu__item"
                  onClick={() => {
                    setAddContextOpen(false);
                    onOpenArena();
                  }}
                >
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <rect x="3" y="4" width="7" height="16" rx="1.5" />
                    <rect x="14" y="4" width="7" height="16" rx="1.5" />
                  </svg>
                  <span>双模型对照</span>
                </button>
              ) : null}
            </div>
          ) : null}
        </div>

        <div className="lunac-input-card__menu-wrap">
          <button
            type="button"
            className="lunac-input-card__model lunac-ag-pill lunac-model-pill"
            aria-label={`模型 ${model?.name ?? "未选择"} · ${currentEffortLabel}`}
            title={`${model?.name ?? "模型"} · ${currentEffortLabel}`}
            aria-expanded={modelOpen}
            data-effort={thinkingEffort}
            onClick={() => {
              closeAll();
              setModelOpen((open) => !open);
            }}
          >
            <svg
              className="lunac-ag-pill__sparkle"
              width="14"
              height="14"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.8"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <rect x="7.5" y="7.5" width="9" height="9" rx="2" />
              <path d="M10 3v2.5M14 3v2.5M10 18.5V21M14 18.5V21M3 10h2.5M3 14h2.5M18.5 10H21M18.5 14H21" />
            </svg>
            <span className="lunac-ag-pill__primary lunac-ag-pill__primary--ellipsis">
              {model?.name ?? "模型"}
            </span>
            <span className="lunac-model-pill__sep" aria-hidden="true">{`·`}</span>
            <span className="lunac-model-pill__effort">{currentEffortLabel}</span>
            {ChevronGlyph}
          </button>
          {modelOpen ? (
            <V2ModalCard
              title="模型与思考力度"
              testId="composer-model-modal"
              hint="切换后下一回合生效；当前运行中会在本轮结束后生效。"
              onClose={() => setModelOpen(false)}
            >
              {models.length === 0 ? (
                <span className="lunac-input-card__menu-empty">暂无模型</span>
              ) : (
                models.map((item) => {
                  const active = item.id === activeModelId;
                  // Batch 2 / 独立思考力度：每一行只反映**这只模型自己**的档位；
                  // 只有当前激活模型才回落到全局 `thinkingEffort`，其余未覆盖的
                  // 模型保持「一个都不亮」，改 A 不会再让 B 跟着亮。
                  const rowEffort = modelRowEffort(item, active, thinkingEffort);
                  return (
                    <div
                      key={item.id}
                      className="lunac-v2-modal__row lunac-model-row"
                      data-active={active ? "true" : "false"}
                      data-testid="composer-model-row"
                    >
                      <button
                        type="button"
                        role="menuitemradio"
                        aria-checked={active}
                        className="lunac-v2-modal__item-main"
                        aria-label={`模型 ${item.name}`}
                        title={item.name}
                        onClick={() => onSelectModel?.(item.id)}
                      >
                        <span className="lunac-v2-modal__radio" />
                        <span className="lunac-model-row__text">
                          <span className="lunac-v2-modal__name">{item.name}</span>
                          <span className="lunac-model-row__sub">{modelRowSubtitle(item.id)}</span>
                        </span>
                      </button>
                      <span className="lunac-model-row__segments" role="group" aria-label="思考力度">
                        {THINKING_EFFORTS.map((row) => (
                          <button
                            key={row.id}
                            type="button"
                            className="lunac-model-row__segment"
                            aria-pressed={row.id === rowEffort}
                            aria-label={`思考力度 ${row.label}`}
                            onClick={() =>
                              onModelThinkingEffortChange
                                ? onModelThinkingEffortChange(item.id, row.id)
                                : onThinkingEffortChange?.(row.id)
                            }
                          >
                            {row.label}
                          </button>
                        ))}
                      </span>
                    </div>
                  );
                })
              )}
            </V2ModalCard>
          ) : null}
        </div>

        <span className="lunac-input-card__spacer" />

        {compactSide ? null : (
        <div className="lunac-input-card__menu-wrap lunac-input-card__menu-wrap--end">
          <button
            type="button"
            className="lunac-input-card__run-mode lunac-run-mode-pill"
            data-mode={runMode}
            aria-label={`审批方式 ${runModeLabel}`}
            title={`审批方式：${runModeLabel}`}
            aria-expanded={runModeOpen}
            onClick={() => {
              closeAll();
              setRunModeOpen(true);
            }}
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
              {runMode === "auto" ? (
                <path d="M13 2L4 14h7l-1 8 9-12h-7z" />
              ) : runMode === "manual" ? (
                <>
                  <rect x="5" y="11" width="14" height="10" rx="2" />
                  <path d="M8 11V7a4 4 0 0 1 8 0v4" />
                </>
              ) : (
                <>
                  <path d="M12 3l7 3v6c0 4.5-3 7.5-7 9-4-1.5-7-4.5-7-9V6l7-3z" />
                  <path d="M9 12l2 2 4-4" />
                </>
              )}
            </svg>
            <span className="lunac-input-card__run-mode-label">{runModeLabel}</span>
          </button>
          {runModeOpen ? (
            <V2ModalCard
              title="审批方式"
              testId="composer-run-mode-modal"
              hint="切换后下一回合生效；当前运行中会在本轮结束后生效。"
              onClose={() => setRunModeOpen(false)}
            >
              {RUN_MODES.map((mode) => (
                <button
                  key={mode.id}
                  type="button"
                  role="menuitem"
                  className="lunac-v2-modal__row lunac-v2-modal__item--stacked"
                  data-active={mode.id === runMode ? "true" : "false"}
                  aria-label={mode.label}
                  onClick={() => {
                    onRunModeChange?.(mode.id);
                    setRunModeOpen(false);
                  }}
                >
                  <span className="lunac-v2-modal__radio" />
                  <span className="lunac-v2-modal__name">{mode.label}</span>
                  <span className="lunac-v2-modal__desc">{RUN_MODE_DESCRIPTIONS[mode.id]}</span>
                </button>
              ))}
            </V2ModalCard>
          ) : null}
        </div>
        )}

        {trailingSlot}

        {compactSide ? null : (
          <WalkieTalkieButton
            iconOnly
            disabled={running}
            onTranscript={(text) => {
              const next = value ? `${value} ${text}` : text;
              onChange(next);
            }}
          />
        )}

        {running ? (
          <>
            {canSend ? sendButton : null}
            <button
              type="button"
              className="lunac-input-card__stop lunac-icon-submit"
              aria-label="停止"
              title="停止"
              onClick={onStop}
            >
              <svg width="13" height="13" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
                <rect x="5" y="5" width="14" height="14" rx="2.5" />
              </svg>
            </button>
          </>
        ) : (
          sendButton
        )}
      </div>
      {imagePreview ? (
        <ComposerImageLightbox
          src={imagePreview.src}
          label={imagePreview.label}
          title={imagePreview.title}
          onClose={() => setImagePreview(null)}
        />
      ) : null}
    </section>
  );
}
