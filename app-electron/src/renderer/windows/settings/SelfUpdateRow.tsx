/**
 * 「设置 → 常规 → 更新」里的热更新区块（Batch 11）。
 *
 * 以前「本地源码自更新」整块塞在认知页（`MindGraphPane`）底部：检测更新这件事
 * 跟认知图谱没关系，用户也找不到。现在收口到这里，并且压缩成**一行**：
 *
 *   · 检测到更新 → 按层级分支显示「发行版下载」或「本地热更新」；
 *   · 热更新执行中 → 就在这一行下展开细线进度条（阶段 + 状态），不另开窗口；
 *   · 完成后 → 按钮直接变成「立即重启」（走已有的重启桥接）。
 *
 * 纯用户环境（没有源码仓库）如实显示「未检测到」，不弹窗、不轮询。
 */

import { useEffect, useRef, useState, useSyncExternalStore } from "react";

import {
  appendUpdatingOverlayLog,
  getUpdatingOverlay,
  patchUpdatingOverlay,
  setUpdatingOverlay,
  subscribeUpdatingOverlay,
  updatingStateFromProgress,
  UpdatingOverlayHost,
  type UpdatingOverlayStage,
  type UpdatingOverlayState,
} from "./UpdatingOverlay";

/** 编译阶段（`snapshot.phase`）→ 五阶段步骤条映射。 */
const COMPILE_PHASE_TO_STAGE: Record<string, UpdatingOverlayStage> = {
  idle: "checking",
  inspecting: "checking",
  "building-renderer": "renderer",
  "building-daemon": "daemon",
  deploying: "asar",
  done: "asar",
};

/** 阶段中文标签（界面文案只在这里拼，主进程只给机器可读的 phase）。 */
const SELF_UPDATE_PHASE_LABELS: Record<string, string> = {
  idle: "待机",
  inspecting: "检查源码",
  "building-renderer": "编译前端",
  "building-daemon": "编译后端",
  deploying: "推送产物",
  done: "已完成",
  failed: "失败",
};

/** 阶段推进百分比：细线进度条按它画长度。 */
const SELF_UPDATE_PHASE_PERCENT: Record<string, number> = {
  idle: 0,
  inspecting: 12,
  "building-renderer": 42,
  "building-daemon": 70,
  deploying: 90,
  done: 100,
  failed: 100,
};

export function selfUpdatePhaseLabel(phase: string | undefined): string {
  if (!phase) {
    return SELF_UPDATE_PHASE_LABELS.idle;
  }
  return SELF_UPDATE_PHASE_LABELS[phase] ?? phase;
}

/** 热更新与本地源码的三态对齐状态（与主进程 `UpdateAlignmentState` 对齐）。 */
export type UpdateAlignmentState = "synced" | "local_ahead" | "remote_available";

/** 三态 → 用户可读文案；`local_ahead` 明确表述为「本地热更新已对齐（开发领先）」。 */
export function selfUpdateAlignmentLabel(
  state: UpdateAlignmentState | null | undefined,
): string {
  switch (state) {
    case "local_ahead":
      return "本地热更新已对齐（开发领先）";
    case "remote_available":
      return "远端有新版可拉取";
    case "synced":
      return "已同步";
    default:
      return "";
  }
}

/** 受影响层级徽章：前端热切 / 后端热换 / 含主进程改动。 */
export function selfUpdateTierBadges(
  tiers: LunacSelfUpdateTiers | null | undefined,
): string[] {
  const labels: string[] = [];
  if (tiers?.renderer) {
    labels.push("前端热切");
  }
  if (tiers?.daemon) {
    labels.push("后端热换");
  }
  if (tiers?.main) {
    labels.push("含主进程改动");
  }
  return labels;
}

/** 受影响层级 → 更新按钮明确文案（ENG-2）。 */
export function selfUpdateActionLabel(
  tiers: LunacSelfUpdateTiers | null | undefined,
  running = false,
): string {
  if (running) {
    return "编译热推中...";
  }
  if (tiers?.main || tiers?.daemon) {
    return "热更新（重启生效）";
  }
  if (tiers?.renderer) {
    return "热更新（立即可用）";
  }
  return "本地热更新";
}

/**
 * 上游状态 → 源码目录行的简短后缀（纯文本 + 中点分隔）。
 * 未绑定源码或状态未知时不给后缀，绝不写冗长说明。
 */
export function selfUpdateUpstreamSuffix(
  upstreamState: LunacSelfUpdateSnapshot["upstreamState"],
  upstreamAhead: number,
): string {
  switch (upstreamState) {
    case "synced":
      return " · 与上游一致";
    case "behind":
      return ` · 落后上游 ${upstreamAhead} 个提交`;
    case "ahead":
      return " · 本地有未推送改动";
    case "diverged":
      return ` · 与上游分叉（落后 ${upstreamAhead}）`;
    case "offline":
      return " · 离线（仅本地状态）";
    default:
      return "";
  }
}

/** 「拉取源码」按钮文案：落后上游时带上提交数，已一致时改为「同步上游」复检。 */
export function selfUpdatePullSourceLabel(options: {
  pulling?: boolean;
  found?: boolean;
  upstreamState?: LunacSelfUpdateSnapshot["upstreamState"];
  upstreamAhead?: number;
}): string {
  if (options.pulling) {
    return "拉取中...";
  }
  if (!options.found) {
    return "拉取源码";
  }
  if (options.upstreamState === "behind") {
    return `拉取源码 (+${options.upstreamAhead ?? 0})`;
  }
  if (options.upstreamState === "synced") {
    return "同步上游";
  }
  return "拉取源码";
}

export interface SelfUpdateRowProps {
  /** 发行版（GitHub Releases）是否有更新；有则优先显示「发行版下载」。 */
  releaseHasUpdate?: boolean;
  releaseLatestVersion?: string | null;
  /** 三态对齐状态（主进程统一检测回传；缺省时由本地快照推导）。 */
  alignmentState?: UpdateAlignmentState | null;
  /** 合并后的统一「检查更新」回调（发行版 + 本地源码）。 */
  onCheckUpdate?: () => void | Promise<unknown>;
  /** 触发发行版下载；返回是否成功。 */
  onDownloadRelease?: () => void | Promise<unknown>;
  /** 一键编译并热更新（`window.lunac.triggerSelfHotUpdate`）。 */
  onHotUpdate?: () => Promise<void>;
  /** 「立即重启」走的重启桥接；缺省时不显示重启按钮。 */
  onRestart?: () => void | Promise<unknown>;
  /** 宿主已经跑过一次更新（外部快照）。 */
  hotUpdateRunning?: boolean;
}

/** 「拉取源码」桥接（主进程 `lunac:self-update-pull-source`）。 */
interface PullSourceBridge {
  pullSelfUpdateSource?: () => Promise<{
    ok: boolean;
    alreadyUpToDate?: boolean;
    needsConflictChoice?: boolean;
    sourceDir?: string;
    backupBranch?: string;
    error?: string;
    snapshot?: LunacSelfUpdateSnapshot;
  } | null>;
}

function pullSourceBridge(): PullSourceBridge {
  return (window.lunac ?? {}) as unknown as PullSourceBridge;
}

export function SelfUpdateRow({
  releaseHasUpdate = false,
  releaseLatestVersion = null,
  alignmentState = null,
  onCheckUpdate,
  onDownloadRelease,
  onHotUpdate,
  onRestart,
  hotUpdateRunning = false,
}: SelfUpdateRowProps) {
  const [snapshot, setSnapshot] = useState<LunacSelfUpdateSnapshot | null>(null);
  const [running, setRunning] = useState(false);
  const [checking, setChecking] = useState(false);
  const [note, setNote] = useState("");
  const [pullingSource, setPullingSource] = useState(false);
  const [needsRestart, setNeedsRestart] = useState(false);
  /** 上游状态后台静默复检只做一次（不阻塞首帧，失败也不弹错）。 */
  const upstreamProbeRef = useRef(false);
  /** Hot-Update V2：专属进度覆盖层的模式（compile = 编译热推；restart = 应用并重启）。 */
  const [overlayMode, setOverlayMode] = useState<"compile" | "restart" | null>(null);
  // 覆盖层是否展开以模块 store 为准（设置窗宿主里点「关闭」也能同步解开按钮锁）。
  const overlayState = useSyncExternalStore(
    subscribeUpdatingOverlay,
    getUpdatingOverlay,
    getUpdatingOverlay,
  );
  const overlayOpen = overlayState !== null;

  // 覆盖层被外部收起（如设置窗宿主里点「关闭」）时同步清掉本行模式，
  // 防止后续 snapshot 再推一次把刚关掉的错误覆盖层重新弹回来。
  useEffect(() => {
    if (!overlayOpen && overlayMode !== null) {
      setOverlayMode(null);
    }
  }, [overlayOpen, overlayMode]);

  useEffect(() => {
    let cancelled = false;
    void Promise.resolve(window.lunac?.getSelfUpdateStatus?.())
      .then((next) => {
        if (!cancelled && next) {
          setSnapshot(next);
          setRunning(Boolean(next.running));
        }
      })
      .catch(() => undefined);
    const off = window.lunac?.onSelfUpdateStatus?.((next) => {
      if (!cancelled) {
        setSnapshot(next);
        setRunning(Boolean(next.running));
        if (next.phase === "done") {
          setNeedsRestart(true);
        }
      }
    });
    return () => {
      cancelled = true;
      off?.();
    };
  }, []);

  // Slice A1：已绑定源码目录时，首帧渲染完成后在后台静默问一次上游状态
  // （主进程侧 `git fetch` 自带 5s 超时），拿到后直接刷新快照，失败保持原样。
  const sourceFound = snapshot?.found === true;
  useEffect(() => {
    if (!sourceFound || upstreamProbeRef.current) {
      return;
    }
    upstreamProbeRef.current = true;
    let cancelled = false;
    void Promise.resolve(window.lunac?.getSelfUpdateStatus?.({ fetchUpstream: true }))
      .then((next) => {
        if (!cancelled && next) {
          setSnapshot(next);
          setRunning(Boolean(next.running));
        }
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [sourceFound]);

  // 挂载 / 卸载时清理模块级覆盖层 store，避免上一次更新残留的状态跨页面遗留。
  useEffect(() => {
    setUpdatingOverlay(null);
    return () => {
      setUpdatingOverlay(null);
    };
  }, []);

  // Hot-Update V2：订阅主进程统一「应用并重启」进度广播，立刻驱动覆盖层。
  useEffect(() => {
    const off = window.lunac?.onUpdatingProgress?.((payload) => {
      const next = updatingStateFromProgress(payload);
      if (!next) {
        setOverlayMode(null);
        setUpdatingOverlay(null);
        return;
      }
      setUpdatingOverlay(next);
      setOverlayMode("restart");
      if (payload.detail) {
        appendUpdatingOverlayLog(payload.detail);
      }
    });
    return () => {
      off?.();
    };
  }, []);

  // 编译热推期间把 `selfUpdate.snapshot` 的 phase / percent / logTail 同步进覆盖层。
  useEffect(() => {
    if (overlayMode !== "compile" || !snapshot) {
      return;
    }
    if (!snapshot.running && (snapshot.phase === "idle" || snapshot.phase === "done")) {
      return;
    }
    const failed = snapshot.phase === "failed";
    patchUpdatingOverlay(
      {
        active: !failed,
        stage: failed ? "error" : COMPILE_PHASE_TO_STAGE[snapshot.phase] ?? "checking",
        percent: SELF_UPDATE_PHASE_PERCENT[snapshot.phase] ?? 0,
        title: failed ? "热更新失败" : "正在执行热更新",
        detail: failed
          ? snapshot.lastError || "本地源码热更新未完成"
          : `${selfUpdatePhaseLabel(snapshot.phase)} · 本地源码热更新`,
        error: failed ? snapshot.lastError ?? "本地源码热更新未完成" : undefined,
      },
      { keepLogTail: true },
    );
  }, [overlayMode, snapshot]);

  const openOverlay = (mode: "compile" | "restart", next: UpdatingOverlayState) => {
    setUpdatingOverlay({ ...next, logTail: [] });
    setOverlayMode(mode);
  };

  const closeOverlay = () => {
    setOverlayMode(null);
    setUpdatingOverlay(null);
  };

  const failOverlay = (message: string) => {
    setOverlayMode(null);
    patchUpdatingOverlay(
      {
        active: false,
        stage: "error",
        percent: 0,
        title: "热更新重启失败",
        detail: message,
        error: message,
      },
      { keepLogTail: true },
    );
    appendUpdatingOverlayLog(message);
    setNote(message);
  };

  const check = async () => {
    setChecking(true);
    setNote("");
    try {
      await Promise.resolve(onCheckUpdate?.());
      const next = await window.lunac?.getSelfUpdateStatus?.({ fetchUpstream: true });
      if (next) {
        setSnapshot(next);
        setRunning(Boolean(next.running));
      }
      if (next?.hasConflictRisk) {
        setNote(`本地改动与上游更新可能冲突（落后上游 ${next.upstreamAhead} 个提交），请选择下方处理方式`);
      } else if (next?.upstreamAhead && next.upstreamAhead > 0) {
        setNote(`检测到上游新增 ${next.upstreamAhead} 个提交`);
      } else if (next?.hasUpdate) {
        setNote("检测到可热更新改动");
      } else {
        setNote("源码与运行态一致");
      }
    } catch {
      setNote("检测失败");
    } finally {
      setChecking(false);
    }
  };

  /** 拉取源码：未绑定先克隆，已绑定则拉上游。冲突风险交给下方三选一。 */
  const pullSource = async () => {
    setPullingSource(true);
    setNote("");
    try {
      const receipt = await pullSourceBridge().pullSelfUpdateSource?.();
      if (receipt?.snapshot) {
        setSnapshot(receipt.snapshot);
        setRunning(Boolean(receipt.snapshot.running));
      }
      if (!receipt) {
        setNote("拉取源码失败");
        return;
      }
      if (receipt.needsConflictChoice) {
        setNote(
          `本地改动与上游更新可能冲突（落后上游 ${
            receipt.snapshot?.upstreamAhead ?? 0
          } 个提交），请选择下方处理方式`,
        );
        return;
      }
      if (!receipt.ok) {
        setNote(receipt.error || "拉取源码失败");
        return;
      }
      if (receipt.alreadyUpToDate) {
        setNote("源码已是最新");
        return;
      }
      setNote("已拉取最新源码，可点击上方热更新");
    } catch {
      setNote("拉取源码失败");
    } finally {
      setPullingSource(false);
    }
  };

  const pickSourceDir = async () => {
    setNote("");
    try {
      const next = await window.lunac?.pickSelfUpdateSourceDir?.();
      if (next) {
        setSnapshot(next);
        setRunning(Boolean(next.running));
        setNote(next.found ? `已绑定源码目录：${next.sourceDir || ""}` : "未检测到本地源码仓库");
      }
    } catch {
      setNote("更改源码目录失败");
    }
  };

  const applyStrategy = async (strategy: "merge" | "local-only" | "reset-upstream") => {
    setNote("");
    try {
      const result = await window.lunac?.syncSelfUpdateSource?.(strategy);
      if (result?.snapshot) {
        setSnapshot(result.snapshot);
        setRunning(Boolean(result.snapshot.running));
      }
      if (!result?.ok) {
        setNote(result?.error || "同步上游源码失败");
        return;
      }
      if (strategy === "reset-upstream") {
        setNote(
          result.backupBranch
            ? `已同步上游，本地改动保留在备份分支 ${result.backupBranch}`
            : "已同步上游，本地改动已备份",
        );
      } else if (strategy === "merge") {
        setNote(
          result.backupBranch
            ? `已合并上游，合并前状态备份在 ${result.backupBranch}`
            : "已合并上游",
        );
      }
      await runHotUpdate();
    } catch {
      setNote("同步上游源码失败");
    }
  };

  /** 「本地对齐」：以本地源码 HEAD 重新编译热推，让运行态构建与源码对齐。 */
  const alignLocalSource = async () => {
    if (snapshot?.found !== true) {
      setNote("未检测到本地源码仓库，无法本地对齐");
      return;
    }
    await runHotUpdate();
  };

  /** Hot-Update V2「立即重启」：先进专属覆盖层，再走统一应用并重启。 */
  const runApplyAndRestart = async () => {
    setNote("");
    openOverlay("restart", {
      active: true,
      stage: "checking",
      percent: 8,
      title: "正在应用热更新并重启",
      detail: "检查待生效的更新产物",
    });
    appendUpdatingOverlayLog("开始应用热更新并重启");
    const apply = window.lunac?.applyHotUpdateAndRestart;
    if (typeof apply !== "function") {
      // 旧 preload 没有统一入口：优雅回退到已有的重启桥接。
      patchUpdatingOverlay(
        {
          active: true,
          stage: "relaunch",
          percent: 80,
          title: "正在重启 Lunac",
          detail: "旧版重启桥接：直接重新拉起应用",
        },
        { keepLogTail: true },
      );
      appendUpdatingOverlayLog("旧版 preload：回退到直接重启");
      try {
        const result = await Promise.resolve(
          onRestart ? onRestart() : window.lunac?.relaunchApp?.(),
        );
        if (result === false) {
          failOverlay("重启桥接不可用，请手动重启 Lunac");
        }
      } catch (error) {
        failOverlay(error instanceof Error ? error.message : String(error));
      }
      return;
    }
    try {
      const result = await apply();
      if (result && result.ok === false) {
        failOverlay(result.error || "热更新重启失败");
      }
    } catch (error) {
      failOverlay(error instanceof Error ? error.message : String(error));
    }
  };

  const runHotUpdate = async () => {
    if (overlayOpen) {
      return;
    }
    setRunning(true);
    setNote("");
    openOverlay("compile", {
      active: true,
      stage: "checking",
      percent: 8,
      title: "正在执行热更新",
      detail: "检查源码与待编译层级",
    });
    appendUpdatingOverlayLog("开始本地源码热更新");
    let restartNeeded = false;
    try {
      if (onHotUpdate) {
        await onHotUpdate();
      } else {
        const receipt = await window.lunac?.triggerSelfHotUpdate?.();
        if (receipt?.snapshot) {
          setSnapshot(receipt.snapshot);
          setRunning(Boolean(receipt.snapshot.running));
        }
        if (!receipt?.ok) {
          failOverlay(receipt?.lastError || "一键热更新失败");
          return;
        }
        if (receipt.needsRestartForMain) {
          setNote("前端与后端已热切；主进程改动需重启 Lunac 才生效");
          restartNeeded = true;
        } else if (receipt.snapshot?.pendingRestart) {
          setNote("热更新产物已部署，正在重启以完成替换");
          restartNeeded = true;
        } else {
          setNote("已推送，空闲时自动生效");
        }
      }
      setNeedsRestart(true);
    } catch {
      failOverlay("一键热更新失败");
      return;
    } finally {
      setRunning(false);
    }
    if (!onHotUpdate && restartNeeded) {
      // 更新确确实实完成、且需要重启才生效：直接接入统一「立即重启」流程。
      await runApplyAndRestart();
      return;
    }
    closeOverlay();
  };

  const phase = snapshot?.phase ?? "idle";
  const busy = running || hotUpdateRunning || overlayOpen;
  const percent = SELF_UPDATE_PHASE_PERCENT[phase] ?? 0;
  /** Batch 4B：磁盘里的重置标记也要让「立即重启」可点击。 */
  const showRestart = needsRestart || Boolean(snapshot?.pendingRestart);
  const upstreamAhead = snapshot?.upstreamAhead ?? 0;
  const sourceDirLabel = snapshot?.sourceDir || "";
  const defaultSourceDir = snapshot?.defaultSourceDir ?? "<Lunac目录>\\core";
  const upstreamState = snapshot?.upstreamState;
  const upstreamSuffix = selfUpdateUpstreamSuffix(upstreamState, upstreamAhead);
  /**
   * 三态对齐状态：优先用主进程回传值；缺省时由快照推导（源码存在且构建 commit
   * 与源码 HEAD 一致 = 本地已对齐）。
   */
  const resolvedAlignment: UpdateAlignmentState =
    alignmentState ??
    (snapshot?.found
      ? snapshot.lastDeployedCommit &&
        snapshot.sourceCommit &&
        snapshot.lastDeployedCommit === snapshot.sourceCommit &&
        (snapshot.upstreamState === "ahead" || releaseHasUpdate)
        ? "local_ahead"
        : snapshot.upstreamState === "behind" ||
            snapshot.upstreamState === "diverged" ||
            upstreamAhead > 0 ||
            releaseHasUpdate
          ? "remote_available"
          : "synced"
      : releaseHasUpdate
        ? "remote_available"
        : "synced");
  const alignmentLabel = selfUpdateAlignmentLabel(resolvedAlignment);
  /** 开发领先态：本地热更已对齐源码 HEAD，绝不误报「有新版本更新」提示。 */
  const developerAhead = resolvedAlignment === "local_ahead";
  const remoteAvailable = resolvedAlignment === "remote_available";
  const pullSourceLabel = selfUpdatePullSourceLabel({
    pulling: pullingSource,
    found: snapshot?.found === true,
    upstreamState,
    upstreamAhead,
  });
  const pullSourceState =
    snapshot?.found !== true
      ? "idle"
      : upstreamState === "behind"
        ? "ready"
        : upstreamState === "synced"
          ? "up-to-date"
          : "idle";

  return (
    <div className="lunac-self-update-row" data-testid="self-update-row">
      <div className="lunac-settings-open-row">
        <span className="lunac-settings-row__label">
          更新
          <span className="lunac-settings-open-row__desc">
            {snapshot?.found
              ? `已绑定本地源码 · 当前版本 ${snapshot?.currentVersion || "—"} · 提交 ${
                  snapshot?.sourceCommit || "—"
                }`
              : "未检测到本地源码仓库，仅检查发行版更新。"}
          </span>
          {alignmentLabel ? (
            <span
              className="lunac-self-update__badge"
              data-testid="self-update-alignment"
              data-kind={
                resolvedAlignment === "remote_available"
                  ? "update"
                  : resolvedAlignment === "local_ahead"
                    ? "aligned"
                    : "synced"
              }
            >
              {alignmentLabel}
            </span>
          ) : null}
        </span>
        <span className="lunac-settings-row__actions">
          {showRestart ? (
            <button
              type="button"
              className="lunac-settings-pill-btn"
              data-testid="self-update-restart-btn"
              disabled={busy}
              onClick={() => void runApplyAndRestart()}
            >
              立即重启
            </button>
          ) : developerAhead ? (
            <button
              type="button"
              className="lunac-settings-pill-btn"
              data-testid="self-update-run-btn"
              data-state="up-to-date"
              disabled
            >
              本地已对齐
            </button>
          ) : releaseHasUpdate && remoteAvailable ? (
            <button
              type="button"
              className="lunac-settings-pill-btn"
              data-testid="self-update-run-btn"
              disabled={busy}
              onClick={() => void onDownloadRelease?.()}
            >
              发行版下载{releaseLatestVersion ? ` ${releaseLatestVersion}` : ""}
            </button>
          ) : snapshot?.found && snapshot.hasUpdate && remoteAvailable ? (
            <button
              type="button"
              className="lunac-settings-pill-btn"
              data-testid="self-update-run-btn"
              data-state="ready"
              disabled={busy}
              onClick={() => void runHotUpdate()}
            >
              {selfUpdateActionLabel(snapshot?.tiers, running)}
            </button>
          ) : (
            <button
              type="button"
              className="lunac-settings-pill-btn"
              data-testid="self-update-run-btn"
              data-state="up-to-date"
              disabled
            >
              {resolvedAlignment === "remote_available"
                ? "远端有新版可拉取"
                : resolvedAlignment === "synced"
                  ? "已同步"
                  : "已是最新"}
            </button>
          )}
          <button
            type="button"
            className="lunac-settings-link-btn"
            data-testid="self-update-check-btn"
            disabled={busy || checking}
            onClick={() => void check()}
          >
            {checking ? "检查中..." : "检查更新"}
          </button>
        </span>
      </div>

      {/* Wave 5B：版本更新区与源码目录区的清晰分界线。 */}
      <div
        className="lunac-self-update-divider"
        role="separator"
        aria-label="更新与源码目录分界"
        data-testid="self-update-divider"
      >
        <span className="lunac-self-update-divider__label">源码目录</span>
      </div>

      {/* Batch 4B：源码目录子行（本地对齐 / 拉取源码 / 更改目录 / 在工作区预览）。 */}
      <div className="lunac-self-update-source-row" data-testid="self-update-source-row">
        <span className="lunac-settings-row__label">
          源码目录
          <span className="lunac-settings-open-row__desc">
            {snapshot?.found
              ? `${sourceDirLabel || "已绑定"}${upstreamSuffix}`
              : `未下载（默认位置：${defaultSourceDir}）`}
          </span>
        </span>
        <span className="lunac-settings-row__actions">
          <button
            type="button"
            className="lunac-settings-pill-btn"
            data-testid="self-update-align-local-btn"
            disabled={busy || pullingSource || snapshot?.found !== true}
            onClick={() => void alignLocalSource()}
          >
            本地对齐
          </button>
          <button
            type="button"
            className="lunac-settings-pill-btn"
            data-testid="self-update-pull-source-btn"
            data-state={pullSourceState}
            disabled={busy || pullingSource}
            onClick={() => void pullSource()}
          >
            {pullSourceLabel}
          </button>
          {snapshot?.found ? (
            <button
              type="button"
              className="lunac-settings-pill-btn"
              data-testid="self-update-preview-source-btn"
              disabled={busy}
              onClick={() => void window.lunac?.openSourceInPreview?.(sourceDirLabel)}
            >
              在工作区预览
            </button>
          ) : null}
          <button
            type="button"
            className="lunac-settings-link-btn"
            data-testid="self-update-pick-source-btn"
            disabled={busy || pullingSource}
            onClick={() => void pickSourceDir()}
          >
            更改目录
          </button>
        </span>
      </div>

      {/* Batch 4B：本地改动与上游更新冲突时的三选一内联条。 */}
      {snapshot?.hasConflictRisk ? (
        <div className="lunac-self-update-conflict" data-testid="self-update-conflict-bar">
          <span className="lunac-self-update-conflict__hint">
            {`本地改动与上游更新（落后 ${upstreamAhead} 个提交）可能冲突，合并或重置前会自动创建备份分支`}
          </span>
          <span className="lunac-self-update-conflict__actions">
            <button
              type="button"
              className="lunac-settings-pill-btn"
              data-testid="self-update-strategy-merge"
              disabled={busy}
              onClick={() => void applyStrategy("merge")}
            >
              安全合并后更新
            </button>
            <button
              type="button"
              className="lunac-settings-pill-btn"
              data-testid="self-update-strategy-local"
              disabled={busy}
              onClick={() => void applyStrategy("local-only")}
            >
              仅本地热更新
            </button>
            <button
              type="button"
              className="lunac-settings-pill-btn"
              data-testid="self-update-strategy-reset"
              disabled={busy}
              onClick={() => void applyStrategy("reset-upstream")}
            >
              放弃本地并同步上游
            </button>
          </span>
        </div>
      ) : null}

      {busy ? (
        <div className="lunac-self-update-row__progress" data-testid="self-update-progress">
          <div className="lunac-self-update-row__track" aria-hidden="true">
            <span
              className="lunac-self-update-row__fill"
              style={{ width: `${Math.max(6, percent)}%` }}
            />
          </div>
          <span className="lunac-self-update-row__phase" role="status">
            {selfUpdatePhaseLabel(phase)} · {running ? "编译热推中" : "处理中"}
          </span>
        </div>
      ) : null}

      {note ? (
        <div className="lunac-settings-note" role="status">
          {note}
        </div>
      ) : null}

      <UpdatingOverlayHost
        logTail={overlayMode === "compile" ? snapshot?.logTail : undefined}
      />
    </div>
  );
}
