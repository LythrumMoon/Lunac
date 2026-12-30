/**
 * Music window (EM-18, "Vintage Vinyl & Frosted Glass"): local + online
 * tracks, Spotify sheet, playlists, lyrics and a persisted now-playing state.
 *
 * The centrepiece is a polar hit-tested vinyl record: the inner spindle is
 * inert, the cover disc edits the playlist artwork and the outer grooves
 * toggle the liner-notes tracklist. A brushed-silver tonearm parks whenever the
 * tracklist is open and drops back onto the record when playback resumes.
 *
 * 结构：本文件是主入口，只负责组装三个逻辑切片（状态 / 播放 / 曲库动作）并把
 * 视图模型交给 `./music/*` 下的展示子组件；数据模型与纯函数在 `music/musicModel`，
 * 旧有的导出符号通过顶部 `export *` 原样再导出。
 */

import { miniPlayerSize } from "../../../shared/musicLayout";
import { WindowHeader } from "../../components/WindowHeader";
import "../../styles/music.css";
import { TuningWindow } from "./TuningWindow";
import { MusicContextMenus } from "./music/MusicContextMenus";
import { MusicMiniPlayer } from "./music/MusicMiniPlayer";
import { MusicModals } from "./music/MusicModals";
import { MusicNowBar } from "./music/MusicNowBar";
import { MusicQueuePopover } from "./music/MusicQueuePopover";
import { MusicSpotifyPane } from "./music/MusicSpotifyPane";
import { MusicStage } from "./music/MusicStage";
import { MUSIC_STATE_KEY, SOURCE_TABS, type MusicWindowProps } from "./music/musicModel";
import { useMusicLibrary } from "./music/useMusicLibrary";
import { useMusicPlayback } from "./music/useMusicPlayback";
import { useMusicState } from "./music/useMusicState";
import type { MusicWindowModel } from "./music/musicViewModel";

export * from "./music/musicModel";
export { miniPlayerSize };

export function MusicWindow(props: MusicWindowProps) {
  const {
    onlineTracks = [],
    queues = [],
    spotify = { connected: false, playlists: [], devices: [] },
    lyrics = [],
    storageKey,
    spotifyResults = [],
    pinned = false,
  } = props;

  const scope = useMusicState(props);
  const transport = useMusicPlayback(props, scope);
  const library = useMusicLibrary(props, scope, transport);
  const m: MusicWindowModel = {
    ...props,
    ...scope,
    ...transport,
    ...library,
    onlineTracks,
    queues,
    spotify,
    lyrics,
    storageKey: storageKey ?? MUSIC_STATE_KEY,
    spotifyResults,
    pinned,
  };

  return (
    <section
      className="lunac-music"
      aria-label="音乐"
      data-mini={m.miniPlayer ? "true" : "false"}
      data-hidden={m.windowActive ? "false" : "true"}
      data-window-hidden={m.windowActive ? "false" : "true"}
      onPointerDown={m.spawnRipple}
    >
      <div
        className="lunac-music__backdrop"
        aria-hidden="true"
        style={
          m.backgroundImage
            ? {
                backgroundImage: `url("${m.backgroundImage}")`,
                filter: `blur(${m.backgroundBlur}px)`,
                opacity: m.backgroundOpacity,
              }
            : undefined
        }
      />
      <div className="lunac-music__frost" aria-hidden="true" />
      {m.ripples.map((ripple) => (
        <span
          key={ripple.id}
          className="lunac-music__ripple"
          aria-hidden="true"
          style={{ left: ripple.x, top: ripple.y }}
        />
      ))}

      {!m.miniPlayer ? (
        <WindowHeader
          pinned={pinned}
          onTogglePin={props.onTogglePin}
          onMinimize={props.onMinimize}
          onClose={props.onClose}
          leading={
            <>
              <div className="lunac-music__brand" aria-hidden="true">
                <span className="lunac-music__brand-mark" />
                <span>LUNAC · 唱片机</span>
              </div>
              <div className="lunac-music__tabs" role="tablist" aria-label="音乐来源">
                {SOURCE_TABS.map(({ id, label }) => (
                  <button
                    key={id}
                    type="button"
                    role="tab"
                    aria-selected={m.source === id}
                    data-active={m.source === id ? "true" : "false"}
                    onClick={() => m.setSource(id)}
                  >
                    {label}
                  </button>
                ))}
              </div>
            </>
          }
        />
      ) : null}

      {m.miniPlayer ? (
        <MusicMiniPlayer m={m} />
      ) : m.source === "tuning" ? (
        <div className="lunac-music__tuning" data-testid="music-tuning">
          <TuningWindow
            api={m.tuningApi}
            autoConnect={false}
            embedded
            onClose={() => m.setSource("local")}
          />
        </div>
      ) : m.source === "spotify" ? (
        <MusicSpotifyPane m={m} />
      ) : (
        <MusicStage m={m} />
      )}

      {!m.miniPlayer ? <MusicNowBar m={m} /> : null}

      {m.queueOpen && !m.miniPlayer ? <MusicQueuePopover m={m} /> : null}

      <MusicContextMenus m={m} />

      <MusicModals m={m} />
    </section>
  );
}
