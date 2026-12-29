import { useEffect, useState } from "react";
import { attachmentCategory, type AttachmentCategory } from "../ChatInputCard";
import { type ChatTurnAttachment } from "./chatStreamTypes";

/** Prefix a legacy turn used to prepend when it carried attachments. */
export const LEGACY_ATTACHMENT_HEADER = "[附件]";

/** Image extensions used when a legacy attachment block carries no flag. */
const ATTACHMENT_IMAGE_EXTENSIONS: ReadonlySet<string> = new Set([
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
  ".heic",
  ".avif",
]);

export function attachmentFileName(path: string): string {
  const parts = path.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

/** True when the path (or a data URL) looks like an image. */
export function isImageAttachmentPath(path: string): boolean {
  const value = path.trim().toLowerCase();
  if (!value) {
    return false;
  }
  if (value.startsWith("data:image/") || value.startsWith("blob:")) {
    return true;
  }
  const query = value.search(/[?#]/);
  const clean = query >= 0 ? value.slice(0, query) : value;
  const dot = clean.lastIndexOf(".");
  return dot >= 0 && ATTACHMENT_IMAGE_EXTENSIONS.has(clean.slice(dot));
}

/** Readable thumbnail source for a persisted attachment (path or data URL). */
function attachmentPreviewSource(attachment: ChatTurnAttachment): string {
  if (attachment.previewUrl && attachment.previewUrl.trim()) {
    return attachment.previewUrl;
  }
  if (/^(data|blob|https?|file):/i.test(attachment.path)) {
    return attachment.path;
  }
  return `file:///${encodeURI(attachment.path.replace(/\\/g, "/")).replace(/#/g, "%23")}`;
}

/**
 * Lazily read a zero-copy local image through the preload bridge so a
 * persisted attachment (`D:\Pictures\IMG_0044.JPG`, no data URL) shows its REAL
 * 42x42 thumbnail instead of a broken `file://` image. Returns `null` when the
 * file cannot be read; the caller keeps the path-derived fallback source.
 */
export async function readLocalImagePreview(path: string): Promise<string | null> {
  const target = path.trim();
  if (!target || /^(data|blob|https?):/i.test(target)) {
    return null;
  }
  const bridge =
    typeof window === "undefined"
      ? undefined
      : (
          window as unknown as {
            lunac?: { readFilePreview?: (path: string) => Promise<unknown> | unknown };
          }
        ).lunac?.readFilePreview;
  if (typeof bridge !== "function") {
    return null;
  }
  try {
    const result = await bridge(target);
    // Batch 1: the bridge resolves `{ kind, content, size }`. Accepting only
    // bare strings left every persisted local image blank.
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
 * Real thumbnail for an attachment: the in-memory data URL first, otherwise a
 * lazy bridge read of the local file, and only then the `file://` fallback.
 */
export function useAttachmentThumbnail(attachment: ChatTurnAttachment): string {
  const immediate = attachmentPreviewSource(attachment);
  const needsBridge = !attachment.previewUrl || !attachment.previewUrl.trim();
  const [loaded, setLoaded] = useState<string | null>(null);
  useEffect(() => {
    if (!needsBridge) {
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
  }, [needsBridge, attachment.path]);
  return loaded ?? immediate;
}

/**
 * Strip a legacy `[附件]\n- ...\n\n` prefix from a stored question and recover
 * the attachments it described, so raw `[附件]` text never reaches the bubble.
 */
export function splitLegacyAttachmentPrefix(question: string): {
  text: string;
  attachments: ChatTurnAttachment[];
} {
  const source = question ?? "";
  const trimmedStart = source.replace(/^\s+/, "");
  if (!trimmedStart.startsWith(LEGACY_ATTACHMENT_HEADER)) {
    return { text: source, attachments: [] };
  }
  const afterHeader = trimmedStart.slice(LEGACY_ATTACHMENT_HEADER.length);
  // Single-line legacy shape: `[附件] - IMG_0044.JPG D:\Pictures\IMG_0044.JPG question`
  // (older persisted sessions wrote the whole block on one line, usually with
  // spaces instead of newlines). Header-dash tokens are attachment entries and
  // the first token that does not look like a file path starts the question.
  if (!/^\s*(\r?\n|$)/.test(afterHeader) && /^\s*-/.test(afterHeader)) {
    const tokens = afterHeader.split(/\s+/).filter(Boolean);
    const entries: string[] = [];
    let cursor = 0;
    for (; cursor < tokens.length; cursor += 1) {
      const token = tokens[cursor];
      if (token.startsWith("-")) {
        const entry = token.replace(/^-\s*/, "");
        if (entry) {
          entries.push(entry);
        }
        continue;
      }
      if (isAttachmentEntryToken(token)) {
        entries.push(token);
        continue;
      }
      break;
    }
    if (entries.length > 0) {
      return {
        text: tokens.slice(cursor).join(" ").trim(),
        attachments: legacyAttachmentsFromEntries(entries),
      };
    }
  }
  const lines = trimmedStart.split(/\r?\n/);
  // Line 0 is the header; every following `- ` line is an attachment entry.
  const entries: string[] = [];
  let cursor = 1;
  for (; cursor < lines.length; cursor += 1) {
    const line = lines[cursor].trim();
    if (!line) {
      cursor += 1;
      break;
    }
    if (!line.startsWith("-")) {
      break;
    }
    entries.push(line.replace(/^-\s*/, "").trim());
  }
  if (entries.length === 0) {
    return { text: source, attachments: [] };
  }
  return {
    text: lines.slice(cursor).join("\n").trim(),
    attachments: legacyAttachmentsFromEntries(entries),
  };
}

/** True for a token that reads like an attachment path or `name (path)` pair. */
function isAttachmentEntryToken(token: string): boolean {
  if (!token || token.startsWith("[") || token.includes("，") || token.includes("。")) {
    return false;
  }
  if (/^[A-Za-z]:[\\/]/.test(token) || token.startsWith("\\\\") || token.startsWith("/")) {
    return true;
  }
  if (/^\.{0,2}[\\/]/.test(token)) {
    return true;
  }
  return /\.[A-Za-z0-9]{1,6}[)"']?$/.test(token);
}

/** `name (absolute path)` is the shape `withAttachmentContext` writes. */
function legacyAttachmentsFromEntries(entries: readonly string[]): ChatTurnAttachment[] {
  return entries.map((entry, index) => {
    const match = /^(.*?)\s+\((.+)\)$/.exec(entry);
    const name = (match ? match[1] : entry).trim();
    const path = (match ? match[2] : entry).trim();
    return {
      id: `legacy-att-${index}`,
      path: path || name,
      name: attachmentFileName(name) || name,
      isImage: isImageAttachmentPath(path || name),
    };
  });
}

/** Turn attachments win; recovered legacy entries only fill the gap. */
export function mergeTurnAttachments(
  attachments: readonly ChatTurnAttachment[] | undefined,
  fallback: readonly ChatTurnAttachment[] = [],
): ChatTurnAttachment[] {
  const source = attachments && attachments.length > 0 ? attachments : fallback;
  const seen = new Set<string>();
  const merged: ChatTurnAttachment[] = [];
  for (const attachment of source) {
    const key = `${attachment.path}|${attachment.name}`.toLowerCase();
    if (seen.has(key)) {
      continue;
    }
    seen.add(key);
    merged.push({
      ...attachment,
      name: attachment.name || attachmentFileName(attachment.path),
      isImage: attachment.isImage ?? isImageAttachmentPath(attachment.previewUrl || attachment.path),
    });
  }
  return merged;
}

/** Compact file-type glyph for a non-image attachment bubble. */
function AttachmentFileGlyph({ name }: { name: string }) {
  const dot = name.lastIndexOf(".");
  const extension = dot >= 0 ? name.slice(dot + 1).toUpperCase().slice(0, 4) : "";
  return (
    <svg
      width="20"
      height="20"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.6"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z" />
      <path d="M14 3v5h5" />
      {extension ? (
        <text
          x="12"
          y="17.5"
          textAnchor="middle"
          fontSize="5.6"
          fontWeight="700"
          fill="currentColor"
          stroke="none"
        >
          {extension}
        </text>
      ) : (
        <>
          <path d="M8.5 14h7" />
          <path d="M8.5 17h4.5" />
        </>
      )}
    </svg>
  );
}

/** One `42x42` image thumbnail with its lazily loaded local-file preview. */
function AttachmentThumb({
  attachment,
  onOpen,
}: {
  attachment: ChatTurnAttachment;
  onOpen?: (attachment: ChatTurnAttachment) => void;
}) {
  const source = useAttachmentThumbnail(attachment);
  return (
    <button
      type="button"
      className="lunac-turn__att-thumb"
      data-testid="turn-attachment-thumb"
      aria-label={`预览图片 ${attachment.name}`}
      title={attachment.path || attachment.name}
      onClick={() => onOpen?.(attachment)}
    >
      <img src={source} alt={attachment.name} width={42} height={42} />
    </button>
  );
}

export interface TurnAttachmentsProps {
  attachments: readonly ChatTurnAttachment[];
  onOpenImage?: (attachment: ChatTurnAttachment) => void;
  onOpenFile?: (path: string) => void;
}

/** Batch 5：对话流附件按类别分组（复用了输入卡的分类函数）。 */
function streamAttachmentCategory(attachment: ChatTurnAttachment): AttachmentCategory {
  return attachmentCategory({
    path: attachment.path,
    name: attachment.name,
    mime: attachment.isImage ? "image/*" : undefined,
  });
}

function groupTurnAttachments(
  attachments: readonly ChatTurnAttachment[],
): Array<{ category: AttachmentCategory; items: ChatTurnAttachment[] }> {
  const order: AttachmentCategory[] = [];
  const buckets = new Map<AttachmentCategory, ChatTurnAttachment[]>();
  for (const attachment of attachments) {
    const category = streamAttachmentCategory(attachment);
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

/** Batch 5：对话流里的单张附件卡片（图片缩略图 / 文件气泡）。 */
function TurnAttachmentCard({
  attachment,
  onOpenImage,
  onOpenFile,
}: {
  attachment: ChatTurnAttachment;
  onOpenImage?: (attachment: ChatTurnAttachment) => void;
  onOpenFile?: (path: string) => void;
}) {
  if (attachment.isImage) {
    return <AttachmentThumb attachment={attachment} onOpen={onOpenImage} />;
  }
  return (
    <button
      type="button"
      className="lunac-turn__att-file"
      data-testid="turn-attachment-file"
      aria-label={`打开文件 ${attachment.name}`}
      title={attachment.path || attachment.name}
      onClick={() => onOpenFile?.(attachment.path)}
    >
      <span className="lunac-turn__att-file-icon" aria-hidden="true">
        <AttachmentFileGlyph name={attachment.name} />
      </span>
      <span className="lunac-turn__att-file-name">{attachment.name}</span>
    </button>
  );
}

/**
 * Batch 5：对话流里的同类型叠卡 + 正上方悬浮展开窗，与输入卡同款样式。
 * 悬浮 / 聚焦时列出该组全部附件，逐项可点开。
 */
function TurnAttachmentStack({
  items,
  onOpenImage,
  onOpenFile,
}: {
  items: readonly ChatTurnAttachment[];
  onOpenImage?: (attachment: ChatTurnAttachment) => void;
  onOpenFile?: (path: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const count = items.length;
  const preview = items.slice(0, 3);
  return (
    <span
      className="lunac-attachment-stack"
      data-testid="attachment-stack"
      data-count={count}
      data-variant="stream"
      onMouseEnter={() => setOpen(true)}
      onMouseLeave={() => setOpen(false)}
      onFocus={() => setOpen(true)}
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
          setOpen(false);
        }
      }}
    >
      <button
        type="button"
        className="lunac-attachment-stack__trigger"
        data-testid="attachment-stack-trigger"
        aria-label={`展开 ${count} 个同类附件`}
        aria-expanded={open}
        onClick={() => setOpen((value) => !value)}
      >
        {preview.map((attachment, index) => (
          <span
            key={attachment.id ?? `${attachment.path}:${index}`}
            className="lunac-attachment-stack__layer"
            data-index={index}
            aria-hidden="true"
          >
            {attachment.isImage ? (
              <AttachmentStackThumb attachment={attachment} />
            ) : (
              <span className="lunac-attachment-stack__fileicon">
                <AttachmentFileGlyph name={attachment.name} />
              </span>
            )}
          </span>
        ))}
        <span className="lunac-attachment-stack__badge" data-testid="attachment-stack-badge">
          ×{count}
        </span>
      </button>
      {open ? (
        <span
          className="lunac-attachment-stack__popover"
          data-testid="attachment-stack-popover"
        >
          {items.map((attachment, index) => (
            <TurnAttachmentCard
              key={attachment.id ?? `${attachment.path}:${index}`}
              attachment={attachment}
              onOpenImage={onOpenImage}
              onOpenFile={onOpenFile}
            />
          ))}
        </span>
      ) : null}
    </span>
  );
}

/** 叠卡表层图片：走与对话流缩略图相同的按需读取。 */
function AttachmentStackThumb({ attachment }: { attachment: ChatTurnAttachment }) {
  const source = useAttachmentThumbnail(attachment);
  return (
    <img
      className="lunac-attachment-stack__img"
      src={source}
      alt=""
      width={42}
      height={42}
      aria-hidden="true"
    />
  );
}

/**
 * Attachment strip ABOVE the question bubble: image thumbnails open the in-chat
 * lightbox, file bubbles open the file as a preview workspace tab.
 * Batch 5：同类型多附件合并成叠卡，悬浮弹出展开窗查看全部。
 */
export function TurnAttachments({ attachments, onOpenImage, onOpenFile }: TurnAttachmentsProps) {
  if (attachments.length === 0) {
    return null;
  }
  const groups = groupTurnAttachments(attachments);
  return (
    <div className="lunac-turn__attachments" data-testid="turn-attachments" aria-label="附件">
      {groups.map((group) => {
        if (group.items.length === 1) {
          const attachment = group.items[0];
          return (
            <TurnAttachmentCard
              key={`${group.category}:${attachment.id ?? attachment.path}`}
              attachment={attachment}
              onOpenImage={onOpenImage}
              onOpenFile={onOpenFile}
            />
          );
        }
        return (
          <TurnAttachmentStack
            key={group.category}
            items={group.items}
            onOpenImage={onOpenImage}
            onOpenFile={onOpenFile}
          />
        );
      })}
    </div>
  );
}

export interface ChatImageLightboxProps {
  attachment: ChatTurnAttachment;
  onClose: () => void;
}

/** Floating image preview INSIDE the chat area; Esc or `×` closes it. */
export function ChatImageLightbox({ attachment, onClose }: ChatImageLightboxProps) {
  const source = useAttachmentThumbnail(attachment);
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
      data-testid="chat-lightbox"
      role="dialog"
      aria-modal="false"
      aria-label={`图片预览 ${attachment.name}`}
      onClick={onClose}
    >
      <div className="lunac-chat-lightbox__panel" onClick={(event) => event.stopPropagation()}>
        <header className="lunac-chat-lightbox__head">
          <span className="lunac-chat-lightbox__name" title={attachment.path}>
            {attachment.name}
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
          <img src={source} alt={attachment.name} />
        </div>
        <div className="lunac-chat-lightbox__path" title={attachment.path}>
          {attachment.path}
        </div>
      </div>
    </div>
  );
}
