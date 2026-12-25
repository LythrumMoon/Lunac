/**
 * The pill dropdown of the floating workspace tree: a combobox that switches
 * the tree category when empty, and live-searches workspace files as soon as
 * the user types. Extracted so `FloatingWorkspaceDrawer.tsx` stays a view
 * shell under the anti-monolith line budget.
 */
import type { RefObject } from "react";
import type { WorkspaceFileEntry } from "./WorkspacePathBar";
import { relativeToWorkspace } from "./WorkspacePathBar";
import type { WorkspaceTreeView } from "./WorkspaceTree";

/** Just the parent folder name — the full path lives in the row's `title`. */
function parentDirLabel(path: string, workspaceRoot: string): string {
  const relative = relativeToWorkspace(path, workspaceRoot) || path;
  const parts = relative.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts.length > 1 ? parts[parts.length - 2] : "";
}

export interface PillCategory {
  key: WorkspaceTreeView;
  label: string;
  meta: string;
}

export interface FloatingTreePopoverProps {
  workspaceRoot: string;
  view: WorkspaceTreeView;
  categories: readonly PillCategory[];
  query: string;
  needle: string;
  results: readonly WorkspaceFileEntry[];
  activeIndex: number;
  searching: boolean;
  inputRef: RefObject<HTMLInputElement | null>;
  onQueryChange: (next: string) => void;
  onKeyDown: (event: React.KeyboardEvent<HTMLInputElement>) => void;
  onActiveIndex: (index: number) => void;
  onApplyView: (next: WorkspaceTreeView) => void;
  onOpenFile: (entry: WorkspaceFileEntry) => void;
}

export function FloatingTreePopover({
  workspaceRoot,
  view,
  categories,
  query,
  needle,
  results,
  activeIndex,
  searching,
  inputRef,
  onQueryChange,
  onKeyDown,
  onActiveIndex,
  onApplyView,
  onOpenFile,
}: FloatingTreePopoverProps) {
  return (
    <div className="lunac-float-tree__pop" data-testid="floating-tree-pop">
      <input
        ref={inputRef}
        className="lunac-float-tree__search"
        type="text"
        value={query}
        placeholder="搜索工作区文件或切换归类…"
        aria-label="搜索工作区文件或切换归类"
        spellCheck={false}
        autoCorrect="off"
        autoCapitalize="off"
        onChange={(event) => onQueryChange(event.target.value)}
        onKeyDown={onKeyDown}
      />
      {needle ? (
        <div className="lunac-float-tree__list" role="listbox" aria-label="搜索结果">
          {results.length === 0 ? (
            <div className="lunac-float-tree__empty">
              {searching ? "搜索中…" : "没有匹配的文件"}
            </div>
          ) : (
            results.map((entry, index) => (
              <button
                key={entry.path}
                type="button"
                role="option"
                aria-selected={index === activeIndex}
                className="lunac-float-tree__option"
                data-active={index === activeIndex ? "true" : "false"}
                title={entry.path}
                onMouseEnter={() => onActiveIndex(index)}
                onClick={() => onOpenFile(entry)}
              >
                <span className="lunac-float-tree__option-name">{entry.name}</span>
                <span className="lunac-float-tree__option-path" aria-hidden="true">
                  {parentDirLabel(entry.path, workspaceRoot)}
                </span>
              </button>
            ))
          )}
        </div>
      ) : (
        <div className="lunac-float-tree__list" role="listbox" aria-label="归类">
          {categories.map((category) => (
            <button
              key={category.key}
              type="button"
              role="option"
              aria-selected={view === category.key}
              className="lunac-float-tree__option"
              data-active={view === category.key ? "true" : "false"}
              onClick={() => onApplyView(category.key)}
            >
              <span className="lunac-float-tree__option-name">{category.label}</span>
              <span className="lunac-float-tree__option-size">{category.meta}</span>
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

export default FloatingTreePopover;
