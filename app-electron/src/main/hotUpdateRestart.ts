import { app, BrowserWindow, type IpcMain } from "electron";

import {
  delay as defaultDelay,
  hasPendingAppAsarStaging,
  hasPendingAudioStaging,
  hasPendingDaemonStaging,
  spawnDetachedAppAsarSwapper,
  type HotUpdateStatus,
} from "./hotUpdate";

/**
 * Hot-Update V2：统一热更新「立即重启」+ 退出静默换壳的编排层。
 *
 * 独立子模块，避免主进程 `index.ts` 继续膨胀：所有宿主状态（root / daemon
 * 停服 / 会话收尾 / `quitting` 标志）都由主进程以回调注入，这里只管进度广播、
 * 脱离式换壳脚本的启动与退出时序。
 */

/** Hot-Update V2: progress of the unified apply-and-restart flow. */
export type UpdatingProgressStage =
  | "checking"
  | "renderer"
  | "daemon"
  | "asar"
  | "relaunch"
  | "error";

export interface UpdatingProgressPayload {
  active: boolean;
  stage: UpdatingProgressStage;
  percent: number;
  title: string;
  detail: string;
  error?: string;
}

export interface ApplyHotUpdateRestartResult {
  ok: boolean;
  error?: string;
}

export interface HotUpdateRestartOptions {
  isSmoke: boolean;
  /** Executable restarted by the detached swap script (`process.execPath`). */
  exePath: string;
  /** Electron main pid (`process.pid`). */
  pid: number;
  resolveRoot: () => string;
  getStatus: () => HotUpdateStatus | null;
  /** Re-validate manifest + staged daemon (`hotUpdate.checkNow()`). */
  checkNow: () => void;
  /**
   * Stop the daemon. Hot update / relaunch passes `{ handover: true }` so the
   * daemon stops its bridge WITHOUT restoring the Windows default output
   * (the next daemon re-takes the CABLE bridge within milliseconds).
   */
  stopDaemon: (options?: { handover?: boolean }) => void | Promise<void>;
  /** Wait-for-idle interrupt of active sessions right before stopping daemon. */
  interruptSessions: () => Promise<unknown>;
  /**
   * Pause music and restore the system proxy snapshot. Never restores the
   * global-audio default output: on hot update it stays on `CABLE In 16ch`.
   */
  restoreSystemProxyAndPauseMusic: () => void;
  markQuitting: () => void;
  /** Injectable wait (tests); defaults to the shared timer-unref'd delay. */
  wait?: (ms: number) => Promise<void>;
  /** Injectable progress sink (tests); defaults to broadcasting to windows. */
  emitProgress?: (payload: UpdatingProgressPayload) => void;
}

/** 让更新界面画完最后一帧再退出（毫秒）。 */
export const APPLY_RELAUNCH_RENDER_DELAY_MS = 350;

/** 热更新重启进度广播（`lunac:updating-progress`）。 */
export function broadcastUpdatingProgress(payload: UpdatingProgressPayload): void {
  for (const win of BrowserWindow.getAllWindows()) {
    if (win.isDestroyed()) {
      continue;
    }
    try {
      win.webContents.send("lunac:updating-progress", payload);
    } catch {
      // 刚销毁的窗口不应打断重启流程。
    }
  }
}

export class HotUpdateRestartController {
  private swapSpawned = false;
  private readonly wait: (ms: number) => Promise<void>;
  private readonly emit: (payload: UpdatingProgressPayload) => void;

  constructor(private readonly options: HotUpdateRestartOptions) {
    this.wait = options.wait ?? defaultDelay;
    this.emit = options.emitProgress ?? broadcastUpdatingProgress;
  }

  /** True once a detached swap script has been spawned for this process. */
  get detachedSwapSpawned(): boolean {
    return this.swapSpawned;
  }

  /** Spawn the detached pure-ASCII swap script for the current root. */
  spawnSwap(relaunch: boolean): boolean {
    const spawned = spawnDetachedAppAsarSwapper({
      lunacRoot: this.options.resolveRoot(),
      exePath: this.options.exePath,
      pid: this.options.pid,
      relaunch,
    });
    if (spawned) {
      this.swapSpawned = true;
    }
    return spawned;
  }

  /**
   * Restart path shared by `restartAfterSelfUpdate`: prefer the detached swap
   * script (it waits for every Lunac / lunac-daemon to exit, replaces staged
   * files and starts the exe again). `app.relaunch()` collides with the
   * single-instance lock and can leave the app exited for good, so it is only
   * the last-resort fallback when the script cannot be written.
   */
  relaunchApp(): void {
    if (!this.spawnSwap(true)) {
      app.relaunch();
    }
  }

  /** Register `lunac:app-relaunch` and `lunac:apply-hot-update-and-restart`. */
  registerIpc(ipc: IpcMain): void {
    // Batch 11：设置 → 常规 → 更新 里热更新完成后的「立即重启」。重启前先让
    // daemon 干净收尾（§禁用 6.64 不静默重启：按钮由用户点）。
    ipc.handle("lunac:app-relaunch", async (): Promise<boolean> => {
      if (this.options.isSmoke) {
        return false;
      }
      this.options.markQuitting();
      this.options.restoreSystemProxyAndPauseMusic();
      // G1：平滑交接 —— 停桥但保持系统默认输出在 CABLE 上，新 daemon 毫秒级接管。
      await this.options.stopDaemon({ handover: true });
      // 统一走脱离父进程的换壳脚本：哪怕没有 `.staging`，它也等旧进程全退后再
      // `Start-Process` 重新拉起，绝不依赖会撞单实例锁的 `app.relaunch()`。
      if (this.spawnSwap(true)) {
        app.exit(0);
        return true;
      }
      app.relaunch();
      app.exit(0);
      return true;
    });
    ipc.handle(
      "lunac:apply-hot-update-and-restart",
      (): Promise<ApplyHotUpdateRestartResult> => this.applyHotUpdateAndRestart(),
    );
  }

  /**
   * Unified hot-update apply-and-restart: broadcast stage progress, verify the
   * staged artifacts, stop the old daemon cleanly, spawn the detached swap
   * script, then exit so it can replace files and start the exe again.
   */
  async applyHotUpdateAndRestart(): Promise<ApplyHotUpdateRestartResult> {
    if (this.options.isSmoke) {
      return { ok: false, error: "smoke mode" };
    }
    try {
      const root = this.options.resolveRoot();
      const status = this.options.getStatus();
      const hasRenderer =
        status !== null &&
        (status.renderer.reloadRequired || status.renderer.pendingVersion !== null);
      const hasDaemon =
        hasPendingDaemonStaging(root) || status?.daemon.stagingReady === true;
      // D4：音频引擎只在 `.staging` 真的存在时才算「待替换」，否则完全不碰
      // `resources\lunac-audio.exe`（不打断正在播放的音乐 / 不切声卡）。
      const hasAudio = hasPendingAudioStaging(root);
      const hasAsar = hasPendingAppAsarStaging(root);
      const pendingParts: string[] = [];
      if (hasRenderer) {
        pendingParts.push("renderer");
      }
      if (hasDaemon) {
        pendingParts.push("daemon");
      }
      if (hasAudio) {
        pendingParts.push("audio");
      }
      if (hasAsar) {
        pendingParts.push("app.asar");
      }
      this.emit({
        active: true,
        stage: "checking",
        percent: 15,
        title: "正在检查待生效的更新",
        detail:
          pendingParts.length > 0
            ? `待生效：${pendingParts.join(", ")}`
            : "没有待替换的产物，将直接重启应用",
      });

      this.emit({
        active: true,
        stage: "renderer",
        percent: 40,
        title: "正在校验热更新前端",
        detail: "复核 cache/hot-renderer/current.json",
      });
      this.options.checkNow();

      this.emit({
        active: true,
        stage: "daemon",
        percent: 65,
        title: "正在停止旧版后端",
        detail: "保存活跃会话、停播音乐并恢复系统代理",
      });
      try {
        await this.options.interruptSessions();
      } catch {
        // 连不上的 daemon 绝不能阻塞重启。
      }
      // G1：热更新 / 重启换壳不还原系统默认音频（保持默认输出在 CABLE In 16ch），
      // 只停播音乐、还原系统代理，再让旧 daemon 平滑交接停桥。
      this.options.restoreSystemProxyAndPauseMusic();
      await this.options.stopDaemon({ handover: true });

      this.emit({
        active: true,
        stage: "asar",
        percent: 85,
        title: "正在准备换壳重启",
        detail: "退出后替换待生效文件并重新拉起",
      });
      if (!this.spawnSwap(true)) {
        const error = "detached-swapper-failed";
        this.emit({
          active: false,
          stage: "error",
          percent: 0,
          title: "重启准备失败",
          detail: "无法写入换壳脚本，请手动重启 Lunac",
          error,
        });
        return { ok: false, error };
      }

      this.emit({
        active: true,
        stage: "relaunch",
        percent: 100,
        title: "正在重启 Lunac",
        detail: "应用即将退出，并在换壳完成后自动拉起",
      });
      await this.wait(APPLY_RELAUNCH_RENDER_DELAY_MS);
      this.options.markQuitting();
      app.exit(0);
      return { ok: true };
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      this.emit({
        active: false,
        stage: "error",
        percent: 0,
        title: "热更新重启失败",
        detail: message,
        error: message,
      });
      return { ok: false, error: message };
    }
  }

  /**
   * `before-quit` 兜底：用户手动退出时若还有待替换的 `app.asar` /
   * `lunac-daemon.exe` / `lunac-audio.exe` staging，静默拉起脱离脚本
   * （`relaunch: false`）在旧进程全退后完成替换，不重新拉起应用。
   */
  cleanupPendingStagingOnQuit(): void {
    if (this.swapSpawned || this.options.isSmoke) {
      return;
    }
    const root = this.options.resolveRoot();
    if (
      hasPendingAppAsarStaging(root) ||
      hasPendingDaemonStaging(root) ||
      hasPendingAudioStaging(root)
    ) {
      this.spawnSwap(false);
    }
  }
}
