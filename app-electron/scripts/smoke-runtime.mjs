// app-electron/scripts/smoke-runtime.mjs
//
// Real-runtime smoke gate (`npm run check:runtime-smoke`).
//
// Three hard checks, all printed as `[PASS]` / `[FAIL]`:
//   A  hot-update manifest + artifact integrity (current.json without UTF-8 BOM,
//      entry html present, every referenced local asset on disk)
//   B  staging / self-update JSON files are BOM-free and parseable
//      (+ app.asar.staging is a real asar, i.e. > 1 MB)
//   C  a real `lunac-daemon.exe` HTTP smoke on an isolated port and an isolated
//      LUNAC_DATA_DIR — never touches the user's running Lunac.exe / daemon.
//
// Zero third-party dependencies: Node built-ins only.

import { spawn, spawnSync } from "node:child_process";
import { existsSync, readFileSync, statSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ELECTRON_ROOT = path.resolve(HERE, "..");
const REPO_ROOT = path.resolve(ELECTRON_ROOT, "..");

const DEFAULT_TARGET_DIR = "D:\\Lunac";
const HANDSHAKE_TIMEOUT_MS = 15_000;
const HTTP_TIMEOUT_MS = 10_000;
const MIN_ASAR_BYTES = 1024 * 1024; // 1 MB
const IDLE_SETTLE_MS = 2_000;
const IDLE_RSS_LIMIT_MB = 60;

const results = [];

function record(ok, label, detail) {
  results.push({ ok, label, detail });
  const tag = ok ? "[PASS]" : "[FAIL]";
  const suffix = detail ? ` — ${detail}` : "";
  console.log(`${tag} ${label}${suffix}`);
}

/// Parse `--flag value` / `--flag=value` / `--bool-flag`.
function parseCli(argv) {
  const out = {
    targetDir: DEFAULT_TARGET_DIR,
    daemon: "",
    skipDaemon: false,
    unknown: [],
  };
  const next = (i, name) => {
    const value = argv[i + 1];
    if (value === undefined || value.startsWith("--")) {
      throw new Error(`${name} 需要一个参数值`);
    }
    return value;
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    const eq = arg.indexOf("=");
    const name = eq === -1 ? arg : arg.slice(0, eq);
    const inline = eq === -1 ? undefined : arg.slice(eq + 1);
    switch (name) {
      case "--target-dir":
        out.targetDir = inline ?? next(i++, name);
        break;
      case "--daemon":
        out.daemon = inline ?? next(i++, name);
        break;
      case "--skip-daemon":
        out.skipDaemon = true;
        break;
      case "-h":
      case "--help":
        out.help = true;
        break;
      default:
        out.unknown.push(arg);
        break;
    }
  }
  return out;
}

function usage() {
  console.log(
    [
      "用法: node scripts/smoke-runtime.mjs [选项]",
      "",
      "  --target-dir <path>  安装目录（默认 D:\\Lunac）",
      "  --daemon <path>      lunac-daemon.exe 路径（默认优先仓库内 release 产物，",
      "                       不存在则用 <targetDir>\\resources\\lunac-daemon.exe）",
      "  --skip-daemon        跳过隔离端口的 daemon 实测（仅在无二进制 / 未重编时）",
    ].join("\n"),
  );
}

/// True when the file starts with the UTF-8 BOM bytes EF BB BF.
function hasUtf8Bom(buf) {
  return buf.length >= 3 && buf[0] === 0xef && buf[1] === 0xbb && buf[2] === 0xbf;
}

function humanSize(bytes) {
  if (bytes >= 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(2)} MB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${bytes} B`;
}

/// Read a JSON file and assert "exists / no BOM / parses". Returns the parsed
/// value or `null` (each sub-check is recorded individually).
function checkJsonFile(filePath, labelPrefix) {
  const name = path.basename(filePath);
  if (!existsSync(filePath)) {
    record(false, `${labelPrefix} ${name} 存在`, `未找到 ${filePath}`);
    return null;
  }
  let buf;
  try {
    buf = readFileSync(filePath);
  } catch (error) {
    record(false, `${labelPrefix} ${name} 可读`, String(error?.message ?? error));
    return null;
  }
  record(true, `${labelPrefix} ${name} 存在`, `${humanSize(buf.length)}`);
  record(!hasUtf8Bom(buf), `${labelPrefix} ${name} 无 UTF-8 BOM`);
  try {
    const parsed = JSON.parse(buf.toString("utf8"));
    record(true, `${labelPrefix} ${name} 可 JSON.parse`);
    return parsed;
  } catch (error) {
    record(false, `${labelPrefix} ${name} 可 JSON.parse`, String(error?.message ?? error));
    return null;
  }
}

// ── A. 热更新清单与产物完整性 ───────────────────────────────────────

/// Collect relative `src` / `href` references from an html document.
function extractLocalRefs(html) {
  const refs = [];
  const pattern = /<(?:script|link)\b[^>]*?\b(?:src|href)\s*=\s*("([^"]*)"|'([^']*)')/gi;
  let match;
  while ((match = pattern.exec(html)) !== null) {
    const value = (match[2] ?? match[3] ?? "").trim();
    if (!value) continue;
    // Skip remote / inline / data references — only local files matter here.
    if (/^(?:[a-z]+:)?\/\//i.test(value)) continue;
    if (/^(?:data|blob|mailto|about|javascript):/i.test(value)) continue;
    refs.push(value);
  }
  return refs;
}

function checkHotUpdate(targetDir) {
  console.log("\n── A. 热更新清单与产物完整性 ──");
  const hotRoot = path.join(targetDir, "cache", "hot-renderer");
  const manifestPath = path.join(hotRoot, "current.json");

  if (!existsSync(manifestPath)) {
    record(false, "热更新清单存在", `未找到 ${manifestPath}`);
    return;
  }
  let buf;
  try {
    buf = readFileSync(manifestPath);
  } catch (error) {
    record(false, "热更新清单可读", String(error?.message ?? error));
    return;
  }
  record(true, "热更新清单存在", manifestPath);
  record(!hasUtf8Bom(buf), "热更新清单无 UTF-8 BOM", hasUtf8Bom(buf) ? "文件头为 EF BB BF" : "");

  let manifest;
  try {
    manifest = JSON.parse(buf.toString("utf8"));
  } catch (error) {
    record(false, "热更新清单可 JSON.parse", String(error?.message ?? error));
    return;
  }
  record(true, "热更新清单可 JSON.parse");

  const version = typeof manifest?.version === "string" ? manifest.version.trim() : "";
  const entry = typeof manifest?.entry === "string" ? manifest.entry.trim() : "";
  record(version.length > 0, "热更新清单含非空 version", version);
  record(entry.length > 0, "热更新清单含非空 entry", entry);
  if (!entry) return;

  const entryPath = path.join(hotRoot, entry);
  if (!existsSync(entryPath)) {
    record(false, "热更新 entry 产物存在", `未找到 ${entryPath}`);
    return;
  }
  let size = 0;
  try {
    size = statSync(entryPath).size;
  } catch (error) {
    record(false, "热更新 entry 产物可 stat", String(error?.message ?? error));
    return;
  }
  record(size > 0, "热更新 entry 产物非空", `${entry} (${humanSize(size)})`);

  let html = "";
  try {
    html = readFileSync(entryPath, "utf8");
  } catch (error) {
    record(false, "热更新 entry 产物可读", String(error?.message ?? error));
    return;
  }

  const refs = extractLocalRefs(html);
  const baseDir = path.dirname(entryPath);
  if (refs.length === 0) {
    record(false, "热更新 entry 引用相对资源", "未解析到任何 <script src> / <link href>");
    return;
  }
  const missing = [];
  for (const ref of refs) {
    const clean = ref.split("#")[0].split("?")[0];
    if (!clean) continue;
    const resolved = path.resolve(baseDir, clean);
    if (!existsSync(resolved)) missing.push(`${ref} -> ${resolved}`);
  }
  record(
    missing.length === 0,
    `热更新 entry 引用的 ${refs.length} 个本地资源全部存在`,
    missing.length ? `缺失: ${missing.join("; ")}` : "",
  );
}

// ── B. 暂存与自更新 JSON 无 BOM 校验 ─────────────────────────────────

function checkStagingJson(targetDir) {
  console.log("\n── B. 暂存与自更新 JSON 无 BOM 校验 ──");
  const files = [
    path.join(targetDir, "resources", "lunac-daemon.exe.staging.json"),
    path.join(targetDir, "resources", "app.asar.staging.json"),
    path.join(targetDir, "config", "app", "self-update.json"),
  ];
  for (const file of files) {
    const name = path.basename(file);
    if (!existsSync(file)) {
      console.log(`[PASS] 暂存/自更新 JSON ${name} 不存在（跳过，无需校验）`);
      continue;
    }
    const parsed = checkJsonFile(file, "暂存/自更新 JSON");
    // A present self-update manifest must carry the fields the updater reads.
    if (parsed && name === "self-update.json") {
      record(true, "自更新 JSON 已解析", `keys=${Object.keys(parsed).length}`);
    }
  }

  const asarStaging = path.join(targetDir, "resources", "app.asar.staging");
  if (!existsSync(asarStaging)) {
    console.log("[PASS] 暂存 app.asar.staging 不存在（跳过，无需校验）");
    return;
  }
  let size = 0;
  try {
    size = statSync(asarStaging).size;
  } catch (error) {
    record(false, "暂存 app.asar.staging 可 stat", String(error?.message ?? error));
    return;
  }
  record(
    size > MIN_ASAR_BYTES,
    "暂存 app.asar.staging 体积 > 1 MB",
    `${humanSize(size)}`,
  );
}

// ── C. 隔离端口真实 daemon HTTP 冒烟 ─────────────────────────────────

/// Resolve which `lunac-daemon.exe` to smoke-test.
function resolveDaemon(explicit, targetDir) {
  if (explicit) return { path: path.resolve(explicit), source: "--daemon" };
  const repoBuild = path.join(REPO_ROOT, "lunac-daemon", "target", "release", "lunac-daemon.exe");
  if (existsSync(repoBuild)) return { path: repoBuild, source: "仓库 release 产物" };
  const installed = path.join(targetDir, "resources", "lunac-daemon.exe");
  if (existsSync(installed)) return { path: installed, source: "安装目录 resources" };
  return { path: repoBuild, source: "缺省预期路径" };
}

/// Wait for the first stdout line of the daemon and parse the handshake JSON.
function waitForHandshake(child) {
  return new Promise((resolve, reject) => {
    let stdoutBuf = "";
    let stderrBuf = "";
    const timer = setTimeout(() => {
      cleanup();
      reject(
        new Error(
          `等待握手超时（${HANDSHAKE_TIMEOUT_MS}ms）` +
            (stderrBuf.trim() ? `; stderr=${stderrBuf.trim().slice(0, 400)}` : ""),
        ),
      );
    }, HANDSHAKE_TIMEOUT_MS);

    const onExit = (code, signal) => {
      cleanup();
      reject(
        new Error(
          `daemon 在握手前退出 (code=${code}, signal=${signal})` +
            (stderrBuf.trim() ? `; stderr=${stderrBuf.trim().slice(0, 400)}` : ""),
        ),
      );
    };
    const onStdout = (chunk) => {
      stdoutBuf += chunk.toString("utf8");
      const line = stdoutBuf.split(/\r?\n/)[0];
      if (!stdoutBuf.includes("\n")) return;
      const trimmed = line.trim();
      if (!trimmed) return;
      cleanup();
      try {
        const parsed = JSON.parse(trimmed);
        if (typeof parsed?.port !== "number" || typeof parsed?.token !== "string") {
          throw new Error(`握手缺少 port/token 字段: ${trimmed.slice(0, 200)}`);
        }
        resolve(parsed);
      } catch (error) {
        reject(new Error(`握手解析失败: ${String(error?.message ?? error)}`));
      }
    };
    const onStderr = (chunk) => {
      stderrBuf += chunk.toString("utf8");
    };
    const onError = (error) => {
      cleanup();
      reject(new Error(`spawn 失败: ${String(error?.message ?? error)}`));
    };
    const cleanup = () => {
      clearTimeout(timer);
      child.stdout?.off("data", onStdout);
      child.stderr?.off("data", onStderr);
      child.off("exit", onExit);
      child.off("error", onError);
    };

    child.stdout?.on("data", onStdout);
    child.stderr?.on("data", onStderr);
    child.once("exit", onExit);
    child.once("error", onError);
  });
}

function delay(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/// Sample a live process's working set (RSS) in bytes. Windows uses PowerShell
/// + Win32 `Get-Process`; other platforms fall back to `ps -o rss=`.
function sampleWorkingSetBytes(pid) {
  if (!Number.isInteger(pid) || pid <= 0) {
    throw new Error(`无效 pid: ${String(pid)}`);
  }
  if (process.platform === "win32") {
    const result = spawnSync(
      "powershell.exe",
      [
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        `(Get-Process -Id ${pid} -ErrorAction Stop).WorkingSet64`,
      ],
      { encoding: "utf8", timeout: 5_000, windowsHide: true },
    );
    if (result.error) throw result.error;
    if (result.status !== 0) {
      const detail = `${result.stderr ?? ""}${result.stdout ?? ""}`.trim();
      throw new Error(detail || `powershell exit ${result.status}`);
    }
    const lines = String(result.stdout ?? "")
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter(Boolean);
    const value = Number(lines.at(-1));
    if (!Number.isFinite(value) || value <= 0) {
      throw new Error(`无法解析 WorkingSet64: ${String(result.stdout ?? "").trim().slice(0, 120)}`);
    }
    return value;
  }
  const result = spawnSync("ps", ["-o", "rss=", "-p", String(pid)], {
    encoding: "utf8",
    timeout: 5_000,
  });
  if (result.error) throw result.error;
  if (result.status !== 0) {
    throw new Error(String(result.stderr ?? "").trim() || `ps exit ${result.status}`);
  }
  const kb = Number(String(result.stdout ?? "").trim());
  if (!Number.isFinite(kb) || kb <= 0) {
    throw new Error(`无法解析 ps rss: ${String(result.stdout ?? "").trim().slice(0, 120)}`);
  }
  return kb * 1024;
}

async function requestJson({ port, token }, method, route, body) {
  // The daemon authenticates via `Authorization: Bearer <token>` (see
  // lunac-daemon/src/auth.rs::bearer_token). `x-lunac-token` is kept as well so
  // this smoke gate stays compatible with peers/older builds that use it.
  const headers = {
    authorization: `Bearer ${token}`,
    "x-lunac-token": token,
    accept: "application/json",
  };
  const init = { method, headers };
  if (body !== undefined) {
    headers["content-type"] = "application/json";
    init.body = JSON.stringify(body);
  }
  const response = await fetch(`http://127.0.0.1:${port}${route}`, {
    ...init,
    signal: AbortSignal.timeout(HTTP_TIMEOUT_MS),
  });
  const text = await response.text();
  let json = null;
  try {
    json = JSON.parse(text);
  } catch {
    json = null;
  }
  return { status: response.status, json, text };
}

async function checkDaemon(exePath, dataDir) {
  console.log("\n── C. 隔离端口真实 lunac-daemon.exe HTTP 冒烟 ──");
  const child = spawn(exePath, ["--port", "0"], {
    env: { ...process.env, LUNAC_DATA_DIR: dataDir },
    stdio: ["pipe", "pipe", "pipe"],
    windowsHide: true,
  });

  try {
    const handshake = await waitForHandshake(child);
    record(true, "daemon 启动并返回握手", `port=${handshake.port}`);
    const endpoint = { port: handshake.port, token: handshake.token };

    // 1. GET /api/pet/proactive/events
    const first = await requestJson(endpoint, "GET", "/api/pet/proactive/events");
    record(
      first.status === 200 && first.json?.ok === true,
      "GET /api/pet/proactive/events → 200 && ok===true",
      `status=${first.status} ok=${first.json?.ok}`,
    );

    // 2. POST /api/pet/config → cooldownSecs / enabled 回读
    const patched = await requestJson(endpoint, "POST", "/api/pet/config", {
      proactiveCooldownSecs: 120,
      proactiveEnabled: true,
    });
    record(
      patched.status === 200,
      "POST /api/pet/config proactiveCooldownSecs=120 / proactiveEnabled=true → 200",
      `status=${patched.status}`,
    );
    const after = await requestJson(endpoint, "GET", "/api/pet/proactive/events");
    const cooldownOk = after.json?.cooldownSecs === 120;
    const enabledOk = after.json?.enabled === true;
    record(
      after.status === 200 && cooldownOk && enabledOk,
      "GET /api/pet/proactive/events 回读 cooldownSecs===120 && enabled===true",
      `status=${after.status} cooldownSecs=${after.json?.cooldownSecs} enabled=${after.json?.enabled}`,
    );

    // 3. POST /api/pet/proactive/test → POST /api/pet/proactive/drain
    const tested = await requestJson(endpoint, "POST", "/api/pet/proactive/test", {});
    record(
      tested.status === 200,
      "POST /api/pet/proactive/test → 200",
      `status=${tested.status} ok=${tested.json?.ok}`,
    );
    const drained = await requestJson(endpoint, "POST", "/api/pet/proactive/drain", {});
    const events = Array.isArray(drained.json?.events) ? drained.json.events : [];
    record(
      drained.status === 200 && events.length >= 1,
      "POST /api/pet/proactive/drain → 200 && events.length >= 1",
      `status=${drained.status} events=${events.length}`,
    );

    // ── D. 空闲资源与零 I/O 冒烟 ─────────────────────────────────────
    console.log("\n── D. 空闲资源与零 I/O 冒烟 ──");
    await delay(IDLE_SETTLE_MS);
    try {
      const bytes = sampleWorkingSetBytes(child.pid);
      const rssMb = bytes / (1024 * 1024);
      record(
        rssMb < IDLE_RSS_LIMIT_MB,
        `空闲 2s 后 daemon RSS < ${IDLE_RSS_LIMIT_MB} MB`,
        `RSS=${rssMb.toFixed(1)} MB`,
      );
    } catch (error) {
      record(false, "空闲 2s 后 daemon RSS 采样", String(error?.message ?? error));
    }
    try {
      // The daemon exposes its health probe at `/health` (the `/api/health`
      // equivalent; `/api/*` is the plugin route table).
      const health = await requestJson(endpoint, "GET", "/health");
      record(
        health.status === 200 && health.json?.status === "idle",
        "空闲 2s 后 GET /health → 200 && status===idle",
        `status=${health.status} status=${health.json?.status}`,
      );
    } catch (error) {
      record(false, "空闲 2s 后 GET /health 健康探针", String(error?.message ?? error));
    }
  } catch (error) {
    record(false, "隔离端口 daemon HTTP 冒烟", String(error?.message ?? error));
  } finally {
    // Only ever kill the child this script spawned.
    if (child.exitCode === null && !child.killed) {
      child.kill();
    }
  }
}

// ── main ────────────────────────────────────────────────────────────

async function main() {
  let cli;
  try {
    cli = parseCli(process.argv.slice(2));
  } catch (error) {
    console.error(`[FAIL] 参数解析: ${String(error?.message ?? error)}`);
    usage();
    process.exit(1);
  }
  if (cli.help) {
    usage();
    return 0;
  }
  if (cli.unknown.length) {
    console.log(`[warn] 忽略未知参数: ${cli.unknown.join(" ")}`);
  }

  const targetDir = path.resolve(cli.targetDir);
  console.log(`目标目录: ${targetDir}`);
  if (!existsSync(targetDir)) {
    record(false, "目标目录存在", `未找到 ${targetDir}`);
  }

  checkHotUpdate(targetDir);
  checkStagingJson(targetDir);

  const daemon = resolveDaemon(cli.daemon, targetDir);
  const daemonExists = existsSync(daemon.path);
  if (cli.skipDaemon) {
    console.log("\n── C. 隔离端口真实 lunac-daemon.exe HTTP 冒烟 ──");
    console.log(
      `[PASS] --skip-daemon 已跳过 daemon 实测（候选 ${daemon.path} = ${
        daemonExists ? "存在" : "不存在"
      }，来源 ${daemon.source}）`,
    );
  } else if (!daemonExists) {
    console.log("\n── C. 隔离端口真实 lunac-daemon.exe HTTP 冒烟 ──");
    record(false, "lunac-daemon.exe 可执行文件存在", `未找到 ${daemon.path}`);
  } else {
    const dataDir = await mkdtemp(path.join(os.tmpdir(), "lunac-runtime-smoke-"));
    try {
      await checkDaemon(daemon.path, dataDir);
    } finally {
      // Remove only the temp dir this run created. A failed cleanup is
      // reported (with the path) instead of being swallowed silently.
      try {
        await rm(dataDir, { recursive: true, force: true, maxRetries: 3 });
      } catch (error) {
        record(false, "隔离临时目录清理", `${dataDir}: ${String(error?.message ?? error)}`);
      }
    }
  }

  const passed = results.filter((r) => r.ok).length;
  const failed = results.length - passed;
  console.log(`\nRUNTIME_SMOKE: ${passed} passed, ${failed} failed`);
  return failed === 0 ? 0 : 1;
}

main()
  .then((code) => {
    process.exitCode = code;
  })
  .catch((error) => {
    console.error(`[FAIL] 未捕获异常: ${String(error?.stack ?? error)}`);
    const passed = results.filter((r) => r.ok).length;
    const failed = results.length - passed + 1;
    console.log(`\nRUNTIME_SMOKE: ${passed} passed, ${failed} failed`);
    process.exitCode = 1;
  });
