/**
 * M10「分级路由与容灾」配置区。
 *
 * 三档模型槽位、有序容灾降级链与会话硬预算共用 `GET/POST /api/ai/models` 的
 * `routing` 字段，落盘到 `config/ai/routing.json`。所有选择器都是自绘按钮 +
 * listbox（WebView2 不渲染原生 select 弹层）。
 */

import { useEffect, useRef, useState } from "react";

import {
  DaemonClient,
  type ModelRoutingConfig,
  type RoutingTierId,
} from "../../api/daemonClient";
import type { DaemonHandshake } from "../../api/types";
import type { ModelProfile } from "./modelPresets";

export interface RoutingPaneProps {
  models?: ModelProfile[];
  onSaved?: (config: ModelRoutingConfig) => void;
}

interface ModelOption {
  id: string;
  label: string;
  meta: string;
}

interface TierDefinition {
  id: RoutingTierId;
  label: string;
  hint: string;
}

const TIER_DEFINITIONS: readonly TierDefinition[] = [
  { id: "fast", label: "轻快档", hint: "摘要、标题生成、只读轻研究" },
  { id: "balanced", label: "均衡档", hint: "常规编码与工具调用" },
  { id: "deep", label: "深度档", hint: "架构规划、硬调试、跨文件重构" },
];

const FOLLOW_CURRENT = "跟随当前模型";

function optionsFrom(models: readonly ModelProfile[]): ModelOption[] {
  const seen = new Set<string>();
  const options: ModelOption[] = [];
  for (const model of models) {
    const id = (model.id ?? "").trim();
    if (!id || seen.has(id)) {
      continue;
    }
    seen.add(id);
    const name = (model.name ?? "").trim();
    const modelId = (model.model ?? "").trim();
    options.push({
      id,
      label: name || modelId || id,
      meta: [model.provider, modelId].filter(Boolean).join(" · "),
    });
  }
  return options;
}

function labelFor(options: readonly ModelOption[], id: string): string {
  if (!id) {
    return FOLLOW_CURRENT;
  }
  return options.find((option) => option.id === id)?.label ?? id;
}

async function resolveClient(): Promise<DaemonClient | null> {
  if (typeof window === "undefined") {
    return null;
  }
  const host = (window as unknown as {
    lunac?: { getDaemon?: () => Promise<DaemonHandshake | null> };
  }).lunac;
  const getDaemon = host?.getDaemon;
  if (typeof getDaemon !== "function") {
    return null;
  }
  try {
    const handshake = await getDaemon();
    return handshake ? new DaemonClient({ handshake }) : null;
  } catch {
    return null;
  }
}

function optionalPositive(raw: string): number | null | "invalid" {
  const trimmed = raw.trim();
  if (!trimmed) {
    return null;
  }
  const value = Number(trimmed);
  return Number.isFinite(value) && value > 0 ? value : "invalid";
}

interface ModelPickerProps {
  label: string;
  value: string;
  options: readonly ModelOption[];
  includeFollow?: boolean;
  placeholder?: string;
  disabled?: boolean;
  onChange: (id: string) => void;
}

function ModelPicker({
  label,
  value,
  options,
  includeFollow = false,
  placeholder,
  disabled = false,
  onChange,
}: ModelPickerProps) {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) {
      return;
    }
    const onPointerDown = (event: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(event.target as Node)) {
        setOpen(false);
      }
    };
    document.addEventListener("mousedown", onPointerDown);
    return () => document.removeEventListener("mousedown", onPointerDown);
  }, [open]);

  const choose = (id: string) => {
    onChange(id);
    setOpen(false);
  };
  const visible = value ? labelFor(options, value) : placeholder ?? FOLLOW_CURRENT;

  return (
    <div className="lunac-dropdown lunac-routing-picker" ref={rootRef}>
      <button
        type="button"
        className="lunac-dropdown__trigger"
        aria-label={label}
        aria-haspopup="listbox"
        aria-expanded={open}
        disabled={disabled}
        onClick={() => setOpen((current) => !current)}
      >
        <span>{visible}</span>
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
          <path d="M6 9l6 6 6-6" />
        </svg>
      </button>
      {open ? (
        <ul className="lunac-dropdown__menu lunac-routing-picker__menu" role="listbox" aria-label={label}>
          {includeFollow ? (
            <li
              role="option"
              aria-label={FOLLOW_CURRENT}
              aria-selected={!value}
              tabIndex={0}
              className="lunac-dropdown__option"
              data-active={!value ? "true" : "false"}
              onClick={() => choose("")}
              onKeyDown={(event) => {
                if (event.key === "Enter" || event.key === " ") {
                  event.preventDefault();
                  choose("");
                }
              }}
            >
              <span className="lunac-routing-option__label">{FOLLOW_CURRENT}</span>
              <span className="lunac-routing-option__meta">不启用该档的显式分流</span>
            </li>
          ) : null}
          {options.map((option) => {
            const active = option.id === value;
            return (
              <li
                key={option.id}
                role="option"
                aria-label={option.label}
                aria-selected={active}
                tabIndex={0}
                className="lunac-dropdown__option"
                data-active={active ? "true" : "false"}
                onClick={() => choose(option.id)}
                onKeyDown={(event) => {
                  if (event.key === "Enter" || event.key === " ") {
                    event.preventDefault();
                    choose(option.id);
                  }
                }}
              >
                <span className="lunac-routing-option__label">{option.label}</span>
                {option.meta ? (
                  <span className="lunac-routing-option__meta">{option.meta}</span>
                ) : null}
              </li>
            );
          })}
        </ul>
      ) : null}
    </div>
  );
}

export function RoutingPane({ models = [], onSaved }: RoutingPaneProps) {
  const [options, setOptions] = useState<ModelOption[]>(() => optionsFrom(models));
  const [tiers, setTiers] = useState<Record<RoutingTierId, string>>({
    fast: "",
    balanced: "",
    deep: "",
  });
  const [chain, setChain] = useState<string[]>([]);
  const [maxCost, setMaxCost] = useState("");
  const [maxTokens, setMaxTokens] = useState("");
  const [configured, setConfigured] = useState(false);
  const [connected, setConnected] = useState(false);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [status, setStatus] = useState<{ kind: "info" | "ok" | "error"; text: string }>({
    kind: "info",
    text: "",
  });
  const clientRef = useRef<DaemonClient | null>(null);

  useEffect(() => {
    setOptions(optionsFrom(models));
  }, [models]);

  const applyConfig = (config: ModelRoutingConfig) => {
    setTiers({
      fast: config.tiers.fast ?? "",
      balanced: config.tiers.balanced ?? "",
      deep: config.tiers.deep ?? "",
    });
    setChain(config.fallbackChain);
    setMaxCost(
      config.budget.maxCostCny === null || config.budget.maxCostCny === undefined
        ? ""
        : String(config.budget.maxCostCny),
    );
    setMaxTokens(
      config.budget.maxTokens === null || config.budget.maxTokens === undefined
        ? ""
        : String(config.budget.maxTokens),
    );
  };

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      const client = await resolveClient();
      if (cancelled) {
        return;
      }
      if (!client) {
        setLoading(false);
        setStatus({ kind: "info", text: "daemon 未连接；仍可编辑，连接后才能保存。" });
        return;
      }
      clientRef.current = client;
      setConnected(true);
      try {
        const snapshot = await client.modelRouting();
        if (cancelled) {
          return;
        }
        applyConfig(snapshot.config);
        setConfigured(snapshot.configured);
      } catch {
        if (!cancelled) {
          setStatus({ kind: "error", text: "读取路由配置失败；保存时会再次校验。" });
        }
      } finally {
        if (!cancelled) {
          setLoading(false);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  const availableForChain = options.filter((option) => !chain.includes(option.id));

  const moveChain = (index: number, delta: number) => {
    setChain((current) => {
      const target = index + delta;
      if (target < 0 || target >= current.length) {
        return current;
      }
      const next = [...current];
      [next[index], next[target]] = [next[target], next[index]];
      return next;
    });
  };

  const save = async () => {
    const client = clientRef.current;
    if (!client) {
      setStatus({ kind: "error", text: "未连接到 daemon，无法保存。" });
      return;
    }
    const cost = optionalPositive(maxCost);
    if (cost === "invalid") {
      setStatus({ kind: "error", text: "单会话金额上限必须大于 0（留空表示不限制）。" });
      return;
    }
    const tokens = optionalPositive(maxTokens);
    if (tokens === "invalid" || (tokens !== null && !Number.isInteger(tokens))) {
      setStatus({ kind: "error", text: "单会话词元上限必须是大于 0 的整数（留空表示不限制）。" });
      return;
    }
    const config: ModelRoutingConfig = {
      tiers: {
        ...(tiers.fast ? { fast: tiers.fast } : {}),
        ...(tiers.balanced ? { balanced: tiers.balanced } : {}),
        ...(tiers.deep ? { deep: tiers.deep } : {}),
      },
      fallbackChain: chain,
      budget: {
        ...(cost === null ? {} : { maxCostCny: cost }),
        ...(tokens === null ? {} : { maxTokens: tokens }),
      },
    };
    setSaving(true);
    setStatus({ kind: "info", text: "正在保存…" });
    try {
      const snapshot = await client.saveModelRouting(config);
      applyConfig(snapshot.config);
      setConfigured(snapshot.configured);
      setStatus({ kind: "ok", text: "已保存，下一回合生效。" });
      onSaved?.(snapshot.config);
    } catch {
      setStatus({
        kind: "error",
        text: "保存失败：请检查所选模型、容灾链与预算上限后重试。",
      });
    } finally {
      setSaving(false);
    }
  };

  return (
    <section className="lunac-routing-pane" aria-label="分级路由与容灾">
      <div className="lunac-routing-pane__head">
        <div className="lunac-routing-pane__intro">
          <h3>分级路由与容灾</h3>
          <p>不同任务走不同档位的模型；主模型不可用时按下面的顺序自动降级。</p>
        </div>
        <span className="lunac-settings-badge" data-connected={connected ? "true" : "false"}>
          {configured ? "已保存配置" : "尚未保存"}
        </span>
      </div>

      <div className="lunac-routing-tiers" role="group" aria-label="三档模型">
        {TIER_DEFINITIONS.map((tier) => (
          <div className="lunac-routing-tier" key={tier.id}>
            <div className="lunac-routing-tier__head">
              <span className="lunac-routing-tier__label">{tier.label}</span>
              <span className="lunac-routing-tier__hint">{tier.hint}</span>
            </div>
            <ModelPicker
              label={`${tier.label}模型`}
              value={tiers[tier.id]}
              options={options}
              includeFollow
              disabled={loading}
              onChange={(id) => setTiers((current) => ({ ...current, [tier.id]: id }))}
            />
          </div>
        ))}
      </div>

      <div className="lunac-routing-section">
        <div className="lunac-routing-section__head">
          <h4>有序容灾降级链</h4>
          <span className="lunac-routing-section__hint">按从上到下的顺序尝试；留空 = 永不切换。</span>
        </div>
        {chain.length === 0 ? (
          <p className="lunac-routing-chain__empty">还没有降级模型。主模型失败时不会自动切换。</p>
        ) : (
          <ol className="lunac-routing-chain" aria-label="容灾降级链">
            {chain.map((id, index) => {
              const label = labelFor(options, id);
              return (
                <li className="lunac-routing-chain__row" key={id}>
                  <span className="lunac-routing-chain__index">{index + 1}</span>
                  <span className="lunac-routing-chain__label">{label}</span>
                  <span className="lunac-routing-chain__actions">
                    <button
                      type="button"
                      className="lunac-icon-button"
                      aria-label={`上移 ${label}`}
                      title="上移"
                      disabled={index === 0}
                      onClick={() => moveChain(index, -1)}
                    >
                      <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                        <path d="M6 15l6-6 6 6" />
                      </svg>
                    </button>
                    <button
                      type="button"
                      className="lunac-icon-button"
                      aria-label={`下移 ${label}`}
                      title="下移"
                      disabled={index === chain.length - 1}
                      onClick={() => moveChain(index, 1)}
                    >
                      <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                        <path d="M6 9l6 6 6-6" />
                      </svg>
                    </button>
                    <button
                      type="button"
                      className="lunac-icon-button lunac-icon-button--danger"
                      aria-label={`移除 ${label}`}
                      title="从降级链移除"
                      onClick={() => setChain((current) => current.filter((entry) => entry !== id))}
                    >
                      <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                        <path d="M5 12h14" />
                      </svg>
                    </button>
                  </span>
                </li>
              );
            })}
          </ol>
        )}
        {availableForChain.length > 0 ? (
          <div className="lunac-routing-chain__add">
            <span>添加降级模型</span>
            <ModelPicker
              label="添加降级模型"
              value=""
              options={availableForChain}
              placeholder="选择一个模型"
              onChange={(id) => {
                if (id) {
                  setChain((current) => (current.includes(id) ? current : [...current, id]));
                }
              }}
            />
          </div>
        ) : (
          <p className="lunac-routing-chain__empty">已把全部已保存模型加入降级链。</p>
        )}
      </div>

      <div className="lunac-routing-section">
        <div className="lunac-routing-section__head">
          <h4>会话硬预算上限</h4>
          <span className="lunac-routing-section__hint">达到 80% 预警，100% 自动暂停。</span>
        </div>
        <div className="lunac-routing-budget">
          <label className="lunac-routing-field">
            <span>单会话金额上限（元 CNY）</span>
            <input
              aria-label="单会话金额上限（元 CNY）"
              type="number"
              min="0"
              step="0.01"
              inputMode="decimal"
              value={maxCost}
              placeholder="留空表示不限制"
              onChange={(event) => setMaxCost(event.target.value)}
            />
          </label>
          <label className="lunac-routing-field">
            <span>单会话词元上限（Tokens）</span>
            <input
              aria-label="单会话词元上限（Tokens）"
              type="number"
              min="0"
              step="1"
              inputMode="numeric"
              value={maxTokens}
              placeholder="留空表示不限制"
              onChange={(event) => setMaxTokens(event.target.value)}
            />
          </label>
        </div>
        <p className="lunac-routing-budget__note">
          预算按本会话累计消耗计算：达到 80% 会给出预警，达到 100% 会在下一次请求前自动暂停，
          不会静默超支。
        </p>
      </div>

      <div className="lunac-routing-pane__foot">
        <span className="lunac-routing-status" role="status" data-kind={status.kind}>
          {status.text ||
            (configured ? "配置已保存，下一回合生效。" : "尚未保存路由配置。")}
        </span>
        <button
          type="button"
          className="lunac-settings-button lunac-settings-button--primary"
          disabled={saving || !connected}
          onClick={() => void save()}
        >
          {saving ? "保存中…" : "保存路由与预算"}
        </button>
      </div>
    </section>
  );
}
