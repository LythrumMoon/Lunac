/**
 * Pure path helpers: display normalisation, candidate filtering, type-ahead,
 * permission classification, entry formatting and sorting.
 */

import { FILE_TYPES, IMAGE_EXT, PATH_CANDIDATE_LIMIT } from "./constants";
import type {
  FilePickerEntry,
  FilePickerQuickPath,
  FilePickerSortDir,
  FilePickerSortField,
  PathCandidate,
} from "./types";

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

export function canonicalCandidateKey(rawPath: string): string {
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
export function revealInContainer(container: HTMLElement | null, id: string): void {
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

export function splitPath(path: string): string[] {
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

export function joinPath(dir: string, name: string): string {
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

export function formatSize(size: number | undefined): string {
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

export function formatTime(value: number | undefined): string {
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

export function extensionOf(name: string): string {
  const index = name.lastIndexOf(".");
  if (index <= 0 || index === name.length - 1) {
    return "";
  }
  return name.slice(index + 1).toLowerCase();
}

export function isImageName(name: string): boolean {
  return IMAGE_EXT.includes(extensionOf(name));
}

/**
 * Group comparator used inside one folders-or-files bucket; the caller keeps
 * folders ahead of files regardless of the requested direction.
 */
export function compareEntries(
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

/**
 * Applies the active type filter and search text, then orders folders ahead of
 * files and sorts each bucket with the caller's field/direction.
 */
export function filterPickerEntries(
  allEntries: readonly FilePickerEntry[],
  options: {
    typeKey: string;
    query: string;
    sortField: FilePickerSortField;
    sortDir: FilePickerSortDir;
  },
): FilePickerEntry[] {
  const { typeKey, query, sortField, sortDir } = options;
  const type = FILE_TYPES.find((item) => item.key === typeKey) ?? FILE_TYPES[0];
  const needle = query.trim().toLowerCase();
  return [...allEntries]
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
}

/**
 * Candidate pool for the path bar: visited history, quick paths, drive roots
 * and the folders of the directory being browsed.
 */
export function collectPathCandidates(sources: {
  history: readonly string[];
  quickPaths: readonly FilePickerQuickPath[];
  listingQuick: readonly FilePickerQuickPath[];
  drives: readonly FilePickerQuickPath[];
  entries: readonly FilePickerEntry[];
}): PathCandidate[] {
  const list: PathCandidate[] = [];
  for (const item of sources.history) {
    list.push({ path: item, label: folderNameOf(item), kind: "history" });
  }
  for (const item of sources.quickPaths) {
    list.push({ path: item.path, label: item.label, kind: "quick" });
  }
  for (const item of sources.listingQuick) {
    list.push({ path: item.path, label: item.label, kind: "quick" });
  }
  for (const item of sources.drives) {
    list.push({ path: item.path, label: item.label, kind: "drive" });
  }
  for (const entry of sources.entries) {
    if (entry.isDir) {
      list.push({ path: entry.path, label: entry.name, kind: "child" });
    }
  }
  return list;
}
