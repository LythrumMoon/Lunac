/**
 * Hot-Update V2 切片 2：专属热更新进度界面（`lunac-updating-overlay`）。
 *
 * 全窗毛玻璃覆盖层，视觉沿用 Lunac 深曜石毛玻璃 + 线性 SVG：
 *   · 顶部线性旋转加载环 + 标题；
 *   · 五阶段步骤条（检查产物 → 校验前端热包 → 切换后端服务 → 原子替换主壳 →
 *     重新拉起应用），明确标示 done / active / pending；
 *   · 平滑进度条（0% – 100%）+ 当前阶段说明；
 *   · 最近 5 行日志尾行；
 *   · 仅 `stage === "error"` 时才出现错误详情与「关闭」按钮。
 *
 * 状态放在模块级小 store：`SelfUpdateRow` 写、`UpdatingOverlayHost` 读，
 * 设置窗与更新行各自渲染的宿主通过「主宿主」认领去重，保证整窗只有一层覆盖。
 */

import { useEffect, useState, useSyncExternalStore } from "react";

/** Hot-Update V2 统一进度阶段（与主进程 `lunac:updating-progress` 对齐）。 */
export type UpdatingOverlayStage =
  | "checking"
  | "renderer"
  | "daemon"
  | "asar"
  | "relaunch"
  | "error";

export interface UpdatingOverlayState {
  active: boolean;
  stage: UpdatingOverlayStage;
  percent: number;
  title: string;
  detail: string;
  error?: string;
  /** 实时日志尾行（最多保留最近 5 行）。 */
  logTail?: string[];
}

export interface UpdatingOverlayStep {
  id: Exclude<UpdatingOverlayStage, "error">;
  label: string;
}

/** 五阶段步骤条：顺序与主进程 applyHotUpdateAndRestart 的广播一致。 */
export const UPDATING_STEPS: ReadonlyArray<UpdatingOverlayStep> = [
  { id: "checking", label: "检查产物" },
  { id: "renderer", label: "校验前端热包" },
  { id: "daemon", label: "切换后端服务" },
  { id: "asar", label: "原子替换主壳" },
  { id: "relaunch", label: "重新拉起应用" },
];

const UPDATING_STEP_INDEX: Record<Exclude<UpdatingOverlayStage, "error">, number> = {
  checking: 0,
  renderer: 1,
  daemon: 2,
  asar: 3,
  relaunch: 4,
};

export type UpdatingStepStatus = "done" | "active" | "pending";

export function updatingStepStatus(
  stage: UpdatingOverlayStage,
  index: number,
): UpdatingStepStatus {
  if (stage === "error") {
    return "pending";
  }
  const activeIndex = UPDATING_STEP_INDEX[stage];
  if (index < activeIndex) {
    return "done";
  }
  if (index === activeIndex) {
    return "active";
  }
  return "pending";
}

/** 主进程进度广播 → 覆盖层状态（无活动且非错误时返回 `null` 收起覆盖层）。 */
export function updatingStateFromProgress(
  payload: LunacUpdatingProgressPayload,
): UpdatingOverlayState | null {
  if (payload.stage === "error") {
    return {
      active: false,
      stage: "error",
      percent: 0,
      title: payload.title || "热更新重启失败",
      detail: payload.detail || "",
      error: payload.error || payload.detail || "未知错误",
    };
  }
  if (!payload.active) {
    return null;
  }
  return {
    active: true,
    stage: payload.stage,
    percent: payload.percent,
    title: payload.title,
    detail: payload.detail,
  };
}

/* ------------------------------------------------------------------ */
/* 模块级进度 store                                                     */
/* ------------------------------------------------------------------ */

const MAX_LOG_TAIL_LINES = 5;

let overlayState: UpdatingOverlayState | null = null;
const overlayListeners = new Set<() => void>();

function emitUpdatingOverlay(): void {
  for (const listener of [...overlayListeners]) {
    listener();
  }
}

export function getUpdatingOverlay(): UpdatingOverlayState | null {
  return overlayState;
}

export function subscribeUpdatingOverlay(listener: () => void): () => void {
  overlayListeners.add(listener);
  return () => {
    overlayListeners.delete(listener);
  };
}

export function setUpdatingOverlay(next: UpdatingOverlayState | null): void {
  overlayState = next;
  emitUpdatingOverlay();
}

/** 追加一行日志到尾行（连续重复合并，只留最近 5 行）。 */
export function appendUpdatingOverlayLog(line: string): void {
  const text = line.trim();
  if (!text || !overlayState) {
    return;
  }
  const previous = overlayState.logTail ?? [];
  if (previous[previous.length - 1] === text) {
    return;
  }
  const logTail = [...previous, text].slice(-MAX_LOG_TAIL_LINES);
  setUpdatingOverlay({ ...overlayState, logTail });
}

/** 保留已有日志尾行，替换其余进度字段。 */
export function patchUpdatingOverlay(
  next: UpdatingOverlayState,
  options?: { keepLogTail?: boolean },
): void {
  const logTail = options?.keepLogTail ? overlayState?.logTail : next.logTail;
  setUpdatingOverlay({ ...next, logTail });
}

/* ------------------------------------------------------------------ */
/* 覆盖层组件                                                           */
/* ------------------------------------------------------------------ */

export interface UpdatingOverlayProps {
  state: UpdatingOverlayState;
  /** 额外日志尾行（例如 `selfUpdate.snapshot.logTail`）。 */
  logTail?: string[];
  /** 仅错误态展示的「关闭」按钮回调。 */
  onClose?: () => void;
}

function mergeLogLines(extra: string[] | undefined, own: string[] | undefined): string[] {
  const merged: string[] = [];
  for (const raw of [...(extra ?? []), ...(own ?? [])]) {
    const line = raw.trim();
    if (!line || merged[merged.length - 1] === line) {
      continue;
    }
    merged.push(line);
  }
  return merged.slice(-MAX_LOG_TAIL_LINES);
}

export function UpdatingOverlay({ state, logTail, onClose }: UpdatingOverlayProps) {
  const failed = state.stage === "error";
  const percent = Math.max(0, Math.min(100, Math.round(Number.isFinite(state.percent) ? state.percent : 0)));
  const lines = mergeLogLines(logTail, state.logTail);
  const title = state.title || "正在应用热更新并重启";
  const detail = state.detail || "请保持应用开启，更新完成后将自动重新拉起";

  return (
    <div
      className="lunac-updating-overlay"
      role="alertdialog"
      aria-modal="true"
      aria-label="热更新进度"
      aria-busy={failed ? "false" : "true"}
      data-stage={state.stage}
      data-testid="updating-overlay"
    >
      <div className="lunac-updating-overlay__card">
        <header className="lunac-updating-overlay__head">
          {failed ? (
            <svg
              className="lunac-updating-overlay__glyph"
              viewBox="0 0 48 48"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <circle cx="24" cy="24" r="19" />
              <path d="M24 15v10" />
              <path d="M24 31h.01" />
            </svg>
          ) : (
            <svg
              className="lunac-updating-overlay__spinner"
              viewBox="0 0 48 48"
              fill="none"
              strokeLinecap="round"
              aria-hidden="true"
            >
              <circle className="lunac-updating-overlay__spinner-track" cx="24" cy="24" r="19" />
              <circle className="lunac-updating-overlay__spinner-arc" cx="24" cy="24" r="19" />
            </svg>
          )}
          <div className="lunac-updating-overlay__heading">
            <h2 className="lunac-updating-overlay__title">{title}</h2>
            <p className="lunac-updating-overlay__detail">{detail}</p>
          </div>
        </header>

        <ol className="lunac-updating-overlay__steps" aria-label="热更新阶段">
          {UPDATING_STEPS.map((step, index) => {
            const status = updatingStepStatus(state.stage, index);
            return (
              <li
                key={step.id}
                className="lunac-updating-overlay__step"
                data-status={status}
                data-testid={`updating-step-${step.id}`}
              >
                <span className="lunac-updating-overlay__step-dot" aria-hidden="true">
                  {status === "done" ? (
                    <svg
                      viewBox="0 0 16 16"
                      fill="none"
                      stroke="currentColor"
                      strokeWidth="1.6"
                      strokeLinecap="round"
                      strokeLinejoin="round"
                    >
                      <path d="M3.5 8.5l3 3 6-7" />
                    </svg>
                  ) : null}
                </span>
                <span className="lunac-updating-overlay__step-label">{step.label}</span>
              </li>
            );
          })}
        </ol>

        <div className="lunac-updating-overlay__progress">
          <div
            className="lunac-updating-overlay__track"
            role="progressbar"
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={percent}
          >
            <span className="lunac-updating-overlay__fill" style={{ width: `${percent}%` }} />
          </div>
          <span className="lunac-updating-overlay__percent">{`${percent}%`}</span>
        </div>

        {lines.length > 0 ? (
          <div className="lunac-updating-overlay__log" aria-live="polite" data-testid="updating-log-tail">
            {lines.map((line, index) => (
              <div key={`${index}-${line}`} className="lunac-updating-overlay__log-line">
                {line}
              </div>
            ))}
          </div>
        ) : null}

        {failed ? (
          <footer className="lunac-updating-overlay__footer">
            <div className="lunac-updating-overlay__error" role="alert">
              <span className="lunac-updating-overlay__error-title">错误详情</span>
              <span className="lunac-updating-overlay__error-text">
                {state.error || state.detail || "未知错误"}
              </span>
            </div>
            {onClose ? (
              <button
                type="button"
                className="lunac-updating-overlay__close"
                data-testid="updating-error-close-btn"
                onClick={onClose}
              >
                关闭
              </button>
            ) : null}
          </footer>
        ) : null}
      </div>
    </div>
  );
}

/* ------------------------------------------------------------------ */
/* 单宿主渲染：整窗只保留一层覆盖层                                      */
/* ------------------------------------------------------------------ */

interface HostEntry {
  id: number;
  promote: () => void;
}

const hostRegistry: HostEntry[] = [];
let hostSequence = 0;

function claimHost(entry: HostEntry): void {
  hostRegistry.push(entry);
  if (hostRegistry[0] === entry) {
    entry.promote();
  }
}

function releaseHost(entry: HostEntry): void {
  const index = hostRegistry.indexOf(entry);
  if (index < 0) {
    return;
  }
  hostRegistry.splice(index, 1);
  if (index === 0) {
    hostRegistry[0]?.promote();
  }
}

/**
 * 订阅模块级进度 store 并渲染覆盖层；多个宿主同时挂载时只有主宿主渲染，
 * 避免设置窗与更新行各自铺一层导致毛玻璃叠加变黑。
 */
export function UpdatingOverlayHost({ logTail }: { logTail?: string[] }) {
  const state = useSyncExternalStore(
    subscribeUpdatingOverlay,
    getUpdatingOverlay,
    getUpdatingOverlay,
  );
  const [hostId] = useState<number>(() => ++hostSequence);
  const [isPrimary, setIsPrimary] = useState<boolean>(false);

  useEffect(() => {
    const entry: HostEntry = {
      id: hostId,
      promote: () => setIsPrimary(true),
    };
    claimHost(entry);
    return () => {
      setIsPrimary(false);
      releaseHost(entry);
    };
  }, [hostId]);

  if (!isPrimary || !state) {
    return null;
  }
  return (
    <UpdatingOverlay
      state={state}
      logTail={logTail}
      onClose={() => setUpdatingOverlay(null)}
    />
  );
}
