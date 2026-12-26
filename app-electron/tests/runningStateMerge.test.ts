import { describe, expect, it } from "vitest";

import { mergeLiveRunningIds } from "../src/renderer/windows/router/sessionHelpers";

describe("mergeLiveRunningIds", () => {
  it("adds a genuinely live session", () => {
    expect(mergeLiveRunningIds([], ["s1"], new Map(), 1_000)).toEqual(["s1"]);
  });

  it("keeps already-known sessions without duplicating them", () => {
    expect(mergeLiveRunningIds(["s1"], ["s1", "s2"], new Map(), 1_000)).toEqual(["s1", "s2"]);
  });

  it("does not resurrect a session that just finished (stale slot poll)", () => {
    const endedAt = new Map([["s1", 10_000]]);
    // 1s after the terminal frame: the daemon still reports the slot running.
    expect(mergeLiveRunningIds([], ["s1"], endedAt, 11_000)).toEqual([]);
    // Inside the 4s grace window it stays out.
    expect(mergeLiveRunningIds([], ["s1"], endedAt, 13_900)).toEqual([]);
    // Past the window the poll is trusted again.
    expect(mergeLiveRunningIds([], ["s1"], endedAt, 14_100)).toEqual(["s1"]);
  });

  it("still merges other live sessions while one has just ended", () => {
    const endedAt = new Map([["s1", 10_000]]);
    expect(mergeLiveRunningIds([], ["s1", "s2"], endedAt, 11_000)).toEqual(["s2"]);
  });

  it("is strict: the grace window is exclusive at its edge", () => {
    const endedAt = new Map([["s1", 10_000]]);
    expect(mergeLiveRunningIds([], ["s1"], endedAt, 10_500, 4_000)).toEqual([]);
    expect(mergeLiveRunningIds([], ["s1"], endedAt, 14_001, 4_000)).toEqual(["s1"]);
  });
});
