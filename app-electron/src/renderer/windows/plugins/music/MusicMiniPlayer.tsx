/**
 * 迷你播放器：小窗封面、进度、歌词与快捷播控。
 */

import { IconShuffle, IconRepeat, IconRepeatOne, IconPrevious, IconNext, IconPlay, IconPause, IconQueue, IconHeart, IconMute, IconMini, IconClose, IconPin, IconMinimize } from "./musicIcons";
import { formatTimecode } from "./musicModel";
import type { MusicWindowModel } from "./musicViewModel";

export function MusicMiniPlayer({ m }: { m: MusicWindowModel }) {
  const { playbackState, scrubPositionMs, setScrubPositionMs, activeCover, nowTrack, durationMs, currentLyric, nextLyric, stepTrack, cycleMode, togglePlaying, commitScrub, toggleMute, openAddToPlaylists, toggleMiniPlayer, minimizeMusicWindow, closeMusicWindow, openQueue, pinned, onTogglePin } = m;
  return (
        <div className="lunac-music__mini" data-testid="music-mini-player" data-shape="square">
          <div
            className="lunac-music__mini-winbar"
            role="group"
            aria-label="窗口控制"
            data-side="left"
          >
            <button
              type="button"
              aria-label="退出迷你播放器"
              onClick={toggleMiniPlayer}
            >
              <IconMini />
            </button>
            <button
              type="button"
              aria-label={pinned ? "取消置顶" : "置顶"}
              aria-pressed={pinned}
              onClick={onTogglePin}
            >
              <IconPin />
            </button>
          </div>
          <span className="lunac-music__mini-drag" aria-hidden="true" />
          <div
            className="lunac-music__mini-winbar"
            role="group"
            aria-label="窗口按钮"
            data-side="right"
          >
            <button type="button" aria-label="最小化" onClick={minimizeMusicWindow}>
              <IconMinimize />
            </button>
            <button type="button" aria-label="关闭" onClick={closeMusicWindow}>
              <IconClose />
            </button>
          </div>

          <div className="lunac-music__mini-cover">
            <div
              className="lunac-music__mini-vinyl"
              data-spinning={playbackState.playing ? "true" : "false"}
            >
              <img src={activeCover} alt="" draggable={false} />
              <span className="lunac-music__mini-spindle" aria-hidden="true" />
            </div>
            <div
              className="lunac-music__mini-overlay"
              role="group"
              aria-label="小窗播控"
            >
              <button
                type="button"
                aria-label="静音"
                aria-pressed={playbackState.volume <= 0}
                onClick={toggleMute}
              >
                <IconMute />
              </button>
              <button
                type="button"
                aria-label="随机播放"
                aria-pressed={playbackState.mode === "shuffle"}
                onClick={cycleMode}
              >
                <IconShuffle />
              </button>
              <button type="button" aria-label="上一首" onClick={() => stepTrack(-1)}>
                <IconPrevious />
              </button>
              <button
                type="button"
                className="lunac-music__play"
                aria-label={playbackState.playing ? "暂停" : "播放"}
                onClick={togglePlaying}
              >
                {playbackState.playing ? <IconPause /> : <IconPlay />}
              </button>
              <button type="button" aria-label="下一首" onClick={() => stepTrack(1)}>
                <IconNext />
              </button>
              <button
                type="button"
                aria-label="循环模式"
                aria-pressed={playbackState.mode === "repeat_all" || playbackState.mode === "repeat_one"}
                onClick={cycleMode}
              >
                {playbackState.mode === "repeat_one" ? <IconRepeatOne /> : <IconRepeat />}
              </button>
            </div>
          </div>

          <div className="lunac-music__mini-main">
            <div className="lunac-music__mini-progress" data-scrub={scrubPositionMs !== null ? "true" : "false"}>
              <span className="lunac-music__mini-time" data-testid="mini-time-elapsed">
                {formatTimecode(Math.min(scrubPositionMs ?? playbackState.positionMs, Math.max(1, durationMs)))}
              </span>
              <input
                className="lunac-music__progress"
                aria-label="小窗播放进度"
                type="range"
                min={0}
                max={Math.max(1, durationMs)}
                value={Math.min(scrubPositionMs ?? playbackState.positionMs, Math.max(1, durationMs))}
                onChange={(event) => setScrubPositionMs(Number(event.target.value))}
                onPointerUp={commitScrub}
                onPointerCancel={commitScrub}
                onKeyUp={commitScrub}
                onBlur={commitScrub}
              />
              <span className="lunac-music__mini-time" data-testid="mini-time-total">
                {formatTimecode(durationMs)}
              </span>
            </div>
            <div className="lunac-music__mini-lyrics" aria-label="歌词">
              <span className="lunac-music__mini-lyric-current" data-testid="mini-lyric-current">
                {currentLyric?.text ?? (playbackState.title || "未在播放")}
              </span>
              <span className="lunac-music__mini-lyric-next" data-testid="mini-lyric-next">
                {nextLyric?.text ?? ""}
              </span>
            </div>
            <div className="lunac-music__mini-foot">
              <span className="lunac-music__mini-foot-text">
                <span className="lunac-music__mini-title" data-testid="mini-track-title">
                  {playbackState.title || "未在播放"}
                </span>
                <span className="lunac-music__mini-artist" data-testid="mini-track-artist">
                  {nowTrack?.artist ?? "Lunac 唱片机"}
                </span>
              </span>
              <span className="lunac-music__mini-foot-actions" role="group" aria-label="快捷操作">
                <button type="button" aria-label="添加到歌单" onClick={openAddToPlaylists}>
                  <IconHeart />
                </button>
                <button type="button" aria-label="播放队列" onClick={openQueue}>
                  <IconQueue />
                </button>
              </span>
            </div>
          </div>
        </div>
  );
}
