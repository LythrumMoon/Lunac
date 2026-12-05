import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterAll, describe, expect, it } from "vitest";

import { daemonCandidates, daemonEnv, isFile, resolveDaemon } from "../src/main/paths";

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
    expect(parts[1]).toBe(path.resolve(appPath, "../crates/lunac-core/target/debug"));
    expect(parts[2]).toBe(path.resolve(appPath, "../mingw64/bin"));
    expect(parts).toContain("C:\\original");
    expect(env.LUNAC_DATA_DIR).toBe("D:/lunac-data");
  });
});
