/**
 * Launcher result list (EM-15): 56px rows, keyboard selection, MRU ordering and
 * kind badges. No emoji; icons are short monochrome kind letters.
 */

import { useEffect, useRef, useState } from "react";

import { pinyinFuzzyMatch } from "./pinyin";

export type LauncherResultKind =
  | "app"
  | "file"
  | "clipboard"
  | "calculator"
  | "plugin"
  | "web"
  | "action";

export interface LauncherResult {
  id: string;
  kind: LauncherResultKind;
  title: string;
  subtitle?: string;
  path?: string;
  icon?: string;
  iconKey?: string;
  score?: number;
  keywords?: string[];
  /** Bug 6: indexer mtime (seconds or milliseconds) for the detail pane. */
  modified?: number;
  /** Preformatted modified time; wins over `modified` when present. */
  modifiedAt?: string;
}

export const RESULT_ROW_HEIGHT = 56;
export const MAX_VISIBLE_ROWS = 5;
/** Item 2: rows that fit the 604px detailed split (604 / 56 rounded down). */
export const DETAIL_VISIBLE_ROWS = 10;

const KIND_BADGE: Record<LauncherResultKind, string> = {
  app: "A",
  file: "F",
  clipboard: "C",
  calculator: "=",
  plugin: "P",
  web: "W",
  action: ">",
};

/**
 * Item 1: kinds that carry a real local path, so the Windows shell icon (or the
 * default-associated icon) can be fetched for them instead of the letter badge.
 */
const PATH_ICON_KINDS: ReadonlySet<LauncherResultKind> = new Set<LauncherResultKind>([
  "app",
  "file",
]);

/** Icon cache ceiling; the launcher rarely shows more, and memory stays flat. */
export const ICON_CACHE_LIMIT = 240;

const iconCache = new Map<string, string | null>();

/** In-flight requests, so concurrent rows for the same path share one fetch. */
const iconInFlight = new Map<string, Promise<string | null>>();

export function launcherIconCacheKey(path: string): string {
  return path.trim().toLowerCase();
}

/** Cached icon for a path: `undefined` = never fetched, `null` = fetch failed. */
export function readCachedLauncherIcon(path: string): string | null | undefined {
  return iconCache.get(launcherIconCacheKey(path));
}

export function writeCachedLauncherIcon(path: string, icon: string | null): void {
  const key = launcherIconCacheKey(path);
  if (!key) {
    return;
  }
  iconCache.delete(key);
  iconCache.set(key, icon);
  // LRU: the oldest entry is the first key, evicted once the limit is passed.
  while (iconCache.size > ICON_CACHE_LIMIT) {
    const oldest = iconCache.keys().next();
    if (oldest.done) {
      break;
    }
    iconCache.delete(oldest.value);
  }
}

export function clearLauncherIconCache(): void {
  iconCache.clear();
  iconInFlight.clear();
}

/**
 * Item 1: every row with a real local path asks the host for its shell icon,
 * through the shared LRU cache so one path is fetched exactly once.
 */
export function shouldLoadPathIcon(result: LauncherResult): boolean {
  const path = result.path?.trim() ?? "";
  if (!path || path.startsWith("http://") || path.startsWith("https://")) {
    return false;
  }
  if (PATH_ICON_KINDS.has(result.kind)) {
    return true;
  }
  // Folders can arrive as generic rows; only inside the detailed pane does the
  // result set contain them, and they always carry a filesystem path.
  return result.kind !== "web";
}

export function fetchLauncherIcon(
  path: string,
  loader: (path: string) => Promise<string | null>,
): Promise<string | null> {
  const cached = readCachedLauncherIcon(path);
  if (cached !== undefined) {
    return Promise.resolve(cached);
  }
  const key = launcherIconCacheKey(path);
  const pending = iconInFlight.get(key);
  if (pending) {
    return pending;
  }
  const request = loader(path)
    .then((value) => {
      const icon = value && value.trim().length > 0 ? value : null;
      writeCachedLauncherIcon(path, icon);
      return icon;
    })
    .catch(() => {
      writeCachedLauncherIcon(path, null);
      return null;
    })
    .finally(() => {
      iconInFlight.delete(key);
    });
  iconInFlight.set(key, request);
  return request;
}

/** Extensions stripped from the primary row title (Item 3). */
export const STRIPPED_EXTENSIONS: ReadonlySet<string> = new Set([
  "exe",
  "lnk",
  "url",
  "bat",
  "cmd",
  "msi",
  "appref-ms",
  "com",
  "scr",
  "ps1",
  "jpg",
  "jpeg",
  "png",
  "gif",
  "bmp",
  "webp",
  "svg",
  "ico",
  "tif",
  "tiff",
  "heic",
  "zip",
  "rar",
  "7z",
  "tar",
  "gz",
  "bz2",
  "xz",
  "xml",
  "json",
  "yml",
  "yaml",
  "toml",
  "ini",
  "pdf",
  "txt",
  "md",
  "markdown",
  "docx",
  "doc",
  "xlsx",
  "xls",
  "csv",
  "pptx",
  "ppt",
  "mp4",
  "mkv",
  "mov",
  "avi",
  "wmv",
  "webm",
  "mp3",
  "wav",
  "flac",
  "m4a",
  "ogg",
  "rs",
  "ts",
  "tsx",
  "js",
  "jsx",
  "css",
  "html",
  "log",
]);

function isLikelyFolderTitle(title: string): boolean {
  // A trailing separator never survives stripTrailingSeparator; a bare name is
  // ambiguous, so a title whose last segment has no dot is kept untouched.
  return !title.includes(".");
}

function hasStrippedExtension(title: string): boolean {
  const dot = title.lastIndexOf(".");
  if (dot <= 0 || dot === title.length - 1) {
    // dot at 0 = dotfile such as `.gitignore`; never stripped.
    return false;
  }
  return STRIPPED_EXTENSIONS.has(title.slice(dot + 1).toLowerCase());
}

/**
 * Item 3: primary row title without the file extension. Apps and files only;
 * dotfiles (`.gitignore`), folder names and extension-less titles are kept
 * verbatim. Subtitles and the detail pane keep the full filename.
 */
export function displayTitleWithoutExtension(result: LauncherResult): string {
  const title = result.title ?? "";
  if (result.kind !== "app" && result.kind !== "file") {
    return title;
  }
  const trimmed = title.trim();
  if (!trimmed) {
    return title;
  }
  // Use the basename when the title is a full path so folders keep their name.
  const base = baseName(trimmed);
  if (!base.startsWith(".") && hasStrippedExtension(base)) {
    return base.slice(0, base.lastIndexOf("."));
  }
  if (isLikelyFolderTitle(trimmed)) {
    return title;
  }
  return title;
}

export function sortByMru(
  results: readonly LauncherResult[],
  recentIds: readonly string[] = [],
): LauncherResult[] {
  const rank = new Map(recentIds.map((id, index) => [id, index]));
  return [...results].sort((left, right) => {
    const leftRank = rank.get(left.id);
    const rightRank = rank.get(right.id);
    if (leftRank !== undefined || rightRank !== undefined) {
      if (leftRank === undefined) {
        return 1;
      }
      if (rightRank === undefined) {
        return -1;
      }
      if (leftRank !== rightRank) {
        return leftRank - rightRank;
      }
    }
    const score = (right.score ?? 0) - (left.score ?? 0);
    return score !== 0 ? score : left.title.localeCompare(right.title);
  });
}

export function filterLauncherResults(
  results: readonly LauncherResult[],
  query: string,
  recentIds: readonly string[] = [],
): LauncherResult[] {
  const ordered = sortByMru(results, recentIds);
  const needle = query.trim().toLowerCase();
  if (!needle) {
    return ordered;
  }
  return ordered.filter((result) => {
    const fields = [
      result.title,
      result.subtitle ?? "",
      result.path ?? "",
      ...(result.keywords ?? []),
    ];
    const haystack = fields.join(" ").toLowerCase();
    if (haystack.includes(needle)) {
      return true;
    }
    // Pinyin: full pinyin, initials and fuzzy syllable subsequence. The Rust
    // daemon uses the same rules, so a query that matches there also matches
    // the rows it returned.
    return fields.some((field) => pinyinFuzzyMatch(field, needle));
  });
}

function baseName(path: string): string {
  const parts = path.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

export const FIXED_AI_RESULT: LauncherResult = {
  id: "plugin:chat",
  kind: "plugin",
  title: "AI 助手",
  subtitle: "多会话代码智能体、预览工作区与 AI 设置",
  keywords: ["ai", "chat", "agent", "zs", "助手"],
  score: 120,
};

export const FIXED_WEB_RESULT: LauncherResult = {
  id: "fixed:web-search",
  kind: "web",
  title: "网页搜索",
  subtitle: "输入关键词后回车直达默认搜索引擎",
  path: "https://www.google.com",
  score: 1,
};

/**
 * Empty-query layout: top rows are strictly the most recently opened items
 * (apps/files/commands the user actually opened), then the fixed AI and web
 * rows. Untouched system settings never enter those top rows; if recency has
 * fewer entries we fall back to indexed apps only.
 *
 * Batch 27: `maxRecent` defaults to 4 (compact五行的历史行为)，窗口被拉高时
 * 宿主可以传入更大的值，把 AI / 网页两行上面的空间填满。
 */
export function buildEmptyQueryResults(
  recentIds: readonly string[],
  knownResults: readonly LauncherResult[],
  builtins: readonly LauncherResult[] = [],
  maxRecent = 4,
): LauncherResult[] {
  const rowLimit = Math.max(0, Math.floor(maxRecent));
  const known = new Map<string, LauncherResult>();
  for (const item of [...builtins, ...knownResults]) {
    known.set(item.id, item);
    if (item.path) {
      known.set(`app:${item.path}`, item);
      known.set(`file:${item.path}`, item);
    }
  }
  const aiBase = builtins.find((item) => item.id === "plugin:chat") ?? FIXED_AI_RESULT;
  const ai = { ...aiBase, score: -1 };
  const web = { ...FIXED_WEB_RESULT, score: -2 };

  const resolved: LauncherResult[] = [];
  const seen = new Set<string>();
  for (const id of recentIds) {
    let item = known.get(id);
    if (!item && (id.startsWith("app:") || id.startsWith("file:"))) {
      const path = id.slice(id.indexOf(":") + 1);
      item = {
        id,
        kind: id.startsWith("app:") ? "app" : "file",
        title: baseName(path),
        path,
      };
    } else if (!item && id.startsWith("plugin:")) {
      item = builtins.find((entry) => entry.id === id);
    } else if (!item && (id.startsWith("setting:") || id.startsWith("action:"))) {
      const target = id.slice(id.indexOf(":") + 1);
      item = knownResults.find(
        (entry) => entry.path === target || entry.id === target || entry.id.endsWith(`:${target}`),
      );
    }
    // AI and web are always pinned at the bottom; do not duplicate them on top.
    if (!item || seen.has(item.id) || item.id === "plugin:chat" || item.id === "fixed:web-search") {
      continue;
    }
    resolved.push(item);
    seen.add(item.id);
    if (resolved.length >= rowLimit) {
      break;
    }
  }

  if (resolved.length < rowLimit) {
    for (const app of knownResults) {
      if (app.kind !== "app" || seen.has(app.id)) {
        continue;
      }
      resolved.push(app);
      seen.add(app.id);
      if (resolved.length >= rowLimit) {
        break;
      }
    }
  }

  return [...resolved.slice(0, rowLimit), ai, web];
}

export function moveSelection(index: number, delta: number, count: number): number {
  if (count <= 0) {
    return -1;
  }
  // Single-step arrow navigation wraps around; PageUp/PageDown clamp at edges.
  if (delta === 1 || delta === -1) {
    if (index < 0) {
      return delta > 0 ? 0 : count - 1;
    }
    return ((index + delta) % count + count) % count;
  }
  return Math.max(0, Math.min(count - 1, index + delta));
}

export function pageMove(
  index: number,
  direction: -1 | 1,
  count: number,
  pageSize = MAX_VISIBLE_ROWS,
): number {
  return moveSelection(index, direction * pageSize, count);
}

export interface ResultListProps {
  results: LauncherResult[];
  selectedIndex: number;
  onSelect: (index: number) => void;
  onActivate?: (result: LauncherResult) => void;
  onContextMenu?: (result: LauncherResult, position: { x: number; y: number }) => void;
  onLoadIcon?: (path: string) => Promise<string | null>;
  emptyText?: string;
  /** Item 2: detailed search renders every row and scrolls the list itself. */
  detailed?: boolean;
  /**
   * Batch 27：紧凑模式下容器高度能完整显示的行数。窗口被用户拉高时可以
   * 大于 `MAX_VISIBLE_ROWS`；detailed 模式忽略它（照旧渲染全部行）。
   */
  maxRows?: number;
}

export interface ResultIconProps {
  result: LauncherResult;
  onLoadIcon?: (path: string) => Promise<string | null>;
}

export function ResultIcon({ result, onLoadIcon }: ResultIconProps) {
  const [icon, setIcon] = useState<string | undefined>(result.icon);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    setIcon(result.icon);
    const cached = result.path ? readCachedLauncherIcon(result.path) : undefined;
    setFailed(cached === null);
  }, [result.icon, result.path]);

  useEffect(() => {
    if (icon || failed || !result.path || !onLoadIcon || !shouldLoadPathIcon(result)) {
      return;
    }
    const cached = readCachedLauncherIcon(result.path);
    if (cached !== undefined) {
      if (cached) {
        setIcon(cached);
      }
      // A cached miss stays silent: the row keeps its SVG badge without a refetch.
      return;
    }
    let cancelled = false;
    // Item 1: apps, files and folders all get the real Windows shell icon; a
    // daemon `{ ok: false }` silently falls back to the monochrome SVG badge.
    fetchLauncherIcon(result.path, onLoadIcon)
      .then((value) => {
        if (cancelled) {
          return;
        }
        if (value) {
          setIcon(value);
        } else {
          setFailed(true);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setFailed(true);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [icon, failed, result.kind, result.path, onLoadIcon]);

  if (icon && icon.trim().length > 0) {
    const src = icon.startsWith("data:") ? icon : `data:image/png;base64,${icon}`;
    return (
      <img
        className="lunac-launcher__app-icon lunac-launcher__shell-icon"
        src={src}
        alt=""
        width={22}
        height={22}
        draggable={false}
        data-testid="launcher-shell-icon"
        onError={() => {
          setIcon(undefined);
          setFailed(true);
        }}
      />
    );
  }
  const key = result.iconKey ?? result.id;
  const svgProps = {
    width: 16,
    height: 16,
    viewBox: "0 0 24 24",
    fill: "none",
    stroke: "currentColor",
    strokeWidth: 1.8,
    strokeLinecap: "round" as const,
    strokeLinejoin: "round" as const,
    "aria-hidden": true,
  };
  switch (key) {
    case "plugin:chat":
      return (
        <svg {...svgProps}>
          <path d="M12 3l2.2 5.3L19.5 10.5l-5.3 2.2L12 18l-2.2-5.3L4.5 10.5l5.3-2.2z" />
        </svg>
      );
    case "plugin:preview":
      return (
        <svg {...svgProps}>
          <rect x="3" y="4" width="18" height="16" rx="2" />
          <path d="M9 4v16" />
        </svg>
      );
    case "plugin:pet":
      return (
        <svg {...svgProps}>
          <circle cx="12" cy="13" r="6" />
          <path d="M8 9L6 5l4 2M16 9l2-4-4 2" />
        </svg>
      );
    case "plugin:music":
      return (
        <svg {...svgProps}>
          <path d="M9 18V5l11-2v13" />
          <circle cx="6" cy="18" r="3" />
          <circle cx="17" cy="16" r="3" />
        </svg>
      );
    case "plugin:proxy":
      return (
        <svg {...svgProps}>
          <circle cx="12" cy="12" r="9" />
          <path d="M3 12h18M12 3a14 14 0 0 1 0 18M12 3a14 14 0 0 0 0 18" />
        </svg>
      );
    case "plugin:tuning":
      return (
        <svg {...svgProps}>
          <path d="M4 21v-7M4 10V3M12 21v-9M12 8V3M20 21v-5M20 12V3M2 14h4M10 8h4M18 16h4" />
        </svg>
      );
    case "plugin:ocr":
      return (
        <svg {...svgProps}>
          <path d="M4 7V4h3M20 7V4h-3M4 17v3h3M20 17v3h-3M8 12h8M8 9h5M8 15h6" />
        </svg>
      );
    case "plugin:convert":
      return (
        <svg {...svgProps}>
          <path d="M17 2l4 4-4 4M3 11V9a4 4 0 0 1 4-4h14M7 22l-4-4 4-4M21 13v2a4 4 0 0 1-4 4H3" />
        </svg>
      );
    case "plugin:memo":
      return (
        <svg {...svgProps}>
          <path d="M15 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z" />
          <path d="M15 3v5h5M8 13h8M8 17h5" />
        </svg>
      );
    case "plugin:market":
      return (
        <svg {...svgProps}>
          <path d="M12 3l8 4.5v9L12 21l-8-4.5v-9z" />
          <path d="M12 12l8-4.5M12 12v9M12 12L4 7.5" />
        </svg>
      );
    case "plugin:settings":
      return (
        <svg {...svgProps}>
          <circle cx="12" cy="12" r="3" />
          <path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3h.1a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8v.1a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z" />
        </svg>
      );
    default:
      if (result.kind === "web") {
        return (
          <svg {...svgProps}>
            <circle cx="11" cy="11" r="7" />
            <path d="M20 20l-3.5-3.5" />
          </svg>
        );
      }
      if (result.kind === "calculator") {
        return (
          <svg {...svgProps}>
            <rect x="4" y="3" width="16" height="18" rx="2" />
            <path d="M8 7h8M8 12h2M14 12h2M8 16h2M14 16h2" />
          </svg>
        );
      }
      if (result.kind === "app") {
        return (
          <svg {...svgProps}>
            <rect x="4" y="4" width="16" height="16" rx="3" />
            <path d="M9 9h6v6H9z" />
          </svg>
        );
      }
      if (result.kind === "file") {
        return (
          <svg {...svgProps}>
            <path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z" />
            <path d="M14 3v5h5" />
          </svg>
        );
      }
      return KIND_BADGE[result.kind];
  }
}

/** Local clock stamp usable from the renderer; never throws on odd input. */
export function resultModifiedAt(result: LauncherResult): string {
  if (result.modifiedAt) {
    return result.modifiedAt;
  }
  const numeric = result.modified;
  if (typeof numeric === "number" && Number.isFinite(numeric) && numeric > 0) {
    // Indexer timestamps may be seconds or milliseconds.
    const ms = numeric > 1e12 ? numeric : numeric * 1000;
    const date = new Date(ms);
    if (!Number.isNaN(date.getTime())) {
      const pad = (value: number) => String(value).padStart(2, "0");
      return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(
        date.getHours(),
      )}:${pad(date.getMinutes())}`;
    }
  }
  return "未知";
}

const KIND_LABEL: Record<LauncherResultKind, string> = {
  app: "应用",
  file: "文件",
  clipboard: "剪贴板",
  calculator: "计算结果",
  plugin: "插件",
  web: "网络搜索",
  action: "系统动作",
};

export interface ResultDetailPaneProps {
  result: LauncherResult | null;
  onOpen?: (result: LauncherResult) => void;
  onReveal?: (result: LauncherResult) => void;
  onCopyPath?: (result: LauncherResult) => void;
  onLoadIcon?: (path: string) => Promise<string | null>;
}

/** Image extensions the detailed pane shows as a real thumbnail (Item 1). */
const IMAGE_THUMBNAIL_EXTENSIONS: ReadonlySet<string> = new Set([
  "png",
  "jpg",
  "jpeg",
  "gif",
  "webp",
  "bmp",
  "ico",
  "svg",
]);

export function isImageThumbnailPath(path: string): boolean {
  const base = baseName(path);
  const dot = base.lastIndexOf(".");
  if (dot <= 0 || dot === base.length - 1) {
    return false;
  }
  return IMAGE_THUMBNAIL_EXTENSIONS.has(base.slice(dot + 1).toLowerCase());
}

interface DetailPaneIconProps {
  result: LauncherResult;
  onLoadIcon?: (path: string) => Promise<string | null>;
}

/**
 * Item 1: the large preview icon. Image files render their real thumbnail via
 * `window.lunac.readFilePreview`; everything else renders the cached shell icon
 * and falls back to the monochrome SVG when the daemon has none.
 */
function DetailPaneIcon({ result, onLoadIcon }: DetailPaneIconProps) {
  const path = result.path ?? "";
  const wantsImage = Boolean(path) && isImageThumbnailPath(path);
  const [thumbnail, setThumbnail] = useState<string | null>(null);
  const [imageFailed, setImageFailed] = useState(false);

  useEffect(() => {
    setThumbnail(null);
    setImageFailed(false);
    if (!wantsImage) {
      return;
    }
    const host =
      typeof window === "undefined"
        ? undefined
        : (window.lunac as
            | {
                readFilePreview?: (
                  filePath: string,
                ) => Promise<{ kind: string; content: string } | null>;
              }
            | undefined);
    const readPreview = host?.readFilePreview;
    if (typeof readPreview !== "function") {
      return;
    }
    let cancelled = false;
    readPreview(path)
      .then((payload) => {
        if (cancelled || !payload || payload.kind !== "image" || !payload.content) {
          if (!cancelled) {
            setImageFailed(true);
          }
          return;
        }
        setThumbnail(
          payload.content.startsWith("data:")
            ? payload.content
            : `data:image/png;base64,${payload.content}`,
        );
      })
      .catch(() => {
        if (!cancelled) {
          setImageFailed(true);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [path, wantsImage]);

  if (thumbnail) {
    return (
      <img
        className="lunac-launcher__detail-thumb"
        data-testid="launcher-detail-thumbnail"
        src={thumbnail}
        alt=""
        draggable={false}
        onError={() => {
          setThumbnail(null);
          setImageFailed(true);
        }}
      />
    );
  }
  if (wantsImage && !imageFailed) {
    return (
      <span className="lunac-launcher__detail-icon-skeleton" aria-hidden="true">
        <ResultIcon result={result} onLoadIcon={onLoadIcon} />
      </span>
    );
  }
  return <ResultIcon result={result} onLoadIcon={onLoadIcon} />;
}

/**
 * Bug 6: the right-hand detail column of detailed search. Large icon, name,
 * type, modified time, full path and the open / reveal / copy buttons, laid out
 * like the v2 two-column surface.
 */
export function ResultDetailPane({
  result,
  onOpen,
  onReveal,
  onCopyPath,
  onLoadIcon,
}: ResultDetailPaneProps) {
  if (!result) {
    return (
      <aside className="lunac-launcher__detail" data-testid="launcher-detail-pane">
        <p className="lunac-launcher__detail-empty">选择左侧条目查看详情</p>
      </aside>
    );
  }
  const target = result.path ?? "";
  return (
    <aside className="lunac-launcher__detail" data-testid="launcher-detail-pane">
      <div
        className="lunac-launcher__detail-icon"
        data-kind={result.kind}
        data-thumbnail={isImageThumbnailPath(target) ? "true" : "false"}
        aria-hidden="true"
      >
        <DetailPaneIcon result={result} onLoadIcon={onLoadIcon} />
      </div>
      <h3 className="lunac-launcher__detail-name" title={target || result.title}>
        {displayTitleWithoutExtension(result)}
      </h3>
      <dl className="lunac-launcher__detail-meta">
        <dt>类型</dt>
        <dd>{KIND_LABEL[result.kind]}</dd>
        <dt>修改时间</dt>
        <dd>{resultModifiedAt(result)}</dd>
        <dt>路径</dt>
        <dd className="lunac-launcher__detail-path" title={target || result.subtitle}>
          {target || result.subtitle || "无本地路径"}
        </dd>
      </dl>
      <div className="lunac-launcher__detail-actions">
        <button type="button" onClick={() => onOpen?.(result)}>
          打开
        </button>
        <button type="button" disabled={!target} onClick={() => onReveal?.(result)}>
          定位
        </button>
        <button
          type="button"
          disabled={!target}
          onClick={() => onCopyPath?.(result)}
        >
          复制
        </button>
      </div>
    </aside>
  );
}

export function ResultList({
  results,
  selectedIndex,
  onSelect,
  onActivate,
  onContextMenu,
  onLoadIcon,
  emptyText = "没有匹配结果",
  detailed = false,
  maxRows,
}: ResultListProps) {
  const listRef = useRef<HTMLDivElement | null>(null);
  // Batch 27：紧凑模式不再写死五行——容器能装几行（至少五行）就渲染几行，
  // 窗口被用户拉高时多出来的结果不再被截断掉。
  const rows = detailed
    ? results
    : results.slice(
        0,
        Math.max(
          MAX_VISIBLE_ROWS,
          Math.floor(maxRows !== undefined && Number.isFinite(maxRows) ? maxRows : 0),
        ),
      );

  // Item 2: keep the keyboard selection inside the detailed split viewport.
  useEffect(() => {
    const node = listRef.current;
    if (!node) {
      return;
    }
    const row = node.children[selectedIndex] as HTMLElement | undefined;
    if (!row) {
      return;
    }
    const top = row.offsetTop;
    const bottom = top + row.offsetHeight;
    if (top < node.scrollTop) {
      node.scrollTop = top;
    } else if (bottom > node.scrollTop + node.clientHeight) {
      node.scrollTop = bottom - node.clientHeight;
    }
  }, [selectedIndex, results.length, detailed, rows.length]);

  if (results.length === 0) {
    return <div className="lunac-launcher__empty">{emptyText}</div>;
  }
  return (
    <div
      ref={listRef}
      className="lunac-launcher__results"
      role="listbox"
      aria-label="搜索结果"
      data-detailed={detailed ? "true" : "false"}
    >
      {rows.map((result, index) => (
        <div
          key={`${result.id}:${index}`}
          role="option"
          aria-selected={index === selectedIndex}
          className="lunac-launcher__row"
          data-kind={result.kind}
          data-selected={index === selectedIndex ? "true" : "false"}
          data-active={index === selectedIndex ? "true" : "false"}
          data-has-path={
            result.path && shouldLoadPathIcon(result) ? "true" : "false"
          }
          style={{ height: RESULT_ROW_HEIGHT }}
          onMouseEnter={() => onSelect(index)}
          onMouseLeave={() => {
            if (index === selectedIndex) {
              onSelect(-1);
            }
          }}
          onClick={() => {
            onSelect(index);
            onActivate?.(result);
          }}
          onContextMenu={(event) => {
            if (!onContextMenu) {
              return;
            }
            event.preventDefault();
            onSelect(index);
            onContextMenu(result, { x: event.clientX, y: event.clientY });
          }}
        >
          <span className="lunac-launcher__badge" data-kind={result.kind} aria-hidden="true">
            <ResultIcon result={result} onLoadIcon={onLoadIcon} />
          </span>
          <span className="lunac-launcher__text">
            <span className="lunac-launcher__title" title={result.title}>
              {displayTitleWithoutExtension(result)}
            </span>
            {result.subtitle ? (
              <span
                className="lunac-launcher__subtitle"
                data-reveal="true"
                title={result.subtitle}
              >
                {result.subtitle}
              </span>
            ) : (
              <span className="lunac-launcher__subtitle" data-reveal="placeholder" hidden />
            )}
          </span>
          {result.kind === "calculator" ? (
            <span className="lunac-launcher__hint">Enter</span>
          ) : null}
        </div>
      ))}
    </div>
  );
}
