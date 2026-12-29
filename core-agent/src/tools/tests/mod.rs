// core-agent/src/tools/tests/mod.rs
//
// 单测入口：从 core-agent/src/tools.rs 的 `mod tests` 原样切分（阶段 1 · D2）。
// 共享夹具（test_ctx / RootEnv / r4_test_root）留在本模块，子模块经 `use super::*` 取用。

use super::*;
use std::process::Command;
use std::thread;

mod guards;
mod r4_shell;
mod tools_a;
mod tools_b;
mod budget_todo;
mod read_vision;

    /// 只验证档位判据的最小上下文：不碰磁盘，两个标志都由测试自己摆。
    fn test_ctx() -> Ctx {
        Ctx {
            cwd: PathBuf::from("."),
            add_dirs: Vec::new(),
            read_only: false,
            locked: false,
            deny_read_dirs: Vec::new(),
            // 单测默认不在 worktree 里（有效工作目录 = cwd）：`effective_cwd` 返回 `.`。
            worktree: Arc::new(Mutex::new(None)),
            workspace: Arc::new(Mutex::new(None)),
            plan_phase: Arc::new(AtomicBool::new(false)),
            // 单测不装实时回传：drain 的行为回到「只读干管道」。
            // 实时控制（后台运行 / 停止）同样不装 —— `None` 时 `run_shell` 的循环里那
            // 两个标志一次都不会被读到，行为与改造前逐字节一致。
            tool_output: None,
            shell_control: None,
            // CMD-053 的用例自己建一份 `Arc<AtomicBool>` 装进控制块，见
            // `shell_control_is_stopped_honors_turn_cancel`。
            // 单测默认全局作用域；需要桌宠作用域时由用例自己摆（见 main.rs 的作用域注入）。
            memory_scope: MemoryScope::Global,
            // 单测默认不在任何技能命名空间里（技能 fork 才置位）。
            skill_scope: None,
            // 每个测试上下文各自一份读缓存，避免用例之间串状态。
            read_cache: Default::default(),
        read_seq: Default::default(),
            read_ledger: Default::default(),
            session_allowed_roots: Default::default(),
        }
    }

    /// 把 `LUNAC_ROOT_DIR` 临时指向一个测试根；`Drop` 时恢复原值（env 测试串行）。
    struct RootEnv {
        previous: Option<std::ffi::OsString>,
    }

    impl RootEnv {
        fn set(root: &Path) -> Self {
            let previous = std::env::var_os("LUNAC_ROOT_DIR");
            std::env::set_var("LUNAC_ROOT_DIR", root);
            Self { previous }
        }
    }

    impl Drop for RootEnv {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(value) => std::env::set_var("LUNAC_ROOT_DIR", value),
                None => std::env::remove_var("LUNAC_ROOT_DIR"),
            }
        }
    }

    fn r4_test_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "lunac-r4-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }
