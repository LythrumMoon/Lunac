/**
 * Listing rows (details / list / grid layouts), the loading / error / empty
 * notes and the drag-move wiring: rows are drag sources, folder rows are drop
 * targets. Drop state itself lives in the picker shell.
 */

import { FileIcon, FolderIcon } from "./icons";
import { extensionOf, formatSize, formatTime } from "./pathUtils";
import type { FilePickerEntry, FilePickerViewMode } from "./types";

export interface FilePickerRowsProps {
  entries: readonly FilePickerEntry[];
  selected: ReadonlyMap<string, FilePickerEntry>;
  activePath: string;
  viewMode: FilePickerViewMode;
  dragDropTarget: string | null;
  loading: boolean;
  error: string;
  permissionDenied: boolean;
  visible: boolean;
  onDragStartPaths: (paths: string[]) => void;
  onDragEnd: () => void;
  onDragOverPath: (path: string) => void;
  onDragLeavePath: (path: string) => void;
  onDropOnFolder: (path: string) => void;
  onEntryClick: (entry: FilePickerEntry, modifier: { ctrl: boolean; shift: boolean }) => void;
  onOpenEntry: (entry: FilePickerEntry) => void;
  onOpenTab: (path: string) => void;
  onContextMenu: (event: React.MouseEvent, entry: FilePickerEntry) => void;
  onEntryKeyDown: (event: React.KeyboardEvent, entry: FilePickerEntry) => void;
}

export function FilePickerRows({
  entries,
  selected,
  activePath,
  viewMode,
  dragDropTarget,
  loading,
  error,
  permissionDenied,
  visible,
  onDragStartPaths,
  onDragEnd,
  onDragOverPath,
  onDragLeavePath,
  onDropOnFolder,
  onEntryClick,
  onOpenEntry,
  onOpenTab,
  onContextMenu,
  onEntryKeyDown,
}: FilePickerRowsProps) {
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
          try {
            event.dataTransfer.setData("text/plain", list.join("\n"));
            event.dataTransfer.effectAllowed = "move";
          } catch {
            // Ignore in synthetic drag events.
          }
          onDragStartPaths(list);
        }}
        onDragEnd={() => onDragEnd()}
        onDragOver={(event) => {
          if (!entry.isDir) return;
          event.preventDefault();
          event.dataTransfer.dropEffect = "move";
          onDragOverPath(entry.path);
        }}
        onDragLeave={() => onDragLeavePath(entry.path)}
        onDrop={(event) => {
          if (!entry.isDir) return;
          event.preventDefault();
          event.stopPropagation();
          onDropOnFolder(entry.path);
        }}
        onClick={(event) =>
          onEntryClick(entry, { ctrl: event.ctrlKey, shift: event.shiftKey })
        }
        onDoubleClick={() => onOpenEntry(entry)}
        onAuxClick={(event) => {
          if (entry.isDir && event.button === 1) {
            event.preventDefault();
            onOpenTab(entry.path);
          }
        }}
        onMouseDown={(event) => {
          if (entry.isDir && event.button === 1) {
            event.preventDefault();
            onOpenTab(entry.path);
          }
        }}
        onContextMenu={(event) => onContextMenu(event, entry)}
        onKeyDown={(event) => onEntryKeyDown(event, entry)}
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
  return <>{rows}</>;
}
