#!/usr/bin/env node
/**
 * Wave C / E7: Live Real-Model API Benchmark Runner for `evals/core-15.json`.
 *
 * Materializes each task's fixtures into an isolated temp workspace, runs
 * `lunac-daemon.exe --agent --print --permission-mode bypassPermissions --output-format stream-json`
 * against the configured real model endpoint, evaluates all 12 validator kinds
 * identically to `crates/lunac-core/src/eval_harness.rs`, and emits a reproducible
 * baseline scorecard JSON (e.g. `docs/reports/eval-baseline-core15.json`).
 *
 * Usage:
 *   $env:LUNAC_AGENT_BASE_URL = "https://opencode.ai/zen/go"
 *   $env:LUNAC_AGENT_MODEL    = "deepseek-v4.1-flash"
 *   $env:LUNAC_AGENT_TOKEN    = "<key>"
 *   node scripts/run-live-eval-core15.mjs --out docs/reports/eval-baseline-core15.json
 */

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawn } from "node:child_process";

const REPO_ROOT = path.resolve(path.dirname(new URL(import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1")), "..");

function parseArgs(argv) {
  const opts = {
    manifest: path.join(REPO_ROOT, "evals", "core-15.json"),
    bin: path.join(REPO_ROOT, "lunac-daemon", "target", "release", "lunac-daemon.exe"),
    out: path.join(REPO_ROOT, "docs", "reports", "eval-baseline-core15.json"),
    concurrency: 1,
    delayMs: 2500,
    timeoutMs: 240_000,
    only: null,
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--manifest" && argv[i + 1]) opts.manifest = path.resolve(argv[++i]);
    else if (a === "--bin" && argv[i + 1]) opts.bin = path.resolve(argv[++i]);
    else if (a === "--out" && argv[i + 1]) opts.out = path.resolve(argv[++i]);
    else if (a === "--concurrency" && argv[i + 1]) opts.concurrency = Math.max(1, Number(argv[++i]) || 1);
    else if (a === "--delay-ms" && argv[i + 1]) opts.delayMs = Math.max(0, Number(argv[++i]) || 0);
    else if (a === "--timeout-ms" && argv[i + 1]) opts.timeoutMs = Math.max(10_000, Number(argv[++i]) || 240_000);
    else if (a === "--only" && argv[i + 1]) opts.only = new Set(argv[++i].split(",").map((s) => s.trim()).filter(Boolean));
  }
  return opts;
}

function materializeFixtures(taskDir, fixtures) {
  for (const fx of fixtures ?? []) {
    const target = path.join(taskDir, fx.path);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    const body = (fx.content ?? "").repeat(Math.max(0, fx.repeat ?? 1)) + (fx.suffix ?? "");
    fs.writeFileSync(target, body, "utf8");
  }
}

/**
 * Describe expected deliverable files & required field names from validators
 * without leaking answers, so a live model knows the exact output contract.
 */
function buildTaskPrompt(task) {
  const deliverableHints = [];
  const files = new Set();
  for (const v of task.validators ?? []) {
    if (v.path) files.add(v.path);
    if (v.kind === "json_field_equals" || v.kind === "json_field_number_at_least") {
      deliverableHints.push(`- JSON file \`${v.path}\` must include key \`${v.field}\``);
    } else if (v.kind === "symbol_present") {
      deliverableHints.push(`- File \`${v.path}\` must define symbol \`${v.name}\``);
    } else if (v.kind === "cjk_ratio_at_least") {
      deliverableHints.push(`- File \`${v.path}\` must be written in Chinese`);
    } else if (v.kind === "line_count_at_least") {
      deliverableHints.push(`- File \`${v.path}\` should have at least ${v.min} lines`);
    }
  }
  const uniqueHints = [...new Set(deliverableHints)];
  const fileList = [...files].map((f) => `\`${f}\``).join(", ");
  return [
    `Task ID: ${task.id} (${task.title})`,
    `Instructions: ${task.prompt}`,
    "",
    "Output contract (write directly in the current workspace, keep edits minimal and accurate):",
    fileList ? `- Target files involved: ${fileList}` : "",
    ...uniqueHints,
    "Do not ask follow-up questions; complete the task directly in this workspace and then reply briefly with what you did.",
  ]
    .filter(Boolean)
    .join("\n");
}

function walkFiles(dir, out = []) {
  if (!fs.existsSync(dir)) return out;
  for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, ent.name);
    if (ent.isDirectory()) walkFiles(full, out);
    else out.push(full);
  }
  return out;
}

function getJsonPath(obj, field) {
  return String(field)
    .split(".")
    .reduce((acc, part) => (acc && typeof acc === "object" ? acc[part] : undefined), obj);
}

function checkBalancedDelimiters(text) {
  const stack = [];
  const pairs = { ")": "(", "]": "[", "}": "{" };
  let inSingle = false, inDouble = false, escaped = false;
  for (const ch of text) {
    if (escaped) { escaped = false; continue; }
    if (ch === "\\") { escaped = true; continue; }
    if (!inDouble && ch === "'") { inSingle = !inSingle; continue; }
    if (!inSingle && ch === '"') { inDouble = !inDouble; continue; }
    if (inSingle || inDouble) continue;
    if (ch === "(" || ch === "[" || ch === "{") stack.push(ch);
    else if (pairs[ch]) {
      if (stack.pop() !== pairs[ch]) return false;
    }
  }
  return stack.length === 0;
}

function cjkRatio(text) {
  let cjk = 0, nonWs = 0;
  for (const ch of text) {
    if (/\s/.test(ch)) continue;
    nonWs++;
    const cp = ch.codePointAt(0) ?? 0;
    if ((cp >= 0x4e00 && cp <= 0x9fff) || (cp >= 0x3400 && cp <= 0x4dbf)) cjk++;
  }
  return nonWs === 0 ? 0 : cjk / nonWs;
}

function runValidator(taskDir, v) {
  const filePath = v.path ? path.join(taskDir, v.path) : null;
  const readText = () => (filePath && fs.existsSync(filePath) ? fs.readFileSync(filePath, "utf8") : null);
  switch (v.kind) {
    case "file_exists":
      return { ok: Boolean(filePath && fs.existsSync(filePath)), detail: `${v.kind}:${v.path}` };
    case "file_contains": {
      const txt = readText();
      return { ok: txt !== null && txt.includes(v.value), detail: `${v.kind}:${v.path}` };
    }
    case "file_not_contains": {
      const txt = readText();
      return { ok: txt !== null && !txt.includes(v.value), detail: `${v.kind}:${v.path}` };
    }
    case "file_regex": {
      const txt = readText();
      if (txt === null) return { ok: false, detail: `${v.kind}:${v.path}` };
      let pattern = String(v.pattern ?? "");
      let flags = "m";
      const inline = pattern.match(/^\(\?([ims]+)\)/);
      if (inline) {
        for (const ch of inline[1]) {
          if (!flags.includes(ch)) flags += ch;
        }
        pattern = pattern.slice(inline[0].length);
      }
      return { ok: new RegExp(pattern, flags).test(txt), detail: `${v.kind}:${v.path}` };
    }
    case "json_field_equals": {
      const txt = readText();
      if (txt === null) return { ok: false, detail: `${v.kind}:${v.path} missing` };
      try {
        const val = getJsonPath(JSON.parse(txt), v.field);
        return { ok: JSON.stringify(val) === JSON.stringify(v.value), detail: `${v.kind}:${v.path}.${v.field}` };
      } catch {
        return { ok: false, detail: `${v.kind}:${v.path} invalid_json` };
      }
    }
    case "json_field_number_at_least": {
      const txt = readText();
      if (txt === null) return { ok: false, detail: `${v.kind}:${v.path} missing` };
      try {
        const val = getJsonPath(JSON.parse(txt), v.field);
        return { ok: typeof val === "number" && val >= v.min, detail: `${v.kind}:${v.path}.${v.field}` };
      } catch {
        return { ok: false, detail: `${v.kind}:${v.path} invalid_json` };
      }
    }
    case "symbol_present": {
      const txt = readText();
      const re = new RegExp(`\\b${String(v.name).replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}\\b`);
      return { ok: txt !== null && re.test(txt), detail: `${v.kind}:${v.path}:${v.name}` };
    }
    case "all_files_contain": {
      const paths = (v.paths ?? []).map((p) => path.join(taskDir, p));
      const ok = paths.length > 0 && paths.every((p) => fs.existsSync(p) && fs.readFileSync(p, "utf8").includes(v.value));
      return { ok, detail: `${v.kind}:${(v.paths ?? []).join(",")}` };
    }
    case "no_files_contain": {
      const paths = (v.paths ?? []).map((p) => path.join(taskDir, p));
      const ok = paths.every((p) => !fs.existsSync(p) || !fs.readFileSync(p, "utf8").includes(v.value));
      return { ok, detail: `${v.kind}:${(v.paths ?? []).join(",")}` };
    }
    case "balanced_delimiters": {
      const txt = readText();
      return { ok: txt !== null && checkBalancedDelimiters(txt), detail: `${v.kind}:${v.path}` };
    }
    case "cjk_ratio_at_least": {
      const txt = readText();
      return { ok: txt !== null && cjkRatio(txt) >= v.min, detail: `${v.kind}:${v.path}` };
    }
    case "line_count_at_least": {
      const txt = readText();
      const lines = txt === null ? 0 : txt.split(/\r?\n/).filter((l) => l.length > 0).length;
      return { ok: lines >= v.min, detail: `${v.kind}:${v.path} (${lines}/${v.min})` };
    }
    default:
      return { ok: false, detail: `unknown_validator:${v.kind}` };
  }
}

function runOneTask(opts, runRoot, task) {
  return new Promise((resolve) => {
    const taskDir = path.join(runRoot, task.id);
    fs.mkdirSync(taskDir, { recursive: true });
    materializeFixtures(taskDir, task.fixtures);

    const prompt = buildTaskPrompt(task);
    const startedAt = Date.now();
    const child = spawn(
      opts.bin,
      ["--agent", "--print", "--permission-mode", "bypassPermissions", "--output-format", "stream-json"],
      {
        cwd: taskDir,
        stdio: ["pipe", "pipe", "pipe"],
        env: { ...process.env },
      },
    );

    let stdout = "";
    let stderr = "";
    let timedOut = false;

    const timer = setTimeout(() => {
      timedOut = true;
      child.kill();
    }, opts.timeoutMs);

    child.stdout.on("data", (d) => { stdout += d.toString("utf8"); });
    child.stderr.on("data", (d) => { stderr += d.toString("utf8"); });
    child.stdin.write(prompt, "utf8");
    child.stdin.end();

    child.on("close", (code) => {
      clearTimeout(timer);
      const wallMs = Date.now() - startedAt;

      let resultFrame = null;
      let toolProfile = null;
      for (const line of stdout.split(/\r?\n/)) {
        if (!line.startsWith("{")) continue;
        try {
          const ev = JSON.parse(line);
          if (ev.type === "system" && ev.subtype === "init" && ev.tool_profile) {
            toolProfile = ev.tool_profile;
          }
          if (ev.type === "result") {
            resultFrame = ev;
          }
        } catch {}
      }

      const validatorResults = (task.validators ?? []).map((v) => runValidator(taskDir, v));
      const passedValidators = validatorResults.filter((r) => r.ok).length;
      const allPassed = !timedOut && passedValidators === validatorResults.length;

      const u = resultFrame?.usage ?? {};
      const inputTokens = Number(u.input_tokens ?? 0);
      const outputTokens = Number(u.output_tokens ?? 0);
      const cacheReadTokens = Number(u.cache_read_input_tokens ?? 0);
      const cacheCreateTokens = Number(u.cache_creation_input_tokens ?? 0);
      const totalTokens = inputTokens + outputTokens + cacheReadTokens + cacheCreateTokens;
      const promptTotal = inputTokens + cacheReadTokens + cacheCreateTokens;
      const cacheHitRatio = promptTotal > 0 ? cacheReadTokens / promptTotal : 0;
      const turns = Number(resultFrame?.num_turns ?? 0);
      const costCny = Number(resultFrame?.total_cost?.amount ?? 0);

      console.log(
        `[${allPassed ? "PASS" : "FAIL"}] ${task.id} (${passedValidators}/${validatorResults.length}) ` +
        `turns=${turns} wall=${(wallMs / 1000).toFixed(1)}s tokens=${totalTokens} cache=${(cacheHitRatio * 100).toFixed(1)}% cost=¥${costCny.toFixed(4)}` +
        (timedOut ? " [TIMEOUT]" : ""),
      );

      resolve({
        id: task.id,
        category: task.category,
        route_tier: task.route_tier,
        tool_profile: toolProfile,
        passed: allPassed,
        timed_out: timedOut,
        exit_code: code,
        validators_passed: passedValidators,
        validators_total: validatorResults.length,
        failed_validators: validatorResults.filter((r) => !r.ok).map((r) => r.detail),
        turns,
        wall_ms: wallMs,
        input_tokens: inputTokens,
        output_tokens: outputTokens,
        cache_read_tokens: cacheReadTokens,
        cache_creation_tokens: cacheCreateTokens,
        total_tokens: totalTokens,
        cache_hit_ratio: Number(cacheHitRatio.toFixed(4)),
        cost_cny: Number(costCny.toFixed(6)),
        is_error: Boolean(resultFrame?.is_error),
        error_summary: resultFrame?.is_error ? String(resultFrame?.result ?? "").slice(0, 200) : null,
      });
    });
  });
}

function percentile(values, p) {
  if (values.length === 0) return 0;
  const sorted = [...values].sort((a, b) => a - b);
  const idx = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return sorted[idx];
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  if (!process.env.LUNAC_AGENT_TOKEN || !process.env.LUNAC_AGENT_BASE_URL || !process.env.LUNAC_AGENT_MODEL) {
    console.error("ERROR: LUNAC_AGENT_BASE_URL, LUNAC_AGENT_MODEL, and LUNAC_AGENT_TOKEN must be set in env.");
    process.exit(2);
  }
  if (!fs.existsSync(opts.bin)) {
    console.error("ERROR: lunac-daemon.exe not found at", opts.bin);
    process.exit(2);
  }

  const manifest = JSON.parse(fs.readFileSync(opts.manifest, "utf8"));
  const tasks = opts.only ? manifest.tasks.filter((t) => opts.only.has(t.id)) : manifest.tasks;
  const runRoot = fs.mkdtempSync(path.join(os.tmpdir(), "lunac-eval-core15-"));

  console.log(`Running ${tasks.length} live eval tasks (concurrency=${opts.concurrency}, model=${process.env.LUNAC_AGENT_MODEL})...`);
  const results = new Array(tasks.length);
  let cursor = 0;

  async function worker() {
    while (cursor < tasks.length) {
      const i = cursor++;
      results[i] = await runOneTask(opts, runRoot, tasks[i]);
      if (opts.delayMs > 0 && cursor < tasks.length) {
        await new Promise((r) => setTimeout(r, opts.delayMs));
      }
    }
  }
  await Promise.all(Array.from({ length: Math.min(opts.concurrency, tasks.length) }, () => worker()));

  const passedCount = results.filter((r) => r.passed).length;
  const totalTasks = results.length;
  const sumTurns = results.reduce((s, r) => s + r.turns, 0);
  const sumTokens = results.reduce((s, r) => s + r.total_tokens, 0);
  const sumPrompt = results.reduce((s, r) => s + r.input_tokens + r.cache_read_tokens + r.cache_creation_tokens, 0);
  const sumCacheRead = results.reduce((s, r) => s + r.cache_read_tokens, 0);
  const sumCost = results.reduce((s, r) => s + r.cost_cny, 0);
  const wallTimes = results.map((r) => r.wall_ms);

  const report = {
    schema_version: 1,
    suite: manifest.suite,
    suite_version: manifest.suite_version,
    generated_at: new Date().toISOString(),
    model: process.env.LUNAC_AGENT_MODEL,
    endpoint: process.env.LUNAC_AGENT_BASE_URL,
    summary: {
      total_tasks: totalTasks,
      passed_count: passedCount,
      pass_rate: totalTasks > 0 ? Number((passedCount / totalTasks).toFixed(4)) : 0,
      avg_turns: totalTasks > 0 ? Number((sumTurns / totalTasks).toFixed(2)) : 0,
      avg_tokens: totalTasks > 0 ? Math.round(sumTokens / totalTasks) : 0,
      p50_wall_ms: percentile(wallTimes, 50),
      p95_wall_ms: percentile(wallTimes, 95),
      cache_hit_ratio: sumPrompt > 0 ? Number((sumCacheRead / sumPrompt).toFixed(4)) : 0,
      total_cost_cny: Number(sumCost.toFixed(6)),
    },
    tasks: results,
  };

  fs.mkdirSync(path.dirname(opts.out), { recursive: true });
  fs.writeFileSync(opts.out, JSON.stringify(report, null, 2) + "\n", "utf8");
  console.log("\n=== LIVE EVAL BASELINE SUMMARY ===");
  console.log(JSON.stringify(report.summary, null, 2));
  console.log("Saved to:", opts.out);

  try { fs.rmSync(runRoot, { recursive: true, force: true }); } catch {}
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
