/**
 * Music window MusicPlayback slice (extracted from MusicWindow).
 */

import { useRef, type KeyboardEvent as ReactKeyboardEvent } from "react";
import { daemonFetchBytes, daemonGetJson, daemonPostJson } from "../../../api/daemonBridge";
import { daemonFileRoute, estimateLufs, loudnessGain, readCachedLufs, writeCachedLufs, type LoudnessMode } from "../localLoudness";
import { DEFAULT_PLAYBACK, buildShuffleOrder, MODE_ORDER, VOLUME_POST_DELAY_MS, type MusicTrack, type PlaybackState, type DaemonPlaybackReply } from "./musicModel";
import type { useMusicState } from "./useMusicState";
import type { MusicWindowProps } from "./musicModel";

export function useMusicPlayback(props: MusicWindowProps, scope: ReturnType<typeof useMusicState>) {
  const {
    onPlayTrack,
    onPlaybackChange,
    onSeek,
  } = props;
  const { setDaemonTracks, activeQueue, playbackState, setPlaybackState, setSelectedPath, playNext, setPlayNext, shuffleOrder, setShuffleOrder, setLiveDurationMs, scrubPositionMs, setScrubPositionMs, volumePostRef, volumeTimerRef, seekTargetRef, shuffleHistoryRef, loudnessModeRef, lufsCacheRef, decodeContextRef, filtered, durationMs } = scope;
  const updatePlayback = (patch: Partial<PlaybackState>) => {
    setPlaybackState((current) => {
      const next = { ...current, ...patch };
      onPlaybackChange?.(next);
      return next;
    });
  };

  /**
   * Music-1：把响度档位与真实前级增益直接下发给 daemon 的 rodio 播放器。
   *
   * 本地播放由 daemon 的 rodio 出声，渲染层只负责「解码一次算 LUFS」。以前这里是
   * 把「用户音量 × 增益」夹到 1.0 再写 `/api/music/volume`，标准档和响亮档被截
   * 平成同一个值；现在改走 `POST /api/music/loudness`，报的是档位 + 真实增益
   * （daemon 侧合法区间 0.25..=3.0），音量滑条只报用户自己的音量，两者在播放器
   * 里独立相乘。受控窗口（`onPlaybackChange`）也必须下发，否则在设置页里换档对
   * rodio 完全没有作用。
   */
  const pushLoudness = (mode: LoudnessMode, gain?: number) => {
    const payload: { mode: LoudnessMode; gain?: number } = { mode };
    if (typeof gain === "number" && Number.isFinite(gain) && gain > 0) {
      payload.gain = gain;
    }
    void daemonPostJson("/api/music/loudness", payload).catch(() => undefined);
  };

  /**
   * 本地播放专属响度归一：解码一次曲目算 RMS / LUFS，按「路径 + 大小」缓存到
   * localStorage，切歌与换档都立刻把档位 + 增益推给 daemon。Spotify 在线流与
   * 调音页 EQ 都不走这里。
   */
  const applyLoudness = (track: MusicTrack | undefined, mode: LoudnessMode) => {
    if (mode === "off") {
      pushLoudness("off", 1);
      return;
    }
    // 拿不到本地曲目（在线流 / 曲库还没刷出来）时也要把档位本身发下去，
    // 否则 daemon 侧会继续用上一次的增益。
    if (!track || track.online) {
      pushLoudness(mode);
      return;
    }
    const cached =
      lufsCacheRef.current.get(track.path) ?? readCachedLufs(track.path, track.sizeBytes);
    if (typeof cached === "number") {
      lufsCacheRef.current.set(track.path, cached);
      pushLoudness(mode, loudnessGain(mode, cached));
      return;
    }
    // 还没测出 LUFS：先把档位本身交给 daemon（它有自己的 off / standard / loud
    // 基准增益），测完再用实测结果覆盖，换歌不会「等一会儿才响」。
    pushLoudness(mode);
    const DecodeCtor =
      typeof window === "undefined"
        ? undefined
        : (window.OfflineAudioContext ??
          (window as unknown as { webkitOfflineAudioContext?: typeof OfflineAudioContext })
            .webkitOfflineAudioContext);
    if (!DecodeCtor) {
      return;
    }
    const context = decodeContextRef.current ?? new DecodeCtor(1, 1, 44100);
    decodeContextRef.current = context;
    void daemonFetchBytes(daemonFileRoute(track.path))
      .then(async (bytes) => {
        if (!bytes) {
          return;
        }
        const raw = bytes.slice().buffer as ArrayBuffer;
        const buffer = await context.decodeAudioData(raw);
        const channels: ArrayLike<number>[] = [];
        for (let channel = 0; channel < buffer.numberOfChannels; channel += 1) {
          channels.push(buffer.getChannelData(channel));
        }
        const lufs = estimateLufs(channels);
        lufsCacheRef.current.set(track.path, lufs);
        writeCachedLufs(track.path, track.sizeBytes, lufs);
        // 解码期间用户可能已经换了曲目，只有还停在原地才覆盖。
        if (loudnessModeRef.current !== mode) {
          return;
        }
        pushLoudness(mode, loudnessGain(mode, lufs));
      })
      .catch(() => undefined);
  };

  const playTrack = (track: MusicTrack) => {
    setSelectedPath(track.path);
    setLiveDurationMs(track.durationMs ?? 0);
    // Switching songs invalidates any half-finished scrub / pending seek target.
    setScrubPositionMs(null);
    seekTargetRef.current = null;
    updatePlayback({
      path: track.path,
      title: track.title,
      positionMs: 0,
      playing: true,
    });
    // 本地播放层专属：切歌时把档位 + 已知增益推给 daemon 播放器。
    applyLoudness(track, loudnessModeRef.current);
    if (!onPlayTrack && !track.online) {
      const modeNow = loudnessModeRef.current;
      const knownLufs =
        lufsCacheRef.current.get(track.path) ?? readCachedLufs(track.path, track.sizeBytes);
      const gainNow =
        typeof knownLufs === "number" ? loudnessGain(modeNow, knownLufs) : undefined;
      // Uncontrolled window: hand the file to the daemon so rodio plays it.
      // Music-1：请求体顺带档位（以及已测出的增益），新曲目起播即带响度，
      // 不与随后那条 `/api/music/loudness` 抢先后。
      void daemonPostJson<DaemonPlaybackReply>("/api/music/play", {
        path: track.path,
        loudnessMode: modeNow,
        mode: playbackState.mode,
        queueId: activeQueue,
        ...(typeof gainNow === "number" ? { loudnessGain: gainNow } : {}),
      })
        .then((res) => {
          const reported = res?.data?.durationMs;
          if (typeof reported === "number" && Number.isFinite(reported) && reported > 0) {
            setLiveDurationMs(reported);
            setDaemonTracks((current) =>
              current.map((item) =>
                item.path === track.path ? { ...item, durationMs: reported } : item,
              ),
            );
          }
          const position = res?.data?.positionMs;
          if (typeof position === "number") {
            setPlaybackState((current) =>
              current.path === track.path ? { ...current, positionMs: position } : current,
            );
          }
        })
        .catch(() => undefined);
    }
    onPlayTrack?.(track);
  };

  /**
   * 随机模式下的下一首：严格按预生成的 `shuffleOrder` 取 `currentPath` 之后的
   * 第一首仍在歌单里的曲目——不再临时 `Math.random()` 抽盲盒，队列弹窗里
   * 看到的「接下来播放」就是真正会播的那一首。走完一整副牌后重洗一副新牌
   * （`order` 回传新顺序，由调用方写回 state）。
   */
  const nextShuffledTrack = (): { track: MusicTrack; order: string[] } | undefined => {
    const order =
      shuffleOrder.length > 0 ? shuffleOrder : buildShuffleOrder(filtered, playbackState.path);
    const cursor = order.indexOf(playbackState.path);
    const tail = cursor >= 0 ? order.slice(cursor + 1) : order;
    for (const path of tail) {
      const found = filtered.find((track) => track.path === path);
      if (found) {
        return { track: found, order: [...order] };
      }
    }
    // 牌堆发完了：把当前曲固定到 0 重洗一整副，下一首就是新牌堆的第二张。
    const rolled = buildShuffleOrder(filtered, playbackState.path);
    const nextPath = rolled.slice(1)[0];
    const picked = nextPath
      ? filtered.find((track) => track.path === nextPath)
      : filtered[0];
    return picked ? { track: picked, order: rolled } : undefined;
  };

  /**
   * Moves through `filtered` respecting the play mode. `options.auto` is the
   * "the current track ended" path, which is the only one that may stop
   * playback (`off`) or replay the same track (`repeat_one`).
   */
  const stepTrack = (delta: number, options?: { auto?: boolean }) => {
    if (filtered.length === 0) {
      return;
    }
    if (delta > 0 && playNext.length > 0) {
      const nextTrack = playNext[0];
      setPlayNext((current) => current.filter((track) => track !== nextTrack));
      playTrack(nextTrack);
      return;
    }
    const index = filtered.findIndex((track) => track.path === playbackState.path);
    if (options?.auto && playbackState.mode === "repeat_one") {
      if (index >= 0) {
        playTrack(filtered[index]);
      }
      return;
    }
    if (playbackState.mode === "shuffle") {
      if (delta > 0) {
        if (playbackState.path) {
          shuffleHistoryRef.current = [
            ...shuffleHistoryRef.current.filter((path) => path !== playbackState.path),
            playbackState.path,
          ].slice(-64);
        }
        const pick = nextShuffledTrack();
        if (pick) {
          setShuffleOrder(pick.order);
          playTrack(pick.track);
        }
        return;
      }
      const history = shuffleHistoryRef.current;
      while (history.length > 0) {
        const path = history.pop();
        const found =
          path === undefined
            ? undefined
            : filtered.find((track) => track.path === path && track.path !== playbackState.path);
        if (found) {
          playTrack(found);
          return;
        }
      }
      const pick = nextShuffledTrack();
      if (pick) {
        setShuffleOrder(pick.order);
        playTrack(pick.track);
      }
      return;
    }
    if (options?.auto && playbackState.mode === "off") {
      if (index >= filtered.length - 1) {
        updatePlayback({ playing: false });
        return;
      }
      playTrack(filtered[index + 1]);
      return;
    }
    const next = index < 0 ? 0 : (index + delta + filtered.length) % filtered.length;
    playTrack(filtered[next]);
  };

  const cycleMode = () => {
    const index = MODE_ORDER.indexOf(playbackState.mode);
    const nextMode = MODE_ORDER[(index + 1) % MODE_ORDER.length];
    updatePlayback({ mode: nextMode });
    if (!onPlaybackChange) {
      void daemonPostJson("/api/music/playback", { mode: nextMode }).catch(() => undefined);
    }
  };

  const togglePlaying = () => {
    const next = !playbackState.playing;
    updatePlayback({ playing: next });
    if (onPlaybackChange) {
      return;
    }
    if (!next) {
      void daemonPostJson("/api/music/pause", {}).catch(() => undefined);
      return;
    }
    // 重新打开音乐插件后 daemon 可能已经停了（窗口关闭时会主动 pause）：这时
    // `POST /api/music/resume` 只会回「没有可继续的曲目」。于是先问一句真实状态，
    // 还在就 resume，不在了就带着上次的进度重新起播同一首。
    const path = playbackState.path;
    const positionMs = Math.round(playbackState.positionMs);
    const restart = () => {
      if (!path) {
        return;
      }
      const modeNow = loudnessModeRef.current;
      const knownLufs =
        lufsCacheRef.current.get(path) ?? readCachedLufs(path);
      const gainNow =
        typeof knownLufs === "number" ? loudnessGain(modeNow, knownLufs) : undefined;
      void daemonPostJson<DaemonPlaybackReply>("/api/music/play", {
        path,
        loudnessMode: modeNow,
        mode: playbackState.mode,
        queueId: activeQueue,
        ...(typeof gainNow === "number" ? { loudnessGain: gainNow } : {}),
      })
        .then(() => {
          if (positionMs > 0) {
            return daemonPostJson("/api/music/seek", { positionMs }).catch(() => undefined);
          }
          return undefined;
        })
        .catch(() => undefined);
    };
    void daemonGetJson<DaemonPlaybackReply>("/api/music/player-status")
      .then((res) => {
        const data = res?.data;
        if (data?.active === true && data?.playing === true) {
          return daemonPostJson("/api/music/resume", {}).catch(() => undefined);
        }
        restart();
        return undefined;
      })
      .catch(() => {
        void daemonPostJson("/api/music/resume", {}).catch(() => undefined);
      });
  };

  const stop = () => {
    updatePlayback({ playing: false, positionMs: 0 });
    if (!onPlaybackChange) {
      void daemonPostJson("/api/music/pause", {}).catch(() => undefined);
    }
  };

  /** Progress-bar and lyric seeks: the daemon only hears them when uncontrolled. */
  const seekTo = (positionMs: number) => {
    updatePlayback({ positionMs });
    seekTargetRef.current = positionMs;
    onSeek?.(positionMs);
    if (!onSeek) {
      void daemonPostJson("/api/music/seek", { positionMs: Math.round(positionMs) }).catch(
        () => undefined,
      );
    }
  };

  /**
   * Release handler for the progress bar. Dragging only moves a local preview
   * (`scrubPositionMs`); the single real seek fires here. A `keyUp` that is not
   * a real scrub is ignored so focus/typing never triggers a jump.
   */
  const commitScrub = (event: { type: string; target?: EventTarget | null }) => {
    if (scrubPositionMs === null) {
      return;
    }
    if (event.type === "keyup") {
      const key = (event as unknown as ReactKeyboardEvent<HTMLInputElement>).key;
      if (!["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End", "PageUp", "PageDown"].includes(key)) {
        return;
      }
    }
    seekTo(scrubPositionMs);
    setScrubPositionMs(null);
  };

  /**
   * Volume moves the local state immediately (the slider must feel live) but the
   * daemon only hears a trailing request: one POST per drag, not one per pixel.
   */
  const changeVolume = (volume: number) => {
    updatePlayback({ volume });
    if (onPlaybackChange) {
      return;
    }
    volumePostRef.current = volume;
    if (volumeTimerRef.current !== null) {
      return;
    }
    volumeTimerRef.current = window.setTimeout(() => {
      volumeTimerRef.current = null;
      const value = volumePostRef.current;
      if (value === null) {
        return;
      }
      volumePostRef.current = null;
      // Music-1：音量滑条只报用户自己的音量，响度增益由 `/api/music/loudness`
      // 单独下发、在 daemon 播放器里相乘，这里不再预先相乘也不再夹到 1.0。
      void daemonPostJson("/api/music/volume", { volume: value }).catch(() => undefined);
    }, VOLUME_POST_DELAY_MS);
  };

  /**
   * 小窗播控层：播放状态里没有独立的 `muted` 字段（同一份 `playbackState` 既是
   * 数据源也是唯一出入口），所以静音 = 把音量记下来再归零，再按一次还原。
   * 不新建任何播放器状态或音频实例。
   */
  const mutedVolumeRef = useRef(DEFAULT_PLAYBACK.volume);
  const toggleMute = () => {
    if (playbackState.volume > 0) {
      mutedVolumeRef.current = playbackState.volume;
      changeVolume(0);
      return;
    }
    changeVolume(mutedVolumeRef.current > 0 ? mutedVolumeRef.current : DEFAULT_PLAYBACK.volume);
  };

  return { updatePlayback, pushLoudness, applyLoudness, playTrack, nextShuffledTrack, stepTrack, cycleMode, togglePlaying, stop, seekTo, commitScrub, changeVolume, mutedVolumeRef, toggleMute };
}
