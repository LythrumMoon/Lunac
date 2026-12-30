/**
 * Window IPC: pool creation, window actions, launcher sizing, prefills.
 */
import { BrowserWindow, ipcMain, screen } from "electron";
import { ChatWindowExpansion } from "../windowExpansion";
import {
  normalizeChatPrefill,
  normalizeToolboxPrefill,
  type ChatPrefillPayload,
  type ToolboxPrefillPayload,
} from "../prefill";
import { MUSIC_WINDOW_SIZE, type WindowKind } from "../windowPool";
import { miniPlayerSize } from "../../shared/musicLayout";
import { AUDIO_ENGINE_WINDOW_KINDS, createPool, isWindowKind } from "./windowFactory";
import { ensureAudioEngine } from "./audioEngineBridge";
import { ensurePetWindowForConsole, hidePetByUser, openPetWindow } from "./petState";
import { deliverPrefillTo } from "./prefillBridge";
import { bootState } from "./state";

export function registerWindowIpcHandlers(_root: string): void {
  bootState.pool = createPool();
  const chatExpansion = new ChatWindowExpansion({
    workAreaFor: (bounds) => screen.getDisplayMatching(bounds).workArea,
  });
  ipcMain.handle(
    "lunac:expand-chat-window",
    (_event, _expanded: boolean): boolean => {
      const win = bootState.pool?.get("chat") as BrowserWindow | undefined;
      if (!win || win.isDestroyed()) {
        chatExpansion.reset();
        return false;
      }
      /**
       * F2：切换预览工作区时**不再**撑大 / 收回外层 BrowserWindow 的宽度。
       * 以前开预览就把 AI 窗口横向撑开 420px、关预览又缩回去，窗口宽度来回
       * 跳；现在窗口保持用户自己的尺寸（用户拖过的大小原样尊重），Chat | Preview
       * 直接在窗口内部按记忆的分栏比例切分。
       *
       * 保留这个通道与 `chatExpansion.reset()`：老 renderer / 旧版插件还会发，
       * 收到就只清掉基线，绝不动 `setBounds`。
       */
      chatExpansion.reset();
      return false;
    },
  );
  ipcMain.handle(
    "lunac:window-minimize",
    (_event, kind: string): boolean => {
      const win = bootState.pool?.get(kind as WindowKind) as BrowserWindow | undefined;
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
      const win = bootState.pool?.get(kind as WindowKind) as BrowserWindow | undefined;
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
      const win = bootState.pool?.get(kind as WindowKind) as BrowserWindow | undefined;
      return win && !win.isDestroyed() ? win.isAlwaysOnTop() : false;
    },
  );
  ipcMain.handle(
    "lunac:window",
    (_event, action: string, kind: string): boolean => {
      if (!bootState.pool || !isWindowKind(kind)) {
        return false;
      }
      if (action === "open") {
        if (AUDIO_ENGINE_WINDOW_KINDS.has(kind)) {
          // D3: 音乐 / 调音插件按需拉起音频引擎（缺文件则静默回退）。
          void ensureAudioEngine();
        }
        // "pet" is the transparent Live2D display window, "pet-console" is its
        // settings window; only the former bypasses the pooled renderer.
        if (kind === "pet") {
          openPetWindow();
        } else {
          bootState.pool.open(kind);
          if (kind === "pet-console") {
            ensurePetWindowForConsole();
          }
        }
      } else if (action === "close") {
        if (kind === "pet") {
          hidePetByUser();
        } else {
          bootState.pool.hide(kind);
        }
        // 修复 2.7-A：`pool.hide("chat")` 已经通过 `onHidden` 把进行中的会话
        // 落盘成 `interrupted`，这里不再重复触发。
        // 音乐窗口的从属队列窗隐藏同样已经在 `onHidden` 里做完了。
      } else if (action === "toggle") {
        // 只在「即将显示」时拉起：收起窗口不该听起来像又要开音乐。
        if (AUDIO_ENGINE_WINDOW_KINDS.has(kind) && !bootState.pool.get(kind)?.isVisible()) {
          void ensureAudioEngine();
        }
        if (kind === "pet") {
          if (bootState.petController?.isOpen) {
            hidePetByUser();
          } else {
            openPetWindow();
          }
        } else {
          bootState.pool.toggle(kind);
          // toggle 在「窗口已可见」时是收起，不能把显示窗跟着拉起来。
          if (kind === "pet-console" && bootState.pool.get(kind)?.isVisible()) {
            ensurePetWindowForConsole();
          }
        }
      } else {
        return false;
      }
      return true;
    },
  );
  ipcMain.handle(
    "lunac:hide-launcher",
    (): boolean => {
      if (!bootState.pool || !bootState.pool.has("launcher")) {
        return false;
      }
      // Item 3: hide-to-tray, never destroy, so the next hotkey is instant.
      bootState.pool.hide("launcher");
      return true;
    },
  );
  ipcMain.handle(
    "lunac:resize-launcher",
    (_event, rawHeight: number, rawWidth?: number): boolean => {
      const win = bootState.pool?.get("launcher") as BrowserWindow | undefined;
      if (!win || win.isDestroyed()) {
        return false;
      }
      const maxLauncherH = Math.min(860, Math.max(680, screen.getPrimaryDisplay().workArea.height - 40));
      const clampedH = Math.max(68, Math.min(maxLauncherH, Math.round(Number(rawHeight) || 68)));
      // Batch 6（Launcher-1）：「设置 → 风格 → 界面大小」允许 560..1400，
      // 主进程的下限跟着放到 560、上限与 SETTINGS_WIDTH_MAX 对齐到 1400，
      // 否则用户选/拖出来的宽度会被这里悄悄夹回 960。
      const clampedW = Math.max(560, Math.min(1400, Math.round(Number(rawWidth) || 680)));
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
  /**
   * 模块 5：Launcher → AI 插件 / 工具箱 的一次性预填直传。
   *
   * Launcher 与 Chat 是两个独立的 BrowserWindow，渲染层的
   * `window.dispatchEvent(new CustomEvent(...))` 跨不了窗口。主进程在这里
   * 暂存一份待消费载荷：目标窗口已就绪时立即 `webContents.send`；冷启动时
   * 留在暂存区，由目标窗口挂载后调用 `consume*` 拉取并消费一次。
   */
  ipcMain.handle("lunac:chat-prefill-handoff", (_event, raw?: unknown): boolean => {
    const payload = normalizeChatPrefill(raw);
    if (!payload) {
      return false;
    }
    bootState.pendingChatPrefill = deliverPrefillTo("chat", "lunac:chat-prefill", payload)
      ? null
      : payload;
    return true;
  });
  ipcMain.handle("lunac:chat-prefill-consume", (): ChatPrefillPayload | null => {
    const payload = bootState.pendingChatPrefill;
    bootState.pendingChatPrefill = null;
    return payload;
  });
  ipcMain.handle("lunac:toolbox-prefill-handoff", (_event, raw?: unknown): boolean => {
    const payload = normalizeToolboxPrefill(raw);
    if (!payload) {
      return false;
    }
    bootState.pendingToolboxPrefill = deliverPrefillTo(
      "plugin:toolbox",
      "lunac:toolbox-prefill",
      payload,
    )
      ? null
      : payload;
    return true;
  });
  ipcMain.handle("lunac:toolbox-prefill-consume", (): ToolboxPrefillPayload | null => {
    const payload = bootState.pendingToolboxPrefill;
    bootState.pendingToolboxPrefill = null;
    return payload;
  });
  ipcMain.handle(
    "lunac:resize-music-window",
    (_event, mini: boolean): boolean => {
      const win = bootState.pool?.get("music") as BrowserWindow | undefined;
      if (!win || win.isDestroyed()) {
        return false;
      }
      if (!mini) {
        bootState.pool?.hide("music-queue");
      }
      const display = screen.getDisplayMatching(win.getBounds());
      const size = mini ? miniPlayerSize(display.workAreaSize) : MUSIC_WINDOW_SIZE;
      win.setContentSize(
        Math.min(size.width, display.workAreaSize.width),
        Math.min(size.height, display.workAreaSize.height),
      );
      return true;
    },
  );
}
