// core-agent/src/sandbox_win/toolchain.rs
// 自 `core-agent/src/sandbox_win.rs` 拆分而来（阶段 1 · 域 D · 切片 D6）。
// 纯内部模块拆分：Win32 / ACL 逻辑、pub 签名与单测断言与原文件一致。

use std::path::{Path, PathBuf};
// ─────────────────────────────────────────────────────────────────────────────
// Dogfood-5：工具链目录的**只读 + 执行**授权
// ─────────────────────────────────────────────────────────────────────────────

/// 一个工具链根在第几层可以授予：「根本身」还是「根的每个一级子目录」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolchainGrant {
    /// 只在根目录追加一条继承 ACE（`subdirs = false`）。
    Root,
    /// 根本身不可读也要能进去找文件：授权根的每个一级子目录（`subdirs = true`）。
    Children,
}

/// PATH 上被判定为「工具链 / 运行时」的目录及其授权方式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolchainDir {
    pub path: PathBuf,
    pub grant: ToolchainGrant,
}

/// 判定工具链目录时看的一级文件名（小写比较，带 `.exe` 与不带都算）。
pub(super) const TOOLCHAIN_SIGNATURES: &[&str] = &[
    "cargo.exe",
    "rustc.exe",
    "rustup.exe",
    "node.exe",
    "npm.cmd",
    "tsc",
    "tsc.cmd",
    "git.exe",
    "gcc.exe",
    "g++.exe",
    "clang.exe",
    "python.exe",
    "python3.exe",
    "go.exe",
    "cmake.exe",
    "ninja.exe",
];

/// 「运行时根」的判别：这些目录里的**可执行文件在两级以下**（`bin/`、`<ver>/bin/`、
/// `versions/<ver>/`），用户装完工具链后根目录常常已经不在 PATH 上。
pub(super) const RUNTIME_ROOT_MARKERS: &[&str] = &[".cargo", ".rustup", "nvm", "volta", ".pyenv", "fnm"];

/// PATH 拆分。**不能同时按 `;` 与 `:` 切**：Windows 路径里的 `D:\` 会被拆成 `D`，
/// 于是每个工具链目录都消失（这个 bug 正是本函数的单测抓出来的）。按平台只取一种分隔符。
pub(super) fn split_path_list(raw: &str) -> Vec<&str> {
    let separator = if cfg!(windows) { ';' } else { ':' };
    raw.split(separator)
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect()
}

/// 目录里是否有工具链可执行文件。
pub(super) fn has_toolchain_signature(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        TOOLCHAIN_SIGNATURES.contains(&name.as_str())
    })
}

pub(super) fn is_runtime_root(path: &Path) -> bool {
    let mut matched = false;
    for component in path.components() {
        let text = component.as_os_str().to_string_lossy().to_ascii_lowercase();
        if RUNTIME_ROOT_MARKERS.contains(&text.as_str()) {
            matched = true;
        }
    }
    matched
}

/// 同一个目录在前缀层面是否已被另一个授权覆盖（避免对同一棵子树重复改 ACL）。
pub(super) fn covered_by(candidate: &Path, accepted: &[ToolchainDir]) -> bool {
    accepted.iter().any(|dir| {
        dir.grant == ToolchainGrant::Root
            && candidate.starts_with(&dir.path)
            && candidate != dir.path
    })
}

pub(super) fn push_unique(out: &mut Vec<ToolchainDir>, dir: ToolchainDir) {
    if !out.iter().any(|d| d.path == dir.path) {
        out.push(dir);
    }
}

/// 由 `PATH` 与用户环境推导出需要**只读 + 执行**授权的工具链目录。
///
/// 规则（顺序即优先级）：
///   ① PATH 上的目录，若**本身**带工具链可执行文件（`cargo.exe` / `node.exe` / `tsc` …）
///      ⇒ 授权该目录（`Root`，继承生效）；
///   ② 命中运行时根标记（`.cargo` / `.rustup` / `nvm` / `volta` / `.pyenv` / `fnm`）
///      ⇒ 授权**一级子目录**（`Children`）：`<root>\bin`、`<root>\toolchains\<ver>` …
///      都在里面，而根本身常常不可读也没关系；
///   ③ 已被 ① 覆盖的重复项丢掉。
///
/// 纯函数：只读文件系统做存在性 / 签名探测，不改任何 ACL。**授予的权限永远是读 + 执行**，
/// 写权限一条都不给 —— 写仍然只属于工作区根与沙箱临时目录（见 `prepare_with`）。
pub fn toolchain_read_exec_dirs(path_env: &str) -> Vec<ToolchainDir> {
    let mut out: Vec<ToolchainDir> = Vec::new();
    for raw in split_path_list(path_env) {
        let path = PathBuf::from(raw);
        if !path.is_dir() {
            continue;
        }
        if is_runtime_root(&path) {
            push_unique(
                &mut out,
                ToolchainDir {
                    path,
                    grant: ToolchainGrant::Children,
                },
            );
            continue;
        }
        if has_toolchain_signature(&path) && !covered_by(&path, &out) {
            push_unique(
                &mut out,
                ToolchainDir {
                    path,
                    grant: ToolchainGrant::Root,
                },
            );
        }
    }
    out
}

/// 当前进程的 `PATH`。
pub fn toolchain_read_exec_dirs_from_env() -> Vec<ToolchainDir> {
    toolchain_read_exec_dirs(&std::env::var("PATH").unwrap_or_default())
}
