/**
 * 桌宠「长期记忆 + 人格自举」可视化树状演进画布（Wave 2 · W2-1）。
 *
 * 一条统一画布同时承载两条演进支线，风格对齐设置页 `MindGraphPane`：
 *
 *   · 根节点 = 当前激活人格名；
 *   · 「长期记忆」分支 → 按分类聚合（`state/pet-memory/<id>.md` 的
 *     `- [分类][YYYY-MM-DD][auto|manual] 内容` 条目，兼容老版纯文本 / 无前缀行）
 *     → 每条记忆；
 *   · 「待审自举建议」分支 → `GET /api/pet/persona/suggestions` 的待审条目。
 *
 * 点记忆节点：详情面板给出「自动提炼 / 手动添加」来源、日期与正文，可就地编辑
 * 或单条删除，改动整段回写 `POST /api/pet/memory`。
 * 点待审建议节点：给出提炼理由 + 可编辑草稿 + 「目标人格」自定义下拉（`<button>`
 * + 弹层列表，绝不用原生 `<select>`），一键「采纳写入提示词」（`.../adopt`，带
 * `targetPersonaId`）或「忽略删除」（`.../delete`）。
 *
 * 零重型图库：连线是纯 SVG cubic bezier，节点是 HTML 卡片，平移用
 * `pointerdown/move/up`（按禁令不写 grab / grabbing），颜色一律走 CSS 变量。
 */

import { useEffect, useMemo, useRef, useState } from "react";
import type {
  PointerEvent as ReactPointerEvent,
  WheelEvent as ReactWheelEvent,
} from "react";

import { petGet, petPost } from "./types";
import type { PetPersonaSuggestion } from "../PetPersonaSuggestions";

/** 待审建议变化广播（画出角标的页签按钮靠它刷新，不另起定时器）。 */
export const PET_SUGGESTIONS_CHANGED_EVENT = "lunac:pet-persona-suggestions-changed";

function notifySuggestionsChanged(): void {
  try {
    window.dispatchEvent(new Event(PET_SUGGESTIONS_CHANGED_EVENT));
  } catch {
    // 非浏览器环境（测试直跑）忽略广播。
  }
}

// ── 长期记忆条目 ─────────────────────────────────────────────────────

/** 一条长期记忆（`state/pet-memory/<id>.md` 里的一个条目）。 */
export interface PetMemoryEntry {
  id: string;
  category: string;
  /** `YYYY-MM-DD`；老版无前缀行为空串。 */
  date: string;
  /** 自动提炼 / 手动添加。 */
  source: "auto" | "manual";
  text: string;
  /**
   * 老版纯文本 / 无前缀行：**没被编辑过**时按原样回写，
   * 保证「树状画布 ↔ Markdown 源码」双向切换无损。
   */
  raw?: string;
}

const FALLBACK_CATEGORY = "未分类";

/**
 * 解析规范行 `- [分类][YYYY-MM-DD][auto|manual] 内容`。
 * 手写扫描而不是正则：避免在正则里出现转义方括号，逐段取更稳。
 */
function parseCanonicalLine(line: string): {
  category: string;
  date: string;
  source: string;
  text: string;
} | null {
  if (!line.startsWith("-")) {
    return null;
  }
  const rest = line.replace(/^-+\s*/, "");
  const fields: string[] = [];
  let cursor = 0;
  for (let index = 0; index < 3; index += 1) {
    while (rest.charAt(cursor) === " ") {
      cursor += 1;
    }
    if (rest.charAt(cursor) !== "[") {
      return null;
    }
    const end = rest.indexOf("]", cursor + 1);
    if (end < 0) {
      return null;
    }
    fields.push(rest.slice(cursor + 1, end));
    cursor = end + 1;
  }
  return {
    category: fields[0] ?? "",
    date: fields[1] ?? "",
    source: fields[2] ?? "",
    text: rest.slice(cursor).trim(),
  };
}

function hashText(text: string): string {
  let hash = 5381;
  for (let index = 0; index < text.length; index += 1) {
    hash = ((hash << 5) + hash + text.charCodeAt(index)) | 0;
  }
  return (hash >>> 0).toString(36);
}

function todayStamp(): string {
  const now = new Date();
  const month = `${now.getMonth() + 1}`.padStart(2, "0");
  const day = `${now.getDate()}`.padStart(2, "0");
  return `${now.getFullYear()}-${month}-${day}`;
}

/** 把 `- [分类][YYYY-MM-DD][auto|manual] 内容` 原文解析成条目（兼容旧格式）。 */
export function parsePetMemory(content: string): PetMemoryEntry[] {
  const entries: PetMemoryEntry[] = [];
  const lines = content.split(/\r?\n/);
  lines.forEach((line, index) => {
    const trimmed = line.trim();
    if (!trimmed) {
      return;
    }
    const canonical = parseCanonicalLine(trimmed);
    if (canonical) {
      entries.push({
        id: `m${index}-${hashText(trimmed)}`,
        category: canonical.category.trim() || FALLBACK_CATEGORY,
        date: canonical.date.trim(),
        source: canonical.source.trim().toLowerCase() === "auto" ? "auto" : "manual",
        text: canonical.text || trimmed,
      });
      return;
    }
    const bullet = /^[-*]\s+(.+)$/.exec(trimmed);
    entries.push({
      id: `l${index}-${hashText(trimmed)}`,
      category: FALLBACK_CATEGORY,
      date: "",
      source: "manual",
      text: bullet ? bullet[1].trim() : trimmed,
      raw: line.trimEnd(),
    });
  });
  return entries;
}

/** 条目 → Markdown 原文（未编辑过的旧行原样保留）。 */
export function serializePetMemory(entries: PetMemoryEntry[]): string {
  return entries
    .map((entry) => {
      if (entry.raw) {
        return entry.raw;
      }
      const text = entry.text.replace(/\s*\n+\s*/g, " ").trim();
      if (!text) {
        return "";
      }
      const category = entry.category.trim() || FALLBACK_CATEGORY;
      const date = entry.date.trim() || todayStamp();
      return `- [${category}][${date}][${entry.source}] ${text}`;
    })
    .filter((line) => line.length > 0)
    .join("\n");
}

// ── 待审自举建议 ─────────────────────────────────────────────────────

function suggestionId(item: PetPersonaSuggestion): string {
  return typeof item.id === "string" ? item.id.trim() : "";
}

/** 一条建议的完整理由（缺省给一句兜底）。 */
function suggestionReason(item: PetPersonaSuggestion): string {
  const reason = typeof item.reason === "string" ? item.reason.trim() : "";
  if (reason) {
    return reason;
  }
  const text = typeof item.suggestion === "string" ? item.suggestion.trim() : "";
  return text || "从最近的对话里学到一条可微调的提示词建议";
}

function suggestionSummary(item: PetPersonaSuggestion): string {
  const reason = suggestionReason(item);
  return reason.length > 40 ? `${reason.slice(0, 40)}…` : reason;
}

/** 接口回包 → 属于该人格的待审建议（缺 personaId 的视为通用）。 */
function pendingSuggestions(payload: unknown, personaId: string): PetPersonaSuggestion[] {
  const envelope = (payload ?? {}) as { suggestions?: unknown };
  const raw: unknown[] = Array.isArray(envelope.suggestions)
    ? envelope.suggestions
    : Array.isArray(payload)
      ? payload
      : [];
  return raw
    .filter((item): item is PetPersonaSuggestion => Boolean(item) && typeof item === "object")
    .filter((item) => {
      const status = typeof item.status === "string" ? item.status.trim().toLowerCase() : "";
      if (status && status !== "pending") {
        return false;
      }
      const owner = typeof item.personaId === "string" ? item.personaId.trim() : "";
      return !owner || !personaId || owner === personaId;
    })
    .filter((item) => suggestionId(item).length > 0);
}

// ── 画布几何 ─────────────────────────────────────────────────────────

const ZOOM_MIN = 0.4;
const ZOOM_MAX = 2.0;
const ZOOM_STEP = 0.15;

const PAD = 24;
const ROOT_W = 148;
const ROOT_H = 62;
const BRANCH_W = 140;
const BRANCH_H = 48;
const CAT_W = 172;
const CAT_H = 46;
const LEAF_W = 228;
const LEAF_H = 72;
const COL_GAP = 56;
const ROW_GAP = 14;
const GROUP_GAP = 22;
const BRANCH_GAP = 30;

const X_ROOT = PAD;
const X_BRANCH = X_ROOT + ROOT_W + COL_GAP;
const X_MID = X_BRANCH + BRANCH_W + COL_GAP;
const X_LEAF = X_MID + CAT_W + COL_GAP;

type EvolutionNodeKind = "root" | "branch" | "category" | "memory" | "suggestion" | "empty";

interface EvolutionNode {
  key: string;
  kind: EvolutionNodeKind;
  x: number;
  y: number;
  w: number;
  h: number;
  label: string;
  hint?: string;
}

interface EvolutionEdge {
  key: string;
  d: string;
  active: boolean;
}

interface EvolutionLayout {
  width: number;
  height: number;
  nodes: EvolutionNode[];
  edges: EvolutionEdge[];
}

interface BranchBlock {
  nodes: EvolutionNode[];
  edges: EvolutionEdge[];
  height: number;
}

/** 三次贝塞尔：父节点右中点 → 子节点左中点。 */
function edgePath(x1: number, y1: number, x2: number, y2: number): string {
  const bend = Math.max(34, (x2 - x1) * 0.48);
  return `M ${x1} ${y1} C ${x1 + bend} ${y1}, ${x2 - bend} ${y2}, ${x2} ${y2}`;
}

function groupByCategory(entries: PetMemoryEntry[]): Array<{
  category: string;
  items: PetMemoryEntry[];
}> {
  const order: string[] = [];
  const buckets = new Map<string, PetMemoryEntry[]>();
  for (const entry of entries) {
    const category = entry.category.trim() || FALLBACK_CATEGORY;
    const bucket = buckets.get(category);
    if (bucket) {
      bucket.push(entry);
    } else {
      buckets.set(category, [entry]);
      order.push(category);
    }
  }
  return order.map((category) => ({ category, items: buckets.get(category) ?? [] }));
}

/** 长期记忆分支：分类节点 + 每类下面的记忆条目（y 从 0 起算）。 */
function layoutMemoryBlock(entries: PetMemoryEntry[], selectedKey: string): BranchBlock {
  if (entries.length === 0) {
    return {
      nodes: [
        {
          key: "empty:memory",
          kind: "empty",
          x: X_MID,
          y: 0,
          w: LEAF_W,
          h: LEAF_H,
          label: "还没有长期记忆",
          hint: "点上方「+ 手动新增记忆」记一条，或让桌宠在对话里自动提炼",
        },
      ],
      edges: [],
      height: LEAF_H,
    };
  }
  const nodes: EvolutionNode[] = [];
  const edges: EvolutionEdge[] = [];
  let cursor = 0;
  for (const group of groupByCategory(entries)) {
    const itemNodes: EvolutionNode[] = [];
    let itemY = cursor;
    for (const entry of group.items) {
      itemNodes.push({
        key: `memory:${entry.id}`,
        kind: "memory",
        x: X_LEAF,
        y: itemY,
        w: LEAF_W,
        h: LEAF_H,
        label: entry.text,
        hint: `${entry.source === "auto" ? "自动提炼" : "手动添加"} · ${entry.date || "未记录日期"}`,
      });
      itemY += LEAF_H + ROW_GAP;
    }
    const itemsHeight = itemY - ROW_GAP - cursor;
    const blockHeight = Math.max(CAT_H, itemsHeight);
    const categoryNode: EvolutionNode = {
      key: `category:${group.category}`,
      kind: "category",
      x: X_MID,
      y: cursor + Math.max(0, (blockHeight - CAT_H) / 2),
      w: CAT_W,
      h: CAT_H,
      label: group.category,
      hint: `${group.items.length} 条`,
    };
    nodes.push(categoryNode, ...itemNodes);
    for (const node of itemNodes) {
      edges.push({
        key: `${categoryNode.key}->${node.key}`,
        d: edgePath(
          categoryNode.x + categoryNode.w,
          categoryNode.y + categoryNode.h / 2,
          node.x,
          node.y + node.h / 2,
        ),
        active: selectedKey === node.key,
      });
    }
    cursor += blockHeight + GROUP_GAP;
  }
  return { nodes, edges, height: cursor - GROUP_GAP };
}

/** 待审自举建议分支：每条建议一个节点（y 从 0 起算）。 */
function layoutSuggestionBlock(items: PetPersonaSuggestion[]): BranchBlock {
  if (items.length === 0) {
    return {
      nodes: [
        {
          key: "empty:suggestion",
          kind: "empty",
          x: X_MID,
          y: 0,
          w: LEAF_W,
          h: LEAF_H,
          label: "暂无待审自举建议",
          hint: "人格在对话里学到可微调的提示词时，会先放到这里等你审",
        },
      ],
      edges: [],
      height: LEAF_H,
    };
  }
  const nodes: EvolutionNode[] = items.map((item, index) => ({
    key: `suggestion:${suggestionId(item)}`,
    kind: "suggestion" as const,
    x: X_MID,
    y: index * (LEAF_H + ROW_GAP),
    w: LEAF_W,
    h: LEAF_H,
    label: suggestionSummary(item),
    hint: "待审自举建议",
  }));
  // 分支 → 建议的连线在 `buildLayout` 里统一生成（需要分支节点的 y）。
  return {
    nodes,
    edges: [],
    height: items.length * (LEAF_H + ROW_GAP) - ROW_GAP,
  };
}

/** 根 → 两条分支 → 分类 / 建议 → 记忆条目 的确定性布局。 */
function buildLayout(
  entries: PetMemoryEntry[],
  suggestions: PetPersonaSuggestion[],
  rootName: string,
  selectedKey: string,
): EvolutionLayout {
  const memoryBlock = layoutMemoryBlock(entries, selectedKey);
  const suggestionBlock = layoutSuggestionBlock(suggestions);

  const memoryTop = PAD;
  const suggestionTop = memoryTop + memoryBlock.height + BRANCH_GAP;
  const height = suggestionTop + suggestionBlock.height + PAD;
  const width = X_LEAF + LEAF_W + PAD;

  const memoryBranchY = memoryTop + Math.max(0, (memoryBlock.height - BRANCH_H) / 2);
  const suggestionBranchY = suggestionTop + Math.max(0, (suggestionBlock.height - BRANCH_H) / 2);
  const rootY = (height - ROOT_H) / 2;

  const nodes: EvolutionNode[] = [
    { key: "root", kind: "root", x: X_ROOT, y: rootY, w: ROOT_W, h: ROOT_H, label: rootName },
    {
      key: "branch:memory",
      kind: "branch",
      x: X_BRANCH,
      y: memoryBranchY,
      w: BRANCH_W,
      h: BRANCH_H,
      label: "长期记忆",
      hint: `${entries.length} 条`,
    },
    {
      key: "branch:suggestion",
      kind: "branch",
      x: X_BRANCH,
      y: suggestionBranchY,
      w: BRANCH_W,
      h: BRANCH_H,
      label: "待审自举建议",
      hint: `${suggestions.length} 条`,
    },
  ];
  const edges: EvolutionEdge[] = [
    {
      key: "root->branch:memory",
      d: edgePath(X_ROOT + ROOT_W, rootY + ROOT_H / 2, X_BRANCH, memoryBranchY + BRANCH_H / 2),
      active: false,
    },
    {
      key: "root->branch:suggestion",
      d: edgePath(
        X_ROOT + ROOT_W,
        rootY + ROOT_H / 2,
        X_BRANCH,
        suggestionBranchY + BRANCH_H / 2,
      ),
      active: false,
    },
  ];

  const stack = (block: BranchBlock, top: number, branchY: number, branchKey: string) => {
    for (const node of block.nodes) {
      nodes.push({ ...node, y: node.y + top });
    }
    for (const edge of block.edges) {
      edges.push({ ...edge, key: `${branchKey}:${edge.key}` });
    }
    for (const node of block.nodes) {
      if (node.kind !== "category" && node.kind !== "suggestion" && node.kind !== "empty") {
        continue;
      }
      edges.push({
        key: `${branchKey}->${node.key}`,
        d: edgePath(
          X_BRANCH + BRANCH_W,
          branchY + BRANCH_H / 2,
          node.x,
          node.y + top + node.h / 2,
        ),
        active: selectedKey === node.key,
      });
    }
  };
  stack(memoryBlock, memoryTop, memoryBranchY, "branch:memory");
  stack(suggestionBlock, suggestionTop, suggestionBranchY, "branch:suggestion");

  return { width, height, nodes, edges };
}

// ── 组件 ─────────────────────────────────────────────────────────────

export interface PetMemoryEvolutionTreeProps {
  /** 当前激活的桌宠人格 id。 */
  personaId: string;
  /** 根节点显示的当前人格名。 */
  personaName?: string;
  /** 当前人格的长期记忆原文（`GET /api/pet/memory?personaId=` 的 `content`）。 */
  memory: string;
  memoryLoading?: boolean;
  memorySaving?: boolean;
  /** 「目标人格」下拉的可选项（桌宠全部人格）。 */
  personas?: ReadonlyArray<{ id: string; name: string }>;
  /** 就地增删改后把整段 Markdown 回灌控制台状态（Markdown 源码模式同步）。 */
  onMemoryChange?: (next: string) => void;
  /** Markdown 源码模式里的「保存记忆 / 清空记忆」沿用控制台既有动作。 */
  onSaveMemory?: () => void;
  onClearMemory?: () => void;
  /** 采纳成功后通知宿主重拉人格列表。 */
  onAdopted?: () => void;
  onNotice?: (text: string, isError?: boolean) => void;
}

function ChevronIcon() {
  return (
    <svg width="10" height="10" viewBox="0 0 12 12" aria-hidden="true" focusable="false">
      <path
        d="M2.5 4.5 L6 8 L9.5 4.5"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.4"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

export function PetMemoryEvolutionTree({
  personaId,
  personaName,
  memory,
  memoryLoading = false,
  memorySaving = false,
  personas = [],
  onMemoryChange,
  onSaveMemory,
  onClearMemory,
  onAdopted,
  onNotice,
}: PetMemoryEvolutionTreeProps) {
  const [view, setView] = useState<"tree" | "source">("tree");
  const [zoom, setZoom] = useState(1);
  const [pan, setPan] = useState({ x: 0, y: 0 });
  const [selectedKey, setSelectedKey] = useState("");
  const [creating, setCreating] = useState(false);
  const [newCategory, setNewCategory] = useState("通用");
  const [newText, setNewText] = useState("");
  const [draftText, setDraftText] = useState("");
  const [draftCategory, setDraftCategory] = useState("");
  const [suggestions, setSuggestions] = useState<PetPersonaSuggestion[]>([]);
  const [suggestionDrafts, setSuggestionDrafts] = useState<Record<string, string>>({});
  const [targetPersonaId, setTargetPersonaId] = useState(personaId);
  const [pickerOpen, setPickerOpen] = useState(false);
  const [busy, setBusy] = useState("");
  const [suggestTick, setSuggestTick] = useState(0);

  const viewportRef = useRef<HTMLDivElement | null>(null);
  const pickerRef = useRef<HTMLDivElement | null>(null);
  const mountedRef = useRef(true);
  /**
   * 新建记忆落盘后要选中的条目正文（条目 id 每次解析都会重算，
   * 所以按正文认领；回流到 `memory` 之后再生效）。
   */
  const pendingSelectRef = useRef("");
  const dragRef = useRef<{
    x: number;
    y: number;
    panX: number;
    panY: number;
    pointerId: number;
  } | null>(null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  // 待审自举建议：挂载 / 换人格 / 采纳后各拉一次。
  useEffect(() => {
    let cancelled = false;
    petGet<{ suggestions?: unknown }>("/api/pet/persona/suggestions")
      .then((payload) => {
        if (cancelled || !mountedRef.current) {
          return;
        }
        const list = pendingSuggestions(payload, personaId);
        setSuggestions(list);
        setSuggestionDrafts((current) => {
          const next: Record<string, string> = {};
          for (const item of list) {
            const id = suggestionId(item);
            if (!id) {
              continue;
            }
            next[id] =
              current[id] ?? (typeof item.suggestion === "string" ? item.suggestion : "");
          }
          return next;
        });
      })
      .catch(() => {
        if (!cancelled && mountedRef.current) {
          setSuggestions([]);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [personaId, suggestTick]);

  const rootName = personaName?.trim() || "当前人格";
  const entries = useMemo(() => parsePetMemory(memory), [memory]);
  const layout = useMemo(
    () => buildLayout(entries, suggestions, rootName, selectedKey),
    [entries, rootName, selectedKey, suggestions],
  );
  const layoutRef = useRef(layout);
  useEffect(() => {
    layoutRef.current = layout;
  }, [layout]);

  const selectedEntry = useMemo(() => {
    if (!selectedKey.startsWith("memory:")) {
      return null;
    }
    const id = selectedKey.slice("memory:".length);
    return entries.find((entry) => entry.id === id) ?? null;
  }, [entries, selectedKey]);

  const selectedSuggestion = useMemo(() => {
    if (!selectedKey.startsWith("suggestion:")) {
      return null;
    }
    const id = selectedKey.slice("suggestion:".length);
    return suggestions.find((item) => suggestionId(item) === id) ?? null;
  }, [selectedKey, suggestions]);

  // 选中项被删除 / 重拉后不存在了：收起详情，避免挂在空壳上。
  useEffect(() => {
    if (!selectedKey) {
      return;
    }
    if (!layout.nodes.some((node) => node.key === selectedKey)) {
      setSelectedKey("");
    }
  }, [layout, selectedKey]);

  // 切换到别的记忆条目时把编辑草稿重新灌一次。
  useEffect(() => {
    if (!selectedEntry) {
      return;
    }
    setDraftText(selectedEntry.text);
    setDraftCategory(selectedEntry.category);
  }, [selectedEntry]);

  // 新建的记忆落盘后（`memory` 回流进来）自动选上它。
  useEffect(() => {
    const pending = pendingSelectRef.current;
    if (!pending) {
      return;
    }
    const hit = entries.find((entry) => entry.text === pending);
    if (!hit) {
      return;
    }
    pendingSelectRef.current = "";
    setSelectedKey(`memory:${hit.id}`);
  }, [entries]);

  // 换人格时目标人格选择器回到当前人格。
  useEffect(() => {
    setTargetPersonaId(personaId);
  }, [personaId]);

  useEffect(() => {
    setPickerOpen(false);
  }, [selectedKey, targetPersonaId]);

  // 「目标人格」自定义下拉：点外面收起。
  useEffect(() => {
    if (!pickerOpen) {
      return undefined;
    }
    const onDocDown = (event: Event) => {
      const node = pickerRef.current;
      if (node && event.target instanceof Node && node.contains(event.target)) {
        return;
      }
      setPickerOpen(false);
    };
    document.addEventListener("pointerdown", onDocDown);
    return () => document.removeEventListener("pointerdown", onDocDown);
  }, [pickerOpen]);

  // ── 画布平移 / 缩放（按禁令不写 grab / grabbing 光标）──
  const onPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) {
      return;
    }
    const target = event.target as HTMLElement | null;
    if (target?.closest?.("[data-pet-evo-node='true']")) {
      return;
    }
    dragRef.current = {
      x: event.clientX,
      y: event.clientY,
      panX: pan.x,
      panY: pan.y,
      pointerId: event.pointerId,
    };
    try {
      event.currentTarget.setPointerCapture?.(event.pointerId);
    } catch {
      // 指针捕获在部分环境不可用；平移仍然靠 move / up 事件工作。
    }
  };

  const onPointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) {
      return;
    }
    setPan({
      x: drag.panX + (event.clientX - drag.x),
      y: drag.panY + (event.clientY - drag.y),
    });
  };

  const onPointerUp = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== event.pointerId) {
      return;
    }
    dragRef.current = null;
    try {
      event.currentTarget.releasePointerCapture?.(event.pointerId);
    } catch {
      // 同上。
    }
  };

  const zoomAroundPoint = (nextZoom: number, anchorX: number, anchorY: number) => {
    const clamped = Math.min(ZOOM_MAX, Math.max(ZOOM_MIN, Math.round(nextZoom * 100) / 100));
    if (clamped === zoom) {
      return;
    }
    const scale = clamped / zoom;
    setZoom(clamped);
    setPan((current) => ({
      x: anchorX - (anchorX - current.x) * scale,
      y: anchorY - (anchorY - current.y) * scale,
    }));
  };

  /** 以视口中心为锚点缩放（工具条 `-` / `100%` / `+` 用）。 */
  const zoomFromCenter = (nextZoom: number) => {
    const rect = viewportRef.current?.getBoundingClientRect();
    zoomAroundPoint(nextZoom, (rect?.width ?? 0) / 2, (rect?.height ?? 0) / 2);
  };

  // 滚轮缩放：以鼠标光标为锚点，光标指向的画布逻辑点保持不动。
  const onWheel = (event: ReactWheelEvent<HTMLDivElement>) => {
    event.preventDefault();
    event.stopPropagation();
    const direction = event.deltaY < 0 ? 1 : -1;
    const rect = event.currentTarget.getBoundingClientRect();
    zoomAroundPoint(zoom + direction * ZOOM_STEP, event.clientX - rect.left, event.clientY - rect.top);
  };

  /** 一键居中：自适应缩放（上限 100%），整棵树完整摆到视口正中。 */
  const centerView = () => {
    const box = layoutRef.current;
    const width = viewportRef.current?.clientWidth ?? 0;
    const height = viewportRef.current?.clientHeight ?? 0;
    const fitZoom =
      width > 48 && box.width > width - 24
        ? Math.max(ZOOM_MIN, Math.min(1, (width - 24) / Math.max(1, box.width)))
        : 1;
    setZoom(fitZoom);
    setPan({
      x: Math.max(12, (width - box.width * fitZoom) / 2),
      y: Math.max(18, (height - box.height * fitZoom) / 2),
    });
  };

  // 换人格 / 记忆加载完成时自动居中一次，避免画布停在左上角或右侧裁切。
  useEffect(() => {
    const box = layoutRef.current;
    const width = viewportRef.current?.clientWidth ?? 0;
    const height = viewportRef.current?.clientHeight ?? 0;
    const fitZoom =
      width > 48 && box.width > width - 24
        ? Math.max(ZOOM_MIN, Math.min(1, (width - 24) / Math.max(1, box.width)))
        : 1;
    setZoom(fitZoom);
    setPan({
      x: Math.max(12, (width - box.width * fitZoom) / 2),
      y: Math.max(18, (height - box.height * fitZoom) / 2),
    });
  }, [personaId, memoryLoading]);

  // ── 长期记忆写入（整段回写 `POST /api/pet/memory`）──
  const commitMemory = (next: PetMemoryEntry[], okMessage: string) => {
    if (!personaId) {
      onNotice?.("请先选择一个桌宠人格", true);
      return;
    }
    const content = serializePetMemory(next);
    setBusy("memory");
    petPost<{ ok?: boolean; error?: string }>("/api/pet/memory", { personaId, content })
      .then((payload) => {
        if (!mountedRef.current) {
          return;
        }
        if (payload?.ok === false) {
          onNotice?.(payload.error || "保存长期记忆失败", true);
          return;
        }
        onMemoryChange?.(content);
        onNotice?.(okMessage);
      })
      .catch((error: unknown) => {
        if (mountedRef.current) {
          onNotice?.(error instanceof Error ? error.message : "保存长期记忆失败", true);
        }
      })
      .finally(() => {
        if (mountedRef.current) {
          setBusy("");
        }
      });
  };

  const addMemory = () => {
    const text = newText.trim();
    if (!text) {
      onNotice?.("记忆内容为空，无法保存", true);
      return;
    }
    const category = newCategory.trim() || FALLBACK_CATEGORY;
    const entry: PetMemoryEntry = {
      id: `n${Date.now().toString(36)}-${hashText(text)}`,
      category,
      date: todayStamp(),
      source: "manual",
      text,
    };
    commitMemory([...entries, entry], "已新增一条长期记忆");
    setNewText("");
    setCreating(false);
    pendingSelectRef.current = text;
  };

  const saveMemoryEdit = () => {
    if (!selectedEntry) {
      return;
    }
    const text = draftText.trim();
    if (!text) {
      onNotice?.("记忆内容为空，无法保存", true);
      return;
    }
    const next = entries.map((entry) =>
      entry.id === selectedEntry.id
        ? {
            ...entry,
            text,
            category: draftCategory.trim() || FALLBACK_CATEGORY,
            // 改过的旧版行升级成规范条目（raw 丢掉，按新字段回写）。
            raw: undefined,
          }
        : entry,
    );
    commitMemory(next, "已更新这条长期记忆");
  };

  const deleteMemoryEntry = () => {
    if (!selectedEntry) {
      return;
    }
    commitMemory(
      entries.filter((entry) => entry.id !== selectedEntry.id),
      "已删除这条长期记忆",
    );
    setSelectedKey("");
  };

  // ── 待审自举建议：采纳 / 忽略 ──
  const adoptSuggestion = () => {
    const item = selectedSuggestion;
    const id = item ? suggestionId(item) : "";
    if (!id) {
      return;
    }
    const text = (suggestionDrafts[id] ?? "").trim();
    if (!text) {
      onNotice?.("建议文本为空，无法采纳", true);
      return;
    }
    setBusy(`adopt:${id}`);
    petPost<{ ok?: boolean; error?: string }>("/api/pet/persona/suggestions/adopt", {
      id,
      text,
      // 自举建议区块（`PetPersonaSuggestions`）发的是 `editedText`：两个字段一起带，
      // 后端认哪个都能把用户微调后的草稿写进提示词。
      editedText: text,
      targetPersonaId: targetPersonaId || personaId,
    })
      .then((payload) => {
        if (!mountedRef.current) {
          return;
        }
        if (payload?.ok === false) {
          onNotice?.(payload.error || "采纳提示词建议失败", true);
          return;
        }
        onNotice?.("已采纳写入提示词");
        onAdopted?.();
        notifySuggestionsChanged();
        setSelectedKey("");
        setSuggestTick((value) => value + 1);
      })
      .catch((error: unknown) => {
        if (mountedRef.current) {
          onNotice?.(error instanceof Error ? error.message : "采纳提示词建议失败", true);
        }
      })
      .finally(() => {
        if (mountedRef.current) {
          setBusy("");
        }
      });
  };

  const removeSuggestion = () => {
    const item = selectedSuggestion;
    const id = item ? suggestionId(item) : "";
    if (!id) {
      return;
    }
    setBusy(`delete:${id}`);
    petPost<{ ok?: boolean; error?: string }>("/api/pet/persona/suggestions/delete", { id })
      .then((payload) => {
        if (!mountedRef.current) {
          return;
        }
        if (payload?.ok === false) {
          onNotice?.(payload.error || "删除提示词建议失败", true);
          return;
        }
        setSuggestions((current) => current.filter((entry) => suggestionId(entry) !== id));
        setSuggestionDrafts((current) => {
          const next = { ...current };
          delete next[id];
          return next;
        });
        setSelectedKey("");
        notifySuggestionsChanged();
        onNotice?.("已忽略并删除这条建议");
      })
      .catch((error: unknown) => {
        if (mountedRef.current) {
          onNotice?.(error instanceof Error ? error.message : "删除提示词建议失败", true);
        }
      })
      .finally(() => {
        if (mountedRef.current) {
          setBusy("");
        }
      });
  };

  // ── 「目标人格」自定义下拉（`<button>` + 弹层列表，禁用原生 `<select>`）──
  const targetOptions = useMemo(() => {
    const list = personas
      .map((persona) => ({
        id: persona.id,
        name: (persona.name ?? "").trim() || persona.id,
      }))
      .filter((option) => option.id.length > 0);
    if (personaId && !list.some((option) => option.id === personaId)) {
      list.unshift({ id: personaId, name: rootName });
    }
    return list;
  }, [personaId, personas, rootName]);

  const targetLabel =
    targetOptions.find((option) => option.id === targetPersonaId)?.name ?? rootName;

  const renderNode = (node: EvolutionNode) => {
    const style = { left: node.x, top: node.y, width: node.w, height: node.h };
    if (node.kind === "memory" || node.kind === "suggestion") {
      return (
        <button
          key={node.key}
          type="button"
          className="lunac-pet-evo__node"
          data-kind={node.kind}
          data-pet-evo-node="true"
          data-active={selectedKey === node.key ? "true" : "false"}
          data-testid={`pet-evo-node-${node.key}`}
          style={style}
          title={node.label}
          onClick={() => {
            setCreating(false);
            setPickerOpen(false);
            setSelectedKey(node.key);
          }}
        >
          <span className="lunac-pet-evo__node-label">{node.label}</span>
          {node.hint ? <span className="lunac-pet-evo__node-hint">{node.hint}</span> : null}
        </button>
      );
    }
    return (
      <div
        key={node.key}
        className="lunac-pet-evo__node"
        data-kind={node.kind}
        style={style}
        title={node.hint ? `${node.label} · ${node.hint}` : node.label}
      >
        {node.kind === "root" ? (
          <span className="lunac-pet-evo__node-caption">当前人格</span>
        ) : null}
        <span className="lunac-pet-evo__node-label">{node.label}</span>
        {node.hint ? <span className="lunac-pet-evo__node-hint">{node.hint}</span> : null}
      </div>
    );
  };

  const memoryBusy = busy === "memory";

  return (
    <div className="lunac-pet-evo" data-testid="pet-evolution-tree">
      <div className="lunac-pet-evo__bar">
        <span className="lunac-pet-evo__title">记忆与人格演进树</span>
        <span className="lunac-pet-evo__count">
          记忆 {entries.length} 条 · 待审 {suggestions.length} 条
        </span>
        <div className="lunac-pet-evo__modes" role="group" aria-label="记忆视图切换">
          <button
            type="button"
            className="lunac-pet-evo__mode"
            data-active={view === "tree" ? "true" : "false"}
            aria-pressed={view === "tree"}
            onClick={() => setView("tree")}
          >
            树状画布
          </button>
          <button
            type="button"
            className="lunac-pet-evo__mode"
            data-active={view === "source" ? "true" : "false"}
            aria-pressed={view === "source"}
            onClick={() => setView("source")}
          >
            Markdown 源码
          </button>
        </div>
      </div>

      {view === "source" ? (
        <div className="lunac-pet-evo__source" data-testid="pet-evo-source">
          <div className="lunac-pet-note">
            按 `- [分类][YYYY-MM-DD][auto|manual] 内容` 一行一条书写；老版纯文本行
            在树状画布里按「未分类」显示，未改动前原样保留。
          </div>
          <textarea
            className="lunac-pet-persona-modal__textarea"
            aria-label="桌宠长期记忆 Markdown 源码"
            rows={12}
            value={memory}
            disabled={memoryLoading || !personaId}
            placeholder={
              memoryLoading ? "正在读取长期记忆…" : "写下要长期记住的事…"
            }
            onChange={(event) => onMemoryChange?.(event.target.value)}
          />
          <div className="lunac-pet-toolbar">
            <button
              type="button"
              className="lunac-pet-btn lunac-pet-btn--primary"
              disabled={!personaId || memoryLoading || memorySaving}
              onClick={() => onSaveMemory?.()}
            >
              {memorySaving ? "保存中…" : "保存记忆"}
            </button>
            <button
              type="button"
              className="lunac-pet-btn lunac-pet-btn--danger"
              disabled={!personaId || memoryLoading || memorySaving}
              onClick={() => onClearMemory?.()}
            >
              清空记忆
            </button>
            {memoryLoading ? <span className="lunac-pet-note">加载中…</span> : null}
          </div>
        </div>
      ) : (
        <>
          <div className="lunac-pet-evo__tools">
            <button
              type="button"
              className="lunac-pet-btn lunac-pet-btn--primary"
              disabled={!personaId || memoryLoading}
              onClick={() => {
                setSelectedKey("");
                setCreating(true);
              }}
            >
              + 手动新增记忆
            </button>
            <div className="lunac-pet-evo__zoom" role="group" aria-label="演进树画布缩放">
              <button
                type="button"
                className="lunac-pet-evo__zoom-btn"
                aria-label="缩小画布"
                onClick={() => zoomFromCenter(zoom - ZOOM_STEP)}
              >
                -
              </button>
              <button
                type="button"
                className="lunac-pet-evo__zoom-btn lunac-pet-evo__zoom-value"
                aria-label="缩放重置为 100%"
                onClick={() => zoomFromCenter(1)}
              >
                {Math.round(zoom * 100)}%
              </button>
              <button
                type="button"
                className="lunac-pet-evo__zoom-btn"
                aria-label="放大画布"
                onClick={() => zoomFromCenter(zoom + ZOOM_STEP)}
              >
                +
              </button>
            </div>
            <button type="button" className="lunac-pet-btn" onClick={centerView}>
              一键居中
            </button>
          </div>

          <div
            className="lunac-pet-evo__viewport"
            ref={viewportRef}
            data-testid="pet-evo-viewport"
            onPointerDown={onPointerDown}
            onPointerMove={onPointerMove}
            onPointerUp={onPointerUp}
            onPointerCancel={onPointerUp}
            onWheel={onWheel}
          >
            <div
              className="lunac-pet-evo__canvas"
              style={{
                width: layout.width,
                height: layout.height,
                transform: `translate(${pan.x}px, ${pan.y}px) scale(${zoom})`,
              }}
            >
              <svg
                className="lunac-pet-evo__edges"
                width={layout.width}
                height={layout.height}
                aria-hidden="true"
                focusable="false"
              >
                {layout.edges.map((edge) => (
                  <path
                    key={edge.key}
                    className="lunac-pet-evo__edge"
                    data-active={edge.active ? "true" : "false"}
                    d={edge.d}
                  />
                ))}
              </svg>
              {layout.nodes.map(renderNode)}
            </div>
          </div>

          {creating ? (
            <div className="lunac-pet-evo__detail" data-testid="pet-evo-new-memory">
              <div className="lunac-pet-evo__detail-head">
                <span className="lunac-pet-evo__tag" data-tone="memory">
                  手动新增记忆
                </span>
              </div>
              <label className="lunac-pet-evo__field">
                <span className="lunac-pet-evo__field-label">分类</span>
                <input
                  className="lunac-pet-evo__input"
                  aria-label="新记忆分类"
                  value={newCategory}
                  placeholder="通用"
                  onChange={(event) => setNewCategory(event.target.value)}
                />
              </label>
              <textarea
                className="lunac-pet-evo__textarea"
                aria-label="新记忆内容"
                rows={3}
                value={newText}
                placeholder="写下要长期记住的事…"
                onChange={(event) => setNewText(event.target.value)}
              />
              <div className="lunac-pet-toolbar">
                <button
                  type="button"
                  className="lunac-pet-btn lunac-pet-btn--primary"
                  disabled={!personaId || memoryBusy}
                  onClick={addMemory}
                >
                  保存这条记忆
                </button>
                <button
                  type="button"
                  className="lunac-pet-btn"
                  onClick={() => {
                    setCreating(false);
                    setNewText("");
                  }}
                >
                  取消
                </button>
              </div>
            </div>
          ) : selectedEntry ? (
            <div className="lunac-pet-evo__detail" data-testid="pet-evo-memory-detail">
              <div className="lunac-pet-evo__detail-head">
                <span className="lunac-pet-evo__tag" data-tone="memory">
                  长期记忆
                </span>
                <span
                  className="lunac-pet-evo__tag"
                  data-tone={selectedEntry.source === "auto" ? "auto" : "manual"}
                >
                  {selectedEntry.source === "auto" ? "自动提炼" : "手动添加"}
                </span>
                <span className="lunac-pet-evo__meta">
                  {selectedEntry.date || "未记录日期"}
                </span>
              </div>
              <label className="lunac-pet-evo__field">
                <span className="lunac-pet-evo__field-label">分类</span>
                <input
                  className="lunac-pet-evo__input"
                  aria-label="记忆分类"
                  value={draftCategory}
                  placeholder={FALLBACK_CATEGORY}
                  onChange={(event) => setDraftCategory(event.target.value)}
                />
              </label>
              <textarea
                className="lunac-pet-evo__textarea"
                aria-label="记忆内容"
                rows={4}
                value={draftText}
                onChange={(event) => setDraftText(event.target.value)}
              />
              <div className="lunac-pet-toolbar">
                <button
                  type="button"
                  className="lunac-pet-btn lunac-pet-btn--primary"
                  disabled={memoryBusy || !personaId}
                  onClick={saveMemoryEdit}
                >
                  {memoryBusy ? "保存中…" : "保存修改"}
                </button>
                <button
                  type="button"
                  className="lunac-pet-btn lunac-pet-btn--danger"
                  disabled={memoryBusy || !personaId}
                  onClick={deleteMemoryEntry}
                >
                  删除这条
                </button>
              </div>
            </div>
          ) : selectedSuggestion ? (
            <div className="lunac-pet-evo__detail" data-testid="pet-evo-suggestion-detail">
              <div className="lunac-pet-evo__detail-head">
                <span className="lunac-pet-evo__tag" data-tone="suggestion">
                  待审自举建议
                </span>
                <span className="lunac-pet-evo__meta">来自人格自举</span>
              </div>
              <div className="lunac-pet-evo__reason">{suggestionReason(selectedSuggestion)}</div>
              <textarea
                className="lunac-pet-evo__textarea"
                aria-label="提示词自举建议草稿"
                rows={4}
                value={suggestionDrafts[suggestionId(selectedSuggestion)] ?? ""}
                onChange={(event) => {
                  const id = suggestionId(selectedSuggestion);
                  const value = event.target.value;
                  setSuggestionDrafts((current) => ({ ...current, [id]: value }));
                }}
              />
              <div className="lunac-pet-evo__field" ref={pickerRef}>
                <span className="lunac-pet-evo__field-label">目标人格</span>
                <button
                  type="button"
                  className="lunac-pet-evo__picker-trigger"
                  aria-haspopup="listbox"
                  aria-expanded={pickerOpen}
                  aria-label="选择目标人格"
                  onClick={() => setPickerOpen((open) => !open)}
                >
                  <span className="lunac-pet-evo__picker-value">{targetLabel}</span>
                  <ChevronIcon />
                </button>
                {pickerOpen ? (
                  <div className="lunac-pet-evo__picker" role="listbox" aria-label="目标人格列表">
                    {targetOptions.map((option) => (
                      <button
                        key={option.id}
                        type="button"
                        role="option"
                        className="lunac-pet-evo__picker-item"
                        data-active={option.id === targetPersonaId ? "true" : "false"}
                        aria-selected={option.id === targetPersonaId}
                        onClick={() => {
                          setTargetPersonaId(option.id);
                          setPickerOpen(false);
                        }}
                      >
                        {option.name}
                      </button>
                    ))}
                  </div>
                ) : null}
              </div>
              <div className="lunac-pet-toolbar">
                <button
                  type="button"
                  className="lunac-pet-btn lunac-pet-btn--primary"
                  disabled={busy === `adopt:${suggestionId(selectedSuggestion)}`}
                  onClick={adoptSuggestion}
                >
                  采纳写入提示词
                </button>
                <button
                  type="button"
                  className="lunac-pet-btn lunac-pet-btn--danger"
                  disabled={busy === `delete:${suggestionId(selectedSuggestion)}`}
                  onClick={removeSuggestion}
                >
                  忽略删除
                </button>
              </div>
            </div>
          ) : (
            <div className="lunac-pet-evo__hint">
              点画布上的记忆节点查看并编辑这条记忆；点待审建议节点可以微调草稿、选目标人格后采纳。
            </div>
          )}
        </>
      )}
    </div>
  );
}

/**
 * 「人格与对话」页签上的待审建议数字角标（0 条时不渲染）。
 * 与树画布共用同一个广播事件，采纳 / 忽略后立刻刷新，不另起计时器。
 */
export function PetPersonaTabBadge({ personaId = "" }: { personaId?: string }) {
  const [count, setCount] = useState(0);

  useEffect(() => {
    let cancelled = false;
    const load = () => {
      petGet<{ suggestions?: unknown }>("/api/pet/persona/suggestions")
        .then((payload) => {
          if (!cancelled) {
            setCount(pendingSuggestions(payload, personaId).length);
          }
        })
        .catch(() => {
          if (!cancelled) {
            setCount(0);
          }
        });
    };
    load();
    window.addEventListener(PET_SUGGESTIONS_CHANGED_EVENT, load);
    return () => {
      cancelled = true;
      window.removeEventListener(PET_SUGGESTIONS_CHANGED_EVENT, load);
    };
  }, [personaId]);

  if (count <= 0) {
    return null;
  }
  return (
    <span
      className="lunac-pet-tabs__badge"
      data-testid="pet-persona-tab-badge"
      aria-label={`待审自举建议 ${count} 条`}
    >
      {count}
    </span>
  );
}
