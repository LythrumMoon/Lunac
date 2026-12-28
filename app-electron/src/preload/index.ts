import { contextBridge, ipcRenderer, webUtils, type IpcRendererEvent } from "electron";

import { pluginScopeForWindowKind } from "../shared/crashScope";

export interface DaemonHandshake {
  port: number;
  token: string;
  pid: number;
}

export interface WindowVisibility {
  kind: string;
  visible: boolean;
}

/**
 * Pet V5：桌宠实时状态全量快照（`lunac:pet-state-sync` / `lunac:pet-get-live-state`）。
 * 三端（主进程 / 控制台 / 显示窗）只认这一份口径。
 */
export interface PetLiveState {
  visible: boolean;
  winX?: number;
  winY?: number;
  winW?: number;
  winH?: number;
  scale?: number;
  rotation?: number;
  offsetX?: number;
  offsetY?: number;
  activeLoopMotionId?: string;
  activeLoopChainId?: string;
  updatedAt: number;
}

/** 包 2：运行态热更新状态（文案留在渲染层，不在这里拼）。 */
export interface HotUpdateStatus {
  renderer: {
    activeVersion: string | null;
    activeSource: "hot" | "bundle";
    pendingVersion: string | null;
    reloadRequired: boolean;
  };
  daemon: {
    stagingReady: boolean;
    pendingVersion: string | null;
    pendingApply: boolean;
    notice: "daemon-pending-idle" | null;
    lastOutcome: "applied" | "rolled-back" | "failed" | null;
  };
}

/** Hot-Update V2: unified apply-and-restart progress payload. */
export interface UpdatingProgressPayload {
  active: boolean;
  stage: "checking" | "renderer" | "daemon" | "asar" | "relaunch" | "error";
  percent: number;
  title: string;
  detail: string;
  error?: string;
}

/** 自举自更新：本地源码仓库快照（文案留在渲染层，不在这里拼）。 */
export interface SelfUpdateTiers {
  renderer: boolean;
  daemon: boolean;
  main: boolean;
}

export interface SelfUpdateSnapshot {
  found: boolean;
  sourceDir: string | null;
  currentVersion: string | null;
  sourceCommit: string | null;
  dirty: boolean;
  hasUpdate: boolean;
  tiers: SelfUpdateTiers;
  summary: string;
  running: boolean;
  phase:
    | "idle"
    | "inspecting"
    | "building-renderer"
    | "building-daemon"
    | "deploying"
    | "done"
    | "failed";
  logTail: string[];
  lastError: string | null;
  lastDeployedCommit: string | null;
  lastDeployedAt: string | null;
  changedFiles: string[];
  defaultSourceDir: string | null;
  pendingRestart: boolean;
  upstreamAhead: number;
  localAhead: number;
  hasConflictRisk: boolean;
  /** 源码目录相对上游（GitHub）的状态（只读展示，不参与 `hasUpdate` 判定）。 */
  upstreamState?:
    | "synced"
    | "behind"
    | "ahead"
    | "diverged"
    | "offline"
    | "unknown";
}

/** 统一低频更新：GitHub Releases 检测 / 下载状态（文案留在渲染层）。 */
export interface ReleaseUpdateStatus {
  ok: boolean;
  hasUpdate: boolean;
  currentVersion: string;
  skippedByThrottle: boolean;
  error: string | null;
  lastCheckedAt: string | null;
  latestVersion: string | null;
  downloadUrl: string | null;
  assetName: string | null;
  releaseUrl: string | null;
  sha256: string | null;
  cachedInstallerPath: string | null;
}

/** 安装包下载进度。 */
export interface DownloadProgress {
  received: number;
  total: number;
  percent: number;
}

/** Batch 3：全局统一下载中心的单条下载记录。 */
export interface DownloadEntry {
  id: string;
  filename: string;
  url: string;
  savePath: string;
  receivedBytes: number;
  totalBytes: number;
  speedBytesPerSec: number;
  state: "downloading" | "paused" | "completed" | "failed" | "cancelled";
  source: "browser" | "pet" | "market" | "agent";
  createdAt: number;
  updatedAt: number;
  error?: string;
}

export type DownloadAction =
  | "pause"
  | "resume"
  | "cancel"
  | "reveal"
  | "open"
  | "remove"
  | "clear_completed";

const kindArg = process.argv.find((arg) => arg.startsWith("--lunac-window-kind="));
const windowKind = kindArg ? kindArg.slice("--lunac-window-kind=".length) : "launcher";

/**
 * R3: every renderer error is attributed to this window's plugin scope
 * (`chat` → ai, `music` → music, `pet` → pet, ...) and written by the main
 * process into the unified `logs/crashes/` ledger.
 */
function reportRendererCrash(payload: {
  kind: string;
  message: string;
  location?: string;
  backtrace?: string;
}): void {
  try {
    void ipcRenderer.invoke("lunac:crash-report", {
      plugin_id: pluginScopeForWindowKind(windowKind),
      source: "electron-renderer",
      thread: "renderer",
      ...payload,
    });
  } catch {
    // A renderer that cannot reach the main process must not throw again.
  }
}

if (typeof window !== "undefined") {
  // Covers the classic `window.onerror` path as well as resource / script errors.
  window.addEventListener("error", (event) => {
    const errorEvent = event as ErrorEvent;
    const error = errorEvent.error;
    reportRendererCrash({
      kind: "window.onerror",
      message:
        error instanceof Error
          ? error.message || String(error)
          : errorEvent.message || "unknown renderer error",
      location: `${errorEvent.filename ?? ""}:${errorEvent.lineno ?? 0}:${errorEvent.colno ?? 0}`,
      backtrace: error instanceof Error ? (error.stack ?? "") : "",
    });
  });
  window.addEventListener("unhandledrejection", (event) => {
    const rejection = event as PromiseRejectionEvent;
    const reason = rejection.reason;
    reportRendererCrash({
      kind: "unhandledrejection",
      message:
        reason instanceof Error
          ? reason.message || String(reason)
          : typeof reason === "string"
            ? reason
            : String(reason ?? "unknown rejection"),
      backtrace: reason instanceof Error ? (reason.stack ?? "") : "",
    });
  });
}

// B-PET-3: the display window is the only consumer of the legacy host-event
// shim. `host.html` posts chatbar events through
// `window.__lunacPetHostEvent`; this bridge carries them to the main process
// (open / close, `pet-chat`, `pet-chat-stop`) without exposing Node.
if (windowKind === "pet") {
  contextBridge.exposeInMainWorld("__lunacPetHostEvent", (message: unknown): void => {
    ipcRenderer.send("lunac:pet-host-event", message);
  });
}

// Batch 14: the screenshot annotation overlay (`screenshot-overlay` window) is a
// `data:` URL inline page with no Vite entry and no host bundle, so it only
// needs these two callbacks to hand the cropped frame / cancel back to the main
// process.
if (windowKind === "screenshot-overlay") {
  contextBridge.exposeInMainWorld(
    "__lunacShotCommit",
    (payload: { dataUrl: string; width: number; height: number; ocr?: boolean }): void => {
      void ipcRenderer.invoke("lunac:screenshot-overlay-commit", payload);
    },
  );
  contextBridge.exposeInMainWorld("__lunacShotCancel", (): void => {
    void ipcRenderer.invoke("lunac:screenshot-overlay-cancel");
  });
  //
  // Slice 3：覆层窗改成启动后预热的常驻隐藏窗，画面帧不再塞进 HTML 里重新
  // 载入，而由主进程 `lunac:shot-frame` 瞬时推给已经加载好的壳页面。这里把订阅
  // 能力暴露给覆层页（`onScreenshotFrame` 为对外名字，`__lunacShotOnFrame`
  // 为内部别名，两个名字都挂，老壳 / 新壳都能用）。
  const onScreenshotFrame = (callback: (payload: unknown) => void): (() => void) => {
    const listener = (_event: unknown, payload: unknown): void => {
      callback(payload);
    };
    ipcRenderer.on("lunac:shot-frame", listener);
    return () => ipcRenderer.removeListener("lunac:shot-frame", listener);
  };
  contextBridge.exposeInMainWorld("onScreenshotFrame", onScreenshotFrame);
  contextBridge.exposeInMainWorld("__lunacShotOnFrame", onScreenshotFrame);
}

contextBridge.exposeInMainWorld("lunac", {
  getDaemon: (): Promise<DaemonHandshake | null> => ipcRenderer.invoke("lunac:daemon"),
  /**
   * 根治「运行一段时间后 / 打开应用后搜不到任何应用」：热更新空闲热切后端或
   * daemon 重启后，新 daemon 落在**全新的随机 port + token** 上。主进程用
   * `lunac:daemon-changed` 把新握手广播给所有存活窗口，常驻窗口（尤其是隐藏池里
   * 的 Launcher）必须靠这条推送换掉手里的旧握手，否则永远打不通旧端口。
   */
  onDaemonChanged: (callback: (handshake: DaemonHandshake) => void): (() => void) => {
    const listener = (_event: IpcRendererEvent, payload: DaemonHandshake) => callback(payload);
    ipcRenderer.on("lunac:daemon-changed", listener);
    return () => ipcRenderer.removeListener("lunac:daemon-changed", listener);
  },
  /** 包 2：当前热更新状态（已生效版本 / 待生效前端与新后端）。 */
  getHotUpdateStatus: (): Promise<HotUpdateStatus | null> =>
    ipcRenderer.invoke("lunac:hot-update-status"),
  /**
   * 包 2：手动应用热更新。空闲时才真的切；忙碌时只返回状态（§禁用 6.64，
   * 当前回合继续用旧版本，不静默重启）。
   */
  applyHotUpdate: (): Promise<HotUpdateStatus | null> =>
    ipcRenderer.invoke("lunac:hot-update-apply"),
  onHotUpdateStatus: (callback: (payload: HotUpdateStatus) => void): (() => void) => {
    const listener = (_event: IpcRendererEvent, payload: HotUpdateStatus) => callback(payload);
    ipcRenderer.on("lunac:hot-update-status", listener);
    return () => ipcRenderer.removeListener("lunac:hot-update-status", listener);
  },
  /**
   * 自举自更新：本地源码仓库探测结果 + 三级差异快照。
   * `workspaceHint` 传 AI 助手当前/最近工作区，用于首次自动发现源码目录。
   */
  getSelfUpdateStatus: (
    workspaceHint?: string | { workspaceHint?: string; fetchUpstream?: boolean },
  ): Promise<SelfUpdateSnapshot | null> =>
    ipcRenderer.invoke("lunac:self-update-status", workspaceHint),
  /** 弹系统目录选择框挑选源码目录；取消返回 `null`。 */
  pickSelfUpdateSourceDir: (): Promise<SelfUpdateSnapshot | null> =>
    ipcRenderer.invoke("lunac:self-update-pick-dir"),
  /** 拉取源码仓库到指定目录（默认 `<lunacRoot>/core`）。 */
  downloadSelfUpdateSource: (
    targetDir?: string,
  ): Promise<{
    ok: boolean;
    sourceDir: string;
    error?: string;
    snapshot?: SelfUpdateSnapshot;
  } | null> => ipcRenderer.invoke("lunac:self-update-download", targetDir),
  /** 按策略与上游同步源码仓库（merge / local-only / reset-upstream）。 */
  syncSelfUpdateSource: (
    strategy: "merge" | "local-only" | "reset-upstream",
  ): Promise<{
    ok: boolean;
    backupBranch?: string;
    error?: string;
    snapshot?: SelfUpdateSnapshot;
  } | null> => ipcRenderer.invoke("lunac:self-update-sync", strategy),
  /** 在聊天窗口的预览面板中打开源码目录。 */
  openSourceInPreview: (sourceDir: string): Promise<boolean> =>
    ipcRenderer.invoke("lunac:self-update-preview-source", sourceDir),
  /**
   * 拉取源码：未绑定源码目录时克隆到默认 `<lunacRoot>/core`；已绑定时拉取上游最新提交。
   * 冲突风险交给渲染层三选一，绝不擅自覆盖本地改动。
   */
  pullSelfUpdateSource: (): Promise<{
    ok: boolean;
    alreadyUpToDate?: boolean;
    needsConflictChoice?: boolean;
    sourceDir?: string;
    backupBranch?: string;
    error?: string;
    snapshot?: SelfUpdateSnapshot;
  } | null> => ipcRenderer.invoke("lunac:self-update-pull-source"),
  onOpenPreviewExternal: (handler: (payload: { path: string }) => void): (() => void) => {
    const listener = (_event: IpcRendererEvent, payload: { path: string }) => handler(payload);
    ipcRenderer.on("lunac:open-preview-external", listener);
    return () => ipcRenderer.removeListener("lunac:open-preview-external", listener);
  },
  /** 手动绑定 / 清空源码目录（`null` = 解绑，回到自动探测）。 */
  setSelfUpdateSourceDir: (dir: string | null): Promise<SelfUpdateSnapshot | null> =>
    ipcRenderer.invoke("lunac:self-update-source", dir),
  /** 一键编译并热更新：只由用户点击触发，绝不自动换壳 / 杀进程。 */
  triggerSelfHotUpdate: (): Promise<{
    ok: boolean;
    needsRestartForMain: boolean;
    tiers: SelfUpdateTiers;
    snapshot: SelfUpdateSnapshot | null;
    lastError: string | null;
  } | null> => ipcRenderer.invoke("lunac:self-update-run"),
  onSelfUpdateStatus: (callback: (payload: SelfUpdateSnapshot) => void): (() => void) => {
    const listener = (_event: IpcRendererEvent, payload: SelfUpdateSnapshot) => callback(payload);
    ipcRenderer.on("lunac:self-update-status", listener);
    return () => ipcRenderer.removeListener("lunac:self-update-status", listener);
  },
  /**
   * 统一低频更新：GitHub Releases（6 小时节流）+ 开发者本地源码热更新并行检测。
   * `force` = 用户手动点「检查更新」，无视节流。
   */
  checkUpdates: (payload?: { force?: boolean; workspaceHint?: string }): Promise<{
    release: ReleaseUpdateStatus;
    devSource: SelfUpdateSnapshot | null;
  }> => ipcRenderer.invoke("lunac:update-check", payload ?? {}),
  /** 下载最新 GitHub 安装包；进度经 `onUpdateProgress` 广播。 */
  downloadUpdate: (): Promise<{ ok: boolean; path?: string; error?: string }> =>
    ipcRenderer.invoke("lunac:update-download"),
  /** 启动已下载的安装包（只允许 `cache/updates/` 下的文件）。 */
  openUpdateInstaller: (): Promise<{ ok: boolean; error?: string }> =>
    ipcRenderer.invoke("lunac:update-open-installer"),
  /**
   * Batch 11：热更新完成后的「立即重启」。主进程走脱离式换壳脚本，
   * 重启前会先让 daemon 干净收尾，不静默重启。
   */
  relaunchApp: (): Promise<boolean> => ipcRenderer.invoke("lunac:app-relaunch"),
  /**
   * Hot-Update V2：统一热更新「立即重启」——按阶段广播 `onUpdatingProgress`，
   * 最后走脱离式换壳脚本退出并重新拉起。
   */
  applyHotUpdateAndRestart: (): Promise<{ ok: boolean; error?: string }> =>
    ipcRenderer.invoke("lunac:apply-hot-update-and-restart"),
  onUpdatingProgress: (callback: (payload: UpdatingProgressPayload) => void): (() => void) => {
    const listener = (_event: IpcRendererEvent, payload: UpdatingProgressPayload) =>
      callback(payload);
    ipcRenderer.on("lunac:updating-progress", listener);
    return () => ipcRenderer.removeListener("lunac:updating-progress", listener);
  },
  onUpdateProgress: (callback: (payload: DownloadProgress) => void): (() => void) => {
    const listener = (_event: IpcRendererEvent, payload: DownloadProgress) => callback(payload);
    ipcRenderer.on("lunac:update-progress", listener);
    return () => ipcRenderer.removeListener("lunac:update-progress", listener);
  },
  /** Batch 3：全局统一下载中心——列表 / 动作 / 启动 / 更新广播。 */
  listDownloads: (): Promise<DownloadEntry[]> => ipcRenderer.invoke("lunac:downloads-list"),
  downloadsAction: (payload: {
    id: string;
    action: DownloadAction;
  }): Promise<{ ok: boolean; error?: string }> =>
    ipcRenderer.invoke("lunac:downloads-action", payload),
  startDownload: (payload: {
    url: string;
    filename?: string;
    saveDir?: string;
    source?: string;
  }): Promise<{ ok: boolean; id?: string; error?: string }> =>
    ipcRenderer.invoke("lunac:downloads-start", payload),
  onDownloadsUpdated: (callback: (entries: DownloadEntry[]) => void): (() => void) => {
    const listener = (_event: IpcRendererEvent, entries: DownloadEntry[]) => {
      if (Array.isArray(entries)) {
        callback(entries);
      }
    };
    ipcRenderer.on("lunac:downloads-updated", listener);
    return () => ipcRenderer.removeListener("lunac:downloads-updated", listener);
  },
  getDataDir: (): Promise<string> => ipcRenderer.invoke("lunac:data-dir"),
  /**
   * 模块 5：Launcher → AI 插件的一次性预填。两个窗口不在同一个渲染进程里，
   * 文字与附件只能经主进程直传。目标窗口已就绪则立即收到 `lunac:chat-prefill`
   * 事件；冷启动时留在主进程暂存区，由 Chat 挂载后 `consumeChatPrefill()` 取走。
   */
  handoffChatPrefill: (payload: { text: string; files: string[] }): Promise<boolean> =>
    ipcRenderer.invoke("lunac:chat-prefill-handoff", payload),
  consumeChatPrefill: (): Promise<{ text: string; files: string[] } | null> =>
    ipcRenderer.invoke("lunac:chat-prefill-consume"),
  onChatPrefill: (
    callback: (payload: { text: string; files: string[] }) => void,
  ): (() => void) => {
    const listener = (_event: IpcRendererEvent, payload: { text: string; files: string[] }) => {
      if (payload && typeof payload === "object") {
        callback(payload);
      }
    };
    ipcRenderer.on("lunac:chat-prefill", listener);
    return () => ipcRenderer.removeListener("lunac:chat-prefill", listener);
  },
  /** 模块 5：工具箱（OCR / 格式转换）的同款一次性预填。 */
  handoffToolboxPrefill: (payload: {
    tab: string;
    query: string;
    files: string[];
  }): Promise<boolean> => ipcRenderer.invoke("lunac:toolbox-prefill-handoff", payload),
  consumeToolboxPrefill: (): Promise<{
    tab: string;
    query: string;
    files: string[];
  } | null> => ipcRenderer.invoke("lunac:toolbox-prefill-consume"),
  onToolboxPrefill: (
    callback: (payload: { tab: string; query: string; files: string[] }) => void,
  ): (() => void) => {
    const listener = (
      _event: IpcRendererEvent,
      payload: { tab: string; query: string; files: string[] },
    ) => {
      if (payload && typeof payload === "object") {
        callback(payload);
      }
    };
    ipcRenderer.on("lunac:toolbox-prefill", listener);
    return () => ipcRenderer.removeListener("lunac:toolbox-prefill", listener);
  },
  // R3: renderers may report a handled-but-fatal error explicitly.
  reportCrash: (payload: {
    plugin_id?: string;
    kind?: string;
    message?: string;
    location?: string;
    backtrace?: string;
  }): Promise<string | null> => ipcRenderer.invoke("lunac:crash-report", payload),
  getPendingExtensions: (): Promise<{ id: string; name?: string; status?: string }[]> =>
    ipcRenderer.invoke("lunac:pending-extensions"),
  readFilePreview: (
    filePath: string,
  ): Promise<{ kind: "text" | "image" | "binary"; content: string; size: number }> =>
    ipcRenderer.invoke("lunac:read-file-preview", filePath),
  /**
   * Whole-file text body for the preview workspace (up to 1 MB, truncation
   * reported). `readFilePreview` stops at 4 KB and cannot fill a file view.
   */
  readFileText: (
    filePath: string,
  ): Promise<{
    kind: "text" | "binary" | "missing" | "directory";
    content: string;
    size: number;
    truncated: boolean;
  }> => ipcRenderer.invoke("lunac:read-file-text", filePath),
  registerHotkey: (combo: string): Promise<boolean> =>
    ipcRenderer.invoke("lunac:register-hotkey", combo),
  onWindowVisibility: (callback: (payload: WindowVisibility) => void): (() => void) => {
    const listener = (_event: IpcRendererEvent, payload: WindowVisibility) => callback(payload);
    ipcRenderer.on("window:visibility", listener);
    return () => ipcRenderer.removeListener("window:visibility", listener);
  },
  /**
   * Pet V5：三端状态单一真源广播（显隐 / 位置尺寸 / 变换 / 循环动作）。
   * 主进程在任一状态变化或 `host.html` 回写完成后推送全量快照。
   */
  onPetStateSync: (callback: (payload: PetLiveState) => void): (() => void) => {
    const listener = (_event: IpcRendererEvent, payload: PetLiveState) => callback(payload);
    ipcRenderer.on("lunac:pet-state-sync", listener);
    return () => ipcRenderer.removeListener("lunac:pet-state-sync", listener);
  },
  /** Pet V5：主动查询实时状态（控制台挂载 / 获焦时校准自身显示）。 */
  getPetLiveState: (): Promise<PetLiveState | null> =>
    ipcRenderer.invoke("lunac:pet-get-live-state"),
  /** Pet V5：截取桌宠显示窗当前画面（「配置模型专属触碰」底图）。 */
  capturePetPreview: (): Promise<string | null> =>
    ipcRenderer.invoke("lunac:pet-capture-preview"),
  openWindow: (kind: string): Promise<boolean> => ipcRenderer.invoke("lunac:window", "open", kind),
  closeWindow: (kind: string): Promise<boolean> => ipcRenderer.invoke("lunac:window", "close", kind),
  // Item 3: launcher auto-hide into the tray after a plugin / app / file launch.
  hideLauncher: (): Promise<boolean> => ipcRenderer.invoke("lunac:hide-launcher"),
  toggleWindow: (kind: string): Promise<boolean> => ipcRenderer.invoke("lunac:window", "toggle", kind),
  minimizeWindow: (kind: string): Promise<boolean> =>
    ipcRenderer.invoke("lunac:window-minimize", kind),
  togglePinWindow: (kind: string): Promise<boolean> =>
    ipcRenderer.invoke("lunac:window-pin", kind),
  isWindowPinned: (kind: string): Promise<boolean> =>
    ipcRenderer.invoke("lunac:window-pinned", kind),
  /** 预览区「在文件夹中显示」：主进程走原生 `shell.showItemInFolder`。 */
  revealInFolder: (filePath: string): Promise<boolean> =>
    ipcRenderer.invoke("lunac:reveal-in-folder", filePath),
  /** P1.1：URL 标签页 / 对话流链接 -> 系统默认浏览器（只有 http/https）。 */
  openExternalUrl: (url: string): Promise<boolean> =>
    ipcRenderer.invoke("lunac:open-external-url", url),
  resizeLauncher: (height: number, width?: number): Promise<boolean> =>
    ipcRenderer.invoke("lunac:resize-launcher", height, width),
  resizeMusicWindow: (mini: boolean): Promise<boolean> =>
    ipcRenderer.invoke("lunac:resize-music-window", mini),
  expandChatWindow: (expanded: boolean): Promise<boolean> =>
    ipcRenderer.invoke("lunac:expand-chat-window", expanded),
  // Live2D desktop pet display window: loaded from the daemon's token-guarded
  // `/api/pet/host.html` and configured from the Pet Console.
  openPetWindow: (config?: Record<string, unknown>): Promise<boolean> =>
    ipcRenderer.invoke("lunac:pet-open", config),
  closePetWindow: (): Promise<boolean> => ipcRenderer.invoke("lunac:pet-close"),
  updatePetWindow: (patch: Record<string, unknown>): Promise<boolean> =>
    ipcRenderer.invoke("lunac:pet-update-config", patch),
  // B-PET-2: console → live Live2D window (`play-motion` / `play-chain`) and
  // Incremental live updates (never reloads the model): debug params, live
  // transform, hotkey / motion list changes.
  applyPetIncremental: (message: {
    kind: "setTransform" | "setParam" | "updateHotkeys" | "updateMotions";
    payload?: unknown;
  }): Promise<boolean> => ipcRenderer.invoke("lunac:pet-incremental", message),
  /** B-PET-3: open / focus the in-pet chatbar (`chat-open`); Batch 21: `say` + text. */
  dispatchPetMessage: (message: { type: string; id?: string; text?: string }): Promise<boolean> =>
    ipcRenderer.invoke("lunac:pet-dispatch", message),
  openPetChat: (): Promise<boolean> => ipcRenderer.invoke("lunac:pet-chat-open"),
  // Phase 8 / Wave P8-2: transparent collaboration overlay. Showing a
  // highlight is what first creates the overlay window (0 GPU until then) and
  // every request auto-hides through the main-process timer.
  showCollabHighlight: (request: {
    rect: { x: number; y: number; width: number; height: number };
    label?: string;
    durationMs?: number;
    coordSpace?: "physical" | "dip";
    windowInfo?: { processName?: string; title?: string };
  }): Promise<boolean> => ipcRenderer.invoke("lunac:collab-overlay-highlight", request),
  clearCollabHighlight: (): Promise<boolean> =>
    ipcRenderer.invoke("lunac:collab-overlay-clear"),
  onCollabEmergencyStop: (
    callback: (reason: "escape" | "mouse_move" | "manual") => void,
  ): (() => void) => {
    const listener = (_event: IpcRendererEvent, reason: unknown) => {
      if (reason === "escape" || reason === "mouse_move" || reason === "manual") {
        callback(reason);
      }
    };
    ipcRenderer.on("lunac:collab-emergency-stop", listener);
    return () => ipcRenderer.removeListener("lunac:collab-emergency-stop", listener);
  },
  onBenchmarkStream: (callback: (delta: string) => void): (() => void) => {
    const listener = (_event: IpcRendererEvent, payload: { delta?: string }) => {
      if (typeof payload?.delta === "string") {
        callback(payload.delta);
      }
    };
    ipcRenderer.on("benchmark:stream", listener);
    return () => ipcRenderer.removeListener("benchmark:stream", listener);
  },
  /**
   * Electron 32+ removed `File.path`; `webUtils.getPathForFile` is the only
   * zero-copy way to learn a dropped file's absolute local path.
   */
  getPathForFile: (file: File): string => {
    try {
      return webUtils.getPathForFile(file) ?? "";
    } catch {
      return "";
    }
  },
  /**
   * A pasted screenshot has no path at all (see `getPathForFile` above). Hand its
   * bytes to the main process once and get back the absolute path of the staged
   * copy under `cache/media/clipboard/`, so the agent opens the real file instead
   * of hunting the disk for a bare name.
   */
  stageClipboardImage: (payload: {
    data: string;
    mime: string;
  }): Promise<string | null> => ipcRenderer.invoke("lunac:stage-clipboard-image", payload),
  /**
   * Batch 8 (Shot-1)：把截屏页标注后的 PNG 写到用户配置的目录（默认
   * `<data root>/ModuleData/screenshot/`），返回绝对路径或一句人话。
   */
  saveScreenshot: (payload: {
    data: string;
    dir?: string;
  }): Promise<{ ok: boolean; path?: string; error?: string }> =>
    ipcRenderer.invoke("lunac:screenshot-save", payload),
  /**
   * Batch 14：自研 Electron 截屏覆层（零外部依赖）。
   *
   * `startScreenshot` 把截屏模式（`region` / `fullscreen` / `window` / `delayed`）
   * 交给主进程：全屏模式直接落盘，其余模式弹出全屏标注覆层。
   */
  startScreenshot: (payload: {
    mode: "region" | "fullscreen" | "window" | "delayed";
    saveDir?: string;
  }): Promise<{ ok: boolean; error?: string }> =>
    ipcRenderer.invoke("lunac:screenshot-start", payload),
  /** 最近一次落盘的历史条目（渲染层挂载后对齐用）。 */
  lastSavedScreenshot: (): Promise<{
    path: string;
    at: number;
    width: number;
    height: number;
    mode?: string;
  } | null> => ipcRenderer.invoke("lunac:screenshot-last-saved"),
  /** 新截屏已保存（覆层确认 / 全屏模式），工具箱刷新历史用。 */
  onScreenshotSaved: (
    callback: (payload: {
      path: string;
      at: number;
      width: number;
      height: number;
      mode?: string;
    }) => void,
  ): (() => void) => {
    const listener = (
      _event: IpcRendererEvent,
      payload: { path: string; at: number; width: number; height: number; mode?: string },
    ) => {
      if (payload && typeof payload.path === "string") {
        callback(payload);
      }
    };
    ipcRenderer.on("lunac:screenshot-saved", listener);
    return () => ipcRenderer.removeListener("lunac:screenshot-saved", listener);
  },
  /**
   * 同步截屏全局热键：`{ region, fullscreen, window, delayed }`。
   * 返回逐项注册错误（冲突 / 格式无效时由热键弹窗给中文提示）。
   */
  syncShotHotkeys: (payload: {
    region?: string;
    fullscreen?: string;
    window?: string;
    delayed?: string;
  }): Promise<{ ok: boolean; errors: Record<string, string> }> =>
    ipcRenderer.invoke("lunac:shot-hotkeys-sync", payload),
  /** 覆层页面回传裁剪结果（只有截屏覆层窗口会调它）。 */
  commitScreenshotOverlay: (payload: {
    dataUrl: string;
    width: number;
    height: number;
    ocr?: boolean;
  }): Promise<{ ok: boolean; path?: string }> =>
    ipcRenderer.invoke("lunac:screenshot-overlay-commit", payload),
  cancelScreenshotOverlay: (): Promise<boolean> =>
    ipcRenderer.invoke("lunac:screenshot-overlay-cancel"),
  /** F4: tear a preview tab out into a standalone dark window. */
  detachPreviewTab: (payload: {
    path?: string;
    title?: string;
    kind?: string;
    url?: string;
    line?: number;
    x?: number;
    y?: number;
  }): Promise<boolean> => ipcRenderer.invoke("preview:detach-tab", payload),
  /** F4: hand a torn-out tab back to the main AI window and close this one. */
  reattachPreviewTab: (payload: {
    path?: string;
    title?: string;
    kind?: string;
    url?: string;
    line?: number;
  }): Promise<boolean> => ipcRenderer.invoke("preview:reattach-tab", payload),
  /** Main AI window: reopen a detached tab inside the Preview Workspace. */
  onReattachPreviewTab: (
    callback: (payload: {
      path?: string;
      title?: string;
      kind?: string;
      url?: string;
      line?: number;
    }) => void,
  ): (() => void) => {
    const listener = (
      _event: IpcRendererEvent,
      payload: { path?: string; title?: string; kind?: string; url?: string; line?: number },
    ) => {
      if (payload && typeof payload === "object") {
        callback(payload);
      }
    };
    ipcRenderer.on("lunac:preview-reattach", listener);
    return () => ipcRenderer.removeListener("lunac:preview-reattach", listener);
  },
  /** Title-bar controls of a detached preview window (minimize / close). */
  detachedWindowAction: (action: "minimize" | "close" | "hide"): Promise<boolean> =>
    ipcRenderer.invoke("preview:detached-window-action", action),
  platform: process.platform,
  windowKind,
});
