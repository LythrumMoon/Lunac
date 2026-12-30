/**
 * Raised chat input card (EM-09).
 *
 * Top-left persona switcher, image thumbnails (including BMP), quote / command
 * chips, six-line textarea, slash-command palette, and the bottom toolbar with
 * +, one combined `model · effort` pill, Run Mode, and Send/Stop. Every picker
 * opens the same v2 centered card inside the chat column.
 */

import {
  Fragment,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type DragEvent,
  type HTMLAttributes,
} from "react";
import { WalkieTalkieButton } from "./WalkieTalkieButton";
import { allSlashWorkflows, runEcosystemWorkflowAction } from "./slashWorkflows";
import {
  CommandChipIcon,
  SLASH_COMMANDS,
  findSlashCommandTokens,
  findSlashPalette,
  matchSlashCommands,
  slashChipBehindCaret,
  slashCommandEdit,
  type SlashCommand,
} from "./slashCommandChips";
import { AddContextMenu } from "./composer/AddContextMenu";
import {
  AttachmentStack,
  ComposerAttachmentCard,
  ComposerImageLightbox,
} from "./composer/ComposerAttachments";
import { ComposerChips } from "./composer/ComposerChips";
import { ModelPicker, PersonaPicker, RunModePicker } from "./composer/ComposerPickers";
import { ComposerUsageBar } from "./composer/ComposerUsageBar";
import { InlineReferenceChip } from "./composer/InlineReferenceChip";
import {
  attachmentsFromFiles,
  filesFromClipboard,
  groupAttachmentsByCategory,
  readLocalImagePreview,
  revealAttachmentInFileManager,
  validateAttachmentSizes,
} from "./composer/attachments";
import { RUN_MODES, type ChatInputCardProps } from "./composer/composerProps";
import {
  caretOffsetInEditor,
  chipSpanBehindCaret,
  insertPlainTextAtCaret,
  rememberComposerCaret,
  restoreCaretInEditor,
  serializeInlineEditor,
} from "./composer/inlineEditor";
import { composeOutgoingMessage } from "./composer/outgoing";
import {
  inlineReferenceToken,
  replaceInlineReference,
  splitInlineReferences,
  turnUsageTotal,
  type InputAttachment,
} from "./composer/types";
import {
  clear as clearComments,
  composeCommentsPrompt,
  focus as focusComment,
  remove as removeComment,
  useCommentQueue,
  type PreviewComment,
} from "../preview/commentQueue";
import { DEFAULT_CONTEXT_LIMIT, contextUsagePercent } from "./composer/usageFormat";

// 斜杠指令的光标判定、令牌识别与胶囊芯片渲染都在独立子模块
// `./slashCommandChips` 里；本模块只留状态与回调接线。既有调用方（含单测）
// 仍然可以从这里拿到同一批工具。
export {
  CommandChipIcon,
  SLASH_COMMANDS,
  SlashChipRow,
  findSlashCommandTokens,
  findSlashPalette,
  knownSlashCommandNames,
  matchSlashCommands,
  slashChipBehindCaret,
  slashCommandEdit,
  splitSlashCommands,
  type SlashChipTarget,
  type SlashCommand,
  type SlashCommandEdit,
  type SlashCommandSegment,
  type SlashCommandToken,
  type SlashPaletteState,
} from "./slashCommandChips";

// 域 B · 切片 B2：输入卡片按域拆到 `./composer/` 下，这里统一再导出，
// 既有调用方与单测的导入路径保持不变。
export * from "./composer/AddContextMenu";
export * from "./composer/ComposerAttachments";
export * from "./composer/ComposerChips";
export * from "./composer/ComposerPickers";
export * from "./composer/ComposerUsageBar";
export * from "./composer/InlineReferenceChip";
export * from "./composer/attachments";
export * from "./composer/composerProps";
export * from "./composer/fileGlyphs";
export * from "./composer/inlineEditor";
export * from "./composer/outgoing";
export * from "./composer/types";
export * from "./composer/usageFormat";

export function ChatInputCard({
  value,
  onChange,
  onSend,
  onStop,
  running = false,
  attachments = [],
  onAddAttachment,
  onAddProject,
  onOpenArena,
  onOpenKnowledge,
  onOpenMemory,
  onRemoveAttachment,
  onRevealAttachment,
  onAttachFiles,
  personas = [],
  activePersonaId,
  onSelectPersona,
  models = [],
  activeModelId,
  onSelectModel,
  thinkingEffort = "medium",
  onThinkingEffortChange,
  onModelThinkingEffortChange,
  runMode = "allowlist",
  onRunModeChange,
  tokenUsage,
  contextUsage,
  usageDetails,
  onOpenContextTab,
  onOpenUsageSettings,
  quotes = [],
  onRemoveQuote,
  commands = [],
  onRemoveCommand,
  onJumpToQuote,
  minLines = 6,
  compactSide = false,
  trailingSlot,
}: ChatInputCardProps) {
  const [personaOpen, setPersonaOpen] = useState(false);
  const [modelOpen, setModelOpen] = useState(false);
  const [runModeOpen, setRunModeOpen] = useState(false);
  const [dragging, setDragging] = useState(false);
  // Batch 1: clicking a composer thumbnail opens the shared image lightbox.
  const [imagePreview, setImagePreview] = useState<{
    src: string;
    label: string;
    title?: string;
  } | null>(null);
  const [usagePopoverOpen, setUsagePopoverOpen] = useState(false);
  /** Batch 5：被大小校验拦下时的轻量提示文案（不阻塞已有附件）。 */
  const [attachNotice, setAttachNotice] = useState("");
  /** Track C：预览工作区框选批注队列（图片 / 网页共用同一份）。 */
  const comments = useCommentQueue();
  const [commentsOpen, setCommentsOpen] = useState(false);
  /** Batch 5：同类型多附件 → 按类别分组，组内 >1 渲染成叠卡。 */
  const attachmentGroups = useMemo(() => groupAttachmentsByCategory(attachments), [attachments]);
  const reveal = useCallback(
    (path: string) => {
      if (onRevealAttachment) {
        onRevealAttachment(path);
        return;
      }
      revealAttachmentInFileManager(path);
    },
    [onRevealAttachment],
  );
  const usageSlotRef = useRef<HTMLDivElement | null>(null);
  const usageCapsuleRef = useRef<HTMLButtonElement | null>(null);
  const [addContextOpen, setAddContextOpen] = useState(false);
  /**
   * 正文当前光标（在 `value` 里的偏移）。斜杠面板与「第 0 位 Backspace 删芯片」
   * 都按真实光标判定，而不是永远假设光标在行尾。
   */
  const [caretIndex, setCaretIndex] = useState<number | null>(null);
  const slashMatches = useMemo(() => {
    const workflows = allSlashWorkflows().map((wf) => ({
      name: wf.command,
      description: wf.description,
    }));
    return matchSlashCommands(
      value,
      [...SLASH_COMMANDS, ...workflows],
      caretIndex ?? undefined,
    );
  }, [value, caretIndex]);
  const palette = useMemo(
    () => findSlashPalette(value, caretIndex ?? undefined),
    [value, caretIndex],
  );
  /** 正文里已识别的 `/指令` 令牌：直接升级成同款图标胶囊芯片。 */
  const valueCommands = useMemo(() => findSlashCommandTokens(value), [value]);
  /**
   * 2.5-A：正文区是 contentEditable 富文本，文字与代码蓝 `@` 芯片同行混排。
   * `[[ref]]…[[/ref]]` 令牌只活在 `value` 里，界面上永远看不到裸标记。
   */
  const editorRef = useRef<HTMLDivElement | null>(null);
  const [rendered, setRendered] = useState(value);
  const [editorEpoch, setEditorEpoch] = useState(0);
  const [editingRef, setEditingRef] = useState<number | null>(null);
  /**
   * 当前 DOM 里那份正文对应的 `value`：初始就是挂载值，之后每次用户输入都由
   * 我们序列化后写回。父级回声与它相等 → 不重建，光标因此不跳。
   */
  const typedValue = useRef<string | null>(value);
  /** 重建 DOM 之后要把光标放回的偏移（整枚删芯片时用）。 */
  const pendingCaret = useRef<number | null>(null);
  const composing = useRef(false);
  const editorFocused = useRef(false);
  const renderedSegments = useMemo(() => splitInlineReferences(rendered), [rendered]);
  /** 每个正文段落在引用序号里的下标：只有 ref 段落有值，其余是 -1。 */
  const refOrdinals = useMemo(() => {
    let ordinal = 0;
    return renderedSegments.map((segment) => (segment.kind === "ref" ? ordinal++ : -1));
  }, [renderedSegments]);
  const inlineRefCount = renderedSegments.filter(
    (segment) => segment.kind === "ref",
  ).length;

  useEffect(() => {
    if (editingRef !== null && editingRef >= inlineRefCount) {
      setEditingRef(null);
    }
  }, [editingRef, inlineRefCount]);

  // 只有「正文被外部改写」才重建编辑区；用户打字时 DOM 归浏览器所有。
  useEffect(() => {
    if (value === typedValue.current) {
      return;
    }
    typedValue.current = value;
    setRendered(value);
    setEditorEpoch((epoch) => epoch + 1);
    // 正文被外部改写后旧光标作废，面板暂时按行尾判定，等下一次选区回报。
    setCaretIndex(null);
  }, [value]);

  useEffect(() => {
    const editor = editorRef.current;
    const pending = pendingCaret.current;
    pendingCaret.current = null;
    if (!editor || !editorFocused.current) {
      return;
    }
    editor.focus();
    restoreCaretInEditor(editor, pending ?? serializeInlineEditor(editor).length);
  }, [editorEpoch]);

  useEffect(() => {
    const onSelectionChange = () => {
      const editor = editorRef.current;
      if (!editor || !editor.contains(window.getSelection()?.anchorNode ?? null)) {
        return;
      }
      const offset = caretOffsetInEditor(editor);
      rememberComposerCaret(offset);
      setCaretIndex((prev) => (prev === offset ? prev : offset));
    };
    document.addEventListener("selectionchange", onSelectionChange);
    return () => {
      document.removeEventListener("selectionchange", onSelectionChange);
      rememberComposerCaret(null);
    };
  }, []);

  /**
   * Batch 5 / UI-2：用量独立面板只在聚焦 / 激活期间存在。
   * 点击面板外或按 Esc 自动收起（Esc 顺手把焦点还给胶囊）。
   */
  useEffect(() => {
    if (!usagePopoverOpen) {
      return;
    }
    const onPointerDown = (event: MouseEvent) => {
      const target = event.target as Node | null;
      if (target && usageSlotRef.current?.contains(target)) {
        return;
      }
      setUsagePopoverOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") {
        return;
      }
      event.stopPropagation();
      setUsagePopoverOpen(false);
      usageCapsuleRef.current?.focus();
    };
    document.addEventListener("mousedown", onPointerDown, true);
    document.addEventListener("keydown", onKeyDown, true);
    return () => {
      document.removeEventListener("mousedown", onPointerDown, true);
      document.removeEventListener("keydown", onKeyDown, true);
    };
  }, [usagePopoverOpen]);

  const persona = personas.find((item) => item.id === activePersonaId);
  const model = models.find((item) => item.id === activeModelId);
  const runModeLabel = RUN_MODES.find((item) => item.id === runMode)?.label ?? "白名单";
  const usageUsed = Math.max(0, Math.trunc(tokenUsage?.used ?? 0));
  /**
   * The left slot reports 本轮总消耗 when a breakdown arrived, otherwise it falls
   * back to the context occupancy so an idle composer still shows a number.
   */
  const turnTotal = turnUsageTotal(usageDetails);
  const hasTurnUsage = turnTotal > 0;
  /**
   * Batch 2 / UI-1：左侧进度条 = 缓存命中率比例（0..100），不再拿
   * `turnTotal / usageLimit` 当进度 —— 那个分母是上下文窗口，比例常年只有几个点，
   * 看不出命中多少。没有 `cacheHitRatio` 时按 0 画。
   */
  const cacheHitPercent = Math.round(
    Math.min(1, Math.max(0, Number.isFinite(usageDetails?.cacheHitRatio)
      ? (usageDetails?.cacheHitRatio as number)
      : 0)) * 100,
  );
  /**
   * 右侧上下文进度条仍按「当前上下文窗口占用 / 上下文窗口上限」画；两条 bar 各有
   * 各自的口径，不再共用同一个分母。
   */
  const contextPercent = contextUsagePercent(contextUsage ?? tokenUsage);
  const contextUsed = Math.max(0, Math.trunc((contextUsage ?? tokenUsage)?.used ?? 0));
  const contextLimit = Math.max(
    1,
    Math.trunc((contextUsage ?? tokenUsage)?.limit ?? DEFAULT_CONTEXT_LIMIT),
  );
  // Batch 2B：仅带引用胶囊或仅带附件也能发送（侧对话与主对话一致）。
  // Track C：仅有待发送批注时也能发（正文由批注消息块构成）。
  const canSend =
    value.trim().length > 0 ||
    quotes.length > 0 ||
    commands.length > 0 ||
    attachments.length > 0 ||
    comments.length > 0;

  const send = () => {
    if (!canSend) {
      return;
    }
    const composed = composeOutgoingMessage(value, quotes, commands);
    const queued = comments;
    if (queued.length === 0) {
      onSend?.(composed);
      return;
    }
    const { imagePaths, text } = composeCommentsPrompt(queued);
    const message = composed ? `${composed}\n\n${text}` : text;
    const existing = new Set(attachments.map((item) => item.path));
    const stamp = Date.now();
    const crops: InputAttachment[] = imagePaths
      .filter((cropPath) => !existing.has(cropPath))
      .map((cropPath, index) => ({
        id: `comment-crop-${stamp}-${index}`,
        path: cropPath,
        name: cropPath.split(/[\\/]/).pop() || cropPath,
        mime: "image/png",
      }));
    if (crops.length > 0 && onAttachFiles) {
      onAttachFiles(crops);
      // 附件是父级 state：先入列，等这一轮渲染把新附件写进 `attachmentsRef`
      // 后再发，否则本轮 turn 的图片清单里会少掉批注局部图。
      window.setTimeout(() => {
        onSend?.(message);
        clearComments();
      }, 0);
      return;
    }
    onSend?.(message);
    clearComments();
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
      if (added.length === 0) {
        return;
      }
      // Batch 5：单文件 20 MB / 累计 50 MB 大小保护，超限只拦下自己并给提示。
      const check = validateAttachmentSizes(attachments, added);
      setAttachNotice(check.message);
      if (check.accepted.length > 0) {
        onAttachFiles(check.accepted);
      }
    });
  };

  /** 把正文 DOM 序列化回 `value` 并通知父级，同时记住光标位置。 */
  const syncFromEditor = () => {
    const editor = editorRef.current;
    if (!editor) {
      return;
    }
    const offset = caretOffsetInEditor(editor);
    rememberComposerCaret(offset);
    setCaretIndex((prev) => (prev === offset ? prev : offset));
    const next = serializeInlineEditor(editor);
    if (next === value) {
      return;
    }
    typedValue.current = next;
    onChange(next);
  };

  const rememberCaret = () => {
    const editor = editorRef.current;
    if (editor) {
      const offset = caretOffsetInEditor(editor);
      rememberComposerCaret(offset);
      setCaretIndex((prev) => (prev === offset ? prev : offset));
    }
  };

  /**
   * 确认一条斜杠指令：替换区间与副作用种类由 `slashCommandEdit` 判定，这里只
   * 负责把新正文回写并派发面板 / 生态动作。
   */
  const commitSlashCommand = (command: SlashCommand) => {
    const edit = slashCommandEdit(value, palette, command);
    onChange(edit.next);
    if (edit.kind === "panel") {
      if (edit.panel === "arena") {
        onOpenArena?.();
      } else if (edit.panel === "memory") {
        onOpenMemory?.();
      } else {
        onOpenKnowledge?.();
      }
      return;
    }
    if (edit.kind === "ecosystem") {
      void runEcosystemWorkflowAction(edit.ecosystem);
    }
  };

  /** 就地改写 / 转正文 / 移除第 `index` 枚引用令牌。 */
  const replaceRef = (index: number, replacement: string) => {
    onChange(replaceInlineReference(value, index, replacement));
    setEditingRef(null);
  };

  /** 切片 3：运行中仍可把消息排进待发送队列，发送按钮因此常驻。 */
  const sendButton = (
    <button
      type="button"
      className="lunac-input-card__send lunac-icon-submit"
      aria-label="发送"
      title={running ? "加入待发送队列" : "发送"}
      data-queued={running ? "true" : "false"}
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
  );

  return (
    <section
      className={
        compactSide ? "lunac-input-card lunac-input-card--compact-side" : "lunac-input-card"
      }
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
            {attachmentGroups.map((group) => {
              const category = group.category;
              if (group.items.length === 1) {
                return (
                  <ComposerAttachmentCard
                    key={`${category}:${group.items[0].id ?? group.items[0].path}`}
                    attachment={group.items[0]}
                    onRemove={onRemoveAttachment}
                    onOpenImage={setImagePreview}
                    onReveal={reveal}
                  />
                );
              }
              return (
                <AttachmentStack
                  key={category}
                  items={group.items}
                  onRemove={onRemoveAttachment}
                  onOpenImage={setImagePreview}
                  onReveal={reveal}
                  variant="composer"
                />
              );
            })}
          </div>
        ) : null}
        {attachNotice ? (
          <span className="lunac-input-card__attach-notice" data-testid="attachment-size-notice">
            {attachNotice}
          </span>
        ) : null}
        <span className="lunac-input-card__spacer" />
        {compactSide ? null : (
          <PersonaPicker
            open={personaOpen}
            persona={persona}
            personas={personas}
            activePersonaId={activePersonaId}
            onToggle={() => {
              closeAll();
              setPersonaOpen((open) => !open);
            }}
            onClose={() => setPersonaOpen(false)}
            onSelectPersona={onSelectPersona}
          />
        )}
      </div>

      {comments.length > 0 ? (
        <div
          className="lunac-input-card__comments"
          data-testid="composer-comments"
          style={{
            position: "relative",
            display: "flex",
            alignItems: "center",
            gap: "8px",
            padding: "6px 10px 0",
          }}
        >
          <button
            type="button"
            className="lunac-input-card__comment-capsule"
            data-testid="composer-comments-toggle"
            aria-expanded={commentsOpen}
            onClick={() => setCommentsOpen((open) => !open)}
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: "6px",
              padding: "3px 10px",
              border: "1px solid rgba(var(--lunac-accent-rgb), 0.45)",
              borderRadius: "999px",
              background: commentsOpen
                ? "rgba(var(--lunac-accent-rgb), 0.18)"
                : "rgba(var(--lunac-accent-rgb), 0.1)",
              color: "var(--lunac-text)",
              fontSize: "11.5px",
              lineHeight: 1.4,
              cursor: "pointer",
            }}
          >
            {`${comments.length} Comments`}
          </button>
          {commentsOpen ? (
            <div
              className="lunac-input-card__comment-panel"
              role="dialog"
              aria-label="待发送批注"
              data-testid="composer-comments-panel"
              style={{
                position: "absolute",
                left: "10px",
                top: "calc(100% + 4px)",
                zIndex: 30,
                display: "flex",
                flexDirection: "column",
                gap: "6px",
                width: "320px",
                maxHeight: "280px",
                overflowY: "auto",
                padding: "6px",
                border: "1px solid var(--lunac-border)",
                borderRadius: "var(--lunac-radius-sm)",
                background: "var(--lunac-surface-raised)",
                boxShadow: "0 16px 32px -22px rgba(var(--lunac-accent-rgb), 0.9)",
              }}
            >
              {comments.map((comment, index) => (
                <div
                  key={comment.id}
                  data-testid={`composer-comment-${index + 1}`}
                  style={{
                    display: "flex",
                    alignItems: "flex-start",
                    gap: "8px",
                    padding: "4px",
                    border: "1px solid var(--lunac-border)",
                    borderRadius: "var(--lunac-radius-sm)",
                    background: "var(--lunac-surface)",
                  }}
                >
                  <button
                    type="button"
                    data-testid={`composer-comment-jump-${index + 1}`}
                    aria-label={`跳转到批注 ${index + 1}`}
                    onClick={() => {
                      focusComment(comment.id);
                      setCommentsOpen(false);
                    }}
                    style={{
                      display: "flex",
                      alignItems: "flex-start",
                      gap: "8px",
                      flex: "1 1 auto",
                      minWidth: 0,
                      padding: 0,
                      border: "none",
                      background: "transparent",
                      color: "inherit",
                      textAlign: "left",
                      cursor: "pointer",
                    }}
                  >
                    <CommentThumb path={comment.cropImagePath} />
                    <span
                      style={{
                        display: "flex",
                        flexDirection: "column",
                        gap: "2px",
                        minWidth: 0,
                      }}
                    >
                      <span
                        title={comment.sourcePathOrUrl}
                        style={{
                          overflow: "hidden",
                          color: "var(--lunac-text-dim)",
                          fontSize: "11px",
                          textOverflow: "ellipsis",
                          whiteSpace: "nowrap",
                        }}
                      >
                        {`${index + 1}. ${commentSourceLabel(comment)}`}
                      </span>
                      <span
                        style={{
                          color: "var(--lunac-text)",
                          fontSize: "12px",
                          overflowWrap: "anywhere",
                        }}
                      >
                        {comment.text || "（无正文）"}
                      </span>
                    </span>
                  </button>
                  <button
                    type="button"
                    data-testid={`composer-comment-remove-${index + 1}`}
                    aria-label={`删除批注 ${index + 1}`}
                    onClick={() => removeComment(comment.id)}
                    style={{
                      flex: "0 0 auto",
                      padding: "2px 8px",
                      border: "1px solid var(--lunac-border)",
                      borderRadius: "999px",
                      background: "transparent",
                      color: "var(--lunac-text-dim)",
                      fontSize: "11px",
                      cursor: "pointer",
                    }}
                  >
                    删除
                  </button>
                </div>
              ))}
            </div>
          ) : null}
        </div>
      ) : null}

      <ComposerChips
        quotes={quotes}
        commands={commands}
        valueCommands={valueCommands}
        value={value}
        onChange={onChange}
        onRemoveQuote={onRemoveQuote}
        onRemoveCommand={onRemoveCommand}
        onJumpToQuote={onJumpToQuote}
      />

      {slashMatches.length > 0 ? (
        <div
          className="lunac-input-card__slash lunac-input-card__slash--floating"
          role="listbox"
          aria-label="斜杠命令"
        >
          {slashMatches.map((command) => {
            // 面板里每一项都带同款 12×12 纯线性图标，和选中后的胶囊一一对应。
            return (
              <button
                key={command.name}
                type="button"
                role="option"
                aria-selected="false"
                onClick={() => commitSlashCommand(command)}
              >
                <CommandChipIcon name={command.name} />
                <span className="lunac-input-card__slash-name">{command.name}</span>
                <span className="lunac-input-card__slash-desc">{command.description}</span>
              </button>
            );
          })}
        </div>
      ) : null}

      <div
        key={editorEpoch}
        ref={editorRef}
        className="lunac-input-card__editor"
        role="textbox"
        aria-label={compactSide ? "侧对话输入" : "消息"}
        aria-multiline="true"
        tabIndex={0}
        contentEditable
        suppressContentEditableWarning
        data-testid="composer-editor"
        data-placeholder="随便问..."
        data-empty={value.trim().length > 0 ? "false" : "true"}
        {...({ rows: minLines } as unknown as HTMLAttributes<HTMLDivElement>)}
        onInput={() => {
          // 输入法候选还没上屏时不回写，避免打断拼写。
          if (!composing.current) {
            syncFromEditor();
          }
        }}
        onCompositionStart={() => {
          composing.current = true;
        }}
        onCompositionEnd={() => {
          composing.current = false;
          syncFromEditor();
        }}
        onFocus={() => {
          editorFocused.current = true;
        }}
        onBlur={() => {
          editorFocused.current = false;
        }}
        onClick={rememberCaret}
        onMouseUp={rememberCaret}
        onSelect={rememberCaret}
        onKeyUp={rememberCaret}
        onPaste={(event) => {
          const files = filesFromClipboard(event.clipboardData);
          if (files.length > 0) {
            event.stopPropagation();
            event.preventDefault();
            ingestFiles(files);
            return;
          }
          // 纯文本一律按纯文本插入：外部富文本不许把样式带进正文。
          const text = event.clipboardData?.getData?.("text/plain");
          if (typeof text !== "string") {
            return;
          }
          event.preventDefault();
          const editor = editorRef.current;
          if (editor && insertPlainTextAtCaret(editor, text)) {
            syncFromEditor();
          }
        }}
        onKeyDown={(event) => {
          if (event.key === "Backspace" && !event.shiftKey) {
            const editor = editorRef.current;
            const span = editor ? chipSpanBehindCaret(editor) : null;
            if (editor && span) {
              // 光标紧贴芯片右侧：Backspace 整枚删掉引用，而不是半个节点。
              event.preventDefault();
              const current = serializeInlineEditor(editor);
              pendingCaret.current = span.start;
              onChange(`${current.slice(0, span.start)}${current.slice(span.end)}`);
              return;
            }
            // 光标位于正文第 0 位：一次 Backspace 整块删掉最后一枚斜杠指令芯片。
            const caretOffset = editor ? caretOffsetInEditor(editor) : null;
            const chipTarget = editor
              ? slashChipBehindCaret(value, commands, caretOffset, Boolean(onRemoveCommand))
              : null;
            if (chipTarget) {
              event.preventDefault();
              if (chipTarget.kind === "prop") {
                onRemoveCommand?.(chipTarget.id);
              } else {
                pendingCaret.current = 0;
                onChange(`${value.slice(0, chipTarget.start)}${value.slice(chipTarget.end)}`);
              }
              return;
            }
          }
          if (event.key === "Enter") {
            // 输入法候选上屏中的回车是「确认候选」，不是发送。
            if (composing.current || event.nativeEvent.isComposing) {
              return;
            }
            event.preventDefault();
            if (event.shiftKey) {
              const editor = editorRef.current;
              if (editor && insertPlainTextAtCaret(editor, "\n")) {
                syncFromEditor();
              }
              return;
            }
            // 斜杠面板开着时，回车 = 确认第一条匹配指令，而不是把半截令牌发出去。
            if (palette && slashMatches.length > 0) {
              commitSlashCommand(slashMatches[0]);
              return;
            }
            send();
          }
        }}
      >
        {renderedSegments.map((segment, index) =>
          segment.kind === "text" ? (
            <Fragment key={`text-${index}`}>{segment.text}</Fragment>
          ) : (
            <InlineReferenceChip
              key={`ref-${index}:${segment.excerpt}`}
              excerpt={segment.excerpt}
              editing={editingRef === refOrdinals[index]}
              onOpen={() =>
                setEditingRef(editingRef === refOrdinals[index] ? null : refOrdinals[index])
              }
              onEdit={(next) =>
                replaceRef(refOrdinals[index], next.trim() ? inlineReferenceToken(next) : "")
              }
              onToBody={() => replaceRef(refOrdinals[index], segment.excerpt)}
              onDelete={() => replaceRef(refOrdinals[index], "")}
              onJump={
                onJumpToQuote ? () => onJumpToQuote(segment.excerpt) : undefined
              }
              onClose={() => setEditingRef(null)}
            />
          ),
        )}
      </div>

      {compactSide ? null : (
        <ComposerUsageBar
          cacheHitPercent={cacheHitPercent}
          turnTotal={turnTotal}
          hasTurnUsage={hasTurnUsage}
          usageUsed={usageUsed}
          usageDetails={usageDetails}
          contextPercent={contextPercent}
          contextUsed={contextUsed}
          contextLimit={contextLimit}
          popoverOpen={usagePopoverOpen}
          slotRef={usageSlotRef}
          capsuleRef={usageCapsuleRef}
          onToggle={() => {
            closeAll();
            setUsagePopoverOpen((open) => !open);
          }}
          onClose={() => setUsagePopoverOpen(false)}
          onOpenUsageSettings={onOpenUsageSettings}
          onOpenContextTab={onOpenContextTab}
        />
      )}

      <div className="lunac-input-card__toolbar">
        <AddContextMenu
          open={addContextOpen}
          value={value}
          onChange={onChange}
          onToggle={() => {
            closeAll();
            setAddContextOpen((open) => !open);
          }}
          onClose={() => setAddContextOpen(false)}
          onAddAttachment={onAddAttachment}
          onAddProject={onAddProject}
          onAttachFiles={onAttachFiles}
          onOpenKnowledge={onOpenKnowledge}
          onOpenMemory={onOpenMemory}
          onOpenArena={onOpenArena}
        />

        <ModelPicker
          open={modelOpen}
          model={model}
          models={models}
          activeModelId={activeModelId}
          thinkingEffort={thinkingEffort}
          onToggle={() => {
            closeAll();
            setModelOpen((open) => !open);
          }}
          onClose={() => setModelOpen(false)}
          onSelectModel={onSelectModel}
          onThinkingEffortChange={onThinkingEffortChange}
          onModelThinkingEffortChange={onModelThinkingEffortChange}
        />

        <span className="lunac-input-card__spacer" />

        {compactSide ? null : (
          <RunModePicker
            open={runModeOpen}
            runMode={runMode}
            runModeLabel={runModeLabel}
            onOpen={() => {
              closeAll();
              setRunModeOpen(true);
            }}
            onClose={() => setRunModeOpen(false)}
            onRunModeChange={onRunModeChange}
          />
        )}

        {trailingSlot}

        {compactSide ? null : (
          <WalkieTalkieButton
            iconOnly
            disabled={running}
            onTranscript={(text) => {
              const next = value ? `${value} ${text}` : text;
              onChange(next);
            }}
          />
        )}

        {running ? (
          <>
            {canSend ? sendButton : null}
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
          </>
        ) : (
          sendButton
        )}
      </div>
      {imagePreview ? (
        <ComposerImageLightbox
          src={imagePreview.src}
          label={imagePreview.label}
          title={imagePreview.title}
          onClose={() => setImagePreview(null)}
        />
      ) : null}
    </section>
  );
}

/** 批注来源标签：图片看文件名，网页看域名。 */
export function commentSourceLabel(comment: PreviewComment): string {
  const source = comment.sourcePathOrUrl ?? "";
  if (comment.kind === "browser") {
    try {
      return new URL(source).host || source;
    } catch {
      return source || "网页";
    }
  }
  const normalized = source.replace(/\\/g, "/");
  return normalized.slice(normalized.lastIndexOf("/") + 1) || source || "图片";
}

/** 批注局部图缩略图：先走零拷贝预览通道，读不到就退回纯文字占位。 */
function CommentThumb({ path }: { path: string }) {
  const [src, setSrc] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    const target = (path ?? "").trim();
    if (!target) {
      setSrc(null);
      return () => {
        alive = false;
      };
    }
    void readLocalImagePreview(target).then((value) => {
      if (alive) {
        setSrc(value);
      }
    });
    return () => {
      alive = false;
    };
  }, [path]);
  if (src) {
    return (
      <img
        src={src}
        alt=""
        data-testid="composer-comment-thumb"
        style={{
          flex: "0 0 auto",
          width: "36px",
          height: "36px",
          objectFit: "cover",
          border: "1px solid var(--lunac-border)",
          borderRadius: "var(--lunac-radius-sm)",
        }}
      />
    );
  }
  return (
    <span
      aria-hidden="true"
      data-testid="composer-comment-thumb-placeholder"
      style={{
        flex: "0 0 auto",
        display: "inline-flex",
        alignItems: "center",
        justifyContent: "center",
        width: "36px",
        height: "36px",
        border: "1px solid var(--lunac-border)",
        borderRadius: "var(--lunac-radius-sm)",
        background: "var(--lunac-surface-raised)",
        color: "var(--lunac-text-muted)",
        fontSize: "11px",
      }}
    >
      <svg
        width="16"
        height="16"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.8"
        strokeLinecap="round"
        strokeLinejoin="round"
        aria-hidden="true"
      >
        <rect x="3" y="4" width="18" height="16" rx="2" />
        <path d="M3 15l5-5 4 4 3-3 6 6" />
      </svg>
    </span>
  );
}
