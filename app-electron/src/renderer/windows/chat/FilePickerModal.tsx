/**
 * Lunac-themed file/folder picker used by the chat input `+` button.
 *
 * The renderer never touches the filesystem directly: every directory listing
 * comes from the daemon (`/api/core/fs/list`), so the picker can browse the
 * workspace and common locations without Electron node integration.
 *
 * Layout mirrors Windows Explorer: folder tab bar on top (middle-click a folder
 * opens it in a new tab), one toolbar row with back/forward/refresh, the path
 * bar, an icon-only go button and a narrow search box, then a three column body
 * (quick-access sidebar, entry list, preview pane) and a footer status.
 *
 * Selection is pure Explorer style — no checkboxes: plain click single-selects,
 * Ctrl+Click toggles, Shift+Click extends a range and Ctrl+A selects the view.
 *
 * This file is the shell: it owns the picker state, the listing/preview effects
 * and the layout skeleton. Everything else lives in `./filePicker/` — pure
 * helpers (`types`, `constants`, `pathUtils`, `storage`, `preview`,
 * `fsBridge`), the inline SVG icon set, one component per region (tab bar +
 * footer, toolbar, filter bar, sidebar, mkdir bar, rows, list panel, preview,
 * context menu) and the behaviour hooks for selection, type-ahead and daemon
 * actions. The public API is re-exported below, unchanged.
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { loadDaemonPickerEntries } from "../../api/daemonBridge";
import "../../styles/filePicker.css";
import { FilePickerFooter, FilePickerTabBar } from "./filePicker/FilePickerChrome";
import { FilePickerContextMenu } from "./filePicker/FilePickerContextMenu";
import { FilePickerFilterBar } from "./filePicker/FilePickerFilterBar";
import { FilePickerListPanel } from "./filePicker/FilePickerListPanel";
import { FilePickerPreview } from "./filePicker/FilePickerPreview";
import { FilePickerRows } from "./filePicker/FilePickerRows";
import { FilePickerSidebar } from "./filePicker/FilePickerSidebar";
import { FilePickerToolbar } from "./filePicker/FilePickerToolbar";
import {
  CODE_EXT,
  FALLBACK_DRIVES,
  QUICK_LOCATIONS,
  STORAGE_PATH_HISTORY,
  STORAGE_SORT,
  STORAGE_VIEW_MODE,
} from "./filePicker/constants";
import {
  collectPathCandidates,
  extensionOf,
  filterPathCandidates,
  filterPickerEntries,
  isImageName,
  isPermissionDenied,
  normalizeDisplayPath,
  revealInContainer,
  splitPath,
} from "./filePicker/pathUtils";
import { IDLE_PREVIEW, previewReader, type PreviewState } from "./filePicker/preview";
import {
  readPathHistory,
  readSort,
  readViewMode,
  rememberPath,
  writeStorage,
} from "./filePicker/storage";
import type {
  ClipboardState,
  ContextMenuState,
  ExplorerTab,
  FilePickerEntry,
  FilePickerListing,
  FilePickerModalProps,
  FilePickerSort,
  FilePickerSortDir,
  FilePickerSortField,
  FilePickerViewMode,
} from "./filePicker/types";
import { useFilePickerActions } from "./filePicker/useFilePickerActions";
import { useFilePickerSelection } from "./filePicker/useFilePickerSelection";
import { useFilePickerTypeAhead } from "./filePicker/useFilePickerTypeAhead";

export * from "./filePicker/constants";
export * from "./filePicker/pathUtils";
export * from "./filePicker/storage";
export * from "./filePicker/types";

export function FilePickerModal({
  open,
  title: _title,
  initialPath = "",
  quickPaths = [],
  loadEntries = loadDaemonPickerEntries,
  onClose,
  onAttach,
  multiSelect = true,
  allowFolders = true,
  directoryMode = false,
  pickMode,
  primaryActionLabel,
  hideChooseCurrentButton = false,
}: FilePickerModalProps) {
  const [tabs, setTabs] = useState<ExplorerTab[]>(() => [
    { id: 1, path: normalizeDisplayPath(initialPath), history: [] },
  ]);
  const [activeTabId, setActiveTabId] = useState(1);
  const tabSeedRef = useRef(2);
  const [address, setAddress] = useState(() => normalizeDisplayPath(initialPath));
  const [listing, setListing] = useState<FilePickerListing | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [permissionDenied, setPermissionDenied] = useState(false);
  const [query, setQuery] = useState("");
  const [typeKey, setTypeKey] = useState("all");
  const [typeOpen, setTypeOpen] = useState(false);
  const [selected, setSelected] = useState<Map<string, FilePickerEntry>>(() => new Map());
  const [activePath, setActivePath] = useState("");
  const anchorRef = useRef<string>("");
  const [preview, setPreview] = useState<PreviewState>(IDLE_PREVIEW);
  const [reloadToken, setReloadToken] = useState(0);
  const [menu, setMenu] = useState<ContextMenuState | null>(null);
  const [clipboard, setClipboard] = useState<ClipboardState | null>(null);
  const [notice, setNotice] = useState("");
  const [viewMode, setViewMode] = useState<FilePickerViewMode>(() => readViewMode());
  const [sort, setSort] = useState<FilePickerSort>(() => readSort());
  const [pathHistory, setPathHistory] = useState<string[]>(() => readPathHistory());
  const [pathOpen, setPathOpen] = useState(false);
  const [pathIndex, setPathIndex] = useState(-1);
  const [dragDropTarget, setDragDropTarget] = useState<string | null>(null);
  const draggedPathsRef = useRef<string[]>([]);
  const [mkdirOpen, setMkdirOpen] = useState(false);
  const [mkdirName, setMkdirName] = useState("新建文件夹");
  const [sortOpen, setSortOpen] = useState(false);
  const [sidebarFocus, setSidebarFocus] = useState("");
  const listRef = useRef<HTMLDivElement | null>(null);
  const sidebarRef = useRef<HTMLDivElement | null>(null);
  const pathBarRef = useRef<HTMLFormElement | null>(null);
  const { capsule, resetTypeAhead, runTypeAhead, typeAheadKey } = useFilePickerTypeAhead();

  const canBrowse = typeof loadEntries === "function";
  const rootRef = useRef<HTMLDivElement | null>(null);

  const activeTab = tabs.find((tab) => tab.id === activeTabId) ?? tabs[0];
  const path = activeTab ? activeTab.path : "";
  const history = activeTab ? activeTab.history : [];

  useEffect(() => {
    if (open) {
      const start = normalizeDisplayPath(initialPath);
      tabSeedRef.current = 2;
      setTabs([{ id: 1, path: start, history: [] }]);
      setActiveTabId(1);
      setAddress(start);
      setQuery("");
      setTypeKey("all");
      setTypeOpen(false);
      setSelected(new Map());
      setActivePath("");
      anchorRef.current = "";
      setPreview(IDLE_PREVIEW);
      setError("");
      setPermissionDenied(false);
      setMenu(null);
      setClipboard(null);
      setNotice("");
      setPathOpen(false);
      setSortOpen(false);
      setPathIndex(-1);
      setMkdirOpen(false);
      setSidebarFocus("");
      resetTypeAhead();
    }
  }, [open, initialPath, resetTypeAhead]);

  const setActiveTabPath = useCallback(
    (next: string, options: { push?: boolean } = {}) => {
      const target = normalizeDisplayPath(next);
      if (!target) {
        return;
      }
      setTabs((current) =>
        current.map((tab) => {
          if (tab.id !== activeTabId) {
            return tab;
          }
          const pushed = options.push === false ? tab.history : [...tab.history.slice(-30), tab.path];
          return { ...tab, path: target, history: pushed };
        }),
      );
      setAddress(target);
      setQuery("");
      setSelected(new Map());
      setActivePath("");
      anchorRef.current = "";
      setMenu(null);
    },
    [activeTabId],
  );

  useEffect(() => {
    if (!open || !canBrowse) {
      return;
    }
    let cancelled = false;
    setLoading(true);
    setError("");
    setPermissionDenied(false);
    loadEntries(path)
      .then((next) => {
        if (cancelled) {
          return;
        }
        setListing(next);
        const resolved = normalizeDisplayPath(next.path || path);
        setTabs((current) =>
          current.map((tab) => (tab.id === activeTabId ? { ...tab, path: resolved } : tab)),
        );
        setAddress(resolved);
        setPathHistory((current) => rememberPath(current, resolved));
      })
      .catch((cause: unknown) => {
        if (cancelled) {
          return;
        }
        setListing(null);
        setPermissionDenied(isPermissionDenied(cause));
        setError(cause instanceof Error ? cause.message : String(cause));
      })
      .finally(() => {
        if (!cancelled) {
          setLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [open, path, canBrowse, loadEntries, reloadToken, activeTabId]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopPropagation();
        if (typeOpen) {
          setTypeOpen(false);
          return;
        }
        if (sortOpen) {
          setSortOpen(false);
          return;
        }
        if (pathOpen) {
          setPathOpen(false);
          return;
        }
        if (menu) {
          setMenu(null);
          return;
        }
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [open, onClose, typeOpen, sortOpen, pathOpen, menu]);

  useEffect(() => {
    if (!typeOpen) {
      return;
    }
    const close = () => setTypeOpen(false);
    window.addEventListener("pointerdown", close);
    return () => window.removeEventListener("pointerdown", close);
  }, [typeOpen]);

  useEffect(() => {
    writeStorage(STORAGE_VIEW_MODE, viewMode);
  }, [viewMode]);

  useEffect(() => {
    writeStorage(STORAGE_SORT, JSON.stringify(sort));
  }, [sort]);

  useEffect(() => {
    writeStorage(STORAGE_PATH_HISTORY, JSON.stringify(pathHistory));
  }, [pathHistory]);

  /** A pointer press outside the path bar dismisses its candidate panel. */
  useEffect(() => {
    if (!pathOpen) {
      return;
    }
    const close = (event: PointerEvent) => {
      const bar = pathBarRef.current;
      if (bar && event.target instanceof Node && bar.contains(event.target)) {
        return;
      }
      setPathOpen(false);
    };
    window.addEventListener("pointerdown", close);
    return () => window.removeEventListener("pointerdown", close);
  }, [pathOpen]);

  useEffect(() => {
    if (!sortOpen) {
      return;
    }
    const close = () => setSortOpen(false);
    window.addEventListener("pointerdown", close);
    return () => window.removeEventListener("pointerdown", close);
  }, [sortOpen]);

  const navigate = useCallback(
    (next: string) => {
      setActiveTabPath(next);
    },
    [setActiveTabPath],
  );

  const goBack = useCallback(() => {
    const stack = history;
    const previous = stack[stack.length - 1];
    if (!previous) {
      return;
    }
    setTabs((current) =>
      current.map((tab) =>
        tab.id === activeTabId
          ? { ...tab, path: normalizeDisplayPath(previous), history: stack.slice(0, -1) }
          : tab,
      ),
    );
    setAddress(normalizeDisplayPath(previous));
    setSelected(new Map());
    setActivePath("");
    anchorRef.current = "";
  }, [history, activeTabId]);

  const openInNewTab = useCallback((target: string) => {
    const next = normalizeDisplayPath(target);
    if (!next) {
      return;
    }
    const id = tabSeedRef.current;
    tabSeedRef.current += 1;
    setTabs((current) => [...current, { id, path: next, history: [] }]);
    setActiveTabId(id);
    setAddress(next);
    setQuery("");
    setSelected(new Map());
    setActivePath("");
    anchorRef.current = "";
    setMenu(null);
  }, []);

  const switchTab = useCallback((id: number) => {
    setActiveTabId(id);
    setSelected(new Map());
    setActivePath("");
    anchorRef.current = "";
    setMenu(null);
  }, []);

  const closeTab = useCallback(
    (id: number) => {
      setTabs((current) => {
        if (current.length <= 1) {
          return current;
        }
        const index = current.findIndex((tab) => tab.id === id);
        if (index < 0) {
          return current;
        }
        const next = current.filter((tab) => tab.id !== id);
        if (id === activeTabId) {
          const fallback = next[Math.max(0, index - 1)] ?? next[0];
          setActiveTabId(fallback.id);
          setAddress(fallback.path);
          setSelected(new Map());
          setActivePath("");
          anchorRef.current = "";
        }
        return next;
      });
    },
    [activeTabId],
  );

  const reload = useCallback(() => setReloadToken((token) => token + 1), []);

  const allEntries = listing?.entries ?? [];
  const visible = listing !== null;
  const sortField = sort.field;
  const sortDir = sort.dir;

  const entries = useMemo(
    () => filterPickerEntries(allEntries, { typeKey, query, sortField, sortDir }),
    [allEntries, query, typeKey, sortField, sortDir],
  );

  const folderCount = entries.filter((entry) => entry.isDir).length;
  const fileCount = entries.length - folderCount;

  const drives = useMemo(() => {
    const fromListing = (listing?.drives ?? []).filter((item) => Boolean(item.path));
    if (fromListing.length > 0) {
      return fromListing;
    }
    return FALLBACK_DRIVES;
  }, [listing]);

  const activeEntry = useMemo(
    () => entries.find((entry) => entry.path === activePath) ?? null,
    [entries, activePath],
  );

  useEffect(() => {
    setMenu(null);
  }, [path]);

  useEffect(() => {
    if (!menu) {
      return;
    }
    const close = () => setMenu(null);
    window.addEventListener("pointerdown", close);
    window.addEventListener("resize", close);
    return () => {
      window.removeEventListener("pointerdown", close);
      window.removeEventListener("resize", close);
    };
  }, [menu]);

  useEffect(() => {
    setPreview(IDLE_PREVIEW);
  }, [listing?.path]);

  useEffect(() => {
    if (!activeEntry || activeEntry.isDir) {
      setPreview(IDLE_PREVIEW);
      return;
    }
    const read = previewReader();
    const ext = extensionOf(activeEntry.name);
    const image = isImageName(activeEntry.name);
    if (!image && !CODE_EXT.includes(ext) && ext !== "") {
      setPreview({ status: "empty", kind: "binary", content: "" });
      return;
    }
    if (!read) {
      setPreview({ status: "empty", kind: image ? "image" : "text", content: "" });
      return;
    }
    let cancelled = false;
    setPreview({ status: "loading", kind: image ? "image" : "text", content: "" });
    read(activeEntry.path)
      .then((payload) => {
        if (cancelled) {
          return;
        }
        setPreview({
          status: payload.content ? "ready" : "empty",
          kind: payload.kind,
          content: payload.content,
        });
      })
      .catch(() => {
        if (!cancelled) {
          setPreview({ status: "empty", kind: image ? "image" : "text", content: "" });
        }
      });
    return () => {
      cancelled = true;
    };
  }, [activeEntry]);

  const {
    selectSingle,
    handleEntryClick,
    toggle,
    openEntry,
    confirm,
    selectAll,
  } = useFilePickerSelection({
    entries,
    selected,
    activeEntry,
    path,
    allowFolders,
    directoryMode,
    hideChooseCurrentButton,
    anchorRef,
    setSelected,
    setActivePath,
    navigate,
    onAttach,
    onClose,
  });

  const {
    runOpen,
    runReveal,
    runCopyPaths,
    runClip,
    runPaste,
    runDelete,
    useNativePicker,
    moveDraggedTo,
    confirmMkdir,
  } = useFilePickerActions({
    path,
    entries,
    selected,
    clipboard,
    directoryMode,
    multiSelect,
    pickMode,
    mkdirName,
    anchorRef,
    setMenu,
    setClipboard,
    setNotice,
    setSelected,
    setActivePath,
    setReloadToken,
    setMkdirOpen,
    setMkdirName,
    navigate,
    onClose,
    onAttach,
  });

  const openContextMenu = useCallback(
    (event: React.MouseEvent, target: FilePickerEntry | null) => {
      event.preventDefault();
      event.stopPropagation();
      if (target && !selected.has(target.path)) {
        selectSingle(target);
      }
      const clampedX = Math.max(8, Math.min(event.clientX, window.innerWidth - 220));
      const clampedY = Math.max(8, Math.min(event.clientY, window.innerHeight - 310));
      setMenu({
        x: clampedX,
        y: clampedY,
        target,
        blank: target === null,
      });
    },
    [selected, selectSingle],
  );

  /**
   * Path bar candidate pool: visited history, quick paths, drive roots and the
   * folders of the directory being browsed.
   */
  const pathCandidates = useMemo(
    () =>
      collectPathCandidates({
        history: pathHistory,
        quickPaths,
        listingQuick: listing?.quick ?? [],
        drives,
        entries: allEntries,
      }),
    [pathHistory, quickPaths, listing, drives, allEntries],
  );

  const visibleCandidates = useMemo(
    () => filterPathCandidates(pathCandidates, address),
    [pathCandidates, address],
  );
  const activeCandidateIndex =
    visibleCandidates.length === 0 || pathIndex < 0
      ? -1
      : Math.min(pathIndex, visibleCandidates.length - 1);

  const jumpToPath = useCallback(
    (target: string) => {
      setPathOpen(false);
      setPathIndex(-1);
      navigate(target);
    },
    [navigate],
  );

  /** Clicking the active field flips the direction; a new field starts ascending. */
  const applySort = useCallback((field: FilePickerSortField) => {
    setSort((current) =>
      current.field === field
        ? { field, dir: current.dir === "asc" ? "desc" : "asc" }
        : { field, dir: "asc" },
    );
  }, []);

  const chooseSortDir = useCallback((dir: FilePickerSortDir) => {
    setSort((current) => ({ ...current, dir }));
    setSortOpen(false);
  }, []);

  const sidebarItems = useMemo(() => {
    const items: { id: string; name: string }[] = [];
    for (const item of QUICK_LOCATIONS) {
      items.push({ id: item.path, name: item.label });
    }
    for (const item of drives) {
      items.push({ id: item.path, name: item.label });
    }
    for (const item of quickPaths) {
      items.push({ id: item.path, name: item.label });
    }
    return items;
  }, [drives, quickPaths]);

  if (!open) {
    return null;
  }

  const crumbs = splitPath(path);
  const parent = listing?.parent ?? null;
  const heading = _title ?? (directoryMode ? "选择项目目录" : "添加文件或图片");
  const statusText = `已选择 ${selected.size} 项`;
  const primaryLabel = primaryActionLabel || (directoryMode ? "选择此文件夹" : "选择文件");
  const allowCurrentFolder = Boolean(directoryMode && path && !hideChooseCurrentButton);
  const primaryDisabled =
    directoryMode && hideChooseCurrentButton
      ? selected.size === 0 && !activeEntry && !path
      : selected.size === 0 && !activeEntry;
  const displayPath = normalizeDisplayPath(path);

  const chooseCurrentFolder = () => {
    onAttach([
      {
        name: crumbs[crumbs.length - 1] ?? path,
        path,
        isDir: true,
      },
    ]);
    onClose();
  };

  const handleSidebarKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    const key = typeAheadKey(event);
    if (!key) {
      return;
    }
    event.preventDefault();
    runTypeAhead(key, sidebarItems, sidebarFocus || null, (id) => {
      setSidebarFocus(id);
      revealInContainer(sidebarRef.current, id);
    });
  };

  const handleListKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    const target = event.target as HTMLElement | null;
    const tag = target?.tagName;
    if (tag === "INPUT" || tag === "TEXTAREA" || target?.isContentEditable) {
      return;
    }
    if ((event.key === "a" || event.key === "A") && event.ctrlKey) {
      event.preventDefault();
      selectAll();
      return;
    }
    const key = typeAheadKey(event);
    if (!key) {
      return;
    }
    event.preventDefault();
    runTypeAhead(
      key,
      entries.map((entry) => ({ id: entry.path, name: entry.name })),
      activePath || null,
      (id) => {
        const hit = entries.find((entry) => entry.path === id);
        if (!hit) {
          return;
        }
        selectSingle(hit);
        revealInContainer(listRef.current, id);
      },
    );
  };

  const handleDragStartPaths = (paths: string[]) => {
    draggedPathsRef.current = paths;
  };

  const handleDragEnd = () => {
    draggedPathsRef.current = [];
    setDragDropTarget(null);
  };

  const handleDragOverPath = (target: string) => {
    if (dragDropTarget !== target) {
      setDragDropTarget(target);
    }
  };

  const handleDragLeavePath = (target: string) => {
    if (dragDropTarget === target) {
      setDragDropTarget(null);
    }
  };

  const handleDropOnFolder = (target: string) => {
    const list = draggedPathsRef.current;
    setDragDropTarget(null);
    draggedPathsRef.current = [];
    void moveDraggedTo(list, target);
  };

  const handleEntryKeyDown = (event: React.KeyboardEvent, entry: FilePickerEntry) => {
    if (event.key === "Enter") {
      event.preventDefault();
      openEntry(entry);
    } else if (event.key === " ") {
      event.preventDefault();
      toggle(entry);
    } else if (event.key === "a" || event.key === "A") {
      if (event.ctrlKey) {
        event.preventDefault();
        selectAll();
      }
    }
  };

  return (
    <div className="lunac-v2-modal-backdrop lunac-file-picker__backdrop" data-testid="file-picker-backdrop" onClick={onClose}>
      <div
        className="lunac-v2-modal lunac-file-picker__dialog lunac-file-picker"
        role="dialog"
        aria-modal="true"
        aria-label={heading}
        onClick={(event) => event.stopPropagation()}
      >
        <FilePickerTabBar
          tabs={tabs}
          activeTabId={activeTabId}
          onSwitchTab={switchTab}
          onCloseTab={closeTab}
          onClose={onClose}
        />

        <FilePickerToolbar
          historyLength={history.length}
          onBack={goBack}
          onReload={reload}
          pathBarRef={pathBarRef}
          address={address}
          setAddress={setAddress}
          navigate={navigate}
          pathOpen={pathOpen}
          setPathOpen={setPathOpen}
          setPathIndex={setPathIndex}
          candidates={visibleCandidates}
          activeCandidateIndex={activeCandidateIndex}
          jumpToPath={jumpToPath}
          query={query}
          setQuery={setQuery}
        />

        <FilePickerFilterBar
          typeKey={typeKey}
          setTypeKey={setTypeKey}
          typeOpen={typeOpen}
          setTypeOpen={setTypeOpen}
          viewMode={viewMode}
          setViewMode={setViewMode}
          sortField={sortField}
          sortDir={sortDir}
          sortOpen={sortOpen}
          setSortOpen={setSortOpen}
          onApplySort={applySort}
          onChooseSortDir={chooseSortDir}
          folderCount={folderCount}
          fileCount={fileCount}
        />

        <div className="lunac-file-picker__body">
          <FilePickerSidebar
            path={path}
            containerRef={sidebarRef}
            focusId={sidebarFocus}
            drives={drives}
            quickPaths={quickPaths}
            onNavigate={navigate}
            onKeyDown={handleSidebarKeyDown}
          />

          <FilePickerListPanel
            viewMode={viewMode}
            sortField={sortField}
            sortDir={sortDir}
            onApplySort={applySort}
            multiSelect={multiSelect}
            listRef={listRef}
            onListContextMenu={(event) => openContextMenu(event, null)}
            onListKeyDown={handleListKeyDown}
            parent={parent}
            onNavigate={navigate}
            onOpenTab={openInNewTab}
            permissionDenied={permissionDenied}
            error={error}
            displayPath={displayPath}
            onUseNativePicker={useNativePicker}
            capsule={capsule}
            mkdirOpen={mkdirOpen}
            mkdirName={mkdirName}
            onMkdirNameChange={setMkdirName}
            onMkdirConfirm={() => void confirmMkdir()}
            onMkdirCancel={() => setMkdirOpen(false)}
          >
            <FilePickerRows
              entries={entries}
              selected={selected}
              activePath={activePath}
              viewMode={viewMode}
              dragDropTarget={dragDropTarget}
              loading={loading}
              error={error}
              permissionDenied={permissionDenied}
              visible={visible}
              onDragStartPaths={handleDragStartPaths}
              onDragEnd={handleDragEnd}
              onDragOverPath={handleDragOverPath}
              onDragLeavePath={handleDragLeavePath}
              onDropOnFolder={handleDropOnFolder}
              onEntryClick={handleEntryClick}
              onOpenEntry={openEntry}
              onOpenTab={openInNewTab}
              onContextMenu={openContextMenu}
              onEntryKeyDown={handleEntryKeyDown}
            />
          </FilePickerListPanel>

          <FilePickerPreview entry={activeEntry} preview={preview} />
        </div>

        <FilePickerFooter
          statusText={statusText}
          notice={notice}
          allowCurrentFolder={allowCurrentFolder}
          primaryLabel={primaryLabel}
          primaryDisabled={primaryDisabled}
          onChooseCurrentFolder={chooseCurrentFolder}
          onCancel={onClose}
          onConfirm={confirm}
        />
      </div>
      {menu ? (
        <FilePickerContextMenu
          menu={menu}
          menuRef={rootRef}
          canPaste={Boolean(clipboard && displayPath)}
          canMkdir={Boolean(displayPath)}
          onOpen={runOpen}
          onReveal={runReveal}
          onCopyPaths={runCopyPaths}
          onClip={runClip}
          onPaste={runPaste}
          onStartMkdir={() => {
            setMenu(null);
            setMkdirName("新建文件夹");
            setMkdirOpen(true);
          }}
          onDelete={runDelete}
        />
      ) : null}
    </div>
  );
}
