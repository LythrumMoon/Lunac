/**
 * Quick-access sidebar: common locations, drive roots and workspace quick paths,
 * with its own type-ahead handler supplied by the picker shell.
 */

import { DriveIcon, FolderIcon, QuickIcon } from "./icons";
import { QUICK_LOCATIONS } from "./constants";
import type { FilePickerQuickPath } from "./types";

export interface FilePickerSidebarProps {
  path: string;
  containerRef: React.RefObject<HTMLDivElement | null>;
  focusId: string;
  drives: readonly FilePickerQuickPath[];
  quickPaths: readonly FilePickerQuickPath[];
  onNavigate: (next: string) => void;
  onKeyDown: (event: React.KeyboardEvent<HTMLDivElement>) => void;
}

export function FilePickerSidebar({
  path,
  containerRef,
  focusId,
  drives,
  quickPaths,
  onNavigate,
  onKeyDown,
}: FilePickerSidebarProps) {
  return (
    <div className="lunac-file-picker__sidebar" ref={containerRef} onKeyDown={onKeyDown}>
      <div className="lunac-file-picker__group">快速访问</div>
      {QUICK_LOCATIONS.map((item) => (
        <button
          key={item.label}
          type="button"
          className="lunac-file-picker__nav"
          title={item.path}
          data-active={path.toLowerCase() === item.path.toLowerCase() ? "true" : "false"}
          data-path={item.path}
          data-focused={focusId === item.path ? "true" : "false"}
          onClick={() => onNavigate(item.path)}
        >
          <QuickIcon label={item.label} />
          <span>{item.label}</span>
        </button>
      ))}
      <div className="lunac-file-picker__group">此电脑</div>
      {drives.map((item) => (
        <button
          key={item.path}
          type="button"
          className="lunac-file-picker__nav"
          title={item.path}
          data-active={path.toLowerCase() === item.path.toLowerCase() ? "true" : "false"}
          data-path={item.path}
          data-focused={focusId === item.path ? "true" : "false"}
          onClick={() => onNavigate(item.path)}
        >
          <DriveIcon />
          <span>{item.label}</span>
        </button>
      ))}
      {quickPaths.length > 0 ? (
        <>
          <div className="lunac-file-picker__group">工作区</div>
          {quickPaths.map((item) => (
            <button
              key={item.path}
              type="button"
              className="lunac-file-picker__nav"
              title={item.path}
              data-active={path.toLowerCase() === item.path.toLowerCase() ? "true" : "false"}
              data-path={item.path}
              data-focused={focusId === item.path ? "true" : "false"}
              onClick={() => onNavigate(item.path)}
            >
              <FolderIcon />
              <span>{item.label}</span>
            </button>
          ))}
        </>
      ) : null}
    </div>
  );
}
