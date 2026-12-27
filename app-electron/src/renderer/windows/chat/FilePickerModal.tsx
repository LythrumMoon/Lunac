/**
 * Lunac-themed file/folder picker used by the chat input `+` button.
 *
 * The renderer never touches the filesystem directly: every directory listing
 * comes from the daemon (`/api/core/fs/list`), so the picker can browse the
 * workspace and common locations without Electron node integration.
 *
 * Layout mirrors Windows Explorer: folder tab bar on top (middle-click a folder
 * opens it in a new tab), one toolbar row with back/forward/refresh, the path
 * bar, an icon-only go button and a narrow search box, then a three column body
 * (quick-access sidebar, entry list, preview pane) and a footer status.
 *
 * Selection is pure Explorer style — no checkboxes: plain click single-selects,
 * Ctrl+Click toggles, Shift+Click extends a range and Ctrl+A selects the view.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { daemonPostJson, loadDaemonPickerEntries } from "../../api/daemonBridge";
import "../../styles/filePicker.css";

export interface FilePickerEntry {
  name: string;
  path: string;
  isDir: boolean;
  size?: number;
  modified?: number;
}

export interface FilePickerQuickPath {
  label: string;
  path: string;
}

export interface FilePickerListing {
  path: string;
  parent?: string | null;
  entries: FilePickerEntry[];
  quick?: FilePickerQuickPath[];
  drives?: FilePickerQuickPath[];
}

export interface FilePickerModalProps {
  open: boolean;
  title?: string;
  initialPath?: string;
  quickPaths?: readonly FilePickerQuickPath[];
  loadEntries: (path: string) => Promise<FilePickerListing>;
  onClose: () => void;
  onAttach: (entries: FilePickerEntry[]) => void;
  multiSelect?: boolean;
  allowFolders?: boolean;
  /** Adds a "choose current folder" action for project binding. */
  directoryMode?: boolean;
  /** Native folder/file dialog mode used after a system-permission failure. */
  pickMode?: "file" | "directory";
  /** Overrides the primary confirm label (e.g. "添加"). */
  primaryActionLabel?: string;
  /** Hides the extra "选择当前文件夹" action so the footer keeps two buttons. */
  hideChooseCurrentButton?: boolean;
}

const IMAGE_EXT = ["png", "jpg", "jpeg", "bmp", "webp", "gif", "ico"];
const AUDIO_EXT = ["mp3", "wav", "flac", "m4a", "ogg"];
const VIDEO_EXT = ["mp4", "mkv", "webm", "mov", "avi"];
const CODE_EXT = ["ts", "tsx", "js", "jsx", "rust", "rs", "md", "json", "txt", "css"];
const TEXT_PREVIEW_LIMIT = 1600;

interface FileTypeFilter {
  key: string;
  label: string;
  exts: string[] | null;
}

const FILE_TYPES: FileTypeFilter[] = [
  { key: "all", label: "所有文件 (*.*)", exts: null },
  { key: "image", label: "图片 (*.png;*.jpg;*.bmp;*.webp)", exts: IMAGE_EXT },
  { key: "code", label: "代码与文本 (*.ts;*.tsx;*.rs;*.md;*.json;*.txt)", exts: CODE_EXT },
  { key: "media", label: "音视频 (*.mp3;*.wav;*.flac;*.mp4)", exts: [...AUDIO_EXT, ...VIDEO_EXT] },
];

const QUICK_LOCATIONS: FilePickerQuickPath[] = [
  { label: "桌面", path: "~/Desktop" },
  { label: "下载", path: "~/Downloads" },
  { label: "文档", path: "~/Documents" },
  { label: "图片", path: "~/Pictures" },
  { label: "音乐", path: "~/Music" },
  { label: "视频", path: "~/Videos" },
  { label: "OneDrive", path: "~/OneDrive" },
];

const FALLBACK_DRIVES: FilePickerQuickPath[] = [
  { label: "C:\\", path: "C:/" },
  { label: "D:\\", path: "D:/" },
  { label: "E:\\", path: "E:/" },
];

export type FilePickerViewMode = "details" | "list" | "grid";
export type FilePickerSortField = "name" | "mtime" | "size" | "type";
export type FilePickerSortDir = "asc" | "desc";

export interface FilePickerSort {
  field: FilePickerSortField;
  dir: FilePickerSortDir;
}

export interface PathCandidate {
  path: string;
  label: string;
  kind: "history" | "quick" | "drive" | "child";
}

const STORAGE_VIEW_MODE = "lunac.filePicker.viewMode";
const STORAGE_SORT = "lunac.filePicker.sort";
const STORAGE_PATH_HISTORY = "lunac.filePicker.pathHistory";
const PATH_HISTORY_LIMIT = 30;
const PATH_CANDIDATE_LIMIT = 12;
/** Type-ahead buffer lifetime: a longer pause starts a fresh prefix. */
export const TYPE_AHEAD_WINDOW_MS = 800;

const VIEW_MODES: { key: FilePickerViewMode; label: string }[] = [
  { key: "details", label: "详细信息" },
  { key: "list", label: "紧凑列表" },
  { key: "grid", label: "图标网格" },
];

const SORT_FIELDS: { key: FilePickerSortField; label: string }[] = [
  { key: "name", label: "名称" },
  { key: "mtime", label: "修改时间" },
  { key: "size", label: "大小" },
  { key: "type", label: "类型" },
];

const DETAIL_COLUMNS: { field: FilePickerSortField; label: string }[] = [
  { field: "name", label: "名称" },
  { field: "type", label: "类型" },
  { field: "size", label: "大小" },
  { field: "mtime", label: "修改时间" },
];

function readStorage(key: string): string {
  try {
    return window.localStorage.getItem(key) ?? "";
  } catch {
    return "";
  }
}

function writeStorage(key: string, value: string): void {
  try {
    window.localStorage.setItem(key, value);
  } catch {
    // Storage may be unavailable (private mode / disabled) — keep defaults.
  }
}

function readViewMode(): FilePickerViewMode {
  const raw = readStorage(STORAGE_VIEW_MODE);
  return VIEW_MODES.some((item) => item.key === raw) ? (raw as FilePickerViewMode) : "details";
}

function readSort(): FilePickerSort {
  const raw = readStorage(STORAGE_SORT);
  if (raw) {
    try {
      const parsed = JSON.parse(raw) as Partial<FilePickerSort>;
      const field = SORT_FIELDS.find((item) => item.key === parsed.field)?.key ?? "name";
      return { field, dir: parsed.dir === "desc" ? "desc" : "asc" };
    } catch {
      // Corrupt value — fall back to the default ordering.
    }
  }
  return { field: "name", dir: "asc" };
}

/** Most recently visited paths, newest first, de-duplicated. */
export function readPathHistory(): string[] {
  const raw = readStorage(STORAGE_PATH_HISTORY);
  if (!raw) {
    return [];
  }
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) {
      return [];
    }
    return parsed
      .filter((item): item is string => typeof item === "string" && item.length > 0)
      .slice(0, PATH_HISTORY_LIMIT);
  } catch {
    return [];
  }
}

/** Prepends `next` while keeping the list de-duplicated and capped. */
export function rememberPath(history: string[], next: string): string[] {
  const value = normalizeDisplayPath(next);
  if (!value) {
    return history;
  }
  if (history[0] && history[0].toLowerCase() === value.toLowerCase()) {
    return history;
  }
  const rest = history.filter((item) => item.toLowerCase() !== value.toLowerCase());
  return [value, ...rest].slice(0, PATH_HISTORY_LIMIT);
}

/**
 * Explorer style type-ahead for a flat list of named items.
 *
 * 1. A single character selects the first item starting with it (case insensitive).
 * 2. A longer buffer prefers the first item starting with the *whole* buffer.
 * 3. When the whole buffer matches nothing and consists of one repeated letter
 *    (`jj`, `jjj`), it degrades to cycling the `j*` items from the current one
 *    (wrapping at the end) and normalises `nextBuffer` back to `j` so repeated
 *    presses keep cycling.
 */
export function matchTypeAhead(
  items: readonly { id: string; name: string }[],
  buffer: string,
  currentId: string | null,
): { matchId: string | null; nextBuffer: string } {
  const raw = String(buffer ?? "");
  const key = raw.toLowerCase();
  if (!key) {
    return { matchId: null, nextBuffer: raw };
  }
  const prefix = items.find((item) => item.name.toLowerCase().startsWith(key));
  if (prefix) {
    return { matchId: prefix.id, nextBuffer: raw };
  }
  const single = key[0];
  const repeated = key.length > 1 && key.split("").every((char) => char === single);
  if (repeated) {
    const group = items.filter((item) => item.name.toLowerCase().startsWith(single));
    if (group.length > 0) {
      const current = group.findIndex((item) => item.id === currentId);
      const next = group[(current + 1) % group.length] ?? group[0];
      return { matchId: next.id, nextBuffer: single };
    }
  }
  return { matchId: null, nextBuffer: raw };
}

function canonicalCandidateKey(rawPath: string): string {
  const norm = rawPath.trim().replace(/\//g, "\\").replace(/\\+/g, "\\");
  if (/^[a-zA-Z]:\\?$/.test(norm)) {
    return `${norm[0].toLowerCase()}:\\`;
  }
  return norm.replace(/\\+$/, "").toLowerCase();
}

/** Prefix-first, then substring matching; de-duplicated by canonical path, capped at 12. */
export function filterPathCandidates(
  candidates: readonly PathCandidate[],
  raw: string,
): PathCandidate[] {
  const seen = new Set<string>();
  const unique: PathCandidate[] = [];
  for (const item of candidates) {
    const key = canonicalCandidateKey(item.path);
    if (!key || seen.has(key)) {
      continue;
    }
    seen.add(key);
    unique.push(item);
  }
  const needle = String(raw ?? "").trim().replace(/\//g, "\\").toLowerCase();
  if (!needle) {
    return unique.slice(0, PATH_CANDIDATE_LIMIT);
  }
  const scored: { item: PathCandidate; rank: number; index: number }[] = [];
  unique.forEach((item, index) => {
    const path = item.path.replace(/\//g, "\\").toLowerCase();
    const label = item.label.toLowerCase();
    if (path.startsWith(needle) || label.startsWith(needle)) {
      scored.push({ item, rank: 0, index });
      return;
    }
    if (path.includes(needle) || label.includes(needle)) {
      scored.push({ item, rank: 1, index });
    }
  });
  scored.sort((a, b) => (a.rank === b.rank ? a.index - b.index : a.rank - b.rank));
  return scored.slice(0, PATH_CANDIDATE_LIMIT).map((entry) => entry.item);
}

/** Keeps the highlighted `[data-path]` node inside the container's viewport. */
function revealInContainer(container: HTMLElement | null, id: string): void {
  if (!container) {
    return;
  }
  const nodes = container.querySelectorAll<HTMLElement>("[data-path]");
  for (const node of nodes) {
    if (node.dataset.path !== id) {
      continue;
    }
    const containerRect = container.getBoundingClientRect();
    const nodeRect = node.getBoundingClientRect();
    const top = nodeRect.top - containerRect.top + container.scrollTop;
    const bottom = top + nodeRect.height;
    const viewTop = container.scrollTop;
    const viewBottom = viewTop + container.clientHeight;
    if (top < viewTop) {
      container.scrollTop = top;
    } else if (bottom > viewBottom) {
      container.scrollTop = bottom - container.clientHeight;
    }
    return;
  }
}

function splitPath(path: string): string[] {
  return path
    .replace(/[\\/]+$/, "")
    .split(/[\\/]+/)
    .filter(Boolean);
}

/**
 * Windows extended-length paths (`\\?\C:\dir`, `\\?\UNC\srv\share`) are an
 * implementation detail of the daemon; every path we display or navigate to is
 * normalised back to its plain form.
 */
export function normalizeDisplayPath(raw: string): string {
  if (!raw) {
    return "";
  }
  let value = String(raw).trim();
  if (!value) {
    return "";
  }
  for (let guard = 0; guard < 4; guard += 1) {
    if (/^\\\\\?\\UNC\\/i.test(value)) {
      value = `\\\\${value.slice(8)}`;
    } else if (/^\\\\\?\\/i.test(value)) {
      value = value.slice(4);
    } else if (/^\/\/\?\/UNC\//i.test(value)) {
      value = `//${value.slice(8)}`;
    } else if (/^\/\/\?\//i.test(value)) {
      value = value.slice(4);
    } else {
      break;
    }
  }
  // `\\?\C:\` collapses to `C:\`; drop the duplicated leading separator of UNC
  // shares only when the payload is not itself a UNC path.
  if (/^\\\\\?/.test(value)) {
    value = value.replace(/^\\\\\?/, "");
  }
  return value;
}

/** Leaf folder name used as the tab label (drives keep their `C:\` form). */
export function folderNameOf(path: string): string {
  const value = normalizeDisplayPath(path);
  if (!value) {
    return "此电脑";
  }
  if (/^[a-zA-Z]:[\\/]?$/.test(value)) {
    return `${value[0].toUpperCase()}:\\`;
  }
  const parts = splitPath(value);
  return parts[parts.length - 1] ?? value;
}

/** True when a listing failure is a Windows SYSTEM ACL / os error 5 refusal. */
export function isPermissionDenied(cause: unknown): boolean {
  if (cause === null || cause === undefined) {
    return false;
  }
  if (typeof cause === "object") {
    const record = cause as {
      status?: number;
      statusCode?: number;
      code?: string;
      message?: string;
      error?: string;
      detail?: string;
    };
    const status = record.status ?? record.statusCode;
    if (status === 403) {
      return true;
    }
    if (
      record.code === "PERMISSION_DENIED" ||
      record.code === "EPERM" ||
      record.code === "EACCES"
    ) {
      return true;
    }
    const text = [record.message, record.error, record.detail].filter(Boolean).join(" ");
    if (text) {
      return isPermissionDenied(text);
    }
    return false;
  }
  const text = String(cause);
  return (
    /PERMISSION_DENIED/.test(text) ||
    /os error 5\b/i.test(text) ||
    /拒绝访问/.test(text) ||
    /受 Windows 系统权限保护/i.test(text) ||
    /\b403\b/.test(text)
  );
}

interface DaemonResponse {
  ok?: boolean;
  error?: string;
  code?: string;
  status?: number;
  path?: string;
  paths?: string[];
  [key: string]: unknown;
}

/**
 * Minimal daemon bridge for the picker's own actions (open / reveal / copy /
 * move / delete / native pick). It rides `daemonBridge`, so a packaged window
 * resolves the loopback handshake and sends the Bearer token instead of a bare
 * relative `fetch`.
 */
async function postDaemon(
  route: string,
  body: Record<string, unknown>,
): Promise<DaemonResponse> {
  try {
    const payload = await daemonPostJson<DaemonResponse>(route, body);
    return payload ?? { ok: true };
  } catch (cause) {
    // Non-2xx answers stay ordinary `{ok:false}` results so the caller's
    // PERMISSION_DENIED / 403 handling keeps working unchanged.
    const status =
      typeof (cause as { status?: unknown }).status === "number"
        ? ((cause as { status: number }).status)
        : undefined;
    const body = (cause as { body?: unknown }).body;
    const payload =
      body && typeof body === "object" ? (body as DaemonResponse) : ({} as DaemonResponse);
    if (status === undefined) {
      throw cause;
    }
    const code =
      (typeof (cause as { code?: unknown }).code === "string"
        ? (cause as { code: string }).code
        : undefined) ??
      payload.code ??
      "HTTP_ERROR";
    return { ...payload, ok: false, status, code };
  }
}

function joinPath(dir: string, name: string): string {
  const base = normalizeDisplayPath(dir);
  if (!base) {
    return name;
  }
  if (/[\\/]$/.test(base)) {
    return `${base}${name}`;
  }
  const separator = base.includes("\\") || /^[a-zA-Z]:$/.test(base) ? "\\" : "/";
  return `${base}${separator}${name}`;
}

function formatSize(size: number | undefined): string {
  if (size === undefined || size < 0) {
    return "";
  }
  if (size < 1024) {
    return `${size} B`;
  }
  if (size < 1024 * 1024) {
    return `${(size / 1024).toFixed(1)} KB`;
  }
  return `${(size / (1024 * 1024)).toFixed(1)} MB`;
}

function formatTime(value: number | undefined): string {
  if (!value || value <= 0) {
    return "";
  }
  const date = new Date(value < 1e12 ? value * 1000 : value);
  if (Number.isNaN(date.getTime())) {
    return "";
  }
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(
    date.getHours(),
  )}:${pad(date.getMinutes())}`;
}

function extensionOf(name: string): string {
  const index = name.lastIndexOf(".");
  if (index <= 0 || index === name.length - 1) {
    return "";
  }
  return name.slice(index + 1).toLowerCase();
}

function isImageName(name: string): boolean {
  return IMAGE_EXT.includes(extensionOf(name));
}

/**
 * Group comparator used inside one folders-or-files bucket; the caller keeps
 * folders ahead of files regardless of the requested direction.
 */
function compareEntries(
  a: FilePickerEntry,
  b: FilePickerEntry,
  field: FilePickerSortField,
  dir: FilePickerSortDir,
): number {
  const sign = dir === "desc" ? -1 : 1;
  const byName = () =>
    a.name.localeCompare(b.name, "zh-Hans-CN", { numeric: true, sensitivity: "base" });
  if (field === "mtime") {
    const delta = (a.modified ?? 0) - (b.modified ?? 0);
    return delta === 0 ? byName() : delta * sign;
  }
  if (field === "size") {
    const delta = (a.size ?? 0) - (b.size ?? 0);
    return delta === 0 ? byName() : delta * sign;
  }
  if (field === "type") {
    const delta = extensionOf(a.name).localeCompare(extensionOf(b.name), undefined, {
      numeric: true,
      sensitivity: "base",
    });
    return delta === 0 ? byName() : delta * sign;
  }
  return byName() * sign;
}

type IconProps = { size?: number };

function iconSvg(paths: React.ReactNode, size: number) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {paths}
    </svg>
  );
}

function FolderIcon({ size = 15 }: IconProps) {
  return iconSvg(<path d="M3 7a1 1 0 0 1 1-1h5l2 2h8a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1z" />, size);
}

function FileIcon({ size = 15 }: IconProps) {
  return iconSvg(
    <>
      <path d="M6 3h8l4 4v14H6z" />
      <path d="M14 3v4h4" />
    </>,
    size,
  );
}

function ArrowLeftIcon({ size = 14 }: IconProps) {
  return iconSvg(<path d="M19 12H5M12 19l-7-7 7-7" />, size);
}

function ArrowRightIcon({ size = 14 }: IconProps) {
  return iconSvg(<path d="M5 12h14M12 5l7 7-7 7" />, size);
}

function RefreshIcon({ size = 14 }: IconProps) {
  return iconSvg(
    <>
      <path d="M20 11a8 8 0 1 0-2.3 5.7" />
      <path d="M20 5v6h-6" />
    </>,
    size,
  );
}

function SearchIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <circle cx="11" cy="11" r="6.5" />
      <path d="M16 16l4.5 4.5" />
    </>,
    size,
  );
}

function ChevronDownIcon({ size = 12 }: IconProps) {
  return iconSvg(<path d="M6 9l6 6 6-6" />, size);
}

function CloseIcon({ size = 14 }: IconProps) {
  return iconSvg(<path d="M6 6l12 12M18 6L6 18" />, size);
}

function CheckIcon({ size = 11 }: IconProps) {
  return iconSvg(<path d="M5 12l5 5L20 7" />, size);
}

function GoIcon({ size = 13 }: IconProps) {
  return iconSvg(<path d="M5 12h12M12 6l6 6-6 6" />, size);
}

function ShieldIcon({ size = 15 }: IconProps) {
  return iconSvg(
    <>
      <path d="M12 3l7 3v6c0 4-3 7-7 9-4-2-7-5-7-9V6z" />
      <path d="M12 9v4M12 16h.01" />
    </>,
    size,
  );
}

function CopyIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <rect x="9" y="9" width="11" height="11" rx="2" />
      <path d="M5 15V6a2 2 0 0 1 2-2h8" />
    </>,
    size,
  );
}

function CutIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <circle cx="6" cy="18" r="2.4" />
      <circle cx="18" cy="18" r="2.4" />
      <path d="M7.6 16.2 17 4M16.4 16.2 7 4" />
    </>,
    size,
  );
}

function PasteIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <rect x="5" y="5" width="14" height="16" rx="2" />
      <path d="M9 5V3.6h6V5" />
    </>,
    size,
  );
}

function OpenIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <path d="M4 6h7l2 2h7v11H4z" />
      <path d="M9 14l6-6M12 8h3v3" />
    </>,
    size,
  );
}

function TrashIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <path d="M4 7h16M9 7V4.8h6V7M6 7l1 13h10l1-13" />
      <path d="M10 11v6M14 11v6" />
    </>,
    size,
  );
}

function LinkIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <path d="M10 13.5a3.5 3.5 0 0 0 5 0l3-3a3.5 3.5 0 0 0-5-5l-1.5 1.5" />
      <path d="M14 10.5a3.5 3.5 0 0 0-5 0l-3 3a3.5 3.5 0 0 0 5 5l1.5-1.5" />
    </>,
    size,
  );
}

function RevealIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <path d="M4 6h6l2 2h8v11H4z" />
      <circle cx="12" cy="13" r="2.2" />
    </>,
    size,
  );
}

function DriveIcon({ size = 15 }: IconProps) {
  return iconSvg(
    <>
      <rect x="3" y="5" width="18" height="7" rx="2" />
      <rect x="3" y="13" width="18" height="6" rx="2" />
      <path d="M7 8.5h.01M7 16h.01" />
    </>,
    size,
  );
}

function QuickIcon({ label, size = 15 }: IconProps & { label: string }) {
  if (label === "桌面") {
    return iconSvg(<><rect x="3" y="4" width="18" height="12" rx="2" /><path d="M8 20h8M12 16v4" /></>, size);
  }
  if (label === "下载") {
    return iconSvg(<><path d="M12 4v11M7 11l5 5 5-5" /><path d="M4 20h16" /></>, size);
  }
  if (label === "文档") {
    return FileIcon({ size });
  }
  if (label === "图片") {
    return iconSvg(<><rect x="3" y="4" width="18" height="16" rx="2" /><circle cx="9" cy="10" r="1.6" /><path d="M4 18l5-4 4 3 3-2 4 3" /></>, size);
  }
  if (label === "音乐") {
    return iconSvg(<><path d="M9 18V6l10-2v12" /><circle cx="6.5" cy="18" r="2.5" /><circle cx="16.5" cy="16" r="2.5" /></>, size);
  }
  if (label === "视频") {
    return iconSvg(<><rect x="3" y="6" width="12" height="12" rx="2" /><path d="M15 10l6-3v10l-6-3" /></>, size);
  }
  if (label === "OneDrive") {
    return iconSvg(<><path d="M7 18a4 4 0 0 1 .4-8 5.5 5.5 0 0 1 10.4 1.4A3.4 3.4 0 0 1 17.5 18z" /></>, size);
  }
  return <FolderIcon size={size} />;
}

function DetailsIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <path d="M4 6h5M12 6h8M4 12h5M12 12h8M4 18h5M12 18h8" />
    </>,
    size,
  );
}

function ListIcon({ size = 13 }: IconProps) {
  return iconSvg(<path d="M4 6h16M4 12h16M4 18h16" />, size);
}

function GridIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <rect x="4" y="4" width="7" height="7" rx="1" />
      <rect x="13" y="4" width="7" height="7" rx="1" />
      <rect x="4" y="13" width="7" height="7" rx="1" />
      <rect x="13" y="13" width="7" height="7" rx="1" />
    </>,
    size,
  );
}

function SortIcon({ size = 13 }: IconProps) {
  return iconSvg(
    <>
      <path d="M4 7h11M4 12h8M4 17h5" />
      <path d="M18 6v12M18 18l-2.5-2.5M18 18l2.5-2.5" />
    </>,
    size,
  );
}

function ArrowUpIcon({ size = 12 }: IconProps) {
  return iconSvg(<path d="M12 19V6M7 11l5-5 5 5" />, size);
}

function ArrowDownIcon({ size = 12 }: IconProps) {
  return iconSvg(<path d="M12 5v13M7 13l5 5 5-5" />, size);
}

function viewModeIcon(mode: FilePickerViewMode, size = 13) {
  if (mode === "list") {
    return <ListIcon size={size} />;
  }
  if (mode === "grid") {
    return <GridIcon size={size} />;
  }
  return <DetailsIcon size={size} />;
}

interface PreviewState {
  status: "idle" | "loading" | "ready" | "empty";
  kind: "image" | "text" | "binary";
  content: string;
}

const IDLE_PREVIEW: PreviewState = { status: "idle", kind: "text", content: "" };

type ReadPreview = (
  path: string,
) => Promise<{ kind: "text" | "image" | "binary"; content: string; size: number }>;

function previewReader(): ReadPreview | undefined {
  const host = window.lunac as { readFilePreview?: ReadPreview } | undefined;
  return host?.readFilePreview;
}

interface ExplorerTab {
  id: number;
  path: string;
  history: string[];
}

interface ContextMenuState {
  x: number;
  y: number;
  target: FilePickerEntry | null;
  /** True when the menu was opened on empty space (only paste applies). */
  blank: boolean;
}

interface ClipboardState {
  mode: "copy" | "cut";
  entries: FilePickerEntry[];
}

export function FilePickerModal({
  open,
  title: _title,
  initialPath = "",
  quickPaths = [],
  loadEntries = loadDaemonPickerEntries,
  onClose,
  onAttach,
  multiSelect = true,
  allowFolders = true,
  directoryMode = false,
  pickMode,
  primaryActionLabel,
  hideChooseCurrentButton = false,
}: FilePickerModalProps) {
  const [tabs, setTabs] = useState<ExplorerTab[]>(() => [
    { id: 1, path: normalizeDisplayPath(initialPath), history: [] },
  ]);
  const [activeTabId, setActiveTabId] = useState(1);
  const tabSeedRef = useRef(2);
  const [address, setAddress] = useState(() => normalizeDisplayPath(initialPath));
  const [listing, setListing] = useState<FilePickerListing | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [permissionDenied, setPermissionDenied] = useState(false);
  const [query, setQuery] = useState("");
  const [typeKey, setTypeKey] = useState("all");
  const [typeOpen, setTypeOpen] = useState(false);
  const [selected, setSelected] = useState<Map<string, FilePickerEntry>>(() => new Map());
  const [activePath, setActivePath] = useState("");
  const anchorRef = useRef<string>("");
  const [preview, setPreview] = useState<PreviewState>(IDLE_PREVIEW);
  const [reloadToken, setReloadToken] = useState(0);
  const [menu, setMenu] = useState<ContextMenuState | null>(null);
  const [clipboard, setClipboard] = useState<ClipboardState | null>(null);
  const [notice, setNotice] = useState("");
  const [viewMode, setViewMode] = useState<FilePickerViewMode>(() => readViewMode());
  const [sort, setSort] = useState<FilePickerSort>(() => readSort());
  const [pathHistory, setPathHistory] = useState<string[]>(() => readPathHistory());
  const [pathOpen, setPathOpen] = useState(false);
  const [pathIndex, setPathIndex] = useState(-1);
  const [dragDropTarget, setDragDropTarget] = useState<string | null>(null);
  const draggedPathsRef = useRef<string[]>([]);
  const [mkdirOpen, setMkdirOpen] = useState(false);
  const [mkdirName, setMkdirName] = useState("新建文件夹");
  const [sortOpen, setSortOpen] = useState(false);
  const [capsule, setCapsule] = useState("");
  const [sidebarFocus, setSidebarFocus] = useState("");
  const listRef = useRef<HTMLDivElement | null>(null);
  const sidebarRef = useRef<HTMLDivElement | null>(null);
  const pathBarRef = useRef<HTMLFormElement | null>(null);
  const typeAheadRef = useRef<{ buffer: string; at: number }>({ buffer: "", at: 0 });
  const capsuleTimerRef = useRef<number | null>(null);
  const canBrowse = typeof loadEntries === "function";
  const rootRef = useRef<HTMLDivElement | null>(null);

  const activeTab = tabs.find((tab) => tab.id === activeTabId) ?? tabs[0];
  const path = activeTab ? activeTab.path : "";
  const history = activeTab ? activeTab.history : [];

  useEffect(() => {
    if (open) {
      const start = normalizeDisplayPath(initialPath);
      tabSeedRef.current = 2;
      setTabs([{ id: 1, path: start, history: [] }]);
      setActiveTabId(1);
      setAddress(start);
      setQuery("");
      setTypeKey("all");
      setTypeOpen(false);
      setSelected(new Map());
      setActivePath("");
      anchorRef.current = "";
      setPreview(IDLE_PREVIEW);
      setError("");
      setPermissionDenied(false);
      setMenu(null);
      setClipboard(null);
      setNotice("");
      setPathOpen(false);
      setSortOpen(false);
      setPathIndex(-1);
      setMkdirOpen(false);
      setSidebarFocus("");
      setCapsule("");
      typeAheadRef.current = { buffer: "", at: 0 };
    }
  }, [open, initialPath]);

  const setActiveTabPath = useCallback(
    (next: string, options: { push?: boolean } = {}) => {
      const target = normalizeDisplayPath(next);
      if (!target) {
        return;
      }
      setTabs((current) =>
        current.map((tab) => {
          if (tab.id !== activeTabId) {
            return tab;
          }
          const pushed = options.push === false ? tab.history : [...tab.history.slice(-30), tab.path];
          return { ...tab, path: target, history: pushed };
        }),
      );
      setAddress(target);
      setQuery("");
      setSelected(new Map());
      setActivePath("");
      anchorRef.current = "";
      setMenu(null);
    },
    [activeTabId],
  );

  useEffect(() => {
    if (!open || !canBrowse) {
      return;
    }
    let cancelled = false;
    setLoading(true);
    setError("");
    setPermissionDenied(false);
    loadEntries(path)
      .then((next) => {
        if (cancelled) {
          return;
        }
        setListing(next);
        const resolved = normalizeDisplayPath(next.path || path);
        setTabs((current) =>
          current.map((tab) => (tab.id === activeTabId ? { ...tab, path: resolved } : tab)),
        );
        setAddress(resolved);
        setPathHistory((current) => rememberPath(current, resolved));
      })
      .catch((cause: unknown) => {
        if (cancelled) {
          return;
        }
        setListing(null);
        setPermissionDenied(isPermissionDenied(cause));
        setError(cause instanceof Error ? cause.message : String(cause));
      })
      .finally(() => {
        if (!cancelled) {
          setLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [open, path, canBrowse, loadEntries, reloadToken, activeTabId]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopPropagation();
        if (typeOpen) {
          setTypeOpen(false);
          return;
        }
        if (sortOpen) {
          setSortOpen(false);
          return;
        }
        if (pathOpen) {
          setPathOpen(false);
          return;
        }
        if (menu) {
          setMenu(null);
          return;
        }
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [open, onClose, typeOpen, sortOpen, pathOpen, menu]);

  useEffect(() => {
    if (!typeOpen) {
      return;
    }
    const close = () => setTypeOpen(false);
    window.addEventListener("pointerdown", close);
    return () => window.removeEventListener("pointerdown", close);
  }, [typeOpen]);

  useEffect(() => {
    writeStorage(STORAGE_VIEW_MODE, viewMode);
  }, [viewMode]);

  useEffect(() => {
    writeStorage(STORAGE_SORT, JSON.stringify(sort));
  }, [sort]);

  useEffect(() => {
    writeStorage(STORAGE_PATH_HISTORY, JSON.stringify(pathHistory));
  }, [pathHistory]);

  /** A pointer press outside the path bar dismisses its candidate panel. */
  useEffect(() => {
    if (!pathOpen) {
      return;
    }
    const close = (event: PointerEvent) => {
      const bar = pathBarRef.current;
      if (bar && event.target instanceof Node && bar.contains(event.target)) {
        return;
      }
      setPathOpen(false);
    };
    window.addEventListener("pointerdown", close);
    return () => window.removeEventListener("pointerdown", close);
  }, [pathOpen]);

  useEffect(() => {
    if (!sortOpen) {
      return;
    }
    const close = () => setSortOpen(false);
    window.addEventListener("pointerdown", close);
    return () => window.removeEventListener("pointerdown", close);
  }, [sortOpen]);

  useEffect(
    () => () => {
      if (capsuleTimerRef.current !== null) {
        window.clearTimeout(capsuleTimerRef.current);
      }
    },
    [],
  );

  const navigate = useCallback(
    (next: string) => {
      setActiveTabPath(next);
    },
    [setActiveTabPath],
  );

  const goBack = useCallback(() => {
    const stack = history;
    const previous = stack[stack.length - 1];
    if (!previous) {
      return;
    }
    setTabs((current) =>
      current.map((tab) =>
        tab.id === activeTabId
          ? { ...tab, path: normalizeDisplayPath(previous), history: stack.slice(0, -1) }
          : tab,
      ),
    );
    setAddress(normalizeDisplayPath(previous));
    setSelected(new Map());
    setActivePath("");
    anchorRef.current = "";
  }, [history, activeTabId]);

  const openInNewTab = useCallback((target: string) => {
    const next = normalizeDisplayPath(target);
    if (!next) {
      return;
    }
    const id = tabSeedRef.current;
    tabSeedRef.current += 1;
    setTabs((current) => [...current, { id, path: next, history: [] }]);
    setActiveTabId(id);
    setAddress(next);
    setQuery("");
    setSelected(new Map());
    setActivePath("");
    anchorRef.current = "";
    setMenu(null);
  }, []);

  const switchTab = useCallback((id: number) => {
    setActiveTabId(id);
    setSelected(new Map());
    setActivePath("");
    anchorRef.current = "";
    setMenu(null);
  }, []);

  const closeTab = useCallback(
    (id: number) => {
      setTabs((current) => {
        if (current.length <= 1) {
          return current;
        }
        const index = current.findIndex((tab) => tab.id === id);
        if (index < 0) {
          return current;
        }
        const next = current.filter((tab) => tab.id !== id);
        if (id === activeTabId) {
          const fallback = next[Math.max(0, index - 1)] ?? next[0];
          setActiveTabId(fallback.id);
          setAddress(fallback.path);
          setSelected(new Map());
          setActivePath("");
          anchorRef.current = "";
        }
        return next;
      });
    },
    [activeTabId],
  );

  const reload = useCallback(() => setReloadToken((token) => token + 1), []);

  const allEntries = listing?.entries ?? [];
  const visible = listing !== null;
  const sortField = sort.field;
  const sortDir = sort.dir;

  const entries = useMemo(() => {
    const type = FILE_TYPES.find((item) => item.key === typeKey) ?? FILE_TYPES[0];
    const needle = query.trim().toLowerCase();
    return allEntries
      .filter((entry) => {
        if (entry.isDir) {
          return true;
        }
        if (type.exts) {
          return type.exts.includes(extensionOf(entry.name));
        }
        return true;
      })
      .filter((entry) => (needle ? entry.name.toLowerCase().includes(needle) : true))
      .sort((a, b) => {
        if (a.isDir !== b.isDir) {
          return a.isDir ? -1 : 1;
        }
        return compareEntries(a, b, sortField, sortDir);
      });
  }, [allEntries, query, typeKey, sortField, sortDir]);

  const folderCount = entries.filter((entry) => entry.isDir).length;
  const fileCount = entries.length - folderCount;

  const drives = useMemo(() => {
    const fromListing = (listing?.drives ?? []).filter((item) => Boolean(item.path));
    if (fromListing.length > 0) {
      return fromListing;
    }
    return FALLBACK_DRIVES;
  }, [listing]);

  const activeEntry = useMemo(
    () => entries.find((entry) => entry.path === activePath) ?? null,
    [entries, activePath],
  );

  useEffect(() => {
    setMenu(null);
  }, [path]);

  useEffect(() => {
    if (!menu) {
      return;
    }
    const close = () => setMenu(null);
    window.addEventListener("pointerdown", close);
    window.addEventListener("resize", close);
    return () => {
      window.removeEventListener("pointerdown", close);
      window.removeEventListener("resize", close);
    };
  }, [menu]);

  useEffect(() => {
    setPreview(IDLE_PREVIEW);
  }, [listing?.path]);

  useEffect(() => {
    if (!activeEntry || activeEntry.isDir) {
      setPreview(IDLE_PREVIEW);
      return;
    }
    const read = previewReader();
    const ext = extensionOf(activeEntry.name);
    const image = isImageName(activeEntry.name);
    if (!image && !CODE_EXT.includes(ext) && ext !== "") {
      setPreview({ status: "empty", kind: "binary", content: "" });
      return;
    }
    if (!read) {
      setPreview({ status: "empty", kind: image ? "image" : "text", content: "" });
      return;
    }
    let cancelled = false;
    setPreview({ status: "loading", kind: image ? "image" : "text", content: "" });
    read(activeEntry.path)
      .then((payload) => {
        if (cancelled) {
          return;
        }
        setPreview({
          status: payload.content ? "ready" : "empty",
          kind: payload.kind,
          content: payload.content,
        });
      })
      .catch(() => {
        if (!cancelled) {
          setPreview({ status: "empty", kind: image ? "image" : "text", content: "" });
        }
      });
    return () => {
      cancelled = true;
    };
  }, [activeEntry]);

  /** Plain click: replace the selection with exactly this item. */
  const selectSingle = useCallback((entry: FilePickerEntry) => {
    setActivePath(entry.path);
    anchorRef.current = entry.path;
    setSelected(new Map([[entry.path, entry]]));
  }, []);

  /** Ctrl+Click: toggle one item in or out of the selection. */
  const toggleEntry = useCallback((entry: FilePickerEntry) => {
    setActivePath(entry.path);
    anchorRef.current = entry.path;
    setSelected((current) => {
      const next = new Map(current);
      if (next.has(entry.path)) {
        next.delete(entry.path);
      } else {
        next.set(entry.path, entry);
      }
      return next;
    });
  }, []);

  /** Shift+Click: select the inclusive range between anchor and target. */
  const selectRange = useCallback(
    (entry: FilePickerEntry) => {
      const anchor = anchorRef.current;
      const from = anchor ? entries.findIndex((item) => item.path === anchor) : -1;
      const to = entries.findIndex((item) => item.path === entry.path);
      if (from < 0 || to < 0) {
        selectSingle(entry);
        return;
      }
      const [start, end] = from <= to ? [from, to] : [to, from];
      const next = new Map<string, FilePickerEntry>();
      for (let index = start; index <= end; index += 1) {
        const item = entries[index];
        next.set(item.path, item);
      }
      setActivePath(entry.path);
      setSelected(next);
    },
    [entries, selectSingle],
  );

  /**
   * Windows Explorer click contract: plain click single-selects, Ctrl toggles,
   * Shift extends from the anchor. Folders behave exactly like files.
   */
  const handleEntryClick = useCallback(
    (entry: FilePickerEntry, modifier: { ctrl: boolean; shift: boolean }) => {
      if (modifier.shift) {
        selectRange(entry);
        return;
      }
      if (modifier.ctrl) {
        toggleEntry(entry);
        return;
      }
      selectSingle(entry);
    },
    [selectRange, selectSingle, toggleEntry],
  );

  const toggle = useCallback(
    (entry: FilePickerEntry) => {
      toggleEntry(entry);
    },
    [toggleEntry],
  );

  const openEntry = useCallback(
    (entry: FilePickerEntry) => {
      setActivePath(entry.path);
      if (entry.isDir) {
        if (!allowFolders && directoryMode) {
          selectSingle(entry);
          return;
        }
        navigate(entry.path);
        return;
      }
      selectSingle(entry);
      onAttach([entry]);
      onClose();
    },
    [allowFolders, directoryMode, navigate, onAttach, onClose, selectSingle],
  );

  const confirm = useCallback(() => {
    const picked = [...selected.values()];
    const target = picked.length > 0 ? picked : activeEntry ? [activeEntry] : [];
    if (target.length === 0) {
      // Folder-only flow: an empty selection means "this folder".
      if (directoryMode && hideChooseCurrentButton && path) {
        const parts = splitPath(path);
        onAttach([{ name: parts[parts.length - 1] ?? path, path, isDir: true }]);
        onClose();
      }
      return;
    }
    onAttach(target);
    onClose();
  }, [
    activeEntry,
    directoryMode,
    hideChooseCurrentButton,
    onAttach,
    onClose,
    path,
    selected,
  ]);

  const selectAll = useCallback(() => {
    setSelected(new Map(entries.map((entry) => [entry.path, entry])));
    if (entries.length > 0) {
      setActivePath(entries[0].path);
      anchorRef.current = entries[0].path;
    }
  }, [entries]);

  const openContextMenu = useCallback(
    (event: React.MouseEvent, target: FilePickerEntry | null) => {
      event.preventDefault();
      event.stopPropagation();
      if (target && !selected.has(target.path)) {
        selectSingle(target);
      }
      const clampedX = Math.max(8, Math.min(event.clientX, window.innerWidth - 220));
      const clampedY = Math.max(8, Math.min(event.clientY, window.innerHeight - 310));
      setMenu({
        x: clampedX,
        y: clampedY,
        target,
        blank: target === null,
      });
    },
    [selected, selectSingle],
  );

  const menuTargets = useCallback(
    (target: FilePickerEntry | null): FilePickerEntry[] => {
      if (!target) {
        return [];
      }
      if (!selected.has(target.path)) {
        return [target];
      }
      const picked = entries.filter((entry) => selected.has(entry.path));
      return picked.length > 0 ? picked : [target];
    },
    [entries, selected],
  );

  const runOpen = useCallback(
    async (target: FilePickerEntry | null) => {
      setMenu(null);
      if (!target) {
        return;
      }
      if (target.isDir) {
        navigate(target.path);
        return;
      }
      try {
        await postDaemon("/api/core/fs/open", { path: target.path });
      } catch {
        // Opening a file externally is best effort.
      }
    },
    [navigate],
  );

  const runReveal = useCallback(async (target: FilePickerEntry | null) => {
    setMenu(null);
    if (!target) {
      return;
    }
    try {
      await postDaemon("/api/core/fs/reveal", { path: target.path });
    } catch {
      // Best effort.
    }
  }, []);

  const runCopyPaths = useCallback(
    async (target: FilePickerEntry | null) => {
      setMenu(null);
      const list = menuTargets(target);
      if (list.length === 0) {
        return;
      }
      const text = list.map((entry) => normalizeDisplayPath(entry.path)).join("\r\n");
      try {
        await navigator.clipboard?.writeText?.(text);
      } catch {
        // Clipboard may be unavailable.
      }
      setNotice(list.length > 1 ? `已复制 ${list.length} 条路径` : "路径已复制");
    },
    [menuTargets],
  );

  const runClip = useCallback(
    (target: FilePickerEntry | null, mode: "copy" | "cut") => {
      setMenu(null);
      const list = menuTargets(target);
      if (list.length === 0) {
        return;
      }
      setClipboard({ mode, entries: list });
      setNotice(mode === "copy" ? `已复制 ${list.length} 项` : `已剪切 ${list.length} 项`);
    },
    [menuTargets],
  );

  const runPaste = useCallback(async () => {
    setMenu(null);
    if (!clipboard || !path) {
      return;
    }
    const route = clipboard.mode === "cut" ? "/api/core/fs/move" : "/api/core/fs/copy";
    try {
      for (const entry of clipboard.entries) {
        await postDaemon(route, {
          from: entry.path,
          to: joinPath(path, entry.name),
          targetDir: path,
          paths: [entry.path],
        });
      }
      if (clipboard.mode === "cut") {
        setClipboard(null);
      }
      setNotice("已粘贴");
    } catch {
      setNotice("粘贴失败");
    } finally {
      setReloadToken((token) => token + 1);
    }
  }, [clipboard, path]);

  const runDelete = useCallback(
    async (target: FilePickerEntry | null) => {
      setMenu(null);
      const list = menuTargets(target);
      if (list.length === 0) {
        return;
      }
      try {
        await postDaemon("/api/core/fs/delete", {
          paths: list.map((entry) => entry.path),
          path: list[0].path,
        });
        setNotice("已删除");
      } catch {
        setNotice("删除失败");
      } finally {
        setSelected(new Map());
        setActivePath("");
        anchorRef.current = "";
        setReloadToken((token) => token + 1);
      }
    },
    [menuTargets],
  );

  /**
   * Last resort when the directory is protected by a Windows SYSTEM ACL
   * (os error 5): close our own browser and hand over to the native dialog.
   */
  const useNativePicker = useCallback(() => {
    const startPath = normalizeDisplayPath(path);
    const mode = directoryMode
      ? "directory"
      : pickMode === "directory"
        ? "directory"
        : "file";
    const pending = postDaemon("/api/core/fs/pick-native", {
      mode,
      multiple: multiSelect,
      startPath,
    });
    onClose();
    void pending
      .then((result) => {
        const raw = [...(result?.paths ?? []), result?.path ?? ""]
          .map((item) => normalizeDisplayPath(item ?? ""))
          .filter(Boolean);
        if (raw.length === 0) {
          return;
        }
        const picked: FilePickerEntry[] = raw.map((item) => ({
          name: folderNameOf(item) || item,
          path: item,
          isDir: mode === "directory",
        }));
        onAttach(picked);
      })
      .catch(() => undefined);
  }, [directoryMode, multiSelect, onAttach, onClose, path, pickMode]);

  /**
   * Path bar candidate pool: visited history, quick paths, drive roots and the
   * folders of the directory being browsed.
   */
  const pathCandidates = useMemo(() => {
    const list: PathCandidate[] = [];
    for (const item of pathHistory) {
      list.push({ path: item, label: folderNameOf(item), kind: "history" });
    }
    for (const item of quickPaths) {
      list.push({ path: item.path, label: item.label, kind: "quick" });
    }
    for (const item of listing?.quick ?? []) {
      list.push({ path: item.path, label: item.label, kind: "quick" });
    }
    for (const item of drives) {
      list.push({ path: item.path, label: item.label, kind: "drive" });
    }
    for (const entry of allEntries) {
      if (entry.isDir) {
        list.push({ path: entry.path, label: entry.name, kind: "child" });
      }
    }
    return list;
  }, [pathHistory, quickPaths, listing, drives, allEntries]);

  const visibleCandidates = useMemo(
    () => filterPathCandidates(pathCandidates, address),
    [pathCandidates, address],
  );
  const activeCandidateIndex =
    visibleCandidates.length === 0 || pathIndex < 0
      ? -1
      : Math.min(pathIndex, visibleCandidates.length - 1);

  const jumpToPath = useCallback(
    (target: string) => {
      setPathOpen(false);
      setPathIndex(-1);
      navigate(target);
    },
    [navigate],
  );

  const moveDraggedTo = useCallback(
    async (sources: string[], destDir: string) => {
      const cleanSources = sources.filter(
        (src) => src && src.toLowerCase() !== destDir.toLowerCase(),
      );
      if (cleanSources.length === 0 || !destDir) return;
      try {
        await postDaemon("/api/core/fs/move", { sources: cleanSources, destDir });
        setNotice(`已移动 ${cleanSources.length} 项到目标文件夹`);
        setReloadToken((token) => token + 1);
      } catch (err) {
        console.error("[file-picker] move failed", err);
        setNotice("移动失败");
      }
    },
    [],
  );

  const confirmMkdir = useCallback(async () => {
    const trimmed = mkdirName.trim();
    const targetDir = normalizeDisplayPath(path);
    if (!trimmed || !targetDir) {
      setMkdirOpen(false);
      return;
    }
    try {
      await postDaemon("/api/core/fs/mkdir", { parentDir: targetDir, name: trimmed });
      setMkdirOpen(false);
      setMkdirName("新建文件夹");
      setNotice(`已创建文件夹「${trimmed}」`);
      setReloadToken((token) => token + 1);
    } catch (err) {
      console.error("[file-picker] mkdir failed", err);
      setNotice("新建文件夹失败");
    }
  }, [path, mkdirName]);

  /** Clicking the active field flips the direction; a new field starts ascending. */
  const applySort = useCallback((field: FilePickerSortField) => {
    setSort((current) =>
      current.field === field
        ? { field, dir: current.dir === "asc" ? "desc" : "asc" }
        : { field, dir: "asc" },
    );
  }, []);

  const chooseSortDir = useCallback((dir: FilePickerSortDir) => {
    setSort((current) => ({ ...current, dir }));
    setSortOpen(false);
  }, []);

  const sidebarItems = useMemo(() => {
    const items: { id: string; name: string }[] = [];
    for (const item of QUICK_LOCATIONS) {
      items.push({ id: item.path, name: item.label });
    }
    for (const item of drives) {
      items.push({ id: item.path, name: item.label });
    }
    for (const item of quickPaths) {
      items.push({ id: item.path, name: item.label });
    }
    return items;
  }, [drives, quickPaths]);

  /** Floating prefix capsule, hidden again after the type-ahead window. */
  const flashCapsule = useCallback((text: string) => {
    setCapsule(text);
    if (capsuleTimerRef.current !== null) {
      window.clearTimeout(capsuleTimerRef.current);
      capsuleTimerRef.current = null;
    }
    if (!text) {
      return;
    }
    capsuleTimerRef.current = window.setTimeout(() => {
      setCapsule("");
      capsuleTimerRef.current = null;
    }, TYPE_AHEAD_WINDOW_MS);
  }, []);

  const runTypeAhead = useCallback(
    (
      key: string,
      items: readonly { id: string; name: string }[],
      currentId: string | null,
      onMatch: (id: string) => void,
    ) => {
      const now = Date.now();
      const state = typeAheadRef.current;
      const buffer = now - state.at > TYPE_AHEAD_WINDOW_MS ? key : state.buffer + key;
      const result = matchTypeAhead(items, buffer, currentId);
      typeAheadRef.current = { buffer: result.nextBuffer, at: now };
      flashCapsule(result.nextBuffer);
      if (result.matchId) {
        onMatch(result.matchId);
      }
    },
    [flashCapsule],
  );

  /** Type-ahead only reacts to one printable key, never inside a text field. */
  const typeAheadKey = (event: React.KeyboardEvent): string | null => {
    const target = event.target as HTMLElement | null;
    const tag = target?.tagName;
    if (tag === "INPUT" || tag === "TEXTAREA" || target?.isContentEditable) {
      return null;
    }
    if (event.ctrlKey || event.altKey || event.metaKey) {
      return null;
    }
    return /^[a-zA-Z0-9]$/.test(event.key) ? event.key : null;
  };

  if (!open) {
    return null;
  }

  const crumbs = splitPath(path);
  const parent = listing?.parent ?? null;
  const heading = _title ?? (directoryMode ? "选择项目目录" : "添加文件或图片");
  const typeLabel = (FILE_TYPES.find((item) => item.key === typeKey) ?? FILE_TYPES[0]).label;
  const statusText = `已选择 ${selected.size} 项`;
  const primaryLabel = primaryActionLabel || (directoryMode ? "选择此文件夹" : "选择文件");
  const allowCurrentFolder = Boolean(directoryMode && path && !hideChooseCurrentButton);
  const primaryDisabled =
    directoryMode && hideChooseCurrentButton
      ? selected.size === 0 && !activeEntry && !path
      : selected.size === 0 && !activeEntry;
  const displayPath = normalizeDisplayPath(path);

  const rows: React.ReactNode[] = [];
  if (loading && !error) {
    rows.push(
      <div key="__loading" className="lunac-file-picker__note">
        正在读取目录...
      </div>,
    );
  }
  if (error && !permissionDenied) {
    rows.push(
      <div key="__error" className="lunac-file-picker__note lunac-file-picker__note--error">
        无法读取目录：{error}
      </div>,
    );
  }
  if (!loading && !error && visible && entries.length === 0) {
    rows.push(
      <div key="__empty" className="lunac-file-picker__note">
        此目录为空。
      </div>,
    );
  }
  for (const entry of entries) {
    const active = selected.has(entry.path);
    const focused = activePath === entry.path;
    const ext = extensionOf(entry.name);
    rows.push(
      <div
        key={entry.path}
        role="option"
        aria-selected={active}
        tabIndex={0}
        draggable
        className="lunac-file-picker__row"
        data-dir={entry.isDir ? "true" : "false"}
        data-active={active ? "true" : "false"}
        data-focused={focused ? "true" : "false"}
        data-drop-target={entry.isDir && dragDropTarget === entry.path ? "true" : "false"}
        data-path={entry.path}
        onDragStart={(event) => {
          const list = selected.has(entry.path)
            ? entries.filter((item) => selected.has(item.path)).map((item) => item.path)
            : [entry.path];
          draggedPathsRef.current = list;
          try {
            event.dataTransfer.setData("text/plain", list.join("\n"));
            event.dataTransfer.effectAllowed = "move";
          } catch {
            // Ignore in synthetic drag events.
          }
        }}
        onDragEnd={() => {
          draggedPathsRef.current = [];
          setDragDropTarget(null);
        }}
        onDragOver={(event) => {
          if (!entry.isDir) return;
          event.preventDefault();
          event.dataTransfer.dropEffect = "move";
          if (dragDropTarget !== entry.path) setDragDropTarget(entry.path);
        }}
        onDragLeave={() => {
          if (dragDropTarget === entry.path) setDragDropTarget(null);
        }}
        onDrop={(event) => {
          if (!entry.isDir) return;
          event.preventDefault();
          event.stopPropagation();
          const list = draggedPathsRef.current;
          setDragDropTarget(null);
          draggedPathsRef.current = [];
          void moveDraggedTo(list, entry.path);
        }}
        onClick={(event) =>
          handleEntryClick(entry, { ctrl: event.ctrlKey, shift: event.shiftKey })
        }
        onDoubleClick={() => openEntry(entry)}
        onAuxClick={(event) => {
          if (entry.isDir && event.button === 1) {
            event.preventDefault();
            openInNewTab(entry.path);
          }
        }}
        onMouseDown={(event) => {
          if (entry.isDir && event.button === 1) {
            event.preventDefault();
            openInNewTab(entry.path);
          }
        }}
        onContextMenu={(event) => openContextMenu(event, entry)}
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            event.preventDefault();
            openEntry(entry);
          } else if (event.key === " ") {
            event.preventDefault();
            toggle(entry);
          } else if (event.key === "a" || event.key === "A") {
            if (event.ctrlKey) {
              event.preventDefault();
              selectAll();
            }
          }
        }}
      >
        {viewMode === "details" ? (
          <>
            <span className="lunac-file-picker__namecell">
              <span className="lunac-file-picker__icon">
                {entry.isDir ? <FolderIcon /> : <FileIcon />}
              </span>
              <span className="lunac-file-picker__name">{entry.name}</span>
            </span>
            <span className="lunac-file-picker__cell" data-col="type">
              {entry.isDir ? "文件夹" : ext ? ext.toUpperCase() : "文件"}
            </span>
            <span className="lunac-file-picker__cell" data-col="size">
              {entry.isDir ? "—" : formatSize(entry.size) || "—"}
            </span>
            <span className="lunac-file-picker__cell" data-col="time">
              {formatTime(entry.modified) || "—"}
            </span>
          </>
        ) : viewMode === "grid" ? (
          <>
            <span className="lunac-file-picker__gridicon">
              {entry.isDir ? <FolderIcon size={30} /> : <FileIcon size={30} />}
            </span>
            <span className="lunac-file-picker__name">{entry.name}</span>
          </>
        ) : (
          <>
            <span className="lunac-file-picker__icon">
              {entry.isDir ? <FolderIcon /> : <FileIcon />}
            </span>
            <span className="lunac-file-picker__name">{entry.name}</span>
          </>
        )}
      </div>,
    );
  }

  return (
    <div className="lunac-v2-modal-backdrop lunac-file-picker__backdrop" data-testid="file-picker-backdrop" onClick={onClose}>
      <div
        className="lunac-v2-modal lunac-file-picker__dialog lunac-file-picker"
        role="dialog"
        aria-modal="true"
        aria-label={heading}
        onClick={(event) => event.stopPropagation()}
      >
        <div className="lunac-file-picker__tabbar">
          <div className="lunac-file-picker__tabs" role="tablist" aria-label="打开的文件夹">
            {tabs.map((tab) => (
              <div
                key={tab.id}
                role="tab"
                tabIndex={0}
                aria-selected={tab.id === activeTabId}
                aria-label={tab.path}
                title={normalizeDisplayPath(tab.path)}
                className="lunac-file-picker__tab"
                data-active={tab.id === activeTabId ? "true" : "false"}
                onClick={() => switchTab(tab.id)}
                onMouseDown={(event) => {
                  if (event.button === 1) {
                    event.preventDefault();
                    closeTab(tab.id);
                  }
                }}
                onAuxClick={(event) => {
                  if (event.button === 1) {
                    event.preventDefault();
                    closeTab(tab.id);
                  }
                }}
                onKeyDown={(event) => {
                  if (event.key === "Enter" || event.key === " ") {
                    event.preventDefault();
                    switchTab(tab.id);
                  }
                }}
              >
                <span className="lunac-file-picker__tabicon">
                  <FolderIcon size={13} />
                </span>
                <span className="lunac-file-picker__tabname">{folderNameOf(tab.path)}</span>
                {tabs.length > 1 ? (
                  <button
                    type="button"
                    className="lunac-file-picker__tabclose"
                    aria-label={`关闭标签 ${folderNameOf(tab.path)}`}
                    onClick={(event) => {
                      event.stopPropagation();
                      closeTab(tab.id);
                    }}
                  >
                    <CloseIcon size={11} />
                  </button>
                ) : null}
              </div>
            ))}
          </div>
          <button
            type="button"
            className="lunac-file-picker__close"
            aria-label="关闭文件选择"
            onClick={onClose}
          >
            <CloseIcon />
          </button>
        </div>

        <div className="lunac-file-picker__toolbar">
          <button
            type="button"
            className="lunac-file-picker__navbtn"
            aria-label="后退"
            disabled={history.length === 0}
            onClick={goBack}
          >
            <ArrowLeftIcon />
          </button>
          <button type="button" className="lunac-file-picker__navbtn" aria-label="前进" disabled>
            <ArrowRightIcon />
          </button>
          <button
            type="button"
            className="lunac-file-picker__navbtn"
            aria-label="刷新"
            onClick={reload}
          >
            <RefreshIcon />
          </button>
          <form
            className="lunac-file-picker__address lunac-file-picker__pathbar"
            ref={pathBarRef}
            onSubmit={(event) => {
              event.preventDefault();
              setPathOpen(false);
              navigate(address);
            }}
          >
            <input
              value={address}
              aria-label="路径"
              spellCheck={false}
              onFocus={() => {
                setPathOpen(true);
                setPathIndex(-1);
              }}
              onChange={(event) => {
                setAddress(normalizeDisplayPath(event.target.value));
                setPathOpen(true);
                setPathIndex(-1);
              }}
              onKeyDown={(event) => {
                if (event.key === "ArrowDown" || event.key === "ArrowUp") {
                  if (!pathOpen) {
                    setPathOpen(true);
                    setPathIndex(0);
                    return;
                  }
                  event.preventDefault();
                  const total = visibleCandidates.length;
                  if (total === 0) {
                    return;
                  }
                  const delta = event.key === "ArrowDown" ? 1 : -1;
                  setPathIndex((current) =>
                    current < 0 ? (delta > 0 ? 0 : total - 1) : (current + delta + total) % total,
                  );
                  return;
                }
                if (
                  event.key === "Enter" &&
                  pathOpen &&
                  activeCandidateIndex >= 0 &&
                  visibleCandidates.length > 0
                ) {
                  event.preventDefault();
                  const pick = visibleCandidates[activeCandidateIndex];
                  if (pick) {
                    jumpToPath(pick.path);
                  }
                }
              }}
            />
            <button
              type="button"
              className="lunac-file-picker__patharrow"
              aria-label="路径候选"
              aria-haspopup="listbox"
              aria-expanded={pathOpen}
              title="最近与常用路径"
              onClick={() => {
                setPathOpen((current) => !current);
                setPathIndex(0);
              }}
            >
              <ChevronDownIcon />
            </button>
            <button
              type="submit"
              className="lunac-file-picker__gobtn"
              aria-label="前往"
              title="前往"
            >
              <GoIcon />
            </button>
            {pathOpen && visibleCandidates.length > 0 ? (
              <div className="lunac-file-picker__pathmenu" role="listbox" aria-label="路径候选">
                {visibleCandidates.map((item, index) => (
                  <button
                    key={`${item.kind}:${item.path}`}
                    type="button"
                    role="option"
                    aria-selected={index === activeCandidateIndex}
                    className="lunac-file-picker__pathitem"
                    data-active={index === activeCandidateIndex ? "true" : "false"}
                    title={item.path}
                    onMouseEnter={() => setPathIndex(index)}
                    onClick={() => jumpToPath(item.path)}
                  >
                    <span className="lunac-file-picker__pathitemicon">
                      {item.kind === "drive" ? <DriveIcon size={13} /> : <FolderIcon size={13} />}
                    </span>
                    <span className="lunac-file-picker__pathitemlabel">{item.label}</span>
                    <span className="lunac-file-picker__pathitempath">{item.path}</span>
                  </button>
                ))}
              </div>
            ) : null}
          </form>
          <div className="lunac-file-picker__searchbar">
            <span className="lunac-file-picker__searchicon">
              <SearchIcon />
            </span>
            <input
              type="search"
              value={query}
              placeholder="搜索当前目录..."
              aria-label="筛选文件"
              onChange={(event) => setQuery(event.target.value)}
            />
          </div>
        </div>

        <div className="lunac-file-picker__filterbar">
          <span className="lunac-file-picker__filterlabel">文件类型</span>
          <div
            className="lunac-file-picker__dropdown"
            onPointerDown={(event) => event.stopPropagation()}
          >
            <button
              type="button"
              className="lunac-file-picker__dropdownbtn"
              aria-haspopup="listbox"
              aria-expanded={typeOpen}
              aria-label="文件类型"
              onClick={() => setTypeOpen((open2) => !open2)}
            >
              <span>{typeLabel}</span>
              <ChevronDownIcon />
            </button>
            {typeOpen ? (
              <div className="lunac-file-picker__dropdownmenu" role="listbox" aria-label="文件类型选项">
                {FILE_TYPES.map((item) => (
                  <button
                    key={item.key}
                    type="button"
                    role="option"
                    aria-selected={item.key === typeKey}
                    className="lunac-file-picker__dropdownitem"
                    data-active={item.key === typeKey ? "true" : "false"}
                    onClick={() => {
                      setTypeKey(item.key);
                      setTypeOpen(false);
                    }}
                  >
                    <span>{item.label}</span>
                    {item.key === typeKey ? <CheckIcon /> : null}
                  </button>
                ))}
              </div>
            ) : null}
          </div>
          <span className="lunac-file-picker__spacer" />
          <div className="lunac-file-picker__viewgroup" role="group" aria-label="视图模式">
            {VIEW_MODES.map((item) => (
              <button
                key={item.key}
                type="button"
                className="lunac-file-picker__viewbtn"
                aria-label={`${item.label}视图`}
                aria-pressed={viewMode === item.key}
                title={item.label}
                data-active={viewMode === item.key ? "true" : "false"}
                onClick={() => setViewMode(item.key)}
              >
                {viewModeIcon(item.key)}
              </button>
            ))}
          </div>
          <div
            className="lunac-file-picker__dropdown"
            onPointerDown={(event) => event.stopPropagation()}
          >
            <button
              type="button"
              className="lunac-file-picker__dropdownbtn"
              aria-haspopup="menu"
              aria-expanded={sortOpen}
              aria-label="排序方式"
              onClick={() => setSortOpen((current) => !current)}
            >
              <SortIcon />
              <span>
                {(SORT_FIELDS.find((item) => item.key === sortField) ?? SORT_FIELDS[0]).label} ·
                {sortDir === "asc" ? "升序" : "降序"}
              </span>
            </button>
            {sortOpen ? (
              <div
                className="lunac-file-picker__dropdownmenu lunac-file-picker__dropdownmenu--right"
                role="menu"
                aria-label="排序选项"
              >
                {SORT_FIELDS.map((item) => (
                  <button
                    key={item.key}
                    type="button"
                    role="menuitemradio"
                    aria-checked={sortField === item.key}
                    className="lunac-file-picker__dropdownitem"
                    data-active={sortField === item.key ? "true" : "false"}
                    onClick={() => applySort(item.key)}
                  >
                    <span>{item.label}</span>
                    {sortField === item.key ? (
                      sortDir === "asc" ? <ArrowUpIcon /> : <ArrowDownIcon />
                    ) : null}
                  </button>
                ))}
                <div className="lunac-file-picker__menusep" />
                {(["asc", "desc"] as FilePickerSortDir[]).map((dir) => (
                  <button
                    key={dir}
                    type="button"
                    role="menuitemradio"
                    aria-checked={sortDir === dir}
                    className="lunac-file-picker__dropdownitem"
                    data-active={sortDir === dir ? "true" : "false"}
                    onClick={() => chooseSortDir(dir)}
                  >
                    <span>{dir === "asc" ? "升序" : "降序"}</span>
                    {sortDir === dir ? <CheckIcon /> : null}
                  </button>
                ))}
              </div>
            ) : null}
          </div>
          <span className="lunac-file-picker__stats">
            {folderCount} 个文件夹 · {fileCount} 个文件
          </span>
        </div>

        <div className="lunac-file-picker__body">
          <div
            className="lunac-file-picker__sidebar"
            ref={sidebarRef}
            onKeyDown={(event) => {
              const key = typeAheadKey(event);
              if (!key) {
                return;
              }
              event.preventDefault();
              runTypeAhead(key, sidebarItems, sidebarFocus || null, (id) => {
                setSidebarFocus(id);
                revealInContainer(sidebarRef.current, id);
              });
            }}
          >
            <div className="lunac-file-picker__group">快速访问</div>
            {QUICK_LOCATIONS.map((item) => (
              <button
                key={item.label}
                type="button"
                className="lunac-file-picker__nav"
                title={item.path}
                data-active={path.toLowerCase() === item.path.toLowerCase() ? "true" : "false"}
                data-path={item.path}
                data-focused={sidebarFocus === item.path ? "true" : "false"}
                onClick={() => navigate(item.path)}
              >
                <QuickIcon label={item.label} />
                <span>{item.label}</span>
              </button>
            ))}
            <div className="lunac-file-picker__group">此电脑</div>
            {drives.map((item) => (
              <button
                key={item.path}
                type="button"
                className="lunac-file-picker__nav"
                title={item.path}
                data-active={path.toLowerCase() === item.path.toLowerCase() ? "true" : "false"}
                data-path={item.path}
                data-focused={sidebarFocus === item.path ? "true" : "false"}
                onClick={() => navigate(item.path)}
              >
                <DriveIcon />
                <span>{item.label}</span>
              </button>
            ))}
            {quickPaths.length > 0 ? (
              <>
                <div className="lunac-file-picker__group">工作区</div>
                {quickPaths.map((item) => (
                  <button
                    key={item.path}
                    type="button"
                    className="lunac-file-picker__nav"
                    title={item.path}
                    data-active={path.toLowerCase() === item.path.toLowerCase() ? "true" : "false"}
                    data-path={item.path}
                    data-focused={sidebarFocus === item.path ? "true" : "false"}
                    onClick={() => navigate(item.path)}
                  >
                    <FolderIcon />
                    <span>{item.label}</span>
                  </button>
                ))}
              </>
            ) : null}
          </div>

          <div className="lunac-file-picker__listwrap">
            {mkdirOpen ? (
              <div className="lunac-file-picker__mkdir-bar" role="region" aria-label="新建文件夹">
                <input
                  type="text"
                  autoFocus
                  className="lunac-file-picker__mkdir-input"
                  value={mkdirName}
                  placeholder="输入新文件夹名称…"
                  onChange={(event) => setMkdirName(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key === "Enter") {
                      event.preventDefault();
                      void confirmMkdir();
                    } else if (event.key === "Escape") {
                      event.preventDefault();
                      setMkdirOpen(false);
                    }
                  }}
                />
                <button
                  type="button"
                  className="lunac-file-picker__mkdir-btn"
                  onClick={() => void confirmMkdir()}
                >
                  创建
                </button>
                <button
                  type="button"
                  className="lunac-file-picker__mkdir-btn"
                  onClick={() => setMkdirOpen(false)}
                >
                  取消
                </button>
              </div>
            ) : null}
            {viewMode === "details" ? (
              <div className="lunac-file-picker__head" role="row">
                {DETAIL_COLUMNS.map((column) => (
                  <button
                    key={column.field}
                    type="button"
                    className="lunac-file-picker__headbtn"
                    aria-label={`按${column.label}排序`}
                    data-active={sortField === column.field ? "true" : "false"}
                    onClick={() => applySort(column.field)}
                  >
                    <span>{column.label}</span>
                    {sortField === column.field ? (
                      sortDir === "asc" ? <ArrowUpIcon size={10} /> : <ArrowDownIcon size={10} />
                    ) : null}
                  </button>
                ))}
              </div>
            ) : null}
            <div
              className="lunac-file-picker__list"
              data-view={viewMode}
              role="listbox"
              aria-multiselectable={multiSelect}
              tabIndex={-1}
              ref={listRef}
              onContextMenu={(event) => openContextMenu(event, null)}
              onKeyDown={(event) => {
                const target = event.target as HTMLElement | null;
                const tag = target?.tagName;
                if (tag === "INPUT" || tag === "TEXTAREA" || target?.isContentEditable) {
                  return;
                }
                if ((event.key === "a" || event.key === "A") && event.ctrlKey) {
                  event.preventDefault();
                  selectAll();
                  return;
                }
                const key = typeAheadKey(event);
                if (!key) {
                  return;
                }
                event.preventDefault();
                runTypeAhead(
                  key,
                  entries.map((entry) => ({ id: entry.path, name: entry.name })),
                  activePath || null,
                  (id) => {
                    const hit = entries.find((entry) => entry.path === id);
                    if (!hit) {
                      return;
                    }
                    selectSingle(hit);
                    revealInContainer(listRef.current, id);
                  },
                );
              }}
            >
            {parent ? (
              <div
                className="lunac-file-picker__row lunac-file-picker__row--parent"
                role="button"
                tabIndex={0}
                aria-label="上一级"
                onClick={() => navigate(parent)}
                onAuxClick={(event) => {
                  if (event.button === 1) {
                    event.preventDefault();
                    openInNewTab(parent);
                  }
                }}
                onMouseDown={(event) => {
                  if (event.button === 1) {
                    event.preventDefault();
                    openInNewTab(parent);
                  }
                }}
                onKeyDown={(event) => {
                  if (event.key === "Enter") {
                    event.preventDefault();
                    navigate(parent);
                  }
                }}
              >
                <span className="lunac-file-picker__icon">
                  <FolderIcon />
                </span>
                <span className="lunac-file-picker__rowtext">
                  <span className="lunac-file-picker__name">..</span>
                  <span className="lunac-file-picker__sub">上一级</span>
                </span>
              </div>
            ) : null}
            {permissionDenied ? (
              <div className="lunac-file-picker__permission" role="alert" aria-label="权限不足">
                <span className="lunac-file-picker__permission-title">
                  <span className="lunac-file-picker__permission-icon">
                    <ShieldIcon />
                  </span>
                  该文件夹受 Windows 系统权限保护
                </span>
                <span className="lunac-file-picker__permission-hint">
                  {error || "无法读取目录：PERMISSION_DENIED（os error 5）"}
                </span>
                <span className="lunac-file-picker__permission-path">{displayPath}</span>
                <button
                  type="button"
                  className="lunac-file-picker__primary"
                  onClick={useNativePicker}
                >
                  使用系统资源选择器
                </button>
              </div>
            ) : null}
            {rows}
            </div>
            <span
              className="lunac-file-picker__capsule"
              data-visible={capsule ? "true" : "false"}
              aria-hidden="true"
            >
              {capsule}
            </span>
          </div>

          <div className="lunac-file-picker__preview" aria-label="预览">
            {!activeEntry ? (
              <div className="lunac-file-picker__preview-empty">选择文件或文件夹以预览</div>
            ) : activeEntry.isDir ? (
              <div className="lunac-file-picker__preview-body">
                <span className="lunac-file-picker__preview-icon">
                  <FolderIcon size={38} />
                </span>
                <span className="lunac-file-picker__preview-name">{activeEntry.name}</span>
                <span className="lunac-file-picker__preview-meta">{activeEntry.path}</span>
                <span className="lunac-file-picker__preview-meta">
                  {formatTime(activeEntry.modified) || "修改时间未知"}
                </span>
              </div>
            ) : (
              <div className="lunac-file-picker__preview-body">
                {preview.status === "loading" ? (
                  <span className="lunac-file-picker__preview-meta">正在加载预览...</span>
                ) : preview.status === "ready" && preview.kind === "image" ? (
                  <img
                    className="lunac-file-picker__thumb"
                    alt={activeEntry.name}
                    src={preview.content}
                  />
                ) : preview.status === "ready" && preview.kind === "text" ? (
                  <pre className="lunac-file-picker__snippet">
                    {preview.content.slice(0, TEXT_PREVIEW_LIMIT)}
                  </pre>
                ) : (
                  <span className="lunac-file-picker__preview-icon">
                    <FileIcon size={36} />
                  </span>
                )}
                <span className="lunac-file-picker__preview-name">{activeEntry.name}</span>
                <span className="lunac-file-picker__preview-meta">
                  {formatSize(activeEntry.size) || "大小未知"}
                </span>
                <span className="lunac-file-picker__preview-meta">
                  {formatTime(activeEntry.modified) || "修改时间未知"}
                </span>
                <span className="lunac-file-picker__preview-path">{activeEntry.path}</span>
              </div>
            )}
          </div>
        </div>

        <div className="lunac-file-picker__foot">
          <span className="lunac-file-picker__selection">{statusText}</span>
          {notice ? <span className="lunac-file-picker__stats">{notice}</span> : null}
          <span className="lunac-file-picker__spacer" />
          {allowCurrentFolder ? (
            <button
              type="button"
              className="lunac-file-picker__attach"
              onClick={() => {
                onAttach([
                  {
                    name: crumbs[crumbs.length - 1] ?? path,
                    path,
                    isDir: true,
                  },
                ]);
                onClose();
              }}
            >
              选择当前文件夹
            </button>
          ) : null}
          <button type="button" className="lunac-v2-modal__close" onClick={onClose}>
            取消
          </button>
          <button
            type="button"
            className="lunac-file-picker__primary"
            disabled={primaryDisabled}
            onClick={confirm}
          >
            {primaryLabel}
          </button>
        </div>
      </div>
      {menu ? (
        <div
          className="lunac-file-picker__menu"
          role="menu"
          aria-label="文件操作"
          style={{ left: `${menu.x}px`, top: `${menu.y}px` }}
          onPointerDown={(event) => event.stopPropagation()}
          onClick={(event) => event.stopPropagation()}
          onContextMenu={(event) => event.preventDefault()}
          ref={rootRef}
        >
          <button
            type="button"
            role="menuitem"
            className="lunac-file-picker__menuitem"
            disabled={!menu.target}
            onClick={() => void runOpen(menu.target)}
          >
            <span className="lunac-file-picker__menuicon">
              <OpenIcon />
            </span>
            打开
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-file-picker__menuitem"
            disabled={!menu.target}
            onClick={() => void runReveal(menu.target)}
          >
            <span className="lunac-file-picker__menuicon">
              <RevealIcon />
            </span>
            在资源管理器中打开
          </button>
          <div className="lunac-file-picker__menusep" />
          <button
            type="button"
            role="menuitem"
            className="lunac-file-picker__menuitem"
            disabled={!menu.target}
            onClick={() => void runCopyPaths(menu.target)}
          >
            <span className="lunac-file-picker__menuicon">
              <LinkIcon />
            </span>
            复制路径
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-file-picker__menuitem"
            disabled={!menu.target}
            onClick={() => runClip(menu.target, "copy")}
          >
            <span className="lunac-file-picker__menuicon">
              <CopyIcon />
            </span>
            复制
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-file-picker__menuitem"
            disabled={!menu.target}
            onClick={() => runClip(menu.target, "cut")}
          >
            <span className="lunac-file-picker__menuicon">
              <CutIcon />
            </span>
            剪切
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-file-picker__menuitem"
            disabled={!clipboard || !displayPath}
            onClick={() => void runPaste()}
          >
            <span className="lunac-file-picker__menuicon">
              <PasteIcon />
            </span>
            粘贴
          </button>
          <div className="lunac-file-picker__menusep" />
          <button
            type="button"
            role="menuitem"
            className="lunac-file-picker__menuitem"
            disabled={!displayPath}
            onClick={() => {
              setMenu(null);
              setMkdirName("新建文件夹");
              setMkdirOpen(true);
            }}
          >
            <span className="lunac-file-picker__menuicon">
              <FolderIcon size={14} />
            </span>
            新建文件夹
          </button>
          <div className="lunac-file-picker__menusep" />
          <button
            type="button"
            role="menuitem"
            className="lunac-file-picker__menuitem lunac-file-picker__menuitem--danger"
            disabled={!menu.target}
            onClick={() => void runDelete(menu.target)}
          >
            <span className="lunac-file-picker__menuicon">
              <TrashIcon />
            </span>
            删除
          </button>
        </div>
      ) : null}
    </div>
  );
}
