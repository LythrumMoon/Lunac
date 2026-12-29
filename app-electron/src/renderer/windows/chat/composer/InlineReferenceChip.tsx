/**
 * 正文内联引用胶囊与其悬浮弹层。
 */

import { useEffect, useRef, useState, type CSSProperties } from "react";
import { anchorRectOf, fixedPopoverStyle } from "../inlineRefAnchor";
import { quoteChipLabel } from "./outgoing";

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
