/**
 * 音乐插件「本地播放」专属响度归一化（Spotify 式 LUFS 软限幅链）。
 *
 * 只作用于本地播放层：不介入 Spotify 在线流，也不触碰调音页的 EQ / 空间音频
 * 配置。链路形状固定为
 *
 *   source → gain(增益归一) → compressor(软限幅 -0.45 dBTP) → destination
 *
 * 这里只放纯计算与持久化，Web Audio 节点由 `MusicWindow` 组装，因此本模块可以
 * 在 jsdom / node 环境里直接单测。
 */

/** 响度归一档位：关 / 标准 -11 LUFS / 响亮（同一目标，更强的限幅推力）。 */
export type LoudnessMode = "off" | "standard" | "loud";

/** 各档位目标响度（LUFS）。`off` 只做透明旁路；标准档对齐 Spotify Loud 的 `-11 LUFS`。 */
export const LOUDNESS_TARGETS: Record<LoudnessMode, number> = {
  off: 0,
  standard: -11,
  loud: -11,
};

/** 档位展示顺序与极简文案。 */
export const LOUDNESS_MODES: ReadonlyArray<{ id: LoudnessMode; label: string }> = [
  { id: "off", label: "关" },
  { id: "standard", label: "标准" },
  { id: "loud", label: "响亮" },
];

/** 档位持久化键（只存偏好，不落到 daemon 状态里）。 */
export const LOUDNESS_STORAGE_KEY = "lunac.music.loudness";

/**
 * 自动响度平衡的默认档位：Spotify Loud 式的 `-11 LUFS`（只抬弱不压强）。
 *
 * 底栏上的 关 / 标准 / 响亮 三档按钮已经撤掉（只留静音 + 单音量滑块），响度
 * 平衡默认常开，很小声的文件在 100% 音量下也能听清。
 */
export const DEFAULT_LOUDNESS_MODE: LoudnessMode = "standard";

/** 曲目响度缓存的持久化键。 */
export const LOUDNESS_CACHE_KEY = "lunac.music.loudness.cache";

/** 软限幅上限：-0.45 dBTP（与 `player.rs` 的 `0.95` 上顶同步）。 */
export const LIMITER_CEILING_DB = -0.45;

/** 线性幅度上限，DynamicsCompressorNode 的峰值目标。 */
export const LIMITER_CEILING_LINEAR = dbToLinear(LIMITER_CEILING_DB);

/** 增益归一的最大正向补偿幅度（`+16 dB` ≈ ×6.3），避免把极安静的曲目推到噪声底。 */
export const MAX_GAIN_DB = 16;

/** 每次切歌增益过渡时长（毫秒）。 */
export const GAIN_RAMP_MS = 30;

/** dB → 线性增益。 */
export function dbToLinear(db: number): number {
  return Math.pow(10, db / 20);
}

/** 线性增益 → dB。 */
export function linearToDb(linear: number): number {
  return linear <= 0 ? -120 : 20 * Math.log10(linear);
}

/** 读取持久化的档位；读不到或值不合法时回落到默认档位（`standard`）。 */
export function readLoudnessMode(storage?: Storage | null): LoudnessMode {
  const store = resolveStorage(storage);
  try {
    const raw = store?.getItem(LOUDNESS_STORAGE_KEY);
    return raw === "standard" || raw === "loud" || raw === "off"
      ? raw
      : DEFAULT_LOUDNESS_MODE;
  } catch {
    return DEFAULT_LOUDNESS_MODE;
  }
}

/** 写入档位偏好。 */
export function writeLoudnessMode(mode: LoudnessMode, storage?: Storage | null): void {
  const store = resolveStorage(storage);
  try {
    store?.setItem(LOUDNESS_STORAGE_KEY, mode);
  } catch {
    // 没有存储时只保留内存中的选择。
  }
}

function resolveStorage(storage?: Storage | null): Storage | null {
  if (storage !== undefined) {
    return storage;
  }
  try {
    return typeof window === "undefined" ? null : window.localStorage;
  } catch {
    return null;
  }
}

/** 采样点的均方根（RMS）；空数组返回 0。 */
export function rmsOf(samples: ArrayLike<number>): number {
  if (!samples || samples.length === 0) {
    return 0;
  }
  let sum = 0;
  for (let index = 0; index < samples.length; index += 1) {
    const value = samples[index];
    sum += value * value;
  }
  return Math.sqrt(sum / samples.length);
}

/**
 * RMS → LUFS 的快速估算。
 *
 * 真实的 BS.1770 需要 K-weighting 双二阶滤波与门限；本地播放只需要「不同原始
 * 音量的曲目听起来一样响」，所以用 RMS 加 BS.1770 的 -0.691 常数偏移即可，
 * 结果与真 LUFS 的相关性足够决策增益。静音落到 -70。
 */
export function lufsFromRms(rms: number): number {
  if (!Number.isFinite(rms) || rms <= 0) {
    return -70;
  }
  return Math.max(-70, 20 * Math.log10(rms) - 0.691);
}

/** 多声道缓冲 → 合并 RMS → LUFS。 */
export function estimateLufs(channels: readonly (ArrayLike<number> | undefined)[]): number {
  let sum = 0;
  let count = 0;
  for (const channel of channels) {
    if (!channel || channel.length === 0) {
      continue;
    }
    for (let index = 0; index < channel.length; index += 1) {
      const value = channel[index];
      sum += value * value;
    }
    count += channel.length;
  }
  if (count === 0) {
    return -70;
  }
  return lufsFromRms(Math.sqrt(sum / count));
}

/**
 * 目标响度下的线性增益。
 *
 * `off` 返回 1（完全旁路）；未知响度（-70 及以下，等价静音或解不出数据）也
 * 返回 1，宁可不补偿也不要把噪声抬起来。
 *
 * **只抬弱不压强**：已在目标（-11 LUFS）之上的现代曲目不再往下砍增益，下限保持
 * `1.0`，峰值交给后级限幅器；弱音最多正向补偿 `MAX_GAIN_DB`（现 `+16 dB`）。
 */
export function loudnessGain(mode: LoudnessMode, measuredLufs: number): number {
  if (mode === "off") {
    return 1;
  }
  if (!Number.isFinite(measuredLufs) || measuredLufs <= -70) {
    return 1;
  }
  const target = LOUDNESS_TARGETS[mode];
  // 负向不砍（下限 0 dB ⇒ 增益 ≥ 1.0），正向最多 +MAX_GAIN_DB。
  const delta = Math.min(MAX_GAIN_DB, Math.max(0, target - measuredLufs));
  return dbToLinear(delta);
}

/**
 * 软限幅器参数：4:1 压缩 + 快攻击慢释放，膝点压在目标响度上方一点。
 * 峰值由 `LIMITER_CEILING_LINEAR`（-0.45 dBTP）兜住，绝不削波。
 */
export function limiterSettings(mode: LoudnessMode): {
  thresholdDb: number;
  kneeDb: number;
  ratio: number;
  attackSec: number;
  releaseSec: number;
} {
  const ceilingDb = LIMITER_CEILING_DB;
  return {
    thresholdDb: mode === "loud" ? ceilingDb - 4 : ceilingDb - 2,
    kneeDb: 6,
    ratio: 4,
    attackSec: 0.003,
    releaseSec: 0.25,
  };
}

/**
 * 本地播放链路：`createLoudnessLeveller()` 建 `GainNode + DynamicsCompressorNode`
 * + 一颗 -0.45 dBTP 软限幅 WaveShaper。任何一步失败都不影响本地播放本身，只是响度
 * 统一回落到透明增益。
 */
export interface LoudnessLeveller {
  /** 当前线性增益（`off` 恒为 1）。 */
  readonly gain: number;
  /** 切歌时 30ms 平滑过渡到新的增益与限幅上限。 */
  rampTo(mode: LoudnessMode, measuredLufs: number | null): void;
}

/** 建一条带软限幅的响度链路（GainNode + DynamicsCompressorNode）。 */
export function createLoudnessLeveller(
  context: AudioContext,
  mode: LoudnessMode,
): LoudnessLeveller {
  const gainNode = context.createGain();
  gainNode.gain.value = 1;
  const limiter = context.createDynamicsCompressor();
  const settings = limiterSettings(mode);
  limiter.threshold.value = settings.thresholdDb;
  limiter.knee.value = settings.kneeDb;
  limiter.ratio.value = settings.ratio;
  limiter.attack.value = settings.attackSec;
  limiter.release.value = settings.releaseSec;
  // 峰值永不越过 -0.45 dBTP：compressor 负责主压缩，WaveShaper 只兜底。
  const ceiling = context.createWaveShaper();
  ceiling.curve = limiterCurve() as Float32Array<ArrayBuffer>;
  ceiling.oversample = "2x";
  gainNode.connect(limiter);
  limiter.connect(ceiling);
  ceiling.connect(context.destination);

  return {
    get gain() {
      return gainNode.gain.value;
    },
    rampTo(nextMode: LoudnessMode, measuredLufs: number | null) {
      limiter.threshold.value = limiterSettings(nextMode).thresholdDb;
      const target =
        nextMode === "off" || measuredLufs === null ? 1 : loudnessGain(nextMode, measuredLufs);
      const now = context.currentTime;
      try {
        gainNode.gain.cancelScheduledValues(now);
        // setTargetAtTime 的时间常数取 30ms 的 1/3，听感上就是 30ms 平滑过渡。
        gainNode.gain.setTargetAtTime(target, now, GAIN_RAMP_MS / 3000);
      } catch {
        gainNode.gain.value = target;
      }
    },
  };
}

/** -0.45 dBTP 软限幅曲线（tanh 形状），把越过上限的采样压回限幅值。 */
export function limiterCurve(samples = 1024): Float32Array {
  const curve = new Float32Array(samples);
  const ceiling = LIMITER_CEILING_LINEAR;
  for (let index = 0; index < samples; index += 1) {
    const x = (index / (samples - 1)) * 2 - 1;
    curve[index] = ceiling * Math.tanh(x / ceiling);
  }
  return curve;
}

/** daemon 媒体路由：本地播放响度估算与前端 Web Audio 链路都从这里取文件。 */
export function daemonFileRoute(path: string): string {
  return `/api/music/file?path=${encodeURIComponent(path ?? "")}`;
}

/** 曲目缓存的 key：路径 + 文件大小；大小未知时只用路径。 */
export function loudnessCacheKey(path: string, size?: number): string {
  const normalized = (path ?? "").trim();
  return typeof size === "number" && Number.isFinite(size) && size > 0
    ? `${normalized}|${Math.trunc(size)}`
    : normalized;
}

type LoudnessCache = Record<string, number>;

function readCacheRaw(storage?: Storage | null): LoudnessCache {
  const store = resolveStorage(storage);
  try {
    const raw = store?.getItem(LOUDNESS_CACHE_KEY);
    if (!raw) {
      return {};
    }
    const parsed = JSON.parse(raw) as unknown;
    if (!parsed || typeof parsed !== "object") {
      return {};
    }
    const next: LoudnessCache = {};
    for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
      if (typeof value === "number" && Number.isFinite(value)) {
        next[key] = value;
      }
    }
    return next;
  } catch {
    return {};
  }
}

/** 读一条已缓存的曲目响度（LUFS）；未命中返回 null。 */
export function readCachedLufs(
  path: string,
  size?: number,
  storage?: Storage | null,
): number | null {
  const key = loudnessCacheKey(path, size);
  if (!key) {
    return null;
  }
  const cache = readCacheRaw(storage);
  return Object.prototype.hasOwnProperty.call(cache, key) ? cache[key] : null;
}

/** 写入一条曲目响度缓存；缓存表最多保留 512 条，超出时丢掉最早的一条。 */
export function writeCachedLufs(
  path: string,
  size: number | undefined,
  lufs: number,
  storage?: Storage | null,
): void {
  const key = loudnessCacheKey(path, size);
  if (!key || !Number.isFinite(lufs)) {
    return;
  }
  const store = resolveStorage(storage);
  const cache = readCacheRaw(storage);
  delete cache[key];
  cache[key] = Math.round(lufs * 100) / 100;
  const keys = Object.keys(cache);
  if (keys.length > 512) {
    for (const stale of keys.slice(0, keys.length - 512)) {
      delete cache[stale];
    }
  }
  try {
    store?.setItem(LOUDNESS_CACHE_KEY, JSON.stringify(cache));
  } catch {
    // 存储写满时放弃缓存，响度归一仍可实时重算。
  }
}

/** 清空响度缓存（库重建 / 用户手动重置时调用）。 */
export function clearLoudnessCache(storage?: Storage | null): void {
  const store = resolveStorage(storage);
  try {
    store?.removeItem(LOUDNESS_CACHE_KEY);
  } catch {
    // 忽略存储异常。
  }
}
