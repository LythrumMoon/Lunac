/**
 * 唱片机主舞台：歌单堆叠、黑胶转盘、曲目表与歌词浮层。
 */

import tonearmUrl from "../../../assets/music-tonearm.webp";
import vinylCenterUrl from "../../../assets/music-vinyl-center.webp";
import { formatDuration, vinylTrackLabel } from "./musicModel";
import type { MusicWindowModel } from "./musicViewModel";

export function MusicStage({ m }: { m: MusicWindowModel }) {
  const { activeQueue, filter, setFilter, playbackState, showLyrics, tracklistOpen, setFolderPickerOpen, switching, setMenu, setPlaylistMenu, hoveredPlaylist, setHoveredPlaylist, trackEditMode, selectedEditPaths, setAddToPlaylistsOpen, setDraggedPlaylistId, dragOverPlaylistId, setDragOverPlaylistId, backgroundImage, lyricPanelBodyRef, trackListRef, gradientId, titlePathId, filtered, orderedPlaylists, activePlaylistName, activeCover, nowTrack, activeLyric, armParked, vinylSpinning, selectedTrackPath, stop, seekTo, switchPlaylist, selectTrack, playTrackAndCollapse, enterTrackEditMode, exitTrackEditMode, removeSelectedFromPlaylist, clearPlaylistTracks, handleVinylClick, handleVinylKeyDown, reorderPlaylists, refreshList, lyrics } = m;
  return (
        <div className="lunac-music__stage">
          <div className="lunac-music__playlist-stack" role="group" aria-label="歌单">
            {orderedPlaylists.map((playlist, index) => (
              <button
                key={playlist.id || "all"}
                type="button"
                className="lunac-music__stack-item"
                aria-label={`${playlist.name} ${playlist.paths.length} 首`}
                aria-pressed={activeQueue === playlist.id}
                data-active={activeQueue === playlist.id ? "true" : "false"}
                data-drag-over={dragOverPlaylistId === playlist.id ? "true" : "false"}
                title={playlist.name}
                draggable={playlist.id !== ""}
                onClick={() => switchPlaylist(playlist.id)}
                onContextMenu={(event) => {
                  event.preventDefault();
                  setPlaylistMenu({
                    x: event.clientX,
                    y: event.clientY,
                    playlistId: playlist.id,
                  });
                }}
                onDragStart={() => setDraggedPlaylistId(playlist.id)}
                onDragOver={(event) => {
                  if (playlist.id === "") {
                    return;
                  }
                  event.preventDefault();
                  setDragOverPlaylistId(playlist.id);
                }}
                onDrop={(event) => {
                  event.preventDefault();
                  if (playlist.id !== "") {
                    reorderPlaylists(playlist.id);
                  }
                  setDraggedPlaylistId("");
                  setDragOverPlaylistId("");
                }}
                onDragEnd={() => {
                  setDraggedPlaylistId("");
                  setDragOverPlaylistId("");
                }}
                onMouseEnter={() => setHoveredPlaylist(playlist.id)}
                onMouseLeave={() => setHoveredPlaylist(null)}
                onFocus={() => setHoveredPlaylist(playlist.id)}
                onBlur={() => setHoveredPlaylist(null)}
                style={{
                  backgroundImage: `url("${playlist.cover ?? vinylCenterUrl}")`,
                  zIndex:
                    hoveredPlaylist === playlist.id
                      ? orderedPlaylists.length + 10
                      : orderedPlaylists.length - index,
                }}
              >
                <span className="lunac-music__stack-hole" aria-hidden="true" />
                <span className="lunac-music__stack-label">{playlist.name}</span>
              </button>
            ))}
          </div>

          <div className="lunac-music__point-a">
            <div
              className="lunac-music__vinyl-scene"
              data-switching={switching ? "true" : "false"}
              data-lifted={switching ? "true" : "false"}
            >
              <svg className="lunac-music__vinyl-title" viewBox="0 0 400 400" aria-hidden="true">
                <defs>
                  <linearGradient id={gradientId} x1="0%" y1="100%" x2="100%" y2="0%">
                    <stop offset="0%" stopColor="var(--lunac-music-primary)" />
                    <stop offset="55%" stopColor="var(--lunac-music-ink)" />
                    <stop offset="100%" stopColor="var(--lunac-music-primary)" />
                  </linearGradient>
                  <path id={titlePathId} d="M 53 303 A 180 180 0 0 1 20 200" fill="none" />
                </defs>
                <text fill={`url(#${gradientId})`} className="lunac-music__vinyl-title-text">
                  <textPath href={`#${titlePathId}`} startOffset="50%" textAnchor="middle">
                    {activePlaylistName}
                  </textPath>
                </text>
              </svg>

              <div
                className="lunac-music__vinyl"
                data-testid="music-vinyl"
                data-spinning={vinylSpinning ? "true" : "false"}
                data-no-ripple="true"
                role="button"
                tabIndex={0}
                aria-label="黑胶唱片"
                onClick={handleVinylClick}
                onKeyDown={handleVinylKeyDown}
              >
                <span className="lunac-music__vinyl-grooves" aria-hidden="true" />
                <span className="lunac-music__vinyl-sheen" aria-hidden="true" />
                <span className="lunac-music__vinyl-cover" data-testid="vinyl-cover">
                  <img src={activeCover} alt="" draggable={false} />
                </span>
                <span
                  className="lunac-music__vinyl-spindle lunac-music__spindle"
                  data-testid="vinyl-spindle"
                  data-no-ripple="true"
                  aria-hidden="true"
                />
              </div>

              <img
                className="lunac-music__tonearm"
                data-testid="music-tonearm"
                data-parked={armParked ? "true" : "false"}
                src={tonearmUrl}
                alt=""
                aria-hidden="true"
                draggable={false}
              />
            </div>

          </div>

          {tracklistOpen ? (
            <section className="lunac-music__liner" aria-label="歌单曲目">
              <header className="lunac-music__liner-head">
                <div className="lunac-music__liner-title">
                  <span className="lunac-music__liner-kicker">LINER NOTES</span>
                  <strong>{activePlaylistName}</strong>
                </div>
                <input
                  className="lunac-music__filter"
                  aria-label="筛选曲目"
                  placeholder="搜索歌单曲目"
                  value={filter}
                  onChange={(event) => setFilter(event.target.value)}
                />
                <div className="lunac-music__liner-actions">
                  {trackEditMode ? (
                    <>
                      <button
                        type="button"
                        className="lunac-music__liner-icon"
                        title="添加到歌单"
                        aria-label="添加到歌单"
                        disabled={selectedEditPaths.length === 0}
                        onClick={() => setAddToPlaylistsOpen(true)}
                      >
                        <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                          <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
                          <path d="M12 11v6M9 14h6" />
                        </svg>
                      </button>
                      <button
                        type="button"
                        className="lunac-music__liner-icon"
                        title="从此歌单删除"
                        aria-label="从此歌单删除"
                        disabled={selectedEditPaths.length === 0}
                        onClick={removeSelectedFromPlaylist}
                      >
                        <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                          <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
                          <path d="M9.5 13.5h5" />
                        </svg>
                      </button>
                      <button
                        type="button"
                        className="lunac-music__liner-icon"
                        title="退出编辑态"
                        aria-label="退出编辑态"
                        onClick={exitTrackEditMode}
                      >
                        <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                          <path d="M5 12l5 5L20 7" />
                        </svg>
                      </button>
                      <button
                        type="button"
                        className="lunac-music__liner-icon lunac-music__liner-icon--danger"
                        title="清空歌单并移除绑定目录"
                        aria-label="清空歌单"
                        disabled={filtered.length === 0}
                        onClick={clearPlaylistTracks}
                      >
                        <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                          <path d="M4 7h16" />
                          <path d="M9 7V5a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v2" />
                          <path d="M6 7l1 12a1 1 0 0 0 1 1h8a1 1 0 0 0 1-1l1-12" />
                          <path d="M10 11v6M14 11v6" />
                        </svg>
                      </button>
                    </>
                  ) : (
                    <>
                      <button
                        type="button"
                        className="lunac-music__liner-icon"
                        title="添加歌曲"
                        aria-label="添加歌曲"
                        onClick={() => setFolderPickerOpen(true)}
                      >
                        <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                          <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
                          <path d="M12 11v6M9 14h6" />
                        </svg>
                      </button>
                      <button
                        type="button"
                        className="lunac-music__liner-icon"
                        title="刷新"
                        aria-label="刷新"
                        onClick={refreshList}
                      >
                        <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                          <path d="M20 11a8 8 0 1 0-2.3 5.7" />
                          <path d="M20 4v7h-7" />
                        </svg>
                      </button>
                      <button
                        type="button"
                        className="lunac-music__liner-icon"
                        title="编辑"
                        aria-label="编辑"
                        onClick={enterTrackEditMode}
                      >
                        <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                          <path d="M4 20h4l10-10-4-4L4 16z" />
                          <path d="M14 6l4 4" />
                        </svg>
                      </button>
                    </>
                  )}
                </div>
              </header>

              <div className="lunac-music__liner-meta">
                <span>{filtered.length} 首</span>
                <span>{activeQueue ? "歌单" : "曲库"}</span>
                {trackEditMode ? <span>已选 {selectedEditPaths.length} 首</span> : null}
              </div>

              <ul className="lunac-music__tracks" role="listbox" aria-label="曲目" ref={trackListRef}>
                {filtered.map((track, index) => (
                  <li key={`${index}:${track.path}`}>
                    <button
                      type="button"
                      role="option"
                      aria-selected={
                        trackEditMode
                          ? selectedEditPaths.includes(track.path)
                          : selectedTrackPath === track.path
                      }
                      className="lunac-music__track"
                      data-active={playbackState.path === track.path ? "true" : "false"}
                      data-selected={selectedTrackPath === track.path ? "true" : "false"}
                      onClick={() => selectTrack(track)}
                      onDoubleClick={() => {
                        if (!trackEditMode) {
                          playTrackAndCollapse(track);
                        }
                      }}
                      onContextMenu={(event) => {
                        event.preventDefault();
                        setMenu({ x: event.clientX, y: event.clientY, track });
                      }}
                    >
                      {trackEditMode ? (
                        <span
                          className="lunac-music__track-check"
                          data-checked={selectedEditPaths.includes(track.path) ? "true" : "false"}
                          aria-hidden="true"
                        >
                          <svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                            <path d="M5 12l5 5L20 7" />
                          </svg>
                        </span>
                      ) : null}
                      <span className="lunac-music__eq" aria-hidden="true">
                        <i />
                        <i />
                        <i />
                      </span>
                      <span className="lunac-music__index">{vinylTrackLabel(index)}</span>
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
            </section>
          ) : (
            <section
              className="lunac-music__now-playing"
              data-testid="music-lyrics-panel"
              aria-label="正在播放与歌词"
            >
              <header className="lunac-music__now-playing-head">
                <span
                  className="lunac-music__now-playing-cover"
                  aria-hidden="true"
                  style={{ backgroundImage: `url("${activeCover}")` }}
                />
                <div className="lunac-music__now-playing-meta">
                  <span className="lunac-music__liner-kicker">NOW PLAYING</span>
                  <strong className="lunac-music__lyrics-title">
                    {playbackState.title || "未在播放"}
                  </strong>
                  <span className="lunac-music__lyrics-artist">
                    {nowTrack?.artist ?? "Lunac 唱片机"}
                  </span>
                </div>
              </header>

              {lyrics.length > 0 && playbackState.path ? (
                <div className="lunac-music__lyrics-body" ref={lyricPanelBodyRef}>
                  {lyrics.map((line, index) => (
                    <button
                      key={`${line.timeMs}:${index}`}
                      type="button"
                      className="lunac-music__lyrics-line"
                      data-active={index === activeLyric ? "true" : "false"}
                      data-near={Math.abs(index - activeLyric) === 1 ? "true" : "false"}
                      onClick={() => seekTo(line.timeMs)}
                    >
                      {line.text}
                    </button>
                  ))}
                </div>
              ) : (
                <div className="lunac-music__lyrics-empty">
                  <span className="lunac-music__lyrics-empty-title">暂无歌词</span>
                  <span className="lunac-music__lyrics-empty-hint">
                    {playbackState.title
                      ? `正在播放 · ${playbackState.title}`
                      : `当前歌单 · ${activePlaylistName}`}
                  </span>
                  <span className="lunac-music__lyrics-empty-tip">
                    双击曲目开始播放，歌词会同步显示在这里
                  </span>
                </div>
              )}
            </section>
          )}

          {showLyrics && tracklistOpen && lyrics.length > 0 ? (
            <div className="lunac-music__lyrics" data-testid="music-lyrics">
              {lyrics.map((line, index) => (
                <button
                  key={`${line.timeMs}:${index}`}
                  type="button"
                  className="lunac-music__lyric-line"
                  data-active={index === activeLyric ? "true" : "false"}
                  onClick={() => {
                    seekTo(line.timeMs);
                  }}
                >
                  {line.text}
                </button>
              ))}
            </div>
          ) : null}
        </div>
  );
}
