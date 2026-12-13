/**
 * Standalone playlist editor for the music plugin.
 *
 * The component owns no persistence: the host passes the current playlist,
 * the whole library, and three callbacks (pick cover / pick folder / save).
 * Cover and folder picking live in the host, so `draft` re-syncs whenever the
 * parent echoes new `cover` / `folder` / `paths` values back while open.
 *
 * Layout: cover + name/folder on top, the track list below with an inline
 * edit mode, and a nested "add songs from library" dialog on top of it.
 */

import { useCallback, useEffect, useMemo, useState } from "react";

import "../../styles/playlistModals.css";

export interface PlaylistEditorTrack {
  path: string;
  title: string;
  artist?: string;
  album?: string;
  durationMs?: number;
}

export interface PlaylistEditorValue {
  id: string;
  name: string;
  cover?: string;
  folder?: string;
  paths: string[];
}

export interface PlaylistEditorModalProps {
  open: boolean;
  playlist: PlaylistEditorValue | null;
  allTracks: readonly PlaylistEditorTrack[];
  defaultCover: string;
  /**
   * The 全部曲目 pseudo playlists has no id of its own: the name is fixed and
   * the folder field edits the library root instead of a playlist folder.
   */
  isAllLibrary?: boolean;
  onPickCover: () => void;
  onPickFolder: () => void;
  onSave: (next: PlaylistEditorValue) => void;
  onClose: () => void;
}

function iconSvg(paths: React.ReactNode, size: number) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {paths}
    </svg>
  );
}

function PencilIcon({ size = 16 }: { size?: number }) {
  return iconSvg(
    <>
      <path d="M4 20h4l10-10-4-4L4 16z" />
      <path d="M14 6l4 4" />
    </>,
    size,
  );
}

function SearchIcon({ size = 14 }: { size?: number }) {
  return iconSvg(
    <>
      <circle cx="11" cy="11" r="6.5" />
      <path d="M16 16l4.5 4.5" />
    </>,
    size,
  );
}

function CheckIcon({ size = 12 }: { size?: number }) {
  return iconSvg(<path d="M5 12l5 5L20 7" />, size);
}

function CloseIcon({ size = 13 }: { size?: number }) {
  return iconSvg(<path d="M6 6l12 12M18 6L6 18" />, size);
}

function FolderIcon({ size = 15 }: { size?: number }) {
  return iconSvg(
    <>
      <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
    </>,
    size,
  );
}

function PlusTrackIcon({ size = 15 }: { size?: number }) {
  return iconSvg(
    <>
      <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
      <path d="M12 11v6M9 14h6" />
    </>,
    size,
  );
}

function TrashIcon({ size = 15 }: { size?: number }) {
  return iconSvg(
    <>
      <path d="M4 7h16" />
      <path d="M9 7V5a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v2" />
      <path d="M6 7l1 12a1 1 0 0 0 1 1h8a1 1 0 0 0 1-1l1-12" />
      <path d="M10 11v6M14 11v6" />
    </>,
    size,
  );
}

function baseName(path: string): string {
  const parts = path.split(/[\\/]+/).filter(Boolean);
  const leaf = parts[parts.length - 1] ?? path;
  const dot = leaf.lastIndexOf(".");
  return dot > 0 ? leaf.slice(0, dot) : leaf;
}

/** Placeholder used when the id is not assigned yet (new playlist). */
const NEW_PLAYLIST_ID = "";

function emptyDraft(): PlaylistEditorValue {
  return { id: NEW_PLAYLIST_ID, name: "", cover: undefined, folder: undefined, paths: [] };
}

export function PlaylistEditorModal({
  open,
  playlist,
  allTracks,
  defaultCover,
  isAllLibrary = false,
  onPickCover,
  onPickFolder,
  onSave,
  onClose,
}: PlaylistEditorModalProps) {
  const [draft, setDraft] = useState<PlaylistEditorValue>(() => playlist ?? emptyDraft());
  const [editing, setEditing] = useState(false);
  const [addOpen, setAddOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [checkedPaths, setCheckedPaths] = useState<string[]>([]);

  const playlistKey = playlist
    ? [playlist.id, playlist.name, playlist.cover ?? "", playlist.folder ?? "", playlist.paths.join("|")].join(
        "::",
      )
    : "";

  // Reset on open / playlist switch, then re-sync the fields the host may
  // update while the dialog stays open (cover / folder / paths echoes).
  useEffect(() => {
    if (!open) {
      return;
    }
    setDraft(playlist ? { ...playlist, paths: [...playlist.paths] } : emptyDraft());
    setEditing(false);
    setAddOpen(false);
    setQuery("");
    setCheckedPaths([]);
  }, [open, playlistKey]);

  useEffect(() => {
    if (!open || !playlist) {
      return;
    }
    setDraft((current) => ({
      ...current,
      cover: playlist.cover,
      folder: playlist.folder,
      paths: [...playlist.paths],
    }));
  }, [open, playlist?.cover, playlist?.folder, playlist?.paths]);

  const trackIndex = useMemo(() => {
    const map = new Map<string, PlaylistEditorTrack>();
    for (const track of allTracks) {
      map.set(track.path, track);
    }
    return map;
  }, [allTracks]);

  const rows = useMemo(
    () =>
      draft.paths.map((path) => {
        const found = trackIndex.get(path);
        return {
          path,
          title: found?.title || baseName(path),
          artist: found?.artist ?? "",
        };
      }),
    [draft.paths, trackIndex],
  );

  const libraryRows = useMemo(() => {
    const needle = query.trim().toLowerCase();
    const inPlaylist = new Set(draft.paths);
    return allTracks
      .filter((track) => (needle ? track.title.toLowerCase().includes(needle) : true))
      .map((track) => ({ track, saved: inPlaylist.has(track.path) }));
  }, [allTracks, draft.paths, query]);

  const removePath = useCallback((path: string) => {
    setDraft((current) => ({ ...current, paths: current.paths.filter((item) => item !== path) }));
  }, []);

  const toggleChecked = useCallback((path: string) => {
    setCheckedPaths((current) =>
      current.includes(path) ? current.filter((item) => item !== path) : [...current, path],
    );
  }, []);

  const closeAdd = useCallback(() => {
    setAddOpen(false);
    setQuery("");
    setCheckedPaths([]);
  }, []);

  const commitAdd = useCallback(() => {
    const picked = checkedPaths;
    if (picked.length === 0) {
      return;
    }
    setDraft((current) => {
      const merged = [...current.paths];
      for (const path of picked) {
        if (!merged.includes(path)) {
          merged.push(path);
        }
      }
      return { ...current, paths: merged };
    });
    closeAdd();
  }, [checkedPaths, closeAdd]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") {
        return;
      }
      event.stopPropagation();
      if (addOpen) {
        closeAdd();
        return;
      }
      onClose();
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [open, addOpen, closeAdd, onClose]);

  if (!open) {
    return null;
  }

  const coverSrc = draft.cover || defaultCover;

  return (
    <div className="lunac-music__pe-backdrop" onClick={onClose}>
      <div
        className="lunac-music__pe"
        role="dialog"
        aria-modal="true"
        aria-label="编辑歌单"
        onClick={(event) => event.stopPropagation()}
      >
        <div className="lunac-music__pe-head">
          <span className="lunac-music__pe-title">编辑歌单</span>
          <button
            type="button"
            className="lunac-music__pe-icon"
            aria-label="关闭"
            onClick={onClose}
          >
            <CloseIcon />
          </button>
        </div>

        <div className="lunac-music__pe-top">
          <button
            type="button"
            className="lunac-music__pe-cover-btn"
            aria-label="选择封面"
            onClick={onPickCover}
          >
            {coverSrc ? <img src={coverSrc} alt="" /> : <span className="lunac-music__pe-cover-blank" />}
            <span className="lunac-music__pe-cover-mask">
              <PencilIcon />
              <span>选择封面</span>
            </span>
          </button>

          <div className="lunac-music__pe-fields">
            <label className="lunac-music__pe-label" htmlFor="lunac-music-pe-name">
              歌单名称
            </label>
            <input
              id="lunac-music-pe-name"
              className="lunac-music__pe-input"
              aria-label="歌单名称"
              value={draft.name}
              placeholder="给歌单起个名字"
              spellCheck={false}
              readOnly={isAllLibrary}
              onChange={(event) =>
                setDraft((current) => ({ ...current, name: event.target.value }))
              }
            />

            <label className="lunac-music__pe-label" htmlFor="lunac-music-pe-folder">
              歌曲目录
            </label>
            <div className="lunac-music__pe-folder">
              <input
                id="lunac-music-pe-folder"
                className="lunac-music__pe-input lunac-music__pe-input--path"
                aria-label="歌曲目录"
                value={draft.folder ?? ""}
                placeholder={isAllLibrary ? "未选择曲库目录" : "未选择目录"}
                spellCheck={false}
                onChange={(event) => {
                  const value = event.target.value;
                  setDraft((current) => ({ ...current, folder: value || undefined }));
                }}
              />
              <button
                type="button"
                className="lunac-music__pe-icon-btn"
                aria-label="选择目录"
                title="选择目录"
                onClick={onPickFolder}
              >
                <FolderIcon />
              </button>
              {draft.folder ? (
                <button
                  type="button"
                  className="lunac-music__pe-icon-btn lunac-music__pe-icon-btn--ghost"
                  aria-label="清空目录"
                  title="清空目录"
                  onClick={() => setDraft((current) => ({ ...current, folder: undefined }))}
                >
                  <CloseIcon size={14} />
                </button>
              ) : null}
            </div>
          </div>
        </div>

        <div className="lunac-music__pe-tracks-box">
          <div className="lunac-music__pe-tracks-head">
            <span className="lunac-music__pe-tracks-title">
              歌单曲目
              <span className="lunac-music__pe-count">{draft.paths.length} 首</span>
            </span>
            <span className="lunac-music__pe-actions">
              {editing ? (
                <button
                  type="button"
                  className="lunac-music__pe-icon-btn"
                  aria-label="添加歌曲"
                  title="添加歌曲"
                  onClick={() => {
                    setCheckedPaths([]);
                    setQuery("");
                    setAddOpen(true);
                  }}
                >
                  <PlusTrackIcon />
                </button>
              ) : null}
              <button
                type="button"
                className="lunac-music__pe-icon-btn"
                aria-label={editing ? "退出编辑态" : "进入编辑态"}
                title={editing ? "退出编辑态" : "进入编辑态"}
                onClick={() => setEditing((current) => !current)}
              >
                {editing ? <CheckIcon size={15} /> : <PencilIcon size={15} />}
              </button>
            </span>
          </div>

          {rows.length === 0 ? (
            <div className="lunac-music__pe-empty">歌单还没有歌曲。</div>
          ) : (
            <ul className="lunac-music__pe-list">
              {rows.map((row, index) => (
                <li key={`${row.path}-${index}`} className="lunac-music__pe-row">
                  <span className="lunac-music__pe-index">{index + 1}</span>
                  <span className="lunac-music__pe-rowtext">
                    <span className="lunac-music__pe-rowtitle">{row.title}</span>
                    {row.artist ? (
                      <span className="lunac-music__pe-rowsub">{row.artist}</span>
                    ) : null}
                  </span>
                  {editing ? (
                    <button
                      type="button"
                      className="lunac-music__pe-icon-btn lunac-music__pe-icon-btn--danger"
                      aria-label={`移除 ${row.title}`}
                      title="删除"
                      onClick={() => removePath(row.path)}
                    >
                      <TrashIcon />
                    </button>
                  ) : null}
                </li>
              ))}
            </ul>
          )}
        </div>

        <div className="lunac-music__pe-foot">
          <button
            type="button"
            className="lunac-music__pe-btn lunac-music__pe-btn--ghost"
            onClick={onClose}
          >
            取消
          </button>
          <button
            type="button"
            className="lunac-music__pe-btn lunac-music__pe-btn--primary"
            onClick={() => onSave(draft)}
          >
            保存
          </button>
        </div>
      </div>

      {addOpen ? (
        <div
          className="lunac-music__pe-backdrop lunac-music__pe-backdrop--nested"
          onClick={(event) => {
            event.stopPropagation();
            closeAdd();
          }}
        >
          <div
            className="lunac-music__pe lunac-music__pe--add"
            role="dialog"
            aria-modal="true"
            aria-label="从全部曲目添加歌曲"
            onClick={(event) => event.stopPropagation()}
          >
            <div className="lunac-music__pe-head">
              <span className="lunac-music__pe-title">添加歌曲</span>
              <button
                type="button"
                className="lunac-music__pe-icon"
                aria-label="关闭"
                onClick={closeAdd}
              >
                <CloseIcon />
              </button>
            </div>
            <div className="lunac-music__pe-search">
              <span className="lunac-music__pe-searchicon">
                <SearchIcon />
              </span>
              <input
                type="search"
                className="lunac-music__pe-input"
                placeholder="搜索全部曲目"
                aria-label="搜索全部曲目"
                value={query}
                spellCheck={false}
                onChange={(event) => setQuery(event.target.value)}
              />
            </div>
            {libraryRows.length === 0 ? (
              <div className="lunac-music__pe-empty">没有匹配的曲目。</div>
            ) : (
              <ul className="lunac-music__pe-list lunac-music__pe-list--library">
                {libraryRows.map(({ track, saved }) => {
                  const checked = checkedPaths.includes(track.path);
                  return (
                    <li key={track.path}>
                      <button
                        type="button"
                        className="lunac-music__pe-pick"
                        aria-pressed={checked}
                        data-checked={checked ? "true" : "false"}
                        data-saved={saved ? "true" : "false"}
                        onClick={() => toggleChecked(track.path)}
                      >
                        <span className="lunac-music__pe-check" aria-hidden="true">
                          {checked ? <CheckIcon /> : null}
                        </span>
                        <span className="lunac-music__pe-rowtext">
                          <span className="lunac-music__pe-rowtitle">{track.title}</span>
                          {track.artist ? (
                            <span className="lunac-music__pe-rowsub">{track.artist}</span>
                          ) : null}
                        </span>
                        {saved ? <span className="lunac-music__pe-tag">已在歌单</span> : null}
                      </button>
                    </li>
                  );
                })}
              </ul>
            )}
            <div className="lunac-music__pe-foot">
              <button
                type="button"
                className="lunac-music__pe-btn lunac-music__pe-btn--ghost"
                onClick={closeAdd}
              >
                取消
              </button>
              <button
                type="button"
                className="lunac-music__pe-btn lunac-music__pe-btn--primary"
                disabled={checkedPaths.length === 0}
                onClick={commitAdd}
              >
                添加({checkedPaths.length})
              </button>
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
}
