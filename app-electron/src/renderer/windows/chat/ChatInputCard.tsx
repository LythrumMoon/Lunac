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
  minLines?: number;
}

export const THINKING_EFFORTS: ReadonlyArray<{ id: ThinkingEffort; label: string }> = [
  { id: "off", label: "关" },
  { id: "low", label: "低" },
  { id: "medium", label: "中" },
  { id: "high", label: "高" },
];

export const RUN_MODES: ReadonlyArray<{ id: RunMode; label: string }> = [
  { id: "manual", label: "手动" },
  { id: "allowlist", label: "白名单" },
  { id: "auto", label: "自动" },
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
  minLines = 6,
}: ChatInputCardProps) {
  const [personaOpen, setPersonaOpen] = useState(false);
  const [modelOpen, setModelOpen] = useState(false);
  const slashMatches = useMemo(() => matchSlashCommands(value), [value]);
  const persona = personas.find((item) => item.id === activePersonaId);
  const model = models.find((item) => item.id === activeModelId);
  const runModeLabel = RUN_MODES.find((item) => item.id === runMode)?.label ?? "白名单";

  const cycleRunMode = () => {
    const index = RUN_MODES.findIndex((item) => item.id === runMode);
    const next = RUN_MODES[(index + 1) % RUN_MODES.length];
    onRunModeChange?.(next.id);
  };

  const send = () => {
    if (!value.trim()) {
      return;
    }
    onSend?.(value);
  };

  return (
    <section className="lunac-input-card" aria-label="对话输入">
      <div className="lunac-input-card__top">
        <div className="lunac-input-card__menu-wrap">
          <button
            type="button"
            className="lunac-input-card__persona"
            aria-label="人格"
            aria-expanded={personaOpen}
            onClick={() => setPersonaOpen((open) => !open)}
          >
            <span>{persona?.name ?? "人格"}</span>
            <svg
              width="10"
              height="10"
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
            <div className="lunac-input-card__menu" role="menu">
              {personas.length === 0 ? (
                <span className="lunac-input-card__menu-empty">暂无预设</span>
              ) : (
                personas.map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    role="menuitem"
                    data-active={item.id === activePersonaId ? "true" : "false"}
                    onClick={() => {
                      onSelectPersona?.(item.id);
                      setPersonaOpen(false);
                    }}
                  >
                    {item.name}
                  </button>
                ))
              )}
            </div>
          ) : null}
        </div>
        <span className="lunac-input-card__spacer" />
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
        placeholder="输入消息，Enter 发送，Shift+Enter 换行"
        onChange={(event) => onChange(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Enter" && !event.shiftKey) {
            event.preventDefault();
            send();
          }
        }}
      />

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
            className="lunac-input-card__model"
            aria-label="模型"
            aria-expanded={modelOpen}
            onClick={() => setModelOpen((open) => !open)}
          >
            {model?.name ?? "模型"}
          </button>
          {modelOpen ? (
            <div className="lunac-input-card__menu" role="menu">
              {models.length === 0 ? (
                <span className="lunac-input-card__menu-empty">暂无模型</span>
              ) : (
                models.map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    role="menuitem"
                    data-active={item.id === activeModelId ? "true" : "false"}
                    onClick={() => {
                      onSelectModel?.(item.id);
                      setModelOpen(false);
                    }}
                  >
                    {item.name}
                  </button>
                ))
              )}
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

        <button
          type="button"
          className="lunac-input-card__run-mode"
          aria-label={`运行方式 ${runModeLabel}`}
          title={`运行方式：${runModeLabel}`}
          onClick={cycleRunMode}
        >
          {runModeLabel}
        </button>

        <span className="lunac-input-card__spacer" />

        {running ? (
          <button
            type="button"
            className="lunac-input-card__stop"
            aria-label="停止"
            onClick={onStop}
          >
            停止
          </button>
        ) : (
          <button
            type="button"
            className="lunac-input-card__send"
            aria-label="发送"
            disabled={!value.trim()}
            onClick={send}
          >
            发送
          </button>
        )}
      </div>
    </section>
  );
}
