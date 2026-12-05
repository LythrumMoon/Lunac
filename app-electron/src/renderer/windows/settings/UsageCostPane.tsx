/**
 * Usage & Cost pane (EM-16): wide three-section dashboard plus a silent
 * `pricing.json` update button.
 */

import { useState } from "react";

export interface UsageStats {
  range?: string;
  tokens: number;
  requests: number;
  cost: number;
  currency?: string;
}

export interface ModelCostRow {
  model: string;
  tokens: number;
  cost: number;
}

export interface PricingInfo {
  updatedAt?: string;
  source?: string;
}

export interface UsageCostPaneProps {
  stats?: UsageStats;
  breakdown?: ModelCostRow[];
  pricing?: PricingInfo;
  onUpdatePricing?: () => void | Promise<void>;
}

export function UsageCostPane({
  stats = { tokens: 0, requests: 0, cost: 0 },
  breakdown = [],
  pricing = {},
  onUpdatePricing,
}: UsageCostPaneProps) {
  const [updating, setUpdating] = useState(false);
  const [message, setMessage] = useState("");
  const currency = stats.currency ?? "USD";

  const updatePricing = async () => {
    setUpdating(true);
    setMessage("");
    try {
      await onUpdatePricing?.();
      setMessage("价格表已静默更新");
    } catch {
      setMessage("价格更新失败");
    } finally {
      setUpdating(false);
    }
  };

  return (
    <section className="lunac-settings-pane" aria-label="用量与成本">
      <header className="lunac-settings-pane__head">
        <h2>用量与成本</h2>
        <span className="lunac-settings-pane__spacer" />
        <span className="lunac-settings-badge">{stats.range ?? "今天"}</span>
      </header>
      <div className="lunac-settings-pane__body">
        <div className="lunac-usage-grid">
          <section className="lunac-usage-card" aria-label="用量">
            <h3>用量</h3>
            <div className="lunac-usage-value">{stats.tokens.toLocaleString()} tokens</div>
            <div className="lunac-usage-label">{stats.requests} 次请求</div>
          </section>
          <section className="lunac-usage-card" aria-label="成本">
            <h3>成本</h3>
            <div className="lunac-usage-value">
              {currency} {stats.cost.toFixed(4)}
            </div>
            <ul className="lunac-usage-breakdown">
              {breakdown.map((row) => (
                <li key={row.model}>
                  <span>{row.model}</span>
                  <span>{row.tokens.toLocaleString()} tokens</span>
                  <span>
                    {currency} {row.cost.toFixed(4)}
                  </span>
                </li>
              ))}
            </ul>
          </section>
          <section className="lunac-usage-card" aria-label="价格">
            <h3>价格</h3>
            <div className="lunac-usage-label">
              {pricing.updatedAt ? `更新于 ${pricing.updatedAt}` : "尚未同步价格表"}
            </div>
            <div className="lunac-usage-label">{pricing.source ?? "pricing.json"}</div>
            <button
              type="button"
              className="lunac-settings-button"
              disabled={updating}
              onClick={() => void updatePricing()}
            >
              {updating ? "更新中…" : "静默更新价格"}
            </button>
            {message ? (
              <div className="lunac-usage-message" role="status">
                {message}
              </div>
            ) : null}
          </section>
        </div>
      </div>
    </section>
  );
}
