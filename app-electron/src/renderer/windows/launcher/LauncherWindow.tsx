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
  settingsOpen?: boolean;
  defaultSettingsOpen?: boolean;
  onSettingsOpenChange?: (open: boolean) => void;
  settingsContent?: ReactNode;
  className?: string;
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
  settingsOpen: controlledSettings,
  defaultSettingsOpen = false,
  onSettingsOpenChange,
  settingsContent,
  className,
}: LauncherWindowProps) {
  const [internalQuery, setInternalQuery] = useState(defaultQuery);
  const [internalSettings, setInternalSettings] = useState(defaultSettingsOpen);
  const [selected, setSelected] = useState(0);
  const [inputFocused, setInputFocused] = useState(true);
  const [launchPulse, setLaunchPulse] = useState(0);
  const [attachedFiles, setAttachedFiles] = useState<string[]>(() =>
    uniqueFilePaths(defaultAttachedFiles),
  );
  const inputRef = useRef<HTMLInputElement>(null);
  const rootRef = useRef<HTMLElement | null>(null);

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

  useEffect(() => {
    const node = rootRef.current;
    const resize = (window.lunac as { resizeLauncher?: (h: number) => Promise<boolean> } | undefined)
      ?.resizeLauncher;
    if (!node || !resize || typeof ResizeObserver === "undefined") {
      return;
    }
    const pushHeight = () => {
      const h = Math.ceil(node.getBoundingClientRect().height);
      if (h > 0) {
        void resize(h);
      }
    };
    pushHeight();
    const observer = new ResizeObserver(pushHeight);
    observer.observe(node);
    return () => observer.disconnect();
  }, [settingsOpen, visibleResults.length, attachedFiles.length]);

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
    setAttachedFiles(unique);
    onAttachedFilesChange?.(unique);
  };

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
    if (files.length === 0) {
      return;
    }
    event.preventDefault();
    setFiles([...attachedFiles, ...filePathsFromFiles(files)]);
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

  return (
    <div
      className="lunac-launcher-stage"
      style={{ width: LAUNCHER_WIDTH }}
      data-settings={settingsOpen ? "true" : "false"}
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
        style={{ width: LAUNCHER_WIDTH }}
        onDragOver={(event) => event.preventDefault()}
        onDrop={handleDrop}
        data-settings={settingsOpen ? "true" : "false"}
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

        <PasteDrawer
          files={attachedFiles}
          settingsOpen={settingsOpen}
          onRemove={(index) => setFiles(attachedFiles.filter((_, position) => position !== index))}
          onClear={() => setFiles([])}
          onOpenFile={onOpenFile}
        />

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
          />
        )}
      </section>
    </div>
  );
}
