/** 调音台视图分区（结构拆分自 TuningWindow.tsx）。 */

import { useEffect, useState, useSyncExternalStore, type CSSProperties } from "react";

import {
  readSpatialStatus,
  refreshSpatialStatus,
  subscribeSpatialStatus,
} from "../SpatialAudioPane";
import { SPEAKER_TARGET_ROWS, type TuningChannelTarget } from "./model";

import type { TuningPaneContext } from "./context";

/**
 * 极简三键：全部 / 左 L / 右 R。
 *
 * 无障碍名沿用 `model.ts` 的完整声道名（「全部声道」「左声道 (L)」「右声道 (R)」），
 * 可见文案保持紧凑，避免右侧窄栏折行。
 */
const COMPACT_TARGETS: ReadonlyArray<{
  id: TuningChannelTarget;
  label: string;
  name: string;
  speakerId: string | null;
}> = [
  { id: "all", label: "全部", name: targetName("all", "全部声道"), speakerId: null },
  { id: "left", label: "左 L", name: targetName("fl", "左声道 (L)"), speakerId: "fl" },
  { id: "right", label: "右 R", name: targetName("fr", "右声道 (R)"), speakerId: "fr" },
];

function targetName(id: string, fallback: string): string {
  return SPEAKER_TARGET_ROWS.find((row) => row.id === id)?.label ?? fallback;
}

/**
 * 7.1 微矩阵：FL FR FC LFE SL SR BL BR。
 *
 * 声道目标的映射表复用 `model.ts` 的 `SPEAKER_TARGET_ROWS`（单一来源），
 * LFE 不带方位，目标固定落在「全部」。
 */
const MATRIX_CHANNELS: ReadonlyArray<{
  id: string;
  code: string;
  label: string;
  target: TuningChannelTarget;
}> = ["fl", "fr", "fc", "lfe", "sl", "sr", "bl", "br"].map((id) => {
  if (id === "lfe") {
    return { id, code: "LFE", label: "低频 LFE", target: "all" as TuningChannelTarget };
  }
  const row = SPEAKER_TARGET_ROWS.find((item) => item.id === id);
  return {
    id,
    code: id.toUpperCase(),
    label: row?.label ?? id.toUpperCase(),
    target: row?.target ?? ("all" as TuningChannelTarget),
  };
});

const SECTION_STYLE: CSSProperties = {
  display: "flex",
  minWidth: 0,
  flexDirection: "column",
  gap: 6,
  padding: "0 10px",
};

const HEAD_ROW_STYLE: CSSProperties = {
  display: "flex",
  alignItems: "center",
  justifyContent: "space-between",
  gap: 6,
  minWidth: 0,
};

const COMPACT_GRID_STYLE: CSSProperties = {
  display: "grid",
  gridTemplateColumns: "repeat(3, minmax(0, 1fr))",
  gap: 4,
  minWidth: 0,
};

const MATRIX_GRID_STYLE: CSSProperties = {
  display: "grid",
  gridTemplateColumns: "repeat(4, minmax(0, 1fr))",
  gap: 4,
  minWidth: 0,
};

const TARGET_KEY_STYLE: CSSProperties = {
  minWidth: 0,
  padding: "5px 2px",
  overflow: "hidden",
  textAlign: "center",
  textOverflow: "ellipsis",
  whiteSpace: "nowrap",
};

const MATRIX_KEY_STYLE: CSSProperties = {
  minWidth: 0,
  padding: "4px 2px",
  overflow: "hidden",
  textAlign: "center",
  textOverflow: "ellipsis",
  whiteSpace: "nowrap",
  fontSize: 9,
  letterSpacing: "0.04em",
};

const MATRIX_TOGGLE_STYLE: CSSProperties = {
  padding: "2px 6px",
  borderRadius: 999,
  fontSize: 8.5,
  letterSpacing: "0.08em",
  whiteSpace: "nowrap",
};

const SPATIAL_CARD_STYLE: CSSProperties = {
  display: "flex",
  minWidth: 0,
  flexDirection: "column",
  alignItems: "stretch",
  gap: 4,
  padding: "8px 9px",
  minHeight: 0,
  textAlign: "left",
  whiteSpace: "normal",
};

const SPATIAL_CARD_HEAD_STYLE: CSSProperties = {
  display: "flex",
  alignItems: "center",
  justifyContent: "space-between",
  gap: 6,
  minWidth: 0,
  fontSize: 11,
};

const SPATIAL_CARD_META_STYLE: CSSProperties = {
  overflow: "hidden",
  color: "var(--lunac-text-muted)",
  fontSize: 9.5,
  letterSpacing: "0.02em",
  textOverflow: "ellipsis",
  whiteSpace: "nowrap",
};

const SPATIAL_CARD_HINT_STYLE: CSSProperties = {
  color: "var(--lunac-text-muted)",
  fontSize: 9,
  letterSpacing: "0.04em",
};

function spatialStateStyle(known: boolean, enabled: boolean): CSSProperties {
  // 已启用走成功色，关闭 / 未同步走中性描边 —— 只用 tokens.css 的既有变量。
  const tint = known && enabled ? "--lunac-success-rgb" : "--lunac-accent-rgb";
  return {
    flex: "0 0 auto",
    padding: "1px 6px",
    borderRadius: 999,
    border: `var(--lunac-border-width) solid rgba(var(${tint}), 0.45)`,
    background: `rgba(var(${tint}), 0.14)`,
    color: known && enabled ? "var(--lunac-text)" : "var(--lunac-text-muted)",
    fontSize: 8.5,
    letterSpacing: "0.06em",
    whiteSpace: "nowrap",
  };
}

export function UtilityColumn({ ctx }: { ctx: TuningPaneContext }) {
  const {
    activeStudioApi,
    channelTarget,
    nudgeAll,
    radarSpeakerId,
    setChannelTarget,
    setEffectsOpen,
    setRadarSpeakerId,
    setSpatialOpen,
    spatialOpen,
  } = ctx;
  const [matrixOpen, setMatrixOpen] = useState(false);
  const status = useSyncExternalStore(subscribeSpatialStatus, readSpatialStatus);

  // 只读同步：右侧栏要在不开弹窗时也知道空间音效的启停状态。
  useEffect(() => {
    void refreshSpatialStatus(activeStudioApi);
  }, [activeStudioApi]);

  const spatialStateLabel = !status.known ? "未同步" : status.enabled ? "已启用" : "已关闭";
  const topologyLabel = status.mode === "native_71" ? "7.1 → 双耳 2.0" : "立体声 2.0 → 虚拟环绕";
  const spatialActive = spatialOpen || (status.known && status.enabled);

  return (
    <aside className="lunac-tuning__utility" aria-label="调音工具">
      <header className="lunac-tuning__column-head">
        <span className="lunac-tuning__kicker">UTILITY</span>
        <strong>工具</strong>
      </header>

      <div className="lunac-tuning__utility-scroll">
        <section className="lunac-tuning__channel-target" style={SECTION_STYLE} aria-label="声道目标">
          <span className="lunac-tuning__effect-label">声道目标</span>

          <div style={COMPACT_GRID_STYLE} role="radiogroup" aria-label="声道目标">
            {COMPACT_TARGETS.map((target) => {
              const active =
                target.id === "all"
                  ? channelTarget === "all" && radarSpeakerId === null
                  : channelTarget === target.id;
              return (
                <button
                  key={target.id}
                  type="button"
                  role="radio"
                  aria-checked={active}
                  aria-label={target.name}
                  className="lunac-tuning__segment"
                  data-active={active ? "true" : "false"}
                  data-testid={`tuning-channel-target-${target.id}`}
                  style={TARGET_KEY_STYLE}
                  onClick={() => {
                    setRadarSpeakerId(target.speakerId);
                    setChannelTarget(target.id);
                  }}
                >
                  {target.label}
                </button>
              );
            })}
          </div>

          <div style={HEAD_ROW_STYLE}>
            <span className="lunac-tuning__effect-label">7.1 声道</span>
            <button
              type="button"
              className="lunac-tuning__segment"
              aria-expanded={matrixOpen}
              aria-controls="lunac-tuning-channel-matrix"
              aria-label="展开 7.1 声道微矩阵"
              data-active={matrixOpen ? "true" : "false"}
              style={MATRIX_TOGGLE_STYLE}
              onClick={() => setMatrixOpen((open) => !open)}
            >
              {matrixOpen ? "收起" : "展开"}
            </button>
          </div>

          {matrixOpen ? (
            <div
              id="lunac-tuning-channel-matrix"
              style={MATRIX_GRID_STYLE}
              role="group"
              aria-label="7.1 声道微矩阵"
            >
              {MATRIX_CHANNELS.map((channel) => {
                const active = radarSpeakerId === channel.id;
                return (
                  <button
                    key={channel.id}
                    type="button"
                    className="lunac-tuning__segment"
                    aria-pressed={active}
                    aria-label={channel.label}
                    title={channel.label}
                    data-active={active ? "true" : "false"}
                    data-testid={`tuning-speaker-${channel.id}`}
                    style={MATRIX_KEY_STYLE}
                    onClick={() => {
                      setRadarSpeakerId(channel.id);
                      setChannelTarget(channel.target);
                    }}
                  >
                    {channel.code}
                  </button>
                );
              })}
            </div>
          ) : null}
        </section>

        <section className="lunac-tuning__utility-spatial" aria-label="空间音效与扬声器配置">
          <span className="lunac-tuning__effect-label">空间音效</span>
          <button
            type="button"
            className="lunac-tuning__glass-button lunac-tuning__spatial-toggle"
            aria-label="空间音效与扬声器配置"
            data-active={spatialActive ? "true" : "false"}
            data-testid="tuning-open-spatial"
            style={SPATIAL_CARD_STYLE}
            onClick={() => setSpatialOpen(true)}
          >
            <span style={SPATIAL_CARD_HEAD_STYLE}>
              <span>7.1 &amp; 扬声器</span>
              <span style={spatialStateStyle(status.known, status.enabled)}>
                {spatialStateLabel}
              </span>
            </span>
            <span style={SPATIAL_CARD_META_STYLE}>{topologyLabel}</span>
            <span style={SPATIAL_CARD_HINT_STYLE}>打开配置 →</span>
          </button>
        </section>
      </div>

      <div className="lunac-tuning__utility-foot">
        <div className="lunac-tuning__utility-stepper">
          <span className="lunac-tuning__effect-label">整体偏移</span>
          <div className="lunac-tuning__stepper-controls" role="group" aria-label="整体偏移">
            <button
              type="button"
              className="lunac-tuning__mini-button"
              aria-label="整体 -1 dB"
              title="整体 -1 dB"
              onClick={() => nudgeAll(-1)}
            >
              -1
            </button>
            <button
              type="button"
              className="lunac-tuning__mini-button"
              aria-label="整体 +1 dB"
              title="整体 +1 dB"
              onClick={() => nudgeAll(1)}
            >
              +1
            </button>
          </div>
        </div>

        <div className="lunac-tuning__utility-buttons">
          <button
            type="button"
            className="lunac-tuning__glass-button lunac-tuning__glass-button--accent"
            aria-label="效果器面板"
            data-testid="tuning-open-effects"
            onClick={() => setEffectsOpen(true)}
          >
            效果器面板
          </button>
        </div>
      </div>
    </aside>
  );
}
