/**
 * Crash ledger wiring for the main process and every renderer.
 */
import { app, BrowserWindow } from "electron";
import fs from "node:fs";
import path from "node:path";
import { CrashReporter } from "../crashes";
import { pluginScopeForWindowKind } from "../../shared/crashScope";
import { resolveRoot } from "./rootPath";
import { bootState } from "./state";


/**
 * R2: keep Electron's Chromium profile out of the install root. `userData`
 * carries LocalStorage / IndexedDB / GPUCache / frontend crash dumps, so it
 * lives under `<root>/data/electron` (the only user-data slot allowed inside
 * the engine-reserved `data/` directory). Must run before `app.whenReady()`.
 */
try {
  const electronRoot = resolveRoot();
  const electronUserData = path.join(electronRoot, "data", "electron");
  fs.mkdirSync(electronUserData, { recursive: true });
  app.setPath("userData", electronUserData);
} catch (error) {
  console.error("failed to set Electron userData path:", error);
}

/**
 * R3: unified crash ledger for the Electron main process and every renderer.
 * Registered before `app.whenReady()` so boot-time failures also land in
 * `<root>/logs/crashes/crash-<ts>-<plugin_id>.json`.
 */
export const crashReporter = (() => {
  try {
    return new CrashReporter(resolveRoot());
  } catch {
    return new CrashReporter(process.cwd());
  }
})();

/** webContents id → window kind, so renderer crashes keep their plugin scope. */
export const windowKinds = new Map<number, string>();

process.on("uncaughtException", (error) => {
  const path = crashReporter.reportError("uncaughtException", error, {
    plugin_id: "app",
    thread: "main",
    source: "electron-main",
  });
  console.error("uncaughtException:", error, path ? `crash: ${path}` : "crash report not written");
});

process.on("unhandledRejection", (reason) => {
  const path = crashReporter.reportError("unhandledRejection", reason, {
    plugin_id: "app",
    thread: "main",
    source: "electron-main",
  });
  console.error("unhandledRejection:", reason, path ? `crash: ${path}` : "crash report not written");
});

/** Chromium's Crashpad reports live under the R2 Electron userData bucket. */
function crashDumpDirectory(root: string): string | undefined {
  const dir = path.join(root, "data", "electron", "Crashpad", "reports");
  return fs.existsSync(dir) ? dir : undefined;
}

app.on("render-process-gone", (_event, contents, details) => {
  const windowKind = windowKinds.get(contents.id) ?? "app";
  const root = (() => {
    try {
      return resolveRoot();
    } catch {
      return process.cwd();
    }
  })();
  crashReporter.report({
    plugin_id: pluginScopeForWindowKind(windowKind),
    kind: "render-process-gone",
    message: `renderer process gone: ${details.reason} (exitCode=${details.exitCode})`,
    location: `webContents:${contents.id}`,
    thread: "renderer",
    source: "electron-renderer",
    window_kind: windowKind,
    exit_code: details.exitCode,
    reason: details.reason,
    dump: crashDumpDirectory(root),
  });
  console.error(`renderer process gone: ${windowKind} ${details.reason} ${details.exitCode}`);
});

/**
 * Slice X1: GPU 进程崩溃后 DWM 会把透明窗口的合成层永久画成黑框（窗口还在、
 * 里面什么都看不见）。给存活的透明窗口重设一次全透明背景色，再温和触发一次
 * 重绘。**不碰 `setBounds`** —— 透明 WebGL 窗口改尺寸会踩 DWM 红线。
 */
function healTransparentLayersAfterGpuCrash(): void {
  const candidates: unknown[] = [bootState.pool?.get("launcher"), bootState.petRawWindow];
  for (const candidate of candidates) {
    if (!(candidate instanceof BrowserWindow) || candidate.isDestroyed()) {
      continue;
    }
    try {
      candidate.setBackgroundColor("#00000000");
    } catch {
      // 平台不支持 / 窗口正在销毁：跳过这一个，绝不影响主进程。
    }
    try {
      candidate.webContents.invalidate();
    } catch {
      // 同上：自愈失败留给下一轮崩溃事件。
    }
  }
}

app.on("child-process-gone", (_event, details) => {
  if (details.type !== "GPU") {
    return;
  }
  healTransparentLayersAfterGpuCrash();
});
