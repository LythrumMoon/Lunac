/**
 * Independent, frameless play-queue window (`music-queue`). It reads the same
 * persisted music state as the main window and stays in sync through the
 * `storage` event, so it can dock beside the mini-player without overflowing
 * the 800x120 strip.
 */

import { useEffect, useState } from "react";

import {
  MUSIC_STATE_KEY,
  decodeMusicState,
  encodeMusicState,
  trackTitleFromPath,
  type PersistedMusicState,
} from "./MusicWindow";

function readState(storageKey: string): PersistedMusicState | null {
  try {
    return decodeMusicState(window.localStorage.getItem(storageKey));
  } catch {
    return null;
  }
}

export interface MusicQueueWindowProps {
  storageKey?: string;
  onClose?: () => void;
}

export function MusicQueueWindow({ storageKey = MUSIC_STATE_KEY, onClose }: MusicQueueWindowProps) {
  const [state, setState] = useState<PersistedMusicState | null>(() => readState(storageKey));

  useEffect(() => {
    const sync = () => setState(readState(storageKey));
    window.addEventListener("storage", sync);
    return () => window.removeEventListener("storage", sync);
  }, [storageKey]);

  const queues = state?.queues ?? [];
  const active =
    queues.find((queue) => queue.id === state?.activeQueue) ?? queues[0] ?? null;
  const playbackPath = state?.playback?.path ?? "";
  const paths = active?.paths ?? [];

  const write = (next: PersistedMusicState) => {
    setState(next);
    try {
      window.localStorage.setItem(storageKey, encodeMusicState(next));
    } catch {
      // The window stays usable even when storage is unavailable.
    }
  };

  const remove = (path: string) => {
    if (!active || !state) {
      return;
    }
    write({
      ...state,
      queues: queues.map((queue) =>
        queue.id === active.id
          ? { ...queue, paths: queue.paths.filter((item) => item !== path) }
          : queue,
      ),
    });
  };

  const clear = () => {
    if (!active || !state) {
      return;
    }
    write({
      ...state,
      queues: queues.map((queue) =>
        queue.id === active.id ? { ...queue, paths: [] } : queue,
      ),
    });
  };

  const close = () => {
    if (onClose) {
      onClose();
      return;
    }
    void window.lunac?.closeWindow?.("music-queue")?.catch(() => undefined);
  };

  return (
    <aside className="lunac-queue-window" aria-label="播放队列">
      <header className="lunac-queue-window__head">
        <span className="lunac-queue-window__kicker">PLAY QUEUE</span>
        <strong>{active?.name ?? "播放队列"}</strong>
        <span className="lunac-queue-window__spacer" />
        <button type="button" className="lunac-queue-window__action" onClick={clear} disabled={paths.length === 0}>
          清空
        </button>
        <button
          type="button"
          className="lunac-queue-window__close"
          aria-label="关闭播放队列"
          title="关闭"
          onClick={close}
        >
          <svg width="13" height="13" viewBox="0 0 13 13" aria-hidden="true" focusable="false">
            <line x1="2.5" y1="2.5" x2="10.5" y2="10.5" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" />
            <line x1="10.5" y1="2.5" x2="2.5" y2="10.5" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" />
          </svg>
        </button>
      </header>
      {paths.length === 0 ? (
        <p className="lunac-queue-window__empty">队列为空。</p>
      ) : (
        <ul className="lunac-queue-window__list">
          {paths.map((path, index) => {
            const title = trackTitleFromPath(path);
            return (
              <li
                key={`${index}:${path}`}
                className="lunac-queue-window__row"
                data-active={playbackPath === path ? "true" : "false"}
              >
                <span className="lunac-queue-window__index">{index + 1}</span>
                <span className="lunac-queue-window__title">{title}</span>
                {playbackPath === path ? (
                  <span className="lunac-queue-window__playing" aria-label="正在播放">
                    <i />
                    <i />
                    <i />
                  </span>
                ) : null}
                <button
                  type="button"
                  className="lunac-queue-window__remove"
                  aria-label={`从队列移除 ${title}`}
                  onClick={() => remove(path)}
                >
                  ×
                </button>
              </li>
            );
          })}
        </ul>
      )}
    </aside>
  );
}
