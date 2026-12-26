/**
 * AI Models pane (Batch 3B): v2 open rows + a standalone centered model dialog
 * with provider presets, command import, connectivity test and a save path that
 * immediately updates both this list and the Chat composer.
 */

import { useEffect, useMemo, useState } from "react";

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
import { RoutingPane } from "./RoutingPane";
import type { ModelRoutingConfig } from "../../api/daemonClient";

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

interface ModelModalProps {
  mode: "add" | "edit";
  draft: ModelDraft;
  editing: ModelProfile | null;
  presets: readonly ModelProviderPreset[];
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
  const [draft, setDraft] = useState<ModelDraft>(EMPTY_MODEL_DRAFT);
  const [saving, setSaving] = useState(false);
  const [visionMenuOpen, setVisionMenuOpen] = useState(false);

  useEffect(() => setList(models), [models]);
  useEffect(() => {
    setActive((current) => {
      if (activeModelId && models.some((model) => model.id === activeModelId)) {
        return activeModelId;
      }
      return models.some((model) => model.id === current) ? current : models[0]?.id ?? "";
    });
  }, [activeModelId, models]);

  const beginAdd = () => {
    setEditing(null);
    setDraft(EMPTY_MODEL_DRAFT);
    setModal("add");
  };

  const beginEdit = (model: ModelProfile) => {
    setEditing(model);
    setDraft(modelToDraft(model));
    setModal("edit");
  };

  const closeModal = () => {
    setModal(null);
    setEditing(null);
    setDraft(EMPTY_MODEL_DRAFT);
  };

  const save = async () => {
    if (!draft.model.trim() || saving) {
      return;
    }
    setSaving(true);
    try {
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
        setList((current) => [...current, created]);
        setActive(created.id);
        await onAdd?.(created);
      }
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

  /**
   * 这一行在角色分级路由里担什么角色（`规划` / `力工` / `杂活` / `备胎`）。
   *
   * 槽位为空 = 跟随当前模型，所以「当前模型」本身也会承担未显式指定的角色 ——
   * 徽章如实反映**当前生效**的分配，而不是只显示显式写进 routing.json 的那几格。
   */
  const rolesFor = (modelId: string): string[] => {
    const roles: string[] = [];
    if (routing) {
      const deep = routing.tiers.deep || active;
      const balanced = routing.tiers.balanced || active;
      const fast = routing.tiers.fast || active;
      if (deep && deep === modelId) {
        roles.push("规划");
      }
      if (balanced && balanced === modelId) {
        roles.push("力工");
      }
      if (fast && fast === modelId) {
        roles.push("杂活");
      }
      if (routing.fallbackChain.includes(modelId)) {
        roles.push("备胎");
      }
    }
    if (visionModelId && visionModelId === modelId) {
      roles.push("视觉");
    }
    return roles;
  };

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
                {rolesFor(model.id).length > 0 ? (
                  <span className="lunac-model-row__roles" aria-label={`路由角色：${rolesFor(model.id).join("、")}`}>
                    {rolesFor(model.id).map((role) => (
                      <span className="lunac-settings-badge" key={role}>
                        {role}
                      </span>
                    ))}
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

      <div
        className="lunac-settings-field"
        data-testid="vision-model-slot"
        style={{
          marginTop: "12px",
          padding: "12px 14px",
          borderRadius: "10px",
          border: "1px solid var(--lunac-border)",
          background: "var(--lunac-surface-soft, rgba(255, 255, 255, 0.02))",
        }}
      >
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: "12px",
            flexWrap: "wrap",
          }}
        >
          <label
            htmlFor="lunac-vision-model-select"
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: "8px",
              fontSize: "13px",
              fontWeight: 500,
              color: "var(--lunac-text)",
            }}
          >
            <svg
              width="15"
              height="15"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.8"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <path d="M2 12s3.5-7 10-7s10 7 10 7s-3.5 7-10 7s-10-7-10-7Z" />
              <circle cx="12" cy="12" r="3" />
            </svg>
            <span>视觉辅助模型（看屏 / 桌宠圈选 / 桌面视觉兜底）</span>
          </label>
          <div style={{ position: "relative", minWidth: "220px" }}>
            <button
              id="lunac-vision-model-select"
              type="button"
              className="lunac-settings-button"
              aria-label="视觉辅助模型"
              aria-haspopup="listbox"
              aria-expanded={visionMenuOpen}
              onClick={() => setVisionMenuOpen((open) => !open)}
              style={{
                width: "100%",
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: "8px",
              }}
            >
              <span>
                {(() => {
                  const found = list.find((m) => m.id === visionModelId);
                  return found ? `${found.name || found.model} (${found.model})` : "跟随当前主模型（默认）";
                })()}
              </span>
              <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                <path d="M6 9l6 6l6-6" />
              </svg>
            </button>
            {visionMenuOpen ? (
              <div
                role="listbox"
                aria-label="视觉辅助模型选项"
                style={{
                  position: "absolute",
                  top: "calc(100% + 4px)",
                  left: 0,
                  right: 0,
                  zIndex: 40,
                  padding: "4px",
                  borderRadius: "8px",
                  border: "1px solid var(--lunac-border)",
                  background: "var(--lunac-surface-elevated, var(--lunac-bg))",
                  boxShadow: "0 8px 24px rgba(0, 0, 0, 0.35)",
                  display: "flex",
                  flexDirection: "column",
                  gap: "2px",
                }}
              >
                <button
                  type="button"
                  role="option"
                  aria-selected={!visionModelId}
                  className="lunac-settings-button"
                  style={{ textAlign: "left", justifyContent: "flex-start" }}
                  onClick={() => {
                    setVisionMenuOpen(false);
                    void onSetVisionModel?.("");
                  }}
                >
                  跟随当前主模型（默认）
                </button>
                {list.map((model) => (
                  <button
                    key={model.id}
                    type="button"
                    role="option"
                    aria-selected={visionModelId === model.id}
                    className="lunac-settings-button"
                    style={{ textAlign: "left", justifyContent: "flex-start" }}
                    onClick={() => {
                      setVisionMenuOpen(false);
                      void onSetVisionModel?.(model.id);
                    }}
                  >
                    {model.name || model.model} ({model.model})
                  </button>
                ))}
              </div>
            ) : null}
          </div>
        </div>
        <p className="lunac-settings-note" style={{ marginTop: "6px", marginBottom: 0 }}>
          纯文本与网页 DOM 仍走主模型；仅在截屏分析、桌宠看屏或桌面视觉兜底时自动切换此模型。
        </p>
      </div>

        <RoutingPane models={list} onConfigChange={setRouting} />
      </div>

      {modal ? (
        <ModelModal
          mode={modal}
          draft={draft}
          editing={editing}
          presets={presets}
          onDraftChange={setDraft}
          onSave={() => void save()}
          onClose={closeModal}
          onTest={onTest}
        />
      ) : null}
    </section>
  );
}
