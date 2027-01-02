import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawn } from "node:child_process";

/**
 * 包 2：Release 运行态热更新核心。
 *
 * 前端免重启热切（`cache/hot-renderer/current.json` + 校验 + 回退）与后端
 * `lunac-daemon.exe` 的空闲原子替换 / 自动回滚都在这里实现，全部是纯函数 +
 * 受控 IO（文件系统、子进程、fetch 都经参数注入），因此可以在单测里驱动。
 *
 * §禁用 6.64：这里**不含**任何「文件一变就杀进程」的逻辑。替换后端二进制必须
 * 经由 `HotUpdateCoordinator.requestDaemonApply()`，它会先问 `isAgentBusy()`，
 * 忙时只标记待生效并把如实提示广播给前端（本回合继续用旧版本），空闲才动手。
 */

/** Relative directory (under the Lunac root) holding pushed renderer builds. */
export const HOT_RENDERER_DIR = path.join("cache", "hot-renderer");
export const HOT_RENDERER_MANIFEST = "current.json";

export const DEFAULT_POLL_INTERVAL_MS = 5_000;
export const DEFAULT_HANDSHAKE_TIMEOUT_MS = 5_000;
/** A staged daemon smaller than this is a half-written copy, never a real build. */
export const MIN_DAEMON_BYTES = 1_024 * 1_024;

export function delay(ms: number): Promise<void> {
  return new Promise((resolve) => {
    const timer = setTimeout(resolve, ms);
    timer.unref?.();
  });
}

function describeError(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/* -------------------------------------------------------------------------- */
/* 前端热更新目录与清单                                                        */
/* -------------------------------------------------------------------------- */

export interface HotRendererManifest {
  version: string;
  entry: string;
  builtAt?: string;
}

export type HotRendererSource = "hot" | "bundle";

export interface HotRendererResolution {
  /** Absolute path of the `index.html` a window should load. */
  entry: string;
  source: HotRendererSource;
  /** `null` when the bundled (`app.asar`) copy is in use. */
  version: string | null;
}

export function hotRendererDir(lunacRoot: string): string {
  return path.join(lunacRoot, HOT_RENDERER_DIR);
}

export function hotRendererManifestPath(lunacRoot: string): string {
  return path.join(hotRendererDir(lunacRoot), HOT_RENDERER_MANIFEST);
}

/** Parse `current.json`. Returns `null` for anything malformed. */
export function parseHotRendererManifest(raw: string): HotRendererManifest | null {
  let value: unknown;
  try {
    // hot-deploy.ps1 在 PowerShell 5.1 下曾写出带 BOM 的清单，先剥离可选 BOM 再解析。
    value = JSON.parse(raw.replace(/^\uFEFF/, ""));
  } catch {
    return null;
  }
  if (typeof value !== "object" || value === null) {
    return null;
  }
  const record = value as Record<string, unknown>;
  const version = record.version;
  const entry = record.entry;
  if (typeof version !== "string" || version.trim().length === 0) {
    return null;
  }
  if (typeof entry !== "string" || entry.trim().length === 0) {
    return null;
  }
  const builtAt = typeof record.builtAt === "string" ? record.builtAt : undefined;
  return { version: version.trim(), entry: entry.trim(), builtAt };
}

export function readHotRendererManifest(lunacRoot: string): HotRendererManifest | null {
  try {
    return parseHotRendererManifest(fs.readFileSync(hotRendererManifestPath(lunacRoot), "utf8"));
  } catch {
    return null;
  }
}

/**
 * `entry` must stay inside `cache/hot-renderer/`: no absolute paths, no drive
 * letters, no `..` segment (a pushed manifest must never point at an arbitrary
 * file on disk).
 */
export function isSafeHotEntry(entry: string): boolean {
  if (!entry || entry.includes("\0")) {
    return false;
  }
  if (path.isAbsolute(entry)) {
    return false;
  }
  if (/^[a-zA-Z]:/.test(entry)) {
    return false;
  }
  const segments = entry.split(/[\\/]+/).filter((segment) => segment.length > 0);
  if (segments.length === 0) {
    return false;
  }
  return segments.every((segment) => segment !== ".." && segment !== ".");
}

function isInsideDirectory(directory: string, candidate: string): boolean {
  const relative = path.relative(directory, candidate);
  return relative.length > 0 && !relative.startsWith("..") && !path.isAbsolute(relative);
}

/**
 * Validate a manifest against the filesystem. Returns the absolute entry path
 * only when it is a real, non-empty `index.html` inside the hot directory.
 */
export function resolveManifestEntry(
  lunacRoot: string,
  manifest: HotRendererManifest,
): string | null {
  if (!isSafeHotEntry(manifest.entry)) {
    return null;
  }
  const directory = hotRendererDir(lunacRoot);
  const resolved = path.resolve(directory, manifest.entry);
  if (!isInsideDirectory(directory, resolved)) {
    return null;
  }
  if (path.basename(resolved).toLowerCase() !== "index.html") {
    return null;
  }
  try {
    const stat = fs.statSync(resolved);
    if (!stat.isFile() || stat.size <= 0) {
      return null;
    }
  } catch {
    return null;
  }
  return resolved;
}

/**
 * Pick the renderer entry for a window. Any problem with the pushed build —
 * missing / corrupt manifest, escaping path, missing or empty `index.html` —
 * silently falls back to `fallbackEntry` (the `app.asar` copy) so the UI can
 * never come up blank.
 */
export function resolveHotRenderer(
  lunacRoot: string,
  fallbackEntry: string,
): HotRendererResolution {
  const manifest = readHotRendererManifest(lunacRoot);
  if (manifest) {
    const entry = resolveManifestEntry(lunacRoot, manifest);
    if (entry) {
      return { entry, source: "hot", version: manifest.version };
    }
  }
  return { entry: fallbackEntry, source: "bundle", version: null };
}

export function resolveHotRendererEntry(lunacRoot: string, fallbackEntry: string): string {
  return resolveHotRenderer(lunacRoot, fallbackEntry).entry;
}

/* -------------------------------------------------------------------------- */
/* 后端二进制：staging / 校验 / 原子替换 / 回滚                                 */
/* -------------------------------------------------------------------------- */

export function daemonStagingPath(currentExe: string): string {
  return `${currentExe}.staging`;
}

export function daemonOldPath(currentExe: string): string {
  return `${currentExe}.old`;
}

export function daemonStagingInfoPath(stagingExe: string): string {
  return `${stagingExe}.json`;
}

export interface DaemonStagingInfo {
  version: string | null;
  sha256: string | null;
  builtAt: string | null;
}

/**
 * `lunac-daemon.exe.staging.json` is optional metadata written by
 * `scripts/hot-deploy.ps1`. Missing / corrupt metadata never blocks a swap.
 */
export function readDaemonStagingInfo(stagingExe: string): DaemonStagingInfo | null {
  try {
    const raw = JSON.parse(fs.readFileSync(daemonStagingInfoPath(stagingExe), "utf8")) as unknown;
    if (typeof raw !== "object" || raw === null) {
      return null;
    }
    const record = raw as Record<string, unknown>;
    return {
      version: typeof record.version === "string" ? record.version : null,
      sha256: typeof record.sha256 === "string" ? record.sha256 : null,
      builtAt: typeof record.builtAt === "string" ? record.builtAt : null,
    };
  } catch {
    return null;
  }
}

export type StagedDaemonStatus = "ok" | "missing" | "not-a-file" | "too-small";

export interface StagedDaemonValidation {
  ok: boolean;
  size: number;
  status: StagedDaemonStatus;
}

/** A staged exe must be a real file above `minBytes` (guards half-copied files). */
export function validateStagedDaemon(
  stagingExe: string,
  minBytes: number = MIN_DAEMON_BYTES,
): StagedDaemonValidation {
  let stat: fs.Stats;
  try {
    stat = fs.statSync(stagingExe);
  } catch {
    return { ok: false, size: 0, status: "missing" };
  }
  if (!stat.isFile()) {
    return { ok: false, size: stat.size, status: "not-a-file" };
  }
  if (stat.size < minBytes) {
    return { ok: false, size: stat.size, status: "too-small" };
  }
  return { ok: true, size: stat.size, status: "ok" };
}

export type SwapFailureReason =
  | "staging-missing"
  | "staging-too-small"
  | "stop-failed"
  | "rename-failed"
  | "start-failed"
  | "handshake-timeout";

export interface SwapDaemonResult {
  ok: boolean;
  /** True when the previous binary was put back in place after a bad start. */
  rolledBack: boolean;
  reason?: SwapFailureReason;
  detail?: string;
}

export interface SwapDaemonOptions {
  /** The live `lunac-daemon.exe` path. */
  currentExe: string;
  /** The pushed `lunac-daemon.exe.staging`. */
  stagingExe: string;
  /** Where the current binary is parked; defaults to `<currentExe>.old`. */
  oldExe?: string;
  /** Graceful stop of the process holding `currentExe`. */
  stopDaemon: () => Promise<void> | void;
  /** Start `exe` and resolve once the handshake line arrived. */
  startDaemon: (exe: string, timeoutMs: number) => Promise<unknown>;
  handshakeTimeoutMs?: number;
  rollbackTimeoutMs?: number;
  minStagingBytes?: number;
  log?: (message: string) => void;
}

async function renameWithRetry(
  from: string,
  to: string,
  attempts = 6,
  delayMs = 100,
): Promise<void> {
  let lastError: unknown;
  for (let attempt = 0; attempt < attempts; attempt += 1) {
    try {
      fs.renameSync(from, to);
      return;
    } catch (error) {
      lastError = error;
      if (attempt < attempts - 1) {
        await delay(delayMs);
      }
    }
  }
  throw lastError instanceof Error ? lastError : new Error(String(lastError));
}

async function removeWithRetry(target: string, attempts = 6, delayMs = 100): Promise<void> {
  let lastError: unknown;
  for (let attempt = 0; attempt < attempts; attempt += 1) {
    try {
      if (fs.existsSync(target)) {
        fs.rmSync(target, { force: true });
      }
      return;
    } catch (error) {
      lastError = error;
      if (attempt < attempts - 1) {
        await delay(delayMs);
      }
    }
  }
  throw lastError instanceof Error ? lastError : new Error(`cannot remove ${target}`);
}

function removeIfExists(target: string): void {
  try {
    fs.rmSync(target, { force: true });
  } catch {
    // A stale `.old` that cannot be removed is overwritten by the next swap.
  }
}

function withTimeout<T>(
  work: Promise<T>,
  timeoutMs: number,
  reason: SwapFailureReason,
): Promise<T> {
  let timer: NodeJS.Timeout | undefined;
  const guard = new Promise<never>((_resolve, reject) => {
    timer = setTimeout(() => {
      reject(Object.assign(new Error(reason), { swapReason: reason }));
    }, timeoutMs);
    timer.unref?.();
  });
  return Promise.race([work, guard]).finally(() => {
    if (timer) {
      clearTimeout(timer);
    }
  }) as Promise<T>;
}

async function startAndHandshake(
  startDaemon: SwapDaemonOptions["startDaemon"],
  exe: string,
  timeoutMs: number,
): Promise<{ ok: boolean; reason?: SwapFailureReason; detail?: string }> {
  try {
    // One extra second of slack: the injected starter owns its own timeout and
    // this outer guard only protects against a starter that never settles.
    await withTimeout(
      Promise.resolve().then(() => startDaemon(exe, timeoutMs)),
      timeoutMs + 1_000,
      "handshake-timeout",
    );
    return { ok: true };
  } catch (error) {
    const reason = (error as { swapReason?: SwapFailureReason } | null)?.swapReason;
    return { ok: false, reason: reason ?? "start-failed", detail: describeError(error) };
  }
}

/**
 * Replace `currentExe` with a staged build atomically, then start it and wait
 * for the handshake. Any failure — a bad binary, a crash on boot, a handshake
 * that never arrives within `handshakeTimeoutMs` (5s by default) — immediately
 * puts `oldExe` back and restarts it.
 *
 * Callers MUST have checked that no agent turn is running (§禁用 6.64): this
 * function stops the daemon process unconditionally.
 */
export async function swapDaemonBinaryAtomic(
  options: SwapDaemonOptions,
): Promise<SwapDaemonResult> {
  const {
    currentExe,
    stagingExe,
    stopDaemon,
    startDaemon,
    handshakeTimeoutMs = DEFAULT_HANDSHAKE_TIMEOUT_MS,
    rollbackTimeoutMs = DEFAULT_HANDSHAKE_TIMEOUT_MS,
    minStagingBytes = MIN_DAEMON_BYTES,
    log = () => undefined,
  } = options;
  const oldExe = options.oldExe ?? daemonOldPath(currentExe);

  const staged = validateStagedDaemon(stagingExe, minStagingBytes);
  if (!staged.ok) {
    const reason: SwapFailureReason =
      staged.status === "too-small" ? "staging-too-small" : "staging-missing";
    log(`hot swap refused: ${stagingExe} is ${staged.status} (${staged.size} bytes)`);
    return { ok: false, rolledBack: false, reason, detail: stagingExe };
  }

  try {
    await stopDaemon();
  } catch (error) {
    return { ok: false, rolledBack: false, reason: "stop-failed", detail: describeError(error) };
  }

  const hadCurrent = fs.existsSync(currentExe);
  if (hadCurrent) {
    removeIfExists(oldExe);
    try {
      await renameWithRetry(currentExe, oldExe);
    } catch (error) {
      return {
        ok: false,
        rolledBack: false,
        reason: "rename-failed",
        detail: describeError(error),
      };
    }
  }

  try {
    await renameWithRetry(stagingExe, currentExe);
  } catch (error) {
    if (hadCurrent) {
      try {
        await renameWithRetry(oldExe, currentExe);
      } catch {
        // Nothing else can be done here: report the failure honestly.
      }
    }
    return {
      ok: false,
      rolledBack: hadCurrent,
      reason: "rename-failed",
      detail: describeError(error),
    };
  }

  const startup = await startAndHandshake(startDaemon, currentExe, handshakeTimeoutMs);
  if (startup.ok) {
    log(`hot swapped daemon: ${stagingExe} -> ${currentExe} (previous kept as ${oldExe})`);
    return { ok: true, rolledBack: false };
  }

  log(`new daemon did not hand shake (${startup.reason ?? "unknown"}); rolling back to ${oldExe}`);
  const rolledBack = await rollbackDaemon({
    currentExe,
    oldExe,
    stopDaemon,
    startDaemon,
    rollbackTimeoutMs,
    log,
  });
  return { ok: false, rolledBack, reason: startup.reason ?? "start-failed", detail: startup.detail };
}

async function rollbackDaemon(input: {
  currentExe: string;
  oldExe: string;
  stopDaemon: SwapDaemonOptions["stopDaemon"];
  startDaemon: SwapDaemonOptions["startDaemon"];
  rollbackTimeoutMs: number;
  log: (message: string) => void;
}): Promise<boolean> {
  const { currentExe, oldExe, stopDaemon, startDaemon, rollbackTimeoutMs, log } = input;
  if (!fs.existsSync(oldExe)) {
    log(`rollback impossible: ${oldExe} is gone`);
    return false;
  }
  try {
    await stopDaemon();
  } catch (error) {
    log(`rollback stop failed: ${describeError(error)}`);
  }
  try {
    await removeWithRetry(currentExe);
  } catch (error) {
    log(`rollback could not remove the bad binary: ${describeError(error)}`);
    return false;
  }
  try {
    await renameWithRetry(oldExe, currentExe);
  } catch (error) {
    log(`rollback rename failed: ${describeError(error)}`);
    return false;
  }
  const restart = await startAndHandshake(startDaemon, currentExe, rollbackTimeoutMs);
  if (restart.ok) {
    log(`rolled back to the previous daemon: ${currentExe}`);
  } else {
    // The previous binary is back in place even though it also failed to boot;
    // the honest state is "rolled back, daemon down".
    log(`rolled back the binary but the previous daemon failed to start: ${restart.reason}`);
  }
  return true;
}

/* -------------------------------------------------------------------------- */
/* 主壳（app.asar）：staging / 重启原子替换                                     */
/* -------------------------------------------------------------------------- */

export const APP_ASAR_STAGING = "app.asar.staging";
export const APP_ASAR_STAGING_META = "app.asar.staging.json";
/** `<lunacRoot>\resources\lunac-daemon.exe.staging` (same layout as the asar). */
export const RESOURCE_DAEMON_STAGING = "lunac-daemon.exe.staging";
export const RESOURCE_DAEMON_TARGET = "lunac-daemon.exe";
export const RESOURCE_DAEMON_STAGING_META = "lunac-daemon.exe.staging.json";

/** `<lunacRoot>\resources\app.asar.staging`，由 `scripts/hot-deploy.ps1 -IncludeAsar` 落盘。 */
export function appAsarStagingPath(lunacRoot: string): string {
  return path.join(lunacRoot, "resources", APP_ASAR_STAGING);
}

/**
 * 只有 staging 是真实文件且大于 1 MB 才认为「有待替换的主壳」——
 * 半拷的文件永远不会让重启路径换成空壳。
 */
export function hasPendingAppAsarStaging(lunacRoot: string): boolean {
  try {
    const stat = fs.statSync(appAsarStagingPath(lunacRoot));
    return stat.isFile() && stat.size > 1024 * 1024;
  } catch {
    return false;
  }
}

/** `<lunacRoot>\resources\lunac-daemon.exe.staging`. */
export function resourceDaemonStagingPath(lunacRoot: string): string {
  return path.join(lunacRoot, "resources", RESOURCE_DAEMON_STAGING);
}

/** True only when `resources\lunac-daemon.exe.staging` is a real > 1 MB file. */
export function hasPendingDaemonStaging(lunacRoot: string): boolean {
  try {
    const stat = fs.statSync(resourceDaemonStagingPath(lunacRoot));
    return stat.isFile() && stat.size > MIN_DAEMON_BYTES;
  } catch {
    return false;
  }
}

/* -------------------------------------------------------------------------- */
/* D4: 音频引擎（lunac-audio.exe）：staging / 首次无缝落盘 / 优雅替换            */
/* -------------------------------------------------------------------------- */

export const RESOURCE_AUDIO_STAGING = "lunac-audio.exe.staging";
export const RESOURCE_AUDIO_TARGET = "lunac-audio.exe";
export const RESOURCE_AUDIO_STAGING_META = "lunac-audio.exe.staging.json";

/** `<lunacRoot>\resources\lunac-audio.exe.staging`. */
export function resourceAudioStagingPath(lunacRoot: string): string {
  return path.join(lunacRoot, "resources", RESOURCE_AUDIO_STAGING);
}

/** `<lunacRoot>\resources\lunac-audio.exe`. */
export function resourceAudioTargetPath(lunacRoot: string): string {
  return path.join(lunacRoot, "resources", RESOURCE_AUDIO_TARGET);
}

/** True only when `resources\lunac-audio.exe.staging` is a real > 1 MB file. */
export function hasPendingAudioStaging(lunacRoot: string): boolean {
  try {
    const stat = fs.statSync(resourceAudioStagingPath(lunacRoot));
    return stat.isFile() && stat.size > MIN_DAEMON_BYTES;
  } catch {
    return false;
  }
}

export interface AudioStagingInfo {
  version: string | null;
  sha256: string | null;
  /** `size` is written by `scripts/hot-deploy.ps1`; older builds omit it. */
  size: number | null;
  builtAt: string | null;
}

/**
 * `lunac-audio.exe.staging.json` is optional metadata written by
 * `scripts/hot-deploy.ps1`. Missing / corrupt metadata never blocks the swap.
 */
export function readAudioStagingInfo(stagingExe: string): AudioStagingInfo | null {
  try {
    const raw = JSON.parse(
      fs.readFileSync(daemonStagingInfoPath(stagingExe), "utf8"),
    ) as unknown;
    if (typeof raw !== "object" || raw === null) {
      return null;
    }
    const record = raw as Record<string, unknown>;
    const size =
      typeof record.size === "number" && Number.isFinite(record.size)
        ? Math.trunc(record.size)
        : null;
    return {
      version: typeof record.version === "string" ? record.version : null,
      sha256: typeof record.sha256 === "string" ? record.sha256 : null,
      size,
      builtAt: typeof record.builtAt === "string" ? record.builtAt : null,
    };
  } catch {
    return null;
  }
}

function sha256OfFile(file: string): string | null {
  try {
    return crypto.createHash("sha256").update(fs.readFileSync(file)).digest("hex");
  } catch {
    return null;
  }
}

export type PromoteAudioReason = "missing" | "too-small" | "meta-mismatch" | "rename-failed";

export interface PromoteAudioResult {
  ok: boolean;
  /** True when `<resources>\lunac-audio.exe` did not exist before (first landing). */
  firstLanding: boolean;
  /** True when a failed upgrade put the previous binary back in place. */
  rolledBack: boolean;
  reason?: PromoteAudioReason;
  detail?: string;
}

export interface PromoteAudioOptions {
  /** Defaults to `<lunacRoot>\resources\lunac-audio.exe.staging`. */
  stagingExe?: string;
  /** Defaults to `<lunacRoot>\resources\lunac-audio.exe`. */
  targetExe?: string;
  /** Defaults to `<targetExe>.old`. */
  oldExe?: string;
  minBytes?: number;
  log?: (message: string) => void;
}

/**
 * D4：把 `resources\lunac-audio.exe.staging` 落到 `resources\lunac-audio.exe`。
 *
 * 首次落盘：旧版装机目录（例如 `D:\Lunac`）根本没有 `lunac-audio.exe`，此时只要
 * `.staging` 通过校验（大小 + `.staging.json` 里的 sha256 / size），就直接原子
 * 重命名过去，不先造 `.old` 备份 —— 一次热更新 + 立即重启即可无痛装入音频引擎。
 * 后续升级：目标已存在时先备份 `.old` 再移入，失败自动把 `.old` 回滚回来。
 */
export async function promoteStagedAudio(
  lunacRoot: string,
  options: PromoteAudioOptions = {},
): Promise<PromoteAudioResult> {
  const stagingExe = options.stagingExe ?? resourceAudioStagingPath(lunacRoot);
  const targetExe = options.targetExe ?? resourceAudioTargetPath(lunacRoot);
  const oldExe = options.oldExe ?? `${targetExe}.old`;
  const minBytes = options.minBytes ?? MIN_DAEMON_BYTES;
  const log = options.log ?? (() => undefined);

  const staged = validateStagedDaemon(stagingExe, minBytes);
  if (!staged.ok) {
    const reason: PromoteAudioReason = staged.status === "too-small" ? "too-small" : "missing";
    log(`audio swap refused: ${stagingExe} is ${staged.status} (${staged.size} bytes)`);
    return { ok: false, firstLanding: false, rolledBack: false, reason, detail: stagingExe };
  }

  // 元数据校验：sha256 / size 与实际文件不符说明是半写产物，宁可不动也不落坏文件。
  const info = readAudioStagingInfo(stagingExe);
  if (info) {
    if (info.sha256 !== null) {
      const actual = sha256OfFile(stagingExe);
      if (actual === null || actual.toLowerCase() !== info.sha256.toLowerCase()) {
        log(`audio swap refused: sha256 mismatch for ${stagingExe}`);
        return {
          ok: false,
          firstLanding: false,
          rolledBack: false,
          reason: "meta-mismatch",
          detail: stagingExe,
        };
      }
    }
    if (info.size !== null && info.size !== staged.size) {
      log(`audio swap refused: size ${staged.size} does not match metadata ${info.size}`);
      return {
        ok: false,
        firstLanding: false,
        rolledBack: false,
        reason: "meta-mismatch",
        detail: stagingExe,
      };
    }
  }

  if (!fs.existsSync(targetExe)) {
    try {
      await renameWithRetry(stagingExe, targetExe);
      log(`audio engine landed for the first time: ${stagingExe} -> ${targetExe}`);
      return { ok: true, firstLanding: true, rolledBack: false };
    } catch (error) {
      return {
        ok: false,
        firstLanding: true,
        rolledBack: false,
        reason: "rename-failed",
        detail: describeError(error),
      };
    }
  }

  removeIfExists(oldExe);
  try {
    await renameWithRetry(targetExe, oldExe);
  } catch (error) {
    return {
      ok: false,
      firstLanding: false,
      rolledBack: false,
      reason: "rename-failed",
      detail: describeError(error),
    };
  }

  try {
    await renameWithRetry(stagingExe, targetExe);
  } catch (error) {
    let rolledBack = false;
    try {
      await renameWithRetry(oldExe, targetExe);
      rolledBack = true;
    } catch {
      // 回滚也失败：如实上报，下一次重启的换壳脚本会再试。
    }
    return {
      ok: false,
      firstLanding: false,
      rolledBack,
      reason: "rename-failed",
      detail: describeError(error),
    };
  }
  log(`upgraded audio engine: ${stagingExe} -> ${targetExe} (previous kept as ${oldExe})`);
  return { ok: true, firstLanding: false, rolledBack: false };
}

export interface AppAsarSwapScriptOptions {
  /** 已安装的 Lunac 根目录（其下应有 `resources\app.asar.staging`）。 */
  lunacRoot: string;
  /** 退出后要重新拉起的可执行文件（通常是 `process.execPath`）。 */
  exePath: string;
  /** 当前 Electron 主进程 pid，脚本等它退出后才动 `app.asar`。 */
  pid: number;
  /**
   * Default `true`: start the exe again after the swap. `false` = silent
   * cleanup on a user quit (replace staged files, do not relaunch).
   */
  relaunch?: boolean;
}

function quotePowerShellSingle(value: string): string {
  return `'${value.replace(/'/g, "''")}'`;
}

/**
 * Emit any path as a pure-ASCII PowerShell expression: the UTF-8 bytes travel
 * as base64 and are decoded at runtime, so a Chinese user name / space / quote
 * in `lunacRoot` never puts a non-ASCII byte into the script file.
 */
function asciiPowerShellString(value: string): string {
  const encoded = Buffer.from(value, "utf8").toString("base64");
  return `[System.Text.Encoding]::UTF8.GetString([System.Convert]::FromBase64String(${quotePowerShellSingle(encoded)}))`;
}

/**
 * Build the PowerShell 5.1 swap script. The output is 100% pure ASCII on
 * purpose: a BOM-less .ps1 is decoded as GBK/ANSI by PowerShell 5.1, so any
 * non-ASCII character (even a comment) breaks parsing. Steps:
 * wait for the old pid and every Lunac / lunac-daemon / lunac-audio process under
 * the root -> settle 400ms -> retry-replace `app.asar`, `lunac-daemon.exe` and
 * `lunac-audio.exe` from their `.staging` files (backup `.old`, rollback on
 * failure; a `.staging` that does not exist leaves its target untouched, which
 * is what makes the first landing of `lunac-audio.exe` work without a backup)
 * -> optionally start
 * the exe again -> self-delete.
 */
export function buildAppAsarSwapScript(options: AppAsarSwapScriptOptions): string {
  const lunacRoot = asciiPowerShellString(options.lunacRoot);
  const exePath = asciiPowerShellString(options.exePath);
  const targetPid = Number.isFinite(options.pid) ? Math.trunc(options.pid) : 0;
  const relaunch = options.relaunch !== false;
  const lines = [
    `$ErrorActionPreference = "Continue"`,
    `$lunacRoot = ${lunacRoot}`,
    `$exePath = ${exePath}`,
    `$targetPid = ${targetPid}`,
    `$resources = Join-Path $lunacRoot "resources"`,
    `$logDir = Join-Path (Join-Path $lunacRoot "logs") "app"`,
    `$logFile = Join-Path $logDir "last-swap.log"`,
    `$rootLower = $lunacRoot.ToLowerInvariant()`,
    `$script:swapLog = New-Object System.Collections.Generic.List[string]`,
    `function Write-SwapLog([string]$text) {`,
    `  $stamp = (Get-Date).ToString("yyyy-MM-dd HH:mm:ss")`,
    `  $script:swapLog.Add($stamp + " " + $text)`,
    `}`,
    `function Save-SwapLog {`,
    `  try {`,
    `    if (-not (Test-Path -LiteralPath $logDir)) {`,
    `      New-Item -ItemType Directory -Path $logDir -Force | Out-Null`,
    `    }`,
    `    Set-Content -LiteralPath $logFile -Value $script:swapLog -Encoding UTF8 -ErrorAction SilentlyContinue`,
    `  } catch { }`,
    `}`,
    `function Get-RootProcessIds {`,
    `  $ids = @()`,
    `  $procs = Get-Process -ErrorAction SilentlyContinue`,
    `  foreach ($proc in $procs) {`,
    `    $name = ""`,
    `    try { $name = [string]$proc.ProcessName } catch { $name = "" }`,
    `    if ($name -ieq "Lunac" -or $name -ieq "lunac-daemon" -or $name -ieq "lunac-audio") {`,
    `      $pathText = ""`,
    `      try { $pathText = [string]$proc.Path } catch { $pathText = "" }`,
    `      if ($pathText.Length -gt 0) {`,
    `        if ($pathText.ToLowerInvariant().StartsWith($rootLower)) { $ids += $proc.Id }`,
    `      }`,
    `    }`,
    `  }`,
    `  return $ids`,
    `}`,
    `function Test-SwapTargetsAlive {`,
    `  if ($targetPid -gt 0) {`,
    `    if (Get-Process -Id $targetPid -ErrorAction SilentlyContinue) { return $true }`,
    `  }`,
    `  $rootIds = @(Get-RootProcessIds)`,
    `  if ($rootIds.Count -gt 0) { return $true }`,
    `  return $false`,
    `}`,
    `function Invoke-AtomicReplace([string]$stagingPath, [string]$targetPath, [string]$backupPath, [string]$metaPath) {`,
    `  if (-not (Test-Path -LiteralPath $stagingPath -PathType Leaf)) { return $false }`,
    `  $length = 0`,
    `  try { $length = (Get-Item -LiteralPath $stagingPath -ErrorAction Stop).Length } catch { $length = 0 }`,
    `  if ($length -le 1048576) {`,
    `    Write-SwapLog ("skip too small: " + $stagingPath)`,
    `    return $false`,
    `  }`,
    `  $replaced = $false`,
    `  for ($attempt = 1; $attempt -le 10; $attempt++) {`,
    `    $hadBackup = $false`,
    `    try {`,
    `      if (Test-Path -LiteralPath $targetPath) {`,
    `        Copy-Item -LiteralPath $targetPath -Destination $backupPath -Force -ErrorAction Stop`,
    `        $hadBackup = $true`,
    `      }`,
    `      Move-Item -LiteralPath $stagingPath -Destination $targetPath -Force -ErrorAction Stop`,
    `      $replaced = $true`,
    `      break`,
    `    } catch {`,
    `      if ($hadBackup) {`,
    `        try { Copy-Item -LiteralPath $backupPath -Destination $targetPath -Force -ErrorAction SilentlyContinue } catch { }`,
    `      }`,
    `      Start-Sleep -Milliseconds 300`,
    `    }`,
    `  }`,
    `  if ($replaced) {`,
    `    if (Test-Path -LiteralPath $metaPath) {`,
    `      Remove-Item -LiteralPath $metaPath -Force -ErrorAction SilentlyContinue`,
    `    }`,
    `    Write-SwapLog ("replaced " + $targetPath)`,
    `  } else {`,
    `    if (Test-Path -LiteralPath $backupPath) {`,
    `      try { Copy-Item -LiteralPath $backupPath -Destination $targetPath -Force -ErrorAction SilentlyContinue } catch { }`,
    `    }`,
    `    Write-SwapLog ("failed " + $targetPath)`,
    `  }`,
    `  return $replaced`,
    `}`,
    `try {`,
    `  Write-SwapLog "swap script started"`,
    `  for ($i = 0; $i -lt 60; $i++) {`,
    `    if (-not (Test-SwapTargetsAlive)) { break }`,
    `    Start-Sleep -Milliseconds 250`,
    `  }`,
    `  Start-Sleep -Milliseconds 400`,
    `  $asarStaging = Join-Path $resources "${APP_ASAR_STAGING}"`,
    `  $asarTarget = Join-Path $resources "app.asar"`,
    `  $asarBackup = Join-Path $resources "app.asar.old"`,
    `  $asarMeta = Join-Path $resources "${APP_ASAR_STAGING_META}"`,
    `  $asarDone = Invoke-AtomicReplace $asarStaging $asarTarget $asarBackup $asarMeta`,
    `  $daemonStaging = Join-Path $resources "${RESOURCE_DAEMON_STAGING}"`,
    `  $daemonTarget = Join-Path $resources "${RESOURCE_DAEMON_TARGET}"`,
    `  $daemonBackup = Join-Path $resources "lunac-daemon.exe.old"`,
    `  $daemonMeta = Join-Path $resources "${RESOURCE_DAEMON_STAGING_META}"`,
    `  $daemonDone = Invoke-AtomicReplace $daemonStaging $daemonTarget $daemonBackup $daemonMeta`,
    `  $audioStaging = Join-Path $resources "${RESOURCE_AUDIO_STAGING}"`,
    `  $audioTarget = Join-Path $resources "${RESOURCE_AUDIO_TARGET}"`,
    `  $audioBackup = Join-Path $resources "lunac-audio.exe.old"`,
    `  $audioMeta = Join-Path $resources "${RESOURCE_AUDIO_STAGING_META}"`,
    `  $audioDone = $false`,
    `  if (Test-Path -LiteralPath $audioStaging -PathType Leaf) {`,
    `    $audioDone = Invoke-AtomicReplace $audioStaging $audioTarget $audioBackup $audioMeta`,
    `  }`,
    `  Write-SwapLog ("asar=" + $asarDone + " daemon=" + $daemonDone + " audio=" + $audioDone)`,
    `} catch {`,
    `  Write-SwapLog ("swap error: " + $_.Exception.Message)`,
    `} finally {`,
    `  Save-SwapLog`,
  ];
  if (relaunch) {
    lines.push(
      `  try {`,
      `    Start-Process -FilePath $exePath -WorkingDirectory $lunacRoot | Out-Null`,
      `  } catch { }`,
    );
  }
  lines.push(
    `  Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue`,
    `}`,
    ``,
  );
  return lines.join("\r\n");
}

/**
 * 把换壳脚本写进临时目录并以 detached 方式拉起：主进程立刻退出，脚本独立跑完
 * 替换与重新拉起。失败返回 false，调用方自行兜底。
 */
export function spawnDetachedAppAsarSwapper(options: AppAsarSwapScriptOptions): boolean {
  try {
    const script = buildAppAsarSwapScript(options);
    // Hard guard: a single non-ASCII byte in a BOM-less .ps1 is decoded as GBK
    // by PowerShell 5.1 and breaks the parse. Refuse to spawn such a script.
    if (!/^[\x00-\x7F]*$/.test(script)) {
      return false;
    }
    const stamp = `${process.pid}-${Date.now()}`;
    const scriptPath = path.join(os.tmpdir(), `lunac-asar-swap-${stamp}.ps1`);
    fs.writeFileSync(scriptPath, script, "ascii");
    if (process.platform === "win32") {
      // Spawning `powershell.exe` directly with `detached: true` + `app.exit(0)`
      // dies before PowerShell finishes CLR startup on Windows. Launching via
      // GUI-subsystem `wscript.exe` (windowStyle=0, waitOnReturn=False) cleanly
      // detaches from Electron's process tree with zero console flash.
      const vbsPath = path.join(os.tmpdir(), `lunac-asar-swap-${stamp}.vbs`);
      const psCmd = `powershell.exe -NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File "${scriptPath}"`;
      const vbsBody = [
        `CreateObject("WScript.Shell").Run "${psCmd.replace(/"/g, '""')}", 0, False`,
        `On Error Resume Next`,
        `CreateObject("Scripting.FileSystemObject").DeleteFile WScript.ScriptFullName, True`,
        ``,
      ].join("\r\n");
      fs.writeFileSync(vbsPath, vbsBody, "ascii");
      spawn("wscript.exe", ["//B", "//Nologo", vbsPath], {
        detached: true,
        stdio: "ignore",
        windowsHide: true,
      }).unref();
      return true;
    }
    spawn(
      "powershell.exe",
      [
        "-NoProfile",
        "-WindowStyle",
        "Hidden",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
        scriptPath,
      ],
      { detached: true, stdio: "ignore", windowsHide: true },
    ).unref();
    return true;
  } catch {
    return false;
  }
}

/* -------------------------------------------------------------------------- */
/* 空闲分流（§禁用 6.64）                                                       */
/* -------------------------------------------------------------------------- */

export interface AgentRuntimeSnapshot {
  /** Sessions the main process sees streaming a turn right now. */
  activeSessions?: number;
  /** Daemon slots that answered `running: true`. */
  runningSlots?: string[];
}

export function agentIsBusy(snapshot: AgentRuntimeSnapshot): boolean {
  if ((snapshot.activeSessions ?? 0) > 0) {
    return true;
  }
  return (snapshot.runningSlots ?? []).some((slot) => slot.trim().length > 0);
}

export type FetchLike = (
  input: string,
  init?: { headers?: Record<string, string> },
) => Promise<{ ok: boolean; status: number; text(): Promise<string> }>;

export interface DaemonBusyProbeOptions {
  /** `http://127.0.0.1:<port>` of the live daemon. */
  baseUrl: string;
  token: string;
  /** Agent slots to interrogate; `main` is the chat slot. */
  slots?: string[];
  fetchImpl?: FetchLike;
  timeoutMs?: number;
}

async function fetchJson(
  fetchImpl: FetchLike,
  url: string,
  headers: Record<string, string>,
  timeoutMs: number,
): Promise<unknown> {
  const response = await withTimeout(
    Promise.resolve().then(() => fetchImpl(url, { headers })),
    timeoutMs,
    "handshake-timeout",
  );
  const body = await response.text();
  return JSON.parse(body) as unknown;
}

/**
 * Ask the live daemon whether any agent turn is running.
 *
 * `/api/agent/runtime/metrics` is the reachability gate: if it does not answer
 * we cannot know what the daemon is doing, so the probe reports **busy** and the
 * swap waits. Each slot's `status.running` is the actual liveness signal.
 */
export async function probeDaemonBusy(options: DaemonBusyProbeOptions): Promise<boolean> {
  const {
    baseUrl,
    token,
    slots = ["main"],
    fetchImpl = globalThis.fetch as unknown as FetchLike,
    timeoutMs = 2_000,
  } = options;
  const headers = { Authorization: `Bearer ${token}` };
  try {
    await fetchJson(fetchImpl, `${baseUrl}/api/agent/runtime/metrics`, headers, timeoutMs);
  } catch {
    return true;
  }
  for (const slot of slots) {
    try {
      const status = await fetchJson(
        fetchImpl,
        `${baseUrl}/api/agent/${encodeURIComponent(slot)}/status`,
        headers,
        timeoutMs,
      );
      if (typeof status === "object" && status !== null) {
        const running = (status as { running?: unknown }).running;
        if (running === true) {
          return true;
        }
      }
    } catch {
      return true;
    }
  }
  return false;
}

/* -------------------------------------------------------------------------- */
/* 协调器：把「发现更新」与「什么时候允许生效」分开                            */
/* -------------------------------------------------------------------------- */

export type DaemonUpdateOutcome = "applied" | "rolled-back" | "failed";

/** The one payload the main process broadcasts; copy-free (no UI strings). */
export interface HotUpdateStatus {
  renderer: {
    activeVersion: string | null;
    activeSource: HotRendererSource;
    pendingVersion: string | null;
    /** A pushed build waits for the user to reload (or for the turn to end). */
    reloadRequired: boolean;
  };
  daemon: {
    stagingReady: boolean;
    pendingVersion: string | null;
    /** The staged daemon waits for the agent to go idle. */
    pendingApply: boolean;
    /** Honest-notice code: the current turn keeps the old build. */
    notice: "daemon-pending-idle" | null;
    lastOutcome: DaemonUpdateOutcome | null;
  };
}

export type WatchFileImpl = (
  target: string,
  options: { interval: number; persistent?: boolean },
  listener: (curr: unknown, prev: unknown) => void,
) => void;

export type UnwatchFileImpl = (
  target: string,
  listener: (curr: unknown, prev: unknown) => void,
) => void;

export interface HotUpdateCoordinatorOptions {
  lunacRoot: string;
  /** `app.asar`-provided `index.html`, used whenever a pushed build is unusable. */
  bundleRendererEntry: string;
  currentDaemonExe: string;
  /** True while any agent turn is running (main-process state + daemon probe). */
  isAgentBusy: () => Promise<boolean> | boolean;
  /** Performs the atomic daemon swap. Only ever called while idle. */
  swapDaemon: () => Promise<SwapDaemonResult>;
  /** Ask every renderer window to load the new entry. */
  reloadRenderers: (entry: string) => void;
  broadcast: (status: HotUpdateStatus) => void;
  pollIntervalMs?: number;
  /** Retry interval while a daemon update waits for the agent to go idle; 0 disables. */
  idleRetryMs?: number;
  watchFile?: WatchFileImpl;
  unwatchFile?: UnwatchFileImpl;
  log?: (message: string) => void;
}

interface StagedDaemonState {
  ready: boolean;
  version: string | null;
}

export class HotUpdateCoordinator {
  private readonly root: string;
  private readonly bundleEntry: string;
  private readonly currentDaemonExe: string;
  private readonly pollIntervalMs: number;
  private readonly idleRetryMs: number;
  private readonly useNativeWatch: boolean;
  private readonly watchFile: WatchFileImpl;
  private readonly unwatchFile: UnwatchFileImpl;
  private readonly log: (message: string) => void;

  private activeRenderer: HotRendererResolution;
  private pendingRenderer: HotRendererResolution | null = null;
  private stagedDaemon: StagedDaemonState = { ready: false, version: null };
  private daemonPendingApply = false;
  private daemonNotice: "daemon-pending-idle" | null = null;
  private lastOutcome: DaemonUpdateOutcome | null = null;
  private applying = false;
  private started = false;
  private retryTimer: NodeJS.Timeout | null = null;
  private manifestWatcher: ((curr: unknown, prev: unknown) => void) | null = null;
  private stagingWatcher: ((curr: unknown, prev: unknown) => void) | null = null;
  private nativeWatchers: fs.FSWatcher[] = [];
  private nativeDebounceTimer: NodeJS.Timeout | null = null;

  constructor(private readonly options: HotUpdateCoordinatorOptions) {
    this.root = options.lunacRoot;
    this.bundleEntry = options.bundleRendererEntry;
    this.currentDaemonExe = options.currentDaemonExe;
    this.pollIntervalMs = options.pollIntervalMs ?? DEFAULT_POLL_INTERVAL_MS;
    this.idleRetryMs = options.idleRetryMs ?? 15_000;
    // 生产默认走内核事件驱动 `fs.watch`（零 stat 轮询）；单测显式注入 `watchFile` 时走注入桩。
    this.useNativeWatch = !options.watchFile && typeof fs.watch === "function";
    this.watchFile = options.watchFile ?? (fs.watchFile as unknown as WatchFileImpl);
    this.unwatchFile = options.unwatchFile ?? (fs.unwatchFile as unknown as UnwatchFileImpl);
    this.log = options.log ?? (() => undefined);
    this.activeRenderer = { entry: options.bundleRendererEntry, source: "bundle", version: null };
  }

  /** The entry new windows must load right now. */
  get activeEntry(): string {
    return this.activeRenderer.entry;
  }

  get status(): HotUpdateStatus {
    return {
      renderer: {
        activeVersion: this.activeRenderer.version,
        activeSource: this.activeRenderer.source,
        pendingVersion: this.pendingRenderer?.version ?? null,
        reloadRequired: this.pendingRenderer !== null,
      },
      daemon: {
        stagingReady: this.stagedDaemon.ready,
        pendingVersion: this.stagedDaemon.version,
        pendingApply: this.daemonPendingApply,
        notice: this.daemonNotice,
        lastOutcome: this.lastOutcome,
      },
    };
  }

  private watchTargetPath(
    targetPath: string,
    onChange: () => void,
    fallbackSlot: "manifest" | "staging",
  ): void {
    if (this.useNativeWatch) {
      const dir = path.dirname(targetPath);
      const base = path.basename(targetPath).toLowerCase();
      try {
        if (fs.existsSync(dir)) {
          const watcher = fs.watch(dir, { persistent: false }, (_eventType, filename) => {
            if (filename && String(filename).toLowerCase() !== base) {
              return;
            }
            if (this.nativeDebounceTimer) {
              clearTimeout(this.nativeDebounceTimer);
            }
            this.nativeDebounceTimer = setTimeout(() => {
              this.nativeDebounceTimer = null;
              if (this.started) {
                onChange();
              }
            }, 120);
          });
          watcher.on("error", () => undefined);
          this.nativeWatchers.push(watcher);
          return;
        }
      } catch {
        // 目录不可监听时优雅回退到 watchFile。
      }
    }
    const listener = () => onChange();
    if (fallbackSlot === "manifest") {
      this.manifestWatcher = listener;
    } else {
      this.stagingWatcher = listener;
    }
    this.watchFile(targetPath, { interval: this.pollIntervalMs, persistent: false }, listener);
  }

  start(): void {
    if (this.started) {
      return;
    }
    this.started = true;
    this.activeRenderer = resolveHotRenderer(this.root, this.bundleEntry);
    this.refreshDaemonState();

    this.watchTargetPath(hotRendererManifestPath(this.root), () => this.refreshRenderer(), "manifest");
    this.watchTargetPath(
      daemonStagingPath(this.currentDaemonExe),
      () => {
        this.refreshDaemonState();
        if (this.daemonPendingApply) {
          void this.requestDaemonApply();
        }
      },
      "staging",
    );

    this.refreshRenderer();
    this.emit();
    if (this.daemonPendingApply) {
      // A staging that was already waiting at boot: still idle-gated.
      void this.requestDaemonApply();
    }
  }

  stop(): void {
    if (!this.started) {
      return;
    }
    this.started = false;
    if (this.nativeDebounceTimer) {
      clearTimeout(this.nativeDebounceTimer);
      this.nativeDebounceTimer = null;
    }
    for (const watcher of this.nativeWatchers) {
      try {
        watcher.close();
      } catch {
        // ignore
      }
    }
    this.nativeWatchers = [];
    if (this.manifestWatcher) {
      this.unwatchFile(hotRendererManifestPath(this.root), this.manifestWatcher);
      this.manifestWatcher = null;
    }
    if (this.stagingWatcher) {
      this.unwatchFile(daemonStagingPath(this.currentDaemonExe), this.stagingWatcher);
      this.stagingWatcher = null;
    }
    if (this.retryTimer) {
      clearTimeout(this.retryTimer);
      this.retryTimer = null;
    }
  }

  /** Re-read `current.json`; a new valid build becomes pending. */
  refreshRenderer(): void {
    const manifest = readHotRendererManifest(this.root);
    if (!manifest) {
      return;
    }
    if (manifest.version === this.activeRenderer.version) {
      this.pendingRenderer = null;
      return;
    }
    const entry = resolveManifestEntry(this.root, manifest);
    if (!entry) {
      this.log(`ignored pushed renderer ${manifest.version}: entry is unusable`);
      return;
    }
    if (
      this.pendingRenderer &&
      this.pendingRenderer.version === manifest.version &&
      this.pendingRenderer.entry === entry
    ) {
      return;
    }
    this.pendingRenderer = { entry, source: "hot", version: manifest.version };
    this.emit();
  }

  /** Re-read the staged daemon file. */
  refreshDaemonState(): void {
    const stagingExe = daemonStagingPath(this.currentDaemonExe);
    const validation = validateStagedDaemon(stagingExe);
    if (!validation.ok) {
      const changed = this.stagedDaemon.ready;
      this.stagedDaemon = { ready: false, version: null };
      this.daemonPendingApply = false;
      this.daemonNotice = null;
      if (changed) {
        this.emit();
      }
      return;
    }
    const info = readDaemonStagingInfo(stagingExe);
    const version = info?.version ?? null;
    const changed = !this.stagedDaemon.ready || version !== this.stagedDaemon.version;
    this.stagedDaemon = { ready: true, version };
    this.daemonPendingApply = true;
    if (changed) {
      this.emit();
    }
  }

  /**
   * Re-validate `cache/hot-renderer/current.json` and the staged daemon on
   * demand (used by the unified hot-update restart before it swaps).
   */
  checkNow(): HotUpdateStatus {
    this.refreshRenderer();
    this.refreshDaemonState();
    this.emit();
    return this.status;
  }

  /**
   * Switch renderer windows to the pending build. Refuses while an agent turn
   * is running: reloading mid-turn would throw the conversation away.
   */
  async applyRendererNow(): Promise<boolean> {
    this.refreshRenderer();
    const pending = this.pendingRenderer;
    if (!pending) {
      return false;
    }
    if (await this.safeIsBusy()) {
      this.log("renderer switch deferred: an agent turn is running");
      this.emit();
      return false;
    }
    this.activeRenderer = pending;
    this.pendingRenderer = null;
    try {
      this.options.reloadRenderers(pending.entry);
    } catch (error) {
      this.log(`renderer reload failed: ${describeError(error)}`);
    }
    this.emit();
    return true;
  }

  /**
   * Apply the staged daemon — but only while idle. While a turn is running the
   * daemon is left untouched and the honest notice is broadcast instead
   * (§禁用 6.64: never kill an agent process, never switch silently).
   */
  async requestDaemonApply(): Promise<HotUpdateStatus> {
    if (this.applying || !this.stagedDaemon.ready) {
      return this.status;
    }
    const busy = await this.safeIsBusy();
    if (busy) {
      this.daemonPendingApply = true;
      this.daemonNotice = "daemon-pending-idle";
      this.scheduleIdleRetry();
      this.emit();
      return this.status;
    }
    this.applying = true;
    this.daemonNotice = null;
    try {
      const result = await this.options.swapDaemon();
      this.lastOutcome = result.ok ? "applied" : result.rolledBack ? "rolled-back" : "failed";
      this.log(
        `daemon hot swap -> ${this.lastOutcome}${result.reason ? ` (${result.reason})` : ""}`,
      );
      // The staged file is consumed by the swap (renamed to `currentExe`, then
      // deleted again when the rollback restores `.old`).
      this.stagedDaemon = { ready: false, version: null };
      this.daemonPendingApply = false;
    } catch (error) {
      this.lastOutcome = "failed";
      this.stagedDaemon = { ready: false, version: null };
      this.daemonPendingApply = false;
      this.log(`daemon hot swap threw: ${describeError(error)}`);
    } finally {
      this.applying = false;
      this.emit();
    }
    return this.status;
  }

  private async safeIsBusy(): Promise<boolean> {
    try {
      return (await this.options.isAgentBusy()) === true;
    } catch (error) {
      // Cannot tell -> treat as busy: never restart a daemon on a guess.
      this.log(`busy probe failed: ${describeError(error)}`);
      return true;
    }
  }

  private scheduleIdleRetry(): void {
    if (this.idleRetryMs <= 0 || !this.started || this.retryTimer) {
      return;
    }
    const timer = setTimeout(() => {
      this.retryTimer = null;
      this.refreshDaemonState();
      if (this.daemonPendingApply) {
        void this.requestDaemonApply();
      }
    }, this.idleRetryMs);
    timer.unref?.();
    this.retryTimer = timer;
  }

  private emit(): void {
    try {
      this.options.broadcast(this.status);
    } catch {
      // A renderer that cannot receive IPC must not break the coordinator.
    }
  }
}