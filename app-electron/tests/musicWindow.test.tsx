// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  MUSIC_STATE_KEY,
  MusicWindow,
  decodeMusicState,
  encodeMusicState,
  miniPlayerSize,
  vinylTrackLabel,
  vinylZoneAt,
  vinylZoneAtPoint,
  type MusicLyricLine,
  type MusicQueue,
  type MusicTrack,
  type SpotifySession,
} from "../src/renderer/windows/plugins/MusicWindow";
import { MusicQueueWindow } from "../src/renderer/windows/plugins/MusicQueueWindow";

const tracks: MusicTrack[] = [
  { path: "D:/a.flac", title: "Song A", artist: "Artist", album: "Album", durationMs: 65_000 },
  { path: "D:/b.flac", title: "Song B", artist: "Other", durationMs: 120_000 },
];
const online: MusicTrack[] = [{ path: "https://x/c.mp3", title: "Online C", online: true }];
const lyrics: MusicLyricLine[] = [
  { timeMs: 0, text: "line one" },
  { timeMs: 1_000, text: "line two" },
  { timeMs: 2_000, text: "line three" },
];

const musicCss = readFileSync(
  resolve(process.cwd(), "src/renderer/styles/music.css"),
  "utf8",
);

function cssBlock(selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return musicCss.match(new RegExp(`${escaped}\\s*\\{([^}]*)\\}`))?.[1] ?? "";
}

beforeEach(() => window.localStorage.clear());
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  delete (window as unknown as { lunac?: unknown }).lunac;
});

function mockVinylRect(element: HTMLElement): void {
  vi.spyOn(element, "getBoundingClientRect").mockReturnValue({
    left: 0,
    top: 0,
    width: 200,
    height: 200,
    right: 200,
    bottom: 200,
    x: 0,
    y: 0,
    toJSON: () => ({}),
  } as DOMRect);
}

function nowTitle(container: HTMLElement): string {
  return container.querySelector(".lunac-music__now-title")?.textContent ?? "";
}

describe("MusicWindow local player", () => {
  it("lists tracks, filters and plays one", () => {
    const onPlay = vi.fn();
    const { container } = render(
      <MusicWindow tracks={tracks} storageKey={null} onPlayTrack={onPlay} />,
    );
    expect(screen.getByText("Song A")).toBeTruthy();
    expect(screen.getByText("Song B")).toBeTruthy();
    fireEvent.change(screen.getByLabelText("筛选曲目"), { target: { value: "A" } });
    expect(screen.queryByText("Song B")).toBeNull();

    fireEvent.click(screen.getByText("Song A"));
    expect(onPlay).toHaveBeenCalledWith(tracks[0]);
    expect(nowTitle(container)).toBe("Song A");
  });

  it("cycles mode, pauses, stops and steps tracks", () => {
    const { container } = render(<MusicWindow tracks={tracks} storageKey={null} />);
    fireEvent.click(screen.getByText("Song A"));
    expect(screen.getByRole("button", { name: "播放模式" }).textContent).toBe("顺序");
    fireEvent.click(screen.getByRole("button", { name: "播放模式" }));
    expect(screen.getByRole("button", { name: "播放模式" }).textContent).toBe("随机");

    fireEvent.click(screen.getByRole("button", { name: "暂停" }));
    expect(screen.getByRole("button", { name: "播放" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "下一首" }));
    expect(nowTitle(container)).toBe("Song B");
    fireEvent.click(screen.getByRole("button", { name: "上一首" }));
    expect(nowTitle(container)).toBe("Song A");
    fireEvent.click(screen.getByRole("button", { name: "停止" }));
    expect(nowTitle(container)).toBe("Song A");
  });

  it("creates queues and filters the list to the selected queue", () => {
    const queues: MusicQueue[] = [{ id: "q1", name: "Favorites", paths: ["D:/b.flac"] }];
    render(<MusicWindow tracks={tracks} queues={queues} storageKey={null} />);
    fireEvent.click(screen.getByRole("button", { name: /Favorites/ }));
    expect(screen.getByText("Song B")).toBeTruthy();
    expect(screen.queryByText("Song A")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "创建新歌单" }));
    expect(screen.getByRole("button", { name: /歌单 1/ })).toBeTruthy();
  });

  it("shows lyrics and seeks when a line is clicked", () => {
    const onSeek = vi.fn();
    const { container } = render(
      <MusicWindow
        tracks={tracks}
        lyrics={lyrics}
        playback={{ path: "D:/a.flac", title: "Song A", positionMs: 1_500, volume: 0.8, mode: "off", playing: true }}
        storageKey={null}
        onSeek={onSeek}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "歌词" }));
    const active = container.querySelector('.lunac-music__lyric-line[data-active="true"]');
    expect(active?.textContent).toBe("line two");
    fireEvent.click(screen.getByText("line one"));
    expect(onSeek).toHaveBeenCalledWith(0);
  });

  it("renders the now-playing lyrics panel when the liner notes are closed", () => {
    render(
      <MusicWindow
        tracks={tracks}
        lyrics={lyrics}
        playback={{ path: "D:/a.flac", title: "Song A", positionMs: 1_500, volume: 0.8, mode: "off", playing: true }}
        storageKey={null}
      />,
    );
    expect(screen.queryByTestId("music-lyrics-panel")).toBeNull();

    const vinyl = screen.getByTestId("music-vinyl");
    mockVinylRect(vinyl);
    fireEvent.click(vinyl, { clientX: 100, clientY: 180 });

    const panel = screen.getByTestId("music-lyrics-panel");
    expect(panel.textContent).toContain("Song A");
    expect(panel.textContent).toContain("Artist");
    const active = panel.querySelector('.lunac-music__lyrics-line[data-active="true"]');
    expect(active?.textContent).toBe("line two");
    const near = Array.from(
      panel.querySelectorAll('.lunac-music__lyrics-line[data-near="true"]'),
    ).map((line) => line.textContent);
    expect(near).toEqual(["line one", "line three"]);
    expect(screen.getByTestId("music-tonearm").getAttribute("data-parked")).toBe("false");
  });

  it("shows the moonlight empty state when no lyrics are available", () => {
    render(<MusicWindow tracks={tracks} storageKey={null} />);
    const vinyl = screen.getByTestId("music-vinyl");
    mockVinylRect(vinyl);
    fireEvent.click(vinyl, { clientX: 100, clientY: 180 });

    const panel = screen.getByTestId("music-lyrics-panel");
    expect(panel.textContent).toContain("暂无歌词");
    expect(panel.textContent).toContain("当前歌单");
  });

  it("restores persisted playback/queues and writes updates", () => {
    const { container, unmount } = render(
      <MusicWindow
        tracks={tracks}
        storageKey="music-test"
        initialState={{
          playback: { path: "D:/b.flac", title: "Song B", positionMs: 500, volume: 0.4, mode: "repeat_all", playing: false },
          queues: [{ id: "q1", name: "Saved", paths: ["D:/b.flac"] }],
        }}
      />,
    );
    expect(nowTitle(container)).toBe("Song B");
    expect(screen.getByText(/Saved/)).toBeTruthy();
    fireEvent.click(screen.getByText("Song A"));
    const stored = decodeMusicState(window.localStorage.getItem("music-test"));
    expect(stored?.playback?.path).toBe("D:/a.flac");
    unmount();
  });
});

describe("MusicWindow Spotify sheet", () => {
  const spotify: SpotifySession = {
    connected: true,
    clientId: "client",
    port: 51789,
    device: "desk",
    playlists: [{ id: "p1", name: "Mix" }],
    devices: [{ id: "d1", name: "Desktop", active: true }],
  };

  it("shows playlists/devices and plays a playlist", () => {
    const onPlay = vi.fn();
    render(
      <MusicWindow
        tracks={tracks}
        onlineTracks={online}
        spotify={spotify}
        storageKey={null}
        onSpotifyPlay={onPlay}
      />,
    );
    fireEvent.click(screen.getByRole("tab", { name: "Spotify" }));
    expect(screen.getByText(/已连接/)).toBeTruthy();
    expect(screen.getByText("Desktop")).toBeTruthy();
    const row = screen.getByText("Mix").closest("li")!;
    fireEvent.click(row.querySelector("button")!);
    expect(onPlay).toHaveBeenCalledWith("p1");
  });

  it("connects/disconnects and saves custom client config", () => {
    const onConnect = vi.fn();
    const onDisconnect = vi.fn();
    const onConfig = vi.fn();
    render(
      <MusicWindow
        storageKey={null}
        onSpotifyConnect={onConnect}
        onSpotifyDisconnect={onDisconnect}
        onSpotifyConfig={onConfig}
      />,
    );
    fireEvent.click(screen.getByRole("tab", { name: "Spotify" }));
    fireEvent.click(screen.getByRole("button", { name: "授权 Spotify" }));
    expect(onConnect).toHaveBeenCalledTimes(1);
    expect(screen.getByText("等待浏览器授权…")).toBeTruthy();

    fireEvent.change(screen.getByLabelText("Spotify Client ID"), { target: { value: "my-id" } });
    fireEvent.change(screen.getByLabelText("Spotify 回调端口"), { target: { value: "51789" } });
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    expect(onConfig).toHaveBeenCalledWith("my-id", 51789);
  });

  it("shows exactly the three source tabs and embeds the Peace tuning console", () => {
    const { container } = render(<MusicWindow tracks={tracks} storageKey={null} />);
    expect(screen.getAllByRole("tab").map((tab) => tab.textContent)).toEqual([
      "本地",
      "调音",
      "Spotify",
    ]);

    fireEvent.click(screen.getByRole("tab", { name: "调音" }));
    const tuning = container.querySelector(".lunac-tuning");
    expect(tuning).toBeTruthy();
    expect(tuning?.getAttribute("data-embedded")).toBe("true");
    expect(container.querySelector(".lunac-tuning__head")).toBeNull();
    expect(screen.queryByText("Song A")).toBeNull();
    expect(screen.queryByText(/A \/ B/)).toBeNull();
    expect(container.textContent).not.toContain("盲测");
    expect(screen.getByRole("button", { name: "DSP 开关" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "频响曲线" })).toBeTruthy();

    fireEvent.click(screen.getByRole("tab", { name: "本地" }));
    expect(container.querySelector(".lunac-tuning")).toBeNull();
    expect(screen.getByText("Song A")).toBeTruthy();
  });
});

describe("MusicWindow chrome", () => {
  it("renders the unified pin/minimize/close controls", () => {
    const onTogglePin = vi.fn();
    const onMinimize = vi.fn();
    const onClose = vi.fn();
    const { container } = render(
      <MusicWindow
        storageKey={null}
        pinned
        onTogglePin={onTogglePin}
        onMinimize={onMinimize}
        onClose={onClose}
      />,
    );
    expect(container.querySelector(".lunac-window-header__controls")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "置顶" }));
    fireEvent.click(screen.getByRole("button", { name: "最小化" }));
    fireEvent.click(screen.getByRole("button", { name: "关闭" }));
    expect(onTogglePin).toHaveBeenCalledTimes(1);
    expect(onMinimize).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});

describe("Vintage vinyl geometry", () => {
  it("drops the tonearm clockwise onto the outer groove and parks it vertical", () => {
    const parked = cssBlock('.lunac-music__tonearm[data-parked="true"]');
    const playing = cssBlock('.lunac-music__tonearm[data-parked="false"]');
    expect(parked).toMatch(/rotate\(0deg\)/);
    const angle = Number(playing.match(/rotate\((-?\d+(?:\.\d+)?)deg\)/)?.[1]);
    expect(angle).toBeGreaterThanOrEqual(28);
    expect(angle).toBeLessThanOrEqual(32);
    expect(playing).not.toMatch(/rotate\(-/);
  });

  it("keeps the floating console in the moonlit silver-blue palette", () => {
    expect(cssBlock(".lunac-music__nowbar")).toMatch(/220,\s*232,\s*247/);
    expect(cssBlock(".lunac-music__ctl")).toMatch(/#9ec0e6/i);
    expect(cssBlock(".lunac-music__volume::-webkit-slider-runnable-track")).toMatch(/#dfeaf9/i);
    expect(cssBlock(".lunac-music__volume::-webkit-slider-thumb")).toMatch(/#b7cee7/i);
    expect(cssBlock(".lunac-music__now-title")).toMatch(/#dfeaf9/i);
    expect(cssBlock(".lunac-music__now-artist")).toMatch(/#b7cee7/i);
    expect(cssBlock(".lunac-music__timecode")).toMatch(/#dfeaf9/i);
  });

  it("splits the record into spindle, cover and groove polar zones", () => {
    expect(vinylZoneAt(0)).toBe("spindle");
    expect(vinylZoneAt(0.05)).toBe("spindle");
    expect(vinylZoneAt(0.051)).toBe("cover");
    expect(vinylZoneAt(0.3)).toBe("cover");
    expect(vinylZoneAt(0.301)).toBe("grooves");
    expect(vinylZoneAt(0.65)).toBe("grooves");

    const rect = { left: 0, top: 0, width: 200, height: 200 };
    expect(vinylZoneAtPoint(100, 100, rect)).toBe("spindle");
    expect(vinylZoneAtPoint(100, 120, rect)).toBe("cover");
    expect(vinylZoneAtPoint(100, 180, rect)).toBe("grooves");
  });

  it("labels liner tracks A1..A12 then B1", () => {
    expect(vinylTrackLabel(0)).toBe("A1");
    expect(vinylTrackLabel(11)).toBe("A12");
    expect(vinylTrackLabel(12)).toBe("B1");
    expect(vinylTrackLabel(24)).toBe("C1");
  });

  it("derives the 800x120 mini-player size proportionally with clamps", () => {
    expect(miniPlayerSize({ width: 2560, height: 1440 })).toEqual({ width: 800, height: 120 });
    expect(miniPlayerSize({ width: 1920, height: 1080 })).toEqual({ width: 600, height: 96 });
    expect(miniPlayerSize({ width: 1024, height: 768 })).toEqual({ width: 520, height: 96 });
  });
});

describe("MusicWindow custom pickers", () => {
  beforeEach(() => {
    (window as unknown as { lunac?: unknown }).lunac = {
      getJson: async () => ({
        path: "D:/music",
        parent: null,
        entries: [
          { name: "Albums", path: "D:/music/Albums", isDir: true },
          { name: "cover.png", path: "D:/music/cover.png", isDir: false },
        ],
      }),
      readFilePreview: async (path: string) => ({
        kind: "image",
        content: `data:image/png;base64,${path.length}`,
        size: 12,
      }),
    };
  });

  it("opens FilePickerModal for 添加文件夹 and calls onAddFolder on confirm", async () => {
    const onAddFolder = vi.fn();
    const { container } = render(
      <MusicWindow tracks={tracks} storageKey={null} onAddFolder={onAddFolder} />,
    );
    const addButton = screen.getByRole("button", { name: "添加文件夹" });
    expect(container.querySelector('input[type="file"]')).toBeNull();

    fireEvent.click(addButton);
    expect(screen.getByRole("dialog", { name: "添加音乐文件夹" })).toBeTruthy();
    const albums = await screen.findByRole("option", { name: /Albums/ });

    fireEvent.click(albums);
    const primary = screen.getByRole("button", { name: "选择此文件夹" });
    expect(primary.hasAttribute("disabled")).toBe(false);
    fireEvent.click(primary);
    expect(albums.getAttribute("data-dir")).toBe("true");
    const picked = (onAddFolder.mock.calls[0] as string[] | undefined)?.[0] ?? "";
    expect(picked.replace(/\\/g, "/").replace(/\/$/, "")).toMatch(/^D:\/music/);
    expect(screen.queryByRole("dialog", { name: "添加音乐文件夹" })).toBeNull();
  });

  it("opens FilePickerModal for 选择图片 and loads the picked cover", async () => {
    const { container } = render(<MusicWindow tracks={tracks} storageKey={null} />);
    mockVinylRect(screen.getByTestId("music-vinyl"));
    fireEvent.click(screen.getByTestId("music-vinyl"), { clientX: 100, clientY: 120 });

    fireEvent.click(screen.getByRole("button", { name: "选择歌单封面" }));
    expect(screen.getByRole("dialog", { name: "选择歌单封面" })).toBeTruthy();
    expect(container.querySelector('input[type="file"]')).toBeNull();

    fireEvent.click(await screen.findByText("cover.png"));
    expect(await screen.findByAltText("cover.png")).toBeTruthy();

    fireEvent.click(await screen.findByRole("button", { name: "选择文件" }));
    await waitFor(() => {
      expect(container.querySelector(".lunac-music__cover-preview img")?.getAttribute("src")).toBe(
        "data:image/png;base64,18",
      );
    });
    expect(screen.queryByRole("dialog", { name: "选择歌单封面" })).toBeNull();
  });

  it("opens FilePickerModal for 添加文件夹 without onAddFolder and persists the folder", async () => {
    const postJson = vi.fn().mockResolvedValue({ ok: true });
    const onRefresh = vi.fn();
    (window as unknown as { lunac?: Record<string, unknown> }).lunac = {
      getJson: async (route: string) =>
        route.startsWith("/api/music/state")
          ? { ok: true, state: { library: { roots: ["D:/existing"], tracks: [] } } }
          : {
              path: "D:/music",
              parent: null,
              entries: [{ name: "Albums", path: "D:/music/Albums", isDir: true }],
            },
      postJson,
    };

    // Mirrors WindowRouter.tsx, which renders <MusicWindow /> with no onAddFolder.
    render(<MusicWindow tracks={tracks} storageKey={null} onRefresh={onRefresh} />);
    fireEvent.click(screen.getByRole("button", { name: "添加文件夹" }));
    expect(screen.getByRole("dialog", { name: "添加音乐文件夹" })).toBeTruthy();

    fireEvent.click(await screen.findByRole("option", { name: /Albums/ }));
    fireEvent.click(screen.getByRole("button", { name: "选择此文件夹" }));

    await waitFor(() => {
      expect(postJson).toHaveBeenCalledWith("/api/music/library", {
        roots: ["D:/existing", "D:/music/Albums"],
      });
    });
    expect(screen.queryByRole("dialog", { name: "添加音乐文件夹" })).toBeNull();
    await waitFor(() => expect(onRefresh).toHaveBeenCalled());
  });
});

describe("Vintage vinyl interactions", () => {
  it("keeps the spindle inert, edits the cover at 30% and toggles the sheet at 65%", () => {
    render(<MusicWindow tracks={tracks} storageKey={null} />);
    const vinyl = screen.getByTestId("music-vinyl");
    mockVinylRect(vinyl);

    fireEvent.click(vinyl, { clientX: 100, clientY: 100 });
    expect(screen.queryByLabelText("选择歌单封面")).toBeNull();
    expect(screen.getByRole("listbox", { name: "曲目" })).toBeTruthy();

    fireEvent.click(vinyl, { clientX: 100, clientY: 120 });
    expect(screen.getByLabelText("选择歌单封面")).toBeTruthy();

    fireEvent.click(vinyl, { clientX: 100, clientY: 180 });
    expect(screen.queryByRole("listbox", { name: "曲目" })).toBeNull();
    expect(screen.queryByLabelText("选择歌单封面")).toBeNull();

    fireEvent.click(vinyl, { clientX: 100, clientY: 180 });
    expect(screen.getByRole("listbox", { name: "曲目" })).toBeTruthy();
  });

  it("spawns background ripples but suppresses tracks, buttons and the spindle", () => {
    const { container } = render(<MusicWindow tracks={tracks} storageKey={null} />);
    const surface = container.querySelector(".lunac-music") as HTMLElement;
    const count = () => container.querySelectorAll(".lunac-music__ripple").length;

    fireEvent.pointerDown(surface, { clientX: 40, clientY: 40 });
    expect(count()).toBe(1);

    fireEvent.pointerDown(screen.getByText("Song A"), { clientX: 20, clientY: 20 });
    expect(count()).toBe(1);

    fireEvent.pointerDown(screen.getByTestId("vinyl-spindle"), { clientX: 20, clientY: 20 });
    expect(count()).toBe(1);

    fireEvent.pointerDown(screen.getByRole("button", { name: "播放模式" }), {
      clientX: 20,
      clientY: 20,
    });
    expect(count()).toBe(1);
  });

  it("parks the tonearm for the liner sheet and drops it back for playback", () => {
    const queues: MusicQueue[] = [{ id: "q1", name: "Favorites", paths: ["D:/b.flac"] }];
    const { container } = render(
      <MusicWindow tracks={tracks} queues={queues} storageKey={null} />,
    );
    const tonearm = screen.getByTestId("music-tonearm");
    const vinyl = screen.getByTestId("music-vinyl");
    mockVinylRect(vinyl);

    expect(tonearm.getAttribute("data-parked")).toBe("true");

    fireEvent.doubleClick(screen.getByText("Song B"));
    expect(tonearm.getAttribute("data-parked")).toBe("false");
    expect(vinyl.getAttribute("data-spinning")).toBe("true");

    fireEvent.click(screen.getByRole("button", { name: /Favorites/ }));
    expect(tonearm.getAttribute("data-parked")).toBe("true");
    expect(screen.getByRole("listbox", { name: "曲目" })).toBeTruthy();

    const stackNames = Array.from(container.querySelectorAll(".lunac-music__stack-item")).map(
      (element) => element.getAttribute("aria-label"),
    );
    expect(stackNames[0]).toContain("Favorites");
  });

  it("stacks playlist vinyls left-to-right and lifts the hovered one", () => {
    const queues: MusicQueue[] = [
      { id: "q1", name: "One", paths: [] },
      { id: "q2", name: "Two", paths: [] },
      { id: "q3", name: "Three", paths: [] },
    ];
    const { container } = render(
      <MusicWindow tracks={tracks} queues={queues} storageKey={null} />,
    );
    const items = Array.from(
      container.querySelectorAll<HTMLElement>(".lunac-music__stack-item"),
    );
    expect(items.map((item) => Number(item.style.zIndex))).toEqual([4, 3, 2, 1]);

    fireEvent.mouseOver(items[2]);
    expect(Number(items[2].style.zIndex)).toBe(14);
  });

  it("selects on single click, plays and collapses on double click, and opens the context menu", () => {
    const onPlay = vi.fn();
    render(<MusicWindow tracks={tracks} storageKey={null} onPlayTrack={onPlay} />);

    const songB = screen.getByText("Song B");
    fireEvent.click(songB);
    expect(onPlay).not.toHaveBeenCalled();
    expect(songB.closest("button")?.getAttribute("data-selected")).toBe("true");

    fireEvent.doubleClick(songB);
    expect(onPlay).toHaveBeenCalledWith(tracks[1]);
    expect(screen.queryByRole("listbox", { name: "曲目" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: /全部曲目/ }));
    const row = screen.getByText("Song A").closest("button") as HTMLButtonElement;
    fireEvent.contextMenu(row, { clientX: 12, clientY: 18 });
    expect(screen.getByRole("menu", { name: "曲目操作" })).toBeTruthy();
    fireEvent.click(screen.getByRole("menuitem", { name: "播放" }));
    expect(onPlay).toHaveBeenLastCalledWith(tracks[0]);
  });

  it("switches to the mini-player layout with two lyric lines and opens the queue window", () => {
    const openWindow = vi.fn().mockResolvedValue(true);
    (window as unknown as { lunac: unknown }).lunac = {
      openWindow,
      closeWindow: vi.fn().mockResolvedValue(true),
      toggleWindow: vi.fn().mockResolvedValue(true),
      onWindowVisibility: () => () => {},
      platform: "win32",
      windowKind: "music",
    };
    const { container } = render(
      <MusicWindow
        tracks={tracks}
        lyrics={lyrics}
        storageKey={null}
        playback={{
          path: "D:/a.flac",
          title: "Song A",
          positionMs: 1_500,
          volume: 0.8,
          mode: "off",
          playing: true,
        }}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "迷你播放器" }));
    expect(container.querySelector(".lunac-music")?.getAttribute("data-mini")).toBe("true");
    expect(screen.getByTestId("mini-lyric-current").textContent).toBe("line two");
    expect(screen.getByTestId("mini-lyric-next").textContent).toBe("line three");

    fireEvent.click(screen.getByRole("button", { name: "播放队列" }));
    expect(openWindow).toHaveBeenCalledWith("music-queue");
  });
});

describe("MusicQueueWindow", () => {
  it("renders the persisted queue, marks the playing track and removes entries", () => {
    window.localStorage.setItem(
      MUSIC_STATE_KEY,
      encodeMusicState({
        playback: { path: "D:/b.flac", title: "Song B" },
        queues: [{ id: "q1", name: "Saved", paths: ["D:/a.flac", "D:/b.flac"] }],
        activeQueue: "q1",
      }),
    );
    render(<MusicQueueWindow />);
    expect(screen.getByText("Saved")).toBeTruthy();
    expect(screen.getByLabelText("正在播放")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "从队列移除 a" }));
    expect(screen.queryByText("a")).toBeNull();
  });
});
