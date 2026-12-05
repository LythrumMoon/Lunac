//! AI 工作区预览后端（预览窗用）。
//!
//! **它是什么**：预览窗的文件树 + 文本 / 图片预览 + 真实用量统计 + 用户文件操作。
//! 根目录跟随 `chat_settings::resolve_workspace`：
//!   · 用户选了项目 ⇒ 显示**项目根**（可逐个新建 / 改名 / 删除文件，但禁止一键清空）；
//!   · 没选项目 / 项目已消失 ⇒ 显示 `<exe 根>/workspace/workspace` 草稿区，可新建 / 改名 /
//!     删除 / 一键清空。
//!
//! **它不是什么**：不是 OS 级隔离（见 `docs/sandbox-research.md`）。真正的边界在 agent
//! 进程（`agent.rs` 的 cwd / `--add-dir` / `LUNAC_WORKSPACE_LOCKED`）。早先那块「固定
//! 额度」只是一个展示数字，从未拦截任何写入，已整体移除；这里只显示真实用量。

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use serde::Serialize;

use crate::plugin_market::safe_join;

/// 单次预览最多读多少字节（超出只给前 1 MiB，并标明截断）。
pub const MAX_PREVIEW_BYTES: u64 = 1024 * 1024;
/// 预览窗「新建文件」允许的最大内容（16 MiB；沙箱草稿区专用）。
pub const MAX_WRITE_BYTES: u64 = 16 * 1024 * 1024;
/// 清单最多返回多少条。项目根会比草稿区大，2,000 条足够覆盖常见仓库的可见文件。
const MAX_ENTRIES: usize = 2_000;
/// 统计用量时最多走多少个条目（防未知目录把 UI 拖死）。
const MAX_SCAN_ENTRIES: u64 = 50_000;
/// 清单最多递归几层。
const MAX_DEPTH: u32 = 8;
/// 状态里「最近改动」最多列几条（预览窗顶部那块紧凑列表）。
const MAX_RECENT: usize = 8;

/// agent 的默认工作目录 = 沙箱草稿区（CMD-091：`<exe 根>/workspace/workspace`）。
/// **唯一真相源**：`agent.rs` 也走这里。
pub fn workdir(exe_root: &Path) -> PathBuf {
    crate::paths::sandbox_workspace_dir(exe_root)
}

/// 确保草稿区存在，返回它的绝对路径。
pub fn prepare(exe_root: &Path) -> Result<PathBuf, String> {
    let dir = workdir(exe_root);
    fs::create_dir_all(&dir).map_err(|e| format!("创建沙箱草稿区失败（{}）：{e}", dir.display()))?;
    Ok(dir)
}

/// 预览根与「是否项目根」。与 agent 的 `resolve_workspace` 用同一个判据，
/// 这样「项目选择」对预览树与 agent 的 cwd 同时生效。
pub fn preview_root(exe_root: &Path) -> (PathBuf, bool) {
    let prefs = crate::chat_settings::load(exe_root);
    crate::chat_settings::resolve_workspace(exe_root, &prefs)
}

/// 清空草稿区的根：项目工作区不允许「一键清空」（递归删整棵树不可撤销），
/// 但用户在预览区里逐个新建 / 改名 / 删除文件是允许的（CMD-072）。
fn draft_root(exe_root: &Path) -> Result<PathBuf, String> {
    let (dir, configured) = preview_root(exe_root);
    if configured {
        return Err(
            "项目工作区不支持一键清空：请在预览区逐个删除文件（或让 AI 通过审批流程修改）。"
                .to_string(),
        );
    }
    prepare(exe_root)?;
    Ok(dir)
}

#[derive(Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SandboxStatus {
    pub path: String,
    pub exists: bool,
    pub used_bytes: u64,
    pub file_count: u64,
    pub dir_count: u64,
    /// `true` = 根是用户选的项目（可编辑，但不支持一键清空）；`false` = 沙箱草稿区。
    pub read_only: bool,
    /// 条目太多，用量是「至少这么多」（扫描预算用完）。
    pub truncated: bool,
    /// 最近改动的文件（按 mtime 倒序，最多 [`MAX_RECENT`] 条）——
    /// 让预览窗像「虚拟机的磁盘活动」一样能看出 AI 刚写了什么。
    pub recent: Vec<SandboxRecent>,
    pub error: String,
}

/// 最近改动的一条（相对路径 + 大小 + mtime）。
#[derive(Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SandboxRecent {
    pub path: String,
    pub name: String,
    pub size: u64,
    pub modified_ms: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxEntry {
    /// 相对沙箱根、以 `/` 分隔（预览 / 删除都按它回传）。
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    /// 修改时间（毫秒时间戳；读不到为 0）。
    pub modified_ms: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxList {
    pub path: String,
    pub entries: Vec<SandboxEntry>,
    pub used_bytes: u64,
    pub read_only: bool,
    pub truncated: bool,
    pub error: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxFile {
    pub ok: bool,
    /// `text` / `image` / `binary`
    pub kind: String,
    pub path: String,
    pub name: String,
    pub size: u64,
    pub truncated: bool,
    /// 文本内容（只有 `kind == "text"` 时有；已过 UTF-8 容错）。
    pub text: String,
    pub error: String,
}

fn modified_ms(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 目录里第一层看得见的条目（目录在前，各自按名字排序）。
fn sorted_children(dir: &Path) -> Vec<fs::DirEntry> {
    let Ok(read) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<fs::DirEntry> = read
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            // 跳过 Windows 的隐藏系统文件（desktop.ini 之类），它们不是模型写的。
            !name.starts_with('.') && !name.eq_ignore_ascii_case("desktop.ini")
        })
        .collect();
    out.sort_by(|a, b| {
        let ad = a.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let bd = b.file_type().map(|t| t.is_dir()).unwrap_or(false);
        bd.cmp(&ad)
            .then_with(|| a.file_name().to_string_lossy().to_lowercase().cmp(
                &b.file_name().to_string_lossy().to_lowercase(),
            ))
    });
    out
}

/// 这个目录项是不是「重解析点」（junction / symlink / 云占位）。
///
/// 沙箱是**模型能写**的目录：只要有一个指向 `C:\` 的 junction，一次遍历就会顺着它
/// 走穿整台机器（20 万条的预算几秒烧完，还可能把系统目录的用量算进沙箱配额）。
/// `entry.metadata()` 不跟随链接，一次 stat 就能同时判类型与属性位。
#[cfg(target_os = "windows")]
fn is_reparse_point(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(target_os = "windows"))]
fn is_reparse_point(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

/// 一次遍历同时得到「用量统计」与「最近改动」。
///
/// 旧实现把同一次遍历做了**两遍**（`scan_usage` + `scan_recent`），而且都走
/// `sorted_children`（读目录 + 过滤 + 排序）。`status_json` 在面板打开/刷新时调用，
/// 沙箱里几千个文件就是几万次多余的 `read_dir` / stat / 排序比较 —— 全在 UI 线程的
/// 调用路径上，直接表现为「打开沙箱面板卡一下」。
///
/// 合并之后：
///   · 遍历一次，统计值与最近文件在同一遍里收集；
///   · **不再排序目录项**：这里既不需要「目录在前」也不需要字典序（排序是给界面
///     列表用的，`sorted_children` 保留给 `dirs_json` 那种真的要看列表的地方）。
///   · 重解析点直接跳过，既不进栈也不算用量。
struct Usage {
    /// 最近改动的文件（最多 `MAX_RECENT` 条，遍历完再排序截断）。
    recent: Vec<SandboxRecent>,
    files: u64,
    dirs: u64,
    used: u64,
    truncated: bool,
}

fn walk_usage(root: &Path) -> Usage {
    let mut out = Usage {
        recent: Vec::new(),
        files: 0,
        dirs: 0,
        used: 0,
        truncated: false,
    };
    let mut visited: u64 = 0;
    let mut stack = vec![root.to_path_buf()];
    // 只留「最近 `MAX_RECENT` 条」的小顶堆思路太绕，这里直接收集再一次性截断：
    // 沙箱文件数本来就被 `MAX_SCAN_ENTRIES` 顶着，内存不构成问题。
    while let Some(dir) = stack.pop() {
        let Ok(read) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            visited += 1;
            if visited > MAX_SCAN_ENTRIES {
                out.truncated = true;
                out.recent
                    .sort_by_key(|a| std::cmp::Reverse(a.modified_ms));
                out.recent.truncate(MAX_RECENT);
                return out;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if is_reparse_point(&meta) {
                continue;
            }
            if meta.is_dir() {
                out.dirs += 1;
                // 项目根下 node_modules / target / .git 这类目录既大又无信息量；
                // 只统计「存在」，不再递归（否则 2 秒一轮的预览轮询会扫穿仓库）。
                if FINGERPRINT_SKIP_DIRS
                    .iter()
                    .any(|d| d.eq_ignore_ascii_case(&name))
                {
                    continue;
                }
                stack.push(entry.path());
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            out.files += 1;
            out.used += meta.len();
            let modified = modified_ms(&meta);
            if modified == 0 {
                continue;
            }
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| path.to_string_lossy().to_string());
            out.recent.push(SandboxRecent {
                path: rel,
                name,
                size: meta.len(),
                modified_ms: modified,
            });
        }
    }
    out.recent
        .sort_by_key(|a| std::cmp::Reverse(a.modified_ms));
    out.recent.truncate(MAX_RECENT);
    out
}

pub fn status_json(exe_root: &Path) -> String {
    let (dir, read_only) = preview_root(exe_root);
    let exists = dir.is_dir();
    // 一次遍历同时拿到用量与最近改动（见 `walk_usage`）。
    let usage = if exists {
        walk_usage(&dir)
    } else {
        Usage {
            recent: Vec::new(),
            files: 0,
            dirs: 0,
            used: 0,
            truncated: false,
        }
    };
    let (used, files, dirs, truncated) = (usage.used, usage.files, usage.dirs, usage.truncated);
    let recent = usage.recent;
    let status = SandboxStatus {
        path: dir.to_string_lossy().to_string(),
        exists,
        used_bytes: used,
        file_count: files,
        dir_count: dirs,
        read_only,
        truncated,
        recent,
        error: String::new(),
    };
    serde_json::to_string(&status).unwrap_or_else(|_| "{}".to_string())
}

/// 列预览根（目录在前；最多 8 层 / 2,000 条）。
///
/// 用量与条目在**同一次遍历**里算完：旧实现先走一遍拼清单、再走一遍 `walk_usage`，
/// 项目根上等于每 2 秒把整棵树 stat 两遍。重目录（`FINGERPRINT_SKIP_DIRS`）只作为一个
/// 「存在但不展开」的目录条目出现，用量里也不含它们的内容。
pub fn list_json(exe_root: &Path) -> String {
    let (dir, read_only) = preview_root(exe_root);
    let mut entries: Vec<SandboxEntry> = Vec::new();
    let mut used: u64 = 0;
    let mut visited: u64 = 0;
    let mut truncated = false;
    if dir.is_dir() {
        let mut stack: Vec<(PathBuf, String, u32)> = vec![(dir.clone(), String::new(), 0)];
        'walk: while let Some((current, prefix, depth)) = stack.pop() {
            if depth >= MAX_DEPTH {
                truncated = true;
                continue;
            }
            for entry in sorted_children(&current) {
                visited += 1;
                if visited > MAX_SCAN_ENTRIES {
                    truncated = true;
                    break 'walk;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                let rel = if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{prefix}/{name}")
                };
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                if is_reparse_point(&meta) {
                    continue;
                }
                let is_dir = meta.is_dir();
                if !is_dir {
                    if !meta.is_file() {
                        continue;
                    }
                    used += meta.len();
                }
                if entries.len() < MAX_ENTRIES {
                    entries.push(SandboxEntry {
                        path: rel.clone(),
                        name: name.clone(),
                        is_dir,
                        size: if is_dir { 0 } else { meta.len() },
                        modified_ms: modified_ms(&meta),
                    });
                } else {
                    truncated = true;
                }
                if is_dir {
                    let heavy = FINGERPRINT_SKIP_DIRS
                        .iter()
                        .any(|d| d.eq_ignore_ascii_case(&name));
                    if !heavy {
                        stack.push((entry.path(), rel, depth + 1));
                    }
                }
            }
        }
    }
    // 广度优先的栈顺序会把子目录条目插到后面；按路径排一次，界面更稳定。
    entries.sort_by_key(|a| a.path.to_lowercase());
    let list = SandboxList {
        path: dir.to_string_lossy().to_string(),
        entries,
        used_bytes: used,
        read_only,
        truncated,
        error: String::new(),
    };
    serde_json::to_string(&list).unwrap_or_else(|_| "{}".to_string())
}

/// 单层懒加载清单（预览树逐级展开用）。
///
/// 与 [`list_json`] 的区别：**只读当前这一层**，不递归、没有 2,000 条上限，
/// 也不计算整棵树的用量。界面滚到哪一层就取哪一层，项目再大也不会在打开时卡住。
#[derive(Debug, Serialize)]
pub struct SandboxDirList {
    pub ok: bool,
    pub path: String,
    /// 请求的相对路径（空串 = 根），始终用 `/` 分隔。
    pub rel: String,
    pub read_only: bool,
    pub entries: Vec<SandboxDirEntry>,
    pub error: String,
}

/// 单层清单里的一个条目（字段与需求约定一致：`is_dir` / `modified_ms`）。
#[derive(Debug, Serialize)]
pub struct SandboxDirEntry {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified_ms: u64,
}

/// 只列 `rel` 这一层的直接子项（空串 = 预览根）。
///
/// 三道边界与其它预览接口同源：`safe_join` 拦 `..` / 盘符 / 绝对路径，
/// `canonicalize` 复核真实路径仍在根内，重解析点（junction / symlink）直接跳过。
/// 目录在前、文件在后，各自按名字大小写不敏感排序。
pub fn list_dir_json(exe_root: &Path, rel: &str) -> String {
    let (root, read_only) = preview_root(exe_root);
    let rel = rel.trim().replace('\\', "/");
    let rel = rel.trim_matches('/').to_string();
    let fail = |rel: &str, error: String| {
        serde_json::to_string(&SandboxDirList {
            ok: false,
            path: root.to_string_lossy().to_string(),
            rel: rel.to_string(),
            read_only,
            entries: Vec::new(),
            error,
        })
        .unwrap_or_else(|_| "{}".to_string())
    };
    if !root.is_dir() {
        return fail(&rel, "工作区不存在".into());
    }
    let Ok(real_root) = root.canonicalize() else {
        return fail(&rel, "工作区不可访问".into());
    };
    let target = if rel.is_empty() {
        real_root.clone()
    } else {
        let Some(candidate) = safe_join(&real_root, &rel) else {
            return fail(&rel, "路径越出工作区，已拒绝".into());
        };
        match candidate.canonicalize() {
            Ok(real) => real,
            Err(_) => return fail(&rel, "目录不存在".into()),
        }
    };
    if !target.starts_with(&real_root) {
        return fail(&rel, "路径越出工作区，已拒绝".into());
    }
    if !target.is_dir() {
        return fail(&rel, "不是目录".into());
    }
    let Ok(read) = fs::read_dir(&target) else {
        return fail(&rel, "读取目录失败".into());
    };
    let mut entries: Vec<SandboxDirEntry> = Vec::new();
    for entry in read.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if is_reparse_point(&meta) {
            continue;
        }
        let is_dir = meta.is_dir();
        if !is_dir && !meta.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let path = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        entries.push(SandboxDirEntry {
            path,
            name,
            is_dir,
            size: if is_dir { 0 } else { meta.len() },
            modified_ms: modified_ms(&meta),
        });
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    serde_json::to_string(&SandboxDirList {
        ok: true,
        path: target.to_string_lossy().to_string(),
        rel,
        read_only,
        entries,
        error: String::new(),
    })
    .unwrap_or_else(|_| "{}".to_string())
}

fn file_kind(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    for ext in [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".ico"] {
        if lower.ends_with(ext) {
            return "image";
        }
    }
    "text"
}

/// 只读预览一个文件（相对预览根；越界一律拒绝）。
pub fn read_json(exe_root: &Path, rel: &str) -> String {
    let root = preview_root(exe_root).0;
    let fail = |reason: String| {
        serde_json::to_string(&SandboxFile {
            ok: false,
            kind: "binary".into(),
            path: rel.to_string(),
            name: rel.rsplit('/').next().unwrap_or(rel).to_string(),
            size: 0,
            truncated: false,
            text: String::new(),
            error: reason,
        })
        .unwrap_or_else(|_| "{}".to_string())
    };
    let Some(candidate) = safe_join(&root, rel) else {
        return fail("路径越出工作区，已拒绝".into());
    };
    let Ok(real_root) = root.canonicalize() else {
        return fail("工作区不存在".into());
    };
    let Ok(real_file) = candidate.canonicalize() else {
        return fail("文件不存在".into());
    };
    if !real_file.starts_with(&real_root) {
        return fail("路径越出工作区，已拒绝".into());
    }
    let Ok(meta) = fs::metadata(&real_file) else {
        return fail("读文件信息失败".into());
    };
    if !meta.is_file() {
        return fail("不是文件".into());
    }
    let name = real_file
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let kind = file_kind(&name);
    if kind == "image" {
        // 图片只回路径，界面直接 Image.file（不走 base64，省内存）。
        return serde_json::to_string(&SandboxFile {
            ok: true,
            kind: kind.into(),
            path: real_file.to_string_lossy().to_string(),
            name,
            size: meta.len(),
            truncated: false,
            text: String::new(),
            error: String::new(),
        })
        .unwrap_or_else(|_| "{}".to_string());
    }
    let Ok(mut file) = fs::File::open(&real_file) else {
        return fail("打开文件失败".into());
    };
    let mut buffer = Vec::new();
    if let Err(e) = file
        .by_ref()
        .take(MAX_PREVIEW_BYTES)
        .read_to_end(&mut buffer)
    {
        return fail(format!("读取失败：{e}"));
    }
    let truncated = meta.len() > MAX_PREVIEW_BYTES;
    match String::from_utf8(buffer) {
        Ok(text) => serde_json::to_string(&SandboxFile {
            ok: true,
            kind: "text".into(),
            path: real_file.to_string_lossy().to_string(),
            name,
            size: meta.len(),
            truncated,
            text,
            error: String::new(),
        })
        .unwrap_or_else(|_| "{}".to_string()),
        Err(_) => {
            // 不是 UTF-8 文本：如实标 binary，不硬转码（GBK 等交给外部程序）。
            serde_json::to_string(&SandboxFile {
                ok: true,
                kind: "binary".into(),
                path: real_file.to_string_lossy().to_string(),
                name,
                size: meta.len(),
                truncated: false,
                text: String::new(),
                error: String::new(),
            })
            .unwrap_or_else(|_| "{}".to_string())
        }
    }
}

/// 清空沙箱草稿区（删全部子项，保留根目录）。项目根不支持一键清空。
/// 返回 JSON：`ok` / `removed` / `failed` / `error`。
pub fn clear_json(exe_root: &Path) -> String {
    let root = match draft_root(exe_root) {
        Ok(root) => root,
        Err(error) => {
            return serde_json::json!({ "ok": false, "removed": 0, "failed": 0, "error": error })
                .to_string()
        }
    };
    if !root.is_dir() {
        return serde_json::json!({ "ok": true, "removed": 0, "failed": 0, "error": "" })
            .to_string();
    }
    let mut removed = 0u64;
    let mut failed = 0u64;
    let mut first_error = String::new();
    for entry in sorted_children(&root) {
        let path = entry.path();
        let result = if path.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        match result {
            Ok(()) => removed += 1,
            Err(e) => {
                failed += 1;
                if first_error.is_empty() {
                    first_error = format!("{}：{e}", path.display());
                }
            }
        }
    }
    serde_json::json!({
        "ok": failed == 0,
        "removed": removed,
        "failed": failed,
        "error": first_error,
    })
    .to_string()
}

// ── 文件操作（预览区＝「小 VSCode」：新建 / 重命名 / 删除）──────────────
//
// 三条纪律（与只读预览同源）：
//   · 一切路径都走 `safe_join` + `canonicalize` 双闸（`..` / 符号链接都出不去）；
//   · **不静默覆盖**：目标已存在一律拒绝（新建 / 重命名都一样），让用户先改名；
//   · 目录只允许「删空目录」：递归删一棵树不可撤销，宁可让用户自己清空再删。

fn op_result(ok: bool, path: &str, error: String) -> String {
    serde_json::json!({ "ok": ok, "path": path, "error": error }).to_string()
}

/// 写入 / 编辑用根：**项目工作区与草稿区都可写**（CMD-072：用户要能在预览区里
/// 直接编辑锁定的项目），一切路径仍被 `safe_join` + `canonicalize` 钉在这个根内。
fn sandbox_root(exe_root: &Path) -> Result<PathBuf, String> {
    let (dir, configured) = preview_root(exe_root);
    if !configured {
        prepare(exe_root)?;
    }
    dir.canonicalize().map_err(|_| "工作区不存在".to_string())
}

/// 把相对路径解析成沙箱内的绝对路径（只做第一道闸：`safe_join`）。
fn target_in(root_real: &Path, rel: &str) -> Result<PathBuf, String> {
    let rel = rel.trim().replace('\\', "/");
    let rel = rel.trim_matches('/');
    if rel.is_empty() {
        return Err("路径为空".into());
    }
    safe_join(root_real, rel).ok_or_else(|| "路径越出工作区，已拒绝".to_string())
}

/// 第二道闸：父目录必须真实存在且落在沙箱内（挡符号链接 / 大小写盘符差异）。
fn ensure_parent_inside(root_real: &Path, target: &Path) -> Result<(), String> {
    let parent = target.parent().ok_or_else(|| "路径不合法".to_string())?;
    let real_parent = parent
        .canonicalize()
        .map_err(|_| "上级目录不存在".to_string())?;
    if !real_parent.starts_with(root_real) {
        return Err("路径越出工作区，已拒绝".into());
    }
    Ok(())
}

/// 新建文本文件。**同名已存在就拒绝**（不覆盖模型刚写的东西）。
pub fn write_json(exe_root: &Path, rel: &str, text: &str) -> String {
    if text.len() as u64 > MAX_WRITE_BYTES {
        return op_result(
            false,
            rel,
            format!("内容超过 {} MiB 上限", MAX_WRITE_BYTES / (1024 * 1024)),
        );
    }
    let root = match sandbox_root(exe_root) {
        Ok(root) => root,
        Err(error) => return op_result(false, rel, error),
    };
    let target = match target_in(&root, rel) {
        Ok(target) => target,
        Err(error) => return op_result(false, rel, error),
    };
    if target.exists() {
        return op_result(false, rel, "同名文件已存在（不会覆盖）".into());
    }
    if let Err(error) = ensure_parent_inside(&root, &target) {
        return op_result(false, rel, error);
    }
    match fs::write(&target, text) {
        Ok(()) => op_result(true, &target.to_string_lossy(), String::new()),
        Err(e) => op_result(false, rel, format!("写入失败：{e}")),
    }
}

/// 新建目录（上级目录必须已存在；同名已存在就拒绝）。
pub fn mkdir_json(exe_root: &Path, rel: &str) -> String {
    let root = match sandbox_root(exe_root) {
        Ok(root) => root,
        Err(error) => return op_result(false, rel, error),
    };
    let target = match target_in(&root, rel) {
        Ok(target) => target,
        Err(error) => return op_result(false, rel, error),
    };
    if target.exists() {
        return op_result(false, rel, "同名条目已存在".into());
    }
    if let Err(error) = ensure_parent_inside(&root, &target) {
        return op_result(false, rel, error);
    }
    match fs::create_dir(&target) {
        Ok(()) => op_result(true, &target.to_string_lossy(), String::new()),
        Err(e) => op_result(false, rel, format!("创建目录失败：{e}")),
    }
}

/// 重命名 / 移动（同一沙箱内；目标不存在）。
pub fn rename_json(exe_root: &Path, from: &str, to: &str) -> String {
    let root = match sandbox_root(exe_root) {
        Ok(root) => root,
        Err(error) => return op_result(false, from, error),
    };
    let src = match target_in(&root, from) {
        Ok(src) => src,
        Err(error) => return op_result(false, from, error),
    };
    let dst = match target_in(&root, to) {
        Ok(dst) => dst,
        Err(error) => return op_result(false, from, error),
    };
    let Ok(real_src) = src.canonicalize() else {
        return op_result(false, from, "源条目不存在".into());
    };
    if !real_src.starts_with(&root) || real_src == root {
        return op_result(false, from, "路径越出工作区，已拒绝".into());
    }
    if dst.exists() {
        return op_result(false, from, "目标已存在（不会覆盖）".into());
    }
    if let Err(error) = ensure_parent_inside(&root, &dst) {
        return op_result(false, from, error);
    }
    match fs::rename(&real_src, &dst) {
        Ok(()) => op_result(true, &dst.to_string_lossy(), String::new()),
        Err(e) => op_result(false, from, format!("重命名失败：{e}")),
    }
}

/// 删除文件 / 空目录（沙箱根不可删；非空目录如实拒绝）。
pub fn delete_json(exe_root: &Path, rel: &str) -> String {
    let root = match sandbox_root(exe_root) {
        Ok(root) => root,
        Err(error) => return op_result(false, rel, error),
    };
    let target = match target_in(&root, rel) {
        Ok(target) => target,
        Err(error) => return op_result(false, rel, error),
    };
    let Ok(real) = target.canonicalize() else {
        return op_result(false, rel, "条目不存在".into());
    };
    if !real.starts_with(&root) || real == root {
        return op_result(false, rel, "不能删除工作区根目录".into());
    }
    let result = if real.is_dir() {
        fs::remove_dir(&real).map_err(|_| "目录非空（先清空再删）".to_string())
    } else {
        fs::remove_file(&real).map_err(|e| format!("删除失败：{e}"))
    };
    match result {
        Ok(()) => op_result(true, rel, String::new()),
        Err(error) => op_result(false, rel, error),
    }
}

// ── 预览窗标签队列（AI 工具 → 聊天面板 → 预览窗）─────────────────────
//
// 聊天面板与预览窗可能跑在**不同的 FlutterEngine**，拿不到彼此的内存；但
// `lunac_core.dll` 是同一进程里的一份静态区，所以用进程内队列转交：
// 聊天面板收到 agent 的 `Preview` 工具事件后 `push`，预览窗每秒 `take` 一次。
const MAX_PREVIEW_TABS: usize = 16;
static PREVIEW_TABS: Mutex<Vec<serde_json::Value>> = Mutex::new(Vec::new());

/// 入队一条预览标签请求：`{"title":"…","kind":"app|file|url|workspace|change|computer","target":"…"}`。
pub fn preview_push(json: &str) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return serde_json::json!({ "ok": false, "error": "预览请求不是合法 JSON" }).to_string();
    };
    let title = value
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let kind = value
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("app")
        .trim();
    let target = value
        .get("target")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if title.is_empty() {
        return serde_json::json!({ "ok": false, "error": "预览标签缺少 title" }).to_string();
    }
    // `computer`（CMD-041，2026-12-30）：后台 ComputerUse 会话的实时画布。
    // `target` 是 `session_id`，预览窗据此轮询 `lunac_cu_frame`。
    if !matches!(kind, "app" | "file" | "url" | "workspace" | "change" | "computer") {
        return serde_json::json!({
            "ok": false,
            "error": format!("未知的预览类型 {kind}"),
        })
        .to_string();
    }
    if kind != "workspace" && target.is_empty() {
        return serde_json::json!({ "ok": false, "error": "预览标签缺少 target" }).to_string();
    }
    // `computer` 的 target 直接进文件系统路径（`<temp>/lunac-cu/<id>/`），
    // 所以在这里就按白名单拒一次 —— 别把「是不是合法会话号」留给下游。
    if kind == "computer" && !crate::computer_use::valid_session_id(target) {
        return serde_json::json!({
            "ok": false,
            "error": format!("非法的 ComputerUse 会话号 {target:?}"),
        })
        .to_string();
    }
    let Ok(mut list) = PREVIEW_TABS.lock() else {
        return serde_json::json!({ "ok": false, "error": "预览队列不可用" }).to_string();
    };
    if list.len() >= MAX_PREVIEW_TABS {
        list.remove(0);
    }
    list.push(serde_json::json!({
        "title": title,
        "kind": kind,
        "target": target,
    }));
    serde_json::json!({ "ok": true }).to_string()
}

/// 取走全部待开的预览标签（排空）。
pub fn preview_take() -> String {
    let Ok(mut list) = PREVIEW_TABS.lock() else {
        return serde_json::json!({ "tabs": [] }).to_string();
    };
    let tabs = std::mem::take(&mut *list);
    serde_json::json!({ "tabs": tabs }).to_string()
}

// ── 「添加到对话」队列（预览窗 → 聊天面板 / 主窗）────────────────────
//
// 与预览标签队列同一条理由：预览窗与聊天面板可能在不同 FlutterEngine。
// 谁先轮询到就谁消费：聊天面板开着就加进附件栏；没开则主窗拿去开对话。
const MAX_CHAT_ATTACH: usize = 32;
static CHAT_ATTACH: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// 入队若干绝对路径：`{"paths":["C:\\…"]}`。
pub fn chat_attach_push(json: &str) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return serde_json::json!({ "ok": false, "error": "请求不是合法 JSON" }).to_string();
    };
    let Some(items) = value.get("paths").and_then(|v| v.as_array()) else {
        return serde_json::json!({ "ok": false, "error": "缺少 paths 数组" }).to_string();
    };
    let Ok(mut list) = CHAT_ATTACH.lock() else {
        return serde_json::json!({ "ok": false, "error": "附件队列不可用" }).to_string();
    };
    let mut added = 0usize;
    for item in items {
        let Some(path) = item.as_str().map(str::trim).filter(|p| !p.is_empty()) else {
            continue;
        };
        if list.iter().any(|existing| existing.eq_ignore_ascii_case(path)) {
            continue;
        }
        if list.len() >= MAX_CHAT_ATTACH {
            list.remove(0);
        }
        list.push(path.to_string());
        added += 1;
    }
    serde_json::json!({ "ok": true, "added": added }).to_string()
}

/// 取走全部待加入对话的文件（排空）。
pub fn chat_attach_take() -> String {
    let Ok(mut list) = CHAT_ATTACH.lock() else {
        return serde_json::json!({ "paths": [] }).to_string();
    };
    let paths = std::mem::take(&mut *list);
    serde_json::json!({ "paths": paths }).to_string()
}

// ── 工作区指纹（命令类产出识别，§待办 3-28.13 ②，2026-11-16）──────────
//
// 为什么需要它：`changedFilesOf` 只认 `Write` / `Edit` 的精确路径；`Cmd` 里
// `python gen.py` / `> out.txt` / `Out-File` 产生的文件完全看不见，产出物卡就会漏。
// 口径：**抓帧只看元数据**（相对路径 → `大小:改动时间`），前后各抓一次、比出
// 新增 / 改动 / 删除 —— 不做 AST 解析（命令行的写目标是不可静态判定的）。
//
// 边界（如实记）：
//   · 抓帧是**采样**：跳过依赖 / 构建目录，条目上限 2000、深度 6；`truncated=true`
//     时界面不能宣称「没有别的改动」；
//   · 只用于「列出来 + 看 diff」；**不产生可还原快照**（改动已经发生，没有前像），
//     所以这些文件在界面上标「命令产出」而不是「可还原」；
//   · 目录很大时抓帧会慢（毫秒到百毫秒级）⇒ 只在命令类工具前后各抓一次。

/// 指纹最多收录多少个条目（超过就标 `truncated`）。
const FINGERPRINT_MAX_ENTRIES: usize = 2000;
/// 指纹最多递归几层（足够看清项目根下的产出，又不至于扫穿整个 node_modules）。
const FINGERPRINT_MAX_DEPTH: usize = 6;
/// 指纹跳过的目录（依赖 / 构建产物：它们的变化不是「模型的产出」）。
const FINGERPRINT_SKIP_DIRS: &[&str] = &[
    ".git",
    ".svn",
    ".hg",
    "node_modules",
    "target",
    "build",
    "dist",
    "out",
    ".dart_tool",
    ".next",
    ".nuxt",
    "__pycache__",
    ".venv",
    "venv",
    ".mypy_cache",
    ".pytest_cache",
    ".gradle",
    ".idea",
];

/// 抓一次工作区指纹：`{ok, truncated, entries: {相对路径: "大小:改动ms"}}`。
///
/// 路径统一用 `\` 分隔（Windows 口径），与 `_absoluteAgentPath` 的拼接一致。
pub fn fingerprint_json(dir: &Path) -> String {
    if !dir.is_dir() {
        return serde_json::json!({
            "ok": false,
            "truncated": false,
            "error": format!("工作区不存在：{}", dir.display()),
            "entries": {},
        })
        .to_string();
    }
    let mut entries = serde_json::Map::new();
    let mut visited: usize = 0;
    let mut truncated = false;
    let mut stack = vec![(dir.to_path_buf(), 0usize)];
    'walk: while let Some((current, depth)) = stack.pop() {
        let Ok(read) = fs::read_dir(&current) else {
            continue;
        };
        for entry in read.flatten() {
            visited += 1;
            if visited > FINGERPRINT_MAX_ENTRIES {
                truncated = true;
                break 'walk;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                let skip = FINGERPRINT_SKIP_DIRS
                    .iter()
                    .any(|d| d.eq_ignore_ascii_case(&name));
                if !skip && depth < FINGERPRINT_MAX_DEPTH {
                    stack.push((entry.path(), depth + 1));
                }
                continue;
            }
            if !meta.is_file() {
                continue; // 符号链接 / 设备文件不跟
            }
            let path = entry.path();
            let Ok(rel) = path.strip_prefix(dir) else {
                continue;
            };
            let rel = rel.to_string_lossy().replace('/', "\\");
            entries.insert(
                rel,
                serde_json::json!(format!("{}:{}", meta.len(), modified_ms(&meta))),
            );
        }
    }
    serde_json::json!({
        "ok": true,
        "truncated": truncated,
        "entries": entries,
    })
    .to_string()
}

/// 对**生效中的工作区**抓指纹（`chat_settings::resolve_workspace` 的单一判定）。
pub fn workspace_fingerprint_json(exe_root: &Path) -> String {
    let prefs = crate::chat_settings::load(exe_root);
    let (dir, _) = crate::chat_settings::resolve_workspace(exe_root, &prefs);
    fingerprint_json(&dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_root(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "lunac-v2-sandbox-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn fingerprint_captures_new_files_and_skips_heavy_dirs() {
        let root = tmp_root("fingerprint");
        let dir = root.join("ws");
        fs::create_dir_all(dir.join("node_modules").join("pkg")).unwrap();
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("a.txt"), "one").unwrap();
        fs::write(dir.join("sub").join("keep.md"), "k").unwrap();
        fs::write(dir.join("node_modules").join("pkg").join("i.js"), "x").unwrap();

        let before: serde_json::Value = serde_json::from_str(&fingerprint_json(&dir)).unwrap();
        assert_eq!(before["ok"], true);
        assert_eq!(before["truncated"], false);
        let entries = before["entries"].as_object().unwrap();
        assert!(entries.contains_key("a.txt"));
        assert!(entries.contains_key("sub\\keep.md"));
        assert!(
            !entries.keys().any(|k| k.starts_with("node_modules")),
            "依赖目录不进指纹：{entries:?}"
        );

        fs::write(dir.join("b.txt"), "new").unwrap();
        fs::write(dir.join("a.txt"), "one-two").unwrap();
        let after: serde_json::Value = serde_json::from_str(&fingerprint_json(&dir)).unwrap();
        let entries = after["entries"].as_object().unwrap();
        assert!(entries.contains_key("b.txt"), "新增文件必须出现");
        assert_ne!(
            before["entries"]["a.txt"], after["entries"]["a.txt"],
            "改过的文件指纹必须变化"
        );

        let missing: serde_json::Value =
            serde_json::from_str(&fingerprint_json(&dir.join("nope"))).unwrap();
        assert_eq!(missing["ok"], false);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn workdir_is_sandbox_workspace_and_prepare_creates_it() {
        let root = tmp_root("prepare");
        let dir = prepare(&root).unwrap();
        assert_eq!(dir, root.join("workspace").join("workspace"));
        assert!(dir.is_dir());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn preview_root_follows_project_and_allows_user_file_operations() {
        let root = tmp_root("preview-project");
        let project = root.join("project");
        fs::create_dir_all(project.join("src")).unwrap();
        fs::write(project.join("src").join("main.rs"), b"fn main() {}").unwrap();
        fs::create_dir_all(root.join("config")).unwrap();
        let workspace = serde_json::to_string(&project.display().to_string()).unwrap();
        fs::write(
            root.join("config").join("chat.json"),
            format!(r#"{{"workspace":{workspace}}}"#),
        )
        .unwrap();

        let list: serde_json::Value = serde_json::from_str(&list_json(&root)).unwrap();
        assert_eq!(list["path"].as_str().unwrap(), project.display().to_string());
        assert_eq!(list["readOnly"], true, "项目根仍然标记为项目（不能一键清空）");
        let paths: Vec<&str> = list["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["path"].as_str().unwrap())
            .collect();
        assert!(paths.contains(&"src/main.rs"), "项目文件必须出现在预览树里");

        let read: serde_json::Value =
            serde_json::from_str(&read_json(&root, "src/main.rs")).unwrap();
        assert_eq!(read["ok"], true);
        assert_eq!(read["text"], "fn main() {}");

        // CMD-072：项目工作区允许用户逐个新建 / 改名 / 删除文件。
        let write: serde_json::Value =
            serde_json::from_str(&write_json(&root, "notes.txt", "x")).unwrap();
        assert_eq!(
            write["ok"], true,
            "项目工作区必须允许用户新建文件：{write}"
        );
        assert_eq!(
            fs::read_to_string(project.join("notes.txt")).unwrap(),
            "x",
            "文件必须落在项目根内"
        );

        let made: serde_json::Value =
            serde_json::from_str(&mkdir_json(&root, "docs")).unwrap();
        assert_eq!(made["ok"], true, "项目工作区必须允许新建目录：{made}");
        assert!(project.join("docs").is_dir());

        let renamed: serde_json::Value =
            serde_json::from_str(&rename_json(&root, "notes.txt", "notes.md")).unwrap();
        assert_eq!(renamed["ok"], true, "项目工作区必须允许改名：{renamed}");
        assert!(project.join("notes.md").is_file());
        assert!(!project.join("notes.txt").exists());

        let deleted: serde_json::Value =
            serde_json::from_str(&delete_json(&root, "notes.md")).unwrap();
        assert_eq!(deleted["ok"], true, "项目工作区必须允许删除：{deleted}");
        assert!(!project.join("notes.md").exists());

        // 越界闸仍然存在：项目根内也出不去。
        let escape: serde_json::Value =
            serde_json::from_str(&write_json(&root, "../evil.txt", "x")).unwrap();
        assert_eq!(escape["ok"], false, "越界写入仍然必须被拒绝");

        // 「一键清空」仍然拒绝，项目文件不能被递归删掉。
        let cleared: serde_json::Value =
            serde_json::from_str(&clear_json(&root)).unwrap();
        assert_eq!(cleared["ok"], false);
        assert!(project.join("src").join("main.rs").is_file(), "项目文件不能被清空");
        assert!(project.join("docs").is_dir(), "新建的目录也不能被清空");

        // 清空配置后回落到草稿区（可写）。
        fs::write(root.join("config").join("chat.json"), r#"{"workspace":""}"#).unwrap();
        let list: serde_json::Value = serde_json::from_str(&list_json(&root)).unwrap();
        assert_eq!(list["readOnly"], false);
        assert!(list["path"]
            .as_str()
            .unwrap()
            .ends_with("workspace\\workspace"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn list_reports_files_and_usage() {
        let root = tmp_root("list");
        let dir = prepare(&root).unwrap();
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("a.txt"), b"hello").unwrap();
        fs::write(dir.join("sub").join("b.py"), b"print(1)").unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&list_json(&root)).unwrap();
        let entries = value["entries"].as_array().unwrap();
        let paths: Vec<&str> = entries
            .iter()
            .map(|e| e["path"].as_str().unwrap())
            .collect();
        assert!(paths.contains(&"a.txt"));
        assert!(paths.contains(&"sub"));
        assert!(paths.contains(&"sub/b.py"));
        assert_eq!(value["usedBytes"].as_u64().unwrap(), 13);
        assert_eq!(value["readOnly"], false);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn list_does_not_descend_into_heavy_dirs_but_still_counts_them() {
        let root = tmp_root("list-heavy");
        let dir = prepare(&root).unwrap();
        fs::create_dir_all(dir.join("node_modules").join("pkg")).unwrap();
        fs::write(dir.join("node_modules").join("pkg").join("i.js"), b"junk").unwrap();
        fs::write(dir.join("keep.txt"), b"ok").unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&list_json(&root)).unwrap();
        let paths: Vec<&str> = value["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["path"].as_str().unwrap())
            .collect();
        assert!(paths.contains(&"node_modules"), "重目录本身要显示");
        assert!(
            !paths.contains(&"node_modules/pkg/i.js"),
            "重目录内容不展开，否则项目根会拖垮 2 秒轮询"
        );
        assert_eq!(value["usedBytes"].as_u64().unwrap(), 2, "只统计未跳过文件的字节");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn read_previews_text_and_rejects_traversal() {
        let root = tmp_root("read");
        let dir = prepare(&root).unwrap();
        fs::write(dir.join("note.md"), b"# hi").unwrap();
        let text: serde_json::Value =
            serde_json::from_str(&read_json(&root, "note.md")).unwrap();
        assert_eq!(text["ok"], true);
        assert_eq!(text["kind"], "text");
        assert_eq!(text["text"], "# hi");

        for bad in ["../config/sandbox.json", "C:/Windows/win.ini", "/etc/passwd"] {
            let value: serde_json::Value =
                serde_json::from_str(&read_json(&root, bad)).unwrap();
            assert_eq!(value["ok"], false, "越界必须拒绝：{bad}");
        }
        let missing: serde_json::Value =
            serde_json::from_str(&read_json(&root, "nope.txt")).unwrap();
        assert_eq!(missing["ok"], false);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn clear_removes_children_but_keeps_the_root() {
        let root = tmp_root("clear");
        let dir = prepare(&root).unwrap();
        fs::write(dir.join("x.txt"), b"x").unwrap();
        fs::create_dir_all(dir.join("d")).unwrap();
        fs::write(dir.join("d").join("y.txt"), b"y").unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&clear_json(&root)).unwrap();
        assert_eq!(value["ok"], true);
        assert_eq!(value["removed"].as_u64().unwrap(), 2);
        assert!(dir.is_dir());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn status_reflects_usage() {
        let root = tmp_root("status");
        let dir = prepare(&root).unwrap();
        fs::write(dir.join("a.bin"), vec![0u8; 1024]).unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&status_json(&root)).unwrap();
        assert_eq!(value["exists"], true);
        assert_eq!(value["usedBytes"].as_u64().unwrap(), 1024);
        assert_eq!(value["fileCount"].as_u64().unwrap(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn status_lists_recent_files_newest_first() {
        let root = tmp_root("recent");
        let dir = prepare(&root).unwrap();
        fs::write(dir.join("old.txt"), b"old").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("sub").join("new.txt"), b"new").unwrap();

        let value: serde_json::Value =
            serde_json::from_str(&status_json(&root)).unwrap();
        let recent = value["recent"].as_array().unwrap();
        assert_eq!(recent.len(), 2, "两个文件都要列出来");
        assert_eq!(recent[0]["name"], "new.txt", "最近改动的排最前");
        assert_eq!(recent[0]["path"], "sub/new.txt", "相对路径用 / 分隔");
        assert_eq!(recent[0]["size"].as_u64().unwrap(), 3);
        assert!(recent[0]["modifiedMs"].as_u64().unwrap() > 0);
        assert_eq!(recent[1]["name"], "old.txt");

        // 空沙箱也要给空数组（界面按「没有新文件」渲染）。
        let empty = tmp_root("recent-empty");
        prepare(&empty).unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&status_json(&empty)).unwrap();
        assert!(value["recent"].as_array().unwrap().is_empty());
        let _ = fs::remove_dir_all(&empty);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn preview_queue_roundtrips_and_rejects_junk() {
        // 先排空，避免与其他用例并行时互相干扰。
        let _ = preview_take();

        let bad = preview_push("not json");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&bad).unwrap()["ok"],
            false
        );
        let no_title = preview_push(r#"{"kind":"app","target":"notepad.exe"}"#);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&no_title).unwrap()["ok"],
            false
        );
        let bad_kind = preview_push(r#"{"title":"x","kind":"video","target":"a.mp4"}"#);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&bad_kind).unwrap()["ok"],
            false
        );
        // CMD-041：`computer` 是合法类型，但 target（= session_id）要过白名单 ——
        // 它会被拼进 `<temp>/lunac-cu/<id>/`，所以 `..` 这类值必须在这里就拒。
        let bad_cu = preview_push(r#"{"title":"x","kind":"computer","target":"../../etc"}"#);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&bad_cu).unwrap()["ok"],
            false
        );
        let good_cu = preview_push(r#"{"title":"后台任务 · d1","kind":"computer","target":"d1"}"#);
        let cu = serde_json::from_str::<serde_json::Value>(&good_cu).unwrap();
        assert_eq!(cu["ok"], true, "computer 类型必须被接受：{cu}");
        let taken_cu = preview_take();
        let tabs_cu = serde_json::from_str::<serde_json::Value>(&taken_cu).unwrap();
        assert_eq!(tabs_cu["tabs"][0]["kind"], "computer");
        assert_eq!(tabs_cu["tabs"][0]["target"], "d1");

        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&preview_push(
                r#"{"title":"预览: 记事本","kind":"app","target":"notepad.exe"}"#
            ))
            .unwrap()["ok"],
            true
        );
        let taken = preview_take();
        let tabs = serde_json::from_str::<serde_json::Value>(&taken).unwrap();
        assert_eq!(tabs["tabs"].as_array().unwrap().len(), 1);
        assert_eq!(tabs["tabs"][0]["title"], "预览: 记事本");
        assert_eq!(tabs["tabs"][0]["kind"], "app");
        // 取走即排空。
        let again = preview_take();
        assert!(serde_json::from_str::<serde_json::Value>(&again).unwrap()["tabs"]
            .as_array()
            .unwrap()
            .is_empty());
    }

    /// 「添加到对话」队列：去重（大小写不敏感）/ 空串跳过 / 取走即排空。
    #[test]
    fn chat_attach_queue_dedupes_and_drains() {
        let _ = chat_attach_take();
        let bad: serde_json::Value = serde_json::from_str(&chat_attach_push("not json")).unwrap();
        assert_eq!(bad["ok"], false);
        let missing: serde_json::Value =
            serde_json::from_str(&chat_attach_push(r#"{"path":"C:\\a.txt"}"#)).unwrap();
        assert_eq!(missing["ok"], false);

        let pushed: serde_json::Value = serde_json::from_str(&chat_attach_push(
            r#"{"paths":["C:\\a.txt","c:\\A.TXT","   ","C:\\b.txt"]}"#,
        ))
        .unwrap();
        assert_eq!(pushed["added"], 2, "同一条路径（大小写不同）只算一次");

        let taken: serde_json::Value = serde_json::from_str(&chat_attach_take()).unwrap();
        assert_eq!(taken["paths"].as_array().unwrap().len(), 2);
        let again: serde_json::Value = serde_json::from_str(&chat_attach_take()).unwrap();
        assert!(again["paths"].as_array().unwrap().is_empty());
    }

    fn ok_of(json: &str) -> (bool, String) {
        let value: serde_json::Value = serde_json::from_str(json).unwrap();
        (
            value["ok"].as_bool().unwrap_or(false),
            value["error"].as_str().unwrap_or("").to_string(),
        )
    }

    /// 预览区「小 VSCode」的三类操作：建目录 → 建文件 → 改名 → 删。
    #[test]
    fn file_ops_create_rename_and_delete_inside_the_sandbox() {
        let exe_root = tmp_root("ops");
        let (ok, error) = ok_of(&mkdir_json(&exe_root, "notes"));
        assert!(ok, "建目录该成功：{error}");

        let (ok, error) = ok_of(&write_json(&exe_root, "notes/a.txt", "hello"));
        assert!(ok, "建文件该成功：{error}");
        let path = workdir(&exe_root).join("notes").join("a.txt");
        assert_eq!(fs::read_to_string(&path).unwrap(), "hello");

        // 同名不覆盖：再建一次必须失败，内容保持原样。
        let (ok, error) = ok_of(&write_json(&exe_root, "notes/a.txt", "world"));
        assert!(!ok && error.contains("已存在"), "不该覆盖已存在文件：{error}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "hello");

        let (ok, error) = ok_of(&rename_json(&exe_root, "notes/a.txt", "notes/b.txt"));
        assert!(ok, "改名该成功：{error}");
        assert!(!path.exists());
        assert_eq!(
            fs::read_to_string(workdir(&exe_root).join("notes").join("b.txt")).unwrap(),
            "hello"
        );

        // 非空目录删不掉（如实说原因），空目录可以。
        let (ok, error) = ok_of(&delete_json(&exe_root, "notes"));
        assert!(!ok && error.contains("非空"), "非空目录该被拒绝：{error}");
        assert!(ok_of(&delete_json(&exe_root, "notes/b.txt")).0);
        assert!(ok_of(&delete_json(&exe_root, "notes")).0);
        assert!(!workdir(&exe_root).join("notes").exists());
    }

    /// 三道闸：越界 → 上级目录不存在 → 根目录不可删 / 体积上限。
    #[test]
    fn file_ops_reject_escapes_missing_parents_and_oversize() {
        let exe_root = tmp_root("ops-gates");
        for bad in ["../evil.txt", "a/../../evil.txt", r"..\evil.txt"] {
            let (ok, error) = ok_of(&write_json(&exe_root, bad, "x"));
            assert!(!ok, "{bad} 必须被拒绝");
            assert!(
                error.contains("越出") || error.contains("路径"),
                "{bad} 的拒因该指向越界，实际：{error}"
            );
        }
        // 上级目录不存在 ⇒ 不偷偷 recursive 创建。
        let (ok, error) = ok_of(&write_json(&exe_root, "nope/a.txt", "x"));
        assert!(!ok && error.contains("上级目录"), "实际：{error}");
        // 根目录不能删。
        let (ok, error) = ok_of(&delete_json(&exe_root, "."));
        assert!(!ok, "根目录不该被删：{error}");
        // 超过 1 MiB 直接拒。
        let huge = "x".repeat(MAX_WRITE_BYTES as usize + 1);
        let (ok, error) = ok_of(&write_json(&exe_root, "big.txt", &huge));
        assert!(!ok && error.contains("上限"), "实际：{error}");
        assert!(!workdir(&exe_root).join("big.txt").exists());
    }

    /// CMD-070A：单层懒加载清单只返回直接子项，目录在前、文件在后（忽略大小写）。
    #[test]
    fn list_dir_lists_one_level_only_and_dirs_first() {
        let root = tmp_root("list-dir");
        let dir = prepare(&root).unwrap();
        fs::create_dir_all(dir.join("beta")).unwrap();
        fs::create_dir_all(dir.join("Alpha")).unwrap();
        fs::write(dir.join("zeta.txt"), b"z").unwrap();
        fs::write(dir.join("apple.txt"), b"a").unwrap();
        fs::write(dir.join("beta").join("inner.txt"), b"i").unwrap();

        let value: serde_json::Value = serde_json::from_str(&list_dir_json(&root, "")).unwrap();
        assert_eq!(value["ok"], true);
        assert_eq!(value["rel"], "");
        assert_eq!(value["read_only"], false);
        let entries = value["entries"].as_array().unwrap();
        let names: Vec<&str> = entries
            .iter()
            .map(|e| e["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec!["Alpha", "beta", "apple.txt", "zeta.txt"],
            "目录在前、文件在后，各自忽略大小写"
        );
        assert!(
            entries.iter().all(|e| e["path"] != "beta/inner.txt"),
            "单层清单不递归"
        );
        assert_eq!(entries[0]["is_dir"], true);
        assert_eq!(entries[2]["is_dir"], false);
        assert!(entries[2]["modified_ms"].as_u64().unwrap() > 0);

        let nested: serde_json::Value =
            serde_json::from_str(&list_dir_json(&root, "beta")).unwrap();
        assert_eq!(nested["ok"], true);
        assert_eq!(nested["rel"], "beta");
        let nested_entries = nested["entries"].as_array().unwrap();
        assert_eq!(nested_entries.len(), 1);
        assert_eq!(nested_entries[0]["name"], "inner.txt");
        assert_eq!(nested_entries[0]["path"], "beta/inner.txt");
        let _ = fs::remove_dir_all(&root);
    }

    /// CMD-070A：单层清单同样受 `..` / 绝对路径 / 不存在目录的边界约束。
    #[test]
    fn list_dir_rejects_traversal_and_missing_dirs() {
        let root = tmp_root("list-dir-gates");
        prepare(&root).unwrap();
        for bad in ["..", "../config", "a/../../x", "C:/Windows", "/etc"] {
            let value: serde_json::Value =
                serde_json::from_str(&list_dir_json(&root, bad)).unwrap();
            assert_eq!(value["ok"], false, "越界必须拒绝：{bad}");
        }
        let missing: serde_json::Value =
            serde_json::from_str(&list_dir_json(&root, "nope")).unwrap();
        assert_eq!(missing["ok"], false);
        assert!(missing["error"].as_str().unwrap().contains("目录不存在"));
        let _ = fs::remove_dir_all(&root);
    }
}
