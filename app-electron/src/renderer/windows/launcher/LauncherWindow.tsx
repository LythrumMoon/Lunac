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
import { CatMascot } from "./CatMascot";
import { PasteDrawer, filePathsFromFiles, uniqueFilePaths } from "./PasteDrawer";
import {
  MAX_VISIBLE_ROWS,
  ResultList,
  filterLauncherResults,
  moveSelection,
  pageMove,
  type LauncherResult,
} from "./ResultList";

export const LAUNCHER_WIDTH = 680;
export const SEARCH_BAR_HEIGHT = 50;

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
): LauncherResult[] {
  const filtered = filterLauncherResults(results, query, recentIds);
  const calculated = evaluateCalculator(query);
  if (!calculated) {
    return filtered;
  }
  return [
    {
      id: "calculator",
      kind: "calculator",
      title: `${query.trim()} = ${calculated}`,
      subtitle: "计算器",
      keywords: [calculated],
    },
    ...filtered,
  ];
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
  onDetailedSearchChange?: (active: boolean, scope: LauncherDetailScope) => void;
  defaultDetailedSearch?: boolean;
  defaultDetailScope?: LauncherDetailScope;
  settingsOpen?: boolean;
  defaultSettingsOpen?: boolean;
  onSettingsOpenChange?: (open: boolean) => void;
  settingsContent?: ReactNode;
  className?: string;
}

export type LauncherDetailScope = "all" | "files" | "apps" | "commands";

const DETAIL_SCOPES: ReadonlyArray<{ id: LauncherDetailScope; label: string }> = [
  { id: "all", label: "全部" },
  { id: "files", label: "文件" },
  { id: "apps", label: "应用" },
  { id: "commands", label: "命令" },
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
  onDetailedSearchChange,
  defaultDetailedSearch = false,
  defaultDetailScope = "all",
  settingsOpen: controlledSettings,
  defaultSettingsOpen = false,
  onSettingsOpenChange,
  settingsContent,
  className,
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
  const inputRef = useRef<HTMLInputElement>(null);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const rootRef = useRef<HTMLElement | null>(null);
  const attachedRef = useRef(attachedFiles);
  const lastClipboardFingerprint = useRef("");
  const dismissedClipboard = useRef<Set<string>>(new Set());

  const query = controlledQuery ?? internalQuery;
  const settingsOpen = controlledSettings ?? internalSettings;
  const visibleResults = useMemo(
    () => buildLauncherResults(results, query, recentIds),
    [query, recentIds, results],
  );

  useEffect(() => {
    setSelected((current) => Math.max(0, Math.min(current, visibleResults.length - 1)));
  }, [visibleResults.length]);

  useEffect(() => {
    inputRef.current?.focus();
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
  const totalWidth = hasDrawer ? LAUNCHER_WIDTH + 240 : LAUNCHER_WIDTH;

  useEffect(() => {
    const resize = (
      window.lunac as { resizeLauncher?: (h: number, w?: number) => Promise<boolean> } | undefined
    )?.resizeLauncher;
    if (!resize) {
      return;
    }
    // Settings uses a fixed 580px height so switching categories never resizes the window.
    if (settingsOpen) {
      void resize(580, LAUNCHER_WIDTH);
      return;
    }
    const node = stageRef.current ?? rootRef.current;
    if (!node || typeof ResizeObserver === "undefined") {
      return;
    }
    const pushSize = () => {
      const h = Math.ceil(node.getBoundingClientRect().height);
      if (h > 0) {
        void resize(h + 4, totalWidth);
      }
    };
    pushSize();
    const observer = new ResizeObserver(pushSize);
    observer.observe(node);
    return () => observer.disconnect();
  }, [settingsOpen, visibleResults.length, attachedFiles.length, totalWidth]);

  const setQuery = (value: string) => {
    if (controlledQuery === undefined) {
      setInternalQuery(value);
    }
    setSelected(0);
    onQueryChange?.(value);
  };

  const setSettings = (open: boolean) => {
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
    onDetailedSearchChange?.(active, scope);
  };

  const setScope = (scope: LauncherDetailScope) => {
    setDetailScope(scope);
    onDetailedSearchChange?.(detailedSearch, scope);
  };

  const dismissClipboard = () => {
    if (lastClipboardFingerprint.current) {
      dismissedClipboard.current.add(lastClipboardFingerprint.current);
    }
    setClipboardText("");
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
      const files = uniqueFilePaths([...(native.files ?? []), ...(native.images ?? [])]);
      const text = (native.text ?? "").trim();
      const fingerprint = JSON.stringify({ files, text });
      if (fingerprint === lastClipboardFingerprint.current) {
        return;
      }
      lastClipboardFingerprint.current = fingerprint;
      if (dismissedClipboard.current.has(fingerprint)) {
        return;
      }
      if (files.length > 0) {
        setFiles([...attachedRef.current, ...files]);
        return;
      }
      if (text) {
        setClipboardText(text);
      }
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

  const activate = () => {
    const result = visibleResults[selected];
    if (result) {
      setLaunchPulse((count) => count + 1);
      onActivateResult?.(result);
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
        setSelected((current) => pageMove(current, 1, visibleResults.length, MAX_VISIBLE_ROWS));
        break;
      case "PageUp":
        event.preventDefault();
        setSelected((current) => pageMove(current, -1, visibleResults.length, MAX_VISIBLE_ROWS));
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
        if (settingsOpen) {
          setSettings(false);
        } else if (detailedSearch) {
          setDetailed(false);
        } else if (query.trim().length > 0) {
          setQuery("");
        } else {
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
        void onReadClipboard().then((native) => {
          const nativeFiles = [...(native?.files ?? []), ...(native?.images ?? [])];
          if (nativeFiles.length > 0) {
            setFiles([...attachedFiles, ...nativeFiles]);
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
      style={{ width: totalWidth }}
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
          onOpenFile={onOpenFile}
        />
        <div className="lunac-launcher-main" style={{ width: LAUNCHER_WIDTH }}>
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
            style={{ width: LAUNCHER_WIDTH }}
            onDragOver={(event) => event.preventDefault()}
            onDrop={handleDrop}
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
            ) : (
              <ResultList
                results={visibleResults}
                selectedIndex={selected}
                onSelect={(index) => {
                  setSelected(index);
                  const result = visibleResults[index];
                  if (result) {
                    onSelectResult?.(result);
                  }
                }}
                onActivate={(item) => {
                  setLaunchPulse((count) => count + 1);
                  onActivateResult?.(item);
                }}
                onContextMenu={(result, position) =>
                  setContextMenu({ ...position, result })
                }
                onLoadIcon={onLoadIcon}
              />
            )}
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
