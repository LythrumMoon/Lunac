import {
  app,
  BrowserWindow,
  globalShortcut,
  ipcMain,
  Menu,
  nativeImage,
  screen,
  Tray,
} from "electron";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { DaemonProcess, healthUrl, type DaemonHandshake } from "./daemon";
import {
  daemonEnv,
  ensureDataLayout,
  readPendingExtensions,
  resolveDaemon,
} from "./paths";
import { ChatWindowExpansion } from "./windowExpansion";
import { RENDERER_CSP, dibToBmpBuffer, imageMimeForExtension } from "./filePreview";
import {
  CHAT_WINDOW_SIZE,
  MUSIC_WINDOW_SIZE,
  WindowPool,
  clampChatWindowSize,
  toggleLauncher,
  windowOptions,
  type WindowKind,
  type WindowLike,
} from "./windowPool";
import { dockedQueueBounds, miniPlayerSize } from "../shared/musicLayout";

const isSmoke = process.argv.includes("--smoke");
const isWindowBenchmark = process.argv.includes("--benchmark-windows");
const isStreamBenchmark = process.argv.includes("--benchmark-stream");
const isIdleBenchmark = process.argv.includes("--benchmark-idle");
let daemon: DaemonProcess | null = null;
let pool: WindowPool | null = null;
let tray: Tray | null = null;
let quitting = false;

const WINDOW_KINDS = new Set([
  "launcher",
  "chat",
  "settings",
  "pet",
  "pet-console",
  "preview",
  "music",
  "music-queue",
]);

function isWindowKind(value: string): value is WindowKind {
  return WINDOW_KINDS.has(value) || value.startsWith("plugin:");
}

function delay(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/** Benchmark markers go to a file so a GUI-subsystem Electron still reports. */
function benchmarkLog(line: string): void {
  console.log(line);
  const target = process.env.LUNAC_BENCHMARK_OUT;
  if (target) {
    try {
      fs.appendFileSync(target, `${line}\n`, "utf8");
    } catch {
      // A missing marker file must not crash the benchmark run.
    }
  }
}

async function runWindowBenchmark(active: WindowPool): Promise<void> {
  active.hide("launcher");
  const kinds: WindowKind[] = ["chat", "preview", "music", "pet"];
  for (let round = 0; round < 20; round += 1) {
    for (const kind of kinds) {
      const window = active.open(kind);
      await delay(250);
      window.destroy();
      await delay(50);
    }
  }
  await delay(500);
  benchmarkLog("BENCHMARK_WINDOWS_OK rounds=20 kinds=4");
  app.quit();
}

async function runStreamBenchmark(active: WindowPool): Promise<void> {
  active.hide("launcher");
  active.open("chat");
  await delay(3000);
  const chat = active.get("chat");
  const before = await chat?.webContents.executeJavaScript?.(
    "document.body.innerText.length",
  );
  const diag = await chat?.webContents.executeJavaScript?.(
    "JSON.stringify({title:document.title,kind:window.lunac?.windowKind??null,root:document.getElementById('root')?.innerHTML.length??-1,html:document.documentElement.outerHTML.slice(0,220)})",
  );
  benchmarkLog(`BENCHMARK_STREAM_DIAG ${String(diag ?? "unknown")}`);
  benchmarkLog(`BENCHMARK_STREAM_DOM_BEFORE ${String(before ?? "unknown")}`);
  benchmarkLog("BENCHMARK_STREAM_START");
  const chunk = "流式输出基准测试 token stream 0123456789\n";
  for (let i = 0; i < 600; i += 1) {
    chat?.webContents.send("benchmark:stream", { delta: chunk });
    await delay(35);
  }
  const after = await chat?.webContents.executeJavaScript?.(
    "document.body.innerText.length",
  );
  benchmarkLog(`BENCHMARK_STREAM_DOM_AFTER ${String(after ?? "unknown")}`);
  benchmarkLog("BENCHMARK_STREAM_END");
  await delay(1000);
  app.quit();
}

async function runIdleBenchmark(active: WindowPool): Promise<void> {
  active.hide("launcher");
  await delay(2000);
  benchmarkLog("BENCHMARK_IDLE_START");
  await delay(30000);
  benchmarkLog("BENCHMARK_IDLE_END");
  app.quit();
}

function resolveRoot(): string {
  const configured = process.env.LUNAC_ROOT_DIR ?? process.env.LUNAC_DATA_DIR;
  if (configured) {
    return configured;
  }
  const exeDir = path.dirname(process.execPath);
  const candidates = app.isPackaged
    ? [exeDir, path.resolve(app.getAppPath(), ".."), process.cwd()]
    : [path.resolve(app.getAppPath(), ".."), exeDir, process.cwd()];
  return (
    candidates.find((candidate) => fs.existsSync(path.join(candidate, "config"))) ??
    candidates[0]
  );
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

function resolveAssetIcon(filename: string): Electron.NativeImage {
  const candidates = [
    path.join(process.resourcesPath ?? "", "assets", filename),
    path.join(app.getAppPath(), "assets", filename),
    path.join(__dirname, "../../assets", filename),
    path.join(process.cwd(), "assets", filename),
  ];
  for (const candidate of candidates) {
    if (candidate && fs.existsSync(candidate)) {
      const img = nativeImage.createFromPath(candidate);
      if (!img.isEmpty()) {
        return img;
      }
    }
  }
  return nativeImage.createFromDataURL(
    "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFAAH/q842iQAAAABJRU5ErkJggg==",
  );
}

function createPool(): WindowPool {
  const preload = path.join(__dirname, "../preload/index.js");
  const windowIcon = resolveAssetIcon(process.platform === "win32" ? "app_icon.ico" : "tray_icon.png");
  return new WindowPool({
    isQuitting: () => quitting,
    createWindow: (kind: WindowKind): WindowLike => {
      const opts = windowOptions(kind, preload);
      if (kind === "chat") {
        const display = screen.getPrimaryDisplay();
        const clamped = clampChatWindowSize(CHAT_WINDOW_SIZE, display.workArea);
        opts.width = clamped.width;
        opts.height = clamped.height;
        opts.x = display.workArea.x + Math.max(0, Math.floor((display.workArea.width - clamped.width) / 2));
        opts.y = display.workArea.y + Math.max(0, Math.floor((display.workArea.height - clamped.height) / 2));
      }
      if (kind === "music-queue") {
        const parent = pool?.get("music");
        if (parent instanceof BrowserWindow && !parent.isDestroyed()) {
          const parentBounds = parent.getBounds();
          const display = screen.getDisplayMatching(parentBounds);
          const docked = dockedQueueBounds(
            parentBounds,
            {
              width: typeof opts.width === "number" ? opts.width : 320,
              height: typeof opts.height === "number" ? opts.height : 420,
            },
            display.workArea,
          );
          opts.x = docked.x;
          opts.y = docked.y;
        }
      }
      if (!windowIcon.isEmpty()) {
        opts.icon = windowIcon;
      }
      const window = new BrowserWindow(opts);
      // Item 3: focusing another application dismisses the launcher into the
      // tray. Plugin / app / file launches hide it explicitly from the renderer.
      if (kind === "launcher") {
        window.on("blur", () => {
          pool?.hide("launcher");
        });
      }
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
  const icon = resolveAssetIcon("tray_icon.png");
  const tray = new Tray(icon);
  tray.setToolTip("Lunac");
  tray.setContextMenu(
    Menu.buildFromTemplate([
      { label: "显示 Lunac", click: () => pool?.open("launcher") },
      { type: "separator" },
      { label: "退出 Lunac", click: () => app.quit() },
    ]),
  );
  tray.on("click", () => {
    if (pool) {
      toggleLauncher(pool);
    }
  });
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

  // CMD-091: create the five top-level buckets and lift stray
  // `resources/{cache,state}` without ever overwriting existing data.
  const layout = ensureDataLayout(root);
  if (layout.moved.length > 0 || layout.skipped.length > 0) {
    console.log(
      `layout migration: moved ${layout.moved.length}, kept ${layout.skipped.length} existing file(s)`,
    );
  }
  const pendingExtensions = readPendingExtensions(root);
  if (pendingExtensions.length > 0) {
    console.log(`queued upstream extensions: ${pendingExtensions.length}`);
  }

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
  ipcMain.handle("lunac:data-dir", (): string => root);
  ipcMain.handle("lunac:pending-extensions", () => pendingExtensions);
  ipcMain.handle(
    "lunac:read-file-preview",
    (_event, filePath: string): { kind: "text" | "image" | "binary"; content: string; size: number } => {
      try {
        if (!filePath || !fs.existsSync(filePath)) {
          return { kind: "binary", content: "文件不存在", size: 0 };
        }
        const stat = fs.statSync(filePath);
        const ext = path.extname(filePath).toLowerCase();
        const mime = imageMimeForExtension(ext);
        if (mime && stat.size <= 8 * 1024 * 1024) {
          const b64 = fs.readFileSync(filePath).toString("base64");
          return { kind: "image", content: `data:${mime};base64,${b64}`, size: stat.size };
        }
        if (!mime && stat.size > 0 && stat.size <= 64 * 1024) {
          // Win32 DIB screenshots pasted as raw `.bmp` have no Container
          // header; wrap them so Chromium can decode a real `image/bmp`.
          const wrapped = dibToBmpBuffer(fs.readFileSync(filePath));
          if (wrapped) {
            return {
              kind: "image",
              content: `data:image/bmp;base64,${Buffer.from(wrapped).toString("base64")}`,
              size: stat.size,
            };
          }
        }
        const fd = fs.openSync(filePath, "r");
        try {
          const buf = Buffer.alloc(Math.min(4096, stat.size));
          const read = fs.readSync(fd, buf, 0, buf.length, 0);
          const slice = buf.subarray(0, read);
          if (slice.includes(0)) {
            return { kind: "binary", content: `二进制文件 (${Math.round(stat.size / 1024)} KB)`, size: stat.size };
          }
          return { kind: "text", content: slice.toString("utf8"), size: stat.size };
        } finally {
          fs.closeSync(fd);
        }
      } catch {
        return { kind: "binary", content: "无法预览该文件", size: 0 };
      }
    },
  );
  pool = createPool();
  const chatExpansion = new ChatWindowExpansion({
    workAreaFor: (bounds) => screen.getDisplayMatching(bounds).workArea,
  });
  ipcMain.handle(
    "lunac:expand-chat-window",
    (_event, expanded: boolean): boolean => {
      const win = pool?.get("chat") as BrowserWindow | undefined;
      if (!win || win.isDestroyed()) {
        chatExpansion.reset();
        return false;
      }
      return chatExpansion.setExpanded(win, Boolean(expanded)).expanded;
    },
  );
  ipcMain.handle(
    "lunac:window-minimize",
    (_event, kind: string): boolean => {
      const win = pool?.get(kind as WindowKind) as BrowserWindow | undefined;
      if (!win || win.isDestroyed()) {
        return false;
      }
      win.minimize();
      return true;
    },
  );
  ipcMain.handle(
    "lunac:window-pin",
    (_event, kind: string): boolean => {
      const win = pool?.get(kind as WindowKind) as BrowserWindow | undefined;
      if (!win || win.isDestroyed()) {
        return false;
      }
      const next = !win.isAlwaysOnTop();
      win.setAlwaysOnTop(next);
      return next;
    },
  );
  ipcMain.handle(
    "lunac:window-pinned",
    (_event, kind: string): boolean => {
      const win = pool?.get(kind as WindowKind) as BrowserWindow | undefined;
      return win && !win.isDestroyed() ? win.isAlwaysOnTop() : false;
    },
  );
  ipcMain.handle(
    "lunac:window",
    (_event, action: string, kind: string): boolean => {
      if (!pool || !isWindowKind(kind)) {
        return false;
      }
      if (action === "open") {
        pool.open(kind);
      } else if (action === "close") {
        pool.hide(kind);
      } else if (action === "toggle") {
        pool.toggle(kind);
      } else {
        return false;
      }
      return true;
    },
  );
  ipcMain.handle(
    "lunac:hide-launcher",
    (): boolean => {
      if (!pool || !pool.has("launcher")) {
        return false;
      }
      // Item 3: hide-to-tray, never destroy, so the next hotkey is instant.
      pool.hide("launcher");
      return true;
    },
  );
  ipcMain.handle(
    "lunac:resize-launcher",
    (_event, rawHeight: number, rawWidth?: number): boolean => {
      const win = pool?.get("launcher") as BrowserWindow | undefined;
      if (!win || win.isDestroyed()) {
        return false;
      }
      const maxLauncherH = Math.min(860, Math.max(680, screen.getPrimaryDisplay().workArea.height - 40));
      const clampedH = Math.max(68, Math.min(maxLauncherH, Math.round(Number(rawHeight) || 68)));
      const clampedW = Math.max(680, Math.min(960, Math.round(Number(rawWidth) || 680)));
      const [curW, curH] = win.getContentSize();
      if (curW !== clampedW || curH !== clampedH) {
        if (curW !== clampedW) {
          const bounds = win.getBounds();
          const deltaW = clampedW - curW;
          // Left-expanding drawer: shift x left when widening so the main search bar stays anchored.
          win.setBounds({
            x: Math.max(0, bounds.x - deltaW),
            y: bounds.y,
            width: clampedW,
            height: clampedH,
          });
        } else {
          win.setContentSize(clampedW, clampedH);
        }
      }
      return true;
    },
  );
  ipcMain.handle("lunac:resize-music-window", (_event, mini: boolean): boolean => {
    const win = pool?.get("music") as BrowserWindow | undefined;
    if (!win || win.isDestroyed()) {
      return false;
    }
    const display = screen.getDisplayMatching(win.getBounds());
    const size = mini ? miniPlayerSize(display.workAreaSize) : MUSIC_WINDOW_SIZE;
    win.setContentSize(
      Math.min(size.width, display.workAreaSize.width),
      Math.min(size.height, display.workAreaSize.height),
    );
    return true;
  });
  ipcMain.handle("lunac:register-hotkey", (_event, combo: string): boolean => {
    const trimmed = String(combo || "").trim();
    if (!trimmed) {
      return false;
    }
    globalShortcut.unregisterAll();
    return globalShortcut.register(trimmed, () => {
      if (pool) {
        toggleLauncher(pool);
      }
    });
  });
  tray = createTray();

  const combo = readHotkey(root);
  if (
    !globalShortcut.register(combo, () => {
      if (pool) {
        toggleLauncher(pool);
      }
    })
  ) {
    console.warn(`global hotkey registration failed: ${combo}`);
  }
  pool.open("launcher");

  if (isWindowBenchmark) {
    void runWindowBenchmark(pool);
  } else if (isStreamBenchmark) {
    void runStreamBenchmark(pool);
  } else if (isIdleBenchmark) {
    void runIdleBenchmark(pool);
  }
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
    contents.session.webRequest.onHeadersReceived((details, callback) => {
      callback({
        responseHeaders: {
          ...details.responseHeaders,
          "Content-Security-Policy": [RENDERER_CSP],
        },
      });
    });
  });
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
