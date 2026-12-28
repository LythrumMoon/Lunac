import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterAll, describe, expect, it } from "vitest";

import {
  DEFAULT_CHECK_INTERVAL_MS,
  DEFAULT_UPDATE_REPO,
  UPDATE_CACHE_RELATIVE,
  UPDATE_STATE_RELATIVE,
  checkGithubRelease,
  compareSemver,
  consumePostInstallAlign,
  downloadReleaseAsset,
  isCachedInstallerPath,
  markPendingPostInstallAlign,
  parseSemver,
  parseUpdateState,
  pickReleaseAsset,
  readUpdateState,
  releaseEndpoint,
  shouldCheckRemote,
  updateCacheDir,
  updateStatePath,
  type DownloadProgress,
  type ReleaseUpdateStatus,
} from "../src/main/releaseUpdater";
import { writeSelfUpdateConfig } from "../src/main/selfSourceUpdate";

const base = fs.mkdtempSync(path.join(os.tmpdir(), "lunac-release-updater-test-"));

afterAll(() => {
  fs.rmSync(base, { recursive: true, force: true });
});

let counter = 0;
function freshDir(label: string): string {
  counter += 1;
  const dir = path.join(base, `${label}-${counter}`);
  fs.mkdirSync(dir, { recursive: true });
  return dir;
}

/** 最小可用的 fetch 替身：记录每次调用并按 URL 回放假响应。 */
function fakeFetch(
  handler: (url: string, init?: RequestInit) => FakeResponse,
): { fetchImpl: typeof fetch; calls: Array<{ url: string; headers: Record<string, string> }> } {
  const calls: Array<{ url: string; headers: Record<string, string> }> = [];
  const fetchImpl = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    const headers = (init?.headers ?? {}) as Record<string, string>;
    calls.push({ url, headers });
    return handler(url, init) as unknown as Response;
  }) as unknown as typeof fetch;
  return { fetchImpl, calls };
}

interface FakeResponse {
  ok: boolean;
  status: number;
  headers: { get(name: string): string | null };
  json(): Promise<unknown>;
  body: { getReader(): { read(): Promise<{ done: boolean; value?: Uint8Array }> } } | null;
}

function jsonResponse(payload: unknown, status = 200): FakeResponse {
  return {
    ok: status >= 200 && status < 300,
    status,
    headers: { get: () => "application/json" },
    json: async () => payload,
    body: null,
  };
}

function binaryResponse(chunks: Buffer[], contentLength?: number): FakeResponse {
  let index = 0;
  return {
    ok: true,
    status: 200,
    headers: {
      get: (name: string) =>
        name.toLowerCase() === "content-length"
          ? contentLength === undefined
            ? null
            : String(contentLength)
          : null,
    },
    json: async () => ({}),
    body: {
      getReader: () => ({
        read: async () =>
          index < chunks.length
            ? { done: false, value: new Uint8Array(chunks[index++] as Buffer) }
            : { done: true },
      }),
    },
  };
}

function releasePayload(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    tag_name: "v2.0.1",
    html_url: "https://github.com/LythrumMoon/Lunac/releases/tag/v2.0.1",
    assets: [
      { name: "lunac-2.0.1-linux.AppImage", browser_download_url: "https://example.test/a.AppImage" },
      { name: "Lunac-Setup-2.0.1.exe", browser_download_url: "https://example.test/Lunac-Setup-2.0.1.exe" },
      { name: "lunac-2.0.1.zip", browser_download_url: "https://example.test/lunac-2.0.1.zip" },
    ],
    ...overrides,
  };
}

/* -------------------------------------------------------------------------- */

describe("compareSemver", () => {
  it("比较主 / 次 / 修订号，v 前缀与缺位补零都正常", () => {
    expect(compareSemver("v2.0.0", "2.0.1")).toBe(-1);
    expect(compareSemver("2.0.1", "v2.0.0")).toBe(1);
    expect(compareSemver("2.0.1", "2.0.1")).toBe(0);
    expect(compareSemver("v2.0.1", "2.0.1")).toBe(0);
    expect(compareSemver("2.1", "2.0.9")).toBe(1);
    expect(compareSemver("2.10.0", "2.9.9")).toBe(1);
    expect(compareSemver("3.0.0", "2.99.99")).toBe(1);
  });

  it("预发布后缀：正式版大于同号预发布版，编号按数值比较", () => {
    expect(compareSemver("2.0.0", "2.0.0-beta.1")).toBe(1);
    expect(compareSemver("2.0.0-beta.1", "2.0.0")).toBe(-1);
    expect(compareSemver("2.0.0-beta.2", "2.0.0-beta.10")).toBe(-1);
    expect(compareSemver("2.0.0-beta", "2.0.0-beta.1")).toBe(-1);
    expect(compareSemver("2.0.0-alpha", "2.0.0-beta")).toBe(-1);
    // 构建元数据不参与比较。
    expect(compareSemver("2.0.0+build5", "2.0.0+build9")).toBe(0);
  });

  it("无法解析的版本号不抛异常", () => {
    expect(parseSemver("")).toBeNull();
    expect(parseSemver("nightly")).toBeNull();
    expect(compareSemver("nightly", "2.0.0")).toBe(-1);
    expect(compareSemver("2.0.0", "nightly")).toBe(1);
    expect(compareSemver("nightly", "oops")).toBe(0);
  });
});

describe("shouldCheckRemote · 6 小时节流", () => {
  const now = Date.parse("2026-01-02T12:00:00.000Z");

  it("默认间隔是 6 小时；从未检测过时允许检测", () => {
    expect(DEFAULT_CHECK_INTERVAL_MS).toBe(6 * 60 * 60 * 1000);
    expect(shouldCheckRemote(null, now)).toBe(true);
    expect(shouldCheckRemote("", now)).toBe(true);
    expect(shouldCheckRemote("not-a-date", now)).toBe(true);
  });

  it("不足 6 小时直接拒绝；正好 6 小时放行", () => {
    const oneHourAgo = new Date(now - 60 * 60 * 1000).toISOString();
    expect(shouldCheckRemote(oneHourAgo, now)).toBe(false);
    const sixHoursAgo = new Date(now - DEFAULT_CHECK_INTERVAL_MS).toISOString();
    expect(shouldCheckRemote(sixHoursAgo, now)).toBe(true);
    expect(shouldCheckRemote(sixHoursAgo, now, 12 * 60 * 60 * 1000)).toBe(false);
  });

  it("force 永远放行", () => {
    const justNow = new Date(now - 1000).toISOString();
    expect(shouldCheckRemote(justNow, now, DEFAULT_CHECK_INTERVAL_MS, true)).toBe(true);
  });
});

describe("checkGithubRelease · 低频检测", () => {
  it("仓库与端点：默认 LythrumMoon/Lunac", () => {
    expect(DEFAULT_UPDATE_REPO).toBe("LythrumMoon/Lunac");
    expect(releaseEndpoint(DEFAULT_UPDATE_REPO)).toBe(
      "https://api.github.com/repos/LythrumMoon/Lunac/releases/latest",
    );
  });

  it("首次调用发 fetch；1 小时后再调不发 fetch（skippedByThrottle）", async () => {
    const root = freshDir("throttle");
    const nowMs = Date.parse("2026-01-02T12:00:00.000Z");
    const { fetchImpl, calls } = fakeFetch(() => jsonResponse(releasePayload()));

    const first = await checkGithubRelease(root, "2.0.0", {
      fetchImpl,
      nowMs,
      repo: "LythrumMoon/Lunac",
    });
    expect(calls).toHaveLength(1);
    expect(calls[0]?.url).toBe(releaseEndpoint("LythrumMoon/Lunac"));
    expect(calls[0]?.headers["User-Agent"]).toBe("Lunac/2.0.0");
    expect(first.ok).toBe(true);
    expect(first.hasUpdate).toBe(true);
    expect(first.latestVersion).toBe("v2.0.1");
    expect(first.assetName).toBe("Lunac-Setup-2.0.1.exe");
    expect(first.skippedByThrottle).toBe(false);

    // 状态落盘到 config/app/update-state.json。
    const stored = readUpdateState(root);
    expect(stored.lastCheckedAt).toBe(new Date(nowMs).toISOString());
    expect(stored.assetName).toBe("Lunac-Setup-2.0.1.exe");
    expect(fs.existsSync(updateStatePath(root))).toBe(true);
    expect(updateStatePath(root)).toContain(UPDATE_STATE_RELATIVE);

    // 1 小时后：命中节流，绝不再打 GitHub API。
    const second = await checkGithubRelease(root, "2.0.0", {
      fetchImpl,
      nowMs: nowMs + 60 * 60 * 1000,
    });
    expect(calls).toHaveLength(1);
    expect(second.skippedByThrottle).toBe(true);
    expect(second.ok).toBe(true);
    expect(second.hasUpdate).toBe(true);
    expect(second.latestVersion).toBe("v2.0.1");

    // 已是最新版本时，回放的状态也不该报有更新。
    const upToDate = await checkGithubRelease(root, "2.0.1", {
      fetchImpl,
      nowMs: nowMs + 60 * 60 * 1000,
    });
    expect(upToDate.skippedByThrottle).toBe(true);
    expect(upToDate.hasUpdate).toBe(false);
    expect(calls).toHaveLength(1);
  });

  it("force: true 时即使刚检测过也立刻发 fetch", async () => {
    const root = freshDir("force");
    const nowMs = Date.parse("2026-01-02T12:00:00.000Z");
    const { fetchImpl, calls } = fakeFetch(() => jsonResponse(releasePayload()));

    await checkGithubRelease(root, "2.0.0", { fetchImpl, nowMs });
    expect(calls).toHaveLength(1);

    const forced = await checkGithubRelease(root, "2.0.0", {
      fetchImpl,
      nowMs: nowMs + 1000,
      force: true,
    });
    expect(calls).toHaveLength(2);
    expect(forced.skippedByThrottle).toBe(false);
    expect(forced.hasUpdate).toBe(true);
  });

  it("403 / 404 / 网络异常静默降级，绝不抛", async () => {
    const root = freshDir("failures");
    const nowMs = Date.parse("2026-01-02T12:00:00.000Z");

    const forbidden = await checkGithubRelease(root, "2.0.0", {
      fetchImpl: fakeFetch(() => jsonResponse({ message: "rate limit" }, 403)).fetchImpl,
      nowMs,
    });
    expect(forbidden.ok).toBe(false);
    expect(forbidden.hasUpdate).toBe(false);
    expect(forbidden.error).toBe("release-http-403");
    // 失败不写回 `lastCheckedAt`，下次仍可立刻重试。
    expect(readUpdateState(root).lastCheckedAt).toBeNull();

    const missing = await checkGithubRelease(root, "2.0.0", {
      fetchImpl: fakeFetch(() => jsonResponse({}, 404)).fetchImpl,
      nowMs,
    });
    expect(missing.error).toBe("release-http-404");

    const throwing = (async () => {
      throw new Error("offline");
    }) as unknown as typeof fetch;
    const offline = await checkGithubRelease(root, "2.0.0", { fetchImpl: throwing, nowMs });
    expect(offline.ok).toBe(false);
    expect(offline.hasUpdate).toBe(false);
    expect(offline.error).toBe("offline");
  });

  it("pickReleaseAsset：Setup/installer 的 exe 优先，其次任意 exe，再 zip", () => {
    expect(
      pickReleaseAsset([
        { name: "lunac.zip", browser_download_url: "https://example.test/x.zip" },
        { name: "lunac.exe", browser_download_url: "https://example.test/x.exe" },
        {
          name: "Lunac-Setup-2.0.1.exe",
          browser_download_url: "https://example.test/setup.exe",
          digest: "sha256:abc123",
        },
      ]),
    ).toEqual({
      name: "Lunac-Setup-2.0.1.exe",
      downloadUrl: "https://example.test/setup.exe",
      sha256: "abc123",
    });
    expect(
      pickReleaseAsset([{ name: "lunac-portable.exe", browser_download_url: "https://example.test/p.exe" }])
        ?.name,
    ).toBe("lunac-portable.exe");
    expect(
      pickReleaseAsset([{ name: "lunac.zip", browser_download_url: "https://example.test/x.zip" }])?.name,
    ).toBe("lunac.zip");
    expect(pickReleaseAsset([{ name: "readme.md", browser_download_url: "https://example.test/r" }])).toBeNull();
    expect(pickReleaseAsset(undefined)).toBeNull();
  });

  it("update-state 解析容错", () => {
    expect(parseUpdateState("not json").latestVersion).toBeNull();
    expect(parseUpdateState("[]").downloadUrl).toBeNull();
    expect(parseUpdateState(JSON.stringify({ latestVersion: " v2.0.1 " })).latestVersion).toBe("v2.0.1");
  });
});

describe("downloadReleaseAsset · 流式落盘", () => {
  const chunkA = Buffer.alloc(1024, 0x61);
  const chunkB = Buffer.alloc(1024, 0x62);

  function statusFor(root: string): ReleaseUpdateStatus {
    return {
      ...readUpdateState(root),
      ok: true,
      hasUpdate: true,
      currentVersion: "2.0.0",
      skippedByThrottle: false,
      error: null,
      assetName: "Lunac-Setup-2.0.1.exe",
      downloadUrl: "https://example.test/Lunac-Setup-2.0.1.exe",
    };
  }

  it("先写 .tmp 再原子重命名，回报进度，最终落在 cache/updates/", async () => {
    const root = freshDir("download");
    const progress: DownloadProgress[] = [];
    const { fetchImpl, calls } = fakeFetch(() =>
      binaryResponse([chunkA, chunkB], chunkA.length + chunkB.length),
    );

    const result = await downloadReleaseAsset(root, statusFor(root), {
      fetchImpl,
      onProgress: (entry) => progress.push(entry),
    });

    expect(result.ok).toBe(true);
    const expected = path.join(updateCacheDir(root), "Lunac-Setup-2.0.1.exe");
    expect(result.path).toBe(expected);
    expect(expected).toContain(UPDATE_CACHE_RELATIVE);
    expect(fs.existsSync(expected)).toBe(true);
    expect(fs.existsSync(`${expected}.tmp`)).toBe(false);
    expect(fs.statSync(expected).size).toBe(2048);

    expect(calls[0]?.url).toBe("https://example.test/Lunac-Setup-2.0.1.exe");
    expect(progress.at(-1)).toEqual({ received: 2048, total: 2048, percent: 100 });
    expect(progress.map((entry) => entry.percent)).toContain(50);
    // 落盘路径回写进 update-state，供「打开安装包」用。
    expect(readUpdateState(root).cachedInstallerPath).toBe(expected);
  });

  it("sha256 校验不一致时拒绝落地并清理临时文件", async () => {
    const root = freshDir("download-sha");
    const { fetchImpl } = fakeFetch(() => binaryResponse([chunkA], chunkA.length));
    const status = { ...statusFor(root), sha256: "deadbeef" };

    const result = await downloadReleaseAsset(root, status, { fetchImpl });
    expect(result.ok).toBe(false);
    expect(result.error).toBe("sha256-mismatch");
    const target = path.join(updateCacheDir(root), "Lunac-Setup-2.0.1.exe");
    expect(fs.existsSync(target)).toBe(false);
    expect(fs.existsSync(`${target}.tmp`)).toBe(false);
  });

  it("空响应体 / 缺资源时不落盘", async () => {
    const root = freshDir("download-empty");
    const { fetchImpl } = fakeFetch(() => binaryResponse([]));
    const empty = await downloadReleaseAsset(root, statusFor(root), { fetchImpl });
    expect(empty.ok).toBe(false);
    expect(empty.error).toBe("empty-download");

    const noAsset = await downloadReleaseAsset(
      root,
      { ...statusFor(root), assetName: null, downloadUrl: null },
      { fetchImpl },
    );
    expect(noAsset.ok).toBe(false);
    expect(noAsset.error).toBe("no-release-asset");
  });

  it("打开安装包前校验路径必须落在 cache/updates/ 内", () => {
    const root = freshDir("installer-path");
    const inside = path.join(updateCacheDir(root), "Lunac-Setup-2.0.1.exe");
    expect(isCachedInstallerPath(root, inside)).toBe(true);
    expect(isCachedInstallerPath(root, path.join(root, "evil.exe"))).toBe(false);
    expect(isCachedInstallerPath(root, path.join(updateCacheDir(root), "..", "..", "evil.exe"))).toBe(false);
    expect(isCachedInstallerPath(root, updateCacheDir(root))).toBe(false);
  });
});

describe("consumePostInstallAlign · 发行版安装后的本地对齐标记", () => {
  it("pending 标记消费一次即清空，第二次不再触发", () => {
    const root = freshDir("post-install-pending");
    markPendingPostInstallAlign(root, "2.0.1");
    expect(readUpdateState(root).pendingPostInstallAlignVersion).toBe("2.0.1");
    expect(consumePostInstallAlign(root, "2.0.1")).toBe(true);
    expect(readUpdateState(root).pendingPostInstallAlignVersion).toBeNull();
    expect(consumePostInstallAlign(root, "2.0.1")).toBe(false);
  });

  it("无 pending 时按已对齐版本号兜底：新版本首次启动对齐一次", () => {
    const root = freshDir("post-install-version");
    writeSelfUpdateConfig(root, { lastAlignedVersion: "2.0.0" });
    expect(consumePostInstallAlign(root, "2.0.0")).toBe(false);
    expect(consumePostInstallAlign(root, "2.1.0")).toBe(true);
    // 对齐完成（lastAlignedVersion 追上当前版本）后不再重复触发。
    writeSelfUpdateConfig(root, { lastAlignedVersion: "2.1.0" });
    expect(consumePostInstallAlign(root, "2.1.0")).toBe(false);
  });
});
