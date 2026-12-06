import fs from "node:fs";
import path from "node:path";

/** `fs.existsSync` also accepts directories; the daemon candidates must be files. */
export function isFile(candidate: string): boolean {
  try {
    return fs.statSync(candidate).isFile();
  } catch {
    return false;
  }
}

/**
 * CMD-091: the packaged agent lives in `resources/agent.exe` next to the
 * daemon. A loose `<root>/agent.exe` is only a dev / legacy fallback.
 */
export function agentCandidates(root: string, appPath: string, resourcesPath: string): string[] {
  return [
    path.join(resourcesPath, "agent.exe"),
    path.join(root, "agent.exe"),
    path.resolve(appPath, "../core-agent/target/release/agent.exe"),
    path.resolve(appPath, "../core-agent/target/debug/agent.exe"),
    path.join(root, "resources", "agent.exe"),
  ];
}

export function resolveAgent(
  root: string,
  appPath: string,
  resourcesPath: string,
  configured = process.env.LUNAC_AGENT_EXE,
): string {
  if (configured) {
    return configured;
  }
  const candidates = agentCandidates(root, appPath, resourcesPath);
  return candidates.find(isFile) ?? candidates[0];
}

export function daemonCandidates(root: string, appPath: string, resourcesPath: string): string[] {
  return [
    path.join(root, "lunac-daemon.exe"),
    path.resolve(appPath, "../lunac-daemon/target/debug/lunac-daemon.exe"),
    path.resolve(appPath, "../lunac-daemon/target/release/lunac-daemon.exe"),
    path.join(resourcesPath, "lunac-daemon.exe"),
    path.join(root, "lunac-daemon"),
  ];
}

export function resolveDaemon(
  root: string,
  appPath: string,
  resourcesPath: string,
  configured = process.env.LUNAC_DAEMON_EXE,
): string {
  if (configured) {
    return configured;
  }
  const candidates = daemonCandidates(root, appPath, resourcesPath);
  return candidates.find(isFile) ?? candidates[1];
}

/**
 * The Rust daemon imports WebView2Loader.dll on Windows. A plain `cargo build`
 * leaves that DLL in the Flutter engine build directory, so prepend it for a
 * development run. Packaged builds ship the DLL next to the exe.
 */
export function daemonEnv(
  dataRoot: string,
  executable: string,
  appPath: string,
  baseEnv: NodeJS.ProcessEnv = process.env,
): NodeJS.ProcessEnv {
  const pathKey = Object.keys(baseEnv).find((key) => key.toUpperCase() === "PATH") ?? "PATH";
  const extra = [
    path.dirname(executable),
    path.resolve(appPath, "../lunac-daemon/target/debug"),
    path.resolve(appPath, "../mingw64/bin"),
  ];
  const inherited = baseEnv[pathKey] ?? "";
  return {
    ...baseEnv,
    LUNAC_DATA_DIR: dataRoot,
    [pathKey]: [...extra, inherited].filter((part) => part.length > 0).join(path.delimiter),
  };
}

/** Top-level CMD-091 buckets that must exist before the daemon starts. */
export const LAYOUT_DIRECTORIES = [
  "config",
  "state",
  path.join("extensions", "local"),
  path.join("extensions", "market"),
  "workspace",
  "cache",
] as const;

export interface LayoutMigrationReport {
  /** Files moved from `resources/<bucket>` to the top-level bucket. */
  moved: string[];
  /** Files left untouched because the destination already existed. */
  skipped: string[];
}

/**
 * Ensure the CMD-091 buckets exist and lift stray `resources/{cache,state}`
 * directories to the top level. Existing destination files always win: the
 * migration never overwrites user data.
 */
export function ensureDataLayout(root: string): LayoutMigrationReport {
  for (const relative of LAYOUT_DIRECTORIES) {
    fs.mkdirSync(path.join(root, relative), { recursive: true });
  }
  const report: LayoutMigrationReport = { moved: [], skipped: [] };
  for (const bucket of ["cache", "state"] as const) {
    migrateDirectory(
      root,
      path.join(root, "resources", bucket),
      path.join(root, bucket),
      report,
    );
  }
  return report;
}

function migrateDirectory(
  root: string,
  from: string,
  to: string,
  report: LayoutMigrationReport,
): void {
  let entries: fs.Dirent[];
  try {
    entries = fs.readdirSync(from, { withFileTypes: true });
  } catch {
    return;
  }
  for (const entry of entries) {
    const source = path.join(from, entry.name);
    const destination = path.join(to, entry.name);
    if (entry.isDirectory()) {
      migrateDirectory(root, source, destination, report);
      continue;
    }
    // Symlinks are deliberately left alone: following them could move files
    // from outside the install root.
    if (!entry.isFile()) {
      report.skipped.push(path.relative(root, source));
      continue;
    }
    if (fs.existsSync(destination)) {
      report.skipped.push(path.relative(root, source));
      continue;
    }
    fs.mkdirSync(to, { recursive: true });
    try {
      fs.renameSync(source, destination);
    } catch {
      fs.copyFileSync(source, destination);
      fs.unlinkSync(source);
    }
    report.moved.push(path.relative(root, source));
  }
  try {
    if (fs.readdirSync(from).length === 0) {
      fs.rmdirSync(from);
    }
  } catch {
    // A concurrent writer may have re-created the directory; leave it.
  }
}

export interface PendingExtension {
  id: string;
  name?: string;
  status?: string;
  source?: string;
}

/**
 * Read `<root>/config/plugins/pending-install.json` written by the installer
 * (Strategy 1). Never throws: a missing or corrupt file means "nothing queued".
 */
export function readPendingExtensions(root: string): PendingExtension[] {
  try {
    const raw = JSON.parse(
      fs.readFileSync(path.join(root, "config", "plugins", "pending-install.json"), "utf8"),
    ) as unknown;
    const items = Array.isArray(raw)
      ? raw
      : raw && typeof raw === "object" && Array.isArray((raw as { items?: unknown }).items)
        ? (raw as { items: unknown[] }).items
        : [];
    return items.filter((item): item is PendingExtension => {
      if (!item || typeof item !== "object") {
        return false;
      }
      const value = item as PendingExtension;
      return (
        typeof value.id === "string" &&
        value.id.length > 0 &&
        value.status !== "installed" &&
        value.status !== "dismissed"
      );
    });
  } catch {
    return [];
  }
}
