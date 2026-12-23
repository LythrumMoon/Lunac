/**
 * Independent, frameless play-queue window (`music-queue`). It reads the same
 * persisted music state as the main window and stays in sync through the
 * `storage` event, so it can dock beside the mini-player without overflowing
 * the 800x120 strip.
 */

import { useEffect, useState } from "react";

import {
  MUSIC_STATE_KEY,
  buildUpcomingQueue,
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
  const playNext = state?.playNext ?? [];

  /**
   * 与主窗口弹窗同一套算法：正在播放 / 手动插播 / 接下来播放。
   * 歌单里的曲目只有路径，标题回落到 `trackTitleFromPath`。
   */
  const queueView = buildUpcomingQueue({
    tracks: paths.map((path) => ({ path, title: trackTitleFromPath(path) })),
    currentPath: playbackPath || null,
    mode: state?.playback?.mode ?? "off",
    playNext,
    shuffleOrder: state?.shuffleOrder ?? [],
  });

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

  const removeManual = (path: string) => {
    if (!state) {
      return;
    }
    write({ ...state, playNext: playNext.filter((item) => item !== path) });
  };

  /** 「清空」只清空手动插播（`playNext`），歌单本身保持不动。 */
  const clear = () => {
    if (!state) {
      return;
    }
    write({ ...state, playNext: [] });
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
        <button
          type="button"
          className="lunac-queue-window__action"
          onClick={clear}
          disabled={playNext.length === 0}
        >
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
      {!queueView.current &&
      queueView.manualNext.length === 0 &&
      queueView.upcoming.length === 0 ? (
        <p className="lunac-queue-window__empty">队列为空，右键曲目即可加入。</p>
      ) : (
        <div className="lunac-queue-window__sections">
          {queueView.current ? (
            <section aria-label="当前曲目">
              <h4 className="lunac-queue-window__kicker">正在播放</h4>
              <ul className="lunac-queue-window__list">
                <li className="lunac-queue-window__row" data-active="true">
                  <span className="lunac-queue-window__index">●</span>
                  <span className="lunac-queue-window__title">{queueView.current.title}</span>
                  <span className="lunac-queue-window__playing" aria-label="正在播放">
                    <i />
                    <i />
                    <i />
                  </span>
                </li>
              </ul>
            </section>
          ) : null}

          {queueView.manualNext.length > 0 ? (
            <section aria-label="手动插播">
              <h4 className="lunac-queue-window__kicker">手动插播</h4>
              <ul className="lunac-queue-window__list">
                {queueView.manualNext.map((track, index) => (
                  <li
                    key={`manual:${index}:${track.path}`}
                    className="lunac-queue-window__row"
                    data-active={playbackPath === track.path ? "true" : "false"}
                  >
                    <span className="lunac-queue-window__index">{index + 1}</span>
                    <span className="lunac-queue-window__title">{track.title}</span>
                    <button
                      type="button"
                      className="lunac-queue-window__remove"
                      aria-label={`移出手动插播 ${track.title}`}
                      onClick={() => removeManual(track.path)}
                    >
                      ×
                    </button>
                  </li>
                ))}
              </ul>
            </section>
          ) : null}

          <section aria-label="接下来播放">
            <h4 className="lunac-queue-window__kicker">接下来播放</h4>
            {queueView.modeNote ? (
              <p className="lunac-queue-window__empty">{queueView.modeNote}</p>
            ) : null}
            <ul className="lunac-queue-window__list">
              {queueView.upcoming.map((track, index) => (
                <li
                  key={`upcoming:${index}:${track.path}`}
                  className="lunac-queue-window__row"
                  data-active={playbackPath === track.path ? "true" : "false"}
                >
                  <span className="lunac-queue-window__index">{index + 1}</span>
                  <span className="lunac-queue-window__title">{track.title}</span>
                  {paths.includes(track.path) ? (
                    <button
                      type="button"
                      className="lunac-queue-window__remove"
                      aria-label={`从队列移除 ${track.title}`}
                      onClick={() => remove(track.path)}
                    >
                      ×
                    </button>
                  ) : null}
                </li>
              ))}
            </ul>
          </section>
        </div>
      )}
    </aside>
  );
}
