#!/usr/bin/env node
// app-electron/scripts/silent-swallow-gate.mjs
// 静默吞错静态门禁（Batch 26 / Milestone 3）。
//
// 为什么要有它：关键副作用被 `.catch(() => {})` 或 `let _ =` 悄悄吞掉时，
//   启动器点了没反应、音乐/桌宠状态没跟上、音频路由还原失败却零日志 ——
//   `tsc`、`vitest`、`cargo check` 全都不会变红，只能靠用户肉眼撞上来。
// 这里用一次确定性静态扫描把这几类「吞错」挡在合并之前：纯 Node ESM、
// 零外部依赖、高信号（只盯宿主的几个关键副作用调用，不做泛化猜测）。
//
// 用法：`npm run check:silent-swallow`（= `node scripts/silent-swallow-gate.mjs`）
//       `node scripts/silent-swallow-gate.mjs --file <path> [--file <path> …]`（测试用）
//
// 确有必要静默时，写一行 `allow-silent: <原因>`（违规行的同一行或上一行）。

import { existsSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
/** 仓库根：`app-electron/scripts` 往上两级。 */
export const REPO_ROOT = resolve(HERE, "..", "..");

/** 默认扫描的关键副作用文件（相对仓库根）。 */
export const DEFAULT_TARGETS = [
  "app-electron/src/renderer/windows/WindowRouter.tsx",
  "app-electron/src/renderer/windows/plugins/MusicWindow.tsx",
  "app-electron/src/renderer/windows/pet/PetConsole.tsx",
  "crates/lunac-core/src/global_audio.rs",
];

/** 这些 TS 调用一旦失败必须留下痕迹：被空 `.catch(() => {})` 吞掉即违规。 */
export const CRITICAL_TS_CALLS = ["coreLaunch", "pauseDaemonMusic", "setMode", "restoreSystemProxy"];

/** 这些 Rust 音频路由调用的 `Result` 不允许用 `let _ =` 丢弃。 */
export const CRITICAL_RUST_CALLS = [
  "restore_default_output",
  "switch_default_output_to_cable",
  "set_windows_default_output",
];

/** 豁免注释关键字（同一行或上一行）。 */
export const OPT_OUT = "allow-silent:";

const CRITICAL_CALL_RE = new RegExp(
  `(?<![\\w$])(?:${CRITICAL_TS_CALLS.join("|")})\\s*\\(`,
  "g",
);

const DISCARDED_RESULT_RE = new RegExp(
  `\\blet\\s+_\\s*=\\s*(?:${CRITICAL_RUST_CALLS.join("|")})\\s*\\(`,
  "g",
);

/**
 * 空处理器：`() => {}`、`(_e) => { }`、`function () {}`（注释已被抹成空格，
 * 所以只写着注释的 `{}` 同样算空 —— 那仍然是吞掉错误）。
 */
const EMPTY_HANDLER_RE =
  /^(?:async\s+)?(?:function\s*)?(?:\(\s*[^()]*\)\s*)?(?::[^=>{]+)?(?:=>)?\s*\{\s*\}$/;

/** 把一段注释里的字符换成空格（保留换行）——总行数不变，行号仍准确。 */
function blankKeepingNewlines(chunk) {
  return chunk.replace(/[^\n\r]/g, " ");
}

/**
 * 把注释内容替换成空格（保留换行与总行数）。
 * `//` 只认行首或空白之后的：否则字符串里的 `https://` 会把行尾整段吞掉。
 */
export function stripComments(text, lineComments = true) {
  const withoutBlocks = text.replace(/\/\*[\s\S]*?\*\//g, (m) => blankKeepingNewlines(m));
  if (!lineComments) return withoutBlocks;
  return withoutBlocks
    .split("\n")
    .map((line) => {
      const m = /(?:^|\s)\/\/.*$/.exec(line);
      if (!m) return line;
      const at = m.index + (m[0].length - m[0].trimStart().length);
      return line.slice(0, at) + blankKeepingNewlines(line.slice(at));
    })
    .join("\n");
}

/** 第 `index` 个字符所在的行号（1 基）。 */
export function lineAt(text, index) {
  let line = 1;
  for (let i = 0; i < index && i < text.length; i += 1) if (text[i] === "\n") line += 1;
  return line;
}

/** 跳过字符串字面量，返回结束引号的下标（找不到就返回末位）。 */
function skipString(text, i) {
  const quote = text[i];
  for (let j = i + 1; j < text.length; j += 1) {
    if (text[j] === "\\") {
      j += 1;
      continue;
    }
    if (text[j] === quote) return j;
  }
  return text.length - 1;
}

/** 从 `(` 出发找到配对的 `)`；括号写在字符串里不算。 */
function matchParen(text, open) {
  let depth = 0;
  for (let i = open; i < text.length; i += 1) {
    const ch = text[i];
    if (ch === '"' || ch === "'" || ch === "`") {
      i = skipString(text, i);
      continue;
    }
    if (ch === "(") depth += 1;
    else if (ch === ")") {
      depth -= 1;
      if (depth === 0) return i;
    }
  }
  return -1;
}

/** 跳过空白（含换行）。 */
function skipWs(text, i) {
  let j = i;
  while (j < text.length && /\s/.test(text[j])) j += 1;
  return j;
}

/**
 * 沿关键调用之后的链式调用（`.then()` / `.finally()` / `?.`）往后走：
 * 若链上第一个 `.catch(...)` 的处理器是空的，返回它的起止下标，否则返回 `null`。
 * 这样单行写法与换行写法（`.catch` 在后续行）都能命中。
 */
function emptyCatchOnChain(text, afterCallClose) {
  let i = afterCallClose + 1;
  for (let hop = 0; hop < 8; hop += 1) {
    i = skipWs(text, i);
    if (text.startsWith("?.", i)) i += 2;
    else if (text[i] === ".") i += 1;
    else return null;
    const name = /^[A-Za-z_$][\w$]*/.exec(text.slice(i, i + 64));
    if (!name) return null;
    const method = name[0];
    const open = skipWs(text, i + method.length);
    if (text[open] !== "(") return null;
    const close = matchParen(text, open);
    if (close < 0) return null;
    if (method === "catch" && EMPTY_HANDLER_RE.test(text.slice(open + 1, close).trim())) {
      return { start: i - 1, end: close };
    }
    i = close + 1;
  }
  return null;
}

/** 把跨行的表达式压成一行，供违规摘要显示。 */
function collapse(snippet, max = 120) {
  const oneLine = snippet.replace(/\s+/g, " ").trim();
  return oneLine.length > max ? `${oneLine.slice(0, max - 1)}…` : oneLine;
}

/** 违规行是否被 `allow-silent:` 豁免（同一行或上一行）。 */
function isOptedOut(rawLines, line) {
  if (rawLines[line - 1]?.includes(OPT_OUT)) return true;
  if (line >= 2 && rawLines[line - 2]?.includes(OPT_OUT)) return true;
  return false;
}

/** TS/TSX 规则：关键调用后面挂了空 `.catch(() => {})`。 */
function checkTsSwallow(rel, raw, clean) {
  const violations = [];
  const rawLines = raw.split("\n");
  CRITICAL_CALL_RE.lastIndex = 0;
  let m;
  while ((m = CRITICAL_CALL_RE.exec(clean)) !== null) {
    const open = m.index + m[0].length - 1;
    const close = matchParen(clean, open);
    if (close < 0) continue;
    const hit = emptyCatchOnChain(clean, close);
    if (!hit) continue;
    const line = lineAt(clean, hit.start);
    if (isOptedOut(rawLines, line)) continue;
    violations.push({
      rule: "ts-swallow",
      file: rel,
      line,
      snippet: collapse(clean.slice(m.index, hit.end + 1)),
    });
  }
  return violations;
}

/** Rust 规则：音频路由调用的 `Result` 被 `let _ =` 丢弃。 */
function checkRustDiscarded(rel, raw, clean) {
  const violations = [];
  const rawLines = raw.split("\n");
  const cleanLines = clean.split("\n");
  DISCARDED_RESULT_RE.lastIndex = 0;
  let m;
  while ((m = DISCARDED_RESULT_RE.exec(clean)) !== null) {
    const line = lineAt(clean, m.index);
    if (isOptedOut(rawLines, line)) continue;
    violations.push({
      rule: "rust-discarded-result",
      file: rel,
      line,
      snippet: collapse(cleanLines[line - 1] ?? ""),
    });
  }
  return violations;
}

/** 扫单个文件，返回违规（空数组 = 干净）。 */
export function checkSource(rel, text) {
  if (rel.endsWith(".rs")) {
    const clean = stripComments(text);
    return checkRustDiscarded(rel, text, clean);
  }
  const clean = stripComments(text);
  return checkTsSwallow(rel, text, clean);
}

/**
 * 跑完整门禁。`targets` 是 `{ path, rel }` 列表：
 * `path` 用于读文件，`rel` 用于违规输出里的文件名。
 */
export function runGate(targets) {
  const violations = [];
  let scanned = 0;
  for (const target of targets) {
    if (!existsSync(target.path)) {
      violations.push({
        rule: "missing-file",
        file: target.rel,
        line: 0,
        snippet: "文件不存在（重命名或删除后请同步更新 silent-swallow-gate.mjs 的清单）",
      });
      continue;
    }
    scanned += 1;
    violations.push(...checkSource(target.rel, readFileSync(target.path, "utf8")));
  }
  return { scanned, violations };
}

/**
 * 解析命令行：`--file <path>` 可重复，给了就只扫这些文件（测试用）；
 * 否则扫默认清单（相对仓库根）。
 */
export function resolveTargets(argv) {
  const files = [];
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] === "--file" && argv[i + 1]) {
      files.push(argv[i + 1]);
      i += 1;
    }
  }
  if (files.length > 0) {
    return files.map((file) => ({
      path: resolve(file),
      rel: file.split("\\").join("/"),
    }));
  }
  return DEFAULT_TARGETS.map((rel) => ({ path: resolve(REPO_ROOT, rel), rel }));
}

/** CLI 入口：打印 `file:line: rule — snippet`，有违规则非 0 退出。 */
function main(argv) {
  const { scanned, violations } = runGate(resolveTargets(argv));
  if (violations.length === 0) {
    console.log(`silent-swallow-gate: OK（扫描 ${scanned} 个文件，0 条违规）`);
    return 0;
  }
  console.error(`silent-swallow-gate: FAIL（${violations.length} 条违规）`);
  for (const v of violations) {
    console.error(`  ${v.file}:${v.line}: ${v.rule} — ${v.snippet}`);
  }
  return 1;
}

// 直接运行 vs 被 import：Windows 下盘符大小写可能不一致，比较时统一小写。
const invokedDirectly =
  Boolean(process.argv[1]) &&
  resolve(process.argv[1]).toLowerCase() ===
    resolve(fileURLToPath(import.meta.url)).toLowerCase();
if (invokedDirectly) {
  process.exitCode = main(process.argv.slice(2));
}
