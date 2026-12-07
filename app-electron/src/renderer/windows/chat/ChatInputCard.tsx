/**
 * Raised chat input card (EM-09).
 *
 * Top-left persona switcher, image thumbnails (including BMP), six-line
 * textarea, slash-command palette, and the bottom toolbar with +, model,
 * four Thinking Effort pills, Run Mode, and Send/Stop.
 */

import { useMemo, useState } from "react";

export type ThinkingEffort = "off" | "low" | "medium" | "high";
export type RunMode = "manual" | "allowlist" | "auto";

export interface InputAttachment {
  id?: string;
  path: string;
  name?: string;
}

export interface PersonaOption {
  id: string;
  name: string;
}

export interface ModelOption {
  id: string;
  name: string;
}

export interface SlashCommand {
  name: string;
  description: string;
}

export interface TokenUsage {
  used: number;
  limit?: number;
}

export const DEFAULT_CONTEXT_LIMIT = 200_000;

export function contextUsagePercent(usage?: TokenUsage): number {
  if (!usage || usage.used <= 0) {
    return 0;
  }
  const limit = Math.max(1, Math.trunc(usage.limit ?? DEFAULT_CONTEXT_LIMIT));
  return Math.max(0, Math.min(100, Math.round((usage.used / limit) * 100)));
}

export function formatTokenCount(value: number): string {
  const count = Math.max(0, Math.trunc(Number.isFinite(value) ? value : 0));
  if (count < 1000) {
    return String(count);
  }
  if (count < 1_000_000) {
    return `${(count / 1000).toFixed(count < 100_000 ? 1 : 0)}k`;
  }
  return `${(count / 1_000_000).toFixed(1)}m`;
}

export interface ChatInputCardProps {
  value: string;
  onChange: (value: string) => void;
  onSend?: (value: string) => void;
  onStop?: () => void;
  running?: boolean;
  attachments?: readonly InputAttachment[];
  onAddAttachment?: () => void;
  onRemoveAttachment?: (id: string) => void;
  personas?: readonly PersonaOption[];
  activePersonaId?: string;
  onSelectPersona?: (id: string) => void;
  models?: readonly ModelOption[];
  activeModelId?: string;
  onSelectModel?: (id: string) => void;
  thinkingEffort?: ThinkingEffort;
  onThinkingEffortChange?: (effort: ThinkingEffort) => void;
  runMode?: RunMode;
  onRunModeChange?: (mode: RunMode) => void;
  /** Opens the universal workspace search from the input toolbar. */
  onOpenSearch?: () => void;
  /** Toggles the independent side-question drawer. */
  sideChatOpen?: boolean;
  onOpenSideChat?: () => void;
  /** Real session token usage shown under the composer. */
  tokenUsage?: TokenUsage;
  minLines?: number;
}

export const RUN_MODE_DESCRIPTIONS: Readonly<Record<RunMode, string>> = {
  allowlist: "白名单内的工具自动放行，其余写入与命令仍逐次询问。",
  manual: "每一次写入、命令与网络访问都会先询问你。",
  auto: "完全自动执行，不再逐次询问；请只在可信工作区使用。",
};

export const THINKING_EFFORTS: ReadonlyArray<{ id: ThinkingEffort; label: string }> = [
  { id: "off", label: "关" },
  { id: "low", label: "低" },
  { id: "medium", label: "中" },
  { id: "high", label: "高" },
];

export const RUN_MODES: ReadonlyArray<{ id: RunMode; label: string }> = [
  { id: "allowlist", label: "白名单" },
  { id: "manual", label: "逐次询问" },
  { id: "auto", label: "完全自动" },
];

export const SLASH_COMMANDS: readonly SlashCommand[] = [
  { name: "/new", description: "新建对话" },
  { name: "/sessions", description: "切换历史会话" },
  { name: "/undo", description: "撤销上一轮" },
  { name: "/compact", description: "压缩上下文" },
  { name: "/clear", description: "清空输入" },
  { name: "/help", description: "查看命令帮助" },
];

const IMAGE_EXTENSIONS = new Set([
  ".png",
  ".jpg",
  ".jpeg",
  ".gif",
  ".bmp",
  ".webp",
  ".ico",
  ".tif",
  ".tiff",
]);

export function isImagePath(path: string): boolean {
  const lower = path.trim().toLowerCase();
  const dot = lower.lastIndexOf(".");
  return dot >= 0 && IMAGE_EXTENSIONS.has(lower.slice(dot));
}

export function attachmentLabel(attachment: InputAttachment): string {
  if (attachment.name) {
    return attachment.name;
  }
  const normalized = attachment.path.replace(/\\/g, "/");
  const parts = normalized.split("/");
  return parts[parts.length - 1] || attachment.path;
}

export function fileUrl(path: string): string {
  const normalized = path.replace(/\\/g, "/");
  return `file:///${encodeURI(normalized).replace(/#/g, "%23")}`;
}

export function matchSlashCommands(
  value: string,
  commands: readonly SlashCommand[] = SLASH_COMMANDS,
): SlashCommand[] {
  const trimmed = value.trim();
  if (!trimmed.startsWith("/") || trimmed.includes(" ")) {
    return [];
  }
  return commands.filter((command) => command.name.startsWith(trimmed.toLowerCase()));
}

export function ChatInputCard({
  value,
  onChange,
  onSend,
  onStop,
  running = false,
  attachments = [],
  onAddAttachment,
  onRemoveAttachment,
  personas = [],
  activePersonaId,
  onSelectPersona,
  models = [],
  activeModelId,
  onSelectModel,
  thinkingEffort = "medium",
  onThinkingEffortChange,
  runMode = "allowlist",
  onRunModeChange,
  tokenUsage,
  minLines = 6,
}: ChatInputCardProps) {
  const [personaOpen, setPersonaOpen] = useState(false);
  const [modelOpen, setModelOpen] = useState(false);
  const [runModeOpen, setRunModeOpen] = useState(false);
  const slashMatches = useMemo(() => matchSlashCommands(value), [value]);
  const persona = personas.find((item) => item.id === activePersonaId);
  const model = models.find((item) => item.id === activeModelId);
  const runModeLabel = RUN_MODES.find((item) => item.id === runMode)?.label ?? "白名单";
  const usagePercent = contextUsagePercent(tokenUsage);
  const usageUsed = Math.max(0, Math.trunc(tokenUsage?.used ?? 0));
  const usageLimit = Math.max(1, Math.trunc(tokenUsage?.limit ?? DEFAULT_CONTEXT_LIMIT));

  const send = () => {
    if (!value.trim()) {
      return;
    }
    onSend?.(value);
  };

  return (
    <section className="lunac-input-card" aria-label="对话输入">
      <div className="lunac-input-card__top lunac-input-card__top--divided">
        <span className="lunac-input-card__spacer" />
        <div className="lunac-input-card__menu-wrap">
          <button
            type="button"
            className="lunac-input-card__persona lunac-ag-pill"
            aria-label="人格"
            aria-expanded={personaOpen}
            onClick={() => setPersonaOpen((open) => !open)}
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
            <svg
              width="11"
              height="11"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              aria-hidden="true"
            >
              <path d="M6 9l6 6l6-6" />
            </svg>
          </button>
          {personaOpen ? (
            <div className="lunac-v2-modal-backdrop" onClick={() => setPersonaOpen(false)}>
              <div
                className="lunac-v2-modal"
                role="menu"
                aria-label="选择人格"
                onClick={(e) => e.stopPropagation()}
              >
                <div className="lunac-v2-modal__title">人格预设</div>
                <div className="lunac-v2-modal__list">
                  {personas.length === 0 ? (
                    <span className="lunac-input-card__menu-empty">暂无预设</span>
                  ) : (
                    personas.map((item) => (
                      <button
                        key={item.id}
                        type="button"
                        role="menuitem"
                        className="lunac-v2-modal__item"
                        data-active={item.id === activePersonaId ? "true" : "false"}
                        onClick={() => {
                          onSelectPersona?.(item.id);
                          setPersonaOpen(false);
                        }}
                      >
                        <span className="lunac-v2-modal__radio" />
                        <span className="lunac-v2-modal__name">{item.name}</span>
                        {item.id === activePersonaId ? (
                          <span className="lunac-v2-modal__badge">当前</span>
                        ) : null}
                      </button>
                    ))
                  )}
                </div>
                <div className="lunac-v2-modal__foot">
                  <button
                    type="button"
                    className="lunac-v2-modal__close"
                    onClick={() => setPersonaOpen(false)}
                  >
                    关闭
                  </button>
                </div>
              </div>
            </div>
          ) : null}
        </div>
      </div>

      {attachments.length > 0 ? (
        <div className="lunac-input-card__attachments">
          {attachments.map((attachment) => {
            const label = attachmentLabel(attachment);
            const id = attachment.id ?? attachment.path;
            return (
              <div key={id} className="lunac-input-card__attachment" title={attachment.path}>
                {isImagePath(attachment.path) ? (
                  <img
                    data-testid="attachment-thumb"
                    src={fileUrl(attachment.path)}
                    alt={label}
                    width={48}
                    height={48}
                  />
                ) : (
                  <span className="lunac-input-card__file">{label}</span>
                )}
                {onRemoveAttachment ? (
                  <button
                    type="button"
                    className="lunac-input-card__attachment-remove"
                    aria-label={`移除附件 ${label}`}
                    onClick={() => onRemoveAttachment(id)}
                  >
                    ×
                  </button>
                ) : null}
              </div>
            );
          })}
        </div>
      ) : null}

      {slashMatches.length > 0 ? (
        <div className="lunac-input-card__slash" role="listbox" aria-label="斜杠命令">
          {slashMatches.map((command) => (
            <button
              key={command.name}
              type="button"
              role="option"
              aria-selected="false"
              onClick={() => onChange(`${command.name} `)}
            >
              <span className="lunac-input-card__slash-name">{command.name}</span>
              <span className="lunac-input-card__slash-desc">{command.description}</span>
            </button>
          ))}
        </div>
      ) : null}

      <textarea
        className="lunac-input-card__textarea"
        aria-label="消息"
        rows={minLines}
        value={value}
        placeholder="随便问..."
        onChange={(event) => onChange(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Enter" && !event.shiftKey) {
            event.preventDefault();
            send();
          }
        }}
      />

      <div
        className="lunac-input-card__usage"
        data-testid="composer-usage-bar"
        data-percent={usagePercent}
        aria-label={`上下文用量 ${usagePercent}%`}
        title={`上下文用量 ${formatTokenCount(usageUsed)} / ${formatTokenCount(usageLimit)}`}
      >
        <div className="lunac-input-card__usage-track" aria-hidden="true">
          <span
            className="lunac-input-card__usage-fill"
            style={{ width: `${usagePercent}%` }}
          />
        </div>
        <span className="lunac-input-card__usage-percent">{usagePercent}%</span>
        <span className="lunac-input-card__usage-count">
          {formatTokenCount(usageUsed)}
          {usageUsed > 0 ? (
            <span className="lunac-input-card__usage-limit">
              {" / "}
              {formatTokenCount(usageLimit)}
            </span>
          ) : null}
        </span>
      </div>

      <div className="lunac-input-card__toolbar">
        <button
          type="button"
          className="lunac-input-card__icon-button"
          aria-label="添加附件"
          title="添加附件"
          onClick={onAddAttachment}
        >
          <svg
            width="15"
            height="15"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            aria-hidden="true"
          >
            <path d="M12 5v14" />
            <path d="M5 12h14" />
          </svg>
        </button>

        <div className="lunac-input-card__menu-wrap">
          <button
            type="button"
            className="lunac-input-card__model lunac-ag-pill"
            aria-label="模型"
            aria-expanded={modelOpen}
            onClick={() => setModelOpen((open) => !open)}
          >
            <svg
              className="lunac-ag-pill__sparkle"
              width="14"
              height="14"
              viewBox="0 0 24 24"
              fill="currentColor"
              aria-hidden="true"
            >
              <path d="M12 2l2.6 7.4L22 12l-7.4 2.6L12 22l-2.6-7.4L2 12l7.4-2.6z" />
            </svg>
            <span className="lunac-ag-pill__primary">{model?.name ?? "模型"}</span>
            <span className="lunac-ag-pill__secondary">
              {THINKING_EFFORTS.find((e) => e.id === thinkingEffort)?.label ?? "中"}
            </span>
            <svg
              width="11"
              height="11"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              aria-hidden="true"
            >
              <path d="M6 9l6 6l6-6" />
            </svg>
          </button>
          {modelOpen ? (
            <div className="lunac-v2-modal-backdrop" onClick={() => setModelOpen(false)}>
              <div
                className="lunac-v2-modal"
                role="menu"
                aria-label="模型与思考力度"
                onClick={(e) => e.stopPropagation()}
              >
                <div className="lunac-v2-modal__title">模型与思考力度</div>
                <div className="lunac-v2-modal__list">
                  {models.length === 0 ? (
                    <span className="lunac-input-card__menu-empty">暂无模型</span>
                  ) : (
                    models.map((item) => (
                      <div
                        key={item.id}
                        className="lunac-v2-modal__row"
                        data-active={item.id === activeModelId ? "true" : "false"}
                      >
                        <button
                          type="button"
                          role="menuitem"
                          className="lunac-v2-modal__item-main"
                          data-active={item.id === activeModelId ? "true" : "false"}
                          onClick={() => {
                            onSelectModel?.(item.id);
                            setModelOpen(false);
                          }}
                        >
                          <span className="lunac-v2-modal__radio" />
                          <span className="lunac-v2-modal__name">{item.name}</span>
                        </button>
                        {item.id === activeModelId ? (
                          <span className="lunac-v2-modal__badge">当前</span>
                        ) : null}
                      </div>
                    ))
                  )}
                </div>
                <div className="lunac-v2-modal__hint">
                  切换后下一回合生效；回合进行中会在收口后自动重启。
                </div>
                <div className="lunac-v2-modal__foot">
                  <button
                    type="button"
                    className="lunac-v2-modal__close"
                    onClick={() => setModelOpen(false)}
                  >
                    关闭
                  </button>
                </div>
              </div>
            </div>
          ) : null}
        </div>

        <div className="lunac-input-card__efforts" role="group" aria-label="思考强度">
          {THINKING_EFFORTS.map((effort) => (
            <button
              key={effort.id}
              type="button"
              className="lunac-input-card__effort"
              data-active={effort.id === thinkingEffort ? "true" : "false"}
              aria-label={`思考强度 ${effort.label}`}
              aria-pressed={effort.id === thinkingEffort}
              onClick={() => onThinkingEffortChange?.(effort.id)}
            >
              {effort.label}
            </button>
          ))}
        </div>

        <span className="lunac-input-card__spacer" />

        <button
          type="button"
          className="lunac-input-card__run-mode lunac-run-mode-pill"
          data-mode={runMode}
          aria-label={`运行方式 ${runModeLabel}`}
          title={`运行方式：${runModeLabel}`}
          aria-expanded={runModeOpen}
          onClick={() => setRunModeOpen(true)}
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
          <span>{runModeLabel}</span>
        </button>

        {runModeOpen ? (
          <div className="lunac-v2-modal-backdrop" onClick={() => setRunModeOpen(false)}>
            <div
              className="lunac-v2-modal"
              role="menu"
              aria-label="审批方式"
              onClick={(event) => event.stopPropagation()}
            >
              <div className="lunac-v2-modal__title">审批方式</div>
              <div className="lunac-v2-modal__list">
                {RUN_MODES.map((mode) => (
                  <button
                    key={mode.id}
                    type="button"
                    role="menuitem"
                    className="lunac-v2-modal__item lunac-v2-modal__item--stacked"
                    data-active={mode.id === runMode ? "true" : "false"}
                    aria-label={mode.label}
                    onClick={() => {
                      onRunModeChange?.(mode.id);
                      setRunModeOpen(false);
                    }}
                  >
                    <span className="lunac-v2-modal__radio" />
                    <span className="lunac-v2-modal__name">{mode.label}</span>
                    <span className="lunac-v2-modal__desc">
                      {RUN_MODE_DESCRIPTIONS[mode.id]}
                    </span>
                    {mode.id === runMode ? (
                      <span className="lunac-v2-modal__badge">当前</span>
                    ) : null}
                  </button>
                ))}
              </div>
              <div className="lunac-v2-modal__hint">
                审批方式会写入本机配置，并在下一轮对话重新加载后生效。
              </div>
              <div className="lunac-v2-modal__foot">
                <button
                  type="button"
                  className="lunac-v2-modal__close"
                  onClick={() => setRunModeOpen(false)}
                >
                  关闭
                </button>
              </div>
            </div>
          </div>
        ) : null}

        {running ? (
          <button
            type="button"
            className="lunac-input-card__stop lunac-icon-submit"
            aria-label="停止"
            title="停止"
            onClick={onStop}
          >
            <svg width="13" height="13" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
              <rect x="5" y="5" width="14" height="14" rx="2.5" />
            </svg>
          </button>
        ) : (
          <button
            type="button"
            className="lunac-input-card__send lunac-icon-submit"
            aria-label="发送"
            title="发送"
            disabled={!value.trim()}
            onClick={send}
          >
            <svg
              width="14"
              height="14"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2.3"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <path d="M12 19V5M5 12l7-7 7 7" />
            </svg>
          </button>
        )}
      </div>
    </section>
  );
}
