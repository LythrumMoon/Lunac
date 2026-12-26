/**
 * Branch Mini-Map: compact causal branch tree indicator showing parent -> forked
 * child conversation branches with 1-click switching.
 *
 * Strictly linear SVG icons, zero Emoji.
 */

export interface BranchNodeItem {
  id: string;
  title: string;
  parentId?: string;
}

export interface BranchMiniMapProps {
  sessions: readonly BranchNodeItem[];
  activeSessionId: string | null;
  onSelectSession?: (id: string) => void;
}

const BRANCH_GRAPH_KEY = "lunac.branchGraph.v1";

export function recordForkRelation(parentId: string, childId: string): void {
  if (!parentId || !childId || parentId === childId) return;
  try {
    const raw = window.localStorage.getItem(BRANCH_GRAPH_KEY);
    const map: Record<string, string> = raw ? JSON.parse(raw) : {};
    map[childId] = parentId;
    window.localStorage.setItem(BRANCH_GRAPH_KEY, JSON.stringify(map));
  } catch {
    // Ignore storage quota errors.
  }
}

export function readForkMap(): Record<string, string> {
  try {
    const raw = window.localStorage.getItem(BRANCH_GRAPH_KEY);
    return raw ? (JSON.parse(raw) as Record<string, string>) : {};
  } catch {
    return {};
  }
}

export function BranchMiniMap({
  sessions,
  activeSessionId,
  onSelectSession,
}: BranchMiniMapProps) {
  const forkMap = readForkMap();
  const parentOf = (item: BranchNodeItem) => item.parentId || forkMap[item.id] || "";

  const active = sessions.find((s) => s.id === activeSessionId);
  if (!active) return null;

  // Walk up to find the root of this branch family.
  let rootId = active.id;
  const visited = new Set<string>([rootId]);
  while (true) {
    const cur = sessions.find((s) => s.id === rootId);
    const pid = cur ? parentOf(cur) : "";
    if (!pid || visited.has(pid) || !sessions.some((s) => s.id === pid)) break;
    visited.add(pid);
    rootId = pid;
  }

  // Collect root + all descendants in this branch family.
  const family: Array<{ item: BranchNodeItem; depth: number }> = [];
  const walk = (id: string, depth: number) => {
    const node = sessions.find((s) => s.id === id);
    if (!node) return;
    family.push({ item: node, depth });
    const children = sessions.filter((s) => parentOf(s) === id && s.id !== id);
    for (const child of children) {
      walk(child.id, depth + 1);
    }
  };
  walk(rootId, 0);

  if (family.length < 2) return null;

  return (
    <div className="lunac-branch-map" data-testid="branch-mini-map" aria-label="会话分支树">
      <div className="lunac-branch-map__head">
        <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <circle cx="6" cy="6" r="2.5" />
          <circle cx="6" cy="18" r="2.5" />
          <circle cx="18" cy="12" r="2.5" />
          <path d="M6 8.5v7" />
          <path d="M8.5 6.5c4 0 4 5.5 7 5.5" />
        </svg>
        <span>分支路线（{family.length}）</span>
      </div>
      <div className="lunac-branch-map__nodes">
        {family.map(({ item, depth }) => {
          const isCurrent = item.id === activeSessionId;
          return (
            <button
              key={item.id}
              type="button"
              className="lunac-branch-map__node"
              data-active={isCurrent ? "true" : "false"}
              style={{ paddingLeft: `${8 + Math.min(depth, 4) * 14}px` }}
              onClick={() => onSelectSession?.(item.id)}
            >
              <span className="lunac-branch-map__dot" aria-hidden="true" />
              <span className="lunac-branch-map__label">{item.title || "未命名分支"}</span>
            </button>
          );
        })}
      </div>
    </div>
  );
}
