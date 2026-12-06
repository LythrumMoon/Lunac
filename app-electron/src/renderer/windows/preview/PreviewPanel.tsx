/**
 * Preview shell (EM-12): four top-left hover actions, workspace session tree,
 * draggable tabs and persistent open-tab state across hide/reopen.
 */

import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";

import { HoverRevealButton } from "../../components/HoverRevealButton";
import {
  UniversalSearch,
  UniversalSearchTrigger,
  buildUniversalSearchItems,
  useUniversalSearchShortcut,
  type BuiltinCommandId,
  type ChangeReviewFile,
  type UniversalSearchItem,
} from "../../components/UniversalSearch";
import {
  TabBar,
  reorderPreviewTabs,
  tabTitleFromPath,
  type PreviewTab,
  type PreviewTabKind,
} from "./TabBar";
import { WorkspaceTree, type WorkspaceProject } from "./WorkspaceTree";

export type PreviewAction = "file" | "terminal" | "session" | "sidebar";

export const DEFAULT_PREVIEW_STORAGE_KEY = "lunac.preview.state";
export const WORKSPACE_TAB: PreviewTab = {
  id: "workspace",
  title: "工作区",
  kind: "workspace",
  target: "",
};
const ALLOWED_KINDS: PreviewTabKind[] = ["workspace", "file", "app", "url"];

export interface PreviewTabState {
  tabs: PreviewTab[];
  active: string;
}

function isPreviewTab(value: unknown): value is PreviewTab {
  if (typeof value !== "object" || value === null) {
    return false;
  }
  const record = value as Record<string, unknown>;
  return (
    typeof record.id === "string" &&
    record.id.length > 0 &&
    typeof record.title === "string" &&
    typeof record.kind === "string" &&
    ALLOWED_KINDS.includes(record.kind as PreviewTabKind)
  );
}

/** Encode only rebuildable tabs; workspace is always present. */
export function encodePreviewState(tabs: readonly PreviewTab[], active: string): PreviewTabState {
  const persistable: PreviewTab[] = [];
  for (const tab of tabs) {
    if (!ALLOWED_KINDS.includes(tab.kind)) {
      continue;
    }
    persistable.push({
      id: tab.id,
      title: tab.title,
      kind: tab.kind,
      target: tab.target ?? "",
    });
  }
  if (!persistable.some((tab) => tab.kind === "workspace")) {
    persistable.unshift({ ...WORKSPACE_TAB });
  }
  const resolved = persistable.some((tab) => tab.id === active) ? active : persistable[0].id;
  return { tabs: persistable, active: resolved };
}

/** Decode saved state, dropping corrupt entries and restoring workspace. */
export function decodePreviewState(value: unknown): PreviewTabState {
  let raw: unknown = value;
  if (typeof value === "string") {
    try {
      raw = JSON.parse(value);
    } catch {
      return { tabs: [{ ...WORKSPACE_TAB }], active: WORKSPACE_TAB.id };
    }
  }
  if (typeof raw !== "object" || raw === null) {
    return { tabs: [{ ...WORKSPACE_TAB }], active: WORKSPACE_TAB.id };
  }
  const record = raw as { tabs?: unknown; active?: unknown };
  const tabs = Array.isArray(record.tabs) ? record.tabs.filter(isPreviewTab) : [];
  if (tabs.length === 0) {
    return { tabs: [{ ...WORKSPACE_TAB }], active: WORKSPACE_TAB.id };
  }
  if (!tabs.some((tab) => tab.kind === "workspace")) {
    tabs.unshift({ ...WORKSPACE_TAB });
  }
  const active =
    typeof record.active === "string" && tabs.some((tab) => tab.id === record.active)
      ? record.active
      : tabs[0].id;
  return { tabs: tabs.map((tab) => ({ ...tab })), active };
}

function loadStored(key: string): PreviewTabState | null {
  if (typeof window === "undefined") {
    return null;
  }
  try {
    const raw = window.localStorage.getItem(key);
    return raw ? decodePreviewState(raw) : null;
  } catch {
    return null;
  }
}

function saveStored(key: string, state: PreviewTabState): void {
  if (typeof window === "undefined") {
    return;
  }
  try {
    window.localStorage.setItem(key, JSON.stringify(encodePreviewState(state.tabs, state.active)));
  } catch {
    // Storage may be disabled; the in-memory state still works.
  }
}

export interface PreviewPanelProps {
  projects?: WorkspaceProject[];
  initialTabs?: PreviewTab[];
  initialActiveTabId?: string;
  storageKey?: string | null;
  visible?: boolean;
  defaultSidebarVisible?: boolean;
  onOpenFile?: (path: string) => void;
  onOpenPicker?: () => void;
  onOpenTerminal?: () => void;
  onOpenSession?: (sessionId: string) => void;
  /** Modified file line hunks (change_review) indexed by universal search. */
  searchHunks?: readonly ChangeReviewFile[];
  /** Hunk selection: jump straight to this line in the Monaco diff. */
  onOpenDiff?: (path: string, line?: number) => void;
  /** Delegates the top-bar search trigger to an outer shell overlay. */
  onOpenSearch?: () => void;
  onRunSearchCommand?: (command: BuiltinCommandId) => void;
  /** Ctrl+P binding (default on). */
  searchShortcut?: boolean;
  renderTab?: (tab: PreviewTab) => ReactNode;
  className?: string;
}

function ActionIcon({ action }: { action: PreviewAction }) {
  const paths: Record<PreviewAction, ReactNode> = {
    file: (
      <>
        <path d="M6 3h8l4 4v14H6z" />
        <path d="M14 3v5h5" />
      </>
    ),
    terminal: (
      <>
        <path d="M4 5h16v14H4z" />
        <path d="M7 9l3 3l-3 3" />
        <path d="M12.5 15h4" />
      </>
    ),
    session: (
      <>
        <path d="M4 5h16v11H9l-5 4z" />
        <path d="M8 9h8" />
        <path d="M8 12h5" />
      </>
    ),
    sidebar: (
      <>
        <path d="M4 4h16v16H4z" />
        <path d="M10 4v16" />
      </>
    ),
  };
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {paths[action]}
    </svg>
  );
}

const ACTION_LABELS: Record<PreviewAction, string> = {
  file: "文件",
  terminal: "终端",
  session: "会话",
  sidebar: "侧栏",
};

export function PreviewPanel({
  projects = [],
  initialTabs,
  initialActiveTabId,
  storageKey = DEFAULT_PREVIEW_STORAGE_KEY,
  visible = true,
  defaultSidebarVisible = false,
  onOpenFile,
  onOpenPicker,
  onOpenTerminal,
  onOpenSession,
  searchHunks,
  onOpenDiff,
  onOpenSearch,
  onRunSearchCommand,
  searchShortcut = true,
  renderTab,
  className,
}: PreviewPanelProps) {
  const bootstrap = useRef<PreviewTabState | null>(null);
  if (bootstrap.current === null) {
    const stored = initialTabs ? null : storageKey ? loadStored(storageKey) : null;
    bootstrap.current = initialTabs
      ? {
          tabs: initialTabs.some((tab) => tab.kind === "workspace")
            ? initialTabs.map((tab) => ({ ...tab }))
            : [{ ...WORKSPACE_TAB }, ...initialTabs.map((tab) => ({ ...tab }))],
          active: initialActiveTabId ?? WORKSPACE_TAB.id,
        }
      : stored ?? { tabs: [{ ...WORKSPACE_TAB }], active: WORKSPACE_TAB.id };
  }

  const [tabs, setTabs] = useState<PreviewTab[]>(bootstrap.current.tabs);
  const [activeId, setActiveId] = useState(bootstrap.current.active);
  const [menu, setMenu] = useState<PreviewAction | null>(null);
  const [sidebarVisible, setSidebarVisible] = useState(defaultSidebarVisible);
  const [searchOpen, setSearchOpen] = useState(false);

  const openSearch = () => {
    if (onOpenSearch) {
      onOpenSearch();
    } else {
      setSearchOpen(true);
    }
  };
  useUniversalSearchShortcut(openSearch, searchShortcut && visible);

  const searchItems = useMemo(
    () =>
      buildUniversalSearchItems({
        sessions: projects.flatMap((project) =>
          project.sessions.map((session) => ({
            id: session.id,
            title: session.title,
            workspace: project.workspace,
          })),
        ),
        files: projects.flatMap((project) =>
          project.sessions.flatMap((session) =>
            session.files.map((file) => ({ path: file.path })),
          ),
        ),
        hunks: searchHunks,
      }),
    [projects, searchHunks],
  );

  useEffect(() => {
    if (storageKey) {
      saveStored(storageKey, { tabs, active: activeId });
    }
  }, [activeId, storageKey, tabs]);

  if (!visible) {
    return null;
  }

  const activeTab = tabs.find((tab) => tab.id === activeId) ?? tabs[0];

  const openFile = (path: string, title?: string) => {
    const id = `file:${path.replace(/\\/g, "/").toLowerCase()}`;
    setTabs((current) => {
      if (current.some((tab) => tab.id === id)) {
        return current;
      }
      return [
        ...current,
        { id, title: title ?? tabTitleFromPath(path), kind: "file", target: path },
      ];
    });
    setActiveId(id);
    onOpenFile?.(path);
    setMenu(null);
  };

  const openTerminal = () => {
    setTabs((current) => {
      if (current.some((tab) => tab.id === "terminal")) {
        return current;
      }
      return [...current, { id: "terminal", title: "终端", kind: "app", target: "terminal" }];
    });
    setActiveId("terminal");
    onOpenTerminal?.();
    setMenu(null);
  };

  const closeTab = (id: string) => {
    const tab = tabs.find((entry) => entry.id === id);
    if (!tab || tab.kind === "workspace") {
      return;
    }
    const index = tabs.findIndex((entry) => entry.id === id);
    const next = tabs.filter((entry) => entry.id !== id);
    setTabs(next);
    if (activeId === id) {
      setActiveId(next[Math.max(0, index - 1)]?.id ?? WORKSPACE_TAB.id);
    }
  };

  const reorder = (from: number, to: number) => {
    setTabs((current) => reorderPreviewTabs(current, from, to));
  };

  const handleSearchSelect = (item: UniversalSearchItem) => {
    if (item.source === "session" && item.sessionId) {
      onOpenSession?.(item.sessionId);
      return;
    }
    if (item.source === "file" && item.path) {
      openFile(item.path);
      return;
    }
    if (item.source === "hunk" && item.path) {
      if (onOpenDiff) {
        onOpenDiff(item.path, item.line);
      } else {
        openFile(item.path);
      }
      return;
    }
    if (item.source !== "command" || !item.command) {
      return;
    }
    if (onRunSearchCommand) {
      onRunSearchCommand(item.command);
      return;
    }
    switch (item.command) {
      case "review":
        setActiveId(WORKSPACE_TAB.id);
        break;
      case "open-file":
        onOpenPicker?.();
        break;
      case "terminal":
        openTerminal();
        break;
      case "browser": {
        const target = activeTab.target;
        if (!target) {
          break;
        }
        const id = `url:${target}`;
        setTabs((current) =>
          current.some((tab) => tab.id === id)
            ? current
            : [
                ...current,
                {
                  id,
                  title: `预览 ${tabTitleFromPath(target)}`,
                  kind: "url",
                  target,
                },
              ],
        );
        setActiveId(id);
        break;
      }
      case "side-question":
        break;
      default:
        break;
    }
  };

  const sessions = projects.flatMap((project) =>
    project.sessions.map((session) => ({ ...session, projectId: project.id })),
  );
  const recentFiles = projects.flatMap((project) =>
    project.sessions.flatMap((session) =>
      session.files.map((file) => ({ path: file.path, title: session.title })),
    ),
  );

  const actionButton = (action: PreviewAction) => (
    <div className="lunac-preview-panel__action" key={action}>
      <HoverRevealButton
        icon={<ActionIcon action={action} />}
        label={ACTION_LABELS[action]}
        tooltip={ACTION_LABELS[action]}
        active={menu === action}
        lockedExpanded={menu === action}
        onPressed={() => setMenu((current) => (current === action ? null : action))}
      />
      {menu === action ? (
        <div className="lunac-preview-menu" data-align="left-bottom" role="menu">
          {action === "file" ? (
            <>
              <button type="button" role="menuitem" onClick={() => {
                onOpenPicker?.();
                setMenu(null);
              }}>
                打开文件…
              </button>
              {recentFiles.slice(0, 8).map((file) => (
                <button
                  key={file.path}
                  type="button"
                  role="menuitem"
                  title={file.path}
                  onClick={() => openFile(file.path)}
                >
                  {tabTitleFromPath(file.path)}
                </button>
              ))}
            </>
          ) : null}
          {action === "terminal" ? (
            <button type="button" role="menuitem" onClick={openTerminal}>
              打开终端
            </button>
          ) : null}
          {action === "session" ? (
            sessions.length === 0 ? (
              <span className="lunac-preview-menu__empty">暂无并行会话</span>
            ) : (
              sessions.map((session) => (
                <button
                  key={`${session.projectId}:${session.id}`}
                  type="button"
                  role="menuitem"
                  onClick={() => {
                    onOpenSession?.(session.id);
                    setMenu(null);
                  }}
                >
                  {session.title}
                </button>
              ))
            )
          ) : null}
          {action === "sidebar" ? (
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                setSidebarVisible((value) => !value);
                setMenu(null);
              }}
            >
              切换工作区树
            </button>
          ) : null}
        </div>
      ) : null}
    </div>
  );

  return (
    <section
      className={className ? `lunac-preview-panel ${className}` : "lunac-preview-panel"}
      data-sidebar={sidebarVisible ? "true" : "false"}
    >
      <header className="lunac-preview-panel__top">
        <div className="lunac-preview-panel__actions">
          {(["file", "terminal", "session", "sidebar"] as PreviewAction[]).map(actionButton)}
        </div>
        <span className="lunac-preview-panel__spacer" />
        <UniversalSearchTrigger onPressed={openSearch} />
      </header>

      <div className="lunac-preview-panel__body">
        {sidebarVisible ? (
          <WorkspaceTree
            projects={projects}
            onOpenFile={(path) => openFile(path)}
            onSelectSession={(sessionId) => onOpenSession?.(sessionId)}
          />
        ) : null}

        <div className="lunac-preview-panel__main">
          <div className="lunac-preview-panel__tabstrip">
            <TabBar
              tabs={tabs}
              activeTabId={activeId}
              onSelect={setActiveId}
              onClose={closeTab}
              onReorder={reorder}
            />
            <div className="lunac-preview-panel__mode-switch" role="group" aria-label="工作区与终端切换">
              <button
                type="button"
                aria-label="切换至工作区"
                aria-pressed={activeId !== "terminal"}
                className="lunac-preview-panel__mode-btn"
                data-active={activeId !== "terminal" ? "true" : "false"}
                onClick={() => setActiveId(WORKSPACE_TAB.id)}
              >
                工作区
              </button>
              <button
                type="button"
                aria-label="切换至终端"
                aria-pressed={activeId === "terminal"}
                className="lunac-preview-panel__mode-btn"
                data-active={activeId === "terminal" ? "true" : "false"}
                onClick={openTerminal}
              >
                <span className="lunac-preview-panel__term-dot" data-live={tabs.some((t) => t.id === "terminal") ? "true" : "false"} />
                终端
              </button>
            </div>
          </div>
          <div className="lunac-preview-panel__content">
            {activeTab.kind === "workspace" ? (
              <div className="lunac-preview-panel__empty">
                <div className="lunac-preview-panel__empty-text">
                  AI 的产出物和修改文件会自动出现在这里
                </div>
                <div className="lunac-preview-panel__empty-actions">
                  <button
                    type="button"
                    className="lunac-preview-panel__quick"
                    onClick={() => {
                      onOpenPicker?.();
                    }}
                  >
                    打开文件
                  </button>
                  <button
                    type="button"
                    className="lunac-preview-panel__quick"
                    onClick={openTerminal}
                  >
                    打开终端
                  </button>
                </div>
              </div>
            ) : renderTab ? (
              renderTab(activeTab)
            ) : (
              <div className="lunac-preview-panel__file-placeholder">
                {activeTab.target || activeTab.title}
              </div>
            )}
          </div>
        </div>
      </div>

      {!onOpenSearch ? (
        <UniversalSearch
          open={searchOpen}
          items={searchItems}
          onClose={() => setSearchOpen(false)}
          onSelect={handleSearchSelect}
        />
      ) : null}
    </section>
  );
}
