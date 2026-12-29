/**
 * 播放队列浮层：正在播放、手动插播与接下来播放。
 */

import { IconClose } from "./musicIcons";
import { vinylTrackLabel } from "./musicModel";
import type { MusicWindowModel } from "./musicViewModel";

export function MusicQueuePopover({ m }: { m: MusicWindowModel }) {
  const { playbackState, setQueueOpen, playTrack, removeManualNext, clearQueue, upcomingQueue } = m;
  return (
        <aside className="lunac-music__queue-popover" aria-label="播放队列">
          <header className="lunac-music__queue-head">
            <span>播放队列</span>
            <button
              type="button"
              className="lunac-music__liner-btn"
              title="清空手动插播"
              onClick={clearQueue}
            >
              清空
            </button>
            <button
              type="button"
              className="lunac-music__queue-close"
              aria-label="关闭播放队列"
              onClick={() => setQueueOpen(false)}
            >
              <IconClose />
            </button>
          </header>
          {!upcomingQueue.current &&
          upcomingQueue.manualNext.length === 0 &&
          upcomingQueue.upcoming.length === 0 ? (
            <p className="lunac-music__queue-empty">队列为空，右键曲目即可加入。</p>
          ) : (
            <div className="lunac-music__queue-sections">
              {upcomingQueue.current ? (
                <section className="lunac-music__queue-section" aria-label="正在播放">
                  <h4 className="lunac-music__queue-kicker">正在播放</h4>
                  <ul className="lunac-music__queue-list">
                    <li
                      className="lunac-music__queue-row"
                      data-active="true"
                      key={`current:${upcomingQueue.current.path}`}
                    >
                      <span className="lunac-music__queue-index">●</span>
                      <span className="lunac-music__queue-title">
                        {upcomingQueue.current.title}
                      </span>
                    </li>
                  </ul>
                </section>
              ) : null}

              {upcomingQueue.manualNext.length > 0 ? (
                <section className="lunac-music__queue-section" aria-label="手动插播">
                  <h4 className="lunac-music__queue-kicker">手动插播</h4>
                  <ul className="lunac-music__queue-list">
                    {upcomingQueue.manualNext.map((track, index) => (
                      <li
                        key={`manual:${index}:${track.path}`}
                        className="lunac-music__queue-row"
                        data-active={playbackState.path === track.path ? "true" : "false"}
                      >
                        <button
                          type="button"
                          className="lunac-music__queue-title"
                          onClick={() => playTrack(track)}
                        >
                          {track.title}
                        </button>
                        <button
                          type="button"
                          className="lunac-music__queue-remove"
                          aria-label={`移出手动插播 ${track.title}`}
                          onClick={() => removeManualNext(track)}
                        >
                          <IconClose />
                        </button>
                      </li>
                    ))}
                  </ul>
                </section>
              ) : null}

              <section className="lunac-music__queue-section" aria-label="接下来播放">
                <h4 className="lunac-music__queue-kicker">接下来播放</h4>
                {upcomingQueue.modeNote ? (
                  <p className="lunac-music__queue-empty">{upcomingQueue.modeNote}</p>
                ) : null}
                <ul className="lunac-music__queue-list">
                  {upcomingQueue.upcoming.map((track, index) => (
                    <li
                      key={`upcoming:${index}:${track.path}`}
                      className="lunac-music__queue-row"
                      data-active={playbackState.path === track.path ? "true" : "false"}
                    >
                      <span className="lunac-music__queue-index">{vinylTrackLabel(index)}</span>
                      <button
                        type="button"
                        className="lunac-music__queue-title"
                        onClick={() => playTrack(track)}
                      >
                        {track.title}
                      </button>
                    </li>
                  ))}
                </ul>
              </section>
            </div>
          )}
        </aside>
  );
}
