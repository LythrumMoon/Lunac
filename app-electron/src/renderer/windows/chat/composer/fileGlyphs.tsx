/**
 * 纯线性图标与文件类型图标（附件卡片 / 模型弹窗共用）。
 */

import type { ReactNode } from "react";
import type { InputAttachment } from "./types";

export const CloseGlyph = (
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

export const ChevronGlyph = (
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

const DOC_GLYPH = (
  <>
    <path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z" />
    <path d="M14 3v5h5" />
  </>
);

const CODE_GLYPH = (
  <>
    <path d="M9 8l-4 4l4 4" />
    <path d="M15 8l4 4l-4 4" />
  </>
);

const TABLE_GLYPH = (
  <>
    <rect x="4" y="4" width="16" height="16" rx="2" />
    <path d="M4 10h16" />
    <path d="M4 15h16" />
    <path d="M10 4v16" />
  </>
);

const ARCHIVE_GLYPH = (
  <>
    <rect x="4" y="4" width="16" height="5" rx="1" />
    <path d="M6 9v10a1 1 0 0 0 1 1h10a1 1 0 0 0 1-1V9" />
    <path d="M10 13h4" />
  </>
);

const MEDIA_GLYPH = (
  <>
    <rect x="3" y="5" width="18" height="14" rx="2" />
    <path d="M10 9l5 3l-5 3z" />
  </>
);

export const CODE_EXTENSIONS = new Set([
  "js","jsx","ts","tsx","mjs","cjs","json","py","rs","go","java","kt","c","h","cpp","hpp",
  "cs","rb","php","swift","sh","bash","ps1","cmd","bat","html","htm","css","scss","less",
  "vue","svelte","sql","yml","yaml","toml","xml","ini","config","gradle",
]);
const TABLE_EXTENSIONS = new Set(["xls", "xlsx", "csv", "tsv", "ods", "numbers"]);
const ARCHIVE_EXTENSIONS = new Set([
  "zip","rar","7z","tar","gz","bz2","xz","iso","cab","jar","apk","msi","dmg",
]);
const MEDIA_EXTENSIONS = new Set([
  "mp3","wav","flac","aac","m4a","ogg","opus","wma","mp4","mkv","avi","mov","webm",
  "flv","wmv","m4v","ts","srt","vtt",
]);

export function extensionOfFile(path: string): string {
  const flat = path.trim().replace(/\\/g, "/");
  const name = flat.slice(flat.lastIndexOf("/") + 1);
  const dot = name.lastIndexOf(".");
  if (dot <= 0 || dot === name.length - 1) {
    return "";
  }
  return name.slice(dot + 1).toLowerCase();
}

/** Square vertical-card type icon: one monochrome SVG per file class. */
export function fileTypeGlyph(attachment: InputAttachment): ReactNode {
  const ext =
    extensionOfFile(attachment.path) || extensionOfFile(attachment.name ?? "");
  let paths: ReactNode = DOC_GLYPH;
  if (TABLE_EXTENSIONS.has(ext)) {
    paths = TABLE_GLYPH;
  } else if (ARCHIVE_EXTENSIONS.has(ext)) {
    paths = ARCHIVE_GLYPH;
  } else if (MEDIA_EXTENSIONS.has(ext)) {
    paths = MEDIA_GLYPH;
  } else if (CODE_EXTENSIONS.has(ext)) {
    paths = CODE_GLYPH;
  }
  return (
    <svg
      width="22"
      height="22"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.7"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {paths}
    </svg>
  );
}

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
