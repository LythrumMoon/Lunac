/**
 * Launcher result list (EM-15): 56px rows, keyboard selection, MRU ordering and
 * kind badges. No emoji; icons are short monochrome kind letters.
 */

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
    const haystack = [result.title, result.subtitle ?? "", result.path ?? "", ...(result.keywords ?? [])]
      .join(" ")
      .toLowerCase();
    return haystack.includes(needle);
  });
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
  emptyText?: string;
}

export function ResultList({
  results,
  selectedIndex,
  onSelect,
  onActivate,
  emptyText = "没有匹配结果",
}: ResultListProps) {
  if (results.length === 0) {
    return <div className="lunac-launcher__empty">{emptyText}</div>;
  }
  return (
    <div className="lunac-launcher__results" role="listbox" aria-label="搜索结果">
      {results.map((result, index) => (
        <div
          key={result.id}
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
        >
          <span className="lunac-launcher__badge" data-kind={result.kind} aria-hidden="true">
            {KIND_BADGE[result.kind]}
          </span>
          <span className="lunac-launcher__text">
            <span className="lunac-launcher__title">{result.title}</span>
            {result.subtitle ? (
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
