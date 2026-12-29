import { spawn, type ChildProcessWithoutNullStreams, type SpawnOptionsWithoutStdio } from "node:child_process";
import { request as httpRequest } from "node:http";

import {
  daemonStagingPath,
  swapDaemonBinaryAtomic,
  type SwapDaemonResult,
} from "./hotUpdate";

export interface DaemonHandshake {
  port: number;
  token: string;
  pid: number;
}

export interface StopDaemonOptions {
  /**
   * `true` = 平滑交接（热更新 / 重启换壳）：daemon 只停桥释放设备句柄，不把
   * Windows 默认输出还原回物理扬声器，新 daemon 毫秒级接管 CABLE 桥。
   * `false` / 缺省 = 常规退出（停桥 + 还原物理默认输出）。
   */
  handover?: boolean;
}

/**
 * G1: 通过 loopback `POST /shutdown` 让 daemon 优雅停机（带 `{ handover }`）。
 * 返回 `true` = daemon 已确认收到停机指令（此时绝不能再关 stdin，否则 EOF 路径
 * 会在没有 handover 标志的情况下抢跑）；`false` = 没送达，调用方回退 stdin EOF。
 */
function postShutdown(
  handshake: DaemonHandshake,
  handover: boolean,
  timeoutMs = 1_200,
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

export type SpawnImpl = (
  command: string,
  args: string[],
  options: SpawnOptionsWithoutStdio,
) => ChildProcessWithoutNullStreams;

export function parseHandshake(line: string): DaemonHandshake {
  const value: unknown = JSON.parse(line);
  if (typeof value !== "object" || value === null) {
    throw new Error("daemon handshake is not an object");
  }
  const record = value as Record<string, unknown>;
  const port = record.port;
  const token = record.token;
  const pid = record.pid;
  if (typeof port !== "number" || !Number.isInteger(port) || port <= 0 || port > 65535) {
    throw new Error("daemon handshake has an invalid port");
  }
  if (typeof token !== "string" || token.length < 16) {
    throw new Error("daemon handshake has an invalid token");
  }
  if (typeof pid !== "number" || !Number.isInteger(pid) || pid <= 0) {
    throw new Error("daemon handshake has an invalid pid");
  }
  return { port, token, pid };
}

export function healthUrl(handshake: DaemonHandshake, path = "/health"): string {
  return `http://127.0.0.1:${handshake.port}${path}`;
}

/**
 * Owns the single `lunac-daemon` child process. The daemon prints exactly one
 * JSON handshake line on stdout; everything after that is HTTP/WS traffic.
 */
export class DaemonProcess {
  private child: ChildProcessWithoutNullStreams | null = null;
  private current: DaemonHandshake | null = null;
  /**
   * `true` = 本次退出是我们自己要求的（`stop()` / 热更换壳 / 异常拉起前的清理），
   * 不是崩溃。`start()` 拉起新进程时复位为 `false`。
   */
  private stopping = false;
  private unexpectedExitHandler:
    | ((code: number | null, signal: NodeJS.Signals | null) => void)
    | null = null;

  constructor(
    private executable: string,
    private readonly env: NodeJS.ProcessEnv = process.env,
    private readonly spawnImpl: SpawnImpl = spawn as unknown as SpawnImpl,
  ) {}

  get handshake(): DaemonHandshake | null {
    return this.current;
  }

  /** The binary this process is currently running. */
  get executablePath(): string {
    return this.executable;
  }

  /**
   * 注册「握手成功后的运行期异常退出」回调（崩溃自愈用）。主动停机
   * （`stop()` / `stopGracefully()`）与握手失败都不会触发。
   */
  setUnexpectedExitHandler(
    handler: ((code: number | null, signal: NodeJS.Signals | null) => void) | null,
  ): void {
    this.unexpectedExitHandler = handler;
  }

  start(timeoutMs = 10_000): Promise<DaemonHandshake> {
    if (this.current) {
      return Promise.resolve(this.current);
    }
    return new Promise<DaemonHandshake>((resolve, reject) => {
      // Default stdio is a pipe triple, which is exactly what the handshake and
      // the "exit when the parent closes stdin" contract need.
      // `LUNAC_APP_EXE` tells `lunac-core`'s `auto_start.rs` which executable to
      // register for login auto-start: the Electron app (`Lunac.exe`), never the
      // daemon itself.
      const child = this.spawnImpl(this.executable, ["--port", "0"], {
        env: { ...this.env, LUNAC_APP_EXE: process.execPath },
      });
      this.stopping = false;
      this.child = child;
      let settled = false;
      let buffer = "";
      let finish: (error?: Error) => void = () => undefined;
      const timer = setTimeout(() => finish(new Error("daemon handshake timed out")), timeoutMs);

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
          this.child = null;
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
          const handshake = parseHandshake(line);
          this.current = handshake;
          settled = true;
          clearTimeout(timer);
          resolve(handshake);
        } catch (error) {
          finish(error instanceof Error ? error : new Error(String(error)));
        }
      });
      child.on("error", (error) => finish(error));
      child.on("exit", (code, signal) => {
        if (!settled) {
          finish(new Error(`lunac-daemon exited before handshake (code ${code ?? "null"})`));
          return;
        }
        // 握手成功后的运行期退出：退出的是当前活跃进程时立即清空句柄与握手，
        // 绝不留过期死端口；被动退出（崩溃）才通知自愈回调。
        const wasActive = this.child === child;
        if (wasActive) {
          this.child = null;
          this.current = null;
        }
        if (wasActive && !this.stopping) {
          try {
            this.unexpectedExitHandler?.(code, signal);
          } catch {
            // 自愈回调本身出错不应影响进程收尾。
          }
        }
      });
    });
  }

  /**
   * G1: graceful stop with an optional handover hint. Sends
   * `POST /shutdown { handover }` and waits up to 1500ms for the daemon to exit
   * on its own; only a daemon that misses that window is force-killed.
   * Never rejects, so the legacy synchronous call style (`daemon.stop()`) keeps
   * working while callers that care (hot update / relaunch) can await it.
   */
  stop(options: StopDaemonOptions = {}): Promise<void> {
    return this.stopGracefully(1_500, options);
  }

  /**
   * 包 2: graceful stop used by the hot-swap path. Prefers `POST /shutdown`
   * (carries the `handover` flag); falling back to stdin EOF only when that
   * request never reached the daemon. Only a daemon that does not exit within
   * `graceMs` is force-killed. Resolves when the child is gone, so the exe file
   * is no longer held open by the OS.
   */
  stopGracefully(graceMs = 1_500, options: StopDaemonOptions = {}): Promise<void> {
    const child = this.child;
    const handshake = this.current;
    // 主动停机：退出事件不得触发崩溃自愈。
    this.stopping = true;
    this.child = null;
    this.current = null;
    if (!child) {
      return Promise.resolve();
    }
    const handover = Boolean(options.handover);
    return new Promise<void>((resolve) => {
      let settled = false;
      const done = (): void => {
        if (settled) {
          return;
        }
        settled = true;
        clearTimeout(timer);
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
      const closeStdin = (): void => {
        try {
          child.stdin.end();
        } catch {
          done();
        }
      };
      if (!handshake) {
        closeStdin();
        return;
      }
      void postShutdown(handshake, handover).then((accepted) => {
        if (!accepted) {
          closeStdin();
        }
      });
    });
  }

  /**
   * 包 2: atomically replace `lunac-daemon.exe` with `<exe>.staging`, start it
   * and wait for the handshake; a bad binary (crash, or no handshake within
   * `handshakeTimeoutMs`) is rolled back to `<exe>.old` and restarted.
   *
   * §禁用 6.64: the caller must have established that no agent turn is running.
   */
  hotSwapDaemon(
    options: {
      stagingExe?: string;
      oldExe?: string;
      handshakeTimeoutMs?: number;
      minStagingBytes?: number;
      log?: (message: string) => void;
    } = {},
  ): Promise<SwapDaemonResult> {
    const currentExe = this.executable;
    return swapDaemonBinaryAtomic({
      currentExe,
      stagingExe: options.stagingExe ?? daemonStagingPath(currentExe),
      oldExe: options.oldExe,
      handshakeTimeoutMs: options.handshakeTimeoutMs,
      minStagingBytes: options.minStagingBytes,
      stopDaemon: () => this.stopGracefully(),
      startDaemon: (exe, timeoutMs) => this.startFrom(exe, timeoutMs),
      log: options.log,
    });
  }

  /** Point the process at `exe` (possibly the previous binary after a rollback). */
  private async startFrom(exe: string, timeoutMs: number): Promise<DaemonHandshake> {
    await this.stopGracefully(500);
    this.executable = exe;
    return this.start(timeoutMs);
  }
}
