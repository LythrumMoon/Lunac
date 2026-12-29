/**
 * Tray icon factory and the global-hotkey launcher entry point.
 */
import { app, Menu, Tray, type MenuItemConstructorOptions } from "electron";
import { toggleLauncher } from "../windowPool";
import { ensureAudioEngine } from "./audioEngineBridge";
import { resolveAssetIcon } from "./windowFactory";
import { ensurePetWindowForConsole, hidePetByUser, openPetWindow, publishPetState } from "./petState";
import { postPetConfig } from "./petWindowHost";
import { getScreenshotOverlay } from "./screenshotBridge";
import { restoreGlobalAudioNow } from "./sessionControl";
import { bootState } from "./state";
import { hotUpdateRestart } from "./updater";


/** The one callback every hotkey registration shares. */
export function launchFromHotkey(): void {
  if (bootState.pool) {
    toggleLauncher(bootState.pool);
  }
}

/** 桌宠显示窗此刻是否真的活着（隐藏后为 false）。 */
function petIsVisible(): boolean {
  return Boolean(bootState.petController?.isOpen);
}

/**
 * 托盘一键切穿透：控制器算出新值并立刻重算穿透 / 鼠标钩子，再广播给控制台
 * 并落盘 —— 穿透态下窗口点不到，这里是唯一的解穿透兜底入口。
 */
function togglePetClickThrough(): void {
  const controller = bootState.petController;
  if (!controller) {
    return;
  }
  const next = controller.currentConfig.clickThrough !== true;
  const config = controller.updateConfig({ clickThrough: next });
  publishPetState({ clickThrough: config.clickThrough === true }, false);
  void postPetConfig({ clickThrough: config.clickThrough === true }).catch(() => undefined);
}

/** 托盘菜单模板：一级保持精简，跳转类 / 兜底类收进二级子菜单。 */
function trayMenuTemplate(tray: Tray): MenuItemConstructorOptions[] {
  return [
    { label: "显示 Lunac", click: () => bootState.pool?.open("launcher") },
    {
      label: "快捷打开",
      submenu: [
        { label: "AI 助手", click: () => bootState.pool?.open("chat") },
        {
          label: "桌宠控制台",
          click: () => {
            bootState.pool?.open("pet-console");
            ensurePetWindowForConsole();
          },
        },
        {
          label: "音乐",
          click: () => {
            void ensureAudioEngine();
            bootState.pool?.open("plugin:music");
          },
        },
        {
          label: "调音",
          click: () => {
            void ensureAudioEngine();
            bootState.pool?.open("plugin:tuning");
          },
        },
        { label: "设置", click: () => bootState.pool?.open("settings") },
      ],
    },
    { type: "separator" },
    {
      label: petIsVisible() ? "隐藏宠物" : "显示宠物",
      click: () => {
        if (petIsVisible()) {
          hidePetByUser();
        } else {
          openPetWindow();
        }
        refreshTrayMenu(tray);
      },
    },
    {
      label: "切换桌宠鼠标穿透",
      click: () => {
        togglePetClickThrough();
        refreshTrayMenu(tray);
      },
    },
    { label: "区域截屏", click: () => void getScreenshotOverlay().start("region") },
    { type: "separator" },
    {
      label: "故障恢复",
      submenu: [{ label: "还原默认扬声器", click: () => restoreGlobalAudioNow() }],
    },
    {
      label: "重启 Lunac",
      // 与设置页「立即重启」同一条优雅重启链：停活跃会话 / 停播音乐并还原代理 /
      // daemon 平滑交接停桥 / 脱离换壳脚本重新拉起（无待替换产物时等价于直接重启）。
      click: () => void hotUpdateRestart.applyHotUpdateAndRestart(),
    },
    { label: "退出 Lunac", click: () => app.quit() },
  ];
}

/** 重算菜单（文案随桌宠显隐变化），并挂回托盘。 */
function refreshTrayMenu(tray: Tray): void {
  try {
    tray.setContextMenu(Menu.buildFromTemplate(trayMenuTemplate(tray)));
  } catch (error) {
    console.warn("[tray] rebuild context menu failed:", error);
  }
}

export function createTray(): Tray {
  const icon = resolveAssetIcon("tray_icon.png");
  const tray = new Tray(icon);
  tray.setToolTip("Lunac");
  refreshTrayMenu(tray);
  // 右键前先按当前真实状态重算一次文案（桌宠可能在显示窗自己的菜单里被隐藏）。
  tray.on("right-click", () => refreshTrayMenu(tray));
  tray.on("click", () => {
    if (bootState.pool) {
      toggleLauncher(bootState.pool);
    }
  });
  return tray;
}
