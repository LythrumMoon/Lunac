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
  proposalStatus?: string;
  selfBootstrapEnabled?: boolean;
  autoPopupEnabled?: boolean;
  onProposalStatusChange?: (status: string) => void;
  onApprove?: (id: string, editedText?: string) => void;
  onReject?: (id: string) => void;
  onReindex?: () => void | Promise<void>;
  /** 一键从近期会话提炼待审建议；resolve 出的计数用于结果提示。 */
  onDistill?: () => Promise<MindDistillResult>;
  onRefresh?: () => void;
  onToggleSelfBootstrap?: (enabled: boolean) => void;
  onToggleAutoPopup?: (enabled: boolean) => void;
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

export function MindGraphPane({
  proposals = [],
  stats = {},
  embedding = {},
  proposalStatus,
  selfBootstrapEnabled = false,
  autoPopupEnabled = true,
  onProposalStatusChange,
  onApprove,
  onReject,
  onReindex,
  onDistill,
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
    </section>
  );
}
