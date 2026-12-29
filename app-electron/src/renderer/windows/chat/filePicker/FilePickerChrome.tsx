/**
 * Window chrome for the picker: the folder tab bar on top (middle click opens a
 * folder in a new tab) and the footer with the confirm actions.
 */

import { CloseIcon, FolderIcon } from "./icons";
import { folderNameOf, normalizeDisplayPath } from "./pathUtils";
import type { ExplorerTab } from "./types";

export interface FilePickerTabBarProps {
  tabs: readonly ExplorerTab[];
  activeTabId: number;
  onSwitchTab: (id: number) => void;
  onCloseTab: (id: number) => void;
  onClose: () => void;
}

export function FilePickerTabBar({
  tabs,
  activeTabId,
  onSwitchTab,
  onCloseTab,
  onClose,
}: FilePickerTabBarProps) {
  return (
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
            onClick={() => onSwitchTab(tab.id)}
            onMouseDown={(event) => {
              if (event.button === 1) {
                event.preventDefault();
                onCloseTab(tab.id);
              }
            }}
            onAuxClick={(event) => {
              if (event.button === 1) {
                event.preventDefault();
                onCloseTab(tab.id);
              }
            }}
            onKeyDown={(event) => {
              if (event.key === "Enter" || event.key === " ") {
                event.preventDefault();
                onSwitchTab(tab.id);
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
                  onCloseTab(tab.id);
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
  );
}

export interface FilePickerFooterProps {
  statusText: string;
  notice: string;
  allowCurrentFolder: boolean;
  primaryLabel: string;
  primaryDisabled: boolean;
  onChooseCurrentFolder: () => void;
  onCancel: () => void;
  onConfirm: () => void;
}

export function FilePickerFooter({
  statusText,
  notice,
  allowCurrentFolder,
  primaryLabel,
  primaryDisabled,
  onChooseCurrentFolder,
  onCancel,
  onConfirm,
}: FilePickerFooterProps) {
  return (
    <div className="lunac-file-picker__foot">
      <span className="lunac-file-picker__selection">{statusText}</span>
      {notice ? <span className="lunac-file-picker__stats">{notice}</span> : null}
      <span className="lunac-file-picker__spacer" />
      {allowCurrentFolder ? (
        <button
          type="button"
          className="lunac-file-picker__attach"
          onClick={onChooseCurrentFolder}
        >
          选择当前文件夹
        </button>
      ) : null}
      <button type="button" className="lunac-v2-modal__close" onClick={onCancel}>
        取消
      </button>
      <button
        type="button"
        className="lunac-file-picker__primary"
        disabled={primaryDisabled}
        onClick={onConfirm}
      >
        {primaryLabel}
      </button>
    </div>
  );
}
