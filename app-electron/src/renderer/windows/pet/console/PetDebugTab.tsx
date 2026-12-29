/**
 * 桌宠控制台 · debug 页签。
 * 阶段 1 · 域 A · 切片 A1b：从 `PetConsole.tsx` 原样迁出。
 */

import { fillPercent } from "./types";
import { PencilIcon } from "./ui";
import type { PetConsoleCtx } from "./usePetConsoleCtx";

export function PetDebugTab({ ctx }: { ctx: PetConsoleCtx }) {
  const {
    setParamsReload, aliases, setAliases, aliasEditing, setAliasEditing, paramQuery,
    setParamQuery, onlyChanged, setOnlyChanged, hasModel, postParam, commitAlias, resetParam,
    resetAllParams, visibleParams,
  } = ctx;

  return (
          <div className="lunac-pet-card" data-testid="param-card">
            <div className="lunac-pet-card__head">
              <h3 className="lunac-pet-card__title">
                参数（双击参数名恢复默认；点铅笔写别名 / 说明）
              </h3>
            </div>
            {hasModel ? (
              <>
            <div className="lunac-pet-toolbar">
              <input
                className="lunac-pet-input lunac-pet-input--search"
                placeholder="筛选参数名 / 别名…"
                aria-label="筛选参数"
                value={paramQuery}
                onChange={(event) => setParamQuery(event.target.value)}
              />
              <button
                type="button"
                className="lunac-pet-icon-btn"
                aria-label="重新读取参数"
                title="重新读取参数"
                data-testid="params-refresh"
                onClick={() => setParamsReload((tick) => tick + 1)}
              >
                <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
                  <path
                    d="M13.2 8a5.2 5.2 0 1 1-1.7-3.8"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="1.3"
                    strokeLinecap="round"
                  />
                  <path
                    d="M13.2 2.6v2.9h-2.9"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="1.3"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                  />
                </svg>
              </button>
              <button
                type="button"
                className="lunac-pet-pill"
                role="switch"
                aria-checked={onlyChanged}
                aria-label="仅已修改"
                data-active={onlyChanged ? "true" : "false"}
                onClick={() => setOnlyChanged((on) => !on)}
              >
                <span className="lunac-pet-pill__dot" aria-hidden="true" />
                <span>仅已修改</span>
              </button>
              <button type="button" className="lunac-pet-btn" onClick={resetAllParams}>
                重置全部
              </button>
            </div>
            <div className="lunac-pet-rows">
              {visibleParams.length === 0 ? (
                <div className="lunac-pet-empty">没有匹配的参数</div>
              ) : (
                visibleParams.map((row) => {
                  const alias = aliases[row.id];
                  return (
                    <div key={row.id} className="lunac-pet-rows">
                      <div className="lunac-pet-row">
                        <button
                          type="button"
                          className="lunac-pet-icon-btn"
                          aria-label={`编辑别名 ${row.name}`}
                          title="写别名 / 说明"
                          onClick={() =>
                            setAliasEditing((current) => (current === row.id ? null : row.id))
                          }
                        >
                          <PencilIcon />
                        </button>
                        <span
                          className="lunac-pet-row__name"
                          title={`${row.name} · 双击恢复默认`}
                          onDoubleClick={() => resetParam(row)}
                        >
                          {alias?.alias ? `${alias.alias}（${row.name}）` : row.name}
                        </span>
                        <input
                          className="lunac-pet-range"
                          type="range"
                          aria-label={`${row.name}滑杆`}
                          min={-30}
                          max={30}
                          step={0.1}
                          value={row.value}
                          style={{
                            ["--lunac-pet-fill" as string]: fillPercent(row.value, -30, 30),
                          }}
                          onChange={(event) => postParam(row, Number(event.target.value))}
                        />
                        <input
                          className="lunac-pet-input lunac-pet-input--num"
                          type="number"
                          aria-label={`${row.name}值`}
                          step={0.1}
                          value={row.value.toFixed(2)}
                          onChange={(event) => {
                            const next = Number(event.target.value);
                            if (Number.isFinite(next)) {
                              postParam(row, next);
                            }
                          }}
                        />
                      </div>
                      {aliasEditing === row.id ? (
                        <div className="lunac-pet-alias-editor">
                          <input
                            className="lunac-pet-input"
                            aria-label={`别名 ${row.name}`}
                            placeholder="别名，例如 微笑"
                            defaultValue={alias?.alias ?? ""}
                            onChange={(event) =>
                              setAliases((current) => ({
                                ...current,
                                [row.id]: { ...current[row.id], alias: event.target.value },
                              }))
                            }
                          />
                          <input
                            className="lunac-pet-input"
                            aria-label={`说明 ${row.name}`}
                            placeholder="说明"
                            defaultValue={alias?.note ?? ""}
                            onChange={(event) =>
                              setAliases((current) => ({
                                ...current,
                                [row.id]: { ...current[row.id], note: event.target.value },
                              }))
                            }
                          />
                          <button
                            type="button"
                            className="lunac-pet-btn lunac-pet-btn--primary"
                            onClick={() => commitAlias(row, aliases[row.id] ?? {})}
                          >
                            保存
                          </button>
                        </div>
                      ) : null}
                    </div>
                  );
                })
              )}
            </div>
              </>
            ) : (
              <div className="lunac-pet-empty">未选择模型</div>
            )}
          </div>
  );
}
