/**
 * Auto-hide left-expanding file attachment drawer with single-expand bubble preview (EM-15 / VP-11).
 *
 * - Hidden completely when `files.length === 0` or `settingsOpen === true`.
 * - Each file renders as a bubble card; a single click only selects the bubble
 *   and toggles its inline preview (strictly one expanded bubble at a time).
 *   Opening the file in the OS is the double-click action (Bug 4).
 * - Fixed-height bottom dock renders only while files are attached.
 */

import { useEffect, useState } from "react";

import { classifyAttachmentPath } from "./smartActions";

export interface FileLike {
  name: string;
  path?: string;
}

export interface FilePreviewPayload {
  kind: "text" | "image" | "binary";
  content: string;
  size: number;
}

export interface PasteDrawerProps {
  files: readonly string[];
  settingsOpen?: boolean;
  onRemove?: (index: number) => void;
  onClear?: () => void;
  onOpenFile?: (path: string) => void;
}

export function fileName(path: string): string {
  const parts = path.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

export function uniqueFilePaths(paths: readonly string[]): string[] {
  const seen = new Set<string>();
  const result: string[] = [];
  for (const path of paths) {
    const trimmed = path.trim();
    if (trimmed && !seen.has(trimmed)) {
      seen.add(trimmed);
      result.push(trimmed);
    }
  }
  return result;
}

export function filePathsFromFiles(files: readonly FileLike[]): string[] {
  return uniqueFilePaths(files.map((file) => file.path || file.name));
}

export function PasteDrawer({
  files,
  settingsOpen = false,
  onRemove,
  onClear,
  onOpenFile,
}: PasteDrawerProps) {
  const [expandedIndex, setExpandedIndex] = useState<number | null>(null);
  const [previews, setPreviews] = useState<Record<string, FilePreviewPayload>>({});

  useEffect(() => {
    if (expandedIndex !== null && expandedIndex >= files.length) {
      setExpandedIndex(null);
    }
  }, [expandedIndex, files.length]);

  useEffect(() => {
    if (expandedIndex === null) {
      return;
    }
    const target = files[expandedIndex];
    if (!target || previews[target]) {
      return;
    }
    const readPreview = (
      window.lunac as { readFilePreview?: (p: string) => Promise<FilePreviewPayload> } | undefined
    )?.readFilePreview;
    if (!readPreview) {
      return;
    }
    let cancelled = false;
    readPreview(target)
      .then((payload) => {
        if (!cancelled) {
          setPreviews((prev) => ({ ...prev, [target]: payload }));
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [expandedIndex, files, previews]);

  // Entering Global Settings or having no files always hides the drawer and bottom dock.
  if (settingsOpen || files.length === 0) {
    return null;
  }

  return (
    <aside
      className="lunac-paste-drawer lunac-paste-drawer--left"
      data-testid="paste-drawer"
      aria-label="文件附件"
    >
      <header className="lunac-paste-drawer__head">
        <span className="lunac-paste-drawer__title">附件 {files.length}</span>
      </header>
      <div className="lunac-paste-drawer__list">
        {files.map((path, index) => {
          const isExpanded = expandedIndex === index;
          const preview = previews[path];
          return (
            <div
              key={`${index}:${path}`}
              className="lunac-paste-drawer__bubble"
              data-expanded={isExpanded ? "true" : "false"}
              data-kind={classifyAttachmentPath(path)}
            >
              <div className="lunac-paste-drawer__file">
                <button
                  type="button"
                  className="lunac-paste-drawer__open"
                  title={path}
                  aria-expanded={isExpanded}
                  onClick={() => {
                    setExpandedIndex((current) => (current === index ? null : index));
                  }}
                  onDoubleClick={() => onOpenFile?.(path)}
                >
                  <span className="lunac-paste-drawer__badge" aria-hidden="true">
                    F
                  </span>
                  <span className="lunac-paste-drawer__name">{fileName(path)}</span>
                </button>
                <button
                  type="button"
                  className="lunac-paste-drawer__remove"
                  aria-label={`移除附件 ${fileName(path)}`}
                  onClick={() => {
                    if (expandedIndex === index) setExpandedIndex(null);
                    onRemove?.(index);
                  }}
                >
                  ×
                </button>
              </div>
              {isExpanded ? (
                <div className="lunac-paste-drawer__preview" data-testid="paste-bubble-preview">
                  {preview?.kind === "image" ? (
                    <img
                      className="lunac-paste-drawer__preview-img"
                      src={preview.content}
                      alt={fileName(path)}
                    />
                  ) : (
                    <pre className="lunac-paste-drawer__preview-text">
                      {preview ? preview.content : path}
                    </pre>
                  )}
                </div>
              ) : null}
            </div>
          );
        })}
      </div>
      <footer className="lunac-paste-drawer__dock" data-testid="paste-drawer-dock">
        <button
          type="button"
          className="lunac-paste-drawer__dock-clear"
          aria-label="清空全部附件"
          title="清空全部附件"
          onClick={() => {
            setExpandedIndex(null);
            onClear?.();
          }}
        >
          <svg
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
            <path d="M4 7h16" />
            <path d="M9 7V5a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v2" />
            <path d="M6 7l1 12a2 2 0 0 0 2 2h6a2 2 0 0 0 2-2l1-12" />
            <path d="M10 11v6M14 11v6" />
          </svg>
        </button>
      </footer>
    </aside>
  );
}
