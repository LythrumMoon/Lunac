/**
 * 桌宠控制台控制器：组合状态 / 配置 / 动作三个域，并算出页签共用的派生值。
 * 阶段 1 · 域 A · 切片 A1b：从 `PetConsole.tsx` 原样迁出。
 */

import { MarketDownloadRing } from "../../../components/MarketDownloadRing";
import { PET_ENGINE_PLUGIN_ID, voiceEngineId } from "./types";
import type { PetConsoleProps } from "./types";
import { usePetConsoleState } from "./usePetConsoleState";
import { usePetConsoleConfig } from "./usePetConsoleConfig";
import { usePetConsoleActions } from "./usePetConsoleActions";

export function usePetConsoleCtx(props: PetConsoleProps) {
  const state = usePetConsoleState(props);
  const config = usePetConsoleConfig(props, state);
  const actions = usePetConsoleActions(props, state, config);
  const core = { ...state, ...config, ...actions };
  const {
    daemon, voiceExtra, voiceState, proactiveLive, engineReady, engineNotice, live,
    voiceImporting, proactiveDnd, installEngine,
  } = core;

  // The engine pack is installing while the daemon reports an active `pet` job;
  // until then the card offers the one-click install button.
  const engineInstalling =
    live.progress?.active === true &&
    live.progress.id === PET_ENGINE_PLUGIN_ID &&
    live.progress.kind !== "deps";
  const voiceRunning = voiceState.serverReady === true;
  const voiceReady = voiceRunning && voiceState.canSpeak === true;
  /** 当前选中的引擎 id（`zipvoice` 走无头 CLI：没有常驻服务，也没有「启动/停止」）。 */
  const voiceEngine = voiceEngineId(voiceExtra.engine);
  const voiceZipvoice = voiceEngine === "zipvoice";
  /** ZipVoice 的资产目录（后端没回状态时的兜底路径）。 */
  const voiceAssetDir =
    voiceState.modelDir ||
    voiceState.assetDir ||
    (voiceZipvoice ? "extensions/market/pet/zipvoice" : "extensions/market/pet/gsv");
  // 本地已有完整 `.zip` 但还没解压：卡片改说「一键解压安装」。
  const voiceArchivePath = (voiceState.archivePath ?? "").trim();
  const voiceArchiveReady =
    voiceState.archiveReady === true && voiceState.assetsReady === false && voiceArchivePath.length > 0;
  const voiceExtracting = voiceImporting || voiceState.extractRunning === true;
  // 只在语音包自己的依赖任务活跃（`kind = "deps"`）时挂进度快照：引擎包的
  // 安装共用同一个 `pet` id，不能抢这只环。
  const voiceProgress =
    live.progress?.active === true &&
    live.progress.id === PET_ENGINE_PLUGIN_ID &&
    live.progress.kind === "deps"
      ? live.progress
      : null;
  const engineCard =
    daemon && engineReady === false ? (
      <section className="lunac-dependency-card" aria-label="Live2D 引擎安装">
        <div className="lunac-dependency-card__meta">
          <div className="lunac-dependency-card__title">Live2D 渲染引擎未就绪</div>
          <div className="lunac-dependency-card__desc">
            桌宠需要 Live2D Cubism Core 才能渲染模型；一键装完就能回到控制台。
          </div>
          {engineNotice ? (
            <div className="lunac-dependency-card__note" role="alert">
              {engineNotice}
            </div>
          ) : null}
        </div>
        <span className="lunac-settings-pane__spacer" />
        {engineInstalling && live.progress ? (
          <MarketDownloadRing
            label="Live2D 引擎"
            downloaded={live.progress.downloaded}
            total={live.progress.total}
            paused={live.progress.paused}
            speed={live.speed}
            onPauseChange={(next) => void live.setPaused(next)}
            onCancel={() => void live.cancel()}
          />
        ) : (
          <button type="button" className="lunac-pet-btn" onClick={() => installEngine()}>
            一键安装
          </button>
        )}
      </section>
    ) : null;

  /**
   * 切片 S3：专注模式关掉后后端快照里可能还残留上一次的 `blockedReason: "dnd"`，
   * 本地先把这种情况当成「没被挡住」，不再误显示「专注勿扰中」。
   */
  const liveBlockedReason =
    !proactiveDnd && proactiveLive?.blockedReason === "dnd"
      ? null
      : (proactiveLive?.blockedReason ?? null);

  return {
    ...core,
    engineInstalling,
    voiceRunning,
    voiceReady,
    voiceEngine,
    voiceZipvoice,
    voiceAssetDir,
    voiceArchivePath,
    voiceArchiveReady,
    voiceExtracting,
    voiceProgress,
    engineCard,
    liveBlockedReason,
  };
}

export type PetConsoleCtx = ReturnType<typeof usePetConsoleCtx>;
