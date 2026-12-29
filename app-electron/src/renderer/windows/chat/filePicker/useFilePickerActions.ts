/**
 * Filesystem action callbacks for the file picker: open / reveal / copy / cut /
 * paste / delete / drag-move / mkdir plus the native-dialog fallback. Every
 * mutation rides the daemon bridge and refreshes the listing when it settles.
 */

import { useCallback } from "react";

import { postDaemon } from "./fsBridge";
import { folderNameOf, joinPath, normalizeDisplayPath } from "./pathUtils";
import type { ClipboardState, ContextMenuState, FilePickerEntry } from "./types";

export interface FilePickerActionsOptions {
  /** Directory currently shown, used as the paste / mkdir target. */
  path: string;
  entries: readonly FilePickerEntry[];
  selected: ReadonlyMap<string, FilePickerEntry>;
  clipboard: ClipboardState | null;
  directoryMode: boolean;
  multiSelect: boolean;
  pickMode?: "file" | "directory";
  mkdirName: string;
  anchorRef: React.MutableRefObject<string>;
  setMenu: (next: ContextMenuState | null) => void;
  setClipboard: React.Dispatch<React.SetStateAction<ClipboardState | null>>;
  setNotice: (text: string) => void;
  setSelected: React.Dispatch<React.SetStateAction<Map<string, FilePickerEntry>>>;
  setActivePath: (path: string) => void;
  setReloadToken: React.Dispatch<React.SetStateAction<number>>;
  setMkdirOpen: (open: boolean) => void;
  setMkdirName: (name: string) => void;
  navigate: (next: string) => void;
  onClose: () => void;
  onAttach: (entries: FilePickerEntry[]) => void;
}

export function useFilePickerActions(options: FilePickerActionsOptions) {
  const {
    path,
    entries,
    selected,
    clipboard,
    directoryMode,
    multiSelect,
    pickMode,
    mkdirName,
    anchorRef,
    setMenu,
    setClipboard,
    setNotice,
    setSelected,
    setActivePath,
    setReloadToken,
    setMkdirOpen,
    setMkdirName,
    navigate,
    onClose,
    onAttach,
  } = options;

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
    [navigate, setMenu],
  );

  const runReveal = useCallback(
    async (target: FilePickerEntry | null) => {
      setMenu(null);
      if (!target) {
        return;
      }
      try {
        await postDaemon("/api/core/fs/reveal", { path: target.path });
      } catch {
        // Best effort.
      }
    },
    [setMenu],
  );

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
    [menuTargets, setMenu, setNotice],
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
    [menuTargets, setClipboard, setMenu, setNotice],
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
  }, [clipboard, path, setClipboard, setMenu, setNotice, setReloadToken]);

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
    [anchorRef, menuTargets, setActivePath, setMenu, setNotice, setReloadToken, setSelected],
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
    [setNotice, setReloadToken],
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
  }, [mkdirName, path, setMkdirName, setMkdirOpen, setNotice, setReloadToken]);

  return {
    menuTargets,
    runOpen,
    runReveal,
    runCopyPaths,
    runClip,
    runPaste,
    runDelete,
    useNativePicker,
    moveDraggedTo,
    confirmMkdir,
  };
}
