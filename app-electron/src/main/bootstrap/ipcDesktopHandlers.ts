/**
 * Desktop IPC: reveal in folder, external URLs, collab overlay, hotkeys, screenshots, preview tabs.
 */
import { BrowserWindow, globalShortcut, ipcMain, shell } from "electron";
import fs from "node:fs";
import path from "node:path";
import { type ScreenshotMode, type ScreenshotSavedPayload } from "../screenshotOverlay";
import { getCollabOverlay } from "./collabBridge";
import { launchFromHotkey } from "./trayBridge";
import { writeHotkey } from "./windowFactory";
import { getScreenshotOverlay, shotAccelerators, writeShotHotkeys } from "./screenshotBridge";
import { getDetachedPreviews } from "./detachedPreviewHost";
import { bootState } from "./state";

export function registerDesktopIpcHandlers(root: string): void {
  // 预览区「在文件夹中显示」：走 Electron 原生的 `shell.showItemInFolder`
  // （Windows 底层是 `SHOpenFolderAndSelectItems`），100% 精准选中目标文件。
  // 后端 `fs_reveal` 直接给 `explorer.exe` 拼 `/select,` 参数时，带空格 / 中文 /
  // `+` 号的路径会被拆参数、窗口回落到「文档（Documents）」目录。
  ipcMain.handle("lunac:reveal-in-folder", (_event, rawPath?: unknown): boolean => {
    if (typeof rawPath !== "string") {
      return false;
    }
    const trimmed = rawPath.trim().replace(/^"|"$/g, "");
    if (!trimmed) {
      return false;
    }
    try {
      const resolved = path.resolve(trimmed);
      if (!fs.existsSync(resolved)) {
        return false;
      }
      shell.showItemInFolder(resolved);
      return true;
    } catch {
      return false;
    }
  });
  // P1.1：URL 标签页与对话流链接的「在系统浏览器打开」。renderer 侧的
  // `window.open` 会被 `setWindowOpenHandler` 一律拒绝，所以外链只走这里，
  // 并且只放行 http / https —— `file:` / `javascript:` / `data:` 直接拒绝。
  ipcMain.handle("lunac:open-external-url", async (_event, rawUrl?: unknown): Promise<boolean> => {
    if (typeof rawUrl !== "string") {
      return false;
    }
    let parsed: URL;
    try {
      parsed = new URL(rawUrl.trim());
    } catch {
      return false;
    }
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      return false;
    }
    try {
      await shell.openExternal(parsed.toString());
      return true;
    } catch {
      return false;
    }
  });
  // Phase 8 overlay channel: showing a highlight is what first creates the
  // transparent window, so an unused feature costs 0 GPU.
  ipcMain.handle("lunac:collab-overlay-highlight", (_event, request?: unknown): boolean => {
    if (!request || typeof request !== "object") {
      return false;
    }
    const source = request as {
      rect?: { x?: number; y?: number; width?: number; height?: number };
      coordSpace?: "physical" | "dip";
      durationMs?: number;
      label?: string;
      windowInfo?: { processName?: string; title?: string };
    };
    const rect = source.rect;
    if (
      !rect ||
      typeof rect.x !== "number" ||
      typeof rect.y !== "number" ||
      typeof rect.width !== "number" ||
      typeof rect.height !== "number"
    ) {
      return false;
    }
    return getCollabOverlay().showHighlight({
      rect: { x: rect.x, y: rect.y, width: rect.width, height: rect.height },
      coordSpace: source.coordSpace,
      durationMs: typeof source.durationMs === "number" ? source.durationMs : undefined,
      label: typeof source.label === "string" ? source.label : undefined,
      windowInfo: source.windowInfo,
    }).shown;
  });
  ipcMain.handle("lunac:collab-overlay-clear", (): boolean => {
    bootState.collabOverlay?.clear();
    return true;
  });
  ipcMain.handle("lunac:collab-overlay-emergency-stop", (): boolean => {
    return bootState.collabOverlay?.triggerEmergencyStop("manual") ?? false;
  });
  // `host.html` posts chatbar events through the preload bridge; only the live
  // display window has that preload, so the sender is not re-checked here.
  ipcMain.on("lunac:pet-host-event", (_event, message?: unknown): void => {
    bootState.petController?.handleHostEvent(message);
  });
  ipcMain.handle("lunac:register-hotkey", (_event, combo: string): boolean => {
    const trimmed = String(combo || "").trim();
    if (!trimmed) {
      return false;
    }
    // Remember the live combo so a rejected new one can be restored instead of
    // leaving the launcher with no hotkey at all.
    const previous = bootState.registeredHotkey;
    // Batch 14: unregister ONLY this old combo. Calling `unregisterAll()` here
    // would also wipe the four screenshot hotkeys, so changing the launcher
    // combo would silently break screenshot hotkeys. Only `will-quit` may clear
    // everything.
    if (previous && previous !== trimmed) {
      globalShortcut.unregister(previous);
    }
    if (globalShortcut.register(trimmed, launchFromHotkey)) {
      bootState.registeredHotkey = trimmed;
      // `lunac-core` also writes this, but persisting here keeps the two hosts
      // (daemon running / daemon down) from disagreeing about the saved combo.
      writeHotkey(root, trimmed);
      return true;
    }
    if (previous && previous !== trimmed) {
      if (globalShortcut.register(previous, launchFromHotkey)) {
        bootState.registeredHotkey = previous;
      }
    }
    console.warn(`global hotkey registration failed: ${trimmed}`);
    return false;
  });
  // Batch 14: self-built screenshot overlay (desktopCapturer frame + in-place
  // annotation toolbar + 2s preview popup), no system screenshot shell.
  ipcMain.handle(
    "lunac:screenshot-start",
    async (
      _event,
      payload?: { mode?: unknown; saveDir?: unknown },
    ): Promise<{ ok: boolean; error?: string }> => {
      const mode = String(payload?.mode ?? "region") as ScreenshotMode;
      if (!["region", "fullscreen", "window", "delayed"].includes(mode)) {
        return { ok: false, error: "unknown screenshot mode" };
      }
      const saveDir = typeof payload?.saveDir === "string" ? payload.saveDir : undefined;
      const result = await getScreenshotOverlay().start(mode, saveDir);
      // Overlay modes persist later, on confirm (`lunac:screenshot-saved`).
      return { ok: result.ok, error: result.error };
    },
  );
  ipcMain.handle("lunac:screenshot-last-saved", (): ScreenshotSavedPayload | null => {
    return bootState.screenshotOverlay?.lastSaved ?? null;
  });
  // Confirm / cancel from the overlay page (forwarded by the preload bridge).
  ipcMain.handle(
    "lunac:screenshot-overlay-commit",
    async (
      _event,
      payload?: {
        dataUrl?: unknown;
        width?: unknown;
        height?: unknown;
        ocr?: unknown;
        action?: unknown;
      },
    ): Promise<{ ok: boolean; path?: string }> => {
      if (!payload || typeof payload.dataUrl !== "string") {
        return { ok: false };
      }
      const saved = await getScreenshotOverlay().commitOverlay({
        dataUrl: payload.dataUrl,
        width: Number(payload.width ?? 0),
        height: Number(payload.height ?? 0),
        ocr: payload.ocr === true,
        // Wave 4A：`pin` = 贴图（置顶浮窗），其余走常规落盘。
        action: typeof payload.action === "string" ? payload.action : undefined,
      });
      return saved ? { ok: true, path: saved.path } : { ok: false };
    },
  );
  ipcMain.handle("lunac:screenshot-overlay-cancel", (): boolean => {
    bootState.screenshotOverlay?.cancelOverlay();
    return true;
  });
  // F4: browser-style tear-out of a preview tab into its own dark window.
  ipcMain.handle("preview:detach-tab", (_event, payload?: unknown): boolean => {
    return getDetachedPreviews().open(payload);
  });
  ipcMain.handle("preview:reattach-tab", (_event, payload?: unknown): boolean => {
    return getDetachedPreviews().reattach(payload);
  });
  // The detached window's own title bar (minimize / close): no WindowPool entry
  // exists for it, so resolve it from the sender instead of a kind lookup.
  ipcMain.handle(
    "preview:detached-window-action",
    (event, action?: unknown): boolean => {
      const win = BrowserWindow.fromWebContents(event.sender);
      if (!win || win.isDestroyed()) {
        return false;
      }
      if (action === "minimize") {
        win.minimize();
        return true;
      }
      if (action === "close") {
        win.destroy();
        return true;
      }
      if (action === "hide") {
        win.hide();
        return true;
      }
      return false;
    },
  );
  /**
   * Batch 14: sync the four screenshot global hotkeys.
   *
   * Only the previously recorded screenshot accelerators are unregistered (the
   * launcher hotkey is never touched); each new one registers on its own mode.
   * Per-mode errors are returned so the hotkey dialog can show them.
   */
  ipcMain.handle(
    "lunac:shot-hotkeys-sync",
    (
      _event,
      payload?: Partial<Record<ScreenshotMode, unknown>>,
    ): { ok: boolean; errors: Record<string, string> } => {
      const requested: Partial<Record<ScreenshotMode, string>> = {};
      for (const mode of ["region", "fullscreen", "window", "delayed"] as const) {
        const value = payload?.[mode];
        if (typeof value === "string" && value.trim()) {
          requested[mode] = value.trim();
        }
      }
      for (const accelerator of shotAccelerators.values()) {
        globalShortcut.unregister(accelerator);
      }
      shotAccelerators.clear();
      const errors: Record<string, string> = {};
      const accepted: Partial<Record<ScreenshotMode, string>> = {};
      for (const mode of ["region", "fullscreen", "window", "delayed"] as const) {
        const accelerator = requested[mode];
        if (!accelerator) {
          continue;
        }
        const registered = globalShortcut.register(accelerator, () => {
          void getScreenshotOverlay()
            .start(mode)
            .catch((error: unknown) => console.warn(`shot hotkey failed: ${String(error)}`));
        });
        if (!registered) {
          errors[mode] = `快捷键 ${accelerator} 已被占用或格式无效，请换一个组合`;
          continue;
        }
        shotAccelerators.set(mode, accelerator);
        accepted[mode] = accelerator;
      }
      if (Object.keys(errors).length === 0) {
        writeShotHotkeys(root, {
          region: accepted.region ?? "",
          fullscreen: accepted.fullscreen ?? "",
          window: accepted.window ?? "",
          delayed: accepted.delayed ?? "",
        });
      }
      return { ok: Object.keys(errors).length === 0, errors };
    },
  );
}
