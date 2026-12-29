/**
 * 桌宠控制台 · hotkey 页签。
 * 阶段 1 · 域 A · 切片 A1b：从 `PetConsole.tsx` 原样迁出。
 */

import { HOTKEY_ACTIONS } from "./types";
import { Card, Dropdown, PlusIcon, ToggleSwitch, TrashIcon } from "./ui";
import type { PetConsoleCtx } from "./usePetConsoleCtx";

export function PetHotkeyTab({ ctx }: { ctx: PetConsoleCtx }) {
  const {
    resume, hotkeyRows, recordingKey, setRecordingKey, openActionFor, setOpenActionFor,
    commitResume, persistHotkeys, patchHotkey, recordCombo,
  } = ctx;

  return (
          <Card title="热键（点快捷键录制，Esc 取消）">
            <div className="lunac-pet-toolbar">
              <button
                type="button"
                className="lunac-pet-btn lunac-pet-btn--primary"
                onClick={() =>
                  persistHotkeys([
                    ...hotkeyRows,
                    {
                      id: `hk-${hotkeyRows.length + 1}-${Date.now()}`,
                      label: `热键 ${hotkeyRows.length + 1}`,
                      combo: "",
                      action: "motion",
                      enabled: true,
                    },
                  ])
                }
              >
                <PlusIcon />
                新增热键
              </button>
              <button
                type="button"
                className="lunac-pet-btn"
                onClick={() =>
                  persistHotkeys(hotkeyRows.map((row) => ({ ...row, enabled: false })))
                }
              >
                全部关闭
              </button>
              <ToggleSwitch on={resume} label="开机自动恢复热键状态" onChange={commitResume} />
              <span className="lunac-pet-note lunac-pet-note--inline">
                改完即时保存（lunac.pet.json）。
              </span>
            </div>
            <div className="lunac-pet-rows">
              {hotkeyRows.length === 0 ? (
                <div className="lunac-pet-empty">还没有热键</div>
              ) : (
                hotkeyRows.map((row) => (
                  <div key={row.id} className="lunac-pet-row">
                    <input
                      className="lunac-pet-input lunac-pet-input--name"
                      aria-label={`热键名称 ${row.label}`}
                      value={row.label}
                      onChange={(event) => patchHotkey(row.id, { label: event.target.value })}
                    />
                    <Dropdown
                      label={
                        HOTKEY_ACTIONS.find((action) => action.id === (row.action ?? "motion"))
                          ?.label ?? "动作"
                      }
                      ariaLabel={`动作类型 ${row.label}`}
                      value={row.action ?? "motion"}
                      options={HOTKEY_ACTIONS}
                      open={openActionFor === row.id}
                      onToggle={() =>
                        setOpenActionFor((current) => (current === row.id ? null : row.id))
                      }
                      onPick={(id) => {
                        setOpenActionFor(null);
                        patchHotkey(row.id, { action: id });
                      }}
                    />
                    <button
                      type="button"
                      className="lunac-pet-key"
                      aria-label={`录制快捷键 ${row.label}`}
                      data-recording={recordingKey === row.id ? "true" : "false"}
                      onClick={() => setRecordingKey(row.id)}
                      onKeyDown={(event) => recordCombo(row.id, event)}
                    >
                      {recordingKey === row.id ? "按下按键…" : row.combo || "未选用"}
                    </button>
                    <ToggleSwitch
                      on={row.enabled !== false}
                      label={`启用 ${row.label}`}
                      onChange={(next) => patchHotkey(row.id, { enabled: next })}
                    />
                    <button
                      type="button"
                      className="lunac-pet-icon-btn lunac-pet-icon-btn--danger"
                      aria-label="删除热键"
                      title="删除热键"
                      onClick={() =>
                        persistHotkeys(hotkeyRows.filter((item) => item.id !== row.id))
                      }
                    >
                      <TrashIcon />
                    </button>
                  </div>
                ))
              )}
            </div>
            <div className="lunac-pet-note">
              动作类型共 8 种；文件夹里的 *.vtube.json 会在导入模型时自动带进来。
            </div>
          </Card>
  );
}
