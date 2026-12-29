/**
 * Pet window host: controller creation, pet routes and the pet context menu.
 */
import { app, BrowserWindow, desktopCapturer, Menu, screen } from "electron";
import fs from "node:fs";
import path from "node:path";
import { PetWindowController, adaptPetBrowserWindow, resolvePetHostPath } from "../petWindow";
import { clipboardStagingDir } from "../clipboardStaging";
import { type ChatPrefillPayload } from "../prefill";
import { windowKinds } from "./crashBridge";
import {
  PetLiveState,
  broadcastPetState,
  hidePetByUser,
  openPetChat,
  publishPetState,
  stopPetSession,
} from "./petState";
import { sanitizePetConfig } from "./petConfig";
import { startPetProactiveDrain } from "./petProactive";
import { resolveRoot } from "./rootPath";
import { deliverPrefillTo } from "./prefillBridge";
import { bootState } from "./state";


export function watchPetDisplayChanges(): void {
  const refresh = (): void => {
    bootState.petController?.setWorkArea(screen.getPrimaryDisplay().workArea);
  };
  screen.on("display-added", refresh);
  screen.on("display-removed", refresh);
  screen.on("display-metrics-changed", refresh);
}

export function getPetController(): PetWindowController {
  if (bootState.petController) {
    return bootState.petController;
  }
  const preload = path.join(__dirname, "../../preload/index.js");
  const hostPath = resolvePetHostPath(app.getAppPath(), process.resourcesPath ?? "");
  bootState.petController = new PetWindowController({
    createWindow: (options) => {
      const window = new BrowserWindow(options);
      bootState.petRawWindow = window;
      window.on("closed", () => {
        if (bootState.petRawWindow === window) {
          bootState.petRawWindow = null;
        }
      });
      // `--lunac-window-kind=pet` travels as a BrowserWindow switch so the
      // preload can report `window.lunac.windowKind === "pet"` before the
      // page loads.
      window.webContents.setWindowOpenHandler(() => ({ action: "deny" }));
      const contentsId = window.webContents.id;
      windowKinds.set(contentsId, "pet");
      window.on("closed", () => windowKinds.delete(contentsId));
      // `BrowserWindow` has no `executeJavaScript` / `did-finish-load`; the
      // adapter forwards those to `webContents` so config pushes reach the page.
      return adaptPetBrowserWindow(window);
    },
    hostPath: hostPath ?? path.join(app.getAppPath(), "pet", "host.html"),
    preload,
    workArea: screen.getPrimaryDisplay().workArea,
    initialConfig: { clickThrough: false, topmost: true, visible: true },
    onClosed: () => {
      // 新窗口在重建（崩溃自愈）路径上时 `isOpen` 已为真，不算「用户隐藏」。
      if (bootState.petController?.isOpen) {
        return;
      }
      publishPetState({ visible: false }, false);
      // Slice B2：同步桌宠可见态给 Rust 低功耗感知线程（隐藏即停手，零误触）。
      void postPetRoute("/api/pet/proactive/visibility", { visible: false });
      void stopPetSession();
    },
    onHostAction: (action) => {
      if (action.type === "context-menu") {
        showPetContextMenu();
        return;
      }
      if (action.type === "open-console") {
        bootState.pool?.open("pet-console");
        return;
      }
      if (action.type === "chat-open") {
        openPetChat();
        return;
      }
      if (action.type === "skydive-look-screen") {
        void runPetLookScreen();
        return;
      }
      if (action.type === "voice-mute-toggle") {
        void togglePetVoiceMute();
        return;
      }
      if (action.type === "hide-pet") {
        hidePetByUser();
        return;
      }
      // 环形菜单 / 热键切穿透：控制器已更新内存配置与穿透态，这里负责落盘并刷新状态。
      if (action.type === "through") {
        const value = action.value === true;
        if (action.persist !== false) {
          void postPetConfig({ clickThrough: value }).catch(() => undefined);
        }
        // 控制台 / 右键菜单状态同步（右键菜单每次弹出都按 currentConfig 现算）。
        broadcastPetState();
        return;
      }
      // Pet V5：`host.html` 滚轮缩放 / Alt 拖拽挪模型结束后自己已经回写
      // `POST /api/pet/config`，这里只负责把同一份值同步给控制台。
      if (action.type === "transform-commit" && action.payload) {
        const next = sanitizePetConfig(action.payload);
        const fields: Partial<PetLiveState> = {};
        for (const key of ["scale", "rotation", "offsetX", "offsetY"] as const) {
          if (next[key] !== undefined) {
            fields[key] = next[key];
          }
        }
        publishPetState(fields, false);
        return;
      }
      if (action.type === "bounds-commit" && action.bounds) {
        const bounds = action.bounds;
        const snapshot = {
          winX: Math.round(bounds.x),
          winY: Math.round(bounds.y),
          winW: Math.round(bounds.width),
          winH: Math.round(bounds.height),
        };
        // 切片 1：只静默更新内存 + `POST /api/pet/config` 落盘。绝不回头调
        // `setBounds()` 或给显示窗推完整 `config` —— 拖动 / 缩放松手时那样做
        // 会把 Live2D 打回重绘，窗口就快速闪回。
        publishPetState(snapshot, false);
        void postPetConfig({ ...snapshot }).catch(() => undefined);
        return;
      }
      if (action.type === "voice-request") {
        const route =
          action.action === "service" ? "/api/pet/voice/service" : "/api/pet/voice";
        void postPetRoute(route, action.payload ?? {});
        return;
      }
      if (action.type === "voice-download") {
        void postPetRoute("/api/market/install-deps", { id: "pet" });
      }
    },
  });
  // Batch A：桌宠控制器建好就把主动搭话的投递轮询挂上（smoke 模式不计时）。
  startPetProactiveDrain();
  return bootState.petController;
}

export async function postPetRoute(route: string, payload: Record<string, unknown>): Promise<void> {
  const handshake = bootState.daemon?.handshake ?? null;
  if (!handshake) {
    return;
  }
  try {
    await fetch(`http://127.0.0.1:${handshake.port}${route}`, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${handshake.token}`,
      },
      body: JSON.stringify(payload),
    });
  } catch {
    // Daemon restarting: nothing to persist.
  }
}

/**
 * 环形菜单「静音」：先读权威 `/api/pet/voice` 的当前 `enabled` 再取反落盘。
 * 以前硬编码 `{ enabled: false }`，点第二次还是继续静音 —— 永远取消不了静音。
 */
async function togglePetVoiceMute(): Promise<void> {
  const handshake = bootState.daemon?.handshake ?? null;
  if (!handshake) {
    return;
  }
  let currentEnabled = true;
  try {
    const response = await fetch(`http://127.0.0.1:${handshake.port}/api/pet/voice`, {
      headers: { Authorization: `Bearer ${handshake.token}` },
    });
    if (response.ok) {
      const payload = (await response.json()) as {
        status?: { enabled?: unknown };
        voice?: { enabled?: unknown };
      } | null;
      const read = payload?.status?.enabled ?? payload?.voice?.enabled;
      if (typeof read === "boolean") {
        currentEnabled = read;
      }
    }
  } catch {
    // daemon 重启中：按「当前启用」处理，下面取反后落到静音。
  }
  await postPetRoute("/api/pet/voice", { enabled: !currentEnabled });
}

/** Persists geometry / config through the daemon (single source of truth). */
export async function postPetConfig(patch: Record<string, unknown>): Promise<void> {
  const handshake = bootState.daemon?.handshake ?? null;
  if (!handshake) {
    return;
  }
  try {
    await fetch(`http://127.0.0.1:${handshake.port}/api/pet/config`, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: `Bearer ${handshake.token}`,
      },
      body: JSON.stringify(patch),
    });
  } catch {
    // Daemon restarting: the geometry stays in the in-memory controller.
  }
}

/**
 * Pet V5：截取主屏并落盘成 `cache/media/clipboard/pet-screen-<ts>.png`。
 * 这张 PNG 的绝对路径会随 `lunac:chat-prefill` 一起送进 AI 插件输入框。
 */
async function capturePetScreen(): Promise<string | null> {
  try {
    const sources = await desktopCapturer.getSources({
      types: ["screen"],
      thumbnailSize: { width: 1600, height: 900 },
    });
    const primaryId = String(screen.getPrimaryDisplay().id);
    const source = sources.find((item) => item.display_id === primaryId) ?? sources[0];
    if (!source || source.thumbnail.isEmpty()) {
      return null;
    }
    const dir = clipboardStagingDir(resolveRoot());
    fs.mkdirSync(dir, { recursive: true });
    const target = path.join(dir, `pet-screen-${Date.now()}.png`);
    fs.writeFileSync(target, source.thumbnail.toPNG());
    return target;
  } catch {
    return null;
  }
}

/** 轮盘 / 桌宠「看屏幕」：截屏 → 打开 AI 插件 → 预填截图路径与提示词 → 桌宠旁白确认。 */
async function runPetLookScreen(): Promise<void> {
  const shot = await capturePetScreen();
  bootState.pool?.open("chat");
  if (shot) {
    const payload: ChatPrefillPayload = {
      text: "请结合这张当前屏幕截图，帮我看看屏幕上正在处理的内容并给出建议",
      files: [shot],
    };
    bootState.pendingChatPrefill = deliverPrefillTo("chat", "lunac:chat-prefill", payload)
      ? null
      : payload;
    bootState.petController?.dispatch({ type: "say", text: "截屏好了，已经在 AI 助手里了。" });
    return;
  }
  bootState.petController?.dispatch({ type: "say", text: "这次没截到屏幕，稍后再试一次。" });
}

/** Native dark context menu for the transparent pet window. */
function showPetContextMenu(): void {
  if (bootState.petContextMenuOpen || !bootState.petController) {
    return;
  }
  bootState.petContextMenuOpen = true;
  // Defer past the `console-message` callback so the renderer/IPC stack has
  // unwound before the modal Win32 menu loop starts (sync `popup()` there
  // re-entered the loop and crashed the transparent WebGL pet window).
  setImmediate(() => {
    const controller = bootState.petController;
    if (!controller) {
      bootState.petContextMenuOpen = false;
      return;
    }
    const owner =
      bootState.petRawWindow && !bootState.petRawWindow.isDestroyed() ? bootState.petRawWindow : null;
    try {
      const config = controller.currentConfig;
      const menu = Menu.buildFromTemplate([
        { label: "打开控制台", click: () => bootState.pool?.open("pet-console") },
        {
          label: config.clickThrough === true ? "关闭鼠标穿透" : "开启鼠标穿透",
          click: () => {
            const next = controller.updateConfig({
              clickThrough: config.clickThrough !== true,
            });
            void postPetConfig({ clickThrough: next.clickThrough === true });
          },
        },
        {
          label: config.topmost === false ? "置顶显示" : "取消置顶",
          click: () => {
            const next = controller.updateConfig({ topmost: config.topmost === false });
            void postPetConfig({ topmost: next.topmost !== false });
          },
        },
        { label: "打开对话", click: () => openPetChat() },
        { type: "separator" },
        { label: "隐藏桌宠", click: () => hidePetByUser() },
      ]);
      menu.popup({
        ...(owner ? { window: owner } : {}),
        callback: () => {
          bootState.petContextMenuOpen = false;
        },
      });
    } catch (error) {
      console.warn("[pet] context menu popup failed:", error);
      bootState.petContextMenuOpen = false;
    }
  });
}
