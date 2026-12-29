/**
 * Music window MusicState slice (extracted from MusicWindow).
 */

import { useEffect, useId, useMemo, useRef, useState } from "react";
import { daemonGetJson, daemonPostJson } from "../../../api/daemonBridge";
import vinylCenterUrl from "../../../assets/music-vinyl-center.webp";
import { useTuningApi } from "../../../api/tuningClient";
import { useWindowActive } from "../../../hooks/useWindowActive";
import { themeStore } from "../../../stores/themeStore";
import { readLoudnessMode, type LoudnessMode } from "../localLoudness";
import { type PlaylistEditorValue } from "../PlaylistEditorModal";
import { lyricIndexAt, encodeMusicState, loadPersisted, MUSIC_STATE_KEY, DEFAULT_PLAYBACK, MODE_ORDER, ALL_TRACKS_COVER_KEY, trackTitleFromPath, normalizeQueues, daemonTracksFromState, daemonTracksFromScan, SEEK_SETTLE_MS, POSITION_PERSIST_MS, type MusicSource, type MusicTrack, type MusicQueue, type SpotifySession, type PlaybackState, type PersistedMusicState, type MusicDaemonState, type DaemonPlaybackReply, type MusicRipple, type MusicPlaylist, type ContextMenuState, type PlaylistMenuState, type AddToPlaylistMenuState } from "./musicModel";
import type { MusicWindowProps } from "./musicModel";

export function useMusicState(props: MusicWindowProps) {
  const {
    tracks,
    onlineTracks = [],
    queues = [],
    spotify = { connected: false, playlists: [], devices: [] },
    playback,
    lyrics = [],
    initialState,
    storageKey = MUSIC_STATE_KEY,
    onPlaybackChange,
  } = props;
  const windowActive = useWindowActive();
  const stored = useMemo(() => {
    if (initialState) {
      return initialState;
    }
    return loadPersisted(storageKey);
  }, [initialState, storageKey]);

  const [source, setSource] = useState<MusicSource>("local");
  const tuningApi = useTuningApi(source === "tuning");
  const [daemonTracks, setDaemonTracks] = useState<MusicTrack[]>([]);
  const [queueList, setQueueList] = useState<MusicQueue[]>(stored?.queues ?? queues);
  const [activeQueue, setActiveQueue] = useState(stored?.activeQueue ?? "");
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
  const [tracklistOpen, setTracklistOpen] = useState(true);
  const [folderPickerOpen, setFolderPickerOpen] = useState(false);
  const [coverPickerOpen, setCoverPickerOpen] = useState(false);
  const [selectedPath, setSelectedPath] = useState("");
  const [covers, setCovers] = useState<Record<string, string>>(stored?.covers ?? {});
  const [switching, setSwitching] = useState(false);
  const [ripples, setRipples] = useState<MusicRipple[]>([]);
  const [menu, setMenu] = useState<ContextMenuState | null>(null);
  const [addToPlaylistMenu, setAddToPlaylistMenu] =
    useState<AddToPlaylistMenuState | null>(null);
  const [playlistMenu, setPlaylistMenu] = useState<PlaylistMenuState | null>(null);
  const [queueOpen, setQueueOpen] = useState(false);
  const [miniPlayer, setMiniPlayer] = useState(false);
  const [playNext, setPlayNext] = useState<MusicTrack[]>(() =>
    (stored?.playNext ?? []).map((path) => ({ path, title: trackTitleFromPath(path) })),
  );
  /**
   * 预生成的随机播放顺序（确定性队列）。切到随机、歌单变化、随机下点播某首时
   * 重建；「下一首」与播放队列弹窗都只读这一份顺序，所见即所得。
   */
  const [shuffleOrder, setShuffleOrder] = useState<string[]>(stored?.shuffleOrder ?? []);
  const [hiddenPaths, setHiddenPaths] = useState<string[]>([]);
  const [hoveredPlaylist, setHoveredPlaylist] = useState<string | null>(null);
  const [liveDurationMs, setLiveDurationMs] = useState(0);
  const [trackEditMode, setTrackEditMode] = useState(false);
  const [selectedEditPaths, setSelectedEditPaths] = useState<string[]>([]);
  /**
   * While the progress thumb is held we preview locally and stay silent: every
   * `onChange` used to POST `/api/music/seek`, so one drag fired dozens of
   * decodes and the audio stuttered. One seek goes out on release.
   */
  const [scrubPositionMs, setScrubPositionMs] = useState<number | null>(null);
  /** Trailing-edge volume throttle: latest value pending, plus its timer. */
  const volumePostRef = useRef<number | null>(null);
  const volumeTimerRef = useRef<number | null>(null);
  /**
   * Where the last seek was aimed. The 400ms status poll keeps reporting the old
   * position until the daemon catches up, which would yank the thumb backwards
   * right after a release; ignore polls that are still far from the target.
   */
  const seekTargetRef = useRef<number | null>(null);
  /** 最近一次渲染出的待落盘快照，供节流定时器 / beforeunload 直接取用。 */
  const persistSnapshotRef = useRef<PersistedMusicState | null>(null);
  /** 最新曲库，供可见性同步回调按路径查标题（避免把整个库放进 effect 依赖）。 */
  const libraryRef = useRef<MusicTrack[]>([]);
  /** 连续多次看到后端 active=false 才认定歌单自然结束（给 Rust 自动切歌留窗口）。 */
  const inactivePollsRef = useRef(0);
  /** Folder awaiting the append / new-playlist / replace decision. */
  const [pendingAddFolder, setPendingAddFolder] = useState("");
  const [addFolderModeOpen, setAddFolderModeOpen] = useState(false);
  const [addToPlaylistsOpen, setAddToPlaylistsOpen] = useState(false);
  const [editingPlaylist, setEditingPlaylist] = useState<PlaylistEditorValue | null>(null);
  /** True while the open editor belongs to the 全部曲目 pseudo playlist. */
  const [editingAllLibrary, setEditingAllLibrary] = useState(false);
  const [editorFolderPickerOpen, setEditorFolderPickerOpen] = useState(false);
  const [draggedPlaylistId, setDraggedPlaylistId] = useState("");
  const [dragOverPlaylistId, setDragOverPlaylistId] = useState("");
  const [backgroundImage, setBackgroundImage] = useState<string | null>(
    () => themeStore.backgroundImage,
  );
  const [backgroundBlur, setBackgroundBlur] = useState<number>(() => themeStore.backgroundBlur);
  const [backgroundOpacity, setBackgroundOpacity] = useState<number>(
    () => themeStore.backgroundOpacity,
  );
  /**
   * 每次音乐窗从隐藏 / 最小化恢复可见就自增一次，驱动下面那条「对齐 daemon
   * 真实播放状态」的 effect 重新探一次 `/api/music/player-status`。
   */
  const [playbackSyncTick, setPlaybackSyncTick] = useState(0);

  const rippleId = useRef(0);
  const rippleTimers = useRef(new Map<number, number>());
  const switchTimer = useRef<number | null>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const addToPlaylistMenuRef = useRef<HTMLDivElement>(null);
  const playlistMenuRef = useRef<HTMLDivElement>(null);
  const lyricPanelBodyRef = useRef<HTMLDivElement>(null);
  /** The liner-notes scroll container; used to bring the playing row into view. */
  const trackListRef = useRef<HTMLUListElement>(null);
  /** Tracks already visited in `shuffle` mode, so 上一首 can walk back. */
  const shuffleHistoryRef = useRef<string[]>([]);
  /**
   * 本地播放专属响度档位。
   *
   * 底栏的三档按钮已经撤掉：自动响度平衡固定常开（`-14 LUFS` 目标 + `+12 dB`
   * 安全上限 + `-1 dBTP` 软限幅），所以这里只读一次偏好就不再改。
   */
  const loudnessModeRef = useRef<LoudnessMode>(readLoudnessMode());
  /** 曲目响度估算的缓存，避免同一首歌反复解码。 */
  const lufsCacheRef = useRef<Map<string, number>>(new Map());
  /**
   * Music-1：只用来 `decodeAudioData` 算 LUFS 的离线上下文。
   *
   * 以前的 `GainNode + 软限幅` 链路从来没接到任何音源上（出声的是 daemon 的
   * rodio），那一串悬空的播放节点已经在 Music-1 里拆掉，这里只留下解码能力。
   */
  const decodeContextRef = useRef<OfflineAudioContext | null>(null);
  /** Whether `queueList` came from a real daemon payload rather than props. */
  const queuesRestoredRef = useRef(false);
  /**
   * A bare window must not flush `DEFAULT_PLAYBACK` over the stored snapshot
   * before the daemon state has been read back once.
   */
  const daemonHydratedRef = useRef(tracks !== undefined);
  /** Latest loader closure, so timers / subscriptions never call a stale one. */
  const loadDaemonLibraryRef = useRef<() => Promise<MusicTrack[]>>(async () => []);
  const daemonRetryTimerRef = useRef<number | null>(null);
  const daemonRetryScheduledRef = useRef(false);
  const spotifyStateRef = useRef<SpotifySession>({
    ...(stored?.spotify ?? {}),
    ...spotify,
    connected: spotify.connected ?? stored?.spotify?.connected ?? false,
    playlists: spotify.playlists ?? stored?.spotify?.playlists ?? [],
    devices: spotify.devices ?? stored?.spotify?.devices ?? [],
  });
  /**
   * SVG 内部 id（`linearGradient` / `textPath` 引用）—— 刻意不带 `lunac-`
   * 前缀：它们不是 CSS 类名，静态检查会把它当成「写了类名却没写样式」的钩子。
   */
  const gradientId = `vinyl-silver-${useId().replace(/[^a-zA-Z0-9_-]/g, "")}`;
  const titlePathId = `vinyl-title-${useId().replace(/[^a-zA-Z0-9_-]/g, "")}`;

  useEffect(
    () =>
      themeStore.subscribe(() => {
        setBackgroundImage(themeStore.backgroundImage);
        setBackgroundBlur(themeStore.backgroundBlur);
        setBackgroundOpacity(themeStore.backgroundOpacity);
      }),
    [],
  );

  /**
   * A bare `<MusicWindow />` (as `WindowRouter.tsx` renders it) has no track
   * props, so the daemon library is the only source: load it on mount and
   * re-read it whenever the window is asked to refresh.
   */
  const loadDaemonLibrary = async (): Promise<MusicTrack[]> => {
    let daemonError = false;
    try {
      const res = await daemonGetJson<{
        state?: MusicDaemonState;
        queues?: unknown;
        covers?: unknown;
      }>("/api/music/state");
      const scanned = daemonTracksFromState(res);
      if (scanned.length > 0) {
        setDaemonTracks(scanned);
      }
      // A bare window has no `queues` prop, so the daemon is the only source
      // of the saved playlists; only seed once so later edits are not undone.
      if (!queuesRestoredRef.current && queues.length === 0) {
        queuesRestoredRef.current = true;
        const restored = normalizeQueues(res?.state?.queues ?? res?.queues);
        if (restored.length > 0) {
          setQueueList(restored);
          setCovers((current) => {
            const next = { ...current };
            for (const queue of restored) {
              if (queue.cover) {
                next[queue.id] = queue.cover;
              }
            }
            return next;
          });
        }
      }
      // The daemon owns playback state too: restore mode / volume / the last
      // track (when the window is uncontrolled) so a restart keeps 随机 /
      // 单曲循环 / 音量 / 上次播放位置.
      const daemonPlayback = res?.state?.playback;
      if (!onPlaybackChange && daemonPlayback) {
        setPlaybackState((current) => {
          const next = { ...current };
          if (daemonPlayback.mode && MODE_ORDER.includes(daemonPlayback.mode)) {
            next.mode = daemonPlayback.mode;
          }
          if (
            typeof daemonPlayback.volume === "number" &&
            Number.isFinite(daemonPlayback.volume) &&
            daemonPlayback.volume >= 0 &&
            daemonPlayback.volume <= 1
          ) {
            next.volume = daemonPlayback.volume;
          }
          // Only backfill when the window has no track yet: never yank a track
          // the user already picked by hand.
          const daemonPath = typeof daemonPlayback.path === "string" ? daemonPlayback.path : "";
          if (!current.path && daemonPath) {
            next.path = daemonPath;
            next.title =
              typeof daemonPlayback.title === "string" && daemonPlayback.title
                ? daemonPlayback.title
                : trackTitleFromPath(daemonPath);
            if (
              typeof daemonPlayback.positionMs === "number" &&
              Number.isFinite(daemonPlayback.positionMs) &&
              daemonPlayback.positionMs > 0
            ) {
              next.positionMs = daemonPlayback.positionMs;
            }
          }
          return next;
        });
        const daemonQueueId =
          typeof daemonPlayback.queueId === "string" ? daemonPlayback.queueId : "";
        if (daemonQueueId) {
          setActiveQueue((current) => (current ? current : daemonQueueId));
        }
      }
      // Spotify session settings live in the daemon state file as well; only
      // backfill when the renderer has no client id configured yet.
      const daemonSpotify = res?.state?.spotify;
      if (daemonSpotify && !spotifyStateRef.current.clientId) {
        const daemonClientId =
          typeof daemonSpotify.clientId === "string" ? daemonSpotify.clientId : "";
        if (daemonClientId) {
          setClientId((current) => (current ? current : daemonClientId));
          if (
            typeof daemonSpotify.port === "number" &&
            Number.isFinite(daemonSpotify.port) &&
            daemonSpotify.port > 0
          ) {
            const nextPort = String(daemonSpotify.port);
            setPort((current) => (current ? current : nextPort));
          }
          setSpotifyState((current) => ({
            ...current,
            clientId: daemonClientId,
            ...(typeof daemonSpotify.port === "number" &&
            Number.isFinite(daemonSpotify.port)
              ? { port: daemonSpotify.port }
              : {}),
            ...(typeof daemonSpotify.device === "string" && daemonSpotify.device
              ? { device: daemonSpotify.device }
              : {}),
            connected: daemonSpotify.connected === true,
            playlists: Array.isArray(daemonSpotify.playlists)
              ? daemonSpotify.playlists
              : (current.playlists ?? []),
            devices: Array.isArray(daemonSpotify.devices)
              ? daemonSpotify.devices
              : (current.devices ?? []),
          }));
        }
      }
      daemonHydratedRef.current = true;
      if (scanned.length > 0) {
        return scanned;
      }
    } catch {
      // the daemon may be unreachable; fall back to an explicit scan
      daemonError = true;
    }
    try {
      // `POST /api/music/scan` answers `{ ok, count, tracks }` with the
      // fresh library, so the picker and the refresh button need no extra hop.
      const scanned = daemonTracksFromScan(await daemonPostJson("/api/music/scan", {}));
      if (scanned.length > 0) {
        setDaemonTracks(scanned);
        daemonHydratedRef.current = true;
        return scanned;
      }
    } catch {
      // keep whatever the library already had
      daemonError = true;
    }
    // 音频引擎刚被拉起时 `/api/music/state` 可能瞬态 502 / 连不上：安排一次
    // 延迟重试，别让曲库与配置永远空着。
    if (daemonError && !daemonRetryScheduledRef.current) {
      daemonRetryScheduledRef.current = true;
      daemonRetryTimerRef.current = window.setTimeout(() => {
        daemonRetryTimerRef.current = null;
        void loadDaemonLibraryRef.current();
      }, 600);
    }
    return [];
  };

  loadDaemonLibraryRef.current = loadDaemonLibrary;
  spotifyStateRef.current = spotifyState;

  useEffect(() => {
    if (tracks !== undefined) {
      return;
    }
    void loadDaemonLibraryRef.current();
    // Only the uncontrolled mount needs the initial daemon read; later
    // refreshes are pulled explicitly by the picker and the refresh button.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tracks === undefined]);

  /**
   * 首次挂载时 daemon 可能还没就绪：收到新的 daemon 握手（热更新 / 重启）或
   * 窗口重新可见时，只要曲库还是空的就自动再拉一次 `/api/music/state`。
   */
  useEffect(() => {
    if (tracks !== undefined) {
      return;
    }
    const reloadIfEmpty = () => {
      if (libraryRef.current.length === 0) {
        void loadDaemonLibraryRef.current();
      }
    };
    const unsubscribe = window.lunac?.onDaemonChanged?.(() => {
      reloadIfEmpty();
    });
    return () => {
      unsubscribe?.();
    };
  }, [tracks]);

  useEffect(() => {
    if (tracks !== undefined || !windowActive) {
      return;
    }
    if (libraryRef.current.length === 0) {
      void loadDaemonLibraryRef.current();
    }
  }, [tracks, windowActive]);

  useEffect(
    () => () => {
      if (daemonRetryTimerRef.current !== null) {
        window.clearTimeout(daemonRetryTimerRef.current);
        daemonRetryTimerRef.current = null;
      }
    },
    [],
  );

  /**
   * 每次渲染都把最新快照记到 ref：节流定时器与 `beforeunload` 读它，
   * 因此播放中的 `positionMs` 不必参与 effect 依赖，也就不会每 500ms 触发写入。
   */
  persistSnapshotRef.current = {
    playback: playbackState,
    spotify: spotifyState,
    queues: queueList,
    activeQueue,
    covers,
    playNext: playNext.map((track) => track.path),
    shuffleOrder,
  };

  useEffect(() => {
    if (!storageKey) {
      return;
    }
    const flush = () => {
      // 裸挂载时 daemon 状态还没回填，此时落盘会把本地存储洗成默认空值。
      if (!daemonHydratedRef.current) {
        return;
      }
      const snapshot = persistSnapshotRef.current;
      if (!snapshot) {
        return;
      }
      try {
        window.localStorage.setItem(storageKey, encodeMusicState(snapshot));
      } catch {
        // Storage may be disabled; the in-memory session still works.
      }
    };
    // 隐藏 / 最小化期间不周期性落盘；可见时的用户动作与 beforeunload 才写。
    if (windowActive) {
      flush();
    }
    window.addEventListener("beforeunload", flush);
    return () => window.removeEventListener("beforeunload", flush);
  }, [
    activeQueue,
    covers,
    windowActive,
    playNext,
    playbackState.mode,
    playbackState.path,
    playbackState.playing,
    playbackState.volume,
    queueList,
    shuffleOrder,
    spotifyState,
    storageKey,
  ]);

  /**
   * 播放期间 `positionMs` 每 500ms 变一次：以前每次都整包写 localStorage，
   * 磁盘写入长期 0.1 MB/s。进度只在节流窗口（10s）里落盘，暂停、关键字段
   * 变化与 beforeunload 时由上面的 effect 立即补齐最新进度。
   * 窗口隐藏 / 最小化时整个定时器停掉（零后台写盘）。
   */
  useEffect(() => {
    if (!storageKey || !playbackState.playing || !windowActive) {
      return;
    }
    const timer = window.setInterval(() => {
      if (!daemonHydratedRef.current) {
        return;
      }
      const snapshot = persistSnapshotRef.current;
      if (!snapshot) {
        return;
      }
      try {
        window.localStorage.setItem(storageKey, encodeMusicState(snapshot));
      } catch {
        // Storage may be disabled; the in-memory session still works.
      }
    }, POSITION_PERSIST_MS);
    return () => window.clearInterval(timer);
  }, [windowActive, playbackState.playing, storageKey]);

  /**
   * 重新打开音乐插件时对齐 daemon 的真实播放状态。
   *
   * 上一次的 `playing: true` 是存在 localStorage 里的（窗口关闭时写下去），但
   * daemon 的 rodio 播放器可能已经在退出时被 `POST /api/music/pause` 停掉，
   * 甚至进程重启后根本没在播。这时绝不能把界面锁死在「正在播放」：只要后端
   * 报告 `status.playing === false`，就把 UI 落到 `paused`，并保留上次的曲目与
   * 进度；用户点播放时从该位置重新唤起 daemon 继续播。
   *
   * 窗口从隐藏 / 最小化恢复可见时也会立刻拉一次 `/api/music/player-status`，
   * 把 Rust 侧自动切歌后的曲目与进度同步回来。
   *
   * 受控窗口（`onPlaybackChange` 由宿主提供）不动，状态由宿主负责。
   */
  useEffect(() => {
    if (onPlaybackChange || !windowActive) {
      return;
    }
    let cancelled = false;
    void daemonGetJson<DaemonPlaybackReply>("/api/music/player-status")
      .then((res) => {
        if (cancelled) {
          return;
        }
        const data = res?.data;
        if (!data) {
          return;
        }
        const backendPlaying = data.playing === true;
        const backendPath = typeof data.path === "string" ? data.path : "";
        // 后端在放同一首：UI 的 playing 与进度以它为准。若 Rust 已在后台
        // 自动切到下一首（路径变了），同样把 UI 的曲目 / 标题同步过来。
        if (backendPlaying) {
          setPlaybackState((current) => {
            const position =
              typeof data.positionMs === "number" && data.positionMs >= 0
                ? data.positionMs
                : current.positionMs;
            if (backendPath && current.path !== backendPath) {
              const track = libraryRef.current.find((item) => item.path === backendPath);
              return {
                ...current,
                path: backendPath,
                title: track?.title ?? trackTitleFromPath(backendPath),
                playing: true,
                positionMs: position,
              };
            }
            if (current.playing && current.positionMs === position) {
              return current;
            }
            return { ...current, playing: true, positionMs: position };
          });
          return;
        }
        // 只有后端**明确**说没在播（`playing === false`）才纠正；字段缺失的旧
        // 载荷不动 UI。纠正时曲目与进度都留着，用户点一下播放就能从同一位置续上。
        if (data.playing !== false) {
          return;
        }
        setPlaybackState((current) => {
          if (!current.playing) {
            return current;
          }
          const position =
            typeof data.positionMs === "number" && data.positionMs > 0
              ? data.positionMs
              : current.positionMs;
          return { ...current, playing: false, positionMs: position };
        });
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
    // 挂载与每次恢复可见各探一次；之后的轮询由播放状态自己驱动。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [windowActive, onPlaybackChange, playbackSyncTick]);

  /**
   * 音乐窗口隐藏 / 最小化 / 关闭后**保持后台继续播放**。
   *
   * 关闭与最小化只是把窗口藏起来，daemon 里的 rodio 播放器必须不被打断：
   * 整应用退出时由主进程 `before-quit` 统一停播，这里绝不再发
   * `POST /api/music/pause`，否则关窗或最小化都会立刻掐断后台播放与自动切歌。
   * 窗口恢复可见时主动对齐一次 daemon 状态——用户可能在控制中心把歌暂停了，
   * 重新打开音乐窗不能还显示「正在播放」。
   *
   * 注意：**只认主进程的显隐推送**，绝不监听 `document.hidden` /
   * `visibilitychange` —— 最小化（`win.minimize()`）也会把文档标成 hidden。
   */
  useEffect(() => {
    if (onPlaybackChange) {
      return;
    }
    const unsubscribe = window.lunac?.onWindowVisibility?.((payload) => {
      if (payload?.kind !== "music" || payload.visible !== true) {
        return;
      }
      setPlaybackSyncTick((tick) => tick + 1);
    });
    return () => unsubscribe?.();
  }, [onPlaybackChange]);

  useEffect(
    () => () => {
      for (const timer of rippleTimers.current.values()) {
        window.clearTimeout(timer);
      }
      rippleTimers.current.clear();
      if (switchTimer.current !== null) {
        window.clearTimeout(switchTimer.current);
      }
    },
    [],
  );

  useEffect(() => {
    if (!menu) {
      setAddToPlaylistMenu(null);
      return;
    }
    const closeMenu = (event: PointerEvent) => {
      const target = event.target;
      if (
        (menuRef.current && target instanceof Node && menuRef.current.contains(target)) ||
        (addToPlaylistMenuRef.current &&
          target instanceof Node &&
          addToPlaylistMenuRef.current.contains(target))
      ) {
        return;
      }
      setMenu(null);
    };
    window.addEventListener("pointerdown", closeMenu);
    return () => window.removeEventListener("pointerdown", closeMenu);
  }, [menu]);

  useEffect(() => {
    if (!playlistMenu) {
      return;
    }
    const closeMenu = (event: PointerEvent) => {
      const target = event.target;
      if (
        playlistMenuRef.current &&
        target instanceof Node &&
        playlistMenuRef.current.contains(target)
      ) {
        return;
      }
      setPlaylistMenu(null);
    };
    window.addEventListener("pointerdown", closeMenu);
    return () => window.removeEventListener("pointerdown", closeMenu);
  }, [playlistMenu]);

  /** Explicit `tracks` win; a bare window renders the daemon library instead. */
  const library = source === "online" ? onlineTracks : (tracks ?? daemonTracks);
  libraryRef.current = library;
  const activeQueuePaths = queueList.find((queue) => queue.id === activeQueue)?.paths ?? null;
  const filtered = useMemo(() => {
    const needle = filter.trim().toLowerCase();
    return library.filter((track) => {
      if (hiddenPaths.includes(track.path)) {
        return false;
      }
      if (activeQueuePaths && !activeQueuePaths.includes(track.path)) {
        return false;
      }
      if (!needle) {
        return true;
      }
      return `${track.title} ${track.artist ?? ""} ${track.album ?? ""}`
        .toLowerCase()
        .includes(needle);
    });
  }, [activeQueuePaths, filter, hiddenPaths, library]);

  const playlists = useMemo<MusicPlaylist[]>(
    () => [
      {
        id: "",
        name: "全部曲目",
        paths: library.map((track) => track.path),
        cover: covers[ALL_TRACKS_COVER_KEY],
      },
      ...queueList.map((queue) => ({
        id: queue.id,
        name: queue.name,
        paths: queue.paths,
        cover: covers[queue.id] ?? queue.cover,
      })),
    ],
    [covers, library, queueList],
  );

  /** Always `[全部曲目, ...queueList, ...]` so drag-and-drop order sticks. */
  const orderedPlaylists = playlists;

  const activePlaylist = playlists.find((playlist) => playlist.id === activeQueue) ?? playlists[0];
  const activePlaylistName = activePlaylist?.name ?? "全部曲目";
  const activeCover = activePlaylist?.cover ?? vinylCenterUrl;
  const nowTrack = library.find((track) => track.path === playbackState.path);
  const durationMs =
    (liveDurationMs > 0 ? liveDurationMs : undefined) ??
    nowTrack?.durationMs ??
    lyrics.at(-1)?.timeMs ??
    0;
  const activeLyric = lyricIndexAt(lyrics, playbackState.positionMs);
  const currentLyric = activeLyric >= 0 ? lyrics[activeLyric] : undefined;
  const nextLyric = lyrics[activeLyric + 1];
  const armParked = tracklistOpen || miniPlayer;
  const vinylSpinning = playbackState.playing && !tracklistOpen && !miniPlayer;

  useEffect(() => {
    if (tracklistOpen) {
      return;
    }
    const body = lyricPanelBodyRef.current;
    const active = body?.querySelector<HTMLElement>('.lunac-music__lyrics-line[data-active="true"]');
    if (body && active) {
      // Scroll only the lyric panel; the window itself must stay put.
      body.scrollTop = Math.max(
        0,
        active.offsetTop - body.clientHeight / 2 + active.clientHeight / 2,
      );
    }
  }, [activeLyric, tracklistOpen]);

  /**
   * Scroll the playing row into view whenever the liner notes open or a
   * different track starts, so expanding a long playlist always lands on the
   * song that is actually playing.
   *
   * Only the list container is scrolled (`scrollTop`); the window itself
   * never moves.
   */
  useEffect(() => {
    if (!tracklistOpen) {
      return;
    }
    const list = trackListRef.current;
    if (!list) {
      return;
    }
    const row = list.querySelector<HTMLElement>('.lunac-music__track[data-active="true"]');
    if (!row) {
      return;
    }
    // Rect maths, not `offsetTop`: the row is a <button> inside an <li>, so its
    // offsetParent is not the list.
    const listRect = list.getBoundingClientRect();
    const rowRect = row.getBoundingClientRect();
    const delta = rowRect.top - listRect.top - (list.clientHeight - rowRect.height) / 2;
    list.scrollTop = Math.max(0, list.scrollTop + delta);
    // Deliberately not keyed on the filter text: typing a search must not yank
    // the list back to the playing row on every keystroke.
  }, [playbackState.path, tracklistOpen, activeQueue]);

  /**
   * With no controlled playback prop the daemon is the only source of truth
   * for progress and length, so poll it while a track is playing. `00:00 /
   * 00:01` came from guessing the length out of the lyrics, not from the file.
   */
  useEffect(() => {
    if (onPlaybackChange || !windowActive || !playbackState.playing || !playbackState.path) {
      return;
    }
    const currentPath = playbackState.path;
    const timer = window.setInterval(() => {
      void daemonGetJson<DaemonPlaybackReply>("/api/music/player-status")
        .then((data) => {
          const status = data?.data;
          if (!status) {
            return;
          }
          const active = status.active === true;
          const backendPath = typeof status.path === "string" ? status.path : "";
          // Rust-side auto-advance switched tracks while this window was open:
          // mirror the new path/title instead of waiting for a reopen.
          if (active && backendPath && backendPath !== currentPath) {
            inactivePollsRef.current = 0;
            const total = status.durationMs;
            if (typeof total === "number" && total > 0 && Number.isFinite(total)) {
              setLiveDurationMs(total);
            }
            const position = typeof status.positionMs === "number" ? status.positionMs : 0;
            const track = libraryRef.current.find((item) => item.path === backendPath);
            setPlaybackState((current) => ({
              ...current,
              path: backendPath,
              title: track?.title ?? trackTitleFromPath(backendPath),
              playing: status.playing !== false,
              positionMs: position,
            }));
            return;
          }
          const total = status.durationMs;
          if (typeof total === "number" && total > 0 && Number.isFinite(total)) {
            setLiveDurationMs(total);
            setDaemonTracks((current) =>
              current.map((item) =>
                item.path === currentPath && item.durationMs !== total
                  ? { ...item, durationMs: total }
                  : item,
              ),
            );
          }
          const position = status.positionMs;
          if (typeof position === "number" && active) {
            // A seek just went out: the daemon still reports the pre-seek
            // position for a moment, and honouring it would snap the thumb back.
            const target = seekTargetRef.current;
            const settled = target === null || Math.abs(position - target) <= SEEK_SETTLE_MS;
            if (settled) {
              seekTargetRef.current = null;
              setPlaybackState((current) =>
                current.path === currentPath ? { ...current, positionMs: position } : current,
              );
            }
          }
          if (status.active === false && status.path === currentPath) {
            // Rust auto-advance normally replaces the session within one event
            // turn; only fall back to "paused" after two consecutive polls so a
            // brief hand-off gap never stops the UI from following the next track.
            inactivePollsRef.current += 1;
            if (inactivePollsRef.current >= 2 && status.playing !== true) {
              inactivePollsRef.current = 0;
              setPlaybackState((current) =>
                current.path === currentPath
                  ? {
                      ...current,
                      playing: false,
                      positionMs:
                        typeof position === "number" ? position : current.positionMs,
                    }
                  : current,
              );
            }
          } else {
            inactivePollsRef.current = 0;
          }
        })
        .catch(() => undefined);
    }, 400);
    return () => window.clearInterval(timer);
    // Only the playing path / visibility re-arms the poll; the callback reads
    // latest library tracks through `libraryRef`.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [windowActive, onPlaybackChange, playbackState.path, playbackState.playing]);

  const selectedTrackPath = filtered.some((track) => track.path === selectedPath)
    ? selectedPath
    : filtered[0]?.path ?? "";

  // Flush the last pending volume value on unmount so the daemon does not keep a
  // stale gain after the window closes mid-drag.
  useEffect(
    () => () => {
      if (volumeTimerRef.current !== null) {
        window.clearTimeout(volumeTimerRef.current);
        volumeTimerRef.current = null;
      }
      const pending = volumePostRef.current;
      volumePostRef.current = null;
      if (pending !== null && !onPlaybackChange) {
        void daemonPostJson("/api/music/volume", { volume: pending }).catch(() => undefined);
      }
    },
    [onPlaybackChange],
  );

  return { windowActive, stored, source, setSource, tuningApi, daemonTracks, setDaemonTracks, queueList, setQueueList, activeQueue, setActiveQueue, filter, setFilter, playbackState, setPlaybackState, spotifyState, setSpotifyState, showLyrics, setShowLyrics, clientId, setClientId, port, setPort, spotifyQuery, setSpotifyQuery, tracklistOpen, setTracklistOpen, folderPickerOpen, setFolderPickerOpen, coverPickerOpen, setCoverPickerOpen, selectedPath, setSelectedPath, covers, setCovers, switching, setSwitching, ripples, setRipples, menu, setMenu, addToPlaylistMenu, setAddToPlaylistMenu, playlistMenu, setPlaylistMenu, queueOpen, setQueueOpen, miniPlayer, setMiniPlayer, playNext, setPlayNext, shuffleOrder, setShuffleOrder, hiddenPaths, setHiddenPaths, hoveredPlaylist, setHoveredPlaylist, liveDurationMs, setLiveDurationMs, trackEditMode, setTrackEditMode, selectedEditPaths, setSelectedEditPaths, scrubPositionMs, setScrubPositionMs, volumePostRef, volumeTimerRef, seekTargetRef, persistSnapshotRef, libraryRef, inactivePollsRef, pendingAddFolder, setPendingAddFolder, addFolderModeOpen, setAddFolderModeOpen, addToPlaylistsOpen, setAddToPlaylistsOpen, editingPlaylist, setEditingPlaylist, editingAllLibrary, setEditingAllLibrary, editorFolderPickerOpen, setEditorFolderPickerOpen, draggedPlaylistId, setDraggedPlaylistId, dragOverPlaylistId, setDragOverPlaylistId, backgroundImage, setBackgroundImage, backgroundBlur, setBackgroundBlur, backgroundOpacity, setBackgroundOpacity, playbackSyncTick, setPlaybackSyncTick, rippleId, rippleTimers, switchTimer, menuRef, addToPlaylistMenuRef, playlistMenuRef, lyricPanelBodyRef, trackListRef, shuffleHistoryRef, loudnessModeRef, lufsCacheRef, decodeContextRef, queuesRestoredRef, gradientId, titlePathId, loadDaemonLibrary, library, activeQueuePaths, filtered, playlists, orderedPlaylists, activePlaylist, activePlaylistName, activeCover, nowTrack, durationMs, activeLyric, currentLyric, nextLyric, armParked, vinylSpinning, selectedTrackPath };
}
