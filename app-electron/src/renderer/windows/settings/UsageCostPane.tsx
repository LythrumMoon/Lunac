/**
 * Usage & cost pane (Batch 3B).
 *
 * Everything is derived from the real `lunac_core::usage` day buckets returned by
 * `/api/ai/usage`: KPI cards, per-day table and estimated cost computed against
 * `pricing.json` (yuan per million tokens).
 */

import { useEffect, useMemo, useRef, useState } from "react";

export interface UsageModelTotals {
  model: string;
  source?: string;
  turns?: number;
  requests?: number;
  input?: number;
  output?: number;
  cacheRead?: number;
  cacheCreate?: number;
}

export interface UsageDay {
  date: string;
  turns?: number;
  requests?: number;
  input?: number;
  output?: number;
  cacheRead?: number;
  cacheCreate?: number;
  models?: UsageModelTotals[];
}

export interface PricingState {
  path?: string;
  text?: string;
  pendingPath?: string;
  pendingText?: string;
}

export type UsageRange = "today" | "7d" | "30d";

export interface UsageCostPaneProps {
  days?: UsageDay[];
  pricing?: PricingState;
  range?: UsageRange;
  onRangeChange?: (range: UsageRange) => void;
  modelFilter?: string;
  onModelFilterChange?: (model: string) => void;
  onUpdatePricing?: () => void | Promise<void>;
  onAgentPricing?: () => void | Promise<void>;
  onOpenPricing?: () => void;
}

interface PriceRow {
  input: number;
  cache_read: number;
  cache_write: number;
  output: number;
}

const RANGES: ReadonlyArray<{ id: UsageRange; label: string }> = [
  { id: "today", label: "今天" },
  { id: "7d", label: "近 7 天" },
  { id: "30d", label: "近 30 天" },
];

const EMPTY_DAYS: UsageDay[] = [];

function asNumber(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) ? value : 0;
}

function parsePricing(text: string | undefined): Record<string, PriceRow> {
  if (!text) {
    return {};
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    return {};
  }
  if (!parsed || typeof parsed !== "object") {
    return {};
  }
  const models = (parsed as { models?: unknown }).models;
  if (!models || typeof models !== "object") {
    return {};
  }
  const rows: Record<string, PriceRow> = {};
  for (const [name, value] of Object.entries(models as Record<string, unknown>)) {
    if (!value || typeof value !== "object") {
      continue;
    }
    const entry = value as Record<string, unknown>;
    rows[name] = {
      input: asNumber(entry.input),
      cache_read: asNumber(entry.cache_read),
      cache_write: asNumber(entry.cache_write),
      output: asNumber(entry.output),
    };
  }
  return rows;
}

function priceFor(rows: Record<string, PriceRow>, model: string): PriceRow | undefined {
  if (rows[model]) {
    return rows[model];
  }
  const lower = model.toLowerCase();
  const key = Object.keys(rows).find((name) => {
    const candidate = name.toLowerCase();
    return candidate.includes(lower) || lower.includes(candidate);
  });
  return key ? rows[key] : undefined;
}

function formatPercent(value: number): string {
  if (!Number.isFinite(value) || value <= 0) {
    return "—";
  }
  return `${Math.round(value)}%`;
}

function formatMoney(value: number): string {
  return `¥${value.toFixed(2)}`;
}

export function UsageCostPane({
  days = EMPTY_DAYS,
  pricing = {},
  range,
  onRangeChange,
  modelFilter = "",
  onModelFilterChange,
  onUpdatePricing,
  onAgentPricing,
  onOpenPricing,
}: UsageCostPaneProps) {
  const [internalRange, setInternalRange] = useState<UsageRange>("today");
  const [updating, setUpdating] = useState(false);
  const [message, setMessage] = useState("");
  const [modelOpen, setModelOpen] = useState(false);
  const modelRef = useRef<HTMLDivElement | null>(null);
  const activeRange = range ?? internalRange;

  useEffect(() => {
    if (!modelOpen) {
      return;
    }
    const onPointerDown = (event: MouseEvent) => {
      if (!modelRef.current?.contains(event.target as Node)) {
        setModelOpen(false);
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setModelOpen(false);
      }
    };
    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [modelOpen]);

  const pricingRows = useMemo(() => parsePricing(pricing.text), [pricing.text]);
  const priceCount = Object.keys(pricingRows).length;

  const models = useMemo(() => {
    const seen = new Set<string>();
    for (const day of days) {
      for (const model of day.models ?? []) {
        if (model.model) {
          seen.add(model.model);
        }
      }
    }
    return Array.from(seen).sort();
  }, [days]);

  const filteredDays = useMemo(() => {
    if (!modelFilter) {
      return days;
    }
    return days.map((day) => ({
      ...day,
      models: (day.models ?? []).filter((model) => model.model === modelFilter),
    }));
  }, [days, modelFilter]);

  const totals = useMemo(() => {
    let requests = 0;
    let output = 0;
    let read = 0;
    let input = 0;
    let cost = 0;
    for (const day of filteredDays) {
      for (const model of day.models ?? []) {
        requests += asNumber(model.requests) || asNumber(model.turns);
        output += asNumber(model.output);
        read += asNumber(model.cacheRead);
        input += asNumber(model.input);
        const price = priceFor(pricingRows, model.model);
        if (price) {
          cost +=
            (asNumber(model.input) * price.input +
              asNumber(model.cacheRead) * price.cache_read +
              asNumber(model.cacheCreate) * price.cache_write +
              asNumber(model.output) * price.output) /
            1_000_000;
        }
      }
    }
    return { requests, output, read, input, cost };
  }, [filteredDays, pricingRows]);

  const totalTokens = totals.read + totals.input;
  const hitRate = totalTokens > 0 ? (totals.read / totalTokens) * 100 : 0;

  const switchRange = (next: UsageRange) => {
    if (range === undefined) {
      setInternalRange(next);
    }
    onRangeChange?.(next);
  };

  const runUpdate = async (agent: boolean) => {
    setUpdating(true);
    setMessage("");
    try {
      if (agent) {
        await onAgentPricing?.();
      } else {
        await onUpdatePricing?.();
      }
      setMessage("价格更新已提交");
    } catch (error) {
      setMessage(error instanceof Error ? error.message : "价格更新失败");
    } finally {
      setUpdating(false);
    }
  };

  return (
    <section className="lunac-settings-pane" aria-label="用量与成本">
      <div className="lunac-settings-toolbar lunac-settings-toolbar--wrap">
        <div className="lunac-dropdown" ref={modelRef}>
          <button
            type="button"
            className="lunac-dropdown__trigger"
            aria-label="模型筛选"
            aria-haspopup="listbox"
            aria-expanded={modelOpen}
            onClick={() => setModelOpen((value) => !value)}
          >
            <span>{modelFilter || "全部模型"}</span>
            <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <path d="M6 9l6 6 6-6" />
            </svg>
          </button>
          {modelOpen ? (
            <ul className="lunac-dropdown__menu" role="listbox" aria-label="模型筛选">
              {["", ...models].map((model) => {
                const label = model || "全部模型";
                const active = model === modelFilter;
                return (
                  <li
                    key={label}
                    role="option"
                    aria-selected={active}
                    tabIndex={0}
                    className="lunac-dropdown__option"
                    data-active={active ? "true" : "false"}
                    onClick={() => {
                      onModelFilterChange?.(model);
                      setModelOpen(false);
                    }}
                    onKeyDown={(event) => {
                      if (event.key === "Enter" || event.key === " ") {
                        event.preventDefault();
                        onModelFilterChange?.(model);
                        setModelOpen(false);
                      }
                    }}
                  >
                    {label}
                  </li>
                );
              })}
            </ul>
          ) : null}
        </div>
        <span className="lunac-settings-badge lunac-settings-badge--ok">
          价格表已就绪 {priceCount} 个模型
        </span>
        <button type="button" className="lunac-settings-button" onClick={onOpenPricing}>
          打开 pricing.json
        </button>
        <button
          type="button"
          className="lunac-settings-button"
          disabled={updating}
          onClick={() => void runUpdate(false)}
        >
          更新价格（静默）
        </button>
        <button
          type="button"
          className="lunac-settings-button"
          disabled={updating}
          onClick={() => void runUpdate(true)}
        >
          更新价格（让 agent 抓官方定价页）
        </button>
        <span className="lunac-settings-pane__spacer" />
        <div className="lunac-usage-range" role="group" aria-label="时间范围">
          {RANGES.map((entry) => (
            <button
              key={entry.id}
              type="button"
              className="lunac-usage-range__button"
              data-active={activeRange === entry.id ? "true" : "false"}
              aria-pressed={activeRange === entry.id}
              onClick={() => switchRange(entry.id)}
            >
              {entry.label}
            </button>
          ))}
        </div>
      </div>

      <div className="lunac-usage-kpis">
        <div className="lunac-usage-kpi" role="region" aria-label="缓存命中率">
          <span className="lunac-usage-kpi__label">缓存命中率</span>
          <span className="lunac-usage-kpi__value">{formatPercent(hitRate)}</span>
          <span className="lunac-usage-kpi__hint">
            {totals.read} / {totalTokens}
          </span>
        </div>
        <div className="lunac-usage-kpi" role="region" aria-label="请求次数">
          <span className="lunac-usage-kpi__label">请求次数</span>
          <span className="lunac-usage-kpi__value">{totals.requests}</span>
          <span className="lunac-usage-kpi__hint">次提问</span>
        </div>
        <div className="lunac-usage-kpi" role="region" aria-label="总输出">
          <span className="lunac-usage-kpi__label">总输出</span>
          <span className="lunac-usage-kpi__value">{totals.output}</span>
          <span className="lunac-usage-kpi__hint">token</span>
        </div>
        <div className="lunac-usage-kpi" role="region" aria-label="估算成本">
          <span className="lunac-usage-kpi__label">估算成本</span>
          <span className="lunac-usage-kpi__value">{formatMoney(totals.cost)}</span>
          <span className="lunac-usage-kpi__hint">按 pricing.json 计算</span>
        </div>
      </div>

      <div className="lunac-usage-table-wrap">
        <table className="lunac-usage-table">
          <thead>
            <tr>
              <th>时间</th>
              <th>请求</th>
              <th>命中率</th>
              <th>命中 / 未命中</th>
              <th>输出</th>
              <th>输出 / 请求</th>
              <th>金额</th>
            </tr>
          </thead>
          <tbody>
            {filteredDays.length === 0 ? (
              <tr>
                <td colSpan={7} className="lunac-usage-table__empty">
                  这段时间没有用量记录。
                </td>
              </tr>
            ) : (
              filteredDays.map((day) => {
                let requests = 0;
                let read = 0;
                let input = 0;
                let output = 0;
                let cost = 0;
                for (const model of day.models ?? []) {
                  requests += asNumber(model.requests) || asNumber(model.turns);
                  read += asNumber(model.cacheRead);
                  input += asNumber(model.input);
                  output += asNumber(model.output);
                  const price = priceFor(pricingRows, model.model);
                  if (price) {
                    cost +=
                      (asNumber(model.input) * price.input +
                        asNumber(model.cacheRead) * price.cache_read +
                        asNumber(model.cacheCreate) * price.cache_write +
                        asNumber(model.output) * price.output) /
                      1_000_000;
                  }
                }
                const dayHit = read + input > 0 ? (read / (read + input)) * 100 : 0;
                return (
                  <tr key={day.date}>
                    <td>{day.date}</td>
                    <td>{requests}</td>
                    <td>{formatPercent(dayHit)}</td>
                    <td>
                      {read} / {input}
                    </td>
                    <td>{output}</td>
                    <td>{requests > 0 ? Math.round(output / requests) : "—"}</td>
                    <td>{formatMoney(cost)}</td>
                  </tr>
                );
              })
            )}
          </tbody>
          <tfoot>
            <tr className="lunac-usage-table__total">
              <td>合计</td>
              <td>{totals.requests}</td>
              <td>{formatPercent(hitRate)}</td>
              <td>
                {totals.read} / {totals.input}
              </td>
              <td>{totals.output}</td>
              <td>
                {totals.requests > 0 ? Math.round(totals.output / totals.requests) : "—"}
              </td>
              <td>{formatMoney(totals.cost)}</td>
            </tr>
          </tfoot>
        </table>
      </div>

      <p className="lunac-settings-note">
        价格表 {pricing.path ?? "config/pricing.json"}
        {message ? <span className="lunac-usage-message"> · {message}</span> : null}
      </p>
    </section>
  );
}
