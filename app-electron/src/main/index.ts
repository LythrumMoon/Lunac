/**
 * Lunac Electron main entry: app lifecycle + bootstrap orchestration.
 *
 * The former monolithic entry was split into ./bootstrap/* modules; every
 * behaviour, IPC channel and exported symbol is preserved.
 */
import { app, globalShortcut, Menu } from "electron";
import { ensureDataLayout, resolveDaemon } from "./paths";
import { RENDERER_CSP } from "./filePreview";
import { resolveRoot } from "./bootstrap/rootPath";
import { isSmoke } from "./bootstrap/bootEnv";
import {
  launchInitialWindows,
  runSmoke,
  scheduleDeferredBootWork,
  startCoreRuntime,
  startTrayAndHotkeys,
} from "./bootstrap/bootSequence";
import { registerSystemIpcHandlers } from "./bootstrap/ipcSystemHandlers";
import { registerWindowIpcHandlers } from "./bootstrap/ipcWindowHandlers";
import { registerPetIpcHandlers } from "./bootstrap/ipcPetHandlers";
import { registerDesktopIpcHandlers } from "./bootstrap/ipcDesktopHandlers";
import { showLauncher } from "./bootstrap/windowFactory";
import { persistPetSnapshot } from "./bootstrap/petState";
import { stopPetProactiveDrain } from "./bootstrap/petProactive";
import {
  interruptActiveSessionsNow,
  pauseMusicPlaybackNow,
  restoreGlobalAudioNow,
  restoreSystemProxyNow,
} from "./bootstrap/sessionControl";
import { stopAudioEngineGracefully } from "./bootstrap/audioEngineBridge";
import { hotUpdateRestart } from "./bootstrap/updater";
import { bootState } from "./bootstrap/state";

// Public main-process API preserved from the pre-split `main/index.ts`.
export {
  interruptActiveSessions,
  interruptActiveSessionsNow,
  pauseMusicPlayback,
  pauseMusicPlaybackNow,
  restoreGlobalAudio,
  restoreGlobalAudioNow,
  restoreSystemProxy,
  restoreSystemProxyNow,
} from "./bootstrap/sessionControl";

/**
 * Critical path -> IPC -> tray/hotkey -> first window -> deferred warm-up.
 * The stages live in ./bootstrap; only what the first screen, the tray and the
 * global hotkey need runs before the event loop gets control back.
 */
async function bootstrap(): Promise<void> {
  Menu.setApplicationMenu(null);
  const root = resolveRoot();

  // --- Critical path -------------------------------------------------------
  // Only what the first screen, the tray and the hotkey need runs before the
  // event loop gets control back. Everything else is deferred (BOOT_DEFER_MS)
  // or parallelised: `bootstrap` used to await the daemon handshake here, so a
  // slow daemon scan pushed the tray, the hotkey and the launcher window back
  // by seconds on login auto-start.
  // CMD-091: create the five top-level buckets and lift stray
  // `resources/{cache,state}` without ever overwriting existing data.
  const layout = ensureDataLayout(root);
  if (layout.moved.length > 0 || layout.skipped.length > 0) {
    console.log(
      `layout migration: moved ${layout.moved.length}, kept ${layout.skipped.length} existing file(s)`,
    );
  }

  if (isSmoke) {
    await runSmoke(root);
    return;
  }
  // Everything below is pure stage wiring (see ./bootstrap for each stage).
  // resolveDaemon is the single source of truth for the daemon executable:
  // the critical path and the hot-update coordinator must agree on it.
  const executable = resolveDaemon(root, app.getAppPath(), process.resourcesPath);
  startCoreRuntime(root, executable);
  registerSystemIpcHandlers(root, executable);
  registerWindowIpcHandlers(root);
  registerPetIpcHandlers();
  registerDesktopIpcHandlers(root);
  startTrayAndHotkeys(root);
  launchInitialWindows();
  scheduleDeferredBootWork();
}


// Hardware acceleration stays on by default: EM-23 measures real GPU use. A
// `--software-render` escape hatch remains for machines without a GPU.
if (process.argv.includes("--software-render")) {
  app.disableHardwareAcceleration();
}

if (!app.requestSingleInstanceLock()) {
  app.quit();
} else {
  // Bug 8: attachment previews are `data:image/...` URLs, so every renderer
  // response carries a CSP that allows `data:` images explicitly.
  app.on("web-contents-created", (_event, contents) => {
    // 方案 B: `<webview>` guests are real remote pages (Computer Use 网页通道).
    // 宿主 CSP 只属于自家渲染层，套到 guest 上会把要显示的网站整页拦掉。
    if (contents.getType() === "webview") {
      return;
    }
    contents.session.webRequest.onHeadersReceived((details, callback) => {
      callback({
        responseHeaders: {
          ...details.responseHeaders,
          "Content-Security-Policy": [RENDERER_CSP],
        },
      });
    });
  });

  // 方案 B: 每个 guest webview 强制关掉 Node 注入与预加载脚本 —— 它是别人家的页面。
  app.on("web-contents-created", (_createEvent, contents) => {
    contents.on("will-attach-webview", (_event, webPreferences) => {
      delete (webPreferences as { preloadURL?: string }).preloadURL;
      webPreferences.nodeIntegration = false;
      webPreferences.contextIsolation = true;
      webPreferences.webSecurity = true;
    });
  });
  // Item 2: every "show the launcher" entry point goes through the same
  // focus + visibility notification so the search input always gets the caret.
  app.on("second-instance", () => showLauncher());
  app.whenReady().then(bootstrap).catch((error) => {
    console.error("electron bootstrap failed:", error);
    if (isSmoke) {
      app.exit(1);
    }
  });
}

app.on("before-quit", () => {
  bootState.quitting = true;
  // 切片 1：退出前拓一份桌宠全量快照（真实 bounds + 变换 + 循环动作）落盘，
  // 下次显示直接按 daemon 的权威配置还原，不被默认值洗掉。
  persistPetSnapshot();
  // Batch A：停掉主动搭话的投递轮询，别让退出过程还在发请求。
  stopPetProactiveDrain();
  // 修复 2.7-A：退出前把进行中的会话安全落盘成 `interrupted`（短超时，不阻塞
  // 退出）。`will-quit` 里 daemon 才真正 stop，所以这一步还在 daemon 活着时。
  interruptActiveSessionsNow();
  // 退出即停播：纯 quit 路径不经过窗口 `close`，所以在这里再补一枪。
  pauseMusicPlaybackNow();
  // Batch 14: global tuning mode moved the Windows default playback device onto
  // VB-Cable; hand it back to the original physical speaker before the daemon
  // stops, or the machine ends up with no sound at all.
  restoreGlobalAudioNow();
  // D3: 独立音频引擎收尾 —— 常规退出还原默认声卡；热更新换壳走 handover 零闪烁。
  // 放在 `will-quit` 停 daemon 之前，引擎还能自己把设备交还/接管。
  void stopAudioEngineGracefully(bootState.hotUpdateRestarting);
  // Batch C（BE-1）：退出前停掉代理并还原系统代理设置（先备份快照再恢复），
  // 短超时 / 不抛错 / 不等待结果，daemon 在 `will-quit` 的 `stop()` 之前会收到它。
  restoreSystemProxyNow();
  // The screenshot overlay / preview popup must never outlive the app.
  bootState.screenshotOverlay?.dispose();
  bootState.screenshotOverlay = null;
  // F4: detached preview windows go with the app too.
  bootState.detachedPreviews?.destroyAll();
  bootState.detachedPreviews = null;
  // Tear the collaboration overlay down first: it destroys the transparent
  // window and unregisters the Esc accelerator, leaving nothing behind.
  bootState.collabOverlay?.dispose();
  bootState.collabOverlay = null;
  // Hot-Update V2 兜底：退出时静默替换待生效的 app.asar / lunac-daemon.exe。
  hotUpdateRestart.cleanupPendingStagingOnQuit();
});

app.on("will-quit", () => {
  bootState.quitting = true;
  globalShortcut.unregisterAll();
  bootState.pool?.destroyAll();
  bootState.petController?.close();
  bootState.petController = null;
  bootState.hotUpdate?.stop();
  bootState.hotUpdate = null;
  // 真正退出 Lunac：常规退出（停桥并把默认输出还原回物理扬声器）。
  bootState.daemon?.stop({ handover: false });
  bootState.tray?.destroy();
  bootState.tray = null;
});

app.on("window-all-closed", () => {
  // Tray application: closing a pooled window hides it, not quits the app.
});

app.on("activate", () => {
  showLauncher();
});
