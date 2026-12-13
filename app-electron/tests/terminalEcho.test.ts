/**
 * EM-14 automated PTY echo test through the real `lunac-daemon`.
 *
 * Skipped automatically when the daemon binary or Node's WebSocket client is
 * unavailable; otherwise it starts a pipe-mode terminal, writes a command over
 * `/ws/terminal/:id`, and waits for the actual command output line.
 */

import { spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

import { describe, expect, it } from "vitest";

const daemonPath = path.resolve(
  process.cwd(),
  process.platform === "win32"
    ? "../lunac-daemon/target/debug/lunac-daemon.exe"
    : "../lunac-daemon/target/debug/lunac-daemon",
);
const canRunDaemon = existsSync(daemonPath);
const canRunWebSocket = typeof WebSocket !== "undefined";

function daemonEnvironment(root: string): NodeJS.ProcessEnv {
  const pathKey =
    Object.keys(process.env).find((key) => key.toUpperCase() === "PATH") ?? "PATH";
  const dllDirs = [
    path.dirname(daemonPath),
    path.resolve(process.cwd(), "../lunac-daemon/target/debug"),
    path.resolve(process.cwd(), "../../toolchains/mingw64/bin"),
    path.resolve(process.cwd(), "../mingw64/bin"),
  ];
  return {
    ...process.env,
    LUNAC_DATA_DIR: root,
    LUNAC_TERMINAL_PIPES: "1",
    [pathKey]: [...dllDirs, process.env[pathKey] ?? ""].filter(Boolean).join(path.delimiter),
  };
}

interface Handshake {
  port: number;
  token: string;
}

function readHandshake(child: ChildProcessWithoutNullStreams): Promise<Handshake> {
  return new Promise((resolve, reject) => {
    let buffer = "";
    let stderr = "";
    const timer = setTimeout(() => reject(new Error(`daemon handshake timed out: ${stderr}`)), 8_000);
    const onData = (chunk: Buffer | string) => {
      buffer += chunk.toString();
      const newline = buffer.indexOf("\n");
      if (newline < 0) {
        return;
      }
      clearTimeout(timer);
      child.stdout.off("data", onData);
      try {
        resolve(JSON.parse(buffer.slice(0, newline).trim()) as Handshake);
      } catch (error) {
        reject(error);
      }
    };
    child.stderr.on("data", (chunk: Buffer | string) => {
      stderr += chunk.toString();
    });
    child.stdout.on("data", onData);
    child.once("error", reject);
    child.once("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`daemon exited before handshake (code ${code ?? "null"}): ${stderr}`));
    });
  });
}

function waitForOpen(socket: WebSocket): Promise<void> {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("websocket open timed out")), 8_000);
    socket.onopen = () => {
      clearTimeout(timer);
      resolve();
    };
    socket.onerror = () => {
      clearTimeout(timer);
      reject(new Error("websocket open failed"));
    };
  });
}

describe("EM-14 terminal PTY echo", () => {
  it.skipIf(!canRunDaemon || !canRunWebSocket)(
    "echoes a command result through /ws/terminal/:id",
    async () => {
      const root = mkdtempSync(path.join(tmpdir(), "lunac-em14-"));
      mkdirSync(path.join(root, "workspace", "workspace"), { recursive: true });
      const child = spawn(daemonPath, ["--port", "0"], {
        env: daemonEnvironment(root),
        stdio: ["pipe", "pipe", "pipe"],
      });

      let socket: WebSocket | null = null;
      let handshake: Handshake | null = null;
      try {
        handshake = await readHandshake(child);
        const headers = {
          Authorization: `Bearer ${handshake.token}`,
          "Content-Type": "application/json",
        };
        const start = await fetch(`http://127.0.0.1:${handshake.port}/api/terminal/start`, {
          method: "POST",
          headers,
          body: JSON.stringify({ id: "em14", cols: 120, rows: 30 }),
        });
        expect(start.ok).toBe(true);

        socket = new WebSocket(
          `ws://127.0.0.1:${handshake.port}/ws/terminal/em14?token=${handshake.token}`,
        );
        await waitForOpen(socket);

        const output = await new Promise<string>((resolve, reject) => {
          let collected = "";
          const timer = setTimeout(
            () => reject(new Error(`terminal echo timed out: ${JSON.stringify(collected)}`)),
            10_000,
          );
          socket!.onmessage = (event) => {
            try {
              const message = JSON.parse(String(event.data)) as { type?: string; data?: string };
              if (message.type === "output" && message.data) {
                collected += message.data;
                if (/(?:^|[\r\n])lunac-em14-ok[\r\n]/.test(collected)) {
                  clearTimeout(timer);
                  resolve(collected);
                }
              }
            } catch {
              // Ignore non-JSON frames.
            }
          };
          // Same frame TerminalView emits: explicit input control JSON.
          socket!.send(JSON.stringify({ type: "input", data: "echo lunac-em14-ok\r" }));
        });

        expect(output).toMatch(/lunac-em14-ok/);
      } finally {
        try {
          socket?.close();
        } catch {
          // ignore
        }
        if (handshake) {
          try {
            await fetch(`http://127.0.0.1:${handshake.port}/api/terminal/stop`, {
              method: "POST",
              headers: {
                Authorization: `Bearer ${handshake.token}`,
                "Content-Type": "application/json",
              },
              body: JSON.stringify({ id: "em14" }),
            });
          } catch {
            // best effort
          }
        }
        child.stdin.end();
        await new Promise<void>((resolve) => {
          const timer = setTimeout(() => {
            child.kill();
            resolve();
          }, 2_000);
          child.once("exit", () => {
            clearTimeout(timer);
            resolve();
          });
        });
        rmSync(root, { recursive: true, force: true });
      }
    },
    20_000,
  );
});
