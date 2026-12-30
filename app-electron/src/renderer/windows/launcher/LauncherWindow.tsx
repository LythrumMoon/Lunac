/**
 * Transparent frameless launcher (EM-15).
 *
 * Search bar + results + paste drawer. `Alt+Space` toggling lives in the
 * Electron global shortcut; this window only handles keyboard navigation,
 * MRU ordering, inline calculator, paste/drop attachments, and the rule that
 * Global Settings always hides the paste drawer.
 */

import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent,
  type DragEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
} from "react";

import trayIconUrl from "../../assets/tray_icon.png";
import { ThemedBackdrop, useBackdropSettings } from "../../components/ThemedBackdrop";
import "../../styles/launcher-polish.css";
import { themeStore, LAUNCHER_HEIGHT_DEFAULT } from "../../stores/themeStore";
import { CatMascot } from "./CatMascot";
import { PasteDrawer, filePathsFromFiles, uniqueFilePaths } from "./PasteDrawer";
import {
  flushLauncherResizeNow,
  launcherWindowWasManuallyResized,
  recordLauncherSize,
  requestLauncherResize,
  resetLauncherWindowSizeMemory,
} from "./launcherWindowResize";
// 既有的 `launcherWindow.test.tsx` / `launcherControlCenter.test.tsx` 从本模块
// 读这两个尺寸记忆助手；实现已经搬到单调度源 `launcherWindowResize.ts`，这里
// 原样再导出，保持既有导入路径不变。
export { launcherWindowWasManuallyResized, resetLauncherWindowSizeMemory };
import { buildSmartActions, isMemoResult, memoResultRows } from "./smartActions";
import {
  loadMemoEntries,
  matchMemoEntries,
  createMemoEntry,
  broadcastMemoChange,
  type MemoEntry,
} from "../../stores/memoStore";
import {
  CUSTOM_LAUNCH_BUILTIN,
  CUSTOM_LAUNCH_BUILTIN_ID,
  addCustomLaunch,
  customLaunchResults,
  isCustomLaunchResult,
  loadCustomLaunches,
  removeCustomLaunch,
  saveCustomLaunches,
  updateCustomLaunch,
  type CustomLaunchEntry,
  type CustomLaunchInput,
} from "./customLaunches";
import { CustomLaunchModal } from "./CustomLaunchModal";
import {
  MAX_VISIBLE_ROWS,
  DETAIL_VISIBLE_ROWS,
  RESULT_ROW_HEIGHT,
  ResultDetailPane,
  ResultList,
  filterLauncherResults,
  moveSelection,
  pageMove,
  type LauncherResult,
} from "./ResultList";
import { LauncherControlDrawer, LauncherControlTrigger, useLauncherControlCenter } from "./LauncherControlCenter";
import { CONTROL_CENTER_DRAWER_HEIGHT, CONTROL_CENTER_RESULT_IDS } from "./launcherControlCenterModel";

export const LAUNCHER_WIDTH = 680;
export const SEARCH_BAR_HEIGHT = 50;
/** Batch 27：`.lunac-launcher-stage` 的 `padding-top`，用于估算结果区高度。 */
export const LAUNCHER_STAGE_TOP_PADDING = 52;
/** Item 2: matches `.lunac-launcher__split[data-detailed="true"]` height. */
export const DETAIL_SPLIT_HEIGHT = 604;

interface LauncherHideHost {
  lunacWindow?: { hide?: () => void | Promise<unknown> };
  lunac?: {
    hideLauncher?: () => Promise<boolean>;
    closeWindow?: (kind: string) => Promise<boolean>;
  };
}

/**
 * Item 3: every plugin / app / file launch goes through here so the launcher
 * always dismisses into the tray right after the action fires.
 */
export function hideLauncherWindow(target?: LauncherHideHost): void {
  const host =
    target ??
    (typeof window === "undefined" ? undefined : (window as unknown as LauncherHideHost));
  if (!host) {
    return;
  }
  if (typeof host.lunacWindow?.hide === "function") {
    void host.lunacWindow.hide();
    return;
  }
  if (typeof host.lunac?.hideLauncher === "function") {
    Promise.resolve()
      .then(() => host.lunac?.hideLauncher?.())
      .catch(() => {});
    return;
  }
  Promise.resolve()
    .then(() => host.lunac?.closeWindow?.("launcher"))
    .catch(() => {});
}

/**
 * Item 1: default Windows shell icon loader. The Rust daemon answers
 * `/api/core/icon?path=...` with `{ ok: true, data }` (base64 PNG) or
 * `{ ok: false }`, in which case the row keeps its monochrome SVG badge.
 */
type ShellIconResolver = (path: string) => Promise<string | null>;

let daemonIconEndpoint: Promise<{ base: string; token: string } | null> | null = null;

/** 附件抽屉展开时给窗口额外留出的宽度，渲染与推尺寸共用同一个常量。 */
const DRAWER_WIDTH = 240;

function currentViewportHeight(): number {
  const value = typeof window === "undefined" ? 0 : window.innerHeight;
  return Number.isFinite(value) && value > 0 ? value : 0;
}

/** Batch 27：容器高度换算成「能完整显示几行结果」，最少保留紧凑的五行。 */
export function launcherVisibleRowCapacity(resultsAreaHeight: number): number {
  if (!Number.isFinite(resultsAreaHeight) || resultsAreaHeight <= 0) {
    return MAX_VISIBLE_ROWS;
  }
  return Math.max(MAX_VISIBLE_ROWS, Math.floor(resultsAreaHeight / RESULT_ROW_HEIGHT));
}

function daemonIconBase(): Promise<{ base: string; token: string } | null> {
  if (daemonIconEndpoint) {
    return daemonIconEndpoint;
  }
  daemonIconEndpoint = (async () => {
    const getDaemon =
      typeof window === "undefined"
        ? undefined
        : (
            window.lunac as
              | {
                  getDaemon?: () => Promise<
                    { port?: number; token?: string; pid?: number } | null
                  >;
                }
              | undefined
          )?.getDaemon;
    if (typeof getDaemon !== "function") {
      return null;
    }
    try {
      const handshake = await getDaemon();
      if (!handshake || typeof handshake.port !== "number") {
        return null;
      }
      return { base: `http://127.0.0.1:${handshake.port}`, token: handshake.token ?? "" };
    } catch {
      return null;
    }
  })();
  return daemonIconEndpoint;
}

/** Test seam: forget the cached daemon handshake. */
export function resetLauncherIconEndpoint(): void {
  daemonIconEndpoint = null;
}

export function buildLauncherIconUrl(base: string, path: string): string {
  return `${base}/api/core/icon?path=${encodeURIComponent(path)}`;
}

export const loadLauncherShellIcon: ShellIconResolver = async (path: string) => {
  const endpoint = await daemonIconBase();
  if (!endpoint) {
    return null;
  }
  try {
    const response = await fetch(buildLauncherIconUrl(endpoint.base, path), {
      headers: endpoint.token ? { "x-lunac-token": endpoint.token } : undefined,
    });
    if (!response.ok) {
      return null;
    }
    const payload = (await response.json()) as {
      ok?: boolean;
      data?: string;
      icon?: string;
    } | null;
    if (!payload || payload.ok === false) {
      return null;
    }
    const data = payload.data ?? payload.icon ?? "";
    return typeof data === "string" && data.trim().length > 0 ? data.trim() : null;
  } catch {
    return null;
  }
};

/**
 * Item 4: clipboard payloads that were already auto-staged once. Module scoped
 * on purpose: closing and reopening the launcher must not stage the same file
 * or text twice until the clipboard content actually changes.
 */
const autoStagedClipboard = new Set<string>();

export function clipboardSignature(kind: "file" | "text", value: string): string {
  return `${kind}:${value}`;
}

export function hasAutoStagedClipboard(signature: string): boolean {
  return autoStagedClipboard.has(signature);
}

/**
 * Item 4: claims one signature. Returns true only the first time, so callers
 * can stage silently without any confirmation prompt.
 */
export function claimAutoStagedClipboard(signature: string): boolean {
  if (!signature || autoStagedClipboard.has(signature)) {
    return false;
  }
  autoStagedClipboard.add(signature);
  return true;
}

/** Test seam: clears the once-per-payload clipboard ledger. */
export function resetAutoStagedClipboard(): void {
  autoStagedClipboard.clear();
}

/**
 * 修复 1.2：把剪贴板里还没有磁盘路径的图片（截图 DIB）先经宿主落盘，返回真实
 * 绝对路径。返回空数组表示没有可落盘的图片；调用方只在拿到绝对路径后才把附件
 * 交给 AI 插件。
 */
export async function stagePastedImages(files: readonly File[]): Promise<string[]> {
  const stage = (
    window as unknown as {
      lunac?: {
        stageClipboardImage?: (payload: { data: string; mime: string }) => Promise<string | null>;
      };
    }
  ).lunac?.stageClipboardImage;
  if (typeof stage !== "function") {
    return [];
  }
  const out: string[] = [];
  for (const file of files) {
    const mime = (file.type || "").trim().toLowerCase();
    if (!mime.startsWith("image/")) {
      continue;
    }
    let data = "";
    try {
      data = await readFileAsDataUrl(file);
    } catch {
      data = "";
    }
    if (!data) {
      continue;
    }
    try {
      const staged = await stage({ data, mime });
      const path = typeof staged === "string" ? staged.trim() : "";
      if (path && !out.includes(path)) {
        out.push(path);
      }
    } catch {
      // 落盘失败就不加附件：宁可没有附件，也不能丢一个打不开的裸文件名。
    }
  }
  return out;
}

/** Reads one dropped / pasted `File` as a data URL for the staging bridge. */
async function readFileAsDataUrl(file: File): Promise<string> {
  if (typeof FileReader === "undefined") {
    return "";
  }
  return new Promise<string>((resolve) => {
    const reader = new FileReader();
    reader.onload = () => resolve(typeof reader.result === "string" ? reader.result : "");
    reader.onerror = () => resolve("");
    reader.readAsDataURL(file);
  });
}

export function evaluateCalculator(expression: string): string | null {
  const text = expression.replace(/\s+/g, "");
  if (!text || !/^[0-9+\-*/().]+$/.test(text) || !/[+\-*/]/.test(text)) {
    return null;
  }
  let index = 0;

  const parseExpression = (): number | null => {
    let value = parseTerm();
    if (value === null) {
      return null;
    }
    while (index < text.length && (text[index] === "+" || text[index] === "-")) {
      const operator = text[index];
      index += 1;
      const right = parseTerm();
      if (right === null) {
        return null;
      }
      value = operator === "+" ? value + right : value - right;
    }
    return value;
  };

  const parseTerm = (): number | null => {
    let value = parseFactor();
    if (value === null) {
      return null;
    }
    while (index < text.length && (text[index] === "*" || text[index] === "/")) {
      const operator = text[index];
      index += 1;
      const right = parseFactor();
      if (right === null) {
        return null;
      }
      if (operator === "/" && right === 0) {
        return null;
      }
      value = operator === "*" ? value * right : value / right;
    }
    return value;
  };

  const parseFactor = (): number | null => {
    if (text[index] === "+" || text[index] === "-") {
      const sign = text[index];
      index += 1;
      const value = parseFactor();
      if (value === null) {
        return null;
      }
      return sign === "-" ? -value : value;
    }
    if (text[index] === "(") {
      index += 1;
      const value = parseExpression();
      if (value === null || text[index] !== ")") {
        return null;
      }
      index += 1;
      return value;
    }
    const start = index;
    while (index < text.length && /[0-9.]/.test(text[index])) {
      index += 1;
    }
    if (start === index) {
      return null;
    }
    const value = Number(text.slice(start, index));
    return Number.isFinite(value) ? value : null;
  };

  const result = parseExpression();
  if (result === null || index !== text.length || !Number.isFinite(result)) {
    return null;
  }
  const rounded = Math.round(result * 1e10) / 1e10;
  return String(rounded);
}

export function buildLauncherResults(
  results: readonly LauncherResult[],
  query: string,
  recentIds: readonly string[] = [],
  memos: readonly MemoEntry[] = [],
): LauncherResult[] {
  const filtered = filterLauncherResults(results, query, recentIds);
  // Batch 8（Memo-1）：主搜索同时匹配备忘录的关键词 / 标题 / 正文。
  const memoRows = memoResultRows(matchMemoEntries(memos, query));
  const merged = memoRows.length > 0 ? [...memoRows, ...filtered] : filtered;
  const calculated = evaluateCalculator(query);
  if (!calculated) {
    return merged;
  }
  return [
    {
      id: "calculator",
      kind: "calculator",
      title: `${query.trim()} = ${calculated}`,
      subtitle: "计算器",
      keywords: [calculated],
    },
    ...merged,
  ];
}

/**
 * 批次 1：已保存的自定义启动项直接参与主搜索匹配（含拼音），空查询时不出现，
 * 免得挤掉 MRU 与内置条目。
 */
export function filterCustomLaunches(
  rows: readonly LauncherResult[],
  query: string,
): LauncherResult[] {
  const needle = query.trim();
  if (!needle) {
    return [];
  }
  return filterLauncherResults(rows, needle);
}

/** 「自定义启动」内置条目只在用户输入了匹配词（含拼音缩写）时出现。 */
export function showsCustomLaunchBuiltin(query: string): boolean {
  return filterCustomLaunches([CUSTOM_LAUNCH_BUILTIN], query).length > 0;
}

export interface LauncherWindowProps {
  results: LauncherResult[];
  recentIds?: readonly string[];
  query?: string;
  defaultQuery?: string;
  onQueryChange?: (query: string) => void;
  onSelectResult?: (result: LauncherResult) => void;
  onActivateResult?: (result: LauncherResult) => void;
  onClose?: () => void;
  defaultAttachedFiles?: string[];
  onAttachedFilesChange?: (files: string[]) => void;
  onDropFiles?: (files: string[]) => void;
  onOpenFile?: (path: string) => void;
  onReadClipboard?: () => Promise<{ text?: string; files?: string[]; images?: string[] } | null>;
  onLoadIcon?: (path: string) => Promise<string | null>;
  onRevealResult?: (result: LauncherResult) => void;
  onSendToAi?: (result: LauncherResult) => void;
  onRemoveRecent?: (result: LauncherResult) => void;
  /**
   * Batch 8（Memo-1）：主搜索的「添加到备忘录」快捷动作把输入文字交出去；
   * 未提供时组件自己写 daemon，宿主可覆盖。
   */
  onAddMemo?: (text: string) => void;
  onDetailedSearchChange?: (active: boolean, scope: LauncherDetailScope) => void;
  defaultDetailedSearch?: boolean;
  defaultDetailScope?: LauncherDetailScope;
  /** Bug 6: full-index file search results, refreshed by the host. */
  onRefreshDetailedSearch?: () => void;
  /** 批次 1：启动一个自定义启动项（目标 + 可选参数）。 */
  onLaunchCustom?: (command: string, entry: CustomLaunchEntry) => void;
  /** "设置" smart row jumps to Global Settings; falls back to opening it. */
  onOpenSettings?: () => void;
  settingsOpen?: boolean;
  defaultSettingsOpen?: boolean;
  onSettingsOpenChange?: (open: boolean) => void;
  settingsContent?: ReactNode;
  /**
   * 模块 5：递增这个令牌即清空搜索栏文字与已附加文件（把内容交接给 AI / 工具箱
   * 之后，Launcher 不能再留着同一份内容）。
   */
  clearToken?: number;
  className?: string;
  /**
   * Batch 27：组件把「按容器高度算出来的可见行数」回传给宿主，
   * WindowRouter 据此决定空查询要在 AI / 网页两行上面放几条历史项。
   */
  onVisibleRowsChange?: (rows: number) => void;
}

export type LauncherDetailScope =
  | "all"
  | "apps"
  | "files"
  | "settings"
  | "system"
  | "commands"
  | "web";

const DETAIL_SCOPES: ReadonlyArray<{ id: LauncherDetailScope; label: string }> = [
  { id: "all", label: "全部" },
  { id: "apps", label: "应用" },
  { id: "files", label: "文件" },
  { id: "settings", label: "设置" },
  { id: "system", label: "系统动作" },
  { id: "commands", label: "命令" },
  { id: "web", label: "网络搜索" },
];

interface ContextMenuState {
  x: number;
  y: number;
  result: LauncherResult;
}

export function LauncherWindow({
  results,
  recentIds = [],
  query: controlledQuery,
  defaultQuery = "",
  onQueryChange,
  onSelectResult,
  onActivateResult,
  onClose,
  defaultAttachedFiles = [],
  onAttachedFilesChange,
  onDropFiles,
  onOpenFile,
  onReadClipboard,
  onLoadIcon,
  onRevealResult,
  onSendToAi,
  onRemoveRecent,
  onAddMemo,
  onDetailedSearchChange,
  defaultDetailedSearch = false,
  defaultDetailScope = "all",
  onRefreshDetailedSearch,
  onLaunchCustom,
  onOpenSettings,
  settingsOpen: controlledSettings,  defaultSettingsOpen = false,
  onSettingsOpenChange,
  settingsContent,
  clearToken = 0,
  className,
  onVisibleRowsChange,
}: LauncherWindowProps) {
  const [internalQuery, setInternalQuery] = useState(defaultQuery);
  const [internalSettings, setInternalSettings] = useState(defaultSettingsOpen);
  const [detailedSearch, setDetailedSearch] = useState(defaultDetailedSearch);
  const [detailScope, setDetailScope] = useState<LauncherDetailScope>(defaultDetailScope);
  const [contextMenu, setContextMenu] = useState<ContextMenuState | null>(null);
  const [clipboardText, setClipboardText] = useState("");
  const [selected, setSelected] = useState(0);
  const [inputFocused, setInputFocused] = useState(true);
  const [launchPulse, setLaunchPulse] = useState(0);
  const [attachedFiles, setAttachedFiles] = useState<string[]>(() =>
    uniqueFilePaths(defaultAttachedFiles),
  );
  // 批次 1 / CustomLaunch-1：自定义启动项的持久化列表 + 独立管理面板状态。
  const [customLaunches, setCustomLaunches] = useState<CustomLaunchEntry[]>(() =>
    loadCustomLaunches(),
  );
  const [customLaunchOpen, setCustomLaunchOpen] = useState(false);
  // Batch 6（Launcher-1）：「设置 → 风格 → 界面大小」保存的宽高在这里生效，
  // 并随 `themeStore` 的 `storage` 同步跨窗口更新。
  const [launcherSize, setLauncherSizeState] = useState(() => themeStore.launcherSize);
  useEffect(
    () => themeStore.subscribe(() => setLauncherSizeState(themeStore.launcherSize)),
    [],
  );
  // 里程碑 1：设置窗口的尺寸同样由「调整大小自动记忆」持久化。
  // 进设置时用它当目标尺寸，用户手动拖动后再写回去，下次打开保持不变。
  const [settingsSize, setSettingsSizeState] = useState(() => themeStore.settingsSize);
  useEffect(
    () => themeStore.subscribe(() => setSettingsSizeState(themeStore.settingsSize)),
    [],
  );
  // Batch 27：窗口被用户手动拉高/拉宽时不能再按内容高度把窗口弹回去。
  // `pushedSizeRef` 记住我们最后一次通过 `resizeLauncher` 推过去的尺寸，
  // 浏览器视口尺寸和它不一致就说明刚才是用户动过 OS 窗口边框。
  // 这个值存在模块级，`ResizeObserver` 每次重新订阅都能继续沿用手动尺寸。
  const [windowHeight, setWindowHeight] = useState(() => currentViewportHeight());
  // Batch 8（Memo-1）：主搜索要匹配随手便签，所以这里持有一份只读镜像。
  const [memos, setMemos] = useState<MemoEntry[]>([]);
  useEffect(() => {
    let cancelled = false;
    void loadMemoEntries().then((loaded) => {
      if (!cancelled) {
        setMemos(loaded);
      }
    });
    return () => {
      cancelled = true;
    };
  }, []);
  const launcherWidth = launcherSize.width;
  const launcherHeight = launcherSize.height;
  const settingsWidth = settingsSize.width;
  const settingsHeight = settingsSize.height;
  const inputRef = useRef<HTMLInputElement>(null);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const rootRef = useRef<HTMLElement | null>(null);
  const attachedRef = useRef(attachedFiles);
  // Item 2: the focus helper is stable so every listener can reuse it.
  const focusInput = useRef(() => {});
  // Batch A：用户手动拖动过窗口边框之后，`pushSize()` 里的内容高度测量就再也
  // 不能反过来覆盖窗口高度；`skipNextPushRef` 用来吞掉「保存拖拽尺寸」自己
  // 触发的那一次 push（那次推理应回到 960，另一次是 680/400 默认值）。
  const skipNextPushRef = useRef(false);
  const userDraggedRef = useRef(false);
  focusInput.current = () => {
    const node = inputRef.current;
    if (!node || typeof node.focus !== "function") {
      return;
    }
    try {
      // preventScroll keeps the result list exactly where it was.
      node.focus({ preventScroll: true });
    } catch {
      node.focus();
    }
  };

  const query = controlledQuery ?? internalQuery;
  const settingsOpen = controlledSettings ?? internalSettings;
  const controlCenter = useLauncherControlCenter(settingsOpen || customLaunchOpen);
  const preControlCenterHeightRef = useRef<number | null>(null);
  const controlCenterResizeGuardRef = useRef(0);
  useEffect(() => {
    if (typeof window === "undefined") return;
    const restore = preControlCenterHeightRef.current;
    if (settingsOpen) {
      preControlCenterHeightRef.current = null;
      controlCenterResizeGuardRef.current = 0;
      return;
    }
    if (!controlCenter.visible) {
      preControlCenterHeightRef.current = null;
      if (restore === null) { controlCenterResizeGuardRef.current = 0; return; }
      controlCenterResizeGuardRef.current = Date.now() + 400;
      void requestLauncherResize(restore, window.innerWidth);
      return;
    }
    const base = restore ?? window.innerHeight;
    preControlCenterHeightRef.current = base;
    controlCenterResizeGuardRef.current = Number.POSITIVE_INFINITY;
    const max = Math.min(860, Math.max(680, (window.screen?.availHeight || 860) - 40));
    const target = Math.min(max, base + CONTROL_CENTER_DRAWER_HEIGHT);
    if (target === window.innerHeight) return;
    void requestLauncherResize(target, window.innerWidth);
  }, [controlCenter.visible, settingsOpen]);
  // 批次 1：设置了背景图时，常态结果区交给 `ThemedBackdrop` 呈现。
  const backdropSettings = useBackdropSettings();
  const hasBackdropPicture = Boolean(backdropSettings.image);
  const smartActions = useMemo(
    () => (settingsOpen ? [] : buildSmartActions(attachedFiles, { query })),
    [attachedFiles, query, settingsOpen],
  );
  const visibleResults = useMemo(() => {
    const core = buildLauncherResults(results, query, recentIds, memos);
    const custom = filterCustomLaunches(customLaunchResults(customLaunches), query);
    const builtinCustom = showsCustomLaunchBuiltin(query) ? [CUSTOM_LAUNCH_BUILTIN] : [];
    return attachedFiles.length > 0
      ? [...smartActions, ...core, ...custom, ...builtinCustom]
      : [...core, ...custom, ...builtinCustom, ...smartActions];
  }, [attachedFiles.length, query, recentIds, results, smartActions, customLaunches, memos]);
  const selectedResult = visibleResults[selected];
  // Item 1: the host loader wins; without one the daemon endpoint is used.
  const loadIcon = onLoadIcon ?? loadLauncherShellIcon;

  useEffect(() => {
    setSelected((current) => Math.max(0, Math.min(current, visibleResults.length - 1)));
  }, [visibleResults.length]);

  useEffect(() => {
    focusInput.current();
  }, []);

  /**
   * Item 2: a global-hotkey show must land the caret in the search box without
   * the user touching the mouse. The browser focus event and the main-process
   * `window:visibility` push both run the same two-pass focus (sync + next
   * animation frame) so the very first keystroke is captured.
   */
  useEffect(() => {
    let frame = 0;
    const focusSearch = () => {
      focusInput.current();
      if (typeof requestAnimationFrame !== "function") {
        return;
      }
      frame = requestAnimationFrame(() => {
        focusInput.current();
      });
    };
    const onWindowFocus = () => {
      focusSearch();
    };
    window.addEventListener("focus", onWindowFocus);
    const offVisibility = (
      window.lunac as
        | {
            onWindowVisibility?: (
              callback: (payload: { kind: string; visible: boolean }) => void,
            ) => () => void;
          }
        | undefined
    )?.onWindowVisibility?.((payload) => {
      if (payload?.kind === "launcher" && payload.visible) {
        focusSearch();
      }
    });
    return () => {
      window.removeEventListener("focus", onWindowFocus);
      offVisibility?.();
      if (typeof cancelAnimationFrame === "function" && frame) {
        cancelAnimationFrame(frame);
      }
    };
  }, []);

  // 主搜索的 Esc 不能只绑在 <input> 上：点过结果列表 / 按钮 / 空白处后焦点就离开
  // 了输入框，旧实现里按 Esc 完全没反应。这里挂一个全局兜底：焦点仍在搜索框内时
  // 交给它自己的 onKeyDown（避免一次按键退两层），否则按统一优先级逐层收起。
  const escapeFallbackRef = useRef<(event: KeyboardEvent) => void>(() => {});
  escapeFallbackRef.current = (event: KeyboardEvent) => {
    if (event.key !== "Escape" || event.defaultPrevented || event.isComposing) {
      return;
    }
    const active = typeof document === "undefined" ? null : document.activeElement;
    const input = inputRef.current;
    if (input && (active === input || (active instanceof Node && input.contains(active)))) {
      return;
    }
    event.preventDefault();
    if (contextMenu) {
      setContextMenu(null);
    } else if (controlCenter.visible) {
      controlCenter.close();
    } else if (customLaunchOpen) {
      setCustomLaunchOpen(false);
    } else if (settingsOpen) {
      setSettings(false);
    } else if (attachedRef.current.length > 0) {
      dismissClipboard();
      setFiles([]);
    } else if (query.trim().length > 0) {
      setQuery("");
    } else if (detailedSearch) {
      setDetailed(false);
    } else {
      onClose?.();
    }
  };
  useEffect(() => {
    if (typeof window === "undefined") {
      return;
    }
    const onWindowKeyDown = (event: KeyboardEvent) => {
      escapeFallbackRef.current(event);
    };
    window.addEventListener("keydown", onWindowKeyDown);
    return () => {
      window.removeEventListener("keydown", onWindowKeyDown);
    };
  }, []);

  useEffect(() => {
    if (!settingsOpen) {
      return;
    }
    const onGlobalKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        setSettings(false);
      }
    };
    window.addEventListener("keydown", onGlobalKey);
    return () => window.removeEventListener("keydown", onGlobalKey);
  }, [settingsOpen]);

  const hasDrawer = !settingsOpen && attachedFiles.length > 0;
  const totalWidth = hasDrawer ? launcherWidth + DRAWER_WIDTH : launcherWidth;
  // Batch 27：窗口视口高度一变就同步，用户手动拉高时结果区跟着变高。
  // 里程碑 1：顺手把用户手动拖出来的尺寸记进 localStorage（300ms 防抖）。
  // 只有 `launcherWindowWasManuallyResized` 为 true 时才写，
  // 挂载首帧和我们自己 `resizeLauncher` 推的尺寸都不会覆盖用户偏好。
  useEffect(() => {
    if (typeof window === "undefined") {
      return;
    }
    let persistTimer: number | null = null;
    const sync = () => {
      setWindowHeight(currentViewportHeight());
      if (
        !launcherWindowWasManuallyResized({
          width: window.innerWidth,
          height: window.innerHeight,
        })
      ) {
        return;
      }
      if (persistTimer !== null) {
        window.clearTimeout(persistTimer);
      }
      persistTimer = window.setTimeout(() => {
        persistTimer = null;
        const width = window.innerWidth;
        const height = window.innerHeight;
        // 先登记：刚保存的尺寸就是用户拖出来的尺寸，后续 pushSize 不能把它弹回去。
        recordLauncherSize(width, height);
        // Batch A：保存之前先立两道护栏——跳过这一次由保存动作带出来的 push，
        // 并永久记住「用户手动拖过」，之后绝不按内容高度反过来改窗口尺寸。
        skipNextPushRef.current = true;
        userDraggedRef.current = true;
        if (settingsOpen) {
          themeStore.setSettingsSize({ width, height });
          return;
        }
        // 附件抽屉的 240px 不能算进主搜索框的基础宽度，否则下次开抽屉会多推一次。
        const baseWidth = hasDrawer ? width - DRAWER_WIDTH : width;
        themeStore.setLauncherSize({ width: baseWidth, height });
      }, 300);
    };
    window.addEventListener("resize", sync);
    return () => {
      window.removeEventListener("resize", sync);
      if (persistTimer !== null) {
        window.clearTimeout(persistTimer);
      }
    };
  }, [settingsOpen, hasDrawer]);

  const resultsScrollRef = useRef<HTMLDivElement | null>(null);
  // Batch 29：用户拖动 OS 窗口底边拉高时，结果区必须立刻重新量高，
  // 否则可见行数停在五行、底部留出空白。窗口 resize 事件之外再挂一层
  // ResizeObserver，任何来源的高度变化都能立刻刷新可见行数。
  const [resultsLayoutTick, setResultsLayoutTick] = useState(0);
  useEffect(() => {
    const node = resultsScrollRef.current;
    if (!node || typeof ResizeObserver === "undefined") {
      return;
    }
    const observer = new ResizeObserver(() => setResultsLayoutTick((tick) => tick + 1));
    observer.observe(node);
    return () => observer.disconnect();
  }, [settingsOpen, detailedSearch]);
  // Batch 27：可见行数 = 结果区实际高度 / 行高，默认高度下仍是紧凑五行。
  const resultsAreaHeight = useMemo(() => {
    const measured = resultsScrollRef.current?.clientHeight ?? 0;
    if (measured > 0) {
      return measured;
    }
    // jsdom / 首帧拿不到布局：用视口高度减掉搜索栏与 padding 估算。
    return Math.max(0, windowHeight - SEARCH_BAR_HEIGHT - LAUNCHER_STAGE_TOP_PADDING);
  }, [
    windowHeight,
    visibleResults.length,
    attachedFiles.length,
    detailedSearch,
    settingsOpen,
    resultsLayoutTick,
  ]);
  const visibleCapacity = launcherVisibleRowCapacity(resultsAreaHeight);
  useEffect(() => {
    onVisibleRowsChange?.(visibleCapacity);
  }, [onVisibleRowsChange, visibleCapacity]);
  // Item 2: detailed search pages by the 604px split, compact mode by the
  // measured row capacity (never below the compact five-row default).
  const pageRows = detailedSearch ? DETAIL_VISIBLE_ROWS : visibleCapacity;

  // Batch 29：进设置前记住 Launcher 自己的尺寸，退出设置时原样恢复。
  // 否则 Batch 27 的手动缩放探测会把设置用的 920x680 误判成用户拖动边框，
  // 回到搜索框后窗口一直卡在设置尺寸。
  const preSettingsSizeRef = useRef<{ width: number; height: number } | null>(null);
  const previousSettingsOpenRef = useRef(settingsOpen);
  useEffect(() => {
    const previous = previousSettingsOpenRef.current;
    if (previous === settingsOpen) {
      return;
    }
    previousSettingsOpenRef.current = settingsOpen;
    if (settingsOpen) {
      preSettingsSizeRef.current = {
        width: window.innerWidth,
        height: window.innerHeight,
      };
      return;
    }
    const restore = preSettingsSizeRef.current;
    preSettingsSizeRef.current = null;
    if (!restore) {
      return;
    }
    // 先登记再推：这次推尺寸是我们自己发起的，不能被当成手动拖动。
    void requestLauncherResize(restore.height, restore.width);
  }, [settingsOpen]);

  // 手动拖过窗口边框后 `pushSize()` 会提前返回，附件抽屉的开合就没人管宽度了。
  // 这里只跟随 `hasDrawer` 的切换增减 240px，保持用户手动拖出来的高度不动。
  // 必须排在设置恢复之后：退出设置时 `settingsOpen` 和 `hasDrawer` 同时翻转，
  // 由恢复 effect 先一次性推回原尺寸，这里再按恢复后的视口算，避免多推一次中间尺寸。
  const previousHasDrawerRef = useRef(hasDrawer);
  useEffect(() => {
    const previous = previousHasDrawerRef.current;
    if (previous === hasDrawer) {
      return;
    }
    previousHasDrawerRef.current = hasDrawer;
    if (settingsOpen) {
      return;
    }
    const height = window.innerHeight;
    const nextWidth = hasDrawer
      ? Math.max(totalWidth, window.innerWidth + DRAWER_WIDTH)
      : Math.max(launcherWidth, window.innerWidth - DRAWER_WIDTH);
    // 先登记再推：这次推尺寸是我们自己发起的，不能被当成手动拖动。
    void requestLauncherResize(height, nextWidth);
  }, [hasDrawer, settingsOpen, totalWidth, launcherWidth]);

  useEffect(() => {
    // Batch A：这一次 effect 是被「保存拖拽尺寸」带出来的，吞掉它——
    // 否则刚拖到 1120 × 620 的窗口会被立刻反向推回旧尺寸。
    if (skipNextPushRef.current) {
      skipNextPushRef.current = false;
      return;
    }
    // 设置窗口沿用「调整大小自动记忆」里的尺寸（默认 920 × 680）。
    if (settingsOpen) {
      const targetW = Math.max(launcherWidth, settingsWidth);
      const targetH = settingsHeight;
      void requestLauncherResize(targetH, targetW);
      return;
    }
    const node = stageRef.current ?? rootRef.current;
    if (!node || typeof ResizeObserver === "undefined") {
      return;
    }
    const pushSize = () => {
      if (Date.now() < controlCenterResizeGuardRef.current) return;
      // Batch A：用户手动拖过窗口之后，内容高度说的一切都不算数。
      if (userDraggedRef.current) {
        return;
      }
      const h = Math.ceil(node.getBoundingClientRect().height);
      if (h <= 0) {
        return;
      }
      // Batch 27：用户已经手动拉过 OS 窗口边框时，绝不能用内容高度把窗口弹回去。
      if (
        launcherWindowWasManuallyResized({
          width: window.innerWidth,
          height: window.innerHeight,
        })
      ) {
        return;
      }
      // Batch 6（Launcher-1）：「界面大小」里保存的高度直接决定窗口高度；
      // 还停在默认值时保持原来的「按内容测量」行为，紧凑列表不会被硬拉高。
      const height = launcherHeight === LAUNCHER_HEIGHT_DEFAULT ? h + 4 : launcherHeight;
      void requestLauncherResize(height, totalWidth);
    };
    pushSize();
    const observer = new ResizeObserver(pushSize);
    observer.observe(node);
    return () => observer.disconnect();
  }, [
    settingsOpen,
    visibleResults.length,
    attachedFiles.length,
    totalWidth,
    launcherWidth,
    launcherHeight,
    settingsWidth,
    settingsHeight,
  ]);

  /**
   * 单调度源：上面所有 effect（控制中心抽屉、设置进出、附件抽屉、内容测量）
   * 都只往调度队列里提请求，真正调 `resizeLauncher` 的只有这一个出口。
   * 它声明在所有请求之后，所以同一次提交里多次请求只会推出最后一笔尺寸。
   */
  useEffect(() => {
    flushLauncherResizeNow();
  });

  const setQuery = (value: string) => {
    if (controlledQuery === undefined) {
      setInternalQuery(value);
    }
    setSelected(0);
    onQueryChange?.(value);
  };

  const setSettings = (open: boolean) => {
    // 批次 1：全局设置盖住自定义启动面板，进设置即收起它，退出时不自动弹回。
    if (open) {
      setCustomLaunchOpen(false);
    }
    if (controlledSettings === undefined) {
      setInternalSettings(open);
    }
    onSettingsOpenChange?.(open);
  };

  const setFiles = (next: string[]) => {
    const unique = uniqueFilePaths(next);
    attachedRef.current = unique;
    setAttachedFiles(unique);
    onAttachedFilesChange?.(unique);
  };

  const setDetailed = (active: boolean, scope: LauncherDetailScope = detailScope) => {
    setDetailedSearch(active);
    // Slice F1：进入详细搜索时自动收起控制中心——两者同时展开会把
    // 搜索栏 + 详细条 + 抽屉压进同一个视口，搜索输入框被挤扁。
    if (active) {
      controlCenter.close();
    }
    onDetailedSearchChange?.(active, scope);
  };

  // 模块 5：交接给 AI / 工具箱之后清空搜索栏与附件条。
  useEffect(() => {
    if (clearToken <= 0) {
      return;
    }
    if (controlledQuery === undefined) {
      setInternalQuery("");
    }
    setFiles([]);
    // `setFiles` is recreated every render; the token is the only trigger.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [clearToken]);

  const setScope = (scope: LauncherDetailScope) => {
    setDetailScope(scope);
    onDetailedSearchChange?.(detailedSearch, scope);
  };

  // Item 4: staged payloads are remembered before they are shown, so dismissing
  // only clears the strip; polling can never re-stage the same clipboard state.
  const dismissClipboard = () => {
    setClipboardText("");
  };

  /**
   * Item 3 + Item 4: a file/image launch or a staged attachment always leaves
   * the launcher, so a single helper keeps every path consistent.
   */
  const leaveLauncher = () => {
    hideLauncherWindow();
  };

  const openControlCenterWindow = (kind: string) => {
    const resultId = CONTROL_CENTER_RESULT_IDS[kind];
    if (onActivateResult && resultId) {
      onActivateResult({ id: resultId, kind: "plugin", title: kind });
      return;
    }
    void window.lunac?.openWindow?.(kind)?.catch?.(() => {});
  };

  useEffect(() => {
    if (!onReadClipboard || settingsOpen) {
      return;
    }
    let cancelled = false;
    const poll = async () => {
      const native = await onReadClipboard();
      if (cancelled || !native) {
        return;
      }
      // Item 4: silent staging. Every clipboard file is claimed in the module
      // ledger first, so a second poll, a clear or a reopen never re-adds it.
      const freshFiles = uniqueFilePaths([
        ...(native.files ?? []),
        ...(native.images ?? []),
      ]).filter((path) => claimAutoStagedClipboard(clipboardSignature("file", path)));
      if (freshFiles.length > 0) {
        const next = uniqueFilePaths([...attachedRef.current, ...freshFiles]);
        if (next.length !== attachedRef.current.length) {
          setFiles(next);
        }
        return;
      }
      const text = (native.text ?? "").trim();
      const signature = text ? clipboardSignature("text", text) : "";
      if (!signature || !claimAutoStagedClipboard(signature)) {
        return;
      }
      setClipboardText(text);
    };
    void poll();
    const onFocus = () => {
      void poll();
    };
    const onVisibility = () => {
      if (document.visibilityState === "visible") {
        void poll();
      }
    };
    window.addEventListener("focus", onFocus);
    document.addEventListener("visibilitychange", onVisibility);
    const offVisibility = (
      window.lunac as
        | {
            onWindowVisibility?: (
              callback: (payload: { kind: string; visible: boolean }) => void,
            ) => () => void;
          }
        | undefined
    )?.onWindowVisibility?.((payload) => {
      if (payload.kind === "launcher" && payload.visible) {
        void poll();
      }
    });
    return () => {
      cancelled = true;
      window.removeEventListener("focus", onFocus);
      document.removeEventListener("visibilitychange", onVisibility);
      offVisibility?.();
    };
  }, [onReadClipboard, settingsOpen]);

  useEffect(() => {
    if (!contextMenu) {
      return;
    }
    const onPointerDown = (event: MouseEvent) => {
      const target = event.target as HTMLElement | null;
      if (!target?.closest(".lunac-context-menu")) {
        setContextMenu(null);
      }
    };
    const onMenuKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        setContextMenu(null);
      }
    };
    document.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onMenuKey, true);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onMenuKey, true);
    };
  }, [contextMenu]);

  const launchCustom = (entry: CustomLaunchEntry) => {
    const target = entry.args ? `${entry.target} ${entry.args}` : entry.target;
    const fire = () => {
      // 目标要么是本地路径，要么是命令；统一交给宿主启动接口。
      onLaunchCustom?.(target, entry);
      if (!onLaunchCustom && onActivateResult) {
        onActivateResult({
          id: entry.id,
          kind: "action",
          title: entry.name,
          path: target,
        });
      }
      leaveLauncher();
    };
    const delay = entry.delayMs ?? 0;
    if (delay > 0) {
      // 「延迟 ms」是启动前的等待：到点再交给宿主，界面已经先收起来了。
      leaveLauncher();
      window.setTimeout(fire, delay);
      return;
    }
    fire();
  };

  const activateCustomRow = (result: LauncherResult): boolean => {
    if (result.id === CUSTOM_LAUNCH_BUILTIN_ID) {
      setCustomLaunchOpen(true);
      return true;
    }
    if (!isCustomLaunchResult(result.id)) {
      return false;
    }
    const entry = customLaunches.find((item) => item.id === result.id);
    if (entry) {
      launchCustom(entry);
    }
    return true;
  };

  /** Batch 8（Memo-1）：把当前输入存进随手便签，并用新条目刷新本窗口的镜像。 */
  const addMemoFromQuery = (text: string) => {
    const body = text.trim();
    if (!body) {
      return;
    }
    const entry: MemoEntry = {
      id: `memo-${Date.now()}`,
      text: body,
      ts: Date.now(),
    };
    setMemos((current) => [entry, ...current]);
    if (onAddMemo) {
      onAddMemo(body);
      return;
    }
    void createMemoEntry({ text: body })
      .then(() => broadcastMemoChange())
      .catch(() => {});
  };

  const activate = () => {
    const result = selectedResult;
    if (!result) {
      return;
    }
    setLaunchPulse((count) => count + 1);
    // "设置" smart row hands over to Global Settings; everything else goes to
    // the host so the launcher stays a single routing surface.
    if (result.id === "smart:settings" && onOpenSettings) {
      onOpenSettings();
      return;
    }
    // Batch 8（Memo-1）：常驻「添加到备忘录」把键入的纯文字存进随手便签。
    if (result.id === "smart:memo") {
      addMemoFromQuery(query);
      setQuery("");
      return;
    }
    // 命中备忘录的结果卡片：打开工具箱里的随手便签继续编辑。
    if (isMemoResult(result)) {
      onActivateResult?.(result);
      if (!onActivateResult) {
        window.lunac?.openWindow("plugin:toolbox").catch(() => {});
        leaveLauncher();
      }
      return;
    }
    if (activateCustomRow(result)) {
      return;
    }
    onActivateResult?.(result);
    // Item 3: plugin rows, app rows and file rows all dismiss the launcher.
    // 宿主接管了隐藏时机（dispatch / launch 之后）时，这里不能再抢着收起。
    if (
      !onActivateResult &&
      (result.kind === "plugin" || result.kind === "app" || result.kind === "file")
    ) {
      leaveLauncher();
    }
  };

  const onKeyDown = (event: ReactKeyboardEvent<HTMLInputElement>) => {
    switch (event.key) {
      case "ArrowDown":
        event.preventDefault();
        setSelected((current) => moveSelection(current, 1, visibleResults.length));
        break;
      case "ArrowUp":
        event.preventDefault();
        setSelected((current) => moveSelection(current, -1, visibleResults.length));
        break;
      case "PageDown":
        event.preventDefault();
        setSelected((current) => pageMove(current, 1, visibleResults.length, pageRows));
        break;
      case "PageUp":
        event.preventDefault();
        setSelected((current) => pageMove(current, -1, visibleResults.length, pageRows));
        break;
      case "Home":
        event.preventDefault();
        setSelected(visibleResults.length > 0 ? 0 : -1);
        break;
      case "End":
        event.preventDefault();
        setSelected(visibleResults.length - 1);
        break;
      case "Enter":
        event.preventDefault();
        activate();
        break;
      case "Escape":
        event.preventDefault();
        if (customLaunchOpen && !settingsOpen) {
          // 批次 1：自定义启动管理面板先于外层一步关闭，不连搜索栏一起清掉。
          setCustomLaunchOpen(false);
        } else if (settingsOpen) {
          setSettings(false);
        } else if (attachedFiles.length > 0) {
          // Bug 3 stage 1: attachments go first and the launcher stays open.
          dismissClipboard();
          setFiles([]);
        } else if (query.trim().length > 0) {
          // Bug 3 stage 2: the query goes next and the launcher stays open.
          setQuery("");
        } else if (detailedSearch) {
          setDetailed(false);
        } else {
          // Bug 3 stage 3: everything is empty, so hide into the tray.
          onClose?.();
        }
        break;
      default:
        break;
    }
  };

  const handlePaste = (event: ClipboardEvent<HTMLInputElement>) => {
    const files = Array.from(event.clipboardData?.files ?? []);
    const plainText =
      typeof event.clipboardData?.getData === "function"
        ? event.clipboardData.getData("text/plain")
        : "";
    if (files.length > 0) {
      const domPaths = filePathsFromFiles(files);
      event.preventDefault();
      if (domPaths.some((p) => p.includes("\\") || p.includes("/"))) {
        setFiles([...attachedFiles, ...domPaths]);
        return;
      }
      // Electron 33 strips File.path: ask the native Win32 clipboard via the
      // daemon. Only real on-disk paths are attached; a bare "image.png" must
      // never reach the drawer because its preview would fail with 文件不存在.
      if (onReadClipboard) {
        void onReadClipboard().then(async (native) => {
          const nativeFiles = [...(native?.files ?? []), ...(native?.images ?? [])];
          if (nativeFiles.length > 0) {
            setFiles([...attachedFiles, ...nativeFiles]);
            return;
          }
          // 修复 1.2：系统剪贴板读不到磁盘路径（截图还在 DIB 里）时，先把
          // 图片落盘成真实文件，再把绝对路径放进附件条——绝不能把裸文件名
          // 交给 AI 插件，否则附件预览和模型读取都会失败。
          const staged = await stagePastedImages(files);
          if (staged.length > 0) {
            setFiles([...attachedFiles, ...staged]);
          }
        });
      }
      return;
    }
    if (plainText) {
      // Allow normal text paste into the search input; do not swallow it.
      return;
    }
    // Windows Explorer Ctrl+C (CF_HDROP) or image/text not exposed to DOM clipboardData: query daemon.
    if (onReadClipboard) {
      event.preventDefault();
      void onReadClipboard().then((native) => {
        if (!native) return;
        const nativeFiles = [...(native.files ?? []), ...(native.images ?? [])];
        if (nativeFiles.length > 0) {
          setFiles([...attachedFiles, ...nativeFiles]);
        } else if (native.text && native.text.trim()) {
          setQuery(query ? `${query}${native.text}` : native.text);
        }
      });
    }
  };
  const handleDrop = (event: DragEvent<HTMLDivElement>) => {
    event.preventDefault();
    const files = Array.from(event.dataTransfer?.files ?? []);
    const paths = filePathsFromFiles(files);
    if (paths.length > 0) {
      setFiles([...attachedFiles, ...paths]);
      onDropFiles?.(paths);
    }
  };

  /**
   * 自定义启动管理面板：本地 `localStorage` 列表先落盘，再同步组件状态，
   * 这样面板重启后仍然读得到；启动走 `launchCustom`（宿主 `coreLaunch`）。
   */
  const commitCustomLaunches = (next: CustomLaunchEntry[]) => {
    setCustomLaunches(next);
    saveCustomLaunches(next);
  };

  const handleAddCustomLaunch = (input: CustomLaunchInput): boolean => {
    const { entries, added } = addCustomLaunch(customLaunches, input);
    if (!added) {
      return false;
    }
    commitCustomLaunches(entries);
    return true;
  };

  const handleUpdateCustomLaunch = (id: string, input: CustomLaunchInput): boolean => {
    const { entries, updated } = updateCustomLaunch(customLaunches, id, input);
    if (!updated) {
      return false;
    }
    commitCustomLaunches(entries);
    return true;
  };

  const handleRemoveCustomLaunch = (id: string) => {
    commitCustomLaunches(removeCustomLaunch(customLaunches, id));
  };

  const copyPath = async (text: string) => {
    try {
      await navigator.clipboard?.writeText(text);
    } catch {
      // Clipboard permission can be denied; the menu still closes.
    }
  };

  return (
    <div
      ref={stageRef}
      className="lunac-launcher-stage"
      draggable={false}
      style={{ width: "100%", height: "100%", maxWidth: "100%" }}
      data-settings={settingsOpen ? "true" : "false"}
      data-drawer={hasDrawer ? "true" : "false"}
      data-detailed={detailedSearch ? "true" : "false"}
    >
      <div className="lunac-launcher-row" data-drawer={hasDrawer ? "true" : "false"}>
        <PasteDrawer
          files={attachedFiles}
          settingsOpen={settingsOpen}
          onRemove={(index) => {
            const next = attachedFiles.filter((_, position) => position !== index);
            if (next.length === 0) {
              dismissClipboard();
            }
            setFiles(next);
          }}
          onClear={() => {
            dismissClipboard();
            setFiles([]);
          }}
          onOpenFile={(filePath) => {
            onOpenFile?.(filePath);
            // Item 3: opening an attached file from the drawer dismisses too.
            leaveLauncher();
          }}
        />
        <div
          className="lunac-launcher-main"
          style={{
            width: hasDrawer ? `calc(100% - ${DRAWER_WIDTH}px)` : "100%",
            minWidth: 0,
            height: "100%",
            minHeight: 0,
            flex: 1,
          }}
        >
          {!settingsOpen ? (
            <CatMascot
              focused={inputFocused}
              typing={query.trim().length > 0}
              launchPulse={launchPulse}
              visible={!settingsOpen}
            />
          ) : null}
          <section
            ref={rootRef}
            className={className ? `lunac-launcher ${className}` : "lunac-launcher"}
            style={{ width: "100%", height: "100%", flex: 1, minHeight: 0 }}
            onDragOver={(event) => event.preventDefault()}
            onDrop={handleDrop}
            draggable={false}
            data-settings={settingsOpen ? "true" : "false"}
            data-detailed={detailedSearch ? "true" : "false"}
          >
            {!settingsOpen ? (
              <div className="lunac-launcher__searchbar" style={{ height: SEARCH_BAR_HEIGHT }}>
                <svg
                  className="lunac-launcher__search-icon"
                  width="16"
                  height="16"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="2"
                  strokeLinecap="round"
                  aria-hidden="true"
                >
                  <circle cx="11" cy="11" r="7" />
                  <path d="M16.5 16.5L21 21" />
                </svg>
                <input
                  ref={inputRef}
                  className="lunac-launcher__input"
                  aria-label="搜索"
                  autoFocus
                  value={query}
                  placeholder="搜索应用、文件与命令"
                  onFocus={() => setInputFocused(true)}
                  onBlur={() => setInputFocused(false)}
                  onChange={(event) => setQuery(event.target.value)}
                  onKeyDown={onKeyDown}
                  onPaste={handlePaste}
                  onDoubleClick={() => setDetailed(!detailedSearch)}
                />
                <LauncherControlTrigger open={controlCenter.open} status={controlCenter.status} onToggle={controlCenter.toggle} />
                <button
                  type="button"
                  className="lunac-launcher__settings"
                  aria-label="设置"
                  title="设置"
                  onClick={() => setSettings(true)}
                >
                  <img
                    className="lunac-launcher__avatar"
                    src={trayIconUrl}
                    alt=""
                    width={30}
                    height={30}
                    draggable={false}
                  />
                </button>
              </div>
            ) : null}

            {detailedSearch && !settingsOpen ? (
              <div className="lunac-launcher__detailbar" data-testid="launcher-detail-bar">
                <span className="lunac-launcher__detail-badge">详细搜索</span>
                <div
                  className="lunac-launcher__detail-scopes"
                  role="group"
                  aria-label="详细搜索范围"
                >
                  {DETAIL_SCOPES.map((scope) => (
                    <button
                      key={scope.id}
                      type="button"
                      className="lunac-launcher__detail-scope"
                      aria-pressed={detailScope === scope.id}
                      data-active={detailScope === scope.id ? "true" : "false"}
                      onClick={() => setScope(scope.id)}
                    >
                      {scope.label}
                    </button>
                  ))}
                </div>
                <span className="lunac-launcher__detail-count" data-testid="launcher-detail-count">
                  {visibleResults.length} 项
                </span>
                <button
                  type="button"
                  className="lunac-launcher__detail-refresh"
                  aria-label="刷新结果"
                  title="刷新结果"
                  onClick={() => {
                    setSelected(0);
                    onRefreshDetailedSearch?.();
                  }}
                >
                  <svg
                    width="14"
                    height="14"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="1.8"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                    aria-hidden="true"
                  >
                    <path d="M20 11a8 8 0 1 0-2.3 5.7" />
                    <path d="M20 4v7h-7" />
                  </svg>
                </button>
                <button
                  type="button"
                  className="lunac-launcher__detail-exit"
                  aria-label="退出详细搜索"
                  onClick={() => setDetailed(false)}
                >
                  Esc
                </button>
              </div>
            ) : null}

            {clipboardText && !settingsOpen ? (
              <div className="lunac-launcher__clipboard" data-testid="launcher-clipboard-text">
                <span className="lunac-launcher__clipboard-label">剪贴板</span>
                <span className="lunac-launcher__clipboard-text" title={clipboardText}>
                  {clipboardText}
                </span>
                <button
                  type="button"
                  className="lunac-launcher__clipboard-action"
                  onClick={() => {
                    setQuery(query ? `${query} ${clipboardText}` : clipboardText);
                    setClipboardText("");
                  }}
                >
                  粘贴
                </button>
                <button
                  type="button"
                  className="lunac-launcher__clipboard-action"
                  onClick={dismissClipboard}
                >
                  忽略
                </button>
              </div>
            ) : null}

            {settingsOpen ? (
              <div className="lunac-launcher__settings-view" data-testid="launcher-settings">
                {settingsContent ?? "全局设置"}
              </div>
            ) : customLaunchOpen ? (
              <CustomLaunchModal
                entries={customLaunches}
                onAdd={handleAddCustomLaunch}
                onUpdate={handleUpdateCustomLaunch}
                onRemove={handleRemoveCustomLaunch}
                onRun={launchCustom}
                onClose={() => setCustomLaunchOpen(false)}
              />
            ) : (
              <div
                className="lunac-launcher__split"
                data-detailed={detailedSearch ? "true" : "false"}
              >
                <div
                  ref={resultsScrollRef}
                  className="lunac-launcher__results-scroll"
                  data-backdrop={hasBackdropPicture ? "picture" : "solid"}
                >
                  <ThemedBackdrop
                    className="lunac-themed-backdrop--launcher-results"
                    scope="launcher-results"
                  />
                  {hasBackdropPicture ? (
                    // Layer 2：有壁纸时才铺的可读性护盾，保证图标与白字清晰。
                    <div
                      className="lunac-themed-scrim"
                      data-testid="launcher-results-scrim"
                      aria-hidden="true"
                    />
                  ) : null}
                  <ResultList
                    results={visibleResults}
                    selectedIndex={selected}
                    detailed={detailedSearch}
                    maxRows={visibleCapacity}
                    onSelect={(index) => {
                      setSelected(index);
                      const result = visibleResults[index];
                      if (result) {
                        onSelectResult?.(result);
                      }
                    }}
                    onActivate={(item) => {
                      setLaunchPulse((count) => count + 1);
                      // 批次 1：自定义启动条目与内置面板行交给同一条分支处理，
                      // 不能漏给宿主当普通路径启动（那样带参数的命令会被丢掉）。
                      if (activateCustomRow(item)) {
                        return;
                      }
                      onActivateResult?.(item);
                      // Item 3: click / double-click launch dismisses the launcher.
                      // 宿主接管隐藏时机时（onActivateResult 已提供）不抢跑。
                      if (
                        !onActivateResult &&
                        (item.kind === "plugin" ||
                          item.kind === "app" ||
                          item.kind === "file")
                      ) {
                        leaveLauncher();
                      }
                    }}
                    onContextMenu={(result, position) =>
                      setContextMenu({ ...position, result })
                    }
                    onLoadIcon={loadIcon}
                  />
                </div>
                {detailedSearch ? (
                  <ResultDetailPane
                    result={selectedResult ?? null}
                    onOpen={(item) => {
                      if (activateCustomRow(item)) {
                        return;
                      }
                      onActivateResult?.(item);
                      // Item 3: the detailed preview 打开 button dismisses too.
                      leaveLauncher();
                    }}
                    onReveal={(item) => onRevealResult?.(item)}
                    onCopyPath={(item) => {
                      void copyPath(item.path ?? item.title);
                    }}
                    onLoadIcon={loadIcon}
                  />
                ) : null}
              </div>
            )}
            {controlCenter.visible ? (
              <LauncherControlDrawer status={controlCenter.status} onRefresh={controlCenter.refresh} onClose={controlCenter.close} onOpenWindow={openControlCenterWindow} />
            ) : null}
          </section>
        </div>
      </div>
      {contextMenu ? (
        <div
          className="lunac-context-menu"
          role="menu"
          aria-label="结果操作"
          style={{ left: contextMenu.x, top: contextMenu.y }}
        >
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            onClick={() => {
              onActivateResult?.(contextMenu.result);
              leaveLauncher();
              setContextMenu(null);
            }}
          >
            打开
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            onClick={() => {
              onRevealResult?.(contextMenu.result);
              setContextMenu(null);
            }}
          >
            打开所在目录
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            onClick={() => {
              void copyPath(contextMenu.result.path ?? contextMenu.result.title);
              setContextMenu(null);
            }}
          >
            复制路径
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            onClick={() => {
              onSendToAi?.(contextMenu.result);
              setContextMenu(null);
            }}
          >
            发送到 AI 助手
          </button>
          <button
            type="button"
            role="menuitem"
            className="lunac-context-menu__item"
            onClick={() => {
              onRemoveRecent?.(contextMenu.result);
              setContextMenu(null);
            }}
          >
            从最近记录移除
          </button>
        </div>
      ) : null}
    </div>
  );
}
