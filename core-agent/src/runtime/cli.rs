// cli（自 lib.rs 机械拆出，零行为变更）。
use super::*;

// ── 入口 ─────────────────────────────────────────────────────────

/// 当前进程的审批 / 工作区口径，随检查点一起落盘。
///
/// 只记 `cli` 里的显式口径 + 进程 cwd（不含 `output_dir` 这类内部追加目录），
/// 否则每次运行的临时路径都会制造假差异。
pub(crate) fn approval_context(cli: &CliArgs) -> checkpoint::ApprovalContext {
    checkpoint::ApprovalContext {
        permission_mode: cli.permission_mode.clone(),
        skip_permissions: cli.skip_permissions,
        ask_permission: cli.ask_permission,
        disallowed: cli.disallowed.clone(),
        add_dirs: cli.add_dirs.iter().map(|p| p.display().to_string()).collect(),
        cwd: std::env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
    }
}

/// 把（已按「最严者胜」合并过的）审批口径写回命令行参数 —— 恢复之后的**唯一**生效点。
///
/// 为什么写回 `CliArgs` 而不是另建一份：`read_only` / 审批策略 / 工具池 / 工作区边界
/// 全都从 `cli` 的这几个字段派生（见 `main` 里建 `Ctx` 的那段）⇒ 写回这里等于让所有
/// 下游判定自动跟着收紧，**不存在「某处忘了看新上下文」的第二种写法**。
pub(crate) fn apply_approval_context(cli: &mut CliArgs, ctx: &checkpoint::ApprovalContext) {
    cli.permission_mode = ctx.permission_mode.clone();
    cli.skip_permissions = ctx.skip_permissions;
    cli.ask_permission = ctx.ask_permission;
    cli.disallowed = ctx.disallowed.clone();
    cli.add_dirs = ctx.add_dirs.iter().map(PathBuf::from).collect();
}

/// `--analyze` 的输出：`{dangerous, opaque, readonly}`（与 `can_use_tool` 。`analysis`
/// 同形，宿主的预演直接把它喂给同一套原因码判定）。
pub fn analyze_json(command: &str) -> String {
    let report = bash_safety::analyze(command);
    serde_json::json!({
        "dangerous": report.dangerous,
        "opaque": report.opaque,
        "readonly": report.readonly,
    })
    .to_string()
}

/// `--probe-tokens <path>`（M1，2026-12-08）：离线基准探针。
///
/// 只读一个文件，输出一行 JSON：
/// `{ path, bytes, cjk_estimate, bpe_o200k, bpe_cl100k, elapsed_us }`。
/// `cjk_estimate` 是改造前的字符启发式；两个 `bpe_*` 是精确分词器（词表首次使用时
/// 惰性构建）。用于对照真实文件上的估算偏差与耗时。
pub fn probe_tokens_json(path: &str) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    let text = String::from_utf8_lossy(&bytes);
    let started = Instant::now();
    let cjk_estimate = compaction::estimate_tokens_cjk_aware(&text);
    let bpe_o200k = tokens::count_tokens_o200k(&text);
    let bpe_cl100k = tokens::count_tokens_cl100k(&text);
    let elapsed_us = started.elapsed().as_micros() as u64;
    Ok(json!({
        "path": path,
        "bytes": bytes.len(),
        "cjk_estimate": cjk_estimate,
        "bpe_o200k": bpe_o200k,
        "bpe_cl100k": bpe_cl100k,
        "elapsed_us": elapsed_us,
    })
    .to_string())
}

/// `--probe-code-index <dir>`（M2，2026-12-08）：代码结构索引探针。
///
/// 遍历目录、提取全部符号，只输出一行 `CodeIndexStats` JSON（符号正文不回传）。
/// 用于 M2 实机门禁的「全量符号提取耗时 / 符号数 / 内存估算」，不初始化日志 / 网络 / 工具。
pub fn probe_code_index_json(dir: &str) -> String {
    let (_symbols, stats) = lunac_indexer::code_index::index_directory(Path::new(dir));
    json!(stats).to_string()
}

/// `--probe-profiles`（Wave 2 P-CLEAN-1）：三档宿主动态对比探针。
///
/// 输出 JSON：每档的静态系统提示词 tokens、工具 schema tokens、首轮前缀总量，
/// 以及模拟 `ToolGateway` 调用前后的前缀 SHA-256 稳定性（`drift_count == 0`）。
/// 不初始化日志 / 网络 / 工具执行，冷启动即可跑。
pub fn probe_profiles_json(model: &str) -> String {
    let mut profiles = Vec::new();
    for profile in [
        harness::ToolProfile::CleanCore,
        harness::ToolProfile::GuidedCore,
        harness::ToolProfile::DesktopFull,
    ] {
        let system_prompt = build_system_prompt(profile, "", "", "");
        let mut defs = tools::defs(&[]);
        profile.retain(&mut defs);
        if profile.includes_tool_gateway() {
            defs.push(tools::tool_gateway_def());
        }
        let tools_json = serde_json::to_string(&defs).unwrap_or_default();
        let tool_names = tools::names(&defs);
        let static_system_prompt_tokens = tokens::count_tokens_exact(model, &system_prompt);
        let tool_schema_tokens = tokens::count_tokens_exact(model, &tools_json);
        let render_prefix = || {
            serde_json::to_string(&json!({
                "system": system_prompt.clone(),
                "tools": defs.clone(),
            }))
            .unwrap_or_default()
        };
        let prefix_sha256 = sha256_hex(render_prefix().as_bytes());

        // 模拟多轮 ToolGateway help / call：前缀必须逐字节不变。
        let gateway_turns = 4u64;
        let gateway_calls = 8u64;
        let mut drift_count = 0u64;
        for _ in 0..gateway_turns {
            let _ = tools::tool_gateway_help("Read");
            let _ = tools::tool_gateway_help("Glob");
            if sha256_hex(render_prefix().as_bytes()) != prefix_sha256 {
                drift_count += 1;
            }
        }

        profiles.push(json!({
            "profile": profile.as_str(),
            "static_system_prompt_chars": system_prompt.chars().count(),
            "static_system_prompt_tokens": static_system_prompt_tokens,
            "tool_count": defs.len(),
            "tool_schema_tokens": tool_schema_tokens,
            "total_first_turn_prefix_tokens":
                static_system_prompt_tokens.saturating_add(tool_schema_tokens),
            "prefix_sha256": prefix_sha256,
            "gateway_turns": gateway_turns,
            "gateway_calls": gateway_calls,
            "drift_count": drift_count,
            "tool_names": tool_names,
        }));
    }
    let clean_tokens = profiles
        .first()
        .and_then(|p| p.get("static_system_prompt_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(u64::MAX);
    json!({
        "model": model,
        "clean_core_under_600_tokens": clean_tokens < 600,
        "profiles": profiles,
    })
    .to_string()
}

/// M10: `agent --eval-suite <manifest.json>` / `lunac-daemon --agent --eval-suite ...`.
///
/// This path deliberately does not initialise logging, networking, tools or model
/// configuration. Every input comes from the manifest and its isolated sandbox.
/// stdout is exactly one JSON scorecard line; exit code 0 = all tasks passed and no
/// baseline regression, 1 = task failure / regression, 2 = manifest or I/O error.
pub fn run_eval_suite_cli(args: &[String]) -> i32 {
    let Some(index) = args.iter().position(|arg| arg == "--eval-suite") else {
        return 2;
    };
    let Some(suite) = args.get(index + 1).filter(|value| !value.starts_with('-')) else {
        elog!("[agent] --eval-suite needs a manifest path");
        return 2;
    };
    let value_of = |flag: &str| -> Option<PathBuf> {
        args.iter()
            .position(|arg| arg == flag)
            .and_then(|index| args.get(index + 1))
            .filter(|value| !value.starts_with('-'))
            .map(PathBuf::from)
    };
    let baseline = value_of("--eval-baseline");
    let output = value_of("--eval-out");
    let gate_root = value_of("--eval-gate-root");
    match eval_harness::run_manifest_path(suite, baseline.as_deref(), gate_root.as_deref()) {
        Ok(scorecard) => {
            if let Some(path) = output.as_deref() {
                if let Err(error) = scorecard.save(path) {
                    elog!("[agent] --eval-out write failed: {error}");
                    return 2;
                }
            }
            match scorecard.to_json() {
                Ok(json) => {
                    olog!("{json}");
                    if scorecard.passed() {
                        0
                    } else {
                        1
                    }
                }
                Err(error) => {
                    elog!("[agent] scorecard serialization failed: {error}");
                    2
                }
            }
        }
        Err(error) => {
            elog!("[agent] --eval-suite failed: {error}");
            2
        }
    }
}

/// 进程退出时统一还原**会话级**沙箱 ACL 的 RAII 守卫。
///
/// 沙箱 DACL 现在按会话缓存（同一工作区整个进程只递归改写一次，见
/// `sandbox_win::cleanup_session_acls` 的说明），单条命令的 `Restorer::drop` 不再还原
/// 工作区。于是必须有一个进程级出口兜底：`run_cli_from` 无论正常返回还是提前 `return`，
/// 都由这里的 `Drop` 还原一次；单发模式的 `std::process::exit` 会跳过析构，所以那里再
/// 显式调一次（幂等，没有授权时是空操作）。
pub struct SessionAclCleanupGuard;

impl Drop for SessionAclCleanupGuard {
    fn drop(&mut self) {
        sandbox_win::cleanup_session_acls();
    }
}

/// R1（2026-12-09）：单文件多模式后端的 CLI 入口。
///
/// 独立 `agent.exe` 与 `lunac-daemon.exe --agent` 走**同一条**路径：
/// `run_cli()` 从 `std::env::args()` 取参数，`run_cli_from()` 由调用方传入
/// `--agent` 之后的剩余参数（零重复解析、零双二进制漂移）。
///
/// 返回进程退出码（`main.rs` 负责 `std::process::exit`）；路径里既有的
/// `std::process::exit` 仍保留，语义与独立 `agent.exe` 逐字节一致。
pub fn run_cli() -> i32 {
    run_cli_from(std::env::args().skip(1))
}
