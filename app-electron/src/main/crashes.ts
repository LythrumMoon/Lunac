/**
 * R3 (2026-12-09): Electron-side crash ledger writer.
 *
 * Every uncaught exception / unhandled rejection / renderer crash becomes a
 * structured file at `<root>/logs/crashes/crash-<ts>-<plugin_id>.json`, matching
 * the Rust `crash::report_at` format. A one-line summary is also appended to
 * `<root>/logs/plugins/<plugin_id>/error.log`.
 *
 * This module deliberately does not import `electron`: the main entry point
 * registers the actual `process` / `app` / `BrowserWindow` hooks, so the writer
 * stays unit-testable in a plain Node environment.
 */

import fs from "node:fs";
import path from "node:path";

import { normalizePluginId } from "../shared/crashScope";

export interface CrashPayload {
  /** Plugin owning the crash; normalized before it hits the disk. */
  plugin_id?: string;
  /** `uncaughtException` / `unhandledRejection` / `render-process-gone` / `window.onerror`. */
  kind?: string;
  message?: string;
  location?: string;
  thread?: string;
  backtrace?: string;
  /** Optional minidump / Crashpad reference. */
  dump?: string;
  source?: string;
  window_kind?: string;
  exit_code?: number;
  reason?: string;
}

export interface CrashReporterOptions {
  /** Electron / app version written into every report. */
  version?: string;
  /** Injectable clock for deterministic tests. */
  now?: () => Date;
}

/** `YYYYMMDD-HHMMSS` in UTC, byte-compatible with Rust `utc_file_stamp`. */
export function utcFileStamp(date: Date): string {
  const pad = (value: number): string => String(value).padStart(2, "0");
  return (
    `${date.getUTCFullYear()}${pad(date.getUTCMonth() + 1)}${pad(date.getUTCDate())}` +
    `-${pad(date.getUTCHours())}${pad(date.getUTCMinutes())}${pad(date.getUTCSeconds())}`
  );
}

/** Keep credentials out of a report users will paste into an issue. */
export function maskSecrets(text: string): string {
  return text
    .replace(/(Bearer\s+)[A-Za-z0-9._~+/=-]+/gi, "$1***")
    .replace(
      /((?:api[_-]?key|access[_-]?token|token|password|secret)\s*[=:]\s*)[^\s,;"']+/gi,
      "$1***",
    );
}

/** First free `crash-<ts>-<plugin>[-n].json` so two crashes never overwrite. */
function uniqueReportPath(dir: string, stamp: string, plugin: string): string {
  const base = `crash-${stamp}-${plugin}`;
  const first = path.join(dir, `${base}.json`);
  if (!fs.existsSync(first)) {
    return first;
  }
  for (let index = 1; index < 1000; index += 1) {
    const candidate = path.join(dir, `${base}-${index}.json`);
    if (!fs.existsSync(candidate)) {
      return candidate;
    }
  }
  return first;
}

export class CrashReporter {
  private readonly root: string;
  private readonly version: string;
  private readonly now: () => Date;

  constructor(root: string, options: CrashReporterOptions = {}) {
    this.root = root;
    this.version =
      options.version ??
      (process.versions.electron ? `electron-${process.versions.electron}` : "unknown");
    this.now = options.now ?? (() => new Date());
  }

  /** Write one report; returns its path, or `null` when the disk is unavailable. */
  report(payload: CrashPayload): string | null {
    const plugin = normalizePluginId(payload.plugin_id);
    const date = this.now();
    const dir = path.join(this.root, "logs", "crashes");
    try {
      fs.mkdirSync(dir, { recursive: true });
      const target = uniqueReportPath(dir, utcFileStamp(date), plugin);
      const message = maskSecrets(payload.message ?? "");
      const backtrace = maskSecrets(payload.backtrace ?? "");
      const report = {
        ts: date.toISOString(),
        plugin_id: plugin,
        thread: payload.thread ?? "unknown",
        message,
        location: payload.location ?? "",
        backtrace,
        pid: process.pid,
        version: this.version,
        kind: payload.kind ?? "report",
        source: payload.source ?? "electron",
        window_kind: payload.window_kind ?? null,
        exit_code: payload.exit_code ?? null,
        reason: payload.reason ?? null,
        dump: payload.dump ?? null,
      };
      fs.writeFileSync(target, `${JSON.stringify(report, null, 2)}\n`, "utf8");
      this.appendErrorLog(plugin, report.ts, report.kind, report.thread, report.location, message, target);
      return target;
    } catch {
      // A crash reporter that throws would hide the original crash.
      return null;
    }
  }

  /** Convenience wrapper for `Error` / unknown rejection reasons. */
  reportError(kind: string, error: unknown, extra: CrashPayload = {}): string | null {
    const message =
      error instanceof Error ? error.message : typeof error === "string" ? error : String(error);
    const backtrace = error instanceof Error ? (error.stack ?? "") : "";
    return this.report({
      ...extra,
      kind,
      message: extra.message ?? message,
      backtrace: extra.backtrace ?? backtrace,
    });
  }

  private appendErrorLog(
    plugin: string,
    ts: string,
    kind: string,
    thread: string,
    location: string,
    message: string,
    reportPath: string,
  ): void {
    try {
      const dir = path.join(this.root, "logs", "plugins", plugin);
      fs.mkdirSync(dir, { recursive: true });
      const oneLine = message.split(/\s+/).filter(Boolean).join(" ").slice(0, 400);
      const line =
        `${ts} ERROR crash kind=${kind} thread=${thread} ` +
        `location=${location} message=${oneLine} report=${reportPath}\n`;
      fs.appendFileSync(path.join(dir, "error.log"), line, "utf8");
    } catch {
      // The structured report is the primary artifact; a summary failure is mute.
    }
  }
}
