/**
 * Music window data model: public types, defaults, pure queue/state helpers and
 * the vinyl hit-testing maths shared by the record stage and the mini player.
 */

import { loadDaemonPickerEntries } from "../../../api/daemonBridge";
import { type FilePickerEntry, type FilePickerListing } from "../../chat/FilePickerModal";

export type PlayMode = "off" | "shuffle" | "repeat_all" | "repeat_one";
export type MusicSource = "local" | "online" | "tuning" | "spotify";

export interface MusicTrack {
  path: string;
  title: string;
  artist?: string;
  album?: string;
  durationMs?: number;
  /** 文件字节数（daemon 扫描时写入），响度缓存按路径 + 大小定 key。 */
  sizeBytes?: number;
  cover?: string;
  online?: boolean;
}

export interface MusicQueue {
  id: string;
  name: string;
  paths: string[];
  cover?: string;
  folder?: string;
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
  activeQueue?: string;
  covers?: Record<string, string>;
  /** 手动插播的曲目路径（`playNext` 顺序即插播顺序）。 */
  playNext?: string[];
  /** 预生成的随机播放顺序，独立队列窗口据此复现「接下来播放」。 */
  shuffleOrder?: string[];
}

export const MUSIC_STATE_KEY = "lunac.music.state";

export const DEFAULT_PLAYBACK: PlaybackState = {
  path: "",
  title: "",
  positionMs: 0,
  // 0.56 of the slider = unity gain on the non-linear curve
  // (`lunac-core::player::slider_to_gain`, 3.16 × 0.56² ≈ 0.99), so a fresh install
  // sounds exactly as loud as before while 56%–100% is the loudness push region.
  volume: 0.56,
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

/** Monospace console timecode: 01:24. */
export function formatTimecode(durationMs: number | undefined): string {
  if (!durationMs || durationMs < 0) {
    return "00:00";
  }
  const total = Math.floor(durationMs / 1000);
  return `${String(Math.floor(total / 60)).padStart(2, "0")}:${String(total % 60).padStart(2, "0")}`;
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

export interface UpcomingQueueOptions {
  tracks: readonly MusicTrack[];
  currentPath: string | null;
  mode: PlayMode;
  playNext: readonly string[];
  shuffleOrder: readonly string[];
}

export interface UpcomingQueue {
  current: MusicTrack | null;
  manualNext: MusicTrack[];
  upcoming: MusicTrack[];
  modeNote?: string;
}

export const REPEAT_ONE_QUEUE_NOTE = "单曲循环中：播完后重复当前曲目";

/**
 * Fisher-Yates 洗牌，产出整张歌单的确定性随机顺序。
 *
 * 随机序列在「切到随机 / 歌单变化 / 随机下点播某首」时预生成一次，队列弹窗与
 * 「下一首」都读同一份顺序，所见即所得。`currentPath` 若在歌单中会被固定到
 * 下标 0，其余曲目随机排在其后。
 */
export function buildShuffleOrder(
  tracks: readonly MusicTrack[],
  currentPath?: string | null,
  rng: () => number = Math.random,
): string[] {
  const paths = tracks.map((track) => track.path);
  const roll = () => {
    const value = rng();
    return Number.isFinite(value) ? Math.min(Math.max(value, 0), 0.999999) : 0;
  };
  for (let index = paths.length - 1; index > 0; index -= 1) {
    const swap = Math.floor(roll() * (index + 1));
    const held = paths[index];
    paths[index] = paths[swap];
    paths[swap] = held;
  }
  const pinned = typeof currentPath === "string" ? currentPath : "";
  if (pinned && paths.includes(pinned)) {
    return [pinned, ...paths.filter((path) => path !== pinned)];
  }
  return paths;
}

/**
 * 按当前播放模式推导真实播放队列：正在播放 / 手动插播 / 接下来播放。
 *
 * 纯函数：弹窗与独立队列窗口共用同一份结果，避免两处各算一遍。
 */
export function buildUpcomingQueue(options: UpcomingQueueOptions): UpcomingQueue {
  const { tracks, currentPath, mode, playNext, shuffleOrder } = options;
  const byPath = new Map(tracks.map((track) => [track.path, track] as const));
  const pathOf = (path: string): MusicTrack =>
    byPath.get(path) ?? { path, title: trackTitleFromPath(path) };
  const current = currentPath ? (byPath.get(currentPath) ?? null) : null;
  const manualNext = playNext.map(pathOf);
  const manualPaths = new Set(manualNext.map((track) => track.path));
  const rest = (paths: readonly string[]) =>
    paths.filter((path) => !manualPaths.has(path)).map(pathOf);

  if (mode === "repeat_one") {
    return { current, manualNext, upcoming: [], modeNote: REPEAT_ONE_QUEUE_NOTE };
  }

  if (mode === "shuffle") {
    const order = shuffleOrder.length > 0 ? [...shuffleOrder] : tracks.map((track) => track.path);
    const cursor = currentPath ? order.indexOf(currentPath) : -1;
    const tail = cursor >= 0 ? order.slice(cursor + 1) : order;
    return {
      current,
      manualNext,
      upcoming: rest(tail.filter((path) => path !== currentPath)),
    };
  }

  const index = currentPath ? tracks.findIndex((track) => track.path === currentPath) : -1;
  if (index < 0) {
    // 当前曲目不在歌单里（尚未起播 / 换了歌单）：整张歌单都还在前面等着播。
    return { current, manualNext, upcoming: rest(tracks.map((track) => track.path)) };
  }
  const after = tracks.slice(index + 1).map((track) => track.path);
  if (mode === "repeat_all") {
    const head = tracks.slice(0, index).map((track) => track.path);
    return { current, manualNext, upcoming: rest([...after, ...head]) };
  }
  // `off`（顺序播放）：放完当前歌单的剩余曲目即停，不回卷。
  return { current, manualNext, upcoming: rest(after) };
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
    activeQueue: state.activeQueue ?? "",
    covers: state.covers ?? {},
    playNext: state.playNext ?? [],
    shuffleOrder: state.shuffleOrder ?? [],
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
    const covers =
      record.covers && typeof record.covers === "object" && !Array.isArray(record.covers)
        ? record.covers
        : {};
    const pathList = (value: unknown): string[] =>
      Array.isArray(value)
        ? value.filter((item): item is string => typeof item === "string" && item.length > 0)
        : [];
    return {
      playback: typeof record.playback === "object" ? record.playback ?? {} : {},
      spotify: typeof record.spotify === "object" ? record.spotify ?? {} : {},
      queues: Array.isArray(record.queues) ? record.queues : [],
      activeQueue: typeof record.activeQueue === "string" ? record.activeQueue : "",
      covers,
      playNext: pathList(record.playNext),
      shuffleOrder: pathList(record.shuffleOrder),
    };
  } catch {
    return null;
  }
}

export function loadPersisted(storageKey: string | null): PersistedMusicState | null {
  if (!storageKey || typeof window === "undefined") {
    return null;
  }
  try {
    return decodeMusicState(window.localStorage.getItem(storageKey));
  } catch {
    return null;
  }
}

export const MODE_ORDER: PlayMode[] = ["off", "shuffle", "repeat_all", "repeat_one"];
export const MODE_LABEL: Record<PlayMode, string> = {
  off: "顺序",
  shuffle: "随机",
  repeat_all: "列表循环",
  repeat_one: "单曲循环",
};

export const SOURCE_TABS: ReadonlyArray<{ id: MusicSource; label: string }> = [
  { id: "local", label: "本地" },
  { id: "tuning", label: "调音" },
  { id: "spotify", label: "Spotify" },
];

export function nextQueueName(queues: readonly MusicQueue[]): string {
  let index = 1;
  while (queues.some((queue) => queue.name === `歌单 ${index}`)) {
    index += 1;
  }
  return `歌单 ${index}`;
}

/** Playlist-less tracks use a synthetic id so covers still persist. */
export const ALL_TRACKS_COVER_KEY = "__all__";

export function trackTitleFromPath(path: string): string {
  const leaf = path.split(/[\\/]/).pop() ?? path;
  return leaf.replace(/\.[^.]+$/, "") || path;
}

export interface MusicDaemonState {
  library?: { roots?: string[]; tracks?: Array<{ path?: string }> };
  playback?: {
    path?: string;
    title?: string;
    positionMs?: number;
    volume?: number;
    mode?: PlayMode;
    queueId?: string;
  };
  spotify?: Partial<SpotifySession>;
  queues?: unknown;
  [key: string]: unknown;
}

/** Daemon-saved playlists, dropped when the shape is not a queue list. */
export function normalizeQueues(raw: unknown): MusicQueue[] {
  if (!Array.isArray(raw)) {
    return [];
  }
  const out: MusicQueue[] = [];
  for (const item of raw) {
    if (!item || typeof item !== "object") {
      continue;
    }
    const record = item as Partial<MusicQueue>;
    if (typeof record.id !== "string" || !record.id) {
      continue;
    }
    out.push({
      id: record.id,
      name: typeof record.name === "string" && record.name ? record.name : record.id,
      paths: Array.isArray(record.paths)
        ? record.paths.filter((path): path is string => typeof path === "string")
        : [],
      ...(typeof record.cover === "string" && record.cover ? { cover: record.cover } : {}),
      ...(typeof record.folder === "string" && record.folder ? { folder: record.folder } : {}),
    });
  }
  return out;
}


/** `POST /api/music/play` / `GET /api/music/player-status` payload. */
export interface DaemonPlaybackReply {
  ok?: boolean;
  data?: {
    path?: string;
    durationMs?: number;
    positionMs?: number;
    active?: boolean;
    playing?: boolean;
  };
}

/** One daemon library entry, as persisted by `POST /api/music/library`. */
export interface RawDaemonTrack {
  id?: unknown;
  path?: unknown;
  title?: unknown;
  artist?: unknown;
  album?: unknown;
  durationSec?: unknown;
  ext?: unknown;
  sizeBytes?: unknown;
}

/**
 * The daemon stores `{ id, path, title, artist, durationSec, ext, sizeBytes }`
 * while the window renders `MusicTrack`, so scanned files are converted here.
 */
export function mapDaemonTracks(raw: unknown): MusicTrack[] {
  if (!Array.isArray(raw)) {
    return [];
  }
  const out: MusicTrack[] = [];
  const seen = new Set<string>();
  for (const item of raw) {
    let path = "";
    let title = "";
    let artist: string | undefined;
    let album: string | undefined;
    let durationMs: number | undefined;
    if (typeof item === "string") {
      path = item;
    } else if (item && typeof item === "object") {
      const record = item as RawDaemonTrack;
      path = typeof record.path === "string" ? record.path : "";
      title = typeof record.title === "string" ? record.title : "";
      artist = typeof record.artist === "string" && record.artist ? record.artist : undefined;
      album = typeof record.album === "string" && record.album ? record.album : undefined;
      if (typeof record.durationSec === "number" && Number.isFinite(record.durationSec)) {
        durationMs = Math.max(0, Math.round(record.durationSec * 1000));
      }
    }
    if (!path || seen.has(path)) {
      continue;
    }
    seen.add(path);
    out.push({
      path,
      title: title || trackTitleFromPath(path),
      ...(artist ? { artist } : {}),
      ...(album ? { album } : {}),
      ...(durationMs === undefined ? {} : { durationMs }),
    });
  }
  return out;
}

/** `GET /api/music/state` keeps tracks under `state.library` or a bare `library`. */
export function daemonTracksFromState(res: unknown): MusicTrack[] {
  if (!res || typeof res !== "object") {
    return [];
  }
  const record = res as {
    state?: { library?: { tracks?: unknown } };
    library?: { tracks?: unknown };
  };
  return mapDaemonTracks(record.state?.library?.tracks ?? record.library?.tracks ?? []);
}

/** `POST /api/music/scan` answers `{ ok, count, tracks }` with the fresh library. */
export function daemonTracksFromScan(res: unknown): MusicTrack[] {
  if (!res || typeof res !== "object") {
    return [];
  }
  return mapDaemonTracks((res as { tracks?: unknown }).tracks);
}

/** Directory listing for `FilePickerModal`, served by the daemon fs core. */
export async function loadMusicPickerEntries(path: string): Promise<FilePickerListing> {
  return loadDaemonPickerEntries(path);
}

export const COVER_EXT = ["png", "jpg", "jpeg", "bmp", "webp", "gif", "ico"];

/** Preview data URL for a picked cover image; `file://` is the last resort. */
export async function loadCoverDataUrl(path: string): Promise<string> {
  const host = window.lunac as
    | { readFilePreview?: (p: string) => Promise<{ kind: string; content: string }> }
    | undefined;
  try {
    const preview = await host?.readFilePreview?.(path);
    if (preview?.content) {
      return preview.kind === "image" && /^data:/.test(preview.content)
        ? preview.content
        : preview.content;
    }
  } catch {
    // fall through to the plain file URL
  }
  const normalized = path.replace(/\\/g, "/");
  return /^[a-zA-Z]:\//.test(normalized) ? `file:///${normalized}` : `file://${normalized}`;
}

export function isCoverImage(entry: FilePickerEntry): boolean {
  const leaf = entry.name.split(/[\\/]/).pop() ?? entry.name;
  const index = leaf.lastIndexOf(".");
  if (index <= 0) {
    return false;
  }
  return COVER_EXT.includes(leaf.slice(index + 1).toLowerCase());
}

/* ------------------------------------------------------------------ */
/* Polar vinyl geometry                                                */
/* ------------------------------------------------------------------ */

export const VINYL_SPINDLE_RATIO = 0.05;
export const VINYL_COVER_RATIO = 0.3;

export type VinylZone = "spindle" | "cover" | "grooves";

export interface PolarRect {
  left: number;
  top: number;
  width: number;
  height: number;
}

/** Zone from the normalized radius: 0-5% spindle, 5-30% cover, 30%+ grooves. */
export function vinylZoneAt(ratio: number): VinylZone {
  const normalized = Number.isFinite(ratio) ? Math.max(0, ratio) : 0;
  if (normalized <= VINYL_SPINDLE_RATIO) {
    return "spindle";
  }
  if (normalized <= VINYL_COVER_RATIO) {
    return "cover";
  }
  return "grooves";
}

export function vinylZoneAtPoint(clientX: number, clientY: number, rect: PolarRect): VinylZone {
  const radius = Math.min(rect.width, rect.height) / 2;
  if (radius <= 0) {
    return "grooves";
  }
  const centerX = rect.left + rect.width / 2;
  const centerY = rect.top + rect.height / 2;
  const ratio = Math.hypot(clientX - centerX, clientY - centerY) / radius;
  return vinylZoneAt(ratio);
}

export const TRACKS_PER_SIDE = 12;

/** Liner-notes index: pure Arabic numerals, 1-based (`1`, `2`, `3`, ...). */
export function vinylTrackLabel(index: number): string {
  return String(Math.max(0, Math.floor(index)) + 1);
}

/* ------------------------------------------------------------------ */
/* Global ripple                                                       */
/* ------------------------------------------------------------------ */

export interface MusicRipple {
  id: number;
  x: number;
  y: number;
}

export const RIPPLE_LIFETIME_MS = 550;

/**
 * Volume drags POST at most once per this window: the daemon applies the gain
 * per sample anyway, and one request per pixel made each move re-lock the
 * player session.
 */
export const VOLUME_POST_DELAY_MS = 120;

/** How close the polled position must be to our seek target to trust it again. */
export const SEEK_SETTLE_MS = 1_500;
/**
 * 播放中进度落盘的节流间隔。以前 `positionMs` 每 500ms 变一次就整包写一次
 * `localStorage`，磁盘写入长期跑在 0.1 MB/s；现在只每 10s 补写一次，暂停 /
 * 关键字段变化 / `beforeunload` 时立即落盘。
 */
export const POSITION_PERSIST_MS = 10_000;

export const RIPPLE_SUPPRESS_SELECTOR =
  ".lunac-music__track, button, a, input, label, textarea, select, [role='button'], [data-no-ripple='true']";

export function suppressesRipple(target: EventTarget | null): boolean {
  if (typeof Element === "undefined" || !(target instanceof Element)) {
    return false;
  }
  return Boolean(target.closest(RIPPLE_SUPPRESS_SELECTOR));
}

/* ------------------------------------------------------------------ */
/* Vintage vector icons                                                */
/* ------------------------------------------------------------------ */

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
  onRefresh?: () => void;
  /** Adds a library folder; the picker itself is MusicWindow's own modal. */
  onAddFolder?: (path: string) => void;
  pinned?: boolean;
  onTogglePin?: () => void;
  onMinimize?: () => void;
  onClose?: () => void;
}

export interface MusicPlaylist {
  id: string;
  name: string;
  paths: string[];
  cover?: string;
}

export interface ContextMenuState {
  x: number;
  y: number;
  track: MusicTrack;
}

export interface PlaylistMenuState {
  x: number;
  y: number;
  playlistId: string;
}

/** Where the 添加到歌单 submenu of the track context menu is anchored. */
export interface AddToPlaylistMenuState {
  x: number;
  y: number;
  query: string;
}

