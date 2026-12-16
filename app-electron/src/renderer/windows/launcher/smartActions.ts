/**
 * Smart attachment actions for the launcher (Bug 4 / Bug 8).
 *
 * When files are staged in the paste drawer the launcher prepends context-aware
 * rows above the search results: OCR for images, format conversion for media
 * and documents, and "ask the AI with these attachments" for everything. The
 * AI row never sends on its own: the host only pre-fills the composer.
 */

import type { LauncherResult } from "./ResultList";

/** How an attached file is handled. */
export type AttachmentKind = "image" | "media" | "doc" | "other";

const IMAGE_EXTENSIONS: ReadonlySet<string> = new Set([
  "png",
  "jpg",
  "jpeg",
  "jpe",
  "jfif",
  "gif",
  "webp",
  "bmp",
  "dib",
  "avif",
  "ico",
  "tif",
  "tiff",
  "heic",
  "svg",
]);

const MEDIA_EXTENSIONS: ReadonlySet<string> = new Set([
  "mp3",
  "wav",
  "flac",
  "aac",
  "m4a",
  "ogg",
  "opus",
  "wma",
  "mp4",
  "mkv",
  "avi",
  "mov",
  "webm",
  "flv",
  "wmv",
  "m4v",
  "ts",
]);

const DOC_EXTENSIONS: ReadonlySet<string> = new Set([
  "pdf",
  "doc",
  "docx",
  "xls",
  "xlsx",
  "ppt",
  "pptx",
  "txt",
  "md",
  "rtf",
  "csv",
  "json",
  "epub",
  "odt",
  "ods",
]);

const VIDEO_EXTENSIONS: ReadonlySet<string> = new Set([
  "mp4",
  "mkv",
  "avi",
  "mov",
  "webm",
  "flv",
  "wmv",
  "m4v",
  "ts",
]);

/** Lowercased extension without the dot (`""` when there is none). */
export function extensionOf(path: string): string {
  const flat = path.trim().replace(/\\/g, "/");
  const slash = flat.lastIndexOf("/");
  const name = slash >= 0 ? flat.slice(slash + 1) : flat;
  const dot = name.lastIndexOf(".");
  if (dot <= 0 || dot === name.length - 1) {
    return "";
  }
  return name.slice(dot + 1).toLowerCase();
}

export function classifyAttachmentPath(path: string): AttachmentKind {
  const ext = extensionOf(path);
  if (IMAGE_EXTENSIONS.has(ext)) {
    return "image";
  }
  if (MEDIA_EXTENSIONS.has(ext)) {
    return "media";
  }
  if (DOC_EXTENSIONS.has(ext)) {
    return "doc";
  }
  return "other";
}

/** `true` when any attached file is an image (OCR is available). */
export function hasImageAttachment(files: readonly string[]): boolean {
  return files.some((file) => classifyAttachmentPath(file) === "image");
}

/** `true` when any attached file is audio, video or a document. */
export function hasConvertibleAttachment(files: readonly string[]): boolean {
  return files.some((file) => {
    const kind = classifyAttachmentPath(file);
    return kind === "media" || kind === "doc";
  });
}

/** Video attachments rename the convert action to `转换视频`. */
export function hasVideoAttachment(files: readonly string[]): boolean {
  return files.some((file) => VIDEO_EXTENSIONS.has(extensionOf(file)));
}

export interface SmartActionSources {
  /** The typed launcher query, pre-filled into the AI composer verbatim. */
  query?: string;
}

/**
 * Build the smart action rows prepended to the launcher results. The AI row is
 * present for a typed query even without attachments (「用 AI 助手回答…」), the
 * OCR and convert rows only appear when an attachment of that class is staged.
 */
export function buildSmartActions(
  files: readonly string[],
  { query = "" }: SmartActionSources = {},
): LauncherResult[] {
  const typed = query.trim();
  if (files.length === 0) {
    // 纯输入文字也给出「以此文本问 AI」：只预填输入框，绝不自动发送。
    if (!typed) {
      return [];
    }
    return [
      {
        id: "smart:ask-ai",
        kind: "plugin",
        title: `用 AI 助手回答「${typed}」`,
        subtitle: "只预填输入框，不会自动发送",
        keywords: ["ai", "提问", "chat", "助手", typed],
        score: 380,
      },
    ];
  }
  const rows: LauncherResult[] = [];
  const imageCount = files.filter((file) => classifyAttachmentPath(file) === "image").length;
  if (imageCount > 0) {
    rows.push({
      id: "smart:ocr",
      kind: "action",
      title: "OCR 识别图片",
      subtitle:
        imageCount > 1 ? `识别 ${imageCount} 张图片中的文字` : "识别附件图片中的文字",
      keywords: ["ocr", "识别", "图片", "文字"],
      score: 400,
    });
  }
  if (hasConvertibleAttachment(files)) {
    const video = hasVideoAttachment(files);
    rows.push({
      id: "smart:convert",
      kind: "action",
      title: video ? "转换视频" : "转换格式",
      subtitle: video ? "把附件视频转换为其他容器格式" : "把附件转换为其他格式",
      keywords: ["convert", "转换", "格式", "视频"],
      score: 390,
    });
  }
  rows.push({
    id: "smart:ask-ai",
    kind: "plugin",
    title: "用附件提问 AI",
    subtitle: typed
      ? `同时带上问题：${typed}`
      : `${files.length} 个附件 · 只预填内容，不会自动发送`,
    keywords: ["ai", "附件", "提问", "chat"],
    score: 380,
  });
  return rows;
}

/** `true` for the smart rows built above (kept stable for host routing). */
export function isSmartActionResult(id: string): boolean {
  return id === "smart:ocr" || id === "smart:convert" || id === "smart:ask-ai";
}
