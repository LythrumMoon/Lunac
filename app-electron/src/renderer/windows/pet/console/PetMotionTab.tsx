/**
 * 桌宠控制台 · motion 页签。
 * 阶段 1 · 域 A · 切片 A1b：从 `PetConsole.tsx` 原样迁出。
 */

import { fillPercent, clockOf } from "./types";
import { Card, LoopIcon, PencilIcon, PlayIcon, StopIcon } from "./ui";
import type { PetConsoleCtx } from "./usePetConsoleCtx";

export function PetMotionTab({ ctx }: { ctx: PetConsoleCtx }) {
  const {
    playingMotion, playingChain, progress, chainLoops, motionList, chainList, activeMotion,
    activeChain, motionLoopsOn, activeChainTotal, flash, toggleMotionLoop, runMotion,
    toggleChainLoop, runChain,
  } = ctx;

  return (
          <>
            <Card title="动作（点行内的播放 / 循环 / 编辑图标操作）">
              <div className="lunac-pet-toolbar">
                <button type="button" className="lunac-pet-btn">
                  新建动作
                </button>
                <span className="lunac-pet-note lunac-pet-note--inline">
                  循环 / 编辑 / 停止都在每行右侧的图标里；物理参数默认就写进新动作。
                </span>
              </div>
              <div
                className="lunac-pet-progress"
                data-testid="motion-progress-bar"
                data-playing={playingMotion ? "true" : "false"}
              >
                <div className="lunac-pet-progress__head">
                  <span className="lunac-pet-progress__name">
                    {activeMotion?.name ?? "当前无播放中动作"}
                  </span>
                  <span className="lunac-pet-progress__time">
                    {clockOf(progress.elapsed)} / {clockOf(activeMotion?.duration ?? 4)}
                  </span>
                </div>
                <div className="lunac-pet-progress__track">
                  <div
                    className="lunac-pet-progress__fill"
                    data-animating={playingMotion ? "true" : "false"}
                    style={{
                      width: playingMotion
                        ? fillPercent(progress.elapsed, 0, activeMotion?.duration ?? 4)
                        : "0%",
                    }}
                  />
                </div>
              </div>
              <div className="lunac-pet-rows">
                {motionList.length === 0 ? (
                  <div className="lunac-pet-empty">还没有动作</div>
                ) : (
                  motionList.map((motion, index) => (
                    <div
                      key={motion.id}
                      className="lunac-pet-row"
                      data-playing={playingMotion === motion.id ? "true" : "false"}
                    >
                      <span className="lunac-pet-row__name">
                        {motion.name} #{index + 1}
                      </span>
                      <div className="lunac-pet-row__actions">
                        <button
                          type="button"
                          className="lunac-pet-icon-btn"
                          aria-label={`播放 ${motion.name}`}
                          data-active={playingMotion === motion.id ? "true" : "false"}
                          onClick={() => runMotion(motion)}
                        >
                          {playingMotion === motion.id ? <StopIcon /> : <PlayIcon />}
                        </button>
                        <button
                          type="button"
                          className="lunac-pet-icon-btn"
                          aria-label={`循环 ${motion.name}`}
                          aria-pressed={motionLoopsOn(motion)}
                          data-active={motionLoopsOn(motion) ? "true" : "false"}
                          onClick={() => toggleMotionLoop(motion)}
                        >
                          <LoopIcon />
                        </button>
                        <button
                          type="button"
                          className="lunac-pet-icon-btn"
                          aria-label={`编辑 ${motion.name}`}
                          onClick={() => flash(`编辑动作 ${motion.name}`)}
                        >
                          <PencilIcon />
                        </button>
                      </div>
                    </div>
                  ))
                )}
              </div>
              <div className="lunac-pet-note">
                动作来自模型目录下的 *.motion3.json；「编辑」里有参数链。
              </div>
            </Card>
            <Card title="动作链（把多个动作串起来）">
              <div className="lunac-pet-toolbar">
                <button type="button" className="lunac-pet-btn">
                  新建动作链
                </button>
                <span className="lunac-pet-note lunac-pet-note--inline">
                  每行同样只有播放 / 循环 / 编辑三个图标（再点播放就是停止）。
                </span>
              </div>
              <div
                className="lunac-pet-progress"
                data-testid="chain-progress-bar"
                data-playing={playingChain ? "true" : "false"}
              >
                <div className="lunac-pet-progress__head">
                  <span className="lunac-pet-progress__name">
                    {activeChain?.name ?? "当前无播放中动作链"}
                  </span>
                  <span className="lunac-pet-progress__step">
                    步骤 {progress.step}/{activeChain?.steps?.length ?? 0}
                  </span>
                  <span className="lunac-pet-progress__time">
                    {clockOf(progress.elapsed)} / {clockOf(activeChainTotal)}
                  </span>
                </div>
                <div className="lunac-pet-progress__track">
                  <div
                    className="lunac-pet-progress__fill"
                    data-animating={playingChain ? "true" : "false"}
                    style={{
                      width: playingChain ? fillPercent(progress.elapsed, 0, activeChainTotal) : "0%",
                    }}
                  />
                </div>
              </div>
              <div className="lunac-pet-rows">
                {chainList.length === 0 ? (
                  <div className="lunac-pet-empty">还没有动作链</div>
                ) : (
                  chainList.map((chain, index) => (
                    <div
                      key={chain.id}
                      className="lunac-pet-row"
                      data-playing={playingChain === chain.id ? "true" : "false"}
                    >
                      <span className="lunac-pet-row__name">
                        {chain.name} #{index + 1}
                      </span>
                      <div className="lunac-pet-row__actions">
                        <button
                          type="button"
                          className="lunac-pet-icon-btn"
                          aria-label={`播放 ${chain.name}`}
                          data-active={playingChain === chain.id ? "true" : "false"}
                          onClick={() => runChain(chain)}
                        >
                          {playingChain === chain.id ? <StopIcon /> : <PlayIcon />}
                        </button>
                        <button
                          type="button"
                          className="lunac-pet-icon-btn"
                          aria-label={`循环 ${chain.name}`}
                          aria-pressed={chainLoops[chain.id] ?? Boolean(chain.loop)}
                          data-active={
                            (chainLoops[chain.id] ?? Boolean(chain.loop)) ? "true" : "false"
                          }
                          onClick={() => toggleChainLoop(chain)}
                        >
                          <LoopIcon />
                        </button>
                        <button
                          type="button"
                          className="lunac-pet-icon-btn"
                          aria-label={`编辑 ${chain.name}`}
                          onClick={() => flash(`编辑动作链 ${chain.name}`)}
                        >
                          <PencilIcon />
                        </button>
                      </div>
                    </div>
                  ))
                )}
              </div>
              <div className="lunac-pet-note">
                动作链随模型文件夹一起保存（lunac.pet.json 的 chains 段）。
              </div>
            </Card>
          </>
  );
}
