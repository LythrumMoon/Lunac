/**
 * Window pool factory, renderer entries, hotkey config and asset resolution.
 */
import { app, BrowserWindow, nativeImage, screen } from "electron";
import fs from "node:fs";
import path from "node:path";
import {
  CHAT_WINDOW_SIZE,
  WindowPool,
  clampChatWindowSize,
  windowOptions,
  type WindowKind,
  type WindowLike,
} from "../windowPool";
import { dockedQueueBounds } from "../../shared/musicLayout";
import { agentBusy } from "./updater";
import { windowKinds } from "./crashBridge";
import { bootState } from "./state";


const WINDOW_KINDS = new Set([
  "launcher",
  "chat",
  "settings",
  "theme-editor",
  "pet",
  "pet-console",
  "preview",
  "music",
  "music-queue",
]);

export function isWindowKind(value: string): value is WindowKind {
  return WINDOW_KINDS.has(value) || value.startsWith("plugin:");
}

/**
 * D3: 打开这些窗口即视为「用户在用音乐 / 调音」，按需拉起音频引擎
 * （`lunac-audio.exe` 缺失时 `ensureAudioEngine()` 静默回退到 daemon 内置音频）。
 */
export const AUDIO_ENGINE_WINDOW_KINDS = new Set([
  "plugin:music",
  "plugin:tuning",
  "music",
  "music-queue",
]);

/**
 * 模块 5：跨窗口一次性预填载荷。Launcher 与 Chat / Toolbox 是各自独立的
 * BrowserWindow，渲染层 `CustomEvent` 跨不了窗口，只能经主进程直传一份。
 */


/**
 * Item 2: single "show the launcher" path for the global hotkey, the tray, the
 * second-instance event and `activate`. `WindowPool.open` already runs
 * show + focus + webContents.focus and emits `{ kind: "launcher", visible: true }`;
 * this wrapper keeps those steps explicit for the launch surface itself.
 */
export function showLauncher(): void {
  if (!bootState.pool) {
    return;
  }
  const window = bootState.pool.open("launcher");
  window.show();
  window.focus();
  window.webContents?.focus?.();
  try {
    window.webContents.send("window:visibility", { kind: "launcher", visible: true });
  } catch {
    // A renderer that is still loading picks the focus up from its own
    // `window` focus event, so a failed send is not fatal.
  }
}

/**
 * Hotkey config candidates, canonical first.
 *
 * `lunac-core::hotkey` (the daemon that owns `/api/settings/hotkey`) writes
 * `config/app/hotkey.json` and only falls back to the legacy flat
 * `config/hotkey.json`. Reading just the flat path meant the launcher never saw
 * a saved combo and reset to the default on every start.
 */
function hotkeyConfigPaths(root: string): string[] {
  return [
    path.join(root, "config", "app", "hotkey.json"),
    path.join(root, "config", "hotkey.json"),
  ];
}

export function readHotkey(root: string): string {
  for (const file of hotkeyConfigPaths(root)) {
    try {
      const raw = fs.readFileSync(file, "utf8");
      const value = JSON.parse(raw) as { combo?: unknown };
      if (typeof value.combo === "string" && value.combo.trim().length > 0) {
        return value.combo.trim();
      }
    } catch {
      // Missing or corrupt config falls through to the next candidate.
    }
  }
  // Same product default as `lunac-core::hotkey::DEFAULT_HOTKEY`. `Alt+Space`
  // must not be used here: it opens the window system menu and usually cannot
  // be registered at all.
  return "Ctrl+Alt+Space";
}

/** Persist the combo the same way `lunac-core` does (temp file + rename). */
export function writeHotkey(root: string, combo: string): void {
  const file = hotkeyConfigPaths(root)[0];
  try {
    fs.mkdirSync(path.dirname(file), { recursive: true });
    const tmp = `${file}.tmp`;
    fs.writeFileSync(tmp, JSON.stringify({ combo }), "utf8");
    fs.renameSync(tmp, file);
  } catch (error) {
    console.warn(`persist hotkey failed: ${String(error)}`);
  }
}

export function resolveAssetIcon(filename: string): Electron.NativeImage {
  const candidates = [
    path.join(process.resourcesPath ?? "", "assets", filename),
    path.join(app.getAppPath(), "assets", filename),
    path.join(__dirname, "../../../assets", filename),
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

export function createPool(): WindowPool {
  const preload = path.join(__dirname, "../../preload/index.js");
  const windowIcon = resolveAssetIcon(process.platform === "win32" ? "app_icon.ico" : "tray_icon.png");
  return new WindowPool({
    isQuitting: () => bootState.quitting,
    // 彻底解耦「窗口隐藏」与「中断任务」：用户暂时隐藏/关闭 AI 插件窗口时，
    // 让 daemon 与 core-agent（及后台命令）继续在后台稳定执行，不再强杀；
    // 只有整个应用真正退出（before-quit）时才调 interruptActiveSessionsNow()。
    onHidden: (kind: WindowKind) => {
      if (kind === "music") {
        // 关闭音乐窗口只收起界面，后台播放由 Rust daemon 继续；
        // 整应用退出时由 before-quit 停播，控制中心也可随时一键停播。
        // The standalone playlist window must never outlive the music window.
        bootState.pool?.hide("music-queue");
      }
    },
    // Batch P2: L1 idle auto-reclaim guard. Chat must never lose its renderer
    // while an agent turn is still streaming; the pool retries after another
    // TTL. Music playback & auto-advance live in the Rust daemon, so its
    // hidden renderer can be reclaimed safely.
    canDestroy: (kind: WindowKind) => {
      if (kind === "chat") {
        return agentBusy().then((busy) => !busy);
      }
      return true;
    },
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
        const parent = bootState.pool?.get("music");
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
      // 彻底禁止拖拽外部文件（如 .docx / .zip / .pdf）触发 Electron 原生 file:// 导航或白屏新窗。
      window.webContents.setWindowOpenHandler(() => ({ action: "deny" }));
      window.webContents.on("will-navigate", (event, targetUrl) => {
        const devUrl = process.env.VITE_DEV_SERVER_URL;
        const allowedDev = devUrl && targetUrl.startsWith(devUrl);
        const isAppEntry =
          targetUrl.startsWith("file://") &&
          targetUrl.toLowerCase().replace(/\\/g, "/").includes("/index.html");
        if (!allowedDev && !isAppEntry) {
          event.preventDefault();
        }
      });
      // R3: remember which plugin this renderer belongs to before it can crash.
      const contentsId = window.webContents.id;
      windowKinds.set(contentsId, kind);
      window.on("closed", () => windowKinds.delete(contentsId));
      // Batch P2: minimize / restore are visibility transitions too; push them
      // so renderer polling and CSS animations pause/resume immediately.
      window.on("minimize", () => bootState.pool?.notifyVisibility(kind, false));
      window.on("restore", () => bootState.pool?.notifyVisibility(kind, true));
      // Item 3: focusing another application dismisses the launcher into the
      // tray. Plugin / app / file launches hide it explicitly from the renderer.
      if (kind === "launcher") {
        window.on("blur", () => {
          bootState.pool?.hide("launcher");
        });
      }
      const renderer = process.env.VITE_DEV_SERVER_URL;
      if (renderer) {
        void window.loadURL(renderer);
      } else {
        // 包 2: 优先加载 `cache/hot-renderer` 里校验通过的热切版本，
        // 任何异常都会回退到 `app.asar` 内置副本（见 hotUpdate.ts）。
        void window.loadFile(activeRendererEntry());
      }
      return window as unknown as WindowLike;
    },
  });
}

/** `app.asar` 内置的渲染入口：热切不可用时的永远兵。 */
export function rendererBundleEntry(): string {
  return path.join(__dirname, "../../renderer/index.html");
}

/** 新窗口应该加载的入口：已生效的热切版本，否则内置副本。 */
export function activeRendererEntry(): string {
  return bootState.hotUpdate?.activeEntry ?? rendererBundleEntry();
}

/** 让所有窗口重新加载指定的 `index.html`（热切生效）。 */
export function reloadRenderers(entry: string): void {
  if (process.env.VITE_DEV_SERVER_URL) {
    return;
  }
  for (const win of BrowserWindow.getAllWindows()) {
    if (!win.isDestroyed()) {
      void win.loadFile(entry);
    }
  }
}
