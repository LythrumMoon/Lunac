import type { BrowserWindowConstructorOptions } from "electron";

import type { WindowKind } from "./windowPoolLifecycle";

/** v2 reference AI window size before per-display clamping. */
export const CHAT_WINDOW_SIZE = { width: 2000, height: 1150 } as const;

/** Music player default size: tuned for a 2560x1440 display. Displays with a
    smaller work area clamp it down (see `lunac:resize-music-window`). */
export const MUSIC_WINDOW_SIZE = { width: 1800, height: 1000 } as const;

export interface WorkAreaLike {
  width: number;
  height: number;
}

/** Keep the AI window inside 92% of the current display's work area. */
export function clampChatWindowSize(
  size: { width: number; height: number },
  workArea: WorkAreaLike,
): { width: number; height: number } {
  const maxWidth = Math.max(640, Math.floor(workArea.width * 0.92));
  const maxHeight = Math.max(480, Math.floor(workArea.height * 0.92));
  return {
    width: Math.min(size.width, maxWidth),
    height: Math.min(size.height, maxHeight),
  };
}

export function windowOptions(
  kind: WindowKind,
  preload: string,
): BrowserWindowConstructorOptions {
  const transparent = kind === "launcher" || kind === "pet";
  const size = {
    launcher: { width: 680, height: 400 },
    chat: CHAT_WINDOW_SIZE,
    settings: { width: 1200, height: 820 },
    "theme-editor": { width: 920, height: 620 },
    pet: { width: 360, height: 520 },
    // Slice P1：控制台默认窗口从 960×680 放大到 1120×760（多出的竖向空间
    // 留给 Live2D 预览 + 参数 / 皮肤面板，不再挤成一条缝）。
    "pet-console": { width: 1120, height: 760 },
    preview: { width: 1180, height: 780 },
    music: MUSIC_WINDOW_SIZE,
    "music-queue": { width: 320, height: 420 },
  } as const;
  const dimensions = size[kind as keyof typeof size] ?? { width: 960, height: 720 };
  return {
    ...dimensions,
    ...(kind === "theme-editor"
      ? { minWidth: 760, minHeight: 520 }
      : kind === "launcher"
        ? { minWidth: 560, minHeight: 280 }
        // Slice P1：下限跟着默认尺寸一起放宽，保证放大后的控制台还能缩回可用尺寸。
        : kind === "pet-console"
          ? { minWidth: 980, minHeight: 680 }
          : {}),
    show: false,
    frame: false,
    // Bug 1: the launcher lives in the tray, never in the taskbar.
    skipTaskbar: kind === "launcher",
    transparent,
    backgroundColor: transparent ? "#00000000" : "#1A1B1E",
    roundedCorners: !transparent,
    // Transparent frameless windows must not ask DWM for a native shadow: on
    // Windows 11 the shadow backing rectangle intermittently paints dark across
    // the transparent 56px mascot strip of the launcher on resize / focus.
    hasShadow: !transparent,
    resizable: true,
    webPreferences: {
      preload,
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: false,
      // Batch P1/P2：窗口隐藏 / 最小化时由 Chromium 节流后台定时器；L0 常驻
      // Launcher 隐藏时也保持 backgroundThrottling，避免后台空转。
      backgroundThrottling: true,
      // 方案 B：Computer Use 网页通道直接内嵌原生 <webview> 渲染真实网页。
      // 只有承载预览面板的窗口需要这个开关；宠物窗 / 通知窗保持关闭。
      webviewTag: kind === "chat" || kind === "preview",
      additionalArguments: [`--lunac-window-kind=${kind}`],
    },
  };
}
