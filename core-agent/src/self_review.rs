//! 侧对话方案 Batch 3 · 自查闸（从 `lib.rs` 机械搬出，纯结构搬运，零行为变更）。
//!
//! 高内聚集合：`is_reviewable_code_path` / `is_reviewable_project_source` /
//! `self_review_enabled` / `pre_write_contract_enabled` / `should_trigger_self_review` /
//! `build_self_review_prompt` / `looks_like_unfinished_announcement` 及其单测。
//! 判定条件与文案逐字节保持原样；调用面仍通过 `lib.rs` 的 `use self_review::*;` 不加前缀。

/// ── Batch 25 · 轻量自查闸（单次，可选退出）────────────────────────────
/// 只对**代码类扩展名**的落盘文件触发；`.md` / `.txt` 之类的纯文档不触发。
/// 判据走路径字符串，不扫盘、不依赖 git。
///
/// Batch B 收紧：
///   · 临时/缓存/草稿目录（`.scratch/` `.tmp/` `/tmp/` `/cache/` `/temp/` `/downloads/`）
///     下的文件一律不算源码 —— 一次性验证脚本与轨迹文件不该触发代码自查；
///   · 普通 `.json` 不算源码（只认 `package.json` / `tsconfig.json`），
///     否则一份 `harness-trace.jsonl` 旁的数据文件就能把闸门拉起来；
///   · 一次性 `.ps1` 不算源码（只认项目 `scripts/` 目录下的脚本）。
pub(crate) fn is_reviewable_code_path(path: &str) -> bool {
    const REVIEWABLE_EXTENSIONS: &[&str] = &[
        ".rs", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".css", ".html", ".py",
    ];
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.replace('\\', "/").to_ascii_lowercase();
    // 临时 / 缓存 / 下载目录：直接判死，连扩展名都不看。
    const TEMP_SEGMENTS: &[&str] = &[
        "/.scratch/",
        "/.tmp/",
        "/tmp/",
        "/cache/",
        "/temp/",
        "/downloads/",
    ];
    let prefixed = format!("/{}", lower.trim_start_matches('/'));
    if TEMP_SEGMENTS.iter().any(|seg| prefixed.contains(seg)) {
        return false;
    }
    // `.json`：只认两个工程配置文件名，其余（数据 / 轨迹 / 快照）不算源码。
    if lower.ends_with(".json") {
        return lower.ends_with("/package.json")
            || lower == "package.json"
            || lower.ends_with("/tsconfig.json")
            || lower == "tsconfig.json";
    }
    // `.ps1`：只认项目 `scripts/` 下的脚本，一次性验证脚本不算。
    if lower.ends_with(".ps1") {
        return prefixed.contains("/scripts/");
    }
    REVIEWABLE_EXTENSIONS
        .iter()
        .any(|ext| lower.ends_with(ext) && lower.len() > ext.len())
}

/// Batch B：`is_reviewable_code_path` 的**项目感知**版本。
///
/// 额外的闸：当前 `cwd` 根本不是代码项目（没有 `.git` / `package.json` /
/// `Cargo.toml` / `pyproject.toml` / `go.mod` / `pom.xml` 任意一项）时，
/// 默认**不**触发代码自查闸 —— 在临时目录里跑一次性脚本，不需要模型回头审计
/// 「状态基线是否被覆盖」。
pub(crate) fn is_reviewable_project_source(path: &str, cwd: &std::path::Path) -> bool {
    if !is_reviewable_code_path(path) {
        return false;
    }
    const PROJECT_MARKERS: &[&str] = &[
        ".git",
        "package.json",
        "Cargo.toml",
        "pyproject.toml",
        "go.mod",
        "pom.xml",
    ];
    PROJECT_MARKERS
        .iter()
        .any(|marker| cwd.join(marker).exists())
}

/// 默认开；`LUNAC_SELF_REVIEW=0` 是唯一的关闸方式。
pub(crate) fn self_review_enabled() -> bool {
    std::env::var("LUNAC_SELF_REVIEW")
        .map(|v| v.trim() != "0")
        .unwrap_or(true)
}

/// G3-2：写前 4 行契约门禁。默认**关闭**（高误报教官式打断）；
/// `LUNAC_PRE_WRITE_CONTRACT=1/on/true` 显式开启（老单测 / 排障兼容）。
pub(crate) fn pre_write_contract_enabled() -> bool {
    std::env::var("LUNAC_PRE_WRITE_CONTRACT")
        .map(|v| crate::log::is_truthy(&v))
        .unwrap_or(false)
}

/// 纯判据：本回合改过代码文件 + 开关开着 + **本会话还没触发过** ⇒ 触发一次。
pub(crate) fn should_trigger_self_review(
    modified_files_len: usize,
    already_fired: bool,
    enabled: bool,
) -> bool {
    enabled && !already_fired && modified_files_len > 0
}

/// 截断到 `MAX` 条并把剩下的只报个数（避免把整份改动清单塞进上下文）。
///
/// Batch B 静默化：这是一次**内部**自查 —— 没有真 bug 就**禁止**把这份四项清单
/// 抄给用户当审计表（旧版每次收尾都吐一张「检查的四点」表格，纯噪声）。
pub(crate) fn build_self_review_prompt(files: &[String]) -> String {
    const MAX_LISTED: usize = 10;
    let mut out = String::from(
        "这是一次**静默的内部自查**，不要让用户看见这个自查过程。只查这四点：\n",
    );
    out.push_str("1. 状态/基线被覆盖（例如为了临时验证而改到配置或基线数值）；\n");
    out.push_str("2. 错误处理（吞掉报错，或把更具体的上游错误覆盖掉）；\n");
    out.push_str("3. 成对层一致性（前后端 / CSS 与 JS / Rust 与 TS / 常量两处对齐）；\n");
    out.push_str("4. 回退安全（临时状态能否干净恢复）。\n");
    if !files.is_empty() {
        out.push_str("\n本回合改动的文件：\n");
        for f in files.iter().take(MAX_LISTED) {
            out.push_str("- ");
            out.push_str(f);
            out.push('\n');
        }
        if files.len() > MAX_LISTED {
            out.push_str(&format!("- …另有 {} 个文件\n", files.len() - MAX_LISTED));
        }
    }
    out.push_str(
        "严禁向用户输出这四点组成的审计表格或自查清单。没发现真实阻塞 bug 就直接简短回应用户原始问题；只有发现真实 bug 并修复后，才简述修复点。",
    );
    out
}

/// Batch B：「只预告下一步、然后停机」判定（纯函数，便于单测）。
///
/// 症状：本轮**没有任何工具调用**，可见正文很短，而且**最后一句话**是未执行的
/// 预告（「接下来我会读取…」「下一步我将…」「让我先查看…」/ "Next I will…"）。
/// 模型把动作说出来了却没发出 `tool_use`，旧实现直接按 `Done` 收口 ⇒ 用户看到
/// 一句「我这就去读」然后回合没了。判据只看文本形态，不猜语义。
pub(crate) fn looks_like_unfinished_announcement(text: &str) -> bool {
    const ANNOUNCE_CUES: &[&str] = &[
        "接下来我会",
        "接下来我将",
        "接下来我来",
        "下面我来",
        "下面我会",
        "下面我将",
        "下一步我将",
        "下一步我会",
        "下一步我来",
        "让我先",
        "next i will",
        "next, i will",
        "i will now",
        "let me check",
        "let me read",
        "let me look",
        "let me inspect",
        "let me grep",
    ];
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    // 短：长回复通常已经是完整结论，不该被纠偏打断。
    if trimmed.chars().count() >= 260 {
        return false;
    }
    // 带代码块 = 已经给了可交付内容，不是「只说不做」。
    if trimmed.contains("```") {
        return false;
    }
    // 只看**结尾那段**：预告必须落在收尾，正文中间的「接下来我会…」不算。
    // 不能按 `.` 断句 —— 文件名 `harness-trace.jsonl` 里的点会把句子切碎。
    let body = trimmed.trim_end_matches(['。', '.', '！', '!', '？', '?', '；', ';', '…', ' ']);
    // 逐字符匹配（小写折叠），不拿 `to_lowercase()` 的字节下标去切 `body`：
    // 折叠会改变字节长度，混着用会切到字符中间。
    fn find_cue(hay: &str, cue: &str) -> Option<usize> {
        let cue_chars = cue.chars().count();
        hay.char_indices().find_map(|(i, _)| {
            let cand: String = hay[i..].chars().take(cue_chars).collect();
            (cand.to_lowercase() == cue).then_some(i)
        })
    }
    let tail_start = match ANNOUNCE_CUES
        .iter()
        .filter_map(|cue| find_cue(body, cue))
        .max()
    {
        Some(idx) => idx,
        None => return false,
    };
    let tail = match body.get(tail_start..) {
        Some(t) => t,
        None => return false,
    };
    if tail.chars().count() > 80 {
        return false;
    }
    // 预告之后若已经接上结论/并列分句（句号/叹号/问号/分号/冒号/换行），
    // 说明它不是「只说不做」的收尾。
    !tail.contains(['。', '！', '？', '\n', '!', '?', '；', ';', '：', ':'])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    // ── Batch 25 · 轻量自查闸 ──────────────────────────────────────────

    #[test]
    fn self_review_code_path_extensions() {
        for p in [
            "src/lib.rs",
            "app/web/main.ts",
            "ui/App.tsx",
            "a/b.js",
            "x.jsx",
            "m.mjs",
            "c.cjs",
            "styles/app.css",
            "index.html",
            "scripts/setup.ps1",
            "tools/run.py",
            "package.json",
            "web/package.json",
            "tsconfig.json",
            r"D:\cc\proj\src\main.rs",
        ] {
            assert!(is_reviewable_code_path(p), "{p} 应视为代码文件");
        }
        for p in [
            "README.md",
            "notes.txt",
            "",
            "   ",
            ".rs",
            "dir/",
            // Batch B：临时 / 缓存 / 下载目录
            ".scratch/gsv/verify.ps1",
            ".tmp/x.ts",
            "/tmp/build/app.tsx",
            "cache/bundle.js",
            "temp/out.ts",
            "downloads/tool/run.py",
            r"C:\Users\me\.scratch\gsv\verify.ps1",
            // Batch B：普通 json 与一次性 ps1
            "harness-trace.json",
            "data/snapshot.json",
            "verify.ps1",
            "tools/verify.ps1",
        ] {
            assert!(!is_reviewable_code_path(p), "{p} 不应视为代码文件");
        }
    }

    #[test]
    fn self_review_project_source_requires_code_project() {
        let tmp = std::env::temp_dir().join(format!(
            "lunac-self-review-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let project = tmp.join("proj");
        let plain = tmp.join("plain");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::write(project.join("package.json"), "{}").unwrap();

        // 临时代码文件：扩展名是代码也不算
        assert!(!is_reviewable_project_source(".scratch/gsv/verify.ps1", &project));
        // 真源码：项目内触发
        assert!(is_reviewable_project_source("src/app.tsx", &project));
        // 非代码项目目录：即便路径是源码也不触发
        assert!(!is_reviewable_project_source("src/app.tsx", &plain));
        // 路径合规 + cwd 是代码项目 ⇒ 触发
        assert!(is_reviewable_project_source("src/app.tsx", &project));
        assert!(!is_reviewable_project_source("src/app.tsx", &tmp.join("missing")));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn unfinished_announcement_is_detected() {
        // 只预告下一步、没有工具调用 ⇒ 判为未完成
        assert!(looks_like_unfinished_announcement(
            "接下来我会读取 harness-trace.jsonl 的最后 40 行。"
        ));
        assert!(looks_like_unfinished_announcement("下一步我将运行 cargo test 验证。"));
        assert!(looks_like_unfinished_announcement("让我先查看一下这个文件"));
        assert!(looks_like_unfinished_announcement(
            "Next I will read the last 40 lines of harness-trace.jsonl."
        ));
        // 正常总结 / 有代码块 / 长回复 ⇒ 不纠偏
        assert!(!looks_like_unfinished_announcement(
            "已修复：把 `is_reviewable_code_path` 收紧到源码扩展名，并新增项目感知版本。测试 cargo test --lib 全部通过。"
        ));
        assert!(!looks_like_unfinished_announcement(
            "接下来我会读取 xx。\n\n```rust\nlet a = 1;\n```"
        ));
        assert!(!looks_like_unfinished_announcement(""));
        assert!(!looks_like_unfinished_announcement(
            "接下来我会读取 harness-trace.jsonl；结果已确认：没有异常。"
        ));
        let long_announce = format!("{}。接下来我会读取文件。", "x".repeat(300));
        assert!(!looks_like_unfinished_announcement(&long_announce));
    }

    #[test]
    fn self_review_trigger_matrix() {
        // 没改文件 ⇒ 不触发
        assert!(!should_trigger_self_review(0, false, true));
        // 已触发过 ⇒ 永不二次
        assert!(!should_trigger_self_review(3, true, true));
        // 关闸 ⇒ 不触发
        assert!(!should_trigger_self_review(3, false, false));
        // 三条件齐备 ⇒ 触发
        assert!(should_trigger_self_review(1, false, true));
        assert!(should_trigger_self_review(3, false, true));
    }

    #[test]
    fn self_review_prompt_lists_files_and_checklist() {
        let files: Vec<String> = (0..12).map(|i| format!("src/f{i}.rs")).collect();
        let prompt = build_self_review_prompt(&files);
        // 只列前 10 条，其余只报个数
        for i in 0..10 {
            assert!(prompt.contains(&format!("src/f{i}.rs")), "缺 f{i}");
        }
        assert!(!prompt.contains("src/f10.rs"));
        assert!(!prompt.contains("src/f11.rs"));
        assert!(prompt.contains("另有 2 个文件"), "应报剩余个数：{prompt}");
        // 四条清单 + 静默化收尾语（Batch B：禁止把清单当审计表输出给用户）
        for needle in [
            "状态/基线被覆盖",
            "错误处理",
            "成对层一致性",
            "回退安全",
            "静默",
            "严禁向用户输出",
        ] {
            assert!(prompt.contains(needle), "缺 {needle}：{prompt}");
        }
    }
}
