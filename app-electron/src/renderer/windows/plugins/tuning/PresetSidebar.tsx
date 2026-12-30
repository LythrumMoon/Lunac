/** 调音台视图分区（结构拆分自 TuningWindow.tsx）。 */

import type { TuningPaneContext } from "./context";

export function PresetSidebar({ ctx }: { ctx: TuningPaneContext }) {
  const {
    activeCustomPreset,
    applyPreset,
    deletePreset,
    name,
    onChange,
    openEapo,
    overwritePreset,
    presetName,
    presetRows,
    row,
    savePreset,
    setPresetName,
    state,
  } = ctx;

  return (
    <>
        <aside className="lunac-tuning__presets" aria-label="预设">
          <header className="lunac-tuning__column-head">
            <span className="lunac-tuning__kicker">PRESETS</span>
            <strong>预设</strong>
          </header>
          <ul className="lunac-tuning__preset-list" role="listbox" aria-label="调音预设">
            {presetRows.map((row) => {
              const id = row.id ?? row.name;
              const active = state.preset === id;
              return (
                <li key={id} role="option" aria-selected={active}>
                  <div className="lunac-tuning__preset-row" data-active={active ? "true" : "false"}>
                    <button
                      type="button"
                      className="lunac-tuning__preset-apply"
                      onClick={() => applyPreset(id, Boolean(row.builtin))}
                    >
                      {row.name}
                    </button>
                    {!row.builtin ? (
                      <button
                        type="button"
                        className="lunac-tuning__preset-delete"
                        aria-label={`删除预设 ${row.name}`}
                        onClick={() => deletePreset(id)}
                      >
                        ×
                      </button>
                    ) : null}
                  </div>
                </li>
              );
            })}
          </ul>
          <div className="lunac-tuning__preset-save">
            <input
              className="lunac-tuning__text-input"
              aria-label="预设名称"
              placeholder="另存为预设名称"
              value={presetName}
              onChange={(event) => setPresetName(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  savePreset();
                }
              }}
            />
            <button
              type="button"
              className="lunac-tuning__mini-button"
              aria-label="保存"
              title="另存为新预设"
              onClick={savePreset}
            >
              另存为
            </button>
          </div>
          <div className="lunac-tuning__preset-overwrite-row">
            <button
              type="button"
              className="lunac-tuning__glass-button lunac-tuning__preset-overwrite"
              aria-label="覆盖保存"
              title={
                activeCustomPreset
                  ? `覆盖保存到 ${activeCustomPreset.name}`
                  : "内置预设不可覆盖"
              }
              disabled={!activeCustomPreset}
              onClick={() => {
                if (activeCustomPreset) {
                  overwritePreset(activeCustomPreset.id ?? activeCustomPreset.name);
                }
              }}
            >
              覆盖保存
            </button>
          </div>
          <div className="lunac-tuning__preset-eapo-row">
            <button
              type="button"
              className="lunac-tuning__mini-button"
              aria-label="导入 EAPO"
              title="导入 Equalizer APO 配置"
              onClick={() => openEapo("import")}
            >
              导入 EAPO
            </button>
            <button
              type="button"
              className="lunac-tuning__mini-button"
              aria-label="导出 EAPO"
              title="导出为 Equalizer APO 配置"
              onClick={() => openEapo("export")}
            >
              导出 EAPO
            </button>
          </div>
        </aside>
    </>
  );
}
