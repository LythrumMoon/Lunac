/**
 * Slice F1 / 单调度源：Launcher 窗口尺寸的唯一出口。
 *
 * 以前 LauncherWindow 里有六个互不相识的 `useEffect` 各自直接调
 * `window.lunac.resizeLauncher(...)`：设置进出、附件抽屉开合、控制中心抽屉
 * 展开/收起、内容高度测量……它们在同一个提交里按声明顺序连推好几次，
 * 主进程只能按到达顺序逐个执行，中间那个尺寸就是用户看到的抖动。
 *
 * 现在所有尺寸请求先进这个队列（同一次提交里只保留**最后一笔**），再由
 * `flushLauncherResizeNow` 这一个出口同步推给主进程一次。
 * `lastPushedLauncherSize` 也收口在这里登记，
 * 「用户手动拖过边框」的判定继续读同一份记忆。
 */

/** Batch 27：记住最后一次推给主进程的视口尺寸（手动缩放判定的唯一记忆）。 */
let lastPushedLauncherSize: { width: number; height: number } | null = null;
/** 尚未推出去的请求；同一次提交里新的请求会直接覆盖它（最后一笔生效）。 */
let pendingSize: { width: number; height: number } | null = null;

export type LauncherResizeFn = (height: number, width?: number) => Promise<boolean>;

/** 从预加载桥取 `resizeLauncher`；测试环境没有桥时返回 undefined。 */
export function launcherResizeFn(): LauncherResizeFn | undefined {
  if (typeof window === "undefined") {
    return undefined;
  }
  return (
    window.lunac as { resizeLauncher?: LauncherResizeFn } | undefined
  )?.resizeLauncher;
}

/** 测试用：清掉手动尺寸的记忆与待推送队列，回到初始状态。 */
export function resetLauncherWindowSizeMemory(): void {
  lastPushedLauncherSize = null;
  pendingSize = null;
}

/** 视口比「我们推过去的尺寸」高（或宽度变过）＝ 用户手动动过窗口边框。 */
export function launcherWindowWasManuallyResized(viewport: {
  width: number;
  height: number;
}): boolean {
  if (!lastPushedLauncherSize) {
    return false;
  }
  const heightDiff = Math.abs(viewport.height - lastPushedLauncherSize.height);
  const widthDiff = Math.abs(viewport.width - lastPushedLauncherSize.width);
  // 1px 容差吸收 DPI 取整，避免把正常 push 误判成手动 resize。
  return heightDiff > 1 || widthDiff > 1;
}

/** 当前登记的尺寸（调度器内部 / 测试读取）。 */
export function lastPushedLauncherViewport(): { width: number; height: number } | null {
  return lastPushedLauncherSize;
}

/**
 * 只登记尺寸、不推窗口。
 *
 * 用户手动拖出尺寸时用：这次尺寸是用户拖出来的，调度器不能把它当成
 * 「我们推过去的」，也不能反过来再推一次把窗口弹回去。
 */
export function recordLauncherSize(width: number, height: number): void {
  if (!Number.isFinite(width) || !Number.isFinite(height)) {
    return;
  }
  lastPushedLauncherSize = { width, height };
}

/**
 * 唯一出口：把队列里最后那一笔尺寸同步推给主进程。
 *
 * 组件里只有一个 effect 调它（外加 ResizeObserver 回调复用同一个出口），
 * 所以一次提交最多只产生一次窗口副作用。
 */
export function flushLauncherResizeNow(): void {
  const next = pendingSize;
  pendingSize = null;
  if (!next) {
    return;
  }
  const resize = launcherResizeFn();
  if (typeof resize !== "function") {
    return;
  }
  // 先登记再推：这次推尺寸是我们自己发起的，不能被当成用户手动拖动。
  lastPushedLauncherSize = next;
  void resize(next.height, next.width);
}

/**
 * 唯一入口：请求把 Launcher 窗口设成 `height × width`。
 *
 * 只入队、不推窗口：同一次提交里多个 effect 都提出请求时，队列只留最后一笔，
 * 由唯一的出口同步推一次，窗口落在最终尺寸上。
 */
export function requestLauncherResize(height: number, width?: number): Promise<void> {
  const nextWidth = width ?? (typeof window === "undefined" ? 0 : window.innerWidth);
  if (!Number.isFinite(height) || !Number.isFinite(nextWidth)) {
    return Promise.resolve();
  }
  pendingSize = { width: nextWidth, height };
  return Promise.resolve();
}
