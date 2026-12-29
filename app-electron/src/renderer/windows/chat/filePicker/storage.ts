/**
 * localStorage persistence for the picker view mode, sort order and path history.
 */

import {
  PATH_HISTORY_LIMIT,
  SORT_FIELDS,
  STORAGE_PATH_HISTORY,
  STORAGE_SORT,
  STORAGE_VIEW_MODE,
  VIEW_MODES,
} from "./constants";
import { normalizeDisplayPath } from "./pathUtils";
import type { FilePickerSort, FilePickerViewMode } from "./types";

export function readStorage(key: string): string {
  try {
    return window.localStorage.getItem(key) ?? "";
  } catch {
    return "";
  }
}

export function writeStorage(key: string, value: string): void {
  try {
    window.localStorage.setItem(key, value);
  } catch {
    // Storage may be unavailable (private mode / disabled) — keep defaults.
  }
}

export function readViewMode(): FilePickerViewMode {
  const raw = readStorage(STORAGE_VIEW_MODE);
  return VIEW_MODES.some((item) => item.key === raw) ? (raw as FilePickerViewMode) : "details";
}

export function readSort(): FilePickerSort {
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
