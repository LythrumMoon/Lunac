/**
 * Lunac-themed file/folder picker used by the chat input `+` button.
 *
 * The renderer never touches the filesystem directly: every directory listing
 * comes from the daemon (`/api/core/fs/list`), so the picker can browse the
 * workspace and common locations without Electron node integration.
 */

import { useEffect, useMemo, useState } from "react";

export interface FilePickerEntry {
  name: string;
  path: string;
  isDir: boolean;
  size?: number;
}

export interface FilePickerQuickPath {
  label: string;
  path: string;
}

export interface FilePickerListing {
  path: string;
  parent?: string | null;
  entries: FilePickerEntry[];
  quick?: FilePickerQuickPath[];
}

export interface FilePickerModalProps {
  open: boolean;
  title?: string;
  initialPath?: string;
  quickPaths?: readonly FilePickerQuickPath[];
  loadEntries: (path: string) => Promise<FilePickerListing>;
  onClose: () => void;
  onAttach: (entries: FilePickerEntry[]) => void;
  multiSelect?: boolean;
  allowFolders?: boolean;
  /** Adds a "choose current folder" action for project binding. */
  directoryMode?: boolean;
}

function splitPath(path: string): string[] {
  return path
    .replace(/[\\/]+$/, "")
    .split(/[\\/]+/)
    .filter(Boolean);
}

function formatSize(size: number | undefined): string {
  if (size === undefined || size < 0) {
    return "";
  }
  if (size < 1024) {
    return `${size} B`;
  }
  if (size < 1024 * 1024) {
    return `${(size / 1024).toFixed(1)} KB`;
  }
  return `${(size / (1024 * 1024)).toFixed(1)} MB`;
}

function FolderIcon() {
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.9"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M3 6h7l2 2h9v11H3z" />
    </svg>
  );
}

function FileIcon() {
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.9"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M6 3h8l4 4v14H6z" />
      <path d="M14 3v4h4" />
    </svg>
  );
}

export function FilePickerModal({
  open,
  title = "添加文件或文件夹",
  initialPath = "",
  quickPaths = [],
  loadEntries,
  onClose,
  onAttach,
  multiSelect = true,
  allowFolders = true,
  directoryMode = false,
}: FilePickerModalProps) {
  const [path, setPath] = useState(initialPath);
  const [listing, setListing] = useState<FilePickerListing | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<Map<string, FilePickerEntry>>(() => new Map());

  useEffect(() => {
    if (open) {
      setPath(initialPath);
      setQuery("");
      setSelected(new Map());
      setError("");
    }
  }, [open, initialPath]);

  useEffect(() => {
    if (!open) {
      return;
    }
    let cancelled = false;
    setLoading(true);
    setError("");
    loadEntries(path)
      .then((next) => {
        if (cancelled) {
          return;
        }
        setListing(next);
        setPath(next.path || path);
      })
      .catch((cause: unknown) => {
        if (!cancelled) {
          setListing(null);
          setError(cause instanceof Error ? cause.message : String(cause));
        }
      })
      .finally(() => {
        if (!cancelled) {
          setLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [open, path, loadEntries]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [open, onClose]);

  const entries = useMemo(() => {
    const all = listing?.entries ?? [];
    const needle = query.trim().toLowerCase();
    return needle
      ? all.filter((entry) => entry.name.toLowerCase().includes(needle))
      : all;
  }, [listing, query]);

  const mergedQuick = useMemo(() => {
    const seen = new Set<string>();
    const merged: FilePickerQuickPath[] = [];
    for (const item of [...quickPaths, ...(listing?.quick ?? [])]) {
      const key = item.path.toLowerCase();
      if (!item.path || seen.has(key)) {
        continue;
      }
      seen.add(key);
      merged.push(item);
    }
    return merged;
  }, [quickPaths, listing]);

  if (!open) {
    return null;
  }

  const toggle = (entry: FilePickerEntry) => {
    if (entry.isDir && !allowFolders) {
      setPath(entry.path);
      return;
    }
    setSelected((current) => {
      const next = new Map(current);
      if (next.has(entry.path)) {
        next.delete(entry.path);
      } else {
        if (!multiSelect) {
          next.clear();
        }
        next.set(entry.path, entry);
      }
      return next;
    });
  };

  const crumbs = splitPath(path);
  const parent = listing?.parent ?? null;

  return (
    <div className="lunac-v2-modal-backdrop" data-testid="file-picker-backdrop" onClick={onClose}>
      <div
        className="lunac-v2-modal lunac-file-picker"
        role="dialog"
        aria-modal="true"
        aria-label={title}
        onClick={(event) => event.stopPropagation()}
      >
        <div className="lunac-file-picker__head">
          <span className="lunac-file-picker__title">{title}</span>
          <span className="lunac-file-picker__spacer" />
          <button
            type="button"
            className="lunac-file-picker__close"
            aria-label="关闭文件选择"
            onClick={onClose}
          >
            ×
          </button>
        </div>

        <div className="lunac-file-picker__quick" role="list" aria-label="常用位置">
          {mergedQuick.map((item) => (
            <button
              key={item.path}
              type="button"
              role="listitem"
              className="lunac-file-picker__quick-item"
              data-active={item.path.toLowerCase() === path.toLowerCase() ? "true" : "false"}
              title={item.path}
              onClick={() => setPath(item.path)}
            >
              <FolderIcon />
              <span>{item.label}</span>
            </button>
          ))}
        </div>

        <div className="lunac-file-picker__crumbs" aria-label="当前路径">
          {parent ? (
            <button
              type="button"
              className="lunac-file-picker__up"
              aria-label="上一级"
              onClick={() => setPath(parent)}
            >
              <svg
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
                <path d="M19 12H5M12 19l-7-7 7-7" />
              </svg>
            </button>
          ) : null}
          {crumbs.map((crumb, index) => {
            const target = crumbs.slice(0, index + 1).join(path.includes("\\") ? "\\" : "/");
            return (
              <button
                key={`${crumb}-${index}`}
                type="button"
                className="lunac-file-picker__crumb"
                onClick={() => setPath(index === 0 && /^[A-Za-z]:$/.test(crumb) ? `${crumb}\\` : target)}
              >
                {crumb}
              </button>
            );
          })}
        </div>

        <div className="lunac-file-picker__search">
          <input
            type="search"
            value={query}
            placeholder="在当前目录中筛选..."
            aria-label="筛选文件"
            onChange={(event) => setQuery(event.target.value)}
          />
        </div>

        <div className="lunac-file-picker__list" role="listbox" aria-multiselectable={multiSelect}>
          {loading ? <div className="lunac-file-picker__note">正在读取目录...</div> : null}
          {error ? (
            <div className="lunac-file-picker__note lunac-file-picker__note--error">
              无法读取目录：{error}
            </div>
          ) : null}
          {!loading && !error && entries.length === 0 ? (
            <div className="lunac-file-picker__note">此目录为空。</div>
          ) : null}
          {entries.map((entry) => {
            const active = selected.has(entry.path);
            return (
              <div
                key={entry.path}
                role="option"
                aria-selected={active}
                tabIndex={0}
                className="lunac-file-picker__row"
                data-dir={entry.isDir ? "true" : "false"}
                data-active={active ? "true" : "false"}
                onClick={() => toggle(entry)}
                onDoubleClick={() => {
                  if (entry.isDir) {
                    setPath(entry.path);
                  }
                }}
                onKeyDown={(event) => {
                  if (event.key === "Enter") {
                    event.preventDefault();
                    if (entry.isDir) {
                      setPath(entry.path);
                    } else {
                      toggle(entry);
                    }
                  } else if (event.key === " ") {
                    event.preventDefault();
                    toggle(entry);
                  }
                }}
              >
                <span className="lunac-file-picker__check" aria-hidden="true">
                  {active ? (
                    <svg
                      width="11"
                      height="11"
                      viewBox="0 0 24 24"
                      fill="none"
                      stroke="currentColor"
                      strokeWidth="2.6"
                      strokeLinecap="round"
                      strokeLinejoin="round"
                    >
                      <path d="M5 12l5 5L20 7" />
                    </svg>
                  ) : null}
                </span>
                <span className="lunac-file-picker__icon">
                  {entry.isDir ? <FolderIcon /> : <FileIcon />}
                </span>
                <span className="lunac-file-picker__name">{entry.name}</span>
                <span className="lunac-file-picker__meta">
                  {entry.isDir ? "文件夹" : formatSize(entry.size)}
                </span>
              </div>
            );
          })}
        </div>

        <div className="lunac-file-picker__foot">
          <span className="lunac-file-picker__selection">
            已选择 {selected.size} 项
          </span>
          <span className="lunac-file-picker__spacer" />
          {directoryMode && path ? (
            <button
              type="button"
              className="lunac-file-picker__attach"
              onClick={() => {
                onAttach([
                  {
                    name: crumbs[crumbs.length - 1] ?? path,
                    path,
                    isDir: true,
                  },
                ]);
                onClose();
              }}
            >
              选择当前文件夹
            </button>
          ) : null}
          <button type="button" className="lunac-v2-modal__close" onClick={onClose}>
            取消
          </button>
          <button
            type="button"
            className="lunac-file-picker__attach"
            disabled={selected.size === 0}
            onClick={() => {
              onAttach([...selected.values()]);
              onClose();
            }}
          >
            添加
          </button>
        </div>
      </div>
    </div>
  );
}
