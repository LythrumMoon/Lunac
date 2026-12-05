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
    path.resolve(appPath, "../crates/lunac-core/target/debug"),
    path.resolve(appPath, "../mingw64/bin"),
  ];
  const inherited = baseEnv[pathKey] ?? "";
  return {
    ...baseEnv,
    LUNAC_DATA_DIR: dataRoot,
    [pathKey]: [...extra, inherited].filter((part) => part.length > 0).join(path.delimiter),
  };
}
