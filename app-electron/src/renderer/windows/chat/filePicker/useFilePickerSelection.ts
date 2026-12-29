/**
 * Explorer-style selection model for the file picker: plain click single
 * selects, Ctrl+Click toggles, Shift+Click extends from the anchor and Ctrl+A
 * selects the whole view. Folders behave exactly like files.
 */

import { useCallback } from "react";

import { splitPath } from "./pathUtils";
import type { FilePickerEntry } from "./types";

export interface FilePickerSelectionOptions {
  entries: readonly FilePickerEntry[];
  selected: ReadonlyMap<string, FilePickerEntry>;
  activeEntry: FilePickerEntry | null;
  path: string;
  allowFolders: boolean;
  directoryMode: boolean;
  hideChooseCurrentButton: boolean;
  anchorRef: React.MutableRefObject<string>;
  setSelected: React.Dispatch<React.SetStateAction<Map<string, FilePickerEntry>>>;
  setActivePath: (path: string) => void;
  navigate: (next: string) => void;
  onAttach: (entries: FilePickerEntry[]) => void;
  onClose: () => void;
}

export function useFilePickerSelection(options: FilePickerSelectionOptions) {
  const {
    entries,
    selected,
    activeEntry,
    path,
    allowFolders,
    directoryMode,
    hideChooseCurrentButton,
    anchorRef,
    setSelected,
    setActivePath,
    navigate,
    onAttach,
    onClose,
  } = options;

  /** Plain click: replace the selection with exactly this item. */
  const selectSingle = useCallback(
    (entry: FilePickerEntry) => {
      setActivePath(entry.path);
      anchorRef.current = entry.path;
      setSelected(new Map([[entry.path, entry]]));
    },
    [anchorRef, setActivePath, setSelected],
  );

  /** Ctrl+Click: toggle one item in or out of the selection. */
  const toggleEntry = useCallback(
    (entry: FilePickerEntry) => {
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
    },
    [anchorRef, setActivePath, setSelected],
  );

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
    [anchorRef, entries, selectSingle, setActivePath, setSelected],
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
    [allowFolders, directoryMode, navigate, onAttach, onClose, selectSingle, setActivePath],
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
  }, [anchorRef, entries, setActivePath, setSelected]);

  return {
    selectSingle,
    toggleEntry,
    selectRange,
    handleEntryClick,
    toggle,
    openEntry,
    confirm,
    selectAll,
  };
}
