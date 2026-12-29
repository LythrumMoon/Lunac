import { useState } from "react";
import { type ChangedFile } from "../TurnChangedFilesDrawer";
import { isFatalChatError, type ClassifiedChatError } from "../errorClassification";
import { type ChatAction } from "./agentEventParsing";
import { type CardTarget } from "./cardTarget";
import { formatElapsed } from "./formatters";
import { ActionStream } from "./actionStream";
import { attachmentFileName } from "./turnAttachments";

export interface ChatErrorCardProps {
  error: ClassifiedChatError;
  onRetry?: () => void;
}

/**
 * Friendly failure card: category + plain explanation + suggestion first, raw
 * stderr / HTTP body only inside the "技术详情" fold.
 */
export function ChatErrorCard({ error, onRetry }: ChatErrorCardProps) {
  const [detailsOpen, setDetailsOpen] = useState(false);
  if (!isFatalChatError(error)) {
    return null;
  }
  return (
    <div className="lunac-chat-error" data-testid="chat-error-card" data-category={error.category}>
      <div className="lunac-chat-error__head">
        <span className="lunac-chat-error__icon" aria-hidden="true">
          <svg
            width="14"
            height="14"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
          >
            <path d="M12 3l9 17H3z" />
            <path d="M12 9v5" />
            <path d="M12 17h.01" />
          </svg>
        </span>
        <span className="lunac-chat-error__title">{error.title}</span>
        {onRetry ? (
          <button
            type="button"
            className="lunac-chat-error__retry"
            onClick={onRetry}
            aria-label="重试"
          >
            重试
          </button>
        ) : null}
      </div>
      <p className="lunac-chat-error__text">{error.explanation}</p>
      <p className="lunac-chat-error__suggestion">{error.suggestion}</p>
      {error.technical ? (
        <div className="lunac-chat-error__details">
          <button
            type="button"
            className="lunac-chat-error__details-toggle"
            aria-expanded={detailsOpen}
            onClick={() => setDetailsOpen((open) => !open)}
          >
            技术详情
            <svg
              width="10"
              height="10"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              aria-hidden="true"
            >
              <path d={detailsOpen ? "M6 15l6-6l6 6" : "M6 9l6 6l6-6"} />
            </svg>
          </button>
          {detailsOpen ? (
            <pre className="lunac-chat-error__technical">{error.technical}</pre>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

export interface TurnWorkSummaryProps {
  actions: readonly ChatAction[];
  /** True while the owning turn still streams (`正在工作…`). */
  running?: boolean;
  durationMs?: number;
  onOpenDiff?: (path: string, line?: number) => void;
  onOpenCard?: (target: CardTarget) => void;
}

/**
 * Antigravity-style work summary: one header row (`已工作 8.2s` / `正在工作…`)
 * that folds every tool / command line underneath. Completed turns start
 * collapsed and stay one row; clicking the header reveals the compact summary
 * lines with click-to-inspect command snippets.
 */
export function TurnWorkSummary({
  actions,
  running = false,
  durationMs,
  onOpenDiff,
  onOpenCard,
}: TurnWorkSummaryProps) {
  const [open, setOpen] = useState(false);
  if (actions.length === 0) {
    return null;
  }
  const elapsed = formatElapsed(durationMs);
  const title = running ? "正在工作…" : elapsed ? `已工作 ${elapsed}` : "已工作";
  return (
    <section
      className="lunac-chat-work"
      data-testid="turn-work-summary"
      data-open={open ? "true" : "false"}
      data-running={running ? "true" : "false"}
      aria-label="工作摘要"
    >
      <button
        type="button"
        className="lunac-chat-work__head"
        aria-expanded={open}
        aria-label={`${title}，共 ${actions.length} 项`}
        onClick={() => setOpen((value) => !value)}
      >
        <span className="lunac-chat-work__dot" aria-hidden="true" />
        <span className="lunac-chat-work__title">{title}</span>
        <svg
          className="lunac-chat-work__chevron"
          width="10"
          height="10"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <path d="M6 9l6 6l6-6" />
        </svg>
      </button>
      {open ? (
        <ActionStream actions={actions} onOpenDiff={onOpenDiff} onOpenCard={onOpenCard} />
      ) : null}
    </section>
  );
}

export interface TurnChangedFilesProps {
  files: readonly ChangedFile[];
  onOpenFile?: (path: string) => void;
  /** 修复 2.1-A：`Review` 按钮 → 打开/聚焦预览区 `Review` 标签页。 */
  /**
   * F3：点击某个文件行 → 聚焦 Review 并**跳到该文件的 firstChangedLine**。
   * 带 path 的文件行点击走这里；`Review` 按钮仍旧只聚焦标签页。
   */
  onOpenReview?: (path?: string) => void;
}

function changedFileKey(file: ChangedFile, index: number): string {
  return `${file.status}:${file.path}:${index}`;
}

/** File glyph for one changed-file row (AI / TS / JSON / markdown / generic). */
export function ChangedFileGlyph({ name }: { name: string }) {
  const lower = name.toLowerCase();
  const isCode =
    /\.(ts|tsx|js|jsx|mjs|cjs|py|rs|go|java|kt|c|h|cpp|cs|rb|php|swift|lua|css|scss|html)$/.test(
      lower,
    );
  const isDoc = /\.(md|mdx|txt|pdf|docx?)$/.test(lower);
  return (
    <svg
      width="12"
      height="12"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.7"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z" />
      <path d="M14 3v5h5" />
      {isCode ? (
        <>
          <path d="M10 12.5l-2 2.5l2 2.5" />
          <path d="M14 12.5l2 2.5l-2 2.5" />
        </>
      ) : isDoc ? (
        <>
          <path d="M8.5 13h7" />
          <path d="M8.5 16.5h4.5" />
        </>
      ) : null}
    </svg>
  );
}

/** Relative parent folder of a changed file, weakened grey next to its name. */
function changedFileParent(path: string): string {
  const parts = path.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts.length > 1 ? `${parts.slice(0, -1).join("/")}/` : "";
}

/** `Review` card button glyph: a document under inspection. */
function ReviewGlyph() {
  return (
    <svg
      width="11"
      height="11"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.7"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h6" />
      <path d="M14 3v5h5" />
      <path d="M15.5 15.2a2.4 2.4 0 1 1 4.8 0a2.4 2.4 0 0 1-4.8 0z" />
      <path d="M20 17.4l1.4 1.4" />
    </svg>
  );
}

/**
 * 修复 2.1-A：Antigravity 风格末尾更改文件卡片。
 *
 * 圆角边框独立卡片：顶栏左 `N files changed +A -D`（可折叠），顶栏右 `Review`
 * 按钮。正文每行是 `[文件类型图标] 文件名` + 弱化灰色相对父目录 + 右对齐
 * `+A -D`；点文件行在预览区打开该文件，点 `Review` 聚焦预览区 Review 标签页。
 */
export function TurnChangedFiles({
  files,
  onOpenFile,
  onOpenReview,
}: TurnChangedFilesProps) {
  const [open, setOpen] = useState(true);
  if (files.length === 0) {
    return null;
  }
  const totalAdditions = files.reduce((sum, file) => sum + (file.additions ?? 0), 0);
  const totalDeletions = files.reduce((sum, file) => sum + (file.deletions ?? 0), 0);
  const filesLabel = files.length === 1 ? "1 file changed" : `${files.length} files changed`;
  return (
    <section
      className="lunac-chat-files"
      data-testid="turn-changed-files"
      data-open={open ? "true" : "false"}
      aria-label="更改的文件"
    >
      <header className="lunac-chat-files__bar">
        <button
          type="button"
          className="lunac-chat-files__head"
          aria-expanded={open}
          aria-label={`${filesLabel} +${totalAdditions} -${totalDeletions}`}
          onClick={() => setOpen((value) => !value)}
        >
          <span className="lunac-chat-files__title">{filesLabel}</span>
          {totalAdditions > 0 ? (
            <span className="lunac-chat-files__add">{`+${totalAdditions}`}</span>
          ) : null}
          {totalDeletions > 0 ? (
            <span className="lunac-chat-files__del">{`-${totalDeletions}`}</span>
          ) : null}
          <svg
            className="lunac-chat-files__chevron"
            width="10"
            height="10"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M6 9l6 6l6-6" />
          </svg>
        </button>
        {onOpenReview ? (
          <button
            type="button"
            className="lunac-chat-files__review"
            data-testid="turn-changed-files-review"
            aria-label="审阅更改的文件"
            title="审阅"
            onClick={() => onOpenReview()}
          >
            <ReviewGlyph />
            <span>Review</span>
          </button>
        ) : null}
      </header>
      {open ? (
        <ul className="lunac-chat-files__list" data-testid="turn-changed-files-list">
          {files.map((file, index) => {
            const name = attachmentFileName(file.path) || file.path;
            const parent = changedFileParent(file.path);
            return (
              <li key={changedFileKey(file, index)} className="lunac-chat-files__item">
                <button
                  type="button"
                  className="lunac-chat-files__row"
                  title={file.path}
                  aria-label={`打开文件 ${file.path}`}
                  onClick={() => onOpenFile?.(file.path)}
                >
                  <span className="lunac-chat-files__icon" aria-hidden="true">
                    <ChangedFileGlyph name={name} />
                  </span>
                  <span className="lunac-chat-files__name">{name}</span>
                  {parent ? (
                    <span className="lunac-chat-files__parent" title={parent}>
                      {parent}
                    </span>
                  ) : null}
                  <span className="lunac-chat-files__stat">
                    {(file.additions ?? 0) > 0 ? (
                      <span className="lunac-chat-files__add">{`+${file.additions}`}</span>
                    ) : null}
                    {(file.deletions ?? 0) > 0 ? (
                      <span className="lunac-chat-files__del">{`-${file.deletions}`}</span>
                    ) : null}
                  </span>
                </button>
                {onOpenReview ? (
                  /* F3：这一行直接进 Review 面板并定位到该文件的 firstChangedLine。 */
                  <button
                    type="button"
                    className="lunac-chat-files__jump"
                    data-testid="turn-changed-files-jump"
                    aria-label={`在 Review 中定位 ${file.path} 的第一处改动`}
                    title="在 Review 中定位第一处改动"
                    onClick={() => onOpenReview(file.path)}
                  >
                    <svg
                      width="11"
                      height="11"
                      viewBox="0 0 24 24"
                      fill="none"
                      stroke="currentColor"
                      strokeWidth="1.8"
                      strokeLinecap="round"
                      strokeLinejoin="round"
                      aria-hidden="true"
                    >
                      <path d="M4 6h16M4 12h10M4 18h7" />
                      <path d="M17 15l3 3l-3 3" />
                    </svg>
                  </button>
                ) : null}
              </li>
            );
          })}
        </ul>
      ) : null}
    </section>
  );
}

/**
 * 修复 2.1-A：过程内「修改文件 (N)」当 `N >= 2` 时折叠为紧凑子卡片：同款单行
 * `图标 + 文件名 + +A/-D`，超过 3 个默认折叠为 `展开其余 N-3 个文件`。
 */
export function TurnChangedFilesCompact({
  files,
  onOpenFile,
}: {
  files: readonly ChangedFile[];
  onOpenFile?: (path: string) => void;
}) {
  const [showAll, setShowAll] = useState(false);
  if (files.length === 0) {
    return null;
  }
  const visible = showAll ? files : files.slice(0, 3);
  const hidden = files.length - visible.length;
  return (
    <div className="lunac-chat-files-compact" data-testid="turn-changed-files-compact">
      {visible.map((file, index) => {
        const name = attachmentFileName(file.path) || file.path;
        return (
          <button
            key={changedFileKey(file, index)}
            type="button"
            className="lunac-chat-files-compact__row"
            title={file.path}
            aria-label={`打开文件 ${file.path}`}
            onClick={() => onOpenFile?.(file.path)}
          >
            <span className="lunac-chat-files__icon" aria-hidden="true">
              <ChangedFileGlyph name={name} />
            </span>
            <span className="lunac-chat-files__name">{name}</span>
            <span className="lunac-chat-files__stat">
              {(file.additions ?? 0) > 0 ? (
                <span className="lunac-chat-files__add">{`+${file.additions}`}</span>
              ) : null}
              {(file.deletions ?? 0) > 0 ? (
                <span className="lunac-chat-files__del">{`-${file.deletions}`}</span>
              ) : null}
            </span>
          </button>
        );
      })}
      {hidden > 0 ? (
        <button
          type="button"
          className="lunac-chat-files-compact__more"
          data-testid="turn-changed-files-more"
          aria-label={`展开其余 ${hidden} 个文件`}
          onClick={() => setShowAll(true)}
        >
          {`展开其余 ${hidden} 个文件`}
        </button>
      ) : null}
    </div>
  );
}

/**
 * Batch C: a model answer usually writes a bare file name (`` `verify.ps1` ``).
 * `ChatMarkdown` keeps bare names as plain inline code, so nothing would be
 * clickable. Rewrite every inline-code span whose content is a bare file name
 * we actually touched into its real path: the markdown renders it as a path
 * pill whose label is still just the file name, and the click opens the real
 * file. Fenced code blocks are left untouched.
 */
export function resolveBareFileNamesInMarkdown(
  text: string,
  resolve: (path: string) => string,
): string {
  if (!text.includes("`")) {
    return text;
  }
  let inFence = false;
  const lines = text.split("\n");
  const out = lines.map((line) => {
    if (line.trimStart().startsWith("```")) {
      inFence = !inFence;
      return line;
    }
    if (inFence || !line.includes("`")) {
      return line;
    }
    return line.replace(/`([^`\n]+)`/g, (whole, inner: string) => {
      const trimmed = inner.trim();
      if (!trimmed || trimmed.includes("/") || trimmed.includes("\\")) {
        return whole;
      }
      const resolved = resolve(trimmed);
      return resolved === trimmed ? whole : `\`${resolved}\``;
    });
  });
  return out.join("\n");
}

/** Batch C: shared empty path table so memoized turns keep stable deps. */
export const EMPTY_KNOWN_PATHS: ReadonlyMap<string, string> = new Map();
