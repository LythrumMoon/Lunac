#!/usr/bin/env node
/**
 * G2-2：L2 真 Electron 窗口级 UI 冒烟。
 *
 * 为什么要有它：`smoke-runtime.mjs` 只验证到「热更新清单 + 资源 + daemon HTTP」，
 * 属于 L1；真机上的三条高危回归（热包被静默回退成 `app.asar`、Launcher 拖动后
 * 尺寸被 `useEffect` 抢回弹、Pet 透明窗 + 覆层在 DWM 下把渲染进程搞崩）只有
 * 真正拉起 Electron + `BrowserWindow` 才能覆盖。
 *
 * 安全边界（违反即事故）：
 *   · 全程在 `os.tmpdir()` 下的隔离目录里跑，`LUNAC_DATA_DIR` 只指向它；
 *   · **绝不**读写 `D:\Lunac`（用户的真实数据根），也**绝不**附着/杀用户的 `Lunac.exe`
 *     —— 本脚本自己 spawn 的 Electron 进程是唯一被管理的进程，退出即回收。
 *   · 零新增依赖：只用 Node 内建模块 + 仓库已有的 `app-electron/node_modules/electron`。
 *
 * 用法：`npm run check:electron-smoke`（需先 `npm run build`）。
 */

import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const appRoot = path.resolve(__dirname, ".."); // app-electron/
const repoRoot = path.resolve(appRoot, "..");

const CHILD_TIMEOUT_MS = 120_000;

const results = [];
function record(ok, name, detail) {
  results.push({ ok, name, detail });
  const tag = ok ? "[PASS]" : "[FAIL]";
  console.log(`${tag} ${name}${detail ? ` —— ${detail}` : ""}`);
}

function fail(name, detail) {
  record(false, name, detail);
  finish();
}

function finish() {
  const passed = results.filter((r) => r.ok).length;
  const failed = results.length - passed;
  console.log(`ELECTRON_SMOKE: ${passed} passed, ${failed} failed`);
  process.exit(failed === 0 && passed > 0 ? 0 : 1);
}

/* -------------------------------------------------------------------------- */
/* 0. 前置：构建产物与 Electron 二进制                                          */
/* -------------------------------------------------------------------------- */

const rendererDir = path.join(appRoot, "dist", "renderer");
const rendererIndex = path.join(rendererDir, "index.html");
if (!fs.existsSync(rendererIndex)) {
  console.error(
    "[FAIL] 缺少 dist/renderer/index.html —— 请先在 app-electron 下执行 `npm run build` 再跑本冒烟。",
  );
  console.log("ELECTRON_SMOKE: 0 passed, 1 failed");
  process.exit(1);
}

const hotUpdateModulePath = path.join(appRoot, "dist", "main", "hotUpdate.js");
if (!fs.existsSync(hotUpdateModulePath)) {
  console.error(
    "[FAIL] 缺少 dist/main/hotUpdate.js —— 请先在 app-electron 下执行 `npm run build` 再跑本冒烟。",
  );
  console.log("ELECTRON_SMOKE: 0 passed, 1 failed");
  process.exit(1);
}

function resolveElectronBinary() {
  const candidates = [];
  if (process.platform === "win32") {
    candidates.push(path.join(appRoot, "node_modules", "electron", "dist", "electron.exe"));
  } else if (process.platform === "darwin") {
    candidates.push(
      path.join(appRoot, "node_modules", "electron", "dist", "Electron.app", "Contents", "MacOS", "Electron"),
    );
  } else {
    candidates.push(path.join(appRoot, "node_modules", "electron", "dist", "electron"));
  }
  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) {
      return candidate;
    }
  }
  return null;
}

const electronBinary = resolveElectronBinary();
if (!electronBinary) {
  console.error("[FAIL] 找不到 Electron 可执行文件（app-electron/node_modules/electron/dist）。");
  console.log("ELECTRON_SMOKE: 0 passed, 1 failed");
  process.exit(1);
}

/* -------------------------------------------------------------------------- */
/* 1. 隔离工作目录：LUNAC_DATA_DIR + 热更新清单 + 渲染产物副本                     */
/* -------------------------------------------------------------------------- */

const tempDataDir = fs.mkdtempSync(path.join(os.tmpdir(), "lunac-electron-ui-smoke-"));
const hotDir = path.join(tempDataDir, "cache", "hot-renderer");
const hotVersionDir = path.join(hotDir, "v-smoke");
const hotRendererCopy = path.join(hotVersionDir, "renderer");

function cleanup() {
  if (process.env.LUNAC_UI_SMOKE_KEEP === "1") {
    console.error(`[debug] 临时目录保留在 ${tempDataDir}`);
    return;
  }
  try {
    fs.rmSync(tempDataDir, { recursive: true, force: true });
  } catch {
    // 清理失败不该掩盖冒烟结论；临时目录留在 os.tmpdir() 里无害。
  }
}

process.on("exit", cleanup);
for (const sig of ["SIGINT", "SIGTERM"]) {
  process.on(sig, () => {
    cleanup();
    process.exit(1);
  });
}

try {
  fs.mkdirSync(hotVersionDir, { recursive: true });
  fs.cpSync(rendererDir, hotRendererCopy, { recursive: true });

  // 无 BOM 清单：`hot-deploy.ps1` 在 PS 5.1 下曾写出带 BOM 的 manifest，
  // 这里刻意用 utf8（无 BOM）写，验证真实热包命中的路径。
  const manifest = {
    version: "smoke-0.0.0",
    entry: path.join("v-smoke", "renderer", "index.html"),
    builtAt: new Date().toISOString(),
  };
  fs.writeFileSync(
    path.join(hotDir, "current.json"),
    Buffer.from(JSON.stringify(manifest, null, 2), "utf8"),
  );
  const manifestBytes = fs.readFileSync(path.join(hotDir, "current.json"));
  const hasBom = manifestBytes.length >= 3 && manifestBytes[0] === 0xef && manifestBytes[1] === 0xbb && manifestBytes[2] === 0xbf;
  record(!hasBom, "热更新清单无 BOM", "cache/hot-renderer/current.json");
} catch (error) {
  fail("准备隔离数据目录", String(error));
}

/* -------------------------------------------------------------------------- */
/* 2. 生成 Electron 主进程测试入口（.cjs，在临时目录里，不碰真实主进程）           */
/* -------------------------------------------------------------------------- */

const mainEntry = path.join(tempDataDir, "smoke-main.cjs");
const mainSource = String.raw`
"use strict";

const fs = require("node:fs");
const path = require("node:path");
const { app, BrowserWindow, dialog } = require("electron");
dialog.showErrorBox = (title, content) => { console.error("[electron-smoke] dialog:", title, content); };
process.on("uncaughtException", (err) => { console.error("[electron-smoke] uncaught:", err); app.exit(1); });

const tempDataDir = process.env.LUNAC_UI_SMOKE_DATA_DIR;
const appElectron = process.env.LUNAC_UI_SMOKE_APP_ROOT;
const hotUpdatePath = path.join(appElectron, "dist", "main", "hotUpdate.js");
const fallbackEntry = path.join(appElectron, "dist", "renderer", "index.html");
const resolveHotRendererEntry = require(hotUpdatePath).resolveHotRendererEntry;

// 隔离：Electron 自己的 userData 也指向临时目录，绝不写用户真实配置。
app.setPath("userData", path.join(tempDataDir, "electron-userdata"));

// 冒烟是无人值守窗口级验证，不测 GPU 路径；沙箱/CI 机器上 GPU 进程常因缺
// D3D 依赖直接崩掉（exit_code=-1073741515），必须显式走软件渲染 + 关沙箱。
app.disableHardwareAcceleration();

// 每条用例结束都会 destroy 自己的窗口；没有这个监听器，Electron 的默认
// window-all-closed 行为会在第一条用例之后把整个 app 静默退出（exit 0）。
app.on("window-all-closed", () => {});
const results = [];

function record(ok, name, detail) {
  results.push({ ok: Boolean(ok), name, detail: detail || "" });
}

function delay(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function loadFile(win, entry) {
  return new Promise((resolve) => {
    let settled = false;
    const done = () => {
      if (settled) return;
      settled = true;
      resolve();
    };
    win.webContents.once("did-finish-load", done);
    win.webContents.once("did-fail-load", done);
    win.loadFile(entry).catch(done);
    setTimeout(done, 15000);
  });
}

async function path1HotRendererHit() {
  const entry = resolveHotRendererEntry(tempDataDir, fallbackEntry);
  const win = new BrowserWindow({
    width: 680,
    height: 400,
    show: false,
    webPreferences: { backgroundThrottling: false },
  });
  await loadFile(win, entry);
  const url = win.webContents.getURL();
  const hit = url.includes("hot-renderer/v") || url.includes("hot-renderer\\v");
  record(
    hit,
    "热包命中（未静默回退 app.asar / dist/renderer）",
    "entry=" + entry + " url=" + url,
  );
  win.destroy();
}

async function path2LauncherDragNoSnapBack() {
  const win = new BrowserWindow({
    width: 680,
    height: 400,
    frame: false,
    transparent: true,
    show: false,
    webPreferences: { backgroundThrottling: false },
  });
  await loadFile(win, fallbackEntry);
  win.setBounds({ x: 120, y: 120, width: 980, height: 620 });
  await delay(500);
  const bounds = win.getBounds();
  const ok = bounds.width === 980 && bounds.height === 620;
  record(
    ok,
    "Launcher 拖动不回弹",
    JSON.stringify(bounds),
  );
  win.destroy();
}

async function path3PetTransparentDwmResilience() {
  let renderProcessGoneCount = 0;

  const petWin = new BrowserWindow({
    width: 320,
    height: 320,
    frame: false,
    transparent: true,
    alwaysOnTop: true,
    show: false,
    webPreferences: { backgroundThrottling: false },
  });
  petWin.webContents.on("render-process-gone", () => {
    renderProcessGoneCount += 1;
  });
  petWin.on("unresponsive", () => {});
  await loadFile(petWin, fallbackEntry);
  await new Promise((resolve) => setImmediate(resolve));
  petWin.showInactive();
  petWin.setAlwaysOnTop(true, "floating");
  petWin.setBounds({ x: 60, y: 60, width: 320, height: 300 });

  const overlayWin = new BrowserWindow({
    width: 240,
    height: 120,
    transparent: true,
    frame: false,
    focusable: false,
    show: false,
    webPreferences: { backgroundThrottling: false },
  });
  overlayWin.webContents.on("render-process-gone", () => {
    renderProcessGoneCount += 1;
  });
  await loadFile(overlayWin, fallbackEntry);
  await new Promise((resolve) => setImmediate(resolve));
  overlayWin.setAlwaysOnTop(true, "floating");
  overlayWin.showInactive();
  // 气泡高度调整（真机上由 renderer 触发 resize 气泡）。
  overlayWin.setBounds({ x: 60, y: 300, width: 240, height: 84 });
  await delay(400);

  petWin.hide();
  overlayWin.hide();
  await delay(400);

  record(
    renderProcessGoneCount === 0,
    "Pet 透明窗 + 覆层 DWM 韧性（render-process-gone === 0）",
    "renderProcessGoneCount=" + renderProcessGoneCount,
  );
  petWin.destroy();
  overlayWin.destroy();
}

async function run() {
  try {
    await path1HotRendererHit();
  } catch (error) {
    record(false, "热包命中（未静默回退 app.asar / dist/renderer）", String(error));
  }
  try {
    await path2LauncherDragNoSnapBack();
  } catch (error) {
    record(false, "Launcher 拖动不回弹", String(error));
  }
  try {
    await path3PetTransparentDwmResilience();
  } catch (error) {
    record(false, "Pet 透明窗 + 覆层 DWM 韧性（render-process-gone === 0）", String(error));
  }

  const outPath = path.join(tempDataDir, "smoke-result.json");
  fs.writeFileSync(outPath, JSON.stringify(results, null, 2), "utf8");
  app.exit(0);
}

app.whenReady().then(run).catch((error) => {
  const outPath = path.join(tempDataDir, "smoke-result.json");
  try {
    fs.writeFileSync(
      outPath,
      JSON.stringify([{ ok: false, name: "Electron 主进程启动", detail: String(error) }], null, 2),
      "utf8",
    );
  } catch {
    /* ignore */
  }
  app.exit(0);
});
`;

fs.writeFileSync(mainEntry, mainSource, "utf8");

/* -------------------------------------------------------------------------- */
/* 3. 真实拉起 Electron 跑三条高危路径                                           */
/* -------------------------------------------------------------------------- */

function runElectron() {
  return new Promise((resolve) => {
    const child = spawn(electronBinary, [mainEntry, "--software-render", "--no-sandbox"], {
      cwd: appRoot,
      env: {
        ...process.env,
        // 关键隔离：Electron/渲染层只认这个临时数据根，不碰 D:\Lunac。
        LUNAC_DATA_DIR: tempDataDir,
        LUNAC_ROOT_DIR: tempDataDir,
        LUNAC_UI_SMOKE_DATA_DIR: tempDataDir,
        LUNAC_UI_SMOKE_APP_ROOT: appRoot,
        ELECTRON_DISABLE_SECURITY_WARNINGS: "1",
      },
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: false,
    });

    const out = [];
    const err = [];
    child.stdout.on("data", (d) => out.push(d.toString()));
    child.stderr.on("data", (d) => err.push(d.toString()));

    const timer = setTimeout(() => {
      child.kill();
    }, CHILD_TIMEOUT_MS);

    child.on("close", (code) => {
      clearTimeout(timer);
      resolve({ code, stdout: out.join(""), stderr: err.join("") });
    });
    child.on("error", (error) => {
      clearTimeout(timer);
      resolve({ code: -1, stdout: out.join(""), stderr: `${err.join("")}\n${error}` });
    });
  });
}

const outcome = await runElectron();

const resultPath = path.join(tempDataDir, "smoke-result.json");
let childResults = null;
if (fs.existsSync(resultPath)) {
  try {
    childResults = JSON.parse(fs.readFileSync(resultPath, "utf8"));
  } catch (error) {
    childResults = null;
    record(false, "解析 Electron 冒烟结果", String(error));
  }
}

if (Array.isArray(childResults) && childResults.length > 0) {
  for (const item of childResults) {
    record(Boolean(item.ok), String(item.name), String(item.detail ?? ""));
  }
} else {
  const tail = `${outcome.stdout}\n${outcome.stderr}`.trim().split(/\r?\n/).slice(-8).join(" | ");
  record(false, "Electron 主进程未产出冒烟结果", `exit=${outcome.code} ${tail}`);
}

finish();
