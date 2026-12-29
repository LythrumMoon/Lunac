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
 * D3: 独立音频引擎 `lunac-audio.exe` 的查找顺序（与 `daemonCandidates` 对称）。
 *
 * 安装态首选 `resources/lunac-audio.exe`（如 `D:\Lunac\resources\lunac-audio.exe`），
 * 开发态落回 `lunac-daemon/target/{release,debug}`，最后兜底无扩展名的类 Unix 产物。
 */
export function audioEngineCandidates(
  root: string,
  appPath: string,
  resourcesPath: string,
): string[] {
  return [
    path.join(resourcesPath, "lunac-audio.exe"),
    path.join(root, "lunac-audio.exe"),
    path.resolve(appPath, "../lunac-daemon/target/release/lunac-audio.exe"),
    path.resolve(appPath, "../lunac-daemon/target/debug/lunac-audio.exe"),
    path.join(resourcesPath, "lunac-audio"),
  ];
}

/**
 * D3: 解析音频引擎可执行文件。与 `resolveDaemon` 不同，找不到时返回 `null`
 * 而不是猜一个不存在的路径：旧安装盘在首次热更新落盘前必须能静默降级回
 * `lunac-daemon` 内置音频，绝不因为缺文件把启动打崩。
 */
export function resolveAudioEngine(
  root: string,
  appPath: string,
  resourcesPath: string,
  configured = process.env.LUNAC_AUDIO_EXE,
): string | null {
  if (configured && isFile(configured)) {
    return configured;
  }
  const candidates = audioEngineCandidates(root, appPath, resourcesPath);
  return candidates.find(isFile) ?? null;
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
    path.resolve(appPath, "../../toolchains/mingw64/bin"),
    path.resolve(appPath, "../mingw64/bin"),
  ];
  const inherited = baseEnv[pathKey] ?? "";
  return {
    ...baseEnv,
    LUNAC_DATA_DIR: dataRoot,
    [pathKey]: [...extra, inherited].filter((part) => part.length > 0).join(path.delimiter),
  };
}

/** Top-level R2 buckets and their nested taxonomy before the daemon starts. */
export const LAYOUT_DIRECTORIES = [
  "config",
  path.join("config", "app"),
  path.join("config", "ai"),
  path.join("config", "music"),
  path.join("config", "tuning"),
  path.join("config", "pet"),
  path.join("config", "plugins"),
  "state",
  path.join("state", "memory"),
  path.join("state", "checkpoints"),
  path.join("extensions", "local"),
  path.join("extensions", "market"),
  path.join("extensions", "downloads"),
  "workspace",
  path.join("workspace", "default"),
  path.join("workspace", "change-review"),
  path.join("workspace", "worktrees"),
  "cache",
  path.join("cache", "index"),
  path.join("cache", "media"),
  path.join("cache", "tool-outputs"),
  "logs",
  path.join("logs", "app"),
  path.join("logs", "plugins"),
  path.join("logs", "crashes"),
  path.join("data", "electron"),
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
  for (const bucket of ["cache", "state", "config", "extensions", "workspace", "logs"] as const) {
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
