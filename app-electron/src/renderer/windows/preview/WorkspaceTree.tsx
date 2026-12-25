/**
 * Preview file tree (v2 fidelity).
 *
 * Header: folder icon + `工作区` + the truncated workspace path, with
 * `更换工作区` and `添加文件` icon buttons on the right. Below it a 2-way
 * segmented switcher: `会话` (changed files included) | `全部文件`. The list
 * itself shows a chevron, folder/file SVG icons and a right-aligned
 * human-readable file size.
 *
 * Selection follows Windows Explorer: Ctrl+Click toggles, Shift+Click selects a
 * range, Ctrl+A selects everything visible. A plain click both selects the row
 * and opens the file (or toggles the folder); modifier clicks only select.
 */

import { useEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from "react";

import {
  isPathInsideWorkspace,
  workspaceAncestorDirectories,
} from "../chat/ChatStream";
import type { SummaryTurnInput } from "../chat/sessionSummary";

/**
 * Tree layout that must survive a relaunch.
 *
 * The switcher position and the folded session groups were component state
 * only, so every launch dropped the user back on the first tab with everything
 * expanded — it read as "the panel reset itself".
 */
export const TREE_VIEW_STORAGE_KEY = "lunac.preview.treeView";
export const TREE_COLLAPSED_STORAGE_KEY = "lunac.preview.treeCollapsed";

function readStoredView(): WorkspaceTreeView {
  if (typeof window === "undefined") {
    return "sessions";
  }
  try {
    return window.localStorage.getItem(TREE_VIEW_STORAGE_KEY) === "all" ? "all" : "sessions";
  } catch {
    return "sessions";
  }
}

function readStoredCollapsed(): Set<string> {
  if (typeof window === "undefined") {
    return new Set();
  }
  try {
    const raw = window.localStorage.getItem(TREE_COLLAPSED_STORAGE_KEY);
    const parsed: unknown = raw ? JSON.parse(raw) : null;
    return Array.isArray(parsed)
      ? new Set(parsed.filter((item): item is string => typeof item === "string"))
      : new Set();
  } catch {
    return new Set();
  }
}

export interface WorkspaceFile {
  path: string;
  additions?: number;
  deletions?: number;
  status?: "M" | "A" | "D";
  size?: number;
}

export interface WorkspaceSession {
  id: string;
  title: string;
  files: WorkspaceFile[];
  /**
   * Real per-turn transcript, when the caller has it. The 会话摘要 tree turns
   * this into one level-2 row per turn; without it the tree falls back to a
   * single row holding the session's files.
   */
  turns?: readonly SummaryTurnInput[];
}

export interface WorkspaceProject {
  id: string;
  name: string;
  workspace?: string;
  sessions: WorkspaceSession[];
}

export interface WorkspaceDirectoryEntry {
  name: string;
  path: string;
  isDir: boolean;
  size?: number;
}

export interface WorkspaceTreeProps {
  projects: WorkspaceProject[];
  projectRoot?: string;
  loadDirectory?: (path: string) => Promise<WorkspaceDirectoryEntry[]>;
  onOpenFile?: (path: string, sessionId: string, projectId: string) => void;
  onSelectSession?: (sessionId: string, projectId: string) => void;
  className?: string;
  /** `更换工作区` in the header. */
  onChangeWorkspace?: () => void;
  /** `添加文件` in the header. */
  onAddFile?: () => void;
  /** Context-menu actions wired to the workspace APIs. */
  onCreateFile?: (parent: string) => void;
  onRevealInExplorer?: (path: string) => void;
  onCopyPath?: (path: string) => void;
  onCopy?: (path: string) => void;
  onDelete?: (path: string) => void;
  /**
   * Mounted out-of-workspace paths. The `额外` tab is HIDDEN while this is
   * empty; mounting one reveals it, clearing hides it again.
   */
  externalItems?: readonly string[];
  /** `清空`: drop every mounted external item. */
  onClearExternal?: () => void;
  /** Per-row `×` in the `额外` tab: unmount just this external item. */
  onRemoveExternalItem?: (path: string) => void;
  /** Typed navigation from chat: switch to `all` and reveal this directory. */
  focusPath?: string;
  /** Bumps on every request so clicking the same directory works again. */
  focusNonce?: number;
  /** Forces a view (used when an external item is mounted). */
  viewRequest?: { view: WorkspaceTreeView; nonce?: number } | null;
  /**
   * Mounted inside the floating drawer: the drawer's own header already shows
   * the workspace name, the 更换工作区 / 添加文件 buttons and the category pill,
   * so the duplicate in-tree header row and tab strip are hidden.
   */
  embedded?: boolean;
}

export type WorkspaceTreeView = "sessions" | "all" | "external";

/** `3.6 KB` / `645 B` / `1.2 MB` - the right-aligned size column. */
export function formatFileSize(bytes?: number): string {
  if (bytes === undefined || !Number.isFinite(bytes) || bytes < 0) {
    return "";
  }
  if (bytes < 1024) {
    return `${Math.round(bytes)} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${(bytes / 1024).toFixed(1)} KB`;
  }
  if (bytes < 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  }
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(1)} GB`;
}

/** Middle-truncate a path so the workspace root stays readable. */
export function truncatePath(path: string, max = 42): string {
  const flat = path.replace(/\\/g, "/");
  if (flat.length <= max) {
    return flat;
  }
  const keep = Math.max(4, Math.floor((max - 3) / 2));
  return `${flat.slice(0, keep)}...${flat.slice(flat.length - keep)}`;
}

function normalizePath(path: string): string {
  return path.replace(/\\/g, "/").replace(/\/+$/, "");
}

export function fileName(path: string): string {
  const parts = normalizePath(path).split("/").filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

/**
 * One-off scratch artifacts (`.scratch/`, `/.tmp/`, `/tmp/`). They are write
 * products of a single turn — `download.ps1` and friends — and would otherwise
 * bury the real deliverables in the `会话` file list, so they fold away.
 */
export function isScratchWorkspacePath(path: string): boolean {
  const normalized = normalizePath(path ?? "").toLowerCase();
  if (!normalized) {
    return false;
  }
  const padded = `${normalized.startsWith("/") ? "" : "/"}${normalized}`;
  return (
    padded.includes("/.scratch/") ||
    padded.includes("/.tmp/") ||
    padded.includes("/tmp/")
  );
}

/** `true` when the file carries any per-session change metadata. */
function isChangedWorkspaceFile(file: WorkspaceFile): boolean {
  return (
    (file.status ?? "") !== "" ||
    typeof file.additions === "number" ||
    typeof file.deletions === "number"
  );
}

/**
 * Narrow-pane tree geometry.
 *
 * A 11px step keeps the name column readable in a 240px tree, and the total
 * inset stops growing at 48px (depth >= 5) so arbitrary nesting can never
 * squeeze the filename under ~110px or push a horizontal scrollbar out.
 */
export const TREE_INDENT_STEP_PX = 12;
export const TREE_MAX_INDENT_PX = 48;
/** Upper bound for a single-child chain fold, so a pathological tree stops. */
export const TREE_MAX_CHAIN_LINKS = 32;

/** Left inset for a row at `depth` (1 = direct child of the visible root). */
export function treeIndentForDepth(depth: number): number {
  const level = Math.max(0, depth - 1);
  return Math.min(level * TREE_INDENT_STEP_PX, TREE_MAX_INDENT_PX);
}

/** Full path + human-readable size for the row tooltip (metadata may hide). */
export function treeRowTitle(path: string, size?: number): string {
  const label = formatFileSize(size);
  return label ? `${path} · ${label}` : path;
}

export interface CompactedChain {
  /** Deepest directory folded into this row; children render from here. */
  path: string;
  /** Display label, e.g. `_attic / app-flutter-archive`. */
  name: string;
  /** Every directory folded into the row, shallowest first. */
  paths: string[];
}

/**
 * Fold `a / b / c` into a single row while each expanded directory holds
 * exactly one subdirectory and no files. Saves one indent level per folded
 * link, which is the cheapest width a deep tree can buy back.
 */
export function compactDirectoryChain(
  start: { path: string; name: string },
  childrenOf: (path: string) => readonly WorkspaceDirectoryEntry[] | undefined,
  isExpanded: (path: string) => boolean,
): CompactedChain {
  const chain: CompactedChain = { path: start.path, name: start.name, paths: [start.path] };
  let current = start;
  for (let guard = 0; guard < TREE_MAX_CHAIN_LINKS; guard += 1) {
    // Only the row's own folder has to be open: the deeper links are folded
    // into this row, so they are never shown (and never need their own state).
    if (current.path === start.path && !isExpanded(current.path)) {
      break;
    }
    const children = childrenOf(current.path);
    if (!children || children.length !== 1 || !children[0].isDir) {
      break;
    }
    const [only] = children;
    chain.path = only.path;
    chain.name = `${chain.name} / ${only.name}`;
    chain.paths.push(only.path);
    current = { path: only.path, name: only.name };
  }
  return chain;
}

/**
 * Directories whose listing has to be prefetched so a single-child chain can
 * fold all the way: the walk needs data for each link even though no row is
 * ever rendered for it. Capped by `TREE_MAX_CHAIN_LINKS`.
 */
export function chainPrefetchTargets(
  path: string,
  childrenOf: (path: string) => readonly WorkspaceDirectoryEntry[] | undefined,
): string[] {
  const targets: string[] = [];
  const seen = new Set<string>([path]);
  let current = path;
  for (let guard = 0; guard < TREE_MAX_CHAIN_LINKS; guard += 1) {
    const children = childrenOf(current);
    if (children === undefined) {
      // Unknown listing: fetching it is what continues (or ends) the chain.
      targets.push(current);
      return targets;
    }
    if (children.length !== 1 || !children[0].isDir) {
      return targets;
    }
    const only = children[0].path;
    if (seen.has(only)) {
      return targets;
    }
    seen.add(only);
    current = only;
  }
  return targets;
}

export interface TreeBreadcrumb {
  path: string;
  name: string;
  /** Deepest crumb (the current drill root) is not a navigation target. */
  current: boolean;
}

/**
 * `工作区 / lib / modules` style trail from the workspace root down to the
 * drilled folder. Empty when no drill-down is active.
 */
export function treeBreadcrumb(
  workspaceRoot: string,
  drillPath: string,
): TreeBreadcrumb[] {
  const base = normalizePath(workspaceRoot);
  const target = normalizePath(drillPath);
  if (!base || !target || target === base) {
    return [];
  }
  if (!target.startsWith(`${base}/`)) {
    return [];
  }
  const segments = target.slice(base.length).split("/").filter(Boolean);
  const crumbs: TreeBreadcrumb[] = [{ path: base, name: "工作区", current: false }];
  let current = base;
  for (const segment of segments) {
    current = `${current}/${segment}`;
    crumbs.push({ path: current, name: segment, current: false });
  }
  const last = crumbs[crumbs.length - 1];
  if (last) {
    last.current = true;
  }
  return crumbs;
}

export function sortDirectoryEntries(
  entries: readonly WorkspaceDirectoryEntry[],
): WorkspaceDirectoryEntry[] {
  return [...entries].sort((a, b) => {
    if (a.isDir !== b.isDir) {
      return a.isDir ? -1 : 1;
    }
    return a.name.localeCompare(b.name, "zh-Hans-CN", { sensitivity: "base" });
  });
}

/** Last path segment of `path`, separated by either slash style. */
function parentPathOf(path: string): string {
  const normalized = normalizePath(path);
  const index = normalized.lastIndexOf("/");
  return index > 0 ? normalized.slice(0, index) : normalized;
}

function fileKind(path: string): string {
  const name = fileName(path).toLowerCase();
  const dot = name.lastIndexOf(".");
  const ext = dot >= 0 ? name.slice(dot + 1) : "";
  if (["ts", "tsx", "js", "jsx", "rs", "py", "go", "java", "c", "cpp", "h"].includes(ext)) {
    return "code";
  }
  if (["json", "toml", "yaml", "yml", "ini", "conf"].includes(ext)) {
    return "config";
  }
  if (["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "ico"].includes(ext)) {
    return "image";
  }
  if (["md", "txt", "rst", "log"].includes(ext)) {
    return "text";
  }
  return "file";
}

function Chevron({ open }: { open: boolean }) {
  return (
    <svg
      className="lunac-workspace-tree__chevron"
      data-open={open ? "true" : "false"}
      width="12"
      height="12"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2.2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M9 6l6 6l-6 6" />
    </svg>
  );
}

function FileTypeIcon({ path, directory }: { path: string; directory?: boolean }) {
  if (directory) {
    return (
      <svg
        className="lunac-workspace-tree__icon"
        data-kind="folder"
        width="16"
        height="16"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.9"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
      >
        <path d="M3 6h7l2 2h9v11H3z" />
      </svg>
    );
  }
  const kind = fileKind(path);
  return (
    <svg
      className="lunac-workspace-tree__icon"
      data-kind={kind}
      width="16"
      height="16"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M6 3h8l4 4v14H6z" />
      <path d="M14 3v4h4" />
      {kind === "code" ? <path d="M9.5 12l-1.5 2l1.5 2M14.5 12l1.5 2l-1.5 2" /> : null}
      {kind === "config" ? <path d="M9 13h6M9 16h4" /> : null}
      {kind === "image" ? <circle cx="12" cy="14" r="2.2" /> : null}
      {kind === "text" ? <path d="M9 12h6M9 15h6M9 18h4" /> : null}
    </svg>
  );
}

export type TreeSelectionModifier = "none" | "toggle" | "range";

interface TreeContextState {
  path: string;
  isDir: boolean;
  x: number;
  y: number;
}

export function WorkspaceTree({
  projects,
  projectRoot = "",
  loadDirectory,
  onOpenFile,
  onSelectSession,
  className,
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
  embedded = false,
}: WorkspaceTreeProps) {
  const [view, setView] = useState<WorkspaceTreeView>(readStoredView);
  const [collapsed, setCollapsed] = useState<Set<string>>(readStoredCollapsed);
  const [expandedFolders, setExpandedFolders] = useState<Set<string>>(() => new Set());
  const [folderChildren, setFolderChildren] = useState<Record<string, WorkspaceDirectoryEntry[]>>({});
  const [loadingFolders, setLoadingFolders] = useState<Set<string>>(() => new Set());
  const [failedFolders, setFailedFolders] = useState<Set<string>>(() => new Set());
  const [selection, setSelection] = useState<Set<string>>(() => new Set());
  const [anchor, setAnchor] = useState<string | null>(null);
  const [context, setContext] = useState<TreeContextState | null>(null);
  const [highlightedPath, setHighlightedPath] = useState("");
  /**
   * `额外` 挂载项里已被探明不是目录的路径（无后缀文件 `LICENSE` / `Makefile`）。
   * 它们靠 `loadDirectory` 列举失败来判定，判定后不再显示展开箭头。
   */
  const [externalFiles, setExternalFiles] = useState<Set<string>>(() => new Set());
  /** `会话` 标签里的一次性临时产物默认折叠，按会话记录展开状态。 */
  const [scratchExpanded, setScratchExpanded] = useState<Set<string>>(() => new Set());
  /** Drill-down root: a temporary visual root, reset by the breadcrumb. */
  const [drillPath, setDrillPath] = useState("");
  const rowsRef = useRef<HTMLDivElement | null>(null);
  const viewRequestRef = useRef(0);
  const focusNonceRef = useRef(0);
  /** 已自动展开过的外部挂载项（每次挂载只自动展开一次）。 */
  const autoExpandedExternalRef = useRef<Set<string>>(new Set());

  const root = useMemo(() => {
    const candidate = projectRoot || projects.find((project) => project.workspace)?.workspace || "";
    return normalizePath(candidate);
  }, [projectRoot, projects]);
  const rootName = projects.find((project) => normalizePath(project.workspace ?? "") === root)?.name
    || (root ? fileName(root) : "工作区");
  const drillRoot = drillPath && root && drillPath !== root ? drillPath : "";
  const activeRoot = drillRoot || root;
  const activeRootName = drillRoot ? fileName(drillRoot) : rootName;
  const breadcrumbs = useMemo(() => treeBreadcrumb(root, drillRoot), [root, drillRoot]);

  useEffect(() => {
    setExpandedFolders(new Set());
    setFolderChildren({});
    setLoadingFolders(new Set());
    setHighlightedPath("");
    setDrillPath("");
  }, [root]);

  /** Harness requests (`挂载到额外` / typed directory nav) force a view. */
  useEffect(() => {
    const nonce = viewRequest?.nonce ?? 0;
    if (!viewRequest || nonce <= viewRequestRef.current) {
      return;
    }
    viewRequestRef.current = nonce;
    setView(viewRequest.view);
  }, [viewRequest]);

  /** `额外` must disappear the moment the last mounted item is cleared. */
  useEffect(() => {
    if (externalItems.length === 0 && view === "external") {
      setView("sessions");
    }
  }, [externalItems.length, view]);

  /**
   * Embedded mode: the host drawer owns the category pill, so a category change
   * forwarded through `viewRequest` must also load the root level when it lands
   * on `all` (otherwise the file view would sit there empty).
   */
  useEffect(() => {
    if (!embedded || view !== "all" || !activeRoot) {
      return;
    }
    if (expandedFolders.has(activeRoot) || folderChildren[activeRoot]) {
      return;
    }
    setExpandedFolders((current) => new Set(current).add(activeRoot));
    void loadFolder(activeRoot);
    // `loadFolder` is recreated per render; the guard above makes this idempotent.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [embedded, view, activeRoot]);

  // Layout persistence is best-effort: a disabled storage backend must not
  // break the tree, so both writes swallow their errors.
  useEffect(() => {
    try {
      window.localStorage.setItem(TREE_VIEW_STORAGE_KEY, view);
    } catch {
      // ignore
    }
  }, [view]);

  useEffect(() => {
    try {
      window.localStorage.setItem(
        TREE_COLLAPSED_STORAGE_KEY,
        JSON.stringify([...collapsed]),
      );
    } catch {
      // ignore
    }
  }, [collapsed]);

  useEffect(() => {
    setSelection(new Set());
    setAnchor(null);
  }, [root, view]);

  useEffect(() => {
    if (!context) {
      return;
    }
    const dismiss = () => setContext(null);
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setContext(null);
      }
    };
    window.addEventListener("mousedown", dismiss);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("mousedown", dismiss);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [context]);

  const loadFolder = async (path: string) => {
    if (!loadDirectory || !path || folderChildren[path]) {
      return;
    }
    // 上一次失败：下一次点击/展开即重试，重试前先清掉失败标记。
    setFailedFolders((current) => {
      if (!current.has(path)) {
        return current;
      }
      const next = new Set(current);
      next.delete(path);
      return next;
    });
    setLoadingFolders((current) => new Set(current).add(path));
    try {
      const entries = await loadDirectory(path);
      setFolderChildren((current) => ({ ...current, [path]: sortDirectoryEntries(entries) }));
    } catch {
      // 失败必须留痕：否则空列表会伪装成「空文件夹」，用户只见箭头朝下却一片空白。
      setFailedFolders((current) => new Set(current).add(path));
    } finally {
      setLoadingFolders((current) => {
        const next = new Set(current);
        next.delete(path);
        return next;
      });
    }
  };

  const toggleFolder = (path: string) => {
    setExpandedFolders((current) => {
      const next = new Set(current);
      if (next.has(path)) {
        next.delete(path);
      } else {
        next.add(path);
        void loadFolder(path);
      }
      return next;
    });
  };

  /**
   * `额外` 挂载项既可能是目录，也可能是无后缀文件（`LICENSE` / `Makefile`），
   * 路径字符串本身分不出来 —— 唯一可靠信号是 `loadDirectory` 能否列举成功。
   * 成功 → 展开该目录；失败 → 记为文件并返回 `false`，调用方回退 `onOpenFile`。
   * `remember=false` 用于自动展开的探测：用户没点过，不留下「这是文件」的结论。
   */
  const expandExternalDirectory = async (
    path: string,
    options: { remember?: boolean } = {},
  ): Promise<boolean> => {
    const remember = options.remember !== false;
    if (!loadDirectory || !path) {
      return false;
    }
    if (folderChildren[path]) {
      setExpandedFolders((current) => new Set(current).add(path));
      return true;
    }
    setLoadingFolders((current) => new Set(current).add(path));
    try {
      const entries = await loadDirectory(path);
      setFolderChildren((current) => ({ ...current, [path]: sortDirectoryEntries(entries) }));
      setExpandedFolders((current) => new Set(current).add(path));
      return true;
    } catch (error) {
      // 列举失败 = 它是文件（或无权限）。
      void error;
      if (remember) {
        setExternalFiles((current) => new Set(current).add(path));
      }
      setExpandedFolders((current) => {
        const next = new Set(current);
        next.delete(path);
        return next;
      });
      return false;
    } finally {
      setLoadingFolders((current) => {
        const next = new Set(current);
        next.delete(path);
        return next;
      });
    }
  };

  /**
   * 已确认为目录的挂载项：`loadDirectory` 列举成功过（`folderChildren`）或
   * 正展开着；已被探测成文件的路径永远不算目录。
   */
  const isKnownExternalDirectory = (item: string) =>
    !externalFiles.has(item) && (expandedFolders.has(item) || Boolean(folderChildren[item]));

  /**
   * 没有列举信息时的兜底判断（唯一判断源，行渲染 / 点击 / 自动展开共用）：
   * 结尾带分隔符或没有扩展名的按目录处理，带扩展名的按文件处理 —— 两者的
   * 真伪都由 `loadDirectory` 的结果纠正。旧版 `!/\\./` 的粗糙判断就是这么把
   * `Makefile` 当目录、把 `app.v2` 当文件的。
   */
  const isExternalDirectory = (item: string) => {
    if (isKnownExternalDirectory(item)) {
      return true;
    }
    if (externalFiles.has(item)) {
      return false;
    }
    if (/[\\/]$/.test(item)) {
      return true;
    }
    return !fileName(item).includes(".");
  };

  /** 点击 `额外` 顶层挂载项：目录展开，文件打开，无后缀路径先探测再兜底。 */
  const openExternalItem = async (item: string) => {
    if (isKnownExternalDirectory(item) && expandedFolders.has(item)) {
      setExpandedFolders((current) => {
        const next = new Set(current);
        next.delete(item);
        return next;
      });
      return;
    }
    if (!isExternalDirectory(item)) {
      onOpenFile?.(item, "external", "external");
      return;
    }
    // 顶层目录在树内展开（走 `loadDirectory`），不再跳转资源管理器。
    const expanded = await expandExternalDirectory(item);
    if (!expanded) {
      onOpenFile?.(item, "external", "external");
    }
  };

  /**
   * 新挂载进 `额外` 分类的路径自动展开一次：用户点进来就能看到目录内容，
   * 而不是盯着一行什么都不发生。带后缀的挂载项按文件处理，不去探测。
   */
  useEffect(() => {
    if (view !== "external" || !loadDirectory) {
      return;
    }
    for (const item of externalItems) {
      if (autoExpandedExternalRef.current.has(item) || externalFiles.has(item)) {
        continue;
      }
      if (!isExternalDirectory(item)) {
        continue;
      }
      autoExpandedExternalRef.current.add(item);
      void expandExternalDirectory(item, { remember: false });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [externalItems, view, loadDirectory]);

  /**
   * `聚焦`: make a folder the temporary visual root so its subtree starts at
   * indent 0 instead of seven levels deep. The breadcrumb walks back up.
   */
  const focusDirectory = (path: string) => {
    const target = normalizePath(path);
    if (!target || !root || target === root) {
      setDrillPath("");
      return;
    }
    if (!isPathInsideWorkspace(target, root)) {
      return;
    }
    setDrillPath(target);
    setSelection(new Set());
    setAnchor(null);
    setHighlightedPath("");
    setExpandedFolders((current) => new Set(current).add(target));
    if (!folderChildren[target]) {
      void loadFolder(target);
    }
  };

  /**
   * `全部文件` lists the workspace root's immediate children right away, so the
   * root listing is fetched as soon as that tab is active (and re-fetched after
   * a workspace switch) - not only when the user clicks the root node.
   */
  useEffect(() => {
    if (view === "all" && activeRoot && loadDirectory) {
      void loadFolder(activeRoot);
    }
    // `loadFolder` is re-created every render; the inputs that matter are the
    // view, the root and the loader itself.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [view, activeRoot, loadDirectory]);

  /**
   * Compact folders need the listing of every link in a single-child chain
   * before the row can read `a / b / c`, so the chain is fetched eagerly. The
   * walk stops at the first branching folder and is bounded by
   * `TREE_MAX_CHAIN_LINKS`, and `loadFolder` is a no-op for known folders.
   */
  useEffect(() => {
    if (view !== "all" || !activeRoot || !loadDirectory) {
      return;
    }
    const starts = [activeRoot, ...expandedFolders];
    for (const start of starts) {
      for (const target of chainPrefetchTargets(start, (path) => folderChildren[path])) {
        void loadFolder(target);
      }
    }
    // `loadFolder` is re-created every render; the inputs that matter are the
    // expanded set, the loaded listings and the loader itself.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [view, activeRoot, expandedFolders, folderChildren, loadDirectory]);

  /**
   * Wave 5.3 directory navigation: switch to `全部文件`, fetch + expand every
   * ancestor between the workspace root and the target, then highlight the
   * folder itself. Children are fetched sequentially so a deep path renders
   * without the stale-state race a `loadFolder` loop would hit.
   */
  useEffect(() => {
    const target = normalizePath(focusPath);
    if (!focusNonce || focusNonce <= focusNonceRef.current || !target) {
      return;
    }
    focusNonceRef.current = focusNonce;
    if (!root || !isPathInsideWorkspace(target, root)) {
      return;
    }
    setView("all");
    const ancestors = workspaceAncestorDirectories(target, root);
    setExpandedFolders((current) => {
      const next = new Set(current);
      for (const directory of ancestors) {
        next.add(directory);
      }
      return next;
    });
    setHighlightedPath(target);
    if (!loadDirectory) {
      return;
    }
    let cancelled = false;
    void (async () => {
      const loaded: Record<string, WorkspaceDirectoryEntry[]> = {};
      for (const directory of ancestors) {
        try {
          loaded[directory] = sortDirectoryEntries(await loadDirectory(directory));
        } catch {
          // A folder we cannot read simply stops the expansion chain.
          break;
        }
        if (cancelled) {
          return;
        }
      }
      if (cancelled) {
        return;
      }
      setFolderChildren((current) => ({ ...current, ...loaded }));
    })();
    return () => {
      cancelled = true;
    };
    // `loadDirectory` / `root` identity changes are the real inputs.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [focusPath, focusNonce]);

  /**
   * Center the highlighted folder inside the tree's own scroll container.
   * 只用文件树自己的 `scrollTop`：不调用会让祖先滚动容器一起滚的 API，
   * 免得抖掉用户正在读的位置。
   */
  useEffect(() => {
    if (!highlightedPath || view !== "all") {
      return;
    }
    const content = rowsRef.current;
    if (!content) {
      return;
    }
    const node = Array.from(
      content.querySelectorAll<HTMLElement>("[data-path]"),
    ).find((row) => normalizePath(row.dataset.path ?? "") === highlightedPath);
    if (!node) {
      return;
    }
    content.scrollTop = Math.max(
      0,
      node.offsetTop - content.clientHeight / 2 + node.offsetHeight / 2,
    );
  }, [highlightedPath, view, expandedFolders, folderChildren]);

  const toggleSession = (id: string) => {
    setCollapsed((current) => {
      const next = new Set(current);
      if (next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
      }
      return next;
    });
  };

  /** Windows Explorer semantics: plain click opens, modifiers only select. */
  const handleRowClick = (
    event: { ctrlKey: boolean; metaKey: boolean; shiftKey: boolean },
    path: string,
    open: () => void,
  ) => {
    const modifier: TreeSelectionModifier =
      event.ctrlKey || event.metaKey ? "toggle" : event.shiftKey ? "range" : "none";
    if (modifier === "none") {
      setSelection(new Set([path]));
      setAnchor(path);
      open();
      return;
    }
    if (modifier === "toggle") {
      setSelection((current) => {
        const next = new Set(current);
        if (next.has(path)) {
          next.delete(path);
        } else {
          next.add(path);
        }
        return next;
      });
      setAnchor(path);
      return;
    }
    const order = visiblePaths();
    const from = anchor ? order.indexOf(anchor) : -1;
    const to = order.indexOf(path);
    if (from < 0 || to < 0) {
      setSelection(new Set([path]));
      setAnchor(path);
      return;
    }
    const [lo, hi] = from <= to ? [from, to] : [to, from];
    setSelection(new Set(order.slice(lo, hi + 1)));
  };

  const sessionGroups = projects.flatMap((project) =>
    project.sessions.map((session) => ({ project, session })),
  );

  const visiblePaths = (): string[] => {
    // The `all` view keeps `flat` in render order so Shift+Click ranges line up
    // with what the user actually sees, collapsed folders included.
    const flat: string[] = [];
    if (view === "all") {
      // The root's children are always on screen, so they seed the order even
      // when the workspace root node itself is collapsed.
      for (const entry of folderChildren[activeRoot] ?? []) {
        flat.push(entry.path);
      }
      const walk = (parent: string) => {
        for (const entry of folderChildren[parent] ?? []) {
          if (entry.isDir && expandedFolders.has(entry.path)) {
            flat.push(entry.path);
            walk(entry.path);
          }
        }
      };
      if (activeRoot) {
        walk(activeRoot);
      }
      return flat;
    }
    for (const { project, session } of sessionGroups) {
      const key = `session:${project.id}:${session.id}`;
      if (collapsed.has(key)) {
        continue;
      }
      for (const file of session.files) {
        flat.push(file.path);
      }
    }
    return flat;
  };

  const handleKeyDown = (event: { key: string; ctrlKey: boolean; metaKey: boolean; preventDefault: () => void }) => {
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "a") {
      event.preventDefault();
      setSelection(new Set(visiblePaths()));
    }
  };

  const rowProps = (path: string, isDir: boolean, chainPaths?: readonly string[]) => ({
    "data-selected": selection.has(path) ? "true" : "false",
    // A folded chain owns several directories: highlighting any link lights the
    // single row that now represents it.
    "data-highlighted":
      highlightedPath
      && (normalizePath(path) === highlightedPath
        || (chainPaths ?? []).some((item) => normalizePath(item) === highlightedPath))
        ? "true"
        : undefined,
    onContextMenu: (event: { preventDefault: () => void; clientX: number; clientY: number }) => {
      event.preventDefault();
      setSelection((current) => (current.has(path) ? current : new Set([path])));
      setAnchor(path);
      setContext({ path, isDir, x: event.clientX, y: event.clientY });
    },
  });

  /**
   * Folder/file rows are full-width buttons: a click anywhere on a folder row
   * expands or collapses it, its children live in an indented guide group.
   */
  /** 展开后的占位：加载中 / 读取失败可重试 / 真·空文件夹（不再一片空白）。 */
  const renderFolderChildren = (
    path: string,
    depth: number,
    render: (parent: string, level: number) => ReactNode[],
  ): ReactNode => {
    const entries = folderChildren[path];
    if (loadingFolders.has(path) && !entries) {
      return <div className="lunac-workspace-tree__empty">正在读取…</div>;
    }
    if (!entries && failedFolders.has(path)) {
      return (
        <button
          type="button"
          className="lunac-workspace-tree__empty lunac-workspace-tree__retry"
          data-testid="workspace-folder-retry"
          title={`重新读取 ${path}`}
          onClick={(event) => {
            event.stopPropagation();
            void loadFolder(path);
          }}
        >
          读取失败，点击重试
        </button>
      );
    }
    if (entries && entries.length === 0) {
      return <div className="lunac-workspace-tree__empty">空文件夹</div>;
    }
    return render(path, depth);
  };

  const renderProjectEntries = (parent: string, depth: number): ReactNode[] => {
    const entries = folderChildren[parent] ?? [];
    return entries.map((entry) => {
      const open = expandedFolders.has(entry.path);
      // Single-child directory chains collapse into one row, one indentation
      // level instead of four (`_attic / app-flutter-archive`).
      const chain: CompactedChain = entry.isDir
        ? compactDirectoryChain(
          entry,
          (path) => folderChildren[path],
          (path) => expandedFolders.has(path),
        )
        : { path: entry.path, name: entry.name, paths: [entry.path] };
      const canFocus = entry.isDir && entry.path !== activeRoot;
      return (
        <div key={entry.path} className="lunac-workspace-tree__group">
          <button
            type="button"
            className="lunac-workspace-tree__row lunac-workspace-tree__project-entry"
            data-level={entry.isDir ? "folder" : "file"}
            data-depth={depth}
            data-path={entry.path}
            data-compacted={chain.paths.length > 1 ? "true" : undefined}
            title={treeRowTitle(chain.path, entry.size)}
            aria-expanded={entry.isDir ? open : undefined}
            style={{ "--tree-indent": `${treeIndentForDepth(depth)}px` } as CSSProperties}
            {...rowProps(entry.path, entry.isDir, chain.paths)}
            onClick={(event) => {
              handleRowClick(event, entry.path, () => {
                if (entry.isDir) {
                  toggleFolder(entry.path);
                } else {
                  onOpenFile?.(entry.path, "project", "project");
                }
              });
            }}
          >
            <span className="lunac-workspace-tree__indent-guides" aria-hidden="true" />
            <span className="lunac-workspace-tree__indicator">
              {entry.isDir ? <Chevron open={open} /> : null}
            </span>
            <FileTypeIcon path={chain.path} directory={entry.isDir} />
            <span className="lunac-workspace-tree__name">{chain.name}</span>
            {canFocus ? (
              <span
                className="lunac-workspace-tree__focus"
                data-testid="workspace-focus-folder"
                title={`聚焦到 ${entry.path}`}
                data-focus-path={entry.path}
                onClick={(event) => {
                  // Nested inside the row button: stop the expand/collapse.
                  event.stopPropagation();
                  focusDirectory(entry.path);
                }}
              >
                聚焦
              </span>
            ) : null}
            <span className="lunac-workspace-tree__size">{formatFileSize(entry.size)}</span>
          </button>
          {entry.isDir && open ? (
            <div className="lunac-workspace-tree__children" data-depth={depth + 1}>
              {renderFolderChildren(chain.path, depth + 1, renderProjectEntries)}
            </div>
          ) : null}
        </div>
      );
    });
  };

  /**
   * `额外` 分类里的目录内容：与 `全部文件` 共用 `expandedFolders` /
   * `folderChildren` / `loadingFolders`，子文件点击直接以 `external` 上下文打开。
   */
  const renderExternalEntries = (parent: string, depth: number): ReactNode[] => {
    const entries = folderChildren[parent] ?? [];
    return entries.map((entry) => {
      const open = expandedFolders.has(entry.path);
      return (
        <div key={entry.path} className="lunac-workspace-tree__group">
          <button
            type="button"
            className="lunac-workspace-tree__row lunac-workspace-tree__project-entry"
            data-level={entry.isDir ? "folder" : "file"}
            data-depth={depth}
            data-path={entry.path}
            title={treeRowTitle(entry.path, entry.size)}
            aria-expanded={entry.isDir ? open : undefined}
            style={{ "--tree-indent": `${treeIndentForDepth(depth)}px` } as CSSProperties}
            {...rowProps(entry.path, entry.isDir)}
            onClick={(event) => {
              handleRowClick(event, entry.path, () => {
                if (entry.isDir) {
                  toggleFolder(entry.path);
                } else {
                  onOpenFile?.(entry.path, "external", "external");
                }
              });
            }}
          >
            <span className="lunac-workspace-tree__indent-guides" aria-hidden="true" />
            <span className="lunac-workspace-tree__indicator">
              {entry.isDir ? <Chevron open={open} /> : null}
            </span>
            <FileTypeIcon path={entry.path} directory={entry.isDir} />
            <span className="lunac-workspace-tree__name">{entry.name}</span>
            <span className="lunac-workspace-tree__size">{formatFileSize(entry.size)}</span>
          </button>
          {entry.isDir && open ? (
            <div className="lunac-workspace-tree__children" data-depth={depth + 1}>
              {renderFolderChildren(entry.path, depth + 1, renderExternalEntries)}
            </div>
          ) : null}
        </div>
      );
    });
  };

  const renderFileRow = (
    file: WorkspaceFile,
    sessionId: string,
    projectId: string,
    keyPrefix: string,
    flagExternal = false,
  ) => {
    const open = () => onOpenFile?.(file.path, sessionId, projectId);
    // Session rows follow the diff convention: `name +additions -deletions`,
    // shown for every changed file (explicit counts or an A/M/D status).
    const hasDiff = isChangedWorkspaceFile(file);
    // `会话` mixes files from every project: flag the ones living outside the
    // active project root so users see why they are not in the `项目` tree.
    const isExternalFile = Boolean(root) && flagExternal && !isPathInsideWorkspace(file.path, root);
    return (
      <button
        key={`${keyPrefix}:${file.path}`}
        type="button"
        className="lunac-workspace-tree__file"
        data-level="file"
        data-path={file.path}
        title={treeRowTitle(file.path, file.size)}
        {...rowProps(file.path, false)}
        onClick={(event) => handleRowClick(event, file.path, open)}
      >
        <FileTypeIcon path={file.path} />
        <span className="lunac-workspace-tree__file-name">{fileName(file.path)}</span>
        {hasDiff ? (
          <span className="lunac-workspace-tree__diff">
            <span className="lunac-workspace-tree__diff-add">+{file.additions ?? 0}</span>
            <span className="lunac-workspace-tree__diff-del">-{file.deletions ?? 0}</span>
          </span>
        ) : null}
        {isExternalFile ? (
          <span className="lunac-workspace-tree__external-badge">外部</span>
        ) : null}
        <span className="lunac-workspace-tree__size">{formatFileSize(file.size)}</span>
      </button>
    );
  };

  const changeCount = (files: readonly WorkspaceFile[]) =>
    files.filter((file) => (file.additions ?? 0) > 0 || (file.deletions ?? 0) > 0).length;

  /** `会话` lists every session; changed files are flagged inside it. */
  const renderSessionList = () => {
    const groups = sessionGroups.filter(({ session }) => session.files.length > 0);
    if (groups.length === 0) {
      return <div className="lunac-workspace-tree__empty">暂无会话文件</div>;
    }
    return (
      <div className="lunac-workspace-tree__list">
        {groups.map(({ project, session }) => {
          const sessionKey = `session:${project.id}:${session.id}`;
          const sessionOpen = !collapsed.has(sessionKey);
          // Changed files first (they are what this session is about), then the
          // read-only context; scratch artifacts fold away behind one bar.
          const files = [...session.files].sort((left, right) => {
            const changedDelta =
              Number(isChangedWorkspaceFile(right)) - Number(isChangedWorkspaceFile(left));
            if (changedDelta !== 0) {
              return changedDelta;
            }
            return (
              Number(isScratchWorkspacePath(left.path)) - Number(isScratchWorkspacePath(right.path))
            );
          });
          const scratchFiles = files.filter((file) => isScratchWorkspacePath(file.path));
          const visibleFiles = files.filter((file) => !isScratchWorkspacePath(file.path));
          const renderRow = (file: WorkspaceFile) =>
            renderFileRow(file, session.id, project.id, sessionKey, true);
          return (
            <div key={sessionKey} className="lunac-workspace-tree__session" data-level="session">
              <button
                type="button"
                className="lunac-workspace-tree__row"
                aria-expanded={sessionOpen}
                onClick={() => {
                  toggleSession(sessionKey);
                  onSelectSession?.(session.id, project.id);
                }}
              >
                <span className="lunac-workspace-tree__indicator">
                  <Chevron open={sessionOpen} />
                </span>
                <span className="lunac-workspace-tree__name" title={session.title}>
                  {session.title}
                </span>
                {changeCount(files) > 0 ? (
                  <span className="lunac-workspace-tree__count" data-tone="changed">
                    {changeCount(files)}
                  </span>
                ) : null}
                <span className="lunac-workspace-tree__count">{files.length}</span>
              </button>
              {sessionOpen ? (
                <div className="lunac-workspace-tree__children">
                  {visibleFiles.map((file) => renderRow(file))}
                  {scratchFiles.length > 0 ? (
                    <>
                      <button
                        type="button"
                        className="lunac-workspace-tree__scratch-toggle"
                        data-testid="workspace-scratch-toggle"
                        aria-expanded={scratchExpanded.has(sessionKey)}
                        onClick={() => {
                          setScratchExpanded((current) => {
                            const next = new Set(current);
                            if (next.has(sessionKey)) {
                              next.delete(sessionKey);
                            } else {
                              next.add(sessionKey);
                            }
                            return next;
                          });
                        }}
                      >
                        <Chevron open={scratchExpanded.has(sessionKey)} />
                        <span>{`临时文件 (${scratchFiles.length})`}</span>
                      </button>
                      {scratchExpanded.has(sessionKey)
                        ? scratchFiles.map((file) => renderRow(file))
                        : null}
                    </>
                  ) : null}
                </div>
              ) : null}
            </div>
          );
        })}
      </div>
    );
  };

  return (
    <aside
      className={className ? `lunac-workspace-tree ${className}` : "lunac-workspace-tree"}
      data-testid="workspace-tree"
    >
      {embedded ? null : (
      <div className="lunac-workspace-tree__head">
        <span className="lunac-workspace-tree__root-icon" aria-hidden="true">
          <svg
            width="14"
            height="14"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.9"
            strokeLinecap="round"
            strokeLinejoin="round"
          >
            <path d="M3 6h7l2 2h9v11H3z" />
          </svg>
        </span>
        <span className="lunac-workspace-tree__root-text">
          <span className="lunac-workspace-tree__root-name">工作区</span>
          <span className="lunac-workspace-tree__root-path" title={root}>
            {root ? truncatePath(root) : "尚未绑定工作区"}
          </span>
        </span>
        <div className="lunac-workspace-tree__head-actions">
          <button
            type="button"
            className="lunac-workspace-tree__head-button"
            aria-label="更换工作区"
            title="更换工作区"
            data-testid="workspace-change-root"
            onClick={onChangeWorkspace}
          >
            <svg
              width="13"
              height="13"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.9"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <path d="M3 7h6l2 2h9" />
              <path d="M3 7v10h18v-6" />
              <path d="M17 3l4 4l-4 4" />
            </svg>
          </button>
          <button
            type="button"
            className="lunac-workspace-tree__head-button"
            aria-label="添加文件"
            title="添加文件"
            data-testid="workspace-add-file"
            onClick={onAddFile}
          >
            <svg
              width="13"
              height="13"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              aria-hidden="true"
            >
              <path d="M12 5v14" />
              <path d="M5 12h14" />
            </svg>
          </button>
        </div>
      </div>
      )}

      {embedded ? null : (
      <div className="lunac-workspace-tree__tabs" role="tablist" aria-label="文件树视图">
        <button
          type="button"
          role="tab"
          className="lunac-workspace-tree__tab"
          aria-selected={view === "sessions"}
          data-active={view === "sessions" ? "true" : "false"}
          onClick={() => setView("sessions")}
        >
          会话
        </button>
        <button
          type="button"
          role="tab"
          className="lunac-workspace-tree__tab"
          aria-selected={view === "all"}
          data-active={view === "all" ? "true" : "false"}
          onClick={() => {
            setView("all");
            if (activeRoot && !expandedFolders.has(activeRoot)) {
              setExpandedFolders((current) => new Set(current).add(activeRoot));
              void loadFolder(activeRoot);
            }
          }}
        >
          全部文件
        </button>
        {/*
          Hidden while nothing is mounted: `externalItems.length === 0` renders
          no node at all, so the category takes zero layout space.
        */}
        {externalItems.length > 0 ? (
          <button
            type="button"
            role="tab"
            className="lunac-workspace-tree__tab"
            data-testid="workspace-external-tab"
            aria-selected={view === "external"}
            data-active={view === "external" ? "true" : "false"}
            onClick={() => setView("external")}
          >
            额外
            <span className="lunac-workspace-tree__tab-count">{externalItems.length}</span>
          </button>
        ) : null}
        {externalItems.length > 0 ? (
          <button
            type="button"
            className="lunac-workspace-tree__tab-clear"
            data-testid="workspace-external-clear"
            aria-label="清空额外挂载"
            title="清空额外挂载"
            onClick={() => {
              onClearExternal?.();
              setView("sessions");
            }}
          >
            清空
          </button>
        ) : null}
      </div>
      )}

      <div
        className="lunac-workspace-tree__content"
        ref={rowsRef}
        tabIndex={0}
        onKeyDown={handleKeyDown}
        aria-label="工作区文件列表"
      >
        {/*
          Drill-down breadcrumb: one line, every ancestor clickable. Hidden
          while the tree shows its real root.
        */}
        {drillRoot ? (
          <nav
            className="lunac-workspace-tree__breadcrumb"
            data-testid="workspace-tree-breadcrumb"
            aria-label="当前聚焦目录"
          >
            {breadcrumbs.map((crumb, index) => (
              <span className="lunac-workspace-tree__crumb-item" key={crumb.path}>
                {index > 0 ? (
                  <span className="lunac-workspace-tree__crumb-sep" aria-hidden="true">
                    /
                  </span>
                ) : null}
                <button
                  type="button"
                  className="lunac-workspace-tree__crumb"
                  data-current={crumb.current ? "true" : undefined}
                  data-crumb-path={crumb.path}
                  title={crumb.path}
                  onClick={() => {
                    if (crumb.current) {
                      return;
                    }
                    if (crumb.path === root) {
                      setDrillPath("");
                      return;
                    }
                    focusDirectory(crumb.path);
                  }}
                >
                  {crumb.name}
                </button>
              </span>
            ))}
          </nav>
        ) : null}
        {view === "sessions" ? renderSessionList() : null}
        {view === "all" ? (
          !root ? (
            <div
              className="lunac-workspace-tree__no-project"
              data-testid="workspace-no-project-empty"
            >
              <span className="lunac-workspace-tree__no-project-text">当前对话未绑定项目目录</span>
              <button
                type="button"
                className="lunac-workspace-tree__no-project-action"
                onClick={() => onChangeWorkspace?.()}
              >
                选择项目目录
              </button>
            </div>
          ) : (
            <div className="lunac-workspace-tree__project" data-level="project">
              <button
                type="button"
                className="lunac-workspace-tree__row lunac-workspace-tree__project-root"
                aria-expanded={expandedFolders.has(activeRoot)}
                title={activeRoot}
                {...rowProps(activeRoot, true)}
                onClick={() => toggleFolder(activeRoot)}
              >
                <span className="lunac-workspace-tree__indicator">
                  <Chevron open={expandedFolders.has(activeRoot)} />
                </span>
                <FileTypeIcon path={activeRoot} directory />
                <span className="lunac-workspace-tree__name">{activeRootName}</span>
                <span className="lunac-workspace-tree__count">{changeCount(
                  projects.flatMap((project) => project.sessions.flatMap((session) => session.files)),
                )}</span>
              </button>
              {/*
                The root's immediate children are always listed: `全部文件` must
                show the workspace contents without a second click, and the root
                node above stays a pure collapse switch for the session files of
                `loadDirectory`-less callers.
              */}
              <div className="lunac-workspace-tree__children">
                {loadDirectory
                  ? renderFolderChildren(activeRoot, 1, renderProjectEntries)
                  : projects
                      .flatMap((project) => project.sessions.flatMap((session) => session.files))
                      .map((file) => renderFileRow(file, "project", "project", "flat"))}
              </div>
            </div>
          )
        ) : null}
        {view === "external" ? (
          <div
            className="lunac-workspace-tree__external"
            data-testid="workspace-external-list"
            data-level="external"
          >
            <div className="lunac-workspace-tree__external-head">
              <span>额外挂载</span>
              <span className="lunac-workspace-tree__count">{externalItems.length}</span>
            </div>
            {externalItems.map((item) => {
              const directory = isExternalDirectory(item);
              const open = directory && expandedFolders.has(item);
              return (
                <div key={item} className="lunac-workspace-tree__group">
                  <button
                    type="button"
                    className="lunac-workspace-tree__row lunac-workspace-tree__external-row"
                    data-level={directory ? "folder" : "file"}
                    data-path={item}
                    title={item}
                    aria-expanded={directory ? open : undefined}
                    {...rowProps(item, directory)}
                    onClick={(event) => {
                      handleRowClick(event, item, () => {
                        void openExternalItem(item);
                      });
                    }}
                  >
                    <span className="lunac-workspace-tree__indicator">
                      {directory ? <Chevron open={open} /> : null}
                    </span>
                    <FileTypeIcon path={item} directory={directory} />
                    <span className="lunac-workspace-tree__name">{fileName(item)}</span>
                    <span className="lunac-workspace-tree__external-badge">外部</span>
                  </button>
                  {onRemoveExternalItem ? (
                    <button
                      type="button"
                      className="lunac-workspace-tree__external-remove"
                      aria-label={`移除外部挂载 ${fileName(item)}`}
                      title={`移除外部挂载 ${fileName(item)}`}
                      onClick={(event) => {
                        event.stopPropagation();
                        onRemoveExternalItem(item);
                      }}
                    >
                      ×
                    </button>
                  ) : null}
                  {directory && open ? (
                    <div className="lunac-workspace-tree__children" data-depth={2}>
                      {renderFolderChildren(item, 2, renderExternalEntries)}
                    </div>
                  ) : null}
                </div>
              );
            })}
          </div>
        ) : null}
      </div>

      {context ? (
        <div
          className="lunac-context-menu"
          role="menu"
          data-testid="workspace-context-menu"
          style={{ left: `${context.x}px`, top: `${context.y}px` }}
          onMouseDown={(event) => event.stopPropagation()}
        >
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            onClick={() => {
              if (context.isDir) {
                toggleFolder(context.path);
              } else {
                onOpenFile?.(context.path, "project", "project");
              }
              setContext(null);
            }}
          >
            打开
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            disabled={!onCreateFile}
            onClick={() => {
              onCreateFile?.(context.isDir ? context.path : parentOf(context.path));
              setContext(null);
            }}
          >
            新建文件
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            disabled={!onRevealInExplorer}
            onClick={() => {
              onRevealInExplorer?.(context.path);
              setContext(null);
            }}
          >
            在资源管理器中打开
          </button>
          <div className="lunac-context-menu__sep" aria-hidden="true" />
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            disabled={!onCopyPath}
            onClick={() => {
              onCopyPath?.(context.path);
              setContext(null);
            }}
          >
            复制路径
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            disabled={!onCopy}
            onClick={() => {
              onCopy?.(context.path);
              setContext(null);
            }}
          >
            复制
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            data-danger="true"
            disabled={!onDelete}
            onClick={() => {
              onDelete?.(context.path);
              setContext(null);
            }}
          >
            删除
          </button>
        </div>
      ) : null}
    </aside>
  );
}

function parentOf(path: string): string {
  return parentPathOf(path);
}
