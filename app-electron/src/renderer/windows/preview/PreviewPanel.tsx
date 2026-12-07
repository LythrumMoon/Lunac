/**
 * Preview shell (EM-12 / BF-P2): header actions with a centered universal
 * search, a flush resizable file tree, browser-style tabs, a real Computer Use
 * session panel and an embedded multi-terminal bottom drawer.
 */

import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type MouseEvent as ReactMouseEvent,
  type ReactNode,
} from "react";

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
import {
  ComputerUsePanel,
  type ComputerUseDataSource,
} from "./ComputerUsePanel";
import {
  WorkspaceTree,
  type WorkspaceDirectoryEntry,
  type WorkspaceProject,
} from "./WorkspaceTree";

export type PreviewAction = "file" | "terminal" | "session";

export const DEFAULT_PREVIEW_STORAGE_KEY = "lunac.preview.state";
export const PREVIEW_TREE_WIDTH_KEY = "lunac.preview.treeWidth";
export const TREE_MIN_WIDTH = 180;
export const TREE_MAX_WIDTH = 420;
export const TREE_DEFAULT_WIDTH = 240;
export const WORKSPACE_TAB: PreviewTab = {
  id: "workspace",
  title: "工作区",
  kind: "workspace",
  target: "",
};
const ALLOWED_KINDS: PreviewTabKind[] = ["workspace", "file", "app", "url"];

export interface PreviewTerminalTab {
  id: string;
  label: string;
}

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
  const tabs = Array.isArray(record.tabs)
    ? record.tabs
        .filter(isPreviewTab)
        // Legacy terminal tabs from an older workspace layout always open the
        // bottom drawer, never a file tab.
        .filter((tab) => !(tab.kind === "app" && tab.target === "terminal"))
    : [];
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

export function clampTreeWidth(value: unknown): number {
  const numeric = typeof value === "number" ? value : Number(value);
  if (!Number.isFinite(numeric)) {
    return TREE_DEFAULT_WIDTH;
  }
  return Math.min(TREE_MAX_WIDTH, Math.max(TREE_MIN_WIDTH, Math.round(numeric)));
}

export function readStoredTreeWidth(): number {
  if (typeof window === "undefined") {
    return TREE_DEFAULT_WIDTH;
  }
  try {
    const raw = window.localStorage.getItem(PREVIEW_TREE_WIDTH_KEY);
    return raw === null ? TREE_DEFAULT_WIDTH : clampTreeWidth(raw);
  } catch {
    return TREE_DEFAULT_WIDTH;
  }
}

export function nextTerminalTab(terminals: readonly PreviewTerminalTab[]): PreviewTerminalTab {
  const used = new Set(terminals.map((terminal) => terminal.label));
  let index = 1;
  while (used.has(`终端 ${index}`)) {
    index += 1;
  }
  return { id: `terminal-${index}`, label: `终端 ${index}` };
}

export interface PreviewPanelProps {
  projects?: WorkspaceProject[];
  projectRoot?: string;
  loadDirectory?: (path: string) => Promise<WorkspaceDirectoryEntry[]>;
  initialTabs?: PreviewTab[];
  initialActiveTabId?: string;
  storageKey?: string | null;
  visible?: boolean;
  defaultSidebarVisible?: boolean;
  onOpenFile?: (path: string) => void;
  onOpenPicker?: () => void;
  onOpenTerminal?: () => void;
  onOpenSession?: (sessionId: string) => void;
  onNewSession?: () => void;
  onOpenSettings?: () => void;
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
  /** Mounts the real terminal inside the embedded bottom drawer. */
  renderTerminal?: (visible: boolean, terminalId: string) => ReactNode;
  computerUse?: ComputerUseDataSource;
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
        <rect x="3" y="4" width="18" height="12" rx="2" />
        <path d="M8 20h8" />
        <path d="M12 16v4" />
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
};

function TreeToggleIcon() {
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
      <rect x="3" y="4" width="18" height="16" rx="2" />
      <path d="M9 4v16" />
      <path d="M13 9h5" />
      <path d="M13 13h5" />
    </svg>
  );
}

export function PreviewPanel({
  projects = [],
  projectRoot = "",
  loadDirectory,
  initialTabs,
  initialActiveTabId,
  storageKey = DEFAULT_PREVIEW_STORAGE_KEY,
  visible = true,
  defaultSidebarVisible = false,
  onOpenFile,
  onOpenPicker,
  onOpenTerminal,
  onOpenSession,
  onNewSession,
  onOpenSettings,
  searchHunks,
  onOpenDiff,
  onOpenSearch,
  onRunSearchCommand,
  searchShortcut = true,
  renderTab,
  renderTerminal,
  computerUse,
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
  const [treeWidth, setTreeWidth] = useState(readStoredTreeWidth);
  const [searchOpen, setSearchOpen] = useState(false);
  const [terminalOpen, setTerminalOpen] = useState(false);
  const [terminalTabs, setTerminalTabs] = useState<PreviewTerminalTab[]>([
    { id: "terminal-1", label: "终端 1" },
  ]);
  const [activeTerminalId, setActiveTerminalId] = useState("terminal-1");
  const [computerUseOpen, setComputerUseOpen] = useState(false);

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

  const terminalVisible = terminalOpen && terminalTabs.length > 0;
  const activeTab =
    tabs.find((tab) => tab.id === activeId) ??
    tabs.find((tab) => tab.kind === "workspace") ??
    tabs[0];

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
    setComputerUseOpen(false);
    onOpenFile?.(path);
    setMenu(null);
  };

  const ensureTerminalTab = (): PreviewTerminalTab => {
    if (terminalTabs.length > 0) {
      return terminalTabs.find((terminal) => terminal.id === activeTerminalId) ?? terminalTabs[0];
    }
    const created = nextTerminalTab(terminalTabs);
    setTerminalTabs([created]);
    setActiveTerminalId(created.id);
    return created;
  };

  const openTerminal = () => {
    const tab = ensureTerminalTab();
    setActiveTerminalId(tab.id);
    setTerminalOpen(true);
    onOpenTerminal?.();
    setMenu(null);
  };

  const toggleTerminal = () => {
    if (terminalOpen) {
      setTerminalOpen(false);
      return;
    }
    openTerminal();
  };

  const addTerminal = () => {
    const created = nextTerminalTab(terminalTabs);
    setTerminalTabs((current) => [...current, created]);
    setActiveTerminalId(created.id);
    setTerminalOpen(true);
  };

  const closeTerminal = (id: string) => {
    setTerminalTabs((current) => {
      const index = current.findIndex((terminal) => terminal.id === id);
      const next = current.filter((terminal) => terminal.id !== id);
      if (next.length === 0) {
        setTerminalOpen(false);
        setActiveTerminalId("");
      } else if (activeTerminalId === id) {
        const fallback = next[Math.max(0, index - 1)] ?? next[0];
        setActiveTerminalId(fallback.id);
      }
      return next;
    });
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

  const startTreeResize = (event: ReactMouseEvent<HTMLDivElement>) => {
    event.preventDefault();
    const startX = event.clientX;
    const startWidth = treeWidth;
    let latest = startWidth;
    const onMove = (moveEvent: MouseEvent) => {
      latest = clampTreeWidth(startWidth + moveEvent.clientX - startX);
      setTreeWidth(latest);
    };
    const onUp = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
      try {
        window.localStorage.setItem(PREVIEW_TREE_WIDTH_KEY, String(latest));
      } catch {
        // Width persistence is best-effort.
      }
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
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
        setComputerUseOpen(false);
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
        setComputerUseOpen(false);
        break;
      }
      case "side-question":
        break;
      default:
        break;
    }
  };

  const recentFiles = projects.flatMap((project) =>
    project.sessions.flatMap((session) =>
      session.files.map((file) => ({ path: file.path, title: session.title })),
    ),
  );

  const actionButton = (action: PreviewAction) => {
    const expanded =
      action === "terminal" ? terminalVisible : action === "session" ? computerUseOpen : menu === action;
    const onPressed = () => {
      if (action === "terminal") {
        toggleTerminal();
        return;
      }
      if (action === "session") {
        setComputerUseOpen((current) => !current);
        setMenu(null);
        return;
      }
      setMenu((current) => (current === action ? null : action));
    };
    return (
      <div className="lunac-preview-panel__action" key={action}>
        <HoverRevealButton
          icon={<ActionIcon action={action} />}
          label={ACTION_LABELS[action]}
          tooltip={ACTION_LABELS[action]}
          active={expanded}
          lockedExpanded={menu === action}
          onPressed={onPressed}
        />
        {action === "file" && menu === "file" ? (
          <div className="lunac-preview-menu" data-align="left-bottom" role="menu">
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                onOpenPicker?.();
                setMenu(null);
              }}
            >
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
          </div>
        ) : null}
      </div>
    );
  };

  return (
    <section
      className={className ? `lunac-preview-panel ${className}` : "lunac-preview-panel"}
      data-sidebar={sidebarVisible ? "true" : "false"}
    >
      <header className="lunac-preview-panel__top">
        <div className="lunac-preview-panel__actions">
          {(["file", "terminal", "session"] as PreviewAction[]).map(actionButton)}
        </div>
        <div className="lunac-preview-panel__search">
          <UniversalSearchTrigger
            onPressed={openSearch}
            className="lunac-preview-panel__search-trigger"
            label="搜索会话、文件、命令与改动"
          />
        </div>
        <div className="lunac-preview-panel__top-tail" aria-hidden="true" />
      </header>

      <div className="lunac-preview-panel__body">
        {sidebarVisible ? (
          <div
            className="lunac-preview-panel__tree"
            style={{ width: `${treeWidth}px` }}
            data-testid="preview-tree-sidebar"
          >
            <WorkspaceTree
              projects={projects}
              projectRoot={projectRoot}
              loadDirectory={loadDirectory}
              onOpenFile={(path) => openFile(path)}
              onSelectSession={(sessionId) => onOpenSession?.(sessionId)}
              onNewSession={onNewSession}
              onOpenSettings={onOpenSettings}
            />
            <div
              className="lunac-preview-panel__tree-resizer"
              data-testid="preview-tree-resizer"
              role="separator"
              aria-label="调整文件树宽度"
              aria-orientation="vertical"
              aria-valuemin={TREE_MIN_WIDTH}
              aria-valuemax={TREE_MAX_WIDTH}
              aria-valuenow={treeWidth}
              onMouseDown={startTreeResize}
            />
          </div>
        ) : null}

        <div className="lunac-preview-panel__main">
          <div className="lunac-preview-panel__tabstrip">
            <button
              type="button"
              className="lunac-preview-panel__tree-toggle"
              data-testid="preview-tree-toggle"
              data-active={sidebarVisible ? "true" : "false"}
              aria-label={sidebarVisible ? "收起文件树" : "展开文件树"}
              aria-pressed={sidebarVisible}
              title={sidebarVisible ? "收起文件树" : "展开文件树"}
              onClick={() => setSidebarVisible((value) => !value)}
            >
              <TreeToggleIcon />
            </button>
            <TabBar
              tabs={tabs}
              activeTabId={activeId}
              onSelect={(id) => {
                setActiveId(id);
                setComputerUseOpen(false);
              }}
              onClose={closeTab}
              onReorder={reorder}
            />
          </div>

          <div className="lunac-preview-panel__editor">
            <div className="lunac-preview-panel__content">
              {computerUseOpen ? (
                <ComputerUsePanel source={computerUse} />
              ) : activeTab.kind === "workspace" ? (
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

            {terminalVisible ? (
              <section className="lunac-preview-terminal" aria-label="内嵌终端">
                <header className="lunac-preview-terminal__head">
                  <span className="lunac-preview-terminal__dot" aria-hidden="true" />
                  <div className="lunac-preview-terminal__tabs" role="tablist" aria-label="终端会话">
                    {terminalTabs.map((terminal) => (
                      <div
                        key={terminal.id}
                        className="lunac-preview-terminal__tab"
                        data-active={terminal.id === activeTerminalId ? "true" : "false"}
                      >
                        <button
                          type="button"
                          role="tab"
                          aria-label={terminal.label}
                          aria-selected={terminal.id === activeTerminalId}
                          className="lunac-preview-terminal__tab-label"
                          onClick={() => setActiveTerminalId(terminal.id)}
                        >
                          {terminal.label}
                        </button>
                        <button
                          type="button"
                          className="lunac-preview-terminal__tab-close"
                          aria-label={`关闭 ${terminal.label}`}
                          onClick={() => closeTerminal(terminal.id)}
                        >
                          ×
                        </button>
                      </div>
                    ))}
                    <button
                      type="button"
                      className="lunac-preview-terminal__tab-add"
                      aria-label="新建终端"
                      title="新建终端"
                      onClick={addTerminal}
                    >
                      +
                    </button>
                  </div>
                  <span className="lunac-preview-terminal__spacer" />
                  <button
                    type="button"
                    className="lunac-preview-terminal__action"
                    aria-label="关闭终端面板"
                    title="关闭终端面板"
                    onClick={() => setTerminalOpen(false)}
                  >
                    ×
                  </button>
                </header>
                <div className="lunac-preview-terminal__body">
                  {terminalTabs.map((terminal) => (
                    <div
                      key={terminal.id}
                      className="lunac-preview-terminal__pane"
                      data-testid={`terminal-pane-${terminal.id}`}
                      hidden={terminal.id !== activeTerminalId}
                    >
                      {renderTerminal ? (
                        renderTerminal(terminal.id === activeTerminalId, terminal.id)
                      ) : (
                        <div className="lunac-preview-terminal__hint">
                          <span className="lunac-preview-terminal__prompt">PS D:\workspace&gt;</span>
                          <span className="lunac-preview-terminal__cursor" aria-hidden="true" />
                        </div>
                      )}
                    </div>
                  ))}
                </div>
              </section>
            ) : null}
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
