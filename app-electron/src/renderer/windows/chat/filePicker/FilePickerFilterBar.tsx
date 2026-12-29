/**
 * Filter bar: file-type dropdown, view mode switcher, sort dropdown (field plus
 * direction) and the folder/file counters.
 */

import {
  ArrowDownIcon,
  ArrowUpIcon,
  CheckIcon,
  ChevronDownIcon,
  SortIcon,
  viewModeIcon,
} from "./icons";
import { FILE_TYPES, SORT_FIELDS, VIEW_MODES } from "./constants";
import type {
  FilePickerSortDir,
  FilePickerSortField,
  FilePickerViewMode,
} from "./types";

export interface FilePickerFilterBarProps {
  typeKey: string;
  setTypeKey: (key: string) => void;
  typeOpen: boolean;
  setTypeOpen: React.Dispatch<React.SetStateAction<boolean>>;
  viewMode: FilePickerViewMode;
  setViewMode: (mode: FilePickerViewMode) => void;
  sortField: FilePickerSortField;
  sortDir: FilePickerSortDir;
  sortOpen: boolean;
  setSortOpen: React.Dispatch<React.SetStateAction<boolean>>;
  onApplySort: (field: FilePickerSortField) => void;
  onChooseSortDir: (dir: FilePickerSortDir) => void;
  folderCount: number;
  fileCount: number;
}

export function FilePickerFilterBar({
  typeKey,
  setTypeKey,
  typeOpen,
  setTypeOpen,
  viewMode,
  setViewMode,
  sortField,
  sortDir,
  sortOpen,
  setSortOpen,
  onApplySort,
  onChooseSortDir,
  folderCount,
  fileCount,
}: FilePickerFilterBarProps) {
  const typeLabel = (FILE_TYPES.find((item) => item.key === typeKey) ?? FILE_TYPES[0]).label;
  return (
    <div className="lunac-file-picker__filterbar">
      <span className="lunac-file-picker__filterlabel">文件类型</span>
      <div
        className="lunac-file-picker__dropdown"
        onPointerDown={(event) => event.stopPropagation()}
      >
        <button
          type="button"
          className="lunac-file-picker__dropdownbtn"
          aria-haspopup="listbox"
          aria-expanded={typeOpen}
          aria-label="文件类型"
          onClick={() => setTypeOpen((open2) => !open2)}
        >
          <span>{typeLabel}</span>
          <ChevronDownIcon />
        </button>
        {typeOpen ? (
          <div className="lunac-file-picker__dropdownmenu" role="listbox" aria-label="文件类型选项">
            {FILE_TYPES.map((item) => (
              <button
                key={item.key}
                type="button"
                role="option"
                aria-selected={item.key === typeKey}
                className="lunac-file-picker__dropdownitem"
                data-active={item.key === typeKey ? "true" : "false"}
                onClick={() => {
                  setTypeKey(item.key);
                  setTypeOpen(false);
                }}
              >
                <span>{item.label}</span>
                {item.key === typeKey ? <CheckIcon /> : null}
              </button>
            ))}
          </div>
        ) : null}
      </div>
      <span className="lunac-file-picker__spacer" />
      <div className="lunac-file-picker__viewgroup" role="group" aria-label="视图模式">
        {VIEW_MODES.map((item) => (
          <button
            key={item.key}
            type="button"
            className="lunac-file-picker__viewbtn"
            aria-label={`${item.label}视图`}
            aria-pressed={viewMode === item.key}
            title={item.label}
            data-active={viewMode === item.key ? "true" : "false"}
            onClick={() => setViewMode(item.key)}
          >
            {viewModeIcon(item.key)}
          </button>
        ))}
      </div>
      <div
        className="lunac-file-picker__dropdown"
        onPointerDown={(event) => event.stopPropagation()}
      >
        <button
          type="button"
          className="lunac-file-picker__dropdownbtn"
          aria-haspopup="menu"
          aria-expanded={sortOpen}
          aria-label="排序方式"
          onClick={() => setSortOpen((current) => !current)}
        >
          <SortIcon />
          <span>
            {(SORT_FIELDS.find((item) => item.key === sortField) ?? SORT_FIELDS[0]).label} ·
            {sortDir === "asc" ? "升序" : "降序"}
          </span>
        </button>
        {sortOpen ? (
          <div
            className="lunac-file-picker__dropdownmenu lunac-file-picker__dropdownmenu--right"
            role="menu"
            aria-label="排序选项"
          >
            {SORT_FIELDS.map((item) => (
              <button
                key={item.key}
                type="button"
                role="menuitemradio"
                aria-checked={sortField === item.key}
                className="lunac-file-picker__dropdownitem"
                data-active={sortField === item.key ? "true" : "false"}
                onClick={() => onApplySort(item.key)}
              >
                <span>{item.label}</span>
                {sortField === item.key ? (
                  sortDir === "asc" ? <ArrowUpIcon /> : <ArrowDownIcon />
                ) : null}
              </button>
            ))}
            <div className="lunac-file-picker__menusep" />
            {(["asc", "desc"] as FilePickerSortDir[]).map((dir) => (
              <button
                key={dir}
                type="button"
                role="menuitemradio"
                aria-checked={sortDir === dir}
                className="lunac-file-picker__dropdownitem"
                data-active={sortDir === dir ? "true" : "false"}
                onClick={() => onChooseSortDir(dir)}
              >
                <span>{dir === "asc" ? "升序" : "降序"}</span>
                {sortDir === dir ? <CheckIcon /> : null}
              </button>
            ))}
          </div>
        ) : null}
      </div>
      <span className="lunac-file-picker__stats">
        {folderCount} 个文件夹 · {fileCount} 个文件
      </span>
    </div>
  );
}
