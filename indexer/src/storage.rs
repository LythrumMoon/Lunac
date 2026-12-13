//! 数据根目录的运行时注入。v1 与 v2 的可执行文件位置不同，所以不能在 crate 里写死。
//!
//! 布局口径与宿主 `crates/lunac-core/src/paths.rs` **完全一致**（R2 严格布局）：
//! 索引缓存进 `<root>/cache/index`，自定义应用清单进 `<root>/state/apps/launcher`。
//! 本 crate 不能依赖宿主 crate（v1/v2 共用），所以这里重复一份最小路径拼接，
//! 任何改动都要同步 `paths.rs`（docs/forbidden.md §禁用 7.62 同一值只有一份实现）。
use std::path::PathBuf;
use std::sync::OnceLock;

static ROOT: OnceLock<PathBuf> = OnceLock::new();

pub fn init(root: PathBuf) {
    let _ = ROOT.set(root);
}

pub fn lunac_root_dir() -> PathBuf {
    ROOT.get().cloned().unwrap_or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."))
    })
}

/// 旧布局的插件数据根：**只读回退**用，不再往里写。
pub fn module_data_dir() -> PathBuf {
    lunac_root_dir().join("ModuleData")
}

/// `<root>/cache/index`：`app-index-cache.json` / `file-index-cache.json` 的落点。
pub fn index_cache_dir() -> PathBuf {
    lunac_root_dir().join("cache").join("index")
}

/// `<root>/state/apps/launcher`：自定义应用清单（`app_registry.json`）。
///
/// R2 起 `runtime/` 不再创建；旧位置由宿主 `migration.rs` 一次性迁入。
pub fn launcher_dir() -> PathBuf {
    lunac_root_dir()
        .join("state")
        .join("apps")
        .join("launcher")
}

/// `<root>/state/apps/launcher/app_registry.json`
pub fn app_registry_path() -> PathBuf {
    launcher_dir().join("app_registry.json")
}

/// 旧清单位置：`<root>/ModuleData/custom/app_registry.json` 与 `<root>/app_registry.json`。
pub fn legacy_registry_paths() -> Vec<PathBuf> {
    vec![
        module_data_dir().join("custom").join("app_registry.json"),
        lunac_root_dir().join("app_registry.json"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_index_is_under_cache_bucket() {
        let root = lunac_root_dir();
        assert_eq!(index_cache_dir(), root.join("cache").join("index"));
    }

    #[test]
    fn registry_lives_in_state_launcher() {
        let root = lunac_root_dir();
        assert_eq!(
            app_registry_path(),
            root.join("state")
                .join("apps")
                .join("launcher")
                .join("app_registry.json")
        );
    }
}
