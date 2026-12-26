/**
 * Music window (EM-18, "Vintage Vinyl & Frosted Glass"): local + online
 * tracks, Spotify sheet, playlists, lyrics and a persisted now-playing state.
 *
 * The centrepiece is a polar hit-tested vinyl record: the inner spindle is
 * inert, the cover disc edits the playlist artwork and the outer grooves
 * toggle the liner-notes tracklist. A brushed-silver tonearm parks whenever the
 * tracklist is open and drops back onto the record when playback resumes.
 */

import {
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";

import tonearmUrl from "../../assets/music-tonearm.webp";
import {
  daemonFetchBytes,
  daemonGetJson,
  daemonPostJson,
  loadDaemonPickerEntries,
  pauseDaemonMusic,
} from "../../api/daemonBridge";
import vinylCenterUrl from "../../assets/music-vinyl-center.webp";
import { useTuningApi } from "../../api/tuningClient";
import { WindowHeader } from "../../components/WindowHeader";
import "../../styles/music.css";
import { miniPlayerSize } from "../../../shared/musicLayout";
import { themeStore } from "../../stores/themeStore";
import {
  FilePickerModal,
  type FilePickerEntry,
  type FilePickerListing,
} from "../chat/FilePickerModal";
import { AddFolderModeModal, type AddFolderMode } from "./AddFolderModeModal";
import { AddToPlaylistsModal } from "./AddToPlaylistsModal";
import {
  daemonFileRoute,
  estimateLufs,
  loudnessGain,
  readCachedLufs,
  readLoudnessMode,
  writeCachedLufs,
  type LoudnessMode,
} from "./localLoudness";
import {
  PlaylistEditorModal,
  type PlaylistEditorValue,
} from "./PlaylistEditorModal";
import { TuningWindow } from "./TuningWindow";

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

const SOURCE_TABS: ReadonlyArray<{ id: MusicSource; label: string }> = [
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

interface MusicDaemonState {
  library?: { roots?: string[]; tracks?: Array<{ path?: string }> };
  playback?: { mode?: PlayMode };
  queues?: unknown;
  [key: string]: unknown;
}

/** Daemon-saved playlists, dropped when the shape is not a queue list. */
function normalizeQueues(raw: unknown): MusicQueue[] {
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
interface DaemonPlaybackReply {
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
interface RawDaemonTrack {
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
function daemonTracksFromState(res: unknown): MusicTrack[] {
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
function daemonTracksFromScan(res: unknown): MusicTrack[] {
  if (!res || typeof res !== "object") {
    return [];
  }
  return mapDaemonTracks((res as { tracks?: unknown }).tracks);
}

/** Directory listing for `FilePickerModal`, served by the daemon fs core. */
export async function loadMusicPickerEntries(path: string): Promise<FilePickerListing> {
  return loadDaemonPickerEntries(path);
}

const COVER_EXT = ["png", "jpg", "jpeg", "bmp", "webp", "gif", "ico"];

/** Preview data URL for a picked cover image; `file://` is the last resort. */
async function loadCoverDataUrl(path: string): Promise<string> {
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

function isCoverImage(entry: FilePickerEntry): boolean {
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
const VOLUME_POST_DELAY_MS = 120;

/** How close the polled position must be to our seek target to trust it again. */
const SEEK_SETTLE_MS = 1_500;
/**
 * 播放中进度落盘的节流间隔。以前 `positionMs` 每 500ms 变一次就整包写一次
 * `localStorage`，磁盘写入长期跑在 0.1 MB/s；现在只每 10s 补写一次，暂停 /
 * 关键字段变化 / `beforeunload` 时立即落盘。
 */
const POSITION_PERSIST_MS = 10_000;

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

const ICON_PROPS = {
  className: "lunac-music__icon",
  viewBox: "0 0 24 24",
  fill: "none",
  stroke: "currentColor",
  strokeWidth: 1.6,
  strokeLinecap: "round",
  strokeLinejoin: "round",
  "aria-hidden": true,
} as const;

function IconSequence() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M4 6h11M4 12h11M4 18h7" />
      <path d="M17 9l3 3-3 3" />
    </svg>
  );
}

function IconShuffle() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M3 7h3l4 5 4-5h3" />
      <path d="M17 4l3 3-3 3" />
      <path d="M3 17h3l4-5 4 5h3" />
      <path d="M17 14l3 3-3 3" />
    </svg>
  );
}

function IconRepeat() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M4 9V8a3 3 0 0 1 3-3h10" />
      <path d="M14 2l3 3-3 3" />
      <path d="M20 15v1a3 3 0 0 1-3 3H7" />
      <path d="M10 22l-3-3 3-3" />
    </svg>
  );
}

function IconRepeatOne() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M4 9V8a3 3 0 0 1 3-3h10" />
      <path d="M14 2l3 3-3 3" />
      <path d="M20 15v1a3 3 0 0 1-3 3H7" />
      <path d="M10 22l-3-3 3-3" />
      <path d="M12 10v4" />
    </svg>
  );
}

function IconPrevious() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M6 5v14" />
      <path d="M19 5l-9 7 9 7z" />
    </svg>
  );
}

function IconNext() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M18 5v14" />
      <path d="M5 5l9 7-9 7z" />
    </svg>
  );
}

function IconPlay() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M8 5l11 7-11 7z" fill="currentColor" />
    </svg>
  );
}

function IconPause() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M9 5v14M15 5v14" strokeWidth={2.4} />
    </svg>
  );
}

function IconStop() {
  return (
    <svg {...ICON_PROPS}>
      <rect x="7" y="7" width="10" height="10" rx="1" />
    </svg>
  );
}

function IconVolume() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M4 10v4h3l4 3V7l-4 3z" />
      <path d="M15 9a4 4 0 0 1 0 6" />
      <path d="M17.5 6.5a7.5 7.5 0 0 1 0 11" />
    </svg>
  );
}

function IconLyrics() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M5 6h14M5 11h10M5 16h7" />
      <path d="M16 16l2 2 3-4" />
    </svg>
  );
}

function IconQueue() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M4 6h10M4 11h10M4 16h7" />
      <path d="M17 13v6" />
      <circle cx="19" cy="18" r="2" />
    </svg>
  );
}

function IconHeart() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M12 20s-7-4.4-7-9.5A3.9 3.9 0 0 1 12 7.6 3.9 3.9 0 0 1 19 10.5C19 15.6 12 20 12 20z" />
    </svg>
  );
}

function IconMute() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M4 10v4h3l4 3V7l-4 3z" />
      <path d="M15.5 9.5l5 5M20.5 9.5l-5 5" />
    </svg>
  );
}

function IconMini() {
  return (
    <svg {...ICON_PROPS}>
      <rect x="3" y="6" width="18" height="12" rx="2" />
      <path d="M3 15h18" />
      <circle cx="8" cy="17.5" r="1.4" />
    </svg>
  );
}

function IconClose() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M6 6l12 12M18 6L6 18" />
    </svg>
  );
}

function IconPin() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M9 4h6l-1 6 3 3H7l3-3z" />
      <path d="M12 13v7" />
    </svg>
  );
}

function IconMinimize() {
  return (
    <svg {...ICON_PROPS}>
      <path d="M5 12h14" />
    </svg>
  );
}

/* ------------------------------------------------------------------ */
/* Component                                                           */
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

interface MusicPlaylist {
  id: string;
  name: string;
  paths: string[];
  cover?: string;
}

interface ContextMenuState {
  x: number;
  y: number;
  track: MusicTrack;
}

interface PlaylistMenuState {
  x: number;
  y: number;
  playlistId: string;
}

/** Where the 添加到歌单 submenu of the track context menu is anchored. */
interface AddToPlaylistMenuState {
  x: number;
  y: number;
  query: string;
}

export function MusicWindow({
  tracks,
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
  onRefresh,
  onAddFolder,
  pinned = false,
  onTogglePin,
  onMinimize,
  onClose,
}: MusicWindowProps) {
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
  const [documentHidden, setDocumentHidden] = useState(
    () => typeof document !== "undefined" && document.hidden,
  );
  useEffect(() => {
    const onVisibility = () => setDocumentHidden(document.hidden);
    document.addEventListener("visibilitychange", onVisibility);
    return () => document.removeEventListener("visibilitychange", onVisibility);
  }, []);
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
      // The daemon owns playback state too: restore the play mode (when the
      // window is uncontrolled) so a restart keeps 随机 / 单曲循环.
      const daemonMode = (res as unknown as { state?: MusicDaemonState }).state?.playback?.mode;
      if (!onPlaybackChange && daemonMode && MODE_ORDER.includes(daemonMode)) {
        setPlaybackState((current) => ({ ...current, mode: daemonMode }));
      }
      if (scanned.length > 0) {
        return scanned;
      }
    } catch {
      // the daemon may be unreachable; fall back to an explicit scan
    }
    try {
      // `POST /api/music/scan` answers `{ ok, count, tracks }` with the
      // fresh library, so the picker and the refresh button need no extra hop.
      const scanned = daemonTracksFromScan(await daemonPostJson("/api/music/scan", {}));
      if (scanned.length > 0) {
        setDaemonTracks(scanned);
        return scanned;
      }
    } catch {
      // keep whatever the library already had
    }
    return [];
  };

  useEffect(() => {
    if (tracks !== undefined) {
      return;
    }
    void loadDaemonLibrary();
    // Only the uncontrolled mount needs the initial daemon read; later
    // refreshes are pulled explicitly by the picker and the refresh button.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tracks === undefined]);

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
    if (!documentHidden) {
      flush();
    }
    window.addEventListener("beforeunload", flush);
    return () => window.removeEventListener("beforeunload", flush);
  }, [
    activeQueue,
    covers,
    documentHidden,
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
    if (!storageKey || !playbackState.playing || documentHidden) {
      return;
    }
    const timer = window.setInterval(() => {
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
  }, [documentHidden, playbackState.playing, storageKey]);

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
    if (onPlaybackChange || documentHidden) {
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
  }, [documentHidden, onPlaybackChange]);

  /**
   * 音乐插件被真正隐藏/关闭（关闭按钮 / toggle / OS close）时让 daemon 停播。
   *
   * 主进程的 `onHidden` 钩子已经在关窗时打过一枪 `POST /api/music/pause`；这里
   * 再补一条渲染层保险（订阅主进程的 `window:visibility` 推送），并顺手把本地
   * UI 状态落到「已暂停」，避免下次打开看到假的「正在播放」。
   *
   * 注意：**只认主进程的显隐推送**，绝不监听 `document.hidden` /
   * `visibilitychange` —— 最小化（`win.minimize()`）也会把文档标成 hidden，
   * 那样会把正在播放的音乐一起掐掉；最小化必须继续播放。
   */
  useEffect(() => {
    if (onPlaybackChange) {
      return;
    }
    const unsubscribe = window.lunac?.onWindowVisibility?.((payload) => {
      if (payload?.kind !== "music" || payload.visible !== false) {
        return;
      }
      void pauseDaemonMusic();
      setPlaybackState((current) =>
        current.playing ? { ...current, playing: false } : current,
      );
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
    if (onPlaybackChange || documentHidden || !playbackState.playing || !playbackState.path) {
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
  }, [documentHidden, onPlaybackChange, playbackState.path, playbackState.playing]);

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

  return (
    <section
      className="lunac-music"
      aria-label="音乐"
      data-mini={miniPlayer ? "true" : "false"}
      data-hidden={documentHidden ? "true" : "false"}
      data-window-hidden={documentHidden ? "true" : "false"}
      onPointerDown={spawnRipple}
    >
      <div
        className="lunac-music__backdrop"
        aria-hidden="true"
        style={
          backgroundImage
            ? {
                backgroundImage: `url("${backgroundImage}")`,
                filter: `blur(${backgroundBlur}px)`,
                opacity: backgroundOpacity,
              }
            : undefined
        }
      />
      <div className="lunac-music__frost" aria-hidden="true" />
      {ripples.map((ripple) => (
        <span
          key={ripple.id}
          className="lunac-music__ripple"
          aria-hidden="true"
          style={{ left: ripple.x, top: ripple.y }}
        />
      ))}

      {!miniPlayer ? (
        <WindowHeader
          pinned={pinned}
          onTogglePin={onTogglePin}
          onMinimize={onMinimize}
          onClose={onClose}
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
                    aria-selected={source === id}
                    data-active={source === id ? "true" : "false"}
                    onClick={() => setSource(id)}
                  >
                    {label}
                  </button>
                ))}
              </div>
            </>
          }
        />
      ) : null}

      {miniPlayer ? (
        <div className="lunac-music__mini" data-testid="music-mini-player" data-shape="square">
          <div
            className="lunac-music__mini-winbar"
            role="group"
            aria-label="窗口控制"
            data-side="left"
          >
            <button
              type="button"
              aria-label="退出迷你播放器"
              onClick={toggleMiniPlayer}
            >
              <IconMini />
            </button>
            <button
              type="button"
              aria-label={pinned ? "取消置顶" : "置顶"}
              aria-pressed={pinned}
              onClick={onTogglePin}
            >
              <IconPin />
            </button>
          </div>
          <span className="lunac-music__mini-drag" aria-hidden="true" />
          <div
            className="lunac-music__mini-winbar"
            role="group"
            aria-label="窗口按钮"
            data-side="right"
          >
            <button type="button" aria-label="最小化" onClick={minimizeMusicWindow}>
              <IconMinimize />
            </button>
            <button type="button" aria-label="关闭" onClick={closeMusicWindow}>
              <IconClose />
            </button>
          </div>

          <div className="lunac-music__mini-cover">
            <div
              className="lunac-music__mini-vinyl"
              data-spinning={playbackState.playing ? "true" : "false"}
            >
              <img src={activeCover} alt="" draggable={false} />
              <span className="lunac-music__mini-spindle" aria-hidden="true" />
            </div>
            <div
              className="lunac-music__mini-overlay"
              role="group"
              aria-label="小窗播控"
            >
              <button
                type="button"
                aria-label="静音"
                aria-pressed={playbackState.volume <= 0}
                onClick={toggleMute}
              >
                <IconMute />
              </button>
              <button
                type="button"
                aria-label="随机播放"
                aria-pressed={playbackState.mode === "shuffle"}
                onClick={cycleMode}
              >
                <IconShuffle />
              </button>
              <button type="button" aria-label="上一首" onClick={() => stepTrack(-1)}>
                <IconPrevious />
              </button>
              <button
                type="button"
                className="lunac-music__play"
                aria-label={playbackState.playing ? "暂停" : "播放"}
                onClick={togglePlaying}
              >
                {playbackState.playing ? <IconPause /> : <IconPlay />}
              </button>
              <button type="button" aria-label="下一首" onClick={() => stepTrack(1)}>
                <IconNext />
              </button>
              <button
                type="button"
                aria-label="循环模式"
                aria-pressed={playbackState.mode === "repeat_all" || playbackState.mode === "repeat_one"}
                onClick={cycleMode}
              >
                {playbackState.mode === "repeat_one" ? <IconRepeatOne /> : <IconRepeat />}
              </button>
            </div>
          </div>

          <div className="lunac-music__mini-main">
            <div className="lunac-music__mini-progress" data-scrub={scrubPositionMs !== null ? "true" : "false"}>
              <span className="lunac-music__mini-time" data-testid="mini-time-elapsed">
                {formatTimecode(Math.min(scrubPositionMs ?? playbackState.positionMs, Math.max(1, durationMs)))}
              </span>
              <input
                className="lunac-music__progress"
                aria-label="小窗播放进度"
                type="range"
                min={0}
                max={Math.max(1, durationMs)}
                value={Math.min(scrubPositionMs ?? playbackState.positionMs, Math.max(1, durationMs))}
                onChange={(event) => setScrubPositionMs(Number(event.target.value))}
                onPointerUp={commitScrub}
                onPointerCancel={commitScrub}
                onKeyUp={commitScrub}
                onBlur={commitScrub}
              />
              <span className="lunac-music__mini-time" data-testid="mini-time-total">
                {formatTimecode(durationMs)}
              </span>
            </div>
            <div className="lunac-music__mini-lyrics" aria-label="歌词">
              <span className="lunac-music__mini-lyric-current" data-testid="mini-lyric-current">
                {currentLyric?.text ?? (playbackState.title || "未在播放")}
              </span>
              <span className="lunac-music__mini-lyric-next" data-testid="mini-lyric-next">
                {nextLyric?.text ?? ""}
              </span>
            </div>
            <div className="lunac-music__mini-foot">
              <span className="lunac-music__mini-foot-text">
                <span className="lunac-music__mini-title" data-testid="mini-track-title">
                  {playbackState.title || "未在播放"}
                </span>
                <span className="lunac-music__mini-artist" data-testid="mini-track-artist">
                  {nowTrack?.artist ?? "Lunac 唱片机"}
                </span>
              </span>
              <span className="lunac-music__mini-foot-actions" role="group" aria-label="快捷操作">
                <button type="button" aria-label="添加到歌单" onClick={openAddToPlaylists}>
                  <IconHeart />
                </button>
                <button type="button" aria-label="播放队列" onClick={openQueue}>
                  <IconQueue />
                </button>
              </span>
            </div>
          </div>
        </div>
      ) : source === "tuning" ? (
        <div className="lunac-music__tuning" data-testid="music-tuning">
          <TuningWindow
            api={tuningApi}
            autoConnect={false}
            embedded
            onClose={() => setSource("local")}
          />
        </div>
      ) : source === "spotify" ? (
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
      ) : (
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
      )}

      {!miniPlayer ? (
        <footer className="lunac-music__nowbar" aria-label="播放控制">
          <div
            className="lunac-music__progress-wrap"
            data-scrub={scrubPositionMs !== null ? "true" : "false"}
          >
            <input
              className="lunac-music__progress"
              aria-label="播放进度"
              type="range"
              min={0}
              max={Math.max(1, durationMs)}
              value={Math.min(
                scrubPositionMs ?? playbackState.positionMs,
                Math.max(1, durationMs),
              )}
              onChange={(event) => setScrubPositionMs(Number(event.target.value))}
              onPointerUp={commitScrub}
              onPointerCancel={commitScrub}
              onKeyUp={commitScrub}
              onBlur={commitScrub}
            />
          </div>
          <div className="lunac-music__now">
            <span
              className="lunac-music__now-cover"
              aria-hidden="true"
              style={{ backgroundImage: `url("${activeCover}")` }}
            />
            <span className="lunac-music__now-text">
              <span className="lunac-music__now-title">{playbackState.title || "未在播放"}</span>
              <span className="lunac-music__now-artist">
                {nowTrack?.artist ?? "Lunac 唱片机"}
              </span>
              <span className="lunac-music__timecode">
                {formatTimecode(playbackState.positionMs)} / {formatTimecode(durationMs)}
              </span>
            </span>
          </div>

          <div className="lunac-music__transport">
            <button
              type="button"
              className="lunac-music__ctl"
              aria-label="播放模式"
              title={`播放模式：${MODE_LABEL[playbackState.mode]}`}
              onClick={cycleMode}
            >
              {playbackState.mode === "shuffle" ? (
                <IconShuffle />
              ) : playbackState.mode === "repeat_one" ? (
                <IconRepeatOne />
              ) : playbackState.mode === "repeat_all" ? (
                <IconRepeat />
              ) : (
                <IconSequence />
              )}
              <span className="lunac-music__mode-label">{MODE_LABEL[playbackState.mode]}</span>
            </button>
            <button type="button" className="lunac-music__ctl" aria-label="上一首" onClick={() => stepTrack(-1)}>
              <IconPrevious />
            </button>
            <button
              type="button"
              className="lunac-music__play"
              aria-label={playbackState.playing ? "暂停" : "播放"}
              onClick={togglePlaying}
            >
              {playbackState.playing ? <IconPause /> : <IconPlay />}
            </button>
            <button type="button" className="lunac-music__ctl" aria-label="下一首" onClick={() => stepTrack(1)}>
              <IconNext />
            </button>
            <button type="button" className="lunac-music__ctl" aria-label="停止" onClick={stop}>
              <IconStop />
            </button>
          </div>

          <div className="lunac-music__aux">
            {/*
              底栏只留「静音按钮 + 单音量滑块」：响度平衡由后端默认常开，不再
              摆一排 关 / 标准 / 响亮 按钮。扬声器图标点一下静音并记住原音量，
              再点一下恢复。
            */}
            <button
              type="button"
              className="lunac-music__volume-icon"
              aria-label={playbackState.volume > 0 ? "静音" : "取消静音"}
              aria-pressed={playbackState.volume <= 0}
              data-muted={playbackState.volume <= 0 ? "true" : "false"}
              onClick={toggleMute}
            >
              {playbackState.volume > 0 ? <IconVolume /> : <IconMute />}
            </button>
            <input
              className="lunac-music__volume"
              aria-label="音量"
              type="range"
              min={0}
              max={1}
              step={0.01}
              value={playbackState.volume}
              onChange={(event) => changeVolume(Number(event.target.value))}
            />
            <button
              type="button"
              className="lunac-music__ctl"
              aria-label="歌词"
              aria-pressed={showLyrics}
              onClick={() => setShowLyrics((value) => !value)}
            >
              <IconLyrics />
            </button>
            <button
              type="button"
              className="lunac-music__ctl"
              aria-label="播放队列"
              aria-pressed={queueOpen}
              onClick={openQueue}
            >
              <IconQueue />
            </button>
            <button
              type="button"
              className="lunac-music__ctl"
              aria-label="迷你播放器"
              onClick={toggleMiniPlayer}
            >
              <IconMini />
            </button>
          </div>
        </footer>
      ) : null}

      {queueOpen && !miniPlayer ? (
        <aside className="lunac-music__queue-popover" aria-label="播放队列">
          <header className="lunac-music__queue-head">
            <span>播放队列</span>
            <button
              type="button"
              className="lunac-music__liner-btn"
              title="清空手动插播"
              onClick={clearQueue}
            >
              清空
            </button>
            <button
              type="button"
              className="lunac-music__queue-close"
              aria-label="关闭播放队列"
              onClick={() => setQueueOpen(false)}
            >
              <IconClose />
            </button>
          </header>
          {!upcomingQueue.current &&
          upcomingQueue.manualNext.length === 0 &&
          upcomingQueue.upcoming.length === 0 ? (
            <p className="lunac-music__queue-empty">队列为空，右键曲目即可加入。</p>
          ) : (
            <div className="lunac-music__queue-sections">
              {upcomingQueue.current ? (
                <section className="lunac-music__queue-section" aria-label="正在播放">
                  <h4 className="lunac-music__queue-kicker">正在播放</h4>
                  <ul className="lunac-music__queue-list">
                    <li
                      className="lunac-music__queue-row"
                      data-active="true"
                      key={`current:${upcomingQueue.current.path}`}
                    >
                      <span className="lunac-music__queue-index">●</span>
                      <span className="lunac-music__queue-title">
                        {upcomingQueue.current.title}
                      </span>
                    </li>
                  </ul>
                </section>
              ) : null}

              {upcomingQueue.manualNext.length > 0 ? (
                <section className="lunac-music__queue-section" aria-label="手动插播">
                  <h4 className="lunac-music__queue-kicker">手动插播</h4>
                  <ul className="lunac-music__queue-list">
                    {upcomingQueue.manualNext.map((track, index) => (
                      <li
                        key={`manual:${index}:${track.path}`}
                        className="lunac-music__queue-row"
                        data-active={playbackState.path === track.path ? "true" : "false"}
                      >
                        <button
                          type="button"
                          className="lunac-music__queue-title"
                          onClick={() => playTrack(track)}
                        >
                          {track.title}
                        </button>
                        <button
                          type="button"
                          className="lunac-music__queue-remove"
                          aria-label={`移出手动插播 ${track.title}`}
                          onClick={() => removeManualNext(track)}
                        >
                          <IconClose />
                        </button>
                      </li>
                    ))}
                  </ul>
                </section>
              ) : null}

              <section className="lunac-music__queue-section" aria-label="接下来播放">
                <h4 className="lunac-music__queue-kicker">接下来播放</h4>
                {upcomingQueue.modeNote ? (
                  <p className="lunac-music__queue-empty">{upcomingQueue.modeNote}</p>
                ) : null}
                <ul className="lunac-music__queue-list">
                  {upcomingQueue.upcoming.map((track, index) => (
                    <li
                      key={`upcoming:${index}:${track.path}`}
                      className="lunac-music__queue-row"
                      data-active={playbackState.path === track.path ? "true" : "false"}
                    >
                      <span className="lunac-music__queue-index">{vinylTrackLabel(index)}</span>
                      <button
                        type="button"
                        className="lunac-music__queue-title"
                        onClick={() => playTrack(track)}
                      >
                        {track.title}
                      </button>
                    </li>
                  ))}
                </ul>
              </section>
            </div>
          )}
        </aside>
      ) : null}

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

      <FilePickerModal
        open={folderPickerOpen}
        title="添加歌曲"
        initialPath={musicFolderPath}
        loadEntries={loadMusicPickerEntries}
        directoryMode
        allowFolders
        hideChooseCurrentButton
        primaryActionLabel="添加"
        multiSelect={false}
        onClose={() => setFolderPickerOpen(false)}
        onAttach={(entries) => pickMusicFolder(entries[0])}
      />
      <FilePickerModal
        open={coverPickerOpen}
        title="选择歌单封面"
        initialPath={musicFolderPath}
        loadEntries={loadMusicPickerEntries}
        directoryMode={false}
        multiSelect={false}
        allowFolders={false}
        pickMode="file"
        onClose={() => setCoverPickerOpen(false)}
        onAttach={(entries) => pickCoverImage(entries.find(isCoverImage) ?? entries[0])}
      />
      <FilePickerModal
        open={editorFolderPickerOpen}
        title="选择歌曲目录"
        initialPath={editingPlaylist?.folder || musicFolderPath}
        loadEntries={loadMusicPickerEntries}
        directoryMode
        allowFolders
        hideChooseCurrentButton
        primaryActionLabel="添加"
        multiSelect={false}
        onClose={() => setEditorFolderPickerOpen(false)}
        onAttach={(entries) => pickEditorFolder(entries[0])}
      />
      <AddFolderModeModal
        open={addFolderModeOpen}
        folderPath={pendingAddFolder}
        onPick={applyAddFolderMode}
        onClose={() => {
          setAddFolderModeOpen(false);
          setPendingAddFolder("");
        }}
      />
      <AddToPlaylistsModal
        open={addToPlaylistsOpen}
        trackPaths={selectedEditPaths}
        playlists={queueList}
        defaultCover={vinylCenterUrl}
        onConfirm={confirmAddToPlaylists}
        onClose={() => setAddToPlaylistsOpen(false)}
      />
      <PlaylistEditorModal
        open={editingPlaylist !== null}
        playlist={editingPlaylist}
        allTracks={library}
        defaultCover={vinylCenterUrl}
        isAllLibrary={editingAllLibrary}
        onPickCover={() => setCoverPickerOpen(true)}
        onPickFolder={() => setEditorFolderPickerOpen(true)}
        onSave={savePlaylistDraft}
        onClose={() => {
          setEditingPlaylist(null);
          setEditingAllLibrary(false);
        }}
      />
    </section>
  );
}

export { miniPlayerSize };
