import { consumePostInstallAlign } from "./releaseUpdater";
import {
  alignLocalSourceFingerprint,
  detectSourceRepo,
  downloadSourceRepo,
  inspectSourceUpdate,
  syncSourceWithStrategy,
  type SelfUpdateRunStatus,
  type SelfUpdateSnapshot,
} from "./selfSourceUpdate";

/**
 * 自更新的主进程胶水：源码拉取（`lunac:self-update-pull-source`）与发行版安装后的
 * 本地对齐。`main/index.ts` 只留几行注册，逻辑与判定都收在这里，便于单测。
 */

/** 源码拉取回执；`snapshot` 一律是最新快照，渲染层直接刷新界面。 */
export interface PullSourceReceipt {
  ok: boolean;
  /** 已绑定源码目录且与上游一致（没有可拉取的提交）。 */
  alreadyUpToDate?: boolean;
  /** 本地改动与上游更新可能冲突：交由渲染层的三选一内联条处理。 */
  needsConflictChoice?: boolean;
  sourceDir?: string;
  backupBranch?: string;
  error?: string;
  snapshot: SelfUpdateSnapshot;
}

export interface PullSourceDeps {
  lunacRoot: string;
  currentVersion: string;
  runStatus?: SelfUpdateRunStatus | null;
  /** 当前绑定的源码仓库（未绑定返回 `null`）。 */
  detectSourceDir: () => string | null;
  /** 拉取后的统一快照读取（与界面首帧同一口径）。 */
  snapshot: (sourceDir: string | null) => Promise<SelfUpdateSnapshot>;
}

/**
 * 拉取源码：未绑定先克隆到默认 `<lunacRoot>/core`；已绑定则先 `fetch` 再判断——
 * 有冲突风险原样交回渲染层（绝不擅自合并），落后上游用 `merge` 策略同步，
 * 已是最新则直接回执 `alreadyUpToDate`。
 */
export async function pullSourceForSelfUpdate(deps: PullSourceDeps): Promise<PullSourceReceipt> {
  const bound = deps.detectSourceDir();
  if (!bound) {
    const downloaded = await downloadSourceRepo(deps.lunacRoot);
    return { ...downloaded, snapshot: await deps.snapshot(downloaded.sourceDir) };
  }
  const inspected = await inspectSourceUpdate(deps.lunacRoot, bound, {
    currentVersion: deps.currentVersion,
    runStatus: deps.runStatus ?? null,
    fetchUpstream: true,
  });
  if (inspected.hasConflictRisk) {
    return { ok: false, needsConflictChoice: true, snapshot: inspected };
  }
  if (inspected.upstreamAhead > 0) {
    const synced = await syncSourceWithStrategy(deps.lunacRoot, bound, "merge");
    return {
      ok: synced.ok,
      backupBranch: synced.backupBranch,
      error: synced.error,
      snapshot: await deps.snapshot(bound),
    };
  }
  return { ok: true, alreadyUpToDate: true, snapshot: inspected };
}

export interface ReleaseAlignDeps {
  lunacRoot: string;
  currentVersion: string;
  /** 探测到的本地源码仓库；`null` = 纯用户环境，直接跳过。 */
  sourceDir: string | null;
}

/**
 * 发行版安装后的自动本地对齐：命中 `consumePostInstallAlign` 才对齐一次，
 * 把当前本地源码记为「已对齐」，界面回到「已是最新」。返回是否真的对齐了。
 */
export async function alignAfterReleaseInstall(deps: ReleaseAlignDeps): Promise<boolean> {
  if (!deps.sourceDir) {
    return false;
  }
  if (!consumePostInstallAlign(deps.lunacRoot, deps.currentVersion)) {
    return false;
  }
  await alignLocalSourceFingerprint(deps.lunacRoot, deps.sourceDir, {
    currentVersion: deps.currentVersion,
  });
  return true;
}

/** 启动期探测 + 自动对齐（探测逻辑也收在这里，`index.ts` 只写一行调用）。 */
export async function alignLocalSourceOnBoot(
  lunacRoot: string,
  currentVersion: string,
): Promise<boolean> {
  const sourceDir = detectSourceRepo(lunacRoot, []);
  return alignAfterReleaseInstall({ lunacRoot, currentVersion, sourceDir });
}
