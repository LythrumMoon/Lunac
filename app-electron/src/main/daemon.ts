import { spawn, type ChildProcessWithoutNullStreams, type SpawnOptionsWithoutStdio } from "node:child_process";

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
      child.on("exit", (code) => {
        if (!settled) {
          finish(new Error(`lunac-daemon exited before handshake (code ${code ?? "null"})`));
        }
      });
    });
  }

  stop(): void {
    const child = this.child;
    this.child = null;
    this.current = null;
    if (!child) {
      return;
    }
    try {
      child.stdin.end();
    } catch {
      // ignore
    }
    setTimeout(() => {
      try {
        if (!child.killed) {
          child.kill();
        }
      } catch {
        // ignore
      }
    }, 1_500);
  }

  /**
   * 包 2: graceful stop used by the hot-swap path. Closing stdin is the
   * documented "shut down" signal for `lunac-daemon`; only a daemon that does
   * not exit within `graceMs` is force-killed. Resolves when the child is gone,
   * so the exe file is no longer held open by the OS.
   */
  stopGracefully(graceMs = 1_500): Promise<void> {
    const child = this.child;
    this.child = null;
    this.current = null;
    if (!child) {
      return Promise.resolve();
    }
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
          if (!child.killed) {
            child.kill();
          }
        } catch {
          // ignore
        }
        done();
      }, graceMs);
      timer.unref?.();
      child.once("exit", done);
      try {
        child.stdin.end();
      } catch {
        done();
      }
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
