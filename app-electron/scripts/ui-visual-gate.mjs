// app-electron/scripts/ui-visual-gate.mjs
// UI 改动后的真实视觉 / DOM 回归门禁（Batch 5）。
//
// 为什么要有它：渲染层的三类事故都**不会**让 `tsc` 或 `vitest` 变红 ——
//   ① 写了个 `lunac-*` 类名却没写 CSS（元素直接裸奔、位置全丢）；
//   ② 顺手写下 `docs/forbidden.md` 里明令禁止的写法（`scrollIntoView(`、
//      原生 `<select`、`cursor: grab`、非 `tokens.css` 的滚动条样式）；
//   ③ 把 emoji 塞进按钮 / 菜单文案（禁令 §禁用 2 第 12 条）。
// 这里用一次确定性静态扫描把它们挡在合并之前：纯 Node ESM、零外部依赖、
// 全仓库扫描 < 2s。
//
// 用法：`npm run check:ui-gate`（= `node scripts/ui-visual-gate.mjs`）
//       `node scripts/ui-visual-gate.mjs --root <renderer 目录>`（测试用）

import { readdirSync, readFileSync } from "node:fs";
import { dirname, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
/** 默认扫描根：`app-electron/src/renderer`。 */
export const DEFAULT_ROOT = resolve(HERE, "..", "src", "renderer");

/**
 * 关键交互 / 浮层类的样式定义要求。
 *
 * ⚠️ `.lunac-preview-dropdown` 在本仓库里的实际名字是 `.lunac-preview-menu__panel`
 *    （同一张无缝下拉：触发器 `.lunac-preview-menu__trigger` + 面板 `__panel`，
 *    见 `src/renderer/styles/tokens.css`），这里按**真实类名**校验，不去编一个不存在的类。
 */
export const REQUIRED_CLASS_DEFS = [
  {
    selector: ".lunac-selection-capsule",
    label: "划词引用胶囊（浮层）",
    mustContain: [
      { re: /position\s*:\s*fixed\b/, why: "必须脱离文档流浮在选区上方（position: fixed）" },
      { re: /z-index\s*:\s*-?\d+/, why: "必须声明 z-index，否则会被面板/抽屉盖住" },
    ],
  },
  {
    selector: ".lunac-preview-menu",
    label: "预览区下拉菜单（容器）",
    mustContain: [{ re: /position\s*:\s*relative\b/, why: "面板以它为定位参照" }],
  },
  {
    selector: ".lunac-preview-menu__trigger",
    label: "预览区下拉菜单（触发器）",
    mustContain: [{ re: /position\s*:\s*relative\b/, why: "与面板等宽对缝，必须自持定位" }],
  },
  {
    selector: ".lunac-preview-menu__panel",
    label: "预览区下拉菜单（面板）",
    mustContain: [
      { re: /position\s*:\s*absolute\b/, why: "下拉面板必须贴着触发器绝对定位" },
      { re: /z-index\s*:\s*-?\d+/, why: "必须声明 z-index" },
    ],
  },
];

/** 违禁项（`docs/forbidden.md`）：命中即失败，零容忍。 */
export const FORBIDDEN_PATTERNS = [
  {
    id: "scrollIntoView",
    re: /scrollIntoView\s*\(/,
    message: "禁用 scrollIntoView( —— 会连带滚动祖先列表（禁令 §禁用 2 第 30 条）",
  },
  {
    id: "native-select",
    re: /<select[\s>/]/,
    message: "禁用原生 <select> —— WebView2 透明窗口不渲染它的弹层（禁令 §禁用 2 第 13 条）",
  },
  {
    id: "cursor-grab",
    re: /cursor\s*:\s*grab(?:bing)?\b/,
    message: "禁用 cursor: grab / grabbing（窗口透明区域手感错位）",
  },
  {
    id: "scrollbar-style",
    re: /::-webkit-scrollbar/,
    message: "滚动条样式只允许写在 tokens.css 的全局规则里（禁令 §禁用 2 第 15 条）",
    onlyForbiddenOutside: "tokens.css",
  },
];

/**
 * 常见 UI Emoji（禁令 §禁用 2 第 12 条：UI 文案不得内嵌 emoji 当图标）。
 *
 * 刻意**不**包含 `✓`(U+2713) / `→`(U+2192) 这类单色符号与排版箭头 ——
 * 它们是禁令明确允许的状态符号与文案标点，混进来只会制造假红。
 */
const EMOJI_RE =
  /[\u{1F000}-\u{1FAFF}\u{FE0F}\u{2705}\u{274C}\u{2728}\u{2764}\u{2B50}\u{2B55}\u{2600}\u{2601}\u{2614}\u{2615}\u{26A0}\u{26BD}\u{2702}\u{2708}\u{2709}\u{270A}\u{270B}\u{270C}\u{2714}\u{2716}\u{2733}\u{2734}\u{2744}\u{2747}\u{274E}\u{2753}\u{2754}\u{2755}\u{2757}\u{2795}\u{2796}\u{2797}\u{27B0}\u{27BF}]/u;

/** 递归收集指定后缀的文件（按路径排序，输出稳定）。 */
export function collectFiles(root, exts) {
  const out = [];
  const walk = (dir) => {
    let entries;
    try {
      entries = readdirSync(dir, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries.sort((a, b) => a.name.localeCompare(b.name))) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (exts.some((e) => entry.name.endsWith(e))) out.push(full);
    }
  };
  walk(root);
  return out;
}

/** 读成 `{ path, rel, text }` 列表；`rel` 一律用 `/` 分隔、相对扫描根。 */
export function loadSources(root, exts) {
  return collectFiles(root, exts).map((path) => ({
    path,
    rel: relative(root, path).split(sep).join("/"),
    text: readFileSync(path, "utf8"),
  }));
}

/** 收集本次门禁要扫的全部源文件：渲染层 `.tsx` + 样式表 `.css`。 */
export function loadRendererSources(root = DEFAULT_ROOT) {
  return loadSources(root, [".tsx", ".css"]);
}

/** 把一段注释里的字符换成空格（保留换行）——总行数不变，行号仍准确。 */
function blankKeepingNewlines(chunk) {
  return chunk.replace(/[^\n\r]/g, " ");
}

/**
 * 把注释内容替换成空格（保留换行与总行数）——
 * 这样后面所有正则都不会被「注释里提到的 `<select>`」误伤，行号也仍然准确。
 *
 * 只看注释符、不做引号状态机：JSX 文本里的 `don't` 会让引号状态一直错到行尾，
 * 反而把真正的注释当成代码。宁可少扫一行，也不要假红。
 */
export function stripComments(text, lineComments = true) {
  const withoutBlocks = text.replace(/\/\*[\s\S]*?\*\//g, (m) => blankKeepingNewlines(m));
  if (!lineComments) return withoutBlocks;
  return withoutBlocks
    .split("\n")
    .map((line) => {
      const at = line.indexOf("//");
      return at < 0 ? line : line.slice(0, at) + blankKeepingNewlines(line.slice(at));
    })
    .join("\n");
}

/** 第 `index` 个字符所在的行号（1 基）。 */
export function lineAt(text, index) {
  let line = 1;
  for (let i = 0; i < index && i < text.length; i += 1) if (text[i] === "\n") line += 1;
  return line;
}

/** 从 CSS 里枚举 `选择器 { 声明 }` 规则（内层规则同样能命中，`@media` 不影响取选择器）。 */
export function* cssRules(css) {
  // CSS 里只有 `/* … */` 注释（`//` 不是合法注释，别把它当行注释吞掉）。
  const clean = stripComments(css, false);
  const re = /([^{}]+)\{([^{}]*)\}/g;
  let m;
  while ((m = re.exec(clean)) !== null) {
    yield { selector: m[1].trim(), body: m[2], index: m.index };
  }
}

/** 选择器里是否**精确**选中了该类（`.lunac-a` 不得命中 `.lunac-a__b`）。 */
function selectorHasClass(selector, cls) {
  const name = cls.replace(/^\./, "");
  const re = new RegExp(`\\.${name}(?![\\w-])`);
  return re.test(selector);
}

/**
 * 检查 (a)：关键交互 / 浮层类必须有真实样式定义，且无缝下拉不允许出现
 * 把触发器顶走的悬空 `position: absolute`。
 */
export function checkStyleDefs(sources) {
  const violations = [];
  const cssSources = sources.filter((s) => s.rel.endsWith(".css"));
  const found = new Map(); // selector -> { body, rel, index, text }

  for (const src of cssSources) {
    for (const rule of cssRules(src.text)) {
      for (const def of REQUIRED_CLASS_DEFS) {
        if (!selectorHasClass(rule.selector, def.selector)) continue;
        // 只认「无状态前缀」的基线规则（`.lunac-x`，而不是 `[data-open] .lunac-x`）：
        // 选择器里带空白 / 组合符就说明它是有条件的，不是那条基线定义。
        if (rule.selector !== def.selector) continue;
        if (!found.has(def.selector)) {
          found.set(def.selector, { ...rule, rel: src.rel, text: src.text });
        }
      }
      // 无缝下拉的冲突检测：触发器被写成 absolute 就会和面板错位。
      if (
        selectorHasClass(rule.selector, ".lunac-preview-menu__trigger") &&
        /position\s*:\s*absolute\b/.test(rule.body)
      ) {
        violations.push({
          rule: "dropdown-trigger-absolute",
          file: src.rel,
          line: lineAt(src.text, rule.index),
          message: `下拉触发器 \`${rule.selector}\` 声明了悬空的 position: absolute，` +
            "会与无缝面板脱开（触发器必须 position: relative）",
        });
      }
    }
  }

  for (const def of REQUIRED_CLASS_DEFS) {
    const hit = found.get(def.selector);
    if (!hit) {
      violations.push({
        rule: "missing-style-def",
        file: "styles/*.css",
        line: 0,
        message: `缺少 \`${def.selector}\`（${def.label}）的样式定义`,
      });
      continue;
    }
    for (const req of def.mustContain) {
      if (!req.re.test(hit.body)) {
        violations.push({
          rule: "style-def-incomplete",
          file: hit.rel,
          line: lineAt(hit.text, hit.index),
          message: `\`${def.selector}\`（${def.label}）${req.why}`,
        });
      }
    }
  }
  return violations;
}

/** 检查 (b)：禁令零容忍扫描（注释不算 —— 注释里写「不要用 <select>」是对的）。 */
export function checkForbidden(sources) {
  const violations = [];
  for (const src of sources) {
    const isCss = src.rel.endsWith(".css");
    // CSS 里没有 `//` 行注释（`url(https://…)` 会被误吞），只有 `/* … */`。
    const clean = stripComments(src.text, !isCss);
    const lines = clean.split("\n");
    for (const pat of FORBIDDEN_PATTERNS) {
      if (pat.onlyForbiddenOutside && src.rel.endsWith(pat.onlyForbiddenOutside)) continue;
      for (let i = 0; i < lines.length; i += 1) {
        if (pat.re.test(lines[i])) {
          violations.push({
            rule: pat.id,
            file: src.rel,
            line: i + 1,
            message: pat.message,
          });
        }
      }
    }
  }
  return violations;
}

/** 检查 (c)：UI 文案里的 emoji（只看 `.tsx`，注释与单色符号不算）。 */
export function checkUiEmoji(sources) {
  const violations = [];
  for (const src of sources) {
    if (!src.rel.endsWith(".tsx")) continue;
    const lines = stripComments(src.text).split("\n");
    for (let i = 0; i < lines.length; i += 1) {
      const m = EMOJI_RE.exec(lines[i]);
      if (m) {
        const code = m[0].codePointAt(0).toString(16).toUpperCase().padStart(4, "0");
        violations.push({
          rule: "ui-emoji",
          file: src.rel,
          line: i + 1,
          message: `UI 文案里内嵌了 emoji（U+${code}）—— 只用纯文字或线性 SVG（禁令 §禁用 2 第 12 条）`,
        });
      }
    }
  }
  return violations;
}

/** 跑完三道检查，返回全部违规（空数组 = 通过）。 */
export function runGate(root = DEFAULT_ROOT) {
  const sources = loadRendererSources(root);
  return {
    scanned: sources.length,
    violations: [
      ...checkStyleDefs(sources),
      ...checkForbidden(sources),
      ...checkUiEmoji(sources),
    ],
  };
}

/** CLI 入口：打印 `文件:行号` 清单，有违规就非 0 退出。 */
function main(argv) {
  const rootFlag = argv.indexOf("--root");
  const root = rootFlag >= 0 && argv[rootFlag + 1] ? resolve(argv[rootFlag + 1]) : DEFAULT_ROOT;
  const { scanned, violations } = runGate(root);
  if (violations.length === 0) {
    console.log(`ui-visual-gate: OK（扫描 ${scanned} 个渲染层文件，0 条违规）`);
    return 0;
  }
  console.error(`ui-visual-gate: FAIL（${violations.length} 条违规）`);
  for (const v of violations) {
    console.error(`  ${v.file}:${v.line}  [${v.rule}] ${v.message}`);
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
