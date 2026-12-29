/**
 * 输入卡片的三枚选择器弹窗：人格预设、模型与思考力度、审批方式。
 */

import {
  RUN_MODES,
  RUN_MODE_DESCRIPTIONS,
  THINKING_EFFORTS,
  effortLabel,
  modelRowEffort,
  modelRowSubtitle,
} from "./composerProps";
import { ChevronGlyph, V2ModalCard } from "./fileGlyphs";
import type { ModelOption, PersonaOption, RunMode, ThinkingEffort } from "./types";

export interface PersonaPickerProps {
  open: boolean;
  persona?: PersonaOption;
  personas: readonly PersonaOption[];
  activePersonaId?: string;
  onToggle: () => void;
  onClose: () => void;
  onSelectPersona?: (id: string) => void;
}

export function PersonaPicker({
  open,
  persona,
  personas,
  activePersonaId,
  onToggle,
  onClose,
  onSelectPersona,
}: PersonaPickerProps) {
  return (
        <div className="lunac-input-card__menu-wrap">
          <button
            type="button"
            className="lunac-input-card__persona lunac-ag-pill"
            aria-label="人格"
            aria-expanded={open}
            onClick={onToggle}
          >
            <svg
              width="13"
              height="13"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.9"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <circle cx="12" cy="8" r="4" />
              <path d="M5 20a7 7 0 0 1 14 0" />
            </svg>
            <span className="lunac-ag-pill__primary">{persona?.name ?? "人格"}</span>
            {ChevronGlyph}
          </button>
          {open ? (
            <V2ModalCard title="人格预设" testId="composer-persona-modal" onClose={onClose}>
              {personas.length === 0 ? (
                <span className="lunac-input-card__menu-empty">暂无预设</span>
              ) : (
                personas.map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    role="menuitem"
                    className="lunac-v2-modal__row"
                    data-active={item.id === activePersonaId ? "true" : "false"}
                    onClick={() => {
                      onSelectPersona?.(item.id);
                      onClose();
                    }}
                  >
                    <span className="lunac-v2-modal__radio" />
                    <span className="lunac-v2-modal__name">{item.name}</span>
                  </button>
                ))
              )}
            </V2ModalCard>
          ) : null}
        </div>
  );
}

export interface ModelPickerProps {
  open: boolean;
  model?: ModelOption;
  models: readonly ModelOption[];
  activeModelId?: string;
  thinkingEffort: ThinkingEffort;
  onToggle: () => void;
  onClose: () => void;
  onSelectModel?: (id: string) => void;
  onThinkingEffortChange?: (effort: ThinkingEffort) => void;
  onModelThinkingEffortChange?: (modelId: string, effort: ThinkingEffort) => void;
}

export function ModelPicker({
  open,
  model,
  models,
  activeModelId,
  thinkingEffort,
  onToggle,
  onClose,
  onSelectModel,
  onThinkingEffortChange,
  onModelThinkingEffortChange,
}: ModelPickerProps) {
  const effortText = effortLabel(thinkingEffort);
  return (
        <div className="lunac-input-card__menu-wrap">
          <button
            type="button"
            className="lunac-input-card__model lunac-ag-pill lunac-model-pill"
            aria-label={`模型 ${model?.name ?? "未选择"} · ${effortText}`}
            title={`${model?.name ?? "模型"} · ${effortText}`}
            aria-expanded={open}
            data-effort={thinkingEffort}
            onClick={onToggle}
          >
            <svg
              className="lunac-ag-pill__sparkle"
              width="14"
              height="14"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.8"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <rect x="7.5" y="7.5" width="9" height="9" rx="2" />
              <path d="M10 3v2.5M14 3v2.5M10 18.5V21M14 18.5V21M3 10h2.5M3 14h2.5M18.5 10H21M18.5 14H21" />
            </svg>
            <span className="lunac-ag-pill__primary lunac-ag-pill__primary--ellipsis">
              {model?.name ?? "模型"}
            </span>
            <span className="lunac-model-pill__sep" aria-hidden="true">{`·`}</span>
            <span className="lunac-model-pill__effort">{effortText}</span>
            {ChevronGlyph}
          </button>
          {open ? (
            <V2ModalCard
              title="模型与思考力度"
              testId="composer-model-modal"
              hint="切换后下一回合生效；当前运行中会在本轮结束后生效。"
              onClose={onClose}
            >
              {models.length === 0 ? (
                <span className="lunac-input-card__menu-empty">暂无模型</span>
              ) : (
                models.map((item) => {
                  const active = item.id === activeModelId;
                  // Batch 2 / 独立思考力度：每一行只反映**这只模型自己**的档位；
                  // 只有当前激活模型才回落到全局 `thinkingEffort`，其余未覆盖的
                  // 模型保持「一个都不亮」，改 A 不会再让 B 跟着亮。
                  const rowEffort = modelRowEffort(item, active, thinkingEffort);
                  return (
                    <div
                      key={item.id}
                      className="lunac-v2-modal__row lunac-model-row"
                      data-active={active ? "true" : "false"}
                      data-testid="composer-model-row"
                    >
                      <button
                        type="button"
                        role="menuitemradio"
                        aria-checked={active}
                        className="lunac-v2-modal__item-main"
                        aria-label={`模型 ${item.name}`}
                        title={item.name}
                        onClick={() => onSelectModel?.(item.id)}
                      >
                        <span className="lunac-v2-modal__radio" />
                        <span className="lunac-model-row__text">
                          <span className="lunac-v2-modal__name">{item.name}</span>
                          <span className="lunac-model-row__sub">{modelRowSubtitle(item.id)}</span>
                        </span>
                      </button>
                      <span className="lunac-model-row__segments" role="group" aria-label="思考力度">
                        {THINKING_EFFORTS.map((row) => (
                          <button
                            key={row.id}
                            type="button"
                            className="lunac-model-row__segment"
                            aria-pressed={row.id === rowEffort}
                            aria-label={`思考力度 ${row.label}`}
                            onClick={() =>
                              onModelThinkingEffortChange
                                ? onModelThinkingEffortChange(item.id, row.id)
                                : onThinkingEffortChange?.(row.id)
                            }
                          >
                            {row.label}
                          </button>
                        ))}
                      </span>
                    </div>
                  );
                })
              )}
            </V2ModalCard>
          ) : null}
        </div>
  );
}

export interface RunModePickerProps {
  open: boolean;
  runMode: RunMode;
  runModeLabel: string;
  onOpen: () => void;
  onClose: () => void;
  onRunModeChange?: (mode: RunMode) => void;
}

export function RunModePicker({
  open,
  runMode,
  runModeLabel,
  onOpen,
  onClose,
  onRunModeChange,
}: RunModePickerProps) {
  return (
        <div className="lunac-input-card__menu-wrap lunac-input-card__menu-wrap--end">
          <button
            type="button"
            className="lunac-input-card__run-mode lunac-run-mode-pill"
            data-mode={runMode}
            aria-label={`审批方式 ${runModeLabel}`}
            title={`审批方式：${runModeLabel}`}
            aria-expanded={open}
            onClick={onOpen}
          >
            <svg
              width="13"
              height="13"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              {runMode === "auto" ? (
                <path d="M13 2L4 14h7l-1 8 9-12h-7z" />
              ) : runMode === "manual" ? (
                <>
                  <rect x="5" y="11" width="14" height="10" rx="2" />
                  <path d="M8 11V7a4 4 0 0 1 8 0v4" />
                </>
              ) : (
                <>
                  <path d="M12 3l7 3v6c0 4.5-3 7.5-7 9-4-1.5-7-4.5-7-9V6l7-3z" />
                  <path d="M9 12l2 2 4-4" />
                </>
              )}
            </svg>
            <span className="lunac-input-card__run-mode-label">{runModeLabel}</span>
          </button>
          {open ? (
            <V2ModalCard
              title="审批方式"
              testId="composer-run-mode-modal"
              hint="切换后下一回合生效；当前运行中会在本轮结束后生效。"
              onClose={onClose}
            >
              {RUN_MODES.map((mode) => (
                <button
                  key={mode.id}
                  type="button"
                  role="menuitem"
                  className="lunac-v2-modal__row lunac-v2-modal__item--stacked"
                  data-active={mode.id === runMode ? "true" : "false"}
                  aria-label={mode.label}
                  onClick={() => {
                    onRunModeChange?.(mode.id);
                    onClose();
                  }}
                >
                  <span className="lunac-v2-modal__radio" />
                  <span className="lunac-v2-modal__name">{mode.label}</span>
                  <span className="lunac-v2-modal__desc">{RUN_MODE_DESCRIPTIONS[mode.id]}</span>
                </button>
              ))}
            </V2ModalCard>
          ) : null}
        </div>
  );
}
