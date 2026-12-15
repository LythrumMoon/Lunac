import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterAll, describe, expect, it, vi } from "vitest";

import {
  SELF_UPDATE_CONFIG_RELATIVE,
  SOURCE_DIR_ENV,
  SOURCE_MARKERS,
  classifySelfUpdateTiers,
  defaultRunProcess,
  detectSourceRepo,
  findSourceRoot,
  inspectSourceUpdate,
  isSourceRepo,
  npmCommand,
  parsePorcelainPath,
  parseSelfUpdateConfig,
  readSelfUpdateConfig,
  runSelfHotUpdate,
  selfUpdateConfigPath,
  selfUpdateEnv,
  tierCodes,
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

type Call = { command: string; args: string[]; cwd: string };

/** 假子进程：按脚本返回退出码，并记录每次调用。 */
function fakeRun(handler: (call: Call) => { code: number; tail: string[] }): {
  run: RunProcess;
  calls: Call[];
} {
  const calls: Call[] = [];
  const run: RunProcess = async (command, args, options) => {
    const call = { command, args: [...args], cwd: options.cwd };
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
