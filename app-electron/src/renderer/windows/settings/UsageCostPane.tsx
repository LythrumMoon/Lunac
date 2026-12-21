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
  /** 批次 3：`pricing.json` 里是否真的至少配过一个非全 0 的模型。 */
  modelsConfigured?: boolean;
  /** 批次 3：内置参考价表原文（人工整理，非官方实时价）。 */
  referenceText?: string;
  /** 批次 3：参考价的口径说明，界面照它标注。 */
  referenceNote?: string;
}

export type UsageRange = "today" | "7d" | "30d";

export interface UsageCostPaneProps {
  days?: UsageDay[];
  pricing?: PricingState;
  range?: UsageRange;
  onRangeChange?: (range: UsageRange) => void;
  modelFilter?: string;
  onModelFilterChange?: (model: string) => void;
  /** 合并后的单一「更新价格」入口（静默子 Agent 联网核对官方定价）。 */
  onUpdatePricing?: () => void | Promise<void>;
  /** 批次 3：一键把内置**参考价**并入 `pricing.json`（只补缺失模型）。 */
  onFillReferencePricing?: () => void | Promise<void>;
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

/** 更新小弹窗的三个阶段。 */
const UPDATE_STAGES: ReadonlyArray<string> = [
  "扫描已配置模型",
  "静默子 Agent 联网核对官方定价",
  "写入 pricing.json",
];

/** 批次 3：填入内置参考价时的阶段（明确告诉用户这不是联网同步官方价）。 */
const REFERENCE_STAGES: ReadonlyArray<string> = [
  "读取内置参考价表",
  "只补缺失模型，保留手改过的条目",
  "写入 pricing.json",
];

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

/** `true` when a price row actually carries a non-zero unit price. */
function hasValidPrice(row: PriceRow | undefined): boolean {
  return Boolean(
    row &&
      (row.input > 0 || row.cache_read > 0 || row.cache_write > 0 || row.output > 0),
  );
}

/**
 * Batch 11：已配置模型里「还没有有效单价、但内置参考价表里有」的那些名字。
 * 「更新价格」只用它决定要不要补参考价——参考价表里没有的模型补了也是 0。
 */
function missingPricedModels(
  configured: ReadonlyArray<string>,
  rows: Record<string, PriceRow>,
  referenceRows: Record<string, PriceRow>,
): string[] {
  return configured.filter(
    (model) =>
      !hasValidPrice(priceFor(rows, model)) && hasValidPrice(priceFor(referenceRows, model)),
  );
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

function formatUnitPrice(value: number): string {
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
  onFillReferencePricing,
  onOpenPricing,
}: UsageCostPaneProps) {
  const [internalRange, setInternalRange] = useState<UsageRange>("30d");
  const [updating, setUpdating] = useState(false);
  const [updateOpen, setUpdateOpen] = useState(false);
  const [stage, setStage] = useState(0);
  const [updateError, setUpdateError] = useState("");
  /** Batch 11：小弹窗里「已更新 / 已补齐参考价」的结论文案。 */
  const [updateNote, setUpdateNote] = useState("");
  /** 批次 3：弹窗里展示的阶段文案（参考价 / 官方核对两套，不混为一谈）。 */
  const [stages, setStages] = useState<ReadonlyArray<string>>(UPDATE_STAGES);
  const [modelOpen, setModelOpen] = useState(false);
  const modelRef = useRef<HTMLDivElement | null>(null);
  const activeRange = range ?? internalRange;
  /**
   * Batch 11：`runUpdate` 是 async 的，`pricing` 闭包在 `await` 之后已经过期。
   * 用 ref 镜像最新一次渲染的价表，才能判断联网取价之后「还缺哪些模型」。
   */
  const pricingRef = useRef(pricing);
  pricingRef.current = pricing;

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
  /**
   * 批次 3：`pricing.json` 缺失、或里面只有全 0 的 `default` 时，绝不能显示成
   * 「已配好价」——这里独立判一次，供「未配置单价 / 编辑参考价」状态用。
   */
  const modelsConfigured = useMemo(
    () =>
      pricing.modelsConfigured ??
      Object.values(pricingRows).some(
        (row) => row.input > 0 || row.cache_read > 0 || row.cache_write > 0 || row.output > 0,
      ),
    [pricing.modelsConfigured, pricingRows],
  );
  const referenceRows = useMemo(
    () => parsePricing(pricing.referenceText),
    [pricing.referenceText],
  );

  const models = useMemo(() => {
    const seen = new Set<string>();
    for (const day of days) {
      for (const model of day.models ?? []) {
        if (model.model) {
          seen.add(model.model);
        }
      }
    }
    for (const key of Object.keys(pricingRows)) {
      const trimmed = key.trim();
      if (trimmed && trimmed.toLowerCase() !== "default") {
        seen.add(trimmed);
      }
    }
    return Array.from(seen).sort();
  }, [days, pricingRows]);

  const filteredDays = useMemo(() => {
    if (!modelFilter) {
      return days;
    }
    return days.map((day) => ({
      ...day,
      models: (day.models ?? []).filter((model) => model.model === modelFilter),
    }));
  }, [days, modelFilter]);

  /**
   * Batch 11：按当前区间过滤。以前 `range` 只控制分段按钮的高亮，`days`
   * 原样进表，所以「今天」也把 30 天的行全列出来。
   */
  const visibleDays = useMemo(() => {
    const spanDays = activeRange === "today" ? 1 : activeRange === "7d" ? 7 : 30;
    const sorted = [...filteredDays].sort((left, right) =>
      left.date < right.date ? 1 : left.date > right.date ? -1 : 0,
    );
    return sorted.slice(0, spanDays);
  }, [activeRange, filteredDays]);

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

  /**
   * 点「更新价格」：先静默联网取价，再对「已配置模型里仍没有有效单价」的条目
   * 从内置参考价表补齐（只补缺失，绝不覆盖用户手改值），最后在小弹窗里如实
   * 注明「已更新」还是「已补齐参考价」。关掉弹窗也照样跑完。
   *
   * Batch 11：原来的独立「填入参考价」按钮并入这一个入口。
   */
  const runUpdate = async () => {
    if (updating) {
      setUpdateOpen(true);
      return;
    }
    setUpdateOpen(true);
    setUpdateError("");
    setUpdateNote("");
    setStages(UPDATE_STAGES);
    setStage(0);
    setUpdating(true);
    let pricesUpdated = false;
    try {
      await onUpdatePricing?.();
      pricesUpdated = true;
      setStage(UPDATE_STAGES.length);
    } catch (error) {
      setUpdateError(error instanceof Error ? error.message : "更新失败");
    }

    // 联网取价失败或仍有缺口时，用内置参考价补齐缺失模型。
    const latest = pricingRef.current;
    const missing = missingPricedModels(
      models,
      parsePricing(latest.text),
      parsePricing(latest.referenceText),
    );
    if (onFillReferencePricing && missing.length > 0) {
      setStages(REFERENCE_STAGES);
      setStage(1);
      try {
        await onFillReferencePricing();
        setStage(REFERENCE_STAGES.length);
        setUpdateNote(
          pricesUpdated
            ? `已更新线上价格；并把 ${missing.length} 个仍缺单价的模型补齐为内置参考价（人工整理，非官方实时价，可手动改）`
            : `没能取到线上价格；已把 ${missing.length} 个模型补齐为内置参考价（人工整理，非官方实时价，可手动改）`,
        );
      } catch (error) {
        setUpdateNote(
          error instanceof Error ? error.message : "参考价补齐失败",
        );
      }
    } else if (pricesUpdated) {
      setUpdateNote("已更新模型价格");
    }
    setUpdating(false);
  };

  // 阶段进度条：更新中按阶段推进，完成后三格全亮。
  useEffect(() => {
    if (!updating) {
      return;
    }
    const timer = window.setInterval(() => {
      setStage((current) => (current < stages.length - 1 ? current + 1 : current));
    }, 1200);
    return () => window.clearInterval(timer);
  }, [updating, stages.length]);

  const priceDetailRows = Object.entries(pricingRows);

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
                return (
                  <li
                    key={label}
                    role="option"
                    aria-selected={modelFilter === model}
                    className="lunac-dropdown__option"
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
          {priceCount} 个模型
        </span>
        {/* 批次 3：缺失或只有全 0 default 时如实标「未配置单价」，不伪装成已配好价。 */}
        {modelsConfigured ? null : (
          <span
            className="lunac-settings-badge"
            data-testid="usage-pricing-status"
          >
            未配置单价
          </span>
        )}
        {/* Batch 11：独立的「填入参考价」按钮已并入唯一的「更新价格」入口，
            这里不再单列。 */}

        <button
          type="button"
          className="lunac-settings-button"
          data-testid="usage-open-pricing"
          onClick={onOpenPricing}
        >
          打开 pricing.json
        </button>
        <span className="lunac-usage-update-anchor">
          <button
            type="button"
            className="lunac-settings-button"
            data-testid="usage-update-pricing"
            aria-haspopup="dialog"
            aria-expanded={updateOpen}
            data-active={updateOpen ? "true" : "false"}
            disabled={updating}
            onClick={() => void runUpdate()}
          >
            {updating ? "更新中…" : "更新价格"}
          </button>

          {updateOpen ? (
            <div className="lunac-usage-pop" role="dialog" aria-label="更新模型价格">
              <header className="lunac-usage-pop__head">
                <span
                  className="lunac-usage-pop__dot"
                  data-state={updating ? "busy" : updateError ? "error" : "idle"}
                  aria-hidden="true"
                />
                <span className="lunac-usage-pop__title">更新模型价格</span>
                <span className="lunac-settings-pane__spacer" />
                <button
                  type="button"
                  className="lunac-usage-pop__close"
                  aria-label="关闭更新面板"
                  title="关闭"
                  onClick={() => setUpdateOpen(false)}
                >
                  <svg
                    width="12"
                    height="12"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="2"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                    aria-hidden="true"
                  >
                    <path d="M6 6l12 12" />
                    <path d="M18 6L6 18" />
                  </svg>
                </button>
              </header>

              <ol className="lunac-usage-pop__stages" aria-label="更新阶段">
                {stages.map((label, index) => (
                  <li
                    key={label}
                    className="lunac-usage-pop__stage"
                    data-done={index < stage ? "true" : "false"}
                    data-active={index === stage && updating ? "true" : "false"}
                  >
                    <span className="lunac-usage-pop__stage-index">{index + 1}</span>
                    <span className="lunac-usage-pop__stage-label">{label}</span>
                  </li>
                ))}
              </ol>

              {updateError ? (
                <p className="lunac-usage-pop__error" role="alert">
                  {updateError}
                </p>
              ) : null}

              {updateNote ? (
                <p className="lunac-usage-pop__note" data-testid="usage-update-note">
                  {updateNote}
                </p>
              ) : null}

              {!modelsConfigured && Object.keys(referenceRows).length > 0 ? (
                <p className="lunac-usage-pop__note" data-testid="usage-reference-note">
                  {pricing.referenceNote ??
                    "内置参考价（人工整理，非官方实时价，可在定价表里手动改）"}
                </p>
              ) : null}

              <div className="lunac-usage-pop__table-wrap">
                <table className="lunac-usage-pop__table">
                  <thead>
                    <tr>
                      <th>模型</th>
                      <th>输入</th>
                      <th>缓存命中</th>
                      <th>缓存写入</th>
                      <th>输出</th>
                      <th>状态</th>
                    </tr>
                  </thead>
                  <tbody>
                    {priceDetailRows.length === 0 ? (
                      <tr>
                        <td colSpan={6} className="lunac-usage-pop__empty">
                          {updating
                            ? "等待返回价格…"
                            : "还没有价格数据（点「更新价格」会联网取价，缺失的模型自动用内置参考价补齐）"}
                        </td>
                      </tr>
                    ) : (
                      priceDetailRows.map(([name, price]) => (
                        <tr key={name}>
                          <td className="lunac-usage-pop__model">{name}</td>
                          <td>{formatUnitPrice(price.input)}</td>
                          <td>{formatUnitPrice(price.cache_read)}</td>
                          <td>{formatUnitPrice(price.cache_write)}</td>
                          <td>{formatUnitPrice(price.output)}</td>
                          <td className="lunac-usage-pop__status">
                            {updating
                              ? "核对中"
                              : price.input > 0 ||
                                  price.cache_read > 0 ||
                                  price.cache_write > 0 ||
                                  price.output > 0
                                ? "已写入"
                                : "未配置单价"}
                          </td>
                        </tr>
                      ))
                    )}
                  </tbody>
                </table>
              </div>
            </div>
          ) : null}
        </span>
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
          <span className="lunac-usage-kpi__hint">
            按 {priceCount} 个模型价计算
          </span>
        </div>
      </div>

      <div className="lunac-usage-table">
        <table>
          <thead>
            <tr>
              <th>日期</th>
              <th>请求</th>
              <th>命中率</th>
              <th>命中 / 未命中</th>
              <th>输出</th>
              <th>输出 / 请求</th>
              <th>金额</th>
            </tr>
          </thead>
          <tbody>
            {visibleDays.length === 0 ? (
              <tr>
                <td colSpan={7} className="lunac-usage-table__empty">
                  这段时间没有用量记录。
                  {/* Batch 11：今天没记录时给一条轻量出口，不用回顶部再点分段。 */}
                  {activeRange === "today" ? (
                    <button
                      type="button"
                      className="lunac-usage-table__empty-action"
                      data-testid="usage-view-30d"
                      onClick={() => switchRange("30d")}
                    >
                      查看近 30 天
                    </button>
                  ) : null}
                </td>
              </tr>
            ) : (
              visibleDays.map((day) => {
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
    </section>
  );
}
