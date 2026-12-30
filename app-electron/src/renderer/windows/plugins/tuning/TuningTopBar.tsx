/** 调音台视图分区（结构拆分自 TuningWindow.tsx）。 */

import { buildRoutingAlerts, TUNING_SUB_TABS } from "./adapter";
import { friendlyDeviceName } from "./model";

import type { TuningPaneContext } from "./context";

/**
 * 极简顶栏：左侧三分页标签（路由与设备 / 输出调音 / 输入与语音），右侧只留一个
 * 状态胶囊，点击直达「路由与设备」页。所有长文案、模式切换、设备下拉、缓冲档位
 * 都已迁到该页，顶栏只负责「去哪儿」和「有没有风险」两件事。
 */
export function TuningTopBar({ ctx }: { ctx: TuningPaneContext }) {
  const {
    audioMode,
    dismissedAlerts,
    embedded,
    globalStatus,
    onClose,
    selectedDevice,
    setSubTab,
    statusLabel,
    subTab,
  } = ctx;

  // 顶栏只显示仍未被用户忽略的提醒：点过「不再提醒」就同步消失。
  const activeAlertCount = buildRoutingAlerts(audioMode, globalStatus).filter(
    (alert) => !dismissedAlerts.includes(alert.signature),
  ).length;
  const hasAlert = activeAlertCount > 0;

  const capsuleLabel =
    audioMode === "global"
      ? `全局 · ${friendlyDeviceName(selectedDevice?.name) || "未选择输出"} · ${Math.round(
          globalStatus?.latencyMs ?? 0,
        )} ms`
      : "内部 DSP";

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
              {tab.id === "routing" && hasAlert ? (
                <span
                  className="lunac-tuning__tab-dot"
                  data-testid="tuning-routing-tab-dot"
                  aria-hidden="true"
                />
              ) : null}
            </button>
          ))}
        </div>

        <button
          type="button"
          className="lunac-tuning__routing-capsule"
          data-testid="tuning-routing-capsule"
          data-mode={audioMode}
          aria-label={`音频路由状态：${capsuleLabel}，点击进入路由与设备`}
          onClick={() => setSubTab("routing")}
        >
          <span className="lunac-tuning__routing-capsule-text">{capsuleLabel}</span>
          {hasAlert ? (
            <span
              className="lunac-tuning__routing-dot"
              data-testid="tuning-routing-alert-dot"
              aria-hidden="true"
            />
          ) : null}
        </button>
      </div>
    </>
  );
}
