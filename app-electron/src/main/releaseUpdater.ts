import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

import { describeError, readSelfUpdateConfig } from "./selfSourceUpdate";

/**
 * 统一低频更新系统 —— GitHub Releases 检测 + 安装包下载。
 *
 * 设计取舍（与自举自更新 `selfSourceUpdate.ts` 互补）：
 *   1. **低频**：默认 6 小时才允许真正打一次 GitHub API，状态落
 *      `<lunacRoot>/config/app/update-state.json`。普通用户一天最多 4 次请求，
 *      绝不轮询。
 *   2. **静默降级**：网络 / 403 限流 / 404 一律返回 `{ ok: false, hasUpdate: false }`，
 *      不弹窗、不打断用户（界面文案在渲染层）。
 *   3. **纯函数 + 依赖注入**：`fetchImpl` / `nowMs` 可注入，单测不发真实网络。
 */

/** 官方发行仓库（可用 `LUNAC_UPDATE_REPO` 覆盖，便于测试与自建分发）。 */
export const DEFAULT_UPDATE_REPO = "LythrumMoon/Lunac";

/** 覆盖发行仓库的环境变量。 */
export const UPDATE_REPO_ENV = "LUNAC_UPDATE_REPO";

/** 默认低频检测间隔：6 小时（杜绝频繁请求 GitHub API）。 */
export const DEFAULT_CHECK_INTERVAL_MS = 6 * 60 * 60 * 1000;

/** GitHub API 请求超时（毫秒）。 */
export const RELEASE_REQUEST_TIMEOUT_MS = 10_000;

/** `<lunacRoot>/config/app/update-state.json`（相对路径）。 */
export const UPDATE_STATE_RELATIVE = path.join("config", "app", "update-state.json");

/** 安装包落盘目录（相对 `<lunacRoot>`）。 */
export const UPDATE_CACHE_RELATIVE = path.join("cache", "updates");

/* -------------------------------------------------------------------------- */
/* semver                                                                     */
/* -------------------------------------------------------------------------- */

interface ParsedSemver {
  core: [number, number, number];
  prerelease: string | null;
}

/** 解析 `v2.0.1` / `2.0.1-beta.2+build` 一类版本号；解析不出来返回 `null`。 */
export function parseSemver(raw: string): ParsedSemver | null {
  const trimmed = raw.trim().replace(/^v/i, "");
  if (!trimmed) {
    return null;
  }
  const withoutBuild = trimmed.split("+")[0] ?? "";
  const dash = withoutBuild.indexOf("-");
  const corePart = dash >= 0 ? withoutBuild.slice(0, dash) : withoutBuild;
  const prereleaseRaw = dash >= 0 ? withoutBuild.slice(dash + 1) : "";
  const segments = corePart.split(".");
  if (segments.length === 0 || segments[0] === "") {
    return null;
  }
  const numbers: number[] = [];
  for (const segment of segments) {
    if (!/^\d+$/.test(segment)) {
      return null;
    }
    numbers.push(Number.parseInt(segment, 10));
  }
  return {
    core: [numbers[0] ?? 0, numbers[1] ?? 0, numbers[2] ?? 0],
    prerelease: prereleaseRaw.length > 0 ? prereleaseRaw : null,
  };
}

function comparePrerelease(a: string, b: string): number {
  const left = a.split(".");
  const right = b.split(".");
  const depth = Math.max(left.length, right.length);
  for (let index = 0; index < depth; index += 1) {
    const l = left[index];
    const r = right[index];
    // 段数少的（1.0.0-beta < 1.0.0-beta.1）按 semver 规则更小。
    if (l === undefined) {
      return -1;
    }
    if (r === undefined) {
      return 1;
    }
    const lNumeric = /^\d+$/.test(l);
    const rNumeric = /^\d+$/.test(r);
    if (lNumeric && rNumeric) {
      const diff = Number.parseInt(l, 10) - Number.parseInt(r, 10);
      if (diff !== 0) {
        return diff < 0 ? -1 : 1;
      }
      continue;
    }
    // 数字标识符恒小于字母标识符。
    if (lNumeric !== rNumeric) {
      return lNumeric ? -1 : 1;
    }
    if (l !== r) {
      return l < r ? -1 : 1;
    }
  }
  return 0;
}

/**
 * 版本比较：`a > b` 返回 `1`，相等返回 `0`，`a < b` 返回 `-1`。
 * 支持带 `v` 前缀、缺位补零与预发布后缀（正式版恒大于同号预发布版）。
 * 无法解析的一侧按最小处理（永远不抛）。
 */
export function compareSemver(a: string, b: string): number {
  const left = parseSemver(a);
  const right = parseSemver(b);
  if (!left && !right) {
    return 0;
  }
  if (!left) {
    return -1;
  }
  if (!right) {
    return 1;
  }
  for (let index = 0; index < 3; index += 1) {
    const l = left.core[index] ?? 0;
    const r = right.core[index] ?? 0;
    if (l !== r) {
      return l < r ? -1 : 1;
    }
  }
  if (left.prerelease === right.prerelease) {
    return 0;
  }
  if (left.prerelease === null) {
    return 1;
  }
  if (right.prerelease === null) {
    return -1;
  }
  return comparePrerelease(left.prerelease, right.prerelease);
}

/* -------------------------------------------------------------------------- */
/* 6 小时节流                                                                  */
/* -------------------------------------------------------------------------- */

/**
 * 是否允许发一次远端检测。
 * `force === true`（用户手动点「检查更新」）永远放行；否则距上次检测不足
 * `intervalMs` 一律返回 `false`。
 */
export function shouldCheckRemote(
  lastCheckedAt: string | null,
  nowMs: number,
  intervalMs: number = DEFAULT_CHECK_INTERVAL_MS,
  force: boolean = false,
): boolean {
  if (force) {
    return true;
  }
  if (!lastCheckedAt) {
    return true;
  }
  const parsed = Date.parse(lastCheckedAt);
  if (!Number.isFinite(parsed)) {
    return true;
  }
  return nowMs - parsed >= intervalMs;
}

/* -------------------------------------------------------------------------- */
/* 状态持久化：config/app/update-state.json                                    */
/* -------------------------------------------------------------------------- */

export interface UpdateState {
  lastCheckedAt: string | null;
  latestVersion: string | null;
  downloadUrl: string | null;
  assetName: string | null;
  releaseUrl: string | null;
  sha256: string | null;
  cachedInstallerPath: string | null;
  /**
   * 已触发发行版安装包安装、等待重启后自动本地对齐的版本号。
   * 消费一次即清空（见 `consumePostInstallAlign`）。
   */
  pendingPostInstallAlignVersion?: string | null;
}

export const EMPTY_UPDATE_STATE: UpdateState = {
  lastCheckedAt: null,
  latestVersion: null,
  downloadUrl: null,
  assetName: null,
  releaseUrl: null,
  sha256: null,
  cachedInstallerPath: null,
  pendingPostInstallAlignVersion: null,
};

export interface ReleaseUpdateStatus extends UpdateState {
  ok: boolean;
  hasUpdate: boolean;
  currentVersion: string;
  /** 命中 6 小时节流，本次未发任何网络请求。 */
  skippedByThrottle: boolean;
  error: string | null;
}

export interface DownloadProgress {
  received: number;
  total: number;
  percent: number;
}

function asTrimmedString(value: unknown): string | null {
  if (typeof value !== "string") {
    return null;
  }
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

export function updateStatePath(lunacRoot: string): string {
  return path.join(lunacRoot, UPDATE_STATE_RELATIVE);
}

/** 安装包缓存目录：`<lunacRoot>/cache/updates`。 */
export function updateCacheDir(lunacRoot: string): string {
  return path.join(lunacRoot, UPDATE_CACHE_RELATIVE);
}

/** 解析 `update-state.json`；任何畸形内容都退化成空状态，绝不抛。 */
export function parseUpdateState(raw: string): UpdateState {
  let decoded: unknown;
  try {
    decoded = JSON.parse(raw);
  } catch {
    return { ...EMPTY_UPDATE_STATE };
  }
  if (typeof decoded !== "object" || decoded === null) {
    return { ...EMPTY_UPDATE_STATE };
  }
  const record = decoded as Record<string, unknown>;
  return {
    lastCheckedAt: asTrimmedString(record.lastCheckedAt),
    latestVersion: asTrimmedString(record.latestVersion),
    downloadUrl: asTrimmedString(record.downloadUrl),
    assetName: asTrimmedString(record.assetName),
    releaseUrl: asTrimmedString(record.releaseUrl),
    sha256: asTrimmedString(record.sha256),
    cachedInstallerPath: asTrimmedString(record.cachedInstallerPath),
    pendingPostInstallAlignVersion: asTrimmedString(record.pendingPostInstallAlignVersion),
  };
}

export function readUpdateState(lunacRoot: string): UpdateState {
  try {
    return parseUpdateState(fs.readFileSync(updateStatePath(lunacRoot), "utf8"));
  } catch {
    return { ...EMPTY_UPDATE_STATE };
  }
}

/** 合并写入状态；写不下去不影响调用方（只读目录也照常返回）。 */
export function writeUpdateState(lunacRoot: string, patch: Partial<UpdateState>): UpdateState {
  const next: UpdateState = { ...readUpdateState(lunacRoot), ...patch };
  try {
    const target = updateStatePath(lunacRoot);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, `${JSON.stringify(next, null, 2)}\n`, "utf8");
  } catch {
    // 状态只是节流缓存；写失败不该让更新检测整体失败。
  }
  return next;
}

/** 记下「安装包已落地 / 已触发安装」，重启后的新版本要自动做一次本地源码对齐。 */
export function markPendingPostInstallAlign(
  lunacRoot: string,
  version?: string | null,
): UpdateState {
  const target = asTrimmedString(version ?? null) ?? readUpdateState(lunacRoot).latestVersion;
  return writeUpdateState(lunacRoot, { pendingPostInstallAlignVersion: target });
}

/**
 * 消费「发行版安装后的本地对齐」标记：返回 `true` 表示这次启动需要对齐一次。
 *
 * 两条来源：
 *   1. `update-state.json` 里的 `pendingPostInstallAlignVersion`（安装包落地 / 触发安装时写入）；
 *   2. `self-update.json` 里记录的上次对齐版本低于当前运行版本（覆盖式安装兜底）。
 * 命中即清掉 pending 标记；对齐成功后 `lastAlignedVersion` 被写成当前版本，不再重复触发。
 */
export function consumePostInstallAlign(lunacRoot: string, currentVersion: string): boolean {
  const state = readUpdateState(lunacRoot);
  const pending = asTrimmedString(state.pendingPostInstallAlignVersion ?? null);
  if (pending) {
    writeUpdateState(lunacRoot, { pendingPostInstallAlignVersion: null });
    return true;
  }
  const aligned = asTrimmedString(readSelfUpdateConfig(lunacRoot).lastAlignedVersion ?? null);
  if (aligned && compareSemver(currentVersion, aligned) > 0) {
    return true;
  }
  return false;
}

/* -------------------------------------------------------------------------- */
/* GitHub Releases                                                            */
/* -------------------------------------------------------------------------- */

export function resolveUpdateRepo(repo?: string | null): string {
  const explicit = asTrimmedString(repo ?? null);
  if (explicit) {
    return explicit;
  }
  const fromEnv = asTrimmedString(process.env[UPDATE_REPO_ENV] ?? null);
  return fromEnv ?? DEFAULT_UPDATE_REPO;
}

export function releaseEndpoint(repo: string): string {
  return `https://api.github.com/repos/${repo}/releases/latest`;
}

export interface ReleaseAssetCandidate {
  name: string;
  downloadUrl: string;
  sha256: string | null;
}

/** Windows 安装包打分：`Setup/installer` 的 `.exe` > 任意 `.exe` > `.zip` > 其它。 */
function assetScore(name: string): number {
  const lower = name.toLowerCase();
  if (lower.endsWith(".exe")) {
    return /setup|install/i.test(lower) ? 3 : 2;
  }
  if (lower.endsWith(".zip")) {
    return 1;
  }
  return 0;
}

/** 从 release 的 `assets` 里挑出最合适的 Windows 安装包；同分取先出现的。 */
export function pickReleaseAsset(assets: unknown): ReleaseAssetCandidate | null {
  if (!Array.isArray(assets)) {
    return null;
  }
  let best: ReleaseAssetCandidate | null = null;
  let bestScore = 0;
  for (const entry of assets) {
    if (typeof entry !== "object" || entry === null) {
      continue;
    }
    const record = entry as Record<string, unknown>;
    const name = asTrimmedString(record.name);
    const downloadUrl = asTrimmedString(record.browser_download_url);
    if (!name || !downloadUrl) {
      continue;
    }
    const score = assetScore(name);
    if (score <= bestScore) {
      continue;
    }
    const digest = asTrimmedString(record.digest);
    const sha256 =
      digest && digest.toLowerCase().startsWith("sha256:") ? digest.slice(7).trim() || null : null;
    best = { name, downloadUrl, sha256 };
    bestScore = score;
  }
  return best;
}

export interface CheckReleaseOptions {
  /** 用户手动触发：无视 6 小时节流。 */
  force?: boolean;
  fetchImpl?: typeof fetch;
  nowMs?: number;
  repo?: string;
  intervalMs?: number;
}

/**
 * 低频检测最新 GitHub 发行版。
 *
 * 未到间隔且非 `force` 时**绝不发网络请求**，直接回放 `update-state.json`
 * （`skippedByThrottle: true`）。网络失败 / 403 / 404 静默降级。
 */
export async function checkGithubRelease(
  lunacRoot: string,
  currentVersion: string,
  options: CheckReleaseOptions = {},
): Promise<ReleaseUpdateStatus> {
  const nowMs = options.nowMs ?? Date.now();
  const intervalMs = options.intervalMs ?? DEFAULT_CHECK_INTERVAL_MS;
  const cached = readUpdateState(lunacRoot);
  const cachedHasUpdate =
    Boolean(cached.latestVersion) &&
    compareSemver(cached.latestVersion ?? "", currentVersion) > 0;
  const status = (patch: Partial<ReleaseUpdateStatus>): ReleaseUpdateStatus => ({
    ...cached,
    ok: true,
    hasUpdate: cachedHasUpdate,
    currentVersion,
    skippedByThrottle: false,
    error: null,
    ...patch,
  });

  if (!shouldCheckRemote(cached.lastCheckedAt, nowMs, intervalMs, options.force === true)) {
    return status({ skippedByThrottle: true });
  }

  const fetchImpl = options.fetchImpl ?? (globalThis.fetch as typeof fetch | undefined);
  if (typeof fetchImpl !== "function") {
    return status({ ok: false, hasUpdate: false, error: "fetch-unavailable" });
  }

  const repo = resolveUpdateRepo(options.repo);
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), RELEASE_REQUEST_TIMEOUT_MS);
  timer.unref?.();
  let payload: unknown;
  try {
    const response = await fetchImpl(releaseEndpoint(repo), {
      headers: {
        Accept: "application/vnd.github+json",
        "User-Agent": `Lunac/${currentVersion}`,
      },
      signal: controller.signal,
    });
    if (!response || !response.ok) {
      return status({ ok: false, hasUpdate: false, error: `release-http-${response?.status ?? 0}` });
    }
    payload = await response.json();
  } catch (error) {
    return status({ ok: false, hasUpdate: false, error: describeError(error) });
  } finally {
    clearTimeout(timer);
  }

  const record = (
    typeof payload === "object" && payload !== null ? payload : {}
  ) as Record<string, unknown>;
  const latestVersion = asTrimmedString(record.tag_name);
  const releaseUrl = asTrimmedString(record.html_url);
  const asset = pickReleaseAsset(record.assets);
  const assetName = asset?.name ?? null;
  const state: UpdateState = {
    lastCheckedAt: new Date(nowMs).toISOString(),
    latestVersion,
    downloadUrl: asset?.downloadUrl ?? null,
    assetName,
    releaseUrl,
    sha256: asset?.sha256 ?? null,
    // 换了一个安装包，旧缓存就作废（避免「打开旧版本安装包」）。
    cachedInstallerPath: assetName !== null && assetName === cached.assetName
      ? cached.cachedInstallerPath
      : null,
  };
  writeUpdateState(lunacRoot, state);
  return {
    ...state,
    ok: true,
    hasUpdate: Boolean(latestVersion) && compareSemver(latestVersion ?? "", currentVersion) > 0,
    currentVersion,
    skippedByThrottle: false,
    error: null,
  };
}

/* -------------------------------------------------------------------------- */
/* 安装包下载                                                                  */
/* -------------------------------------------------------------------------- */

export interface DownloadReleaseOptions {
  fetchImpl?: typeof fetch;
  onProgress?: (progress: DownloadProgress) => void;
}

function safeUnlink(target: string): void {
  try {
    fs.rmSync(target, { force: true });
  } catch {
    // 清理临时文件失败不影响结论。
  }
}

/** 候选路径是否真的落在 `<lunacRoot>/cache/updates/` 目录内（防任意路径执行）。 */
export function isCachedInstallerPath(lunacRoot: string, candidate: string): boolean {
  const resolved = path.resolve(candidate);
  const base = path.resolve(updateCacheDir(lunacRoot));
  const relative = path.relative(base, resolved);
  return relative.length > 0 && !relative.startsWith("..") && !path.isAbsolute(relative);
}

/**
 * 流式下载安装包到 `<lunacRoot>/cache/updates/<assetName>`：
 * 先写 `.tmp` 再原子重命名，校验非空与可选 `sha256`，过程中回报进度。
 */
export async function downloadReleaseAsset(
  lunacRoot: string,
  status: ReleaseUpdateStatus,
  options: DownloadReleaseOptions = {},
): Promise<{ ok: boolean; path?: string; error?: string }> {
  const assetName = asTrimmedString(status.assetName);
  const downloadUrl = asTrimmedString(status.downloadUrl);
  if (!assetName || !downloadUrl) {
    return { ok: false, error: "no-release-asset" };
  }
  const safeName = path.basename(assetName);
  if (!safeName || safeName === "." || safeName === "..") {
    return { ok: false, error: "invalid-asset-name" };
  }
  const fetchImpl = options.fetchImpl ?? (globalThis.fetch as typeof fetch | undefined);
  if (typeof fetchImpl !== "function") {
    return { ok: false, error: "fetch-unavailable" };
  }

  const directory = updateCacheDir(lunacRoot);
  const target = path.join(directory, safeName);
  const tmp = `${target}.tmp`;
  const expectedSha = asTrimmedString(status.sha256);

  try {
    fs.mkdirSync(directory, { recursive: true });
  } catch (error) {
    return { ok: false, error: describeError(error) };
  }

  let response: Response;
  try {
    response = await fetchImpl(downloadUrl, {
      headers: { "User-Agent": `Lunac/${status.currentVersion}` },
    });
  } catch (error) {
    return { ok: false, error: describeError(error) };
  }
  if (!response || !response.ok || !response.body) {
    return { ok: false, error: `download-http-${response?.status ?? 0}` };
  }

  const headerTotal = Number.parseInt(response.headers.get("content-length") ?? "", 10);
  const total = Number.isFinite(headerTotal) && headerTotal > 0 ? headerTotal : 0;
  const hash = crypto.createHash("sha256");
  const reader = response.body.getReader();
  const writer = fs.createWriteStream(tmp);
  const writerErrors: Error[] = [];
  writer.on("error", (error) => {
    writerErrors.push(error);
  });
  const writeChunk = (chunk: Buffer) =>
    new Promise<void>((resolve, reject) => {
      writer.write(chunk, (error) => (error ? reject(error) : resolve()));
    });

  let received = 0;
  let lastPercent = -1;
  try {
    for (;;) {
      const read = await reader.read();
      if (read.done) {
        break;
      }
      const value = read.value;
      if (!value || value.length === 0) {
        continue;
      }
      const chunk = Buffer.from(value);
      received += chunk.byteLength;
      hash.update(chunk);
      await writeChunk(chunk);
      if (writerErrors.length > 0) {
        throw writerErrors[0];
      }
      const percent = total > 0 ? Math.min(100, Math.round((received / total) * 100)) : 0;
      if (percent !== lastPercent || total === 0) {
        lastPercent = percent;
        options.onProgress?.({ received, total, percent });
      }
    }
    await new Promise<void>((resolve) => {
      writer.end(() => resolve());
    });
  } catch (error) {
    try {
      writer.destroy();
    } catch {
      // 流已经结束。
    }
    safeUnlink(tmp);
    return { ok: false, error: describeError(error) };
  }

  if (writerErrors.length > 0) {
    safeUnlink(tmp);
    return { ok: false, error: describeError(writerErrors[0]) };
  }
  if (received <= 0) {
    safeUnlink(tmp);
    return { ok: false, error: "empty-download" };
  }
  const digest = hash.digest("hex");
  if (expectedSha && expectedSha.toLowerCase() !== digest) {
    safeUnlink(tmp);
    return { ok: false, error: "sha256-mismatch" };
  }
  try {
    // 同卷 rename：.tmp → 正式文件的原子落地。
    fs.renameSync(tmp, target);
  } catch (error) {
    safeUnlink(tmp);
    return { ok: false, error: describeError(error) };
  }
  writeUpdateState(lunacRoot, {
    cachedInstallerPath: target,
    pendingPostInstallAlignVersion: status.latestVersion,
  });
  return { ok: true, path: target };
}
