/**
 * 曲目 / 歌单的右键菜单与添加到歌单子菜单。
 */

import type { MusicWindowModel } from "./musicViewModel";

export function MusicContextMenus({ m }: { m: MusicWindowModel }) {
  const { menu, setMenu, addToPlaylistMenu, setAddToPlaylistMenu, playlistMenu, menuRef, addToPlaylistMenuRef, playlistMenuRef, playTrack, toggleTrackInPlaylist, createPlaylistWithTrack, filteredQueues, openPlaylistEditor, deletePlaylist, addToQueue, queuePlayNext, removeFromQueue } = m;
  return (
    <>
      {menu ? (
        <div
          ref={menuRef}
          className="lunac-music__context-menu"
          role="menu"
          aria-label="曲目操作"
          style={{ left: menu.x, top: menu.y }}
        >
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              playTrack(menu.track);
              setMenu(null);
            }}
          >
            播放
          </button>
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              queuePlayNext(menu.track);
              setMenu(null);
            }}
          >
            下一首播放
          </button>
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              addToQueue(menu.track);
              setMenu(null);
            }}
          >
            加入队列
          </button>
          <button
            type="button"
            role="menuitem"
            aria-haspopup="menu"
            aria-expanded={addToPlaylistMenu ? "true" : "false"}
            onClick={(event) => {
              if (addToPlaylistMenu) {
                setAddToPlaylistMenu(null);
                return;
              }
              const rect = event.currentTarget.getBoundingClientRect();
              setAddToPlaylistMenu({
                x: rect.right + 6,
                y: rect.top - 6,
                query: "",
              });
            }}
            onMouseEnter={(event) => {
              if (addToPlaylistMenu) {
                return;
              }
              const rect = event.currentTarget.getBoundingClientRect();
              setAddToPlaylistMenu({ x: rect.right + 6, y: rect.top - 6, query: "" });
            }}
          >
            添加到歌单
            <span className="lunac-music__context-chevron" aria-hidden="true">
              {"\u25B8"}
            </span>
          </button>
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              removeFromQueue(menu.track);
              setMenu(null);
            }}
          >
            移除
          </button>
        </div>
      ) : null}

      {menu && addToPlaylistMenu ? (
        <div
          ref={addToPlaylistMenuRef}
          className="lunac-music__context-submenu"
          role="menu"
          aria-label="选择目标歌单"
          style={{ left: addToPlaylistMenu.x, top: addToPlaylistMenu.y }}
        >
          <input
            className="lunac-music__context-search"
            type="search"
            placeholder="搜索歌单"
            aria-label="搜索歌单"
            value={addToPlaylistMenu.query}
            spellCheck={false}
            onChange={(event) =>
              setAddToPlaylistMenu((current) =>
                current ? { ...current, query: event.target.value } : current,
              )
            }
          />
          <button
            type="button"
            role="menuitem"
            className="lunac-music__context-create"
            onClick={() => createPlaylistWithTrack(menu.track.path)}
          >
            + 新建歌单
          </button>
          {filteredQueues.length === 0 ? (
            <p className="lunac-music__context-empty">还没有歌单，可先新建一个。</p>
          ) : (
            filteredQueues.map((queue) => {
              const checked = queue.paths.includes(menu.track.path);
              return (
                <button
                  key={queue.id}
                  type="button"
                  role="menuitem"
                  className="lunac-music__context-playlist"
                  aria-checked={checked}
                  data-checked={checked ? "true" : "false"}
                  onClick={() => toggleTrackInPlaylist(queue.id, menu.track.path)}
                >
                  <span className="lunac-music__context-name">{queue.name}</span>
                  {checked ? (
                    <span className="lunac-music__context-check" aria-hidden="true">
                      <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                        <path d="M5 12l5 5L20 7" />
                      </svg>
                    </span>
                  ) : null}
                </button>
              );
            })
          )}
        </div>
      ) : null}

      {playlistMenu ? (
        <div
          ref={playlistMenuRef}
          className="lunac-music__context-menu"
          role="menu"
          aria-label="歌单操作"
          style={{ left: playlistMenu.x, top: playlistMenu.y }}
        >
          <button
            type="button"
            role="menuitem"
            onClick={() => openPlaylistEditor(playlistMenu.playlistId)}
          >
            编辑歌单
          </button>
          {playlistMenu.playlistId === "" ? null : (
            <button
              type="button"
              role="menuitem"
              onClick={() => deletePlaylist(playlistMenu.playlistId)}
            >
              删除歌单
            </button>
          )}
        </div>
      ) : null}
    </>
  );
}
