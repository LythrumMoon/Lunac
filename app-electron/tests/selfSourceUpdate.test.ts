import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterAll, describe, expect, it, vi } from "vitest";

import {
  DEFAULT_SOURCE_SUBDIR,
  SELF_UPDATE_CONFIG_RELATIVE,
  SOURCE_DIR_ENV,
  SOURCE_MARKERS,
  alignLocalSourceFingerprint,
  classifySelfUpdateTiers,
  computeWorktreeFingerprint,
  defaultRunProcess,
  deriveUpstreamState,
  detectSourceRepo,
  defaultCoreSourceDir,
  downloadSourceRepo,
  filterTrackedSourceFiles,
  findSourceRoot,
  hasPendingRestartStaging,
  inspectSourceUpdate,
  isIgnoredArtifactPath,
  isSourceRepo,
  npmCommand,
  parsePorcelainPath,
  parseSelfUpdateConfig,
  readSelfUpdateConfig,
  relaunchAfterSelfUpdate,
  runSelfHotUpdate,
  selfUpdateConfigPath,
  selfUpdateEnv,
  syncSourceWithStrategy,
  tierCodes,
  UPSTREAM_FETCH_TIMEOUT_MS,
  writeSelfUpdateConfig,
  type RunProcess,
} from "../src/main/selfSourceUpdate";
import {
  AdvisoryStore,
  SELF_HOT_UPDATE_CATEGORY,
  selfHotUpdateAdvisory,
  selfHotUpdateDedupKey,
  selfHotUpdateTierLabels,
  notifySelfHotUpdate,
  runSelfHotUpdateFromAdvisory,
} from "../src/renderer/stores/advisoryStore";

const base = fs.mkdtempSync(path.join(os.tmpdir(), "lunac-self-update-test-"));

afterAll(() => {
  fs.rmSync(base, { recursive: true, force: true });
});

let counter = 0;
function freshDir(label: string): string {
  counter += 1;
  const dir = path.join(base, `${label}-${counter}`);
  fs.mkdirSync(dir, { recursive: true });
  return dir;
}

/** 造一个带三枚特征文件的「源码仓库」目录。 */
function seedSourceRepo(root: string): string {
  for (const marker of SOURCE_MARKERS) {
    const target = path.join(root, marker);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, "marker\n");
  }
  return root;
}

type Call = { command: string; args: string[]; cwd: string; timeoutMs?: number };

/** 假子进程：按脚本返回退出码，并记录每次调用。 */
function fakeRun(handler: (call: Call) => { code: number; tail: string[] }): {
  run: RunProcess;
  calls: Call[];
} {
  const calls: Call[] = [];
  const run: RunProcess = async (command, args, options) => {
    const call = {
      command,
      args: [...args],
      cwd: options.cwd,
      timeoutMs: options.timeoutMs,
    };
    calls.push(call);
    const result = handler(call);
    for (const line of result.tail) {
      options.onLine?.(line);
    }
    return result;
  };
  return { run, calls };
}

describe("selfSourceUpdate · 配置持久化", () => {
  it("落在 config/app/self-update.json，畸形内容退化成空配置", () => {
    const root = freshDir("cfg");
    expect(selfUpdateConfigPath(root)).toBe(path.join(root, SELF_UPDATE_CONFIG_RELATIVE));
    expect(parseSelfUpdateConfig("{ not json")).toEqual({
      sourceDir: null,
      lastDeployedCommit: null,
      lastDeployedAt: null,
      lastDeployedFingerprint: null,
      lastAlignedVersion: null,
    });
    expect(parseSelfUpdateConfig("null").sourceDir).toBeNull();

    writeSelfUpdateConfig(root, { sourceDir: "D:/src", lastDeployedCommit: "abc123" });
    const saved = readSelfUpdateConfig(root);
    expect(saved.sourceDir).toBe("D:/src");
    expect(saved.lastDeployedCommit).toBe("abc123");
    // 只补丁一个字段时其余字段保留。
    writeSelfUpdateConfig(root, { lastDeployedAt: "2026-01-01T00:00:00.000Z" });
    expect(readSelfUpdateConfig(root).sourceDir).toBe("D:/src");
  });

  it("旧配置缺 lastDeployedFingerprint 时按 null 解析，新值可落盘", () => {
    const root = freshDir("cfg-fingerprint");
    expect(
      parseSelfUpdateConfig('{"sourceDir":"D:/src","lastDeployedCommit":"abc"}')
        .lastDeployedFingerprint,
    ).toBeNull();
    writeSelfUpdateConfig(root, { lastDeployedFingerprint: "0123456789abcdef" });
    expect(readSelfUpdateConfig(root).lastDeployedFingerprint).toBe("0123456789abcdef");
    // 补丁别的字段不能把指纹抹掉。
    writeSelfUpdateConfig(root, { lastDeployedCommit: "def" });
    expect(readSelfUpdateConfig(root).lastDeployedFingerprint).toBe("0123456789abcdef");
  });

  it("computeWorktreeFingerprint：顺序无关，内容 / 提交 / 文件集合变了就变", () => {
    const dir = freshDir("fingerprint-unit");
    const sourceRel = "app-electron/src/renderer/a.tsx";
    const missingRel = "app-electron/src/main/missing.ts";
    const sourceFile = path.join(dir, "app-electron", "src", "renderer", "a.tsx");
    fs.mkdirSync(path.dirname(sourceFile), { recursive: true });
    fs.writeFileSync(sourceFile, "12345");
    const first = computeWorktreeFingerprint(dir, "abc", [sourceRel, missingRel]);
    expect(first).toMatch(/^[0-9a-f]{16}$/);
    expect(computeWorktreeFingerprint(dir, "abc", [missingRel, sourceRel])).toBe(first);
    expect(computeWorktreeFingerprint(dir, "abd", [sourceRel, missingRel])).not.toBe(first);
    fs.writeFileSync(sourceFile, "123456");
    expect(computeWorktreeFingerprint(dir, "abc", [sourceRel, missingRel])).not.toBe(first);
    expect(computeWorktreeFingerprint(dir, "abc", [])).not.toBe(first);
    expect(computeWorktreeFingerprint(dir, null, [])).toBe(computeWorktreeFingerprint(dir, "", []));
  });
});

describe("selfSourceUpdate · 源码仓库探测与特征文件校验", () => {
  it("三枚特征文件缺一不可", () => {
    const root = freshDir("markers");
    seedSourceRepo(root);
    expect(isSourceRepo(root)).toBe(true);
    fs.rmSync(path.join(root, "scripts", "hot-deploy.ps1"));
    expect(isSourceRepo(root)).toBe(false);
  });

  it("未检测到源码仓库时返回 null（纯用户环境零噪音）", () => {
    const root = freshDir("empty");
    expect(detectSourceRepo(root, [], { env: {} })).toBeNull();
    expect(readSelfUpdateConfig(root).sourceDir).toBeNull();
  });

  it("优先级：已保存 → 环境变量 → 工作区提示", () => {
    const root = freshDir("priority");
    const saved = seedSourceRepo(path.join(base, "saved-repo"));
    const envRepo = seedSourceRepo(path.join(base, "env-repo"));
    const hintRepo = seedSourceRepo(path.join(base, "hint-repo"));

    writeSelfUpdateConfig(root, { sourceDir: saved });
    expect(
      detectSourceRepo(root, [hintRepo], { env: { [SOURCE_DIR_ENV]: envRepo } }),
    ).toBe(saved);

    writeSelfUpdateConfig(root, { sourceDir: null });
    expect(
      detectSourceRepo(root, [hintRepo], { env: { [SOURCE_DIR_ENV]: envRepo } }),
    ).toBe(envRepo);

    // 环境变量指向非法目录时继续落到工作区提示，并回写持久化。
    writeSelfUpdateConfig(root, { sourceDir: null });
    const bogusEnv = { [SOURCE_DIR_ENV]: freshDir("not-a-repo") };
    expect(detectSourceRepo(root, [hintRepo], { env: bogusEnv })).toBe(hintRepo);
    expect(readSelfUpdateConfig(root).sourceDir).toBe(hintRepo);
  });

  it("工作区提示是子目录时向上回溯到仓库根", () => {
    const root = freshDir("ancestor");
    const repo = seedSourceRepo(path.join(base, "nested-repo"));
    const inner = path.join(repo, "app-electron", "src", "renderer");
    fs.mkdirSync(inner, { recursive: true });
    expect(findSourceRoot(inner)).toBe(repo);
    // 太深的路径不回溯（避免把整盘误判成仓库）。
    expect(findSourceRoot(inner, undefined, 1)).toBeNull();
    expect(detectSourceRepo(root, [inner], { env: {} })).toBe(repo);
  });

  it("不持久化时只探测不写盘", () => {
    const root = freshDir("no-persist");
    const repo = seedSourceRepo(path.join(base, "readonly-repo"));
    expect(detectSourceRepo(root, [repo], { env: {}, persist: false })).toBe(repo);
    expect(readSelfUpdateConfig(root).sourceDir).toBeNull();
  });
});

describe("selfSourceUpdate · 三级差异判定", () => {
  it("按路径归类 L1 / L2 / L3", () => {
    expect(classifySelfUpdateTiers(["app-electron/src/renderer/main.tsx"])).toEqual({
      renderer: true,
      daemon: false,
      main: false,
    });
    expect(classifySelfUpdateTiers(["lunac-daemon/src/main.rs"])).toEqual({
      renderer: false,
      daemon: true,
      main: false,
    });
    expect(classifySelfUpdateTiers(["crates/core/src/lib.rs"])).toEqual({
      renderer: false,
      daemon: true,
      main: false,
    });
    expect(classifySelfUpdateTiers(["app-electron/src/main/index.ts"])).toEqual({
      renderer: false,
      daemon: false,
      main: true,
    });
    expect(classifySelfUpdateTiers(["app-electron\\src\\preload\\index.ts"])).toEqual({
      renderer: false,
      daemon: false,
      main: true,
    });
    // 三处都改：三层全开；Windows 反斜杠路径同样识别。
    expect(
      classifySelfUpdateTiers([
        "app-electron/src/renderer/a.tsx",
        "lunac-daemon/Cargo.toml",
        "app-electron/src/preload/index.ts",
      ]),
    ).toEqual({ renderer: true, daemon: true, main: true });
    // 纯文档改动不触发任何层级。
    expect(classifySelfUpdateTiers(["docs/forbidden.md"])).toEqual({
      renderer: false,
      daemon: false,
      main: false,
    });
    expect(tierCodes({ renderer: true, daemon: true, main: false })).toBe("renderer+daemon");
  });

  it("解析 porcelain 行与重命名条目", () => {
    expect(parsePorcelainPath(" M app-electron/src/renderer/a.tsx")).toBe(
      "app-electron/src/renderer/a.tsx",
    );
    expect(parsePorcelainPath("R  old.ts -> app-electron/src/main/x.ts")).toBe(
      "app-electron/src/main/x.ts",
    );
    expect(parsePorcelainPath("?? ")).toBeNull();
  });

  it("inspectSourceUpdate：提交变化 + 层级 + 摘要", async () => {
    const root = freshDir("inspect");
    const repo = seedSourceRepo(freshDir("repo-inspect"));
    const { run, calls } = fakeRun((call) => {
      if (call.args[0] === "rev-parse") {
        return { code: 0, tail: ["abc1234"] };
      }
      if (call.args[0] === "status") {
        return { code: 0, tail: [] };
      }
      if (call.args[0] === "show") {
        return { code: 0, tail: ["app-electron/src/renderer/App.tsx", "docs/x.md"] };
      }
      return { code: 0, tail: [] };
    });

    const snapshot = await inspectSourceUpdate(root, repo, {
      runProcess: run,
      currentVersion: "2.0.0",
    });
    expect(snapshot.found).toBe(true);
    expect(snapshot.sourceDir).toBe(repo);
    expect(snapshot.currentVersion).toBe("2.0.0");
    expect(snapshot.sourceCommit).toBe("abc1234");
    expect(snapshot.dirty).toBe(false);
    expect(snapshot.hasUpdate).toBe(true);
    expect(snapshot.tiers).toEqual({ renderer: true, daemon: false, main: false });
    expect(snapshot.summary).toContain("commit=abc1234");
    expect(snapshot.summary).toContain("tiers=renderer");
    expect(calls.every((call) => call.cwd === repo)).toBe(true);
  });

  it("上次热推的提交与图层未变时不报更新", async () => {
    const root = freshDir("inspect-idle");
    const repo = seedSourceRepo(freshDir("repo-idle"));
    writeSelfUpdateConfig(root, { sourceDir: repo, lastDeployedCommit: "abc1234" });
    const { run } = fakeRun((call) => {
      if (call.args[0] === "rev-parse") {
        return { code: 0, tail: ["abc1234"] };
      }
      return { code: 0, tail: [] };
    });
    const snapshot = await inspectSourceUpdate(root, repo, { runProcess: run });
    expect(snapshot.sourceCommit).toBe("abc1234");
    expect(snapshot.hasUpdate).toBe(false);
    expect(snapshot.tiers).toEqual({ renderer: false, daemon: false, main: false });
  });

  it("工作树脏且含主进程改动时 L3 命中", async () => {
    const root = freshDir("inspect-dirty");
    const repo = seedSourceRepo(freshDir("repo-dirty"));
    const { run } = fakeRun((call) => {
      if (call.args[0] === "rev-parse") {
        return { code: 0, tail: ["def5678"] };
      }
      if (call.args[0] === "status") {
        return { code: 0, tail: [" M app-electron/src/main/index.ts"] };
      }
      return { code: 0, tail: [] };
    });
    const snapshot = await inspectSourceUpdate(root, repo, { runProcess: run });
    expect(snapshot.dirty).toBe(true);
    expect(snapshot.tiers.main).toBe(true);
    expect(snapshot.hasUpdate).toBe(true);
  });

  it("没有源码目录时返回 found:false 的空快照", async () => {
    const root = freshDir("inspect-none");
    const snapshot = await inspectSourceUpdate(root, null, {
      runStatus: { running: false, phase: "idle", logTail: ["x"], lastError: null },
    });
    expect(snapshot.found).toBe(false);
    expect(snapshot.hasUpdate).toBe(false);
    expect(snapshot.logTail).toEqual(["x"]);
  });
});

describe("selfSourceUpdate · 一键编译并热推", () => {
  it("仅前端改动：npm run build + RendererOnly，不碰 cargo", async () => {
    const root = freshDir("run-renderer");
    const repo = seedSourceRepo(freshDir("repo-run-renderer"));
    const { run, calls } = fakeRun((call) => {
      if (call.args[0] === "rev-parse") {
        return { code: 0, tail: ["aaa1111"] };
      }
      if (call.args[0] === "status") {
        return { code: 0, tail: [" M app-electron/src/renderer/a.tsx"] };
      }
      return { code: 0, tail: ["ok"] };
    });
    const phases: string[] = [];
    const receipt = await runSelfHotUpdate(root, repo, {
      runProcess: run,
      currentVersion: "2.0.0",
      onStatus: (snapshot) => phases.push(snapshot.phase),
    });
    expect(receipt.ok).toBe(true);
    expect(receipt.needsRestartForMain).toBe(false);
    expect(receipt.tiers).toEqual({ renderer: true, daemon: false, main: false });
    expect(calls.some((call) => call.command.startsWith("npm"))).toBe(true);
    expect(calls.some((call) => call.command === "cargo")).toBe(false);
    const deploy = calls.find((call) => call.command === "powershell");
    expect(deploy?.args).toContain("-RendererOnly");
    expect(deploy?.args).toContain("-TargetDir");
    expect(deploy?.args).toContain(root);
    expect(phases).toContain("building-renderer");
    expect(phases).toContain("deploying");
    expect(phases[phases.length - 1]).toBe("done");
    // 记录已热推提交，下一次检查不再报更新。
    const saved = readSelfUpdateConfig(root);
    expect(saved.lastDeployedCommit).toBe("aaa1111");
    expect(saved.lastDeployedAt).toBeTruthy();
    expect(saved.sourceDir).toBe(repo);
  });

  it("仅后端改动：cargo build --release -j 1 + DaemonOnly", async () => {
    const root = freshDir("run-daemon");
    const repo = seedSourceRepo(freshDir("repo-run-daemon"));
    const { run, calls } = fakeRun((call) => {
      if (call.args[0] === "rev-parse") {
        return { code: 0, tail: ["bbb2222"] };
      }
      if (call.args[0] === "status") {
        return { code: 0, tail: [" M crates/core/src/lib.rs"] };
      }
      return { code: 0, tail: ["ok"] };
    });
    const receipt = await runSelfHotUpdate(root, repo, { runProcess: run });
    expect(receipt.ok).toBe(true);
    const cargo = calls.find((call) => call.command === "cargo");
    expect(cargo?.args).toEqual(["build", "--release", "-j", "1"]);
    expect(cargo?.cwd).toBe(path.join(repo, "lunac-daemon"));
    expect(calls.some((call) => call.command.startsWith("npm"))).toBe(false);
    const deploy = calls.find((call) => call.command === "powershell");
    expect(deploy?.args).toContain("-DaemonOnly");
  });

  it("含主进程改动：标注 needsRestartForMain 且两侧全推", async () => {
    const root = freshDir("run-main");
    const repo = seedSourceRepo(freshDir("repo-run-main"));
    const { run, calls } = fakeRun((call) => {
      if (call.args[0] === "rev-parse") {
        return { code: 0, tail: ["ccc3333"] };
      }
      if (call.args[0] === "status") {
        return { code: 0, tail: [" M app-electron/src/main/index.ts"] };
      }
      return { code: 0, tail: ["ok"] };
    });
    const receipt = await runSelfHotUpdate(root, repo, { runProcess: run });
    expect(receipt.ok).toBe(true);
    expect(receipt.needsRestartForMain).toBe(true);
    expect(receipt.tiers).toEqual({ renderer: false, daemon: false, main: true });
    // L3 需要重编前端，但后端没改：只推前端。
    expect(calls.some((call) => call.command.startsWith("npm"))).toBe(true);
    const deploy = calls.find((call) => call.command === "powershell");
    expect(deploy?.args).toContain("-RendererOnly");
    expect(deploy?.args).not.toContain("-DaemonOnly");
  });

  it("没有源码目录或没有更新时不出子进程", async () => {
    const root = freshDir("run-skip");
    const { run, calls } = fakeRun(() => ({ code: 0, tail: [] }));
    const noSource = await runSelfHotUpdate(root, null, { runProcess: run });
    expect(noSource.ok).toBe(false);
    expect(noSource.lastError).toBe("no-source");
    expect(calls).toHaveLength(0);

    const repo = seedSourceRepo(freshDir("repo-run-skip"));
    writeSelfUpdateConfig(root, { sourceDir: repo, lastDeployedCommit: "ddd4444" });
    const clean = fakeRun((call) =>
      call.args[0] === "rev-parse" ? { code: 0, tail: ["ddd4444"] } : { code: 0, tail: [] },
    );
    const none = await runSelfHotUpdate(root, repo, { runProcess: clean.run });
    expect(none.ok).toBe(true);
    expect(clean.calls.every((call) => call.command === "git")).toBe(true);
  });

  it("编译失败时阶段落到 failed 并带 lastError，不写已热推提交", async () => {
    const root = freshDir("run-fail");
    const repo = seedSourceRepo(freshDir("repo-run-fail"));
    const { run } = fakeRun((call) => {
      if (call.args[0] === "rev-parse") {
        return { code: 0, tail: ["eee5555"] };
      }
      if (call.args[0] === "status") {
        return { code: 0, tail: [" M app-electron/src/renderer/a.tsx"] };
      }
      if (call.command.startsWith("npm")) {
        return { code: 1, tail: ["build failed"] };
      }
      return { code: 0, tail: [] };
    });
    const phases: string[] = [];
    const receipt = await runSelfHotUpdate(root, repo, {
      runProcess: run,
      onStatus: (snapshot) => phases.push(snapshot.phase),
    });
    expect(receipt.ok).toBe(false);
    expect(receipt.lastError).toContain("building-renderer");
    expect(receipt.snapshot.phase).toBe("failed");
    expect(phases).toContain("failed");
    expect(readSelfUpdateConfig(root).lastDeployedCommit).toBeNull();
  });

  it("PATH 只追加真实存在的 mingw 目录；npm 在 Windows 走 .cmd + shell", () => {
    const env = selfUpdateEnv({ Path: "C:\\Windows" }, () => true);
    const injected = Object.entries(env).find(([key]) => key.toUpperCase() === "PATH")?.[1] ?? "";
    expect(injected).toContain("mingw64");
    const untouched = selfUpdateEnv({ Path: "C:\\Windows" }, () => false);
    expect(Object.values(untouched)).toEqual(["C:\\Windows"]);
    expect(npmCommand("win32")).toEqual({ command: "npm.cmd", shell: true });
    expect(npmCommand("linux")).toEqual({ command: "npm", shell: false });
    expect(typeof defaultRunProcess).toBe("function");
  });

  it("问题 1：脏工作树热推过一次后不再反复提示，文件再变才重新提示", async () => {
    const root = freshDir("repo-after-update");
    const repo = seedSourceRepo(freshDir("repo-after-update-src"));
    const dirtyFile = path.join(repo, "app-electron", "src", "renderer", "a.tsx");
    fs.mkdirSync(path.dirname(dirtyFile), { recursive: true });
    fs.writeFileSync(dirtyFile, "v1\n");
    const { run } = fakeRun((call) => {
      if (call.args[0] === "rev-parse") {
        return { code: 0, tail: ["fff6666"] };
      }
      if (call.args[0] === "status") {
        return { code: 0, tail: [" M app-electron/src/renderer/a.tsx"] };
      }
      return { code: 0, tail: ["ok"] };
    });

    const receipt = await runSelfHotUpdate(root, repo, { runProcess: run });
    expect(receipt.ok).toBe(true);
    const saved = readSelfUpdateConfig(root);
    expect(saved.lastDeployedCommit).toBe("fff6666");
    expect(saved.lastDeployedFingerprint).toBeTruthy();

    // 工作树仍脏，但指纹与刚部署的一致：绝不再提示需要热更新。
    const afterDeploy = await inspectSourceUpdate(root, repo, { runProcess: run });
    expect(afterDeploy.dirty).toBe(true);
    expect(afterDeploy.tiers).toEqual({ renderer: true, daemon: false, main: false });
    expect(afterDeploy.hasUpdate).toBe(false);

    // 脏文件内容再变一次：指纹失配，重新提示。
    fs.writeFileSync(dirtyFile, "v2-changed\n");
    const changed = await inspectSourceUpdate(root, repo, { runProcess: run });
    expect(changed.dirty).toBe(true);
    expect(changed.hasUpdate).toBe(true);
  });

  it("问题 2：热更新成功后触发自动重启意图，未成功则一律不重启", async () => {
    const root = freshDir("run-relaunch");
    const repo = seedSourceRepo(freshDir("repo-run-relaunch"));
    const { run } = fakeRun((call) => {
      if (call.args[0] === "rev-parse") {
        return { code: 0, tail: ["abc9999"] };
      }
      if (call.args[0] === "status") {
        return { code: 0, tail: [" M app-electron/src/main/index.ts"] };
      }
      return { code: 0, tail: ["ok"] };
    });
    const receipt = await runSelfHotUpdate(root, repo, { runProcess: run });
    expect(receipt.ok).toBe(true);
    expect(receipt.snapshot.phase).toBe("done");
    expect(readSelfUpdateConfig(root).lastDeployedFingerprint).toBeTruthy();

    const events: string[] = [];
    const deps = {
      relaunch: () => events.push("relaunch"),
      exit: (code: number) => events.push(`exit:${code}`),
      onBeforeExit: () => events.push("before-exit"),
      wait: async () => {},
    };
    expect(await relaunchAfterSelfUpdate(receipt, deps)).toBe(true);
    expect(events).toEqual(["before-exit", "relaunch", "exit:0"]);

    // 失败回执 / dryRun 都不重启。
    events.length = 0;
    expect(await relaunchAfterSelfUpdate({ ok: false }, deps)).toBe(false);
    expect(await relaunchAfterSelfUpdate(receipt, { ...deps, dryRun: true })).toBe(false);
    expect(events).toEqual([]);
  });

  it("多轮闭环：三轮连续变更都能热推、复检归零，并各触发一次自动重启", async () => {
    const root = freshDir("run-rounds");
    const repo = seedSourceRepo(freshDir("repo-run-rounds"));
    const dirtyRel = "app-electron/src/renderer/a.tsx";
    const dirtyFile = path.join(repo, dirtyRel);
    fs.mkdirSync(path.dirname(dirtyFile), { recursive: true });

    // 状态可控的 git：HEAD 提交、脏文件列表、区间 diff 都由测试逐轮推进。
    const state = { commit: "aaa1111", dirty: [` M ${dirtyRel}`], diff: [] as string[] };
    const { run } = fakeRun((call) => {
      if (call.args[0] === "rev-parse") {
        return { code: 0, tail: [state.commit] };
      }
      if (call.args[0] === "status") {
        return { code: 0, tail: state.dirty };
      }
      if (call.args[0] === "diff" || call.args[0] === "show") {
        return { code: 0, tail: state.diff };
      }
      return { code: 0, tail: ["ok"] };
    });

    const events: string[] = [];
    const deps = {
      relaunch: () => events.push("relaunch"),
      exit: (code: number) => events.push(`exit:${code}`),
      onBeforeExit: () => events.push("before-exit"),
      wait: async () => {},
    };

    // 第 1 轮：脏文件热推 → 复检不再提示更新。
    fs.writeFileSync(dirtyFile, "round-1\n");
    expect((await inspectSourceUpdate(root, repo, { runProcess: run })).hasUpdate).toBe(true);
    const receipt1 = await runSelfHotUpdate(root, repo, { runProcess: run });
    expect(receipt1.ok).toBe(true);
    expect(await relaunchAfterSelfUpdate(receipt1, deps)).toBe(true);
    const after1 = await inspectSourceUpdate(root, repo, { runProcess: run });
    expect(after1.dirty).toBe(true);
    expect(after1.hasUpdate).toBe(false);

    // 第 2 轮：脏文件内容再变 → 指纹失配重新提示 → 再推一次 → 复检归零。
    fs.writeFileSync(dirtyFile, "round-2\n");
    expect((await inspectSourceUpdate(root, repo, { runProcess: run })).hasUpdate).toBe(true);
    const receipt2 = await runSelfHotUpdate(root, repo, { runProcess: run });
    expect(receipt2.ok).toBe(true);
    expect(await relaunchAfterSelfUpdate(receipt2, deps)).toBe(true);
    expect((await inspectSourceUpdate(root, repo, { runProcess: run })).hasUpdate).toBe(false);

    // 第 3 轮：新 commit + 文件再变 → 复检提示 → 第三次部署 → 归零。
    state.commit = "ccc3333";
    state.diff = [dirtyRel];
    fs.writeFileSync(dirtyFile, "round-3\n");
    const round3 = await inspectSourceUpdate(root, repo, { runProcess: run });
    expect(round3.hasUpdate).toBe(true);
    expect(round3.sourceCommit).toBe("ccc3333");
    const receipt3 = await runSelfHotUpdate(root, repo, { runProcess: run });
    expect(receipt3.ok).toBe(true);
    expect(await relaunchAfterSelfUpdate(receipt3, deps)).toBe(true);
    expect((await inspectSourceUpdate(root, repo, { runProcess: run })).hasUpdate).toBe(false);
    expect(readSelfUpdateConfig(root).lastDeployedCommit).toBe("ccc3333");

    // 三轮各重启一次，不多不少。
    expect(events.filter((event) => event === "relaunch")).toHaveLength(3);
    expect(events).toHaveLength(9);
  });
});

describe("自更新通知 · AI 通知中心推送与去重", () => {
  function store(): AdvisoryStore {
    return new AdvisoryStore({ now: () => 1_700_000_000_000 });
  }

  const snapshot = {
    found: true,
    sourceCommit: "abc1234",
    dirty: false,
    hasUpdate: true,
    tiers: { renderer: true, daemon: true, main: false },
    running: false,
    phase: "idle",
  };

  it("层级徽章文案：前端热切 / 后端热换 / 含主进程改动", () => {
    expect(selfHotUpdateTierLabels(snapshot.tiers)).toEqual(["前端热切", "后端热换"]);
    expect(selfHotUpdateTierLabels({ renderer: false, daemon: false, main: true })).toEqual([
      "含主进程改动",
    ]);
  });

  it("提醒字段齐全（categoryKey / severity / 文案 / actionLabel / 去重键）", () => {
    const action = vi.fn();
    const item = selfHotUpdateAdvisory(snapshot, action);
    expect(item?.categoryKey).toBe(SELF_HOT_UPDATE_CATEGORY);
    expect(item?.severity).toBe("info");
    expect(item?.title).toBe("检测到本地源码已更新");
    expect(item?.detail).toContain("abc1234");
    expect(item?.detail).toContain("前端热切");
    expect(item?.detail).toContain("后端热换");
    expect(item?.suggestion).toBe("点击下方按钮即可一键编译并热更新到当前运行态。");
    expect(item?.actionLabel).toBe("一键热更新");
    expect(item?.dedupKey).toBe(selfHotUpdateDedupKey(snapshot));
    expect(item?.dedupKey).toContain("abc1234");
    expect(item?.dedupKey).toContain("clean");
    // 没有更新 / 正在编译时不推提醒。
    expect(selfHotUpdateAdvisory({ ...snapshot, hasUpdate: false })).toBeNull();
    expect(selfHotUpdateAdvisory({ ...snapshot, running: true })).toBeNull();
  });

  it("同一提交反复检查只推一条（去重）", () => {
    const advisory = store();
    const trigger = vi.fn();
    expect(notifySelfHotUpdate(advisory, snapshot, trigger)).toBe(true);
    expect(notifySelfHotUpdate(advisory, snapshot, trigger)).toBe(false);
    expect(notifySelfHotUpdate(advisory, snapshot, trigger)).toBe(false);
    const items = advisory.itemsView.filter(
      (item) => item.categoryKey === SELF_HOT_UPDATE_CATEGORY,
    );
    expect(items).toHaveLength(1);
    expect(items[0].count).toBe(1);

    // 提交或层级变化 → 去重键变化 → 重新提醒。
    expect(notifySelfHotUpdate(advisory, { ...snapshot, sourceCommit: "fff9999" })).toBe(true);
    expect(notifySelfHotUpdate(advisory, { ...snapshot, dirty: true })).toBe(true);
    expect(
      notifySelfHotUpdate(advisory, { ...snapshot, tiers: { renderer: false, daemon: false, main: true } }),
    ).toBe(true);
  });

  it("用户忽略过的提醒不再回来", () => {
    const advisory = store();
    notifySelfHotUpdate(advisory, snapshot);
    const item = advisory.itemsView.find((entry) => entry.categoryKey === SELF_HOT_UPDATE_CATEGORY);
    expect(item).toBeTruthy();
    advisory.dismiss(item!.id);
    expect(notifySelfHotUpdate(advisory, snapshot)).toBe(false);
  });

  it("一键触发：动作直接调 triggerSelfHotUpdate，并回报开始 / 完成 / 失败", async () => {
    const advisory = store();
    const trigger = vi.fn(async () => ({
      ok: true,
      needsRestartForMain: true,
      tiers: { renderer: true, daemon: false, main: true },
    }));
    notifySelfHotUpdate(advisory, snapshot, () => {
      void runSelfHotUpdateFromAdvisory(advisory, trigger);
    });
    const item = advisory.itemsView.find((entry) => entry.categoryKey === SELF_HOT_UPDATE_CATEGORY);
    expect(item?.onAction).toBeTypeOf("function");
    item!.onAction!();
    await vi.waitFor(() => {
      expect(trigger).toHaveBeenCalledTimes(1);
    });
    await vi.waitFor(() => {
      const progress = advisory.itemsView.find(
        (entry) => entry.categoryKey === "self_hot_update_progress",
      );
      expect(progress?.title).toBe("一键热更新已完成");
      expect(progress?.detail).toContain("含主进程改动");
      expect(progress?.detail).toContain("重启");
    });

    const failing = store();
    const outcome = await runSelfHotUpdateFromAdvisory(failing, async () => ({
      ok: false,
      lastError: "cargo failed",
    }));
    expect(outcome?.ok).toBe(false);
    const failedItem = failing.itemsView.find(
      (entry) => entry.categoryKey === "self_hot_update_progress",
    );
    expect(failedItem?.severity).toBe("warning");
    expect(failedItem?.detail).toContain("cargo failed");

    const thrown = store();
    const caught = await runSelfHotUpdateFromAdvisory(thrown, async () => {
      throw new Error("ipc down");
    });
    expect(caught).toBeNull();
    expect(
      thrown.itemsView.find((entry) => entry.categoryKey === "self_hot_update_progress")?.detail,
    ).toContain("ipc down");
  });
});

describe("selfSourceUpdate · 默认源码目录 `<lunacRoot>/core`", () => {
  it("defaultCoreSourceDir 指向 core 子目录", () => {
    expect(DEFAULT_SOURCE_SUBDIR).toBe("core");
    expect(defaultCoreSourceDir("D:/lunac")).toBe(path.join("D:/lunac", "core"));
  });

  it("detectSourceRepo 自动命中 `<lunacRoot>/core`，且优先级低于环境变量、高于工作区提示", () => {
    const root = freshDir("core-root");
    const core = seedSourceRepo(path.join(root, "core"));
    const envRepo = seedSourceRepo(path.join(base, "core-env-repo"));
    const hintRepo = seedSourceRepo(path.join(base, "core-hint-repo"));

    // 未保存 sourceDir 时直接命中 `<lunacRoot>/core`。
    expect(detectSourceRepo(root, [hintRepo], { env: {} })).toBe(core);
    expect(readSelfUpdateConfig(root).sourceDir).toBe(core);

    // 环境变量优先级高于默认 core。
    writeSelfUpdateConfig(root, { sourceDir: null });
    expect(detectSourceRepo(root, [hintRepo], { env: { [SOURCE_DIR_ENV]: envRepo } })).toBe(
      envRepo,
    );
  });

  it("inspectSourceUpdate 暴露 defaultSourceDir / pendingRestart 默认值", async () => {
    const root = freshDir("core-snapshot");
    const core = seedSourceRepo(path.join(root, "core"));
    const { run } = fakeRun((call) => {
      if (call.args[0] === "rev-parse") {
        return { code: 0, tail: ["abc1234"] };
      }
      if (call.args[0] === "rev-list") {
        return { code: 0, tail: ["0\t0"] };
      }
      return { code: 0, tail: [] };
    });
    const snapshot = await inspectSourceUpdate(root, core, { runProcess: run, env: {} });
    expect(snapshot.defaultSourceDir).toBe(defaultCoreSourceDir(root));
    expect(snapshot.pendingRestart).toBe(false);
    expect(snapshot.upstreamAhead).toBe(0);
    expect(snapshot.localAhead).toBe(0);
    expect(snapshot.hasConflictRisk).toBe(false);
  });
});

describe("selfSourceUpdate · 真实磁盘 pendingRestart", () => {
  it("app.asar.staging 存在即 true", () => {
    const root = freshDir("staging-asar");
    expect(hasPendingRestartStaging(root)).toBe(false);
    fs.mkdirSync(path.join(root, "resources"), { recursive: true });
    fs.writeFileSync(path.join(root, "resources", "app.asar.staging"), "x");
    expect(hasPendingRestartStaging(root)).toBe(true);
  });

  it("lunac-daemon.exe.staging 存在即 true", () => {
    const root = freshDir("staging-daemon");
    fs.mkdirSync(path.join(root, "resources"), { recursive: true });
    fs.writeFileSync(path.join(root, "resources", "lunac-daemon.exe.staging"), "x");
    expect(hasPendingRestartStaging(root)).toBe(true);
  });
});

describe("selfSourceUpdate · downloadSourceRepo", () => {
  it("主源失败自动回退 gh-proxy.com 并落盘 sourceDir", async () => {
    const root = freshDir("download-root");
    const dest = path.join(root, "core");
    const { run, calls } = fakeRun((call) => {
      const url = call.args[2] ?? "";
      if (url.includes("gh-proxy.com")) {
        // 镜像成功：真实造出仓库标记文件。
        seedSourceRepo(dest);
        return { code: 0, tail: ["cloned"] };
      }
      return { code: 128, tail: ["fatal: cannot reach primary"] };
    });
    const result = await downloadSourceRepo(root, null, { runProcess: run, env: {} });
    expect(result).toEqual({ ok: true, sourceDir: defaultCoreSourceDir(root) });
    expect(calls.length).toBe(2);
    expect(calls[0].args[2]).toContain("github.com/LythrumMoon/Lunac.git");
    expect(calls[1].args[2]).toContain("gh-proxy.com");
    expect(readSelfUpdateConfig(root).sourceDir).toBe(defaultCoreSourceDir(root));
  });

  it("目标目录已是合法源码仓时直接复用、不再 clone", async () => {
    const root = freshDir("download-reuse");
    const dest = seedSourceRepo(path.join(root, "core"));
    const { run, calls } = fakeRun(() => ({ code: 1, tail: ["should not run"] }));
    const result = await downloadSourceRepo(root, dest, { runProcess: run, env: {} });
    expect(result).toEqual({ ok: true, sourceDir: dest });
    expect(calls.length).toBe(0);
    expect(readSelfUpdateConfig(root).sourceDir).toBe(dest);
  });
});

describe("selfSourceUpdate · syncSourceWithStrategy", () => {
  function syncRun(state: { dirty?: boolean; pullCode?: number; dirtyAfterStash?: boolean }) {
    let stashed = false;
    let dirty = state.dirty === true;
    return fakeRun((call) => {
      const sub = call.args[0];
      if (sub === "status") {
        return { code: 0, tail: dirty ? [" M app-electron/src/main/index.ts"] : [] };
      }
      if (sub === "rev-list") {
        return { code: 0, tail: ["0\t0"] };
      }
      if (sub === "branch") {
        return { code: 0, tail: [] };
      }
      if (sub === "stash") {
        if (call.args[1] === "push") {
          stashed = true;
          dirty = false;
          return { code: 0, tail: [] };
        }
        // stash pop
        stashed = false;
        return { code: 0, tail: [] };
      }
      if (sub === "pull") {
        return { code: state.pullCode ?? 0, tail: [] };
      }
      if (sub === "rebase") {
        return { code: 0, tail: [] };
      }
      if (sub === "fetch" || sub === "reset") {
        return { code: 0, tail: [] };
      }
      void stashed;
      return { code: 0, tail: [] };
    });
  }

  it("local-only 不拉上游、直接成功", async () => {
    const root = freshDir("sync-local");
    const dest = seedSourceRepo(root);
    const { run, calls } = syncRun({ dirty: true });
    const result = await syncSourceWithStrategy(root, dest, "local-only", {
      runProcess: run,
      env: {},
    });
    expect(result).toEqual({ ok: true });
    expect(calls.length).toBe(0);
  });

  it("merge 冲突：rebase --abort + stash 弹回 + 保留备份分支并返回错误提示", async () => {
    const root = freshDir("sync-merge-conflict");
    const dest = seedSourceRepo(root);
    const { run, calls } = syncRun({ dirty: true, pullCode: 1 });
    const result = await syncSourceWithStrategy(root, dest, "merge", {
      runProcess: run,
      env: {},
    });
    expect(result.ok).toBe(false);
    expect(result.backupBranch).toMatch(/^backup\/local-\d{8}-\d{6}$/);
    expect(result.error).toContain("合并冲突");
    expect(result.error).toContain("已自动中止");
    const args = calls.map((c) => c.args.join(" "));
    expect(args).toContain(`branch ${result.backupBranch}`);
    expect(args).toContain("stash push -u -m lunac-auto-sync");
    expect(args).toContain("pull --rebase");
    expect(args).toContain("rebase --abort");
    expect(args).toContain("stash pop");
  });

  it("merge 成功：脏工作区先 stash 再 pull --rebase，最后 stash pop", async () => {
    const root = freshDir("sync-merge-ok");
    const dest = seedSourceRepo(root);
    const { run, calls } = syncRun({ dirty: true, pullCode: 0 });
    const result = await syncSourceWithStrategy(root, dest, "merge", {
      runProcess: run,
      env: {},
    });
    expect(result.ok).toBe(true);
    expect(result.backupBranch).toMatch(/^backup\/local-\d{8}-\d{6}$/);
    const args = calls.map((c) => c.args.join(" "));
    expect(args).toContain("pull --rebase");
    expect(args).toContain("stash pop");
    expect(args).not.toContain("rebase --abort");
  });

  it("reset-upstream：备份后 fetch + reset --hard @{u}", async () => {
    const root = freshDir("sync-reset");
    const dest = seedSourceRepo(root);
    // 工作区有脏文件 → 应建备份分支。
    const { run, calls } = syncRun({ dirty: true });
    const result = await syncSourceWithStrategy(root, dest, "reset-upstream", {
      runProcess: run,
      env: {},
    });
    expect(result.ok).toBe(true);
    expect(result.backupBranch).toMatch(/^backup\/local-\d{8}-\d{6}$/);
    const args = calls.map((c) => c.args.join(" "));
    expect(args).toContain("fetch --quiet");
    expect(args).toContain("reset --hard @{u}");
    expect(args).not.toContain("pull --rebase");
  });

  it("reset-upstream：@{u} 失败时回退到 origin/main", async () => {
    const root = freshDir("sync-reset-fallback");
    const dest = seedSourceRepo(root);
    const { run, calls } = fakeRun((call) => {
      if (call.args[0] === "status") {
        return { code: 0, tail: [] };
      }
      if (call.args[0] === "rev-list") {
        return { code: 0, tail: ["0\t0"] };
      }
      if (call.args[0] === "reset" && call.args[2] === "@{u}") {
        return { code: 128, tail: ["fatal: no upstream"] };
      }
      return { code: 0, tail: [] };
    });
    const result = await syncSourceWithStrategy(root, dest, "reset-upstream", {
      runProcess: run,
      env: {},
    });
    expect(result).toEqual({ ok: true, backupBranch: undefined });
    const args = calls.map((c) => c.args.join(" "));
    expect(args).toContain("reset --hard origin/main");
  });
});

describe("selfSourceUpdate · 构建 / 测试 / 运行态垃圾排除", () => {
  it("isIgnoredArtifactPath：目录段与后缀双向命中，大小写不敏感", () => {
    expect(isIgnoredArtifactPath(".scratch/note.md")).toBe(true);
    expect(isIgnoredArtifactPath("lunac-daemon/state/lunac.db")).toBe(true);
    expect(isIgnoredArtifactPath("app-electron/node_modules/react/index.js")).toBe(true);
    expect(isIgnoredArtifactPath("lunac-daemon/target/release/lunac-daemon.exe")).toBe(true);
    expect(isIgnoredArtifactPath("app-electron/dist/bundle.js")).toBe(true);
    expect(isIgnoredArtifactPath("crates/lunac-core/__pycache__/x.pyc")).toBe(true);
    expect(isIgnoredArtifactPath("Build/output.txt")).toBe(true);
    expect(isIgnoredArtifactPath("app-electron/src/renderer/App.tsx")).toBe(false);
    expect(isIgnoredArtifactPath("lunac-daemon/src/main.rs")).toBe(false);
    expect(isIgnoredArtifactPath("docs/readme.md")).toBe(false);
  });

  it("filterTrackedSourceFiles：只留真实源码，噪声全丢", () => {
    const files = [
      "app-electron/src/renderer/App.tsx",
      "app-electron/src/main/index.ts",
      "app-electron/index.html",
      "lunac-daemon/src/main.rs",
      "crates/lunac-core/src/lib.rs",
      "docs/readme.md",
      ".scratch/note.md",
      "lunac-daemon/state/lunac.db",
      "app-electron/node_modules/react/index.js",
    ];
    expect(filterTrackedSourceFiles(files)).toEqual([
      "app-electron/src/renderer/App.tsx",
      "app-electron/src/main/index.ts",
      "app-electron/index.html",
      "lunac-daemon/src/main.rs",
      "crates/lunac-core/src/lib.rs",
    ]);
  });

  it("classifySelfUpdateTiers：垃圾路径不落任何层级", () => {
    expect(
      classifySelfUpdateTiers([
        ".scratch/note.md",
        "lunac-daemon/state/lunac.db",
        "app-electron/src/renderer/logs/run.log",
      ]),
    ).toEqual({ renderer: false, daemon: false, main: false });
    expect(classifySelfUpdateTiers(["lunac-daemon/state/lunac.db", "crates/x/src/a.rs"]).daemon).toBe(
      true,
    );
  });

  it("inspectSourceUpdate：只有运行态垃圾时不算脏、不报更新", async () => {
    const root = freshDir("garbage-inspect");
    const repo = seedSourceRepo(freshDir("repo-garbage"));
    const { run } = fakeRun((call) => {
      if (call.args[0] === "rev-parse") {
        return { code: 0, tail: ["abc1234"] };
      }
      if (call.args[0] === "status") {
        return { code: 0, tail: ["?? .scratch/note.md", "?? lunac-daemon/state/lunac.db"] };
      }
      return { code: 0, tail: [] };
    });
    const snapshot = await inspectSourceUpdate(root, repo, { runProcess: run });
    expect(snapshot.dirty).toBe(false);
    expect(snapshot.changedFiles).toEqual([]);
    expect(snapshot.hasUpdate).toBe(false);
  });

  it("工作树指纹只跟真实源码走：垃圾文件增删改都不动指纹", () => {
    const root = freshDir("fingerprint-garbage");
    const junk = path.join(root, ".scratch", "note.md");
    fs.mkdirSync(path.dirname(junk), { recursive: true });
    fs.writeFileSync(junk, "v1\n");
    const source = path.join(root, "app-electron", "src", "renderer", "a.tsx");
    fs.mkdirSync(path.dirname(source), { recursive: true });
    fs.writeFileSync(source, "v1\n");

    const dirty = [".scratch/note.md", "app-electron/src/renderer/a.tsx"];
    const before = computeWorktreeFingerprint(root, "abc1234", dirty);
    fs.writeFileSync(junk, "v2-changed\n");
    expect(computeWorktreeFingerprint(root, "abc1234", dirty)).toBe(before);
    fs.writeFileSync(source, "v2-changed\n");
    expect(computeWorktreeFingerprint(root, "abc1234", dirty)).not.toBe(before);
  });

  it("alignLocalSourceFingerprint：本地对齐后复检回到「已是最新」", async () => {
    const root = freshDir("align-local");
    const repo = seedSourceRepo(freshDir("repo-align"));
    const dirtyRel = "app-electron/src/renderer/a.tsx";
    const dirtyFile = path.join(repo, dirtyRel);
    fs.mkdirSync(path.dirname(dirtyFile), { recursive: true });
    fs.writeFileSync(dirtyFile, "v1\n");
    const { run } = fakeRun((call) => {
      if (call.args[0] === "rev-parse") {
        return { code: 0, tail: ["abc1234"] };
      }
      if (call.args[0] === "status") {
        return { code: 0, tail: [` M ${dirtyRel}`, "?? .scratch/note.md"] };
      }
      return { code: 0, tail: [] };
    });

    expect((await inspectSourceUpdate(root, repo, { runProcess: run })).hasUpdate).toBe(true);
    const aligned = await alignLocalSourceFingerprint(root, repo, {
      currentVersion: "2.0.1",
      runProcess: run,
    });
    expect(aligned.lastAlignedVersion).toBe("2.0.1");
    expect(aligned.lastDeployedFingerprint).toBeTruthy();
    expect(aligned.lastDeployedAt).toBeTruthy();
    const after = await inspectSourceUpdate(root, repo, { runProcess: run });
    expect(after.dirty).toBe(true);
    expect(after.hasUpdate).toBe(false);
  });
});

describe("selfSourceUpdate · Slice A1 源码目录上游状态", () => {
  /** 造一个按脚本响应 git 子命令的源码仓。 */
  function upstreamCase(state: {
    fetchCode?: number;
    revList?: string | null;
    dirtyLines?: string[];
  }) {
    const root = freshDir("upstream-root");
    const repo = seedSourceRepo(freshDir("upstream-repo"));
    const { run, calls } = fakeRun((call) => {
      if (call.args[0] === "rev-parse") {
        return { code: 0, tail: ["abc1234"] };
      }
      if (call.args[0] === "status") {
        return { code: 0, tail: state.dirtyLines ?? [] };
      }
      if (call.args[0] === "fetch") {
        return { code: state.fetchCode ?? 0, tail: [] };
      }
      if (call.args[0] === "rev-list") {
        return typeof state.revList === "string"
          ? { code: 0, tail: [state.revList] }
          : { code: 128, tail: ["fatal: no upstream configured"] };
      }
      return { code: 0, tail: [] };
    });
    return { root, repo, run, calls };
  }

  it("git fetch 带上 5s 超时；两侧均为 0 判为 synced，且不污染 hasUpdate", async () => {
    const { root, repo, run, calls } = upstreamCase({ revList: "0\t0" });
    const snapshot = await inspectSourceUpdate(root, repo, {
      runProcess: run,
      env: {},
      fetchUpstream: true,
    });
    expect(snapshot.upstreamState).toBe("synced");
    expect(snapshot.hasUpdate).toBe(false);
    const fetchCall = calls.find((call) => call.args[0] === "fetch");
    expect(fetchCall?.timeoutMs).toBe(UPSTREAM_FETCH_TIMEOUT_MS);
    expect(UPSTREAM_FETCH_TIMEOUT_MS).toBe(5000);
  });

  it("上游领先判为 behind", async () => {
    const { root, repo, run } = upstreamCase({ revList: "0\t3" });
    const snapshot = await inspectSourceUpdate(root, repo, {
      runProcess: run,
      env: {},
      fetchUpstream: true,
    });
    expect(snapshot.upstreamState).toBe("behind");
    expect(snapshot.upstreamAhead).toBe(3);
  });

  it("本地领先或有未提交改动判为 ahead", async () => {
    const committed = upstreamCase({ revList: "2\t0" });
    expect(
      (
        await inspectSourceUpdate(committed.root, committed.repo, {
          runProcess: committed.run,
          env: {},
          fetchUpstream: true,
        })
      ).upstreamState,
    ).toBe("ahead");

    const dirtyCase = upstreamCase({
      revList: "0\t0",
      dirtyLines: [" M app-electron/src/renderer/a.tsx"],
    });
    const dirtySnapshot = await inspectSourceUpdate(dirtyCase.root, dirtyCase.repo, {
      runProcess: dirtyCase.run,
      env: {},
      fetchUpstream: true,
    });
    expect(dirtySnapshot.dirty).toBe(true);
    expect(dirtySnapshot.upstreamState).toBe("ahead");
  });

  it("本地脏且上游领先判为 diverged（hasConflictRisk 仍为 true）", async () => {
    const { root, repo, run } = upstreamCase({
      revList: "0\t2",
      dirtyLines: [" M app-electron/src/renderer/a.tsx"],
    });
    const snapshot = await inspectSourceUpdate(root, repo, {
      runProcess: run,
      env: {},
      fetchUpstream: true,
    });
    expect(snapshot.hasConflictRisk).toBe(true);
    expect(snapshot.upstreamState).toBe("diverged");
  });

  it("fetch 超时（code -2）判为 offline，且优先于落后 / 分叉", async () => {
    const offline = upstreamCase({ fetchCode: -2, revList: "0\t0" });
    const snapshot = await inspectSourceUpdate(offline.root, offline.repo, {
      runProcess: offline.run,
      env: {},
      fetchUpstream: true,
    });
    expect(snapshot.upstreamState).toBe("offline");

    // 离线时即使本地还有脏文件 / 陈旧引用，也如实报 offline。
    const offlineDirty = upstreamCase({
      fetchCode: -2,
      revList: "0\t4",
      dirtyLines: [" M app-electron/src/renderer/a.tsx"],
    });
    expect(
      (
        await inspectSourceUpdate(offlineDirty.root, offlineDirty.repo, {
          runProcess: offlineDirty.run,
          env: {},
          fetchUpstream: true,
        })
      ).upstreamState,
    ).toBe("offline");
  });

  it("rev-list 读不到上游分支时退回 unknown", async () => {
    const { root, repo, run } = upstreamCase({ revList: null });
    const snapshot = await inspectSourceUpdate(root, repo, { runProcess: run, env: {} });
    expect(snapshot.upstreamState).toBe("unknown");
    expect(snapshot.upstreamAhead).toBe(0);
    expect(snapshot.localAhead).toBe(0);
  });

  it("deriveUpstreamState：判定顺序固定（offline > diverged > behind > ahead > synced）", () => {
    const base = {
      upstreamOffline: false,
      upstreamChecked: true,
      hasConflictRisk: false,
      localAhead: 0,
      upstreamAhead: 0,
      dirty: false,
    };
    expect(deriveUpstreamState({ ...base, upstreamOffline: true, upstreamChecked: false })).toBe(
      "offline",
    );
    expect(deriveUpstreamState({ ...base, hasConflictRisk: true, upstreamAhead: 2 })).toBe(
      "diverged",
    );
    expect(deriveUpstreamState({ ...base, upstreamAhead: 2 })).toBe("behind");
    expect(deriveUpstreamState({ ...base, localAhead: 1 })).toBe("ahead");
    expect(deriveUpstreamState({ ...base, dirty: true })).toBe("ahead");
    expect(deriveUpstreamState(base)).toBe("synced");
    expect(deriveUpstreamState({ ...base, upstreamChecked: false })).toBe("unknown");
  });

  it("defaultRunProcess：超时后结束子进程并返回 code -2", async () => {
    const dir = freshDir("timeout-proc");
    const result = await defaultRunProcess(
      process.execPath,
      ["-e", "setTimeout(() => {}, 30000)"],
      { cwd: dir, timeoutMs: 250 },
    );
    expect(result.code).toBe(-2);
  }, 20000);
});
