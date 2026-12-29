/**
 * 底栏播控：进度、播放键、音量、循环与队列入口。
 */

import { IconSequence, IconShuffle, IconRepeat, IconRepeatOne, IconPrevious, IconNext, IconPlay, IconPause, IconStop, IconVolume, IconLyrics, IconQueue, IconMute, IconMini } from "./musicIcons";
import { formatTimecode, MODE_LABEL } from "./musicModel";
import type { MusicWindowModel } from "./musicViewModel";

export function MusicNowBar({ m }: { m: MusicWindowModel }) {
  const { playbackState, showLyrics, setShowLyrics, queueOpen, scrubPositionMs, setScrubPositionMs, backgroundImage, activeCover, nowTrack, durationMs, stepTrack, cycleMode, togglePlaying, stop, commitScrub, changeVolume, toggleMute, toggleMiniPlayer, openQueue } = m;
  return (
        <footer className="lunac-music__nowbar" aria-label="播放控制">
          <div
            className="lunac-music__progress-wrap"
            data-scrub={scrubPositionMs !== null ? "true" : "false"}
          >
            <input
              className="lunac-music__progress"
              aria-label="播放进度"
              type="range"
              min={0}
              max={Math.max(1, durationMs)}
              value={Math.min(
                scrubPositionMs ?? playbackState.positionMs,
                Math.max(1, durationMs),
              )}
              onChange={(event) => setScrubPositionMs(Number(event.target.value))}
              onPointerUp={commitScrub}
              onPointerCancel={commitScrub}
              onKeyUp={commitScrub}
              onBlur={commitScrub}
            />
          </div>
          <div className="lunac-music__now">
            <span
              className="lunac-music__now-cover"
              aria-hidden="true"
              style={{ backgroundImage: `url("${activeCover}")` }}
            />
            <span className="lunac-music__now-text">
              <span className="lunac-music__now-title">{playbackState.title || "未在播放"}</span>
              <span className="lunac-music__now-artist">
                {nowTrack?.artist ?? "Lunac 唱片机"}
              </span>
              <span className="lunac-music__timecode">
                {formatTimecode(playbackState.positionMs)} / {formatTimecode(durationMs)}
              </span>
            </span>
          </div>

          <div className="lunac-music__transport">
            <button
              type="button"
              className="lunac-music__ctl"
              aria-label="播放模式"
              title={`播放模式：${MODE_LABEL[playbackState.mode]}`}
              onClick={cycleMode}
            >
              {playbackState.mode === "shuffle" ? (
                <IconShuffle />
              ) : playbackState.mode === "repeat_one" ? (
                <IconRepeatOne />
              ) : playbackState.mode === "repeat_all" ? (
                <IconRepeat />
              ) : (
                <IconSequence />
              )}
              <span className="lunac-music__mode-label">{MODE_LABEL[playbackState.mode]}</span>
            </button>
            <button type="button" className="lunac-music__ctl" aria-label="上一首" onClick={() => stepTrack(-1)}>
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
            <button type="button" className="lunac-music__ctl" aria-label="下一首" onClick={() => stepTrack(1)}>
              <IconNext />
            </button>
            <button type="button" className="lunac-music__ctl" aria-label="停止" onClick={stop}>
              <IconStop />
            </button>
          </div>

          <div className="lunac-music__aux">
            {/*
              底栏只留「静音按钮 + 单音量滑块」：响度平衡由后端默认常开，不再
              摆一排 关 / 标准 / 响亮 按钮。扬声器图标点一下静音并记住原音量，
              再点一下恢复。
            */}
            <button
              type="button"
              className="lunac-music__volume-icon"
              aria-label={playbackState.volume > 0 ? "静音" : "取消静音"}
              aria-pressed={playbackState.volume <= 0}
              data-muted={playbackState.volume <= 0 ? "true" : "false"}
              onClick={toggleMute}
            >
              {playbackState.volume > 0 ? <IconVolume /> : <IconMute />}
            </button>
            <input
              className="lunac-music__volume"
              aria-label="音量"
              type="range"
              min={0}
              max={1}
              step={0.01}
              value={playbackState.volume}
              onChange={(event) => changeVolume(Number(event.target.value))}
            />
            <button
              type="button"
              className="lunac-music__ctl"
              aria-label="歌词"
              aria-pressed={showLyrics}
              onClick={() => setShowLyrics((value) => !value)}
            >
              <IconLyrics />
            </button>
            <button
              type="button"
              className="lunac-music__ctl"
              aria-label="播放队列"
              aria-pressed={queueOpen}
              onClick={openQueue}
            >
              <IconQueue />
            </button>
            <button
              type="button"
              className="lunac-music__ctl"
              aria-label="迷你播放器"
              onClick={toggleMiniPlayer}
            >
              <IconMini />
            </button>
          </div>
        </footer>
  );
}
