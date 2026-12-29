/**
 * Static tables and storage keys used by the file picker.
 */

import type {
  FilePickerQuickPath,
  FilePickerSortField,
  FilePickerViewMode,
} from "./types";

export const IMAGE_EXT = ["png", "jpg", "jpeg", "bmp", "webp", "gif", "ico"];
export const AUDIO_EXT = ["mp3", "wav", "flac", "m4a", "ogg"];
export const VIDEO_EXT = ["mp4", "mkv", "webm", "mov", "avi"];
export const CODE_EXT = ["ts", "tsx", "js", "jsx", "rust", "rs", "md", "json", "txt", "css"];
export const TEXT_PREVIEW_LIMIT = 1600;

export interface FileTypeFilter {
  key: string;
  label: string;
  exts: string[] | null;
}

export const FILE_TYPES: FileTypeFilter[] = [
  { key: "all", label: "所有文件 (*.*)", exts: null },
  { key: "image", label: "图片 (*.png;*.jpg;*.bmp;*.webp)", exts: IMAGE_EXT },
  { key: "code", label: "代码与文本 (*.ts;*.tsx;*.rs;*.md;*.json;*.txt)", exts: CODE_EXT },
  { key: "media", label: "音视频 (*.mp3;*.wav;*.flac;*.mp4)", exts: [...AUDIO_EXT, ...VIDEO_EXT] },
];

export const QUICK_LOCATIONS: FilePickerQuickPath[] = [
  { label: "桌面", path: "~/Desktop" },
  { label: "下载", path: "~/Downloads" },
  { label: "文档", path: "~/Documents" },
  { label: "图片", path: "~/Pictures" },
  { label: "音乐", path: "~/Music" },
  { label: "视频", path: "~/Videos" },
  { label: "OneDrive", path: "~/OneDrive" },
];

export const FALLBACK_DRIVES: FilePickerQuickPath[] = [
  { label: "C:\\", path: "C:/" },
  { label: "D:\\", path: "D:/" },
  { label: "E:\\", path: "E:/" },
];

export const STORAGE_VIEW_MODE = "lunac.filePicker.viewMode";
export const STORAGE_SORT = "lunac.filePicker.sort";
export const STORAGE_PATH_HISTORY = "lunac.filePicker.pathHistory";
export const PATH_HISTORY_LIMIT = 30;
export const PATH_CANDIDATE_LIMIT = 12;
/** Type-ahead buffer lifetime: a longer pause starts a fresh prefix. */
export const TYPE_AHEAD_WINDOW_MS = 800;

export const VIEW_MODES: { key: FilePickerViewMode; label: string }[] = [
  { key: "details", label: "详细信息" },
  { key: "list", label: "紧凑列表" },
  { key: "grid", label: "图标网格" },
];

export const SORT_FIELDS: { key: FilePickerSortField; label: string }[] = [
  { key: "name", label: "名称" },
  { key: "mtime", label: "修改时间" },
  { key: "size", label: "大小" },
  { key: "type", label: "类型" },
];

export const DETAIL_COLUMNS: { field: FilePickerSortField; label: string }[] = [
  { field: "name", label: "名称" },
  { field: "type", label: "类型" },
  { field: "size", label: "大小" },
  { field: "mtime", label: "修改时间" },
];
