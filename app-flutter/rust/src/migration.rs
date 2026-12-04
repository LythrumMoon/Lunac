//! 一次性、幂等、无损的旧目录迁移（CMD-091）：v1 / v2 -> v3 统一 5+1 布局。
//!
//! 目标布局（详见 `paths.rs`）：`config/`、`state/`、`extensions/`、`workspace/`、`cache/`，
//! 外加 Flutter 引擎保留的 `data/`。迁移覆盖两代旧布局：
//!
//! - **v2**：`runtime/`、`plugin-data/`、`plugins/`、`sandbox/`、`temp/`
//! - **v1**：`Modules/`、`ModuleData/`、`skills/`、`tools/`、`prompts/`、`temp/`
//!
//! 三条硬规矩：
//!
//! 1. **永不覆盖**：目标已存在就保留源文件不动（宁可留垃圾，也不丢用户数据）；
//! 2. **幂等**：进程内 `OnceLock` + 落盘标记 `<root>/state/.layout-v3-migrated`，跑过就不再跑；
//! 3. **只读样例不搬**：`README.md` / `panel-templates.md` / `_example` / `*.example`
//!    是随包模板，留在原处当只读参考。
//!
//! `config/ai.json` **永不移动、永不改写**。
//!
//! 每个条目报 `{moved, conflicts, skipped}`；冲突清单会写进标记文件，便于事后排查。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::paths;

/// 迁移只跑一次（进程内）。
static MIGRATED: OnceLock<()> = OnceLock::new();

/// 迁移标记里的版本号。
const LAYOUT_VERSION: u32 = 3;

/// 随包模板：不搬（用户可能改过，也可能没改过，留着当参考更安全）。
const SKIP_NAMES: &[&str] = &[
    "README.md",
    "panel-templates.md",
    "example-tool.json.example",
    "_example",
];

/// 一次迁移的结果。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// 真正搬过去的文件数。
    pub moved: usize,
    /// 目标已存在、于是保留源文件的数量。
    pub conflicts: usize,
    /// 跳过的随包模板数量。
    pub skipped: usize,
    /// 迁移跑完删掉的空旧目录数量。
    pub pruned_dirs: usize,
    /// 标记文件早就在：本次什么都没做。
    pub already_done: bool,
    /// 冲突项（`源 -> 目标`），写进标记文件。
    pub conflict_items: Vec<String>,
}

/// 迁移入口：进程内只算一次，落盘标记决定是否真的动手。
///
/// `root` = exe 所在目录（与 `paths::*` 同一口径）。
pub fn migrate_once(root: &Path) {
    MIGRATED.get_or_init(|| {
        let report = run(root);
        if report.already_done {
            return;
        }
        crate::log::info(format!(
            "layout v{LAYOUT_VERSION} migration: moved={} conflicts={} skipped={} pruned={}",
            report.moved, report.conflicts, report.skipped, report.pruned_dirs
        ));
        write_marker(root, &report);
    });
}

/// 无守卫的迁移本体（单测直接调它，可重复跑）。
pub fn run(root: &Path) -> Report {
    let mut report = Report::default();
    if paths::layout_marker_path(root).exists() {
        report.already_done = true;
        return report;
    }

    // **先单文件、后整目录**：目录合并没有优先级概念，例如
    // `plugin-data/ai/history/chat.db` 必须先被文件表摘成 `state/chat.db`，
    // 否则整棵 history 树会被并进 `state/`（结果其实相同，但显式拆开更稳），
    // `ModuleData/history/clipboard-history.json` 也必须先被摘到 clipboard 插件桶。
    for (src, dest) in file_pairs(root) {
        if src.is_file() {
            move_file(&src, &dest, &mut report);
        }
    }
    for (src, dest) in dir_pairs(root) {
        if src.is_dir() {
            merge_dir(&src, &dest, &mut report, "");
        }
    }
    migrate_plugin_data_children(root, &mut report);
    migrate_temp_leftovers(root, &mut report);

    // v2 旧标记（`runtime/layout.v2.json`）已被 v3 标记取代；不删掉它会挡住
    // `runtime/` 空目录裁剪。它是内部标记，不是用户数据。
    let old_marker = paths::legacy_runtime_dir(root).join("layout.v2.json");
    if old_marker.is_file() {
        let _ = std::fs::remove_file(&old_marker);
    }

    report.pruned_dirs = prune_empty(root);
    report
}

/// 目录级搬家表：旧的整棵树 → 新的桶（按顺序执行，先细后粗）。
fn dir_pairs(root: &Path) -> Vec<(PathBuf, PathBuf)> {
    let md = paths::legacy_module_data_dir(root);
    let pd = paths::legacy_plugin_data_root(root);
    let rt = paths::legacy_runtime_dir(root);
    let temp = paths::legacy_temp_dir(root);
    let ext = paths::ai_extensions_dir(root);
    let media = paths::media_cache_dir(root);
    let state = paths::state_dir(root);
    vec![
        // ── v2：插件安装桶 / 工作区 / 运行时 ──────────────────────
        (paths::legacy_v2_plugins_dir(root), paths::plugins_dir(root)),
        (rt.join("launcher"), paths::launcher_dir(root)),
        (rt.join("themes"), paths::themes_dir(root)),
        (rt.join("library"), state.clone()),
        (
            pd.join("ai").join("history"),
            paths::ai_history_dir(root),
        ),
        (pd.join("ai").join("memory"), paths::ai_memory_dir(root)),
        (pd.join("ai").join("extensions"), ext.clone()),
        (
            pd.join("ai").join("security"),
            paths::ai_security_dir(root),
        ),
        // 旧检查点（TurnCheckpoint / SessionEvent）必须落到 `state/checkpoints`，
        // 否则迁移后 `LUNAC_CHECKPOINT_DIR` 换了位置，历史会话就续不上了。
        (
            pd.join("ai").join("tasks").join("sessions"),
            paths::checkpoints_dir(root),
        ),
        (pd.join("ai").join("tasks"), paths::ai_tasks_dir(root)),
        (pd.join("ai").join("plans"), paths::ai_plans_dir(root)),
        (pd.join("ai").join("exports"), paths::ai_exports_dir(root)),
        (pd.join("ai").join("usage"), paths::ai_usage_dir(root)),
        // WebView2 缓存必须先去 cache，绝不能留在 state/apps/pet 里。
        (
            pd.join("pet").join("webview2"),
            paths::webview2_cache_dir(root),
        ),
        (pd.join("pet"), paths::plugin_data_of(root, "pet")),
        (pd.join("sandbox"), paths::sandbox_dir(root)),
        (pd.join("ai"), paths::ai_data_dir(root)),
        (paths::legacy_sandbox_dir(root), paths::sandbox_dir(root)),
        // ── v1：Modules / ModuleData ─────────────────────────────
        (paths::legacy_plugins_dir(root), paths::plugins_dir(root)),
        (md.join("plugins"), paths::plugin_data_dir(root)),
        (md.join("history"), paths::ai_history_dir(root)),
        (md.join("memory"), paths::ai_memory_dir(root)),
        // v1 旧检查点同样并入 `state/checkpoints`。
        (
            md.join("tasks").join("sessions"),
            paths::checkpoints_dir(root),
        ),
        (md.join("tasks"), paths::ai_tasks_dir(root)),
        (md.join("plans"), paths::ai_plans_dir(root)),
        (md.join("exports"), paths::ai_exports_dir(root)),
        (md.join("usage"), paths::ai_usage_dir(root)),
        (md.join("security"), paths::ai_security_dir(root)),
        (md.join("library"), state.clone()),
        // v1 的桌宠 WebView2 缓存同样只能进 cache。
        (
            md.join("pet").join("webview2"),
            paths::webview2_cache_dir(root),
        ),
        (md.join("pet"), paths::plugin_data_of(root, "pet")),
        (md.join("memo"), paths::plugin_data_of(root, "memo")),
        (md.join("music"), paths::plugin_data_of(root, "music")),
        (
            md.join("translate"),
            paths::plugin_data_of(root, "translate"),
        ),
        (md.join("proxy"), paths::proxy_data_dir(root)),
        (
            md.join("resource-hub"),
            paths::plugin_data_of(root, "resource-hub"),
        ),
        (
            md.join("clipboard"),
            paths::plugin_data_of(root, "clipboard"),
        ),
        (paths::legacy_skills_dir(root), ext.clone()),
        (paths::legacy_tools_dir(root), ext.clone()),
        (paths::legacy_prompts_dir(root), paths::ai_prompts_dir(root)),
        // ── v1 `temp/`（v2 的剩余 temp 由动态兜底处理） ─────────
        (
            temp.join("transStorage"),
            paths::sandbox_workspace_dir(root),
        ),
        (
            temp.join("change-review"),
            paths::change_review_dir(root),
        ),
        (temp.join("logs"), paths::logs_dir(root)),
        (temp.join("music-covers"), media.join("music-covers")),
        (temp.join("webm-audio"), media.join("webm-audio")),
        (temp.join("pet-tts"), media.join("pet-tts")),
        (temp.join("clipboard"), media.join("clipboard")),
        (temp.join("app-preview"), media.join("app-preview")),
        (
            temp.join("downloads"),
            paths::downloads_cache_dir(root),
        ),
        (
            temp.join("pet-agent").join("logs"),
            paths::agent_slot_logs_dir(root, "pet"),
        ),
        (
            temp.join("side-agent").join("logs"),
            paths::agent_slot_logs_dir(root, "side"),
        ),
        (root.join("themes"), paths::themes_dir(root)),
        (temp.join("worktrees"), paths::worktrees_dir(root)),
        (temp.join("update"), paths::update_cache_dir(root)),
    ]
}

/// 单文件搬家表（`data/` 里两样东西必须搬出去！）。
fn file_pairs(root: &Path) -> Vec<(PathBuf, PathBuf)> {
    let temp = paths::legacy_temp_dir(root);
    let config = paths::config_dir(root);
    let index = paths::index_cache_dir(root);
    let md = paths::legacy_module_data_dir(root);
    let pd = paths::legacy_plugin_data_root(root);
    let rt = paths::legacy_runtime_dir(root);
    let mut pairs = vec![
        (
            paths::flutter_data_dir(root).join("usage.json"),
            paths::recency_path(root),
        ),
        (
            paths::flutter_data_dir(root).join(paths::GEOIP_DB_FILE),
            paths::proxy_data_dir(root).join(paths::GEOIP_DB_FILE),
        ),
        (
            config.join("plugin-trusted.json"),
            paths::plugins_config_dir(root).join("trusted.json"),
        ),
        (
            config.join("plugin-toolchain.json"),
            paths::plugins_config_dir(root).join("toolchain.json"),
        ),
        (temp.join("vscode-bridge.token"), paths::vscode_token_path(root)),
        (
            temp.join("app-index-cache.json"),
            index.join("app-index-cache.json"),
        ),
        (
            temp.join("file-index-cache.json"),
            index.join("file-index-cache.json"),
        ),
        // 剪贴板历史属于 clipboard 插件，必须先于整棵 `history/` 目录被摘走。
        (
            md.join("history").join("clipboard-history.json"),
            paths::plugin_data_of(root, "clipboard").join("clipboard-history.json"),
        ),
        // 自定义启动项清单：`ModuleData/custom/` 里真正的用户数据，indexer 按同一路径写。
        (
            md.join("custom").join("app_registry.json"),
            paths::app_registry_path(root),
        ),
    ];

    // 两代 SQLite 主库 + WAL/SHM 都要无损搬到 state 根。
    let db_pairs = [
        (
            rt.join("library").join("library.db"),
            paths::library_dir(root).join("mind.db"),
        ),
        (
            md.join("library").join("library.db"),
            paths::library_dir(root).join("mind.db"),
        ),
        (
            pd.join("ai").join("history").join("chat.db"),
            paths::ai_history_dir(root).join("chat.db"),
        ),
        (
            md.join("history").join("chat.db"),
            paths::ai_history_dir(root).join("chat.db"),
        ),
    ];
    for (src, dest) in db_pairs {
        for suffix in ["", "-wal", "-shm"] {
            let from = with_suffix(&src, suffix);
            let to = with_suffix(&dest, suffix);
            pairs.push((from, to));
        }
    }
    pairs
}

/// 给路径追加后缀（`suffix` 为空时原样返回）。
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    if suffix.is_empty() {
        path.to_path_buf()
    } else {
        let mut name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        name.push_str(suffix);
        path.with_file_name(name)
    }
}

/// v2 `plugin-data/<id>/` 动态兜底：除 `ai` / `sandbox` 外一律并入 `state/apps/<id>/`。
fn migrate_plugin_data_children(root: &Path, report: &mut Report) {
    let pd = paths::legacy_plugin_data_root(root);
    let entries = match std::fs::read_dir(&pd) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name == "ai" || name == "sandbox" {
            continue;
        }
        let src = entry.path();
        let dest = paths::plugin_data_of(root, &name);
        if src.is_dir() {
            merge_dir(&src, &dest, report, "");
        } else if src.is_file() {
            move_file(&src, &dest, report);
        }
    }
}

/// v2 `temp/*` 动态兜底：未被上表认领的条目整体并入 `cache/<name>/`。
fn migrate_temp_leftovers(root: &Path, report: &mut Report) {
    let temp = paths::legacy_temp_dir(root);
    let entries = match std::fs::read_dir(&temp) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let src = entry.path();
        let dest = paths::cache_dir(root).join(&name);
        if src.is_dir() {
            merge_dir(&src, &dest, report, "");
        } else if src.is_file() {
            move_file(&src, &dest, report);
        }
    }
}

/// 递归合并：逐文件搬，目标已存在就留下源文件（永不覆盖）。
fn merge_dir(src: &Path, dest: &Path, report: &mut Report, rel: &str) {
    let entries = match std::fs::read_dir(src) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy().to_string();
        let child_rel = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        if SKIP_NAMES.contains(&name.as_str()) {
            report.skipped += 1;
            continue;
        }
        let child_src = entry.path();
        // `child_rel` 是相对**目标根**（`dest`）的路径，所以直接拼上去即可。
        let child_dest = dest.join(&child_rel);
        if child_src.is_dir() {
            merge_dir(&child_src, dest, report, &child_rel);
        } else {
            move_file(&child_src, &child_dest, report);
        }
    }
}

/// 搬一个文件：目标不存在就 rename（跨盘失败退回复制 + 删源）；存在就留源文件。
fn move_file(src: &Path, dest: &Path, report: &mut Report) {
    if dest.exists() {
        report.conflicts += 1;
        report
            .conflict_items
            .push(format!("{} -> {}", src.display(), dest.display()));
        return;
    }
    if let Some(parent) = dest.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::rename(src, dest).is_ok() {
        report.moved += 1;
        return;
    }
    match std::fs::copy(src, dest) {
        Ok(_) => {
            let _ = std::fs::remove_file(src);
            report.moved += 1;
        }
        Err(_) => {
            report.conflicts += 1;
            report
                .conflict_items
                .push(format!("{} -> {} (copy failed)", src.display(), dest.display()));
        }
    }
}

/// 只删**空**旧目录：非空的（有冲突或未识别内容）一律留着。
///
/// 返回删掉的目录总数（含被递归清掉的子目录）。
fn prune_empty(root: &Path) -> usize {
    let mut pruned = 0;
    let candidates = [
        paths::legacy_runtime_dir(root),
        paths::legacy_plugin_data_root(root),
        paths::legacy_v2_plugins_dir(root),
        paths::legacy_plugins_dir(root),
        paths::legacy_sandbox_dir(root),
        paths::legacy_temp_dir(root),
        paths::legacy_module_data_dir(root),
        paths::legacy_skills_dir(root),
        paths::legacy_tools_dir(root),
        paths::legacy_prompts_dir(root),
        // `themes/` 也搬进 `state/themes`，旧的空了就该清掉。
        root.join("themes"),
    ];
    for dir in candidates {
        pruned += prune_tree(&dir);
    }
    pruned
}

/// 自底向上删空目录；返回这一子树删掉的目录数（0 = 有内容，整棵留着）。
fn prune_tree(dir: &Path) -> usize {
    if !dir.is_dir() {
        return 0;
    }
    let mut removed = 0;
    let mut empty = true;
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let sub = prune_tree(&path);
                if sub == 0 {
                    empty = false;
                }
                removed += sub;
            } else {
                empty = false;
            }
        }
    } else {
        return 0;
    }
    if empty && std::fs::remove_dir(dir).is_ok() {
        removed += 1;
    } else if !empty {
        return removed;
    }
    removed
}

/// 落盘标记：`<root>/state/.layout-v3-migrated`（存在即「已迁移」）。
fn write_marker(root: &Path, report: &Report) {
    let path = paths::layout_marker_path(root);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let body = serde_json::json!({
        "version": LAYOUT_VERSION,
        "migratedAt": crate::log::utc_stamp(),
        "moved": report.moved,
        "conflicts": report.conflicts,
        "skipped": report.skipped,
        "prunedDirs": report.pruned_dirs,
        "conflictItems": report.conflict_items,
    });
    let _ = std::fs::write(&path, body.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 独立临时根目录（跑完自己删）。
    struct Tmp(PathBuf);

    impl Tmp {
        fn new(tag: &str) -> Tmp {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!("lunac-mig-{tag}-{stamp}"));
            std::fs::create_dir_all(&dir).unwrap();
            Tmp(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn write(&self, rel: &str, body: &str) -> PathBuf {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, body).unwrap();
            path
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn v2_layout_is_fully_migrated_losslessly() {
        let tmp = Tmp::new("v2-full");
        tmp.write("config/ai.json", "{\"keep\":true}");
        tmp.write("runtime/library/library.db", "mind");
        tmp.write("runtime/library/library.db-wal", "mind-wal");
        tmp.write("runtime/launcher/recency.json", "{}");
        tmp.write("runtime/launcher/app_registry.json", "{\"apps\":[]}");
        tmp.write("runtime/layout.v2.json", "{\"version\":2}");
        tmp.write("plugin-data/ai/history/chat.db", "chat");
        tmp.write("plugin-data/ai/history/chat.db-wal", "chat-wal");
        tmp.write("plugin-data/ai/history/chat-history.v2.json", "[]");
        tmp.write("plugin-data/ai/memory/MEMORY.md", "m");
        tmp.write("plugin-data/ai/extensions/demo.json", "{}");
        tmp.write("plugin-data/ai/security/decisions.ndjson", "d");
        tmp.write("plugin-data/ai/tasks/cron.json", "{}");
        tmp.write("plugin-data/ai/tasks/sessions/turn-1.json", "{\"turn\":1}");
        tmp.write("plugin-data/ai/usage/usage.json", "{}");
        tmp.write("plugin-data/pet/lunac.pet.v1.json", "{}");
        tmp.write("plugin-data/pet/webview2/Cache/x", "cache");
        tmp.write("plugin-data/memo/memo.json", "[]");
        tmp.write("plugin-data/sandbox/scratch/a.txt", "a");
        tmp.write("plugins/market-demo/lunac-plugin.json", "{}");
        tmp.write("Modules/v1-demo/lunac-plugin.json", "{}");
        tmp.write("sandbox/workspace/out.png", "png");
        tmp.write("temp/downloads/x.part", "part");
        tmp.write("temp/unknown-cache/y", "y");

        run(tmp.path());

        // state/
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("state/mind.db")).unwrap(),
            "mind"
        );
        assert!(tmp.path().join("state/mind.db-wal").is_file());
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("state/chat.db")).unwrap(),
            "chat"
        );
        assert!(tmp.path().join("state/chat.db-wal").is_file());
        assert!(tmp.path().join("state/chat-history.v2.json").is_file());
        assert!(tmp.path().join("state/memory/MEMORY.md").is_file());
        assert!(tmp.path().join("state/checkpoints/turn-1.json").is_file());
        assert!(tmp.path().join("state/apps/ai/security/decisions.ndjson").is_file());
        assert!(tmp.path().join("state/apps/ai/tasks/cron.json").is_file());
        assert!(!tmp.path().join("state/apps/ai/tasks/sessions/turn-1.json").exists());
        assert!(tmp.path().join("state/apps/ai/usage/usage.json").is_file());
        assert!(tmp.path().join("state/apps/pet/lunac.pet.v1.json").is_file());
        assert!(tmp.path().join("state/apps/memo/memo.json").is_file());
        assert!(tmp.path().join("state/apps/launcher/recency.json").is_file());
        assert!(tmp.path().join("state/apps/launcher/app_registry.json").is_file());

        // extensions/
        assert!(tmp.path().join("extensions/local/demo.json").is_file());
        assert!(tmp.path().join("extensions/market/market-demo/lunac-plugin.json").is_file());
        assert!(tmp.path().join("extensions/market/v1-demo/lunac-plugin.json").is_file());

        // workspace/ + cache/
        assert!(tmp.path().join("workspace/workspace/out.png").is_file());
        assert!(tmp.path().join("workspace/scratch/a.txt").is_file());
        assert!(tmp.path().join("cache/webview2/Cache/x").is_file());
        assert!(tmp.path().join("cache/downloads/x.part").is_file());
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("cache/unknown-cache/y")).unwrap(),
            "y"
        );

        // Flutter 实时库文件绝不能被写进 data/，也不是用户数据。
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("config/ai.json")).unwrap(),
            "{\"keep\":true}",
            "config/ai.json 必须原封不动"
        );

        // 6 个旧顶层目录全部搬空并裁剪。
        for legacy in ["runtime", "plugin-data", "plugins", "Modules", "sandbox", "temp"] {
            assert!(
                !tmp.path().join(legacy).exists(),
                "{legacy} 应被搬空并裁剪"
            );
        }
    }

    #[test]
    fn v1_modules_moves_into_extensions_market() {
        let tmp = Tmp::new("modules");
        tmp.write("Modules/demo/lunac-plugin.json", "{}");
        tmp.write("Modules/pet/engine/engine.js", "js");
        run(tmp.path());
        let dest = tmp.path().join("extensions/market");
        assert!(dest.join("demo/lunac-plugin.json").is_file());
        assert!(dest.join("pet/engine/engine.js").is_file());
        assert!(!tmp.path().join("Modules/demo").exists(), "旧目录应被搬空");
    }

    #[test]
    fn v1_module_data_moves_into_state_and_extensions() {
        let tmp = Tmp::new("data");
        tmp.write("ModuleData/plugins/demo/kv.json", "{\"a\":1}");
        tmp.write("ModuleData/history/chat.db", "db");
        tmp.write("ModuleData/memory/MEMORY.md", "m");
        tmp.write("ModuleData/tasks/cron.json", "{}");
        tmp.write("ModuleData/library/library.db", "library");
        tmp.write("ModuleData/pet/lunac.pet.v1.json", "{}");
        run(tmp.path());
        let apps = tmp.path().join("state/apps");
        assert!(apps.join("demo/kv.json").is_file());
        assert!(tmp.path().join("state/chat.db").is_file());
        assert!(tmp.path().join("state/memory/MEMORY.md").is_file());
        assert!(apps.join("ai/tasks/cron.json").is_file());
        assert!(apps.join("pet/lunac.pet.v1.json").is_file());
        assert!(tmp.path().join("state/mind.db").is_file());
    }

    #[test]
    fn clipboard_history_splits_off_while_chat_db_stays_in_state() {
        let tmp = Tmp::new("clipboard-split");
        tmp.write("ModuleData/history/chat.db", "db");
        tmp.write("ModuleData/history/clipboard-history.json", "[]");
        run(tmp.path());
        assert!(
            tmp.path()
                .join("state/apps/clipboard/clipboard-history.json")
                .is_file(),
            "剪贴板历史要进 state/apps/clipboard/"
        );
        assert!(
            tmp.path().join("state/chat.db").is_file(),
            "chat.db 要进 state/"
        );
        assert!(
            !tmp.path()
                .join("state/clipboard-history.json")
                .exists(),
            "剪贴板历史不得残留（或被并进）state 根"
        );
    }

    #[test]
    fn custom_app_registry_moves_into_state_launcher() {
        let tmp = Tmp::new("app-registry");
        tmp.write("ModuleData/custom/app_registry.json", "{\"apps\":[]}");
        run(tmp.path());
        assert!(tmp
            .path()
            .join("state/apps/launcher/app_registry.json")
            .is_file());
        assert!(!tmp.path().join("ModuleData/custom/app_registry.json").exists());
    }

    #[test]
    fn themes_worktrees_and_update_cache_move_into_their_buckets() {
        let tmp = Tmp::new("buckets");
        tmp.write("themes/dark.json", "{}");
        tmp.write("runtime/themes/dark.json", "{}");
        tmp.write("temp/worktrees/job-1/.git", "gitdir: /x");
        tmp.write("temp/update/setup.exe.part", "part");
        run(tmp.path());
        assert!(tmp.path().join("state/themes/dark.json").is_file());
        assert!(tmp
            .path()
            .join("workspace/worktrees/job-1/.git")
            .is_file());
        assert!(tmp.path().join("cache/update/setup.exe.part").is_file());
    }

    #[test]
    fn skills_and_tools_unify_into_local_extensions() {
        let tmp = Tmp::new("ext");
        tmp.write("skills/review/SKILL.md", "# review");
        tmp.write("tools/demo.json", "{}");
        tmp.write("prompts/summarize.md", "# s");
        run(tmp.path());
        let ext = tmp.path().join("extensions/local");
        assert!(ext.join("review/SKILL.md").is_file());
        assert!(ext.join("demo.json").is_file());
        assert!(ext.join("prompts/summarize.md").is_file());
    }

    #[test]
    fn packaged_samples_are_skipped_not_moved() {
        let tmp = Tmp::new("skip");
        tmp.write("skills/README.md", "readme");
        tmp.write("skills/_example/SKILL.md", "ex");
        tmp.write("tools/example-tool.json.example", "{}");
        tmp.write("Modules/README.md", "readme");
        tmp.write("Modules/panel-templates.md", "tpl");
        let report = run(tmp.path());
        assert_eq!(report.skipped, 5);
        assert_eq!(report.moved, 0);
        assert!(tmp.path().join("skills/README.md").is_file());
        assert!(tmp.path().join("skills/_example/SKILL.md").is_file());
    }

    #[test]
    fn flutter_data_dir_is_emptied_of_user_files() {
        let tmp = Tmp::new("flutter");
        tmp.write("data/usage.json", "{\"app\":1}");
        tmp.write("data/GeoLite2-Country.mmdb", "mmdb");
        run(tmp.path());
        assert!(tmp.path().join("state/apps/launcher/recency.json").is_file());
        assert!(tmp
            .path()
            .join("state/apps/proxy/GeoLite2-Country.mmdb")
            .is_file());
        assert!(!tmp.path().join("data/usage.json").exists());
        assert!(!tmp.path().join("data/GeoLite2-Country.mmdb").exists());
    }

    #[test]
    fn trans_storage_moves_into_workspace() {
        let tmp = Tmp::new("workspace");
        tmp.write("temp/transStorage/job-1/out.png", "png");
        tmp.write("temp/change-review/turn-0001.meta", "{}");
        run(tmp.path());
        assert!(tmp.path().join("workspace/workspace/job-1/out.png").is_file());
        assert!(tmp.path().join("workspace/change-review/turn-0001.meta").is_file());
    }

    #[test]
    fn plugin_trust_and_toolchain_move_under_config_plugins() {
        let tmp = Tmp::new("trust");
        tmp.write("config/plugin-trusted.json", "{\"trusted\":[]}");
        tmp.write("config/plugin-toolchain.json", "{}");
        run(tmp.path());
        assert!(tmp.path().join("config/plugins/trusted.json").is_file());
        assert!(tmp.path().join("config/plugins/toolchain.json").is_file());
        assert!(!tmp.path().join("config/plugin-trusted.json").exists());
    }

    #[test]
    fn existing_destination_is_never_overwritten() {
        let tmp = Tmp::new("conflict");
        tmp.write("ModuleData/plugins/demo/kv.json", "OLD");
        tmp.write("state/apps/demo/kv.json", "NEW");
        let report = run(tmp.path());
        assert_eq!(report.moved, 0);
        assert_eq!(report.conflicts, 1);
        assert_eq!(report.conflict_items.len(), 1);
        let kept = std::fs::read_to_string(tmp.path().join("state/apps/demo/kv.json")).unwrap();
        assert_eq!(kept, "NEW", "目标文件不得被旧值覆盖");
        let leftover =
            std::fs::read_to_string(tmp.path().join("ModuleData/plugins/demo/kv.json")).unwrap();
        assert_eq!(leftover, "OLD", "冲突时源文件要留着");
    }

    #[test]
    fn second_run_is_a_no_op() {
        let tmp = Tmp::new("idem");
        tmp.write("ModuleData/memo/memo.json", "[]");
        let first = run(tmp.path());
        assert_eq!(first.moved, 1);
        let second = run(tmp.path());
        assert_eq!(second.moved, 0);
        assert_eq!(second.conflicts, 0);
        assert!(tmp.path().join("state/apps/memo/memo.json").is_file());
    }

    #[test]
    fn marker_file_short_circuits_everything() {
        let tmp = Tmp::new("marker");
        tmp.write("ModuleData/memo/memo.json", "[]");
        tmp.write("state/.layout-v3-migrated", "{\"version\":3}");
        let report = run(tmp.path());
        assert!(report.already_done);
        assert_eq!(report.moved, 0);
        assert!(tmp.path().join("ModuleData/memo/memo.json").is_file());
    }

    #[test]
    fn empty_legacy_dirs_are_pruned_but_unrelated_dirs_are_kept() {
        let tmp = Tmp::new("prune");
        tmp.write("temp/transStorage/a.txt", "a");
        tmp.write("temp/unknown.txt", "keep");
        tmp.write("custom-root/keep.txt", "keep");
        let report = run(tmp.path());
        assert!(report.pruned_dirs >= 1, "搬空的旧子目录要清掉");
        assert!(
            tmp.path().join("cache/unknown.txt").is_file(),
            "未知 temp 条目要无损搬进 cache/，不能丢"
        );
        assert!(
            !tmp.path().join("temp").exists(),
            "temp/ 搬空后应被裁剪"
        );
        assert!(
            tmp.path().join("custom-root/keep.txt").is_file(),
            "不属于旧布局的目录不得删除"
        );
    }

    #[test]
    fn migrate_once_writes_marker_and_is_reentrant() {
        let tmp = Tmp::new("once");
        tmp.write("ModuleData/memo/memo.json", "[]");
        // 直接验标记写入（进程内 OnceLock 已被别的测试占住，所以只测 write_marker）。
        let report = run(tmp.path());
        write_marker(tmp.path(), &report);
        let marker = tmp.path().join("state/.layout-v3-migrated");
        assert!(marker.is_file());
        let text = std::fs::read_to_string(&marker).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["version"], LAYOUT_VERSION);
        assert_eq!(json["moved"], 1);
    }
}
