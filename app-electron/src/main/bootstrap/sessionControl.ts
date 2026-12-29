/**
 * Cross-window interrupts: stop agent sessions, pause music, restore audio / proxy.
 */
import { bootState } from "./state";


/**
 * 修复 2.7-A：断点恢复的清晰边界。
 *
 * 关软件 / 关 AI 插件都必须先把进行中的会话落盘成 `interrupted`，否则一重进
 * AI 插件就看不到「待继续」，或者相反地认为对方还在跑。这里调的是 daemon 的
 * `POST /api/agent/interrupt-active`——它会把 running / waiting_approval 的
 * 会话落盘成 `interrupted` 并保留 `resumableRun`，正是「仅重进 AI 插件自动
 * 恢复」的依据。
 *
 * 短超时（默认 800ms）且永不抛错：退出流程绝不能被一个连不上的 daemon 卡住。
 */
export async function interruptActiveSessions(timeoutMs = 800): Promise<boolean> {
  const handshake = bootState.daemon?.handshake;
  if (!handshake) {
    return false;
  }
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  timer.unref?.();
  try {
    const response = await fetch(
      `http://127.0.0.1:${handshake.port}/api/agent/interrupt-active`,
      {
        method: "POST",
        headers: {
          Authorization: `Bearer ${handshake.token}`,
          "Content-Type": "application/json",
        },
        body: "{}",
        signal: controller.signal,
      },
    );
    return response.ok;
  } catch {
    // Daemon already gone / slow: the quit path must never block on this.
    return false;
  } finally {
    clearTimeout(timer);
  }
}

/**
 * 同步版本（供 `before-quit`）：发起请求但不等待结果。`before-quit` 是同步事件，
 * 这里把请求打出去即可，daemon 在 `will-quit` 的 `stop()` 之前会收到它。
 */
export function interruptActiveSessionsNow(): void {
  void interruptActiveSessions();
}

/**
 * 退出音乐插件（关闭 / 隐藏 / Alt+F4）时让 daemon 停播。
 *
 * 音乐窗口是「隐藏即关窗」，rodio 播放线程活在 daemon 里，窗口藏了歌还在唱。
 * 这里跟 `interruptActiveSessions` 同一套纪律：短超时 + 绝不抛错 + 不等待结果，
 * 关窗流程不会被一个连不上的 daemon 卡住。
 */
export async function pauseMusicPlayback(timeoutMs = 600): Promise<boolean> {
  const handshake = bootState.daemon?.handshake;
  if (!handshake) {
    return false;
  }
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  timer.unref?.();
  try {
    const response = await fetch(`http://127.0.0.1:${handshake.port}/api/music/pause`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${handshake.token}`,
        "Content-Type": "application/json",
      },
      body: "{}",
      signal: controller.signal,
    });
    return response.ok;
  } catch {
    // Daemon already gone / slow: hiding the music window must never block.
    return false;
  } finally {
    clearTimeout(timer);
  }
}

/** 同步版本（供 `onHidden`）：发起请求但不等待结果。 */
export function pauseMusicPlaybackNow(): void {
  void pauseMusicPlayback();
}

/**
 * Batch 14: hand the global audio route back before the app quits.
 *
 * Global mode moves the Windows default playback device onto VB-Cable. Once the
 * app exits the DSP bridge is gone, so leaving the default device there means
 * the machine has no sound at all. Short timeout, fire-and-forget, never throws:
 * the quit path must not block on an unreachable daemon.
 */
export async function restoreGlobalAudio(timeoutMs = 900): Promise<boolean> {
  const handshake = bootState.daemon?.handshake;
  if (!handshake) {
    return false;
  }
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  timer.unref?.();
  try {
    const response = await fetch(
      `http://127.0.0.1:${handshake.port}/api/tuning/global/restore`,
      {
        method: "POST",
        headers: {
          Authorization: `Bearer ${handshake.token}`,
          "Content-Type": "application/json",
        },
        body: "{}",
        signal: controller.signal,
      },
    );
    return response.ok;
  } catch {
    return false;
  } finally {
    clearTimeout(timer);
  }
}

/** Sync wrapper for `before-quit`. */
export function restoreGlobalAudioNow(): void {
  void restoreGlobalAudio();
}

/**
 * Batch C（BE-1）：hand the OS proxy settings back before the app quits.
 *
 * Same discipline as `restoreGlobalAudio`: short timeout, never throws,
 * fire-and-forget. Two daemon calls on the quit path — `POST /api/proxy/stop`
 * stops the engine state and `POST /api/proxy/system-proxy {enabled:false}`
 * restores the backed-up system proxy snapshot (`routes/proxy.rs`). Without
 * this the user's machine could be left pointing at a proxy that no longer
 * exists once the daemon is gone.
 */
export async function restoreSystemProxy(timeoutMs = 900): Promise<boolean> {
  const handshake = bootState.daemon?.handshake;
  if (!handshake) {
    return false;
  }
  const base = `http://127.0.0.1:${handshake.port}`;
  const auth = `Bearer ${handshake.token}`;
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  timer.unref?.();
  const post = async (route: string, payload: string): Promise<boolean> => {
    try {
      const response = await fetch(`${base}${route}`, {
        method: "POST",
        headers: {
          Authorization: auth,
          "Content-Type": "application/json",
        },
        body: payload,
        signal: controller.signal,
      });
      return response.ok;
    } catch {
      // Daemon already gone / slow: the quit path must never block on this.
      return false;
    }
  };
  try {
    const stopped = await post("/api/proxy/stop", "{}");
    const restored = await post("/api/proxy/system-proxy", JSON.stringify({ enabled: false }));
    return stopped && restored;
  } catch {
    return false;
  } finally {
    clearTimeout(timer);
  }
}

/** Sync wrapper for `before-quit`. */
export function restoreSystemProxyNow(): void {
  void restoreSystemProxy();
}
