/**
 * Scrollable listing frame: the details column header, the "new folder" bar,
 * the ".." parent row, the SYSTEM-ACL permission fallback and the floating
 * type-ahead capsule. The entry rows themselves come in as children.
 */

import { ArrowDownIcon, ArrowUpIcon, FolderIcon, ShieldIcon } from "./icons";
import { DETAIL_COLUMNS } from "./constants";
import { FilePickerMkdirBar } from "./FilePickerMkdirBar";
import type {
  FilePickerSortDir,
  FilePickerSortField,
  FilePickerViewMode,
} from "./types";

export interface FilePickerListPanelProps {
  viewMode: FilePickerViewMode;
  sortField: FilePickerSortField;
  sortDir: FilePickerSortDir;
  onApplySort: (field: FilePickerSortField) => void;
  multiSelect: boolean;
  listRef: React.RefObject<HTMLDivElement | null>;
  onListContextMenu: (event: React.MouseEvent) => void;
  onListKeyDown: (event: React.KeyboardEvent<HTMLDivElement>) => void;
  parent: string | null;
  onNavigate: (next: string) => void;
  onOpenTab: (path: string) => void;
  permissionDenied: boolean;
  error: string;
  displayPath: string;
  onUseNativePicker: () => void;
  capsule: string;
  mkdirOpen: boolean;
  mkdirName: string;
  onMkdirNameChange: (value: string) => void;
  onMkdirConfirm: () => void;
  onMkdirCancel: () => void;
  children?: React.ReactNode;
}

export function FilePickerListPanel({
  viewMode,
  sortField,
  sortDir,
  onApplySort,
  multiSelect,
  listRef,
  onListContextMenu,
  onListKeyDown,
  parent,
  onNavigate,
  onOpenTab,
  permissionDenied,
  error,
  displayPath,
  onUseNativePicker,
  capsule,
  mkdirOpen,
  mkdirName,
  onMkdirNameChange,
  onMkdirConfirm,
  onMkdirCancel,
  children,
}: FilePickerListPanelProps) {
  return (
    <div className="lunac-file-picker__listwrap">
      {mkdirOpen ? (
        <FilePickerMkdirBar
          name={mkdirName}
          onNameChange={onMkdirNameChange}
          onConfirm={onMkdirConfirm}
          onCancel={onMkdirCancel}
        />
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
              onClick={() => onApplySort(column.field)}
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
        onContextMenu={onListContextMenu}
        onKeyDown={onListKeyDown}
      >
        {parent ? (
          <div
            className="lunac-file-picker__row lunac-file-picker__row--parent"
            role="button"
            tabIndex={0}
            aria-label="上一级"
            onClick={() => onNavigate(parent)}
            onAuxClick={(event) => {
              if (event.button === 1) {
                event.preventDefault();
                onOpenTab(parent);
              }
            }}
            onMouseDown={(event) => {
              if (event.button === 1) {
                event.preventDefault();
                onOpenTab(parent);
              }
            }}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.preventDefault();
                onNavigate(parent);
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
              onClick={onUseNativePicker}
            >
              使用系统资源选择器
            </button>
          </div>
        ) : null}
        {children}
      </div>
      <span
        className="lunac-file-picker__capsule"
        data-visible={capsule ? "true" : "false"}
        aria-hidden="true"
      >
        {capsule}
      </span>
    </div>
  );
}
