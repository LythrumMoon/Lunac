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

import tonearmUrl from "../../assets/music-tonearm.png";
import vinylCenterUrl from "../../assets/music-vinyl-center.png";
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
import { TuningWindow } from "./TuningWindow";

export type PlayMode = "off" | "shuffle" | "repeat_all" | "repeat_one";
export type MusicSource = "local" | "online" | "tuning" | "spotify";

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
  cover?: string;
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
    return {
      playback: typeof record.playback === "object" ? record.playback ?? {} : {},
      spotify: typeof record.spotify === "object" ? record.spotify ?? {} : {},
      queues: Array.isArray(record.queues) ? record.queues : [],
      activeQueue: typeof record.activeQueue === "string" ? record.activeQueue : "",
      covers,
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

/* ------------------------------------------------------------------ */
/* Custom picker bridge                                                */
/* ------------------------------------------------------------------ */

interface PickerDaemonResponse {
  ok?: boolean;
  path?: string;
  parent?: string | null;
  entries?: Array<{ name?: string; path?: string; isDir?: boolean; size?: number }>;
  quick?: Array<{ label?: string; path?: string }>;
  [key: string]: unknown;
}

async function pickerGetJson(
  route: string,
): Promise<PickerDaemonResponse> {
  const host = window.lunac as
    | { getJson?: <T>(route: string) => Promise<T> }
    | undefined;
  if (host?.getJson) {
    const result = await host.getJson<PickerDaemonResponse>(route);
    return result ?? {};
  }
  const response = await fetch(route);
  if (!response.ok) {
    throw new Error(`HTTP ${response.status}`);
  }
  return (await response.json()) as PickerDaemonResponse;
}

interface MusicDaemonState {
  library?: { roots?: string[]; tracks?: Array<{ path?: string }> };
  [key: string]: unknown;
}

/**
 * `POST /api/music/library` patches the persisted library section, so the
 * picked folder becomes a root without depending on the router wiring.
 */
async function addMusicLibraryRoot(roots: string[]): Promise<void> {
  const host = window.lunac as
    | { postJson?: <T>(route: string, body: unknown) => Promise<T> }
    | undefined;
  const body = { roots };
  if (host?.postJson) {
    await host.postJson("/api/music/library", body);
    return;
  }
  const response = await fetch("/api/music/library", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!response.ok) {
    throw new Error(`HTTP ${response.status}`);
  }
  await response.json().catch(() => undefined);
}

/** The persisted library roots, so a new folder appends instead of replacing. */
async function loadMusicLibraryRoots(): Promise<string[]> {
  try {
    const res = await pickerGetJson("/api/music/state");
    const state = (res as unknown as { state?: MusicDaemonState }).state;
    const roots = state?.library?.roots;
    return Array.isArray(roots) ? roots.filter((root) => typeof root === "string") : [];
  } catch {
    return [];
  }
}

/** Directory listing for `FilePickerModal`, served by the daemon fs core. */
export async function loadMusicPickerEntries(path: string): Promise<FilePickerListing> {
  const res = await pickerGetJson(`/api/core/fs/list?path=${encodeURIComponent(path)}`);
  return {
    path: res.path ?? path,
    parent: res.parent ?? null,
    entries: (res.entries ?? [])
      .filter((entry) => typeof entry.path === "string")
      .map((entry) => ({
        name: entry.name ?? entry.path!,
        path: entry.path!,
        isDir: Boolean(entry.isDir),
        size: typeof entry.size === "number" ? entry.size : undefined,
      })),
    quick: (res.quick ?? [])
      .filter((entry) => typeof entry.path === "string")
      .map((entry) => ({ label: entry.label ?? entry.path!, path: entry.path! })),
  };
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

/** Liner-notes index: A1..A12, B1..B12, ... */
export function vinylTrackLabel(index: number): string {
  const safe = Math.max(0, Math.floor(index));
  const side = String.fromCharCode(65 + Math.floor(safe / TRACKS_PER_SIDE));
  return `${side}${(safe % TRACKS_PER_SIDE) + 1}`;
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

export const RIPPLE_SUPPRESS_SELECTOR =
  ".lunac-music-track, button, a, input, label, textarea, select, [role='button'], [data-no-ripple='true']";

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
  const [recentOrder, setRecentOrder] = useState<string[]>([]);
  const [switching, setSwitching] = useState(false);
  const [coverEditor, setCoverEditor] = useState(false);
  const [ripples, setRipples] = useState<MusicRipple[]>([]);
  const [menu, setMenu] = useState<ContextMenuState | null>(null);
  const [queueOpen, setQueueOpen] = useState(false);
  const [miniPlayer, setMiniPlayer] = useState(false);
  const [playNext, setPlayNext] = useState<MusicTrack[]>([]);
  const [hiddenPaths, setHiddenPaths] = useState<string[]>([]);
  const [hoveredPlaylist, setHoveredPlaylist] = useState<string | null>(null);
  const [backgroundImage, setBackgroundImage] = useState<string | null>(
    () => themeStore.backgroundImage,
  );

  const rippleId = useRef(0);
  const rippleTimers = useRef(new Map<number, number>());
  const switchTimer = useRef<number | null>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const lyricPanelBodyRef = useRef<HTMLDivElement>(null);
  const gradientId = `lunac-vinyl-silver-${useId().replace(/[^a-zA-Z0-9_-]/g, "")}`;
  const titlePathId = `lunac-vinyl-title-${useId().replace(/[^a-zA-Z0-9_-]/g, "")}`;

  useEffect(() => themeStore.subscribe(() => setBackgroundImage(themeStore.backgroundImage)), []);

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
          activeQueue,
          covers,
        }),
      );
    } catch {
      // Storage may be disabled; the in-memory session still works.
    }
  }, [activeQueue, covers, playbackState, queueList, spotifyState, storageKey]);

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
      return;
    }
    const closeMenu = (event: PointerEvent) => {
      const target = event.target;
      if (menuRef.current && target instanceof Node && menuRef.current.contains(target)) {
        return;
      }
      setMenu(null);
    };
    window.addEventListener("pointerdown", closeMenu);
    return () => window.removeEventListener("pointerdown", closeMenu);
  }, [menu]);

  const library = source === "online" ? onlineTracks : tracks;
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

  const orderedPlaylists = useMemo(() => {
    const byId = new Map(playlists.map((playlist) => [playlist.id, playlist]));
    const recent = recentOrder.filter((id) => byId.has(id));
    const rest = playlists.map((playlist) => playlist.id).filter((id) => !recent.includes(id));
    return [...recent, ...rest]
      .map((id) => byId.get(id))
      .filter((playlist): playlist is MusicPlaylist => Boolean(playlist));
  }, [playlists, recentOrder]);

  const activePlaylist = playlists.find((playlist) => playlist.id === activeQueue) ?? playlists[0];
  const activePlaylistName = activePlaylist?.name ?? "全部曲目";
  const activeCover = activePlaylist?.cover ?? vinylCenterUrl;
  const nowTrack = library.find((track) => track.path === playbackState.path);
  const durationMs = nowTrack?.durationMs ?? lyrics.at(-1)?.timeMs ?? 1000;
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
    if (active && typeof active.scrollIntoView === "function") {
      active.scrollIntoView({ block: "center" });
    }
  }, [activeLyric, tracklistOpen]);

  const selectedTrackPath = filtered.some((track) => track.path === selectedPath)
    ? selectedPath
    : filtered[0]?.path ?? "";

  const updatePlayback = (patch: Partial<PlaybackState>) => {
    setPlaybackState((current) => {
      const next = { ...current, ...patch };
      onPlaybackChange?.(next);
      return next;
    });
  };

  const playTrack = (track: MusicTrack) => {
    setSelectedPath(track.path);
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

  const cycleRepeat = () => {
    if (playbackState.mode === "repeat_all") {
      updatePlayback({ mode: "repeat_one" });
      return;
    }
    if (playbackState.mode === "repeat_one") {
      updatePlayback({ mode: "off" });
      return;
    }
    updatePlayback({ mode: "repeat_all" });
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
        paths: Array.from(
          new Set([...filtered.map((track) => track.path), playbackState.path].filter(Boolean)),
        ),
      },
    ];
    setQueueList(next);
    setActiveQueue(id);
    setRecentOrder((current) => [id, ...current.filter((value) => value !== id)]);
    setTracklistOpen(true);
  };

  const switchPlaylist = (id: string) => {
    setActiveQueue(id);
    setRecentOrder((current) => [id, ...current.filter((value) => value !== id)]);
    setTracklistOpen(true);
    setCoverEditor(false);
    setSwitching(true);
    if (switchTimer.current !== null) {
      window.clearTimeout(switchTimer.current);
    }
    switchTimer.current = window.setTimeout(() => {
      setSwitching(false);
      switchTimer.current = null;
    }, 280);
  };

  const selectTrack = (track: MusicTrack) => {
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

  const handleVinylClick = (event: ReactMouseEvent<HTMLDivElement>) => {
    const zone = vinylZoneAtPoint(event.clientX, event.clientY, event.currentTarget.getBoundingClientRect());
    if (zone === "spindle") {
      return;
    }
    if (zone === "cover") {
      setCoverEditor(true);
      return;
    }
    setCoverEditor(false);
    setTracklistOpen((open) => !open);
  };

  const handleVinylKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.key !== "Enter" && event.key !== " ") {
      return;
    }
    event.preventDefault();
    setCoverEditor(false);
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

  const setPlaylistCover = (dataUrl: string) => {
    const key = activeQueue || ALL_TRACKS_COVER_KEY;
    setCovers((current) => ({ ...current, [key]: dataUrl }));
  };

  const pickMusicFolder = (entry: FilePickerEntry | undefined) => {
    if (!entry) {
      return;
    }
    setFolderPickerOpen(false);
    if (onAddFolder) {
      onAddFolder(entry.path);
      return;
    }
    // Standalone (no `onAddFolder` prop): persist the root ourselves and
    // refresh so the folder's songs show up right away.
    void (async () => {
      try {
        const roots = await loadMusicLibraryRoots();
        const alreadyAdded = roots.some(
          (root) => root.replace(/\\/g, "/").replace(/\/$/, "") === entry.path.replace(/\\/g, "/").replace(/\/$/, ""),
        );
        if (!alreadyAdded) {
          await addMusicLibraryRoot([...roots, entry.path]);
        }
      } catch {
        // the daemon may be unreachable; still refresh the list
      }
      refreshList();
    })();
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
          setPlaylistCover(dataUrl);
        }
      })
      .catch(() => undefined);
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
    setRecentOrder((current) => [id, ...current.filter((value) => value !== id)]);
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

  const clearQueue = () => {
    setPlayNext([]);
    if (activeQueue) {
      setQueueList((current) =>
        current.map((queue) => (queue.id === activeQueue ? { ...queue, paths: [] } : queue)),
      );
    }
  };

  const openCustomQueue = () => {
    if (!activeQueue) {
      const id = `queue-${Date.now()}`;
      setQueueList((current) => [
        ...current,
        {
          id,
          name: nextQueueName(current),
          paths: filtered.map((track) => track.path),
        },
      ]);
      setActiveQueue(id);
      setRecentOrder((current) => [id, ...current.filter((value) => value !== id)]);
    }
    setQueueOpen(true);
  };

  const refreshList = () => {
    setFilter("");
    onRefresh?.();
  };

  const toggleMiniPlayer = () => {
    const next = !miniPlayer;
    setMiniPlayer(next);
    setQueueOpen(false);
    void window.lunac?.resizeMusicWindow?.(next)?.catch(() => undefined);
  };

  const openQueue = () => {
    if (!miniPlayer) {
      setQueueOpen((open) => !open);
      return;
    }
    void window.lunac?.openWindow("music-queue")?.catch(() => undefined);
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

  const queueTracks = useMemo(() => {
    const paths = queueList.find((queue) => queue.id === activeQueue)?.paths ?? [];
    return [
      ...playNext,
      ...paths.map(
        (path) =>
          library.find((track) => track.path === path) ?? {
            path,
            title: trackTitleFromPath(path),
          },
      ),
    ];
  }, [activeQueue, library, playNext, queueList]);

  return (
    <section
      className="lunac-music"
      aria-label="音乐"
      data-mini={miniPlayer ? "true" : "false"}
      onPointerDown={spawnRipple}
    >
      <div
        className="lunac-music__backdrop"
        aria-hidden="true"
        style={backgroundImage ? { backgroundImage: `url("${backgroundImage}")` } : undefined}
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

      {miniPlayer ? (
        <div className="lunac-music__mini" data-testid="music-mini-player">
          <div className="lunac-music__mini-vinyl" data-spinning={playbackState.playing ? "true" : "false"}>
            <img src={activeCover} alt="" draggable={false} />
            <span className="lunac-music__mini-spindle" aria-hidden="true" />
          </div>
          <div className="lunac-music__mini-main">
            <div className="lunac-music__mini-lyrics" aria-label="歌词">
              <span className="lunac-music__mini-lyric-current" data-testid="mini-lyric-current">
                {currentLyric?.text ?? (playbackState.title || "未在播放")}
              </span>
              <span className="lunac-music__mini-lyric-next" data-testid="mini-lyric-next">
                {nextLyric?.text ?? ""}
              </span>
            </div>
            <div className="lunac-music__mini-controls">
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
              <span className="lunac-music__timecode">
                {formatTimecode(playbackState.positionMs)} / {formatTimecode(durationMs)}
              </span>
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
              <button type="button" aria-label="播放队列" onClick={openQueue}>
                <IconQueue />
              </button>
              <button type="button" aria-label="退出迷你播放器" onClick={toggleMiniPlayer}>
                <IconMini />
              </button>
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
                title={playlist.name}
                onClick={() => switchPlaylist(playlist.id)}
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
                    <stop offset="0%" stopColor="#9ec0e6" />
                    <stop offset="55%" stopColor="#dce8f7" />
                    <stop offset="100%" stopColor="#9ec0e6" />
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

            {coverEditor ? (
              <div className="lunac-music__cover-editor" role="dialog" aria-label="编辑歌单封面">
                <span className="lunac-music__cover-title">歌单封面 · {activePlaylistName}</span>
                <div className="lunac-music__cover-preview">
                  <img src={activeCover} alt="" />
                </div>
                <button
                  type="button"
                  className="lunac-music__cover-pick"
                  aria-label="选择歌单封面"
                  onClick={() => setCoverPickerOpen(true)}
                >
                  选择图片
                </button>
                <button type="button" className="lunac-music__liner-btn" onClick={() => setCoverEditor(false)}>
                  关闭
                </button>
              </div>
            ) : null}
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
                  <button
                    type="button"
                    className="lunac-music__liner-icon"
                    title="添加文件夹"
                    aria-label="添加文件夹"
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
                    title="自定义队列"
                    aria-label="自定义队列"
                    onClick={openCustomQueue}
                  >
                    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                      <path d="M4 6h11M4 12h11M4 18h7" />
                      <path d="M17 14v5l4-2.5z" />
                    </svg>
                  </button>
                  <button
                    type="button"
                    className="lunac-music__liner-icon"
                    title="刷新列表"
                    aria-label="刷新列表"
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
                    title="创建新歌单"
                    aria-label="创建新歌单"
                    onClick={addQueue}
                  >
                    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                      <path d="M4 5h7v14H4z" />
                      <path d="M8 9h2M8 12h2M8 15h2" />
                      <path d="M17 8v8M13 12h8" />
                    </svg>
                  </button>
                </div>
              </header>

              <div className="lunac-music__liner-meta">
                <span>{filtered.length} 首</span>
                <span>{activeQueue ? "歌单" : "曲库"}</span>
              </div>

              <ul className="lunac-music__tracks" role="listbox" aria-label="曲目">
                {filtered.map((track, index) => (
                  <li key={`${index}:${track.path}`}>
                    <button
                      type="button"
                      role="option"
                      aria-selected={selectedTrackPath === track.path}
                      className="lunac-music__track lunac-music-track"
                      data-active={playbackState.path === track.path ? "true" : "false"}
                      data-selected={selectedTrackPath === track.path ? "true" : "false"}
                      onClick={() => selectTrack(track)}
                      onDoubleClick={() => playTrackAndCollapse(track)}
                      onContextMenu={(event) => {
                        event.preventDefault();
                        setMenu({ x: event.clientX, y: event.clientY, track });
                      }}
                    >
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
                      onClick={() => {
                        updatePlayback({ positionMs: line.timeMs });
                        onSeek?.(line.timeMs);
                      }}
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
      )}

      {!miniPlayer ? (
        <footer className="lunac-music__nowbar" aria-label="播放控制">
          <input
            className="lunac-music__progress"
            aria-label="播放进度"
            type="range"
            min={0}
            max={Math.max(1, durationMs)}
            value={Math.min(playbackState.positionMs, Math.max(1, durationMs))}
            onChange={(event) => {
              const next = Number(event.target.value);
              updatePlayback({ positionMs: next });
              onSeek?.(next);
            }}
          />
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
            <button type="button" className="lunac-music__ctl" aria-label="循环模式" onClick={cycleRepeat}>
              {playbackState.mode === "repeat_one" ? <IconRepeatOne /> : <IconRepeat />}
            </button>
            <button type="button" className="lunac-music__ctl" aria-label="停止" onClick={stop}>
              <IconStop />
            </button>
          </div>

          <div className="lunac-music__aux">
            <span className="lunac-music__volume-icon" aria-hidden="true">
              <IconVolume />
            </span>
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
            <button type="button" className="lunac-music__liner-btn" onClick={clearQueue}>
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
          {queueTracks.length === 0 ? (
            <p className="lunac-music__queue-empty">队列为空，右键曲目即可加入。</p>
          ) : (
            <ul className="lunac-music__queue-list">
              {queueTracks.map((track, index) => (
                <li
                  key={`${index}:${track.path}`}
                  className="lunac-music__queue-row"
                  data-active={playbackState.path === track.path ? "true" : "false"}
                >
                  <span className="lunac-music__queue-index">{vinylTrackLabel(index)}</span>
                  <span className="lunac-music__queue-title">{track.title}</span>
                  <button
                    type="button"
                    className="lunac-music__queue-remove"
                    aria-label={`从队列移除 ${track.title}`}
                    onClick={() => removeFromQueue(track)}
                  >
                    <IconClose />
                  </button>
                </li>
              ))}
            </ul>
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
            onClick={() => {
              removeFromQueue(menu.track);
              setMenu(null);
            }}
          >
            移除
          </button>
        </div>
      ) : null}
      <FilePickerModal
        open={folderPickerOpen}
        title="添加音乐文件夹"
        initialPath={musicFolderPath}
        loadEntries={loadMusicPickerEntries}
        directoryMode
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
    </section>
  );
}

export { miniPlayerSize };
