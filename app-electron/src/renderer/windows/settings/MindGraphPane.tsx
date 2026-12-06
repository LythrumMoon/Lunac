/**
 * Cognitive Graph pane (EM-16 / VP-10): Human Sovereignty proposal approval
 * with a compact proposal list, an independent dual-pane diff review panel,
 * embedding stats/reindex and a default-OFF self-bootstrap toggle.
 */

import { useState } from "react";

import type { MonacoLoader } from "../preview/MonacoFileView";
import { MonacoDiffView, computeLineDiff } from "../preview/MonacoDiffView";

export interface MindProposal {
  id: string;
  title: string;
  summary?: string;
  severity?: "critical" | "warning" | "info";
  targetPath?: string;
  beforeText?: string;
  afterText?: string;
  rationale?: string;
  sourceExcerpt?: string;
  novelty?: number;
  surprise?: number;
  status?: string;
}

export interface MindGraphPaneProps {
  proposals?: MindProposal[];
  embedding?: { nodes: number; edges: number; coverage: number };
  selfBootstrapEnabled?: boolean;
  monacoLoader?: MonacoLoader | null;
  onApprove?: (id: string, editedText?: string) => void;
  onReject?: (id: string) => void;
  onReindex?: () => void | Promise<void>;
  onToggleSelfBootstrap?: (enabled: boolean) => void;
}

function isStructured(proposal: MindProposal): boolean {
  return (
    proposal.targetPath !== undefined ||
    proposal.beforeText !== undefined ||
    proposal.afterText !== undefined ||
    proposal.sourceExcerpt !== undefined ||
    proposal.rationale !== undefined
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
  embedding = { nodes: 0, edges: 0, coverage: 0 },
  selfBootstrapEnabled = false,
  monacoLoader,
  onApprove,
  onReject,
  onReindex,
  onToggleSelfBootstrap,
}: MindGraphPaneProps) {
  const [pending, setPending] = useState(proposals);
  const [selectedId, setSelectedId] = useState<string | null>(
    () => proposals.find(isStructured)?.id ?? null,
  );
  const [leftView, setLeftView] = useState<"target" | "source">("target");
  const [tweaking, setTweaking] = useState(false);
  const [draft, setDraft] = useState("");
  const [bootstrap, setBootstrap] = useState(selfBootstrapEnabled);
  const [reindexing, setReindexing] = useState(false);
  const [status, setStatus] = useState("");

  const selected = pending.find((proposal) => proposal.id === selectedId) ?? null;

  const decide = (id: string, approve: boolean) => {
    setPending((current) => current.filter((proposal) => proposal.id !== id));
    if (selectedId === id) {
      setSelectedId(null);
      setTweaking(false);
    }
    if (approve) {
      onApprove?.(id);
    } else {
      onReject?.(id);
    }
  };

  const selectProposal = (proposal: MindProposal) => {
    setSelectedId(proposal.id);
    setLeftView("target");
    setTweaking(false);
    setDraft(proposal.afterText ?? "");
  };

  const approveSelected = (editedText?: string) => {
    if (!selected) {
      return;
    }
    const id = selected.id;
    setPending((current) => current.filter((proposal) => proposal.id !== id));
    setSelectedId(null);
    setTweaking(false);
    onApprove?.(id, editedText);
  };

  const reindex = async () => {
    setReindexing(true);
    setStatus("");
    try {
      await onReindex?.();
      setStatus("嵌入已重建");
    } catch {
      setStatus("重建失败");
    } finally {
      setReindexing(false);
    }
  };

  return (
    <section className="lunac-settings-pane" aria-label="认知与演进">
      <header className="lunac-settings-pane__head">
        <h2>认知与演进</h2>
      </header>
      <div className="lunac-settings-pane__body">
        <section className="lunac-settings-section">
          <h3>认知图谱</h3>
          <div className="lunac-mind-stats">
            <div>
              <strong>{embedding.nodes}</strong>
              <span>节点</span>
            </div>
            <div>
              <strong>{embedding.edges}</strong>
              <span>边</span>
            </div>
            <div>
              <strong>{Math.round(embedding.coverage * 100)}%</strong>
              <span>向量覆盖率</span>
            </div>
          </div>
          <button
            type="button"
            className="lunac-settings-button"
            disabled={reindexing}
            onClick={() => void reindex()}
          >
            {reindexing ? "重建中…" : "重建嵌入"}
          </button>
          {status ? (
            <span className="lunac-mind-status" role="status">
              {status}
            </span>
          ) : null}
        </section>

        <section className="lunac-settings-section">
          <h3>人类主权提案</h3>
          {pending.length === 0 ? (
            <div className="lunac-settings-empty">暂无待审批提案</div>
          ) : (
            <ul className="lunac-settings-list lunac-mind-proposals">
              {pending.map((proposal) => {
                const stats = diffStats(proposal);
                return (
                  <li
                    key={proposal.id}
                    className="lunac-mind-proposal"
                    data-severity={proposal.severity ?? "info"}
                    data-selected={selectedId === proposal.id ? "true" : "false"}
                  >
                    <button
                      type="button"
                      className="lunac-mind-proposal__main"
                      aria-label={`审阅提案 ${proposal.title}`}
                      onClick={() => selectProposal(proposal)}
                    >
                      <span className="lunac-settings-row__title">{proposal.title}</span>
                      <span className="lunac-mind-proposal__meta">
                        <span
                          className="lunac-mind-proposal__path"
                          title={proposal.targetPath ?? ""}
                        >
                          {proposal.targetPath || "mind://pending"}
                        </span>
                        <span className="lunac-mind-proposal__diff">
                          +{stats.added}/-{stats.removed}
                        </span>
                        <span className="lunac-mind-proposal__novelty">
                          {noveltyPercent(proposal)}% 新颖
                        </span>
                      </span>
                    </button>
                    <button
                      type="button"
                      className="lunac-settings-button"
                      onClick={() => decide(proposal.id, true)}
                    >
                      批准
                    </button>
                    <button
                      type="button"
                      className="lunac-settings-button lunac-settings-button--danger"
                      onClick={() => decide(proposal.id, false)}
                    >
                      拒绝
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
        </section>

        {selected && isStructured(selected) ? (
          <section
            className="lunac-mind-review"
            aria-label="提案差异审阅"
            data-testid="mind-review-panel"
          >
            <header className="lunac-mind-review__head">
              <h3>{selected.title}</h3>
              <div className="lunac-mind-review__switch" role="group" aria-label="左侧内容">
                <button
                  type="button"
                  aria-pressed={leftView === "target"}
                  data-active={leftView === "target" ? "true" : "false"}
                  onClick={() => setLeftView("target")}
                >
                  目标规则
                </button>
                <button
                  type="button"
                  aria-pressed={leftView === "source"}
                  data-active={leftView === "source" ? "true" : "false"}
                  onClick={() => setLeftView("source")}
                >
                  来源摘录
                </button>
              </div>
            </header>
            <div className="lunac-mind-review__panes">
              <aside className="lunac-mind-review__left" aria-label="左侧对照">
                <pre>
                  {leftView === "target"
                    ? selected.beforeText || "（无既有目标规则）"
                    : selected.sourceExcerpt || "（无来源摘录）"}
                </pre>
              </aside>
              <div className="lunac-mind-review__right" aria-label="差异建议">
                <MonacoDiffView
                  path={selected.targetPath || selected.id}
                  original={selected.beforeText ?? ""}
                  modified={tweaking ? draft : selected.afterText ?? ""}
                  inline
                  monacoLoader={monacoLoader}
                />
              </div>
            </div>
            {selected.rationale ? (
              <p className="lunac-mind-review__rationale">{selected.rationale}</p>
            ) : null}
            {tweaking ? (
              <textarea
                className="lunac-mind-review__editor"
                aria-label="微调建议"
                value={draft}
                onChange={(event) => setDraft(event.target.value)}
              />
            ) : null}
            <div className="lunac-mind-review__actions">
              <button
                type="button"
                className="lunac-settings-button"
                onClick={() => approveSelected(tweaking ? draft : undefined)}
              >
                {tweaking ? "确认微调" : "采纳写入"}
              </button>
              <button
                type="button"
                className="lunac-settings-button"
                onClick={() => {
                  setDraft(selected.afterText ?? "");
                  setTweaking(true);
                }}
              >
                微调采纳
              </button>
              <button
                type="button"
                className="lunac-settings-button lunac-settings-button--danger"
                onClick={() => decide(selected.id, false)}
              >
                驳回
              </button>
            </div>
          </section>
        ) : null}

        <section className="lunac-settings-section">
          <h3>自举演进</h3>
          <label className="lunac-settings-check">
            <input
              type="checkbox"
              aria-label="自举演进"
              checked={bootstrap}
              onChange={(event) => {
                setBootstrap(event.target.checked);
                onToggleSelfBootstrap?.(event.target.checked);
              }}
            />
            <span>允许 AI 自举演进（默认关闭）</span>
          </label>
          <p className="lunac-settings-hint">
            关闭时，AI 只能通过人类主权提案改变自身认知结构。
          </p>
        </section>
      </div>
    </section>
  );
}
