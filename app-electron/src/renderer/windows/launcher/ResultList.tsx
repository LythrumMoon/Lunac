/**
 * Launcher result list (EM-15): 56px rows, keyboard selection, MRU ordering and
 * kind badges. No emoji; icons are short monochrome kind letters.
 */

import { useEffect, useState } from "react";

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
}

export const RESULT_ROW_HEIGHT = 56;
export const MAX_VISIBLE_ROWS = 5;

const KIND_BADGE: Record<LauncherResultKind, string> = {
  app: "A",
  file: "F",
  clipboard: "C",
  calculator: "=",
  plugin: "P",
  web: "W",
  action: ">",
};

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
 * Empty-query layout: top 4 are strictly the most recently opened items
 * (apps/files/commands the user actually opened), then the fixed AI and web
 * rows. Untouched system settings never enter the top 4; if recency has fewer
 * than 4 entries we fall back to indexed apps only.
 */
export function buildEmptyQueryResults(
  recentIds: readonly string[],
  knownResults: readonly LauncherResult[],
  builtins: readonly LauncherResult[] = [],
): LauncherResult[] {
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
    if (resolved.length >= 4) {
      break;
    }
  }

  if (resolved.length < 4) {
    for (const app of knownResults) {
      if (app.kind !== "app" || seen.has(app.id)) {
        continue;
      }
      resolved.push(app);
      seen.add(app.id);
      if (resolved.length >= 4) {
        break;
      }
    }
  }

  return [...resolved.slice(0, 4), ai, web];
}

export function moveSelection(index: number, delta: number, count: number): number {
  if (count <= 0) {
    return -1;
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
}

interface ResultIconProps {
  result: LauncherResult;
  onLoadIcon?: (path: string) => Promise<string | null>;
}

function ResultIcon({ result, onLoadIcon }: ResultIconProps) {
  const [icon, setIcon] = useState<string | undefined>(result.icon);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    setIcon(result.icon);
    setFailed(false);
  }, [result.icon, result.path]);

  useEffect(() => {
    if (icon || failed || result.kind !== "app" || !result.path || !onLoadIcon) {
      return;
    }
    let cancelled = false;
    onLoadIcon(result.path)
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
        className="lunac-launcher__app-icon"
        src={src}
        alt=""
        width={22}
        height={22}
        draggable={false}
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
      return KIND_BADGE[result.kind];
  }
}

export function ResultList({
  results,
  selectedIndex,
  onSelect,
  onActivate,
  onContextMenu,
  onLoadIcon,
  emptyText = "没有匹配结果",
}: ResultListProps) {
  if (results.length === 0) {
    return <div className="lunac-launcher__empty">{emptyText}</div>;
  }
  return (
    <div className="lunac-launcher__results" role="listbox" aria-label="搜索结果">
      {results.map((result, index) => (
        <div
          key={`${result.id}:${index}`}
          role="option"
          aria-selected={index === selectedIndex}
          className="lunac-launcher__row"
          data-kind={result.kind}
          data-selected={index === selectedIndex ? "true" : "false"}
          style={{ height: RESULT_ROW_HEIGHT }}
          onMouseEnter={() => onSelect(index)}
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
            <span className="lunac-launcher__title">{result.title}</span>
            {result.kind !== "app" && result.subtitle ? (
              <span className="lunac-launcher__subtitle">{result.subtitle}</span>
            ) : null}
          </span>
          {result.kind === "calculator" ? (
            <span className="lunac-launcher__hint">Enter</span>
          ) : null}
        </div>
      ))}
    </div>
  );
}
