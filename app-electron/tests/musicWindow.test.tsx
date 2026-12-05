// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  MusicWindow,
  decodeMusicState,
  type MusicLyricLine,
  type MusicQueue,
  type MusicTrack,
  type SpotifySession,
} from "../src/renderer/windows/plugins/MusicWindow";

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

beforeEach(() => window.localStorage.clear());
afterEach(cleanup);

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

    fireEvent.click(screen.getByRole("button", { name: "新建歌单" }));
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

  it("switches to online tracks", () => {
    render(<MusicWindow tracks={tracks} onlineTracks={online} storageKey={null} />);
    fireEvent.click(screen.getByRole("tab", { name: "在线" }));
    expect(screen.getByText("Online C")).toBeTruthy();
    expect(screen.queryByText("Song A")).toBeNull();
  });
});
