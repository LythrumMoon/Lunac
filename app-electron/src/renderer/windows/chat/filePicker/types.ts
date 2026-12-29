/**
 * Shared types for the custom Explorer-style file picker.
 */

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

export interface ExplorerTab {
  id: number;
  path: string;
  history: string[];
}

export interface ContextMenuState {
  x: number;
  y: number;
  target: FilePickerEntry | null;
  /** True when the menu was opened on empty space (only paste applies). */
  blank: boolean;
}

export interface ClipboardState {
  mode: "copy" | "cut";
  entries: FilePickerEntry[];
}
