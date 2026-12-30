/**
 * 内联编辑器底层工具：正文 DOM ↔ value 序列化、光标坐标与光标处插入。
 */

import { inlineTokensToPlainText, inlineCommandToken, inlineReferenceToken } from "./types";

const INLINE_REF_ATTR = "data-inline-ref";
const INLINE_REF_EXCERPT_ATTR = "data-ref-excerpt";
const INLINE_CMD_ATTR = "data-inline-cmd";
const INLINE_CMD_NAME_ATTR = "data-cmd-name";
const INLINE_COMMENTS_ATTR = "data-inline-comments";

interface InlineEditorSpan {
  node: Node;
  /** 该片段在序列化字符串里的起止偏移。 */
  start: number;
  end: number;
  /** 序列化后的文本：文本节点是原文，芯片是整枚令牌，`<br>` 是换行。 */
  text: string;
}

/** 一枚内联芯片是否是写进 `value` 的令牌芯片（引用 / 指令）。 */
function inlineTokenChipText(element: HTMLElement): string | null {
  if (element.hasAttribute(INLINE_REF_ATTR)) {
    const excerpt = element.getAttribute(INLINE_REF_EXCERPT_ATTR);
    return excerpt === null ? null : inlineReferenceToken(excerpt);
  }
  if (element.hasAttribute(INLINE_CMD_ATTR)) {
    const command = element.getAttribute(INLINE_CMD_NAME_ATTR);
    return command === null ? null : inlineCommandToken(command);
  }
  return null;
}

/**
 * 把正文编辑区按文档顺序拆成「文本 / 芯片 / 换行」片段，并同步算出每个片段
 * 在 `value` 里的偏移。浏览器拆开的多个文本节点自然首尾相接。
 *
 * 批注胶囊（`data-inline-comments`）只是界面上的附加芯片，不写进 `value`，
 * 因此整枚跳过、不占偏移。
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
      if (element.hasAttribute(INLINE_COMMENTS_ATTR)) {
        // 批注胶囊不进正文：不占字数、不进发送内容。
        continue;
      }
      const token = inlineTokenChipText(element);
      if (token !== null) {
        // 芯片整体不可拆分；它内部悬浮的编辑小窗不参与序列化。
        push(element, token);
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

/** 把正文编辑区的 DOM 还原成 `value`（芯片还原成 `[[ref]]…[[/ref]]` / `[[cmd]]…[[/cmd]]`）。 */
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
  if (host?.closest(`[${INLINE_REF_ATTR}], [${INLINE_CMD_ATTR}]`)) {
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
export function insertPlainTextAtCaret(root: HTMLElement, text: string): boolean {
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
  if (host?.closest(`[${INLINE_REF_ATTR}], [${INLINE_CMD_ATTR}]`)) {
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

/** 光标紧贴的最近一枚内联芯片（引用 / 指令 / 批注）。 */
function chipElementBehindCaret(root: HTMLElement): HTMLElement | null {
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
      prev && prev.nodeType === Node.ELEMENT_NODE && isInlineChipElement(prev as HTMLElement)
        ? (prev as HTMLElement)
        : null;
  } else if (container.nodeType === Node.ELEMENT_NODE && range.startOffset > 0) {
    const before = container.childNodes[range.startOffset - 1] ?? null;
    chip =
      before &&
      before.nodeType === Node.ELEMENT_NODE &&
      isInlineChipElement(before as HTMLElement)
        ? (before as HTMLElement)
        : null;
  }
  return chip;
}

function isInlineChipElement(element: HTMLElement): boolean {
  return (
    element.hasAttribute(INLINE_REF_ATTR) ||
    element.hasAttribute(INLINE_CMD_ATTR) ||
    element.hasAttribute(INLINE_COMMENTS_ATTR)
  );
}

/**
 * 光标紧贴一枚芯片右侧时返回它的令牌区间（`Backspace` 整枚删掉，
 * 而不是让浏览器吃掉半个不可编辑节点）。引用与指令芯片都还原成整枚令牌。
 */
export function chipSpanBehindCaret(root: HTMLElement): { start: number; end: number } | null {
  const chip = chipElementBehindCaret(root);
  if (!chip) {
    return null;
  }
  const span = inlineEditorSpans(root).find((item) => item.node === chip);
  return span ? { start: span.start, end: span.end } : null;
}

/** 光标右侧紧贴的芯片类型：引用 / 指令令牌区间，或批注胶囊。 */
export type InlineChipBehind =
  | { kind: "ref" | "cmd"; start: number; end: number }
  | { kind: "comments" };

/**
 * `Backspace` 判定：紧贴引用 / 指令芯片返回令牌区间；紧贴批注胶囊返回
 * `{ kind: "comments" }`（由调用方清空批注队列）。
 */
export function inlineChipBehindCaret(root: HTMLElement): InlineChipBehind | null {
  const chip = chipElementBehindCaret(root);
  if (!chip) {
    return null;
  }
  if (chip.hasAttribute(INLINE_COMMENTS_ATTR)) {
    return { kind: "comments" };
  }
  const span = inlineEditorSpans(root).find((item) => item.node === chip);
  if (!span) {
    return null;
  }
  return {
    kind: chip.hasAttribute(INLINE_CMD_ATTR) ? "cmd" : "ref",
    start: span.start,
    end: span.end,
  };
}

/** 选区克隆出来的片段里是否包含批注胶囊。 */
function fragmentHasCommentsChip(fragment: DocumentFragment): boolean {
  try {
    return fragment.querySelector(`[${INLINE_COMMENTS_ATTR}]`) !== null;
  } catch {
    return false;
  }
}

export interface EditorSelectionBundle<T> {
  /** 保留 `[[ref]]` / `[[cmd]]` 令牌的结构化正文。 */
  structuredValue: string;
  /** 给外部应用的干净纯文本（不含芯片 `×`）。 */
  plainText: string;
  /** 随选区一起复制的批注（包含批注胶囊或全选 / 空选时带整条队列）。 */
  copiedComments: T[];
}

/**
 * 从当前 `window.getSelection()` 选区提取可跨输入框迁移的载荷：
 * 结构化正文（保留令牌）+ 干净纯文本 + 随行批注列表。
 *
 * - 选区包含 `data-inline-comments` 胶囊 → 带上当前批注队列；
 * - 全选（覆盖正文全部内容）或空选（光标无选区）→ 带上整条批注队列；
 * - 选区落在编辑器外 → 退化成整段正文 + 全部批注。
 */
export function serializeEditorSelection<T>(
  root: HTMLElement,
  comments: readonly T[] = [],
): EditorSelectionBundle<T> {
  const whole = (): EditorSelectionBundle<T> => {
    const structuredValue = serializeInlineEditor(root);
    return {
      structuredValue,
      plainText: inlineTokensToPlainText(structuredValue),
      copiedComments: [...comments],
    };
  };
  const selection = window.getSelection();
  if (!selection || selection.rangeCount === 0) {
    return whole();
  }
  const range = selection.getRangeAt(0);
  if (range.commonAncestorContainer !== root && !root.contains(range.commonAncestorContainer)) {
    return whole();
  }
  if (range.collapsed) {
    return whole();
  }
  const beforeRange = document.createRange();
  beforeRange.selectNodeContents(root);
  beforeRange.setEnd(range.startContainer, range.startOffset);
  const afterRange = document.createRange();
  afterRange.selectNodeContents(root);
  afterRange.setStart(range.endContainer, range.endOffset);
  const beforeText = serializeInlineEditor(beforeRange.cloneContents());
  const afterText = serializeInlineEditor(afterRange.cloneContents());
  const coversAll = beforeText.length === 0 && afterText.length === 0;
  const fragment = range.cloneContents();
  const structuredValue = serializeInlineEditor(fragment);
  const copiedComments = coversAll || fragmentHasCommentsChip(fragment) ? [...comments] : [];
  return {
    structuredValue,
    plainText: inlineTokensToPlainText(structuredValue),
    copiedComments,
  };
}
