/**
 * Right-click context menu, positioned inside the viewport bounds so it never
 * gets clipped at the window edges.
 */

import {
  CopyIcon,
  CutIcon,
  FolderIcon,
  LinkIcon,
  OpenIcon,
  PasteIcon,
  RevealIcon,
  TrashIcon,
} from "./icons";
import type { ContextMenuState, FilePickerEntry } from "./types";

export interface FilePickerContextMenuProps {
  menu: ContextMenuState;
  menuRef: React.RefObject<HTMLDivElement | null>;
  canPaste: boolean;
  canMkdir: boolean;
  onOpen: (target: FilePickerEntry | null) => void;
  onReveal: (target: FilePickerEntry | null) => void;
  onCopyPaths: (target: FilePickerEntry | null) => void;
  onClip: (target: FilePickerEntry | null, mode: "copy" | "cut") => void;
  onPaste: () => void;
  onStartMkdir: () => void;
  onDelete: (target: FilePickerEntry | null) => void;
}

export function FilePickerContextMenu({
  menu,
  menuRef,
  canPaste,
  canMkdir,
  onOpen,
  onReveal,
  onCopyPaths,
  onClip,
  onPaste,
  onStartMkdir,
  onDelete,
}: FilePickerContextMenuProps) {
  return (
    <div
      className="lunac-file-picker__menu"
      role="menu"
      aria-label="文件操作"
      style={{ left: `${menu.x}px`, top: `${menu.y}px` }}
      onPointerDown={(event) => event.stopPropagation()}
      onClick={(event) => event.stopPropagation()}
      onContextMenu={(event) => event.preventDefault()}
      ref={menuRef}
    >
      <button
        type="button"
        role="menuitem"
        className="lunac-file-picker__menuitem"
        disabled={!menu.target}
        onClick={() => void onOpen(menu.target)}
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
        onClick={() => void onReveal(menu.target)}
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
        onClick={() => void onCopyPaths(menu.target)}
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
        onClick={() => onClip(menu.target, "copy")}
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
        onClick={() => onClip(menu.target, "cut")}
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
        disabled={!canPaste}
        onClick={() => void onPaste()}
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
        disabled={!canMkdir}
        onClick={onStartMkdir}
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
        onClick={() => void onDelete(menu.target)}
      >
        <span className="lunac-file-picker__menuicon">
          <TrashIcon />
        </span>
        删除
      </button>
    </div>
  );
}
