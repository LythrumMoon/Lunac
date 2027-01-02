// cli_entry（自 lib.rs 机械拆出，零行为变更）。
use super::*;

/// 以显式参数运行 agent CLI。
///
/// `args` 不含可执行文件名，也不含分流用的 `--agent`：即
/// `lunac-daemon.exe --agent --profile coding_core …` 与
/// `agent.exe --profile coding_core …` 收到的参数完全相同。
pub fn run_cli_from<I, S>(args: I) -> i32
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let args: Vec<String> = args.into_iter().map(Into::into).collect();
    if args.iter().any(|a| a == "--version" || a == "-v") {
        olog!("agent 0.2.0 (lunac self-developed agent core, P1)");
        return 0;
    }
    // M10: deterministic eval suites run before any agent initialisation. The
    // daemon reaches this via `lunac-daemon.exe --agent --eval-suite ...`.
    if args.iter().any(|a| a == "--eval-suite") {
        return run_eval_suite_cli(&args);
    }
    // M2 代码结构索引探针：`agent --probe-code-index <dir>`。
    // 与 `--probe-tokens` 同一条纪律 —— 在 log::init 之前跑，冷启动开销最小。
    if let Some(index) = args.iter().position(|a| a == "--probe-code-index") {
        match args.get(index + 1) {
            Some(dir) => {
                olog!("{}", probe_code_index_json(dir));
                return 0;
            }
            None => {
                elog!("[agent] --probe-code-index 需要一个目录路径");
                std::process::exit(2);
            }
        }
    }
    // M1 离线基准：`agent --probe-tokens <path>` 只读一个文件、数三种口径并退出。
    // 必须在 `log::init` 之前：探针不初始化日志 / 网络 / 工具，冷启动开销最小。
    if let Some(index) = args.iter().position(|a| a == "--probe-tokens") {
        match args.get(index + 1) {
            Some(path) => match probe_tokens_json(path) {
                Ok(line) => {
                    olog!("{line}");
                    return 0;
                }
                Err(e) => {
                    elog!("[agent] --probe-tokens 读取 {path} 失败: {e}");
                    std::process::exit(2);
                }
            },
            None => {
                elog!("[agent] --probe-tokens 需要一个文件路径");
                std::process::exit(2);
            }
        }
    }
    // 判定预演（白箱账。W0）：`agent --analyze "<命令>"` 只跑 `bash_safety::analyze`
    // 并输。JSON。*不执行命令、不读配置、不落日。*。宿主的「安。预演」用它，
    // 保证预演与真实审批用的是同一套判定（不把规则抄第二遍）。
    if let Some(index) = args.iter().position(|a| a == "--analyze") {
        match args.get(index + 1) {
            Some(command) => {
                olog!("{}", analyze_json(command));
                return 0;
            }
            None => {
                elog!("[agent] --analyze 需要一条命令");
                std::process::exit(2);
            }
        }
    }
    // Wave 2 P-CLEAN-1：`agent --probe-profiles [model]` 三档前缀探针。
    // 与其它探针同一条纪律 —— 在 log::init 之前跑，不联网、不读会话配置。
    if let Some(index) = args.iter().position(|a| a == "--probe-profiles") {
        let model = args
            .get(index + 1)
            .filter(|value| !value.starts_with('-'))
            .cloned()
            .or_else(|| std::env::var("LUNAC_AGENT_MODEL").ok())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "deepseek-v4.1".to_string());
        olog!("{}", probe_profiles_json(&model));
        return 0;
    }
    // 落盘日志（<exe 根>\temp\logs\agent-YYYY-MM-DD.log）。release 是 GUI 子系统、
    // 没有控制台，下面所有 eprintln 线上都拿不到 —— 出问题只能靠这个文件回溯。
    log::init("agent");
    // 会话级 ACL 缓存的生命周期 = 本进程：退出（正常返回或提前 return）时统一还原一次。
    // 放在这里之后的位置早退都不涉及沙箱授权；单发 `exit` 另有显式调用。
    let _session_acl_guard = SessionAclCleanupGuard;
    let mut cli = CliArgs::parse(&args);
    journal::init();
    // CMD-116B：装上 S-5 的「后台命令在跑吗」探针 —— 生产里的 `Start-Sleep` 轮询守卫
    // 靠它才真的触发（问不到就放行，见 `tools::block_sleep_poll`）。
    tools::set_background_probe(any_background_cmd_running);
    // §待办 3-28.10 ①：技。fork 在开启技能记忆时要用它自建一条短命桥。
    set_mcp_server_spec(cli.mcp_server.as_deref());
    // 单发模式（--print）在解析后立刻定型：全局 stdout 形态与审批策略只有单发才改，
    // 常驻模式保持恒默认（StreamJson / Stdio）⇒ 行为逐字节不变。
    let single_shot = cli.single_shot();
    // `--continue` 只在单发下有意义（常驻模式下「继续」由宿主 / 用户驱动）。
    if cli.continue_task && !single_shot {
        log::warn("--continue 只在单发（--print）下生效，本进程已忽略");
    }
    let continue_ok = cli.continue_task && single_shot;
    // ── S2 检查点 / 恢复（2026-10-22）────────────────────────────
    // 默认**不写**：只有 `--checkpoint` / `--resume` / `--continue` 才落盘（见 checkpoint.rs）。
    // 失败**不静默回落**到空历史 —— 用户明确要求续跑，读不到就该拿到非 0 退出码，
    // 否则会以「没有上文」的姿态继续花钱（与 release 缺失时 exit 2 同一条纪律）。
    let checkpointing = cli.checkpoint || cli.resume.is_some() || continue_ok;
    // 角色常驻（§待办 3-22 分片 4）与检查点同一个开关：不落检查点的进程也不落角色会话。
    set_subagent_resident(checkpointing);
    let resume_spec: Option<String> = if continue_ok && cli.resume.is_none() {
        Some("latest".to_string())
    } else {
        cli.resume.clone()
    };
    let resumed = if let Some(spec) = resume_spec.as_deref() {
        match checkpoint::load(spec) {
            Ok((cp, _)) => {
                if let Err(e) = adopt_session_id(cp.session_id.clone()) {
                    elog!("[agent] --resume 失败：{e}");
                    log::warn(format!("--resume 失败：{e}"));
                    std::process::exit(2);
                }
                Some(cp)
            }
            Err(e) => {
                elog!("[agent] --resume {spec} 失败：{e}");
                log::warn(format!("--resume {spec} 失败：{e}"));
                std::process::exit(2);
            }
        }
    } else {
        None
    };
    // 审批 / 工作区口径随检查点落盘；恢复时按「**最严者胜**」单向合并（2026-10-31）——
    // 任一字段只往更严的方向并，绝不放宽：
    //   · 检查点那次是 `plan`，这次没重传 ⇒ **仍然只读**（防「--continue 忘带档位 = 悄悄放开写」）；
    //   · 检查点那次没开 skip-permissions ⇒ 这次也不替你开；
    //   · 检查点要求走审批卡 ⇒ 补上；
    //   · `--disallowedTools` 取并集、`--add-dir` 取交集（旧检查点没记目录时不做交集）。
    // 每次真的收紧了什么，都原样写进 stderr + agent 日志，不让它变成看不见的行为差异。
    let mut approval = approval_context(&cli);
    if let Some(cp) = &resumed {
        let current = approval.clone();
        let diffs = cp.approval.diff(&current);
        if !diffs.is_empty() {
            elog!(
                "[agent] --resume 提示：审批 / 工作区口径与检查点不同（左 = 检查点，右 = 本次；只收紧不放宽）：{}",
                diffs.join("；")
            );
            log::warn(format!("--resume 口径不一致：{}", diffs.join("；")));
        }
        let (tightened, notes) = cp.approval.tightest(&current);
        if !notes.is_empty() {
            apply_approval_context(&mut cli, &tightened);
            approval = approval_context(&cli);
            elog!(
                "[agent] --resume 已按「最严者胜」收紧本次口径：{}",
                notes.join("；")
            );
            log::warn(format!("--resume 收紧口径：{}", notes.join("；")));
        }
    }
    let print_query: Option<String> = if single_shot {
        match cli.print_query.clone() {
            Some(q) => Some(q),
            // `--continue` 没给 query ⇒ 用内置「接着做」提问，**不读 stdin**
            // （调度器 / CI 里 stdin 往往是关闭的，读一次会立刻得到空串）。
            None if continue_ok => Some(CONTINUE_PROMPT.to_string()),
            None => {
                // --print 没带值 ⇒ 从 stdin 读**一次**（整段当一条 query，读到 EOF 为止）。
                let mut buf = String::new();
                match std::io::stdin().read_to_string(&mut buf) {
                    Ok(_) => Some(buf),
                    Err(e) => {
                        elog!("[agent] --print 读取 stdin 失败: {e}");
                        Some(String::new())
                    }
                }
            }
        }
    } else {
        None
    };
    if single_shot {
        set_output_mode(match cli.output_format.as_str() {
            "json" => OutputMode::Json,
            "stream-json" => OutputMode::StreamJson,
            "text" => OutputMode::Text,
            other => {
                elog!("[agent] 未知 --output-format: {other}（按 text 处理）");
                OutputMode::Text
            }
        });
        // 单发才按 CLI 开关决定是否出 `stream_event` 增量行（默认关）；常驻不碰这个量
        // ⇒ 常驻恒 true、逐字节不变（宿主协议不动）。text / json 形态本就把非 result 行
        // 挡在 emit() 里，故「仅 stream-json 才看得到增量」这层由既有过滤自然满足。
        set_include_partial_messages(cli.include_partial_messages);
        set_approval_policy(if cli.skip_permissions {
            ApprovalPolicy::UnattendedAllow
        } else {
            ApprovalPolicy::UnattendedDeny
        });
        // 逐工具放行（2026-10-27，阶段 2B）：只在单发生效；常驻有审批卡，不需要也不接受。
        set_unattended_allow(effective_unattended_allow(&cli.unattended_allow));
    } else if cli.skip_permissions && !cli.ask_permission {
        // 常驻但**没有审批通道**（headless / CI / 直接喂 stdin 的服务）：skip 必须生效，
        // 否则每个写类工具都会干等 300 秒。有 `--permission-prompt-tool stdio` 时仍由
        // 前端审批（桌面端路径不变）。
        set_approval_policy(ApprovalPolicy::UnattendedAllow);
        log::warn("--dangerously-skip-permissions：常驻模式没有审批通道，已按无人值守放行");
    } else if cli.skip_permissions {
        log::warn(
            "--dangerously-skip-permissions 在常驻模式由前端审批；无人值守请去掉 --permission-prompt-tool stdio",
        );
    } else if !cli.unattended_allow.is_empty() {
        log::warn(
            "--unattended-allow 只在单发（--print）下生效：常驻模式有审批卡，参数已忽略",
        );
    }
    // A5：宿主设置里的「完全自动」审批方式。桌面端现在**始终保留 stdio 审批通道**：
    // 前端对普通 Ask 自动回 allow，但对 R4 的 `force_user_confirmation` 必须弹卡。
    // 只有没有审批通道的 headless / 单发形态才允许按无人值守放行。
    if !cli.ask_permission
        && std::env::var("LUNAC_RUN_MODE")
            .map(|value| value.trim().eq_ignore_ascii_case("auto"))
            .unwrap_or(false)
    {
        set_approval_policy(ApprovalPolicy::UnattendedAllow);
        log::warn("LUNAC_RUN_MODE=auto 且无审批通道：审批按无人值守放行");
    }
    // 落盘目录（<exe 根>\temp\tool-outputs）必须进可访问范围：单条工具输出超预算时
    // 全文落在那里，模型要自己 Read/Grep 取回 —— 工作区锁会拦工作区外的路径。
    let output_dir = tools::prepare_output_dir();
    log::info(format!("工具输出落盘目录: {}", output_dir.display()));
    let mut add_dirs = cli.add_dirs.clone();
    add_dirs.push(output_dir);
    // 出图落盘目录（A13，2026-10-03）：`<exe 根>\temp\images`。与 output_dir 同理进可访问
    // 范围 —— 不进的话，模型「生成完想再 Read 看一眼」会被工作区锁直接拒掉。
    let image_dir = image::prepare_image_dir();
    log::info(format!("出图落盘目录: {}", image_dir.display()));
    add_dirs.push(image_dir);
    // worktree 落盘根（A13，2026-10-11）：`<exe 根>\temp\worktrees`。与 output_dir / image_dir
    // 同理进可访问范围 —— 它**在用户工作区之外**（落点从 `<cwd>\.lunac-worktrees` 改到数据根，
    // 就是为了别在用户仓库里显出未跟踪目录），不进这个名单，工作区锁（`guard`）会把 worktree
    // 内的写直接拒掉。**只放行这一个应用自己的目录**，不放宽用户工作区的边界。
    let worktree_dir = tools::prepare_worktree_dir();
    log::info(format!("worktree 落盘根: {}", worktree_dir.display()));
    add_dirs.push(worktree_dir);
    // 技能目录（A4，2026-09-20）也要进可访问范围：复盘 fork 的白名单里有「改技能」
    // （`Write` / `Edit`），而技能目录在**工作区之外** —— 不进这个名单，最外层的工作区锁
    // 会把它直接拒掉（不是弹审批，是拒），「改技能」那半就永远不会发生。
    // 与 `output_dir` 同理：进的是**应用自己的目录**，不是把用户的工作区边界放宽。
    if let Some(dir) = extensions_dir() {
        if !dir.as_os_str().is_empty() && !add_dirs.contains(&dir) {
            add_dirs.push(dir);
        }
    }
    // 插件目录（<exe 根>\plugins，2026-09-28）同理进可访问范围：Lunac 要能**自己写插件**
    // （写 `<id>\lunac-plugin.json` + `index.js`），而它在工作区之外 —— 不进这个名单，
    // 工作区锁会直接拒掉写入，「自建插件」就永远做不成。
    // 注意这只。*放行应用自己的目。*，没有放宽用户工作区的边界。
    for var in ["LUNAC_PLUGINS_DIR", "LUNAC_MODULES_DIR"] {
        if let Ok(dir) = std::env::var(var) {
            let dir = PathBuf::from(dir.trim());
            if !dir.as_os_str().is_empty() && !add_dirs.contains(&dir) {
                add_dirs.push(dir);
            }
        }
    }
    // 定时任务 / 任务队列目录（<exe 根>\ModuleData\tasks，2026-10-17 / 2026-10-22）：
    // `CronList` 读 `cron.json` / `cron-state.json`，`TaskList` 读 `queue.json`；
    // 工作区已配置时它也在工作区之外 —— 与 `LUNAC_MODULES_DIR` 同一机制进可访问范围，
    // 否则工作区锁会让读取被拒。两个变量通常指向同一目录，去重后只放行一次。
    // **只放行这一个目录**，不放宽整个 `ModuleData` / `config`。宿主未注入时跳过（不猜路径）。
    for var in ["LUNAC_CRON_DIR", "LUNAC_TASKS_DIR"] {
        if let Ok(dir) = std::env::var(var) {
            let dir = PathBuf::from(dir.trim());
            if !dir.as_os_str().is_empty() && !add_dirs.contains(&dir) {
                add_dirs.push(dir);
            }
        }
    }
    // E8.5：把用户档位交给 Shell 隔离策略（`--permission-mode bypassPermissions`
    // 默认走用户态 Job 限额；只有显式 `LUNAC_SANDBOX_STRICT=1` 才开严格 AppContainer）。
    // 只影响**隔离级别**，不改变审批通道与危险命令硬闸。
    let effective_permission_mode = if cli.skip_permissions {
        "bypassPermissions"
    } else {
        cli.permission_mode.as_str()
    };
    sandbox_win::set_permission_mode(effective_permission_mode);
    let mut tools_ctx = tools::Ctx {
        cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        add_dirs,
        read_only: cli.permission_mode == "plan",
        locked: std::env::var("LUNAC_WORKSPACE_LOCKED").ok().as_deref() == Some("1")
            && !cli.skip_permissions,
        // 读禁目录（2026-10-13，桌宠模型目录保护）：宿主注入 `LUNAC_DENY_READ_DIRS`
        //（多路径 `;` 分隔、绝对路径；空则不注入）。启动时解析一次、进程内恒定 ——
        // 与 `locked` 同为「启动时定死」的策略边界。**只拦 Read / Glob / Grep**（见 tools::guard_read）。
        deny_read_dirs: tools::parse_deny_read_dirs(
            &std::env::var("LUNAC_DENY_READ_DIRS").unwrap_or_default(),
        ),
        // 有效工作目录的覆盖层（`EnterWorktree` / `ExitWorktree`，2026-10-11）：起手不在
        // 任何 worktree 里 ⇒ `None`（有效工作目录 = `cwd`）。见 `tools::Ctx::worktree`。
        worktree: Arc::new(Mutex::new(None)),
        // 会话级工作区覆盖（SetWorkspace，2026-12-01）：起手为空 = 用 `cwd`。
        // 主循环跨提问复用同一份 `Ctx`，所以模型切过去后本进程内持续有效。
        workspace: Arc::new(Mutex::new(None)),
        // 计划相位（A7）：**进程内**的状态，起手恒为「不在计划相位」——
        // 只读档是另一回事（那是用户档位，见 `read_only` 的注释）。
        plan_phase: Arc::new(AtomicBool::new(false)),
        // 实时输出回传**不在这里装**：它按「每一次工具调用」装上（见 run_one_tool），
        // 因为回调要绑死那一次的 tool_use_id。实时控制（后台运行 / 停止）同理。
        tool_output: None,
        shell_control: None,
        // 记忆作用域（2026-10-13）：起手全局；每个 user 轮开始前按本轮来源重设
        //（见提问循环里的 `tctx.memory_scope = turn_memory_scope(...)`）。
        memory_scope: tools::MemoryScope::Global,
        skill_scope: None,
        // BE-1 P1-5：同一会话内复用「已读窗口」签名，重复 Read 只回短桩。
        read_cache: Default::default(),
        read_seq: Default::default(),
        // M9：会话级文件乐观锁账本（Read / ReadSymbol 记录，写前校验 sha256）。
        read_ledger: Default::default(),
        session_allowed_roots: Default::default(),
    };

    // P3 MCP 工具桥：把 <exe 根>\tools\*.json 的用户工具接进工具池。
    // 连不上只是少一批工。—。内置工具必须照常可用，所以这里只记一行。
    //
    // **plan（只读）档也建桥，但不把 `mcp__*` 工具放进工具池**（2026-09-19 调整）：
    // 建桥的理由是桥上还挂着一个**自定义方法** `lunac/history_search`，它支撑只读工具
    // `SessionSearch` —— 只读档查自己的历史完全正当。不列工具的理由没变：MCP 工具在只读档
    // 一律会被 `dispatch_tool` 拒掉，列出来只会让工具清单随档位漂移、白占固定前缀。
    // 远端 MCP 服务器（2026-10-01）：配置写在 `config\mcp.json`，宿主任一情况都注入
    // 路径（`LUNAC_MCP_FILE`，文件不存在 = 没配）。与宿主那条 stdio 桥一起汇进 `McpSet`：
    // 上层只认这一个集合（有没有工具 / 调哪个工具），内部按工具名路由到对应的连接。
    let remote_servers = mcp::load_config();
    // 项目级 MCP（q3 第 2/3 步，2026-10-06）：读 `<工作目录>\.mcp.json`，但**不在这里连** ——
    // 项目服务器要过信任门，而信任询问要走审批通道、那条通道要 stdin 就绪（见
    // `connect_project_servers`）。这里只把配置读进来，真正的连接推迟到**首次查询前**。
    let project_servers = mcp::load_project_config(&tools_ctx.cwd);
    // MCP 配置改动监视（2026-10-06）：拍一次**启动快照**，之后收到 user 消息时比对 mtime，
    // 变了就上报 `system/mcp_config_changed`，由**前端在回合结束后**重启 agent。
    // 为什么是「上报 + 前端重启」而不是 agent 自己重启：agent 是宿主的子进程、重启不了自己；
    // 工具表又是固定前缀，配置改了没法热更（详见 `mcp::ConfigWatch`）。
    // ⚠️ 用 `Option` 包着：**报过一次就置 `None`**（见 `mcp_config_changed_event`）——
    // 「只检测一次」是字面意思：发现并上报之后，主循环连这个函数都不再调。
    let mut mcp_config_watch = Some(mcp::ConfigWatch::snapshot(&tools_ctx.cwd));
    if !project_servers.is_empty() {
        // ⚠️ 这里必须走 `log::info`（**agent 日志**）而不是 eprintln（宿主日志）：
        // 这条与下面那句「信任询问」是同一件事的两半，分居两个日志文件时，用户问
        // 「为什么改了 `.mcp.json` 没弹卡」就无从查起 —— 2026-10-06 实测踩到：改完文件
        // 没重启 agent（配置只在启动时读一次），只能靠文件 mtime 反推。
        // **带上指纹**：拿它与 `config\mcp-trusted.json` 里那份一比，立刻能判断
        // 这条与下面那句「信任询问」是同一件事的两半，分居两个日志文件时，用户问
        let infos = project_servers.servers();
        log::info(format!(
            "项目 MCP 配置：{} 台待过信任门 —— {}",
            infos.len(),
            infos
                .iter()
                .map(|s| format!("{}[{}] {} fp={}", s.name, s.transport, s.target, s.fingerprint))
                .collect::<Vec<_>>()
                .join(" | ")
        ));
    }
    let mut mcp_trust = mcp::TrustStore::load();
    if !remote_servers.is_empty() {
        elog!(
            "[agent] MCP 配置里有 {} 台远端服务器: [{}]",
            remote_servers.len(),
            remote_servers
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>()
                .join(",")
        );
    }
    // A13：把宿主这条 stdio 桥要用的两样东西备好 ——
    //   · `roots`   —— 工作区根（`file:///` URI），服务端拿它当 shell handler 的 cwd；
    //   · `elicit`  —— 服务端反向发 `elicitation/create` 时走的弹卡钩子（接审批通道）。
    // 两者只对宿主那条桥有意义：远端 HTTP 服务器不声明这两项能力（见 mcp.rs 的 handshake）。
    let bridge_roots = vec![dir_to_file_uri(&tools_ctx.cwd)];
    let bridge_elicit: Option<mcp::ElicitHandler> =
        Some(Box::new(|params: &Value| open_elicitation(params)));
    // sampling（服务端反向调用模型）：**默认声明**，每一台连上的服务器都装一份钩子
    // （宿主桥 / `.mcp.json` 外部 stdio / 远端 HTTP）—— 由 `sampling_handler_for` 每台现场构造。
    // 钩子体 `mcp_sampling_create` 含「高底线审批卡 + 成本护栏」；未就绪时明确拒绝。
    log::info(format!(
        "MCP sampling 默认声明：单次上限 {} tokens、会话上限 {} 次（用户同意一次即本会话内记住，重启即忘）",
        mcp_sampling_u64(MCP_SAMPLING_MAX_TOKENS_ENV, MCP_SAMPLING_DEFAULT_MAX_TOKENS),
        mcp_sampling_u64(MCP_SAMPLING_MAX_CALLS_ENV, MCP_SAMPLING_DEFAULT_MAX_CALLS),
    ));
    let mcp_set = mcp::McpSet::connect(
        cli.mcp_server.as_deref(),
        &remote_servers,
        &cli.disallowed,
        bridge_roots,
        bridge_elicit,
        sampling_handler_for,
    );
    if !mcp_set.is_empty() {
        let defs = mcp_set.defs();
        elog!(
            "[agent] MCP 已接通，用户工具 {} 个{}{}",
            defs.len(),
            if tools_ctx.read_only {
                "（只读档：不接入工具池）"
            } else {
                ""
            },
            tools::names(&defs).join(",")
        );
    }
    // `Remember` / `SessionSearch` / resources 读侧走的是**宿主那条 stdio 桥**
    // （`lunac/*` 自定义方法与 `tools\*.json` 都在它那边）。判据必须落在「有没有那条桥」上，
    // 不能只看集合空不。—。只配了远端服务器时集合非空，但那些方法必然失败。
    let has_lunac_bridge = mcp_set.has_lunac();
    // 集合整体为空 = 一条连接都没成 ⇒ 与旧实现一样按「没有桥」处理（下游全是 `Option` 语义）。
    let mut mcp_bridge = if mcp_set.is_empty() { None } else { Some(mcp_set) };

    // P4 技能（CMD-048）：8 个内置技能已编进二进制，磁盘目录只补充外部技能。
    // 渐进披露 —— 系统提示词只列 key + 描述，正文由 `Skill` 工具按需加载；
    // 读不出来就当作没有技能，不影响其它工具。
    let skills = skills::load();
    let skills_on = !skills.is_empty() && !cli.disallowed.iter().any(|d| d == "Skill");
    if !skills.is_empty() {
        elog!(
            "[agent] 技能 {} 个{}: [{}]",
            skills.len(),
            if skills_on { "" } else { "（已被 --disallowedTools 禁用）" },
            skills
                .iter()
                .map(|s| s.key.as_str())
                .collect::<Vec<_>>()
                .join(",")
        );
    }
    // 往期会话索引（A2）**自 2026-10-07 起不再注入**：新建对话必须与上个对话在模型侧隔离
    // （每次重启都会把刚结束的那个会话列进索引，模型思考里就带上个对话的痕迹 —— 用户报的
    // 就是这个）。取回侧保留：模型需要时自己调 `SessionSearch`（`lunac/history_search`）。
    // 长期记忆（A4，2026-09-20）：**启动时取一次**的全局冻结快照（桌宠私有那一份按轮现读，
    // 见提问循环里的 `turn_block`）。「写侧工具是否真的在池里」先算出来 —— 注入文案与条件
    // 注册必须同源，否则会出现「提示词让模型调 Remember，但它不在工具表里」这种自相矛盾的组合。
    let has_local_memory_dir = std::env::var_os("LUNAC_MEMORY_DIR")
        .map(|v| !v.is_empty())
        .unwrap_or(false);
    let remember_on = memory_enabled()
        && (has_lunac_bridge || has_local_memory_dir)
        && !cli.disallowed.iter().any(|d| d == "Remember");
    // 桌宠自我区（2026-10-13 人格地基）：两件写入侧工具**条件注册** —— 与 `Remember` 同判据
    // （没桥就写不进去，注册了也只是必然失败的占位）。运行时**只认桌宠轮**（见 dispatch_tool）。
    let pet_growth_on = has_lunac_bridge && !cli.disallowed.iter().any(|d| d == "PetGrowth");
    let persona_suggest_on =
        has_lunac_bridge && !cli.disallowed.iter().any(|d| d == "PetPersonaSuggest");
    let memory_section = memory_block(mcp_bridge.as_mut(), remember_on, tools::MemoryScope::Global);
    // 用户人格 / 自定义提示词（L2，2026-09-21）：与 skills / 索引 / 记忆同款的**启动时读一次**。
    // 宿主经 `LUNAC_PERSONA_FILE` 给出 `config\persona.md` 的路径；面板上保存后要**重启 agent**
    // 才生效 —— 热读会让系统提示词每轮都变、把整个固定前缀的缓存打掉（规则 18/23），
    // 而「重启才生效」这件事在面板上如实写明了。
    let user_persona = read_user_persona();
    if !user_persona.is_empty() {
        log::info(format!(
            "用户人格已注入系统提示词固定段：{} 字（{}）",
            user_persona.chars().count(),
            std::env::var(PERSONA_ENV).unwrap_or_default()
        ));
    }
    // 三块共享的段落先算一次（都是纯函数、与请求无关）：主提示词 / 子代理 / 复盘各自拼装，
    // 但环境块与技能清单**逐字节同源**，不各算一遍（规则 18 的「固定前缀」纪律）。
    //
    // 项目记忆（`AGENTS.md`，2026-10-01）**拼进 env_section**，不另开一路：三份提示词都取
    // 这一份字符串 ⇒ 子代理也拿得到项目约定（它同样在改文件），且三处逐字节一致。
    // 没有 `AGENTS.md` / 文件为空 ⇒ `project_block()` 返回空串，这一行与改造前逐字节相同。
    let env_section = format!(
        "{}{}",
        env_block(&tools_ctx.cwd),
        project_block(&tools_ctx.cwd)
    );
    let (skills_section, skills_stats) = skills::listing_with_stats(if skills_on { &skills } else { &[] });
    // §待办 3-28.11：超预算 。启动日志一。warn（总数 / 已列 / 未列 + 怎么改）。
    // 并把统计留给 `system/init`（界面据此提示）。没超时零噪音。
    if skills_stats.truncated() {
        log::warn(format!(
            "技能清单超出预算（{} 字符）：共 {} 个技能，只列出 {} 个，{} 个未进系统提示词 —— \
             模型看不到它们；缩短 description 或删掉不用的技能即可全部列出",
            skills::LISTING_BUDGET_CHARS,
            skills_stats.total,
            skills_stats.listed,
            skills_stats.omitted()
        ));
    }
    let _ = SKILLS_LISTING.set(skills_stats);
    // 场景化工具面（CMD-084 P0-2；CMD-085 起也决定系统提示词形态）：`DesktopFull`（默认）
    // 逐字节保留桌面提示词与全部工具；`coding_core` 只留核心编码规则与 17 件核心工具。
    // 提前到这里，让 `build_system_prompt` 与后面的工具过滤共用同一个 profile。
    let tool_profile = harness::ToolProfile::from_env();
    // Phase 8 · Wave P8-2：把已晋升 `Active` 的自学习策略**一次性**冻结进静态系统前缀
    // （会话初始化执行一次，单会话内逐字节不变 ⇒ 不破坏 Prompt Cache 冻结前缀）。
    // 没有生效策略时 `format_frozen_policy_block` 返回 `None`，此处一个字节都不追加。
    let mut system_prompt =
        build_system_prompt(tool_profile, &user_persona, &env_section, &skills_section);
    // `StickerSearch` 的使用提示（Batch 21）：只在桌宠槽追加 —— 其它槽的工具面与
    // 固定前缀**逐字节不变**（没有被注册的工具就不该出现在提示词里，规则 18 ⑤）。
    if pet_slot_enabled() {
        system_prompt.push_str(STICKER_SEARCH_HINT);
    }
    {
        let data_root = install_root_dir().unwrap_or_else(|| tools_ctx.cwd.clone());
        let workspace_hash = telemetry::workspace_hash(&tools_ctx.cwd);
        let policies = self_learning::load_policies(&data_root);
        if let Some(block) = self_learning::format_frozen_policy_block(
            &policies,
            &workspace_hash,
            self_learning::MAX_FROZEN_PREFIX_RULES,
        ) {
            system_prompt.push_str(&block);
        }
    }
    // 上下文块（长期记忆）：**不进 system**（2026-10-06，M2-16 方案 D，
    // 位置与代价见 `context_block_message`）。它由 `run_query` 幂等注入 history 开头。
    //
    // `mut` 只为「压缩边界刷新」（`refresh_memory_snapshot`，`todo.md` §待办 3-9 C）：
    // 会话中途新写的记忆不必重启 agent 才能看见 —— 压缩本来就是「前缀作废」的时刻，
    // 此刻重读一次记忆不额外废缓存。*跨提问持有的就是这一。*，刷新结果必须写回它。
    // 否则下一轮又会把旧块重新注入、记忆来回闪。
    let mut ctx_block = context_block_message(&memory_section);
    // 复盘 fork 的系统提示词 = 角色段 + 环境块 + 技能清单（与子代理同构，**不含记忆**：
    // 当前记忆每次都不同，放进复盘的**用户消息**里，系统提示词才能跨次逐字节相同）。
    let review_system = build_review_system(&env_section, &skills_section);
    // 子代理的系统提示词 = 角色段 + 环境块 + 技能清单。**与主提示词同源、只构建一次**，
    // 因此所有子代理共享一段逐字节相同的前缀（ai-spec §11 规则 18）。
    //
    // 为什么必须补后两块（2026-09-20 复查）：原实现只发 `SUBAGENT_SYSTEM` 角色段，于是
    //   ① 子代理**不知道自己的工作目录绝对路径** —— 它看不到主对话的环境块，只能指望
    //      调用方在 `prompt` 里手抄一遍 cwd（探针里模型确实手抄了，但不能指望每次都记得；
    //      抄错了它还会照着一个不存在的位置去 Glob）；
    //   ② `Skill` 在子代理的工具集里（技能是纯本地能力，与 MCP 桥无关），而**技能清单
    //      原本只写在主提示词里** —— 不给清单，等于给一串不知道有哪些钥匙的钥匙串。
    let subagent_system = build_subagent_system(&env_section, &skills_section);

    let mut tool_defs = tools::defs(&cli.disallowed);
    let mut tool_names = tools::names(&tool_defs);
    if skills_on {
        tool_defs.push(skills::tool_def());
        tool_names.push("Skill".into());
    }
    // 长期记忆的写入侧（A4）：**条件注册**，判据与上面那段注入文案同源（`remember_on`）。
    // 桥没接通就写不进去 —— 注册了也只是一件必然失败的工具，白占固定前缀。
    if remember_on {
        tool_defs.push(tools::remember_tool());
        tool_names.push("Remember".into());
    }
    // 桌宠自我区（2026-10-13 人格地基）：与 `Remember` 同款**条件注册**（判据见上面 `pet_*_on`）。
    // 运行时只认桌宠轮 —— 注册在池里是为了让桌宠轮看得见，非桌宠轮调用会被 `dispatch_tool` 拒。
    if pet_growth_on {
        tool_defs.push(tools::pet_growth_tool());
        tool_names.push("PetGrowth".into());
    }
    if persona_suggest_on {
        tool_defs.push(tools::persona_suggestion_tool());
        tool_names.push("PetPersonaSuggest".into());
    }
    // `StickerSearch`（Batch 21）：桌宠槽专属 —— 宿主给桌宠槽注入 `LUNAC_PET_SLOT=1`
    // 才注册，主聊天 / 侧对话 / 子代理的工具面一个字节都不变。运行时也只认桌宠轮。
    if pet_slot_enabled() && !cli.disallowed.iter().any(|d| d == "StickerSearch") {
        tool_defs.push(tools::sticker_search_tool());
        tool_names.push("StickerSearch".into());
    }
    // PTC / Code Mode（§待。3-28.15）：**条件注册** —。宿主开。`LUNAC_PTC=on` 才注册。
    // 关着时模型完全看不到 `RunScript`（注册了就等于在固定前缀里放一件不该出现的工具）。
    if ptc::enabled() && !cli.disallowed.iter().any(|d| d == "RunScript") {
        tool_defs.push(tools::run_script_tool());
        tool_names.push("RunScript".into());
    }
    // 出图（A13，2026-10-03）：**条件注册** —— 宿主配了 `config\ai.json` 的 image_model
    // 才会注入 `LUNAC_IMAGE_MODEL`。没配就注册，等于在固定前缀里放一件必然失败的工具
    // （与 `Remember` / resources 读侧同一条纪律，见 §11 规则 18 ⑤）。
    if image::enabled() && !cli.disallowed.iter().any(|d| d == "ImageGen") {
        tool_defs.push(image::tool_def());
        tool_names.push("ImageGen".into());
    }
    if let Some(b) = &mcp_bridge {
        // 只读（plan）档**不把 MCP 工具放进工具池**（桥仍然戴着，供 SessionSearch 用）——
        // 理由见上面建桥处的注释。
        //
        // M11（懒加载，roadmap §11.2）：CleanCore / GuidedCore 的顶层 `tools` 数组必须
        // **冻结**，外部 MCP 工具一律只经 `ToolGateway(op="help"|"call", tool="mcp:…")`
        // 访问（目录与完整 schema 都落在 tool_result 里）。DesktopFull 保留旧行为
        // （它没有 ToolGateway，逐字节兼容优先）。
        // 桌宠轨道（`PetCompanion`）同样不把外部工具塞进顶层：它只认自己的轻量白名单。
        if !tools_ctx.read_only
            && !tool_profile.includes_tool_gateway()
            && tool_profile != harness::ToolProfile::PetCompanion
        {
            // 。name 稳定排序。026-11-15）：顺序来自桥的注册顺序（读 `tools\*.json` 。
            // 目录遍历顺序），跨进。/ 跨机器可能不。冷启动首轮的前缀与上一进程不一致，
            // 缓存首轮必然全价。排序后同一组工具在任何机器上都拼出同一段前缀。
            let mut defs = b.defs();
            defs.sort_by_key(|d| {
                d.get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            });
            tool_names.extend(tools::names(&defs));
            tool_defs.extend(defs);
        }
    }

    // MCP resources 读侧两件（A3，2026-09-20）：**条件注册** —— 只在桥真的接上了用户工具
    // 时才追加（与 `Skill` 同理）。
    //
    // 为什么必须条件化：出厂时 `<exe 根>\tools\` 只有 README 与 `*.example`，**一个可加载的
    // 工具都没有** ⇒ `resources/list` 恒为空表。这时把它们注册进去，等于在**每一次请求的
    // 固定前缀**里放两件永远查不到东西的占位工具 —— 正是 §11 规则 18 ⑤ 批评的「空转项」。
    //
    // 判据用 `b.defs()` 而不是另发一次 `resources/list`：两者同源（都来自 `tools\*.json`），
    // 而 `defs()` 握手时已经拿在手里 —— 少一次启动 RPC。
    let has_user_tools = mcp_bridge.as_ref().is_some_and(|b| !b.defs().is_empty());
    if has_user_tools {
        for def in [
            tools::list_resources_tool(),
            tools::read_resource_tool(),
            tools::list_prompts_tool(),
            tools::get_prompt_tool(),
        ] {
            let name = def
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if cli.disallowed.iter().any(|d| d == &name) {
                continue;
            }
            tool_defs.push(def);
            tool_names.push(name);
        }
    }

    // 资源库来源工具（A5，2026-10-18）：**只在宿主桥可用时注册** —— 四个工具里两个
    // 走桥（来源目录在宿主），另两个虽本地但只有在「资源库」这套工作流里才有意义。
    // 没桥时注册 = 固定前缀里的空转项（同 resources 读侧的条件注册纪律）。
    // 插件存储 / 工具链（CMD-052B）同理并同址：数据桶（`plugin-data/<id>`）与工具链
    // （`plugins/<id>/.toolchain`）都在宿主侧，没桥就只剩「必然失败」。
    if mcp_bridge
        .as_ref()
        .is_some_and(|b| b.has_lunac())
    {
        for def in resource_hub_tools::tool_defs() {
            let name = def
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if cli.disallowed.iter().any(|d| d == &name) {
                continue;
            }
            tool_defs.push(def);
            tool_names.push(name);
        }
        for def in [
            tools::plugin_storage_tool(),
            tools::plugin_toolchain_tool(),
            tools::pet_model_config_tool(),
        ] {
            let name = def
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if cli.disallowed.iter().any(|d| d == &name) {
                continue;
            }
            tool_defs.push(def);
            tool_names.push(name);
        }
    }

    // Slice U1-B：**统一 12 颗核心原语**。三档共用同一张顶层表白名单（
    // `harness::UNIFIED_CORE_TOOL_NAMES`）；其余 40+ 件内置工具与全部 MCP 工具
    // 都只在注册表里，一律经 `ToolGateway(op="search" | "help" | "call")` 按需抵达。
    // 放在所有条件注册之后：`Skill` / 资源库 / 插件工具也一并按白名单收口 ⇒
    // 顶层 `tools` 数组跨轮次、跨重启逐字节不变。
    {
        let before = tool_defs.len();
        tool_profile.retain(&mut tool_defs);
        // `ToolGateway` 只在把网关留在顶层的档位追加；桌宠轨道（`PetCompanion`）
        // 连网关一并卸载 —— 否则它又能把全部重工具按需拉回来。
        if tool_profile.includes_tool_gateway()
            && !cli.disallowed.iter().any(|d| d == "ToolGateway")
        {
            tool_defs.push(tools::tool_gateway_def());
        }
        tool_names = tools::names(&tool_defs);
        log::info(format!(
            "工具面：LUNAC_TOOL_PROFILE={}，{before} → {} 件",
            tool_profile.as_str(),
            tool_defs.len()
        ));
    }

    // M3 深度护栏：子代理进程（`LUNAC_SUBAGENT_DEPTH >= 1`）不能再派子代理。
    // 直接移除 `Agent` 工具，避免「套娃」把成本 / 进程数放大到不可控。
    if harness::subagent_depth_reached() {
        let before = tool_defs.len();
        tool_defs.retain(|def| def.get("name").and_then(Value::as_str) != Some("Agent"));
        tool_names.retain(|name| name != "Agent");
        if before != tool_defs.len() {
            log::info("工具面：子代理深度 >= 1，已移除 Agent 工具（禁止递归派子代理）");
        }
    }

    // 复盘 fork 的工具集（A4）：从**本轮的工具池**里挑白名单子集 —— 于是它天然继承
    // `--disallowedTools` 与两处条件注册（没装技能 ⇒ 没有 `Skill`；没桥 ⇒ 没有 `Remember`）。
    // 这也顺带阻止了递归：`Agent` 不在白名单里，复盘看不到它。
    let review_defs: Vec<Value> = tool_defs
        .iter()
        .filter(|d| {
            d.get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| REVIEW_TOOL_WHITELIST.contains(&n))
        })
        .cloned()
        .collect();
    let review_setup = ReviewSetup {
        defs: review_defs,
        skills: skills.clone(),
        system: review_system,
        ask_permission: cli.ask_permission,
        // `--mcp-server` 的原样值：复盘拿它连自己那条桥（只为此用 `lunac/memory_write`）
        bridge_spec: cli.mcp_server.clone(),
        // 写侧是否可用：remember_on 为假（没桥 / 记忆被关 / `Remember` 被黑名单裁掉）时置假
        // = **不跑复盘**。理由：它的**唯一产品是记忆条目** —— 写不进去还每会话花一次 API
        // 调用，是纯粹的浪费（`should_review` 把 `enabled == false` 当关闭）。
        enabled: remember_on,
    };

    // ── 固定前缀体积自检 ───────────────────────────────────────────
    // 每轮请求都要重发的常量只有三块：system（身份 + 环境块 + 技能清单）、
    // tools（内置 + Skill + MCP/用户工具）。**前缀缓存优化前必须先知道这三块各有多大**
    // ——否则改了也不知道省在哪（字符数 ÷ 4 ≈ token，与 Hermes 的估算口径一致）。
    {
        let sys_chars = system_prompt.chars().count();
        let tools_chars: usize = tool_defs
            .iter()
            .filter_map(|d| serde_json::to_string(d).ok())
            .map(|s| s.chars().count())
            .sum();
        let ctx = max_context_tokens();
        let total_tokens = (sys_chars + tools_chars) as f64 / CHARS_PER_TOKEN;
        // 带上 system 的**指纹**：子目录记忆懒加载（2026-10-12）只进可变层、**绝不碰固定前缀**，
        // 这条哈希与「请求前缀」行里的 system 哈希同源（`log::hash64`）—— 两者相等即证据「前缀未变」。
        log::info(format!(
            "固定前缀 system={sys_chars}字/{:016x} tools={}个/{tools_chars}字 合计≈{} tokens（budget={ctx}，占 {:.1}%）",
            log::hash64(&system_prompt),
            tool_defs.len(),
            total_tokens.round() as u64,
            total_tokens / ctx as f64 * 100.0,
        ));
    }

    elog!(
        "[agent] P1–P4 就绪 session={} cwd={} 工具=[{}]{}{}",
        session_id(),
        tools_ctx.cwd.display(),
        tool_names.join(","),
        if tools_ctx.read_only { " 只读模式" } else { "" },
        if !cli.ask_permission {
            ""
        } else if tools_ctx.read_only {
            // 只读档只有 WebSearch / WebFetch / AskUserQuestion 需要审批
            // （写类工具直接被拒）
            " 网络与提问需审批"
        } else {
            " 写操作需审批"
        }
    );

    let cfg = match Cfg::from_env() {
        Ok(c) => c,
        Err(e) => {
            elog!("[agent] {e}");
            emit(json!({
                "type": "result",
                "subtype": "error_during_execution",
                "is_error": true,
                "num_turns": 0,
                "result": e,
                "session_id": session_id(),
            }));
            std::process::exit(1);
        }
    };

    log::info(format!(
        "cfg: endpoint={} model={} token={}",
        log::mask_secrets(&cfg.endpoint),
        cfg.model,
        if cfg.token.is_empty() { "(empty)" } else { "(set)" }
    ));

    // MCP sampling 的采样上下文（`detached()` 的副本，与主循环共享 `sub` 用量账）——
    // 钩子在 `McpSet::connect` 时就装好，但那时 `cfg` 还没建，故这一步补上。
    match cfg.detached() {
        Ok(c) => {
            if let Ok(mut g) = MCP_SAMPLING_CFG.lock() {
                *g = Some(c);
            }
        }
        Err(e) => log::warn(format!(
            "MCP sampling 上下文准备失败（sampling 将直接拒绝）：{e}"
        )),
    }

    // ── SessionStart hook（A9）──
    // 落点：配置就绪、还没开始收 stdin。此时发出的 stdout 事件前端**可能还没挂上监听**
    // （宿主刚 spawn 出 agent ⇒ 这一条的产出以落盘日志为主，前端可见为辅）。
    fire_plain_hook("SessionStart", &tools_ctx.cwd, json!({ "model": cfg.model }));

    // stdin 读取线程 → 查询线程（mpsc 解耦）。
    // 解耦的意义：查询线程在等审批回包时会阻塞，stdin 必须另有线程持续 drain，
    // 否则 control_response 根本读不到（这正是 P2 的前提）。
    let (tx, rx) = mpsc::channel::<Value>();
    if single_shot {
        // 单发（--print）：不读 stdin 循环，直接把这一条 query 投进队列、随后**丢掉投递端**
        // —— 主循环处理完这一条后下一拍就收到 Disconnected，与「stdin 关闭」同路优雅退出
        // （复用同一套收尾：collect_review / SessionEnd / 退出码判定）。
        let q = print_query.clone().unwrap_or_default();
        if q.trim().is_empty() {
            elog!("[agent] --print 单发模式没有 query（既未给 --print 后的值，stdin 也为空）");
            emit(json!({
                "type": "result",
                "subtype": "error_during_execution",
                "is_error": true,
                "num_turns": 0,
                "result": "--print requires a query argument or non-empty stdin",
                "session_id": session_id(),
            }));
            std::process::exit(2);
        }
        let _ = tx.send(json!({
            "type": "user",
            "session_id": "",
            "message": { "role": "user", "content": [{ "type": "text", "text": q }] },
            "parent_tool_use_id": null,
        }));
        drop(tx);
    } else {
        thread::spawn(move || {
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                let Ok(line) = line else { break };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                match serde_json::from_str::<Value>(trimmed) {
                    Ok(v) => {
                        // 暂停。026-11-14）：如果此刻正卡在审批上，先把所有待答审。
                        // 按「拒绝并中断」送回去，。await_approval 立刻醒来。
                        // pause 本身**不再进主队列** —。否则它会留到下一轮，刚开始就暂停。
                        //
                        // CMD-038（2026-11-25）：会话侧的停止键做的**不止**放行审批。
                        // 逐条列出，缺一条就退回到「要等到下一次安全点」：
                        //   ① 立刻置位 `TURN_CANCEL`（SSE 读等待 / 退避 sleep / 前台子代理都看它）；
                        //   ② 仍要 `deny_all_pending_approvals`（卡在审批上时不置位也醒不来）；
                        //   ③ 把**所有前台**命令置 `stop`（后台移交的那些不许动）。
                        // 返回 true（有审批被解）时仍然 `continue`：这条 pause 已被消费。
                        if v.get("type").and_then(Value::as_str) == Some("pause") {
                            request_turn_cancel();
                            let killed = stop_foreground_shells();
                            if killed > 0 {
                                log::info(format!("pause：已置停止标志的前台命令 {killed} 条"));
                            }
                            if deny_all_pending_approvals("用户暂停了对话") {
                                PAUSED_AT_APPROVAL.store(true, Ordering::SeqCst);
                            }
                            // CMD-053：**空闲时没有任何一轮会替我们发 `result`**。
                            // 主循环此刻不在 `run_query` 里（上一轮早就收口了），
                            // `TURN_CANCEL` 只是被置位、没有任何消费方 ⇒ 前端那条
                            // 「正在停止…」会一直转下去。这里补一条合成 `result` 把它
                            // 收干净：形状与真实收口一致（`is_error:false`），前端只当
                            // 「本轮已停」，不会冒出错误气泡。
                            if !turn_active() {
                                emit(json!({
                                    "type": "result",
                                    "subtype": "stopped",
                                    "is_error": false,
                                    "result": "",
                                }));
                                // 本轮根本不存在 ⇒ 取消位留着只会在下一次提问的轮首
                                // 制造一次自我暂停（`run_query` 入口会清，但空闲期里
                                // 派生的子代理 / 复盘也会读到它）。当场清掉。
                                clear_turn_cancel();
                                log::info("pause：当前没有进行中的回合，已补发合成 result{stopped}");
                            }
                            continue;
                        }
                        // 审批回包直接投给等它的工具调用，不进主队列
                        if route_control_response(&v) {
                            continue;
                        }
                        // 运行中命令的实时指令（2026-10-01，`tool_control`）：同样是「不占
                        // 对话、只改某个正在跑的东西的状态」，所以也不进主队列 ——
                        // 对话、只改某个正在跑的东西的状态」，所以也不进主队列 ——
                        if route_tool_control(&v) {
                            continue;
                        }
                        if tx.send(v).is_err() {
                            break;
                        }
                    }
                    Err(e) => elog!("[agent] 忽略非法 JSON 输入行: {e}"),
                }
            }
            // stdin 关闭 ⇒ 上游（lunac.exe）已退出
        });
    }

    // system/init 由 run_query 每轮发出（前端据此推进 agentState），启动时不必发
    // `--resume`：history 直接接着上次的检查点跑（没有该开关时为空，行为逐字节不变）。
    let mut history: Vec<Value> = resumed
        .as_ref()
        .map(|cp| cp.history.clone())
        .unwrap_or_default();
    // ── 跨提问的前缀归因状态（A16，2026-09-21）─────────────────────────
    // `prev_hist_hashes` = 上一次请求的 history **逐条**指纹，必须**跨提问**存活：
    // 原先它声明在 `run_query` 内部（局部）⇒ 每一问的首请求都看不到上一问末请求的
    // 指纹，日志里只剩 `公共前缀=0/0条`，于是「两次提问之间本侧有没有改写 history」
    // 这件事**在日志里根本没有证据**（这正是 A16 一开始卡住的地方）。
    // `question_seq` = 第几次用户提问（只进日志，让离线时能一眼认出「本问首请求」）。
    let mut prev_hist_hashes: Vec<u64> = Vec::new();
    // 提问序号接着检查点编号（`--resume`）；否则从 0 开始。
    let mut question_seq: u64 = resumed.as_ref().map(|cp| cp.question_seq).unwrap_or(0);
    // 任务级预算（S2 第一刀，2026-10-22）：**跨提问存活**，`LUNAC_TASK_BUDGET_TOKENS`
    // 缺省 0 = 关闭。放在主循环外是语义要求 —— 每一问各自 new 一份就退化成回合预算。
    // `--resume` 时把检查点里的累计值接上（否则「跨进程续跑」会把已花掉的钱一笔勾销）；
    // 当前进程没有开任务级预算（limit=0）则保持关闭，不让旧文件把闸门偷偷打开。
    let mut task_budget = TaskBudget::new(task_budget_tokens());
    if let Some(cp) = &resumed {
        if task_budget.limit > 0 {
            task_budget.used = cp.task_budget_used;
        }
    }
    // ── 后台复盘（A4）的装配状态 ────────────────────────────────────
    // `pending_review` = 上一次复盘还没收回来。**收的时机是「处理下一条消息之前」，且只收
    // 已经跑完的**（见 `collect_review`）—— 复盘是后台事务，不许它决定前台时延。
    // `reviewed_this_session` = 本次会话（= 本进程）是否已复盘过，**按作用域各一份**
    // （global / pet；即「每会话每 scope ≤ 1 次」，2026-10-13 配额折中）。`last_review_ts` =
    // 上次复盘时间（epoch 秒），**两侧共享同一个值**，启动时从 temp\review-last 读一次 ——
    // ── 后台复盘（A4）的装配状态 ────────────────────────────────────
    let mut review_seq: u64 = 0;
    let mut pending_review: Option<thread::JoinHandle<Result<String, String>>> = None;
    let mut reviewed_this_session = [false, false];
    let mut last_review_ts: Option<i64> = load_last_review_ts();
    // 项目 MCP 的信任门**只过一次**（首次真实提问前）：接上后工具表就是固定前缀的一部分，
    // 之后不再变（见 `connect_project_servers`）。
    let mut project_trust_done = false;
    // 主循环改成「带超时的接收」（2026-10-06）：`for msg in rx` 在空闲时会一直阻塞，而
    // 「**回合外**改了 MCP 配置」只有靠**空闲醒来**才能发现 —— 否则要等用户下次提问才发现，
    // 那时工具表已定死，只能白答一轮再重启（实测踩到，见 ai-spec §20.1）。
    // 超时分支不处理任何消息，只做一次 watcher 比对（报过后 `Option` 已置 `None`，零成本）；
    // 断开与原「迭代器结束」语义相同。
    //
    // CMD-085：本地判定端点的冷启动预热（`spawn_local_decide_warmup`）随 `decide.rs` 一并删除。
    // ── Phase-1 Agent Harness（CMD-083）──────────────────────────────
    // 进程级单实例：显式 `Session -> Turn -> Step` 生命周期、可选 JSONL 事件溯源
    // （`LUNAC_SESSION_TRACE` 未设置时纯内存、零磁盘开销）、冻结前缀指纹与快慢环隔离。
    // 这里只**记账 / 只读观测**：不产出、不改写任何 stdout JSON 事件。
    let mut harness = harness::SessionHarness::new(session_id());
    // 回合中被 `run_query` 分流出来的消息（非插入类）暂存在这里，回合结束后按原顺序处理，
    // 保证「不丢、不乱序」（§待办 3-28.1）。
    let mut backlog: VecDeque<Value> = VecDeque::new();
    // M7：`--resume-run` 从 journal 的最后一份 history 检查点续跑；没有检查点时
    // 只注入一条“核查 pending 工具”的提示，绝不盲目重放工具副作用。
    if let Some(run_id) = cli.resume_run.clone() {
        let snapshot = journal::resume_snapshot(&run_id);
        if let Some(snapshot) = &snapshot {
            if let Some(checkpoint) = journal::checkpoint_history(snapshot) {
                history = checkpoint;
            }
            question_seq = snapshot.run.turn;
        }
        // The injected prompt is built from the journal snapshot when one exists
        // and from the resume descriptor otherwise: a missing journal row must
        // never degrade resume into an empty turn.
        let descriptor = journal::resumable_run(&run_id);
        let pending = snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.tools.iter().rev().find(|tool| tool.status == "pending"));
        let last_step = descriptor
            .as_ref()
            .map(|run| run.last_step.clone())
            .filter(|step| !step.trim().is_empty())
            .or_else(|| pending.map(|tool| tool.tool_name.clone()))
            .unwrap_or_default();
        let prompt = if let Some(tool) = pending {
            let head: String = tool.input_json.chars().take(600).collect();
            // 关 AI 插件 / 关窗口会掐掉正在跑的 shell 命令（后台命令也在内）。
            // 回到窗口做 resume-run 时必须把这条命令原样重新拉起，而不能只让
            // 模型「检查一下现场」—— 那样后台命令就永远不再运行了。
            if matches!(tool.tool_name.as_str(), "Cmd" | "PowerShell" | "SandboxExec") {
                format!(
                    "Resume interrupted run {run_id}. The shell tool {} ({}) was left pending \
                     because the app closed/interrupted it; it is NOT running now. \
                     Re-launch THIS SAME command immediately with the same tool and parameters \
                     (do not merely verify or ask the user; re-run it first, use the background \
                     option when it is a long-running command). \
                     Continue from the last committed step after it starts.\n[interrupted tool input] {head}",
                    tool.tool_name, tool.tool_call_id
                )
            } else {
                format!(
                    "Resume interrupted run {run_id}. Tool {} ({}) was left pending; \
                     verify its side effect before retrying. Continue from the last committed step.\n\
                     [interrupted tool input] {head}",
                    tool.tool_name, tool.tool_call_id
                )
            }
        } else {
            format!(
                "Resume interrupted run {run_id}. Continue from the last committed step; \
                 do not repeat completed tool calls."
            )
        };
        // The command that was running died with the daemon process. Say so
        // explicitly: the model used to answer the interrupted turn with an
        // empty reply because it had no idea its long command was gone.
        let prompt = format!(
            "{prompt}\n[resume] 上次长命令因重启中断，请检查现场状态后继续完成。最后一步：{}",
            if last_step.trim().is_empty() {
                "（未知）"
            } else {
                last_step.as_str()
            }
        );
        backlog.push_back(json!({
            "type": "user",
            "message": { "role": "user", "content": [{ "type": "text", "text": prompt }] }
        }));
        log::info(format!(
            "M7 resume-run {run_id}: history={} pending={}",
            history.len(),
            pending.is_some()
        ));
    }
    loop {
        let msg = match backlog.pop_front() {
            Some(m) => m,
            None => match rx.recv_timeout(MCP_WATCH_TICK) {
                Ok(m) => m,
                Err(RecvTimeoutError::Timeout) => {
                    if let Some(ev) = mcp_config_changed_event(&mut mcp_config_watch, true) {
                        emit(ev);
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            },
        };
        collect_review(&mut pending_review);
        match stdin_kind(&msg) {
            StdinKind::User => {
                // 回合**已结束**才到的「插入」消息（通常撞上预算 / 轮次硬收口，没赶上安全点）：
                // 不在无回合状态下偷偷跑它 —— 前端没有回合状态，回答渲染不出来。如实告知，
                // 由用户决定是否重发；不带 `steer` 的普通 user 完全不受影响。
                if msg.get("steer").and_then(Value::as_str) == Some("insert") {
                    let text = extract_user_text(&msg);
                    log::warn(format!(
                        "回合已结束，丢弃未消费的插入消息：{} 字",
                        text.chars().count()
                    ));
                    emit(json!({
                        "type": "system",
                        "subtype": "steer_dropped",
                        "chars": text.chars().count() as u64,
                    }));
                    continue;
                }
                let images = extract_user_images(&msg);
                let mut prompt = extract_user_text(&msg);
                if prompt.trim().is_empty() && images.is_empty() {
                    continue;
                }
                // 纯图片提问（一个字都没写）：补一句最小文本，保证 history 仍以 user
                // 文本消息开头（不变量见 §11 规则 18 ①）。前端当前总会带上
                // `[Attached files]` 包装文本，这条是给别的调用方兜底。
                if prompt.trim().is_empty() {
                    prompt = "(the user attached image(s) with no text)".to_string();
                }
                // ── MCP 配置改动（回合内兜底，2026-10-06）──
                // 正常路径是**主循环空闲轮**先发现（`idle: true`，前端立即重启）；这一条是兜底：
                // 「改完文件后不到一个 tick 就提问」那类空档没被空闲轮抓到的情况。它带
                // `idle: false` ⇒ 前端会等本回合 `result` 收尾再重启（工具表已定死，就地重建的
                // 代价与风险 —— 拆桥 / 重弹信任卡 —— 远大于「答完这一回合再重启」）。
                if let Some(ev) = mcp_config_changed_event(&mut mcp_config_watch, false) {
                    emit(ev);
                }
                // ── 项目 MCP：首次查询前过信任门并接通（q3 第 3 步）──
                // **只做一次**（`project_trust_done`）：工具表是固定前缀，接上后就不再变。
                // 放在这里（而不是启动时）是因为信任询问要走审批通道、那条通道要 stdin 就绪。
                // 单发模式跳过：信任门要弹卡等回包，而无头单发没有回包通道（见 unattended_deny_reason）。
                if !single_shot && !project_trust_done {
                    project_trust_done = true;
                    // Slice U1-B：三档顶层都是统一的 **12 颗核心原语**，全部项目一把炮死
                    // —— 项目 MCP 工具同样只按需走 ToolGateway，不能在这里追进 `tools` 数组
                    // （否则固定前缀跨轮次改变，Prompt Cache 全量作废）。
                    // 桥本身仍然要接上（`mcp_bridge` 一出，`op="search"/"help"/"call"` 与
                    // `SessionSearch` 才能看到这些工具）；空切片 = 不往顶层数组里追任何东西。
                    let mut no_top_level_defs: Vec<Value> = Vec::new();
                    let mut no_top_level_names: Vec<String> = Vec::new();
                    connect_project_servers(
                        &tools_ctx.cwd,
                        &project_servers,
                        &mut mcp_trust,
                        &mut mcp_bridge,
                        &mut no_top_level_defs,
                        &mut no_top_level_names,
                        &cli.disallowed,
                        tools_ctx.read_only,
                    );
                }
                // ── UserPromptSubmit hook（A9）──
                // 能拦下**整轮提问**：提问不进历史、不烧 token。拦下的原因必须让用户看见
                // （`result.subtype=hook_blocked` ⇒ 前端按错误行渲染并退回 idle），
                // 否则表现就是「发了消息没反应」，最像卡死。
                if let hooks::Decision::Deny(reason) =
                    fire_plain_hook(
                        "UserPromptSubmit",
                        &tools_ctx.cwd,
                        json!({ "prompt": prompt }),
                    )
                    .decision
                {
                    log::warn(format!("UserPromptSubmit hook 拦下本轮提问：{reason}"));
                    emit(json!({
                        "type": "result",
                        "subtype": "hook_blocked",
                        "is_error": true,
                        "duration_ms": 0,
                        "num_turns": 0,
                        "result": format!("被 UserPromptSubmit hook 拦下：{reason}"),
                        "session_id": session_id(),
                    }));
                    continue;
                }
                question_seq += 1;
                // 「按轮思考覆盖」（2026-10-09，用户口径）：**桌宠那一轮一律关 thinking**。
                // 前端在该轮消息里带 `"thinking":"off"`；缺省（普通聊天）= 用全局开关
                // （`cfg.thinking`）。语义**只认 `off`**（其余值 = 不覆盖）—— 目的就是「按轮关」，
                // 不需要「按轮开」（全局开关已经能开）。
                let thinking_override =
                    thinking_override_from(msg.get("thinking").and_then(Value::as_str));
                // 记忆作用域（2026-10-13）：桌宠发起的那一轮读写**桌宠私有**那一份，其余用
                // 全局。写进 `tools_ctx`（`Remember` / 子代理 / 后台复盘 fork 都从它取），
                // 并据此决定本轮注入哪一份记忆 —— 两份**互不注入**。
                let turn_scope = turn_memory_scope(&msg);
                tools_ctx.memory_scope = turn_scope;
                // 成长笔记的「每轮 ≤ 1 条」闸随本轮复位（见 `PET_GROWTH_USED_THIS_TURN`）。
                PET_GROWTH_USED_THIS_TURN.store(false, Ordering::Relaxed);
                // 全局轮用进程内的**快照本体**；桌宠轮**按轮现读**（桌宠笔记 / 成长笔记是
                // 它会话里现长出来的，冻结会让「刚记的当轮看不见」）。
                //
                // 2026-10-23（§待办 3-9 C）：全局轮不再传 `ctx_block` 的副本 —— 压缩边界
                // `refresh_memory_snapshot` 会把刷新结果写回它，副本会让下一轮退回旧快照。
                // 桌宠轮仍是一个只在本轮有效的局部块（下一轮反正重读）。
                // 桌宠轮仍是一个只在本轮有效的局部块（下一轮反正重读）。
                let mut pet_block: Option<Value>;
                let block_ref: &mut Option<Value> =
                    if matches!(turn_scope, tools::MemoryScope::Global) {
                        &mut ctx_block
                    } else {
                        let section = memory_block(mcp_bridge.as_mut(), remember_on, turn_scope);
                        let growth = growth_block(mcp_bridge.as_mut(), pet_growth_on);
                        pet_block = context_block_message(&format!("{section}{growth}"));
                        &mut pet_block
                    };
                run_query(
                    &cfg,
                    &mut history,
                    &mut prev_hist_hashes,
                    question_seq,
                    checkpointing,
                    &approval,
                    &mut task_budget,
                    &prompt,
                    &images,
                    &tools_ctx,
                    &tool_defs,
                    &tool_names,
                    cli.ask_permission,
                    mcp_bridge.as_mut(),
                    &skills,
                    &system_prompt,
                    &subagent_system,
                    block_ref,
                    thinking_override,
                    // 中途三态控制（§待办 3-28.1）：轮首分流 stdin —— 插入的消息进本轮
                    // history，暂停在安全点收口；其余消息暂存 backlog 交给主循环。
                    &rx,
                    &mut backlog,
                    &mut harness,
                );
                // CMD-038：回合结束 ⇒ 取消信号必须清掉，否则下一次提问一进轮首就被
                // 自己上一轮的停止请求收口。`run_query` 入口还有一次兜底复位。
                clear_turn_cancel();
                // S2 检查点（2026-10-22）：回合收尾后落一份（含本轮新长出来的 history 与
                // 任务级预算累计）。默认关；写失败只 warn —— 续跑是增强，不能反过来中断对话。
                // CMD-071（Bug #6）：`run_query` 在返回前已经 emit 了 `result`，下面这一整段
                // 都是**回合后的非关键收尾**（检查点 / 结论落盘 / 记忆候选 / 复盘）。
                // 它们必须留在这里，绝不能挪到 `result` 之前 —— 否则前端会一直停在停止按钮 `■`。
                save_checkpoint(
                    checkpointing,
                    question_seq,
                    task_budget.used,
                    &approval,
                    &history,
                );
                // 里程碑写入（结论索引）：一轮提问收尾后把最近窗口的结论确定性落盘（**不调模型**），
                // 在它们可能被压缩丢掉之前先保住。见 `flush_turn_conclusions`。
                flush_turn_conclusions(turn_scope, &history, question_seq);
                // 记忆候选抽取（S1 第二切片，2026-10-15）：**每 K 轮**触发一次 —— 复用 S1 的
                // 摊销口径（`prescreen_due` + `decide::amortize_k`），**不新造计时器**。
                // **只落账本**：绝不写 MEMORY.md / 绝不改任何注入（见 `extract_candidates`）。
                // 单发不抽（进程马上退出、白等一次本地调用）；开关关 / 未配端点 ⇒ 零请求零账本行。
                if !single_shot && prescreen_due(question_seq, decide::amortize_k()) {
                    extract_candidates(&history, turn_scope, question_seq);
                }
                // 复盘的四个前置（方案 B，2026-10-11；2026-10-13 折中把每会话配额按 scope 拆）：
                // ① 本轮确实完成了一次用户提问（本代码位置即保证 —— 它在 run_query 返回之后，
                // 不在工具轮中途）；② 不是只读（plan）档、也不在计划相位（复盘的唯一产品就是
                // 一条 `Remember` 写入，那两档下 `write_blocked` 会直接拒 ⇒ 派出去也是白烧一次
                // API）；③ 写侧可用 + 距上次复盘 ≥ 30 分钟（时间闸两侧共享）+ **本轮 scope 这一份**
                // 的「每会话 ≤ 1 次」还没消耗（见 should_review）；④ 上一轮那次已经收干净
                // （pending 非空就不再派，防两条复盘并发）。
                // 「当前记忆」在主线程读（那条桥归主线程）—— 复盘靠它避免重复写。
                // 单发模式不派复盘：进程马上就要退出，后台线程会被直接杀掉，
                // 那次云调用纯属白烧（单发的语义就是「跑一轮、拿结果、退出」）。
                if !single_shot
                    && pending_review.is_none()
                    && !tools_ctx.read_only
                    && !tools_ctx.plan_phase.load(Ordering::Relaxed)
                    && should_review(
                        review_setup.enabled,
                        reviewed_this_session,
                        last_review_ts,
                        now_epoch_secs(),
                        turn_scope,
                    )
                {
                    // 「当前记忆」按**本轮作用域**读（桌宠轮读桌宠私有那份）：复盘据此避免
                    // 重复写、且写回的也是同一份（`tools_ctx.memory_scope` 已随本轮设好，
                    // 「当前记忆」按**本轮作用域**读（桌宠轮读桌宠私有那份）：复盘据此避免
                    let memory = fetch_memory(mcp_bridge.as_mut(), turn_scope).unwrap_or_default();
                    review_seq += 1;
                    // spawn 前先吃掉**本轮 scope** 的会话配额（无论派没派成，本 scope 本会话都
                    // 不再重试）——「每会话每 scope ≤ 1 次」是硬上限。只有**真派出去**了才记
                    // 「上次复盘时间」（写侧发生了一次云调用，下一次要隔 30 分钟）；派不出去
                    // （配置副本建不出 / 快照为空）不记时间，于是下个会话仍可再来一次。
                    // （配置副本建不出 / 快照为空）不记时间，于是下个会话仍可再来一次。
                    reviewed_this_session[turn_scope.index()] = true;
                    if let Some(handle) =
                        review_setup.spawn(&cfg, &tools_ctx, &history, &memory, review_seq)
                    {
                        pending_review = Some(handle);
                        let now = now_epoch_secs();
                        last_review_ts = Some(now);
                        save_last_review_ts(now);
                    }
                }
            }
            // 会话历史整体替换（宿主 → agent，2026-09-17）。
            // 用途：① 回退历史后让 agent 的上下文与界面**保留下来的那部分**一致。
            // 旧实现靠宿主侧 `stop_cli` + `start_cli` 把上下文整个清空，代价是保留下来
            // 的上文也一起丢。—。用户表现为「回退后引用不到上文」。
            // ② 从磁盘恢复一个旧会话后把它的消息灌回来（恢复只重建了 DOM，agent 侧为空）。
            // **只替换历史、不触发模型调用**：这不是一次提问，不该产生回答与 token。
            StdinKind::SetHistory => {
                // 1) 同步前端真实会话 ID（若随消息下发），避免跨会话复用常驻进程时
                //    `conclusions/*.jsonl` 与检查点继续沿用旧会话的进程 ID。
                if let Some(sid) = msg
                    .get("session_id")
                    .or_else(|| msg.get("sessionId"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let _ = adopt_session_id(sid.to_string());
                }
                // 2) 会话级瞬态全部原子复位，防止上一会话的审批/预算/复盘标志串台。
                question_seq = 0;
                reviewed_this_session = [false; 2];
                task_budget.used = 0;
                // 专职子代理档案是**会话级**的（CMD-051）：切会话 / 恢复旧会话必须清空，
                // 否则新对话里同名的派发会悄悄继承上一段对话的专属提示词。
                let dropped = subagent_role::specialist_count();
                subagent_role::clear_specialists();
                if dropped > 0 {
                    log::info(format!("set_history: 清空 {dropped} 份专职子代理档案"));
                }
                let msgs = msg
                    .get("messages")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                history = normalize_history(msgs);
                // 恢复会话时把上一次的压缩摘要**钉回**上下文（CMD-045）。
                //
                // 为什么必须钉：前端把压缩卡片随会话存进了 `chat.db`，界面上「压缩过」是
                // 事实；而 `chat.db` 里的消息是压缩**后**的可见对话 —— 恢复时 agent 拿到的
                // 上下文里那段摘要本来就不存在。不钉回去，用户看到卡片、模型却完全不知道
                // 那段历史，接着干活就会把已经确定过的事重做一遍。
                //
                // 只在 `role` 是 user 的合成消息之后（下标 1），与 `restore_after_compaction`
                // 的落点一致；已有同文摘要时跳过，避免反复恢复把同一条钉成多份。
                if let Some(summary) = msg
                    .get("compaction_summary")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    // 去重判据必须**逐条消息取正文**再比，不能 `m.to_string().contains(..)`：
                    // JSON 序列化会把换行转义成 `\n`（两字符），五段摘要永远匹配不上，
                    // 于是每次恢复都会再钉一份。这个坑 2026-11-24 已踩过一次。
                    let already = history.iter().take(3).any(|m| {
                        m.get("content")
                            .and_then(Value::as_array)
                            .is_some_and(|blocks| {
                                blocks.iter().any(|b| {
                                    b.get("text")
                                        .and_then(Value::as_str)
                                        .is_some_and(|t| t.trim() == summary)
                                })
                            })
                    });
                    if !already {
                        history.insert(
                            1.min(history.len()),
                            json!({ "role": "user", "content": [{ "type": "text", "text": summary }] }),
                        );
                        log::info(format!(
                            "set_history: 钉回压缩摘要 {} 字（恢复后上下文与界面一致）",
                            summary.chars().count()
                        ));
                    }
                }
                // 只留 log::info（agent 日志）—— 原来这里还多一行同文本的 eprintln，
                // 而宿主会把 stderr 以 warn 级镜像进自己的日志 ⇒ 同一件事两个文件各一条。
                log::info(format!("set_history: {} 条", history.len()));
                emit(json!({
                    "type": "system",
                    "subtype": "history_set",
                    "messages": history.len(),
                }));
                // 回退 / 恢复会话也会整份换掉 history —— 检查点必须跟着换，否则
                // `--resume` 会把用户已经回退掉的内容又续回来。
                save_checkpoint(checkpointing, question_seq, task_budget.used, &approval, &history);
            }
            // 没被认领的 control_response（如请求已超时）在这里丢弃即可
            StdinKind::ControlResponse => {}
            // 空闲时收到 pause：没有正在跑的回合，无事可做（不回错 —— 前端可能与本轮
            // 的 result 抢占几毫秒，属于正常竞态）。
            StdinKind::Pause => {
                log::info("收到 pause，但当前没有运行中的回合（忽略）");
            }
            // 手动压缩一次（2026-10-11，stdin 输入 {"type":"compact"}）：复用自动压缩的
            // Force 路径，压动与否都保证回一条 system/context_compacted（前端已有该事件渲染）。
            StdinKind::Compact => {
                // `/compact <关注点>`（CMD-045）：`focus` 只影响摘要提示词的倾向。
                let focus = msg.get("focus").and_then(Value::as_str);
                let compacted = manual_compact(
                    &cfg,
                    &mut history,
                    &tools_ctx.cwd,
                    tools_ctx.memory_scope,
                    focus,
                );
                // 手动压缩同样是一个压缩边界（§待办 3-9 C）：真压动过就重读一次记忆，
                // 让「会话中途写的记忆」不必重启 agent 就能被下一问看见。
                if compacted {
                    // CMD-083：手动 `/compact` 也是一次 CompactionTriggered。
                    harness.record_compaction("manual");
                    refresh_memory_snapshot(
                        &mut history,
                        &mut ctx_block,
                        mcp_bridge.as_mut(),
                        remember_on,
                        pet_growth_on,
                        tools_ctx.memory_scope,
                    );
                }
            }
            // AI 窗口关闭 / 代理配置变化：丢掉缓存的 HTTP client 与 DNS 结果。
            // 正在跑的请求各自持有旧 client，不受影响；下一次请求重新解析。
            StdinKind::NetworkRefresh => {
                http::refresh_clients();
                log::info("network_refresh：已丢弃缓存的 HTTP client / DNS 结果");
                emit(json!({ "type": "system", "subtype": "network_refreshed" }));
            }
            StdinKind::Unknown(other) => elog!("[agent] 忽略输入类型: {other:?}"),
        }
    }
    // CMD-083：干净退出 ⇒ 收口会话并落一条 `SessionEnded`（含 SessionMetrics 汇总；
    // `LUNAC_SESSION_TRACE` 未设置时只留在内存里，零磁盘写入）。
    harness.end_session();
    // 同 set_history：两处同文本，只留 agent 日志那一份
    // 退出前收掉**已完成**的复盘（还在跑的直接放弃：进程要退出了，等它没有意义 ——
    // 它写的是记忆文件，半途停下也只是丢掉这一条）。`collect_review` 不阻塞。
    if !collect_review(&mut pending_review)
        && pending_review.is_some() {
            log::info("退出：后台复盘仍在运行，不等它");
        }
    log::info(if single_shot {
        "=== agent exit (single-shot) ==="
    } else {
        "=== agent exit (stdin closed) ==="
    });
    // ── SessionEnd hook（A9）──
    // 上游（lunac.exe）已退出 / 主动关了 stdin ⇒ 这个 agent 进程的生命周期结束。
    // 同样是「只做事、拦不住」的一类：脚本可以用它清理临时资源、发通知。
    fire_plain_hook("SessionEnd", &tools_ctx.cwd, json!({}));
    // CMD-028 P1-27：**在主线程上显式断开 MCP 桥**，而不是靠进程退出时的 `Drop`。
    //
    // 为什么要显式：`McpSet` 里的 stdio 子进程句柄在 `Drop` 里关 —— 而进程正常退出时
    // 主义上的静态析构顺序不受我们控制，子进程可能变成孤儿留在系统里（远端 HTTP 连接
    // 也就不会被礼貌关闭，服务端要等到超时）。这里 drop 掉让「关管道 / 收子进程」
    // 落在**日志还活着**的时候，出了错还有一行可查。
    drop(mcp_bridge);
    log::info("MCP 桥已断开（stdio 子进程与远端连接随句柄一起关）");
    // 后台浏览器会话（CMD-041）：与上面同一条理由 —— **显式**收，不靠退出时的静态析构。
    // 会话线程持有 `ProcessTree`；正常退出的析构顺序不归我们管，早一点 close 能保证
    // 临时 profile（里面有 cookie / 缓存）被清掉，并留下 `status=closed` 的 `latest.json`。
    // 注意位置：必须在单发 `exit` 之前（那里会直接结束进程，后面的代码不会跑）。
    computer_use::close_all();
    // 单发（--print）退出码：成功 0；失败 1；带检查点时「清单未完成」= 3
    // （任何 is_error 的 result 或未放行的需审批工具都会置 SINGLE_SHOT_FAILED）。
    if single_shot {
        let leftover = todo_has_unfinished(&history);
        let code = single_shot_exit_code(
            SINGLE_SHOT_FAILED.load(Ordering::Relaxed),
            leftover,
            checkpointing,
        );
        if code == 3 {
            log::info("单发退出码 3：TodoWrite 清单未完成（可用 --continue 续跑）");
        }
        // `std::process::exit` 不跑析构 ⇒ 在这里显式还原会话级 ACL（幂等）。
        sandbox_win::cleanup_session_acls();
        std::process::exit(code);
    }
    0
}
