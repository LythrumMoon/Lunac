/**
 * 输入卡片共享类型与正文内联引用（`[[ref]]`）令牌纯函数。
 */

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

/** Token wrapper for an inline slash-command capsule, e.g. `[[cmd]]/help[[/cmd]]`. */
export const INLINE_COMMAND_OPEN = "[[cmd]]";
export const INLINE_COMMAND_CLOSE = "[[/cmd]]";
const INLINE_COMMAND_PATTERN = /\[\[cmd\]\]([\s\S]*?)\[\[\/cmd\]\]/g;
const INLINE_TOKEN_PATTERN = /\[\[(ref|cmd)\]\]([\s\S]*?)\[\[\/\1\]\]/g;

export function inlineReferenceToken(excerpt: string): string {
  const flat = excerpt.replace(/\s+/g, " ").trim().replace(/\[\[/g, "[ [");
  return `${INLINE_REFERENCE_OPEN}${flat}${INLINE_REFERENCE_CLOSE}`;
}

export function inlineCommandToken(command: string): string {
  const flat = command.replace(/\s+/g, " ").trim().replace(/\[\[/g, "[ [");
  return `${INLINE_COMMAND_OPEN}${flat}${INLINE_COMMAND_CLOSE}`;
}

export type InlineReferenceSegment =
  | { kind: "text"; text: string }
  | { kind: "ref"; excerpt: string };

export type InlineTokenSegment =
  | { kind: "text"; text: string }
  | { kind: "ref"; excerpt: string }
  | { kind: "cmd"; command: string };

/**
 * Split a message into plain text / inline reference / inline command segments,
 * in document order. Text between tokens is never lost.
 */
export function splitInlineTokens(text: string): InlineTokenSegment[] {
  const segments: InlineTokenSegment[] = [];
  const pattern = new RegExp(INLINE_TOKEN_PATTERN.source, "g");
  let cursor = 0;
  let match: RegExpExecArray | null = null;
  while ((match = pattern.exec(text)) !== null) {
    if (match.index > cursor) {
      segments.push({ kind: "text", text: text.slice(cursor, match.index) });
    }
    const body = match[2].trim();
    segments.push(
      match[1] === "cmd" ? { kind: "cmd", command: body } : { kind: "ref", excerpt: body },
    );
    cursor = match.index + match[0].length;
  }
  if (cursor < text.length) {
    segments.push({ kind: "text", text: text.slice(cursor) });
  }
  return segments;
}

/** Revert `[[cmd]]/help[[/cmd]]` tokens back to `/help`, leaving refs intact. */
export function expandInlineCommands(text: string): string {
  return text.replace(INLINE_COMMAND_PATTERN, (_token, command: string) => command.trim());
}

/** Clean plain text for external paste targets: tokens become their visible text. */
export function inlineTokensToPlainText(text: string): string {
  return expandInlineCommands(text).replace(
    INLINE_REFERENCE_PATTERN,
    (_token, excerpt: string) => excerpt.trim(),
  );
}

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

/** Every inline slash command in the value, in order. */
export function inlineCommandsOf(text: string): string[] {
  return splitInlineTokens(text)
    .filter((segment): segment is { kind: "cmd"; command: string } => segment.kind === "cmd")
    .map((segment) => segment.command);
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

/** Replace the nth inline command token with plain text (or another token). */
export function replaceInlineCommand(text: string, index: number, replacement: string): string {
  const pattern = new RegExp(INLINE_COMMAND_PATTERN.source, "g");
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

/** Drop the nth inline command token entirely. */
export function removeInlineCommand(text: string, index: number): string {
  return replaceInlineCommand(text, index, "");
}
