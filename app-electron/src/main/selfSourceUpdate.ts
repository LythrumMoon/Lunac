import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { spawn } from "node:child_process";
import { deployBuiltArtifactsNative } from "./selfHotDeploy";

/**
 * 内置本地源码检测 + 自举一键热更新（包 2 的「自更新」扩展）。
 *
 * 这里只做三件事，全部是纯函数 + 受控 IO（文件系统 / 子进程经参数注入）：
 *   1. `detectSourceRepo()`   —— 按 已保存 → `LUNAC_SOURCE_DIR` → 外部提示（AI 助手
 *      当前/最近工作区） 的优先级探测源码仓库，并持久化到
 *      `<lunacRoot>/config/app/self-update.json`；纯用户环境（没有源码仓库）一律
 *      返回 `null`，零噪音、零开销。
 *   2. `inspectSourceUpdate()` —— 读 `git rev-parse --short HEAD` 与变更文件列表，
 *      与上次热推记录 / 工作树脏状态对比，判定变更层级
 *      （L1 前端免重启热切 / L2 后端空闲原子替换 / L3 需安全重启换壳）。
 *   3. `runSelfHotUpdate()`   —— **只由用户点击触发**，按最小层级编译 + 调
 *      `scripts/hot-deploy.ps1` 推送，过程中把阶段与尾部日志推给渲染层。
 *
 * §禁用 6.64：这里**不含**任何「文件一变就杀进程」的逻辑。热推只写
 * `cache/hot-renderer/` 与 `resources/lunac-daemon.exe.staging`，什么时候生效由
 * `HotUpdateCoordinator` 空闲分流决定；主进程改动只如实标注 `needsRestartForMain`。
 */

/** `<lunacRoot>/config/app/self-update.json`（相对路径）。 */
export const SELF_UPDATE_CONFIG_RELATIVE = path.join("config", "app", "self-update.json");

/** 源码仓库的三枚特征文件：同时存在才算「Lunac 源码仓库」。 */
export const SOURCE_MARKERS = [
  path.join("app-electron", "package.json"),
  path.join("lunac-daemon", "Cargo.toml"),
  path.join("scripts", "hot-deploy.ps1"),
] as const;

/**
 * 前端与热推脚本两枚硬特征：任何一枚缺失都不算源码仓库。
 *
 * 普通 GitHub 发行版用户根本没有 `scripts/hot-deploy.ps1`，因此绝不会被误判成
 * 开发源码仓——界面上的开发者热更新入口也就不会出现。
 */
export const REQUIRED_SOURCE_MARKERS = [
  path.join("app-electron", "package.json"),
] as const;

/** 后端清单的两个合法位置（仓库布局换代时也可能落在根目录），任一存在即可。 */
export const DAEMON_MANIFEST_MARKERS = [
  path.join("lunac-daemon", "Cargo.toml"),
  "Cargo.toml",
] as const;

/** 环境变量形式的源码目录提示（优先级低于已保存值）。 */
export const SOURCE_DIR_ENV = "LUNAC_SOURCE_DIR";

/** 应用下载源码的默认子目录名：`<lunacRoot>/core`。 */
export const DEFAULT_SOURCE_SUBDIR = "core";

/** 默认源码目录：`<lunacRoot>/core`。 */
export function defaultCoreSourceDir(lunacRoot: string): string {
  return path.join(lunacRoot, DEFAULT_SOURCE_SUBDIR);
}

/** 真实磁盘上的待重启 staging 产物（任一存在即说明有待生效的热更新）。 */
export function hasPendingRestartStaging(lunacRoot: string): boolean {
  return (
    isFileSafe(path.join(lunacRoot, "resources", "app.asar.staging")) ||
    isFileSafe(path.join(lunacRoot, "resources", "lunac-daemon.exe.staging")) ||
    // D4: 音频引擎的待替换产物同样算「有待生效的热更新」。
    isFileSafe(path.join(lunacRoot, "resources", "lunac-audio.exe.staging"))
  );
}

/** 子进程 PATH 里的工具链目录（存在才追加，不存在完全忽略）。 */
export const MINGW_TOOLCHAIN_DIR = "D:\\cc\\toolchains\\mingw64\\bin";

/** 统一共享 Cargo 编译缓存的环境变量名。 */
export const CARGO_TARGET_DIR_ENV = "CARGO_TARGET_DIR";

/** 后端产物相对源码仓的路径（`cargo build --release` 的输出）。 */
export const DAEMON_BINARY_RELATIVE = path.join("lunac-daemon", "target", "release", "lunac-daemon.exe");

/** 会影响后端产物的源码与嵌入资源文件（指纹式新鲜度判定的输入）。 */
const DAEMON_INPUT_SUFFIXES = [".rs", ".html", ".js", ".css", ".json"];
/** 已在 `normalizeRepoPath` 里转小写，这里必须同为小写。 */
const DAEMON_INPUT_BASENAMES = ["cargo.toml", "cargo.lock"];

/** 工作区提示最多向上回溯几层（`<repo>/app-electron/src` → `<repo>`）。 */
export const SOURCE_ANCESTOR_DEPTH = 4;

/** 阶段日志只保留尾部这么多行，避免一次长编译把 IPC 撑爆。 */
export const LOG_TAIL_LIMIT = 60;

/** 两次日志推送的最小间隔（毫秒），防止编译输出把渲染层刷满。 */
export const LOG_PUSH_INTERVAL_MS = 500;

export function describeError(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function isFileSafe(candidate: string): boolean {
  try {
    return fs.statSync(candidate).isFile();
  } catch {
    return false;
  }
}

function isDirectorySafe(candidate: string): boolean {
  try {
    return fs.statSync(candidate).isDirectory();
  } catch {
    return false;
  }
}

function asTrimmedString(value: unknown): string | null {
  if (typeof value !== "string") {
    return null;
  }
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

/* -------------------------------------------------------------------------- */
/* 持久化：config/app/self-update.json                                        */
/* -------------------------------------------------------------------------- */

export interface SelfUpdateConfig {
  /** 上次判定合法的源码仓库根目录；`null` = 尚未绑定。 */
  sourceDir: string | null;
  /** 上次热推成功的源码提交（`git rev-parse --short HEAD`）。 */
  lastDeployedCommit: string | null;
  /** 上次热推成功的时间（ISO 8601）。 */
  lastDeployedAt: string | null;
  /**
   * 上次热推成功时的工作树指纹（见 `computeWorktreeFingerprint`）。
   *
   * 只记提交号挡不住「源码仓里长期躺着未跟踪文件」：那种情况下 `dirty` 永远是
   * `true`，热推完还会反复提示「需要热更新」。指纹把「提交 + 每个脏文件的
   * 大小 / mtime」一起记下来，工作树没再动过就一律判定已是最新。
   * 旧 `self-update.json` 缺该字段时按 `null` 解析（向后兼容）。
   */
  lastDeployedFingerprint: string | null;
  /**
   * 上次与运行态对齐时的 Lunac 版本（安装发行版后自动本地对齐一次用）。
   * 旧 `self-update.json` 缺该字段时按 `null` 解析（向后兼容）。
   */
  lastAlignedVersion: string | null;
}

export const EMPTY_SELF_UPDATE_CONFIG: SelfUpdateConfig = {
  sourceDir: null,
  lastDeployedCommit: null,
  lastDeployedAt: null,
  lastDeployedFingerprint: null,
  lastAlignedVersion: null,
};

export function selfUpdateConfigPath(lunacRoot: string): string {
  return path.join(lunacRoot, SELF_UPDATE_CONFIG_RELATIVE);
}

/** 解析 `self-update.json`；任何畸形内容都退化成空配置，绝不抛。 */
export function parseSelfUpdateConfig(raw: string): SelfUpdateConfig {
  let decoded: unknown;
  try {
    decoded = JSON.parse(raw);
  } catch {
    return { ...EMPTY_SELF_UPDATE_CONFIG };
  }
  if (typeof decoded !== "object" || decoded === null) {
    return { ...EMPTY_SELF_UPDATE_CONFIG };
  }
  const record = decoded as Record<string, unknown>;
  return {
    sourceDir: asTrimmedString(record.sourceDir),
    lastDeployedCommit: asTrimmedString(record.lastDeployedCommit),
    lastDeployedAt: asTrimmedString(record.lastDeployedAt),
    lastDeployedFingerprint: asTrimmedString(record.lastDeployedFingerprint),
    lastAlignedVersion: asTrimmedString(record.lastAlignedVersion),
  };
}

export function readSelfUpdateConfig(lunacRoot: string): SelfUpdateConfig {
  try {
    return parseSelfUpdateConfig(fs.readFileSync(selfUpdateConfigPath(lunacRoot), "utf8"));
  } catch {
    return { ...EMPTY_SELF_UPDATE_CONFIG };
  }
}

/** 合并写入配置；写失败不影响调用方（纯用户环境的只读目录也照常返回）。 */
export function writeSelfUpdateConfig(
  lunacRoot: string,
  patch: Partial<SelfUpdateConfig>,
): SelfUpdateConfig {
  const next: SelfUpdateConfig = { ...readSelfUpdateConfig(lunacRoot), ...patch };
  try {
    const target = selfUpdateConfigPath(lunacRoot);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, `${JSON.stringify(next, null, 2)}\n`, "utf8");
  } catch {
    // 配置只是加速下次探测；写不下去不该让自更新整体失败。
  }
  return next;
}

/* -------------------------------------------------------------------------- */
/* 工作树指纹（「更新过一次就不再反复提示」的判定依据）                          */
/* -------------------------------------------------------------------------- */

/**
 * 工作树指纹：`sourceCommit` + 排序后的每个脏文件相对路径、`size` 与整数化
 * `mtime`（文件不存在记 `"deleted"`）一起做 SHA-256，取前 16 位 hex。
 *
 * 纯函数 + 确定性：同一份工作树（同一秒内的同一内容）永远得到同一个值；任何
 * 脏文件的增删改都会让它变。
 */
export function computeWorktreeFingerprint(
  sourceDir: string,
  sourceCommit: string | null,
  dirtyFiles: readonly string[],
): string {
  const hash = crypto.createHash("sha256");
  hash.update(sourceCommit ?? "");
  // 只把真实源码文件算进指纹：运行态垃圾（`.scratch/`、`*.db`、`node_modules/`…）
  // 不参与，否则指纹永远在变、界面永远提示需要热更新。
  for (const relative of filterTrackedSourceFiles(dirtyFiles).sort()) {
    let entry = "deleted";
    try {
      const stat = fs.statSync(path.join(sourceDir, relative));
      entry = `${stat.size}:${Math.trunc(stat.mtimeMs)}`;
    } catch {
      // 已删除 / 无法 stat 的条目：仍然进指纹，只是不再带大小与时间。
      entry = "deleted";
    }
    hash.update(`\n${relative}|${entry}`);
  }
  return hash.digest("hex").slice(0, 16);
}

/**
 * 本地源码对齐：把当前源码仓的提交 + 工作树指纹记为「已对齐」。
 *
 * 用于「安装新版发行版后自动对齐一次」：运行态刚被发行版覆盖，此时本地源码
 * 就是新的基线，写一次对齐记录即可让界面回到「已是最新」。
 */
export async function alignLocalSourceFingerprint(
  lunacRoot: string,
  sourceDir: string | null,
  options: {
    currentVersion?: string | null;
    runProcess?: RunProcess;
    env?: NodeJS.ProcessEnv;
  } = {},
): Promise<SelfUpdateConfig> {
  if (!sourceDir) {
    return readSelfUpdateConfig(lunacRoot);
  }
  const run = options.runProcess ?? defaultRunProcess;
  const env = options.env ?? process.env;
  const { sourceCommit, dirtyFiles } = await readWorktreeState(sourceDir, run, env);
  const fingerprint = computeWorktreeFingerprint(sourceDir, sourceCommit, dirtyFiles);
  return writeSelfUpdateConfig(lunacRoot, {
    sourceDir,
    lastDeployedCommit: sourceCommit,
    lastDeployedAt: new Date().toISOString(),
    lastDeployedFingerprint: fingerprint,
    lastAlignedVersion: asTrimmedString(options.currentVersion ?? null),
  });
}

/* -------------------------------------------------------------------------- */
/* 源码仓库探测                                                               */
/* -------------------------------------------------------------------------- */

/** 目录是否带齐特征文件（严格校验，任何一枚缺失都不算源码仓库）。 */
export function isSourceRepo(
  dir: string,
  exists: (candidate: string) => boolean = isFileSafe,
): boolean {
  if (!dir) {
    return false;
  }
  const hasRequired = REQUIRED_SOURCE_MARKERS.every((marker) => exists(path.join(dir, marker)));
  if (!hasRequired) {
    return false;
  }
  return DAEMON_MANIFEST_MARKERS.some((marker) => exists(path.join(dir, marker)));
}

/**
 * 从一个提示目录向上回溯，找到真正的仓库根。
 *
 * AI 助手传进来的往往是「当前工作区」，可能是 `<repo>` 本身，也可能是
 * `<repo>/app-electron/src/...` 这样的子目录。
 */
export function findSourceRoot(
  candidate: string,
  exists: (candidate: string) => boolean = isFileSafe,
  maxDepth: number = SOURCE_ANCESTOR_DEPTH,
): string | null {
  const hint = asTrimmedString(candidate);
  if (!hint) {
    return null;
  }
  let dir = path.resolve(hint);
  for (let depth = 0; depth <= maxDepth; depth += 1) {
    if (isSourceRepo(dir, exists)) {
      return dir;
    }
    const parent = path.dirname(dir);
    if (parent === dir) {
      return null;
    }
    dir = parent;
  }
  return null;
}

export interface DetectSourceRepoOptions {
  env?: NodeJS.ProcessEnv;
  exists?: (candidate: string) => boolean;
  /** 命中后是否落盘到 `self-update.json`（默认写）。 */
  persist?: boolean;
}

/**
 * 按优先级探测源码目录：已保存的 `sourceDir` → `LUNAC_SOURCE_DIR` → 外部提示。
 * 没有任何合法候选时返回 `null`（纯用户环境零噪音）。
 */
export function detectSourceRepo(
  lunacRoot: string,
  extraHints: readonly (string | null | undefined)[] = [],
  options: DetectSourceRepoOptions = {},
): string | null {
  const env = options.env ?? process.env;
  const exists = options.exists ?? isFileSafe;
  const config = readSelfUpdateConfig(lunacRoot);
  const candidates: Array<string | null | undefined> = [
    config.sourceDir,
    env[SOURCE_DIR_ENV],
    defaultCoreSourceDir(lunacRoot),
    ...extraHints,
  ];
  for (const candidate of candidates) {
    const resolved = findSourceRoot(asTrimmedString(candidate) ?? "", exists);
    if (!resolved) {
      continue;
    }
    if (options.persist !== false && resolved !== config.sourceDir) {
      writeSelfUpdateConfig(lunacRoot, { sourceDir: resolved });
    }
    return resolved;
  }
  return null;
}

/* -------------------------------------------------------------------------- */
/* 变更层级判定：L1 / L2 / L3                                                  */
/* -------------------------------------------------------------------------- */

export interface SelfUpdateTiers {
  /** L1：仅前端改动，免重启热切（`cache/hot-renderer`）。 */
  renderer: boolean;
  /** L2：后端改动，空闲原子替换 `lunac-daemon.exe`。 */
  daemon: boolean;
  /** L3：主进程 / preload 改动，需重启换壳（覆盖 `app.asar`）。 */
  main: boolean;
}

export const EMPTY_TIERS: SelfUpdateTiers = { renderer: false, daemon: false, main: false };

/* -------------------------------------------------------------------------- */
/* 构建 / 测试 / 运行态垃圾过滤（本地对齐只认真实源码）                          */
/* -------------------------------------------------------------------------- */

/**
 * 任一目录段命中即忽略：覆盖 Electron / Node / Flutter / Dart / Rust / Python /
 * Java / Go / C++ 生态的构建目录、测试产物目录与运行态目录。
 */
const IGNORED_ARTIFACT_DIRS: ReadonlySet<string> = new Set([
  "node_modules",
  "dist",
  "out",
  "release",
  "build",
  "target",
  ".dart_tool",
  ".gradle",
  ".idea",
  ".vscode",
  "__pycache__",
  ".pytest_cache",
  ".mypy_cache",
  ".venv",
  "venv",
  "coverage",
  "test-results",
  "playwright-report",
  ".next",
  ".nuxt",
  ".turbo",
  ".cache",
  "cache",
  "state",
  "logs",
  "tmp",
  "temp",
  ".scratch",
  "scratch",
  "deriveddata",
  "pods",
]);

/** 文件名后缀命中即忽略：二进制、数据库、日志、缓存与打包产物。 */
const IGNORED_ARTIFACT_SUFFIXES: readonly string[] = [
  ".db",
  ".db-wal",
  ".db-shm",
  ".sqlite",
  ".sqlite3",
  ".log",
  ".tmp",
  ".bak",
  ".pid",
  ".tsbuildinfo",
  ".pyc",
  ".pyo",
  ".class",
  ".o",
  ".obj",
  ".pdb",
  ".ilk",
  ".exp",
  ".lib",
  ".a",
  ".so",
  ".dll",
  ".exe",
  ".dmg",
  ".appimage",
  ".msi",
  ".nupkg",
  ".vsix",
  ".flutter-plugins",
  ".flutter-plugins-dependencies",
];

/**
 * 判断仓库相对路径是否属于构建 / 测试 / 运行态垃圾（大小写不敏感）。
 *
 * 这类文件在开发者机器上长期存在（`.scratch/`、`lunac-daemon/state/*.db`、
 * `node_modules/`…），一旦算进层级判定与工作树指纹，界面就会永远提示需要更新。
 */
export function isIgnoredArtifactPath(rawPath: string): boolean {
  const candidate = normalizeRepoPath(rawPath);
  if (!candidate) {
    return false;
  }
  const segments = candidate.split("/").filter((segment) => segment.length > 0);
  for (const segment of segments) {
    if (IGNORED_ARTIFACT_DIRS.has(segment)) {
      return true;
    }
  }
  const basename = segments[segments.length - 1] ?? "";
  return IGNORED_ARTIFACT_SUFFIXES.some((suffix) => basename.endsWith(suffix));
}

/** 前端渲染层产物来源（`npm run build` 的输入）。 */
const RENDERER_PREFIXES = ["app-electron/src/renderer/", "app-electron/index.html"];
/** 主进程 / preload 打进 `app.asar`，只能靠重启覆盖。 */
const MAIN_PREFIXES = ["app-electron/src/main/", "app-electron/src/preload/"];
/** 渲染层与主进程共用，两边都要重编。 */
const SHARED_PREFIXES = ["app-electron/src/shared/"];
/** 后端（Rust daemon）。 */
const DAEMON_PREFIXES = ["lunac-daemon/", "crates/", "tuning-engine/", "core-agent/"];

/**
 * D4：音频引擎（`lunac-audio.exe`）的输入前缀。
 *
 * 音频引擎是独立进程，热更新它必须重启音频链（断歌 / 重切声卡）。因此只有当变更
 * 真的落在这些前缀下时才重编 + 重推音频引擎；只改 `lunac-daemon/`、
 * `crates/lunac-pet/`、`core-agent/` 等非音频源码时一律不碰它。
 */
export const AUDIO_PREFIXES = [
  "crates/lunac-audio/",
  "tuning-engine/",
  "crates/lunac-core/src/music",
  "crates/lunac-core/src/tuning",
  "crates/lunac-core/src/global_audio",
];

function normalizeRepoPath(raw: string): string {
  const trimmed = raw.trim().replace(/\\/g, "/").replace(/^\.\//, "");
  return trimmed.toLowerCase();
}

function matchesPrefix(candidate: string, prefixes: readonly string[]): boolean {
  return prefixes.some(
    (prefix) => candidate === prefix.replace(/\/$/, "") || candidate.startsWith(prefix),
  );
}

/** `git status --porcelain` 的一行 → 仓库相对路径；解析不出来返回 `null`。 */
export function parsePorcelainPath(line: string): string | null {
  const raw = line.replace(/\r$/, "");
  if (raw.trim().length <= 3) {
    return null;
  }
  const candidate = raw.slice(3).trim();
  if (!candidate) {
    return null;
  }
  // 重命名条目是 `old -> new`，真正被改动的是后者。
  const arrow = candidate.lastIndexOf(" -> ");
  return arrow >= 0 ? candidate.slice(arrow + 4).trim() || null : candidate;
}

/** 变更文件列表 → 需要执行的最小层级集合。 */
export function classifySelfUpdateTiers(changedPaths: readonly string[]): SelfUpdateTiers {
  const tiers: SelfUpdateTiers = { ...EMPTY_TIERS };
  for (const raw of changedPaths) {
    const candidate = normalizeRepoPath(raw);
    if (!candidate || isIgnoredArtifactPath(candidate)) {
      continue;
    }
    if (matchesPrefix(candidate, DAEMON_PREFIXES)) {
      tiers.daemon = true;
    }
    if (matchesPrefix(candidate, MAIN_PREFIXES)) {
      tiers.main = true;
    }
    if (matchesPrefix(candidate, RENDERER_PREFIXES)) {
      tiers.renderer = true;
    }
    if (matchesPrefix(candidate, SHARED_PREFIXES)) {
      tiers.renderer = true;
      tiers.main = true;
    }
  }
  return tiers;
}

export function tiersAreEmpty(tiers: SelfUpdateTiers): boolean {
  return !tiers.renderer && !tiers.daemon && !tiers.main;
}

/**
 * D4：变更文件里是否含音频引擎源码（命中 `AUDIO_PREFIXES`）。
 *
 * 与 `classifySelfUpdateTiers` 同口径过滤构建 / 测试 / 运行态垃圾，但不改变
 * `SelfUpdateTiers` 的三层结构：音频引擎始终属于后端层，这里只回答「要不要重编
 * `lunac-audio.exe`」。
 */
export function audioTierChanged(changedPaths: readonly string[]): boolean {
  for (const raw of changedPaths) {
    const candidate = normalizeRepoPath(raw);
    if (!candidate || isIgnoredArtifactPath(candidate)) {
      continue;
    }
    if (matchesPrefix(candidate, AUDIO_PREFIXES)) {
      return true;
    }
  }
  return false;
}

/**
 * 只保留真实源码文件：既不是构建 / 测试 / 运行态垃圾，也确实落入
 * `renderer` / `daemon` / `main` 任一层级。脏判定与工作树指纹一律用它。
 */
export function filterTrackedSourceFiles(files: readonly string[]): string[] {
  return files.filter((file) => {
    if (!file || !file.trim()) {
      return false;
    }
    if (isIgnoredArtifactPath(file)) {
      return false;
    }
    return !tiersAreEmpty(classifySelfUpdateTiers([file]));
  });
}

/** 稳定层级编码（用于去重键与日志，不含任何界面文案）。 */
export function tierCodes(tiers: SelfUpdateTiers): string {
  const codes: string[] = [];
  if (tiers.renderer) {
    codes.push("renderer");
  }
  if (tiers.daemon) {
    codes.push("daemon");
  }
  if (tiers.main) {
    codes.push("main");
  }
  return codes.join("+");
}

/* -------------------------------------------------------------------------- */
/* 子进程                                                                     */
/* -------------------------------------------------------------------------- */

export interface ProcessResult {
  /** 退出码；`-1` 表示根本没跑起来（例如命令不存在）。 */
  code: number;
  tail: string[];
}

export interface RunProcessOptions {
  cwd: string;
  env?: NodeJS.ProcessEnv;
  /** `.cmd` 包装器（Windows 的 npm）必须走 shell 才能执行。 */
  shell?: boolean;
  onLine?: (line: string) => void;
  /**
   * 超时毫秒数：到点强制结束子进程并按 `code: -2` 返回。
   * 用于 `git fetch` 这类弱网 / 断网下会无限阻塞的网络操作。
   */
  timeoutMs?: number;
}

export type RunProcess = (
  command: string,
  args: readonly string[],
  options: RunProcessOptions,
) => Promise<ProcessResult>;

/** 默认实现：spawn + 逐行回调，stdout/stderr 合并成一条时间线。 */
export const defaultRunProcess: RunProcess = (command, args, options) =>
  new Promise<ProcessResult>((resolve) => {
    const tail: string[] = [];
    let settled = false;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const finish = (code: number) => {
      if (settled) {
        return;
      }
      settled = true;
      if (timer) {
        clearTimeout(timer);
        timer = null;
      }
      resolve({ code, tail });
    };
    const collect = (chunk: string) => {
      for (const raw of chunk.split(/\r?\n/)) {
        const line = raw.replace(/\s+$/, "");
        if (!line) {
          continue;
        }
        tail.push(line);
        while (tail.length > LOG_TAIL_LIMIT * 2) {
          tail.shift();
        }
        options.onLine?.(line);
      }
    };
    let child: ReturnType<typeof spawn>;
    try {
      child = spawn(command, [...args], {
        cwd: options.cwd,
        env: options.env,
        shell: options.shell === true,
        windowsHide: true,
      });
    } catch (error) {
      collect(describeError(error));
      finish(-1);
      return;
    }
    child.stdout?.setEncoding("utf8");
    child.stderr?.setEncoding("utf8");
    child.stdout?.on("data", (chunk: string) => collect(chunk));
    child.stderr?.on("data", (chunk: string) => collect(chunk));
    const timeoutMs = options.timeoutMs;
    if (typeof timeoutMs === "number" && Number.isFinite(timeoutMs) && timeoutMs > 0) {
      timer = setTimeout(() => {
        collect(`已超时（${timeoutMs}ms），结束子进程`);
        try {
          child.kill();
        } catch (error) {
          // allow-silent: 进程可能已自行退出，杀不掉也不影响超时结局。
          void error;
        }
        finish(-2);
      }, timeoutMs);
    }
    child.on("error", (error) => {
      collect(describeError(error));
      finish(-1);
    });
    child.on("close", (code) => finish(typeof code === "number" ? code : -1));
  });

/** Windows 上 `npm` 只有 `.cmd` 包装器，必须经 shell 启动。 */
export function npmCommand(
  platform: string = process.platform,
): { command: string; shell: boolean } {
  return platform === "win32"
    ? { command: "npm.cmd", shell: true }
    : { command: "npm", shell: false };
}

/**
 * 子进程环境：`D:\cc\toolchains\mingw64\bin` 存在时前置到 PATH（cargo/rustc 的
 * 链接器在这一层）；不存在则原样透传，绝不伪造 PATH。
 */
export function selfUpdateEnv(
  baseEnv: NodeJS.ProcessEnv = process.env,
  exists: (candidate: string) => boolean = isDirectorySafe,
  sourceDir: string | null = null,
): NodeJS.ProcessEnv {
  const pathKey = Object.keys(baseEnv).find((key) => key.toUpperCase() === "PATH") ?? "PATH";
  const extra = exists(MINGW_TOOLCHAIN_DIR) ? [MINGW_TOOLCHAIN_DIR] : [];
  const next: NodeJS.ProcessEnv = { ...baseEnv };
  if (extra.length > 0) {
    const inherited = baseEnv[pathKey] ?? "";
    next[pathKey] = [...extra, inherited].filter((part) => part.length > 0).join(path.delimiter);
  }
  // 统一共享 Cargo 编译缓存：用户没显式设置 `CARGO_TARGET_DIR` 时固定指到源码仓
  // 的 `lunac-daemon/target`，让外部 `hot-deploy.ps1` 与应用内热更新命中同一份增量缓存。
  if (sourceDir) {
    const alreadySet = Object.entries(next).some(
      ([key, value]) =>
        key.toUpperCase() === CARGO_TARGET_DIR_ENV &&
        typeof value === "string" &&
        value.trim().length > 0,
    );
    if (!alreadySet) {
      next[CARGO_TARGET_DIR_ENV] = path.join(sourceDir, "lunac-daemon", "target");
    }
  }
  return next;
}

/* -------------------------------------------------------------------------- */
/* 快照                                                                       */
/* -------------------------------------------------------------------------- */

export type SelfUpdatePhase =
  | "idle"
  | "inspecting"
  | "building-renderer"
  | "building-daemon"
  | "deploying"
  | "done"
  | "failed";

export interface SelfUpdateRunStatus {
  running: boolean;
  phase: SelfUpdatePhase;
  logTail: string[];
  lastError: string | null;
}

export interface SelfUpdateSnapshot {
  /** 是否探测到合法的本地源码仓库。 */
  found: boolean;
  sourceDir: string | null;
  /** 当前运行的 Lunac 版本（主进程 `app.getVersion()`）。 */
  currentVersion: string | null;
  sourceCommit: string | null;
  dirty: boolean;
  hasUpdate: boolean;
  tiers: SelfUpdateTiers;
  /** 机器可读摘要（`commit=… tiers=… update=…`），界面文案在渲染层拼。 */
  summary: string;
  running: boolean;
  phase: SelfUpdatePhase;
  logTail: string[];
  lastError: string | null;
  lastDeployedCommit: string | null;
  lastDeployedAt: string | null;
  changedFiles: string[];
  /** 默认源码目录：`<lunacRoot>/core`。 */
  defaultSourceDir: string | null;
  /** 磁盘上是否存在待重启生效的 staging 产物。 */
  pendingRestart: boolean;
  /** 上游领先本地的提交数。 */
  upstreamAhead: number;
  /** 本地领先上游的提交数。 */
  localAhead: number;
  /** 是否存在合并冲突风险：`(dirty || localAhead > 0) && upstreamAhead > 0`。 */
  hasConflictRisk: boolean;
  /**
   * 源码目录相对上游（GitHub）的状态（纯只读派生，不参与 `hasUpdate` 判定）：
   *   `offline`  fetch 失败 / 超时，只能用本地已知引用
   *   `diverged` 有冲突风险（本地脏或已领先，且上游也领先）
   *   `behind`   上游领先本地
   *   `ahead`    本地脏或领先上游
   *   `synced`   成功读取 rev-list 且两侧均为 0
   *   `unknown`  其余情况
   */
  upstreamState?:
    | "synced"
    | "behind"
    | "ahead"
    | "diverged"
    | "offline"
    | "unknown";
}

export function emptySelfUpdateSnapshot(
  overrides: Partial<SelfUpdateSnapshot> = {},
): SelfUpdateSnapshot {
  return {
    found: false,
    sourceDir: null,
    currentVersion: null,
    sourceCommit: null,
    dirty: false,
    hasUpdate: false,
    tiers: { ...EMPTY_TIERS },
    summary: "no-source",
    running: false,
    phase: "idle",
    logTail: [],
    lastError: null,
    lastDeployedCommit: null,
    lastDeployedAt: null,
    changedFiles: [],
    defaultSourceDir: null,
    pendingRestart: false,
    upstreamAhead: 0,
    localAhead: 0,
    hasConflictRisk: false,
    ...overrides,
  };
}

export function describeSelfUpdateSnapshot(
  snapshot: Pick<
    SelfUpdateSnapshot,
    "sourceCommit" | "lastDeployedCommit" | "dirty" | "tiers" | "hasUpdate"
  >,
): string {
  const parts = [`commit=${snapshot.sourceCommit ?? "unknown"}`];
  if (snapshot.lastDeployedCommit) {
    parts.push(`deployed=${snapshot.lastDeployedCommit}`);
  }
  if (snapshot.dirty) {
    parts.push("dirty");
  }
  parts.push(`tiers=${tierCodes(snapshot.tiers) || "none"}`);
  parts.push(`update=${snapshot.hasUpdate ? "yes" : "no"}`);
  return parts.join(" ");
}

export interface InspectSelfUpdateOptions {
  currentVersion?: string | null;
  runProcess?: RunProcess;
  /** 正在跑的热推状态（阶段 / 尾部日志 / 上次错误）。 */
  runStatus?: SelfUpdateRunStatus | null;
  env?: NodeJS.ProcessEnv;
  /** 是否先 `git fetch --quiet` 再统计领先/落后（失败/断网静默降级）。 */
  fetchUpstream?: boolean;
}

interface WorktreeState {
  sourceCommit: string | null;
  dirtyFiles: string[];
}

interface AheadBehind {
  localAhead: number;
  upstreamAhead: number;
  /** 上游侧数据可信：fetch 成功（或未要求 fetch）且 `rev-list` 成功。 */
  upstreamChecked: boolean;
  /** 要求了 `fetchUpstream` 但 `git fetch` 失败 / 超时（弱网、断网）。 */
  upstreamOffline: boolean;
}

function parseCount(raw: string): number {
  const value = Number.parseInt(raw.trim(), 10);
  return Number.isFinite(value) && value > 0 ? value : 0;
}

/** `git fetch` 的超时上限（毫秒）：弱网 / 断网下绝不能让界面一直等。 */
export const UPSTREAM_FETCH_TIMEOUT_MS = 5000;

/**
 * 由 fetch / rev-list 的结果推导源码目录的上游状态（纯函数，便于单测）。
 * 判定顺序固定：离线 → 分叉 → 落后 → 领先 → 一致 → 未知。
 */
export function deriveUpstreamState(input: {
  upstreamOffline: boolean;
  upstreamChecked: boolean;
  hasConflictRisk: boolean;
  localAhead: number;
  upstreamAhead: number;
  dirty: boolean;
}): NonNullable<SelfUpdateSnapshot["upstreamState"]> {
  if (input.upstreamOffline) {
    return "offline";
  }
  if (input.hasConflictRisk) {
    return "diverged";
  }
  if (input.upstreamAhead > 0) {
    return "behind";
  }
  if (input.localAhead > 0 || input.dirty) {
    return "ahead";
  }
  if (input.upstreamChecked) {
    return "synced";
  }
  return "unknown";
}

/**
 * 读取本地与上游分支的领先/落后提交数。
 * 没有上游分支或 git 返回非 0 时返回 0/0（不视为错误）。
 */
async function readAheadBehind(
  sourceDir: string,
  run: RunProcess,
  env: NodeJS.ProcessEnv,
  fetchUpstream: boolean,
): Promise<AheadBehind> {
  const git = (args: string[], timeoutMs?: number) =>
    run("git", args, timeoutMs ? { cwd: sourceDir, env, timeoutMs } : { cwd: sourceDir, env });
  let upstreamOffline = false;
  if (fetchUpstream) {
    // 断网 / 超时都属于常见情况：fetch 失败优雅降级为当前已知状态。
    // allow-silent: fetch 非 0 时继续用本地已有的 remote 引用统计。
    const fetched = await git(["fetch", "--quiet"], UPSTREAM_FETCH_TIMEOUT_MS);
    upstreamOffline = fetched.code !== 0;
  }
  const counts = await git(["rev-list", "--left-right", "--count", "HEAD...@{u}"]);
  if (counts.code !== 0) {
    return { localAhead: 0, upstreamAhead: 0, upstreamChecked: false, upstreamOffline };
  }
  const line = counts.tail.join(" ").trim();
  // `git rev-list --left-right --count HEAD...@{u}` 输出 `<left>\t<right>`：
  // 左侧是 HEAD 独有（本地领先），右侧是上游独有（上游领先）。
  const [left, right] = line.split(/\s+/);
  return {
    localAhead: parseCount(left ?? ""),
    upstreamAhead: parseCount(right ?? ""),
    upstreamChecked: !upstreamOffline,
    upstreamOffline,
  };
}

/** 读源码仓库当前的提交与脏文件列表（只跑 `rev-parse` + `status` 两条 git）。 */
async function readWorktreeState(
  sourceDir: string,
  run: RunProcess,
  env: NodeJS.ProcessEnv,
): Promise<WorktreeState> {
  const git = (args: string[]) => run("git", args, { cwd: sourceDir, env });
  const head = await git(["rev-parse", "--short", "HEAD"]);
  const sourceCommit = head.code === 0 ? head.tail.join("").trim() || null : null;
  const status = await git(["status", "--porcelain", "--untracked-files=all"]);
  const dirtyFiles =
    status.code === 0
      ? status.tail
          .map((line) => parsePorcelainPath(line))
          .filter((entry): entry is string => entry !== null)
      : [];
  return { sourceCommit, dirtyFiles };
}

/**
 * 读取源码仓库当前状态并判定变更层级。
 *
 * `hasUpdate` 的口径：**有可热推的层级** 且（工作树脏 或 提交与上次热推记录不同）；
 * 但若当前工作树指纹与上次热推落盘的指纹完全一致（源码与刚部署的产物一字不差），
 * 无论脏不脏都判定为已是最新——这是「更新过一次后还反复提示」的根治口径。
 * 纯文档/脚本改动（不落任何层级）不算更新，避免反复弹窗骚扰。
 */
export async function inspectSourceUpdate(
  lunacRoot: string,
  sourceDir: string | null,
  options: InspectSelfUpdateOptions = {},
): Promise<SelfUpdateSnapshot> {
  const run = options.runProcess ?? defaultRunProcess;
  const runStatus = options.runStatus ?? null;
  const config = readSelfUpdateConfig(lunacRoot);
  const defaultSourceDir = defaultCoreSourceDir(lunacRoot);
  const pendingRestart = hasPendingRestartStaging(lunacRoot);
  const snapshot = emptySelfUpdateSnapshot({
    found: Boolean(sourceDir),
    sourceDir,
    currentVersion: options.currentVersion ?? null,
    running: runStatus?.running ?? false,
    phase: runStatus?.phase ?? "idle",
    logTail: [...(runStatus?.logTail ?? [])],
    lastError: runStatus?.lastError ?? null,
    lastDeployedCommit: config.lastDeployedCommit,
    lastDeployedAt: config.lastDeployedAt,
    defaultSourceDir,
    pendingRestart,
  });
  if (!sourceDir) {
    return snapshot;
  }
  const env = options.env ?? process.env;
  const git = (args: string[]) => run("git", args, { cwd: sourceDir, env });

  const { sourceCommit, dirtyFiles } = await readWorktreeState(sourceDir, run, env);
  // 只认真实源码脏文件：构建 / 测试 / 运行态垃圾不参与脏判定与指纹。
  const trackedDirtyFiles = filterTrackedSourceFiles(dirtyFiles);
  const dirty = trackedDirtyFiles.length > 0;
  const fingerprint = computeWorktreeFingerprint(sourceDir, sourceCommit, dirtyFiles);

  let changedFiles = [...trackedDirtyFiles];
  if (sourceCommit && sourceCommit !== config.lastDeployedCommit) {
    const diff = config.lastDeployedCommit
      ? await git(["diff", "--name-only", `${config.lastDeployedCommit}..HEAD`])
      : await git(["show", "--name-only", "--pretty=format:"]);
    if (diff.code === 0) {
      const committed = diff.tail
        .map((line) => line.trim())
        .filter((line) => line.length > 0);
      changedFiles = [...new Set([...committed, ...trackedDirtyFiles])];
    }
  }

  const tiers = classifySelfUpdateTiers(changedFiles);
  const commitChanged = Boolean(sourceCommit) && sourceCommit !== config.lastDeployedCommit;
  const deployedWorktree = Boolean(config.lastDeployedFingerprint) &&
    fingerprint === config.lastDeployedFingerprint;
  // 纯本地对齐口径：只看本地源码与已对齐记录，绝不掺杂 upstreamAhead。
  const hasUpdate = !deployedWorktree && !tiersAreEmpty(tiers) && (dirty || commitChanged);
  const { localAhead, upstreamAhead, upstreamChecked, upstreamOffline } = await readAheadBehind(
    sourceDir,
    run,
    env,
    options.fetchUpstream === true,
  );
  const hasConflictRisk = (dirty || localAhead > 0) && upstreamAhead > 0;
  // 上游状态只作展示：`hasUpdate` 仍严格走上面的纯本地对齐口径。
  const upstreamState = deriveUpstreamState({
    upstreamOffline,
    upstreamChecked,
    hasConflictRisk,
    localAhead,
    upstreamAhead,
    dirty,
  });
  return {
    ...snapshot,
    sourceCommit,
    dirty,
    hasUpdate,
    tiers,
    changedFiles,
    pendingRestart: hasPendingRestartStaging(lunacRoot),
    localAhead,
    upstreamAhead,
    hasConflictRisk,
    upstreamState,
    summary: describeSelfUpdateSnapshot({ sourceCommit, lastDeployedCommit: config.lastDeployedCommit, dirty, tiers, hasUpdate }),
  };
}

/* -------------------------------------------------------------------------- */
/* 源码拉取 / 上游同步与冲突治理                                               */
/* -------------------------------------------------------------------------- */

/** 上游仓库主源与国内多镜像回退池。 */
export const UPSTREAM_REPO_PRIMARY = "https://github.com/LythrumMoon/Lunac.git";
export const UPSTREAM_REPO_MIRROR =
  "https://ghfast.top/https://github.com/LythrumMoon/Lunac.git";
export const UPSTREAM_REPO_MIRRORS = [
  UPSTREAM_REPO_PRIMARY,
  "https://ghfast.top/https://github.com/LythrumMoon/Lunac.git",
  "https://gh-proxy.com/https://github.com/LythrumMoon/Lunac.git",
  "https://mirror.ghproxy.com/https://github.com/LythrumMoon/Lunac.git",
] as const;

export interface DownloadSourceRepoOptions {
  runProcess?: RunProcess;
  env?: NodeJS.ProcessEnv;
  onProgress?: (line: string) => void;
}

export interface DownloadSourceRepoResult {
  ok: boolean;
  sourceDir: string;
  error?: string;
}

/** 拉取源码仓库到 `targetDir`（默认 `<lunacRoot>/core`），支持国内多镜像自动回退。 */
export async function downloadSourceRepo(
  lunacRoot: string,
  targetDir?: string | null,
  options: DownloadSourceRepoOptions = {},
): Promise<DownloadSourceRepoResult> {
  const dest = targetDir?.trim() || defaultCoreSourceDir(lunacRoot);
  if (isSourceRepo(dest)) {
    writeSelfUpdateConfig(lunacRoot, { sourceDir: dest });
    return { ok: true, sourceDir: dest };
  }
  const run = options.runProcess ?? defaultRunProcess;
  const env = {
    ...(options.env ?? process.env),
    GIT_TERMINAL_PROMPT: "0",
  };
  const errors: string[] = [];
  for (const url of UPSTREAM_REPO_MIRRORS) {
    options.onProgress?.(`[source-download] trying ${url}`);
    const result = await run(
      "git",
      ["-c", "http.postBuffer=524288000", "clone", "--depth=1", url, dest],
      {
        cwd: lunacRoot,
        env,
        onLine: options.onProgress,
      },
    );
    if (result.code === 0 && isSourceRepo(dest)) {
      writeSelfUpdateConfig(lunacRoot, { sourceDir: dest });
      return { ok: true, sourceDir: dest };
    }
    const tail = result.tail.join(" ").trim();
    errors.push(`${url} -> code=${result.code}${tail ? ` ${tail}` : ""}`);
    try {
      if (fs.existsSync(dest) && !isSourceRepo(dest)) {
        fs.rmSync(dest, { recursive: true, force: true });
      }
    } catch (error) {
      void error;
    }
  }
  return { ok: false, sourceDir: dest, error: `源码拉取失败（已尝试主源与多国内镜像）：${errors.join(" | ")}` };
}

export type SyncSourceStrategy = "merge" | "local-only" | "reset-upstream";

export interface SyncSourceOptions {
  runProcess?: RunProcess;
  env?: NodeJS.ProcessEnv;
}

export interface SyncSourceResult {
  ok: boolean;
  backupBranch?: string;
  error?: string;
}

function backupBranchName(now: Date): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  return `backup/local-${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(now.getDate())}-${pad(
    now.getHours(),
  )}${pad(now.getMinutes())}${pad(now.getSeconds())}`;
}

/**
 * 按策略把本地源码仓库与上游同步：
 * - `local-only`：不拉上游，直接成功；
 * - `merge`：脏工作区自动 stash，`pull --rebase`，冲突时 abort 并恢复 stash，保留备份分支；
 * - `reset-upstream`：备份后硬重置到上游（缺上游时回退 `origin/main`）。
 */
export async function syncSourceWithStrategy(
  _lunacRoot: string,
  sourceDir: string,
  strategy: SyncSourceStrategy,
  options: SyncSourceOptions = {},
): Promise<SyncSourceResult> {
  if (strategy === "local-only") {
    return { ok: true };
  }
  const run = options.runProcess ?? defaultRunProcess;
  const env = options.env ?? process.env;
  const git = (args: string[]) => run("git", args, { cwd: sourceDir, env });

  const { dirtyFiles } = await readWorktreeState(sourceDir, run, env);
  const { localAhead } = await readAheadBehind(sourceDir, run, env, false);
  let backupBranch: string | undefined;
  if (dirtyFiles.length > 0 || localAhead > 0) {
    backupBranch = backupBranchName(new Date());
    const branch = await git(["branch", backupBranch]);
    if (branch.code !== 0) {
      return {
        ok: false,
        error: `创建备份分支失败：${branch.tail.join(" ").trim() || `code=${branch.code}`}`,
      };
    }
  }

  if (strategy === "reset-upstream") {
    await git(["fetch", "--quiet"]);
    const reset = await git(["reset", "--hard", "@{u}"]);
    if (reset.code !== 0) {
      const fallback = await git(["reset", "--hard", "origin/main"]);
      if (fallback.code !== 0) {
        return {
          ok: false,
          backupBranch,
          error: `重置到上游失败：${fallback.tail.join(" ").trim() || `code=${fallback.code}`}`,
        };
      }
    }
    return { ok: true, backupBranch };
  }

  // strategy === "merge"
  const stashed = dirtyFiles.length > 0;
  if (stashed) {
    const stash = await git(["stash", "push", "-u", "-m", "lunac-auto-sync"]);
    if (stash.code !== 0) {
      return {
        ok: false,
        backupBranch,
        error: `暂存本地改动失败：${stash.tail.join(" ").trim() || `code=${stash.code}`}`,
      };
    }
  }
  const pull = await git(["pull", "--rebase"]);
  if (pull.code !== 0) {
    await git(["rebase", "--abort"]);
    if (stashed) {
      await git(["stash", "pop"]);
    }
    return {
      ok: false,
      backupBranch,
      error: `与上游存在合并冲突，已自动中止并保留备份分支 ${backupBranch ?? "(无)"}`,
    };
  }
  if (stashed) {
    const pop = await git(["stash", "pop"]);
    if (pop.code !== 0) {
      return {
        ok: false,
        backupBranch,
        error: `上游已同步，但恢复本地改动（stash pop）发生冲突，备份分支 ${backupBranch ?? "(无)"} 已保留`,
      };
    }
  }
  return { ok: true, backupBranch };
}

/* -------------------------------------------------------------------------- */
/* 一键编译 + 热推（只由用户点击触发）                                          */
/* -------------------------------------------------------------------------- */

export interface SelfUpdateRunOptions {
  runProcess?: RunProcess;
  currentVersion?: string | null;
  env?: NodeJS.ProcessEnv;
  /** 每个阶段 / 日志尾巴变化都会回调一次（主进程据此广播 IPC）。 */
  onStatus?: (snapshot: SelfUpdateSnapshot) => void;
  now?: () => Date;
}

function isDaemonInput(relative: string): boolean {
  const normalized = normalizeRepoPath(relative);
  if (!normalized) {
    return false;
  }
  const base = path.posix.basename(normalized);
  return (
    DAEMON_INPUT_BASENAMES.includes(base) ||
    DAEMON_INPUT_SUFFIXES.some((suffix) => normalized.endsWith(suffix))
  );
}

/**
 * 后端产物是否已新于本轮变更中所有后端源文件。
 *
 * 只当 `lunac-daemon/target/release/lunac-daemon.exe` 存在且 mtime 晚于（严格大于）
 * 每个涉及后端的 `.rs` / `Cargo.toml` / `Cargo.lock` 时才返回 `true`：外部
 * `hot-deploy.ps1` 刚编过一次时，应用内热推就不必再白等一遍 `cargo build`。
 */
export function daemonArtifactIsFresh(
  sourceDir: string,
  changedFiles: readonly string[],
): boolean {
  let artifactMs: number;
  try {
    const stat = fs.statSync(path.join(sourceDir, DAEMON_BINARY_RELATIVE));
    if (!stat.isFile()) {
      return false;
    }
    artifactMs = stat.mtimeMs;
  } catch {
    return false;
  }
  for (const relative of changedFiles) {
    if (!isDaemonInput(relative)) {
      continue;
    }
    let inputMs: number;
    try {
      inputMs = fs.statSync(path.join(sourceDir, relative)).mtimeMs;
    } catch {
      // 已删除的后端源文件不可能比产物更新，跳过。
      continue;
    }
    if (inputMs >= artifactMs) {
      return false;
    }
  }
  return true;
}

export interface SelfUpdateRunReceipt {
  ok: boolean;
  /** L3：主进程 / preload 改动已打进新的 `app.asar` 才生效，需重启换壳。 */
  needsRestartForMain: boolean;
  tiers: SelfUpdateTiers;
  snapshot: SelfUpdateSnapshot;
  lastError: string | null;
}

/**
 * 执行最小化的自举热更新。
 *
 * 只要前端 / 后端产物更新，**不重启、不强杀**：后端交给 staging + 空闲原子替换，
 * 前端交给 `cache/hot-renderer` + `HotUpdateCoordinator`。主进程改动无法热替换，
 * 回执里如实标注 `needsRestartForMain`。
 */
export async function runSelfHotUpdate(
  lunacRoot: string,
  sourceDir: string | null,
  options: SelfUpdateRunOptions = {},
): Promise<SelfUpdateRunReceipt> {
  const run = options.runProcess ?? defaultRunProcess;
  const env = selfUpdateEnv(options.env ?? process.env, isDirectorySafe, sourceDir);
  const logTail: string[] = [];
  let lastPush = 0;
  const clock = options.now ?? (() => new Date());

  let snapshot = await inspectSourceUpdate(lunacRoot, sourceDir, {
    runProcess: run,
    currentVersion: options.currentVersion,
    env: options.env,
  });

  const report = (patch: Partial<SelfUpdateSnapshot>): void => {
    snapshot = { ...snapshot, ...patch };
    options.onStatus?.(snapshot);
  };

  const pushLine = (line: string): void => {
    logTail.push(line);
    while (logTail.length > LOG_TAIL_LIMIT) {
      logTail.shift();
    }
    const stamp = clock().getTime();
    if (stamp - lastPush >= LOG_PUSH_INTERVAL_MS) {
      lastPush = stamp;
      report({ logTail: [...logTail] });
    }
  };

  const failed = (message: string): SelfUpdateRunReceipt => {
    report({ running: false, phase: "failed", lastError: message, logTail: [...logTail] });
    return {
      ok: false,
      needsRestartForMain: false,
      tiers: snapshot.tiers,
      snapshot,
      lastError: message,
    };
  };

  if (!snapshot.sourceDir) {
    return failed("no-source");
  }
  if (!snapshot.hasUpdate) {
    report({ running: false, phase: "idle", logTail: [...logTail] });
    return {
      ok: true,
      needsRestartForMain: false,
      tiers: snapshot.tiers,
      snapshot,
      lastError: null,
    };
  }

  const resolvedDir = snapshot.sourceDir;
  const tiers = snapshot.tiers;
  const buildRenderer = tiers.renderer || tiers.main;

  const step = async (
    phase: SelfUpdatePhase,
    command: string,
    args: readonly string[],
    cwd: string,
    shell = false,
  ): Promise<string | null> => {
    report({ running: true, phase, lastError: null, logTail: [...logTail] });
    pushLine(`> ${command} ${args.join(" ")}`);
    const result = await run(command, args, { cwd, env, shell, onLine: pushLine });
    if (result.code !== 0) {
      return `${phase} failed (exit ${result.code})`;
    }
    return null;
  };

  report({ running: true, phase: "inspecting", logTail: [...logTail] });

  if (buildRenderer) {
    const npm = npmCommand();
    const failure = await step(
      "building-renderer",
      npm.command,
      ["run", "build"],
      path.join(resolvedDir, "app-electron"),
      npm.shell,
    );
    if (failure) {
      return failed(failure);
    }
  }

  if (tiers.daemon) {
    if (daemonArtifactIsFresh(resolvedDir, snapshot.changedFiles)) {
      // 产物已经晚于所有后端源码：直接推送，不白白重跑一次 cargo build。
      report({ running: true, phase: "building-daemon", logTail: [...logTail] });
      pushLine("> skip cargo build (artifact newer than backend sources)");
      report({ logTail: [...logTail] });
    } else {
      const failure = await step(
        "building-daemon",
        "cargo",
        ["build", "--release", "-j", "1"],
        path.join(resolvedDir, "lunac-daemon"),
      );
      if (failure) {
        return failed(failure);
      }
    }
  }

  // D4：音频引擎分层 —— 只有命中 AUDIO_PREFIXES 才重编 `lunac-audio.exe`（与 daemon
  // 共用 `CARGO_TARGET_DIR`）；落盘的 `resources/lunac-audio.exe.staging` + `.staging.json`
  // 由随后的 `scripts/hot-deploy.ps1` 写出（它只在新产物比已安装的新、或安装目录还
  // 没有 lunac-audio.exe 时才写 staging）。非音频改动因此完全不碰音频引擎。
  if (audioTierChanged(snapshot.changedFiles)) {
    const audioManifest = path.join(resolvedDir, "crates", "lunac-audio", "Cargo.toml");
    if (isFileSafe(audioManifest)) {
      const failure = await step(
        "building-daemon",
        "cargo",
        ["build", "--manifest-path", audioManifest, "--release", "-j", "1"],
        path.join(resolvedDir, "crates", "lunac-audio"),
      );
      if (failure) {
        return failed(failure);
      }
    } else {
      pushLine(`skip audio build (missing ${audioManifest})`);
      report({ logTail: [...logTail] });
    }
  }

  // 内置纯 Node 原子热推（彻底摆脱外部 scripts/hot-deploy.ps1 依赖）。
  report({ running: true, phase: "deploying", logTail: [...logTail] });
  const nativeDeploy = deployBuiltArtifactsNative({
    sourceDir: resolvedDir,
    lunacRoot,
    deployRenderer: buildRenderer,
    deployDaemon: tiers.daemon,
    deployAudio: audioTierChanged(snapshot.changedFiles) || tiers.daemon,
    onLog: (line) => {
      pushLine(line);
      report({ logTail: [...logTail] });
    },
  });
  if (!nativeDeploy.ok) {
    return failed(nativeDeploy.error ?? "native deploy failed");
  }

  const deployedAt = clock().toISOString();
  // 部署结束前按磁盘最终状态重算一次指纹：下一次自检才能判定「已是最新」。
  const deployed = await readWorktreeState(resolvedDir, run, env);
  const lastDeployedCommit = deployed.sourceCommit ?? snapshot.sourceCommit;
  const lastDeployedFingerprint = computeWorktreeFingerprint(
    resolvedDir,
    lastDeployedCommit,
    deployed.dirtyFiles,
  );
  writeSelfUpdateConfig(lunacRoot, {
    sourceDir: resolvedDir,
    lastDeployedCommit,
    lastDeployedFingerprint,
    lastDeployedAt: deployedAt,
  });
  report({
    running: false,
    phase: "done",
    hasUpdate: false,
    dirty: false,
    changedFiles: [],
    lastError: null,
    lastDeployedCommit,
    lastDeployedAt: deployedAt,
    logTail: [...logTail],
    summary: describeSelfUpdateSnapshot({
      sourceCommit: lastDeployedCommit,
      lastDeployedCommit,
      dirty: false,
      tiers,
      hasUpdate: false,
    }),
  });
  return {
    ok: true,
    needsRestartForMain: tiers.main,
    tiers,
    snapshot,
    lastError: null,
  };
}

/* -------------------------------------------------------------------------- */
/* 热更新后的自动重启                                                          */
/* -------------------------------------------------------------------------- */

/** 自动重启前的提示文案（日志尾巴 / 渲染层共用这一句）。 */
export const SELF_UPDATE_RELAUNCH_NOTICE = "热更新完成，正在自动重启 Lunac…";

/** 重启前留多久给渲染层把提示画出来（毫秒）。 */
export const SELF_UPDATE_RELAUNCH_DELAY_MS = 600;

export interface SelfUpdateRelaunchDeps {
  /** 真正重启进程（主进程传 `app.relaunch`）。 */
  relaunch: () => void;
  /** 退出当前进程（主进程传 `app.exit`）。 */
  exit: (code: number) => void;
  /** 冒烟 / 测试模式：只走延时与提示，不真的重启。 */
  dryRun?: boolean;
  delayMs?: number;
  /** 可注入的等待实现（测试用，默认 `setTimeout`）。 */
  wait?: (ms: number) => Promise<void>;
  /** 退出前的收尾（主进程用来置 `quitting` 并停掉旧的 daemon）。 */
  onBeforeExit?: () => void;
}

/**
 * 热更新成功后的自动重启。
 *
 * 只有 `receipt.ok === true` 才会重启；先等 `delayMs` 让渲染层把「正在自动重启」
 * 提示画出来（§禁用 6.64：绝不静默重启），再 `relaunch()` + `exit(0)`。
 * 返回是否真的执行了重启（未成功 / `dryRun` 都返回 `false`）。
 */
export async function relaunchAfterSelfUpdate(
  receipt: Pick<SelfUpdateRunReceipt, "ok">,
  deps: SelfUpdateRelaunchDeps,
): Promise<boolean> {
  if (!receipt.ok) {
    return false;
  }
  const wait = deps.wait ?? ((ms: number) => new Promise<void>((resolve) => {
    const timer = setTimeout(resolve, ms);
    timer.unref?.();
  }));
  await wait(deps.delayMs ?? SELF_UPDATE_RELAUNCH_DELAY_MS);
  if (deps.dryRun) {
    return false;
  }
  deps.onBeforeExit?.();
  deps.relaunch();
  deps.exit(0);
  return true;
}
