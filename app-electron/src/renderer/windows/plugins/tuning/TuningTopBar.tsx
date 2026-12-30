/** 调音台视图分区（结构拆分自 TuningWindow.tsx）。 */

import { useEffect, useState } from "react";

import { TUNING_SUB_TABS } from "./adapter";
import { friendlyDeviceName, readGlobalChannels } from "./model";
import { BUFFER_PROFILES } from "./types";

import type { TuningPaneContext } from "./context";

/** 本次会话已点过「知道了」的提醒签名：只记会话内，不落盘，也不反复弹扰。 */
let acknowledgedAlertSignature: string | null = null;

export function TuningTopBar({ ctx }: { ctx: TuningPaneContext }) {
  const {
    activeBufferProfile,
    audioMode,
    deviceMenuOpen,
    deviceMenuRef,
    embedded,
    globalStatus,
    name,
    onClose,
    physicalOutputs,
    selectGlobal,
    selectInternal,
    selectedDevice,
    setDeviceMenuOpen,
    setSubTab,
    statusLabel,
    subTab,
    switchGlobalOutput,
    toggleAntiDucking,
    toggleDacDirect,
  } = ctx;
  const [alertPopoverOpen, setAlertPopoverOpen] = useState(false);

  // 16ch 虚拟声卡的录制端（CABLE Output）在 Windows 里默认可能还是 2 声道，
  // 这时 7.1 采集拿不到 8 声道，收进提醒卡片里引导用户去系统里改。
  const cableInputIs16ch = (globalStatus?.cableInputName ?? "")
    .toLowerCase()
    .includes("16ch");
  const cableChannelMismatch =
    audioMode === "global" &&
    cableInputIs16ch &&
    readGlobalChannels(globalStatus).inputChannels === 2;
  const micRiskDetail =
    globalStatus?.micRiskWarning ||
    (globalStatus?.bluetoothHfpRisk
      ? "蓝牙耳机当前落在免手持通话通道，音质会明显下降；改用独立麦克风可保持 A2DP 高音质"
      : null);

  // 顶栏只留紧凑角标：所有长文字诊断汇总成弹窗卡片里的逐条提醒。
  const alerts: Array<{ id: string; title: string; detail: string }> = [];
  if (micRiskDetail) {
    alerts.push({ id: "mic-risk", title: "麦克风路由提醒", detail: micRiskDetail });
  }
  if (cableChannelMismatch) {
    alerts.push({
      id: "cable-2ch",
      title: "7.1 录制声道提示",
      detail:
        "录制端 CABLE Output 当前为 2ch，如需原生 7.1 采集请在 Windows 声音 → 录制属性中改为 8 通道。",
    });
  }
  const alertSignature = alerts
    .map((alert) => `${alert.id}:${alert.detail}`)
    .join("|");

  // 出现新的提醒签名（本次会话没点过「知道了」）时自动弹出一次。
  useEffect(() => {
    if (!alertSignature) {
      setAlertPopoverOpen(false);
      return;
    }
    if (alertSignature !== acknowledgedAlertSignature) setAlertPopoverOpen(true);
  }, [alertSignature]);

  const acknowledgeAlerts = () => {
    acknowledgedAlertSignature = alertSignature;
    setAlertPopoverOpen(false);
  };

  return (
    <>
      {!embedded ? (
        <header className="lunac-tuning__head">
          <div>
            <span className="lunac-tuning__kicker">PRO PARAMETRIC EQ</span>
            <strong>调音</strong>
          </div>
          <span className="lunac-tuning__spacer" />
          <span className="lunac-tuning__status" data-testid="tuning-status-header">
            {statusLabel}
          </span>
          {onClose ? (
            <button
              type="button"
              className="lunac-tuning__icon-button"
              aria-label="关闭调音"
              onClick={onClose}
            >
              <svg viewBox="0 0 24 24" aria-hidden="true">
                <path d="M6 6l12 12M18 6L6 18" />
              </svg>
            </button>
          ) : null}
        </header>
      ) : null}

      <div className="lunac-tuning__topbar">
      <div
        className="lunac-tuning__subtabs"
        role="tablist"
        aria-label="调音功能区"
        data-testid="tuning-subtabs"
      >
        {TUNING_SUB_TABS.map((tab) => (
          <button
            key={tab.id}
            type="button"
            role="tab"
            id={`tuning-subtab-${tab.id}`}
            aria-selected={subTab === tab.id}
            aria-controls={`tuning-subpanel-${tab.id}`}
            className="lunac-tuning__subtab"
            data-active={subTab === tab.id ? "true" : "false"}
            data-testid={`tuning-subtab-${tab.id}`}
            onClick={() => setSubTab(tab.id)}
          >
            {tab.label}
          </button>
        ))}
      </div>

      <div className="lunac-tuning__mode-bar">
        <span className="lunac-tuning__mode-label">
          音频模式
          <em>Audio Routing</em>
        </span>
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
        <span className="lunac-tuning__mode-hint" data-testid="tuning-mode-hint">
          {audioMode === "global"
            ? `系统入口已托管至 ${
                friendlyDeviceName(globalStatus?.cableInputName) || "Lunac 虚拟声卡（16ch）"
              } · 回采 ${friendlyDeviceName(globalStatus?.cableOutputName) || "CABLE Output"}`
            : "Lunac 播放器 · 内部 DSP"}
        </span>
        <div
          className="lunac-tuning__buffer-switch"
          role="group"
          aria-label="音频路由防护"
          data-testid="tuning-routing-guards"
        >
          <button
            type="button"
            role="switch"
            aria-label="防开麦降音质"
            aria-checked={Boolean(globalStatus?.antiDucking)}
            className="lunac-tuning__buffer-option"
            data-active={globalStatus?.antiDucking ? "true" : "false"}
            title="关掉 Windows 通信自动压低 80%，开麦时音乐与游戏声不再被系统压下去"
            onClick={toggleAntiDucking}
          >
            防开麦降音质
          </button>
          <button
            type="button"
            role="switch"
            aria-label="DAC 直通"
            aria-checked={Boolean(globalStatus?.dacDirect)}
            className="lunac-tuning__buffer-option"
            data-active={globalStatus?.dacDirect ? "true" : "false"}
            title="低抖动原生采样率直传 USB DAC，绕开系统重采样"
            onClick={toggleDacDirect}
          >
            DAC 直通
          </button>
        </div>
        {audioMode === "global" && physicalOutputs.length > 0 ? (
          <>
            <div
              className="lunac-tuning__device-picker"
              ref={deviceMenuRef}
              data-testid="tuning-output-picker"
            >
              <button
                type="button"
                className="lunac-tuning__device-button"
                aria-label="目标输出设备"
                aria-haspopup="listbox"
                aria-expanded={deviceMenuOpen}
                onClick={() => setDeviceMenuOpen((open) => !open)}
              >
                <svg
                  viewBox="0 0 24 24"
                  aria-hidden="true"
                  className="lunac-tuning__device-icon"
                >
                  <path d="M4 9.5h3l4.5-3.5v12L7 14.5H4z" />
                  <path d="M16.5 9a4 4 0 0 1 0 6" />
                </svg>
                <span className="lunac-tuning__device-name">
                  {friendlyDeviceName(selectedDevice?.name) || "选择输出设备"}
                </span>
                <svg
                  viewBox="0 0 24 24"
                  aria-hidden="true"
                  className="lunac-tuning__chevron"
                >
                  <path d="M6 9l6 6 6-6" />
                </svg>
              </button>
              {deviceMenuOpen ? (
                <div
                  className="lunac-tuning__device-menu"
                  role="listbox"
                  aria-label="目标输出设备列表"
                >
                  {physicalOutputs.map((device) => (
                    <button
                      key={device.id}
                      type="button"
                      role="option"
                      aria-selected={device.id === globalStatus?.selectedOutput}
                      aria-label={device.name}
                      className="lunac-tuning__device-option"
                      data-active={
                        device.id === globalStatus?.selectedOutput ? "true" : "false"
                      }
                      onClick={() =>
                        switchGlobalOutput(
                          device.id,
                          globalStatus?.bufferProfile ?? "standard",
                        )
                      }
                    >
                      <svg
                        viewBox="0 0 24 24"
                        aria-hidden="true"
                        className="lunac-tuning__device-icon"
                      >
                        <path d="M4 9.5h3l4.5-3.5v12L7 14.5H4z" />
                        <path d="M16.5 9a4 4 0 0 1 0 6" />
                      </svg>
                      <span>{friendlyDeviceName(device.name)}</span>
                      {device.isDefault ? (
                        <em className="lunac-tuning__device-tag">默认</em>
                      ) : null}
                    </button>
                  ))}
                </div>
              ) : null}
            </div>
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
                    switchGlobalOutput(
                      globalStatus?.selectedOutput ?? undefined,
                      profile.id,
                    )
                  }
                >
                  {profile.label}
                </button>
              ))}
            </div>
            <span className="lunac-tuning__telemetry" data-testid="tuning-latency-badge">
              {`${Math.round(globalStatus?.latencyMs ?? 0)} ms`}
            </span>
            <span className="lunac-tuning__telemetry" data-testid="tuning-underrun-badge">
              {`断流 ${globalStatus?.underrunCount ?? 0}`}
            </span>
          </>
        ) : null}
        {alerts.length > 0 ? (
          <div className="lunac-tuning__alert-picker" data-testid="tuning-alert-picker">
            <button
              type="button"
              className="lunac-tuning__alert-button"
              aria-haspopup="dialog"
              aria-expanded={alertPopoverOpen}
              aria-label="路由提醒"
              data-testid="tuning-alert-toggle"
              onClick={() => setAlertPopoverOpen((open) => !open)}
            >
              <span>路由提醒</span>
              <span className="lunac-tuning__alert-count" aria-hidden="true">
                {alerts.length}
              </span>
            </button>
            {alertPopoverOpen ? (
              <div
                className="lunac-tuning__alert-popover"
                role="status"
                aria-label="路由提醒"
                data-testid="tuning-alert-popover"
              >
                <div className="lunac-tuning__alert-head">
                  <span>路由提醒</span>
                  <em>{`${alerts.length} 条`}</em>
                </div>
                <div className="lunac-tuning__alert-list">
                  {alerts.map((alert) => (
                    <div
                      key={alert.id}
                      className="lunac-tuning__alert-item"
                      data-alert-id={alert.id}
                    >
                      <strong>{alert.title}</strong>
                      <p>{alert.detail}</p>
                    </div>
                  ))}
                </div>
                <div className="lunac-tuning__alert-actions">
                  <button
                    type="button"
                    className="lunac-tuning__alert-ack"
                    data-testid="tuning-alert-ack"
                    onClick={acknowledgeAlerts}
                  >
                    知道了
                  </button>
                </div>
              </div>
            ) : null}
          </div>
        ) : null}
      </div>
      </div>
    </>
  );
}
