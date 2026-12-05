import { describe, expect, it } from "vitest";

import {
  decodeMusicState,
  encodeMusicState,
  formatDuration,
  lyricIndexAt,
  type MusicLyricLine,
} from "../src/renderer/windows/plugins/MusicWindow";

describe("music helpers", () => {
  it("formats track durations", () => {
    expect(formatDuration(0)).toBe("0:00");
    expect(formatDuration(65_000)).toBe("1:05");
    expect(formatDuration(3_725_000)).toBe("62:05");
    expect(formatDuration(undefined)).toBe("0:00");
  });

  it("finds the active lyric line", () => {
    const lines: MusicLyricLine[] = [
      { timeMs: 0, text: "one" },
      { timeMs: 1_000, text: "two" },
      { timeMs: 2_000, text: "three" },
    ];
    expect(lyricIndexAt(lines, -1)).toBe(-1);
    expect(lyricIndexAt(lines, 0)).toBe(0);
    expect(lyricIndexAt(lines, 1_500)).toBe(1);
    expect(lyricIndexAt(lines, 9_000)).toBe(2);
  });

  it("round-trips persisted playback/spotify/queues and rejects corrupt data", () => {
    const raw = encodeMusicState({
      playback: { path: "D:/a.flac", title: "A", positionMs: 1200, volume: 0.5, mode: "repeat_one", playing: true },
      spotify: { connected: true, clientId: "id", port: 51789, device: "desk" },
      queues: [{ id: "q1", name: "Favorites", paths: ["D:/a.flac"] }],
    });
    const decoded = decodeMusicState(raw);
    expect(decoded?.playback?.title).toBe("A");
    expect(decoded?.playback?.mode).toBe("repeat_one");
    expect(decoded?.spotify?.connected).toBe(true);
    expect(decoded?.spotify?.port).toBe(51789);
    expect(decoded?.queues?.[0].name).toBe("Favorites");
    expect(decodeMusicState("not json")).toBeNull();
    expect(decodeMusicState(null)).toBeNull();
  });
});
