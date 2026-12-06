import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterAll, describe, expect, it } from "vitest";

import {
  agentCandidates,
  daemonCandidates,
  daemonEnv,
  ensureDataLayout,
  isFile,
  readPendingExtensions,
  resolveAgent,
  resolveDaemon,
} from "../src/main/paths";

const base = mkdtempSync(path.join(os.tmpdir(), "lunac-paths-test-"));

afterAll(() => {
  rmSync(base, { recursive: true, force: true });
});

describe("isFile", () => {
  it("rejects directories even though they exist", () => {
    const dir = path.join(base, "a-directory");
    mkdirSync(dir, { recursive: true });
    const file = path.join(base, "a-file.exe");
    writeFileSync(file, "placeholder");

    expect(isFile(dir)).toBe(false);
    expect(isFile(file)).toBe(true);
    expect(isFile(path.join(base, "missing.exe"))).toBe(false);
  });
});

describe("resolveDaemon", () => {
  it("skips a same-named source directory and picks the built executable", () => {
    const root = path.join(base, "root");
    const appPath = path.join(base, "app");
    const resources = path.join(base, "resources");
    mkdirSync(path.join(root, "lunac-daemon"), { recursive: true });
    mkdirSync(resources, { recursive: true });

    const debugExe = path.join(base, "lunac-daemon", "target", "debug", "lunac-daemon.exe");
    mkdirSync(path.dirname(debugExe), { recursive: true });
    writeFileSync(debugExe, "placeholder");

    expect(daemonCandidates(root, appPath, resources)).toContain(path.join(root, "lunac-daemon"));
    expect(resolveDaemon(root, appPath, resources)).toBe(debugExe);
  });

  it("honours an explicit LUNAC_DAEMON_EXE override", () => {
    expect(resolveDaemon("root", "app", "resources", "custom-daemon.exe")).toBe(
      "custom-daemon.exe",
    );
  });
});

describe("daemonEnv", () => {
  it("prepends the exe dir and the Flutter WebView2 DLL dir without losing PATH", () => {
    const exe = path.join(base, "daemon", "lunac-daemon.exe");
    const appPath = path.join(base, "app");
    const env = daemonEnv("D:/lunac-data", exe, appPath, { Path: "C:\\original" });

    const key = Object.keys(env).find((name) => name.toUpperCase() === "PATH")!;
    const parts = (env[key] ?? "").split(path.delimiter);
    expect(parts[0]).toBe(path.dirname(exe));
    expect(parts[1]).toBe(path.resolve(appPath, "../lunac-daemon/target/debug"));
    expect(parts[2]).toBe(path.resolve(appPath, "../mingw64/bin"));
    expect(parts).toContain("C:\\original");
    expect(env.LUNAC_DATA_DIR).toBe("D:/lunac-data");
  });
});

describe("resolveAgent", () => {
  it("prefers resources/agent.exe over a loose root copy", () => {
    const root = path.join(base, "agent-root");
    const resources = path.join(root, "resources");
    mkdirSync(resources, { recursive: true });
    writeFileSync(path.join(root, "agent.exe"), "legacy");
    writeFileSync(path.join(resources, "agent.exe"), "packaged");

    const candidates = agentCandidates(root, path.join(base, "app"), resources);
    expect(candidates[0]).toBe(path.join(resources, "agent.exe"));
    expect(resolveAgent(root, path.join(base, "app"), resources, "")).toBe(
      path.join(resources, "agent.exe"),
    );
  });

  it("falls back to the loose root copy for dev or legacy layouts", () => {
    const root = path.join(base, "agent-legacy");
    mkdirSync(root, { recursive: true });
    writeFileSync(path.join(root, "agent.exe"), "legacy");
    const resources = path.join(root, "resources");
    mkdirSync(resources, { recursive: true });

    expect(resolveAgent(root, path.join(base, "app"), resources, "")).toBe(
      path.join(root, "agent.exe"),
    );
  });
});

describe("ensureDataLayout", () => {
  it("creates the CMD-091 buckets", () => {
    const root = path.join(base, "layout-fresh");
    ensureDataLayout(root);

    for (const relative of [
      "config",
      "state",
      path.join("extensions", "local"),
      path.join("extensions", "market"),
      "workspace",
      "cache",
    ]) {
      expect(existsSync(path.join(root, relative))).toBe(true);
    }
  });

  it("lifts resources/{cache,state} without overwriting existing files", () => {
    const root = path.join(base, "layout-migrate");
    mkdirSync(path.join(root, "resources", "cache", "nested"), { recursive: true });
    mkdirSync(path.join(root, "resources", "state"), { recursive: true });
    mkdirSync(path.join(root, "cache"), { recursive: true });
    mkdirSync(path.join(root, "state"), { recursive: true });
    writeFileSync(path.join(root, "resources", "cache", "old.bin"), "old");
    writeFileSync(path.join(root, "resources", "cache", "nested", "deep.bin"), "deep");
    writeFileSync(path.join(root, "resources", "state", "mind.db"), "stray");
    writeFileSync(path.join(root, "cache", "old.bin"), "keep-me");
    writeFileSync(path.join(root, "state", "mind.db"), "real-mind");

    const report = ensureDataLayout(root);

    expect(readFileSync(path.join(root, "cache", "old.bin"), "utf8")).toBe("keep-me");
    expect(readFileSync(path.join(root, "state", "mind.db"), "utf8")).toBe("real-mind");
    expect(readFileSync(path.join(root, "cache", "nested", "deep.bin"), "utf8")).toBe("deep");
    expect(report.moved).toContain(path.join("resources", "cache", "nested", "deep.bin"));
    expect(report.skipped).toContain(path.join("resources", "cache", "old.bin"));
    expect(existsSync(path.join(root, "resources", "cache"))).toBe(true);
  });
});

describe("readPendingExtensions", () => {
  it("reads Strategy 1 items and hides finished ones", () => {
    const root = path.join(base, "pending-root");
    mkdirSync(path.join(root, "config", "plugins"), { recursive: true });
    writeFileSync(
      path.join(root, "config", "plugins", "pending-install.json"),
      JSON.stringify({
        version: 1,
        items: [
          { id: "web-search", name: "联网搜索", status: "pending" },
          { id: "old", name: "Old", status: "installed" },
        ],
      }),
    );

    expect(readPendingExtensions(root)).toEqual([
      { id: "web-search", name: "联网搜索", status: "pending" },
    ]);
    expect(readPendingExtensions(path.join(base, "missing-root"))).toEqual([]);
  });
});
