/**
 * Standalone "add to playlists" dialog shaped like Spotify's saved-in panel.
 *
 * A track may live in several playlists at once, so this is a multi-select:
 * playlists already containing every given track start checked, and the user
 * may check or uncheck any number of them before confirming.
 */

import { useCallback, useEffect, useMemo, useState } from "react";

import "../../styles/playlistModals.css";

export interface AddToPlaylistOption {
  id: string;
  name: string;
  cover?: string;
  paths: string[];
}

export interface AddToPlaylistsModalProps {
  open: boolean;
  trackPaths: readonly string[];
  playlists: readonly AddToPlaylistOption[];
  defaultCover: string;
  onConfirm: (selectedPlaylistIds: string[]) => void;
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

function CheckIcon({ size = 12 }: { size?: number }) {
  return iconSvg(<path d="M5 12l5 5L20 7" />, size);
}

function RingIcon({ size = 12 }: { size?: number }) {
  return iconSvg(<circle cx="12" cy="12" r="7" />, size);
}

function containedIn(playlist: AddToPlaylistOption, trackPaths: readonly string[]): boolean {
  if (trackPaths.length === 0) {
    return false;
  }
  const owned = new Set(playlist.paths);
  return trackPaths.every((path) => owned.has(path));
}

export function AddToPlaylistsModal({
  open,
  trackPaths,
  playlists,
  defaultCover,
  onConfirm,
  onClose,
}: AddToPlaylistsModalProps) {
  const initialChecked = useMemo(
    () => playlists.filter((item) => containedIn(item, trackPaths)).map((item) => item.id),
    [playlists, trackPaths],
  );

  const [checkedIds, setCheckedIds] = useState<string[]>(initialChecked);

  // Re-seed whenever the dialog opens or the incoming track/playlist set changes,
  // so a stale selection from a previous batch never survives.
  const seedKey = `${trackPaths.join("|")}::${playlists
    .map((item) => `${item.id}:${item.paths.length}`)
    .join(",")}`;

  useEffect(() => {
    if (open) {
      setCheckedIds(initialChecked);
    }
  }, [open, seedKey]);

  const toggle = useCallback((id: string) => {
    setCheckedIds((current) =>
      current.includes(id) ? current.filter((item) => item !== id) : [...current, id],
    );
  }, []);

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

  if (!open) {
    return null;
  }

  return (
    <div className="lunac-music__pe-backdrop" onClick={onClose}>
      <div
        className="lunac-music__pe lunac-music__pe--saved"
        role="dialog"
        aria-modal="true"
        aria-label="添加到歌单"
        onClick={(event) => event.stopPropagation()}
      >
        <div className="lunac-music__pe-head">
          <span className="lunac-music__pe-title">添加到歌单</span>
          <span className="lunac-music__pe-kicker">收藏于 · 最近更新</span>
        </div>

        {playlists.length === 0 ? (
          <div className="lunac-music__pe-empty">还没有歌单，先创建一个吧。</div>
        ) : (
          <ul className="lunac-music__pe-list lunac-music__pe-list--library">
            {playlists.map((item) => {
              const checked = checkedIds.includes(item.id);
              return (
                <li key={item.id}>
                  <button
                    type="button"
                    className="lunac-music__pe-choice"
                    role="checkbox"
                    aria-checked={checked}
                    onClick={() => toggle(item.id)}
                  >
                    <span className="lunac-music__pe-thumb">
                      {item.cover || defaultCover ? (
                        <img src={item.cover || defaultCover} alt="" />
                      ) : null}
                    </span>
                    <span className="lunac-music__pe-rowtext">
                      <span className="lunac-music__pe-rowtitle">{item.name}</span>
                      <span className="lunac-music__pe-rowsub">{item.paths.length} 首</span>
                    </span>
                    <span
                      className="lunac-music__pe-circle"
                      data-checked={checked ? "true" : "false"}
                      aria-hidden="true"
                    >
                      {checked ? <CheckIcon /> : <RingIcon />}
                    </span>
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
            onClick={onClose}
          >
            取消
          </button>
          <button
            type="button"
            className="lunac-music__pe-btn lunac-music__pe-btn--primary"
            onClick={() => onConfirm(Array.from(checkedIds))}
          >
            完成
          </button>
        </div>
      </div>
    </div>
  );
}
