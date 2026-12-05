/**
 * Cognitive Graph pane (EM-16): Human Sovereignty proposal approval, embedding
 * stats/reindex and a default-OFF self-bootstrap toggle.
 */

import { useState } from "react";

export interface MindProposal {
  id: string;
  title: string;
  summary?: string;
  severity?: "critical" | "warning" | "info";
}

export interface MindGraphPaneProps {
  proposals?: MindProposal[];
  embedding?: { nodes: number; edges: number; coverage: number };
  selfBootstrapEnabled?: boolean;
  onApprove?: (id: string) => void;
  onReject?: (id: string) => void;
  onReindex?: () => void | Promise<void>;
  onToggleSelfBootstrap?: (enabled: boolean) => void;
}

export function MindGraphPane({
  proposals = [],
  embedding = { nodes: 0, edges: 0, coverage: 0 },
  selfBootstrapEnabled = false,
  onApprove,
  onReject,
  onReindex,
  onToggleSelfBootstrap,
}: MindGraphPaneProps) {
  const [pending, setPending] = useState(proposals);
  const [bootstrap, setBootstrap] = useState(selfBootstrapEnabled);
  const [reindexing, setReindexing] = useState(false);
  const [status, setStatus] = useState("");

  const decide = (id: string, approve: boolean) => {
    setPending((current) => current.filter((proposal) => proposal.id !== id));
    if (approve) {
      onApprove?.(id);
    } else {
      onReject?.(id);
    }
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
            <ul className="lunac-settings-list">
              {pending.map((proposal) => (
                <li key={proposal.id} className="lunac-mind-proposal" data-severity={proposal.severity ?? "info"}>
                  <div className="lunac-settings-row__main">
                    <span className="lunac-settings-row__title">{proposal.title}</span>
                    <span className="lunac-settings-row__subtitle">{proposal.summary ?? ""}</span>
                  </div>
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
                </li>
              ))}
            </ul>
          )}
        </section>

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
