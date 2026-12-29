/**
 * System IPC: downloads, hot/self updates, clipboard, screenshots, previews, crash reports.
 */
import { app, BrowserWindow, dialog, ipcMain, session } from "electron";
import fs from "node:fs";
import path from "node:path";
import { type CrashPayload } from "../crashes";
import { HotUpdateCoordinator, type HotUpdateStatus } from "../hotUpdate";
import { pluginScopeForWindowKind } from "../../shared/crashScope";
import { readPendingExtensions } from "../paths";
import {
  detectSourceRepo,
  downloadSourceRepo,
  emptySelfUpdateSnapshot,
  findSourceRoot,
  inspectSourceUpdate,
  syncSourceWithStrategy,
  writeSelfUpdateConfig,
  type SelfUpdateSnapshot,
  type SyncSourceStrategy,
} from "../selfSourceUpdate";
import { stageClipboardImage } from "../clipboardStaging";
import { broadcastDownloadEntries, downloadSourceForKind, forwardDownloadStart } from "../downloadBridge";
import { DownloadManager } from "../downloadManager";
import { saveScreenshot, type ScreenshotSaveResult } from "../screenshotStore";
import { pullSourceForSelfUpdate } from "../selfUpdateIpc";
import {
  MAX_IMAGE_PREVIEW_BYTES,
  dibToBmpBuffer,
  imageMimeForExtension,
  normalizeImageBytes,
  readFileTextSync,
  type FileTextPayload,
} from "../filePreview";
import { crashReporter, windowKinds } from "./crashBridge";
import { reloadRenderers, rendererBundleEntry } from "./windowFactory";
import {
  UnifiedUpdateSnapshot,
  agentBusy,
  broadcastHotUpdateStatus,
  checkUnifiedUpdates,
  downloadUnifiedUpdate,
  hotUpdateRestart,
  openUnifiedInstaller,
  runSelfUpdate,
  selfUpdateSnapshot,
} from "./updater";
import { broadcastDaemonHandshake, rebindAudioEngine } from "./audioEngineBridge";
import { resolveRoot } from "./rootPath";
import { deferBootWork } from "./bootEnv";
import { lightImageDataUrl } from "./imageUtils";
import { bootState } from "./state";

export function registerSystemIpcHandlers(root: string, executable: string): void {

  // Batch 3：全局统一下载中心（浏览器 / 桌宠 / 插件窗口全部接管）。
  bootState.downloadManager = new DownloadManager({
    downloadsDir: () => app.getPath("downloads"),
    resolveSource: (webContents) =>
      downloadSourceForKind(webContents ? windowKinds.get(webContents.id) : undefined),
    broadcast: broadcastDownloadEntries,
    forwardStart: (payload) => forwardDownloadStart(bootState.daemon?.handshake ?? null, payload),
  });
  bootState.downloadManager.attachSession(session.defaultSession);
  bootState.downloadManager.registerIpc(ipcMain);

  // 包 2: 热更新状态订阅 + 手动应用（前端一键重载 / 立即切后端）。
  ipcMain.handle("lunac:hot-update-status", (): HotUpdateStatus | null => bootState.hotUpdate?.status ?? null);
  ipcMain.handle("lunac:hot-update-apply", async (): Promise<HotUpdateStatus | null> => {
    if (!bootState.hotUpdate) {
      return null;
    }
    await bootState.hotUpdate.applyRendererNow();
    return bootState.hotUpdate.requestDaemonApply();
  });
  bootState.hotUpdate = new HotUpdateCoordinator({
    lunacRoot: root,
    bundleRendererEntry: rendererBundleEntry(),
    currentDaemonExe: executable,
    isAgentBusy: agentBusy,
    swapDaemon: async () => {
      if (!bootState.daemon) {
        return { ok: false, rolledBack: false, reason: "stop-failed" };
      }
      const result = await bootState.daemon.hotSwapDaemon({ log: (message) => console.log(message) });
      if (result.ok || bootState.daemon.handshake) {
        // 新后端落在全新随机 port + token 上：必须立刻广播，否则常驻窗口
        // （隐藏池里的 Launcher）还拿着旧握手，搜索全挂。
        broadcastDaemonHandshake(bootState.daemon.handshake);
        // D3: 热更只换后端，绝不重启音频引擎 —— 补发一次桥接即接回，歌不断、
        // 扬声器不闪切。
        rebindAudioEngine();
      }
      return result;
    },
    reloadRenderers,
    broadcast: broadcastHotUpdateStatus,
    log: (message) => console.log(message),
  });
  bootState.hotUpdate.start();
  // 自举自更新：本地源码探测 / 手动绑定 / 一键编译热推（全部用户可见、用户触发）。
  ipcMain.handle(
    "lunac:self-update-status",
    async (_event, raw?: unknown): Promise<SelfUpdateSnapshot> => {
      // 兼容旧的裸字符串 `workspaceHint` 传参，也支持 `{ workspaceHint, fetchUpstream }`。
      if (typeof raw === "string") {
        return selfUpdateSnapshot(raw, false);
      }
      const payload =
        raw && typeof raw === "object" ? (raw as { workspaceHint?: unknown; fetchUpstream?: unknown }) : {};
      const hint = typeof payload.workspaceHint === "string" ? payload.workspaceHint : null;
      return selfUpdateSnapshot(hint, payload.fetchUpstream === true);
    },
  );
  ipcMain.handle(
    "lunac:self-update-source",
    async (_event, dir?: unknown): Promise<SelfUpdateSnapshot> => {
      const root = resolveRoot();
      const requested = typeof dir === "string" ? dir.trim() : "";
      // `null` / 空串 = 解绑，回到「已保存 → 环境变量 → 工作区提示」自动探测。
      if (!requested) {
        writeSelfUpdateConfig(root, { sourceDir: null });
        return emptySelfUpdateSnapshot({ currentVersion: app.getVersion() });
      }
      const detected = detectSourceRepo(root, [requested]);
      writeSelfUpdateConfig(root, { sourceDir: detected });
      return inspectSourceUpdate(root, detected, {
        currentVersion: app.getVersion(),
        runStatus: bootState.selfUpdateRun,
      });
    },
  );
  ipcMain.handle("lunac:self-update-run", () => runSelfUpdate());
  // Batch 4A：源码目录选择 / 拉取 / 上游同步 / 预览面板打开。
  ipcMain.handle(
    "lunac:self-update-pick-dir",
    async (): Promise<SelfUpdateSnapshot | null> => {
      const root = resolveRoot();
      const result = await dialog.showOpenDialog({
        properties: ["openDirectory", "createDirectory"],
      });
      if (result.canceled || result.filePaths.length === 0) {
        return null;
      }
      // 用户显式选择的目录优先：不能走 detectSourceRepo（已保存的旧 sourceDir 会抢先命中）。
      const picked = findSourceRoot(result.filePaths[0] ?? "");
      if (!picked) {
        return inspectSourceUpdate(root, null, {
          currentVersion: app.getVersion(),
          runStatus: bootState.selfUpdateRun,
        });
      }
      writeSelfUpdateConfig(root, { sourceDir: picked });
      return inspectSourceUpdate(root, picked, {
        currentVersion: app.getVersion(),
        runStatus: bootState.selfUpdateRun,
      });
    },
  );
  ipcMain.handle(
    "lunac:self-update-download",
    async (
      _event,
      targetDir?: unknown,
    ): Promise<{
      ok: boolean;
      sourceDir: string;
      error?: string;
      snapshot: SelfUpdateSnapshot;
    }> => {
      const root = resolveRoot();
      const requested = typeof targetDir === "string" ? targetDir : null;
      const downloaded = await downloadSourceRepo(root, requested);
      const snapshot = await selfUpdateSnapshot(downloaded.sourceDir, false);
      return { ...downloaded, snapshot };
    },
  );
  ipcMain.handle(
    "lunac:self-update-sync",
    async (
      _event,
      strategy?: unknown,
    ): Promise<{
      ok: boolean;
      backupBranch?: string;
      error?: string;
      snapshot: SelfUpdateSnapshot;
    }> => {
      const root = resolveRoot();
      const chosen: SyncSourceStrategy =
        strategy === "local-only" || strategy === "reset-upstream" ? strategy : "merge";
      const sourceDir = detectSourceRepo(root, []);
      if (!sourceDir) {
        return {
          ok: false,
          error: "未找到本地源码仓库，请先选择或拉取源码目录。",
          snapshot: await selfUpdateSnapshot(null, false),
        };
      }
      const synced = await syncSourceWithStrategy(root, sourceDir, chosen);
      return { ...synced, snapshot: await selfUpdateSnapshot(sourceDir, false) };
    },
  );
  ipcMain.handle(
    "lunac:self-update-preview-source",
    async (_event, sourceDir?: unknown): Promise<boolean> => {
      const dir = typeof sourceDir === "string" ? sourceDir.trim() : "";
      if (!dir) {
        return false;
      }
      const chat = bootState.pool?.get("chat");
      if (chat && !chat.isDestroyed()) {
        bootState.pool?.open("chat");
        chat.webContents.send("lunac:open-preview-external", { path: dir });
        return true;
      }
      // 冷启动 / chat 窗口尚未创建：建窗并广播给已存在的 renderer。
      bootState.pool?.open("chat");
      for (const win of BrowserWindow.getAllWindows()) {
        if (!win.isDestroyed()) {
          win.webContents.send("lunac:open-preview-external", { path: dir });
        }
      }
      return true;
    },
  );
  // 源码拉取（未绑定先克隆，已绑定拉上游；冲突风险交渲染层三选一）。
  ipcMain.handle("lunac:self-update-pull-source", () =>
    pullSourceForSelfUpdate({
      lunacRoot: resolveRoot(),
      currentVersion: app.getVersion(),
      runStatus: bootState.selfUpdateRun,
      detectSourceDir: () => detectSourceRepo(resolveRoot(), []),
      snapshot: (sourceDir) => selfUpdateSnapshot(sourceDir, false),
    }),
  );
  // 统一低频更新：GitHub Releases（6 小时节流）+ 开发者本地源码热更新并行检测。
  ipcMain.handle(
    "lunac:update-check",
    async (
      _event,
      payload?: { force?: unknown; workspaceHint?: unknown },
    ): Promise<UnifiedUpdateSnapshot> =>
      checkUnifiedUpdates({
        force: payload?.force === true,
        workspaceHint: typeof payload?.workspaceHint === "string" ? payload.workspaceHint : null,
      }),
  );
  ipcMain.handle("lunac:update-download", () => downloadUnifiedUpdate());
  ipcMain.handle("lunac:update-open-installer", () => openUnifiedInstaller());
  // Hot-Update V2：`lunac:app-relaunch` + `lunac:apply-hot-update-and-restart`
  // （进度广播 / 停服 / 脱离式换壳脚本时序都在 `hotUpdateRestart.ts`）。
  hotUpdateRestart.registerIpc(ipcMain);
  ipcMain.handle("lunac:data-dir", (): string => root);
  // Queued upstream extensions are only read by the plugin manager, so the
  // scan happens after the first paint instead of on the boot path.
  let pendingExtensions: ReturnType<typeof readPendingExtensions> = [];
  deferBootWork("pending-extensions", () => {
    pendingExtensions = readPendingExtensions(root);
    if (pendingExtensions.length > 0) {
      console.log(`queued upstream extensions: ${pendingExtensions.length}`);
    }
  });
  ipcMain.handle("lunac:pending-extensions", () => pendingExtensions);
  // A pasted screenshot has no disk path, so the renderer sends the bytes here
  // once and gets back an absolute path under `cache/media/clipboard/` -- the
  // directory the agent's read guard exempts, and one that no workspace switch
  // affects.
  ipcMain.handle(
    "lunac:stage-clipboard-image",
    (_event, payload?: { data?: unknown; mime?: unknown }): string | null => {
      if (!payload || typeof payload.data !== "string") {
        return null;
      }
      const mime = typeof payload.mime === "string" ? payload.mime : "";
      return stageClipboardImage(root, payload.data, mime);
    },
  );
  // Batch 8 (Shot-1)：截屏标注后的 PNG 落盘。默认写到
  // `<data root>/ModuleData/screenshot/`，由用户在截屏页配置目录。
  ipcMain.handle(
    "lunac:screenshot-save",
    (_event, payload?: { data?: unknown; dir?: unknown }): ScreenshotSaveResult => {
      if (!payload || typeof payload.data !== "string") {
        return { ok: false, error: "截屏数据无效，没能保存" };
      }
      const dir = typeof payload.dir === "string" ? payload.dir : "";
      return saveScreenshot(root, payload.data, dir);
    },
  );
  // R3: renderer `window.onerror` / `unhandledrejection` reports arrive here and
  // are attributed to the sender's window kind when the payload omits a scope.
  ipcMain.handle(
    "lunac:crash-report",
    (event, payload?: CrashPayload): string | null => {
      const windowKind = windowKinds.get(event.sender.id) ?? "";
      const safe: CrashPayload =
        payload && typeof payload === "object" ? payload : { message: String(payload ?? "") };
      return crashReporter.report({
        ...safe,
        plugin_id: safe.plugin_id ?? pluginScopeForWindowKind(windowKind),
        thread: safe.thread ?? "renderer",
        source: safe.source ?? "electron-renderer",
        window_kind: safe.window_kind ?? (windowKind || undefined),
      });
    },
  );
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
        // Batch 1: images must never fall through to the 4 KB text preview.
        // `.bmp` / `.png` / `.jpg` / `.webp` / `.gif` are read up to 40 MB,
        // headerless Win32 DIB dumps get a BMP container, and the decoded
        // image is re-encoded as a ≤640px PNG so a 4K screenshot opens at once.
        if (mime && stat.size > 0 && stat.size <= MAX_IMAGE_PREVIEW_BYTES) {
          const bytes = normalizeImageBytes(new Uint8Array(fs.readFileSync(filePath)), ext);
          const light = lightImageDataUrl(bytes);
          return {
            kind: "image",
            content: light ?? `data:${mime};base64,${Buffer.from(bytes).toString("base64")}`,
            size: stat.size,
          };
        }
        if (!mime && stat.size > 0 && stat.size <= 64 * 1024) {
          // Win32 DIB screenshots pasted under an unknown extension have no
          // container header; wrap them so Chromium can decode a real BMP.
          const wrapped = dibToBmpBuffer(fs.readFileSync(filePath));
          if (wrapped) {
            const light = lightImageDataUrl(wrapped);
            return {
              kind: "image",
              content:
                light ?? `data:image/bmp;base64,${Buffer.from(wrapped).toString("base64")}`,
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
  // Whole-body read for the preview workspace's file tab. The 4 KB
  // `read-file-preview` payload above is sized for chips and thumbnails and
  // cannot back a real file view.
  ipcMain.handle(
    "lunac:read-file-text",
    (_event, filePath: string): FileTextPayload => {
      try {
        return readFileTextSync(filePath);
      } catch (error) {
        return {
          kind: "missing",
          content: error instanceof Error ? error.message : "无法读取该文件",
          size: 0,
          truncated: false,
        };
      }
    },
  );
}
