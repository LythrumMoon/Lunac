/**
 * Raised chat input card (EM-09).
 *
 * Top-left persona switcher, image thumbnails (including BMP), quote / command
 * chips, six-line textarea, slash-command palette, and the bottom toolbar with
 * +, one combined `model · effort` pill, Run Mode, and Send/Stop. Every picker
 * opens the same v2 centered card inside the chat column.
 */

import { useMemo, useState, type DragEvent, type ReactNode } from "react";

export type ThinkingEffort = "off" | "low" | "medium" | "high";
export type RunMode = "manual" | "allowlist" | "auto";

export interface InputAttachment {
  id?: string;
  path: string;
  name?: string;
  /** MIME type when the attachment came from a drop or a paste. */
  mime?: string;
  /** Data URL for pasted / dropped images that carry no readable path. */
  src?: string;
  /** Byte size when the browser reported one; used for the hover title. */
  size?: number;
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

/** A passage quoted out of the chat stream, shown as a removable chip. */
export interface QuoteChip {
  id: string;
  turnId?: string;
  /** 1-based turn index the passage came from. */
  turnIndex: number;
  role: "user" | "assistant";
  excerpt: string;
}

/** A slash command staged as a chip instead of plain text. */
export interface CommandChip {
  id: string;
  command: string;
}

/** Chip label keeps the passage readable but short; the excerpt itself is kept whole. */
export const QUOTE_CHIP_LABEL_MAX = 60;
/** Longest passage embedded in the outgoing message. */
export const QUOTE_CONTEXT_MAX = 400;

export function quoteChipLabel(excerpt: string, max = QUOTE_CHIP_LABEL_MAX): string {
  const flat = excerpt.replace(/\s+/g, " ").trim();
  if (flat.length <= max) {
    return flat;
  }
  return `${flat.slice(0, Math.max(0, max - 3)).trimEnd()}...`;
}

export function quoteRoleLabel(role: QuoteChip["role"]): string {
  return role === "user" ? "用户" : "AI";
}

/**
 * Structured location context prepended to the outgoing message so the model
 * knows exactly which turn and passage a quote points at.
 *
 * `[引用自第 2 轮 AI 回复]: "..."`, one line block per quote, then a blank line.
 */
export function quoteContextBlock(quotes: readonly QuoteChip[]): string {
  if (quotes.length === 0) {
    return "";
  }
  const lines = quotes.map((quote) => {
    const passage = quote.excerpt.replace(/\s+/g, " ").trim().slice(0, QUOTE_CONTEXT_MAX);
    return `[引用自第 ${quote.turnIndex} 轮 ${quoteRoleLabel(quote.role)} 回复]: "${passage}"`;
  });
  return `${lines.join("\n")}\n\n`;
}

/** Full message body handed to `onSend`, quote context included. */
export function composeOutgoingMessage(
  value: string,
  quotes: readonly QuoteChip[] = [],
  commands: readonly CommandChip[] = [],
): string {
  const commandPrefix = commands.map((chip) => chip.command.trim()).filter(Boolean);
  const parts: string[] = [];
  const context = quoteContextBlock(quotes);
  if (context) {
    parts.push(context.trimEnd());
  }
  if (commandPrefix.length > 0) {
    parts.push(commandPrefix.join(" "));
  }
  const body = value.trim();
  if (body) {
    parts.push(body);
  }
  return parts.join("\n\n");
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
  /** Files dropped onto the card or pasted with Ctrl+V. */
  onAttachFiles?: (attachments: InputAttachment[]) => void;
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
  /** Passages quoted from the stream, rendered as chips above the textarea. */
  quotes?: readonly QuoteChip[];
  onRemoveQuote?: (id: string) => void;
  /** Slash commands staged as chips. */
  commands?: readonly CommandChip[];
  onRemoveCommand?: (id: string) => void;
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

/** Effort always renders as `思考 关 / 思考 低 / 思考 中 / 思考 高`, pill and pager alike. */
export function effortLabel(effort: ThinkingEffort): string {
  const row = THINKING_EFFORTS.find((item) => item.id === effort);
  return `思考 ${row?.label ?? "中"}`;
}

export const RUN_MODES: ReadonlyArray<{ id: RunMode; label: string }> = [
  { id: "allowlist", label: "白名单" },
  { id: "manual", label: "逐次询问" },
  { id: "auto", label: "完全自动" },
];

export const SLASH_COMMANDS: readonly SlashCommand[] = [
  { name: "/new", description: "新建对话" },
  { name: "/sessions", description: "切换历史会话" },
  { name: "/clear", description: "清空输入" },
  { name: "/compact", description: "压缩上下文" },
  { name: "/help", description: "查看命令帮助" },
  { name: "/mode", description: "切换审批方式 手动 / 白名单 / 自动" },
  { name: "/think", description: "切换思考力度 关 / 低 / 中 / 高" },
  { name: "/undo", description: "撤销上一轮" },
];

const IMAGE_EXTENSIONS = new Set([
  ".png",
  ".jpg",
  ".jpeg",
  ".gif",
  ".bmp",
  ".webp",
  ".svg",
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

/**
 * Image detection for dropped / pasted items: the MIME type and the data URL
 * win over the extension, so a screenshot pasted straight from the clipboard
 * still renders as a thumbnail.
 */
export function isImageAttachment(attachment: InputAttachment): boolean {
  const mime = attachment.mime?.trim().toLowerCase() ?? "";
  if (mime.startsWith("image/")) {
    return true;
  }
  const src = attachment.src?.trim().toLowerCase() ?? "";
  if (src.startsWith("data:image/")) {
    return true;
  }
  return isImagePath(attachment.path);
}

/** Thumbnail source: the in-memory data URL when present, else the file URL. */
export function attachmentSrc(attachment: InputAttachment): string {
  return attachment.src && attachment.src.trim() ? attachment.src : fileUrl(attachment.path);
}

/**
 * Electron puts the real absolute path on the dropped `File`; the plain name is
 * only a fallback for the browser sandbox.
 */
export function droppedFilePath(file: File): string {
  return normalizeLocalPath(resolveLocalFilePath(file)) || file.name;
}

/**
 * Exact absolute disk path for a dropped or pasted `File`.
 *
 * The preload bridge (`getPathForFile`) wins because it is the only source that
 * is correct in a sandboxed renderer; Electron's `File.path` is the fallback.
 * Returns `""` for a pure in-memory file (a pasted screenshot), which is the
 * only case that may be staged as a data URL.
 */
export function resolveLocalFilePath(file: File): string {
  const bridge = (
    window as unknown as {
      lunac?: { getPathForFile?: (f: File) => string };
    }
  ).lunac?.getPathForFile;
  let resolved = "";
  if (typeof bridge === "function") {
    try {
      resolved = bridge(file) ?? "";
    } catch {
      resolved = "";
    }
  }
  if (!resolved) {
    const withPath = file as File & { path?: string };
    resolved = typeof withPath.path === "string" ? withPath.path : "";
  }
  return resolved.trim();
}

/**
 * Drop the Windows extended-length prefix (`\\?\`, `\\?\UNC\`) so the path the
 * model receives is the plain one it can open in a single `Read` step.
 */
export function normalizeLocalPath(path: string): string {
  const value = path.trim().replace(/^"+|"+$/g, "");
  if (!value) {
    return "";
  }
  const unc = /^\\\\\?\\UNC\\(.+)$/i.exec(value);
  if (unc) {
    return `\\\\${unc[1]}`;
  }
  const plain = /^\\\\\?\\(.+)$/i.exec(value);
  if (plain) {
    return plain[1];
  }
  return value;
}

function readFileAsDataUrl(file: File): Promise<string | null> {
  if (typeof FileReader === "undefined") {
    return Promise.resolve(null);
  }
  return new Promise((resolve) => {
    const reader = new FileReader();
    reader.onload = () => resolve(typeof reader.result === "string" ? reader.result : null);
    reader.onerror = () => resolve(null);
    reader.readAsDataURL(file);
  });
}

/**
 * Turn dropped or pasted `File` objects into composer attachments. Every file
 * type is accepted; images additionally carry a data URL so the thumbnail shows
 * up immediately.
 */
export async function attachmentsFromFiles(
  files: readonly File[],
  stamp = Date.now(),
): Promise<InputAttachment[]> {
  const next: InputAttachment[] = [];
  for (const [index, file] of files.entries()) {
    // Zero-copy: keep the real absolute path; only a file with NO disk path (a
    // pasted screenshot) falls back to its bare name plus a data URL.
    const path = droppedFilePath(file);
    const mime = file.type || undefined;
    const attachment: InputAttachment = {
      id: `att-${stamp}-${index}`,
      path,
      name: file.name || path,
      mime,
      size: typeof file.size === "number" ? file.size : undefined,
    };
    const hasDiskPath = normalizeLocalPath(path).length > 0 && path !== file.name;
    if (hasDiskPath) {
      // Nothing is copied into a Lunac folder: the model reads the original.
      next.push(attachment);
      continue;
    }
    if (mime?.toLowerCase().startsWith("image/")) {
      const src = await readFileAsDataUrl(file);
      if (src) {
        attachment.src = src;
      }
    }
    next.push(attachment);
  }
  return next;
}

/** Files carried by a paste: clipboard items first, then the plain file list. */
export function filesFromClipboard(data: DataTransfer | null | undefined): File[] {
  if (!data) {
    return [];
  }
  const files: File[] = [];
  for (const item of Array.from(data.items ?? [])) {
    if (item.kind !== "file") {
      continue;
    }
    const file = item.getAsFile();
    if (file) {
      files.push(file);
    }
  }
  if (files.length === 0) {
    files.push(...Array.from(data.files ?? []));
  }
  return files;
}

export function fileUrl(path: string): string {
  const normalized = path.replace(/\\/g, "/");
  return `file:///${encodeURI(normalized).replace(/#/g, "%23")}`;
}

/**
 * Row subtitle in the model card: the provider prefix when the id carries one
 * (`openai:gpt-5` -> `OpenAI`), otherwise plain `自定义模型`.
 */
export function modelRowSubtitle(id: string): string {
  const separator = id.indexOf(":");
  if (separator <= 0) {
    return "自定义模型";
  }
  const provider = id.slice(0, separator).trim();
  return provider ? `${provider.slice(0, 1).toUpperCase()}${provider.slice(1)}` : "自定义模型";
}

export interface SlashPaletteState {
  /** Lowercase query after the slash token, may be empty. */
  query: string;
  /** Character index of the triggering slash. */
  start: number;
  /** Text after the token; empty while the palette is still collecting. */
  prefix: string;
}

/**
 * Locate the slash token that should drive the palette. The leading `/` keeps
 * working as before, and a trailing token anywhere in the input (`hello /`) now
 * opens the palette too. The token must reach the end of the input.
 */
export function findSlashPalette(value: string): SlashPaletteState | null {
  const trailing = /(^|\s)\/([^\s/]*)$/.exec(value);
  if (!trailing) {
    return null;
  }
  const start = trailing.index + trailing[1].length;
  return { query: trailing[2].toLowerCase(), start, prefix: value.slice(0, start) };
}

export function matchSlashCommands(
  value: string,
  commands: readonly SlashCommand[] = SLASH_COMMANDS,
): SlashCommand[] {
  const palette = findSlashPalette(value);
  if (!palette) {
    return [];
  }
  return commands.filter((command) => command.name.startsWith(`/${palette.query}`));
}

const CloseGlyph = (
  <svg
    width="10"
    height="10"
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    strokeWidth="2"
    strokeLinecap="round"
    aria-hidden="true"
  >
    <path d="M6 6l12 12" />
    <path d="M18 6L6 18" />
  </svg>
);

const ChevronGlyph = (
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
);

export interface V2ModalCardProps {
  title: string;
  onClose: () => void;
  /** One-line note under the rows; omitted means no note. */
  hint?: string;
  testId?: string;
  children: ReactNode;
}

/**
 * The one modal shape every composer picker uses: a scrim inside the chat
 * column, a bordered card centered on it, a clean title, radio rows, and a
 * single `关闭` foot button.
 */
export function V2ModalCard({ title, onClose, hint, testId, children }: V2ModalCardProps) {
  return (
    <div className="lunac-v2-modal-backdrop lunac-composer-modal" onClick={onClose}>
      <div
        className="lunac-v2-modal lunac-composer-modal__card"
        role="dialog"
        aria-modal="true"
        aria-label={title}
        data-testid={testId ?? "composer-modal"}
        onClick={(event) => event.stopPropagation()}
      >
        <div className="lunac-v2-modal__title">{title}</div>
        <div className="lunac-v2-modal__list">{children}</div>
        {hint ? <div className="lunac-v2-modal__hint">{hint}</div> : null}
        <div className="lunac-v2-modal__foot">
          <button type="button" className="lunac-v2-modal__close" onClick={onClose}>
            关闭
          </button>
        </div>
      </div>
    </div>
  );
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
  onAttachFiles,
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
  quotes = [],
  onRemoveQuote,
  commands = [],
  onRemoveCommand,
  minLines = 6,
}: ChatInputCardProps) {
  const [personaOpen, setPersonaOpen] = useState(false);
  const [modelOpen, setModelOpen] = useState(false);
  const [runModeOpen, setRunModeOpen] = useState(false);
  const [dragging, setDragging] = useState(false);
  const slashMatches = useMemo(() => matchSlashCommands(value), [value]);
  const palette = useMemo(() => findSlashPalette(value), [value]);
  const slashStart = palette?.start ?? 0;
  const persona = personas.find((item) => item.id === activePersonaId);
  const model = models.find((item) => item.id === activeModelId);
  const runModeLabel = RUN_MODES.find((item) => item.id === runMode)?.label ?? "白名单";
  const currentEffortLabel = effortLabel(thinkingEffort);
  const usagePercent = contextUsagePercent(tokenUsage);
  const usageUsed = Math.max(0, Math.trunc(tokenUsage?.used ?? 0));
  const usageLimit = Math.max(1, Math.trunc(tokenUsage?.limit ?? DEFAULT_CONTEXT_LIMIT));
  const canSend = value.trim().length > 0 || quotes.length > 0 || commands.length > 0;

  const send = () => {
    if (!canSend) {
      return;
    }
    onSend?.(composeOutgoingMessage(value, quotes, commands));
  };

  const closeAll = () => {
    setPersonaOpen(false);
    setModelOpen(false);
    setRunModeOpen(false);
  };

  const ingestFiles = (files: readonly File[]) => {
    if (!onAttachFiles || files.length === 0) {
      return;
    }
    void attachmentsFromFiles(files).then((added) => {
      if (added.length > 0) {
        onAttachFiles(added);
      }
    });
  };

  return (
    <section
      className="lunac-input-card"
      aria-label="对话输入"
      data-dragging={dragging ? "true" : "false"}
      onDragOver={(event) => {
        if (Array.from(event.dataTransfer?.types ?? []).includes("Files")) {
          event.preventDefault();
          setDragging(true);
        }
      }}
      onDragLeave={(event) => {
        const next = event.relatedTarget as Node | null;
        if (!next || !event.currentTarget.contains(next)) {
          setDragging(false);
        }
      }}
      onDrop={(event: DragEvent<HTMLElement>) => {
        event.preventDefault();
        setDragging(false);
        ingestFiles(Array.from(event.dataTransfer?.files ?? []));
      }}
      onPaste={(event) => {
        // Ctrl+V anywhere on the card (not only in the textarea) attaches files.
        const files = filesFromClipboard(event.clipboardData);
        if (files.length === 0) {
          return;
        }
        event.preventDefault();
        ingestFiles(files);
      }}
    >
      <div className="lunac-input-card__top lunac-input-card__top--divided">
        {attachments.length > 0 ? (
          <div className="lunac-input-card__attach-strip" data-testid="composer-attachments">
            {attachments.map((attachment) => {
              const label = attachmentLabel(attachment);
              const id = attachment.id ?? attachment.path;
              const title = attachment.size
                ? `${attachment.path} · ${attachment.size} B`
                : attachment.path;
              return isImageAttachment(attachment) ? (
                <span
                  key={id}
                  className="lunac-input-card__thumb"
                  data-testid="attachment-thumb-wrap"
                  title={title}
                >
                  <img
                    data-testid="attachment-thumb"
                    src={attachmentSrc(attachment)}
                    alt={label}
                    width={28}
                    height={28}
                  />
                  {onRemoveAttachment ? (
                    <button
                      type="button"
                      className="lunac-input-card__thumb-remove"
                      aria-label={`移除附件 ${label}`}
                      onClick={() => onRemoveAttachment(id)}
                    >
                      {CloseGlyph}
                    </button>
                  ) : null}
                </span>
              ) : (
                <span
                  key={id}
                  className="lunac-input-card__pill"
                  data-testid="attachment-pill"
                  title={title}
                >
                  <svg
                    className="lunac-input-card__pill-icon"
                    width="11"
                    height="11"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="1.9"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                    aria-hidden="true"
                  >
                    <path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z" />
                    <path d="M14 3v5h5" />
                  </svg>
                  <span className="lunac-input-card__pill-name">{label}</span>
                  {onRemoveAttachment ? (
                    <button
                      type="button"
                      className="lunac-input-card__pill-remove"
                      aria-label={`移除附件 ${label}`}
                      onClick={() => onRemoveAttachment(id)}
                    >
                      {CloseGlyph}
                    </button>
                  ) : null}
                </span>
              );
            })}
          </div>
        ) : null}
        <span className="lunac-input-card__spacer" />
        <div className="lunac-input-card__menu-wrap">
          <button
            type="button"
            className="lunac-input-card__persona lunac-ag-pill"
            aria-label="人格"
            aria-expanded={personaOpen}
            onClick={() => {
              closeAll();
              setPersonaOpen((open) => !open);
            }}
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
          {personaOpen ? (
            <V2ModalCard title="人格预设" testId="composer-persona-modal" onClose={() => setPersonaOpen(false)}>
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
                      setPersonaOpen(false);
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
      </div>

      {quotes.length > 0 || commands.length > 0 ? (
        <div className="lunac-input-card__chips" data-testid="composer-chips" aria-label="已附加内容">
          {quotes.map((quote) => (
            <span
              key={quote.id}
              className="lunac-composer-chip lunac-composer-chip--quote"
              data-testid="composer-quote-chip"
              data-turn-index={quote.turnIndex}
              title={`引用自第 ${quote.turnIndex} 轮：${quote.excerpt}`}
            >
              <svg
                className="lunac-composer-chip__icon"
                width="11"
                height="11"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <path d="M9 7H6a2 2 0 0 0-2 2v3a2 2 0 0 0 2 2h1v2a2 2 0 0 1-2 2" />
                <path d="M19 7h-3a2 2 0 0 0-2 2v3a2 2 0 0 0 2 2h1v2a2 2 0 0 1-2 2" />
              </svg>
              <span className="lunac-composer-chip__text">{quoteChipLabel(quote.excerpt)}</span>
              <span className="lunac-composer-chip__meta">
                第 {quote.turnIndex} 轮 · {quoteRoleLabel(quote.role)}
              </span>
              {onRemoveQuote ? (
                <button
                  type="button"
                  className="lunac-composer-chip__remove"
                  aria-label={`移除引用 ${quoteChipLabel(quote.excerpt, 24)}`}
                  onClick={() => onRemoveQuote(quote.id)}
                >
                  {CloseGlyph}
                </button>
              ) : null}
            </span>
          ))}
          {commands.map((chip) => (
            <span
              key={chip.id}
              className="lunac-composer-chip lunac-composer-chip--command"
              data-testid="composer-command-chip"
            >
              <svg
                className="lunac-composer-chip__icon"
                width="11"
                height="11"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="2.2"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <path d="M5 7l5 5l-5 5" />
                <path d="M13 17h6" />
              </svg>
              <span className="lunac-composer-chip__text">{chip.command}</span>
              {onRemoveCommand ? (
                <button
                  type="button"
                  className="lunac-composer-chip__remove"
                  aria-label={`移除命令 ${chip.command}`}
                  onClick={() => onRemoveCommand(chip.id)}
                >
                  {CloseGlyph}
                </button>
              ) : null}
            </span>
          ))}
        </div>
      ) : null}

      {slashMatches.length > 0 ? (
        <div className="lunac-input-card__slash" role="listbox" aria-label="斜杠命令">
          {slashMatches.map((command) => {
            return (
              <button
                key={command.name}
                type="button"
                role="option"
                aria-selected="false"
                onClick={() => onChange(`${value.slice(0, slashStart)}${command.name} `)}
              >
                <span className="lunac-input-card__slash-name">{command.name}</span>
                <span className="lunac-input-card__slash-desc">{command.description}</span>
              </button>
            );
          })}
        </div>
      ) : null}

      <textarea
        className="lunac-input-card__textarea"
        aria-label="消息"
        rows={minLines}
        value={value}
        placeholder="随便问..."
        onChange={(event) => onChange(event.target.value)}
        onPaste={(event) => {
          const files = filesFromClipboard(event.clipboardData);
          if (files.length === 0) {
            return;
          }
          event.stopPropagation();
          event.preventDefault();
          ingestFiles(files);
        }}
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
            className="lunac-input-card__model lunac-ag-pill lunac-model-pill"
            aria-label={`模型 ${model?.name ?? "未选择"} · ${currentEffortLabel}`}
            title={`${model?.name ?? "模型"} · ${currentEffortLabel}`}
            aria-expanded={modelOpen}
            data-effort={thinkingEffort}
            onClick={() => {
              closeAll();
              setModelOpen((open) => !open);
            }}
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
            <span className="lunac-model-pill__effort">{currentEffortLabel}</span>
            {ChevronGlyph}
          </button>
          {modelOpen ? (
            <V2ModalCard
              title="模型与思考力度"
              testId="composer-model-modal"
              hint="切换后下一回合生效；当前运行中会在本轮结束后生效。"
              onClose={() => setModelOpen(false)}
            >
              {models.length === 0 ? (
                <span className="lunac-input-card__menu-empty">暂无模型</span>
              ) : (
                models.map((item) => {
                  const active = item.id === activeModelId;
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
                            aria-pressed={row.id === thinkingEffort}
                            aria-label={`思考力度 ${row.label}`}
                            onClick={() => onThinkingEffortChange?.(row.id)}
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

        <span className="lunac-input-card__spacer" />

        <div className="lunac-input-card__menu-wrap lunac-input-card__menu-wrap--end">
          <button
            type="button"
            className="lunac-input-card__run-mode lunac-run-mode-pill"
            data-mode={runMode}
            aria-label={`审批方式 ${runModeLabel}`}
            title={`审批方式：${runModeLabel}`}
            aria-expanded={runModeOpen}
            onClick={() => {
              closeAll();
              setRunModeOpen(true);
            }}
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
          {runModeOpen ? (
            <V2ModalCard
              title="审批方式"
              testId="composer-run-mode-modal"
              hint="切换后下一回合生效；当前运行中会在本轮结束后生效。"
              onClose={() => setRunModeOpen(false)}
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
                    setRunModeOpen(false);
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
            disabled={!canSend}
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
