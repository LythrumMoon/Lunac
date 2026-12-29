// core-agent/src/quality_gates.rs
// Batch 5：Lunac Agent 自身三大短板的三条确定性门禁（**零额外模型调用**）。
//
// 为什么要有这两个模块：
//   · 用户把「优化一下 / 帮我看看」这类**没有落点**的提示交给 agent 时，模型只能靠
//     一轮轮 Read / Grep / Glob 去「猜」用户想改哪里 —— 实测刷十几轮只读，最后仍然
//     猜错目标文件。这里在第 3 轮只读就插一句收敛指令：先写清「目标文件 + 根因假设」
//     （3 条以内），要么直接动手，要么问**一个**最关键的澄清问题。
//   · 跨层改动（TSX 里新加的类名忘了写 CSS、preload 调了没有 `ipcMain.handle` 的通道、
//     顺手写下 `scrollIntoView(` 这类禁令）在纯文本回答里永远看不出来。收口前做一次
//     确定性自查，把「漏掉的环」直接摆给模型。
//
// 本文件**只有纯函数**（除 `audit_cross_layer_closure` 读盘外）：判定不依赖模型、
// 不依赖网络，可单测；代价是几百微秒的字符串扫描，对每回合的 token 账零影响。

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

// ── ① 模糊需求先收敛（Intent Convergence Gate）──────────────────────

/// 提示词「短」的上限（字符数）。超过这个长度通常是带上下文的描述，不再判为模糊。
const AMBIGUOUS_MAX_CHARS: usize = 120;

/// 宽泛动词 / 模糊抱怨：出现这些词却没有具体落点时，用户自己也不知道要改哪儿。
const VAGUE_VERBS: &[&str] = &[
    "优化",
    "看看",
    "看一下",
    "修一下",
    "改下",
    "改一下",
    "调一下",
    "有问题",
    "不对",
    "帮我看看",
    "帮我修",
    "有点怪",
    "不太对",
    "整理一下",
];

/// 含糊但**不**构成「有落点」的通用词：`a` / `i` 之类不算，只列能指到具体文件的后缀。
const PATH_MARKERS: &[&str] = &[
    "/", "\\", ".rs", ".ts", ".tsx", ".js", ".jsx", ".css", ".json", ".py", ".toml", ".md",
];

/// 报错堆栈 / 行号标记：出现任何一个说明用户已经给出了可定位的线索。
const STACK_MARKERS: &[&str] = &[
    "panicked at",
    "Traceback",
    "stack trace",
    "error[E",
    "at line ",
    "行号",
    "第 ",
    "TS2",
    "TS7",
    "error TS",
    "Uncaught",
    "TypeError",
    "ReferenceError",
];

/// 该提示词是否「模糊到必须先收敛」。
///
/// 判据（三条同时成立才为真）：
///   1. 短（字符数 <= `AMBIGUOUS_MAX_CHARS`）；
///   2. 不含任何可定位线索 —— 没有文件路径 / 后缀、没有行号、没有报错堆栈；
///   3. 含宽泛动词或模糊抱怨（`VAGUE_VERBS`）。
///
/// 明确的任务（「把 a.tsx 里的 X 改成 Y」「core-agent 的 cargo test 挂在哪一行」）
/// 一定命中第 2 条的反面，因此不会被误判成模糊。
pub fn is_ambiguous_user_prompt(prompt: &str) -> bool {
    let text = prompt.trim();
    if text.is_empty() || text.chars().count() > AMBIGUOUS_MAX_CHARS {
        return false;
    }
    let lower = text.to_lowercase();
    if PATH_MARKERS.iter().any(|m| text.contains(m)) {
        return false;
    }
    if STACK_MARKERS.iter().any(|m| text.contains(m) || lower.contains(&m.to_lowercase())) {
        return false;
    }
    VAGUE_VERBS.iter().any(|v| text.contains(v))
}

/// 第 `rounds` 轮只读之后下发的收敛指令：**停止盲扫**，先用 3 条以内要点说清
/// 「目标文件 + 根因假设」，然后二选一 —— 直接动手改，或向用户提 1 个最关键的澄清问题。
pub fn intent_converge_hint(rounds: usize) -> String {
    format!(
        "[先收敛再动手] 已经连续 {rounds} 轮只读探索，用户的需求仍然没有落点。\
现在立刻停止大范围扫描（不要再发新的 Glob / 全仓 Grep / Read 整目录），\
先用 **3 条以内的要点**把结论写清楚：\n\
1. 目标文件（具体路径，最多 2 个）；\n\
2. 你判断的根因假设（一句话）；\n\
3. 准备改哪一处符号 / 哪几行。\n\
写完就二选一：(a) 依据上面 3 条直接动手改（Edit / ApplyPatch / Write 落盘）；\
或 (b) 只要还有歧义，就向用户提出 **1 个** 最关键的澄清问题并停手等回答，\
不要继续靠猜读下去。"
    )
}

// ── ② 跨层改动清单自查（Cross-Layer Closure Audit）────────────────

/// 一条自查警告。`category` 是稳定的机器可读分类（测试与前端按它分支）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosureWarning {
    pub category: &'static str,
    pub file: String,
    pub message: String,
}

/// 阻塞级分类：命中这些就值得让模型再收口修一轮。
pub const BLOCKING_CATEGORIES: &[&str] = &[
    "tsx-css-missing",
    "forbidden-pattern",
    "ipc-mismatch",
    // G1-1：新增/改动的 `/api/...` 路由没有任何消费者。
    "route-consumer-closure",
    // G1-2：PowerShell 脚本 BOM 红线 / `//` 注释 / 语法错。
    "ps1-and-bom-gate",
    // G2-1：L1 运行态冒烟（`npm run check:runtime-smoke`）实跑失败。
    "runtime-smoke-failed",
];

/// 渲染层根目录（相对仓库根）。
const RENDERER_PREFIX: &str = "app-electron/src/renderer/";
/// 样式表所在目录：TSX 里出现的 `lunac-*` 类名必须在这里的 CSS 里有定义。
const STYLES_PREFIX: &str = "app-electron/src/renderer/styles/";

/// 去掉 `//` 与 `/* … */` 注释（**保留换行**，所以行号不变）。
///
/// 为什么必须去：仓库里的注释大量出现「不要用 `<select>`」「不准 `scrollIntoView(`」这类
/// 说明文字（`docs/forbidden.md` 的要求就写在注释里）。不去注释，违禁扫描会把它们
/// 当成真实用法报出来 —— 假阳比漏报更快把这条门禁变成噪音。
///
/// 只在 `.css` 里把 `/* */` 当注释（CSS 没有 `//` 行注释，`url(https://…)` 会被误吞）。
fn strip_comments(text: &str, line_comments: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i < bytes.len() {
                if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    i += 2;
                    break;
                }
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            continue;
        }
        if line_comments && bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // 按字符（不是字节）推进，避免把多字节 UTF-8 拆坏。
        let ch = text[i..].chars().next().unwrap_or('\u{fffd}');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// 违禁模式：禁令出处见 `docs/forbidden.md`（第 13 / 30 条等）。
///
/// 只列**能靠文本判定**的那几条 —— `cursor: grab` 这种纯手感问题不靠模型解释，
/// 出现在渲染层就一定是错（用户明确要求「零容忍」）。
fn forbidden_patterns() -> &'static [(&'static str, regex::Regex)] {
    // 每回合收尾都会跑一次自查：字面量正则只编译一次，行为与现编现用完全一致。
    static R: OnceLock<Vec<(&'static str, regex::Regex)>> = OnceLock::new();
    R.get_or_init(|| {
        vec![
            ("scrollIntoView", regex::Regex::new(r"scrollIntoView\s*\(").unwrap()),
            ("native-select", regex::Regex::new(r"<select[\s>]").unwrap()),
            (
                "cursor-grab",
                regex::Regex::new(r"cursor\s*:\s*grab(?:bing)?\b").unwrap(),
            ),
            (
                "scrollbar-style",
                regex::Regex::new(r"::-webkit-scrollbar").unwrap(),
            ),
        ]
    })
    .as_slice()
}

/// 归一化路径：把反斜杠换成正斜杠、丢掉 `./` 前缀，便于前缀比较。
fn normalize_path(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let s = s.strip_prefix("./").unwrap_or(&s).to_string();
    s
}

/// `rel` 是否在 `prefix` 目录下（`prefix` 以 `/` 结尾）。
fn under_prefix(rel: &str, prefix: &str) -> bool {
    rel.starts_with(prefix)
}

/// Batch B：临时/草稿/缓存目录下的文件不参与跨层闭环自查。
///
/// 为什么：`.scratch/` `tmp/` `cache/` 里的一次性验证脚本与轨迹文件（如
/// `gsv/verify.ps1`、`harness-trace.jsonl`）不是产品代码，把它们算进「跨层改动清单」
/// 只会产出噪声警告，逼模型去给临时文件补 CSS/preload 闭环。
///
/// **只看项目内的相对路径**：绝对路径里的 `/\Temp\`（OS 临时目录）不算数 ——
/// 单测工作区就建在 `std::env::temp_dir()` 下，把它一起筛掉等于把整条门禁关死。
pub(crate) fn is_scratch_or_temp_path(rel: &str) -> bool {
    const SCRATCH_ROOT_SEGMENTS: &[&str] = &[".scratch/", ".tmp/", "tmp/", "cache/", "temp/"];
    let lower = rel.replace('\\', "/").to_ascii_lowercase();
    let rel_lower = lower.trim_start_matches('/');
    SCRATCH_ROOT_SEGMENTS
        .iter()
        .any(|seg| rel_lower.starts_with(seg))
}

/// 收集某目录下所有 `.css` 文件（递归；目录不存在则空）。
fn collect_css_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    collect_by_ext(dir, "css", &mut out);
    out
}

fn collect_by_ext(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_by_ext(&path, ext, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some(ext) {
            out.push(path);
        }
    }
}

/// 全部 CSS 文本合并（一次 `audit_cross_layer_closure` 只读一次）。
fn load_all_css(cwd: &Path) -> String {
    let mut buf = String::new();
    for f in collect_css_files(&cwd.join(STYLES_PREFIX.trim_end_matches('/'))) {
        if let Ok(text) = std::fs::read_to_string(&f) {
            buf.push_str(&text);
            buf.push('\n');
        }
    }
    buf
}

/// TSX 里出现的 `lunac-*` **类名**（去重、有序）。
///
/// 三类必须排除，否则会假阳：
///   · CSS 自定义属性 `var(--lunac-accent-rgb)` —— 前面是 `--`，那不是类名；
///   · 长标识符的一部分，例如 HTTP 头名 `x-lunac-token` —— `lunac-token` 前面
///     紧挨着标识符字符（字母 / 数字 / `-` / `_`），它根本不是独立的类名；
///   · 纯编号的 `lunac-2`（版本名 / 实验名，`lunac-step-2` 仍保留）。
fn lunac_classes_in(text: &str) -> BTreeSet<String> {
    static R: OnceLock<regex::Regex> = OnceLock::new();
    let re = R.get_or_init(|| regex::Regex::new(r"lunac-[a-z0-9]+(?:[-_]+[a-z0-9]+)*").unwrap());
    re.find_iter(text)
        .filter(|m| {
            // `var(--lunac-x)` / `getPropertyValue("--lunac-x")` 里的变量名不是类名。
            !text[..m.start()].ends_with("--")
        })
        // `x-lunac-token` 这类长标识符里的片段不是类名：命中位置前面若还粘着
        // 字母 / 数字 / `-` / `_`，就说明它是更长标识符的一部分
        // （HTTP 头名 `x-lunac-token` 粘的是 `-`，也要排除）。
        .filter(|m| {
            !text[..m.start()]
                .chars()
                .next_back()
                .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
        })
        .map(|m| m.as_str().to_string())
        .filter(|c| {
            !c.strip_prefix("lunac-")
                .is_some_and(|rest| rest.chars().all(|ch| ch.is_ascii_digit()))
        })
        .collect()
}

/// CSS 里是否**定义**了该类（`.lunac-xxx` 后跟分隔符，避免 `.lunac-a` 命中 `.lunac-a-b`）。
fn css_defines(css: &str, class: &str) -> bool {
    let needle = format!(".{class}");
    let bytes = css.as_bytes();
    let mut from = 0usize;
    while let Some(idx) = css[from..].find(&needle) {
        let start = from + idx;
        let end = start + needle.len();
        from = end;
        // 命中位置前不能是 `-` 或字母数字（`.foo-lunac-x` 不算定义 `lunac-x`）。
        let prev_ok = match start.checked_sub(1).and_then(|i| bytes.get(i)) {
            Some(b) => !(*b as char).is_ascii_alphanumeric() && *b != b'-' && *b != b'_',
            None => true,
        };
        if !prev_ok {
            continue;
        }
        // 后一个字符必须是分隔符：空格 / `{` / `,` / `:` / `.` / `[` / `,` / 行尾 / `>` / `+`
        let next_ok = match bytes.get(end) {
            None => true,
            Some(b) => !(*b as char).is_ascii_alphanumeric() && *b != b'-' && *b != b'_',
        };
        if next_ok {
            return true;
        }
    }
    false
}

/// 测试文件里只用来「断言这个类不该被渲染出来」的 DOM 选择器字符串。
///
/// 例：`expect(document.querySelector(".lunac-popover")).toBeNull()` —— 这里提到
/// 类名恰恰是在断言它已经不存在，**本来就不该有 CSS**。不做这一步排除，只要测试
/// 文件被改动到，每个这类断言都会变成一条假阳的 `tsx-css-missing` 挡下收口。
///
/// 判据：类名只出现在 `querySelector(` / `querySelectorAll(` / `.closest(` /
/// `.matches(` 的字符串实参里（引号前紧跟该调用的 `(`）。
fn only_in_dom_selector_string(text: &str, class: &str) -> bool {
    // 选择器调用的函数名（去掉尾部 `(`），用于确认那个 `(` 属于谁。
    const SELECTOR_CALLS: [&str; 4] = ["querySelector", "querySelectorAll", ".closest", ".matches"];
    let mut saw_real = false;
    for line in text.lines() {
        let Some(pos) = line.find(class) else {
            continue;
        };
        let before = line[..pos].trim_end();
        let before = before.strip_suffix('.').unwrap_or(before);
        let inside_selector = before.strip_suffix(['"', '\'', '`']).is_some_and(|head| {
            let head = head.trim_end();
            let Some(call) = head.strip_suffix('(') else {
                return false;
            };
            let call = call.trim_end();
            SELECTOR_CALLS.iter().any(|name| call.ends_with(name))
        });
        if !inside_selector {
            saw_real = true;
        }
    }
    !saw_real
}

/// 该 TSX 文本里仅用于 `data-*` / 测试占位的类名可以跳过（例如 `data-testid` 里
/// 恰巧提到一类名字，或只是注释里写到的类名）。
///
/// 判据：类名只出现在 `data-*="..."` 属性值或 `//` / `/* */` 注释里 ⇒ 不是真实样式钩子。
fn only_in_test_or_data_attr(text: &str, class: &str) -> bool {
    let mut saw_real = false;
    for line in text.lines() {
        if !line.contains(class) {
            continue;
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with("//") || trimmed.starts_with('*') || trimmed.starts_with("/*") {
            continue;
        }
        // `data-xxx="lunac-yyy"` 这种出现在引号里、且引号前是 `data-` 属性的，跳过。
        if let Some(pos) = line.find(class) {
            let before = &line[..pos];
            let data_attr = before
                .rfind("data-")
                .is_some_and(|i| before[i..].contains('=') || before[i..].contains("=\""));
            if !data_attr {
                saw_real = true;
            }
        }
    }
    !saw_real
}

// ── G1-1 / G1-2 / G1-3 确定性闭环门禁的辅助函数 ─────────────────────

/// 路由声明所在目录前缀（改了这里的 `.rs` 才算动了对外接口）。
const ROUTE_PREFIX: &str = "lunac-daemon/src/routes/";
/// 核心 crate 前缀：`/api/...` 路由也可能声明在这里。
const CORE_CRATE_PREFIX: &str = "crates/lunac-core/src/";
/// 前端消费者扫描根目录。
const APP_SRC_PREFIX: &str = "app-electron/src";
/// 桌宠 HTML 宿主也算一个消费者。
const PET_HOST_HTML: &str = "crates/lunac-core/src/pet/host.html";

/// G1-1：从 Rust 路由文件里提取声明的 `/api/...` 路径字面量（去重、保序）。
///
/// `#[cfg(test)]` 之后的整段跳过：测试里造的假路由不是真实对外接口。
fn extract_api_routes(text: &str) -> Vec<String> {
    let head = match text.find("#[cfg(test)]") {
        Some(i) => &text[..i],
        None => text,
    };
    static R: OnceLock<regex::Regex> = OnceLock::new();
    let re = R.get_or_init(|| regex::Regex::new(r#""(/api/[A-Za-z0-9_\-./{}:]*)"#).unwrap());
    let mut out: Vec<String> = Vec::new();
    for cap in re.captures_iter(head) {
        let route = cap[1].trim_end_matches('/').to_string();
        // `/api` 这种空壳不算一条真实路由。
        if route.len() > 5 && !out.contains(&route) {
            out.push(route);
        }
    }
    out
}

/// G1-1：把 `app-electron/src` 下所有 `.ts`/`.tsx`/`.js`/`.mjs`（排除 `tests/` 与
/// `*.test.*`）与 `host.html` 的文本合并成一份消费者语料。
fn load_route_consumers(cwd: &Path) -> String {
    let mut buf = String::new();
    let src = cwd.join(APP_SRC_PREFIX);
    if src.is_dir() {
        collect_consumer_text(&src, &mut buf);
    }
    if let Ok(html) = std::fs::read_to_string(cwd.join(PET_HOST_HTML)) {
        buf.push_str(&html);
        buf.push('\n');
    }
    buf
}

fn collect_consumer_text(dir: &Path, buf: &mut String) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            if name == "tests" {
                continue;
            }
            collect_consumer_text(&path, buf);
        } else {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            let wanted = matches!(ext, "ts" | "tsx" | "js" | "mjs");
            if wanted && !name.contains(".test.") {
                if let Ok(t) = std::fs::read_to_string(&path) {
                    buf.push_str(&t);
                    buf.push('\n');
                }
            }
        }
    }
}

/// G1-1：`route` 是否在消费者语料里被引用；带 `{param}` 的按前缀匹配。
///
/// 还要认 `host.html` 的占位源写法：`crates/lunac-core/src/pet/host.html` 里写的是
/// `https://lunac.pet/fs/…`，由 `lunac-daemon/src/routes/pet.rs` 在响应时替换成
/// `/api/pet/`。不认这一层，`/api/pet/**` 就会被阻塞级门禁误判成孤儿路由。
fn route_has_consumer(route: &str, consumers: &str) -> bool {
    static HOST_ALIAS: OnceLock<regex::Regex> = OnceLock::new();
    let alias = HOST_ALIAS.get_or_init(|| {
        regex::Regex::new(r"https?://lunac\.pet(/[A-Za-z0-9_\-./{}:]*)").unwrap()
    });
    let find = |needle: &str| -> bool {
        consumers.contains(needle)
            || alias
                .captures_iter(consumers)
                .any(|c| format!("/api/pet{}", &c[1]).contains(needle))
    };
    match route.find('{') {
        Some(i) => {
            let prefix = route[..i].trim_end_matches('/');
            !prefix.is_empty() && find(prefix)
        }
        None => find(route),
    }
}

/// G1-2：构造 PowerShell 脚本模板字符串的 `.ts` / `.rs` 文件判定。
fn looks_like_ps_template(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    low.contains("powershell")
        || low.contains("move-item")
        || low.contains("start-process")
        || low.contains("set-content")
}

/// G1-2：`Set-Content … -Encoding UTF8` 写 JSON（PowerShell 5.1 会写 BOM）。
fn set_content_utf8_json_line(text: &str) -> Option<(usize, String)> {
    for (i, line) in text.lines().enumerate() {
        let low = line.to_ascii_lowercase();
        if low.contains("set-content")
            && low.contains("-encoding")
            && (low.contains("utf8") || low.contains("utf-8"))
            && low.contains("json")
        {
            return Some((i + 1, line.trim().to_string()));
        }
    }
    None
}

/// G1-2：PowerShell 脚本里出现 C 风格 `//` 注释行（PS 只认 `#`）。
///
/// `inside_string` 为真时（`.ts` / `.rs` 里的脚本模板）只认字符串字面量开头的行，
/// 否则会把宿主语言自己的 `//` 注释误判成 PS 注释。
///
/// 测试模块（`#[cfg(test)]` 及其之后）整段跳过：门禁自己的反例夹具**必须**含
/// `"// comment\n…"` 这种坏脚本，否则这条规则就没法被测到；扫测试夹具等于让门禁
/// 永远自我报警（Batch B）。
fn ps_slash_comment_line(text: &str, inside_string: bool) -> Option<(usize, String)> {
    let test_mod_line = text
        .lines()
        .position(|l| l.trim_start().starts_with("#[cfg(test)]"))
        .map(|i| i + 1);
    for (i, line) in text.lines().enumerate() {
        let ln = i + 1;
        if let Some(cut) = test_mod_line {
            if ln >= cut {
                break;
            }
        }
        let trimmed = line.trim_start();
        let cand = if inside_string {
            let stripped = trimmed.trim_start_matches(['"', '\'', '`']);
            if stripped.len() == trimmed.len() {
                continue;
            }
            stripped
        } else {
            trimmed
        };
        if cand.starts_with("//") {
            return Some((ln, line.trim().to_string()));
        }
    }
    None
}

/// G1-2：用 PowerShell 官方 Parser 校验 `.ps1` 语法零错误（仅 Windows 下执行）。
fn powershell_parse_error(abs: &Path) -> Option<String> {
    if !cfg!(windows) || !abs.is_file() {
        return None;
    }
    let path = abs.to_string_lossy().replace('\'', "''");
    let script = format!(
        "$t=$null;$e=$null;[void][System.Management.Automation.Language.Parser]::ParseFile('{path}',[ref]$t,[ref]$e);\
         if($e.Count -gt 0){{ $e | ForEach-Object {{ Write-Output $_.Message }}; exit 1 }}"
    );
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .ok()?;
    if out.status.success() {
        return None;
    }
    let msg = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Some(if msg.is_empty() {
        "PowerShell 语法解析失败".to_string()
    } else {
        msg.replace('\n', " ")
    })
}

/// G1-3：统计每个宿主窗口副作用 IPC 被多少个独立的 `useEffect(` 块调用。
fn ipc_use_effect_owners(text: &str) -> Vec<(&'static str, usize)> {
    const IPS: &[&str] = &["resizeLauncher", "setBounds", "setAlwaysOnTop"];
    static R: OnceLock<regex::Regex> = OnceLock::new();
    let re = R.get_or_init(|| regex::Regex::new(r"useEffect\s*\(").unwrap());
    let starts: Vec<usize> = re.find_iter(text).map(|m| m.end()).collect();
    let chunks: Vec<&str> = starts
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let end = starts.get(i + 1).copied().unwrap_or(text.len());
            &text[*s..end]
        })
        .collect();
    IPS.iter()
        .map(|ipc| (*ipc, chunks.iter().filter(|c| c.contains(ipc)).count()))
        .collect()
}

/// 跨层改动清单自查：对**本次修改过的文件**做确定性检查
/// （G1-1 / G1-2 / G1-3 三条闭环门禁 + 原有的 4 条提醒）。
///
/// 返回的警告列表为空 = 没有发现漏环。调用方按 `BLOCKING_CATEGORIES` 决定是否要
/// 挡下这次收口、让模型补一轮。
pub fn audit_cross_layer_closure(modified_files: &[PathBuf], cwd: &Path) -> Vec<ClosureWarning> {
    let mut warnings: Vec<ClosureWarning> = Vec::new();
    let files: Vec<(String, String)> = modified_files
        .iter()
        .map(|p| {
            let abs = if p.is_absolute() {
                p.clone()
            } else {
                cwd.join(p)
            };
            // `rel` 一律相对 `cwd`：下面所有判定（`app-electron/src/renderer/` 这类前缀、
            // `.tsx` / `.css` 后缀）都要求它是相对的，绝对路径会整段漏判。
            let rel = normalize_path(abs.strip_prefix(cwd).unwrap_or(&abs));
            let text = std::fs::read_to_string(&abs).unwrap_or_default();
            (rel, text)
        })
        // Batch B：项目内 `.scratch/` `tmp/` `cache/` 下的临时文件不参与闭环审计。
        // 必须按 `rel`（项目内相对路径）判 —— 绝对路径里的 OS 临时目录不算数。
        .filter(|(rel, _)| !is_scratch_or_temp_path(rel))
        .collect();

    // G2（Slice G2）：下面 (a) TSX↔CSS 漏环 / (b) UI 违禁词 / (c) IPC 对账 /
    // (d) ui-gate 提醒 / (f) 孤儿路由 / (h) 单一 owner IPC 都是 **Lunac 私有的静态规则**
    // （写死了 `app-electron/` 的目录结构、`docs/forbidden.md` 的违禁词）。
    // 只有工作区自己在 `.lunac/gates.json` 里声明 `lunacStaticAudit: true` 才跑；
    // 没有这份配置的项目一条都不跑 —— 绝不拿 Lunac 的仓库结构去误报别人的代码。
    let lunac_static = lunac_static_audit_enabled(cwd);

    // (a) TSX ↔ CSS 漏环：TSX 里新加的 `lunac-*` 类名在样式表里找不到定义。
    let mut css_cache: Option<String> = None;
    let mut ui_touched = false;
    for (rel, text) in &files {
        if !lunac_static {
            continue;
        }
        if !(rel.ends_with(".tsx") || rel.ends_with(".jsx")) {
            continue;
        }
        let css = css_cache.get_or_insert_with(|| load_all_css(cwd)).as_str();
        // 测试文件里的类名可能是「断言它不存在」的选择器字符串（见下），不算样式钩子。
        let is_test_file = rel.ends_with(".test.tsx")
            || rel.ends_with(".test.ts")
            || rel.ends_with(".spec.tsx")
            || rel.ends_with(".spec.ts")
            || rel.starts_with("app-electron/tests/");
        for class in lunac_classes_in(text) {
            if css_defines(css, &class) {
                continue;
            }
            if only_in_test_or_data_attr(text, &class) {
                continue;
            }
            if is_test_file && only_in_dom_selector_string(text, &class) {
                continue;
            }
            warnings.push(ClosureWarning {
                category: "tsx-css-missing",
                file: rel.clone(),
                message: format!(
                    "类名 `.{}` 在 styles/ 下没有任何 CSS 定义（TSX 写了样式钩子却没写样式）",
                    class
                ),
            });
        }
    }

    // (b) Forbidden 模式自查：只扫渲染层的 `.ts` / `.tsx` / `.css`（注释不算）。
    let patterns = forbidden_patterns();
    for (rel, text) in &files {
        if !lunac_static {
            continue;
        }
        if !under_prefix(rel, RENDERER_PREFIX) {
            continue;
        }
        let is_renderer_src = rel.ends_with(".ts") || rel.ends_with(".tsx") || rel.ends_with(".css");
        if !is_renderer_src {
            continue;
        }
        let clean = strip_comments(text, !rel.ends_with(".css"));
        for (label, re) in patterns {
            // 滚动条全局规则只允许写在 `tokens.css`（禁令 §禁用 2 第 15 条）。
            if *label == "scrollbar-style" && rel.ends_with("tokens.css") {
                continue;
            }
            if re.is_match(&clean) {
                let line = clean
                    .lines()
                    .position(|l| re.is_match(l))
                    .map(|i| i + 1)
                    .unwrap_or(0);
                warnings.push(ClosureWarning {
                    category: "forbidden-pattern",
                    file: rel.clone(),
                    message: format!("命中违禁项 `{}`（第 {} 行，见 docs/forbidden.md）", label, line),
                });
            }
        }
    }

    // (c) IPC 通道漏环：preload / renderer 里的 `ipcRenderer.invoke("…")` 必须有
    //     对应的 `ipcMain.handle("…")`（或 `ipcMain.on`，少数单向通道用 on）。
    let mut renderer_or_preload = false;
    let mut invoked: BTreeSet<String> = BTreeSet::new();
    static RE_INVOKE: OnceLock<regex::Regex> = OnceLock::new();
    let re_invoke = RE_INVOKE
        .get_or_init(|| regex::Regex::new(r#"ipcRenderer\.invoke\(\s*["']([^"']+)["']"#).unwrap());
    for (rel, text) in &files {
        if !lunac_static {
            continue;
        }
        if !(under_prefix(rel, "app-electron/src/preload/")
            || under_prefix(rel, RENDERER_PREFIX))
        {
            continue;
        }
        renderer_or_preload = true;
        for cap in re_invoke.captures_iter(text) {
            if let Some(ch) = cap.get(1) {
                invoked.insert(ch.as_str().to_string());
            }
        }
    }
    if renderer_or_preload && !invoked.is_empty() {
        // 主进程侧的通道集合：扫 `app-electron/src/main/` 下所有 `.ts`。
        let mut main_files = Vec::new();
        collect_by_ext(&cwd.join("app-electron/src/main"), "ts", &mut main_files);
        let mut main_text = String::new();
        for f in &main_files {
            if let Ok(t) = std::fs::read_to_string(f) {
                main_text.push_str(&t);
                main_text.push('\n');
            }
        }
        static RE_HANDLE: OnceLock<regex::Regex> = OnceLock::new();
        let re_handle = RE_HANDLE.get_or_init(|| {
            regex::Regex::new(r#"ipcMain\.(?:handle|handleOnce|on)\(\s*["']([^"']+)["']"#).unwrap()
        });
        // 只收**真正的注册调用**给出的通道名（`ipcMain.handle("x", …)` 里的字面量）。
        //
        // ⚠️ 为什么不再「把 main 里所有 `lunac:*` 字面量都算已注册」：main 侧也会
        //    `webContents.send("lunac:xxx")` 往渲染层推送，那是完全相反的方向；
        //    把它算成已注册会让「前端 invoke 了一个没人 handle 的通道」静默漏掉。
        //    写成 `ipcMain.handle(CHANNEL, …)` 的常量形式确实识别不到 —— 那种情况下
        //    多报一条（假阳）也比漏报安全，且一眼能在清单里看出来。
        let registered: BTreeSet<String> = re_handle
            .captures_iter(&main_text)
            .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
            .collect();
        let owner = files
            .iter()
            .find(|(rel, _)| {
                under_prefix(rel, "app-electron/src/preload/") || under_prefix(rel, RENDERER_PREFIX)
            })
            .map(|(rel, _)| rel.clone())
            .unwrap_or_else(|| "app-electron/src/preload/index.ts".to_string());
        for ch in &invoked {
            if !registered.contains(ch) {
                warnings.push(ClosureWarning {
                    category: "ipc-mismatch",
                    file: owner.clone(),
                    message: format!(
                        "通道 `{}` 有 `ipcRenderer.invoke` 但 main 侧没有对应的 `ipcMain.handle`",
                        ch
                    ),
                });
            }
        }
    }

    // (d) UI 改动视觉门禁提醒：改了渲染层的 `.tsx` / `.css` 就得跑一次 `check:ui-gate`。
    for (rel, _) in &files {
        if under_prefix(rel, RENDERER_PREFIX) && (rel.ends_with(".tsx") || rel.ends_with(".css")) {
            ui_touched = true;
        }
    }
    if ui_touched && lunac_static {
        warnings.push(ClosureWarning {
            category: "ui-gate-reminder",
            file: "app-electron/package.json".to_string(),
            message: "本回合改了渲染层 UI：请在 app-electron 下运行 `npm run check:ui-gate` 复核视觉/DOM 回归".to_string(),
        });
    }

    // (e) Rust 改动回归门禁提醒（Plan A · P1-A）：改了任意 `.rs` 就得跑一次后端快速门禁
    //     —— `cargo check --tests -j 1` + `scripts/check-backend-gate.ps1`。
    //
    //     「本回合到底跑没跑过」只有调用方知道（它看得到工具入参里的命令字符串），所以
    //     这里只负责「改过 .rs 就提一条」，`lib.rs` 在 `turn_ran_rust_gate` 时按 category
    //     把这条滤掉 —— 与 `ui-gate-reminder` 完全同款的分工，函数签名不用加参数。
    //     非阻塞：提醒补跑，不挡收口。
    if let Some(rel) = files.iter().map(|(rel, _)| rel).find(|rel| rel.ends_with(".rs")) {
        warnings.push(ClosureWarning {
            category: "rust-gate-reminder",
            file: rel.clone(),
            message: "本回合改了 Rust 源码：请补跑 `cargo check --tests -j 1` 或 `scripts/check-backend-gate.ps1`（没跑过就等于没有回归证据）".to_string(),
        });
    }

    // (g) 收尾审计：仓库根目录新冒出的游离临时脚本 / 日志（`tmp_*.ps1` / `_*.py` / `*.log`）。
    //     脚本改源码会绕过编辑台账 ⇒ 回合双快照抓不到改动，回滚 / 分支直接失效。
    //     非阻塞（category 不在 BLOCKING_CATEGORIES），但必须在交差前提醒清理。
    for stray in crate::scratch_audit::scan_root_stray_files(cwd) {
        warnings.push(ClosureWarning {
            category: "stray-temp-script",
            file: stray.file,
            message: stray.message,
        });
    }

    // (f) G1-1 route-consumer-closure（阻塞）：改了路由文件里声明的 `/api/...`，
    //     前端 / 主进程 / host.html 里必须至少有一处真实消费者，否则就是孤儿路由。
    //     只在 `app-electron/src` 存在时跑（独立 crate 的单测环境没有前端树，不误报）。
    if lunac_static && cwd.join(APP_SRC_PREFIX).is_dir() {
        let mut orphans: Vec<(String, String)> = Vec::new();
        for (rel, text) in &files {
            let is_route_file = under_prefix(rel, ROUTE_PREFIX) && rel.ends_with(".rs")
                || under_prefix(rel, CORE_CRATE_PREFIX) && rel.ends_with(".rs");
            if !is_route_file {
                continue;
            }
            let routes = extract_api_routes(text);
            if routes.is_empty() {
                continue;
            }
            // 语料只在真的扫到路由字面量时才加载，避免无谓的全树 IO。
            let consumers = load_route_consumers(cwd);
            for route in routes {
                if !route_has_consumer(&route, &consumers) {
                    orphans.push((rel.clone(), route));
                }
            }
        }
        if !orphans.is_empty() {
            let list = orphans
                .iter()
                .map(|(f, r)| format!("{r}（{f}）"))
                .collect::<Vec<_>>()
                .join("、");
            warnings.push(ClosureWarning {
                category: "route-consumer-closure",
                file: orphans[0].0.clone(),
                message: format!(
                    "以下 `/api/...` 路由在前端 / 主进程 / host.html 里没有任何消费者：{list}。请补上调用方或删掉孤儿路由"
                ),
            });
        }
    }

    // (g) G1-2 ps1-and-bom-gate（阻塞）：PowerShell 5.1 的 `Set-Content -Encoding UTF8`
    //     会写出 BOM，Node/Rust 读 JSON 直接炸；PS 里写 `//` 注释是语法错（只认 `#`）。
    //     还必须语法零错误 —— 用 PowerShell 官方 Parser 校验。
    for (rel, text) in &files {
        let abs = if Path::new(rel).is_absolute() {
            PathBuf::from(rel)
        } else {
            cwd.join(rel)
        };
        let is_ps1 = rel.ends_with(".ps1");
        let is_ts_or_rs = rel.ends_with(".ts") || rel.ends_with(".rs");
        if !is_ps1 && !(is_ts_or_rs && looks_like_ps_template(text)) {
            continue;
        }
        if is_ps1 {
            if let Some((ln, line)) = set_content_utf8_json_line(text) {
                warnings.push(ClosureWarning {
                    category: "ps1-and-bom-gate",
                    file: rel.clone(),
                    message: format!(
                        "第 {ln} 行用 `Set-Content -Encoding UTF8` 写 JSON（PowerShell 5.1 会带 BOM）：{line} —— 必须改成 `New-Object System.Text.UTF8Encoding($false)` + `[System.IO.File]::WriteAllText`"
                    ),
                });
            }
        }
        if let Some((ln, line)) = ps_slash_comment_line(text, !is_ps1) {
            warnings.push(ClosureWarning {
                category: "ps1-and-bom-gate",
                file: rel.clone(),
                message: format!(
                    "PowerShell 脚本第 {ln} 行出现 C 风格 `//` 注释（PS 只认 `#`）：{line} —— 请改成 `#`"
                ),
            });
        }
        if is_ps1 {
            if let Some(err) = powershell_parse_error(&abs) {
                warnings.push(ClosureWarning {
                    category: "ps1-and-bom-gate",
                    file: rel.clone(),
                    message: format!("PowerShell 语法校验未通过：{err}"),
                });
            }
        }
    }

    // (h) G1-3 single-owner-ipc（非阻塞，渐进收紧）：同一个 `.tsx` 组件里 ≥2 个独立
    //     `useEffect` 抢同一个宿主窗口副作用 IPC，就是在跨层状态上打地鼠。
    for (rel, text) in &files {
        if !lunac_static {
            continue;
        }
        if !(under_prefix(rel, RENDERER_PREFIX) && rel.ends_with(".tsx")) || rel.contains("/tests/")
        {
            continue;
        }
        for (ipc, owners) in ipc_use_effect_owners(text) {
            if owners >= 2 {
                warnings.push(ClosureWarning {
                    category: "single-owner-ipc",
                    file: rel.clone(),
                    message: format!(
                        "组件内有 {owners} 个独立的 `useEffect` 都在调 `{ipc}`：请收口成单一调度函数（唯一入口），禁止多个 effect 抢同一个窗口副作用"
                    ),
                });
            }
        }
    }

    // (i) G4-1 monolith-growth（非阻塞提醒）：防巨石化 —— 新建源码文件 > 800 行，或
    //     历史巨石（原 > 1,500 行）单回合净增 > 80 行，都提示把新增逻辑抽成子模块。
    //     git 不可用（无 `.git` 的临时目录）时整条短路，绝不误报。
    warnings.extend(audit_monolith_growth(&files, cwd));

    warnings
}

// ── ⑤ G4-1：防巨石化门禁（Monolith Growth Gate）────────────────────

/// 新建源码文件的硬上限：超过就是一块新巨石，必须按子职责拆文件。
const NEW_FILE_MAX_LINES: usize = 800;
/// 历史巨石阈值：原文件已超过它，本回合只许「只减不增」。
const LEGACY_MONOLITH_LINES: usize = 1500;
/// 历史巨石单回合允许的净增行数（5–15 行胶水接入绰绰有余）。
const LEGACY_MONOLITH_MAX_DELTA: usize = 80;

/// 参与「防巨石化」统计的源码后缀（`.json` / `.md` / `.ps1` 不算）。
fn is_monolith_tracked_src(rel: &str) -> bool {
    [".rs", ".ts", ".tsx", ".js", ".jsx", ".css"]
        .iter()
        .any(|ext| rel.ends_with(ext))
}

/// 纯测试文件（`tests/` 目录、`.test.` / `.spec.` 后缀）：不计入巨石账。
fn is_monolith_test_file(rel: &str) -> bool {
    let rel = rel.replace('\\', "/");
    rel.contains("/tests/")
        || rel.starts_with("tests/")
        || rel.contains(".test.")
        || rel.contains(".spec.")
}

/// 非测试源码行数：`.rs` 只数 `#[cfg(test)]` 之前的产品代码，其它后缀数全部行。
///
/// 单测动辄上千行，算进巨石账只会让这条门禁立刻变成噪音。
pub fn non_test_line_count(rel: &str, text: &str) -> usize {
    let total = text.lines().count();
    if !rel.ends_with(".rs") {
        return total;
    }
    match text
        .lines()
        .position(|l| l.trim_start().starts_with("#[cfg(test)]"))
    {
        Some(i) => i,
        None => total,
    }
}

/// 纯函数版防巨石化判定（不读盘、不碰 git，单测可直接覆盖）。
///
/// `old_lines` = 改动前的非测试行数（`None` = 新建文件）。命中任一条件即返回
/// `monolith-growth` 警告：
///   1. 新建文件 > `NEW_FILE_MAX_LINES`（800 行）；
///   2. 历史巨石（原 > 1,500 行）本回合净增 > `LEGACY_MONOLITH_MAX_DELTA`（80 行）。
pub fn check_monolith_growth(
    rel: &str,
    old_lines: Option<usize>,
    new_lines: usize,
) -> Option<ClosureWarning> {
    if is_monolith_test_file(rel) || !is_monolith_tracked_src(rel) {
        return None;
    }
    match old_lines {
        None => {
            if new_lines > NEW_FILE_MAX_LINES {
                return Some(ClosureWarning {
                    category: "monolith-growth",
                    file: rel.to_string(),
                    message: format!(
                        "新建源码文件 {new_lines} 行（硬上限 {NEW_FILE_MAX_LINES} 行，默认 ≤ 600 行）：请按子职责拆成多个小文件，别让新文件一开始就是巨石"
                    ),
                });
            }
            None
        }
        Some(old) => {
            if old > LEGACY_MONOLITH_LINES && new_lines > old + LEGACY_MONOLITH_MAX_DELTA {
                return Some(ClosureWarning {
                    category: "monolith-growth",
                    file: rel.to_string(),
                    message: format!(
                        "历史巨石 {old} → {new_lines} 行（净增 {} 行，原文件已超 {LEGACY_MONOLITH_LINES} 行）：新增逻辑请抽成独立子模块，原文件只留 5–15 行胶水接入",
                        new_lines - old
                    ),
                });
            }
            None
        }
    }
}

/// 取 `git show HEAD:<rel>` 的旧内容（`Ok(None)` = HEAD 里没有这个路径 ⇒ 新建）。
/// `Err(())` = git 不可用（无 `.git` / 没有 HEAD 提交），调用方整条短路。
fn git_head_content(rel: &str, cwd: &Path) -> Result<Option<String>, ()> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .arg("show")
        .arg(format!("HEAD:{rel}"))
        .output()
        .map_err(|_| ())?;
    if out.status.success() {
        return Ok(Some(String::from_utf8_lossy(&out.stdout).to_string()));
    }
    let err = String::from_utf8_lossy(&out.stderr).to_lowercase();
    if err.contains("exists on disk, but not in") || err.contains("does not exist in") {
        return Ok(None);
    }
    Err(())
}

/// G4-1：对本回合改动的源码文件跑一次防巨石化门禁。
///
/// 旧行数来自 `git show HEAD:<rel>`；git 不可用就直接返回空（纯临时目录单测不误报）。
fn audit_monolith_growth(files: &[(String, String)], cwd: &Path) -> Vec<ClosureWarning> {
    let mut warnings = Vec::new();
    for (rel, text) in files {
        if is_monolith_test_file(rel) || !is_monolith_tracked_src(rel) {
            continue;
        }
        let old_lines = match git_head_content(rel, cwd) {
            Ok(Some(old_text)) => Some(non_test_line_count(rel, &old_text)),
            Ok(None) => None,
            Err(()) => return warnings,
        };
        let new_lines = non_test_line_count(rel, text);
        if let Some(w) = check_monolith_growth(rel, old_lines, new_lines) {
            warnings.push(w);
        }
    }
    warnings
}

/// 把警告列表格式化成**极简清单**（模型可读的一段纯文本）；空列表返回 `None`。
pub fn format_closure_audit_nudge(warnings: &[ClosureWarning]) -> Option<String> {
    if warnings.is_empty() {
        return None;
    }
    let mut out = String::from("[跨层改动自查] 本回合改动有以下漏环，请立刻补齐后再收口：\n");
    for (i, w) in warnings.iter().enumerate() {
        out.push_str(&format!(
            "{}. [{}] {} —— {}\n",
            i + 1,
            w.category,
            w.file,
            w.message
        ));
    }
    out.push_str("每一项都要在处理完后如实说明改了哪里；`ui-gate-reminder` 只提示跑门禁，不必改代码。");
    Some(out)
}

/// 是否含有**阻塞级**警告（决定要不要挡下收口、让模型补一轮）。
pub fn has_blocking_warning(warnings: &[ClosureWarning]) -> bool {
    warnings
        .iter()
        .any(|w| BLOCKING_CATEGORIES.contains(&w.category))
}

// ── ④ G2：工作区声明式门禁配置（`.lunac/gates.json`）─────────────────
//
// Slice G2：这一节以前把 **Lunac 自己的门禁** 写死在 Rust 里 ——
// `app-electron/scripts/smoke-runtime.mjs`、`crates/` / `lunac-daemon/` 这些路径、
// `docs/forbidden.md` 的 UI 违禁词、`app-electron` 的 IPC 对账。这套 agent 一旦装到
// **别的项目**，就等于拿着 Lunac 的仓库结构去审别人的代码（0 污染彻底失守）。
//
// 现在全部改成「工作区自己声明」：项目根放一份 `.lunac/gates.json`。
// **没有这份配置 ⇒ 一条 Lunac 私有门禁都不跑**（见 `load_workspace_gates`）。

/// 工作区门禁配置的相对路径（相对仓库根）。
pub const WORKSPACE_GATES_REL: &str = ".lunac/gates.json";

/// 运行态冒烟命令的默认超时（毫秒）。
const DEFAULT_RUNTIME_SMOKE_TIMEOUT_MS: u64 = 60_000;

/// `runtimeSmoke`：改到 `matchPaths` 里的路径就实跑 `command`（在工作目录 `cwd` 下）。
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeSmokeGate {
    /// 要执行的命令，交给系统 shell（Windows `cmd /C`，其他平台 `sh -c`）。
    #[serde(default)]
    pub command: String,
    /// 命令的工作目录（相对仓库根；留空 = 仓库根）。
    #[serde(default)]
    pub cwd: String,
    /// 触发路径（相对仓库根的前缀或精确路径）；**空数组 = 任意修改都触发**。
    #[serde(default)]
    pub match_paths: Vec<String>,
    /// 超时（毫秒）；未配置走 `DEFAULT_RUNTIME_SMOKE_TIMEOUT_MS`。
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

/// `preWriteContract`：写前 4 行契约门禁的工作区配置。
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreWriteContractConfig {
    /// 总开关（缺省 true：写了这一节就是想开）。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 架构层名 → 该层的路径前缀列表。
    #[serde(default)]
    pub layers: BTreeMap<String, Vec<String>>,
}

fn default_true() -> bool {
    true
}

/// 工作区门禁声明（`.lunac/gates.json` 的整个文档）。
///
/// 字段全部可选：没写的段落 = 那条门禁在这个工作区里不存在。
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceGatesConfig {
    /// 运行态冒烟门禁；不配 = 不跑。
    #[serde(default)]
    pub runtime_smoke: Option<RuntimeSmokeGate>,
    /// 是否开启 **Lunac 私有** 静态审计（UI 违禁词 / IPC 对账 / 孤儿路由 /
    /// TSX↔CSS 漏环 / 单一 owner IPC）。缺省 false ⇒ 其他项目零误报。
    #[serde(default)]
    pub lunac_static_audit: bool,
    /// 写前 4 行契约门禁；不配 = 沿用内置判据。
    #[serde(default)]
    pub pre_write_contract: Option<PreWriteContractConfig>,
}

/// 读取工作区声明式门禁配置 `<cwd>/.lunac/gates.json`。
///
/// 文件不存在 / 读不出来 / 不是合法 JSON ⇒ `None`（调用方据此**整体跳过** Lunac
/// 私有门禁，绝不拿 Lunac 的仓库结构去套别的项目）。
pub fn load_workspace_gates(cwd: &Path) -> Option<WorkspaceGatesConfig> {
    let raw = std::fs::read_to_string(cwd.join(WORKSPACE_GATES_REL)).ok()?;
    // PowerShell 5.1 的 `Set-Content -Encoding UTF8` 会写 BOM：先剥掉再解析。
    serde_json::from_str::<WorkspaceGatesConfig>(raw.trim_start_matches('\u{feff}')).ok()
}

/// 该工作区是否显式开启了 Lunac 私有静态审计（`lunacStaticAudit: true`）。
fn lunac_static_audit_enabled(cwd: &Path) -> bool {
    load_workspace_gates(cwd)
        .map(|g| g.lunac_static_audit)
        .unwrap_or(false)
}

/// 一条修改路径是否命中工作区声明的某条 `matchPaths` 规则。
///
/// · 路径先归一到「相对 cwd + 正斜杠」（绝对路径会先剥掉 cwd 前缀）；
/// · 规则以 `/` 结尾（`crates/`）按目录前缀匹配，否则按「精确命中 或 目录前缀」匹配
///   （`scripts/hot-deploy.ps1` 精确命中，`lunac-daemon` 也认 `lunac-daemon/x.rs`）。
fn path_matches_gate(path: &Path, cwd: &Path, pattern: &str) -> bool {
    let rel_path = path.strip_prefix(cwd).unwrap_or(path);
    let rel = normalize_path(rel_path);
    let pat = pattern
        .replace('\\', "/")
        .trim_start_matches("./")
        .trim_end_matches('/')
        .to_string();
    if pat.is_empty() {
        return false;
    }
    if pattern.ends_with('/') || pattern.ends_with('\\') {
        return rel.starts_with(&format!("{pat}/"));
    }
    rel == pat || rel.starts_with(&format!("{pat}/"))
}

/// 改动路径是否命中工作区声明的 `runtimeSmoke.matchPaths`。
///
/// 没有 `.lunac/gates.json` / 没配 `runtimeSmoke` ⇒ `false`（这条门禁在工作区里不存在）；
/// `matchPaths` 空数组 ⇒ 「任意修改都触发」（仍要求本回合真的改过文件）。
pub fn should_run_runtime_smoke(modified_files: &[PathBuf], cwd: &Path) -> bool {
    let Some(gate) = load_workspace_gates(cwd).and_then(|g| g.runtime_smoke) else {
        return false;
    };
    if gate.match_paths.is_empty() {
        return !modified_files.is_empty();
    }
    modified_files
        .iter()
        .any(|p| gate.match_paths.iter().any(|pat| path_matches_gate(p, cwd, pat)))
}

/// 用系统 shell 执行一条声明式命令：Windows `cmd /C`、其他平台 `sh -c`。
fn shell_command(command: &str) -> std::process::Command {
    if cfg!(windows) {
        let mut c = std::process::Command::new("cmd");
        c.arg("/C").arg(command);
        c
    } else {
        let mut c = std::process::Command::new("sh");
        c.arg("-c").arg(command);
        c
    }
}

/// 把子进程管道读到 EOF（读失败返回已读部分，绝不 panic）。
fn drain_pipe<R: Read>(mut pipe: Option<R>) -> Vec<u8> {
    let mut buf = Vec::new();
    if let Some(p) = pipe.as_mut() {
        let _ = p.read_to_end(&mut buf);
    }
    buf
}

/// 把子进程输出压成「最后几行」失败摘要（给模型看的，不要整段日志）。
fn tail_summary(stdout: &[u8], stderr: &[u8], max_lines: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    for chunk in [stdout, stderr] {
        for line in String::from_utf8_lossy(chunk).lines() {
            let t = line.trim();
            if !t.is_empty() {
                lines.push(t.to_string());
            }
        }
    }
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join(" | ")
}

/// G2：本回合改到工作区声明的 `runtimeSmoke.matchPaths` 时，实跑 `runtimeSmoke.command`。
///
/// 返回 `None` = 不需要跑 / 跳过 / 通过；返回 `Some` = 失败，调用方把它并进
/// `audit` 列表，由 `runtime-smoke-failed` 阻塞级分类统一打回模型。
///
/// 三条短路保证「工作区没声明就绝不跑」：
///   ① `LUNAC_RUNTIME_SMOKE=0` 闸；② 没有 `.lunac/gates.json` 或没配 `runtimeSmoke`；
///   ③ 改动没命中 `matchPaths`。
pub fn run_runtime_smoke_gate(modified_files: &[PathBuf], cwd: &Path) -> Option<ClosureWarning> {
    if let Ok(v) = std::env::var("LUNAC_RUNTIME_SMOKE") {
        let v = v.trim().to_ascii_lowercase();
        if v == "0" || v == "false" {
            return None;
        }
    }
    let gate = load_workspace_gates(cwd)?.runtime_smoke?;
    let command = gate.command.trim().to_string();
    if command.is_empty() {
        return None;
    }
    if !should_run_runtime_smoke(modified_files, cwd) {
        return None;
    }
    let dir_rel = gate
        .cwd
        .trim()
        .trim_start_matches("./")
        .trim_end_matches('/')
        .to_string();
    let run_dir = if dir_rel.is_empty() {
        cwd.to_path_buf()
    } else {
        cwd.join(&dir_rel)
    };
    let label = if dir_rel.is_empty() {
        command.clone()
    } else {
        format!("{dir_rel}/{command}")
    };
    let timeout = std::time::Duration::from_millis(
        gate.timeout_ms
            .unwrap_or(DEFAULT_RUNTIME_SMOKE_TIMEOUT_MS)
            .max(1),
    );
    let mut cmd = shell_command(&command);
    cmd.current_dir(&run_dir);
    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return Some(ClosureWarning {
                category: "runtime-smoke-failed",
                file: label,
                message: format!("无法启动 `{command}`（cwd={}）：{e}", run_dir.display()),
            })
        }
    };
    let out_pipe = child.stdout.take();
    let err_pipe = child.stderr.take();
    let out_reader = std::thread::spawn(move || drain_pipe(out_pipe));
    let err_reader = std::thread::spawn(move || drain_pipe(err_pipe));
    let deadline = std::time::Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(_) => {
                let _ = child.kill();
                break None;
            }
        }
    };
    // 超时后不再等读线程（孙进程可能还攥着管道写端，join 会把整条收口挂住）。
    let (stdout, stderr) = if timed_out {
        (Vec::new(), Vec::new())
    } else {
        (
            out_reader.join().unwrap_or_default(),
            err_reader.join().unwrap_or_default(),
        )
    };
    if timed_out {
        return Some(ClosureWarning {
            category: "runtime-smoke-failed",
            file: label,
            message: format!(
                "`{command}` 超时未结束（超过 {} ms），已强制终止",
                timeout.as_millis()
            ),
        });
    }
    let Some(status) = status else {
        return Some(ClosureWarning {
            category: "runtime-smoke-failed",
            file: label,
            message: format!("`{command}` 没能拿到退出状态"),
        });
    };
    if status.success() {
        return None;
    }
    let code = status
        .code()
        .map(|c| c.to_string())
        .unwrap_or_else(|| "?".to_string());
    let summary = tail_summary(&stdout, &stderr, 6);
    Some(ClosureWarning {
        category: "runtime-smoke-failed",
        file: label,
        message: if summary.is_empty() {
            format!("运行态冒烟失败（exit {code}）：`{command}` 输出为空")
        } else {
            format!("运行态冒烟失败（exit {code}）：{summary}")
        },
    })
}

// ── ⑥ G3-2：跨层 / 复杂任务「写前 4 行契约」硬门禁（Pre-Write Contract）──

/// 触发「写前契约」的**复杂任务词**：出现任何一个，说明这不是能一把梭的小改动。
const COMPLEX_TASK_MARKERS: &[&str] = &[
    "重构", "根治", "闪退", "闪烁", "体验", "refactor", "crash", "flicker",
];

/// 契约 4 项的判据：每一项给一组同义关键词，**四组全都命中**才算「已出契约」。
const CONTRACT_GROUPS: &[&[&str]] = &[
    // ① 整条调用链端点
    &[
        "调用链", "端点", "call chain", "endpoint", "producer", "消费者", "链路",
    ],
    // ② 单一状态源 / 不变量
    &[
        "不变量", "单一状态源", "单一数据源", "单一事实源", "invariant", "single source",
        "唯一状态", "单调度源",
    ],
    // ③ 改动边界文件
    &[
        "边界文件", "边界", "改动文件", "touch", "boundary", "改动范围", "只改",
    ],
    // ④ 运行态验证命令
    &[
        "验证命令", "验证", "verify", "smoke", "cargo test", "npm run", "vitest",
        "check:",
    ],
];

/// 中文序号清单：`① ② ③ ④` 齐活 ⇒ 也算 4 项结构化契约。
const CONTRACT_CIRCLED: &[&str] = &["①", "②", "③", "④"];

/// 该路径落在哪一个**架构层**（返回层名；识别不出则 `None`）。
///
/// 层名刻意粗粒度：同一层里多个文件互改只算 1 层（普通单文件任务不误拦），
/// 只有真的跨过 `main/` + `renderer/` 或 `app-electron/` + `crates/` 这类边界才 ≥ 2。
fn arch_layer(path: &str) -> Option<&'static str> {
    // 用 `contains` 而不是 `starts_with`：写类工具给的可能是绝对路径，前缀比较会全部漏判。
    for (marker, layer) in [
        ("app-electron/src/main/", "main"),
        ("app-electron/src/renderer/", "renderer"),
        ("app-electron/src/preload/", "preload"),
        ("app-electron/", "app-electron"),
        ("crates/", "crates"),
        ("lunac-daemon/", "daemon"),
        ("core-agent/", "core-agent"),
    ] {
        if path.contains(marker) {
            return Some(layer);
        }
    }
    None
}

/// 提示词是否含「复杂任务词」（重构 / 根治 / 闪退 / 闪烁 / 体验 / refactor …）。
fn prompt_has_complex_task(prompt: &str) -> bool {
    let lower = prompt.to_lowercase();
    COMPLEX_TASK_MARKERS
        .iter()
        .any(|m| prompt.contains(m) || lower.contains(&m.to_lowercase()))
}

/// G3-2：这一问是否需要「写前 4 行契约」。
///
/// 两条充分判据（任一成立即真）：
///   1. `prompt` 含复杂任务词（重构 / 根治 / 闪退 / 闪烁 / 体验 / refactor / crash / flicker）；
///   2. `target_paths` 同时跨越 **≥ 2 个架构层**（`main/` + `renderer/`、`app-electron/` +
///      `crates/` / `lunac-daemon/` 等）。
///
/// 单文件 / 同层改动 ⇒ `false`，绝不误拦。
pub fn requires_pre_write_contract(prompt: &str, target_paths: &[PathBuf]) -> bool {
    if prompt_has_complex_task(prompt) {
        return true;
    }
    let mut layers: BTreeSet<&'static str> = BTreeSet::new();
    for p in target_paths {
        if let Some(layer) = arch_layer(&normalize_path(p)) {
            layers.insert(layer);
        }
    }
    layers.len() >= 2
}

/// G2：按工作区 `.lunac/gates.json` 的 `preWriteContract` 裁定是否需要写前契约。
///
/// `lib.rs` 的调用点拿不到 `cwd`（签名保持 `&prompt, &targets` 不动），所以那边继续走
/// [`requires_pre_write_contract`]；本函数给「能拿到 cwd」的调用方与单测用：
///   · `preWriteContract.enabled == false` ⇒ 整条门禁关闸（连复杂任务词也不拦）；
///   · 配了 `layers` ⇒ **只**用配置里的路径前缀判跨层（不再套 Lunac 写死的层表）；
///   · 没有这份配置 / 没配 `layers` ⇒ 退回内置判据。
pub fn requires_pre_write_contract_in(prompt: &str, target_paths: &[PathBuf], cwd: &Path) -> bool {
    let Some(cfg) = load_workspace_gates(cwd).and_then(|g| g.pre_write_contract) else {
        return requires_pre_write_contract(prompt, target_paths);
    };
    if !cfg.enabled {
        return false;
    }
    if cfg.layers.is_empty() {
        return requires_pre_write_contract(prompt, target_paths);
    }
    if prompt_has_complex_task(prompt) {
        return true;
    }
    let mut layers: BTreeSet<String> = BTreeSet::new();
    for p in target_paths {
        let abs = if p.is_absolute() {
            p.clone()
        } else {
            cwd.join(p)
        };
        let rel = normalize_path(abs.strip_prefix(cwd).unwrap_or(&abs));
        if let Some((name, _)) = cfg.layers.iter().find(|(_, prefixes)| {
            prefixes
                .iter()
                .any(|pre| rel.starts_with(pre.replace('\\', "/").trim_start_matches("./")))
        }) {
            layers.insert(name.clone());
        }
    }
    layers.len() >= 2
}

/// G3-2：模型这段文字里是否已经给出「写前 4 行契约」。
///
/// 两种合法形态，任一成立即算：
///   · **语义 4 项**：调用链/端点、不变量/单一状态源、边界文件、验证命令 —— 四组全中；
///   · **结构化清单**：`① ② ③ ④` 四项俱全。
///
/// 只要命中就放行：这道门只挡「什么都没说就动手」，不做措辞审查。
pub fn has_four_line_contract(assistant_text: &str) -> bool {
    if CONTRACT_CIRCLED.iter().all(|m| assistant_text.contains(m)) {
        return true;
    }
    let lower = assistant_text.to_lowercase();
    CONTRACT_GROUPS.iter().all(|group| {
        group
            .iter()
            .any(|m| assistant_text.contains(m) || lower.contains(&m.to_lowercase()))
    })
}

/// G3-2：写前契约的 4 行模板提醒（短、可照抄）。
pub fn pre_write_contract_nudge() -> String {
    "[写前契约 · 4 行] 这次改动跨层 / 复杂，落盘前先用 4 行写清：\n\
① 整条调用链端点：谁生产 → 走哪个路由/通道 → 谁消费 → 落到哪个 UI / 持久化；\n\
② 单一状态源 / 不变量：唯一调度入口与必须始终成立的条件；\n\
③ 改动边界文件：这次只动哪几个文件（列全路径）；\n\
④ 运行态验证命令：改完拿哪条命令证明它真的通了。\n\
写完这 4 行再发 Write / Edit / ApplyPatch。"
        .to_string()
}

// ── 单测 ────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac_quality_gates_{}_{}",
            name,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(dir: &Path, rel: &str, text: &str) -> PathBuf {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, text).unwrap();
        path
    }

    /// 建一个**带 Lunac 门禁声明**（`.lunac/gates.json`）的临时工作区。
    ///
    /// Slice G2：Lunac 私有静态审计（UI 违禁词 / IPC 对账 / 孤儿路由 / TSX↔CSS 漏环 /
    /// 单一 owner IPC）只在工作区自己声明 `lunacStaticAudit: true` 时才跑，
    /// 所以测这些规则的用例必须先落盘这份声明。
    fn tmp_dir_with_lunac_gates(name: &str) -> PathBuf {
        let dir = tmp_dir(name);
        write(&dir, ".lunac/gates.json", "{\"lunacStaticAudit\": true}");
        dir
    }

    /// 门禁声明夹具：把一段 `runtimeSmoke` 写成 `.lunac/gates.json`。
    fn smoke_gates_json(command: &str, cwd: &str, match_paths: &[&str]) -> String {
        let paths = match_paths
            .iter()
            .map(|p| format!("\"{p}\""))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "{{\"runtimeSmoke\": {{\"command\": \"{command}\", \"cwd\": \"{cwd}\", \"matchPaths\": [{paths}], \"timeoutMs\": 60000}}}}"
        )
    }

    // ── Batch 2：收尾审计门禁（根目录游离临时脚本/日志）──

    #[test]
    fn stray_root_scripts_are_reported_as_warnings() {
        let dir = tmp_dir("stray_scripts");
        write(&dir, "package.json", "{}");
        write(&dir, "tmp_fix.ps1", "Write-Output 'hi'\n");
        write(&dir, "patch.py", "print(1)\n");
        write(&dir, ".scratch/gen.py", "print(2)\n");
        let w = audit_cross_layer_closure(&[], &dir);
        let hit: Vec<&ClosureWarning> = w
            .iter()
            .filter(|w| w.category == "stray-temp-script")
            .collect();
        let files: Vec<&str> = hit.iter().map(|h| h.file.as_str()).collect();
        assert_eq!(files, vec!["patch.py", "tmp_fix.ps1"], "根目录游离脚本必须告警: {w:?}");
        assert!(
            hit.iter().all(|h| h.message.contains("请删除后再交差")),
            "告警文案必须明确要求清理: {hit:?}"
        );
        assert!(!has_blocking_warning(&w), "stray-temp-script 为告警级，不阻塞收口");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clean_root_has_no_stray_script_warning() {
        let dir = tmp_dir("stray_clean");
        write(&dir, "package.json", "{}");
        write(&dir, "README.md", "# ok\n");
        let w = audit_cross_layer_closure(&[], &dir);
        assert!(
            !w.iter().any(|w| w.category == "stray-temp-script"),
            "干净的仓库根不该报: {w:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── Batch B：临时目录过滤只认项目内相对路径 ──

    #[test]
    fn scratch_or_temp_path_filter_matches_project_relative_only() {
        for rel in [
            ".scratch/gsv/verify.ps1",
            ".tmp/out.ts",
            "tmp/run.ps1",
            "cache/bundle.js",
            "temp/out.ts",
            r"tmp\run.ps1",
        ] {
            assert!(is_scratch_or_temp_path(rel), "{rel} 应被当作临时文件");
        }
        for rel in [
            "app-electron/src/renderer/App.tsx",
            "core-agent/src/lib.rs",
            "src/template.ts",
        ] {
            assert!(!is_scratch_or_temp_path(rel), "{rel} 是项目源码，不能被筛掉");
        }
    }

    // ── ① 模糊需求先收敛 ──

    #[test]
    fn ambiguous_short_vague_prompts_are_flagged() {
        for p in [
            "帮我看看",
            "优化一下",
            "这里有点不对",
            "有问题，修一下",
            "改下性能",
        ] {
            assert!(is_ambiguous_user_prompt(p), "应判为模糊: {p}");
        }
    }

    #[test]
    fn concrete_prompts_with_paths_lines_or_stacks_are_not_ambiguous() {
        for p in [
            "优化 app-electron/src/renderer/windows/chat/ChatStream.tsx 的渲染",
            "看看 core-agent/src/quality_gates.rs 第 42 行",
            "error[E0382]: use of moved value",
            "TS2345: Argument of type string is not assignable",
            "帮我看看这个：panicked at src/lib.rs:88",
            "修一下 Cargo.toml 里的依赖版本",
        ] {
            assert!(!is_ambiguous_user_prompt(p), "不应判为模糊: {p}");
        }
    }

    #[test]
    fn long_prompts_are_never_ambiguous() {
        let long = "优化".to_string() + &"说明".repeat(100);
        assert!(long.chars().count() > AMBIGUOUS_MAX_CHARS);
        assert!(!is_ambiguous_user_prompt(&long));
    }

    #[test]
    fn converge_hint_names_rounds_and_demands_three_points_or_one_question() {
        let h = intent_converge_hint(3);
        assert!(h.contains('3'), "要带上轮数: {h}");
        assert!(h.contains("3 条以内"), "要求 3 条以内要点: {h}");
        assert!(h.contains("澄清问题"), "要求可选的 1 个澄清问题: {h}");
        assert!(h.contains("停止"), "必须要求停止盲扫: {h}");
    }

    // ── ② 跨层改动自查 ──

    #[test]
    fn tsx_class_without_css_definition_is_reported() {
        let dir = tmp_dir_with_lunac_gates("tsx_css_missing");
        write(
            &dir,
            "app-electron/src/renderer/styles/tokens.css",
            ".lunac-existing { color: red; }\n",
        );
        let tsx = write(
            &dir,
            "app-electron/src/renderer/windows/chat/Chat.tsx",
            "export const A = () => <div className=\"lunac-existing lunac-ghost\" />;\n",
        );
        let w = audit_cross_layer_closure(&[tsx], &dir);
        let missing: Vec<&ClosureWarning> = w
            .iter()
            .filter(|w| w.category == "tsx-css-missing")
            .collect();
        assert_eq!(missing.len(), 1, "只报缺失的那一个: {w:?}");
        assert!(missing[0].message.contains("lunac-ghost"));
        assert!(has_blocking_warning(&w));
    }

    #[test]
    fn tsx_class_with_css_definition_is_not_reported() {
        let dir = tmp_dir_with_lunac_gates("tsx_css_present");
        write(
            &dir,
            "app-electron/src/renderer/styles/tokens.css",
            ".lunac-existing {\n  color: red;\n}\n.lunac-existing__part {\n  color: blue;\n}\n",
        );
        let tsx = write(
            &dir,
            "app-electron/src/renderer/windows/chat/Chat.tsx",
            "export const A = () => <div className=\"lunac-existing lunac-existing__part\" />;\n",
        );
        let w = audit_cross_layer_closure(&[tsx], &dir);
        assert!(
            !w.iter().any(|w| w.category == "tsx-css-missing"),
            "已定义的类名不得误报: {w:?}"
        );
    }

    #[test]
    fn class_referenced_only_in_data_attr_or_comment_is_skipped() {
        let dir = tmp_dir_with_lunac_gates("tsx_css_data_attr");
        write(
            &dir,
            "app-electron/src/renderer/styles/tokens.css",
            ".lunac-a { color: red; }\n",
        );
        let tsx = write(
            &dir,
            "app-electron/src/renderer/windows/chat/Chat.tsx",
            "export const A = () => (\n  // lunac-ghost 只出现在注释里\n  <div className=\"lunac-a\" data-testid=\"lunac-ghost\" />\n);\n",
        );
        let w = audit_cross_layer_closure(&[tsx], &dir);
        assert!(
            !w.iter().any(|w| w.category == "tsx-css-missing"),
            "注释 / data-* 里的占位类名不该报: {w:?}"
        );
    }

    #[test]
    fn header_names_and_long_identifiers_are_not_class_names() {
        let dir = tmp_dir_with_lunac_gates("tsx_css_identifier");
        write(
            &dir,
            "app-electron/src/renderer/styles/tokens.css",
            ".lunac-a { color: red; }\n",
        );
        // `x-lunac-token` 是 HTTP 头名，里面的 `lunac-token` 不是样式钩子。
        let tsx = write(
            &dir,
            "app-electron/src/renderer/windows/launcher/Launcher.tsx",
            "const headers = endpoint.token ? { \"x-lunac-token\": endpoint.token } : undefined;\nconst el = <div className=\"lunac-a\" />;\n",
        );
        let w = audit_cross_layer_closure(&[tsx], &dir);
        assert!(
            !w.iter().any(|w| w.category == "tsx-css-missing"),
            "长标识符里的片段不该当成缺失类名: {w:?}"
        );

        // 独立出现的 `lunac-ghost` 照旧要报（不能用这条规则兜底）。
        let real = write(
            &dir,
            "app-electron/src/renderer/windows/chat/Chat.tsx",
            "const el = <div className=\"lunac-ghost\" />;\n",
        );
        let w = audit_cross_layer_closure(&[real], &dir);
        assert!(
            w.iter().any(|w| w.category == "tsx-css-missing" && w.message.contains("lunac-ghost")),
            "独立类名必须照报: {w:?}"
        );
    }

    #[test]
    fn class_only_used_by_test_selector_assertions_is_skipped() {
        let dir = tmp_dir_with_lunac_gates("tsx_css_test_selector");
        write(
            &dir,
            "app-electron/src/renderer/styles/tokens.css",
            ".lunac-a { color: red; }\n",
        );
        // 测试断言「旧类名已不再渲染」：这类类名刻意没有 CSS。
        let test = write(
            &dir,
            "app-electron/tests/chatInputCard.test.tsx",
            "it(\"x\", () => {\n  expect(document.querySelector(\".lunac-popover\")).toBeNull();\n  expect(document.querySelector('.lunac-effort-pill')).toBeNull();\n});\n",
        );
        let w = audit_cross_layer_closure(&[test], &dir);
        assert!(
            !w.iter().any(|w| w.category == "tsx-css-missing"),
            "测试里只用于断言「不存在」的选择器类名不该报: {w:?}"
        );

        // 同理，测试里**真当样式钩子用**的类名照旧要报（不能用测试身份兜底）。
        let real_test = write(
            &dir,
            "app-electron/tests/realUsage.test.tsx",
            "const el = <div className=\"lunac-missing\" />;\n",
        );
        let w = audit_cross_layer_closure(&[real_test], &dir);
        assert!(
            w.iter().any(|w| w.category == "tsx-css-missing"),
            "测试里当样式钩子写的类名必须照报: {w:?}"
        );

        // 生产 TSX 里的 `querySelector` 不享受这个例外：它查的类通常真该有 CSS。
        let prod = write(
            &dir,
            "app-electron/src/renderer/windows/chat/Chat.tsx",
            "const el = document.querySelector(\".lunac-nowhere\");\n",
        );
        let w = audit_cross_layer_closure(&[prod], &dir);
        assert!(
            w.iter().any(|w| w.category == "tsx-css-missing"),
            "生产 TSX 的选择器类名仍须有 CSS 定义: {w:?}"
        );
    }

    #[test]
    fn forbidden_patterns_in_renderer_are_reported() {
        let dir = tmp_dir_with_lunac_gates("forbidden");
        write(
            &dir,
            "app-electron/src/renderer/styles/tokens.css",
            ".lunac-a::-webkit-scrollbar { width: 2px; }\n",
        );
        let ts = write(
            &dir,
            "app-electron/src/renderer/windows/chat/Chat.tsx",
            "el.scrollIntoView({ block: \"nearest\" });\nconst s = <select value=\"a\" />;\n",
        );
        let other_css = write(
            &dir,
            "app-electron/src/renderer/styles/pet.css",
            ".x::-webkit-scrollbar { width: 4px; }\n.y { cursor: grab; }\n",
        );
        let w = audit_cross_layer_closure(&[ts, other_css], &dir);
        let forbidden: Vec<&ClosureWarning> = w
            .iter()
            .filter(|w| w.category == "forbidden-pattern")
            .collect();
        assert!(forbidden.iter().any(|w| w.message.contains("scrollIntoView")));
        assert!(forbidden.iter().any(|w| w.message.contains("native-select")));
        assert!(
            forbidden.iter().any(|w| w.message.contains("scrollbar-style")),
            "非 tokens.css 的滚动条规则要报: {forbidden:?}"
        );
        assert!(forbidden.iter().any(|w| w.message.contains("cursor-grab")));
    }

    #[test]
    fn scrollbar_rule_inside_tokens_css_is_allowed() {
        let dir = tmp_dir_with_lunac_gates("tokens_ok");
        let css = write(
            &dir,
            "app-electron/src/renderer/styles/tokens.css",
            "::-webkit-scrollbar { width: 8px; }\n",
        );
        let w = audit_cross_layer_closure(&[css], &dir);
        assert!(
            !w.iter().any(|w| w.category == "forbidden-pattern"),
            "tokens.css 的全局滚动条规则是唯一合法处: {w:?}"
        );
    }

    #[test]
    fn ipc_mismatch_is_reported_when_main_has_no_handler() {
        let dir = tmp_dir_with_lunac_gates("ipc_missing");
        write(
            &dir,
            "app-electron/src/main/index.ts",
            "ipcMain.handle(\"lunac:daemon\", () => null);\n",
        );
        let preload = write(
            &dir,
            "app-electron/src/preload/index.ts",
            "ipcRenderer.invoke(\"lunac:daemon\");\nipcRenderer.invoke(\"lunac:ghost\");\n",
        );
        let w = audit_cross_layer_closure(&[preload], &dir);
        let ipc: Vec<&ClosureWarning> = w.iter().filter(|w| w.category == "ipc-mismatch").collect();
        assert_eq!(ipc.len(), 1, "只报没有 handler 的那一个: {w:?}");
        assert!(ipc[0].message.contains("lunac:ghost"));
    }

    #[test]
    fn ipc_channel_with_matching_handler_is_clean() {
        let dir = tmp_dir_with_lunac_gates("ipc_ok");
        write(
            &dir,
            "app-electron/src/main/index.ts",
            "ipcMain.handle(\n  \"lunac:pet-open\",\n  () => true,\n);\nipcMain.on(\"lunac:pet-host-event\", () => {});\n",
        );
        let preload = write(
            &dir,
            "app-electron/src/preload/index.ts",
            "ipcRenderer.invoke(\"lunac:pet-open\");\n",
        );
        let w = audit_cross_layer_closure(&[preload], &dir);
        assert!(
            !w.iter().any(|w| w.category == "ipc-mismatch"),
            "配对完整的通道不得误报: {w:?}"
        );
    }

    #[test]
    fn ui_tsx_change_yields_ui_gate_reminder() {
        let dir = tmp_dir_with_lunac_gates("ui_gate");
        write(
            &dir,
            "app-electron/src/renderer/styles/tokens.css",
            ".lunac-a { color: red; }\n",
        );
        let tsx = write(
            &dir,
            "app-electron/src/renderer/windows/chat/Chat.tsx",
            "export const A = () => <div className=\"lunac-a\" />;\n",
        );
        let w = audit_cross_layer_closure(&[tsx], &dir);
        let gate: Vec<&ClosureWarning> = w
            .iter()
            .filter(|w| w.category == "ui-gate-reminder")
            .collect();
        assert_eq!(gate.len(), 1);
        assert!(gate[0].message.contains("check:ui-gate"));
        // 提醒不是阻塞级：不能因此把收口挡下来。
        assert!(!has_blocking_warning(&w));
    }

    #[test]
    fn rs_change_yields_non_blocking_rust_gate_reminder() {
        let dir = tmp_dir("rust_gate");
        let rs = write(
            &dir,
            "core-agent/src/protocol.rs",
            "pub fn noop() {}\n",
        );
        let w = audit_cross_layer_closure(&[rs], &dir);
        let gate: Vec<&ClosureWarning> = w
            .iter()
            .filter(|w| w.category == "rust-gate-reminder")
            .collect();
        assert_eq!(gate.len(), 1, "改了 .rs 必须提一条门禁提醒: {w:?}");
        assert_eq!(gate[0].file, "core-agent/src/protocol.rs");
        assert!(gate[0].message.contains("cargo check --tests"));
        assert!(gate[0].message.contains("check-backend-gate"));
        // 非阻塞：提醒补跑，不挡收口。
        assert!(!has_blocking_warning(&w));

        // 只改非 Rust 文件（文档）不得误报。
        let md = write(&dir, "docs/note.md", "# 说明\n");
        let w = audit_cross_layer_closure(&[md], &dir);
        assert!(
            !w.iter().any(|w| w.category == "rust-gate-reminder"),
            "只改文档不该提醒跑 Rust 门禁: {w:?}"
        );
    }

    // ── G1-1 route-consumer-closure ──

    #[test]
    fn g1_1_orphan_api_route_is_blocking() {
        let dir = tmp_dir_with_lunac_gates("g1_1_orphan");
        // 前端树存在 → 门禁才会启用。
        write(
            &dir,
            "app-electron/src/renderer/api/client.ts",
            "export const wired = () => fetch('/api/demo/wired');\n",
        );
        let rs = write(
            &dir,
            "lunac-daemon/src/routes/demo.rs",
            "pub fn routes() { let a = \"/api/demo/orphan\"; let b = \"/api/demo/wired\"; }\n",
        );
        let w = audit_cross_layer_closure(&[rs], &dir);
        let hit: Vec<&ClosureWarning> = w
            .iter()
            .filter(|w| w.category == "route-consumer-closure")
            .collect();
        assert_eq!(hit.len(), 1, "孤儿路由必须报一条: {w:?}");
        assert!(hit[0].message.contains("/api/demo/orphan"));
        assert!(!hit[0].message.contains("/api/demo/wired"));
        assert!(has_blocking_warning(&w), "孤儿路由必须是阻塞级: {w:?}");
    }

    #[test]
    fn g1_1_wired_api_route_passes() {
        let dir = tmp_dir_with_lunac_gates("g1_1_wired");
        write(
            &dir,
            "app-electron/src/renderer/api/client.ts",
            "export const wired = () => fetch('/api/demo/wired');\n",
        );
        let rs = write(
            &dir,
            "lunac-daemon/src/routes/demo.rs",
            "pub fn routes() { let b = \"/api/demo/wired\"; }\n",
        );
        let w = audit_cross_layer_closure(&[rs], &dir);
        assert!(
            !w.iter().any(|w| w.category == "route-consumer-closure"),
            "有消费者的路由不得误报: {w:?}"
        );
    }

    #[test]
    fn g1_1_host_html_placeholder_alias_counts_as_consumer() {
        let dir = tmp_dir_with_lunac_gates("g1_1_host_alias");
        // 前端树存在 → 门禁启用；桌宠宿主页在 host.html 里用占位源，daemon 响应时重写成 /api/pet/。
        write(&dir, "app-electron/src/renderer/main.ts", "export const x = 1;\n");
        write(
            &dir,
            "crates/lunac-core/src/pet/host.html",
            "return 'https://lunac.pet/fs/' + out;\n",
        );
        let rs = write(
            &dir,
            "lunac-daemon/src/routes/pet.rs",
            "pub fn routes() { let a = \"/api/pet/fs/{hex}\"; }\n",
        );
        let w = audit_cross_layer_closure(&[rs], &dir);
        assert!(
            !w.iter().any(|w| w.category == "route-consumer-closure"),
            "host.html 占位源已覆盖的 /api/pet/** 不得误报: {w:?}"
        );
    }

    // ── G1-2 ps1-and-bom-gate ──

    #[test]
    fn g1_2_set_content_utf8_json_is_blocking() {
        let dir = tmp_dir("g1_2_bom");
        let ps1 = write(
            &dir,
            "scripts/touch-json.ps1",
            "$json = '{}'\nSet-Content -LiteralPath $p -Value $json -Encoding UTF8\n",
        );
        let w = audit_cross_layer_closure(&[ps1], &dir);
        let hit: Vec<&ClosureWarning> = w
            .iter()
            .filter(|w| w.category == "ps1-and-bom-gate")
            .collect();
        assert!(!hit.is_empty(), "Set-Content -Encoding UTF8 写 JSON 必须拦截: {w:?}");
        assert!(
            hit.iter().any(|h| h.message.contains("UTF8Encoding($false)")
                && h.message.contains("WriteAllText")),
            "提示必须给出无 BOM 写法: {hit:?}"
        );
        assert!(has_blocking_warning(&w));
    }

    #[test]
    fn g1_2_slash_comment_in_powershell_is_blocking() {
        let dir = tmp_dir("g1_2_slash");
        let ps1 = write(
            &dir,
            "scripts/comment.ps1",
            "// comment\nWrite-Output 'ok'\n",
        );
        let w = audit_cross_layer_closure(&[ps1], &dir);
        assert!(
            w.iter()
                .any(|w| w.category == "ps1-and-bom-gate" && w.message.contains("//")),
            "PS 里的 // 注释必须拦截: {w:?}"
        );
        assert!(has_blocking_warning(&w));
    }

    #[test]
    fn g1_2_valid_bom_free_ps1_passes() {
        let dir = tmp_dir("g1_2_ok");
        let ps1 = write(
            &dir,
            "scripts/good.ps1",
            "$enc = New-Object System.Text.UTF8Encoding($false)\n[System.IO.File]::WriteAllText($p, $json, $enc)\n# comment\nWrite-Output 'ok'\n",
        );
        let w = audit_cross_layer_closure(&[ps1], &dir);
        assert!(
            !w.iter().any(|w| w.category == "ps1-and-bom-gate"),
            "无 BOM + # 注释 + 语法正确的 .ps1 不得报: {w:?}"
        );
    }

    /// Batch B：门禁自己的反例夹具（`#[cfg(test)]` 之后）不得再触发
    /// `ps1-and-bom-gate` —— 否则每次收口都自我报警。
    #[test]
    fn g1_2_test_fixture_slash_comment_does_not_self_report() {
        let src = include_str!("quality_gates.rs");
        assert!(
            ps_slash_comment_line(src, true).is_none(),
            "本文件测试模块里的 `//` 夹具必须被跳过，否则门禁自我报警"
        );
        // 真脚本（无 `#[cfg(test)]`）里的 `//` 注释仍必须被拦截。
        let bad = "// comment\nWrite-Output 'ok'\n";
        assert!(
            ps_slash_comment_line(bad, false).is_some(),
            "普通 .ps1 里的 // 注释必须继续拦截"
        );
    }

    // ── G1-3 single-owner-ipc ──
    #[test]
    fn g1_3_two_use_effects_stealing_resize_launcher_both_warns() {
        let dir = tmp_dir_with_lunac_gates("g1_3_dup");
        let tsx = write(
            &dir,
            "app-electron/src/renderer/windows/launcher/Panel.tsx",
            "export function Panel({ a, b }: any) {\n  useEffect(() => { resizeLauncher(1); }, [a]);\n  useEffect(() => { resizeLauncher(2); }, [b]);\n  return <div />;\n}\n",
        );
        let w = audit_cross_layer_closure(&[tsx], &dir);
        let hit: Vec<&ClosureWarning> = w
            .iter()
            .filter(|w| w.category == "single-owner-ipc")
            .collect();
        assert_eq!(hit.len(), 1, "同一组件 2 个 effect 抢 resizeLauncher 必须告警: {w:?}");
        assert!(hit[0].message.contains("resizeLauncher"));
        assert!(hit[0].message.contains('2'));
        // 第一批只做 Warning，不阻塞收口。
        assert!(!has_blocking_warning(&w), "single-owner-ipc 仍是告警级: {w:?}");
    }

    #[test]
    fn g1_3_single_use_effect_owner_passes() {
        let dir = tmp_dir_with_lunac_gates("g1_3_one");
        let tsx = write(
            &dir,
            "app-electron/src/renderer/windows/launcher/Panel.tsx",
            "export function Panel({ a }: any) {\n  useEffect(() => { resizeLauncher(1); }, [a]);\n  return <div />;\n}\n",
        );
        let w = audit_cross_layer_closure(&[tsx], &dir);
        assert!(
            !w.iter().any(|w| w.category == "single-owner-ipc"),
            "唯一调度入口不得误报: {w:?}"
        );
    }

    #[test]
    fn format_closure_audit_nudge_is_none_for_empty_and_lists_warnings() {
        assert!(format_closure_audit_nudge(&[]).is_none());
        let text = format_closure_audit_nudge(&[
            ClosureWarning {
                category: "tsx-css-missing",
                file: "a.tsx".into(),
                message: "`.lunac-x` 没有 CSS".into(),
            },
            ClosureWarning {
                category: "ipc-mismatch",
                file: "preload/index.ts".into(),
                message: "`lunac:y` 没有 handler".into(),
            },
        ])
        .unwrap();
        assert!(text.contains("1. [tsx-css-missing] a.tsx"));
        assert!(text.contains("2. [ipc-mismatch] preload/index.ts"));
        assert!(text.contains("ui-gate-reminder"));
    }

    // ── ④ G2-1：L1 运行态冒烟门禁 ──

    #[test]
    fn runtime_smoke_triggers_only_for_runtime_paths() {
        let dir = tmp_dir("smoke_trigger");
        // Slice G2：触发路径不再写死在 Rust 里，完全来自工作区声明。
        write(
            &dir,
            ".lunac/gates.json",
            &smoke_gates_json(
                "node scripts/smoke-runtime.mjs",
                "app-electron",
                &[
                    "app-electron/",
                    "crates/",
                    "lunac-daemon/",
                    "scripts/hot-deploy.ps1",
                ],
            ),
        );
        for p in [
            "app-electron/src/main/index.ts",
            "crates/lunac-core/src/pet/host.html",
            "lunac-daemon/src/routes/pet.rs",
            "scripts/hot-deploy.ps1",
        ] {
            assert!(
                should_run_runtime_smoke(&[PathBuf::from(p)], &dir),
                "命中工作区声明的 matchPaths 应触发运行态冒烟: {p}"
            );
        }
        // 绝对路径（写类工具给的可能就是绝对路径）也要能命中。
        assert!(
            should_run_runtime_smoke(
                &[dir.join("crates").join("lunac-core").join("src").join("lib.rs")],
                &dir
            ),
            "绝对路径同样要按相对 cwd 归一后命中"
        );
        assert!(!should_run_runtime_smoke(&[PathBuf::from("docs/README.md")], &dir));
        assert!(!should_run_runtime_smoke(&[
            PathBuf::from("docs/README.md"),
            PathBuf::from("core-agent/src/lib.rs"),
        ], &dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn runtime_smoke_gate_blocks_on_failing_script() {
        let dir = tmp_dir("smoke_fail");
        write(
            &dir,
            ".lunac/gates.json",
            &smoke_gates_json("node scripts/smoke-runtime.mjs", "app-electron", &["crates/"]),
        );
        write(
            &dir,
            "app-electron/scripts/smoke-runtime.mjs",
            "console.log('[FAIL] demo check');\nconsole.error('boom: daemon did not answer');\nprocess.exit(3);\n",
        );
        let w = run_runtime_smoke_gate(&[PathBuf::from("crates/lunac-core/src/lib.rs")], &dir)
            .expect("失败脚本必须返回阻塞级警告");
        assert_eq!(w.category, "runtime-smoke-failed");
        assert!(BLOCKING_CATEGORIES.contains(&w.category));
        assert!(w.message.contains("boom"), "摘要应带最后几行：{}", w.message);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn runtime_smoke_gate_passes_on_green_script() {
        let dir = tmp_dir("smoke_ok");
        write(
            &dir,
            ".lunac/gates.json",
            &smoke_gates_json("node scripts/smoke-runtime.mjs", "app-electron", &["app-electron/"]),
        );
        write(
            &dir,
            "app-electron/scripts/smoke-runtime.mjs",
            "console.log('[PASS] demo check');\nprocess.exit(0);\n",
        );
        assert!(run_runtime_smoke_gate(&[PathBuf::from("app-electron/src/main/index.ts")], &dir)
            .is_none());
        // 不在声明的 matchPaths 范围 ⇒ 即便命令存在也不跑。
        assert!(run_runtime_smoke_gate(&[PathBuf::from("docs/README.md")], &dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Slice G2（0 污染）：没有 `.lunac/gates.json` 的外部项目，改任意文件都不跑
    /// Lunac 的冒烟门禁 —— 就算这个项目恰好也有同名脚本也不跑。
    #[test]
    fn no_workspace_gates_file_skips_lunac_smoke_gate() {
        let dir = tmp_dir("smoke_no_gates");
        write(
            &dir,
            "app-electron/scripts/smoke-runtime.mjs",
            "console.error('boom: should not run');\nprocess.exit(9);\n",
        );
        assert!(load_workspace_gates(&dir).is_none(), "没有配置文件必须返回 None");
        for p in [
            "app-electron/src/main/index.ts",
            "crates/lunac-core/src/lib.rs",
            "lunac-daemon/src/main.rs",
            "scripts/hot-deploy.ps1",
            "anything/at/all.ts",
        ] {
            assert!(
                run_runtime_smoke_gate(&[PathBuf::from(p)], &dir).is_none(),
                "没有 .lunac/gates.json 时不得跑 Lunac 冒烟门禁: {p}"
            );
            assert!(
                !should_run_runtime_smoke(&[PathBuf::from(p)], &dir),
                "没有 .lunac/gates.json 时不该判为命中: {p}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Slice G2：外部项目用 `.lunac/gates.json` 声明自己的命令 —— 跑通放行、失败拦截。
    #[test]
    fn custom_workspace_gates_runs_declarative_command() {
        let dir = tmp_dir("smoke_custom");
        // ① 自定义命令成功 ⇒ None（放行）。
        write(&dir, ".lunac/gates.json", &smoke_gates_json("echo ok", "", &["src/"]));
        assert!(
            run_runtime_smoke_gate(&[PathBuf::from("src/main.rs")], &dir).is_none(),
            "自定义命令 `echo ok` 成功时不得拦"
        );
        // ② 自定义命令失败 ⇒ 阻塞级 runtime-smoke-failed。
        write(&dir, ".lunac/gates.json", &smoke_gates_json("exit 1", "", &["src/"]));
        let w = run_runtime_smoke_gate(&[PathBuf::from("src/main.rs")], &dir)
            .expect("自定义命令 `exit 1` 失败必须返回阻塞级警告");
        assert_eq!(w.category, "runtime-smoke-failed");
        assert!(BLOCKING_CATEGORIES.contains(&w.category));
        // ③ matchPaths 空数组 ⇒ 任意修改都触发（但本回合没改过文件就不跑）。
        write(&dir, ".lunac/gates.json", &smoke_gates_json("exit 1", "", &[]));
        assert!(
            run_runtime_smoke_gate(&[PathBuf::from("docs/README.md")], &dir).is_some(),
            "matchPaths 为空数组时任意修改都要触发"
        );
        assert!(run_runtime_smoke_gate(&[], &dir).is_none(), "本回合没改过文件就不跑");
        // ④ 没声明的路径 ⇒ 不跑。
        write(&dir, ".lunac/gates.json", &smoke_gates_json("exit 1", "", &["src/"]));
        assert!(run_runtime_smoke_gate(&[PathBuf::from("docs/README.md")], &dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── ⑥ G3-2：写前 4 行契约硬门禁 ──

    #[test]
    fn pre_write_contract_is_required_for_complex_words_and_cross_layer_paths() {
        for p in [
            "把这个模块重构一下",
            "根治一下这个闪退",
            "窗口切换有闪烁",
            "优化一下体验",
            "please refactor this module",
            "the app crash on startup",
            "fix the flicker",
        ] {
            assert!(
                requires_pre_write_contract(p, &[]),
                "复杂任务词必须触发写前契约: {p}"
            );
        }

        let cross = vec![
            PathBuf::from("app-electron/src/main/index.ts"),
            PathBuf::from("app-electron/src/renderer/windows/chat/Chat.tsx"),
        ];
        assert!(requires_pre_write_contract("改一下", &cross), "main + renderer 是跨层");
        let cross_rust = vec![
            PathBuf::from("app-electron/src/preload/index.ts"),
            PathBuf::from("crates/lunac-core/src/lib.rs"),
        ];
        assert!(requires_pre_write_contract("改一下", &cross_rust), "app-electron + crates 是跨层");
        let daemon = vec![
            PathBuf::from("crates/lunac-core/src/pet/host.html"),
            PathBuf::from("lunac-daemon/src/routes/pet.rs"),
        ];
        assert!(requires_pre_write_contract("改一下", &daemon), "crates + daemon 是跨层");
    }

    /// Slice G2：写前契约按工作区 `preWriteContract` 配置裁定（自定义层表 / 关闸）。
    #[test]
    fn pre_write_contract_follows_workspace_config() {
        let dir = tmp_dir("pre_write_cfg");
        let cross = vec![
            PathBuf::from("backend/api/handler.rs"),
            PathBuf::from("web/src/App.tsx"),
        ];
        // 配了自定义分层 ⇒ 只按配置的路径前缀判跨层（Lunac 内置层表不再适用）。
        write(
            &dir,
            ".lunac/gates.json",
            "{\"preWriteContract\":{\"enabled\":true,\"layers\":{\"api\":[\"backend/\"],\"ui\":[\"web/\"]}}}",
        );
        assert!(
            requires_pre_write_contract_in("改一下", &cross, &dir),
            "配置声明了 api + ui 两层，跨层必须要求契约"
        );
        assert!(
            !requires_pre_write_contract_in(
                "改一下",
                &[PathBuf::from("backend/api/handler.rs")],
                &dir
            ),
            "同一层不得误拦"
        );
        // enabled = false ⇒ 整条门禁关闸（连复杂任务词也不拦）。
        write(
            &dir,
            ".lunac/gates.json",
            "{\"preWriteContract\":{\"enabled\":false}}",
        );
        assert!(
            !requires_pre_write_contract_in("把这个模块重构一下", &cross, &dir),
            "enabled=false 必须关闸"
        );
        // 没有这份配置 ⇒ 退回内置判据（lib.rs 调用点的行为不变）。
        let gate_free = tmp_dir("pre_write_no_gates");
        assert!(
            requires_pre_write_contract_in("把这个模块重构一下", &cross, &gate_free),
            "没有 gates.json 时退回内置判据"
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&gate_free);
    }

    #[test]
    fn simple_single_file_tasks_never_trigger_the_contract() {
        for paths in [
            vec![PathBuf::from("core-agent/src/quality_gates.rs")],
            vec![PathBuf::from("app-electron/src/renderer/windows/chat/Chat.tsx")],
            vec![
                PathBuf::from("app-electron/src/renderer/windows/chat/Chat.tsx"),
                PathBuf::from("app-electron/src/renderer/windows/chat/Panel.tsx"),
            ],
            vec![PathBuf::from("docs/README.md")],
        ] {
            assert!(
                !requires_pre_write_contract("把 a.tsx 里的 X 改成 Y", &paths),
                "普通单文件/同层任务不得误拦: {paths:?}"
            );
        }
        // 没有路径、也没有复杂词 ⇒ 不拦。
        assert!(!requires_pre_write_contract("把 a.tsx 里的 X 改成 Y", &[]));
    }

    #[test]
    fn four_line_contract_is_detected_and_missing_contract_is_caught() {
        // 语义 4 项齐活 ⇒ 放行（刻意**不用** ①②③④ 序号，只测语义判据）。
        let good = "调用链：main 生产 → ipc lunac:x → preload 消费者 → Chat.tsx 渲染\n\
不变量：单一状态源在 store，唯一调度入口 resizeLauncher\n\
改动边界文件：只动 app-electron/src/main/index.ts 与 preload/index.ts\n\
验证命令：npm run check:electron-smoke";
        assert!(has_four_line_contract(good), "语义 4 项必须放行: {good}");

        // 中文序号 ①..④ 结构化清单也算。
        let circled = "计划：\n① 端点\n② 不变量\n③ 边界\n④ 验证";
        assert!(has_four_line_contract(circled), "①..④ 清单必须放行");

        // 什么都没说就动手 ⇒ 未命中。
        for bad in [
            "好的，我现在开始改。",
            "先看一下 main 进程的 handler。",
            "改完了，只动了 index.ts。",
        ] {
            assert!(
                !has_four_line_contract(bad),
                "没有 4 行契约不得放行: {bad}"
            );
        }
    }

    #[test]
    fn pre_write_contract_nudge_lists_the_four_required_lines() {
        let nudge = pre_write_contract_nudge();
        for needle in ["①", "②", "③", "④", "调用链", "不变量", "边界文件", "验证命令"] {
            assert!(nudge.contains(needle), "契约模板必须含 `{needle}`：{nudge}");
        }
    }

    // ── G4-1：防巨石化 monolith-growth ──

    fn numbered_lines(n: usize) -> String {
        (0..n).map(|i| format!("const v{i} = {i};\n")).collect()
    }

    #[test]
    fn monolith_growth_flags_new_file_over_800_lines() {
        let text = numbered_lines(850);
        let rel = "app-electron/src/renderer/new-panel.ts";
        let lines = non_test_line_count(rel, &text);
        assert_eq!(lines, 850);
        let w = check_monolith_growth(rel, None, lines)
            .expect("新建 850 行 .ts 必须触发 monolith-growth");
        assert_eq!(w.category, "monolith-growth");
        assert!(w.message.contains("800"), "{}", w.message);
    }

    #[test]
    fn monolith_growth_allows_new_file_within_800_lines() {
        assert!(check_monolith_growth("app-electron/src/renderer/small.tsx", None, 500).is_none());
        assert!(check_monolith_growth("core-agent/src/small.rs", None, 800).is_none());
    }

    #[test]
    fn monolith_growth_flags_legacy_monolith_growing_more_than_80_lines() {
        let w = check_monolith_growth(
            "app-electron/src/renderer/WindowRouter.tsx",
            Some(2000),
            2100,
        )
        .expect("2,000 行巨石净增 100 行必须触发 monolith-growth");
        assert_eq!(w.category, "monolith-growth");
        assert!(
            w.message.contains("2000") && w.message.contains("2100"),
            "{}",
            w.message
        );
    }

    #[test]
    fn monolith_growth_allows_glue_only_growth_on_legacy_monolith() {
        assert!(check_monolith_growth("core-agent/src/lib.rs", Some(2000), 2030).is_none());
        assert!(check_monolith_growth("core-agent/src/tools.rs", Some(2000), 2080).is_none());
    }

    #[test]
    fn monolith_growth_skips_test_files_and_rust_test_modules() {
        assert!(check_monolith_growth("app-electron/tests/foo.test.tsx", None, 1200).is_none());
        assert!(check_monolith_growth("core-agent/tests/foo.spec.ts", Some(2000), 2600).is_none());
        let mut rs = numbered_lines(400);
        rs.push_str("#[cfg(test)]\nmod tests {\n");
        rs.push_str(&numbered_lines(1200));
        rs.push_str("}\n");
        let n = non_test_line_count("core-agent/src/lib.rs", &rs);
        assert_eq!(n, 400, "`#[cfg(test)]` 之后的行不得计入巨石账");
        assert!(check_monolith_growth("core-agent/src/lib.rs", None, n).is_none());
    }
}
