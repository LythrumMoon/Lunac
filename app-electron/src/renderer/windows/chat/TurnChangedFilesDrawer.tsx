/**
 * Antigravity-style changed-files drawer: deduped paths, M/A/D badge, compact
 * per-file +N -M stats, click opens Preview.
 */

import { useMemo, useState } from "react";

import { canonicalPath } from "../../api/canonicalPath";

export type ChangeStatus = "M" | "A" | "D";

export interface ChangedFile {
  path: string;
  status: ChangeStatus;
  additions: number;
  deletions: number;
}

export interface TurnChangedFilesDrawerProps {
  files: ChangedFile[];
  workspace?: string;
  defaultOpen?: boolean;
  onOpenFile?: (path: string) => void;
  className?: string;
}
export function dedupeChangedFiles(files: readonly ChangedFile[], workspace = ""): ChangedFile[] {
  const byKey = new Map<string, ChangedFile>();
  for (const file of files) {
    const path = file.path.trim();
    if (!path) {
      continue;
    }
    const key = canonicalPath(path, { workspace }) || path.toLowerCase();
    const existing = byKey.get(key);
    if (!existing) {
      byKey.set(key, { ...file, path });
      continue;
    }
    // Keep the first position but take the latest stats/status (Flutter parity).
    byKey.set(key, {
      ...existing,
      status: file.status,
      additions: file.additions,
      deletions: file.deletions,
    });
  }
  return [...byKey.values()];
}

export function TurnChangedFilesDrawer({
  files,
  workspace = "",
  defaultOpen,
  onOpenFile,
  className,
}: TurnChangedFilesDrawerProps) {
  const [open, setOpen] = useState(defaultOpen ?? files.length <= 5);
  const unique = useMemo(() => dedupeChangedFiles(files, workspace), [files, workspace]);
  if (unique.length === 0) {
    return null;
  }
  const additions = unique.reduce((sum, file) => sum + Math.max(0, file.additions), 0);
  const deletions = unique.reduce((sum, file) => sum + Math.max(0, file.deletions), 0);

  return (
    <section
      className={className ? `lunac-changed-files ${className}` : "lunac-changed-files"}
      data-open={open ? "true" : "false"}
    >
      <button
        type="button"
        className="lunac-changed-files__header"
        aria-expanded={open}
        onClick={() => setOpen((value) => !value)}
      >
        <span className="lunac-changed-files__summary">
          {unique.length} files changed
        </span>
        <span className="lunac-changed-files__add">+{additions}</span>
        <span className="lunac-changed-files__del">-{deletions}</span>
        <svg
          className="lunac-changed-files__chevron"
          width="12"
          height="12"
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
        <ul className="lunac-changed-files__list" data-testid="changed-files-list">
          {unique.map((file) => (
            <li key={`${file.status}:${file.path}`}>
              <button
                type="button"
                className="lunac-changed-files__row"
                title={file.path}
                onClick={(event) => {
                  event.stopPropagation();
                  onOpenFile?.(file.path);
                }}
              >
                <span className="lunac-changed-files__badge" data-status={file.status}>
                  {file.status}
                </span>
                <span className="lunac-changed-files__path">{file.path}</span>
                <span className="lunac-changed-files__stat">
                  {file.additions > 0 ? (
                    <span className="lunac-changed-files__add">+{file.additions}</span>
                  ) : null}
                  {file.deletions > 0 ? (
                    <span className="lunac-changed-files__del">-{file.deletions}</span>
                  ) : null}
                </span>
              </button>
            </li>
          ))}
        </ul>
      ) : null}
    </section>
  );
}
