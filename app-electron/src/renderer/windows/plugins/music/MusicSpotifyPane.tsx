/**
 * Spotify 页签：授权卡片、设备、歌单与搜索结果。
 */

import type { MusicWindowModel } from "./musicViewModel";

export function MusicSpotifyPane({ m }: { m: MusicWindowModel }) {
  const { spotifyState, clientId, setClientId, port, setPort, spotifyQuery, setSpotifyQuery, playTrack, connect, disconnect, saveSpotifyConfig, spotifyResults, onSpotifyPlay } = m;
  return (
        <div className="lunac-music__body">
          <div className="lunac-music__main">
            <div className="lunac-music__spotify">
              <section className="lunac-music__sp-card" aria-label="Spotify 连接">
                <div className="lunac-music__sp-head">
                  <h3 className="lunac-music__sp-title">Spotify</h3>
                  <span className="lunac-music__sp-status" data-testid="spotify-status">
                    <span
                      className="lunac-music__sp-dot"
                      aria-hidden="true"
                      data-connected={spotifyState.connected ? "true" : "false"}
                      data-pending={spotifyState.pending ? "true" : "false"}
                    />
                    {spotifyState.connected
                      ? `已连接${spotifyState.device ? ` · ${spotifyState.device}` : ""}`
                      : spotifyState.pending
                        ? "等待浏览器授权…"
                        : "未连接"}
                  </span>
                  {spotifyState.connected ? (
                    <button type="button" className="lunac-music__sp-btn" onClick={disconnect}>
                      断开
                    </button>
                  ) : (
                    <button type="button" className="lunac-music__sp-btn" onClick={connect}>
                      授权 Spotify
                    </button>
                  )}
                </div>
                <div className="lunac-music__sp-config">
                  <label className="lunac-music__sp-field">
                    <span>Client ID</span>
                    <input
                      aria-label="Spotify Client ID"
                      value={clientId}
                      onChange={(event) => setClientId(event.target.value)}
                    />
                  </label>
                  <label className="lunac-music__sp-field">
                    <span>回调端口</span>
                    <input
                      aria-label="Spotify 回调端口"
                      value={port}
                      onChange={(event) => setPort(event.target.value)}
                    />
                  </label>
                  <button type="button" className="lunac-music__sp-btn" onClick={saveSpotifyConfig}>
                    保存
                  </button>
                </div>
              </section>

              <input
                className="lunac-music__filter lunac-music__sp-search"
                aria-label="搜索 Spotify"
                placeholder="搜索 Spotify"
                value={spotifyQuery}
                onChange={(event) => setSpotifyQuery(event.target.value)}
              />

              <section className="lunac-music__sp-card" aria-label="Spotify 歌单">
                <div className="lunac-music__sp-head">
                  <h3 className="lunac-music__sp-title">歌单</h3>
                  <span className="lunac-music__sp-status">
                    {(spotifyState.playlists ?? []).length} 个
                  </span>
                </div>
                <ul className="lunac-music__sp-list">
                  {(spotifyState.playlists ?? []).map((playlist) => (
                    <li key={playlist.id}>
                      <div className="lunac-music__sp-row">
                        <span className="lunac-music__sp-row-text">
                          <span className="lunac-music__sp-row-title">{playlist.name}</span>
                        </span>
                        <button
                          type="button"
                          className="lunac-music__sp-btn"
                          onClick={() => onSpotifyPlay?.(playlist.id)}
                        >
                          播放
                        </button>
                      </div>
                    </li>
                  ))}
                </ul>
              </section>

              <section className="lunac-music__sp-card" aria-label="Spotify 设备">
                <div className="lunac-music__sp-head">
                  <h3 className="lunac-music__sp-title">设备</h3>
                  <span className="lunac-music__sp-status">
                    {(spotifyState.devices ?? []).length} 台
                  </span>
                </div>
                <ul className="lunac-music__sp-list">
                  {(spotifyState.devices ?? []).map((device) => (
                    <li key={device.id}>
                      <div className="lunac-music__sp-row">
                        <span className="lunac-music__sp-row-text">
                          <span className="lunac-music__sp-row-title">{device.name}</span>
                        </span>
                        <span className="lunac-music__sp-row-sub">
                          {device.active ? "当前" : "可用"}
                        </span>
                      </div>
                    </li>
                  ))}
                </ul>
              </section>

              {spotifyQuery.trim() ? (
                <section className="lunac-music__sp-card" aria-label="Spotify 搜索结果">
                  <div className="lunac-music__sp-head">
                    <h3 className="lunac-music__sp-title">搜索结果</h3>
                    <span className="lunac-music__sp-status">在线曲目</span>
                  </div>
                  <ul className="lunac-music__sp-list">
                    {spotifyResults
                      .filter((track) =>
                        track.title.toLowerCase().includes(spotifyQuery.trim().toLowerCase()),
                      )
                      .map((track) => (
                        <li key={track.path}>
                          <div className="lunac-music__sp-row">
                            <span className="lunac-music__sp-row-text">
                              <span className="lunac-music__sp-row-title">{track.title}</span>
                            </span>
                            <button
                              type="button"
                              className="lunac-music__sp-btn"
                              onClick={() => playTrack(track)}
                            >
                              播放
                            </button>
                          </div>
                        </li>
                      ))}
                  </ul>
                </section>
              ) : null}
            </div>
          </div>
        </div>
  );
}
