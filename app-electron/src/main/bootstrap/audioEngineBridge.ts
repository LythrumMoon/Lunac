/**
 * Daemon <-> audio-engine handshake bridge (on-demand audio engine).
 */
import { app, BrowserWindow } from "electron";
import fs from "node:fs";
import path from "node:path";
import { type DaemonHandshake } from "../daemon";
import { AudioEngineProcess, type AudioEngineHandshake } from "../audioEngine";
import { daemonEnv, resolveAudioEngine } from "../paths";
import { resolveRoot } from "./rootPath";
import { bootState } from "./state";


/**
 * 广播新的 daemon 握手给所有存活的渲染进程。
 *
 * 根治「运行一段时间后或打开应用后搜索栏搜不到任何应用」：`hotSwapDaemon`
 * （热更新空闲自动热切后端）或 daemon 重启后，新 `lunac-daemon.exe` 会落在
 * **全新的随机 port + token** 上。常驻隐藏池里的 Launcher 窗口只会在挂载时
 * `getDaemon()` 一次，不广播就会终身锁死在旧握手、每次 `coreSearch` 全部失败。
 */
export function broadcastDaemonHandshake(handshake: DaemonHandshake | null): void {
  if (!handshake || handshake.port <= 0 || !handshake.token) {
    return;
  }
  for (const win of BrowserWindow.getAllWindows()) {
    if (win.isDestroyed()) {
      continue;
    }
    try {
      win.webContents.send("lunac:daemon-changed", handshake);
    } catch {
      // 刚销毁的窗口不应打断握手广播。
    }
  }
  // 任务 2：桌宠窗的页面不订阅 `lunac:daemon-changed`，这里同步热推新端口与 token，
  // 不重载页面（Live2D 模型保持原样）。
  try {
    bootState.petController?.updateDaemonHandshake(handshake);
  } catch {
    // 桌宠窗正在销毁：同样不能打断握手广播。
  }
}

/**
 * D3: 把音频引擎握手写进 daemon 的 env。`LUNAC_AUDIO_ENGINE_EXTERNAL=1` 告诉
 * daemon「声卡由外部 `lunac-audio.exe` 接管」；传 `null` 清掉（引擎已退出）。
 */
function applyAudioEngineEnv(handshake: AudioEngineHandshake | null): void {
  const env = bootState.daemonEnvRef;
  if (!env) {
    return;
  }
  if (handshake && handshake.port > 0 && handshake.token) {
    env.LUNAC_AUDIO_ENGINE_EXTERNAL = "1";
    env.LUNAC_AUDIO_ENGINE_PORT = String(handshake.port);
    env.LUNAC_AUDIO_ENGINE_TOKEN = handshake.token;
    return;
  }
  delete env.LUNAC_AUDIO_ENGINE_EXTERNAL;
  delete env.LUNAC_AUDIO_ENGINE_PORT;
  delete env.LUNAC_AUDIO_ENGINE_TOKEN;
}

/**
 * D3: `POST /api/internal/audio-bridge` —— 把音频引擎握手交给当前 daemon；
 * 传 `null` 时发 `{ port: 0, token: "" }` 清除桥接。短超时 / 永不抛错。
 */
async function postAudioBridge(handshake: AudioEngineHandshake | null): Promise<boolean> {
  const target = bootState.daemon?.handshake;
  if (!target) {
    return false;
  }
  const payload =
    handshake && handshake.port > 0 && handshake.token
      ? { port: handshake.port, token: handshake.token }
      : { port: 0, token: "" };
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 800);
  timer.unref?.();
  try {
    const response = await fetch(`http://127.0.0.1:${target.port}/api/internal/audio-bridge`, {
      method: "POST",
      headers: {
        Authorization: `Bearer ${target.token}`,
        "Content-Type": "application/json",
      },
      body: JSON.stringify(payload),
      signal: controller.signal,
    });
    return response.ok;
  } catch {
    return false;
  } finally {
    clearTimeout(timer);
  }
}

/** D3: 音频引擎退出（空闲自杀 / 崩溃 / 关闭）后的收尾。幂等。 */
function clearAudioBridge(): void {
  applyAudioEngineEnv(null);
  void postAudioBridge(null);
}

/** D3: daemon（重）启动后重新绑定音频引擎：env 与桥接各补一次，绝不重启引擎。 */
export function rebindAudioEngine(): void {
  const handshake = bootState.audioEngine?.handshake ?? null;
  applyAudioEngineEnv(handshake);
  if (handshake) {
    void postAudioBridge(handshake);
  }
}

/**
 * D3: 幂等按需拉起 `lunac-audio.exe`。
 * - 找不到可执行文件（未编译 / 旧安装盘首次热更新尚未落盘）直接返回 `null`，
 *   静默回退到 `lunac-daemon` 内置音频，绝不报错打断启动。
 * - 已在运行直接返回现有握手，不重复拉起。
 */
export async function ensureAudioEngine(): Promise<AudioEngineHandshake | null> {
  if (bootState.audioEngine?.isRunning && bootState.audioEngine.handshake) {
    return bootState.audioEngine.handshake;
  }
  if (bootState.audioEngineStarting) {
    return bootState.audioEngineStarting;
  }
  let executable: string | null = null;
  try {
    executable = resolveAudioEngine(resolveRoot(), app.getAppPath(), process.resourcesPath);
  } catch {
    executable = null;
  }
  if (!executable) {
    return null;
  }
  // 数据根必须与 daemon 同口径：否则音频引擎会按 exe 所在目录（安装包的
  // `resources\`）去读 tuning / music，导致配置写进 `resources\config`。
  const root = resolveRoot();
  const controller = new AudioEngineProcess(executable, {
    env: daemonEnv(root, executable, app.getAppPath()),
    onExit: clearAudioBridge,
  });
  bootState.audioEngine = controller;
  const starting = controller
    .start()
    .then(async (handshake) => {
      console.log(`[audio] engine ready port=${handshake.port} pid=${handshake.pid}`);
      applyAudioEngineEnv(handshake);
      await postAudioBridge(handshake);
      // 空闲看门狗：连续两次 idle（>= 30s）自动优雅退出，0 闲置占用。
      controller.startIdleWatcher();
      return handshake;
    })
    .catch((error: unknown) => {
      console.warn("lunac-audio failed to start:", error);
      if (bootState.audioEngine === controller) {
        bootState.audioEngine = null;
      }
      applyAudioEngineEnv(null);
      return null;
    })
    .finally(() => {
      bootState.audioEngineStarting = null;
    });
  bootState.audioEngineStarting = starting;
  return starting;
}

/** D3: 退出 / 换壳收尾 —— 优雅停掉音频引擎（`handover` 时零闪烁）。 */
export async function stopAudioEngineGracefully(handover: boolean): Promise<void> {
  const engine = bootState.audioEngine;
  if (!engine?.isRunning) {
    return;
  }
  await engine.stopGraceful({ handover });
}

/** 读 `config/tuning/<file>` 里的 `enabled === true`（缺文件 / 读坏都按 false）。 */
function tuningFlagEnabled(root: string, file: string): boolean {
  try {
    const parsed: unknown = JSON.parse(
      fs
        .readFileSync(path.join(root, "config", "tuning", file), "utf8")
        .replace(/^\uFEFF/, ""),
    );
    const record =
      parsed && typeof parsed === "object" ? (parsed as Record<string, unknown>) : {};
    const nested =
      record.data && typeof record.data === "object"
        ? (record.data as Record<string, unknown>).enabled
        : undefined;
    return (record.enabled ?? nested) === true;
  } catch {
    return false;
  }
}

/**
 * D3: 启动期是否该拉起音频引擎：`config/tuning/tuning.json` 的 `enabled === true`
 * （全局调音开着）且 `config/tuning/global_audio.json` 的 `audioMode === "global"`
 * （已配置全局音频模式）两者兼备才拉；否则启动阶段一个进程都不多花。
 * 例外（P0-1）：`config/tuning/mic_pipeline.json` 的 `enabled === true`（独立麦克风
 * 管线已开启）时无条件拉起 —— 音频引擎谁也不拉就没人在跑麦，开机即断麦。
 * 读不到 / 读坏了都按「不拉」处理。
 */
export function audioEngineWantedOnBoot(root: string): boolean {
  // 独立麦克风管线开启时，开机也要按需拉起音频引擎。
  if (tuningFlagEnabled(root, "mic_pipeline.json")) {
    return true;
  }
  if (!tuningFlagEnabled(root, "tuning.json")) {
    return false;
  }
  try {
    const parsed: unknown = JSON.parse(
      fs
        .readFileSync(path.join(root, "config", "tuning", "global_audio.json"), "utf8")
        .replace(/^\uFEFF/, ""),
    );
    const record =
      parsed && typeof parsed === "object" ? (parsed as Record<string, unknown>) : {};
    const mode = record.audioMode ?? record.audio_mode;
    return typeof mode === "string" && mode.trim().toLowerCase() === "global";
  } catch {
    return false;
  }
}
