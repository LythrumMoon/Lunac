// app-electron/tests/uiVisualGate.test.ts
// Batch 5：`scripts/ui-visual-gate.mjs` 的自测。
//
// 两条断言最重要：
//   ① 对**当前真实仓库**跑一遍必须退出码 0（否则这道门禁本身就在挡路）；
//   ② 对合成的坏样本必须**真能抓住**缺失 CSS / `scrollIntoView(`（否则它是摆设）。
//
// 全部通过 CLI（`node scripts/ui-visual-gate.mjs [--root <dir>]`）驱动：脚本是纯 ESM、
// 没有 `.d.ts`，走子进程既不污染类型检查，也顺带验证了退出码语义。扫描 < 2s。

import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { afterAll, describe, expect, it } from "vitest";

const APP_ROOT = resolve(__dirname, "..");
const GATE_SCRIPT = resolve(APP_ROOT, "scripts", "ui-visual-gate.mjs");

/** 造一个临时渲染层目录（测试结束统一删）。 */
const tempRoots: string[] = [];
function makeTempRoot(name: string): string {
  const dir = mkdtempSync(join(tmpdir(), `lunac-ui-gate-${name}-`));
  tempRoots.push(dir);
  return dir;
}
afterAll(() => {
  for (const dir of tempRoots) {
    rmSync(dir, { recursive: true, force: true });
  }
});

/** 把 `{ 相对路径: 内容 }` 落到临时根目录下。 */
function seed(dir: string, files: Record<string, string>): void {
  for (const [rel, text] of Object.entries(files)) {
    const path = join(dir, rel);
    mkdirSync(join(path, ".."), { recursive: true });
    writeFileSync(path, text, "utf8");
  }
}

/** 跑门禁：`root` 缺省时扫仓库真实渲染层。 */
function gate(root?: string): { status: number | null; stdout: string; stderr: string } {
  const args = root ? [GATE_SCRIPT, "--root", root] : [GATE_SCRIPT];
  const run = spawnSync(process.execPath, args, { cwd: APP_ROOT, encoding: "utf8" });
  return { status: run.status, stdout: run.stdout ?? "", stderr: run.stderr ?? "" };
}

/** `expect(run.status).toBe(0)` 的失败信息带上门禁自己的输出，排查才不用重跑。 */
function expectPass(run: { status: number | null; stdout: string; stderr: string }): void {
  expect(run.status, `stdout:\n${run.stdout}\nstderr:\n${run.stderr}`).toBe(0);
}

/** 一份「最小但完整」的合规样式表（门禁要的四个关键类都在）。 */
const GOOD_CSS = [
  ".lunac-selection-capsule {",
  "  position: fixed;",
  "  z-index: 60;",
  "}",
  ".lunac-preview-menu {",
  "  position: relative;",
  "}",
  ".lunac-preview-menu__trigger {",
  "  position: relative;",
  "  z-index: 2;",
  "}",
  ".lunac-preview-menu__panel {",
  "  position: absolute;",
  "  top: 100%;",
  "  z-index: 40;",
  "}",
].join("\n");

describe("ui-visual-gate on the real repository", () => {
  it("exits 0 and reports a clean scan", () => {
    const run = gate();
    expectPass(run);
    expect(run.stdout).toContain("ui-visual-gate: OK");
  });

  it("passes on a synthetic clean tree", () => {
    const dir = makeTempRoot("clean");
    seed(dir, {
      "styles/tokens.css": GOOD_CSS,
      "windows/chat/Chat.tsx":
        'export const A = () => <div className="lunac-selection-capsule" />;\n',
    });
    const run = gate(dir);
    expectPass(run);
  });
});

describe("missing CSS definitions", () => {
  it("fails when a required key overlay class has no style definition", () => {
    const dir = makeTempRoot("missing");
    seed(dir, {
      // 只有胶囊；下拉菜单那三个类故意缺失。
      "styles/tokens.css":
        ".lunac-selection-capsule { position: fixed; z-index: 60; }\n",
      "windows/chat/Chat.tsx":
        'export const A = () => <div className="lunac-selection-capsule" />;\n',
    });
    const run = gate(dir);
    expect(run.status).toBe(1);
    expect(run.stderr).toContain("missing-style-def");
    expect(run.stderr).toContain(".lunac-preview-menu__panel");
    expect(run.stderr).toContain(".lunac-preview-menu");
  });

  it("fails when the capsule lacks position: fixed / z-index", () => {
    const dir = makeTempRoot("incomplete");
    seed(dir, {
      "styles/tokens.css": GOOD_CSS.replace(
        ".lunac-selection-capsule {\n  position: fixed;\n  z-index: 60;\n}",
        ".lunac-selection-capsule {\n  display: inline-flex;\n}",
      ),
    });
    const run = gate(dir);
    expect(run.status).toBe(1);
    expect(run.stderr).toContain("style-def-incomplete");
    expect(run.stderr).toContain("styles/tokens.css:");
  });

  it("fails when the seamless dropdown trigger gets a dangling position: absolute", () => {
    const dir = makeTempRoot("trigger-abs");
    seed(dir, {
      "styles/tokens.css":
        GOOD_CSS + "\n.lunac-preview-menu__trigger { position: absolute; }\n",
    });
    const run = gate(dir);
    expect(run.status).toBe(1);
    expect(run.stderr).toContain("dropdown-trigger-absolute");
  });
});

describe("forbidden patterns", () => {
  it("prints file:line for scrollIntoView( and native <select>", () => {
    const dir = makeTempRoot("forbidden");
    seed(dir, {
      "styles/tokens.css": GOOD_CSS,
      "windows/chat/Chat.tsx": [
        "export const A = () => {",
        "  el.scrollIntoView({ block: 'nearest' });",
        "  return <select value='a' />;",
        "};",
      ].join("\n"),
    });
    const run = gate(dir);
    expect(run.status).toBe(1);
    expect(run.stderr).toContain("windows/chat/Chat.tsx:2");
    expect(run.stderr).toContain("[scrollIntoView]");
    expect(run.stderr).toContain("windows/chat/Chat.tsx:3");
    expect(run.stderr).toContain("[native-select]");
  });

  it("ignores forbidden words written inside comments", () => {
    const dir = makeTempRoot("comments");
    seed(dir, {
      "styles/tokens.css": GOOD_CSS,
      "windows/chat/Chat.tsx": [
        "// 禁用 <select>，永不写 scrollIntoView(",
        "/* 也禁用 cursor: grab */",
        "export const A = () => <div />;",
      ].join("\n"),
    });
    expectPass(gate(dir));
  });

  it("allows ::-webkit-scrollbar only in tokens.css", () => {
    const ok = makeTempRoot("scrollbar-ok");
    seed(ok, {
      "styles/tokens.css": GOOD_CSS + "\n::-webkit-scrollbar { width: 8px; }\n",
    });
    expectPass(gate(ok));

    const bad = makeTempRoot("scrollbar-bad");
    seed(bad, {
      "styles/tokens.css": GOOD_CSS,
      "styles/pet.css": ".x::-webkit-scrollbar { width: 4px; }\n",
    });
    const run = gate(bad);
    expect(run.status).toBe(1);
    expect(run.stderr).toContain("styles/pet.css:1");
    expect(run.stderr).toContain("[scrollbar-style]");
  });

  it("rejects cursor: grab / grabbing anywhere in the renderer styles", () => {
    const dir = makeTempRoot("grab");
    seed(dir, {
      "styles/tokens.css": GOOD_CSS + "\n.x { cursor: grab; }\n.y { cursor: grabbing; }\n",
    });
    const run = gate(dir);
    expect(run.status).toBe(1);
    expect(run.stderr.match(/\[cursor-grab\]/g)?.length).toBe(2);
  });
});

describe("UI emoji", () => {
  it("rejects emoji inside tsx labels", () => {
    const dir = makeTempRoot("emoji");
    seed(dir, {
      "styles/tokens.css": GOOD_CSS,
      "windows/chat/Chat.tsx":
        "export const A = () => <button>\u{1F680} 发送</button>;\n",
    });
    const run = gate(dir);
    expect(run.status).toBe(1);
    expect(run.stderr).toContain("[ui-emoji]");
    expect(run.stderr).toContain("windows/chat/Chat.tsx:1");
  });

  it("allows monochrome symbols and typographic arrows", () => {
    const dir = makeTempRoot("symbols");
    seed(dir, {
      "styles/tokens.css": GOOD_CSS,
      "windows/chat/Chat.tsx":
        'export const A = () => <span className="lunac-selection-capsule">✓ 已完成 →</span>;\n',
    });
    expectPass(gate(dir));
  });
});
