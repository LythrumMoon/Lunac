/**
 * 正文内联批注胶囊：预览框选批注队列以一枚胶囊混排在正文最前面，
 * 点击展开批注弹层（跳转 + 单条删除），右侧小 `×` 一次清空队列。
 */

import { useEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { anchorRectOf, fixedPopoverStyle } from "../inlineRefAnchor";
import type { PreviewComment } from "../../preview/commentQueue";

export interface InlineCommentsChipProps {
  comments: readonly PreviewComment[];
  onJump: (id: string) => void;
  onRemove: (id: string) => void;
  onClear: () => void;
  /** 来源标签：图片看文件名，网页看域名。 */
  sourceLabel: (comment: PreviewComment) => string;
  /** 批注局部图缩略图（由输入卡注入，复用既有零拷贝预览通道）。 */
  renderThumb: (comment: PreviewComment) => ReactNode;
}

export function InlineCommentsChip({
  comments,
  onJump,
  onRemove,
  onClear,
  sourceLabel,
  renderThumb,
}: InlineCommentsChipProps) {
  const [open, setOpen] = useState(false);
  const anchorRef = useRef<HTMLSpanElement | null>(null);
  const [panelStyle, setPanelStyle] = useState<CSSProperties | null>(null);

  useEffect(() => {
    if (!open) {
      setPanelStyle(null);
      return;
    }
    const measure = () => {
      setPanelStyle(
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

  useEffect(() => {
    if (comments.length === 0 && open) {
      setOpen(false);
    }
  }, [comments.length, open]);

  if (comments.length === 0) {
    return null;
  }

  return (
    <span
      className="lunac-inline-comments"
      ref={anchorRef}
      data-inline-comments="true"
      data-comment-count={comments.length}
      data-testid="composer-comments"
      contentEditable={false}
      suppressContentEditableWarning
    >
      <button
        type="button"
        className="lunac-inline-comments__capsule"
        data-testid="composer-comments-toggle"
        aria-expanded={open}
        onClick={() => setOpen((value) => !value)}
      >
        <svg
          className="lunac-inline-comments__icon"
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
          <path d="M4 5h16v10H9l-5 4z" />
        </svg>
        <span className="lunac-inline-comments__text">{`${comments.length} Comments`}</span>
      </button>
      <button
        type="button"
        className="lunac-inline-comments__close"
        data-testid="composer-comments-clear"
        aria-label="清空批注"
        onClick={onClear}
      >
        ×
      </button>
      {open ? (
        <span
          className="lunac-inline-comments__panel"
          role="dialog"
          aria-label="待发送批注"
          data-testid="composer-comments-panel"
          style={panelStyle ?? undefined}
        >
          {comments.map((comment, index) => (
            <span
              key={comment.id}
              className="lunac-inline-comments__row"
              data-testid={`composer-comment-${index + 1}`}
            >
              <button
                type="button"
                className="lunac-inline-comments__jump"
                data-testid={`composer-comment-jump-${index + 1}`}
                aria-label={`跳转到批注 ${index + 1}`}
                onClick={() => {
                  onJump(comment.id);
                  setOpen(false);
                }}
              >
                {renderThumb(comment)}
                <span className="lunac-inline-comments__meta">
                  <span className="lunac-inline-comments__source" title={comment.sourcePathOrUrl}>
                    {`${index + 1}. ${sourceLabel(comment)}`}
                  </span>
                  <span className="lunac-inline-comments__body">
                    {comment.text || "（无正文）"}
                  </span>
                </span>
              </button>
              <button
                type="button"
                className="lunac-inline-comments__remove"
                data-testid={`composer-comment-remove-${index + 1}`}
                aria-label={`删除批注 ${index + 1}`}
                onClick={() => onRemove(comment.id)}
              >
                删除
              </button>
            </span>
          ))}
        </span>
      ) : null}
    </span>
  );
}
