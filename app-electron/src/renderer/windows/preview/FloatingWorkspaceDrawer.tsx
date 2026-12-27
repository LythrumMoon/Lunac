/**
 * Floating workspace tree button + drawer.
 *
 * The preview used to spend a fixed ~240px column on the file tree. This
 * component hands that width back to the document: a 36x36 button floats in
 * the top-left corner of the render container, and the tree lives in a
 * draggable overlay that already carries the workspace settings (project
 * switch / add file / category pill with a live file search).
 *
 * Geometry, badge formatting and persistence live in
 * `floatingWorkspaceGeometry.ts`; the button, the combobox dropdown and the
 * shared icons live in their own files. Everything is re-exported here.
 */
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { WorkspaceFileEntry } from "./WorkspacePathBar";
import {
  WorkspaceTree,
  type WorkspaceDirectoryEntry,
  type WorkspaceProject,
  type WorkspaceTreeView,
} from "./WorkspaceTree";
import {
  DRAG_CLICK_THRESHOLD,
  FAB_SIZE,
  FLOAT_MARGIN,
  clampFloatingPos,
  computeDrawerPlacement,
  drawerSizeFor,
  fabPosFromRatio,
  readStoredRatio,
  writeStoredRatio,
  type FloatingPoint,
  type FloatingSize,
} from "./floatingWorkspaceGeometry";
import { FloatingTreeFab } from "./FloatingTreeFab";
import { FloatingTreePopover, type PillCategory } from "./FloatingTreePopover";
import {
  ICON_ADD_FILE,
  ICON_COLLAPSE,
  ICON_FOLDER,
  ICON_PIN,
  ICON_SWAP,
  StrokeIcon,
} from "./FloatingTreeChrome";

export {
  DRAWER_MAX_HEIGHT,
  DRAWER_WIDTH,
  DRAG_CLICK_THRESHOLD,
  FAB_SIZE,
  FLOAT_MARGIN,
  FLOATING_TREE_POS_KEY,
  badgeModeFor,
  clampFloatingPos,
  computeDrawerPlacement,
  drawerSizeFor,
  fabPosFromRatio,
  floatingTreeTitle,
  formatBadgeCount,
  formatBadgeDelta,
  readStoredRatio,
  writeStoredRatio,
} from "./floatingWorkspaceGeometry";
export type {
  DrawerPlacement,
  DrawerQuadrant,
  FloatingPoint,
  FloatingSize,
} from "./floatingWorkspaceGeometry";

export interface FloatingWorkspaceDrawerProps {
  projects?: WorkspaceProject[];
  projectRoot?: string;
  workspaceRoot?: string;
  loadDirectory?: (path: string) => Promise<WorkspaceDirectoryEntry[]>;
  onOpenFile?: (path: string, sessionId: string, projectId: string) => void;
  onSelectSession?: (sessionId: string, projectId: string) => void;
  onChangeWorkspace?: () => void;
  onAddFile?: () => void;
  onCreateFile?: (parent: string) => void;
  onRevealInExplorer?: (path: string) => void;
  onCopyPath?: (path: string) => void;
  onCopy?: (path: string) => void;
  onDelete?: (path: string) => void;
  externalItems?: readonly string[];
  onClearExternal?: () => void;
  onRemoveExternalItem?: (path: string) => void;
  focusPath?: string;
  focusNonce?: number;
  viewRequest?: { view: WorkspaceTreeView; nonce?: number } | null;
  onSearchWorkspaceFiles?: (query: string) => Promise<WorkspaceFileEntry[]>;
  modifiedCount?: number;
  deletedCount?: number;
  /** Controlled open state. Omit to let the drawer own it. */
  open?: boolean;
  /** Called whenever the drawer wants to open or fold away. */
  onOpenChange?: (next: boolean) => void;
}

/** 右下角拖拽缩放：宽度夹在 240..560。 */
const DRAWER_MIN_WIDTH = 240;
const DRAWER_MAX_WIDTH = 560;
/** 高度夹在 200..容器高度 - 24（底边始终留 24px）。 */
const DRAWER_MIN_HEIGHT = 200;
const DRAWER_BOTTOM_GAP = 24;

/** 拖拽缩放后的尺寸夹回合法区间：宽 240..560，高 200..container.height - 24。 */
function clampDrawerSize(size: FloatingSize, container: FloatingSize): FloatingSize {
  const maxHeight = Math.max(DRAWER_MIN_HEIGHT, container.height - DRAWER_BOTTOM_GAP);
  return {
    width: Math.min(DRAWER_MAX_WIDTH, Math.max(DRAWER_MIN_WIDTH, Math.round(size.width))),
    height: Math.min(maxHeight, Math.max(DRAWER_MIN_HEIGHT, Math.round(size.height))),
  };
}

export function FloatingWorkspaceDrawer({
  projects = [],
  projectRoot = "",
  workspaceRoot = "",
  loadDirectory,
  onOpenFile,
  onSelectSession,
  onChangeWorkspace,
  onAddFile,
  onCreateFile,
  onRevealInExplorer,
  onCopyPath,
  onCopy,
  onDelete,
  externalItems = [],
  onClearExternal,
  onRemoveExternalItem,
  focusPath = "",
  focusNonce = 0,
  viewRequest = null,
  onSearchWorkspaceFiles,
  modifiedCount = 0,
  deletedCount = 0,
  open: openProp,
  onOpenChange,
}: FloatingWorkspaceDrawerProps) {
  const root = (workspaceRoot || projectRoot || "").trim();
  const hostRef = useRef<HTMLDivElement | null>(null);
  const fabRef = useRef<HTMLButtonElement | null>(null);
  const searchRef = useRef<HTMLInputElement | null>(null);
  const appliedNonceRef = useRef(viewRequest?.nonce ?? 0);

  const [container, setContainer] = useState<FloatingSize>({ width: 0, height: 0 });
  const [fabPos, setFabPos] = useState<FloatingPoint>({ x: FLOAT_MARGIN, y: FLOAT_MARGIN });
  const [openState, setOpenState] = useState(false);
  const open = openProp ?? openState;
  /**
   * F2 修复：`setOpen` / `closeDrawer` 曾经用 `useCallback` 捕获初始 `open`
   * （受控模式下永远是 `false`），于是 `<<` 收起按钮走 `want !== open` 时
   * 判定为「没变化」直接跳过 `onOpenChange`，点击毫无反应。用一个 ref 拿
   * 最新值，`setOpen` 就能保持稳定且始终读得到真实开关状态。
   */
  const openRef = useRef(open);
  openRef.current = open;
  const setOpen = useCallback(
    (next: boolean | ((current: boolean) => boolean)) => {
      const current = openRef.current;
      const want = typeof next === "function" ? next(current) : next;
      if (openProp === undefined) {
        setOpenState(want);
      }
      if (want !== current) {
        onOpenChange?.(want);
      }
    },
    [openProp, onOpenChange],
  );
  const [pinned, setPinned] = useState(false);
  const [view, setView] = useState<WorkspaceTreeView>("sessions");
  const [viewNonce, setViewNonce] = useState(0);
  const [pillOpen, setPillOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [results, setResults] = useState<WorkspaceFileEntry[]>([]);
  const [activeIndex, setActiveIndex] = useState(0);
  const [searching, setSearching] = useState(false);
  /** F2：顶栏拖动后的抽屉左上角；`null` = 跟随 fab 自动落位。 */
  const [drawerPos, setDrawerPos] = useState<FloatingPoint | null>(null);
  /** 右下角拖拽缩放后的尺寸；`null` = 跟随 `drawerSizeFor` 的默认尺寸。 */
  const [drawerSizeOverride, setDrawerSizeOverride] = useState<FloatingSize | null>(null);
  /** 抽屉当前尺寸：手动拖过右下角就用夹过的自定义尺寸，否则用按容器算出的默认尺寸。 */
  const drawerSize: FloatingSize = drawerSizeOverride
    ? clampDrawerSize(drawerSizeOverride, container)
    : drawerSizeFor(container, FLOAT_MARGIN);

  /* ---- container measurement: re-clamp on mount and on every resize ---- */
  useLayoutEffect(() => {
    const host = hostRef.current;
    if (!host) {
      return;
    }
    const measure = () => {
      const rect = host.getBoundingClientRect();
      const width = rect.width || host.clientWidth || 0;
      const height = rect.height || host.clientHeight || 0;
      setContainer((current) =>
        current.width === width && current.height === height ? current : { width, height },
      );
    };
    measure();
    if (typeof ResizeObserver === "undefined") {
      window.addEventListener("resize", measure);
      return () => window.removeEventListener("resize", measure);
    }
    const observer = new ResizeObserver(measure);
    observer.observe(host);
    return () => observer.disconnect();
  }, []);

  const ready = container.width > 0 && container.height > 0;

  useEffect(() => {
    if (!ready) {
      return;
    }
    setFabPos((current) =>
      clampFloatingPos(current, { width: FAB_SIZE, height: FAB_SIZE }, container, FLOAT_MARGIN),
    );
  }, [ready, container]);

  // First real measurement only: later resizes keep the live (clamped) position.
  useEffect(() => {
    if (ready) {
      setFabPos(fabPosFromRatio(readStoredRatio(), container));
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ready]);

  useEffect(() => {
    if (externalItems.length === 0 && view === "external") {
      setView("sessions");
      setViewNonce((nonce) => nonce + 1);
    }
  }, [externalItems.length, view]);

  /** Typed navigation from chat forces the view and reveals the drawer. */
  useEffect(() => {
    const nonce = viewRequest?.nonce ?? 0;
    if (!viewRequest || nonce <= appliedNonceRef.current) {
      return;
    }
    appliedNonceRef.current = nonce;
    setView(viewRequest.view);
    setViewNonce(nonce);
    setOpen(true);
  }, [viewRequest]);

  /** 容器尺寸变化（窗口缩放 / 侧栏开合）时把抽屉重新夹回可见区域内。 */
  useEffect(() => {
    if (!ready) {
      return;
    }
    setDrawerPos((current) =>
      current
        ? clampFloatingPos(current, drawerSizeFor(container, FLOAT_MARGIN), container, FLOAT_MARGIN)
        : current,
    );
  }, [ready, container]);

  const closeDrawer = useCallback(() => {
    setOpen(false);
    setPillOpen(false);
    setQuery("");
    setResults([]);
    setDrawerPos(null);
  }, [setOpen]);

  /** 收起浮窗：即使开启 Pin 也强制一键收起（同时关掉胶囊搜索）。 */
  const collapseDrawer = useCallback(() => {
    setPinned(false);
    closeDrawer();
  }, [closeDrawer]);

  /**
   * F2：整条顶栏即拖拽手柄。按住顶栏移动就平移浮窗位置（按角落贴靠），
   * 没有位移则什么都不做；按钮自己 `stopPropagation`，所以仍可正常点击。
   * 抽屉的 top/left 由 `state pos` 决定，不再只绑在 36px 的 fab 上。
   */
  const onHeaderMouseDown = (event: React.MouseEvent<HTMLElement>) => {
    if (event.button !== 0) {
      return;
    }
    // 顶栏里的按钮 / 输入框不接受拖拽，点击语义优先。
    const target = event.target as HTMLElement | null;
    if (target?.closest("button, input, a")) {
      return;
    }
    event.preventDefault();
    const startX = event.clientX;
    const startY = event.clientY;
    const size = drawerSize;
    const origin: FloatingPoint = drawerPos ?? {
      x: computeDrawerPlacement(
        fabPos,
        { width: FAB_SIZE, height: FAB_SIZE },
        size,
        container,
        FLOAT_MARGIN,
      ).left,
      y: computeDrawerPlacement(
        fabPos,
        { width: FAB_SIZE, height: FAB_SIZE },
        size,
        container,
        FLOAT_MARGIN,
      ).top,
    };
    let moved = false;
    let latest = origin;
    const onMove = (moveEvent: MouseEvent) => {
      const dx = moveEvent.clientX - startX;
      const dy = moveEvent.clientY - startY;
      if (!moved && Math.hypot(dx, dy) > DRAG_CLICK_THRESHOLD) {
        moved = true;
      }
      if (!moved) {
        return;
      }
      latest = clampFloatingPos(
        { x: origin.x + dx, y: origin.y + dy },
        size,
        container,
        FLOAT_MARGIN,
      );
      setDrawerPos(latest);
    };
    const onUp = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
      if (moved) {
        setDrawerPos(latest);
      }
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  };

  /** Un-pinned drawers fold away on Escape and on any click outside. */
  useEffect(() => {
    if (!open || pinned) {
      return;
    }
    const outside = (target: EventTarget | null) =>
      !(target instanceof Node) ||
      (!hostRef.current?.contains(target) && !fabRef.current?.contains(target));
    const onPointerDown = (event: MouseEvent) => {
      if (outside(event.target)) {
        closeDrawer();
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        closeDrawer();
      }
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open, pinned, closeDrawer]);

  /** Button drag vs click: travel above 4px is a drag, otherwise a toggle. */
  const onFabPointerDown = (event: React.MouseEvent<HTMLButtonElement>) => {
    if (event.button !== 0) {
      return;
    }
    const startX = event.clientX;
    const startY = event.clientY;
    const origin = fabPos;
    let moved = false;
    let latest = origin;
    const onMove = (moveEvent: MouseEvent) => {
      const dx = moveEvent.clientX - startX;
      const dy = moveEvent.clientY - startY;
      if (!moved && Math.hypot(dx, dy) > DRAG_CLICK_THRESHOLD) {
        moved = true;
      }
      if (!moved) {
        return;
      }
      latest = clampFloatingPos(
        { x: origin.x + dx, y: origin.y + dy },
        { width: FAB_SIZE, height: FAB_SIZE },
        container,
        FLOAT_MARGIN,
      );
      setFabPos(latest);
    };
    const onUp = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
      if (moved) {
        writeStoredRatio(latest, container);
        return;
      }
      setOpen((current) => {
        if (!current) {
          return true;
        }
        setPillOpen(false);
        return false;
      });
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  };

  /**
   * 右下角隐形缩放手柄：按住拖动实时改抽屉宽高。
   * 宽夹在 240..560，高夹在 200..container.height - 24。
   */
  const onResizeHandleMouseDown = (event: React.MouseEvent<HTMLDivElement>) => {
    if (event.button !== 0) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    const startX = event.clientX;
    const startY = event.clientY;
    const startWidth = drawerSize.width;
    const startHeight = drawerSize.height;
    const onMove = (moveEvent: MouseEvent) => {
      setDrawerSizeOverride(
        clampDrawerSize(
          {
            width: startWidth + (moveEvent.clientX - startX),
            height: startHeight + (moveEvent.clientY - startY),
          },
          container,
        ),
      );
    };
    const onUp = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  };

  /** Title text: the matching project name, else the workspace leaf. */
  const projectName = useMemo(() => {
    const matched = projects.find((project) => (project.workspace ?? "").trim() === root);
    if (matched?.name) {
      return matched.name;
    }
    if (projects[0]?.name) {
      return projects[0].name;
    }
    const leaf = root.replace(/[\\/]+$/, "").split(/[\\/]/).filter(Boolean).pop();
    return leaf || "工作区";
  }, [projects, root]);

  const sessionFileCount = useMemo(() => {
    const seen = new Set<string>();
    for (const project of projects) {
      for (const session of project.sessions ?? []) {
        for (const file of session.files ?? []) {
          seen.add(file.path);
        }
      }
    }
    return seen.size;
  }, [projects]);

  useEffect(() => {
    if (!pillOpen) {
      return undefined;
    }
    const timer = window.setTimeout(() => searchRef.current?.focus(), 0);
    return () => window.clearTimeout(timer);
  }, [pillOpen]);

  /** Debounced live workspace file search while the pill dropdown is open. */
  useEffect(() => {
    if (!pillOpen) {
      return undefined;
    }
    const needle = query.trim();
    if (!needle || !onSearchWorkspaceFiles) {
      setResults([]);
      setActiveIndex(0);
      setSearching(false);
      return undefined;
    }
    let cancelled = false;
    setSearching(true);
    const timer = window.setTimeout(() => {
      void onSearchWorkspaceFiles(needle)
        .then((found) => {
          if (!cancelled) {
            setResults(found);
            setActiveIndex(0);
          }
        })
        .catch(() => {
          if (!cancelled) {
            setResults([]);
          }
        })
        .finally(() => {
          if (!cancelled) {
            setSearching(false);
          }
        });
    }, 120);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [pillOpen, query, onSearchWorkspaceFiles]);

  const pillLabel =
    view === "sessions"
      ? `会话 · ${sessionFileCount}`
      : view === "all"
        ? `项目 · ${projectName}`
        : `额外 · ${externalItems.length}`;

  const applyView = useCallback((next: WorkspaceTreeView) => {
    setView(next);
    setViewNonce((nonce) => nonce + 1);
    setPillOpen(false);
    setQuery("");
    setResults([]);
  }, []);

  const openSearchFile = useCallback(
    (entry: WorkspaceFileEntry) => {
      onOpenFile?.(entry.path, "", projects[0]?.id ?? "");
      setPillOpen(false);
      setQuery("");
      setResults([]);
      if (!pinned) {
        closeDrawer();
      }
    },
    [onOpenFile, projects, pinned, closeDrawer],
  );

  const onSearchKeyDown = (event: React.KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      if (results.length > 0) {
        const step = event.key === "ArrowDown" ? 1 : -1;
        setActiveIndex((index) => (index + step + results.length) % results.length);
      }
      return;
    }
    if (event.key === "Enter") {
      const picked = results[activeIndex];
      if (picked) {
        event.preventDefault();
        openSearchFile(picked);
      }
      return;
    }
    if (event.key === "Escape") {
      event.preventDefault();
      if (query) {
        setQuery("");
        setResults([]);
      } else {
        setPillOpen(false);
      }
    }
  };

  /** 顶栏拖动时不能引用自身，先把当前尺寸与容器拿在手里。 */
  const autoPlacement = computeDrawerPlacement(
    fabPos,
    { width: FAB_SIZE, height: FAB_SIZE },
    drawerSize,
    container,
    FLOAT_MARGIN,
  );
  // 手动拖动过顶栏后用抽屉自己的位置，否则跟随 fab 的角落自动落位。
  const placement = drawerPos
    ? { ...autoPlacement, left: drawerPos.x, top: drawerPos.y }
    : autoPlacement;
  const needle = query.trim();
  const treeViewRequest = useMemo(() => ({ view, nonce: viewNonce }), [view, viewNonce]);

  const categories: PillCategory[] = [
    { key: "sessions", label: "会话", meta: `${sessionFileCount} 个文件` },
    { key: "all", label: "项目（全部文件）", meta: projectName },
    ...(externalItems.length > 0
      ? [{ key: "external" as WorkspaceTreeView, label: "额外挂载", meta: `${externalItems.length}` }]
      : []),
  ];

  return (
    <div className="lunac-float-tree__host" ref={hostRef}>
      <FloatingTreeFab
        buttonRef={fabRef}
        pos={fabPos}
        open={open}
        modifiedCount={modifiedCount}
        deletedCount={deletedCount}
        onPointerDown={onFabPointerDown}
        onToggle={() => setOpen((current) => !current)}
      />

      {open ? (
        <section
          className="lunac-float-tree__drawer"
          data-testid="floating-workspace-tree-drawer"
          data-quadrant={placement.quadrant}
          role="dialog"
          aria-label="工作区文件树"
          style={{
            left: `${placement.left}px`,
            top: `${placement.top}px`,
            width: `${drawerSize.width}px`,
            maxHeight: `${drawerSize.height}px`,
          }}
          onMouseDown={(event) => event.stopPropagation()}
        >
          <header
            className="lunac-float-tree__bar"
            data-testid="floating-tree-drag-handle"
            onMouseDown={onHeaderMouseDown}
          >
            <div className="lunac-float-tree__pillwrap">
              <button
                type="button"
                className="lunac-float-tree__pill"
                data-testid="floating-tree-pill"
                aria-haspopup="listbox"
                aria-expanded={pillOpen}
                title={root || projectName}
                onClick={() => setPillOpen((current) => !current)}
              >
                <StrokeIcon d={ICON_FOLDER} size={13} />
                <span className="lunac-float-tree__pill-label">{pillLabel}</span>
                <span className="lunac-float-tree__pill-caret" aria-hidden="true">
                  ▾
                </span>
              </button>

              {pillOpen ? (
                <FloatingTreePopover
                  workspaceRoot={root}
                  view={view}
                  categories={categories}
                  query={query}
                  needle={needle}
                  results={results}
                  activeIndex={activeIndex}
                  searching={searching}
                  inputRef={searchRef}
                  onQueryChange={setQuery}
                  onKeyDown={onSearchKeyDown}
                  onActiveIndex={setActiveIndex}
                  onApplyView={applyView}
                  onOpenFile={openSearchFile}
                />
              ) : null}
            </div>

            <div className="lunac-float-tree__actions">
              <button
                type="button"
                className="lunac-float-tree__action"
                data-testid="floating-tree-change-workspace"
                title="更换项目 / 工作区"
                aria-label="更换项目 / 工作区"
                onMouseDown={(event) => event.stopPropagation()}
                onClick={() => onChangeWorkspace?.()}
              >
                <StrokeIcon d={ICON_SWAP} />
              </button>
              <button
                type="button"
                className="lunac-float-tree__action"
                data-testid="floating-tree-pin"
                data-active={pinned ? "true" : "false"}
                title={pinned ? "取消固定浮层" : "固定浮层（常开）"}
                aria-label="固定浮层"
                aria-pressed={pinned}
                onMouseDown={(event) => event.stopPropagation()}
                onClick={() => setPinned((current) => !current)}
              >
                <StrokeIcon d={ICON_PIN} />
              </button>
              <button
                type="button"
                className="lunac-float-tree__action lunac-float-tree__action--collapse"
                data-testid="floating-tree-collapse"
                title="收起浮窗"
                aria-label="收起浮窗"
                onMouseDown={(event) => event.stopPropagation()}
                onClick={() => collapseDrawer()}
              >
                <StrokeIcon d={ICON_COLLAPSE} size={16} />
              </button>
            </div>
          </header>

          <div className="lunac-float-tree__body">
            <WorkspaceTree
              key={`float-tree-${root}`}
              embedded
              projects={projects}
              projectRoot={projectRoot}
              loadDirectory={loadDirectory}
              onOpenFile={(path, sessionId, projectId) => {
                onOpenFile?.(path, sessionId, projectId);
                if (!pinned) {
                  closeDrawer();
                }
              }}
              onSelectSession={onSelectSession}
              onCreateFile={onCreateFile}
              onRevealInExplorer={onRevealInExplorer}
              onCopyPath={onCopyPath}
              onCopy={onCopy}
              onDelete={onDelete}
              externalItems={externalItems}
              onClearExternal={onClearExternal}
              onRemoveExternalItem={onRemoveExternalItem}
              focusPath={focusPath}
              focusNonce={focusNonce}
              viewRequest={treeViewRequest}
            />
            {onAddFile ? (
              <button
                type="button"
                className="lunac-float-tree__addrow"
                data-testid="floating-tree-add-file"
                title="添加文件"
                aria-label="添加文件"
                onClick={() => onAddFile()}
              >
                <StrokeIcon d={ICON_ADD_FILE} size={13} />
                <span>添加文件</span>
              </button>
            ) : null}
          </div>
          <div
            className="lunac-float-tree__resize-se"
            data-testid="floating-tree-resize-se"
            role="separator"
            aria-label="拖动调整文件树大小"
            title="拖动调整文件树大小"
            onMouseDown={onResizeHandleMouseDown}
          />
        </section>
      ) : null}
    </div>
  );
}

export default FloatingWorkspaceDrawer;
