/**
 * 附件卡片、叠卡与图片灯箱：输入区附件条与对话流共用的呈现层。
 */

import { useEffect, useRef, useState } from "react";
import {
  ATTACHMENT_THUMB_SIZE,
  attachmentLabel,
  formatByteSize,
  isImageAttachment,
  useAttachmentPreviewSrc,
} from "./attachments";
import { CloseGlyph, fileTypeGlyph } from "./fileGlyphs";
import type { InputAttachment } from "./types";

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
