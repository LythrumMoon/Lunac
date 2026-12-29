/**
 * Bootstrap stages: daemon + audio critical path, tray, first window, deferred warm-up.
 */
import { app, globalShortcut, ipcMain } from "electron";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { DaemonProcess, healthUrl, type DaemonHandshake } from "../daemon";
import { daemonEnv, resolveDaemon } from "../paths";
import { alignLocalSourceOnBoot } from "../selfUpdateIpc";
import {
  audioEngineWantedOnBoot,
  broadcastDaemonHandshake,
  ensureAudioEngine,
  rebindAudioEngine,
} from "./audioEngineBridge";
import {
  bootMark,
  deferBootWork,
  isIdleBenchmark,
  isSmoke,
  isStreamBenchmark,
  isWindowBenchmark,
  startInBackground,
} from "./bootEnv";
import { createTray, launchFromHotkey } from "./trayBridge";
import { watchPetDisplayChanges } from "./petWindowHost";
import { readHotkey } from "./windowFactory";
import { getScreenshotOverlay, readShotHotkeys, shotAccelerators } from "./screenshotBridge";
import { runIdleBenchmark, runStreamBenchmark, runWindowBenchmark } from "./bootBenchmarks";
import { resolveRoot } from "./rootPath";
import { UPDATE_BOOT_CHECK_DELAY_MS, checkUnifiedUpdates, selfUpdateSnapshot } from "./updater";
import { bootState } from "./state";


export async function runSmoke(root: string): Promise<void> {
  // Never let the smoke run write into the developer workspace: the daemon
  // initializes settings / index / change-review roots on startup.
  const dataRoot =
    process.env.LUNAC_DATA_DIR ?? fs.mkdtempSync(path.join(os.tmpdir(), "lunac-electron-smoke-"));
  const executable = resolveDaemon(root, app.getAppPath(), process.resourcesPath);
  bootState.daemon = new DaemonProcess(executable, daemonEnv(dataRoot, executable, app.getAppPath()));
  const handshake = await bootState.daemon.start();
  const response = await fetch(healthUrl(handshake), {
    headers: { Authorization: `Bearer ${handshake.token}` },
  });
  const body = await response.text();
  if (!response.ok || !body.includes('"idle"')) {
    throw new Error(`daemon health failed: ${response.status} ${body}`);
  }
  console.log(`SMOKE_OK ${response.status} ${body}`);
  bootState.daemon.stop();
  app.quit();
}

// --- Critical path: daemon handshake + on-demand audio engine ---------------
// 崩溃自愈：滑动窗口内最多自动重启 3 次（60s），避免崩溃风暴。
const DAEMON_RESTART_WINDOW_MS = 60_000;
const DAEMON_RESTART_MAX_PER_WINDOW = 3;
/** 第 1 / 2 / 3 次重试的温和退避（之后沿用最后一次）。 */
const DAEMON_RESTART_BACKOFF_MS = [800, 2_000, 4_000] as const;

export function startCoreRuntime(root: string, executable: string): void {
  // D3: 保留 env 引用 —— 音频引擎按需拉起后要把握手写回这份对象，热更 / 重启
  // 新拉起的 daemon 才能直接带上 `LUNAC_AUDIO_ENGINE_*`。
  const daemonEnvironment = daemonEnv(root, executable, app.getAppPath());
  bootState.daemonEnvRef = daemonEnvironment;
  bootState.daemon = new DaemonProcess(executable, daemonEnvironment);
  // 崩溃自愈状态：`daemonRestarts` 记录最近自动拉起的时刻（滑动窗口），
  // `daemonRestarting` 防止并发重入（同一次崩溃只拉起一次）。
  const daemonRestarts: number[] = [];
  let daemonRestarting = false;
  const canAutoRestart = (): boolean =>
    !bootState.quitting && !bootState.hotUpdateRestarting && !isSmoke;
  const scheduleDaemonRestart = (trigger: string): void => {
    if (!canAutoRestart() || daemonRestarting) {
      return;
    }
    const now = Date.now();
    while (
      daemonRestarts.length > 0 &&
      now - (daemonRestarts[0] ?? now) > DAEMON_RESTART_WINDOW_MS
    ) {
      daemonRestarts.shift();
    }
    if (daemonRestarts.length >= DAEMON_RESTART_MAX_PER_WINDOW) {
      console.error(
        `[daemon] ${trigger}：${DAEMON_RESTART_WINDOW_MS / 1000} 秒内已自动拉起 ${DAEMON_RESTART_MAX_PER_WINDOW} 次，放弃重试`,
      );
      return;
    }
    const attempt = daemonRestarts.length + 1;
    daemonRestarts.push(now);
    const delay =
      DAEMON_RESTART_BACKOFF_MS[Math.min(attempt - 1, DAEMON_RESTART_BACKOFF_MS.length - 1)] ?? 800;
    daemonRestarting = true;
    console.warn(`[daemon] ${trigger}，${delay}ms 后第 ${attempt} 次自动拉起`);
    const timer = setTimeout(() => {
      const daemon = bootState.daemon;
      if (!daemon || !canAutoRestart()) {
        daemonRestarting = false;
        return;
      }
      void daemon
        .start()
        .then((handshake) => {
          daemonRestarting = false;
          console.log(
            `[daemon] 自动拉起成功 pid=${handshake.pid} port=${handshake.port} attempt=${attempt}`,
          );
          // 新进程是全新 port + token：广播给所有已打开的窗口，让 Launcher /
          // Chat / Pet / Music / Tuning / Settings 无感切到新端口。
          broadcastDaemonHandshake(daemon.handshake ?? handshake);
          rebindAudioEngine();
        })
        .catch((error: unknown) => {
          daemonRestarting = false;
          console.error(`[daemon] 第 ${attempt} 次自动拉起失败：`, error);
          // 拉起失败不会有 exit 事件，靠限流窗口自己再排一次。
          scheduleDaemonRestart("自动拉起失败");
        });
    }, delay);
    timer.unref?.();
  };
  // 握手成功后的运行期退出（崩溃 / 被外部杀死）才自愈；主动停机与热更换壳
  // 已由 `DaemonProcess.stopping` 排除。
  bootState.daemon.setUnexpectedExitHandler((code, signal) => {
    scheduleDaemonRestart(`daemon 意外退出（code=${code ?? "null"} signal=${signal ?? "null"}）`);
  });
  // Fire the daemon handshake and keep going: the renderer waits on it over IPC
  // (`lunac:daemon`), it must not gate the tray or the global hotkey.
  const daemonStartedAt = Date.now();
  void bootState.daemon
    .start()
    .then((handshake) => {
      console.log(`[boot] daemon=${Date.now() - daemonStartedAt}ms`);
      // 启动路径同样要广播：首屏窗口可能在 `start()` 返回前就挂载完并拿了
      // `null` 握手（冷启动 / 登录自启最常见），不广播就会一直空到下次重启。
      broadcastDaemonHandshake(bootState.daemon?.handshake ?? handshake);
      // D3: 新 daemon 握手完成后再补发一次音频桥接（不断音）。
      rebindAudioEngine();
      return handshake;
    })
    .catch((error: unknown) => {
      console.error("lunac-daemon failed to start:", error);
      return null;
    });
  // D3: 启动期按需检测 —— 只有全局调音开着且已配置全局音频模式才拉起音频引擎，
  // 否则启动阶段不启动 `lunac-audio.exe`（0 额外内存）。
  if (audioEngineWantedOnBoot(root)) {
    deferBootWork("audio-engine", async () => {
      await ensureAudioEngine();
    });
  }
  ipcMain.handle("lunac:daemon", (): DaemonHandshake | null => bootState.daemon?.handshake ?? null);
}

// --- Tray + global hotkey: the entry points that must exist at first paint ---
export function startTrayAndHotkeys(root: string): void {
  // Tray + global hotkey: the two entry points that must exist the moment the
  // user can see anything, whether or not the daemon has answered yet.
  const trayStartMs = Date.now();
  bootState.tray = createTray();
  watchPetDisplayChanges();

  const combo = readHotkey(root);
  if (globalShortcut.register(combo, launchFromHotkey)) {
    bootState.registeredHotkey = combo;
  } else {
    console.warn(`global hotkey registration failed: ${combo}`);
  }
  // Batch 14: restore the persisted screenshot hotkeys at boot so they work
  // globally even if the toolbox window has never been opened.
  const savedShots = readShotHotkeys(root);
  for (const mode of ["region", "fullscreen", "window", "delayed"] as const) {
    const accelerator = savedShots[mode];
    if (!accelerator) {
      continue;
    }
    const registered = globalShortcut.register(accelerator, () => {
      void getScreenshotOverlay()
        .start(mode)
        .catch((error: unknown) => console.warn(`shot hotkey failed: ${String(error)}`));
    });
    if (registered) {
      shotAccelerators.set(mode, accelerator);
    } else {
      console.warn(`shot hotkey registration failed: ${mode}=${accelerator}`);
    }
  }
  console.log(`[boot] tray+hotkey=${Date.now() - trayStartMs}ms ready@${bootMark()}ms`);
}

// --- First window / boot benchmarks -----------------------------------------
export function launchInitialWindows(): void {
  const activePool = bootState.pool;
  if (!activePool) {
    return;
  }
  // v-2 login auto-start: `--background` keeps the launcher hidden at boot so
  // login is silent; the tray icon and the global hotkey are the entry points.
  if (!startInBackground) {
    activePool.open("launcher");
    console.log(`[boot] launcher=${bootMark()}ms`);
  }

  if (isWindowBenchmark) {
    void runWindowBenchmark(activePool);
  } else if (isStreamBenchmark) {
    void runStreamBenchmark(activePool);
  } else if (isIdleBenchmark) {
    void runIdleBenchmark(activePool);
  }
}

// --- Deferred warm-up --------------------------------------------------------
// None of the below can affect the first paint, so it runs BOOT_DEFER_MS after
// boot. On login auto-start this is the difference between "tray + hotkey at
// once" and "nothing responds for a few seconds".
export function scheduleDeferredBootWork(): void {

  // --- Deferred warm-up ----------------------------------------------------
  // None of the below can affect the first paint, so it runs BOOT_DEFER_MS after
  // boot. On login auto-start this is the difference between "tray + hotkey at
  // once" and "nothing responds for a few seconds".
  // Slice 3：截屏极速唤起——启动就绪后延迟 1.5s 预热一个常驻隐藏的覆层窗
  // （只加载一次极简壳页面，不含大图、不写临时文件），热键唤起时直接把画面帧
  // 推给这个已加载完的窗，省掉 BrowserWindow 冷启动。smoke 模式不预热。
  if (!isSmoke) {
    deferBootWork("screenshot-overlay-warmup", () => {
      getScreenshotOverlay().warmup();
    });
  }

  deferBootWork("source-update-probe", async () => {
    // Lazy source-repo detection: only the self-update pane needs it, and it
    // walks the disk.
    // 发行版刚装完：对齐一次本地源码指纹，界面直接回到「已是最新」。
    if (await alignLocalSourceOnBoot(resolveRoot(), app.getVersion())) {
      console.log("[boot] source-update aligned after release install");
    }
    const snapshot = await selfUpdateSnapshot();
    console.log(`[boot] source-update phase=${snapshot.phase}`);
  });

  // 启动后只做一次延迟低频检测（30 秒后，且遵守 6 小时节流）：绝不频繁轮询。
  const updateTimer = setTimeout(() => {
    void checkUnifiedUpdates()
      .then((snapshot) => {
        console.log(
          `[boot] update-check release=${snapshot.release.hasUpdate ? "yes" : "no"} throttle=${
            snapshot.release.skippedByThrottle ? "yes" : "no"
          }`,
        );
      })
      .catch((error: unknown) => console.warn("[boot] update-check failed:", error));
  }, UPDATE_BOOT_CHECK_DELAY_MS);
  updateTimer.unref?.();

  if (startInBackground) {
    // Login auto-start: stay in the tray and warm the hidden helper windows
    // after the event loop is idle, instead of building them on boot.
    deferBootWork("background-warmup", () => {
      bootState.hotUpdate?.refreshDaemonState();
    });
    console.log(`[boot] bootstrap(background)=${bootMark()}ms`);
  } else {
    console.log(`[boot] bootstrap=${bootMark()}ms`);
  }
}
