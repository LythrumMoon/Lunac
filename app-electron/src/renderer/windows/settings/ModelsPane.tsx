/**
 * AI Models pane (EM-16): add, edit, delete and mark the active model.
 */

import { useEffect, useState } from "react";

export interface ModelProfile {
  id: string;
  name: string;
  provider: string;
  model: string;
  url?: string;
  key?: string;
}

export interface ModelsPaneProps {
  models?: ModelProfile[];
  activeModelId?: string;
  onAdd?: (model: ModelProfile) => void;
  onUpdate?: (model: ModelProfile) => void;
  onDelete?: (id: string) => void;
  onSetActive?: (id: string) => void;
}

interface Draft {
  name: string;
  provider: string;
  model: string;
  url: string;
  key: string;
}

const EMPTY_MODELS: ModelProfile[] = [];
const EMPTY_DRAFT: Draft = { name: "", provider: "", model: "", url: "", key: "" };

export function ModelsPane({
  models = EMPTY_MODELS,
  activeModelId,
  onAdd,
  onUpdate,
  onDelete,
  onSetActive,
}: ModelsPaneProps) {
  const [list, setList] = useState<ModelProfile[]>(models);
  const [active, setActive] = useState(activeModelId ?? models[0]?.id ?? "");
  const [adding, setAdding] = useState(false);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [draft, setDraft] = useState<Draft>(EMPTY_DRAFT);

  useEffect(() => setList(models), [models]);

  const beginAdd = () => {
    setEditingId(null);
    setDraft(EMPTY_DRAFT);
    setAdding(true);
  };

  const beginEdit = (model: ModelProfile) => {
    setAdding(false);
    setEditingId(model.id);
    setDraft({
      name: model.name,
      provider: model.provider,
      model: model.model,
      url: model.url ?? "",
      key: model.key ?? "",
    });
  };

  const save = () => {
    if (!draft.name.trim() || !draft.model.trim()) {
      return;
    }
    if (editingId) {
      const next = list.map((model) =>
        model.id === editingId
          ? {
              ...model,
              name: draft.name.trim(),
              provider: draft.provider.trim(),
              model: draft.model.trim(),
              url: draft.url.trim(),
              key: draft.key,
            }
          : model,
      );
      setList(next);
      const updated = next.find((model) => model.id === editingId);
      if (updated) {
        onUpdate?.(updated);
      }
    } else {
      const model: ModelProfile = {
        id: `model-${Date.now()}`,
        name: draft.name.trim(),
        provider: draft.provider.trim() || "openai",
        model: draft.model.trim(),
        url: draft.url.trim(),
        key: draft.key,
      };
      setList((current) => [...current, model]);
      setActive(model.id);
      onAdd?.(model);
      onSetActive?.(model.id);
    }
    setAdding(false);
    setEditingId(null);
    setDraft(EMPTY_DRAFT);
  };

  const remove = (id: string) => {
    setList((current) => current.filter((model) => model.id !== id));
    onDelete?.(id);
    if (active === id) {
      const next = list.find((model) => model.id !== id);
      setActive(next?.id ?? "");
    }
  };

  const select = (id: string) => {
    setActive(id);
    onSetActive?.(id);
  };

  const form = adding || editingId ? (
    <div className="lunac-settings-form" data-testid="model-form">
      <label>
        <span>名称</span>
        <input
          aria-label="模型名称"
          value={draft.name}
          onChange={(event) => setDraft({ ...draft, name: event.target.value })}
        />
      </label>
      <label>
        <span>提供商</span>
        <input
          aria-label="提供商"
          value={draft.provider}
          onChange={(event) => setDraft({ ...draft, provider: event.target.value })}
        />
      </label>
      <label>
        <span>模型 ID</span>
        <input
          aria-label="模型 ID"
          value={draft.model}
          onChange={(event) => setDraft({ ...draft, model: event.target.value })}
        />
      </label>
      <label>
        <span>接口地址</span>
        <input
          aria-label="接口地址"
          value={draft.url}
          onChange={(event) => setDraft({ ...draft, url: event.target.value })}
        />
      </label>
      <label>
        <span>API 密钥</span>
        <input
          aria-label="API 密钥"
          type="password"
          value={draft.key}
          onChange={(event) => setDraft({ ...draft, key: event.target.value })}
        />
      </label>
      <div className="lunac-settings-form__actions">
        <button type="button" className="lunac-settings-button" onClick={save} disabled={!draft.name.trim() || !draft.model.trim()}>
          保存
        </button>
        <button
          type="button"
          className="lunac-settings-button"
          onClick={() => {
            setAdding(false);
            setEditingId(null);
            setDraft(EMPTY_DRAFT);
          }}
        >
          取消
        </button>
      </div>
    </div>
  ) : null;

  return (
    <section className="lunac-settings-pane" aria-label="模型">
      <header className="lunac-settings-pane__head">
        <h2>模型</h2>
        <span className="lunac-settings-pane__spacer" />
        <button type="button" className="lunac-settings-button" onClick={beginAdd}>
          + 新增模型
        </button>
      </header>
      <div className="lunac-settings-pane__body">
        {form}
        {list.length === 0 ? (
          <div className="lunac-settings-empty">还没有模型配置</div>
        ) : (
          <ul className="lunac-settings-list">
            {list.map((model) => (
              <li key={model.id} className="lunac-settings-row" data-active={active === model.id ? "true" : "false"}>
                <div className="lunac-settings-row__main">
                  <span className="lunac-settings-row__title">
                    {model.name || "未命名模型"}
                    {active === model.id ? <span className="lunac-settings-badge">当前</span> : null}
                  </span>
                  <span className="lunac-settings-row__subtitle">
                    {[model.provider, model.model].filter(Boolean).join(" · ")}
                  </span>
                </div>
                <button type="button" className="lunac-settings-button" onClick={() => select(model.id)}>
                  设为当前
                </button>
                <button type="button" className="lunac-settings-button" onClick={() => beginEdit(model)}>
                  编辑
                </button>
                <button type="button" className="lunac-settings-button lunac-settings-button--danger" onClick={() => remove(model.id)}>
                  删除
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>
    </section>
  );
}
