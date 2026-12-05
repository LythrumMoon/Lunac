import {
  app,
  BrowserWindow,
  globalShortcut,
  ipcMain,
  Menu,
  nativeImage,
  Tray,
} from "electron";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { DaemonProcess, healthUrl, type DaemonHandshake } from "./daemon";
import { daemonEnv, resolveDaemon } from "./paths";
import { WindowPool, windowOptions, type WindowKind, type WindowLike } from "./windowPool";

const isSmoke = process.argv.includes("--smoke");
let daemon: DaemonProcess | null = null;
let pool: WindowPool | null = null;
let tray: Tray | null = null;
let quitting = false;

function resolveRoot(): string {
  const configured = process.env.LUNAC_ROOT_DIR ?? process.env.LUNAC_DATA_DIR;
  if (configured) {
    return configured;
  }
  const candidates = [
    path.resolve(app.getAppPath(), ".."),
    path.dirname(process.execPath),
    process.cwd(),
  ];
  return candidates.find((candidate) => fs.existsSync(path.join(candidate, "config"))) ?? candidates[0];
}

function readHotkey(root: string): string {
  try {
    const raw = fs.readFileSync(path.join(root, "config", "hotkey.json"), "utf8");
    const value = JSON.parse(raw) as { combo?: unknown };
    if (typeof value.combo === "string" && value.combo.trim().length > 0) {
      return value.combo.trim();
    }
  } catch {
    // Missing or corrupt config uses the product default.
  }
  return "Alt+Space";
}

function createPool(): WindowPool {
  const preload = path.join(__dirname, "../preload/index.js");
  return new WindowPool({
    isQuitting: () => quitting,
    createWindow: (kind: WindowKind): WindowLike => {
      const window = new BrowserWindow(windowOptions(kind, preload));
      const renderer = process.env.VITE_DEV_SERVER_URL;
      if (renderer) {
        void window.loadURL(renderer);
      } else {
        void window.loadFile(path.join(__dirname, "../renderer/index.html"));
      }
      return window as unknown as WindowLike;
    },
  });
}

function createTray(): Tray {
  // A 1x1 opaque accent pixel; Windows scales it to the tray slot. EM-05 swaps
  // this for the shared design-system tray asset.
  const icon = nativeImage.createFromDataURL(
    "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFAAH/q842iQAAAABJRU5ErkJggg==",
  );
  const tray = new Tray(icon);
  tray.setToolTip("Lunac");
  tray.setContextMenu(
    Menu.buildFromTemplate([
      { label: "显示 Lunac", click: () => pool?.open("launcher") },
      { type: "separator" },
      { label: "退出 Lunac", click: () => app.quit() },
    ]),
  );
  tray.on("click", () => pool?.toggle("launcher"));
  return tray;
}

async function runSmoke(root: string): Promise<void> {
  // Never let the smoke run write into the developer workspace: the daemon
  // initializes settings / index / change-review roots on startup.
  const dataRoot =
    process.env.LUNAC_DATA_DIR ?? fs.mkdtempSync(path.join(os.tmpdir(), "lunac-electron-smoke-"));
  const executable = resolveDaemon(root, app.getAppPath(), process.resourcesPath);
  daemon = new DaemonProcess(executable, daemonEnv(dataRoot, executable, app.getAppPath()));
  const handshake = await daemon.start();
  const response = await fetch(healthUrl(handshake), {
    headers: { Authorization: `Bearer ${handshake.token}` },
  });
  const body = await response.text();
  if (!response.ok || !body.includes('"idle"')) {
    throw new Error(`daemon health failed: ${response.status} ${body}`);
  }
  console.log(`SMOKE_OK ${response.status} ${body}`);
  daemon.stop();
  app.quit();
}

async function bootstrap(): Promise<void> {
  Menu.setApplicationMenu(null);
  const root = resolveRoot();

  if (isSmoke) {
    await runSmoke(root);
    return;
  }

  const executable = resolveDaemon(root, app.getAppPath(), process.resourcesPath);
  daemon = new DaemonProcess(executable, daemonEnv(root, executable, app.getAppPath()));
  try {
    await daemon.start();
  } catch (error) {
    console.error("lunac-daemon failed to start:", error);
  }

  ipcMain.handle("lunac:daemon", (): DaemonHandshake | null => daemon?.handshake ?? null);
  pool = createPool();
  tray = createTray();

  const combo = readHotkey(root);
  if (!globalShortcut.register(combo, () => pool?.toggle("launcher"))) {
    console.warn(`global hotkey registration failed: ${combo}`);
  }
  pool.open("launcher");
}

app.disableHardwareAcceleration();

if (!app.requestSingleInstanceLock()) {
  app.quit();
} else {
  app.on("second-instance", () => pool?.open("launcher"));
  app.whenReady().then(bootstrap).catch((error) => {
    console.error("electron bootstrap failed:", error);
    if (isSmoke) {
      app.exit(1);
    }
  });
}

app.on("before-quit", () => {
  quitting = true;
});

app.on("will-quit", () => {
  quitting = true;
  globalShortcut.unregisterAll();
  pool?.destroyAll();
  daemon?.stop();
  tray?.destroy();
  tray = null;
});

app.on("window-all-closed", () => {
  // Tray application: closing a pooled window hides it, not quits the app.
});

app.on("activate", () => {
  pool?.open("launcher");
});
