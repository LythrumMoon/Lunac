/**
 * 自我演进路线图（Batch 11）。
 *
 * 原来这个页面是一堵墙：向量参数、提案 Markdown 表格、`mind://` 长文本、两个
 * 实验开关挤在一列里。现在收敛成一张**可拖拽的三态路线图**：
 *
 *   · 左侧分类节点（代码类 / 图像类 / 工具与对话类）向右分叉到每条建议；
 *   · 建议节点三态：待审（中性灰）/ 已采纳（绿边绿线）/ 不采纳·警示（红边红线）；
 *   · 点节点弹出右侧详情面板：精简对比卡（以前的做法 vs 以后的思考方向）+ 一句话
 *     就地编辑 + 底栏「删除 / 不采纳·警示 / 采纳」；
 *   · 向量参数与自学习行为策略收进折叠的「诊断」层，不再抢主界面。
 *
 * 零重型图库：连线是纯 SVG 贝塞尔，节点是 HTML 卡片，平移用 `pointerdown/move/up`
 * + `translate`（按禁令 19 不写 `cursor: grab`）。颜色一律走 CSS 变量。
 */

import { useEffect, useMemo, useRef, useState } from "react";
import type {
  PointerEvent as ReactPointerEvent,
  WheelEvent as ReactWheelEvent,
} from "react";

export interface MindProposal {
  id: string;
  title: string;
  kind?: string;
  scope?: string;
  summary?: string;
  body?: string;
  status?: string;
  surprise?: number;
  novelty?: number;
  targetPath?: string;
  beforeText?: string;
  afterText?: string;
  rationale?: string;
  sourceExcerpt?: string;
  /** 来源会话 id（有则详情面板顶条可跳回原会话）。 */
  sessionId?: string;
}

export interface MindStats {
  nodes?: number;
  edges?: number;
  proposals?: number;
  pendingProposals?: number;
}

export interface MindEmbedding {
  total_nodes?: number;
  embedded_nodes?: number;
  model?: string;
  dim?: number;
  backend?: string;
  nodes?: number;
  edges?: number;
  coverage?: number;
}

export interface MindGraphPaneProps {
  proposals?: MindProposal[];
  stats?: MindStats;
  embedding?: MindEmbedding;
  /** 自学习行为策略（`GET /api/mind/policies`）：状态徽章 + 人类主权审批。 */
  policies?: LearnedPolicy[];
  proposalStatus?: string;
  selfBootstrapEnabled?: boolean;
  autoPopupEnabled?: boolean;
  onProposalStatusChange?: (status: string) => void;
  onApprove?: (id: string, editedText?: string) => void;
  onReject?: (id: string) => void;
  /** 清掉纯垃圾建议；缺省时回落到 `onReject`。 */
  onDelete?: (id: string) => void;
  /** 跳到这条建议的来源会话（回调由宿主注入，未接入时按钮不出现）。 */
  onOpenSourceSession?: (proposal: MindProposal) => void;
  onReindex?: () => void | Promise<void>;
  /** 一键从近期会话提炼待审建议；resolve 出的计数用于结果提示。 */
  onDistill?: () => Promise<MindDistillResult>;
  /** 从遥测反思：提炼自学习行为策略；resolve 出最新策略列表。 */
  onReflectPolicies?: () => Promise<LearnedPolicy[]>;
  /** 人类主权批准 / 回滚单条行为策略。 */
  onReviewPolicy?: (id: string, action: "approve" | "rollback") => void | Promise<void>;
  onRefresh?: () => void;
  onToggleSelfBootstrap?: (enabled: boolean) => void;
  onToggleAutoPopup?: (enabled: boolean) => void;
}

/** 一条自学习行为策略（后端 `LearnedPolicy` 的线上面）。 */
export interface LearnedPolicy {
  id: string;
  /** `global` | `workspace`。 */
  scope?: string;
  workspace?: string;
  trigger?: string;
  rule?: string;
  /** `shadow` | `active` | `rolled_back`。 */
  state?: string;
  evidenceCount?: number;
  positiveTrials?: number;
  negativeTrials?: number;
}

/** `POST /api/mind/distill` 的返回形状（缺字段时按 0 当）。 */
export interface MindDistillResult {
  sessionsScanned?: number;
  proposalsCreated?: number;
  pendingTotal?: number;
}

/** 策略状态徽章文案（机器键 → 极简中文，纯文字无符号）。 */
export function policyStateLabel(state: string | undefined): string {
  if (state === "active") {
    return "生效中";
  }
  if (state === "rolled_back") {
    return "已回滚";
  }
  return "候选";
}

/** 策略作用域文案：Global 写「全局」，工作区只露指纹前 6 位（不暴露绝对路径）。 */
export function policyScopeLabel(policy: LearnedPolicy): string {
  if (policy.scope === "global") {
    return "全局";
  }
  const hash = (policy.workspace ?? "").trim();
  return hash ? `工作区 ${hash.slice(0, 6)}` : "工作区";
}

/** 建议的三态：待审 / 已采纳（正向规则）/ 不采纳·警示（反向约束）。 */
export type RoadmapStatus = "pending" | "adopted" | "warning";

/** 机器状态值 → 三态。`approved` / `active` 都算已采纳。 */
export function proposalRoadmapStatus(status: string | undefined): RoadmapStatus {
  const value = (status ?? "").toLowerCase();
  if (value === "approved" || value === "active" || value === "accepted") {
    return "adopted";
  }
  if (value === "rejected" || value === "rolled_back" || value === "warning") {
    return "warning";
  }
  return "pending";
}

type CategoryId = "code" | "image" | "tool" | "chat";

const CATEGORIES: ReadonlyArray<{ id: CategoryId; label: string }> = [
  { id: "code", label: "编码与改动" },
  { id: "image", label: "视觉与图像" },
  { id: "tool", label: "工具与操作" },
  { id: "chat", label: "沟通与偏好" },
];

const FILTERS: ReadonlyArray<{ id: string; label: string }> = [
  { id: "all", label: "全部" },
  { id: "pending", label: "待审" },
  { id: "approved", label: "生效" },
];

/** 画布几何（逻辑 px，缩放 / 平移只作用在 `transform` 上）：
 *  中心演进中枢 (CORE) → 多方向主题主干泳道 (CAT) → 正向演进上枝 (实线) + 警示约束下枝 (虚线)。
 */
const CORE_X = 24;
const CORE_W = 144;
const CORE_H = 56;
const CAT_X = 224;
const CAT_W = 148;
const CAT_H = 44;
const NODE_X = 424;
const NODE_W = 228;
const NODE_H = 44;
const NODE_COL_GAP = 32;
const TRACK_GAP = 14;
const CAT_GAP = 30;
const ZOOM_MIN = 0.4;
const ZOOM_MAX = 2.0;
const ZOOM_STEP = 0.15;
/** 拖拽调高把手允许的画布高度区间（px）。 */
const CANVAS_MIN_HEIGHT = 280;
const CANVAS_MAX_HEIGHT = 2400;
/** 默认（未手动拖拽）时的画布最小高度：尽量铺满视口。 */
const CANVAS_AUTO_MIN_HEIGHT = "max(420px, calc(100vh - 200px))";

/** 建议归类：类型 / 目标路径里带明显特征就归到对应类，其余落到工具与对话类。 */
export function proposalCategory(proposal: MindProposal): CategoryId {
  const kind = (proposal.kind ?? "").toLowerCase();
  const path = (proposal.targetPath ?? "").toLowerCase();
  if (
    kind.includes("image") ||
    kind.includes("vision") ||
    kind.includes("ocr") ||
    /\.(png|jpe?g|webp|bmp|gif|svg|psd)$/.test(path)
  ) {
    return "image";
  }
  if (
    kind.includes("code") ||
    kind.includes("script") ||
    kind.includes("patch") ||
    kind.includes("refactor") ||
    /\.(ts|tsx|js|jsx|mjs|cjs|rs|py|css|json|html|ps1|psm1)$/.test(path)
  ) {
    return "code";
  }
  if (
    kind.includes("tool") ||
    kind.includes("command") ||
    kind.includes("shell") ||
    kind.includes("mcp") ||
    kind.includes("browser") ||
    kind.includes("workflow")
  ) {
    return "tool";
  }
  return "chat";
}

interface PlacedCategory {
  id: CategoryId;
  label: string;
  x: number;
  y: number;
}

interface PlacedNode {
  proposal: MindProposal;
  categoryId: CategoryId;
  x: number;
  y: number;
  track: "forward" | "warning";
  prevNodeId?: string;
}

interface RoadmapLayout {
  core: { x: number; y: number; w: number; h: number };
  categories: PlacedCategory[];
  nodes: PlacedNode[];
  width: number;
  height: number;
}

/** BE-4：把冗长多行原文压成一句话（去表格/代码/项目符号），全文留给「查看原文」。 */
export function compactProposalSentence(raw: string | undefined, max = 90): string {
  const source = (raw ?? "").replace(/```[\s\S]*?```/g, " ").trim();
  if (!source) {
    return "";
  }
  const line = source
    .split(/\r?\n/)
    .map((item) => item.trim())
    .find((item) => item.length > 0 && !item.startsWith("|") && !/^[-*_]{3,}$/.test(item));
  const cleaned = (line ?? source.split(/\r?\n/)[0] ?? "")
    .replace(/^[-*+]\s+/, "")
    .replace(/`([^`]*)`/g, "$1")
    .replace(/\*\*([^*]*)\*\*/g, "$1")
    .replace(/\s+/g, " ")
    .trim();
  if (cleaned.length <= max) {
    return cleaned;
  }
  return `${cleaned.slice(0, max - 1).trimEnd()}…`;
}

/**
 * 多方向主干 + 正/反双轨演进布局：
 * 左侧 Core 中枢发散出各真实语义方向主干，每条方向内部上枝排「正向演进链（采纳/待审）」、
 * 下枝分流「警示红线（不采纳·警示）」，横向演进互不遮挡，告别单列死板堆叠。
 */
export function layoutRoadmap(proposals: ReadonlyArray<MindProposal>): RoadmapLayout {
  const grouped = new Map<CategoryId, MindProposal[]>();
  for (const category of CATEGORIES) {
    grouped.set(category.id, []);
  }
  for (const proposal of proposals) {
    grouped.get(proposalCategory(proposal))?.push(proposal);
  }
  const categories: PlacedCategory[] = [];
  const nodes: PlacedNode[] = [];
  let cursorY = 24;
  let maxX = NODE_X + NODE_W + 48;

  for (const category of CATEGORIES) {
    const list = grouped.get(category.id) ?? [];
    if (list.length === 0) {
      continue;
    }
    const forward = list.filter((p) => {
      const s = (p.status ?? "").toLowerCase();
      return s !== "rejected" && s !== "dismissed" && s !== "warning";
    });
    const warnings = list.filter((p) => {
      const s = (p.status ?? "").toLowerCase();
      return s === "rejected" || s === "dismissed" || s === "warning";
    });

    const startY = cursorY;
    const hasForward = forward.length > 0;
    const hasWarnings = warnings.length > 0;
    const warningY = hasForward ? startY + NODE_H + TRACK_GAP : startY;
    const blockHeight = hasForward && hasWarnings ? NODE_H * 2 + TRACK_GAP : Math.max(CAT_H, NODE_H);

    forward.forEach((proposal, idx) => {
      const x = NODE_X + idx * (NODE_W + NODE_COL_GAP);
      maxX = Math.max(maxX, x + NODE_W + 48);
      nodes.push({
        proposal,
        categoryId: category.id,
        x,
        y: startY,
        track: "forward",
        prevNodeId: idx > 0 ? forward[idx - 1].id : undefined,
      });
    });

    warnings.forEach((proposal, idx) => {
      const x = NODE_X + idx * (NODE_W + NODE_COL_GAP);
      maxX = Math.max(maxX, x + NODE_W + 48);
      nodes.push({
        proposal,
        categoryId: category.id,
        x,
        y: warningY,
        track: "warning",
        prevNodeId: idx > 0 ? warnings[idx - 1].id : undefined,
      });
    });

    categories.push({
      id: category.id,
      label: category.label,
      x: CAT_X,
      y: Math.round(startY + blockHeight / 2 - CAT_H / 2),
    });
    cursorY = startY + blockHeight + CAT_GAP;
  }

  const totalHeight = Math.max(cursorY + 20, 260);
  const coreY =
    categories.length > 0
      ? Math.round(
          (categories[0].y + categories[categories.length - 1].y + CAT_H) / 2 - CORE_H / 2,
        )
      : Math.round(totalHeight / 2 - CORE_H / 2);

  return {
    core: { x: CORE_X, y: Math.max(16, coreY), w: CORE_W, h: CORE_H },
    categories,
    nodes,
    width: maxX,
    height: totalHeight,
  };
}

/** 贝塞尔连线（通用两点水平曲线）。 */
function bezierLink(x1: number, y1: number, x2: number, y2: number): string {
  const bend = Math.max(32, Math.round((x2 - x1) * 0.45));
  return `M ${x1} ${y1} C ${x1 + bend} ${y1}, ${x2 - bend} ${y2}, ${x2} ${y2}`;
}

/** 连线：从前置节点或分类主干右缘到当前建议节点左缘。 */
function edgePath(from: PlacedCategory, to: PlacedNode, prevNode?: PlacedNode): string {
  if (prevNode) {
    return bezierLink(prevNode.x + NODE_W, prevNode.y + NODE_H / 2, to.x, to.y + NODE_H / 2);
  }
  return bezierLink(from.x + CAT_W, from.y + CAT_H / 2, to.x, to.y + NODE_H / 2);
}

/** 「自学习行为策略」审计区：状态徽章 + 极简规则 +「从遥测反思」+ 启用 / 回滚。 */
function LearnedPolicySection({
  policies,
  onReflectPolicies,
  onReviewPolicy,
}: {
  policies: LearnedPolicy[];
  onReflectPolicies?: () => Promise<LearnedPolicy[]>;
  onReviewPolicy?: (id: string, action: "approve" | "rollback") => void | Promise<void>;
}) {
  const [reflecting, setReflecting] = useState(false);
  const [note, setNote] = useState("");
  const [busyId, setBusyId] = useState("");

  const ordered = useMemo(() => {
    const rank: Record<string, number> = { active: 0, shadow: 1, rolled_back: 2 };
    return [...policies].sort((left, right) => {
      const byState = (rank[left.state ?? "shadow"] ?? 1) - (rank[right.state ?? "shadow"] ?? 1);
      if (byState !== 0) {
        return byState;
      }
      return (right.evidenceCount ?? 0) - (left.evidenceCount ?? 0);
    });
  }, [policies]);

  const reflect = async () => {
    setReflecting(true);
    setNote("");
    try {
      const next = await onReflectPolicies?.();
      const total = next?.length ?? 0;
      setNote(total > 0 ? `已提炼 ${total} 条策略` : "遥测样本不足，暂无策略");
    } catch {
      setNote("反思失败");
    } finally {
      setReflecting(false);
    }
  };

  const review = async (id: string, action: "approve" | "rollback") => {
    setBusyId(id);
    setNote("");
    try {
      await onReviewPolicy?.(id, action);
      setNote(action === "approve" ? "已启用" : "已回滚");
    } catch {
      setNote("操作未生效");
    } finally {
      setBusyId("");
    }
  };

  return (
    <>
      <div className="lunac-settings-section-bar">
        <span>自学习行为策略</span>
        <span className="lunac-settings-section-bar__count">{ordered.length} 条</span>
      </div>
      <div className="lunac-settings-toolbar">
        <button
          type="button"
          className="lunac-settings-button"
          data-testid="mind-reflect-policies-btn"
          disabled={reflecting}
          onClick={() => void reflect()}
        >
          {reflecting ? "反思中..." : "从遥测反思"}
        </button>
        {note ? (
          <span className="lunac-mind-status" role="status">
            {note}
          </span>
        ) : null}
      </div>
      {ordered.length === 0 ? (
        <p className="lunac-settings-hint">
          暂无行为策略。积累若干回合后点「从遥测反思」，候选项需连续 3 次正向才晋升为生效中。
        </p>
      ) : (
        <ul className="lunac-mind-policy-list">
          {ordered.map((policy) => (
            <li key={policy.id} className="lunac-mind-policy-item" data-state={policy.state ?? "shadow"}>
              <span className="lunac-mind-policy-item__badge" data-state={policy.state ?? "shadow"}>
                {policyStateLabel(policy.state)}
              </span>
              <span className="lunac-mind-policy-item__scope">{policyScopeLabel(policy)}</span>
              <span className="lunac-mind-policy-item__rule">{policy.rule || "—"}</span>
              <span className="lunac-mind-policy-item__evidence">
                证据 {policy.evidenceCount ?? 0}
              </span>
              <span className="lunac-mind-policy-item__actions">
                <button
                  type="button"
                  className="lunac-settings-button"
                  data-testid={`mind-policy-approve-${policy.id}`}
                  disabled={busyId === policy.id || policy.state === "active"}
                  onClick={() => void review(policy.id, "approve")}
                >
                  启用
                </button>
                <button
                  type="button"
                  className="lunac-settings-button lunac-settings-button--danger"
                  data-testid={`mind-policy-rollback-${policy.id}`}
                  disabled={busyId === policy.id || policy.state === "rolled_back"}
                  onClick={() => void review(policy.id, "rollback")}
                >
                  回滚
                </button>
              </span>
            </li>
          ))}
        </ul>
      )}
      <p className="lunac-settings-hint">
        生效中的策略只在本工作区与全局作用域内、于会话初始化时一次性冻结进固定前缀，不破坏缓存命中率；指标恶化会自动回滚。
      </p>
    </>
  );
}

/** 数字胶囊：待审 / 已采纳 / 警示。 */
function Capsule({ label, count, tone }: { label: string; count: number; tone: RoadmapStatus }) {
  return (
    <span className="lunac-roadmap__capsule" data-tone={tone} data-testid={`roadmap-count-${tone}`}>
      {label}
      <strong>{count}</strong>
    </span>
  );
}

export function MindGraphPane({
  proposals = [],
  stats = {},
  embedding = {},
  policies = [],
  proposalStatus,
  selfBootstrapEnabled = false,
  autoPopupEnabled = true,
  onProposalStatusChange,
  onApprove,
  onReject,
  onDelete,
  onOpenSourceSession,
  onReindex,
  onDistill,
  onReflectPolicies,
  onReviewPolicy,
  onRefresh,
  onToggleSelfBootstrap,
  onToggleAutoPopup,
}: MindGraphPaneProps) {
  const [internalStatus, setInternalStatus] = useState("all");
  const [evolveOn, setEvolveOn] = useState(selfBootstrapEnabled);
  const [, setAutoPopup] = useState(autoPopupEnabled);
  const [diagOpen, setDiagOpen] = useState(false);
  const [reindexing, setReindexing] = useState(false);
  const [distilling, setDistilling] = useState(false);
  const [distillNote, setDistillNote] = useState("");
  const [statusNote, setStatusNote] = useState("");
  /** 就地决策的三态覆盖：点完立刻在画布上变绿 / 变红，不等宿主回包。 */
  const [decided, setDecided] = useState<Record<string, RoadmapStatus>>({});
  const [selectedId, setSelectedId] = useState("");
  const [draft, setDraft] = useState("");
  const [pan, setPan] = useState({ x: 0, y: 0 });
  const [zoom, setZoom] = useState(1);
  /** 手动拖拽后的画布高度（px）；`null` = 自动铺满视口高度。 */
  const [canvasHeight, setCanvasHeight] = useState<number | null>(null);
  const [resizeHover, setResizeHover] = useState(false);
  const [resizeDragging, setResizeDragging] = useState(false);
  const canvasBodyRef = useRef<HTMLDivElement | null>(null);
  const resizeRef = useRef<{ startY: number; startHeight: number; pointerId: number } | null>(
    null,
  );
  const dragRef = useRef<{ x: number; y: number; panX: number; panY: number; pointerId: number } | null>(
    null,
  );

  useEffect(() => setEvolveOn(selfBootstrapEnabled), [selfBootstrapEnabled]);
  useEffect(() => setAutoPopup(autoPopupEnabled), [autoPopupEnabled]);

  const activeStatus = proposalStatus ?? internalStatus;
  const nodes = stats.nodes ?? embedding.nodes ?? 0;
  const edges = stats.edges ?? embedding.edges ?? 0;
  const totalEmbedded = embedding.total_nodes ?? embedding.nodes ?? 0;
  const embedded = embedding.embedded_nodes ?? 0;
  const coverage =
    embedding.coverage !== undefined
      ? Math.round(embedding.coverage * 100)
      : totalEmbedded > 0
        ? Math.round((embedded / totalEmbedded) * 100)
        : 0;

  /** 三态（本地决策优先于后端回包）。 */
  const statusOf = (proposal: MindProposal): RoadmapStatus =>
    decided[proposal.id] ?? proposalRoadmapStatus(proposal.status);

  /** 已就地删除的建议：立刻从画布与列表里消失，不等宿主回包。 */
  const [deletedIds, setDeletedIds] = useState<ReadonlySet<string>>(() => new Set());

  const visible = useMemo(() => {
    const alive = proposals.filter((proposal) => !deletedIds.has(proposal.id));
    if (activeStatus === "all") {
      return alive;
    }
    return alive.filter((proposal) => {
      const status = decided[proposal.id] ?? proposalRoadmapStatus(proposal.status);
      if (activeStatus === "pending") {
        return status === "pending";
      }
      if (activeStatus === "approved") {
        return status === "adopted";
      }
      return status === "warning";
    });
  }, [activeStatus, decided, deletedIds, proposals]);

  const counts = useMemo(() => {
    let pending = 0;
    let adopted = 0;
    let warning = 0;
    for (const proposal of proposals) {
      const status = decided[proposal.id] ?? proposalRoadmapStatus(proposal.status);
      if (status === "adopted") {
        adopted += 1;
      } else if (status === "warning") {
        warning += 1;
      } else {
        pending += 1;
      }
    }
    return { pending, adopted, warning };
  }, [decided, proposals]);

  const layout = useMemo(() => layoutRoadmap(visible), [visible]);
  /** 选中项已被删除（本地先消失、或宿主重拉后后端已摘掉）就不再算选中。 */
  const selected = useMemo(() => {
    if (!selectedId || deletedIds.has(selectedId)) {
      return null;
    }
    return proposals.find((proposal) => proposal.id === selectedId) ?? null;
  }, [deletedIds, proposals, selectedId]);

  // 切片 S3：删除后（或列表重拉后这条建议已经不在了）收起详情抽屉，
  // 避免抽屉挂在一个已删除的空壳上。
  useEffect(() => {
    if (!selectedId) {
      return;
    }
    if (deletedIds.has(selectedId) || !proposals.some((proposal) => proposal.id === selectedId)) {
      setSelectedId("");
    }
  }, [deletedIds, proposals, selectedId]);

  // 选中项换了就把「一句话」草稿重新灌一次。
  useEffect(() => {
    if (!selected) {
      setDraft("");
      return;
    }
    setDraft(selected.afterText ?? selected.summary ?? selected.title ?? "");
  }, [selectedId, selected]);

  const switchFilter = (status: string) => {
    if (proposalStatus === undefined) {
      setInternalStatus(status);
    }
    onProposalStatusChange?.(status);
  };

  const decide = (proposal: MindProposal, approve: boolean) => {
    setDecided((current) => ({
      ...current,
      [proposal.id]: approve ? "adopted" : "warning",
    }));
    if (approve) {
      const edited = draft.trim();
      const original = (proposal.afterText ?? proposal.summary ?? proposal.title ?? "").trim();
      onApprove?.(proposal.id, edited && edited !== original ? edited : undefined);
    } else {
      onReject?.(proposal.id);
    }
  };

  const remove = (proposal: MindProposal) => {
    setDeletedIds((current) => {
      const next = new Set(current);
      next.add(proposal.id);
      return next;
    });
    onDelete?.(proposal.id);
    setSelectedId("");
  };

  const reindex = async () => {
    setReindexing(true);
    setStatusNote("");
    try {
      await onReindex?.();
      setStatusNote("向量索引已重建");
    } catch {
      setStatusNote("重建失败");
    } finally {
      setReindexing(false);
    }
  };

  const distill = async () => {
    setDistilling(true);
    setDistillNote("");
    try {
      const result = await onDistill?.();
      const scanned = result?.sessionsScanned ?? 0;
      const created = result?.proposalsCreated ?? 0;
      setDistillNote(
        created > 0 ? `已扫描 ${scanned} 个会话，新增 ${created} 条建议` : "近期会话暂无新建议",
      );
    } catch {
      setDistillNote("提炼失败");
    } finally {
      setDistilling(false);
    }
  };

  // ── 画布拖动（空白处按住平移；不写 cursor: grab）──
  const onPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) {
      return;
    }
    const target = event.target as HTMLElement | null;
    if (target?.closest?.("[data-roadmap-node='true']")) {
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

  // 滚轮缩放：以鼠标光标为锚点，光标指向的画布逻辑点保持不动。
  const onWheel = (event: ReactWheelEvent<HTMLDivElement>) => {
    event.preventDefault();
    event.stopPropagation();
    const direction = event.deltaY < 0 ? 1 : -1;
    const rect = event.currentTarget.getBoundingClientRect();
    const mx = event.clientX - rect.left;
    const my = event.clientY - rect.top;
    const nextZoom = Math.min(
      ZOOM_MAX,
      Math.max(ZOOM_MIN, Math.round((zoom + direction * ZOOM_STEP) * 100) / 100),
    );
    if (nextZoom === zoom) {
      return;
    }
    const scale = nextZoom / zoom;
    setZoom(nextZoom);
    setPan((current) => ({
      x: mx - (mx - current.x) * scale,
      y: my - (my - current.y) * scale,
    }));
  };

  const center = () => {
    setPan({ x: 0, y: 0 });
    setZoom(1);
  };

  // ── 底部拖拽调高把手：向下拖扩大画布（外层滚动），向上拖缩小，双击回自动 ──
  const clampCanvasHeight = (value: number) =>
    Math.min(CANVAS_MAX_HEIGHT, Math.max(CANVAS_MIN_HEIGHT, Math.round(value)));

  const onResizePointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    const measured = canvasBodyRef.current?.getBoundingClientRect().height ?? 0;
    resizeRef.current = {
      startY: event.clientY,
      startHeight: measured > 0 ? measured : CANVAS_MIN_HEIGHT,
      pointerId: event.pointerId,
    };
    setResizeDragging(true);
    try {
      event.currentTarget.setPointerCapture?.(event.pointerId);
    } catch {
      // 指针捕获在部分环境不可用；拖拽仍靠 move / up 事件工作。
    }
  };

  const onResizePointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drag = resizeRef.current;
    if (!drag || drag.pointerId !== event.pointerId) {
      return;
    }
    setCanvasHeight(clampCanvasHeight(drag.startHeight + (event.clientY - drag.startY)));
  };

  const onResizePointerUp = (event: ReactPointerEvent<HTMLDivElement>) => {
    const drag = resizeRef.current;
    if (!drag || drag.pointerId !== event.pointerId) {
      return;
    }
    resizeRef.current = null;
    setResizeDragging(false);
    try {
      event.currentTarget.releasePointerCapture?.(event.pointerId);
    } catch {
      // 同上。
    }
  };

  const resetCanvasHeight = () => {
    resizeRef.current = null;
    setResizeDragging(false);
    setCanvasHeight(null);
  };

  const [viewMode, setViewMode] = useState<"graph" | "list">("graph");
  const [dreaming, setDreaming] = useState(false);
  const [dreamReport, setDreamReport] = useState<{
    text: string;
    canRollback: boolean;
  } | null>(null);
  const [exportingDiag, setExportingDiag] = useState(false);
  const [diagExportPath, setDiagExportPath] = useState("");

  const exportDiagnostics = async () => {
    if (exportingDiag) return;
    setExportingDiag(true);
    setStatusNote("");
    try {
      const handshake = await window.lunac?.getDaemon?.();
      if (!handshake?.port) {
        setStatusNote("守护进程未连接，无法导出诊断包");
        return;
      }
      const res = await fetch(`http://127.0.0.1:${handshake.port}/api/core/diagnostics/export`, {
        method: "POST",
        headers: handshake.token ? { Authorization: `Bearer ${handshake.token}` } : undefined,
      });
      const json = (await res.json().catch(() => null)) as {
        ok?: boolean;
        path?: string;
        fileCount?: number;
        error?: string;
      } | null;
      if (!res.ok || !json?.ok || !json.path) {
        setStatusNote(`导出失败：${json?.error || res.status}`);
        return;
      }
      setDiagExportPath(json.path);
      setStatusNote(`已导出脱敏诊断包（${json.fileCount ?? 0} 个文件）`);
      // 顺手在资源管理器高亮导出包
      void fetch(`http://127.0.0.1:${handshake.port}/api/core/fs/reveal`, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          ...(handshake.token ? { Authorization: `Bearer ${handshake.token}` } : {}),
        },
        body: JSON.stringify({ path: json.path }),
      }).catch(() => {});
    } catch {
      setStatusNote("无法连接诊断包导出服务");
    } finally {
      setExportingDiag(false);
    }
  };

  const runDream = async () => {
    if (dreaming) return;
    setDreaming(true);
    try {
      const handshake = await window.lunac?.getDaemon?.();
      if (!handshake?.port) {
        setDreamReport({ text: "守护进程未连接，无法执行做梦整理", canRollback: false });
        return;
      }
      const res = await fetch(`http://127.0.0.1:${handshake.port}/api/mind/dream`, {
        method: "POST",
        headers: handshake.token ? { Authorization: `Bearer ${handshake.token}` } : undefined,
      });
      const json = (await res.json().catch(() => null)) as {
        ok?: boolean;
        scannedEntries?: number;
        prunedCount?: number;
        dedupedCount?: number;
        conflictCount?: number;
        error?: string;
      } | null;
      if (!res.ok || !json?.ok) {
        setDreamReport({ text: `做梦整理失败：${json?.error || res.status}`, canRollback: false });
        return;
      }
      setDreamReport({
        text: `做梦整理完成：扫描 ${json.scannedEntries ?? 0} 条 · 清理探针 ${json.prunedCount ?? 0} 条 · 去重 ${json.dedupedCount ?? 0} 条 · 发现新旧冲突 ${json.conflictCount ?? 0} 处`,
        canRollback: true,
      });
      onRefresh?.();
    } catch {
      setDreamReport({ text: "无法连接做梦整理服务", canRollback: false });
    } finally {
      setDreaming(false);
    }
  };

  const rollbackDream = async () => {
    try {
      const handshake = await window.lunac?.getDaemon?.();
      if (!handshake?.port) return;
      const res = await fetch(`http://127.0.0.1:${handshake.port}/api/mind/dream/rollback`, {
        method: "POST",
        headers: handshake.token ? { Authorization: `Bearer ${handshake.token}` } : undefined,
      });
      if (res.ok) {
        setDreamReport({ text: "已一键回滚至上次做梦前的记忆快照", canRollback: false });
        onRefresh?.();
      }
    } catch {
      // ignore
    }
  };

  const selectedStatus = selected ? statusOf(selected) : "pending";

  return (
    <section
      className="lunac-settings-pane lunac-roadmap"
      aria-label="自我演进"
      style={
        canvasHeight === null
          ? undefined
          : { flex: "0 0 auto", height: "auto", minHeight: "auto" }
      }
    >
      <header className="lunac-roadmap__bar">
        <div className="lunac-roadmap__bar-left">
          <span className="lunac-roadmap__title">自我演进</span>
          <label className="lunac-roadmap__master">
            <span className="lunac-roadmap__master-label">总开关</span>
            <span className="lunac-switch" data-checked={evolveOn ? "true" : "false"}>
              <input
                type="checkbox"
                aria-label="自我演进总开关"
                checked={evolveOn}
                onChange={(event) => {
                  const next = event.target.checked;
                  setEvolveOn(next);
                  setAutoPopup(next);
                  onToggleSelfBootstrap?.(next);
                  onToggleAutoPopup?.(next);
                }}
              />
              <span className="lunac-switch__thumb" />
            </span>
          </label>
          <Capsule label="待审" count={counts.pending} tone="pending" />
          <Capsule label="已采纳" count={counts.adopted} tone="adopted" />
          <Capsule label="警示" count={counts.warning} tone="warning" />
        </div>
        <div className="lunac-roadmap__bar-right">
          <button
            type="button"
            className="lunac-settings-button"
            data-active={viewMode === "graph" ? "true" : "false"}
            onClick={() => setViewMode((m) => (m === "graph" ? "list" : "graph"))}
          >
            {viewMode === "graph" ? "切清单" : "切图谱"}
          </button>
          <button
            type="button"
            className="lunac-settings-button"
            data-testid="mind-dream-btn"
            disabled={dreaming}
            onClick={() => void runDream()}
          >
            {dreaming ? "整理中…" : "做梦整理"}
          </button>
          <button
            type="button"
            className="lunac-settings-button"
            data-testid="roadmap-center-btn"
            onClick={center}
          >
            一键居中
          </button>
          <button
            type="button"
            className="lunac-settings-button"
            data-testid="mind-distill-btn"
            disabled={distilling}
            onClick={() => void distill()}
          >
            {distilling ? "提炼中..." : "立即提炼"}
          </button>
          <button
            type="button"
            className="lunac-settings-button"
            data-testid="roadmap-diag-btn"
            aria-expanded={diagOpen}
            data-active={diagOpen ? "true" : "false"}
            onClick={() => setDiagOpen((open) => !open)}
          >
            诊断
          </button>
        </div>
      </header>

      {distillNote ? (
        <div className="lunac-roadmap__note" role="status">
          {distillNote}
        </div>
      ) : null}

      {dreamReport ? (
        <div className="lunac-roadmap__note" role="status" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
          <span>{dreamReport.text}</span>
          {dreamReport.canRollback ? (
            <button
              type="button"
              className="lunac-settings-button"
              onClick={() => void rollbackDream()}
            >
              回滚快照
            </button>
          ) : null}
        </div>
      ) : null}

      {/* Batch 11：提案筛选（全部 / 待审 / 生效）是主入口，筛选条常驻。 */}
      <div className="lunac-mind-filters lunac-roadmap__filters" role="group" aria-label="建议筛选">
        {FILTERS.map((filter) => (
          <button
            key={filter.id}
            type="button"
            className="lunac-mind-filter"
            data-active={activeStatus === filter.id ? "true" : "false"}
            aria-pressed={activeStatus === filter.id}
            onClick={() => switchFilter(filter.id)}
          >
            {filter.label}
          </button>
        ))}
      </div>

      {diagOpen ? (
        <div className="lunac-roadmap__diag" data-testid="roadmap-diagnostics">
          <div className="lunac-settings-section-bar">
            <span>认知图谱与混合检索状态</span>
          </div>
          <div className="lunac-mind-tiles">
            <div className="lunac-mind-tile">
              <strong>{nodes}</strong>
              <span>认知节点</span>
            </div>
            <div className="lunac-mind-tile">
              <strong>{edges}</strong>
              <span>关联边</span>
            </div>
            <div className="lunac-mind-tile">
              <strong>{coverage}%</strong>
              <span>向量覆盖率</span>
            </div>
            <div className="lunac-mind-tile">
              <strong>{counts.pending}</strong>
              <span>待审提案</span>
            </div>
          </div>
          <div className="lunac-mind-backend">
            模型 {embedding.model || "—"}　后端 {embedding.backend || "—"}　维度{" "}
            {embedding.dim ?? "—"}
          </div>
          <div className="lunac-settings-toolbar">
            <button
              type="button"
              className="lunac-settings-button"
              disabled={reindexing}
              onClick={() => void reindex()}
            >
              {reindexing ? "重建中…" : "重建向量索引"}
            </button>
            <button type="button" className="lunac-settings-button" onClick={onRefresh}>
              刷新
            </button>
            <button
              type="button"
              className="lunac-settings-button"
              data-testid="roadmap-export-diag"
              disabled={exportingDiag}
              onClick={() => void exportDiagnostics()}
            >
              {exportingDiag ? "打包中…" : "导出脱敏诊断包"}
            </button>
            {statusNote ? (
              <span className="lunac-mind-status" role="status" title={diagExportPath || undefined}>
                {statusNote}
              </span>
            ) : null}
          </div>
          <p className="lunac-settings-hint">
            {nodes === 0
              ? "暂无认知节点，启用自举或积累对话后将自动构建向量索引。"
              : "全部节点都带当前模型的向量，混合检索完整生效。"}
          </p>
          <LearnedPolicySection
            policies={policies}
            onReflectPolicies={onReflectPolicies}
            onReviewPolicy={onReviewPolicy}
          />
        </div>
      ) : null}

      <div
        className="lunac-roadmap__body"
        data-testid="roadmap-body"
        data-resized={canvasHeight === null ? "false" : "true"}
        ref={canvasBodyRef}
        style={
          canvasHeight === null
            ? { flex: "1 1 auto", minHeight: CANVAS_AUTO_MIN_HEIGHT }
            : { flex: "0 0 auto", height: `${canvasHeight}px`, minHeight: 0 }
        }
      >
        {viewMode === "list" ? (
          <div className="lunac-roadmap__list-view" data-testid="roadmap-list-view">
            {visible.length === 0 ? (
              <div className="lunac-settings-empty lunac-roadmap__empty">
                <div className="lunac-roadmap__empty-title">暂无演进建议</div>
                <div className="lunac-roadmap__empty-sub">
                  当前筛选下无提案，可切换筛选或点击右上角「立即提炼 / 做梦整理」。
                </div>
              </div>
            ) : (
              visible.map((proposal) => {
                const status = statusOf(proposal);
                const statusLabel =
                  status === "adopted" ? "已采纳" : status === "warning" ? "警示" : "待审";
                return (
                  <div
                    key={proposal.id}
                    className="lunac-roadmap__list-row"
                    data-active={selectedId === proposal.id ? "true" : "false"}
                    data-tone={status}
                    onClick={() => setSelectedId(proposal.id)}
                  >
                    <div className="lunac-roadmap__list-main">
                      <span className="lunac-roadmap__list-title">
                        {proposal.title || "未命名建议"}
                      </span>
                      <span className="lunac-roadmap__list-sub">
                        {compactProposalSentence(proposal.afterText || proposal.summary || proposal.rationale) || "—"}
                      </span>
                    </div>
                    <span className="lunac-roadmap__list-status" data-tone={status}>
                      {statusLabel}
                    </span>
                    <div
                      className="lunac-roadmap__list-actions"
                      onClick={(e) => e.stopPropagation()}
                    >
                      {status !== "adopted" ? (
                        <button
                          type="button"
                          className="lunac-settings-button"
                          onClick={() => decide(proposal, true)}
                        >
                          采纳
                        </button>
                      ) : null}
                      {status !== "warning" ? (
                        <button
                          type="button"
                          className="lunac-settings-button"
                          onClick={() => decide(proposal, false)}
                        >
                          警示
                        </button>
                      ) : null}
                    </div>
                  </div>
                );
              })
            )}
          </div>
        ) : (
        <div
          className="lunac-roadmap__viewport"
          data-testid="roadmap-viewport"
          style={
            canvasHeight === null
              ? { flex: "1 1 auto", minHeight: CANVAS_AUTO_MIN_HEIGHT }
              : { flex: "1 1 auto", minHeight: 0, height: "auto" }
          }
          onWheel={onWheel}
          onPointerDown={onPointerDown}
          onPointerMove={onPointerMove}
          onPointerUp={onPointerUp}
          onPointerCancel={onPointerUp}
        >
          {visible.length === 0 ? (
            <div className="lunac-settings-empty lunac-roadmap__empty" data-testid="roadmap-empty-guide">
              <div className="lunac-roadmap__empty-title">暂无演进建议</div>
              <div className="lunac-roadmap__empty-sub">
                当前认知节点 {nodes} 个 · 行为策略 {policies.length} 条 · 向量覆盖率 {coverage}%
                {evolveOn ? "（后台自动演进已开启）" : "（总开关未开启）"}
              </div>
              <div className="lunac-roadmap__empty-actions">
                {!evolveOn ? (
                  <button
                    type="button"
                    className="lunac-settings-button"
                    onClick={() => {
                      setEvolveOn(true);
                      setAutoPopup(true);
                      onToggleSelfBootstrap?.(true);
                      onToggleAutoPopup?.(true);
                    }}
                  >
                    开启自动演进
                  </button>
                ) : null}
                <button
                  type="button"
                  className="lunac-settings-button"
                  disabled={distilling}
                  onClick={() => void distill()}
                >
                  {distilling ? "提炼中…" : "立即从近期会话提炼"}
                </button>
              </div>
            </div>
          ) : null}
          <div
            className="lunac-roadmap__canvas"
            data-testid="roadmap-canvas"
            style={{
              width: layout.width,
              height: layout.height,
              transform: `translate(${pan.x}px, ${pan.y}px) scale(${zoom})`,
            }}
          >
            <svg
              className="lunac-roadmap__edges"
              width={layout.width}
              height={layout.height}
              aria-hidden="true"
            >
              {layout.categories.map((category) => (
                <path
                  key={`core-${category.id}`}
                  d={bezierLink(
                    layout.core.x + layout.core.w,
                    layout.core.y + layout.core.h / 2,
                    category.x,
                    category.y + CAT_H / 2,
                  )}
                  data-tone="core"
                  className="lunac-roadmap__edge"
                />
              ))}
              {layout.nodes.map((node) => {
                const category = layout.categories.find((item) => item.id === node.categoryId);
                if (!category) {
                  return null;
                }
                const prevNode = node.prevNodeId
                  ? layout.nodes.find((item) => item.proposal.id === node.prevNodeId)
                  : undefined;
                const status = statusOf(node.proposal);
                return (
                  <path
                    key={`edge-${node.proposal.id}`}
                    d={edgePath(category, node, prevNode)}
                    data-tone={status}
                    data-track={node.track}
                    className="lunac-roadmap__edge"
                  />
                );
              })}
            </svg>
            {layout.categories.length > 0 ? (
              <div
                className="lunac-roadmap__core"
                data-testid="roadmap-core-hub"
                style={{
                  left: layout.core.x,
                  top: layout.core.y,
                  width: layout.core.w,
                  height: layout.core.h,
                }}
              >
                <span className="lunac-roadmap__core-title">演进中枢</span>
                <span className="lunac-roadmap__core-meta">
                  生效 {counts.adopted} · 策略 {policies.length}
                </span>
              </div>
            ) : null}
            {layout.categories.map((category) => (
              <div
                key={category.id}
                className="lunac-roadmap__cat"
                data-testid={`roadmap-category-${category.id}`}
                style={{
                  left: category.x,
                  top: category.y,
                  width: CAT_W,
                  height: CAT_H,
                }}
              >
                {category.label}
              </div>
            ))}
            {layout.nodes.map((node) => {
              const status = statusOf(node.proposal);
              return (
                <button
                  key={node.proposal.id}
                  type="button"
                  data-roadmap-node="true"
                  data-tone={status}
                  className="lunac-roadmap__node"
                  data-testid={`roadmap-node-${node.proposal.id}`}
                  data-active={selectedId === node.proposal.id ? "true" : "false"}
                  style={{ left: node.x, top: node.y, width: NODE_W, height: NODE_H }}
                  title={node.proposal.title}
                  onClick={() => setSelectedId(node.proposal.id)}
                >
                  <span className="lunac-roadmap__node-title">
                    {node.proposal.title || "未命名建议"}
                  </span>
                </button>
              );
            })}
          </div>
          <div
            className="lunac-roadmap__zoom"
            role="group"
            aria-label="画布缩放"
            onPointerDown={(e) => e.stopPropagation()}
          >
            <button
              type="button"
              className="lunac-roadmap__zoom-btn"
              aria-label="缩小画布"
              data-testid="roadmap-zoom-out"
              onClick={() => setZoom((value) => Math.max(ZOOM_MIN, Math.round((value - ZOOM_STEP) * 100) / 100))}
            >
              -
            </button>
            <span className="lunac-roadmap__zoom-value">{Math.round(zoom * 100)}%</span>
            <button
              type="button"
              className="lunac-roadmap__zoom-btn"
              aria-label="放大画布"
              data-testid="roadmap-zoom-in"
              onClick={() => setZoom((value) => Math.min(ZOOM_MAX, Math.round((value + ZOOM_STEP) * 100) / 100))}
            >
              +
            </button>
          </div>
        </div>
        )}

        {selected ? (
          <aside
            className="lunac-roadmap__detail"
            data-tone={selectedStatus}
            data-testid="roadmap-detail"
            aria-label="建议详情"
          >
            <header className="lunac-roadmap__detail-head">
              <span className="lunac-roadmap__detail-source">
                {selected.sourceExcerpt?.trim() ||
                  `${selected.kind || "semantic"} · ${selected.scope || "global"}`}
              </span>
              {onOpenSourceSession ? (
                <button
                  type="button"
                  className="lunac-roadmap__detail-jump"
                  data-testid="roadmap-open-source"
                  onClick={() => onOpenSourceSession(selected)}
                >
                  跳转原会话
                </button>
              ) : null}
            </header>

            <div className="lunac-roadmap__compare">
              <div className="lunac-roadmap__compare-col" data-side="before">
                <span className="lunac-roadmap__compare-label">以前的做法</span>
                <p className="lunac-roadmap__compare-text">
                  {compactProposalSentence(selected.beforeText || selected.rationale) || "—"}
                </p>
              </div>
              <div
                className="lunac-roadmap__compare-col"
                data-side={selectedStatus === "warning" ? "warning" : "after"}
              >
                <span className="lunac-roadmap__compare-label">
                  {selectedStatus === "warning" ? "警示语（避免 / 禁止）" : "以后的思考方向"}
                </span>
                <input
                  className="lunac-settings-input lunac-roadmap__compare-input"
                  aria-label="一句话方向"
                  data-testid="roadmap-draft"
                  value={draft}
                  placeholder="用一句话写清以后该怎么做"
                  onChange={(event) => setDraft(event.target.value)}
                />
              </div>
            </div>

            {selected.body?.trim() ? (
              <details className="lunac-settings-details lunac-roadmap__raw">
                <summary>查看原文</summary>
                <div className="lunac-settings-details__body">
                  <p className="lunac-roadmap__raw-text">{selected.body}</p>
                </div>
              </details>
            ) : null}

            <footer className="lunac-roadmap__detail-actions">
              <button
                type="button"
                className="lunac-roadmap__link-btn"
                data-testid="roadmap-delete"
                onClick={() => remove(selected)}
              >
                删除
              </button>
              <button
                type="button"
                className="lunac-roadmap__action-btn"
                data-tone="warning"
                data-testid="roadmap-reject"
                onClick={() => decide(selected, false)}
              >
                不采纳 · 警示
              </button>
              <button
                type="button"
                className="lunac-roadmap__action-btn"
                data-tone="adopted"
                data-testid="roadmap-approve"
                onClick={() => decide(selected, true)}
              >
                采纳
              </button>
            </footer>
          </aside>
        ) : null}
      </div>
      <div
        role="separator"
        aria-orientation="horizontal"
        aria-label="拖拽调整画布高度"
        data-testid="roadmap-resize-handle"
        data-active={resizeHover || resizeDragging ? "true" : "false"}
        title="拖拽调整画布高度，双击恢复自动铺满"
        onPointerDown={onResizePointerDown}
        onPointerMove={onResizePointerMove}
        onPointerUp={onResizePointerUp}
        onPointerCancel={onResizePointerUp}
        onPointerEnter={() => setResizeHover(true)}
        onPointerLeave={() => setResizeHover(false)}
        onDoubleClick={resetCanvasHeight}
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "center",
          flex: "0 0 auto",
          height: 12,
          margin: "0 12px",
          cursor: "ns-resize",
          touchAction: "none",
          userSelect: "none",
          background: "transparent",
        }}
      >
        <span
          aria-hidden="true"
          style={{
            display: "block",
            width: 48,
            height: 3,
            borderRadius: 999,
            background:
              resizeHover || resizeDragging
                ? "var(--lunac-accent)"
                : "var(--lunac-border-strong, var(--lunac-border))",
          }}
        />
      </div>
    </section>
  );
}
