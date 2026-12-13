/**
 * Standalone "how should this folder be added" dialog for the music plugin.
 *
 * Picking a folder is ambiguous: it may top up the current library, become a
 * brand new playlist, or replace everything. The host owns the scanning, so
 * this component only reports the chosen mode.
 */

import { useEffect } from "react";

import "../../styles/playlistModals.css";

export type AddFolderMode = "append" | "new_playlist" | "replace";

export interface AddFolderModeModalProps {
  open: boolean;
  folderPath: string;
  onPick: (mode: AddFolderMode) => void;
  onClose: () => void;
}

interface ModeOption {
  mode: AddFolderMode;
  label: string;
  hint: string;
}

const MODE_OPTIONS: ModeOption[] = [
  {
    mode: "append",
    label: "从选中文件夹补充歌曲",
    hint: "保留现有曲库，仅补充该文件夹内的歌曲",
  },
  {
    mode: "new_playlist",
    label: "将选中的文件夹做成新歌单",
    hint: "扫描歌曲创建新歌单并进入歌单编辑界面",
  },
  {
    mode: "replace",
    label: "选中文件夹替换全部歌曲",
    hint: "使用该文件夹的歌曲替换当前全部曲目",
  },
];

export function AddFolderModeModal({ open, folderPath, onPick, onClose }: AddFolderModeModalProps) {
  useEffect(() => {
    if (!open) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [open, onClose]);

  if (!open) {
    return null;
  }

  return (
    <div className="lunac-music__pe-backdrop" onClick={onClose}>
      <div
        className="lunac-music__pe lunac-music__pe--mode"
        role="dialog"
        aria-modal="true"
        aria-label="选择添加方式"
        onClick={(event) => event.stopPropagation()}
      >
        <div className="lunac-music__pe-head">
          <span className="lunac-music__pe-title">选择添加方式</span>
        </div>

        <div className="lunac-music__pe-folderpath" title={folderPath}>
          {folderPath || "未选择文件夹"}
        </div>

        <div className="lunac-music__pe-modes">
          {MODE_OPTIONS.map((option) => (
            <button
              key={option.mode}
              type="button"
              className="lunac-music__pe-mode"
              onClick={() => onPick(option.mode)}
            >
              <span className="lunac-music__pe-modelabel">{option.label}</span>
              <span className="lunac-music__pe-modehint">{option.hint}</span>
            </button>
          ))}
        </div>

        <div className="lunac-music__pe-foot">
          <button
            type="button"
            className="lunac-music__pe-btn lunac-music__pe-btn--ghost"
            onClick={onClose}
          >
            取消
          </button>
        </div>
      </div>
    </div>
  );
}
