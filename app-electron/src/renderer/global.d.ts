export {};

declare global {
  /** 包 2：运行态热更新状态（文案一律由渲染层 `t()` 决定）。 */
  interface LunacHotUpdateStatus {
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
      /** 如实提示：当前回合仍用旧后端，空闲后自动切换。 */
      notice: "daemon-pending-idle" | null;
      lastOutcome: "applied" | "rolled-back" | "failed" | null;
    };
  }

  /** 自举自更新：本地源码三级差异（文案一律由渲染层 `t()` / 中文常量决定）。 */
  interface LunacSelfUpdateTiers {
    renderer: boolean;
    daemon: boolean;
    main: boolean;
  }

  interface LunacSelfUpdateSnapshot {
    found: boolean;
    sourceDir: string | null;
    currentVersion: string | null;
    sourceCommit: string | null;
    dirty: boolean;
    hasUpdate: boolean;
    tiers: LunacSelfUpdateTiers;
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

  interface LunacSelfUpdateReceipt {
    ok: boolean;
    needsRestartForMain: boolean;
    tiers: LunacSelfUpdateTiers;
    snapshot: LunacSelfUpdateSnapshot | null;
    lastError: string | null;
  }

  /** 统一低频更新：GitHub Releases 检测 / 下载状态（文案一律由渲染层 `t()` 决定）。 */
  interface LunacReleaseUpdateStatus {
    ok: boolean;
    hasUpdate: boolean;
    currentVersion: string;
    /** 命中 6 小时节流，本轮未发任何网络请求。 */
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

  /** 统一低频检测结果：发行版更新 + （开发者机器）本地源码热更新并行快照。 */
  interface LunacUnifiedUpdateSnapshot {
    release: LunacReleaseUpdateStatus;
    devSource: LunacSelfUpdateSnapshot | null;
    /** 热更新与源码三态对齐状态机（主进程推导，渲染层只读展示）。 */
    alignmentState?: "synced" | "local_ahead" | "remote_available";
  }

  interface LunacUpdateProgress {
    received: number;
    total: number;
    percent: number;
  }

  /** Hot-Update V2: unified apply-and-restart progress payload. */
  interface LunacUpdatingProgressPayload {
    active: boolean;
    stage: "checking" | "renderer" | "daemon" | "asar" | "relaunch" | "error";
    percent: number;
    title: string;
    detail: string;
    error?: string;
  }

  /** Batch 3：全局统一下载中心记录（与主进程 / daemon 两端对齐）。 */
  interface LunacDownloadEntry {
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

  type LunacDownloadAction =
    | "pause"
    | "resume"
    | "cancel"
    | "reveal"
    | "open"
    | "remove"
    | "clear_completed";

  /** 兼容层：部分窗口 / 旧版 preload 把下载中心挂在 `lunac.downloads` 子桥上。 */
  interface LunacDownloadsBridge {
    list?(): Promise<LunacDownloadEntry[]>;
    onChange?(callback: (entries: LunacDownloadEntry[]) => void): () => void;
    action?(payload: {
      id: string;
      action: LunacDownloadAction;
    }): Promise<{ ok: boolean; error?: string }>;
  }

  interface Window {
    lunac?: {
      getDaemon(): Promise<{ port: number; token: string; pid: number } | null>;
      /**
       * 主进程广播的新 daemon 握手（热更新空闲热切后端 / daemon 重启后端口与
       * token 全换）。常驻窗口必须订阅它换掉手里的旧握手，否则核心搜索永远
       * 打不通旧端口。
       */
      onDaemonChanged?(
        callback: (handshake: { port: number; token: string; pid: number }) => void,
      ): () => void;
      /**
       * 模块 5：跨窗口一次性预填（Launcher → AI 插件）。两个窗口是各自独立的
       * BrowserWindow，渲染层 `CustomEvent` 跨不了窗口，只能经主进程直传。
       */
      handoffChatPrefill?(payload: { text: string; files: string[] }): Promise<boolean>;
      consumeChatPrefill?(): Promise<{ text: string; files: string[] } | null>;
      onChatPrefill?(
        callback: (payload: { text: string; files: string[] }) => void,
      ): () => void;
      /** 模块 5：工具箱（OCR / 格式转换）的同款一次性预填。 */
      handoffToolboxPrefill?(payload: {
        tab: string;
        query: string;
        files: string[];
      }): Promise<boolean>;
      consumeToolboxPrefill?(): Promise<{
        tab: string;
        query: string;
        files: string[];
      } | null>;
      onToolboxPrefill?(
        callback: (payload: { tab: string; query: string; files: string[] }) => void,
      ): () => void;
      /** 包 2：当前热更新状态（轮询也用它做首帧对齐）。 */
      getHotUpdateStatus?(): Promise<LunacHotUpdateStatus | null>;
      /**
       * 包 2：手动应用热更新。空闲才真的切；忙碌时只回传状态，不打断当前回合。
       */
      applyHotUpdate?(): Promise<LunacHotUpdateStatus | null>;
      onHotUpdateStatus?(callback: (payload: LunacHotUpdateStatus) => void): () => void;
      /**
       * 自举自更新：本地源码仓库探测 + 三级差异快照。`workspaceHint` 传当前 /
       * 最近工作区，首次用于自动发现源码目录；纯用户环境返回 `found:false`。
       */
      getSelfUpdateStatus?(
        workspaceHint?: string | { workspaceHint?: string; fetchUpstream?: boolean },
      ): Promise<LunacSelfUpdateSnapshot | null>;
      /** 手动绑定 / 清空源码目录（`null` = 解绑，回到自动探测）。 */
      setSelfUpdateSourceDir?(dir: string | null): Promise<LunacSelfUpdateSnapshot | null>;
      /** 弹系统目录选择框挑选源码目录；取消返回 `null`。 */
      pickSelfUpdateSourceDir?(): Promise<LunacSelfUpdateSnapshot | null>;
      /** 拉取源码仓库到指定目录（默认 `<lunacRoot>/core`）。 */
      downloadSelfUpdateSource?(targetDir?: string): Promise<{
        ok: boolean;
        sourceDir: string;
        error?: string;
        snapshot?: LunacSelfUpdateSnapshot;
      } | null>;
      /** 按策略与上游同步源码仓库（merge / local-only / reset-upstream）。 */
      syncSelfUpdateSource?(strategy: "merge" | "local-only" | "reset-upstream"): Promise<{
        ok: boolean;
        backupBranch?: string;
        error?: string;
        snapshot?: LunacSelfUpdateSnapshot;
      } | null>;
      /** 在聊天窗口的预览面板中打开源码目录。 */
      openSourceInPreview?(sourceDir: string): Promise<boolean>;
      onOpenPreviewExternal?(handler: (payload: { path: string }) => void): () => void;
      /** 一键编译并热更新：只由用户点击触发，绝不自动换壳 / 杀进程。 */
      triggerSelfHotUpdate?(): Promise<LunacSelfUpdateReceipt | null>;
      onSelfUpdateStatus?(
        callback: (payload: LunacSelfUpdateSnapshot) => void,
      ): () => void;
      /**
       * 统一低频更新：GitHub Releases（6 小时节流）与开发者本地源码热更新并行检测。
       * `force: true` = 用户手动点「检查更新」，无视节流。
       */
      checkUpdates?(payload?: {
        force?: boolean;
        workspaceHint?: string;
      }): Promise<LunacUnifiedUpdateSnapshot | null>;
      /** 下载最新 GitHub 安装包；进度经 `onUpdateProgress` 广播。 */
      downloadUpdate?(): Promise<{ ok: boolean; path?: string; error?: string }>;
      /** 启动已下载的安装包（只允许 `cache/updates/` 下的文件）。 */
      openUpdateInstaller?(): Promise<{ ok: boolean; error?: string }>;
      /** Batch 11：热更新完成后的「立即重启」（主进程脱离式换壳脚本桥接）。 */
      relaunchApp?(): Promise<boolean>;
      /** Hot-Update V2：统一热更新「立即重启」+ 进度广播。 */
      applyHotUpdateAndRestart?(): Promise<{ ok: boolean; error?: string }>;
      onUpdatingProgress?(
        callback: (payload: LunacUpdatingProgressPayload) => void,
      ): () => void;
      onUpdateProgress?(
        callback: (payload: LunacUpdateProgress) => void,
      ): () => void;
      /** Batch 3：全局统一下载中心（主进程 / daemon 聚合由渲染层完成）。 */
      listDownloads?(): Promise<LunacDownloadEntry[]>;
      downloadsAction?(payload: {
        id: string;
        action: LunacDownloadAction;
      }): Promise<{ ok: boolean; error?: string }>;
      startDownload?(payload: {
        url: string;
        filename?: string;
        saveDir?: string;
        source?: string;
      }): Promise<{ ok: boolean; id?: string; error?: string }>;
      onDownloadsUpdated?(
        callback: (entries: LunacDownloadEntry[]) => void,
      ): () => void;
      /** 同上的旧版子桥形态；新版一律走 `listDownloads` / `downloadsAction`。 */
      downloads?: LunacDownloadsBridge;
      /** R3: report a renderer crash into `logs/crashes/` (path or null). */
      reportCrash?(payload: {
        plugin_id?: string;
        kind?: string;
        message?: string;
        location?: string;
        backtrace?: string;
      }): Promise<string | null>;
      readFilePreview?(
        path: string,
      ): Promise<{ kind: "text" | "image" | "binary"; content: string; size: number }>;
      /** Full text body for the preview workspace (1 MB cap, truncation flagged). */
      readFileText?(path: string): Promise<{
        kind: "text" | "binary" | "missing" | "directory";
        content: string;
        size: number;
        truncated: boolean;
      }>;
      getPendingExtensions?(): Promise<
        { id: string; name?: string; status?: string }[]
      >;
      onWindowVisibility(
        callback: (payload: { kind: string; visible: boolean }) => void,
      ): () => void;
      openWindow(kind: string): Promise<boolean>;
      hideLauncher?(): Promise<boolean>;
      closeWindow(kind: string): Promise<boolean>;
      toggleWindow(kind: string): Promise<boolean>;
      minimizeWindow?(kind: string): Promise<boolean>;
      togglePinWindow?(kind: string): Promise<boolean>;
      setWindowPinned?(kind: string, pinned: boolean): Promise<boolean>;
      isWindowPinned?(kind: string): Promise<boolean>;
      /**
       * 预览区「在文件夹中显示」：主进程用 Electron 原生
       * `shell.showItemInFolder` 定位并选中目标文件（不走 explorer.exe 拼参数）。
       */
      revealInFolder?(path: string): Promise<boolean>;
      /**
       * P1.1：把 `http:` / `https:` 链接交给系统默认浏览器。主进程会再校验
       * 一次协议，非 http(s) 一律拒绝。
       */
      openExternalUrl?(url: string): Promise<boolean>;
      expandChatWindow?(expanded: boolean): Promise<boolean>;
      resizeMusicWindow?(mini: boolean): Promise<boolean>;
      openPetWindow?(config?: Record<string, unknown>): Promise<boolean>;
      closePetWindow?(): Promise<boolean>;
      /** Bounds / topmost / clickThrough / visible / model / image. */
      updatePetWindow?(patch: Record<string, unknown>): Promise<boolean>;
      /** Pet V5：桌宠状态单一真源广播（显隐 / 位置尺寸 / 变换 / 循环动作）。 */
      onPetStateSync?(
        callback: (payload: {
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
        }) => void,
      ): () => void;
      /** Pet V5：主动查询桌宠实时状态（控制台挂载 / 获焦时校准）。 */
      getPetLiveState?(): Promise<{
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
      } | null>;
      /** B-PET-2: console → live display message (`play-motion` / `play-chain`); Batch 21: `say` + text. */
      dispatchPetMessage?(message: { type: string; id?: string; text?: string }): Promise<boolean>;
      /** B-PET-3: open / focus the in-pet chatbar. */
      openPetChat?(): Promise<boolean>;
      /** Pet V5：截取桌宠显示窗当前画面，未开窗返回 null。 */
      capturePetPreview?(): Promise<string | null>;
      /**
       * Phase 8: transparent collaboration overlay. The window is created
       * lazily on the first highlight and always hides itself again.
       */
      showCollabHighlight?(request: {
        rect: { x: number; y: number; width: number; height: number };
        label?: string;
        durationMs?: number;
        coordSpace?: "physical" | "dip";
        windowInfo?: { processName?: string; title?: string };
      }): Promise<boolean>;
      clearCollabHighlight?(): Promise<boolean>;
      /** Esc / pointer-move / manual emergency stop broadcast from main. */
      onCollabEmergencyStop?(
        callback: (reason: "escape" | "mouse_move" | "manual") => void,
      ): () => void;
      onBenchmarkStream(callback: (delta: string) => void): () => void;
      /** Electron 32+ zero-copy absolute path for a File from drop / paste. */
      getPathForFile?(file: File): string;
      /**
       * Stage a path-less pasted image (a screenshot) under
       * `<data root>/cache/media/clipboard/` and return its absolute path, or
       * `null` when the bytes are unusable. Independent of the current workspace.
       */
      stageClipboardImage?(payload: { data: string; mime: string }): Promise<string | null>;
      /**
       * Batch 8 (Shot-1)：把截屏页标注后的 PNG 写到配置目录（默认
       * `<data root>/ModuleData/screenshot/`），返回绝对路径或一句人话。
       */
      saveScreenshot?(payload: {
        data: string;
        dir?: string;
      }): Promise<{ ok: boolean; path?: string; error?: string }>;
      /**
       * Batch 14：自研 Electron 截屏覆层（`desktopCapturer` 抓帧 + 标注工具栏 +
       * 2 秒预览浮窗）。没有它时截屏页会回退到 daemon 的系统截屏接口。
       */
      startScreenshot?(payload: {
        mode: "region" | "fullscreen" | "window" | "delayed";
        saveDir?: string;
      }): Promise<{ ok: boolean; error?: string }>;
      /** 挂载后对齐「上一次截屏落盘」的历史条目。 */
      lastSavedScreenshot?(): Promise<{
        path: string;
        at: number;
        width: number;
        height: number;
      } | null>;
      onScreenshotSaved?(
        callback: (payload: { path: string; at: number; width: number; height: number }) => void,
      ): () => void;
      /** 同步四组截屏全局热键；返回逐项错误（冲突 / 格式无效）。 */
      syncShotHotkeys?(payload: {
        region?: string;
        fullscreen?: string;
        window?: string;
        delayed?: string;
      }): Promise<{ ok: boolean; errors: Record<string, string> }>;
      platform: string;
      windowKind: string;
      /** F4: browser-style tear-out of a preview tab into a standalone window. */
      detachPreviewTab?(payload: {
        path?: string;
        title?: string;
        kind?: string;
        url?: string;
        line?: number;
        x?: number;
        y?: number;
      }): Promise<boolean>;
      /** F4: hand a torn-out tab back to the main AI window and close it. */
      reattachPreviewTab?(payload: {
        path?: string;
        title?: string;
        kind?: string;
        url?: string;
        line?: number;
      }): Promise<boolean>;
      /** Main AI window: reopen a detached tab in the Preview Workspace. */
      onReattachPreviewTab?(
        callback: (payload: {
          path?: string;
          title?: string;
          kind?: string;
          url?: string;
          line?: number;
        }) => void,
      ): () => void;
      /** Detached window title bar: minimize / close itself. */
      detachedWindowAction?(action: "minimize" | "close" | "hide"): Promise<boolean>;
    };
  }
}
