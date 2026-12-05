/**
 * Music window (EM-18): local + online tracks, Spotify sheet, playlists, lyrics
 * and a persisted now-playing bar (position / volume / mode survive restarts).
 */

import { useEffect, useMemo, useState } from "react";

export type PlayMode = "off" | "shuffle" | "repeat_all" | "repeat_one";
export type MusicSource = "local" | "online" | "spotify";

export interface MusicTrack {
  path: string;
  title: string;
  artist?: string;
  album?: string;
  durationMs?: number;
  cover?: string;
  online?: boolean;
}

export interface MusicQueue {
  id: string;
  name: string;
  paths: string[];
}

export interface SpotifyPlaylist {
  id: string;
  name: string;
  owner?: string;
}

export interface SpotifyDevice {
  id: string;
  name: string;
  active?: boolean;
}

export interface SpotifySession {
  connected: boolean;
  pending?: boolean;
  clientId?: string;
  port?: number;
  device?: string;
  playlists?: SpotifyPlaylist[];
  devices?: SpotifyDevice[];
  nowPlaying?: MusicTrack | null;
}

export interface PlaybackState {
  path: string;
  title: string;
  positionMs: number;
  volume: number;
  mode: PlayMode;
  playing: boolean;
}

export interface MusicLyricLine {
  timeMs: number;
  text: string;
}

export interface PersistedMusicState {
  playback?: Partial<PlaybackState>;
  spotify?: Partial<SpotifySession>;
  queues?: MusicQueue[];
}

export const MUSIC_STATE_KEY = "lunac.music.state";

export const DEFAULT_PLAYBACK: PlaybackState = {
  path: "",
  title: "",
  positionMs: 0,
  volume: 0.8,
  mode: "off",
  playing: false,
};

export function formatDuration(durationMs: number | undefined): string {
  if (!durationMs || durationMs < 0) {
    return "0:00";
  }
  const total = Math.floor(durationMs / 1000);
  return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, "0")}`;
}

export function lyricIndexAt(lines: readonly MusicLyricLine[], positionMs: number): number {
  let active = -1;
  for (let index = 0; index < lines.length; index += 1) {
    if (lines[index].timeMs <= positionMs) {
      active = index;
    } else {
      break;
    }
  }
  return active;
}

export function encodeMusicState(state: PersistedMusicState): string {
  return JSON.stringify({
    playback: state.playback ?? {},
    spotify: {
      connected: state.spotify?.connected ?? false,
      clientId: state.spotify?.clientId ?? "",
      port: state.spotify?.port ?? 0,
      device: state.spotify?.device ?? "",
    },
    queues: state.queues ?? [],
  });
}

export function decodeMusicState(raw: string | null | undefined): PersistedMusicState | null {
  if (!raw) {
    return null;
  }
  try {
    const value: unknown = JSON.parse(raw);
    if (typeof value !== "object" || value === null) {
      return null;
    }
    const record = value as PersistedMusicState;
    return {
      playback: typeof record.playback === "object" ? record.playback ?? {} : {},
      spotify: typeof record.spotify === "object" ? record.spotify ?? {} : {},
      queues: Array.isArray(record.queues) ? record.queues : [],
    };
  } catch {
    return null;
  }
}

function loadPersisted(storageKey: string | null): PersistedMusicState | null {
  if (!storageKey || typeof window === "undefined") {
    return null;
  }
  try {
    return decodeMusicState(window.localStorage.getItem(storageKey));
  } catch {
    return null;
  }
}

const MODE_ORDER: PlayMode[] = ["off", "shuffle", "repeat_all", "repeat_one"];
const MODE_LABEL: Record<PlayMode, string> = {
  off: "顺序",
  shuffle: "随机",
  repeat_all: "列表循环",
  repeat_one: "单曲循环",
};

export function nextQueueName(queues: readonly MusicQueue[]): string {
  let index = 1;
  while (queues.some((queue) => queue.name === `歌单 ${index}`)) {
    index += 1;
  }
  return `歌单 ${index}`;
}

export interface MusicWindowProps {
  tracks?: MusicTrack[];
  onlineTracks?: MusicTrack[];
  queues?: MusicQueue[];
  spotify?: SpotifySession;
  playback?: PlaybackState;
  lyrics?: MusicLyricLine[];
  initialState?: PersistedMusicState;
  storageKey?: string | null;
  spotifyResults?: MusicTrack[];
  onPlayTrack?: (track: MusicTrack) => void;
  onPlaybackChange?: (playback: PlaybackState) => void;
  onSpotifyConnect?: () => void;
  onSpotifyDisconnect?: () => void;
  onSpotifyPlay?: (playlistId: string) => void;
  onSpotifyConfig?: (clientId: string, port: number) => void;
  onSeek?: (positionMs: number) => void;
  onClose?: () => void;
}

export function MusicWindow({
  tracks = [],
  onlineTracks = [],
  queues = [],
  spotify = { connected: false, playlists: [], devices: [] },
  playback,
  lyrics = [],
  initialState,
  storageKey = MUSIC_STATE_KEY,
  spotifyResults = [],
  onPlayTrack,
  onPlaybackChange,
  onSpotifyConnect,
  onSpotifyDisconnect,
  onSpotifyPlay,
  onSpotifyConfig,
  onSeek,
  onClose,
}: MusicWindowProps) {
  const stored = useMemo(() => {
    if (initialState) {
      return initialState;
    }
    return loadPersisted(storageKey);
  }, [initialState, storageKey]);

  const [source, setSource] = useState<MusicSource>("local");
  const [queueList, setQueueList] = useState<MusicQueue[]>(stored?.queues ?? queues);
  const [activeQueue, setActiveQueue] = useState("");
  const [filter, setFilter] = useState("");
  const [playbackState, setPlaybackState] = useState<PlaybackState>({
    ...DEFAULT_PLAYBACK,
    ...(stored?.playback ?? {}),
    ...(playback ?? {}),
  });
  const [spotifyState, setSpotifyState] = useState<SpotifySession>({
    ...(stored?.spotify ?? {}),
    ...spotify,
    connected: spotify.connected ?? stored?.spotify?.connected ?? false,
    playlists: spotify.playlists ?? stored?.spotify?.playlists ?? [],
    devices: spotify.devices ?? stored?.spotify?.devices ?? [],
  });
  const [showLyrics, setShowLyrics] = useState(false);
  const [clientId, setClientId] = useState(spotifyState.clientId ?? "");
  const [port, setPort] = useState(String(spotifyState.port ?? ""));
  const [spotifyQuery, setSpotifyQuery] = useState("");

  useEffect(() => {
    if (!storageKey) {
      return;
    }
    try {
      window.localStorage.setItem(
        storageKey,
        encodeMusicState({
          playback: playbackState,
          spotify: spotifyState,
          queues: queueList,
        }),
      );
    } catch {
      // Storage may be disabled; the in-memory session still works.
    }
  }, [playbackState, queueList, spotifyState, storageKey]);

  const library = source === "online" ? onlineTracks : tracks;
  const queuePaths = queueList.find((queue) => queue.id === activeQueue)?.paths ?? null;
  const filtered = useMemo(() => {
    const needle = filter.trim().toLowerCase();
    return library.filter((track) => {
      if (queuePaths && !queuePaths.includes(track.path)) {
        return false;
      }
      if (!needle) {
        return true;
      }
      return `${track.title} ${track.artist ?? ""} ${track.album ?? ""}`
        .toLowerCase()
        .includes(needle);
    });
  }, [filter, library, queuePaths]);

  const activeLyric = lyricIndexAt(lyrics, playbackState.positionMs);

  const updatePlayback = (patch: Partial<PlaybackState>) => {
    setPlaybackState((current) => {
      const next = { ...current, ...patch };
      onPlaybackChange?.(next);
      return next;
    });
  };

  const playTrack = (track: MusicTrack) => {
    updatePlayback({
      path: track.path,
      title: track.title,
      positionMs: 0,
      playing: true,
    });
    onPlayTrack?.(track);
  };

  const stepTrack = (delta: number) => {
    if (filtered.length === 0) {
      return;
    }
    const index = filtered.findIndex((track) => track.path === playbackState.path);
    const next = (index + delta + filtered.length) % filtered.length;
    playTrack(filtered[next]);
  };

  const cycleMode = () => {
    const index = MODE_ORDER.indexOf(playbackState.mode);
    updatePlayback({ mode: MODE_ORDER[(index + 1) % MODE_ORDER.length] });
  };

  const togglePlaying = () => {
    updatePlayback({ playing: !playbackState.playing });
  };

  const stop = () => {
    updatePlayback({ playing: false, positionMs: 0 });
  };

  const addQueue = () => {
    const id = `queue-${Date.now()}`;
    const next = [
      ...queueList,
      {
        id,
        name: nextQueueName(queueList),
        paths: Array.from(new Set([...filtered.map((track) => track.path), playbackState.path].filter(Boolean))),
      },
    ];
    setQueueList(next);
    setActiveQueue(id);
  };

  const connect = () => {
    const next = { ...spotifyState, pending: true };
    setSpotifyState(next);
    onSpotifyConnect?.();
  };

  const disconnect = () => {
    const next = { ...spotifyState, connected: false, pending: false, device: "", nowPlaying: null };
    setSpotifyState(next);
    onSpotifyDisconnect?.();
  };

  const saveSpotifyConfig = () => {
    const parsedPort = Number.parseInt(port, 10);
    if (!clientId.trim() || !Number.isInteger(parsedPort) || parsedPort < 1024 || parsedPort > 65535) {
      return;
    }
    const next = { ...spotifyState, clientId: clientId.trim(), port: parsedPort };
    setSpotifyState(next);
    onSpotifyConfig?.(clientId.trim(), parsedPort);
  };

  return (
    <section className="lunac-music" aria-label="音乐">
      <header className="lunac-music__head">
        <div className="lunac-music__tabs" role="tablist" aria-label="音乐来源">
          {(["local", "online", "spotify"] as MusicSource[]).map((item) => (
            <button
              key={item}
              type="button"
              role="tab"
              aria-selected={source === item}
              data-active={source === item ? "true" : "false"}
              onClick={() => setSource(item)}
            >
              {item === "local" ? "本地音乐" : item === "online" ? "在线" : "Spotify"}
            </button>
          ))}
        </div>
        <span className="lunac-settings-pane__spacer" />
        {onClose ? (
          <button
            type="button"
            className="lunac-settings-window__close"
            aria-label="关闭音乐"
            onClick={onClose}
          >
            ×
          </button>
        ) : null}
      </header>

      <div className="lunac-music__body">
        {source !== "spotify" ? (
          <aside className="lunac-music__sidebar">
            <button
              type="button"
              className="lunac-music__source"
              data-active={!activeQueue ? "true" : "false"}
              onClick={() => setActiveQueue("")}
            >
              全部曲目 <span>{library.length}</span>
            </button>
            {queueList.map((queue) => (
              <button
                key={queue.id}
                type="button"
                className="lunac-music__source"
                data-active={activeQueue === queue.id ? "true" : "false"}
                onClick={() => setActiveQueue(queue.id)}
              >
                {queue.name} <span>{queue.paths.length}</span>
              </button>
            ))}
            <button type="button" className="lunac-settings-button" onClick={addQueue}>
              新建歌单
            </button>
          </aside>
        ) : null}

        <div className="lunac-music__main">
          {source === "spotify" ? (
            <div className="lunac-music__spotify">
              <div className="lunac-settings-section">
                <h3>Spotify</h3>
                <div className="lunac-settings-inline">
                  <span className="lunac-settings-badge" data-connected={spotifyState.connected}>
                    {spotifyState.connected
                      ? `已连接${spotifyState.device ? ` · ${spotifyState.device}` : ""}`
                      : spotifyState.pending
                        ? "等待浏览器授权…"
                        : "未连接"}
                  </span>
                  <span className="lunac-settings-pane__spacer" />
                  {spotifyState.connected ? (
                    <button type="button" className="lunac-settings-button" onClick={disconnect}>
                      断开
                    </button>
                  ) : (
                    <button type="button" className="lunac-settings-button" onClick={connect}>
                      授权 Spotify
                    </button>
                  )}
                </div>
                <div className="lunac-settings-inline">
                  <label>
                    <span>Client ID</span>
                    <input
                      aria-label="Spotify Client ID"
                      value={clientId}
                      onChange={(event) => setClientId(event.target.value)}
                    />
                  </label>
                  <label>
                    <span>回调端口</span>
                    <input
                      aria-label="Spotify 回调端口"
                      value={port}
                      onChange={(event) => setPort(event.target.value)}
                    />
                  </label>
                  <button type="button" className="lunac-settings-button" onClick={saveSpotifyConfig}>
                    保存
                  </button>
                </div>
                <input
                  className="lunac-music__filter"
                  aria-label="搜索 Spotify"
                  placeholder="搜索 Spotify"
                  value={spotifyQuery}
                  onChange={(event) => setSpotifyQuery(event.target.value)}
                />
              </div>

              <div className="lunac-settings-section">
                <h3>歌单</h3>
                <ul className="lunac-settings-list">
                  {(spotifyState.playlists ?? []).map((playlist) => (
                    <li key={playlist.id} className="lunac-settings-row">
                      <span className="lunac-settings-row__title">{playlist.name}</span>
                      <button
                        type="button"
                        className="lunac-settings-button"
                        onClick={() => onSpotifyPlay?.(playlist.id)}
                      >
                        播放
                      </button>
                    </li>
                  ))}
                </ul>
              </div>

              <div className="lunac-settings-section">
                <h3>设备</h3>
                <ul className="lunac-settings-list">
                  {(spotifyState.devices ?? []).map((device) => (
                    <li key={device.id} className="lunac-settings-row">
                      <span className="lunac-settings-row__title">{device.name}</span>
                      <span className="lunac-settings-badge">{device.active ? "当前" : "可用"}</span>
                    </li>
                  ))}
                </ul>
              </div>

              {spotifyQuery.trim() ? (
                <div className="lunac-settings-section">
                  <h3>搜索结果</h3>
                  <ul className="lunac-settings-list">
                    {spotifyResults
                      .filter((track) =>
                        track.title.toLowerCase().includes(spotifyQuery.trim().toLowerCase()),
                      )
                      .map((track) => (
                        <li key={track.path} className="lunac-settings-row">
                          <span className="lunac-settings-row__title">{track.title}</span>
                          <button type="button" className="lunac-settings-button" onClick={() => playTrack(track)}>
                            播放
                          </button>
                        </li>
                      ))}
                  </ul>
                </div>
              ) : null}
            </div>
          ) : (
            <>
              <div className="lunac-music__toolbar">
                <input
                  className="lunac-music__filter"
                  aria-label="筛选曲目"
                  placeholder="筛选曲目"
                  value={filter}
                  onChange={(event) => setFilter(event.target.value)}
                />
                <span className="lunac-settings-pane__spacer" />
                <span className="lunac-music__count">{filtered.length} 首</span>
              </div>
              <ul className="lunac-music__tracks" role="listbox" aria-label="曲目">
                {filtered.map((track, index) => (
                  <li key={`${index}:${track.path}`}>
                    <button
                      type="button"
                      className="lunac-music__track"
                      data-active={playbackState.path === track.path ? "true" : "false"}
                      onClick={() => playTrack(track)}
                    >
                      <span className="lunac-music__index">{index + 1}</span>
                      <span className="lunac-music__track-text">
                        <span className="lunac-music__track-title">{track.title}</span>
                        <span className="lunac-music__track-sub">
                          {[track.artist, track.album].filter(Boolean).join(" · ")}
                        </span>
                      </span>
                      <span className="lunac-music__duration">{formatDuration(track.durationMs)}</span>
                    </button>
                  </li>
                ))}
              </ul>
            </>
          )}

          {showLyrics && lyrics.length > 0 ? (
            <div className="lunac-music__lyrics" data-testid="music-lyrics">
              {lyrics.map((line, index) => (
                <button
                  key={`${line.timeMs}:${index}`}
                  type="button"
                  className="lunac-music__lyric-line"
                  data-active={index === activeLyric ? "true" : "false"}
                  onClick={() => {
                    updatePlayback({ positionMs: line.timeMs });
                    onSeek?.(line.timeMs);
                  }}
                >
                  {line.text}
                </button>
              ))}
            </div>
          ) : null}
        </div>
      </div>

      <footer className="lunac-music__nowbar">
        <span className="lunac-music__now-cover" aria-hidden="true" />
        <span className="lunac-music__now-text">
          <span className="lunac-music__now-title">{playbackState.title || "未在播放"}</span>
          <span className="lunac-music__now-time">
            {formatDuration(playbackState.positionMs)}
          </span>
        </span>
        <button type="button" className="lunac-music__ctl" aria-label="播放模式" onClick={cycleMode}>
          {MODE_LABEL[playbackState.mode]}
        </button>
        <button type="button" className="lunac-music__ctl" aria-label="上一首" onClick={() => stepTrack(-1)}>
          上一首
        </button>
        <button type="button" className="lunac-music__ctl" aria-label={playbackState.playing ? "暂停" : "播放"} onClick={togglePlaying}>
          {playbackState.playing ? "暂停" : "播放"}
        </button>
        <button type="button" className="lunac-music__ctl" aria-label="停止" onClick={stop}>
          停止
        </button>
        <button type="button" className="lunac-music__ctl" aria-label="下一首" onClick={() => stepTrack(1)}>
          下一首
        </button>
        <button
          type="button"
          className="lunac-music__ctl"
          aria-label="歌词"
          aria-pressed={showLyrics}
          onClick={() => setShowLyrics((value) => !value)}
        >
          歌词
        </button>
        <input
          className="lunac-music__progress"
          aria-label="播放进度"
          type="range"
          min={0}
          max={Math.max(1, lyrics.at(-1)?.timeMs ?? 1000)}
          value={playbackState.positionMs}
          onChange={(event) => {
            const next = Number(event.target.value);
            updatePlayback({ positionMs: next });
            onSeek?.(next);
          }}
        />
        <input
          className="lunac-music__volume"
          aria-label="音量"
          type="range"
          min={0}
          max={1}
          step={0.01}
          value={playbackState.volume}
          onChange={(event) => updatePlayback({ volume: Number(event.target.value) })}
        />
      </footer>
    </section>
  );
}
