/**
 * Cognitive graph & evolution pane (Batch 3B).
 *
 * Three v2 sections: compact embedding stats, human-sovereignty proposal
 * approval with filter tabs, and two experimental pill toggles.
 */

import { useEffect, useMemo, useState } from "react";

import { computeLineDiff } from "../preview/MonacoDiffView";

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

/** `POST /api/mind/distill` 的返回形状（缺字段时按 0 当）。 */
export interface MindDistillResult {
  sessionsScanned?: number;
  proposalsCreated?: number;
  pendingTotal?: number;
}

const FILTERS: ReadonlyArray<{ id: string; label: string }> = [
  { id: "pending", label: "待审批" },
  { id: "approved", label: "已批准" },
  { id: "rejected", label: "已拒绝" },
  { id: "all", label: "全部" },
];

function isStructured(proposal: MindProposal): boolean {
  return (
    Boolean(proposal.targetPath) ||
    proposal.beforeText !== undefined ||
    proposal.afterText !== undefined
  );
}

function noveltyPercent(proposal: MindProposal): number {
  const value = proposal.novelty ?? proposal.surprise ?? 0;
  return Math.round(Math.max(0, Math.min(1, value)) * 100);
}

function diffStats(proposal: MindProposal): { added: number; removed: number } {
  const rows = computeLineDiff(proposal.beforeText ?? "", proposal.afterText ?? "");
  let added = 0;
  let removed = 0;
  for (const row of rows) {
    if (row.kind === "add") {
      added += 1;
    } else if (row.kind === "del") {
      removed += 1;
    }
  }
  return { added, removed };
}

/** 阶段中文标签（界面文案只在这里拼，主进程只给机器可读的 phase）。 */
const SELF_UPDATE_PHASE_LABELS: Record<string, string> = {
  idle: "待机",
  inspecting: "检查源码",
  "building-renderer": "编译前端",
  "building-daemon": "编译后端",
  deploying: "推送产物",
  done: "已完成",
  failed: "失败",
};

export function selfUpdatePhaseLabel(phase: string | undefined): string {
  if (!phase) {
    return SELF_UPDATE_PHASE_LABELS.idle;
  }
  return SELF_UPDATE_PHASE_LABELS[phase] ?? phase;
}

/** 受影响层级徽章：前端热切 / 后端热换 / 含主进程改动。 */
export function selfUpdateTierBadges(
  tiers: LunacSelfUpdateTiers | null | undefined,
): string[] {
  const labels: string[] = [];
  if (tiers?.renderer) {
    labels.push("前端热切");
  }
  if (tiers?.daemon) {
    labels.push("后端热换");
  }
  if (tiers?.main) {
    labels.push("含主进程改动");
  }
  return labels;
}

/**
 * 「本地源码自更新」卡片。
 *
 * 只在渲染进程里调用 `window.lunac.getSelfUpdateStatus()` 等 IPC；纯用户环境
 * （没有源码仓库）如实显示「未检测到」，不弹窗、不轮询。
 */
function SelfSourceUpdateCard() {
  const [snapshot, setSnapshot] = useState<LunacSelfUpdateSnapshot | null>(null);
  const [sourceDirDraft, setSourceDirDraft] = useState("");
  const [binding, setBinding] = useState(false);
  const [checking, setChecking] = useState(false);
  const [running, setRunning] = useState(false);
  const [note, setNote] = useState("");

  const applySnapshot = (next: LunacSelfUpdateSnapshot | null) => {
    if (!next) {
      return;
    }
    setSnapshot(next);
    if (!binding) {
      setSourceDirDraft(next.sourceDir ?? "");
    }
  };

  useEffect(() => {
    let cancelled = false;
    void Promise.resolve(window.lunac?.getSelfUpdateStatus?.())
      .then((next) => {
        if (!cancelled) {
          applySnapshot(next ?? null);
        }
      })
      .catch(() => undefined);
    const off = window.lunac?.onSelfUpdateStatus?.((next) => {
      if (!cancelled) {
        applySnapshot(next);
        setRunning(Boolean(next.running));
      }
    });
    return () => {
      cancelled = true;
      off?.();
    };
    // 只在挂载时探测一次；后续刷新按需手动触发，避免无源码环境下反复起子进程。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const check = async () => {
    setChecking(true);
    setNote("");
    try {
      const next = await window.lunac?.getSelfUpdateStatus?.(sourceDirDraft || undefined);
      applySnapshot(next ?? null);
      setNote(next?.hasUpdate ? "检测到可热更新改动" : "源码与运行态一致");
    } catch {
      setNote("检测失败");
    } finally {
      setChecking(false);
    }
  };

  const bind = async (dir: string | null) => {
    setBinding(true);
    setNote("");
    try {
      const next = await window.lunac?.setSelfUpdateSourceDir?.(dir);
      applySnapshot(next ?? null);
      setNote(next?.found ? "已绑定源码目录" : "未找到合法源码仓库");
    } catch {
      setNote("绑定失败");
    } finally {
      setBinding(false);
    }
  };

  const runUpdate = async () => {
    setRunning(true);
    setNote("");
    try {
      const receipt = await window.lunac?.triggerSelfHotUpdate?.();
      if (receipt?.snapshot) {
        setSnapshot(receipt.snapshot);
      }
      if (!receipt?.ok) {
        setNote("一键热更新未完成");
      } else if (receipt.needsRestartForMain) {
        setNote("前端与后端已热切；主进程改动需重启 Lunac 才生效");
      } else {
        setNote("已推送，空闲时自动生效");
      }
    } catch {
      setNote("一键热更新失败");
    } finally {
      setRunning(false);
    }
  };

  const found = snapshot?.found ?? false;
  const tiers = snapshot?.tiers ?? null;
  const badges = selfUpdateTierBadges(tiers);
  const busy = running || checking || binding;
  const phase = snapshot?.phase ?? "idle";
  const logTail = (snapshot?.logTail ?? []).slice(-8);

  return (
    <section className="lunac-self-update" aria-label="本地源码自更新">
      <div className="lunac-settings-section-bar">
        <span>本地源码自更新</span>
        {snapshot?.running ? (
          <span className="lunac-settings-section-bar__count">
            {selfUpdatePhaseLabel(phase)}
          </span>
        ) : null}
      </div>
      <div className="lunac-self-update__row">
        <label className="lunac-self-update__field">
          <span className="lunac-settings-row__label">源码目录</span>
          <input
            className="lunac-settings-input lunac-self-update__input"
            type="text"
            value={sourceDirDraft}
            placeholder="自动探测，也可手动输入源码仓库路径"
            spellCheck={false}
            onChange={(event) => setSourceDirDraft(event.target.value)}
          />
        </label>
        <div className="lunac-settings-toolbar">
          <button
            type="button"
            className="lunac-settings-button"
            disabled={busy || !sourceDirDraft.trim()}
            onClick={() => void bind(sourceDirDraft.trim())}
          >
            绑定
          </button>
          <button
            type="button"
            className="lunac-settings-button"
            disabled={busy || !found}
            onClick={() => void bind(null)}
          >
            清空
          </button>
        </div>
      </div>
      {found ? (
        <p className="lunac-settings-hint">
          已绑定 {snapshot?.sourceDir}　当前运行版本 {snapshot?.currentVersion || "—"}　源码提交{" "}
          {snapshot?.sourceCommit || "—"}
          {snapshot?.dirty ? "（工作树有未提交改动）" : ""}
        </p>
      ) : (
        <p className="lunac-settings-hint">未检测到本地源码仓库，可手动指定或忽略。</p>
      )}
      <div className="lunac-self-update__badges">
        <span className="lunac-self-update__status" data-phase={phase}>
          状态：{running ? "编译热推中" : selfUpdatePhaseLabel(phase)}
        </span>
        {badges.map((label) => (
          <span key={label} className="lunac-self-update__badge">
            {label}
          </span>
        ))}
        {snapshot?.hasUpdate ? (
          <span className="lunac-self-update__badge" data-kind="update">
            有新改动
          </span>
        ) : null}
      </div>
      <div className="lunac-settings-toolbar">
        <button
          type="button"
          className="lunac-settings-button"
          data-testid="self-update-check-btn"
          disabled={busy}
          onClick={() => void check()}
        >
          {checking ? "检测中..." : "检测更新"}
        </button>
        <button
          type="button"
          className="lunac-settings-button lunac-settings-button--primary"
          data-testid="self-update-run-btn"
          disabled={busy || !found || !snapshot?.hasUpdate}
          onClick={() => void runUpdate()}
        >
          {running ? "编译热推中..." : "一键编译并热更新"}
        </button>
        {note ? (
          <span className="lunac-mind-status" role="status">
            {note}
          </span>
        ) : null}
      </div>
      {logTail.length > 0 ? (
        <pre className="lunac-self-update__log" aria-label="构建日志尾部">
          {logTail.join("\n")}
        </pre>
      ) : null}
      {snapshot?.lastError ? (
        <p className="lunac-settings-hint">上次失败：{snapshot.lastError}</p>
      ) : null}
    </section>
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
  onReindex,
  onDistill,
  onReflectPolicies,
  onReviewPolicy,
  onRefresh,
  onToggleSelfBootstrap,
  onToggleAutoPopup,
}: MindGraphPaneProps) {
  const [internalStatus, setInternalStatus] = useState("pending");
  const [hidden, setHidden] = useState<string[]>([]);
  const [bootstrap, setBootstrap] = useState(selfBootstrapEnabled);
  const [autoPopup, setAutoPopup] = useState(autoPopupEnabled);
  const [reindexing, setReindexing] = useState(false);
  const [distilling, setDistilling] = useState(false);
  const [distillNote, setDistillNote] = useState("");
  const [statusNote, setStatusNote] = useState("");

  useEffect(() => setBootstrap(selfBootstrapEnabled), [selfBootstrapEnabled]);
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
  const pendingCount = stats.pendingProposals ?? proposals.filter((item) => item.status === "pending" || !item.status).length;

  const visible = useMemo(() => {
    return proposals.filter((proposal) => {
      if (hidden.includes(proposal.id)) {
        return false;
      }
      if (activeStatus === "all" || !proposal.status) {
        return true;
      }
      return proposal.status === activeStatus;
    });
  }, [activeStatus, hidden, proposals]);

  const switchFilter = (status: string) => {
    if (proposalStatus === undefined) {
      setInternalStatus(status);
    }
    onProposalStatusChange?.(status);
  };

  const decide = (id: string, approve: boolean) => {
    setHidden((current) => [...current, id]);
    if (approve) {
      onApprove?.(id);
    } else {
      onReject?.(id);
    }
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

  return (
    <section className="lunac-settings-pane" aria-label="认知与演进">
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
          <strong>{pendingCount}</strong>
          <span>待审提案</span>
        </div>
      </div>
      <div className="lunac-mind-backend">
        模型 {embedding.model || "—"}　后端 {embedding.backend || "—"}　维度 {embedding.dim ?? "—"}
      </div>
      <div className="lunac-settings-toolbar">
        <button type="button" className="lunac-settings-button" disabled={reindexing} onClick={() => void reindex()}>
          {reindexing ? "重建中…" : "重建向量索引"}
        </button>
        <button type="button" className="lunac-settings-button" onClick={onRefresh}>
          刷新
        </button>
        {statusNote ? (
          <span className="lunac-mind-status" role="status">
            {statusNote}
          </span>
        ) : null}
      </div>
      <p className="lunac-settings-hint">
        {nodes === 0
          ? "暂无认知节点，启用自举或积累对话后将自动构建向量索引。"
          : "全部节点都带当前模型的向量，混合检索完整生效。"}
      </p>

      <div className="lunac-settings-section-bar">
        <span>人类主权提案审批</span>
        <span className="lunac-settings-section-bar__count">{pendingCount} 待审</span>
      </div>
      <div className="lunac-settings-toolbar">
        <button
          type="button"
          className="lunac-settings-button"
          data-testid="mind-distill-btn"
          disabled={distilling}
          onClick={() => void distill()}
        >
          {distilling ? "提炼中..." : "从近期会话提炼建议"}
        </button>
        {distillNote ? (
          <span className="lunac-mind-status" role="status">
            {distillNote}
          </span>
        ) : null}
      </div>
      <div className="lunac-mind-filters" role="group" aria-label="提案筛选">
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

      {visible.length === 0 ? (
        <div className="lunac-settings-empty">暂无提案</div>
      ) : (
        <ul className="lunac-mind-proposal-list" aria-label="提案列表">
          {visible.map((proposal) => {
            const structured = isStructured(proposal);
            const statsRow = diffStats(proposal);
            return (
              <li key={proposal.id} className="lunac-mind-proposal-card">
                <div className="lunac-mind-proposal-card__title">{proposal.title}</div>
                <div className="lunac-mind-proposal-card__meta">
                  <span>类型 {proposal.kind || "semantic"}</span>
                  <span>作用域 {proposal.scope || "global"}</span>
                  <span>惊讶度 {Math.round(Math.max(0, Math.min(1, proposal.surprise ?? proposal.novelty ?? 0)) * 100) / 100}</span>
                  {structured ? <span>+{statsRow.added}/-{statsRow.removed}</span> : null}
                </div>
                {proposal.body || proposal.summary ? (
                  <p className="lunac-mind-proposal-card__body">{proposal.body || proposal.summary}</p>
                ) : null}
                {structured ? (
                  <details className="lunac-mind-proposal-card__diff">
                    <summary>查看差异（{proposal.targetPath || "mind://proposal"}）</summary>
                    <pre>
                      {proposal.beforeText ? `- ${proposal.beforeText}\n` : ""}
                      {proposal.afterText ? `+ ${proposal.afterText}` : ""}
                    </pre>
                    {proposal.rationale ? <p>{proposal.rationale}</p> : null}
                  </details>
                ) : proposal.rationale ? (
                  <p className="lunac-mind-proposal-card__body">{proposal.rationale}</p>
                ) : null}
                <div className="lunac-mind-proposal-card__actions">
                  <button type="button" className="lunac-settings-button" onClick={() => decide(proposal.id, true)}>
                    批准
                  </button>
                  <button
                    type="button"
                    className="lunac-settings-button lunac-settings-button--danger"
                    onClick={() => decide(proposal.id, false)}
                  >
                    拒绝
                  </button>
                  <span className="lunac-mind-proposal-card__novelty">{noveltyPercent(proposal)}% 新颖</span>
                </div>
              </li>
            );
          })}
        </ul>
      )}
      <p className="lunac-settings-hint">批准会把提案原子晋升为活跃认知节点；拒绝只改状态，不留残余边。</p>

      <LearnedPolicySection
        policies={policies}
        onReflectPolicies={onReflectPolicies}
        onReviewPolicy={onReviewPolicy}
      />

      <div className="lunac-settings-section-bar">
        <span>自举演进模式（实验性，默认关闭）</span>
      </div>
      <label className="lunac-settings-open-row">
        <span className="lunac-settings-row__label">
          自举演进模式
          <span className="lunac-settings-open-row__desc">
            默认关闭；开启后才会接入自诊断与迭代钩子，任何变更仍走人类审批。
          </span>
        </span>
        <span className="lunac-switch" data-checked={bootstrap ? "true" : "false"}>
          <input
            type="checkbox"
            aria-label="自举演进"
            checked={bootstrap}
            onChange={(event) => {
              setBootstrap(event.target.checked);
              onToggleSelfBootstrap?.(event.target.checked);
            }}
          />
          <span className="lunac-switch__thumb" />
        </span>
      </label>
      <label className="lunac-settings-open-row">
        <span className="lunac-settings-row__label">
          自动弹出通知浮窗
          <span className="lunac-settings-open-row__desc">
            关闭后不再弹出顶部 3 秒浮窗，后台仍静默记录。
          </span>
        </span>
        <span className="lunac-switch" data-checked={autoPopup ? "true" : "false"}>
          <input
            type="checkbox"
            aria-label="自动弹出通知浮窗"
            checked={autoPopup}
            onChange={(event) => {
              setAutoPopup(event.target.checked);
              onToggleAutoPopup?.(event.target.checked);
            }}
          />
          <span className="lunac-switch__thumb" />
        </span>
      </label>
      <p className="lunac-settings-hint">关闭时，AI 只能通过人类主权提案改变自身认知结构。</p>

      <SelfSourceUpdateCard />
    </section>
  );
}
