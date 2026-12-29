/** 调音台视图分区（结构拆分自 TuningWindow.tsx）。 */

import { VirtualSpeakerMiniRadar } from "../SpatialAudioPane";
import { SPEAKER_TARGET_ROWS } from "./model";

import type { TuningPaneContext } from "./context";

export function UtilityColumn({ ctx }: { ctx: TuningPaneContext }) {
  const {
    channelTarget,
    nudgeAll,
    openEapo,
    radarSpeakerId,
    row,
    setChannelTarget,
    setEffectsOpen,
    setGraphOpen,
    setRadarSpeakerId,
    setSpatialOpen,
    spatialOpen,
  } = ctx;

  return (
    <>
        <aside className="lunac-tuning__utility" aria-label="调音工具">
          <header className="lunac-tuning__column-head">
            <span className="lunac-tuning__kicker">UTILITY</span>
            <strong>工具</strong>
          </header>

          <div className="lunac-tuning__utility-scroll">
            <div className="lunac-tuning__channel-target">
              <span className="lunac-tuning__effect-label">声道目标</span>
              <VirtualSpeakerMiniRadar
                activeNodeId={radarSpeakerId}
                onSelectNode={(node) => {
                  setRadarSpeakerId(node ? node.id : null);
                  if (!node) {
                    setChannelTarget("all");
                    return;
                  }
                  setChannelTarget(
                    node.azimuthDeg < 0 ? "left" : node.azimuthDeg > 0 ? "right" : "all",
                  );
                }}
              />
              <div
                className="lunac-tuning__speaker-list"
                role="radiogroup"
                aria-label="声道目标"
              >
                {SPEAKER_TARGET_ROWS.map((row) => {
                  const active =
                    row.id === "all"
                      ? channelTarget === "all" && radarSpeakerId === null
                      : radarSpeakerId === row.id;
                  return (
                    <button
                      key={row.id}
                      type="button"
                      role="radio"
                      aria-checked={active}
                      aria-label={row.label}
                      className="lunac-tuning__speaker-option"
                      data-active={active ? "true" : "false"}
                      onClick={() => {
                        setRadarSpeakerId(row.id === "all" ? null : row.id);
                        setChannelTarget(row.target);
                      }}
                    >
                      {row.label}
                    </button>
                  );
                })}
              </div>
            </div>

            <div className="lunac-tuning__utility-spatial">
              <span className="lunac-tuning__effect-label">空间音效</span>
              <button
                type="button"
                className="lunac-tuning__glass-button lunac-tuning__spatial-toggle"
                aria-label="空间音效开关"
                data-active={spatialOpen ? "true" : "false"}
                data-testid="tuning-open-spatial"
                onClick={() => setSpatialOpen(true)}
              >
                空间音效 7.1
              </button>
            </div>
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

            <div className="lunac-tuning__utility-pair">
              <button
                type="button"
                className="lunac-tuning__glass-button"
                aria-label="导入 EAPO"
                title="导入 EAPO"
                data-testid="tuning-eapo-import"
                onClick={() => openEapo("import")}
              >
                导入
              </button>
              <button
                type="button"
                className="lunac-tuning__glass-button"
                aria-label="导出 EAPO"
                title="导出 EAPO"
                data-testid="tuning-eapo-export"
                onClick={() => openEapo("export")}
              >
                导出
              </button>
            </div>

            <div className="lunac-tuning__utility-buttons lunac-tuning__utility-buttons--prominent">
              <button
                type="button"
                className="lunac-tuning__glass-button lunac-tuning__glass-button--accent"
                data-testid="tuning-open-graph"
                onClick={() => setGraphOpen(true)}
              >
                频响曲线
              </button>
              <button
                type="button"
                className="lunac-tuning__glass-button lunac-tuning__glass-button--accent"
                data-testid="tuning-open-effects"
                onClick={() => setEffectsOpen(true)}
              >
                效果器面板
              </button>
            </div>
          </div>
        </aside>
    </>
  );
}
