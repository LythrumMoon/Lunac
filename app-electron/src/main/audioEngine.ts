import {
  spawn,
  type ChildProcessWithoutNullStreams,
  type SpawnOptionsWithoutStdio,
} from "node:child_process";
import { request as httpRequest } from "node:http";

/**
 * D3: 独立音频引擎（`lunac-audio.exe`）控制器。
 *
 * 与 `DaemonProcess` 同一套纪律（握手 / 优雅退出 / 绝不无故强杀），但生命周期
 * 完全不同：它是**按需**的——只有用户打开音乐或调音插件时才拉起，空闲 30s 自动
 * 退出，退出时把 Windows 默认播放设备还原回物理声卡（0 闲置占用、0 声卡锁死）。
 */

export interface AudioEngineHandshake {
  port: number;
  token: string;
  pid: number;
}

export interface AudioEngineStopOptions {
  /**
   * `true` = 平滑交接（应用热更新换壳）：音频引擎只停 DSP / 释放句柄，不把
   * 默认输出还原回物理扬声器，新实例毫秒级接管，无闪切。
   * `false` / 缺省 = 常规退出（停桥 + 还原物理默认输出）。
   */
  handover?: boolean;
  /** 等待子进程自然退出的上限；只在超时后才 `kill()`。 */
  timeoutMs?: number;
}

export type AudioSpawnImpl = (
  command: string,
  args: string[],
  options: SpawnOptionsWithoutStdio,
) => ChildProcessWithoutNullStreams;

export interface AudioEngineOptions {
  /** Child env. Defaults to the Electron main `process.env`. */
  env?: NodeJS.ProcessEnv;
  /** Injectable spawn (tests). */
  spawnImpl?: AudioSpawnImpl;
  /** Handshake timeout in ms. */
  handshakeTimeoutMs?: number;
  /** Idle probe period in ms (default 15s). */
  idlePollMs?: number;
  /** Consecutive `idle: true` probes needed before auto-exit (default 2 = >= 30s). */
  idleStopStreak?: number;
  /**
   * Called whenever the process is gone (idle auto-exit, crash, graceful stop).
   * The host uses it to clear the daemon's audio bridge (`{ port: 0, token: "" }`).
   */
  onExit?: () => void;
}

/** 握手超时：音频引擎要在 8s 内报出 port / token，否则判定启动失败。 */
export const AUDIO_HANDSHAKE_TIMEOUT_MS = 8_000;
/** 空闲探针周期。 */
export const AUDIO_IDLE_POLL_MS = 15_000;
/** 连续命中次数：15s × 2 = >= 30s 才判定空闲，避免用户切歌间隙误杀。 */
export const AUDIO_IDLE_STOP_STREAK = 2;
/** 优雅退出等待上限（默认 2500ms）。 */
export const AUDIO_STOP_TIMEOUT_MS = 2_500;

const SHUTDOWN_REQUEST_TIMEOUT_MS = 1_200;
const IDLE_REQUEST_TIMEOUT_MS = 3_000;

export function parseAudioHandshake(line: string): AudioEngineHandshake {
  const value: unknown = JSON.parse(line);
  if (typeof value !== "object" || value === null) {
    throw new Error("audio engine handshake is not an object");
  }
  const record = value as Record<string, unknown>;
  const port = record.port;
  const token = record.token;
  const pid = record.pid;
  if (typeof port !== "number" || !Number.isInteger(port) || port <= 0 || port > 65535) {
    throw new Error("audio engine handshake has an invalid port");
  }
  if (typeof token !== "string" || token.length === 0) {
    throw new Error("audio engine handshake has an invalid token");
  }
  if (typeof pid !== "number" || !Number.isInteger(pid) || pid <= 0) {
    throw new Error("audio engine handshake has an invalid pid");
  }
  return { port, token, pid };
}

/** `POST /shutdown { handover }`。`true` = 引擎已确认收到指令。 */
function postAudioShutdown(
  handshake: AudioEngineHandshake,
  handover: boolean,
  timeoutMs = SHUTDOWN_REQUEST_TIMEOUT_MS,
): Promise<boolean> {
  return new Promise<boolean>((resolve) => {
    let settled = false;
    const done = (accepted: boolean): void => {
      if (settled) {
        return;
      }
      settled = true;
      resolve(accepted);
    };
    const body = JSON.stringify({ handover });
    try {
      const req = httpRequest(
        {
          host: "127.0.0.1",
          port: handshake.port,
          path: "/shutdown",
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            "Content-Length": Buffer.byteLength(body),
            Authorization: `Bearer ${handshake.token}`,
          },
          timeout: timeoutMs,
        },
        (res) => {
          const status = res.statusCode ?? 0;
          res.resume();
          res.on("end", () => done(status >= 200 && status < 300));
          res.on("error", () => done(false));
        },
      );
      req.on("timeout", () => {
        req.destroy();
        done(false);
      });
      req.on("error", () => done(false));
      req.end(body);
    } catch {
      done(false);
    }
  });
}

/**
 * `GET /api/audio/idle`。`true` = 引擎确认空闲，`false` = 忙，`null` = 探测失败
 * （连不上 / 超时 / 返回体不认识，一律按「不空闲」处理，宁可不杀也不误杀）。
 */
function queryAudioIdle(
  handshake: AudioEngineHandshake,
  timeoutMs = IDLE_REQUEST_TIMEOUT_MS,
): Promise<boolean | null> {
  return new Promise<boolean | null>((resolve) => {
    let settled = false;
    const done = (idle: boolean | null): void => {
      if (settled) {
        return;
      }
      settled = true;
      resolve(idle);
    };
    try {
      const req = httpRequest(
        {
          host: "127.0.0.1",
          port: handshake.port,
          path: "/api/audio/idle",
          method: "GET",
          headers: {
            Accept: "application/json",
            Authorization: `Bearer ${handshake.token}`,
          },
          timeout: timeoutMs,
        },
        (res) => {
          if ((res.statusCode ?? 0) < 200 || (res.statusCode ?? 0) >= 300) {
            res.resume();
            res.on("end", () => done(null));
            res.on("error", () => done(null));
            return;
          }
          let body = "";
          res.setEncoding("utf8");
          res.on("data", (chunk: string) => {
            body += chunk;
          });
          res.on("end", () => {
            try {
              const parsed: unknown = JSON.parse(body);
              const record =
                parsed && typeof parsed === "object"
                  ? (parsed as Record<string, unknown>)
                  : null;
              const idle = record?.idle;
              done(typeof idle === "boolean" ? idle : null);
            } catch {
              done(null);
            }
          });
          res.on("error", () => done(null));
        },
      );
      req.on("timeout", () => {
        req.destroy();
        done(null);
      });
      req.on("error", () => done(null));
      req.end();
    } catch {
      done(null);
    }
  });
}

/**
 * 独立音频引擎进程。stdout 首行是一条 JSON 握手；之后全是 HTTP 流量。
 */
export class AudioEngineProcess {
  private child: ChildProcessWithoutNullStreams | null = null;
  private current: AudioEngineHandshake | null = null;
  private idleTimer: NodeJS.Timeout | null = null;
  private idleStreak = 0;

  constructor(
    private readonly executable: string,
    private readonly options: AudioEngineOptions = {},
  ) {}

  /** The binary this controller runs. */
  get executablePath(): string {
    return this.executable;
  }

  get handshake(): AudioEngineHandshake | null {
    return this.current;
  }

  get isRunning(): boolean {
    const child = this.child;
    return Boolean(child && child.exitCode === null && !child.killed);
  }

  /** Idle-watcher probe count (diagnostics / tests). */
  get idleStrikes(): number {
    return this.idleStreak;
  }

  /**
   * 拉起音频引擎并等待握手行。
   *
   * **严禁 `detached: true`**：保持 `Lunac.exe → lunac-audio.exe` 的父子关系，
   * 任务管理器自动把它折叠进 `▶ Lunac`（显示为 `Lunac 音频引擎`），且不需要
   * `KILL_ON_JOB_CLOSE` —— 父进程一死，子进程由 Electron 的 job 兜走。
   */
  start(
    timeoutMs = this.options.handshakeTimeoutMs ?? AUDIO_HANDSHAKE_TIMEOUT_MS,
  ): Promise<AudioEngineHandshake> {
    if (this.current && this.isRunning) {
      return Promise.resolve(this.current);
    }
    const spawnImpl = this.options.spawnImpl ?? (spawn as unknown as AudioSpawnImpl);
    return new Promise<AudioEngineHandshake>((resolve, reject) => {
      let child: ChildProcessWithoutNullStreams;
      try {
        child = spawnImpl(this.executable, ["--parent-pid", String(process.pid)], {
          detached: false,
          windowsHide: true,
          env: this.options.env ?? process.env,
          stdio: ["pipe", "pipe", "pipe"],
        });
      } catch (error) {
        reject(error instanceof Error ? error : new Error(String(error)));
        return;
      }
      this.child = child;
      let settled = false;
      let buffer = "";
      let finish: (error?: Error) => void = () => undefined;
      const timer = setTimeout(
        () => finish(new Error("audio engine handshake timed out")),
        timeoutMs,
      );
      timer.unref?.();

      finish = (error?: Error) => {
        if (settled) {
          return;
        }
        settled = true;
        clearTimeout(timer);
        if (error) {
          try {
            child.kill();
          } catch {
            // ignore
          }
          if (this.child === child) {
            this.child = null;
          }
          this.current = null;
          reject(error);
        }
      };

      child.stdout.setEncoding("utf8");
      child.stdout.on("data", (chunk: string) => {
        buffer += chunk;
        const newline = buffer.indexOf("\n");
        if (newline < 0 || settled) {
          return;
        }
        const line = buffer.slice(0, newline).trim();
        try {
          const handshake = parseAudioHandshake(line);
          this.current = handshake;
          settled = true;
          clearTimeout(timer);
          resolve(handshake);
        } catch (error) {
          finish(error instanceof Error ? error : new Error(String(error)));
        }
      });
      child.on("error", (error) => finish(error));
      child.on("exit", (code) => {
        if (!settled) {
          finish(new Error(`lunac-audio exited before handshake (code ${code ?? "null"})`));
          return;
        }
        // 握手之后的意外退出（崩溃 / 空闲自杀）：把状态清干净并通知宿主。
        if (this.child === child) {
          this.child = null;
          this.current = null;
          this.stopIdleWatcher();
          this.notifyExit();
        }
      });
    });
  }

  /**
   * 优雅退出：先 `POST /shutdown { handover }` 让引擎把声卡交还/接管，等它自然
   * 退出（最多 `timeoutMs`，默认 2500ms）；只有超时仍未退出才 `kill()`。
   * 绝不无故强杀 —— 强杀会把设备句柄锁在驱动里。
   */
  stopGraceful(options: AudioEngineStopOptions = {}): Promise<void> {
    this.stopIdleWatcher();
    const child = this.child;
    const handshake = this.current;
    this.child = null;
    this.current = null;
    if (!child) {
      return Promise.resolve();
    }
    const handover = Boolean(options.handover);
    const graceMs = Math.max(0, options.timeoutMs ?? AUDIO_STOP_TIMEOUT_MS);
    return new Promise<void>((resolve) => {
      let settled = false;
      const done = (): void => {
        if (settled) {
          return;
        }
        settled = true;
        clearTimeout(timer);
        this.notifyExit();
        resolve();
      };
      const timer = setTimeout(() => {
        try {
          if (!child.killed && child.exitCode === null) {
            child.kill();
          }
        } catch {
          // ignore
        }
        done();
      }, graceMs);
      timer.unref?.();
      child.once("exit", done);
      if (handshake) {
        void postAudioShutdown(handshake, handover).then((accepted) => {
          if (accepted) {
            // 已确认收到停机指令：静静等它自己退出（timer 兜底）。
            return;
          }
          // 请求没送达：关掉 stdin 让它走 EOF 退出路径。
          try {
            child.stdin.end();
          } catch {
            done();
          }
        });
        return;
      }
      try {
        child.stdin.end();
      } catch {
        done();
      }
    });
  }

  /**
   * 空闲自杀看门狗：每 15s 问一次 `GET /api/audio/idle`，连续两次（>= 30s）
   * 返回 `idle: true` 就优雅退出，把进程内存与 CPU 归零。幂等。
   */
  startIdleWatcher(): void {
    if (this.idleTimer) {
      return;
    }
    this.idleStreak = 0;
    const pollMs = this.options.idlePollMs ?? AUDIO_IDLE_POLL_MS;
    const timer = setInterval(() => {
      void this.probeIdle();
    }, pollMs);
    timer.unref?.();
    this.idleTimer = timer;
  }

  stopIdleWatcher(): void {
    if (this.idleTimer) {
      clearInterval(this.idleTimer);
      this.idleTimer = null;
    }
    this.idleStreak = 0;
  }

  private async probeIdle(): Promise<void> {
    const handshake = this.current;
    if (!handshake) {
      return;
    }
    const idle = await queryAudioIdle(handshake);
    // 引擎已被别的路径停掉 / 重启：这一轮探针作废。
    if (this.current !== handshake) {
      return;
    }
    if (idle !== true) {
      this.idleStreak = 0;
      return;
    }
    this.idleStreak += 1;
    const threshold = this.options.idleStopStreak ?? AUDIO_IDLE_STOP_STREAK;
    if (this.idleStreak < threshold) {
      return;
    }
    this.stopIdleWatcher();
    await this.stopGraceful({ handover: false });
  }

  private notifyExit(): void {
    try {
      this.options.onExit?.();
    } catch {
      // 通知失败绝不能影响退出流程。
    }
  }
}
