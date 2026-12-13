import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, describe, expect, it } from "vitest";

import { CrashReporter, maskSecrets, utcFileStamp } from "../src/main/crashes";
import { normalizePluginId, pluginScopeForWindowKind } from "../src/shared/crashScope";

const roots: string[] = [];

function tempRoot(): string {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "lunac-electron-crash-"));
  roots.push(root);
  return root;
}

afterEach(() => {
  for (const root of roots.splice(0)) {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

describe("plugin scope attribution", () => {
  it("maps window kinds to the Rust plugin ids", () => {
    expect(pluginScopeForWindowKind("chat")).toBe("ai");
    expect(pluginScopeForWindowKind("music")).toBe("music");
    expect(pluginScopeForWindowKind("music-queue")).toBe("music");
    expect(pluginScopeForWindowKind("pet")).toBe("pet");
    expect(pluginScopeForWindowKind("pet-console")).toBe("pet");
    expect(pluginScopeForWindowKind("proxy")).toBe("proxy");
    expect(pluginScopeForWindowKind("market")).toBe("market");
    expect(pluginScopeForWindowKind("plugin:proxy")).toBe("proxy");
    expect(pluginScopeForWindowKind("plugin:custom_plugin")).toBe("custom_plugin");
    expect(pluginScopeForWindowKind("launcher")).toBe("app");
    expect(pluginScopeForWindowKind("settings")).toBe("app");
    expect(pluginScopeForWindowKind(undefined)).toBe("app");
  });

  it("normalizes unsafe ids to a safe directory name", () => {
    expect(normalizePluginId("  AI  ")).toBe("ai");
    expect(normalizePluginId("../evil")).toBe("evil");
    expect(normalizePluginId("投资 插件")).toBe("app");
    expect(normalizePluginId("")).toBe("app");
  });
});

describe("CrashReporter", () => {
  const fixed = new Date(Date.UTC(2026, 11, 9, 1, 2, 3));

  it("stamps filenames like the Rust ledger", () => {
    expect(utcFileStamp(fixed)).toBe("20261209-010203");
  });

  it("writes a structured report under logs/crashes and a plugin summary", () => {
    const root = tempRoot();
    const reporter = new CrashReporter(root, { version: "test", now: () => fixed });
    const written = reporter.report({
      plugin_id: "music",
      kind: "window.onerror",
      message: "cannot read properties of undefined",
      location: "renderer/music.ts:42:7",
      thread: "renderer",
      backtrace: "at play (music.ts:42:7)",
    });
    expect(written).toBe(
      path.join(root, "logs", "crashes", "crash-20261209-010203-music.json"),
    );
    const report = JSON.parse(fs.readFileSync(written as string, "utf8")) as Record<string, unknown>;
    for (const key of [
      "ts",
      "plugin_id",
      "thread",
      "message",
      "location",
      "backtrace",
      "pid",
      "version",
    ]) {
      expect(report[key], `missing ${key}`).toBeDefined();
    }
    expect(report.plugin_id).toBe("music");
    expect(report.kind).toBe("window.onerror");
    expect(report.thread).toBe("renderer");
    expect(report.location).toBe("renderer/music.ts:42:7");
    expect(report.version).toBe("test");

    const summary = fs.readFileSync(
      path.join(root, "logs", "plugins", "music", "error.log"),
      "utf8",
    );
    expect(summary).toContain("kind=window.onerror");
    expect(summary).toContain("cannot read properties of undefined");
    expect(summary).toContain("report=");
  });

  it("never overwrites two crashes in the same second", () => {
    const root = tempRoot();
    const reporter = new CrashReporter(root, { version: "test", now: () => fixed });
    const first = reporter.report({ plugin_id: "pet", message: "one" });
    const second = reporter.report({ plugin_id: "pet", message: "two" });
    expect(first).not.toBe(second);
    expect(second?.endsWith("-1.json")).toBe(true);
    expect(fs.readFileSync(first as string, "utf8")).toContain("one");
    expect(fs.readFileSync(second as string, "utf8")).toContain("two");
  });

  it("attributes reports with no plugin to the app shell", () => {
    const root = tempRoot();
    const reporter = new CrashReporter(root, { version: "test", now: () => fixed });
    const written = reporter.reportError("unhandledRejection", new Error("boom"));
    expect(written).toContain("crash-20261209-010203-app.json");
    const report = JSON.parse(fs.readFileSync(written as string, "utf8")) as Record<string, unknown>;
    expect(report.plugin_id).toBe("app");
    expect(report.kind).toBe("unhandledRejection");
    expect(String(report.backtrace)).toContain("Error: boom");
  });

  it("masks credentials before they reach the ledger", () => {
    expect(maskSecrets("Authorization: Bearer realtoken123")).not.toContain("realtoken123");
    expect(maskSecrets("api_key=sk-verysecret")).not.toContain("sk-verysecret");
    expect(maskSecrets("nothing secret here")).toBe("nothing secret here");
  });
});
