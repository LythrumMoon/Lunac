/**
 * AI Models pane (Batch 3B + Wave 5C): v2 open rows + a standalone centered
 * model dialog with provider presets, command import, connectivity test and a
 * save path that immediately updates both this list and the Chat composer.
 *
 * Wave 5C：「角色用途标签」与「容灾降级目标」已合进「编辑模型」弹窗，页面不再
 * 单开「视觉辅助模型」与「角色分级路由与容灾」两大块；每行只用紧凑徽章展示该
 * 模型的用途角色与容灾链路，底部仅留一个极简折叠的「会话预算上限」。
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import {
  EMPTY_MODEL_DRAFT,
  MODEL_PROVIDER_PRESETS,
  findProviderPreset,
  parseCommandImport,
  presetForUrl,
  type ModelDraft,
  type ModelProfile,
  type ModelProviderPreset,
} from "./modelPresets";
import {
  MODEL_ROLE_TAGS,
  RoutePicker,
  emptyRouting,
  fallbackOptionsFrom,
  fallbackTargetOf,
  labelFor,
  optionsFrom,
  readRoutingConfig,
  resolveModelClient,
  roleTagsFor,
  withModelRoleTags,
  writeRoutingConfig,
  type ModelRoleTagId,
} from "./modelRouting";
import type { DaemonClient, ModelRoutingConfig } from "../../api/daemonClient";

export type { ModelProfile } from "./modelPresets";

export interface ModelTestResult {
  ok: boolean;
  latencyMs?: number;
  category?: string;
  message?: string;
}

export interface ModelsPaneProps {
  models?: ModelProfile[];
  activeModelId?: string;
  visionModelId?: string;
  presets?: readonly ModelProviderPreset[];
  onAdd?: (model: ModelProfile) => void | Promise<void>;
  onUpdate?: (model: ModelProfile) => void | Promise<void>;
  onDelete?: (id: string) => void | Promise<void>;
  onSetActive?: (id: string) => void | Promise<void>;
  onSetVisionModel?: (id: string) => void | Promise<void>;
  onTest?: (model: ModelProfile) => Promise<ModelTestResult>;
}

const EMPTY_MODELS: ModelProfile[] = [];

const CATEGORY_LABELS: Readonly<Record<string, string>> = {
  ok: "成功",
  auth_failed: "认证失败",
  unreachable: "无法连接",
  timeout: "连接超时",
  invalid_url: "地址无效",
  invalid_model: "模型无效",
  rate_limited: "请求受限",
  server_error: "服务端错误",
  request_failed: "请求失败",
};

function draftToModel(draft: ModelDraft, id: string): ModelProfile {
  const model = draft.model.trim();
  return {
    id,
    name: draft.name.trim() || model,
    provider: draft.provider.trim() || "custom",
    model,
    url: draft.url.trim(),
    key: draft.key,
  };
}

function modelToDraft(model: ModelProfile): ModelDraft {
  return {
    name: model.name,
    provider: model.provider,
    model: model.model,
    url: model.url ?? "",
    key: model.key ?? "",
  };
}

/** 预算输入框的可选正数解析：空 = 不限制，非正整数 = invalid。 */
function optionalPositive(raw: string): number | null | "invalid" {
  const trimmed = raw.trim();
  if (!trimmed) {
    return null;
  }
  const value = Number(trimmed);
  return Number.isFinite(value) && value > 0 ? value : "invalid";
}

function textOf(value: number | null | undefined): string {
  return value === null || value === undefined ? "" : String(value);
}

/* ------------------------------------------------------------------ 预算折叠 */

interface BudgetFoldProps {
  routing: ModelRoutingConfig | null;
  note: string;
  onCommit: (budget: { maxCostCny: number | null; maxTokens: number | null }) => void;
}

/** 底部极简折叠项：会话硬预算上限，改动后自动落盘。 */
function BudgetFold({ routing, note, onCommit }: BudgetFoldProps) {
  const [maxCost, setMaxCost] = useState("");
  const [maxTokens, setMaxTokens] = useState("");
  const [error, setError] = useState("");
  const loadedRef = useRef(false);
  const touchedRef = useRef(false);
  const timerRef = useRef<number | null>(null);

  useEffect(() => {
    if (loadedRef.current || touchedRef.current || !routing) {
      return;
    }
    loadedRef.current = true;
    setMaxCost(textOf(routing.budget.maxCostCny));
    setMaxTokens(textOf(routing.budget.maxTokens));
  }, [routing]);

  useEffect(
    () => () => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }
    },
    [],
  );

  const commit = (costText: string, tokensText: string) => {
    const cost = optionalPositive(costText);
    const tokens = optionalPositive(tokensText);
    if (cost === "invalid" || tokens === "invalid" || (tokens !== null && !Number.isInteger(tokens))) {
      setError("预算上限必须是大于 0 的数字（留空表示不限制）。");
      return;
    }
    setError("");
    onCommit({ maxCostCny: cost, maxTokens: tokens });
  };

  const schedule = (costText: string, tokensText: string) => {
    touchedRef.current = true;
    setError("");
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
    }
    timerRef.current = window.setTimeout(() => {
      timerRef.current = null;
      commit(costText, tokensText);
    }, 600);
  };

  return (
    <details className="lunac-model-budget" data-testid="session-budget-fold">
      <summary className="lunac-model-budget__summary">会话预算上限（金额 / Token）</summary>
      <div className="lunac-model-budget__body">
        <label className="lunac-model-budget__field">
          <span>金额上限（¥）</span>
          <input
            aria-label="金额上限（¥）"
            type="number"
            min="0"
            step="0.01"
            inputMode="decimal"
            value={maxCost}
            placeholder="留空不限制"
            onChange={(event) => {
              const next = event.target.value;
              setMaxCost(next);
              schedule(next, maxTokens);
            }}
            onBlur={() => commit(maxCost, maxTokens)}
          />
        </label>
        <label className="lunac-model-budget__field">
          <span>词元上限（Tokens）</span>
          <input
            aria-label="词元上限（Tokens）"
            type="number"
            min="0"
            step="1"
            inputMode="numeric"
            value={maxTokens}
            placeholder="留空不限制"
            onChange={(event) => {
              const next = event.target.value;
              setMaxTokens(next);
              schedule(maxCost, next);
            }}
            onBlur={() => commit(maxCost, maxTokens)}
          />
        </label>
        <span className="lunac-model-budget__note" role="status">
          {error || note || "改动后自动保存；达到 80% 预警，100% 自动暂停。"}
        </span>
      </div>
    </details>
  );
}

/* -------------------------------------------------------------------- 弹窗 */

interface ModelModalProps {
  mode: "add" | "edit";
  draft: ModelDraft;
  editing: ModelProfile | null;
  presets: readonly ModelProviderPreset[];
  models: readonly ModelProfile[];
  roleTags: readonly ModelRoleTagId[];
  fallbackTarget: string;
  onRoleTagToggle: (tag: ModelRoleTagId) => void;
  onFallbackTargetChange: (id: string) => void;
  onDraftChange: (draft: ModelDraft) => void;
  onSave: () => void;
  onClose: () => void;
  onTest?: (model: ModelProfile) => Promise<ModelTestResult>;
}

function ModelModal({
  mode,
  draft,
  editing,
  presets,
  models,
  roleTags,
  fallbackTarget,
  onRoleTagToggle,
  onFallbackTargetChange,
  onDraftChange,
  onSave,
  onClose,
  onTest,
}: ModelModalProps) {
  const [importOpen, setImportOpen] = useState(false);
  const [importText, setImportText] = useState("");
  const [importNote, setImportNote] = useState("");
  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState<ModelTestResult | null>(null);

  const preset = findProviderPreset(draft.provider);
  const modelOptions = useMemo(() => {
    if (preset) {
      return preset.models;
    }
    if (!draft.provider.trim()) {
      return Array.from(new Set(presets.flatMap((entry) => entry.models)));
    }
    return [];
  }, [draft.provider, preset, presets]);

  const fallbackOptions = useMemo(
    () => fallbackOptionsFrom(models, editing?.id ?? ""),
    [models, editing],
  );

  const changeProvider = (value: string) => {
    const nextPreset = findProviderPreset(value) ?? presets.find((entry) => entry.id === value);
    const currentUrl = draft.url.trim();
    const urlIsOtherPreset = currentUrl.length > 0 && presetForUrl(currentUrl) !== undefined;
    const nextUrl = nextPreset && (!currentUrl || urlIsOtherPreset) ? nextPreset.baseUrl : draft.url;
    onDraftChange({ ...draft, provider: value, url: nextUrl });
  };

  const applyImport = () => {
    const parsed = parseCommandImport(importText);
    const entries = Object.entries(parsed).filter(([, value]) => typeof value === "string" && value);
    if (entries.length === 0) {
      setImportNote("没有识别到可导入的字段");
      return;
    }
    onDraftChange({ ...draft, ...parsed });
    setImportNote(`已导入 ${entries.length} 个字段`);
  };

  const runTest = async () => {
    if (!draft.model.trim() || !draft.url.trim()) {
      setTestResult({
        ok: false,
        category: "invalid_url",
        message: "请先填写模型 ID 与接口地址",
      });
      return;
    }
    if (!onTest) {
      return;
    }
    setTesting(true);
    setTestResult(null);
    try {
      const result = await onTest(draftToModel(draft, editing?.id ?? "draft"));
      setTestResult(result);
    } catch (error) {
      setTestResult({
        ok: false,
        category: "request_failed",
        message: error instanceof Error ? error.message : "连通测试失败",
      });
    } finally {
      setTesting(false);
    }
  };

  const resultText = testResult
    ? testResult.ok
      ? `成功 · ${Math.max(0, Math.round(testResult.latencyMs ?? 0))} ms`
      : `${CATEGORY_LABELS[testResult.category ?? ""] ?? "失败"} · ${testResult.message ?? "请检查配置"}`
    : "";

  return (
    <div className="lunac-v2-modal-backdrop lunac-model-modal" onClick={onClose}>
      <div
        className="lunac-v2-modal lunac-model-modal__card"
        role="dialog"
        aria-modal="true"
        aria-label={mode === "add" ? "新增模型" : "编辑模型"}
        onClick={(event) => event.stopPropagation()}
      >
        <div className="lunac-model-modal__head">
          <span className="lunac-v2-modal__title">{mode === "add" ? "新增模型" : "编辑模型"}</span>
          <button type="button" className="lunac-v2-modal__close" aria-label="关闭模型弹窗" onClick={onClose}>
            取消
          </button>
        </div>

        <div className="lunac-model-modal__grid">
          <label className="lunac-model-field">
            <span>模型名称</span>
            <input
              aria-label="模型名称"
              value={draft.name}
              placeholder="例如 DeepSeek Flash"
              onChange={(event) => onDraftChange({ ...draft, name: event.target.value })}
            />
          </label>
          <label className="lunac-model-field">
            <span>提供商</span>
            <input
              aria-label="提供商"
              list="lunac-model-provider-options"
              value={draft.provider}
              placeholder="openai / anthropic / deepseek"
              onChange={(event) => changeProvider(event.target.value)}
            />
            <datalist id="lunac-model-provider-options">
              {presets.map((entry) => (
                <option key={entry.id} value={entry.id}>
                  {entry.label}
                </option>
              ))}
            </datalist>
          </label>
          <label className="lunac-model-field">
            <span>模型 ID</span>
            <input
              aria-label="模型 ID"
              list="lunac-model-id-options"
              value={draft.model}
              placeholder="gpt-4o / deepseek-chat"
              onChange={(event) => onDraftChange({ ...draft, model: event.target.value })}
            />
            <datalist id="lunac-model-id-options">
              {modelOptions.map((name) => (
                <option key={name} value={name} />
              ))}
            </datalist>
          </label>
          <label className="lunac-model-field">
            <span>接口地址</span>
            <input
              aria-label="接口地址"
              list="lunac-model-url-options"
              value={draft.url}
              placeholder="https://api.openai.com/v1"
              onChange={(event) => onDraftChange({ ...draft, url: event.target.value })}
            />
            <datalist id="lunac-model-url-options">
              {presets.map((entry) => (
                <option key={entry.id} value={entry.baseUrl}>
                  {entry.label}
                </option>
              ))}
            </datalist>
          </label>
          <label className="lunac-model-field lunac-model-field--wide">
            <span>API 密钥</span>
            <input
              aria-label="API 密钥"
              type="password"
              value={draft.key}
              placeholder="sk-..."
              onChange={(event) => onDraftChange({ ...draft, key: event.target.value })}
            />
          </label>

          <div className="lunac-model-field lunac-model-field--wide">
            <span>用途分类</span>
            <div className="lunac-role-tags" role="group" aria-label="用途分类标签">
              {MODEL_ROLE_TAGS.map((tag) => {
                const active = roleTags.includes(tag.id);
                return (
                  <button
                    key={tag.id}
                    type="button"
                    className="lunac-role-tag"
                    title={tag.hint}
                    aria-pressed={active}
                    data-active={active ? "true" : "false"}
                    onClick={() => onRoleTagToggle(tag.id)}
                  >
                    {tag.label}
                  </button>
                );
              })}
            </div>
          </div>

          <div className="lunac-model-field lunac-model-field--wide">
            <span>容灾降级目标</span>
            <RoutePicker
              label="容灾降级目标"
              value={fallbackTarget}
              options={fallbackOptions}
              includeEmpty
              emptyLabel="不自动降级"
              emptyMeta="触发 429 / 5xx / 超时后不切换备选模型"
              onChange={onFallbackTargetChange}
            />
          </div>
        </div>

        <div className="lunac-model-modal__import">
          <button
            type="button"
            className="lunac-model-import__toggle"
            aria-expanded={importOpen}
            onClick={() => setImportOpen((open) => !open)}
          >
            <span>命令导入</span>
            <span>{importOpen ? "收起" : "展开"}</span>
          </button>
          {importOpen ? (
            <div className="lunac-model-import__body">
              <textarea
                aria-label="命令导入内容"
                rows={4}
                value={importText}
                placeholder={'curl https://api.deepseek.com/v1/chat/completions -H "Authorization: Bearer sk-..." -d \'{"model":"deepseek-chat"}\''}
                onChange={(event) => setImportText(event.target.value)}
              />
              <div className="lunac-model-import__actions">
                <button type="button" className="lunac-settings-button" onClick={applyImport}>
                  解析导入
                </button>
                {importNote ? <span className="lunac-model-import__note">{importNote}</span> : null}
              </div>
            </div>
          ) : null}
        </div>

        <div className="lunac-model-modal__test">
          <button
            type="button"
            className="lunac-settings-button"
            disabled={testing}
            onClick={() => void runTest()}
          >
            {testing ? "测试中…" : "连通测试"}
          </button>
          {resultText ? (
            <span
              className="lunac-model-modal__test-result"
              data-testid="model-test-result"
              data-ok={testResult?.ok ? "true" : "false"}
            >
              {resultText}
            </span>
          ) : null}
        </div>

        <div className="lunac-v2-modal__foot">
          <button type="button" className="lunac-v2-modal__close" onClick={onClose}>
            取消
          </button>
          <button
            type="button"
            className="lunac-settings-button lunac-settings-button--primary"
            disabled={!draft.model.trim()}
            onClick={onSave}
          >
            保存
          </button>
        </div>
      </div>
    </div>
  );
}

/* -------------------------------------------------------------------- 主窗格 */

export function ModelsPane({
  models = EMPTY_MODELS,
  activeModelId,
  visionModelId = "",
  presets = MODEL_PROVIDER_PRESETS,
  onAdd,
  onUpdate,
  onDelete,
  onSetActive,
  onSetVisionModel,
  onTest,
}: ModelsPaneProps) {
  const [list, setList] = useState<ModelProfile[]>(models);
  const [active, setActive] = useState(activeModelId ?? models[0]?.id ?? "");
  const [modal, setModal] = useState<"add" | "edit" | null>(null);
  const [editing, setEditing] = useState<ModelProfile | null>(null);
  const [routing, setRouting] = useState<ModelRoutingConfig | null>(null);
  const [routingNote, setRoutingNote] = useState("");
  const [vision, setVision] = useState(visionModelId);
  const [draft, setDraft] = useState<ModelDraft>(EMPTY_MODEL_DRAFT);
  const [roleTags, setRoleTags] = useState<ModelRoleTagId[]>([]);
  const [fallbackTarget, setFallbackTarget] = useState("");
  const [saving, setSaving] = useState(false);
  const clientRef = useRef<DaemonClient | null>(null);
  /** 只有成功读到过磁盘上的路由配置，才允许把它写回去。 */
  const routingLoadedRef = useRef(false);

  useEffect(() => setList(models), [models]);
  useEffect(() => setVision(visionModelId), [visionModelId]);
  useEffect(() => {
    setActive((current) => {
      if (activeModelId && models.some((model) => model.id === activeModelId)) {
        return activeModelId;
      }
      return models.some((model) => model.id === current) ? current : models[0]?.id ?? "";
    });
  }, [activeModelId, models]);

  // 路由 / 容灾 / 预算共用同一份 `routing` 配置（GET/POST /api/ai/models 的 routing 字段）。
  useEffect(() => {
    let cancelled = false;
    void (async () => {
      const client = await resolveModelClient();
      if (cancelled) {
        return;
      }
      if (!client) {
        setRoutingNote("daemon 未连接；路由与容灾需连接后才能保存。");
        return;
      }
      clientRef.current = client;
      try {
        const snapshot = await readRoutingConfig(client);
        if (!cancelled) {
          routingLoadedRef.current = true;
          setRouting(snapshot.config);
        }
      } catch {
        if (!cancelled) {
          setRoutingNote("读取路由配置失败；改动前请先刷新。");
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  const persistRouting = useCallback(async (config: ModelRoutingConfig) => {
    const client = clientRef.current;
    if (!client || !routingLoadedRef.current) {
      // 没读到旧配置时只改本地视图：绝不拿空配置回写覆盖磁盘上的 routing.json。
      setRouting(config);
      setRoutingNote("路由配置尚未读取成功，本次改动未写入 daemon。");
      return;
    }
    try {
      const snapshot = await writeRoutingConfig(client, config);
      setRouting(snapshot.config);
      setRoutingNote("路由与容灾配置已保存，下一回合生效。");
    } catch (error) {
      setRouting(config);
      const detail = error instanceof Error ? error.message.trim() : "";
      setRoutingNote(
        detail
          ? `保存路由配置失败：${detail}`
          : "保存路由配置失败：请检查所选模型与容灾链后重试。",
      );
    }
  }, []);

  const beginAdd = () => {
    setEditing(null);
    setDraft(EMPTY_MODEL_DRAFT);
    setRoleTags([]);
    setFallbackTarget("");
    setModal("add");
  };

  const beginEdit = (model: ModelProfile) => {
    setEditing(model);
    setDraft(modelToDraft(model));
    setRoleTags(roleTagsFor(model.id, routing, vision).map((tag) => tag.id));
    setFallbackTarget(
      fallbackTargetOf(
        routing?.fallbackChain ?? [],
        model.id,
        routing?.tiers.deep === model.id,
      ),
    );
    setModal("edit");
  };

  const closeModal = () => {
    setModal(null);
    setEditing(null);
    setDraft(EMPTY_MODEL_DRAFT);
    setRoleTags([]);
    setFallbackTarget("");
  };

  const toggleRoleTag = (tag: ModelRoleTagId) => {
    setRoleTags((current) =>
      current.includes(tag) ? current.filter((entry) => entry !== tag) : [...current, tag],
    );
  };

  const save = async () => {
    if (!draft.model.trim() || saving) {
      return;
    }
    setSaving(true);
    try {
      let modelId = editing?.id ?? "";
      if (editing) {
        const updated = draftToModel(draft, editing.id);
        // Batch 5 / Model-1：编辑弹窗不碰思考力度，改完不能把它抹掉。
        if (editing.thinkingEffort !== undefined) {
          updated.thinkingEffort = editing.thinkingEffort;
        }
        setList((current) => current.map((model) => (model.id === editing.id ? updated : model)));
        await onUpdate?.(updated);
      } else {
        const created = draftToModel(
          draft,
          `model-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
        );
        modelId = created.id;
        setList((current) => [...current, created]);
        setActive(created.id);
        await onAdd?.(created);
      }

      // 视觉看屏槽位（`visionModelId`）随弹窗一起保存。
      const wantsVision = roleTags.includes("vision");
      if (wantsVision && vision !== modelId) {
        setVision(modelId);
        await onSetVisionModel?.(modelId);
      } else if (!wantsVision && vision === modelId) {
        setVision("");
        await onSetVisionModel?.("");
      }

      // 角色路由 + 容灾降级目标一并落盘，不必再单独点一次「保存路由」。
      await persistRouting(
        withModelRoleTags({ config: routing, modelId, tags: roleTags, fallbackTarget }),
      );
      closeModal();
    } finally {
      setSaving(false);
    }
  };

  const remove = async (model: ModelProfile) => {
    if (list.length <= 1) {
      return;
    }
    const next = list.filter((entry) => entry.id !== model.id);
    setList(next);
    await onDelete?.(model.id);
    if (active === model.id) {
      const fallback = next[0]?.id ?? "";
      setActive(fallback);
      if (fallback) {
        await onSetActive?.(fallback);
      }
    }
  };

  const select = async (id: string) => {
    setActive(id);
    await onSetActive?.(id);
  };

  const commitBudget = useCallback(
    (budget: { maxCostCny: number | null; maxTokens: number | null }) => {
      const base = routing ?? emptyRouting();
      void persistRouting({
        ...base,
        tiers: { ...base.tiers },
        fallbackChain: [...base.fallbackChain],
        budget: {
          ...(budget.maxCostCny === null ? {} : { maxCostCny: budget.maxCostCny }),
          ...(budget.maxTokens === null ? {} : { maxTokens: budget.maxTokens }),
        },
      });
    },
    [persistRouting, routing],
  );

  const chain = routing?.fallbackChain ?? [];
  const options = optionsFrom(list);

  return (
    <section className="lunac-settings-pane" aria-label="模型">
      <div className="lunac-settings-toolbar">
        <span className="lunac-settings-toolbar__count">共 {list.length} 个模型</span>
        <span className="lunac-settings-pane__spacer" />
        <button type="button" className="lunac-settings-button lunac-settings-button--primary" onClick={beginAdd}>
          + 新增模型
        </button>
      </div>

      <div className="lunac-models-pane__scroll">
        {list.length === 0 ? (
        <div className="lunac-settings-empty">
          还没有模型配置
          <div className="lunac-settings-empty__hint">点右上角「+ 新增模型」开始。</div>
        </div>
      ) : (
        <ul className="lunac-model-list" aria-label="已保存模型">
          {list.map((model) => {
            const isActive = active === model.id;
            const subtitle = [model.provider, model.model].filter(Boolean).join(" · ");
            const tags = roleTagsFor(model.id, routing, vision);
            const target = fallbackTargetOf(chain, model.id, routing?.tiers.deep === model.id);
            const roleLabel = tags.map((tag) => tag.label).join("、");
            return (
              <li key={model.id} className="lunac-model-row" data-active={isActive ? "true" : "false"}>
                <button
                  type="button"
                  className="lunac-model-row__main"
                  aria-label={`切换到 ${model.name || model.model}`}
                  aria-pressed={isActive}
                  onClick={() => void select(model.id)}
                >
                  <span className="lunac-row-radio" data-active={isActive ? "true" : "false"} aria-hidden="true" />
                  <svg className="lunac-model-row__icon" width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <circle cx="12" cy="12" r="3" />
                    <path d="M12 2v3M12 19v3M2 12h3M19 12h3M4.9 4.9l2.1 2.1M17 17l2.1 2.1M19.1 4.9L17 7M7 17l-2.1 2.1" />
                  </svg>
                  <span className="lunac-model-row__text">
                    <span className="lunac-model-row__title">
                      {model.name || model.model || "未命名模型"}
                      {isActive ? <span className="lunac-settings-badge">当前</span> : null}
                    </span>
                    <span className="lunac-model-row__subtitle">{subtitle || "未配置接口"}</span>
                  </span>
                </button>
                {tags.length > 0 || target ? (
                  <span
                    className="lunac-model-row__roles"
                    aria-label={`用途角色：${[roleLabel, target ? `容灾降级到 ${labelFor(options, target)}` : ""].filter(Boolean).join("；")}`}
                  >
                    {tags.map((tag) => (
                      <span
                        className="lunac-model-badge"
                        key={tag.id}
                        title={tag.hint}
                        data-role={tag.id}
                      >
                        {tag.label}
                      </span>
                    ))}
                    {target ? (
                      <span
                        className="lunac-model-badge lunac-model-badge--chain"
                        title="触发 429 / 5xx / 超时后自动切到该备选模型"
                      >
                        {`→ 容灾: ${labelFor(options, target)}`}
                      </span>
                    ) : null}
                  </span>
                ) : null}
                <button
                  type="button"
                  className="lunac-icon-button"
                  aria-label="编辑"
                  title="编辑模型"
                  onClick={() => beginEdit(model)}
                >
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <path d="M4 20l4.5-1l9-9l-3.5-3.5l-9 9z" />
                    <path d="M14 6.5l3.5 3.5" />
                  </svg>
                </button>
                <button
                  type="button"
                  className="lunac-icon-button lunac-icon-button--danger"
                  aria-label="删除"
                  title={list.length <= 1 ? "至少保留一个模型" : "删除模型"}
                  disabled={list.length <= 1}
                  onClick={() => void remove(model)}
                >
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <path d="M4 7h16" />
                    <path d="M9 7V4h6v3" />
                    <path d="M6 7l1 13h10l1-13" />
                  </svg>
                </button>
              </li>
            );
          })}
        </ul>
      )}

      <p className="lunac-settings-note">
        保存到 config/ai.json ; 点一行切换当前模型，下一回合生效。
      </p>

      <BudgetFold routing={routing} note={routingNote} onCommit={commitBudget} />
      </div>

      {modal ? (
        <ModelModal
          mode={modal}
          draft={draft}
          editing={editing}
          presets={presets}
          models={list}
          roleTags={roleTags}
          fallbackTarget={fallbackTarget}
          onRoleTagToggle={toggleRoleTag}
          onFallbackTargetChange={setFallbackTarget}
          onDraftChange={setDraft}
          onSave={() => void save()}
          onClose={closeModal}
          onTest={onTest}
        />
      ) : null}
    </section>
  );
}
