/**
 * Preview tab bar (EM-12): draggable reorder, close buttons, permanent
 * workspace tab and a persistent active tab.
 */

import { useRef } from "react";

export type PreviewTabKind = "workspace" | "file" | "app" | "url";

export interface PreviewTab {
  id: string;
  title: string;
  kind: PreviewTabKind;
  target?: string;
}

export interface TabBarProps {
  tabs: PreviewTab[];
  activeTabId: string;
  onSelect: (id: string) => void;
  onClose: (id: string) => void;
  onReorder: (from: number, to: number) => void;
}

export function tabTitleFromPath(path: string): string {
  const parts = path.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

/** Reorder while keeping the workspace tab pinned at index 0. */
export function reorderPreviewTabs(
  tabs: readonly PreviewTab[],
  from: number,
  to: number,
): PreviewTab[] {
  if (
    from === to ||
    from < 0 ||
    to < 0 ||
    from >= tabs.length ||
    to >= tabs.length ||
    tabs[from].kind === "workspace" ||
    tabs[to].kind === "workspace"
  ) {
    return [...tabs];
  }
  const next = [...tabs];
  const [moved] = next.splice(from, 1);
  next.splice(to, 0, moved);
  const workspaceIndex = next.findIndex((tab) => tab.kind === "workspace");
  if (workspaceIndex > 0) {
    const [workspace] = next.splice(workspaceIndex, 1);
    next.unshift(workspace);
  }
  return next;
}

export function TabBar({ tabs, activeTabId, onSelect, onClose, onReorder }: TabBarProps) {
  const dragFrom = useRef<number | null>(null);
  return (
    <div className="lunac-preview-tabs" role="tablist" aria-label="预览标签">
      {tabs.map((tab, index) => (
        <div
          key={tab.id}
          role="tab"
          tabIndex={0}
          draggable={tab.kind !== "workspace"}
          aria-selected={tab.id === activeTabId}
          aria-label={tab.title}
          className="lunac-preview-tab"
          data-tab-id={tab.id}
          data-kind={tab.kind}
          data-active={tab.id === activeTabId ? "true" : "false"}
          onClick={() => onSelect(tab.id)}
          onKeyDown={(event) => {
            if (event.key === "Enter" || event.key === " ") {
              event.preventDefault();
              onSelect(tab.id);
            }
          }}
          onDragStart={(event) => {
            dragFrom.current = index;
            event.dataTransfer?.setData("text/plain", String(index));
            (event.currentTarget as HTMLElement).dataset.dragIndex = String(index);
          }}
          onDragOver={(event) => event.preventDefault()}
          onDrop={(event) => {
            event.preventDefault();
            const raw =
              dragFrom.current !== null
                ? String(dragFrom.current)
                : event.dataTransfer?.getData("text/plain") ??
                  (event.currentTarget as HTMLElement).dataset.dragIndex ??
                  "";
            const from = Number.parseInt(raw, 10);
            if (Number.isInteger(from) && from !== index) {
              onReorder(from, index);
            }
            dragFrom.current = null;
          }}
        >
          <span className="lunac-preview-tab__title">{tab.title}</span>
          {tab.kind === "workspace" ? null : (
            <button
              type="button"
              className="lunac-preview-tab__close"
              aria-label={`关闭 ${tab.title}`}
              onClick={(event) => {
                event.stopPropagation();
                onClose(tab.id);
              }}
            >
              ×
            </button>
          )}
        </div>
      ))}
    </div>
  );
}
