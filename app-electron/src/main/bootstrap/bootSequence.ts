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
export function startCoreRuntime(root: string, executable: string): void {
  // D3: 保留 env 引用 —— 音频引擎按需拉起后要把握手写回这份对象，热更 / 重启
  // 新拉起的 daemon 才能直接带上 `LUNAC_AUDIO_ENGINE_*`。
  const daemonEnvironment = daemonEnv(root, executable, app.getAppPath());
  bootState.daemonEnvRef = daemonEnvironment;
  bootState.daemon = new DaemonProcess(executable, daemonEnvironment);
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
