// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  MUSIC_STATE_KEY,
  MusicWindow,
  REPEAT_ONE_QUEUE_NOTE,
  buildShuffleOrder,
  buildUpcomingQueue,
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
    const { container } = render(
      <MusicWindow tracks={tracks} queues={queues} storageKey={null} />,
    );
    fireEvent.click(screen.getByRole("button", { name: /Favorites/ }));
    expect(screen.getByText("Song B")).toBeTruthy();
    expect(screen.queryByText("Song A")).toBeNull();

    // Clicking the cover of a custom playlist opens the playlist editor.
    mockVinylRect(screen.getByTestId("music-vinyl"));
    fireEvent.click(screen.getByTestId("music-vinyl"), { clientX: 100, clientY: 120 });
    expect(screen.getByRole("dialog", { name: "编辑歌单" })).toBeTruthy();
    expect((screen.getByLabelText("歌单名称") as HTMLInputElement).value).toBe("Favorites");
    fireEvent.click(screen.getByRole("button", { name: "取消" }));
    expect(screen.queryByRole("dialog", { name: "编辑歌单" })).toBeNull();
    expect(container.querySelectorAll(".lunac-music__stack-item")).toHaveLength(2);
  });

  it("keeps one 播放模式 control and no duplicate 循环模式 button", () => {
    render(<MusicWindow tracks={tracks} storageKey={null} />);
    expect(screen.queryByRole("button", { name: "循环模式" })).toBeNull();
    expect(screen.getAllByRole("button", { name: "播放模式" })).toHaveLength(1);

    const modeButton = () => screen.getByRole("button", { name: "播放模式" });
    expect(modeButton().textContent).toBe("顺序");
    fireEvent.click(modeButton());
    expect(modeButton().textContent).toBe("随机");
    fireEvent.click(modeButton());
    expect(modeButton().textContent).toBe("列表循环");
    fireEvent.click(modeButton());
    expect(modeButton().textContent).toBe("单曲循环");
    fireEvent.click(modeButton());
    expect(modeButton().textContent).toBe("顺序");
    expect(screen.queryByRole("button", { name: "循环模式" })).toBeNull();
  });

  it("persists the picked play mode to the daemon when uncontrolled", () => {
    const postJson = vi.fn().mockResolvedValue({ ok: true });
    (window as unknown as { lunac?: Record<string, unknown> }).lunac = {
      getJson: async () => ({ ok: true, state: { library: { tracks: [] } } }),
      postJson,
    };
    render(<MusicWindow tracks={tracks} storageKey={null} />);
    fireEvent.click(screen.getByRole("button", { name: "播放模式" }));
    expect(postJson).toHaveBeenCalledWith("/api/music/playback", { mode: "shuffle" });
  });

  it("shuffles to a non-adjacent track and 上一首 returns through history", () => {
    vi.spyOn(Math, "random").mockReturnValue(0.99);
    const onPlay = vi.fn();
    const { container } = render(
      <MusicWindow
        tracks={tracks}
        storageKey={null}
        playback={{
          path: "D:/a.flac",
          title: "Song A",
          positionMs: 0,
          volume: 0.8,
          mode: "shuffle",
          playing: true,
        }}
        onPlayTrack={onPlay}
      />,
    );
    expect(nowTitle(container)).toBe("Song A");

    // Sequential 下一首 would land on Song B; shuffle picks the other one.
    fireEvent.click(screen.getByRole("button", { name: "下一首" }));
    expect(nowTitle(container)).toBe("Song B");
    expect(onPlay).toHaveBeenLastCalledWith(tracks[1]);

    // Song B -> Song A is the only non-current candidate, which is also the
    // track resent by 上一首 from history.
    fireEvent.click(screen.getByRole("button", { name: "下一首" }));
    expect(nowTitle(container)).toBe("Song A");
    fireEvent.click(screen.getByRole("button", { name: "上一首" }));
    expect(nowTitle(container)).toBe("Song B");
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

  it("previews a progress drag locally and seeks exactly once on release", () => {
    const onSeek = vi.fn();
    render(
      <MusicWindow
        tracks={tracks}
        playback={{ path: "D:/a.flac", title: "Song A", positionMs: 1_500, volume: 0.7, mode: "off", playing: true }}
        storageKey={null}
        onSeek={onSeek}
      />,
    );
    const bar = screen.getByLabelText("播放进度") as HTMLInputElement;
    // A real drag emits dozens of change events; none of them may hit the daemon.
    for (const value of ["10000", "20000", "30000"]) {
      fireEvent.change(bar, { target: { value } });
      expect(onSeek).not.toHaveBeenCalled();
    }
    expect(bar.value).toBe("30000");
    fireEvent.pointerUp(bar);
    expect(onSeek).toHaveBeenCalledTimes(1);
    expect(onSeek).toHaveBeenCalledWith(30_000);
  });

  it("ignores a stray keyup so focusing the bar never jumps the track", () => {
    const onSeek = vi.fn();
    render(
      <MusicWindow
        tracks={tracks}
        playback={{ path: "D:/a.flac", title: "Song A", positionMs: 1_500, volume: 0.7, mode: "off", playing: true }}
        storageKey={null}
        onSeek={onSeek}
      />,
    );
    const bar = screen.getByLabelText("播放进度");
    fireEvent.blur(bar);
    fireEvent.keyUp(bar, { key: "Tab" });
    expect(onSeek).not.toHaveBeenCalled();
  });

  it("opens the liner notes scrolled to the playing track, not to the top", () => {
    // jsdom has no layout engine, so every rect is 0 and scrollTop is a no-op.
    // Fake a 100px-tall list whose rows sit 400px apart, and capture the
    // scrollTop assignment instead of reading it back.
    const ROW_H = 40;
    const ROW_STRIDE = 400;
    const LIST_H = 100;
    const proto = window.HTMLElement.prototype as unknown as Record<string, unknown>;
    const savedClientHeight = Object.getOwnPropertyDescriptor(proto, "clientHeight");
    const savedScrollTop = Object.getOwnPropertyDescriptor(proto, "scrollTop");
    const rectSpy = vi.spyOn(proto as unknown as HTMLElement, "getBoundingClientRect");
    let scrolled = 0;
    const isList = (el: HTMLElement) => el.classList.contains("lunac-music__tracks");
    // Each row is a <button> inside its own <li>, so the index has to come from
    // the <ul>, not from the button's parent.
    const rowIndex = (el: HTMLElement) => {
      const list = el.closest("ul");
      const li = el.parentElement;
      return list && li ? Array.from(list.children).indexOf(li) : -1;
    };
    Object.defineProperty(proto, "clientHeight", {
      configurable: true,
      get(this: HTMLElement) {
        return isList(this) ? LIST_H : 0;
      },
    });
    Object.defineProperty(proto, "scrollTop", {
      configurable: true,
      get: () => scrolled,
      set: (value: number) => {
        scrolled = value;
      },
    });
    rectSpy.mockImplementation(function (this: HTMLElement) {
      const top = this.classList.contains("lunac-music__track") ? rowIndex(this) * ROW_STRIDE : 0;
      const height = this.classList.contains("lunac-music__track") ? ROW_H : LIST_H;
      return {
        top,
        height,
        left: 0,
        right: 0,
        bottom: top + height,
        width: 0,
        x: 0,
        y: top,
        toJSON: () => ({}),
      } as DOMRect;
    });

    try {
      // Song B is the one playing: expanding the list must centre its row
      // (400 - (100 - 40) / 2 = 370), not leave the view parked at the top.
      render(
        <MusicWindow
          tracks={tracks}
          playback={{ path: "D:/b.flac", title: "Song B", positionMs: 0, volume: 0.7, mode: "off", playing: true }}
          storageKey={null}
        />,
      );
      expect(scrolled).toBe(370);
    } finally {
      rectSpy.mockRestore();
      if (savedClientHeight) {
        Object.defineProperty(proto, "clientHeight", savedClientHeight);
      }
      if (savedScrollTop) {
        Object.defineProperty(proto, "scrollTop", savedScrollTop);
      }
    }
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

  it("keeps the floating console in the moonlit silver-blue token palette", () => {
    expect(cssBlock(".lunac-music__nowbar")).toMatch(/var\(--lunac-music-ink-rgb\)/);
    expect(cssBlock(".lunac-music__ctl")).toMatch(/var\(--lunac-music-primary\)/);
    expect(cssBlock(".lunac-music__volume::-webkit-slider-runnable-track")).toMatch(
      /var\(--lunac-music-text-bright\)/,
    );
    expect(cssBlock(".lunac-music__volume::-webkit-slider-thumb")).toMatch(
      /var\(--lunac-music-text-faint\)/,
    );
    expect(cssBlock(".lunac-music__now-title")).toMatch(/var\(--lunac-music-text-bright\)/);
    expect(cssBlock(".lunac-music__now-artist")).toMatch(/var\(--lunac-music-text-faint\)/);
    expect(cssBlock(".lunac-music__timecode")).toMatch(/var\(--lunac-music-text-bright\)/);
  });

  it("aligns the Spotify sheet with the music token palette, accent only on the status dot", () => {
    expect(cssBlock(".lunac-music__sp-card")).toMatch(/var\(--lunac-music-panel-2-rgb\)/);
    expect(cssBlock(".lunac-music__sp-btn")).toMatch(/var\(--lunac-music-ink-rgb\)/);
    expect(cssBlock(".lunac-music__sp-row")).not.toMatch(/--lunac-accent-rgb/);
    expect(cssBlock('.lunac-music__sp-dot[data-connected="true"]')).toMatch(
      /var\(--lunac-music-primary\)/,
    );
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

  it("labels liner tracks with pure Arabic numerals", () => {
    expect(vinylTrackLabel(0)).toBe("1");
    expect(vinylTrackLabel(11)).toBe("12");
    expect(vinylTrackLabel(12)).toBe("13");
    expect(vinylTrackLabel(24)).toBe("25");
  });

  it("derives a square mini-player size proportionally with clamps", () => {
    expect(miniPlayerSize({ width: 2560, height: 1440 })).toEqual({ width: 280, height: 280 });
    // 1920x1080 scales to 210, below MINI_PLAYER_MIN, so the floor wins.
    expect(miniPlayerSize({ width: 1920, height: 1080 })).toEqual({ width: 220, height: 220 });
    expect(miniPlayerSize({ width: 1366, height: 768 })).toEqual({ width: 220, height: 220 });
    expect(miniPlayerSize({ width: 1024, height: 768 })).toEqual({ width: 220, height: 220 });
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

  it("opens FilePickerModal for 选择图片 and loads the picked cover", async () => {
    const { container } = render(<MusicWindow tracks={tracks} storageKey={null} />);
    mockVinylRect(screen.getByTestId("music-vinyl"));
    fireEvent.click(screen.getByTestId("music-vinyl"), { clientX: 100, clientY: 120 });

    fireEvent.click(screen.getByRole("button", { name: "选择封面" }));
    expect(screen.getByRole("dialog", { name: "选择歌单封面" })).toBeTruthy();
    expect(container.querySelector('input[type="file"]')).toBeNull();

    fireEvent.click(await screen.findByText("cover.png"));
    expect(await screen.findByAltText("cover.png")).toBeTruthy();

    fireEvent.click(await screen.findByRole("button", { name: "选择文件" }));
    await waitFor(() => {
      expect(
        container
          .querySelector(".lunac-music__pe-cover-btn img")
          ?.getAttribute("src"),
      ).toBe("data:image/png;base64,18");
    });
    expect(screen.queryByRole("dialog", { name: "选择歌单封面" })).toBeNull();
  });

  it("loads daemon-scanned tracks into a bare MusicWindow after picking a folder", async () => {
    const scanned = [
      { id: "t1", path: "D:/music/Albums/one.mp3", title: "Scanned One", ext: "mp3" },
      {
        id: "t2",
        path: "D:/music/Albums/two.flac",
        title: "Scanned Two",
        artist: "Band",
        durationSec: 42,
        ext: "flac",
      },
    ];
    const getJson = vi.fn(async (route: string) => {
      if (route === "/api/music/state") {
        return { ok: true, state: { library: { roots: ["D:/existing"], tracks: [] } } };
      }
      return {
        path: "D:/music",
        parent: null,
        entries: [{ name: "Albums", path: "D:/music/Albums", isDir: true }],
      };
    });
    const postJson = vi.fn(async (route: string) => {
      if (route === "/api/music/library") {
        return { ok: true };
      }
      if (route === "/api/music/scan") {
        return { ok: true, count: scanned.length, tracks: scanned };
      }
      return { ok: true };
    });
    (window as unknown as { lunac?: Record<string, unknown> }).lunac = { getJson, postJson };

    // Bare render, exactly like WindowRouter.tsx: no `tracks` prop at all.
    const { container } = render(<MusicWindow storageKey={null} />);
    expect(container.querySelector(".lunac-music__track")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "添加歌曲" }));
    fireEvent.click(await screen.findByRole("option", { name: /Albums/ }));
    fireEvent.click(screen.getByRole("button", { name: "添加" }));
    fireEvent.click(screen.getByRole("button", { name: /从选中文件夹补充歌曲/ }));

    await waitFor(() => {
      expect(postJson).toHaveBeenCalledWith("/api/music/library", {
        appendRoots: ["D:/music/Albums"],
      });
    });
    await waitFor(() => expect(postJson).toHaveBeenCalledWith("/api/music/scan", {}));

    expect(await screen.findByText("Scanned One")).toBeTruthy();
    expect(screen.getByText("Scanned Two")).toBeTruthy();
    expect(screen.getByText("Band")).toBeTruthy();
    expect(screen.getByText("0:42")).toBeTruthy();
    expect(container.querySelectorAll(".lunac-music__track")).toHaveLength(scanned.length);
  });
});

describe("Vintage vinyl interactions", () => {
  it("keeps the spindle inert, edits the cover at 30% and toggles the sheet at 65%", () => {
    render(<MusicWindow tracks={tracks} storageKey={null} />);
    const vinyl = screen.getByTestId("music-vinyl");
    mockVinylRect(vinyl);

    fireEvent.click(vinyl, { clientX: 100, clientY: 100 });
    expect(screen.queryByRole("dialog", { name: "编辑歌单" })).toBeNull();
    expect(screen.getByRole("listbox", { name: "曲目" })).toBeTruthy();

    fireEvent.click(vinyl, { clientX: 100, clientY: 120 });
    expect(screen.getByRole("dialog", { name: "编辑歌单" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "取消" }));

    fireEvent.click(vinyl, { clientX: 100, clientY: 180 });
    expect(screen.queryByRole("listbox", { name: "曲目" })).toBeNull();
    expect(screen.queryByRole("dialog", { name: "编辑歌单" })).toBeNull();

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
    expect(stackNames.join(" ")).toContain("Favorites");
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
    // Rounded-square card replaces the standard title bar.
    expect(screen.getByTestId("music-mini-player").getAttribute("data-shape")).toBe("square");
    expect(container.querySelector(".lunac-window-header")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "播放队列" }));
    expect(window.lunac?.toggleWindow).toHaveBeenCalledWith("music-queue");
    expect(openWindow).not.toHaveBeenCalledWith("music-queue");
  });

  it("splits the mini-player top strip into left and right icon-only groups", () => {
    const closeWindow = vi.fn().mockResolvedValue(true);
    const minimizeWindow = vi.fn().mockResolvedValue(true);
    (window as unknown as { lunac: unknown }).lunac = {
      closeWindow,
      minimizeWindow,
      openWindow: vi.fn().mockResolvedValue(true),
      toggleWindow: vi.fn().mockResolvedValue(true),
      onWindowVisibility: () => () => {},
      platform: "win32",
      windowKind: "music",
    };
    render(<MusicWindow tracks={tracks} storageKey={null} pinned={false} />);
    fireEvent.click(screen.getByRole("button", { name: "迷你播放器" }));

    const mini = screen.getByTestId("music-mini-player");
    const bars = Array.from(mini.querySelectorAll(".lunac-music__mini-winbar"));
    expect(bars.map((bar) => bar.getAttribute("data-side"))).toEqual(["left", "right"]);
    const labels = bars.map((bar) =>
      Array.from(bar.querySelectorAll("button")).map((button) => button.getAttribute("aria-label")),
    );
    expect(labels).toEqual([
      ["退出迷你播放器", "置顶"],
      ["最小化", "关闭"],
    ]);
    // The middle of the strip is a drag handle, not a button.
    expect(mini.querySelector(".lunac-music__mini-drag")).toBeTruthy();
    // Pure icon-only: every control carries an SVG and no text label.
    for (const bar of bars) {
      for (const button of Array.from(bar.querySelectorAll("button"))) {
        expect(button.querySelector("svg")).toBeTruthy();
        expect((button.textContent ?? "").trim()).toBe("");
      }
    }

    fireEvent.click(screen.getByRole("button", { name: "最小化" }));
    expect(minimizeWindow).toHaveBeenCalledWith("music");
    fireEvent.click(screen.getByRole("button", { name: "关闭" }));
    expect(closeWindow).toHaveBeenCalledWith("music");
  });

  it("puts the transport in a hover overlay and the progress + track row below it", () => {
    (window as unknown as { lunac: unknown }).lunac = {
      openWindow: vi.fn().mockResolvedValue(true),
      toggleWindow: vi.fn().mockResolvedValue(true),
      onWindowVisibility: () => () => {},
      platform: "win32",
      windowKind: "music",
    };
    const { container: miniHost } = render(
      <MusicWindow
        tracks={tracks}
        storageKey={null}
        playback={{
          path: "D:/a.flac",
          title: "Song A",
          positionMs: 65_000,
          volume: 0.8,
          mode: "off",
          playing: true,
        }}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "迷你播放器" }));
    expect(miniHost.querySelector(".lunac-music")?.getAttribute("data-mini")).toBe("true");

    const overlay = screen
      .getByTestId("music-mini-player")
      .querySelector(".lunac-music__mini-overlay")!;
    const playLabels = Array.from(overlay.querySelectorAll("button")).map((button) =>
      button.getAttribute("aria-label"),
    );
    expect(playLabels).toEqual(["静音", "随机播放", "上一首", "暂停", "下一首", "循环模式"]);

    expect(screen.getByTestId("mini-time-elapsed").textContent).toBe("01:05");
    expect(screen.getByTestId("mini-time-total").textContent).toBe("01:05");
    expect(screen.getByTestId("mini-track-title").textContent).toBe("Song A");
    expect(screen.getByTestId("mini-track-artist").textContent).toBe("Artist");

    // The overlay is revealed by CSS hover, never by an always-on opacity rule.
    expect(cssBlock(".lunac-music__mini-overlay")).toMatch(/opacity:\s*0;/);
    expect(cssBlock(".lunac-music__mini-cover:hover .lunac-music__mini-overlay")).toMatch(
      /opacity:\s*1;/,
    );

    // Mute reuses the same volume channel: 0 and back to the remembered level.
    fireEvent.click(screen.getByRole("button", { name: "静音" }));
    expect(screen.getByRole("button", { name: "静音" }).getAttribute("aria-pressed")).toBe("true");
    fireEvent.click(screen.getByRole("button", { name: "静音" }));
    expect(screen.getByRole("button", { name: "静音" }).getAttribute("aria-pressed")).toBe("false");
  });

  it("closes the standalone queue window when exiting the mini-player", () => {
    const closeWindow = vi.fn().mockResolvedValue(true);
    const resizeMusicWindow = vi.fn().mockResolvedValue(true);
    (window as unknown as { lunac: unknown }).lunac = {
      openWindow: vi.fn().mockResolvedValue(true),
      closeWindow,
      toggleWindow: vi.fn().mockResolvedValue(true),
      resizeMusicWindow,
      onWindowVisibility: () => () => {},
      platform: "win32",
      windowKind: "music",
    };
    const { container } = render(<MusicWindow tracks={tracks} storageKey={null} />);

    fireEvent.click(screen.getByRole("button", { name: "迷你播放器" }));
    expect(container.querySelector(".lunac-music")?.getAttribute("data-mini")).toBe("true");
    expect(resizeMusicWindow).toHaveBeenLastCalledWith(true);

    fireEvent.click(screen.getByRole("button", { name: "退出迷你播放器" }));
    expect(container.querySelector(".lunac-music")?.getAttribute("data-mini")).toBe("false");
    expect(resizeMusicWindow).toHaveBeenLastCalledWith(false);
    expect(closeWindow).toHaveBeenCalledWith("music-queue");
  });
});

describe("MusicWindow playlist management", () => {
  beforeEach(() => {
    (window as unknown as { lunac?: unknown }).lunac = {
      getJson: async (route: string) => {
        if (route.startsWith("/api/core/fs/list")) {
          return {
            path: "D:/music",
            parent: null,
            entries: [{ name: "Albums", path: "D:/music/Albums", isDir: true }],
          };
        }
        return { ok: true, state: { library: { tracks: [] } } };
      },
      postJson: async () => ({ ok: true }),
    };
  });

  it("numbers liner rows and queue rows with pure Arabic numerals", () => {
    const more: MusicTrack[] = [
      ...tracks,
      { path: "D:/c.flac", title: "Song C" },
    ];
    const { container } = render(
      <MusicWindow tracks={more} queues={[]} storageKey={null} playback={{
        path: "D:/c.flac",
        title: "Song C",
        positionMs: 0,
        volume: 0.8,
        mode: "off",
        playing: false,
      }} />,
    );
    expect(
      Array.from(container.querySelectorAll(".lunac-music__index")).map(
        (node) => node.textContent,
      ),
    ).toEqual(["1", "2", "3"]);

    // A custom playlist makes the queue popover list the same tracks.
    fireEvent.click(screen.getByRole("button", { name: /全部曲目/ }));
    fireEvent.contextMenu(screen.getByText("Song A").closest("button")!, {
      clientX: 4,
      clientY: 6,
    });
    fireEvent.click(screen.getByRole("menuitem", { name: "加入队列" }));
    fireEvent.click(screen.getByRole("button", { name: "播放队列" }));
    expect(
      Array.from(container.querySelectorAll(".lunac-music__queue-index")).map(
        (node) => node.textContent,
      ),
    ).toEqual(["1"]);
  });

  it("polls player-status and shows the real duration instead of 00:00 / 00:01", async () => {
    const getJson = vi.fn(async (route: string) => {
      if (route === "/api/music/player-status") {
        return { ok: true, data: { path: "D:/a.flac", active: true, positionMs: 3200, durationMs: 65_000 } };
      }
      return { ok: true, state: { library: { tracks: [] } } };
    });
    (window as unknown as { lunac?: Record<string, unknown> }).lunac = {
      getJson,
      postJson: async () => ({ ok: true }),
    };
    const { container } = render(
      <MusicWindow tracks={[{ path: "D:/a.flac", title: "Song A" }]} storageKey={null} />,
    );
    fireEvent.doubleClick(screen.getByText("Song A"));
    expect(container.querySelector(".lunac-music__timecode")?.textContent).toContain(
      "00:00 / 00:00",
    );

    await waitFor(() =>
      expect(container.querySelector(".lunac-music__timecode")?.textContent).toBe(
        "00:03 / 01:05",
      ),
    );
    expect(getJson).toHaveBeenCalledWith("/api/music/player-status");
  });

  it("offers 添加歌曲 / 刷新 / 编辑 and the three add-folder modes", async () => {
    const postJson = vi.fn(async () => ({ ok: true }));
    (window as unknown as { lunac?: Record<string, unknown> }).lunac = {
      getJson: async () => ({
        path: "D:/music",
        parent: null,
        entries: [{ name: "Albums", path: "D:/music/Albums", isDir: true }],
      }),
      postJson,
    };
    render(<MusicWindow tracks={tracks} queues={[]} storageKey={null} />);

    const normal = Array.from(
      document.querySelectorAll(".lunac-music__liner-actions button"),
    ).map((node) => node.getAttribute("aria-label"));
    expect(normal).toEqual(["添加歌曲", "刷新", "编辑"]);

    fireEvent.click(screen.getByRole("button", { name: "添加歌曲" }));
    const picker = screen.getByRole("dialog", { name: "添加歌曲" });
    expect(picker.textContent).toContain("取消");
    expect(picker.textContent).toContain("添加");
    fireEvent.click(await screen.findByRole("option", { name: /Albums/ }));
    fireEvent.click(screen.getByRole("button", { name: "添加" }));

    const modeDialog = screen.getByRole("dialog", { name: "选择添加方式" });
    expect(modeDialog.textContent).toContain("从选中文件夹补充歌曲");
    expect(modeDialog.textContent).toContain("将选中的文件夹做成新歌单");
    expect(modeDialog.textContent).toContain("选中文件夹替换全部歌曲");

    fireEvent.click(screen.getByRole("button", { name: /选中文件夹替换全部歌曲/ }));
    await waitFor(() =>
      expect(postJson).toHaveBeenCalledWith("/api/music/library", {
        roots: ["D:/music/Albums"],
      }),
    );

    fireEvent.click(screen.getByRole("button", { name: "编辑" }));
    const editing = Array.from(
      document.querySelectorAll(".lunac-music__liner-actions button"),
    ).map((node) => node.getAttribute("aria-label"));
    expect(editing).toEqual(["添加到歌单", "从此歌单删除", "退出编辑态", "清空歌单"]);
    // Every edit-mode action is an icon-only circle, matching the normal bar.
    expect(
      Array.from(document.querySelectorAll(".lunac-music__liner-actions button")).every(
        (node) => node.classList.contains("lunac-music__liner-icon") && node.querySelector("svg"),
      ),
    ).toBe(true);
    expect(screen.getByText("已选 0 首")).toBeTruthy();
    expect(
      (screen.getByRole("button", { name: "添加到歌单" }) as HTMLButtonElement).disabled,
    ).toBe(true);

    fireEvent.click(screen.getByRole("button", { name: "退出编辑态" }));
    expect(screen.getByRole("button", { name: "刷新" })).toBeTruthy();
  });

  it("makes a folder into a new playlist and opens the editor for it", async () => {
    const scanned = [{ id: "t9", path: "D:/music/Albums/nine.mp3", title: "Nine" }];
    const postJson = vi.fn(async (route: string) => {
      if (route === "/api/music/scan") {
        return { ok: true, count: 1, tracks: scanned };
      }
      return { ok: true };
    });
    (window as unknown as { lunac?: Record<string, unknown> }).lunac = {
      getJson: async () => ({
        path: "D:/music",
        parent: null,
        entries: [{ name: "Albums", path: "D:/music/Albums", isDir: true }],
      }),
      postJson,
    };
    const { container } = render(
      <MusicWindow tracks={tracks} queues={[]} storageKey={null} />,
    );

    fireEvent.click(screen.getByRole("button", { name: "添加歌曲" }));
    fireEvent.click(await screen.findByRole("option", { name: /Albums/ }));
    fireEvent.click(screen.getByRole("button", { name: "添加" }));
    fireEvent.click(screen.getByRole("button", { name: /将选中的文件夹做成新歌单/ }));

    const editor = await screen.findByRole("dialog", { name: "编辑歌单" });
    await waitFor(() =>
      expect((screen.getByLabelText("歌单名称") as HTMLInputElement).value).toBe("Albums"),
    );
    expect(
      editor.querySelector(".lunac-music__pe-list")?.textContent?.toLowerCase(),
    ).toContain("nine");
    await waitFor(() =>
      expect(postJson).toHaveBeenCalledWith("/api/music/scan", {
        path: "D:/music/Albums",
      }),
    );
    expect(
      Array.from(container.querySelectorAll(".lunac-music__stack-item")).map(
        (node) => node.getAttribute("title"),
      ),
    ).toContain("Albums");
  });

  it("adds checked tracks to several playlists at once", async () => {
    const postJson = vi.fn(async (_route: string, _body: unknown): Promise<unknown> => ({ ok: true }));
    (window as unknown as { lunac?: Record<string, unknown> }).lunac = {
      getJson: async (route: string) =>
        route.startsWith("/api/core/fs/list")
          ? { path: "D:/", parent: null, entries: [] }
          : { ok: true, state: { library: { tracks: [] } } },
      postJson,
    };
    const queues: MusicQueue[] = [
      { id: "q1", name: "First", paths: [] },
      { id: "q2", name: "Second", paths: [] },
    ];
    render(<MusicWindow tracks={tracks} queues={queues} storageKey={null} />);

    fireEvent.click(screen.getByRole("button", { name: "编辑" }));
    fireEvent.click(screen.getByText("Song A"));
    expect(screen.getByText("已选 1 首")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "添加到歌单" }));

    const dialog = screen.getByRole("dialog", { name: "添加到歌单" });
    const choice = (name: string) =>
      Array.from(dialog.querySelectorAll('.lunac-music__pe-choice')).find((node) =>
        node.textContent?.includes(name),
      ) as HTMLButtonElement;
    fireEvent.click(choice("First"));
    fireEvent.click(choice("Second"));
    fireEvent.click(screen.getByRole("button", { name: "完成" }));

    await waitFor(() => {
      const call = postJson.mock.calls.find((item) => item[0] === "/api/music/queues");
      expect(call).toBeTruthy();
      const saved = (call as unknown as [string, { queues: MusicQueue[] }])[1].queues;
      expect(saved.find((queue) => queue.id === "q1")?.paths).toEqual(["D:/a.flac"]);
      expect(saved.find((queue) => queue.id === "q2")?.paths).toEqual(["D:/a.flac"]);
    });
    expect(screen.queryByRole("dialog", { name: "添加到歌单" })).toBeNull();
  });

  it("opens the playlist editor from the vinyl cover, adds library tracks and saves", async () => {
    const postJson = vi.fn(async (_route: string, _body: unknown): Promise<unknown> => ({ ok: true }));
    (window as unknown as { lunac?: Record<string, unknown> }).lunac = {
      getJson: async () => ({ ok: true, state: { library: { tracks: [] } } }),
      postJson,
    };
    render(<MusicWindow tracks={tracks} queues={[]} storageKey={null} />);

    mockVinylRect(screen.getByTestId("music-vinyl"));
    fireEvent.click(screen.getByTestId("music-vinyl"), { clientX: 100, clientY: 120 });
    expect(screen.getByRole("dialog", { name: "编辑歌单" })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "进入编辑态" }));
    const editorDialog = screen.getByRole("dialog", { name: "编辑歌单" });
    const editorIcon = (label: string) =>
      editorDialog.querySelector(
        `.lunac-music__pe-icon-btn[aria-label="${label}"]`,
      ) as HTMLButtonElement;
    expect(editorIcon("添加歌曲").querySelector("svg")).toBeTruthy();
    expect(editorIcon("退出编辑态").querySelector("svg")).toBeTruthy();
    fireEvent.click(editorIcon("添加歌曲"));
    const add = screen.getByRole("dialog", { name: "从全部曲目添加歌曲" });
    fireEvent.change(screen.getByLabelText("搜索全部曲目"), {
      target: { value: "Song B" },
    });
    expect(add.textContent).toContain("Song B");
    expect(add.textContent).not.toContain("Song A");
    fireEvent.click(
      Array.from(add.querySelectorAll(".lunac-music__pe-pick")).find((node) =>
        node.textContent?.includes("Song B"),
      ) as HTMLElement,
    );
    fireEvent.click(screen.getByRole("button", { name: /添加\(1\)/ }));
    expect(add.querySelectorAll(".lunac-music__pe-pick[data-checked=\"true\"]").length).toBe(1);
    // The per-row delete is a trash icon button, not a text label.
    expect(editorIcon("移除 Song B").getAttribute("title")).toBe("删除");
    expect(editorIcon("选择目录").querySelector("svg")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    expect(screen.queryByRole("dialog", { name: "编辑歌单" })).toBeNull();
    await waitFor(() => {
      const call = postJson.mock.calls.find((item) => item[0] === "/api/music/queues");
      expect(call).toBeTruthy();
      const saved = (call as unknown as [string, { queues: MusicQueue[] }])[1].queues;
      expect(saved[0].paths).toEqual(["D:/b.flac"]);
    });
  });

  it("right-clicks a playlist disc to edit/delete it and drags to reorder", async () => {
    const postJson = vi.fn(async (_route: string, _body: unknown): Promise<unknown> => ({ ok: true }));
    (window as unknown as { lunac?: Record<string, unknown> }).lunac = {
      getJson: async (route: string) =>
        route.startsWith("/api/core/fs/list")
          ? { path: "D:/", parent: null, entries: [] }
          : { ok: true, state: { library: { tracks: [] } } },
      postJson,
    };
    const queues: MusicQueue[] = [
      { id: "q1", name: "One", paths: [] },
      { id: "q2", name: "Two", paths: [] },
    ];
    const { container } = render(
      <MusicWindow tracks={tracks} queues={queues} storageKey={null} />,
    );
    const disc = (name: string) =>
      container.querySelector(`.lunac-music__stack-item[title="${name}"]`) as HTMLElement;

    fireEvent.contextMenu(disc("One"), { clientX: 20, clientY: 30 });
    const menu = screen.getByRole("menu", { name: "歌单操作" });
    expect(menu.textContent).toContain("编辑歌单");
    expect(menu.textContent).toContain("删除歌单");
    fireEvent.click(screen.getByRole("menuitem", { name: "编辑歌单" }));
    expect(screen.getByRole("dialog", { name: "编辑歌单" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "取消" }));

    // Drag "Two" onto "One": Two moves to the first slot.
    fireEvent.dragStart(disc("Two"));
    fireEvent.dragOver(disc("One"));
    expect(disc("One").getAttribute("data-drag-over")).toBe("true");
    fireEvent.drop(disc("One"));
    const order = () =>
      Array.from(container.querySelectorAll(".lunac-music__stack-item")).map((node) =>
        node.getAttribute("title"),
      );
    expect(order()).toEqual(["全部曲目", "Two", "One"]);
    await waitFor(() => {
      const call = postJson.mock.calls.find((item) => item[0] === "/api/music/queues");
      expect(call).toBeTruthy();
      const saved = (call as unknown as [string, { queues: MusicQueue[] }])[1].queues;
      expect(saved.map((queue) => queue.id)).toEqual(["q2", "q1"]);
    });

    fireEvent.contextMenu(disc("Two"), { clientX: 20, clientY: 30 });
    fireEvent.click(screen.getByRole("menuitem", { name: "删除歌单" }));
    expect(order()).toEqual(["全部曲目", "One"]);
  });

  it("right-clicks 全部曲目 for 编辑歌单 only and edits the library folder", async () => {
    const postJson = vi.fn(async (_route: string, _body: unknown): Promise<unknown> => ({
      ok: true,
    }));
    (window as unknown as { lunac?: Record<string, unknown> }).lunac = {
      getJson: async (route: string) =>
        route.startsWith("/api/core/fs/list")
          ? {
              path: "D:/",
              parent: null,
              entries: [{ name: "Music", path: "D:/NewMusic", isDir: true }],
            }
          : { ok: true, state: { library: { tracks: [] } } },
      postJson,
    };
    const { container } = render(
      <MusicWindow tracks={tracks} queues={[]} storageKey={null} />,
    );
    const all = container.querySelector('.lunac-music__stack-item[title="全部曲目"]') as HTMLElement;

    fireEvent.contextMenu(all, { clientX: 12, clientY: 14 });
    const menu = screen.getByRole("menu", { name: "歌单操作" });
    expect(menu.textContent).toContain("编辑歌单");
    expect(menu.textContent).not.toContain("删除歌单");
    expect(screen.queryByRole("menuitem", { name: "删除歌单" })).toBeNull();

    fireEvent.click(screen.getByRole("menuitem", { name: "编辑歌单" }));
    const editor = screen.getByRole("dialog", { name: "编辑歌单" });
    const name = screen.getByLabelText("歌单名称") as HTMLInputElement;
    expect(name.value).toBe("全部曲目");
    expect(name.readOnly).toBe(true);
    // The folder field starts on the current library root.
    expect((screen.getByLabelText("歌曲目录") as HTMLInputElement).value).toBe("D:/");

    fireEvent.click(editor.querySelector('.lunac-music__pe-icon-btn[aria-label="选择目录"]') as HTMLElement);
    fireEvent.click(await screen.findByRole("option", { name: /Music/ }));
    fireEvent.click(screen.getByRole("button", { name: "添加" }));
    await waitFor(() =>
      expect((screen.getByLabelText("歌曲目录") as HTMLInputElement).value).toBe("D:/NewMusic"),
    );

    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() =>
      expect(postJson).toHaveBeenCalledWith("/api/music/library", {
        roots: ["D:/NewMusic"],
      }),
    );
    expect(screen.queryByRole("dialog", { name: "编辑歌单" })).toBeNull();
  });

  it("adds a track to a playlist from the 添加到歌单 context submenu", async () => {
    const postJson = vi.fn(async (_route: string, _body: unknown): Promise<unknown> => ({
      ok: true,
    }));
    (window as unknown as { lunac?: Record<string, unknown> }).lunac = {
      getJson: async () => ({ ok: true, state: { library: { tracks: [] } } }),
      postJson,
    };
    const queues: MusicQueue[] = [
      { id: "q1", name: "Favorites", paths: [] },
      { id: "q2", name: "Roadtrip", paths: [] },
    ];
    render(<MusicWindow tracks={tracks} queues={queues} storageKey={null} />);

    fireEvent.contextMenu(screen.getByText("Song A").closest("button")!, {
      clientX: 30,
      clientY: 40,
    });
    const item = screen.getByRole("menuitem", { name: /添加到歌单/ });
    expect(item.textContent).toContain("\u25B8");
    fireEvent.mouseEnter(item);

    const submenu = screen.getByRole("menu", { name: "选择目标歌单" });
    expect(submenu.textContent).toContain("+ 新建歌单");
    expect(submenu.textContent).toContain("Favorites");
    expect(submenu.textContent).toContain("Roadtrip");

    fireEvent.change(screen.getByLabelText("搜索歌单"), { target: { value: "road" } });
    expect(submenu.textContent).not.toContain("Favorites");
    expect(submenu.textContent).toContain("Roadtrip");

    fireEvent.click(
      Array.from(submenu.querySelectorAll(".lunac-music__context-playlist")).find((node) =>
        node.textContent?.includes("Roadtrip"),
      ) as HTMLElement,
    );
    await waitFor(() => {
      const call = postJson.mock.calls.find((item2) => item2[0] === "/api/music/queues");
      expect(call).toBeTruthy();
      const saved = (call as unknown as [string, { queues: MusicQueue[] }])[1].queues;
      expect(saved.find((queue) => queue.id === "q2")?.paths).toEqual(["D:/a.flac"]);
      expect(saved.find((queue) => queue.id === "q1")?.paths).toEqual([]);
    });
    // The row now carries the check glyph.
    expect(
      Array.from(submenu.querySelectorAll(".lunac-music__context-playlist")).find((node) =>
        node.textContent?.includes("Roadtrip"),
      )?.getAttribute("data-checked"),
    ).toBe("true");
  });

  it("creates a playlist from the submenu and opens the editor for it", async () => {
    const postJson = vi.fn(async (_route: string, _body: unknown): Promise<unknown> => ({
      ok: true,
    }));
    (window as unknown as { lunac?: Record<string, unknown> }).lunac = {
      getJson: async () => ({ ok: true, state: { library: { tracks: [] } } }),
      postJson,
    };
    render(<MusicWindow tracks={tracks} queues={[]} storageKey={null} />);

    fireEvent.contextMenu(screen.getByText("Song B").closest("button")!, {
      clientX: 30,
      clientY: 40,
    });
    fireEvent.click(screen.getByRole("menuitem", { name: /添加到歌单/ }));
    fireEvent.click(screen.getByRole("menuitem", { name: /新建歌单/ }));

    expect(screen.getByRole("dialog", { name: "编辑歌单" })).toBeTruthy();
    expect(screen.queryByRole("menu", { name: "曲目操作" })).toBeNull();
    await waitFor(() => {
      const call = postJson.mock.calls.find((item) => item[0] === "/api/music/queues");
      expect(call).toBeTruthy();
      const saved = (call as unknown as [string, { queues: MusicQueue[] }])[1].queues;
      expect(saved).toHaveLength(1);
      expect(saved[0].paths).toEqual(["D:/b.flac"]);
    });
  });

  it("clears a playlist's paths and folder so 刷新 cannot re-import them", async () => {
    const postJson = vi.fn(async (_route: string, _body: unknown): Promise<unknown> => ({
      ok: true,
      count: 1,
      tracks: [{ id: "t1", path: "D:/music/Albums/one.mp3", title: "One" }],
    }));
    (window as unknown as { lunac?: Record<string, unknown> }).lunac = {
      getJson: async () => ({ ok: true, state: { library: { tracks: [] } } }),
      postJson,
    };
    const queues: MusicQueue[] = [
      { id: "q1", name: "Albums", folder: "D:/music/Albums", paths: ["D:/a.flac"] },
    ];
    render(<MusicWindow tracks={tracks} queues={queues} storageKey={null} />);

    fireEvent.click(screen.getByRole("button", { name: /Albums/ }));
    fireEvent.click(screen.getByRole("button", { name: "编辑" }));
    fireEvent.click(screen.getByText("Song A"));
    expect(screen.getByText("已选 1 首")).toBeTruthy();

    const trash = screen.getByRole("button", { name: "清空歌单" });
    expect(trash.getAttribute("title")).toBe("清空歌单并移除绑定目录");
    expect(trash.querySelector("svg")).toBeTruthy();
    fireEvent.click(trash);

    await waitFor(() => {
      const call = postJson.mock.calls.find((item) => item[0] === "/api/music/queues");
      expect(call).toBeTruthy();
      const saved = (call as unknown as [string, { queues: MusicQueue[] }])[1].queues;
      expect(saved[0].paths).toEqual([]);
      expect(saved[0].folder).toBe("");
    });
    // The selection is dropped once the playlist is emptied.
    expect(screen.queryByText(/已选 1 首/)).toBeNull();

    // 刷新 no longer scans the unbound folder back into the playlist. A props
    // driven window never rescans at all, so 刷新 must stay daemon-silent.
    postJson.mockClear();
    fireEvent.click(screen.getByRole("button", { name: "退出编辑态" }));
    fireEvent.click(screen.getByRole("button", { name: "刷新" }));
    expect(
      postJson.mock.calls.filter(
        (call) => call[0] === "/api/music/scan" && (call[1] as { path?: string }).path,
      ),
    ).toHaveLength(0);
    expect(postJson).not.toHaveBeenCalledWith("/api/music/scan", {
      path: "D:/music/Albums",
    });
    expect(screen.queryByText("One")).toBeNull();
  });

  it("clears 全部曲目 through the library API without touching disk files", async () => {
    const postJson = vi.fn(async (_route: string, _body: unknown): Promise<unknown> => ({
      ok: true,
    }));
    (window as unknown as { lunac?: Record<string, unknown> }).lunac = {
      getJson: async () => ({ ok: true, state: { library: { tracks: [] } } }),
      postJson,
    };
    const { container } = render(
      <MusicWindow tracks={tracks} queues={[]} storageKey={null} />,
    );

    fireEvent.click(screen.getByRole("button", { name: "编辑" }));
    fireEvent.click(screen.getByText("Song A"));
    fireEvent.click(screen.getByRole("button", { name: "清空歌单" }));

    await waitFor(() =>
      expect(postJson).toHaveBeenCalledWith("/api/music/library", {
        roots: [],
        tracks: [],
      }),
    );
    expect(container.querySelectorAll(".lunac-music__track")).toHaveLength(0);
    expect(screen.getByText("已选 0 首")).toBeTruthy();
  });
});

describe("MusicWindow exit logic", () => {
  it("keeps playing on minimize (document.hidden) and pauses only on a real hide push", async () => {
    const postJson = vi.fn().mockResolvedValue({ ok: true });
    const push: { visibility: ((payload: { kind: string; visible: boolean }) => void) | null } = {
      visibility: null,
    };
    (window as unknown as { lunac: unknown }).lunac = {
      getJson: async () => ({ ok: true, state: { library: { tracks: [] } } }),
      postJson,
      onWindowVisibility: (callback: (payload: { kind: string; visible: boolean }) => void) => {
        push.visibility = callback;
        return () => {
          push.visibility = null;
        };
      },
    };
    render(<MusicWindow tracks={tracks} storageKey={null} />);
    fireEvent.click(screen.getByText("Song A"));
    expect(screen.getByRole("button", { name: "暂停" })).toBeTruthy();
    expect(push.visibility).toBeTruthy();

    // Minimizing marks the document hidden in Chromium; playback must survive it.
    const hiddenSpy = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
    fireEvent(document, new Event("visibilitychange"));
    expect(postJson).not.toHaveBeenCalledWith("/api/music/pause", expect.anything());
    expect(screen.getByRole("button", { name: "暂停" })).toBeTruthy();
    hiddenSpy.mockRestore();

    // A genuine close/hide from the main process still pauses the daemon.
    push.visibility?.({ kind: "music", visible: false });
    await waitFor(() => expect(postJson).toHaveBeenCalledWith("/api/music/pause", {}));
    await waitFor(() => expect(screen.getByRole("button", { name: "播放" })).toBeTruthy());
  });
});

describe("MusicQueueWindow", () => {
  it("renders the persisted queue, marks the playing track and removes entries", () => {
    window.localStorage.setItem(
      MUSIC_STATE_KEY,
      encodeMusicState({
        playback: { path: "D:/b.flac", title: "Song B", mode: "off" },
        queues: [
          { id: "q1", name: "Saved", paths: ["D:/a.flac", "D:/b.flac", "D:/c.flac"] },
        ],
        activeQueue: "q1",
      }),
    );
    render(<MusicQueueWindow />);
    expect(screen.getByText("Saved")).toBeTruthy();
    expect(screen.getByLabelText("正在播放")).toBeTruthy();
    // `a` 已经播过，不再出现在「接下来播放」里；`c` 才是接下来要播的那一首。
    expect(screen.queryByText("a")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "从队列移除 c" }));
    expect(screen.queryByText("c")).toBeNull();
  });

  it("closes its own window from the top-right close button", () => {
    const closeWindow = vi.fn().mockResolvedValue(true);
    (window as unknown as { lunac: unknown }).lunac = { closeWindow };
    render(<MusicQueueWindow />);

    const close = screen.getByRole("button", { name: "关闭播放队列" });
    expect(close.getAttribute("title")).toBe("关闭");
    expect(close.querySelector("svg")).toBeTruthy();
    fireEvent.click(close);
    expect(closeWindow).toHaveBeenCalledWith("music-queue");
  });

  it("prefers the onClose prop over the bridge", () => {
    const closeWindow = vi.fn().mockResolvedValue(true);
    const onClose = vi.fn();
    (window as unknown as { lunac: unknown }).lunac = { closeWindow };
    render(<MusicQueueWindow onClose={onClose} />);

    fireEvent.click(screen.getByRole("button", { name: "关闭播放队列" }));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(closeWindow).not.toHaveBeenCalled();
  });

  it("mirrors the main window sections from the persisted snapshot", () => {
    window.localStorage.setItem(
      MUSIC_STATE_KEY,
      encodeMusicState({
        playback: { path: "D:/b.flac", title: "Song B", mode: "off" },
        queues: [
          { id: "q1", name: "Saved", paths: ["D:/a.flac", "D:/b.flac", "D:/c.flac"] },
        ],
        activeQueue: "q1",
        playNext: ["D:/z.flac"],
      }),
    );
    render(<MusicQueueWindow />);

    expect(screen.getByLabelText("接下来播放")).toBeTruthy();
    expect(screen.getByLabelText("手动插播")).toBeTruthy();
    expect(screen.getByText("z")).toBeTruthy();
    expect(screen.getByText("c")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "移出手动插播 z" }));
    expect(screen.queryByText("z")).toBeNull();
  });
});

/* ------------------------------------------------------------------ */
/* Deterministic shuffle queue + upcoming playback queue              */
/* ------------------------------------------------------------------ */

const queueTracks: MusicTrack[] = [
  { path: "D:/a.flac", title: "Song A" },
  { path: "D:/b.flac", title: "Song B" },
  { path: "D:/c.flac", title: "Song C" },
  { path: "D:/d.flac", title: "Song D" },
];

const pathsOf = (list: readonly MusicTrack[]) => list.map((track) => track.path);

describe("buildShuffleOrder", () => {
  it("pins the current track at index 0 and keeps every track once", () => {
    const order = buildShuffleOrder(queueTracks, "D:/c.flac");
    expect(order[0]).toBe("D:/c.flac");
    expect(order).toHaveLength(queueTracks.length);
    expect([...order].sort()).toEqual(pathsOf(queueTracks).sort());
    expect(new Set(order).size).toBe(queueTracks.length);
  });

  it("is deterministic for a fixed rng and shuffles the tail", () => {
    const first = buildShuffleOrder(queueTracks, "D:/c.flac", () => 0.5);
    const second = buildShuffleOrder(queueTracks, "D:/c.flac", () => 0.5);
    expect(first).toEqual(second);
    expect(first[0]).toBe("D:/c.flac");
    // Without a current track the whole list is shuffled but still complete.
    const all = buildShuffleOrder(queueTracks, null, () => 0);
    expect([...all].sort()).toEqual(pathsOf(queueTracks).sort());
  });
});

describe("buildUpcomingQueue", () => {
  it("shuffle: lists the random tail after the current track", () => {
    const queue = buildUpcomingQueue({
      tracks: queueTracks,
      currentPath: "D:/c.flac",
      mode: "shuffle",
      playNext: [],
      shuffleOrder: ["D:/c.flac", "D:/a.flac", "D:/d.flac", "D:/b.flac"],
    });
    expect(queue.current?.path).toBe("D:/c.flac");
    expect(queue.manualNext).toEqual([]);
    expect(pathsOf(queue.upcoming)).toEqual(["D:/a.flac", "D:/d.flac", "D:/b.flac"]);
    expect(queue.modeNote).toBeUndefined();
  });

  it("off: lists only the remaining tracks after the current one", () => {
    const queue = buildUpcomingQueue({
      tracks: queueTracks,
      currentPath: "D:/b.flac",
      mode: "off",
      playNext: [],
      shuffleOrder: [],
    });
    expect(pathsOf(queue.upcoming)).toEqual(["D:/c.flac", "D:/d.flac"]);
  });

  it("repeat_all: wraps around to the head of the playlist", () => {
    const queue = buildUpcomingQueue({
      tracks: queueTracks,
      currentPath: "D:/c.flac",
      mode: "repeat_all",
      playNext: [],
      shuffleOrder: [],
    });
    expect(pathsOf(queue.upcoming)).toEqual([
      "D:/d.flac",
      "D:/a.flac",
      "D:/b.flac",
    ]);
  });

  it("repeat_one: keeps upcoming empty and explains the mode", () => {
    const queue = buildUpcomingQueue({
      tracks: queueTracks,
      currentPath: "D:/b.flac",
      mode: "repeat_one",
      playNext: [],
      shuffleOrder: [],
    });
    expect(queue.upcoming).toEqual([]);
    expect(queue.modeNote).toBe(REPEAT_ONE_QUEUE_NOTE);
    expect(queue.modeNote).toBe("单曲循环中：播完后重复当前曲目");
  });

  it("keeps manual playNext entries first and out of upcoming", () => {
    const queue = buildUpcomingQueue({
      tracks: queueTracks,
      currentPath: "D:/a.flac",
      mode: "off",
      playNext: ["D:/d.flac"],
      shuffleOrder: [],
    });
    expect(queue.current?.path).toBe("D:/a.flac");
    expect(pathsOf(queue.manualNext)).toEqual(["D:/d.flac"]);
    expect(pathsOf(queue.upcoming)).toEqual(["D:/b.flac", "D:/c.flac"]);
  });
});

describe("MusicWindow play-queue popover", () => {
  it("shows the upcoming shuffled tracks instead of an empty queue", () => {
    const { container } = render(
      <MusicWindow
        tracks={queueTracks}
        storageKey={null}
        playback={{
          path: "D:/b.flac",
          title: "Song B",
          positionMs: 0,
          volume: 0.8,
          mode: "shuffle",
          playing: true,
        }}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "播放队列" }));
    const popover = container.querySelector(".lunac-music__queue-popover");
    expect(popover).toBeTruthy();
    expect(popover?.textContent).not.toContain("队列为空");
    expect(screen.getByLabelText("正在播放")).toBeTruthy();
    expect(screen.getByLabelText("接下来播放")).toBeTruthy();
    // 另外三首随机曲目都在队列里，当前曲只出现在「正在播放」。
    const upcoming = Array.from(
      popover?.querySelectorAll('[aria-label="接下来播放"] .lunac-music__queue-title') ?? [],
    ).map((node) => node.textContent);
    expect(upcoming).toHaveLength(queueTracks.length - 1);
    expect(upcoming).not.toContain("Song B");
  });

  it("surfaces the repeat-one note and keeps upcoming empty", () => {
    const { container } = render(
      <MusicWindow
        tracks={queueTracks}
        storageKey={null}
        playback={{
          path: "D:/b.flac",
          title: "Song B",
          positionMs: 0,
          volume: 0.8,
          mode: "repeat_one",
          playing: true,
        }}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "播放队列" }));
    const popover = container.querySelector(".lunac-music__queue-popover");
    expect(popover?.textContent).toContain(REPEAT_ONE_QUEUE_NOTE);
    expect(
      popover?.querySelectorAll('[aria-label="接下来播放"] .lunac-music__queue-title').length,
    ).toBe(0);
  });
});
