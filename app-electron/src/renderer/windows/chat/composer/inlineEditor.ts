/**
 * 内联编辑器底层工具：正文 DOM ↔ value 序列化、光标坐标与光标处插入。
 */

import { inlineReferenceToken } from "./types";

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
export function chipSpanBehindCaret(root: HTMLElement): { start: number; end: number } | null {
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
