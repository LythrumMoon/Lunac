/**
 * 音乐窗视图模型：三个逻辑切片（状态 / 播放 / 曲库动作）的返回值，与业务 props
 * 合并后统一交给各展示子组件消费。
 */

import type { MusicLyricLine, MusicQueue, MusicTrack, MusicWindowProps, SpotifySession } from "./musicModel";
import type { useMusicLibrary } from "./useMusicLibrary";
import type { useMusicPlayback } from "./useMusicPlayback";
import type { useMusicState } from "./useMusicState";

export type MusicStateScope = ReturnType<typeof useMusicState>;
export type MusicPlaybackScope = ReturnType<typeof useMusicPlayback>;
export type MusicLibraryScope = ReturnType<typeof useMusicLibrary>;
/** 业务 props 中有默认值的部分；合并进视图模型后它们一定存在。 */
interface MusicPropDefaults {
  onlineTracks: MusicTrack[];
  queues: MusicQueue[];
  spotify: SpotifySession;
  lyrics: MusicLyricLine[];
  storageKey: string;
  spotifyResults: MusicTrack[];
  pinned: boolean;
}

export type MusicWindowModel = Omit<MusicWindowProps, keyof MusicPropDefaults> &
  MusicPropDefaults &
  MusicStateScope &
  MusicPlaybackScope &
  MusicLibraryScope;
