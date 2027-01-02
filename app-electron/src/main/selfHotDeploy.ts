/**
 * 内置零脚本热更新落盘引擎（替代外部 `scripts/hot-deploy.ps1` 硬依赖）。
 *
 * 纯 Node 原子写入：
 *   - 前端：`app-electron/dist/renderer` → `<lunacRoot>/cache/hot-renderer/v<stamp>/` + `current.json`（滚动保留最近 2 版）
 *   - 后端：`lunac-daemon/target/release/{lunac-daemon,lunac-audio,agent}.exe` → `<lunacRoot>/resources/*.staging` + `.staging.json`
 *   - 原生 sAPO：`lunac-apo.dll` + `lunac_apo_dsp.dll`（若已编译则同步至 `resources/`）
 *
 * 绝不强杀运行中的 `Lunac.exe` / `lunac-daemon.exe` / `lunac-audio.exe`。
 */

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

export interface NativeHotDeployOptions {
  sourceDir: string;
  lunacRoot: string;
  deployRenderer: boolean;
  deployDaemon: boolean;
  deployAudio?: boolean;
  onLog?: (line: string) => void;
}

export interface NativeHotDeployResult {
  ok: boolean;
  rendererVersion?: string;
  stagedFiles: string[];
  error?: string;
}

function sha256File(filePath: string): string {
  const hash = crypto.createHash("sha256");
  const data = fs.readFileSync(filePath);
  hash.update(data);
  return hash.digest("hex");
}

function writeJsonAtomic(filePath: string, payload: unknown): void {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  const tmp = `${filePath}.tmp`;
  // 无 BOM UTF-8
  fs.writeFileSync(tmp, `${JSON.stringify(payload, null, 2)}\n`, "utf8");
  fs.renameSync(tmp, filePath);
}

function copyFileAtomic(src: string, dst: string): void {
  fs.mkdirSync(path.dirname(dst), { recursive: true });
  const tmp = `${dst}.tmp`;
  fs.copyFileSync(src, tmp);
  fs.renameSync(tmp, dst);
}

function formatVersionStamp(now: Date): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  return `v${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(now.getDate())}-${pad(now.getHours())}${pad(now.getMinutes())}${pad(now.getSeconds())}`;
}

/** 滚动保留最新的 keepCount 个热切前端目录，自动清理更早历史目录。 */
export function pruneOldHotRenderers(hotRoot: string, currentVersion: string, keepCount = 2): number {
  let removed = 0;
  try {
    const entries = fs
      .readdirSync(hotRoot, { withFileTypes: true })
      .filter((d) => d.isDirectory() && d.name.startsWith("v"))
      .map((d) => {
        const full = path.join(hotRoot, d.name);
        const mtimeMs = (() => {
          try {
            return fs.statSync(full).mtimeMs;
          } catch {
            return 0;
          }
        })();
        return { name: d.name, full, mtimeMs };
      })
      .sort((a, b) => b.mtimeMs - a.mtimeMs);
    const keep = new Set<string>([currentVersion]);
    for (const item of entries) {
      if (keep.size < keepCount) {
        keep.add(item.name);
      }
    }
    for (const item of entries) {
      if (!keep.has(item.name)) {
        try {
          fs.rmSync(item.full, { recursive: true, force: true });
          removed += 1;
        } catch {
          // 忽略占用中的旧目录，下次热推会继续清扫
        }
      }
    }
  } catch {
    return 0;
  }
  return removed;
}

/**
 * 纯 Node 内置热更新落盘：无需调用任何 `.ps1` 脚本。
 */
export function deployBuiltArtifactsNative(opts: NativeHotDeployOptions): NativeHotDeployResult {
  const { sourceDir, lunacRoot, deployRenderer, deployDaemon } = opts;
  const log = opts.onLog ?? (() => {});
  const stagedFiles: string[] = [];
  let rendererVersion: string | undefined;

  try {
    if (!fs.existsSync(lunacRoot)) {
      return { ok: false, stagedFiles, error: `安装目录不存在：${lunacRoot}` };
    }

    if (deployRenderer) {
      const distRenderer = path.join(sourceDir, "app-electron", "dist", "renderer");
      const distIndex = path.join(distRenderer, "index.html");
      if (!fs.existsSync(distIndex) || fs.statSync(distIndex).size <= 0) {
        return { ok: false, stagedFiles, error: `缺少有效前端构建产物：${distIndex}` };
      }
      const now = new Date();
      const version = formatVersionStamp(now);
      const hotRoot = path.join(lunacRoot, "cache", "hot-renderer");
      const targetDir = path.join(hotRoot, version);
      fs.mkdirSync(targetDir, { recursive: true });
      fs.cpSync(distRenderer, targetDir, { recursive: true, force: true });
      writeJsonAtomic(path.join(hotRoot, "current.json"), {
        version,
        entry: `${version}/index.html`,
        builtAt: now.toISOString(),
      });
      const pruned = pruneOldHotRenderers(hotRoot, version, 2);
      rendererVersion = version;
      stagedFiles.push(`cache/hot-renderer/${version}`);
      log(`[native-deploy] 前端热切已就位：${version}${pruned > 0 ? `（清理旧版 ${pruned} 个）` : ""}`);
    }

    const resDir = path.join(lunacRoot, "resources");
    const relDir = path.join(sourceDir, "lunac-daemon", "target", "release");

    if (deployDaemon) {
      const daemonSrc = path.join(relDir, "lunac-daemon.exe");
      if (!fs.existsSync(daemonSrc) || fs.statSync(daemonSrc).size < 1024 * 1024) {
        return { ok: false, stagedFiles, error: `缺少有效后端产物：${daemonSrc}` };
      }
      const daemonStaging = path.join(resDir, "lunac-daemon.exe.staging");
      copyFileAtomic(daemonSrc, daemonStaging);
      const sha256 = sha256File(daemonStaging);
      writeJsonAtomic(`${daemonStaging}.json`, {
        name: "lunac-daemon.exe",
        size: fs.statSync(daemonStaging).size,
        sha256,
        stagedAt: new Date().toISOString(),
      });
      stagedFiles.push("resources/lunac-daemon.exe.staging");
      log(`[native-deploy] 后端已暂存：lunac-daemon.exe.staging (${sha256.slice(0, 12)})`);

      const agentSrc = path.join(relDir, "agent.exe");
      if (fs.existsSync(agentSrc) && fs.statSync(agentSrc).size > 1024 * 1024) {
        const agentDst = path.join(resDir, "agent.exe");
        try {
          copyFileAtomic(agentSrc, agentDst);
          stagedFiles.push("resources/agent.exe");
          log("[native-deploy] agent.exe 已原子更新");
        } catch {
          copyFileAtomic(agentSrc, `${agentDst}.staging`);
          stagedFiles.push("resources/agent.exe.staging");
          log("[native-deploy] agent.exe 正在运行，已暂存为 agent.exe.staging");
        }
      }
    }

    const wantAudio = opts.deployAudio ?? deployDaemon;
    if (wantAudio) {
      const audioSrc = path.join(relDir, "lunac-audio.exe");
      if (fs.existsSync(audioSrc) && fs.statSync(audioSrc).size > 1024 * 1024) {
        const audioInstalled = path.join(resDir, "lunac-audio.exe");
        const shouldStage =
          !fs.existsSync(audioInstalled) ||
          fs.statSync(audioSrc).mtimeMs > fs.statSync(audioInstalled).mtimeMs;
        if (shouldStage) {
          const audioStaging = path.join(resDir, "lunac-audio.exe.staging");
          copyFileAtomic(audioSrc, audioStaging);
          const sha256 = sha256File(audioStaging);
          writeJsonAtomic(`${audioStaging}.json`, {
            name: "lunac-audio.exe",
            size: fs.statSync(audioStaging).size,
            sha256,
            stagedAt: new Date().toISOString(),
          });
          stagedFiles.push("resources/lunac-audio.exe.staging");
          log(`[native-deploy] 音频引擎已暂存：lunac-audio.exe.staging (${sha256.slice(0, 12)})`);
        }
      }
      for (const apoFile of ["lunac-apo.dll", "lunac_apo_dsp.dll"]) {
        const src = path.join(relDir, apoFile);
        if (fs.existsSync(src)) {
          try {
            copyFileAtomic(src, path.join(resDir, apoFile));
            stagedFiles.push(`resources/${apoFile}`);
          } catch {
            // DLL 若已被系统 AudioDG 加载则跳过，不影响常规热推
          }
        }
      }
    }

    return { ok: true, rendererVersion, stagedFiles };
  } catch (error) {
    const msg = error instanceof Error ? error.message : String(error);
    return { ok: false, rendererVersion, stagedFiles, error: `内置热推落盘失败：${msg}` };
  }
}
