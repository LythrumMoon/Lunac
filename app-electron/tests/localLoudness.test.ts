/**
 * 音乐插件「本地播放」专属响度统一（LUFS 归一 + -1 dBTP 软限幅）。
 * 只测纯计算与缓存，Web Audio 节点由 MusicWindow 组装。
 */
import { describe, expect, it } from "vitest";

import {
  LOUDNESS_CACHE_KEY,
  LOUDNESS_STORAGE_KEY,
  LOUDNESS_TARGETS,
  LIMITER_CEILING_DB,
  LIMITER_CEILING_LINEAR,
  MAX_GAIN_DB,
  clearLoudnessCache,
  daemonFileRoute,
  dbToLinear,
  estimateLufs,
  limiterCurve,
  limiterSettings,
  linearToDb,
  loudnessCacheKey,
  loudnessGain,
  lufsFromRms,
  readCachedLufs,
  readLoudnessMode,
  rmsOf,
  writeCachedLufs,
  writeLoudnessMode,
} from "../src/renderer/windows/plugins/localLoudness";

/** 极简内存 Storage，避免依赖 jsdom。 */
function memoryStorage(): Storage {
  const map = new Map<string, string>();
  return {
    get length() {
      return map.size;
    },
    clear: () => map.clear(),
    getItem: (key: string) => (map.has(key) ? (map.get(key) as string) : null),
    key: (index: number) => Array.from(map.keys())[index] ?? null,
    removeItem: (key: string) => {
      map.delete(key);
    },
    setItem: (key: string, value: string) => {
      map.set(key, value);
    },
  } as Storage;
}

describe("loudness math", () => {
  it("converts between dB and linear gain", () => {
    expect(dbToLinear(0)).toBe(1);
    expect(dbToLinear(-6)).toBeCloseTo(0.5012, 3);
    expect(linearToDb(1)).toBeCloseTo(0, 6);
    expect(linearToDb(0)).toBe(-120);
  });

  it("measures RMS over the whole buffer and treats silence as -70 LUFS", () => {
    expect(rmsOf([0.5, -0.5, 0.5, -0.5])).toBeCloseTo(0.5, 6);
    expect(rmsOf([])).toBe(0);
    expect(lufsFromRms(0)).toBe(-70);
    expect(lufsFromRms(1)).toBeCloseTo(-0.691, 3);
  });

  it("estimates LUFS across channels", () => {
    const lufs = estimateLufs([
      [0.25, -0.25, 0.25, -0.25],
      [0.25, -0.25, 0.25, -0.25],
    ]);
    expect(lufs).toBeCloseTo(lufsFromRms(0.25), 6);
    expect(estimateLufs([[], []])).toBe(-70);
  });
});

describe("loudnessGain", () => {
  it("is a transparent bypass when the mode is off", () => {
    expect(loudnessGain("off", -22)).toBe(1);
    expect(loudnessGain("off", -8)).toBe(1);
  });

  it("lifts a quiet track to the -11 LUFS target (Spotify Loud)", () => {
    // M-2：默认目标从 -14 提到 -11 LUFS；原始 -20 LUFS ⇒ +9 dB。
    expect(LOUDNESS_TARGETS.standard).toBe(-11);
    expect(LOUDNESS_TARGETS.loud).toBe(-11);
    expect(loudnessGain("standard", -20)).toBeCloseTo(dbToLinear(9), 4);
  });

  it("never cuts a track that already sits at or above -11 LUFS", () => {
    // M-2 只抬弱不压强：-11 LUFS 之上不再往下砍增益（下限 1.0），峰值交给限幅器。
    expect(loudnessGain("standard", -11)).toBeCloseTo(1, 6);
    expect(loudnessGain("standard", -9)).toBeCloseTo(1, 6);
    expect(loudnessGain("loud", 5)).toBeCloseTo(1, 6);
    expect(loudnessGain("standard", -9)).toBeGreaterThanOrEqual(1);
  });

  it("clamps the positive compensation at +16 dB and ignores silent tracks", () => {
    // M-2：弱音最大正向补偿从 +12 dB（×4.0）放宽到 +16 dB（×6.3）。
    expect(MAX_GAIN_DB).toBe(16);
    const capped = loudnessGain("standard", -60);
    expect(capped).toBeCloseTo(dbToLinear(MAX_GAIN_DB), 4);
    expect(capped).toBeCloseTo(6.3, 1);
    expect(loudnessGain("standard", -70)).toBe(1);
    expect(loudnessGain("standard", Number.NaN)).toBe(1);
  });

  it("raises a quiet track to the target but leaves a loud one untouched", () => {
    const quiet = dbToLinear(-20) * loudnessGain("standard", -20);
    expect(linearToDb(quiet)).toBeCloseTo(-11, 4);
    // 本来就比 -11 响的现代曲目不降增益（只抬弱不压强）。
    expect(linearToDb(dbToLinear(-9) * loudnessGain("standard", -9))).toBeCloseTo(-9, 4);
  });
});

describe("soft limiter", () => {
  it("caps peaks at -0.45 dBTP", () => {
    expect(LIMITER_CEILING_DB).toBe(-0.45);
    expect(LIMITER_CEILING_LINEAR).toBeCloseTo(0.95, 3);
    const curve = limiterCurve(257);
    for (const value of curve) {
      expect(Math.abs(value)).toBeLessThanOrEqual(LIMITER_CEILING_LINEAR + 1e-6);
    }
    // 直线的中点为 0，两端被压回限幅上限以内。
    expect(curve[128]).toBeCloseTo(0, 6);
    expect(Math.abs(curve[0])).toBeGreaterThan(0.7);
    expect(Math.abs(curve[256])).toBeGreaterThan(0.7);
  });

  it("compresses gently on the standard mode and harder on the loud one", () => {
    const standard = limiterSettings("standard");
    const loud = limiterSettings("loud");
    expect(standard.ratio).toBe(4);
    expect(loud.thresholdDb).toBeLessThan(standard.thresholdDb);
    expect(standard.thresholdDb).toBeLessThan(0);
  });
});

describe("persistence", () => {
  it("round-trips the mode and falls back to standard for junk values", () => {
    const storage = memoryStorage();
    // 自动响度平衡默认常开（-11 LUFS）：没存过偏好就是 standard，不再是 off。
    expect(readLoudnessMode(storage)).toBe("standard");
    writeLoudnessMode("loud", storage);
    expect(storage.getItem(LOUDNESS_STORAGE_KEY)).toBe("loud");
    expect(readLoudnessMode(storage)).toBe("loud");
    storage.setItem(LOUDNESS_STORAGE_KEY, "nonsense");
    expect(readLoudnessMode(storage)).toBe("standard");
  });

  it("caches a measured LUFS per path + size", () => {
    const storage = memoryStorage();
    expect(readCachedLufs("D:/a.flac", 1024, storage)).toBeNull();
    writeCachedLufs("D:/a.flac", 1024, -17.456, storage);
    expect(readCachedLufs("D:/a.flac", 1024, storage)).toBeCloseTo(-17.46, 2);
    // 文件换了大小就是另一条目。
    expect(readCachedLufs("D:/a.flac", 2048, storage)).toBeNull();
    expect(loudnessCacheKey("D:/a.flac", 1024)).toBe("D:/a.flac|1024");
    expect(loudnessCacheKey("D:/a.flac")).toBe("D:/a.flac");
    expect(JSON.parse(storage.getItem(LOUDNESS_CACHE_KEY) as string)["D:/a.flac|1024"]).toBeCloseTo(
      -17.46,
      2,
    );
    clearLoudnessCache(storage);
    expect(readCachedLufs("D:/a.flac", 1024, storage)).toBeNull();
  });

  it("survives a corrupt cache payload", () => {
    const storage = memoryStorage();
    storage.setItem(LOUDNESS_CACHE_KEY, "{not json");
    expect(readCachedLufs("D:/a.flac", 1, storage)).toBeNull();
    writeCachedLufs("D:/a.flac", 1, -13, storage);
    expect(readCachedLufs("D:/a.flac", 1, storage)).toBeCloseTo(-13, 4);
  });

  it("routes the daemon media request through the music file endpoint", () => {
    expect(daemonFileRoute("D:/音乐/a b.flac")).toBe(
      `/api/music/file?path=${encodeURIComponent("D:/音乐/a b.flac")}`,
    );
  });
});
