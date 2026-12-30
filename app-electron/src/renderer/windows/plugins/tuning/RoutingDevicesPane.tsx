/**
 * 分页 1「路由与设备」：音频模式 / 信号链路拓扑 / 路由诊断中心 + 物理输出与性能。
 *
 * 所有原先挤在顶栏里的长文案、设备下拉、缓冲档位与 DAC 直通都收拢到这一页；
 * 诊断提醒的「不再提醒」写入 `localStorage`，点完即从列表和顶栏圆点消失。
 */

import { buildRoutingAlerts } from "./adapter";
import { friendlyDeviceName } from "./model";
import { BUFFER_PROFILES, type GlobalOutputDevice } from "./types";

import type { TuningPaneContext } from "./context";

export function RoutingDevicesPane({ ctx }: { ctx: TuningPaneContext }) {
  const {
    activeBufferProfile,
    audioMode,
    dismissedAlerts,
    dismissAlert,
    engineLabel,
    globalStatus,
    physicalOutputs,
    restoreDismissedAlerts,
    selectGlobal,
    selectInternal,
    selectedDevice,
    switchGlobalOutput,
    toggleDacDirect,
  } = ctx;

  const alerts = buildRoutingAlerts(audioMode, globalStatus);
  const activeAlerts = alerts.filter(
    (alert) => !dismissedAlerts.includes(alert.signature),
  );
  const hasDismissed = dismissedAlerts.length > 0;

  const virtualCardLabel =
    friendlyDeviceName(globalStatus?.cableInputName) || "Lunac 虚拟声卡（16ch）";
  const cableOutputLabel =
    friendlyDeviceName(globalStatus?.cableOutputName) || "CABLE Output";
  const outputLabel =
    friendlyDeviceName(selectedDevice?.name) || "未选择物理输出";
  const modeHint =
    audioMode === "global"
      ? `系统入口已托管至 ${virtualCardLabel} · 回采 ${cableOutputLabel}`
      : "Lunac 播放器 · 内部 DSP";

  const flowNodes =
    audioMode === "global"
      ? ["系统应用", `${virtualCardLabel}`, `回采 ${cableOutputLabel}`, "DSP 引擎", outputLabel]
      : ["Lunac 播放器", "DSP 引擎", outputLabel];

  return (
    <div
      className="lunac-tuning__subpanel lunac-tuning__routing"
      role="tabpanel"
      id="tuning-subpanel-routing"
      aria-labelledby="tuning-subtab-routing"
    >
      {/* 左列：音频路由与信号链路 + 路由诊断中心 */}
      <div className="lunac-tuning__routing-col">
        <section className="lunac-tuning__route-card">
          <header className="lunac-tuning__route-head">
            <div>
              <span className="lunac-tuning__kicker">AUDIO ROUTING</span>
              <strong className="lunac-tuning__route-title">音频模式</strong>
            </div>
          </header>
          <div
            className="lunac-tuning__mode-switch"
            role="radiogroup"
            aria-label="音频模式"
            data-mode={audioMode}
            data-testid="tuning-mode-switch"
          >
            <button
              type="button"
              role="radio"
              aria-label="内部"
              aria-checked={audioMode === "internal"}
              className="lunac-tuning__mode-option"
              data-active={audioMode === "internal" ? "true" : "false"}
              onClick={selectInternal}
            >
              内部
            </button>
            <button
              type="button"
              role="radio"
              aria-label="全局"
              aria-checked={audioMode === "global"}
              className="lunac-tuning__mode-option"
              data-active={audioMode === "global" ? "true" : "false"}
              onClick={selectGlobal}
            >
              全局
            </button>
          </div>
          <p className="lunac-tuning__mode-hint" data-testid="tuning-mode-hint">
            {modeHint}
          </p>
        </section>

        <section className="lunac-tuning__route-card" data-testid="tuning-signal-flow">
          <header className="lunac-tuning__route-head">
            <div>
              <span className="lunac-tuning__kicker">SIGNAL CHAIN</span>
              <strong className="lunac-tuning__route-title">信号链路</strong>
            </div>
            <span className="lunac-tuning__route-badge" data-active={audioMode === "global" ? "true" : "false"}>
              {audioMode === "global" ? "全局 DSP" : "内部 DSP"}
            </span>
          </header>
          <ol className="lunac-tuning__flow">
            {flowNodes.map((node, index) => (
              <li key={`${node}-${index}`} className="lunac-tuning__flow-item">
                <span className="lunac-tuning__flow-node" data-last={index === flowNodes.length - 1 ? "true" : "false"}>
                  {node}
                </span>
                {index < flowNodes.length - 1 ? (
                  <span className="lunac-tuning__flow-arrow" aria-hidden="true">
                    →
                  </span>
                ) : null}
              </li>
            ))}
          </ol>
          <div className="lunac-tuning__route-meta">
            <span className="lunac-tuning__telemetry" data-testid="tuning-engine-badge">
              {engineLabel}
            </span>
            <span className="lunac-tuning__telemetry" data-testid="tuning-latency-badge">
              {`${Math.round(globalStatus?.latencyMs ?? 0)} ms`}
            </span>
            <span className="lunac-tuning__telemetry" data-testid="tuning-underrun-badge">
              {`断流 ${globalStatus?.underrunCount ?? 0}`}
            </span>
          </div>
        </section>

        <section className="lunac-tuning__route-card" data-testid="tuning-routing-diagnostics">
          <header className="lunac-tuning__route-head">
            <div>
              <span className="lunac-tuning__kicker">DIAGNOSTICS</span>
              <strong className="lunac-tuning__route-title">路由诊断中心</strong>
            </div>
            <span className="lunac-tuning__route-badge" data-tone={activeAlerts.length > 0 ? "warn" : "ok"}>
              {activeAlerts.length > 0 ? `${activeAlerts.length} 条待处理` : "链路正常"}
            </span>
          </header>
          {activeAlerts.length > 0 ? (
            <div className="lunac-tuning__diag-list">
              {activeAlerts.map((alert) => (
                <article
                  key={alert.signature}
                  className="lunac-tuning__diag-item"
                  data-alert-id={alert.signature}
                >
                  <div className="lunac-tuning__diag-text">
                    <strong>{alert.title}</strong>
                    <p>{alert.detail}</p>
                  </div>
                  <button
                    type="button"
                    className="lunac-tuning__diag-dismiss"
                    aria-label={`不再提醒：${alert.title}`}
                    data-testid={`tuning-alert-dismiss-${alert.signature}`}
                    onClick={() => dismissAlert(alert.signature)}
                  >
                    不再提醒
                  </button>
                </article>
              ))}
            </div>
          ) : (
            <p className="lunac-tuning__diag-empty" data-testid="tuning-routing-diagnostics-empty">
              当前没有路由风险：麦克风通道、蓝牙编解码与 7.1 录制声道均正常。
            </p>
          )}
          {hasDismissed ? (
            <button
              type="button"
              className="lunac-tuning__diag-restore"
              data-testid="tuning-alert-restore"
              onClick={restoreDismissedAlerts}
            >
              恢复已忽略提醒
            </button>
          ) : null}
        </section>
      </div>

      {/* 右列：物理输出设备与性能 */}
      <div className="lunac-tuning__routing-col">
        <section className="lunac-tuning__route-card">
          <header className="lunac-tuning__route-head">
            <div>
              <span className="lunac-tuning__kicker">OUTPUT DEVICE</span>
              <strong className="lunac-tuning__route-title">物理输出设备</strong>
            </div>
            <span className="lunac-tuning__route-badge" data-active={audioMode === "global" ? "true" : "false"}>
              {audioMode === "global" ? "实时生效" : "全局模式生效"}
            </span>
          </header>
          {physicalOutputs.length > 0 ? (
            <div
              className="lunac-tuning__device-list"
              role="radiogroup"
              aria-label="物理输出设备"
              data-testid="tuning-output-picker"
            >
              {physicalOutputs.map((device: GlobalOutputDevice) => {
                const active = device.id === selectedDevice?.id;
                return (
                  <button
                    key={device.id}
                    type="button"
                    role="radio"
                    aria-checked={active}
                    aria-label={device.name}
                    className="lunac-tuning__device-card"
                    data-active={active ? "true" : "false"}
                    onClick={() => switchGlobalOutput(device.id, activeBufferProfile)}
                  >
                    <svg
                      viewBox="0 0 24 24"
                      aria-hidden="true"
                      className="lunac-tuning__device-icon"
                    >
                      <path d="M4 9.5h3l4.5-3.5v12L7 14.5H4z" />
                      <path d="M16.5 9a4 4 0 0 1 0 6" />
                    </svg>
                    <span className="lunac-tuning__device-card-name">
                      {friendlyDeviceName(device.name)}
                    </span>
                    {device.isDefault ? (
                      <em className="lunac-tuning__device-tag">默认</em>
                    ) : null}
                  </button>
                );
              })}
            </div>
          ) : (
            <p className="lunac-tuning__diag-empty">
              未探测到物理输出设备；切到全局模式后会自动重新枚举。
            </p>
          )}
        </section>

        <section className="lunac-tuning__route-card">
          <header className="lunac-tuning__route-head">
            <div>
              <span className="lunac-tuning__kicker">BUFFER</span>
              <strong className="lunac-tuning__route-title">缓冲档位</strong>
            </div>
          </header>
          <div
            className="lunac-tuning__buffer-switch"
            role="radiogroup"
            aria-label="音频缓冲模式"
            data-testid="tuning-buffer-switch"
          >
            {BUFFER_PROFILES.map((profile) => (
              <button
                key={profile.id}
                type="button"
                role="radio"
                aria-label={profile.label}
                aria-checked={activeBufferProfile === profile.id}
                className="lunac-tuning__buffer-option"
                data-active={activeBufferProfile === profile.id ? "true" : "false"}
                onClick={() =>
                  switchGlobalOutput(globalStatus?.selectedOutput ?? undefined, profile.id)
                }
              >
                {profile.label}
              </button>
            ))}
          </div>
          <p className="lunac-tuning__diag-empty">
            标准档更省 CPU；低延迟档缩短缓冲，适合对延迟敏感的竞技游戏。
          </p>
        </section>

        <section className="lunac-tuning__route-card">
          <header className="lunac-tuning__route-head">
            <div>
              <span className="lunac-tuning__kicker">USB DAC</span>
              <strong className="lunac-tuning__route-title">DAC 直通</strong>
            </div>
          </header>
          <div className="lunac-tuning__guard-row">
            <button
              type="button"
              role="switch"
              aria-label="DAC 直通"
              aria-checked={Boolean(globalStatus?.dacDirect)}
              className="lunac-tuning__guard-switch"
              data-active={globalStatus?.dacDirect ? "true" : "false"}
              data-testid="tuning-dac-direct-switch"
              onClick={toggleDacDirect}
            >
              <span className="lunac-tuning__guard-track" aria-hidden="true">
                <span className="lunac-tuning__guard-thumb" />
              </span>
              <span className="lunac-tuning__guard-label">
                {globalStatus?.dacDirect ? "已开启" : "已关闭"}
              </span>
            </button>
            <p className="lunac-tuning__guard-desc">
              USB DAC 低抖动定长小包原生直传，绕开系统重采样链路。
            </p>
          </div>
        </section>
      </div>
    </div>
  );
}
