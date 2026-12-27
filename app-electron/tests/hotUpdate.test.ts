import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterAll, describe, expect, it } from "vitest";

import {
  HotUpdateCoordinator,
  MIN_DAEMON_BYTES,
  agentIsBusy,
  appAsarStagingPath,
  buildAppAsarSwapScript,
  daemonOldPath,
  daemonStagingInfoPath,
  daemonStagingPath,
  hasPendingAppAsarStaging,
  hasPendingDaemonStaging,
  hotRendererDir,
  hotRendererManifestPath,
  isSafeHotEntry,
  parseHotRendererManifest,
  probeDaemonBusy,
  readDaemonStagingInfo,
  readHotRendererManifest,
  resourceDaemonStagingPath,
  resolveHotRenderer,
  resolveHotRendererEntry,
  swapDaemonBinaryAtomic,
  validateStagedDaemon,
  type FetchLike,
  type HotUpdateStatus,
  type SwapDaemonResult,
} from "../src/main/hotUpdate";

const base = fs.mkdtempSync(path.join(os.tmpdir(), "lunac-hot-update-test-"));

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

/** Write a pushed renderer build plus its manifest under `root`. */
function seedHotRenderer(root: string, version: string, options: { entry?: string; bytes?: number } = {}): string {
  const versionDir = path.join(hotRendererDir(root), version);
  fs.mkdirSync(versionDir, { recursive: true });
  const index = path.join(versionDir, "index.html");
  fs.writeFileSync(index, options.bytes === 0 ? "" : "<!doctype html><div id=\"root\"></div>");
  fs.writeFileSync(
    hotRendererManifestPath(root),
    JSON.stringify({ version, entry: options.entry ?? `${version}/index.html`, builtAt: "2026-01-01T00:00:00Z" }),
  );
  return index;
}

function writeFakeExe(target: string, size: number, marker: string): void {
  fs.mkdirSync(path.dirname(target), { recursive: true });
  const buffer = Buffer.alloc(size);
  // The marker at offset 0 lets the assertions tell the two builds apart.
  buffer.write(marker, 0, "utf8");
  fs.writeFileSync(target, buffer);
}

function readMarker(target: string): string {
  const buffer = fs.readFileSync(target);
  return buffer.subarray(0, 8).toString("utf8").replace(/\0+$/, "");
}

/* -------------------------------------------------------------------------- */

describe("resolveHotRendererEntry", () => {
  it("loads a validated pushed build instead of the bundled entry", () => {
    const root = freshDir("hot-ok");
    const pushed = seedHotRenderer(root, "v20260101-120000");
    const fallback = path.join(root, "app.asar", "renderer", "index.html");

    expect(resolveHotRendererEntry(root, fallback)).toBe(pushed);
    const resolution = resolveHotRenderer(root, fallback);
    expect(resolution.source).toBe("hot");
    expect(resolution.version).toBe("v20260101-120000");
  });

  it("falls back to app.asar on every kind of bad manifest", () => {
    const fallback = path.join(base, "bundle", "index.html");

    const missingRoot = freshDir("hot-missing");
    expect(resolveHotRendererEntry(missingRoot, fallback)).toBe(fallback);
    expect(resolveHotRenderer(missingRoot, fallback)).toEqual({
      entry: fallback,
      source: "bundle",
      version: null,
    });

    const corruptRoot = freshDir("hot-corrupt");
    fs.mkdirSync(hotRendererDir(corruptRoot), { recursive: true });
    fs.writeFileSync(hotRendererManifestPath(corruptRoot), "{not json");
    expect(resolveHotRendererEntry(corruptRoot, fallback)).toBe(fallback);

    const escapeRoot = freshDir("hot-escape");
    seedHotRenderer(escapeRoot, "v1", { entry: "../../config/evil/index.html" });
    expect(resolveHotRendererEntry(escapeRoot, fallback)).toBe(fallback);

    const absentEntryRoot = freshDir("hot-absent");
    fs.mkdirSync(hotRendererDir(absentEntryRoot), { recursive: true });
    fs.writeFileSync(
      hotRendererManifestPath(absentEntryRoot),
      JSON.stringify({ version: "v2", entry: "v2/index.html" }),
    );
    expect(resolveHotRendererEntry(absentEntryRoot, fallback)).toBe(fallback);

    const emptyEntryRoot = freshDir("hot-empty");
    seedHotRenderer(emptyEntryRoot, "v3", { bytes: 0 });
    expect(resolveHotRendererEntry(emptyEntryRoot, fallback)).toBe(fallback);
  });

  it("never accepts an absolute or drive-qualified entry", () => {
    const root = freshDir("hot-abs");
    const outside = path.join(base, "outside-index.html");
    fs.writeFileSync(outside, "outside");
    const fallback = path.join(base, "bundle", "index.html");

    fs.mkdirSync(hotRendererDir(root), { recursive: true });
    fs.writeFileSync(
      hotRendererManifestPath(root),
      JSON.stringify({ version: "v4", entry: outside }),
    );
    expect(resolveHotRendererEntry(root, fallback)).toBe(fallback);
    expect(isSafeHotEntry("C:\\Windows\\index.html")).toBe(false);
    expect(isSafeHotEntry("v1/index.html")).toBe(true);
    expect(isSafeHotEntry("..")).toBe(false);
  });

  it("parses the manifest defensively", () => {
    expect(parseHotRendererManifest('{"version":"v1","entry":"v1/index.html","builtAt":"x"}')).toEqual({
      version: "v1",
      entry: "v1/index.html",
      builtAt: "x",
    });
    expect(parseHotRendererManifest('{"version":" ","entry":"v1/index.html"}')).toBeNull();
    expect(parseHotRendererManifest('{"version":"v1","entry":""}')).toBeNull();
    expect(parseHotRendererManifest("[]")).toBeNull();
    expect(readHotRendererManifest(freshDir("manifest-missing"))).toBeNull();
  });

  it("tolerates a leading UTF-8 BOM", () => {
    // PowerShell 5.1 的 `Set-Content -Encoding UTF8` 会写出 BOM，旧清单必须先剥掉再解析。
    expect(
      parseHotRendererManifest("\uFEFF" + JSON.stringify({ version: "v1", entry: "v1/index.html" })),
    ).toEqual({
      version: "v1",
      entry: "v1/index.html",
      builtAt: undefined,
    });
  });
});

/* -------------------------------------------------------------------------- */

describe("validateStagedDaemon", () => {
  it("rejects missing, non-file and half-copied staged binaries", () => {
    const dir = freshDir("stage");
    const staging = path.join(dir, "lunac-daemon.exe.staging");
    expect(validateStagedDaemon(staging)).toEqual({ ok: false, size: 0, status: "missing" });

    const dirStaging = path.join(dir, "as-directory");
    fs.mkdirSync(dirStaging, { recursive: true });
    expect(validateStagedDaemon(dirStaging).status).toBe("not-a-file");

    writeFakeExe(staging, 1024, "half");
    expect(validateStagedDaemon(staging)).toEqual({ ok: false, size: 1024, status: "too-small" });

    writeFakeExe(staging, MIN_DAEMON_BYTES, "full");
    expect(validateStagedDaemon(staging)).toEqual({ ok: true, size: MIN_DAEMON_BYTES, status: "ok" });
  });
});

describe("swapDaemonBinaryAtomic", () => {
  it("renames the live exe to .old, promotes the staging and starts the new build", async () => {
    const dir = freshDir("swap-ok");
    const current = path.join(dir, "lunac-daemon.exe");
    const staging = daemonStagingPath(current);
    writeFakeExe(current, 4096, "OLD-1");
    writeFakeExe(staging, 4096, "NEW-2");

    const calls: string[] = [];
    const result = await swapDaemonBinaryAtomic({
      currentExe: current,
      stagingExe: staging,
      minStagingBytes: 1024,
      stopDaemon: () => {
        calls.push("stop");
      },
      startDaemon: async (exe) => {
        calls.push(`start:${path.basename(exe)}`);
        return { port: 1234, token: "t", pid: 1 };
      },
    });

    expect(result).toEqual({ ok: true, rolledBack: false });
    expect(calls).toEqual(["stop", "start:lunac-daemon.exe"]);
    expect(fs.existsSync(staging)).toBe(false);
    expect(readMarker(current)).toBe("NEW-2");
    expect(readMarker(daemonOldPath(current))).toBe("OLD-1");
  });

  it("rolls back to .old and restarts the previous build when the handshake fails", async () => {
    const dir = freshDir("swap-rollback");
    const current = path.join(dir, "lunac-daemon.exe");
    const staging = daemonStagingPath(current);
    writeFakeExe(current, 4096, "OLD-1");
    writeFakeExe(staging, 4096, "NEW-2");

    const started: string[] = [];
    const logs: string[] = [];
    const result = await swapDaemonBinaryAtomic({
      currentExe: current,
      stagingExe: staging,
      minStagingBytes: 1024,
      handshakeTimeoutMs: 50,
      rollbackTimeoutMs: 50,
      stopDaemon: () => undefined,
      startDaemon: async (exe) => {
        const marker = readMarker(exe);
        started.push(marker);
        if (marker === "NEW-2") {
          throw new Error("daemon handshake timed out");
        }
        return { port: 1, token: "t", pid: 1 };
      },
      log: (message) => logs.push(message),
    });

    expect(result.ok).toBe(false);
    expect(result.rolledBack).toBe(true);
    expect(result.reason).toBe("start-failed");
    // The bad build was tried first, then the previous one was restarted.
    expect(started).toEqual(["NEW-2", "OLD-1"]);
    expect(readMarker(current)).toBe("OLD-1");
    expect(fs.existsSync(daemonOldPath(current))).toBe(false);
    expect(fs.existsSync(staging)).toBe(false);
    expect(logs.some((line) => line.includes("rolling back"))).toBe(true);
  });

  it("rolls back when the new daemon never answers (timeout guard)", async () => {
    const dir = freshDir("swap-timeout");
    const current = path.join(dir, "lunac-daemon.exe");
    const staging = daemonStagingPath(current);
    writeFakeExe(current, 4096, "OLD-1");
    writeFakeExe(staging, 4096, "NEW-2");

    const result = await swapDaemonBinaryAtomic({
      currentExe: current,
      stagingExe: staging,
      minStagingBytes: 1024,
      handshakeTimeoutMs: 20,
      rollbackTimeoutMs: 20,
      stopDaemon: () => undefined,
      // The new build hangs forever; the previous one answers immediately.
      startDaemon: (exe) =>
        readMarker(exe) === "NEW-2"
          ? new Promise(() => undefined)
          : Promise.resolve({ port: 1, token: "t", pid: 1 }),
    });

    expect(result.ok).toBe(false);
    expect(result.rolledBack).toBe(true);
    expect(result.reason).toBe("handshake-timeout");
    expect(readMarker(current)).toBe("OLD-1");
  });

  it("refuses a staged file that is too small and leaves the live exe alone", async () => {
    const dir = freshDir("swap-small");
    const current = path.join(dir, "lunac-daemon.exe");
    const staging = daemonStagingPath(current);
    writeFakeExe(current, 4096, "OLD-1");
    writeFakeExe(staging, 512, "PARTIAL");

    let stopped = false;
    const result = await swapDaemonBinaryAtomic({
      currentExe: current,
      stagingExe: staging,
      minStagingBytes: 1024,
      stopDaemon: () => {
        stopped = true;
      },
      startDaemon: async () => ({ port: 1, token: "t", pid: 1 }),
    });

    expect(result).toEqual({
      ok: false,
      rolledBack: false,
      reason: "staging-too-small",
      detail: staging,
    });
    // A rejected staging must not even stop the running daemon.
    expect(stopped).toBe(false);
    expect(readMarker(current)).toBe("OLD-1");
    expect(fs.existsSync(staging)).toBe(true);
  });

  it("reads the optional staging metadata without requiring it", () => {
    const dir = freshDir("stage-info");
    const staging = path.join(dir, "lunac-daemon.exe.staging");
    writeFakeExe(staging, 2048, "BIN");
    expect(daemonStagingInfoPath(staging)).toBe(`${staging}.json`);
    // No metadata yet: the swap still works, it just has no version to show.
    expect(readDaemonStagingInfo(staging)).toBeNull();

    fs.writeFileSync(daemonStagingInfoPath(staging), JSON.stringify({ version: "v9", sha256: "abc" }));
    expect(validateStagedDaemon(staging, 1024).ok).toBe(true);
    expect(readDaemonStagingInfo(staging)?.version).toBe("v9");
    fs.writeFileSync(daemonStagingInfoPath(staging), "not json");
    expect(readDaemonStagingInfo(staging)).toBeNull();
  });
});

/* -------------------------------------------------------------------------- */

describe("agentIsBusy / probeDaemonBusy (§禁用 6.64 空闲分流)", () => {
  it("treats any streaming session or running slot as busy", () => {
    expect(agentIsBusy({})).toBe(false);
    expect(agentIsBusy({ activeSessions: 0, runningSlots: [] })).toBe(false);
    expect(agentIsBusy({ activeSessions: 1 })).toBe(true);
    expect(agentIsBusy({ runningSlots: ["main"] })).toBe(true);
  });

  it("asks the daemon and reports busy whenever it cannot be sure", async () => {
    const idle: FetchLike = async (url) => {
      if (url.endsWith("/api/agent/runtime/metrics")) {
        return { ok: true, status: 200, text: async () => '{"ok":true}' };
      }
      return { ok: true, status: 200, text: async () => '{"ok":true,"running":false}' };
    };
    expect(await probeDaemonBusy({ baseUrl: "http://127.0.0.1:1", token: "t", fetchImpl: idle })).toBe(
      false,
    );

    const running: FetchLike = async (url) => {
      if (url.endsWith("/api/agent/runtime/metrics")) {
        return { ok: true, status: 200, text: async () => '{"ok":true}' };
      }
      return { ok: true, status: 200, text: async () => '{"ok":true,"running":true}' };
    };
    expect(
      await probeDaemonBusy({ baseUrl: "http://127.0.0.1:1", token: "t", fetchImpl: running }),
    ).toBe(true);

    const unreachable: FetchLike = async () => {
      throw new Error("connect ECONNREFUSED");
    };
    expect(
      await probeDaemonBusy({ baseUrl: "http://127.0.0.1:1", token: "t", fetchImpl: unreachable }),
    ).toBe(true);
  });
});

/* -------------------------------------------------------------------------- */

interface CoordinatorHarness {
  coordinator: HotUpdateCoordinator;
  statuses: HotUpdateStatus[];
  reloads: string[];
  watchers: Map<string, Array<(curr: unknown, prev: unknown) => void>>;
  trigger(target: string): void;
  setBusy(value: boolean): void;
  swaps: () => number;
  setSwapResult(result: SwapDaemonResult): void;
}

function makeCoordinator(options: {
  root: string;
  busy?: boolean;
  daemonExe?: string;
  swapResult?: SwapDaemonResult;
}): CoordinatorHarness {
  const statuses: HotUpdateStatus[] = [];
  const reloads: string[] = [];
  const watchers = new Map<string, Array<(curr: unknown, prev: unknown) => void>>();
  let busy = options.busy ?? false;
  let swaps = 0;
  let swapResult: SwapDaemonResult = options.swapResult ?? { ok: true, rolledBack: false };
  const daemonExe = options.daemonExe ?? path.join(options.root, "lunac-daemon.exe");

  const coordinator = new HotUpdateCoordinator({
    lunacRoot: options.root,
    bundleRendererEntry: path.join(options.root, "app.asar", "renderer", "index.html"),
    currentDaemonExe: daemonExe,
    isAgentBusy: () => busy,
    swapDaemon: async () => {
      swaps += 1;
      return swapResult;
    },
    reloadRenderers: (entry) => reloads.push(entry),
    broadcast: (status) => statuses.push(status),
    idleRetryMs: 0,
    watchFile: (target, _opts, listener) => {
      const list = watchers.get(target) ?? [];
      list.push(listener);
      watchers.set(target, list);
    },
    unwatchFile: (target, listener) => {
      const list = watchers.get(target) ?? [];
      watchers.set(
        target,
        list.filter((item) => item !== listener),
      );
    },
  });

  return {
    coordinator,
    statuses,
    reloads,
    watchers,
    trigger(target: string) {
      for (const listener of watchers.get(target) ?? []) {
        listener({}, {});
      }
    },
    setBusy(value: boolean) {
      busy = value;
    },
    swaps: () => swaps,
    setSwapResult(result: SwapDaemonResult) {
      swapResult = result;
    },
  };
}

describe("HotUpdateCoordinator", () => {
  it("keeps the bundled renderer when nothing was pushed, and marks a pushed build pending", () => {
    const root = freshDir("coord-renderer");
    const harness = makeCoordinator({ root });
    harness.coordinator.start();

    const bundle = path.join(root, "app.asar", "renderer", "index.html");
    expect(harness.coordinator.activeEntry).toBe(bundle);

    const pushed = seedHotRenderer(root, "v20260101-120000");
    harness.trigger(hotRendererManifestPath(root));

    const status = harness.coordinator.status;
    expect(status.renderer.activeSource).toBe("bundle");
    expect(status.renderer.pendingVersion).toBe("v20260101-120000");
    expect(status.renderer.reloadRequired).toBe(true);
    expect(harness.reloads).toEqual([]);

    harness.coordinator.stop();
    expect(pushed).toBe(path.join(hotRendererDir(root), "v20260101-120000", "index.html"));
  });

  it("applies the pushed renderer once idle and refuses while a turn is running", async () => {
    const root = freshDir("coord-apply");
    const harness = makeCoordinator({ root, busy: true });
    harness.coordinator.start();
    const pushed = seedHotRenderer(root, "v20260101-130000");
    harness.trigger(hotRendererManifestPath(root));

    // Busy: the reload must not happen and the pending build stays pending.
    expect(await harness.coordinator.applyRendererNow()).toBe(false);
    expect(harness.reloads).toEqual([]);
    expect(harness.coordinator.status.renderer.pendingVersion).toBe("v20260101-130000");

    harness.setBusy(false);
    expect(await harness.coordinator.applyRendererNow()).toBe(true);
    expect(harness.reloads).toEqual([pushed]);
    expect(harness.coordinator.activeEntry).toBe(pushed);
    expect(harness.coordinator.status.renderer.activeVersion).toBe("v20260101-130000");
    expect(harness.coordinator.status.renderer.reloadRequired).toBe(false);

    // Applying again is a no-op (nothing pending).
    expect(await harness.coordinator.applyRendererNow()).toBe(false);
    harness.coordinator.stop();
  });

  it("never touches the daemon while a turn runs, and says so honestly", async () => {
    const root = freshDir("coord-daemon-busy");
    const exe = path.join(root, "resources", "lunac-daemon.exe");
    writeFakeExe(exe, 4096, "OLD-1");
    const staging = daemonStagingPath(exe);
    // The coordinator validates against the real 1 MB floor, so the staged
    // build has to be a plausible binary.
    writeFakeExe(staging, MIN_DAEMON_BYTES, "NEW-2");
    fs.writeFileSync(daemonStagingInfoPath(staging), JSON.stringify({ version: "v20260101-140000" }));

    const harness = makeCoordinator({ root, busy: true, daemonExe: exe });
    // Drive the state machine directly instead of `start()`: the watcher path
    // fires the apply on its own and would race the assertions below.
    harness.coordinator.refreshDaemonState();

    const status = await harness.coordinator.requestDaemonApply();
    // The swap never ran, the binary is untouched and the notice is honest.
    expect(harness.swaps()).toBe(0);
    expect(readMarker(exe)).toBe("OLD-1");
    expect(readMarker(staging)).toBe("NEW-2");
    expect(status.daemon.pendingApply).toBe(true);
    expect(status.daemon.notice).toBe("daemon-pending-idle");
    expect(status.daemon.pendingVersion).toBe("v20260101-140000");
    expect(status.daemon.lastOutcome).toBeNull();

    // Once the turn ends the same request swaps the binary.
    harness.setBusy(false);
    const after = await harness.coordinator.requestDaemonApply();
    expect(harness.swaps()).toBe(1);
    expect(after.daemon.pendingApply).toBe(false);
    expect(after.daemon.notice).toBeNull();
    expect(after.daemon.lastOutcome).toBe("applied");
    harness.coordinator.stop();
  });

  it("reports a rolled-back daemon swap instead of pretending it worked", async () => {
    const root = freshDir("coord-daemon-rollback");
    const exe = path.join(root, "resources", "lunac-daemon.exe");
    writeFakeExe(exe, 4096, "OLD-1");
    writeFakeExe(daemonStagingPath(exe), MIN_DAEMON_BYTES, "NEW-2");

    const harness = makeCoordinator({
      root,
      daemonExe: exe,
      swapResult: { ok: false, rolledBack: true, reason: "start-failed" },
    });
    harness.coordinator.refreshDaemonState();
    const status = await harness.coordinator.requestDaemonApply();

    expect(harness.swaps()).toBe(1);
    expect(status.daemon.lastOutcome).toBe("rolled-back");
    expect(status.daemon.pendingApply).toBe(false);
    // The failed staging is gone, so it is not retried in a loop.
    expect(harness.coordinator.status.daemon.stagingReady).toBe(false);
    harness.coordinator.stop();
  });

  it("ignores a staging file that is too small and broadcasts the pending state", async () => {
    const root = freshDir("coord-daemon-small");
    const exe = path.join(root, "resources", "lunac-daemon.exe");
    writeFakeExe(exe, 4096, "OLD-1");
    writeFakeExe(daemonStagingPath(exe), 100, "PARTIAL");

    const harness = makeCoordinator({ root, daemonExe: exe });
    harness.coordinator.refreshDaemonState();
    const status = await harness.coordinator.requestDaemonApply();

    expect(harness.swaps()).toBe(0);
    expect(status.daemon.stagingReady).toBe(false);
    expect(status.daemon.pendingApply).toBe(false);
    // A half-written staging is never advertised as ready and never applied.
    expect(status.daemon.notice).toBeNull();
    expect(status.daemon.lastOutcome).toBeNull();
    harness.coordinator.stop();
  });
});

/* -------------------------------------------------------------------------- */

describe("回滚闭环：替换失败自动恢复 .old 且原服务保持可用", () => {
  it("新进程健康检查超时：自动恢复 .old，原服务重新拉起并照常应答", async () => {
    const dir = freshDir("loop-timeout");
    const current = path.join(dir, "lunac-daemon.exe");
    const staging = daemonStagingPath(current);
    writeFakeExe(current, 4096, "OLD-1");
    writeFakeExe(staging, MIN_DAEMON_BYTES, "NEW-2");

    // 极简「守护进程」替身：谁在跑、跑的是哪一版、健康检查能不能应答。
    const service: { running: string | null; starts: string[] } = {
      running: "OLD-1",
      starts: [],
    };
    const health = (): string => (service.running ? `ok:${service.running}` : "down");

    const result = await swapDaemonBinaryAtomic({
      currentExe: current,
      stagingExe: staging,
      stopDaemon: () => {
        service.running = null;
      },
      startDaemon: (exe) => {
        const marker = readMarker(exe);
        service.starts.push(marker);
        if (marker === "NEW-2") {
          // 新版本起来了，但健康检查永远不应答。
          return new Promise(() => undefined);
        }
        service.running = marker;
        return Promise.resolve({ port: 4100, token: "old-token", pid: 1 });
      },
      handshakeTimeoutMs: 20,
      rollbackTimeoutMs: 20,
    });

    // 新版本没通过健康检查，失败原因如实回报。
    expect(result.ok).toBe(false);
    expect(result.reason).toBe("handshake-timeout");
    // `.old` 被自动放回原位，不留备份态；坏 staging 也不留下反复重试。
    expect(result.rolledBack).toBe(true);
    expect(readMarker(current)).toBe("OLD-1");
    expect(fs.existsSync(daemonOldPath(current))).toBe(false);
    expect(fs.existsSync(staging)).toBe(false);
    // 原服务被重新拉起，健康检查继续通过。
    expect(service.starts).toEqual(["NEW-2", "OLD-1"]);
    expect(health()).toBe("ok:OLD-1");
  });

  it("新进程启动失败：回滚之后同一条路径还能把下一版好的 staging 部署成功", async () => {
    const dir = freshDir("loop-start-failed");
    const current = path.join(dir, "lunac-daemon.exe");
    const staging = daemonStagingPath(current);
    writeFakeExe(current, 4096, "OLD-1");

    const service: { running: string | null; starts: string[] } = {
      running: "OLD-1",
      starts: [],
    };
    const stopDaemon = () => {
      service.running = null;
    };
    const startDaemon = (exe: string) => {
      const marker = readMarker(exe);
      service.starts.push(marker);
      if (marker === "BAD-1") {
        return Promise.reject(new Error("daemon exited with code 3"));
      }
      service.running = marker;
      return Promise.resolve({ port: 4100, token: "t", pid: 1 });
    };

    // 第 1 次替换：新版本一启动就崩 → 自动回滚到 .old，原服务回来。
    writeFakeExe(staging, MIN_DAEMON_BYTES, "BAD-1");
    const failed = await swapDaemonBinaryAtomic({
      currentExe: current,
      stagingExe: staging,
      stopDaemon,
      startDaemon,
      handshakeTimeoutMs: 20,
      rollbackTimeoutMs: 20,
    });
    expect(failed.ok).toBe(false);
    expect(failed.rolledBack).toBe(true);
    expect(failed.reason).toBe("start-failed");
    expect(readMarker(current)).toBe("OLD-1");
    expect(fs.existsSync(daemonOldPath(current))).toBe(false);
    expect(service.running).toBe("OLD-1");

    // 第 2 次替换：换成好的 staging，同一条路径直接成功。
    writeFakeExe(staging, MIN_DAEMON_BYTES, "NEW-3");
    const applied = await swapDaemonBinaryAtomic({
      currentExe: current,
      stagingExe: staging,
      stopDaemon,
      startDaemon,
      handshakeTimeoutMs: 20,
      rollbackTimeoutMs: 20,
    });
    expect(applied).toEqual({ ok: true, rolledBack: false });
    expect(readMarker(current)).toBe("NEW-3");
    expect(readMarker(daemonOldPath(current))).toBe("OLD-1");
    expect(service.running).toBe("NEW-3");
    expect(service.starts).toEqual(["BAD-1", "OLD-1", "NEW-3"]);
  });
});

/* -------------------------------------------------------------------------- */
/* 主壳（app.asar）staging 与重启换壳脚本                                       */
/* -------------------------------------------------------------------------- */

describe("hasPendingAppAsarStaging", () => {
  it("appAsarStagingPath 落在 <root>\\resources 下", () => {
    expect(appAsarStagingPath("D:\\Lunac")).toBe(path.join("D:\\Lunac", "resources", "app.asar.staging"));
  });

  it("缺失、过小（< 1 MB）都返回 false，真实文件 > 1 MB 才返回 true", () => {
    const root = freshDir("asar-staging");
    const staging = appAsarStagingPath(root);
    // 目录都不存在：不能抛异常。
    expect(hasPendingAppAsarStaging(root)).toBe(false);

    fs.mkdirSync(path.dirname(staging), { recursive: true });
    fs.writeFileSync(staging, Buffer.alloc(4096));
    expect(hasPendingAppAsarStaging(root)).toBe(false);

    // 恰好 1 MB 也不算（必须是严格大于）。
    fs.writeFileSync(staging, Buffer.alloc(1024 * 1024));
    expect(hasPendingAppAsarStaging(root)).toBe(false);

    fs.writeFileSync(staging, Buffer.alloc(1024 * 1024 + 1));
    expect(hasPendingAppAsarStaging(root)).toBe(true);
  });

  it("同名目录不会被当成待替换的主壳", () => {
    const root = freshDir("asar-staging-dir");
    fs.mkdirSync(appAsarStagingPath(root), { recursive: true });
    expect(hasPendingAppAsarStaging(root)).toBe(false);
  });
});

describe("buildAppAsarSwapScript", () => {
  const lunacRoot = "C:\\Users\\张三\\AppData\\Local\\Programs\\Lunac O'Brien";
  const exePath = `${lunacRoot}\\Lunac.exe`;
  const script = buildAppAsarSwapScript({ lunacRoot, exePath, pid: 4321 });

  it("输出 100% 纯 ASCII（无 BOM .ps1 不会被 PowerShell 5.1 按 GBK 解坏）", () => {
    expect(script).toMatch(/^[\x00-\x7F]*$/);
    expect(script).not.toMatch(/[\u4e00-\u9fff]/);
    const noRelaunch = buildAppAsarSwapScript({ lunacRoot, exePath, pid: 4321, relaunch: false });
    expect(noRelaunch).toMatch(/^[\x00-\x7F]*$/);
    // 中文用户名 / 单引号路径经 base64 传入，脚本里不出现原字符，运行时再解码。
    expect(script).not.toContain("张三");
    expect(script).not.toContain("O'Brien");
    const decoded: string[] = [];
    for (const part of script.split("FromBase64String('").slice(1)) {
      const end = part.indexOf("'");
      if (end > 0) {
        decoded.push(Buffer.from(part.slice(0, end), "base64").toString("utf8"));
      }
    }
    expect(decoded).toContain(lunacRoot);
    expect(decoded).toContain(exePath);
  });

  it("等本进程与 root 下所有 Lunac / lunac-daemon 退出（最多 15 秒）再等 400ms", () => {
    expect(script).toContain("$targetPid = 4321");
    expect(script).toContain('Get-Process -Id $targetPid -ErrorAction SilentlyContinue');
    expect(script).toContain('$name -ieq "Lunac"');
    expect(script).toContain('$name -ieq "lunac-daemon"');
    expect(script).toContain("StartsWith($rootLower)");
    // 60 次 x 250ms = 15 秒，循环结束后再等 400ms 释放文件句柄与单实例锁。
    expect(script).toContain("for ($i = 0; $i -lt 60; $i++) {");
    expect(script).toContain("Start-Sleep -Milliseconds 250");
    expect(script).toContain("Start-Sleep -Milliseconds 400");
  });

  it("对 app.asar.staging 与 lunac-daemon.exe.staging 带重试原子替换（10 次 / 300ms）", () => {
    expect(script).toContain('"app.asar.staging"');
    expect(script).toContain('"lunac-daemon.exe.staging"');
    expect(script).toContain('$asarBackup = Join-Path $resources "app.asar.old"');
    expect(script).toContain('$daemonBackup = Join-Path $resources "lunac-daemon.exe.old"');
    expect(script).toContain(
      "$asarDone = Invoke-AtomicReplace $asarStaging $asarTarget $asarBackup $asarMeta",
    );
    expect(script).toContain(
      "$daemonDone = Invoke-AtomicReplace $daemonStaging $daemonTarget $daemonBackup $daemonMeta",
    );
    expect(script).toContain("for ($attempt = 1; $attempt -le 10; $attempt++) {");
    expect(script).toContain("Start-Sleep -Milliseconds 300");
    // 只有存在且 > 1MB 才替换。
    expect(script).toContain("$length -le 1048576");
    // 先备份 .old，失败自动回滚，成功后删对应 .staging.json。
    expect(script).toContain(
      "Copy-Item -LiteralPath $targetPath -Destination $backupPath -Force -ErrorAction Stop",
    );
    expect(script).toContain(
      "Move-Item -LiteralPath $stagingPath -Destination $targetPath -Force -ErrorAction Stop",
    );
    expect(script).toContain(
      "Copy-Item -LiteralPath $backupPath -Destination $targetPath -Force -ErrorAction SilentlyContinue",
    );
    expect(script).toContain('"app.asar.staging.json"');
    expect(script).toContain('"lunac-daemon.exe.staging.json"');
    expect(script).toContain(
      "Remove-Item -LiteralPath $metaPath -Force -ErrorAction SilentlyContinue",
    );
  });

  it("执行日志写入 logs\\app\\last-swap.log（自动建目录）", () => {
    expect(script).toContain('$logDir = Join-Path (Join-Path $lunacRoot "logs") "app"');
    expect(script).toContain('$logFile = Join-Path $logDir "last-swap.log"');
    expect(script).toContain("New-Item -ItemType Directory -Path $logDir -Force | Out-Null");
    expect(script).toContain("Set-Content -LiteralPath $logFile");
    expect(script).toContain('Write-SwapLog "swap script started"');
  });

  it("relaunch 默认 true：finally 里 Start-Process 拉起新进程并自删脚本", () => {
    const finallyAt = script.indexOf("} finally {");
    expect(finallyAt).toBeGreaterThan(-1);
    expect(
      script.indexOf("Start-Process -FilePath $exePath -WorkingDirectory $lunacRoot"),
    ).toBeGreaterThan(finallyAt);
    expect(
      script.indexOf("Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue"),
    ).toBeGreaterThan(finallyAt);
  });

  it("relaunch: false 时不含 Start-Process（退出静默换壳）", () => {
    const noRelaunch = buildAppAsarSwapScript({
      lunacRoot,
      exePath,
      pid: 4321,
      relaunch: false,
    });
    expect(noRelaunch).not.toContain("Start-Process");
    expect(noRelaunch).toContain(
      "Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue",
    );
  });

  it("生成的脚本里没有 JS 风格的行首 // 注释（PowerShell 5.1 会报错）", () => {
    expect(script).not.toMatch(/^\s*\/\//m);
  });
});

describe("hasPendingDaemonStaging", () => {
  it("只有 resources\\lunac-daemon.exe.staging 是 > 1 MB 的真实文件才返回 true", () => {
    const root = freshDir("resources-daemon-staging");
    const staging = resourceDaemonStagingPath(root);
    expect(hasPendingDaemonStaging(root)).toBe(false);

    fs.mkdirSync(path.dirname(staging), { recursive: true });
    fs.writeFileSync(staging, Buffer.alloc(4096));
    expect(hasPendingDaemonStaging(root)).toBe(false);

    fs.writeFileSync(staging, Buffer.alloc(MIN_DAEMON_BYTES + 1));
    expect(hasPendingDaemonStaging(root)).toBe(true);
  });
});