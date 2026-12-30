/**
 * Unified update checks: release updater, self source update and hot-update restart.
 */
import { app, BrowserWindow, shell } from "electron";
import fs from "node:fs";
import { probeDaemonBusy, type HotUpdateStatus } from "../hotUpdate";
import { HotUpdateRestartController } from "../hotUpdateRestart";
import {
  detectSourceRepo,
  inspectSourceUpdate,
  LOG_TAIL_LIMIT,
  relaunchAfterSelfUpdate,
  runSelfHotUpdate,
  SELF_UPDATE_RELAUNCH_NOTICE,
  type SelfUpdateRunReceipt,
  type SelfUpdateSnapshot,
} from "../selfSourceUpdate";
import {
  checkGithubRelease,
  downloadReleaseAsset,
  isCachedInstallerPath,
  markPendingPostInstallAlign,
  readUpdateState,
  type DownloadProgress,
  type ReleaseUpdateStatus,
} from "../releaseUpdater";
import { isSmoke } from "./bootEnv";
import { resolveRoot } from "./rootPath";
import { stopAudioEngineGracefully } from "./audioEngineBridge";
import { interruptActiveSessions, pauseMusicPlaybackNow, restoreSystemProxyNow } from "./sessionControl";
import { bootState } from "./state";


/** Hot-Update V2：统一重启 IPC + 退出静默换壳（编排逻辑在子模块）。 */
export const hotUpdateRestart = new HotUpdateRestartController({
  isSmoke,
  exePath: process.execPath,
  pid: process.pid,
  resolveRoot,
  getStatus: () => bootState.hotUpdate?.status ?? null,
  checkNow: () => {
    bootState.hotUpdate?.checkNow();
  },
  // G1：热更新 / 重启换壳用 `{ handover: true }` 平滑交接（默认输出留在 CABLE）。
  stopDaemon: async (options) => {
    const handover = Boolean(options?.handover);
    if (handover) {
      bootState.hotUpdateRestarting = true;
    }
    // D3: 换壳重启时音频引擎同样走 handover（不还原物理扬声器，零闪烁）。
    await stopAudioEngineGracefully(handover);
    await bootState.daemon?.stop(options);
  },
  interruptSessions: () => interruptActiveSessions(600),
  restoreSystemProxyAndPauseMusic: () => {
    pauseMusicPlaybackNow();
    restoreSystemProxyNow();
  },
  markQuitting: () => {
    bootState.quitting = true;
  },
});

/** 把热更新状态广播给所有存活的渲染进程。 */
export function broadcastHotUpdateStatus(status: HotUpdateStatus): void {
  for (const win of BrowserWindow.getAllWindows()) {
    if (win.isDestroyed()) {
      continue;
    }
    try {
      win.webContents.send("lunac:hot-update-status", status);
    } catch {
      // 刚销毁的窗口不应打断协调器。
    }
  }
}

/** 自举自更新快照广播（阶段 / 日志尾巴 / 结果）。 */
function broadcastSelfUpdateStatus(snapshot: SelfUpdateSnapshot): void {
  for (const win of BrowserWindow.getAllWindows()) {
    if (win.isDestroyed()) {
      continue;
    }
    try {
      win.webContents.send("lunac:self-update-status", snapshot);
    } catch {
      // 刚销毁的窗口不应打断自更新流程。
    }
  }
}

/** 探测 + 快照：`workspaceHint` 用于首次自动发现本地源码仓库。 */
export async function selfUpdateSnapshot(
  workspaceHint?: string | null,
  fetchUpstream = false,
): Promise<SelfUpdateSnapshot> {
  const root = resolveRoot();
  const sourceDir = detectSourceRepo(root, [workspaceHint]);
  return inspectSourceUpdate(root, sourceDir, {
    currentVersion: app.getVersion(),
    runStatus: bootState.selfUpdateRun,
    fetchUpstream,
  });
}

/**
 * 热更新与本地源码的三态对齐状态机：
 *   `synced`           本地构建 commit = 本地源码 HEAD = 远端最新；
 *   `local_ahead`      本地热更新构建已与本地源码 HEAD 对齐，且本地源码领先 / 领先于远端
 *                      Release（开发者自改领先，不得误报「有新版本更新」）；
 *   `remote_available` 远端有更新版本（远端 Release 或上游源码）且尚未应用。
 */
export type UpdateAlignmentState = "synced" | "local_ahead" | "remote_available";

/** 统一低频更新快照：GitHub Releases + （开发者机器）本地源码热更新并行结果。 */
export interface UnifiedUpdateSnapshot {
  release: ReleaseUpdateStatus;
  devSource: SelfUpdateSnapshot | null;
  alignmentState: UpdateAlignmentState;
}

/** 三态对齐状态机：根据发行版状态与本地源码快照推导唯一对齐态。 */
export function resolveUpdateAlignment(
  release: Pick<ReleaseUpdateStatus, "hasUpdate">,
  devSource: SelfUpdateSnapshot | null,
): UpdateAlignmentState {
  if (devSource?.found) {
    // 远端源码领先本地（behind / diverged / upstreamAhead > 0）→ 远端有新版可拉取。
    const upstreamBehind =
      devSource.upstreamState === "behind" ||
      devSource.upstreamState === "diverged" ||
      devSource.upstreamAhead > 0;
    if (upstreamBehind) {
      return "remote_available";
    }
    // 本地热更新构建 commit 与本地源码 HEAD 已对齐。
    const builtCommit = devSource.lastDeployedCommit;
    const headCommit = devSource.sourceCommit;
    const localBuildAligned = Boolean(
      builtCommit && headCommit && builtCommit === headCommit,
    );
    if (
      localBuildAligned &&
      (devSource.upstreamState === "ahead" || release.hasUpdate)
    ) {
      // 用户自改热更领先远端 Release：不得误报有新版本更新提示。
      return "local_ahead";
    }
  }
  if (release.hasUpdate) {
    return "remote_available";
  }
  return "synced";
}

/** 启动后延迟低频检测的延时（毫秒）：不占冷启动路径。 */
export const UPDATE_BOOT_CHECK_DELAY_MS = 30_000;

/** 下载进度广播（渲染层据此画进度条）。 */
function broadcastUpdateProgress(progress: DownloadProgress): void {
  for (const win of BrowserWindow.getAllWindows()) {
    if (win.isDestroyed()) {
      continue;
    }
    try {
      win.webContents.send("lunac:update-progress", progress);
    } catch {
      // 刚销毁的窗口不应打断下载。
    }
  }
}

/**
 * 统一低频检测：先走 6 小时节流查 GitHub Releases；若本机存在合法开发源码仓，
 * **同一轮**同时跑一次 `inspectSourceUpdate()`（开发者机器两条线并行可见）。
 */
export async function checkUnifiedUpdates(options: {
  force?: boolean;
  workspaceHint?: string | null;
} = {}): Promise<UnifiedUpdateSnapshot> {
  const root = resolveRoot();
  const release = await checkGithubRelease(root, app.getVersion(), {
    force: options.force === true,
  });
  const sourceDir = detectSourceRepo(root, [options.workspaceHint ?? null]);
  const devSource = sourceDir
    ? await inspectSourceUpdate(root, sourceDir, {
        currentVersion: app.getVersion(),
        runStatus: bootState.selfUpdateRun,
      })
    : null;
  return {
    release,
    devSource,
    alignmentState: resolveUpdateAlignment(release, devSource),
  };
}

/** 下载最新 GitHub 安装包（进度经 `lunac:update-progress` 广播）。 */
export async function downloadUnifiedUpdate(): Promise<{ ok: boolean; path?: string; error?: string }> {
  if (bootState.updateDownloadInFlight) {
    return { ok: false, error: "download-in-flight" };
  }
  bootState.updateDownloadInFlight = true;
  try {
    const root = resolveRoot();
    const state = readUpdateState(root);
    const status: ReleaseUpdateStatus = {
      ...state,
      ok: true,
      hasUpdate: false,
      currentVersion: app.getVersion(),
      skippedByThrottle: false,
      error: null,
    };
    return await downloadReleaseAsset(root, status, {
      onProgress: (progress) => broadcastUpdateProgress(progress),
    });
  } finally {
    bootState.updateDownloadInFlight = false;
  }
}

/** 启动已下载的安装包；只允许执行 `cache/updates/` 下的文件。 */
export async function openUnifiedInstaller(): Promise<{ ok: boolean; error?: string }> {
  const root = resolveRoot();
  const cached = readUpdateState(root).cachedInstallerPath;
  if (!cached) {
    return { ok: false, error: "no-installer" };
  }
  if (!isCachedInstallerPath(root, cached) || !fs.existsSync(cached)) {
    return { ok: false, error: "installer-missing" };
  }
  try {
    // 安装包一旦拉起就以新版本运行：记下待对齐版本，重启后自动本地对齐一次。
    markPendingPostInstallAlign(root, readUpdateState(root).latestVersion);
    const failure = await shell.openPath(cached);
    return failure ? { ok: false, error: failure } : { ok: true };
  } catch (error) {
    return { ok: false, error: error instanceof Error ? error.message : String(error) };
  }
}

/** 记录本次自更新阶段，并立即广播给渲染层（原地展示阶段与日志尾巴）。 */
function trackSelfUpdateStatus(snapshot: SelfUpdateSnapshot): void {
  bootState.selfUpdateRun = {
    running: snapshot.running,
    phase: snapshot.phase,
    logTail: snapshot.logTail,
    lastError: snapshot.lastError,
  };
  broadcastSelfUpdateStatus(snapshot);
}

/** 一键编译并热更新：只由用户点击触发（§禁用 6.64：绝不自动换壳 / 杀进程）。 */
export async function runSelfUpdate(): Promise<{
  ok: boolean;
  needsRestartForMain: boolean;
  tiers: SelfUpdateSnapshot["tiers"];
  snapshot: SelfUpdateSnapshot;
  lastError: string | null;
} | null> {
  if (bootState.selfUpdateRun.running) {
    const snapshot = await selfUpdateSnapshot();
    return {
      ok: false,
      needsRestartForMain: false,
      tiers: snapshot.tiers,
      snapshot,
      lastError: null,
    };
  }
  const root = resolveRoot();
  const sourceDir = detectSourceRepo(root, []);
  const receipt = await runSelfHotUpdate(root, sourceDir, {
    currentVersion: app.getVersion(),
    onStatus: (snapshot) => trackSelfUpdateStatus(snapshot),
  });
  bootState.selfUpdateRun = {
    running: false,
    phase: receipt.snapshot.phase,
    logTail: receipt.snapshot.logTail,
    lastError: receipt.lastError,
  };
  if (receipt.ok) {
    // 产物已落地：立刻让协调器重读 `current.json` / staging，空闲时自动切。
    bootState.hotUpdate?.refreshRenderer();
    bootState.hotUpdate?.refreshDaemonState();
    if (receipt.tiers.renderer) {
      void bootState.hotUpdate?.applyRendererNow();
    }
    if (receipt.tiers.daemon) {
      // 重启前先把后端新版本换上（空闲才替换，绝不打断进行中的回合）。
      try {
        await bootState.hotUpdate?.requestDaemonApply();
      } catch (error) {
        console.error("daemon apply after self update failed:", error);
      }
    }
  }
  broadcastSelfUpdateStatus(receipt.snapshot);
  // 只有真正推过产物（`phase === "done"`）才重启：空转的一次「没有更新」不该让人陪着重启。
  if (receipt.ok && receipt.snapshot.phase === "done") {
    await restartAfterSelfUpdate(receipt);
  }
  return receipt;
}

/**
 * 热更新成功后的自动重启：先在日志尾巴与渲染层亮出「正在自动重启」提示，等 600ms
 * 让它画出来，再 `app.relaunch()` + `app.exit(0)`。`--smoke` 冒烟模式只保留提示。
 *
 * `app.exit()` 不触发 `will-quit`，所以旧的 daemon 进程必须在这里自己停掉，
 * 否则会留下一个孤儿后端。
 */
async function restartAfterSelfUpdate(receipt: SelfUpdateRunReceipt): Promise<boolean> {
  trackSelfUpdateStatus({
    ...receipt.snapshot,
    running: false,
    logTail: [...receipt.snapshot.logTail, SELF_UPDATE_RELAUNCH_NOTICE].slice(-LOG_TAIL_LIMIT),
  });
  return relaunchAfterSelfUpdate(receipt, {
    relaunch: () => hotUpdateRestart.relaunchApp(),
    exit: (code) => app.exit(code),
    dryRun: isSmoke,
    onBeforeExit: () => {
      bootState.quitting = true;
      bootState.hotUpdateRestarting = true;
      // 自更新后换壳重启：平滑交接，不把默认输出切回扬声器。
      bootState.daemon?.stop({ handover: true });
      void stopAudioEngineGracefully(true);
    },
  });
}

/**
 * §禁用 6.64: 当前是否有活跃的 agent 回合。主进程问活着的 daemon
 * （`/api/agent/runtime/metrics` + 各 slot 的 `status.running`）；daemon 不在时
 * 没有会话在运行；探测失败一律当忙碌（宁可不切也不打断对话）。
 */
export async function agentBusy(): Promise<boolean> {
  const handshake = bootState.daemon?.handshake ?? null;
  if (!handshake) {
    return false;
  }
  return probeDaemonBusy({
    baseUrl: `http://127.0.0.1:${handshake.port}`,
    token: handshake.token,
  });
}
