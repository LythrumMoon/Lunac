/**
 * 桌宠控制台 · proactive 页签。
 * 阶段 1 · 域 A · 切片 A1b：从 `PetConsole.tsx` 原样迁出。
 */

import {
  petPost,
  formatCountdown,
  formatClock,
  proactiveBlockedLabel,
  PET_PROACTIVE_FREQUENCIES,
  PROACTIVE_SCENES,
} from "./types";
import { Card, ToggleSwitch } from "./ui";
import type { PetConsoleCtx } from "./usePetConsoleCtx";

export function PetProactiveTab({ ctx }: { ctx: PetConsoleCtx }) {
  const {
    daemon, localConfig, proactiveDraft, proactiveCooldownSecs, proactiveOverlay, overlayStop,
    proactiveTestBusy, proactiveLast, proactiveLive, proactiveDnd, setProactiveDnd,
    proactiveScenes, setProactiveScenes, flash, commitProactive, commitProactiveCooldown,
    commitProactiveOverlay, testProactive, liveBlockedReason,
  } = ctx;

  return (
          <div className="lunac-pet-bento">
            <Card title="主动反应总控">
              <div className="lunac-pet-row">
                <ToggleSwitch
                  on={proactiveDraft.enabled}
                  label="开启主动搭话（即时生效）"
                  onChange={commitProactive}
                />
                <span className="lunac-pet-status" data-ready={proactiveDraft.enabled ? "true" : "false"}>
                  {!proactiveDraft.enabled
                    ? "已静默"
                    : localConfig.visible === false
                      ? "已暂停 · 桌宠未显示"
                      : (proactiveBlockedLabel(liveBlockedReason) ??
                        (proactiveLive && proactiveLive.nextTriggerInSecs !== null
                          ? proactiveLive.nextTriggerInSecs > 0
                            ? `运行中 · 下次搭话 ${formatCountdown(proactiveLive.nextTriggerInSecs)}`
                            : "运行中 · 即将触发"
                          : `运行中 · 冷却 ${proactiveCooldownSecs}s`))}
                </span>
              </div>
              <div className="lunac-pet-field">
                <span className="lunac-pet-field__label">搭话频次</span>
                <div className="lunac-pet-pills" role="group" aria-label="主动搭话频次">
                  {PET_PROACTIVE_FREQUENCIES.map((item) => (
                    <button
                      key={item.secs}
                      type="button"
                      className="lunac-pet-pill"
                      data-active={proactiveCooldownSecs === item.secs ? "true" : "false"}
                      aria-pressed={proactiveCooldownSecs === item.secs}
                      onClick={() => {
                        commitProactiveCooldown(item.secs, item.label);
                      }}
                    >
                      {item.label}
                    </button>
                  ))}
                </div>
              </div>
              <div className="lunac-pet-row">
                <ToggleSwitch
                  on={proactiveDnd}
                  label="专注模式（全屏/游戏时自动免打扰）"
                  onChange={(next) => {
                    setProactiveDnd(next);
                    flash(next ? "已开启专注模式" : "已关闭专注模式");
                    if (daemon) {
                      void petPost("/api/pet/proactive", { dnd: next }).catch(() => undefined);
                    }
                  }}
                />
              </div>
              <div className="lunac-pet-row">
                <ToggleSwitch
                  on={proactiveOverlay}
                  label="视觉反馈（触发时同步圈选屏幕焦点）"
                  onChange={commitProactiveOverlay}
                />
                <button
                  type="button"
                  className="lunac-pet-btn lunac-pet-btn--primary"
                  onClick={testProactive}
                  disabled={proactiveTestBusy}
                >
                  测试主动反应
                </button>
              </div>
              {overlayStop || proactiveLast ? (
                <div className="lunac-pet-note" role="status">
                  {proactiveLast ? `最近一次：${proactiveLast}` : overlayStop}
                </div>
              ) : proactiveLive && proactiveLive.lastFiredAt ? (
                <div className="lunac-pet-note" role="status">
                  {`最近触发：${formatClock(proactiveLive.lastFiredAt)}${
                    proactiveLive.lastReason === "heartbeat" ? " · 主动搭话" : ""
                  }`}
                </div>
              ) : (
                <div className="lunac-pet-note">
                  事件驱动 + 零空闲差分哨兵；圈选提示只在触发时短暂出现，按 Esc 急停。
                </div>
              )}
            </Card>
            <Card title="场景触发器">
              <div className="lunac-pet-scene-list">
                {PROACTIVE_SCENES.map((scene) => (
                  <div key={scene.id} className="lunac-pet-scene-row">
                    <div className="lunac-pet-scene-row__meta">
                      <span className="lunac-pet-scene-row__title">{scene.label}</span>
                      <span className="lunac-pet-scene-row__desc">{scene.desc}</span>
                    </div>
                    <ToggleSwitch
                      on={proactiveScenes[scene.id] !== false}
                      label={scene.label}
                      hideLabel
                      onChange={(next) => {
                        const nextScenes = { ...proactiveScenes, [scene.id]: next };
                        setProactiveScenes(nextScenes);
                        flash(`${scene.label}已${next ? "开启" : "关闭"}`);
                        if (daemon) {
                          void petPost("/api/pet/proactive", { scenes: nextScenes }).catch(
                            () => undefined,
                          );
                        }
                      }}
                    />
                  </div>
                ))}
              </div>
            </Card>
          </div>
  );
}
