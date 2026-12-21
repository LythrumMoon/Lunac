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

import { useEffect, useState } from "react";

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

export interface SelfUpdateRowProps {
  /** 发行版（GitHub Releases）是否有更新；有则优先显示「发行版下载」。 */
  releaseHasUpdate?: boolean;
  releaseLatestVersion?: string | null;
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

export function SelfUpdateRow({
  releaseHasUpdate = false,
  releaseLatestVersion = null,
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
  const [needsRestart, setNeedsRestart] = useState(false);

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

  const check = async () => {
    setChecking(true);
    setNote("");
    try {
      await Promise.resolve(onCheckUpdate?.());
      const next = await window.lunac?.getSelfUpdateStatus?.();
      if (next) {
        setSnapshot(next);
        setRunning(Boolean(next.running));
      }
      setNote(next?.hasUpdate ? "检测到可热更新改动" : "源码与运行态一致");
    } catch {
      setNote("检测失败");
    } finally {
      setChecking(false);
    }
  };

  const runHotUpdate = async () => {
    setRunning(true);
    setNote("");
    try {
      if (onHotUpdate) {
        await onHotUpdate();
      } else {
        const receipt = await window.lunac?.triggerSelfHotUpdate?.();
        if (receipt?.snapshot) {
          setSnapshot(receipt.snapshot);
        }
        if (!receipt?.ok) {
          setNote("一键热更新未完成");
        } else if (receipt.needsRestartForMain) {
          setNote("前端与后端已热切；主进程改动需重启 Lunac 才生效");
          setNeedsRestart(true);
        } else {
          setNote("已推送，空闲时自动生效");
          setNeedsRestart(true);
        }
      }
      setNeedsRestart(true);
    } catch {
      setNote("一键热更新失败");
    } finally {
      setRunning(false);
    }
  };

  const phase = snapshot?.phase ?? "idle";
  const busy = running || hotUpdateRunning;
  const percent = SELF_UPDATE_PHASE_PERCENT[phase] ?? 0;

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
        </span>
        <span className="lunac-settings-row__actions">
          {needsRestart ? (
            <button
              type="button"
              className="lunac-settings-pill-btn"
              data-testid="self-update-restart-btn"
              disabled={busy}
              onClick={() => void onRestart?.()}
            >
              立即重启
            </button>
          ) : releaseHasUpdate ? (
            <button
              type="button"
              className="lunac-settings-pill-btn"
              data-testid="self-update-run-btn"
              disabled={busy}
              onClick={() => void onDownloadRelease?.()}
            >
              发行版下载{releaseLatestVersion ? ` ${releaseLatestVersion}` : ""}
            </button>
          ) : (
            <button
              type="button"
              className="lunac-settings-pill-btn"
              data-testid="self-update-run-btn"
              disabled={busy || !snapshot?.found || !snapshot?.hasUpdate}
              onClick={() => void runHotUpdate()}
            >
              {selfUpdateActionLabel(snapshot?.tiers, running)}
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
    </div>
  );
}
