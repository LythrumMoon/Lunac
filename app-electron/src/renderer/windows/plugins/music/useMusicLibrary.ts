/**
 * Music window MusicLibrary slice (extracted from MusicWindow).
 */

import { useEffect, useMemo, type KeyboardEvent as ReactKeyboardEvent, type MouseEvent as ReactMouseEvent, type PointerEvent as ReactPointerEvent } from "react";
import { daemonPostJson } from "../../../api/daemonBridge";
import { type FilePickerEntry } from "../../chat/FilePickerModal";
import { type AddFolderMode } from "../AddFolderModeModal";
import { type PlaylistEditorValue } from "../PlaylistEditorModal";
import { buildShuffleOrder, buildUpcomingQueue, nextQueueName, ALL_TRACKS_COVER_KEY, mapDaemonTracks, daemonTracksFromScan, loadCoverDataUrl, vinylZoneAtPoint, RIPPLE_LIFETIME_MS, suppressesRipple, type MusicTrack, type MusicQueue } from "./musicModel";
import type { useMusicState } from "./useMusicState";
import type { useMusicPlayback } from "./useMusicPlayback";
import type { MusicWindowProps } from "./musicModel";

export function useMusicLibrary(props: MusicWindowProps, scope: ReturnType<typeof useMusicState>, transport: ReturnType<typeof useMusicPlayback>) {
  const {
    tracks,
    queues = [],
    onPlaybackChange,
    onSpotifyConnect,
    onSpotifyDisconnect,
    onSpotifyConfig,
    onRefresh,
    onAddFolder,
    onMinimize,
    onClose,
  } = props;
  const { setDaemonTracks, queueList, setQueueList, activeQueue, setActiveQueue, setFilter, playbackState, spotifyState, setSpotifyState, clientId, port, setTracklistOpen, setFolderPickerOpen, setCoverPickerOpen, setSelectedPath, covers, setCovers, setSwitching, setRipples, setMenu, addToPlaylistMenu, setAddToPlaylistMenu, setPlaylistMenu, queueOpen, setQueueOpen, miniPlayer, setMiniPlayer, playNext, setPlayNext, shuffleOrder, setShuffleOrder, setHiddenPaths, trackEditMode, setTrackEditMode, selectedEditPaths, setSelectedEditPaths, pendingAddFolder, setPendingAddFolder, setAddFolderModeOpen, setAddToPlaylistsOpen, setEditingPlaylist, editingAllLibrary, setEditingAllLibrary, setEditorFolderPickerOpen, draggedPlaylistId, rippleId, rippleTimers, switchTimer, loadDaemonLibrary, library, filtered, selectedTrackPath } = scope;
  const { playTrack } = transport;
  /** Persist playlists through the daemon; offline they stay in memory only. */
  const persistQueues = (next: MusicQueue[]) => {
    void daemonPostJson("/api/music/queues", { queues: next }).catch(() => undefined);
  };

  const switchPlaylist = (id: string) => {
    setActiveQueue(id);
    setTracklistOpen(true);
    setSwitching(true);
    if (!onPlaybackChange) {
      void daemonPostJson("/api/music/playback", { queueId: id }).catch(() => undefined);
    }
    if (switchTimer.current !== null) {
      window.clearTimeout(switchTimer.current);
    }
    switchTimer.current = window.setTimeout(() => {
      setSwitching(false);
      switchTimer.current = null;
    }, 280);
  };

  const selectTrack = (track: MusicTrack) => {
    if (trackEditMode) {
      setSelectedEditPaths((current) =>
        current.includes(track.path)
          ? current.filter((path) => path !== track.path)
          : [...current, track.path],
      );
      return;
    }
    if (selectedTrackPath === track.path) {
      playTrack(track);
      return;
    }
    setSelectedPath(track.path);
  };

  const playTrackAndCollapse = (track: MusicTrack) => {
    playTrack(track);
    setTracklistOpen(false);
  };

  /** Merges freshly scanned files into the library without dropping covers. */
  const mergeScannedTracks = (scanned: MusicTrack[]) => {
    if (scanned.length === 0) {
      return;
    }
    setDaemonTracks((current) => {
      const byPath = new Map(current.map((track) => [track.path, track]));
      for (const track of scanned) {
        byPath.set(track.path, { ...byPath.get(track.path), ...track });
      }
      return Array.from(byPath.values());
    });
  };

  /** `POST /api/music/scan` for one folder; empty when the daemon is offline. */
  const scanFolderTracks = async (folder: string): Promise<MusicTrack[]> => {
    try {
      const res = await daemonPostJson("/api/music/scan", { path: folder });
      const scanned = daemonTracksFromScan(res);
      mergeScannedTracks(scanned);
      return scanned;
    } catch {
      return [];
    }
  };

  /** The folder name, used as the default name of a folder-backed playlist. */
  const folderBasename = (folder: string): string =>
    folder.split(/[\\/]/).filter(Boolean).pop() ?? "";

  /**
   * The 添加歌曲 flow: pick a folder, then decide whether it tops up the
   * library, becomes a new playlist, or replaces everything.
   */
  const applyAddFolderMode = (mode: AddFolderMode) => {
    const folder = pendingAddFolder;
    setAddFolderModeOpen(false);
    setPendingAddFolder("");
    if (!folder) {
      return;
    }
    void (async () => {
      if (mode === "append") {
        try {
          const res = await daemonPostJson<{ library?: { tracks?: unknown } }>(
            "/api/music/library",
            { appendRoots: [folder] },
          );
          const fromLibrary = mapDaemonTracks(res?.library?.tracks);
          if (fromLibrary.length > 0) {
            mergeScannedTracks(fromLibrary);
            return;
          }
        } catch {
          // daemon offline or mocked: fall through to the scan / prop hook
        }
        const scanned = await scanFolderTracks(folder);
        if (scanned.length === 0) {
          onAddFolder?.(folder);
        }
        return;
      }

      if (mode === "new_playlist") {
        const scanned = await scanFolderTracks(folder);
        const id = `queue-${Date.now()}`;
        const created: MusicQueue = {
          id,
          name: folderBasename(folder) || nextQueueName(queueList),
          folder,
          paths: scanned.map((track) => track.path),
        };
        const next = [...queueList, created];
        setQueueList(next);
        persistQueues(next);
        setActiveQueue(id);
        setTracklistOpen(true);
        setEditingAllLibrary(false);
        setEditingPlaylist({
          id: created.id,
          name: created.name,
          cover: created.cover,
          folder: created.folder,
          paths: [...created.paths],
        });
        return;
      }

      try {
        const res = await daemonPostJson<{ library?: { tracks?: unknown } }>(
          "/api/music/library",
          { roots: [folder] },
        );
        const replaced = mapDaemonTracks(res?.library?.tracks);
        if (replaced.length > 0) {
          setDaemonTracks(replaced);
        }
      } catch {
        // keep the current library when the daemon cannot answer
      }
      setHiddenPaths([]);
      setActiveQueue("");
    })();
  };

  /** 刷新: rescan the whole library and the active folder-backed playlist. */
  const refreshLibrary = () => {
    setFilter("");
    onRefresh?.();
    void (async () => {
      if (tracks === undefined) {
        try {
          await daemonPostJson("/api/music/scan", {});
        } catch {
          // fall through to the persisted state
        }
        await loadDaemonLibrary();
      }
      const current = queueList.find((queue) => queue.id === activeQueue);
      if (!current?.folder) {
        return;
      }
      const scanned = await scanFolderTracks(current.folder);
      if (scanned.length === 0) {
        return;
      }
      const next = queueList.map((queue) =>
        queue.id === current.id
          ? {
              ...queue,
              paths: Array.from(
                new Set([...queue.paths, ...scanned.map((track) => track.path)]),
              ),
            }
          : queue,
      );
      setQueueList(next);
      persistQueues(next);
    })();
  };

  const enterTrackEditMode = () => {
    setTrackEditMode(true);
    setSelectedEditPaths([]);
  };

  const exitTrackEditMode = () => {
    setTrackEditMode(false);
    setSelectedEditPaths([]);
  };

  /** Edit mode: add/remove the checked tracks across any number of playlists. */
  const confirmAddToPlaylists = (selectedPlaylistIds: string[]) => {
    const chosen = new Set(selectedPlaylistIds);
    const next = queueList.map((queue) =>
      chosen.has(queue.id)
        ? { ...queue, paths: Array.from(new Set([...queue.paths, ...selectedEditPaths])) }
        : { ...queue, paths: queue.paths.filter((path) => !selectedEditPaths.includes(path)) },
    );
    setQueueList(next);
    persistQueues(next);
    setAddToPlaylistsOpen(false);
    setSelectedEditPaths([]);
  };

  /** 从此歌单删除 never touches the disk: the playlist or the hidden list only. */
  const removeSelectedFromPlaylist = () => {
    if (selectedEditPaths.length === 0) {
      return;
    }
    if (activeQueue) {
      const next = queueList.map((queue) =>
        queue.id === activeQueue
          ? { ...queue, paths: queue.paths.filter((path) => !selectedEditPaths.includes(path)) }
          : queue,
      );
      setQueueList(next);
      persistQueues(next);
    } else {
      setHiddenPaths((current) => Array.from(new Set([...current, ...selectedEditPaths])));
    }
    setSelectedEditPaths([]);
  };

  /**
   * 清空歌单: drops the contents, not the files. A folder-backed playlist also
   * loses its `folder`, otherwise the next 刷新 would scan it straight back in.
   */
  const clearPlaylistTracks = () => {
    if (activeQueue) {
      const next = queueList.map((queue) =>
        queue.id === activeQueue ? { ...queue, paths: [], folder: "" } : queue,
      );
      setQueueList(next);
      persistQueues(next);
      setSelectedEditPaths([]);
      return;
    }
    // 全部曲目: empty the library (roots + tracks) so 刷新 cannot re-import it.
    setDaemonTracks([]);
    // `tracks` props (if any) win over the daemon list, so hide them as well.
    setHiddenPaths(library.map((track) => track.path));
    setSelectedEditPaths([]);
    void (async () => {
      try {
        await daemonPostJson("/api/music/library", { roots: [], tracks: [] });
      } catch {
        // the daemon may be offline; the in-memory library is already empty
      }
      try {
        await daemonPostJson("/api/music/queues", { queues: queueList });
      } catch {
        // nothing to persist when the daemon cannot answer
      }
    })();
  };

  /** Track context menu → 添加到歌单: add or remove one path in one playlist. */
  const toggleTrackInPlaylist = (playlistId: string, trackPath: string) => {
    const next = queueList.map((queue) =>
      queue.id === playlistId
        ? {
            ...queue,
            paths: queue.paths.includes(trackPath)
              ? queue.paths.filter((path) => path !== trackPath)
              : [...queue.paths, trackPath],
          }
        : queue,
    );
    setQueueList(next);
    persistQueues(next);
  };

  /** Track context menu → 添加到歌单 → 新建歌单, then hand over to the editor. */
  const createPlaylistWithTrack = (trackPath: string) => {
    const id = `queue-${Date.now()}`;
    const created: MusicQueue = {
      id,
      name: nextQueueName(queueList),
      paths: [trackPath],
    };
    const next = [...queueList, created];
    setQueueList(next);
    persistQueues(next);
    setMenu(null);
    setAddToPlaylistMenu(null);
    setEditingAllLibrary(false);
    setEditingPlaylist({
      id: created.id,
      name: created.name,
      cover: undefined,
      folder: undefined,
      paths: [...created.paths],
    });
  };

  /** The 全部曲目 root folder, used as both the displayed and picked path. */
  const libraryRootPath = useMemo(() => {
    const first = library.find(
      (track) => !track.online && track.path && !/^[a-z]+:\/\//i.test(track.path),
    )?.path;
    if (!first) {
      return "";
    }
    const normalized = first.replace(/\\/g, "/");
    const cut = normalized.lastIndexOf("/");
    // `D:/a.flac` → `D:/`, never the bare drive `D:`.
    return cut > 0 ? normalized.slice(0, cut === 2 ? 3 : cut) : "";
  }, [library]);

  /** 添加到歌单 submenu rows, narrowed by its own search box. */
  const filteredQueues = useMemo(() => {
    const needle = addToPlaylistMenu?.query.trim().toLowerCase() ?? "";
    return queueList.filter((queue) =>
      needle ? queue.name.toLowerCase().includes(needle) : true,
    );
  }, [addToPlaylistMenu?.query, queueList]);

  const handleVinylClick = (event: ReactMouseEvent<HTMLDivElement>) => {
    const zone = vinylZoneAtPoint(event.clientX, event.clientY, event.currentTarget.getBoundingClientRect());
    if (zone === "spindle") {
      return;
    }
    if (zone === "cover") {
      const target = queueList.find((queue) => queue.id === activeQueue);
      setEditingAllLibrary(false);
      setEditingPlaylist(
        target
          ? {
              id: target.id,
              name: target.name,
              cover: covers[target.id] ?? target.cover,
              folder: target.folder,
              paths: [...target.paths],
            }
          : {
              id: `queue-${Date.now()}`,
              name: nextQueueName(queueList),
              cover: undefined,
              folder: "",
              paths: [],
            },
      );
      return;
    }
    setTracklistOpen((open) => !open);
  };

  const handleVinylKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.key !== "Enter" && event.key !== " ") {
      return;
    }
    event.preventDefault();
    setTracklistOpen((open) => !open);
  };

  const spawnRipple = (event: ReactPointerEvent<HTMLElement>) => {
    if (suppressesRipple(event.target)) {
      return;
    }
    const rect = event.currentTarget.getBoundingClientRect();
    const id = rippleId.current;
    rippleId.current += 1;
    const x = Number.isFinite(event.clientX) ? event.clientX - rect.left : rect.width / 2;
    const y = Number.isFinite(event.clientY) ? event.clientY - rect.top : rect.height / 2;
    setRipples((current) => [...current, { id, x, y }]);
    const timer = window.setTimeout(() => {
      setRipples((current) => current.filter((ripple) => ripple.id !== id));
      rippleTimers.current.delete(id);
    }, RIPPLE_LIFETIME_MS);
    rippleTimers.current.set(id, timer);
  };

  const pickMusicFolder = (entry: FilePickerEntry | undefined) => {
    if (!entry) {
      return;
    }
    setFolderPickerOpen(false);
    // The picked folder is ambiguous: ask before touching the library.
    setPendingAddFolder(entry.path);
    setAddFolderModeOpen(true);
  };

  /** The picker starts on the folder the library already comes from. */
  const musicFolderPath = useMemo(() => {
    const first = library.find((track) => !track.online && track.path)?.path ?? "";
    const normalized = first.replace(/\\/g, "/");
    const cut = normalized.lastIndexOf("/");
    return cut > 0 ? normalized.slice(0, cut) : "";
  }, [library]);

  const pickCoverImage = (entry: FilePickerEntry | undefined) => {
    if (!entry) {
      return;
    }
    setCoverPickerOpen(false);
    void loadCoverDataUrl(entry.path)
      .then((dataUrl) => {
        if (dataUrl) {
          setEditingPlaylist((current) => (current ? { ...current, cover: dataUrl } : current));
        }
      })
      .catch(() => undefined);
  };

  /** Editor 选择目录: scan the folder and pull its songs into the draft. */
  const pickEditorFolder = (entry: FilePickerEntry | undefined) => {
    setEditorFolderPickerOpen(false);
    if (!entry) {
      return;
    }
    const folder = entry.path;
    if (editingAllLibrary) {
      // 全部曲目: the field is the library root itself, and 保存 applies it.
      setEditingPlaylist((current) => (current ? { ...current, folder } : current));
      return;
    }
    void (async () => {
      const scanned = await scanFolderTracks(folder);
      setEditingPlaylist((current) =>
        current
          ? {
              ...current,
              folder,
              paths: Array.from(
                new Set([...current.paths, ...scanned.map((track) => track.path)]),
              ),
            }
          : current,
      );
    })();
  };

  const savePlaylistDraft = (next: PlaylistEditorValue) => {
    if (editingAllLibrary) {
      // The 全部曲目 editor only owns the library root and the shared cover.
      setEditingPlaylist(null);
      setEditingAllLibrary(false);
      if (next.cover) {
        const coverValue = next.cover;
        setCovers((current) => ({ ...current, [ALL_TRACKS_COVER_KEY]: coverValue }));
      }
      const root = (next.folder ?? "").trim();
      if (!root || root === libraryRootPath) {
        return;
      }
      void (async () => {
        try {
          await daemonPostJson("/api/music/library", { roots: [root] });
        } catch {
          // keep the current library when the daemon cannot answer
        }
        if (tracks === undefined) {
          await loadDaemonLibrary();
        }
      })();
      return;
    }
    const saved: MusicQueue = {
      id: next.id,
      name: next.name || nextQueueName(queueList),
      paths: [...next.paths],
      ...(next.cover ? { cover: next.cover } : {}),
      ...(next.folder ? { folder: next.folder } : {}),
    };
    const exists = queueList.some((queue) => queue.id === saved.id);
    const nextQueues = exists
      ? queueList.map((queue) => (queue.id === saved.id ? saved : queue))
      : [...queueList, saved];
    setQueueList(nextQueues);
    if (saved.cover) {
      const coverValue = saved.cover;
      setCovers((current) => ({ ...current, [saved.id]: coverValue }));
    }
    setActiveQueue(saved.id);
    persistQueues(nextQueues);
    setEditingPlaylist(null);
  };

  const openPlaylistEditor = (playlistId: string) => {
    if (playlistId === "") {
      // 全部曲目 is not a real playlist: edit the library root instead.
      setEditingAllLibrary(true);
      setEditingPlaylist({
        id: "",
        name: "全部曲目",
        cover: covers[ALL_TRACKS_COVER_KEY],
        folder: libraryRootPath,
        paths: library.map((track) => track.path),
      });
      setPlaylistMenu(null);
      return;
    }
    const queue = queueList.find((item) => item.id === playlistId);
    if (!queue) {
      return;
    }
    setEditingAllLibrary(false);
    setEditingPlaylist({
      id: queue.id,
      name: queue.name,
      cover: covers[queue.id] ?? queue.cover,
      folder: queue.folder,
      paths: [...queue.paths],
    });
    setPlaylistMenu(null);
  };

  const deletePlaylist = (playlistId: string) => {
    const next = queueList.filter((queue) => queue.id !== playlistId);
    setQueueList(next);
    if (activeQueue === playlistId) {
      setActiveQueue("");
    }
    setCovers((current) => {
      if (!(playlistId in current)) {
        return current;
      }
      const copy = { ...current };
      delete copy[playlistId];
      return copy;
    });
    persistQueues(next);
    setPlaylistMenu(null);
  };

  /** Drag-and-drop reorder: move the dragged playlist onto the drop target. */
  const reorderPlaylists = (targetId: string) => {
    const from = queueList.findIndex((queue) => queue.id === draggedPlaylistId);
    const to = queueList.findIndex((queue) => queue.id === targetId);
    if (from < 0 || to < 0 || from === to) {
      return;
    }
    const next = [...queueList];
    const [moved] = next.splice(from, 1);
    next.splice(to, 0, moved);
    setQueueList(next);
    persistQueues(next);
  };

  const addToQueue = (track: MusicTrack) => {
    if (activeQueue) {
      setQueueList((current) =>
        current.map((queue) =>
          queue.id === activeQueue && !queue.paths.includes(track.path)
            ? { ...queue, paths: [...queue.paths, track.path] }
            : queue,
        ),
      );
      return;
    }
    const id = `queue-${Date.now()}`;
    setQueueList((current) => [
      ...current,
      { id, name: nextQueueName(current), paths: [track.path] },
    ]);
    setActiveQueue(id);
  };

  const queuePlayNext = (track: MusicTrack) => {
    setPlayNext((current) => [...current, track]);
  };

  const removeFromQueue = (track: MusicTrack) => {
    setPlayNext((current) => current.filter((item) => item.path !== track.path));
    if (activeQueue) {
      setQueueList((current) =>
        current.map((queue) =>
          queue.id === activeQueue
            ? { ...queue, paths: queue.paths.filter((path) => path !== track.path) }
            : queue,
        ),
      );
      return;
    }
    setHiddenPaths((current) =>
      current.includes(track.path) ? current : [...current, track.path],
    );
  };

  /** 只把某一首从「手动插播」里摘掉，不碰歌单（与独立队列窗口的 removeManual 同义）。 */
  const removeManualNext = (track: MusicTrack) => {
    setPlayNext((current) => current.filter((item) => item.path !== track.path));
  };

  /** 「清空」只清空手动插播队列（`playNext`），歌单本身保持不动。 */
  const clearQueue = () => {
    setPlayNext([]);
  };
  const refreshList = () => {
    refreshLibrary();
  };

  /**
   * 小窗底部的「收藏」快捷入口：不开新的播放器状态，只把当前曲目交给既有的
   * 「添加到歌单」弹窗（与列表编辑模式同一份 `selectedEditPaths` + 同一个出口）。
   */
  const openAddToPlaylists = () => {
    const path = playbackState.path || selectedTrackPath;
    if (!path) {
      return;
    }
    setSelectedEditPaths([path]);
    setAddToPlaylistsOpen(true);
  };

  const toggleMiniPlayer = () => {    const next = !miniPlayer;
    setMiniPlayer(next);
    setQueueOpen(false);
    void window.lunac?.resizeMusicWindow?.(next)?.catch(() => undefined);
    if (!next) {
      void window.lunac?.closeWindow?.("music-queue")?.catch(() => undefined);
    }
  };

  /** Mini-player chrome: the standard title bar is gone, so it owns its buttons. */
  const minimizeMusicWindow = () => {
    if (onMinimize) {
      onMinimize();
      return;
    }
    void window.lunac?.minimizeWindow?.("music")?.catch(() => undefined);
  };

  const closeMusicWindow = () => {
    if (onClose) {
      onClose();
      return;
    }
    void window.lunac?.closeWindow?.("music")?.catch(() => undefined);
  };

  const openQueue = () => {
    if (!miniPlayer) {
      setQueueOpen((open) => !open);
      return;
    }
    const bridge = window.lunac;
    if (bridge?.toggleWindow) {
      void bridge.toggleWindow("music-queue")?.catch(() => undefined);
      return;
    }
    void bridge?.openWindow?.("music-queue")?.catch(() => undefined);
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

  /**
   * 预生成随机顺序的维护点：进入随机模式、歌单曲目集合变化、队列弹窗打开时
   * 重建，保证 `shuffleOrder` 始终覆盖当前歌单，不留下陈旧的 path。
   */
  const playlistPathsKey = useMemo(() => filtered.map((track) => track.path).join("\u0000"), [
    filtered,
  ]);
  useEffect(() => {
    if (playbackState.mode !== "shuffle") {
      return;
    }
    setShuffleOrder((current) => {
      const set = new Set(filtered.map((track) => track.path));
      const covered =
        current.length === set.size && current.every((path) => set.has(path));
      return covered ? current : buildShuffleOrder(filtered, playbackState.path);
    });
    // 只在模式 / 歌单集合 / 当前曲目 / 弹窗开合变化时重建，避免播放中反复洗牌。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [playbackState.mode, playlistPathsKey, playbackState.path, queueOpen]);

  const upcomingQueue = useMemo(
    () =>
      buildUpcomingQueue({
        tracks: filtered,
        currentPath: playbackState.path || null,
        mode: playbackState.mode,
        playNext: playNext.map((track) => track.path),
        shuffleOrder,
      }),
    [filtered, playbackState.mode, playbackState.path, playNext, shuffleOrder],
  );

  return { persistQueues, switchPlaylist, selectTrack, playTrackAndCollapse, mergeScannedTracks, scanFolderTracks, folderBasename, applyAddFolderMode, refreshLibrary, enterTrackEditMode, exitTrackEditMode, confirmAddToPlaylists, removeSelectedFromPlaylist, clearPlaylistTracks, toggleTrackInPlaylist, createPlaylistWithTrack, libraryRootPath, filteredQueues, handleVinylClick, handleVinylKeyDown, spawnRipple, pickMusicFolder, musicFolderPath, pickCoverImage, pickEditorFolder, savePlaylistDraft, openPlaylistEditor, deletePlaylist, reorderPlaylists, addToQueue, queuePlayNext, removeFromQueue, removeManualNext, clearQueue, refreshList, openAddToPlaylists, toggleMiniPlayer, minimizeMusicWindow, closeMusicWindow, openQueue, connect, disconnect, saveSpotifyConfig, playlistPathsKey, upcomingQueue };
}
