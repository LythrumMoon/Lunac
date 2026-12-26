// core-agent/src/scratch_audit.rs
//! 收尾审计门禁：仓库根目录新冒出的临时脚本 / 日志文件告警。
//!
//! 为什么要有这道门（并入 1c8e5a58 的「反临时脚本改源码」根治）：
//! 模型过去会用 PowerShell / Python 写一个 `tmp_fix.ps1` / `patch.py` 来批量改源码，再丢在
//! 根目录不清理。脚本写盘绕过编辑工具的台账，回合双快照抓不到那份改动 ⇒ 回滚 / 分支直接
//! 失效；残留的临时脚本还会被下一次检索命中，变成新的噪音源。
//!
//! 本模块**只读**（`read_dir` 根目录一层，不递归、不跳进 `node_modules` / `.git`），
//! 判定逻辑拆成纯函数 `is_stray_temp_name` / `is_declared_scratch`，便于单测。

use std::path::Path;

/// 一份需要清理的临时文件（相对仓库根的文件名 + 告警说明）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrayTempFile {
    pub file: String,
    pub message: String,
}

/// 允许存在的「受管目录」：脚本 / 产物写到这些目录里不算游离（但完工前仍建议清理）。
#[cfg(test)]
const MANAGED_DIRS: &[&str] = &[".scratch", "scratch", "tmp", ".tmp"];

/// 会被当作临时脚本 / 日志扫描的扩展名。
const TEMP_EXTENSIONS: &[&str] = &["ps1", "py", "bat", "cmd", "sh", "log", "bak", "tmp"];

/// 文件名是不是「明显临时」命名：`tmp_*`、`temp_*`、`_*`、`scratch_*`、`*_tmp.*`、`*.tmp`。
fn looks_temporary(stem: &str) -> bool {
    let lower = stem.to_ascii_lowercase();
    lower.starts_with("tmp_")
        || lower.starts_with("tmp-")
        || lower.starts_with("temp_")
        || lower.starts_with("scratch")
        || lower.starts_with('_')
        || lower.ends_with("_tmp")
        || lower.ends_with("-tmp")
}

/// 根目录下这个文件名是否属于「游离临时脚本 / 日志」。
///
/// 判据（命中任一）：
/// 1. `tmp_*.ps1` / `_*.py` 这类临时命名 + 脚本 / 日志扩展名；
/// 2. 根目录裸露的 `.ps1` / `.py` / `.bat` / `.sh`（仓库根不该出现脚本）；
/// 3. 根目录裸露的 `.log` / `.bak` / `.tmp` 日志与备份。
pub fn is_stray_temp_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let Some((stem, ext)) = lower.rsplit_once('.') else {
        return false;
    };
    if !TEMP_EXTENSIONS.contains(&ext) {
        return false;
    }
    // 规则 1：临时命名（任意允许扩展名都算）。
    if looks_temporary(stem) {
        return true;
    }
    // 规则 2 / 3：根目录裸露的脚本与日志一律算游离（`.md` / `package.json` 之类不受影响）。
    matches!(
        ext,
        "ps1" | "py" | "bat" | "cmd" | "sh" | "log" | "bak" | "tmp"
    )
}

/// 该路径是否落在受管目录里（`.scratch/…`、`tmp/…`）。
#[cfg(test)]
pub fn is_declared_scratch(rel: &str) -> bool {
    let normalized = rel.replace('\\', "/");
    let trimmed = normalized.trim_start_matches("./");
    trimmed
        .split('/')
        .next()
        .is_some_and(|first| MANAGED_DIRS.contains(&first))
}

/// 扫描仓库根目录一层，找出需要清理的游离临时脚本 / 日志。
///
/// 目录不存在 / 读不到一律返回空（审计门禁不该因为 IO 抖动挡住收口）。
pub fn scan_root_stray_files(cwd: &Path) -> Vec<StrayTempFile> {
    let Ok(entries) = std::fs::read_dir(cwd) else {
        return Vec::new();
    };
    let mut found: Vec<StrayTempFile> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !is_stray_temp_name(name) {
            continue;
        }
        found.push(StrayTempFile {
            file: name.to_string(),
            message: format!(
                "仓库根目录残留临时脚本/日志 `{name}`：请删除后再交差（脚本改源码会绕过编辑台账，`回滚`/`分支` 双快照抓不到；二进制产物生成脚本请放 `.scratch/` 并完工前清理）"
            ),
        });
    }
    found.sort_by(|a, b| a.file.cmp(&b.file));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obvious_temp_names_are_flagged() {
        for name in [
            "tmp_edit.ps1",
            "tmp-fix.ps1",
            "temp_patch.py",
            "_probe.py",
            "scratch_run.bat",
            "fix_tmp.ps1",
            "run.log",
            "build.bak",
            "notes.tmp",
        ] {
            assert!(is_stray_temp_name(name), "{name} 应被判为游离临时文件");
        }
    }

    #[test]
    fn tracked_root_files_are_not_flagged() {
        for name in ["package.json", "README.md", ".gitignore", "LICENSE", "tsconfig.json"] {
            assert!(!is_stray_temp_name(name), "{name} 不该被误报");
        }
    }

    #[test]
    fn managed_scratch_dirs_are_recognized() {
        assert!(is_declared_scratch(".scratch/gen.py"));
        assert!(is_declared_scratch("tmp/out.log"));
        assert!(is_declared_scratch("./.scratch/gen.py"));
        assert!(!is_declared_scratch("core-agent/src/lib.rs"));
    }

    #[test]
    fn scan_reports_only_stray_files() {
        let dir = std::env::temp_dir().join(format!("lunac-scratch-audit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("package.json"), "{}").expect("write json");
        std::fs::write(dir.join("tmp_edit.ps1"), "Write-Host hi").expect("write ps1");
        std::fs::write(dir.join("run.log"), "log").expect("write log");
        std::fs::create_dir_all(dir.join(".scratch")).expect("mkdir scratch");
        std::fs::write(dir.join(".scratch").join("gen.py"), "print(1)").expect("write gen");

        let found = scan_root_stray_files(&dir);
        let names: Vec<&str> = found.iter().map(|f| f.file.as_str()).collect();
        assert_eq!(names, vec!["run.log", "tmp_edit.ps1"]);
        assert!(found[0].message.contains("请删除后再交差"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_directory_is_silent() {
        let dir = std::env::temp_dir().join("lunac-scratch-audit-does-not-exist-xyz");
        assert!(scan_root_stray_files(&dir).is_empty());
    }
}
