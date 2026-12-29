//! `agent` 模块单测（后半）。

use std::path::{Path, PathBuf};

use super::*;
use super::tests::{env_of, temp_dir};

    /// Batch 2C：槽位启动覆盖的记住 / 读取 / 全空即清除。
    #[test]
    fn remember_slot_launch_override_round_trip_and_clear() {
        let slot_name = "side";
        remember_slot_launch_override(
            slot_name,
            SlotLaunchOverride {
                model: Some("  gpt-5  ".to_string()),
                provider: Some("openai".to_string()),
                cwd: Some("D:/work".to_string()),
            },
        );
        assert_eq!(
            slot_launch_override(slot_name),
            Some(SlotLaunchOverride {
                model: Some("gpt-5".to_string()),
                provider: Some("openai".to_string()),
                cwd: Some("D:/work".to_string()),
            })
        );
        // 全空 ⇒ 覆盖被删掉（回到 config/ai.json）。
        remember_slot_launch_override(slot_name, SlotLaunchOverride::default());
        assert_eq!(slot_launch_override(slot_name), None);
        // 纯空白等同空。
        remember_slot_launch_override(
            slot_name,
            SlotLaunchOverride {
                model: Some("   ".to_string()),
                provider: None,
                cwd: Some("".to_string()),
            },
        );
        assert_eq!(slot_launch_override(slot_name), None);
    }

    /// Batch 2C：覆盖指名模型时，命中 `saved_models` 就把整组凭据/端点换过去；
    /// 没命中至少换 `LUNAC_AGENT_MODEL`。
    #[test]
    fn launch_override_env_prefers_matching_profile_then_falls_back_to_model() {
        let config = AiConfig {
            provider: "deepseek".to_string(),
            url: "https://api.deepseek.com/v1".to_string(),
            key: "sk-global".to_string(),
            model: "deepseek-v4".to_string(),
            saved_models: vec![
                AiModelProfile {
                    id: "gpt-5-openai".to_string(),
                    name: "GPT-5".to_string(),
                    provider: "openai".to_string(),
                    url: "https://api.openai.com/v1".to_string(),
                    key: "sk-openai".to_string(),
                    model: "gpt-5".to_string(),
                    ..Default::default()
                },
                AiModelProfile {
                    id: "gpt-5-proxy".to_string(),
                    name: "GPT-5 (proxy)".to_string(),
                    provider: "openrouter".to_string(),
                    url: "https://openrouter.ai/api/v1".to_string(),
                    key: "sk-router".to_string(),
                    model: "gpt-5".to_string(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        // 带上 provider ⇒ 命中同 provider 的那条（而不是靠前但不同 provider 的）。
        let mut env: Vec<(&'static str, String)> = Vec::new();
        apply_launch_override_env(
            &mut env,
            &config,
            &SlotLaunchOverride {
                model: Some("gpt-5".to_string()),
                provider: Some("openrouter".to_string()),
                cwd: None,
            },
        );
        assert_eq!(env_of(&env, "LUNAC_AGENT_MODEL"), Some("gpt-5"));
        assert_eq!(
            env_of(&env, "LUNAC_AGENT_BASE_URL"),
            Some("https://openrouter.ai/api/anthropic")
        );
        assert_eq!(env_of(&env, "LUNAC_AGENT_TOKEN"), Some("sk-router"));
        assert_eq!(env_of(&env, "LUNAC_AGENT_PROVIDER"), Some("openrouter"));

        // 不带 provider ⇒ 取第一条命中（`id` 也能命中）。
        let mut by_id: Vec<(&'static str, String)> = Vec::new();
        apply_launch_override_env(
            &mut by_id,
            &config,
            &SlotLaunchOverride {
                model: Some("gpt-5-openai".to_string()),
                provider: None,
                cwd: None,
            },
        );
        assert_eq!(env_of(&by_id, "LUNAC_AGENT_MODEL"), Some("gpt-5"));
        assert_eq!(env_of(&by_id, "LUNAC_AGENT_TOKEN"), Some("sk-openai"));

        // 没命中任何 profile ⇒ 只覆盖模型名，不伪造凭据。
        let mut fallback: Vec<(&'static str, String)> = Vec::new();
        apply_launch_override_env(
            &mut fallback,
            &config,
            &SlotLaunchOverride {
                model: Some("mystery-model".to_string()),
                provider: None,
                cwd: None,
            },
        );
        assert_eq!(env_of(&fallback, "LUNAC_AGENT_MODEL"), Some("mystery-model"));
        assert_eq!(env_of(&fallback, "LUNAC_AGENT_TOKEN"), None);
        assert_eq!(env_of(&fallback, "LUNAC_AGENT_BASE_URL"), None);
    }

    /// Batch 2C：只有**存在**的目录才算 cwd 覆盖；写错路径不静默换目录。
    #[test]
    fn launch_override_cwd_requires_existing_directory() {
        let dir = temp_dir("launch-override-cwd");
        let existing = dir.display().to_string();
        assert!(launch_override_cwd(&SlotLaunchOverride {
            model: None,
            provider: None,
            cwd: Some(existing),
        })
        .is_some());
        assert!(launch_override_cwd(&SlotLaunchOverride {
            model: None,
            provider: None,
            cwd: Some(dir.join("nope").display().to_string()),
        })
        .is_none());
        assert!(launch_override_cwd(&SlotLaunchOverride::default()).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 三个槽位的启动策略：`main` 注入 MCP 文件、`pet` 隔离落盘、`side` 严格只读。
    #[test]
    fn launch_spec_for_slot_is_main_pet_and_side_specific() {
        let dir = temp_dir("slots");
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::write(
            dir.join("config").join("ai.json"),
            r#"{"provider":"deepseek","url":"https://api.deepseek.com/v1","key":"sk-test","model":"m"}"#,
        )
        .unwrap();

        // 槽位策略是**纯函数**（不需要 agent.exe 也在）：这里直接验策略本身，
        // 再单独验 `launch_spec_for_slot` 把它接好了。`base_spec` 要 agent.exe，
        // 测试机器上不一定有，所以策略断言不能经过它。
        let mcp_args = vec![
            "--mcp-server".to_string(),
            "stdio:C:/x/lunac.exe".to_string(),
        ];

        // ── main：完整能力 + LUNAC_MCP_FILE 注入（BUG FIX）。
        let mut main_env: Vec<(&'static str, String)> = vec![
            ("LUNAC_LOG_DIR", "L".to_string()),
            ("LUNAC_MCP_FILE", "stale".to_string()),
        ];
        apply_slot_env(&mut main_env, &dir, SLOT_MAIN);
        assert_eq!(
            env_of(&main_env, "LUNAC_MCP_FILE"),
            Some(
                dir.join("config")
                    .join("ai")
                    .join("mcp.json")
                    .display()
                    .to_string()
                    .as_str()
            )
        );
        // `set_env` 是覆盖不是追加：同一个键出现两次，最后一个胜出、前面的是未定义行为。
        assert_eq!(
            main_env
                .iter()
                .filter(|(name, _)| *name == "LUNAC_MCP_FILE")
                .count(),
            1,
            "MCP 文件变量只能有一条"
        );
        // R2：main 槽日志进顶层 `logs/agent-main/`。
        assert_eq!(
            env_of(&main_env, "LUNAC_LOG_DIR"),
            Some(
                dir.join("logs")
                    .join("agent-main")
                    .display()
                    .to_string()
                    .as_str()
            ),
            "main 槽日志进 logs/agent-main"
        );
        assert_eq!(
            env_of(&main_env, "LUNAC_TOOL_OUTPUTS_DIR"),
            Some(
                dir.join("cache")
                    .join("tool-outputs")
                    .join("agent-main")
                    .display()
                    .to_string()
                    .as_str()
            )
        );
        let main_args = args_for_policy(SLOT_MAIN, &[], "W", &mcp_args);
        assert!(main_args.contains(&"--mcp-server".to_string()));
        assert!(main_args.contains(&"--permission-prompt-tool".to_string()));
        assert!(!main_args.contains(&"--disallowedTools".to_string()));
        assert_eq!(main_args.last().map(String::as_str), Some("."));
        assert!(main_args.windows(2).any(|w| w == ["--add-dir", "W"]));
        // CMD-078：遗留 profile 档不再决定权限模式；主槽固定 acceptEdits。
        assert!(
            main_args
                .windows(2)
                .any(|w| w == ["--permission-mode", "acceptEdits"]),
            "主槽必须固定 acceptEdits（文件边界交给双盒沙箱）"
        );
        assert!(!main_args.contains(&"--dangerously-skip-permissions".to_string()));

        // ── pet：独立进程 + 落盘隔离 + 桥保留、远端 MCP 断开。
        let mut pet_env: Vec<(&'static str, String)> = vec![
            ("LUNAC_MCP_FILE", "stale".to_string()),
            ("LUNAC_SECOND_REVIEW", "on".to_string()),
        ];
        apply_slot_env(&mut pet_env, &dir, SLOT_PET);
        assert_eq!(
            env_of(&pet_env, "LUNAC_LOG_DIR"),
            Some(
                dir.join("logs")
                    .join("agent-pet")
                    .display()
                    .to_string()
                    .as_str()
            ),
            "桌宠日志必须进 logs/agent-pet"
        );
        assert_eq!(env_of(&pet_env, "LUNAC_SECOND_REVIEW"), Some("off"));
        assert_eq!(env_of(&pet_env, "LUNAC_PTC"), Some("off"));
        assert_eq!(env_of(&pet_env, "LUNAC_SKILL_MEMORY"), Some("off"));
        assert_eq!(env_of(&pet_env, "LUNAC_MCP_FILE"), None, "远端 MCP 不连");
        let pet_args = args_for_policy(SLOT_PET, &[], "W", &mcp_args);
        assert!(pet_args.contains(&"--mcp-server".to_string()), "宿主桥保留");

        // ── side：严格只读。
        let mut side_env: Vec<(&'static str, String)> = vec![
            ("LUNAC_MCP_FILE", "stale".to_string()),
            ("LUNAC_MEMORY", "on".to_string()),
        ];
        apply_slot_env(&mut side_env, &dir, SLOT_SIDE);
        assert_eq!(
            env_of(&side_env, "LUNAC_LOG_DIR"),
            Some(
                dir.join("logs")
                    .join("agent-side")
                    .display()
                    .to_string()
                    .as_str()
            )
        );
        for key in [
            "LUNAC_MEMORY",
            "LUNAC_PTC",
            "LUNAC_SECOND_REVIEW",
            "LUNAC_SKILL_MEMORY",
            "LUNAC_LOCAL_DECIDE",
        ] {
            assert_eq!(env_of(&side_env, key), Some("off"), "{key} 必须关掉");
        }
        assert_eq!(env_of(&side_env, "LUNAC_MCP_FILE"), None, "侧对话不连远端 MCP");

        // 只读闸：plan 档 + 一份写 / 执行 / 出网 / 子代理全裁的名单。
        // 侧对话**不许**被用户的权限档放大成可写。
        let side_args = args_for_policy(SLOT_SIDE, &[], "W", &mcp_args);
        let mode = side_args
            .iter()
            .position(|a| a == "--permission-mode")
            .expect("side must pin a permission mode");
        assert_eq!(side_args[mode + 1], "plan", "侧对话只能是 plan 只读档");
        assert!(!side_args.contains(&"--dangerously-skip-permissions".to_string()));
        assert!(!side_args.contains(&"--mcp-server".to_string()));
        assert!(!side_args.contains(&"--permission-prompt-tool".to_string()));
        assert!(!side_args.contains(&"--checkpoint".to_string()));
        // `--disallowedTools` 是 variadic ⇒ 必须是最后一个 flag，否则会把后面的值吞成工具名。
        let cut = side_args
            .iter()
            .position(|a| a == "--disallowedTools")
            .expect("side must disallow tools");
        let disallowed = &side_args[cut + 1..];
        assert_eq!(disallowed.len(), SIDE_DISALLOWED.len());
        for tool in [
            "Write",
            "Edit",
            "NotebookEdit",
            "ApplyPatch",
            "Cmd",
            "PowerShell",
            "SandboxExec",
            "ComputerUse",
            "Screenshot",
            "WebBrowser",
            "RunScript",
            "Agent",
            "AskUserQuestion",
            "PetControl",
            "SetWorkspace",
        ] {
            assert!(disallowed.iter().any(|d| d == tool), "{tool} 必须被裁掉");
        }
        // 只读工具不在名单里（它们仍可用）。
        for tool in ["Read", "Glob", "Grep", "WebSearch"] {
            assert!(!disallowed.iter().any(|d| d == tool), "{tool} 应保持可用");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 桌宠槽最小工具白名单：纯编码 / 终端 / 桌面操控工具必须被裁掉，
    /// 桌宠核心能力（含宿主桥工具）一个都不能误伤。
    #[test]
    fn pet_slot_trims_coding_and_terminal_tools() {
        let mcp_args = vec![
            "--mcp-server".to_string(),
            "stdio:C:/x/lunac.exe".to_string(),
        ];
        // 用户黑名单里故意混一个与 `PET_DISALLOWED` 重名的工具 + 一个核心工具：
        // 前者验去重，后者验「叠加而不是替换」。
        let blacklist = vec!["Read".to_string(), "WebSearch".to_string()];
        let pet_args = args_for_policy(SLOT_PET, &blacklist, "W", &mcp_args);
        let cut = pet_args
            .iter()
            .position(|a| a == "--disallowedTools")
            .expect("pet slot must disallow tools");
        // `--disallowedTools` 是 variadic：名单到下一个 `--` flag 为止。
        let disallowed: Vec<&str> = pet_args[cut + 1..]
            .iter()
            .take_while(|a| !a.starts_with("--"))
            .map(String::as_str)
            .collect();
        for tool in PET_DISALLOWED {
            assert!(disallowed.contains(tool), "{tool} 必须被裁掉");
        }
        assert!(disallowed.contains(&"PowerShell"), "桌宠槽不给终端");
        assert_eq!(
            disallowed.iter().filter(|name| **name == "Read").count(),
            1,
            "重名工具只能传一遍（与用户黑名单去重合并）"
        );
        assert!(disallowed.contains(&"WebSearch"), "用户黑名单仍生效");
        for tool in [
            "PetControl",
            "StickerSearch",
            "AskUserQuestion",
            "SendUserFile",
            "PetGrowth",
            "PetPersonaSuggest",
        ] {
            assert!(
                !disallowed.contains(&tool),
                "{tool} 是桌宠核心能力，不能被裁"
            );
        }
        // 主槽不受桌宠白名单影响（没用户黑名单就不传 `--disallowedTools`）。
        assert!(!args_for_policy(SLOT_MAIN, &[], "W", &mcp_args)
            .contains(&"--disallowedTools".to_string()));
    }

    /// CMD-046R ①：`drop_env` 只清待注入列表，清不掉**继承**环境。
    ///
    /// 所以隔离要两条一起验：`apply_slot_env` 把 `LUNAC_MCP_FILE` 从 `spec.env` 里删掉，
    /// `env_removals_for_slot` 再把它交给 `cmd.env_remove` —— 少任何一条，
    /// 宿主进程带着这个变量时桌宠 / 侧对话就会偷偷连上远端 MCP。
    #[test]
    fn pet_and_side_actively_remove_inherited_mcp_file() {
        // `main` 不但不删，还要注入（远端 MCP 只为主对话服务）。
        assert!(env_removals_for_slot(SLOT_MAIN).is_empty());

        let dir = temp_dir("mcp-removal");
        for slot in [SLOT_PET, SLOT_SIDE] {
            assert!(
                env_removals_for_slot(slot).contains(&"LUNAC_MCP_FILE"),
                "{slot} 必须主动从继承环境里删掉 LUNAC_MCP_FILE"
            );
            // 两条隔离路径同时成立：待注入列表里没有，且被列进 env_remove 清单。
            let mut env: Vec<(&'static str, String)> = vec![
                ("LUNAC_MCP_FILE", "inherited-from-parent".to_string()),
                ("LUNAC_LOG_DIR", "L".to_string()),
            ];
            apply_slot_env(&mut env, &dir, slot);
            assert_eq!(
                env_of(&env, "LUNAC_MCP_FILE"),
                None,
                "{slot} 的注入列表里不许有 MCP 文件变量"
            );
        }
        // 归一化后的名字也走同一条清单（C ABI 传进来的可能是大写 / 带空格）。
        assert!(env_removals_for_slot(&normalize_slot(" SIDE ")).contains(&"LUNAC_MCP_FILE"));
        assert!(env_removals_for_slot(&normalize_slot("PET")).contains(&"LUNAC_MCP_FILE"));
        assert!(env_removals_for_slot(&normalize_slot("")).is_empty());
        // 多会话槽位（2026-12-05）：和 main 一样保留 MCP 桥，不是 side 那种全裁。
        assert!(env_removals_for_slot(&normalize_slot("chat2")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 用 `cargo test -- --ignored --nocapture` 手动跑；断言拿到第一行 JSON 事件
    /// （凭据是假的，只验证「spawn + stdout 行队列」这条管道）。
    #[test]
    #[ignore = "需要本机 core-agent 构建产物"]
    fn live_spawn_emits_stream_json() {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let repo = manifest
            .parent()
            .and_then(|p| p.parent())
            .expect("repo root")
            .to_path_buf();
        let agent = ["release", "debug"]
            .iter()
            .map(|profile| {
                repo.join("core-agent")
                    .join("target")
                    .join(profile)
                    .join(AGENT_EXE)
            })
            .find(|path| path.is_file());
        let Some(agent) = agent else {
            eprintln!("skip: agent.exe not built");
            return;
        };

        let root = temp_dir("live");
        std::fs::create_dir_all(root.join("config")).unwrap();
        std::fs::write(
            root.join("config").join("ai.json"),
            r#"{"provider":"test","url":"http://127.0.0.1:9/v1","key":"sk-dummy","model":"test-model"}"#,
        )
        .unwrap();
        std::env::set_var("LUNAC_AGENT_EXE", &agent);
        start(&root).expect("agent must start");
        // init 在「收到第一条用户消息」时才发（与真实 CLI 每轮一致），
        // 所以这里先写一条最小用户消息；端点不可达 ⇒ 至少会回来一条 result。
        send(r#"{"type":"user","session_id":"","message":{"role":"user","content":[{"type":"text","text":"hi"}]},"parent_tool_use_id":null}"#)
            .expect("write to agent stdin");

        let mut line = None;
        for _ in 0..200 {
            if let Some(event) = poll() {
                line = Some(event);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        stop();
        std::env::remove_var("LUNAC_AGENT_EXE");
        let _ = std::fs::remove_dir_all(&root);

        let line = line.expect("expected at least one JSON event");
        assert!(line.contains("\"type\""), "not a protocol event: {line}");
    }

    #[test]
    fn session_trace_path_is_under_top_level_logs() {
        let root = Path::new("D:/Lunac");
        let path = session_trace_path(root);
        assert_eq!(path.file_name().and_then(|name| name.to_str()), Some("harness-trace.jsonl"));
        let logs = path.parent().expect("logs dir");
        assert_eq!(logs.file_name().and_then(|name| name.to_str()), Some("logs"));
        assert_eq!(logs.parent(), Some(root));
    }

    #[test]
    fn apply_slot_env_does_not_override_an_existing_trace_path() {
        let root = Path::new("D:/Lunac");
        let mut env = vec![("LUNAC_SESSION_TRACE", "custom.jsonl".to_string())];
        apply_slot_env(&mut env, root, SLOT_MAIN);
        assert_eq!(
            env.iter()
                .find(|(key, _)| *key == "LUNAC_SESSION_TRACE")
                .map(|(_, value)| value.as_str()),
            Some("custom.jsonl")
        );
    }

    /// Wave 2 P-CLEAN-1：宿主三档硬选路必须确定、可解释（模型永远不能自选）。
    #[test]
    fn tool_profile_routing_is_deterministic() {
        // Frontier / strong reasoning ⇒ CleanCore.
        for model in [
            "claude-3-7-sonnet",
            "anthropic/claude-opus-4",
            "gpt-5",
            "openai/o3-mini",
            "o4",
            "deepseek-v4.1",
            "deepseek-r1",
            "gemini-2.5-pro",
            "gemini-3-flash",
            "gemini-4",
        ] {
            assert_eq!(
                select_tool_profile(model, "fix the failing test", SLOT_MAIN),
                "clean_core",
                "{model} 应走 CleanCore"
            );
        }
        // Desktop GUI / plugin intent wins over model strength.
        for prompt in [
            "帮我截图看看",
            "屏幕上写了什么",
            "OCR 这张图",
            "桌宠动一下",
            "调音设置",
            "打开应用",
            "点击这个按钮",
            "打开浏览器",
            "use ComputerUse",
        ] {
            assert_eq!(
                select_tool_profile("gpt-5", prompt, SLOT_MAIN),
                "desktop_full",
                "{prompt} 应走 DesktopFull"
            );
        }
        assert_eq!(
            select_tool_profile("claude-opus-4", "", SLOT_PET),
            "desktop_full",
            "桌宠槽位固定 DesktopFull"
        );
        // Mid/low-end / local small models ⇒ GuidedCore.
        for model in [
            "deepseek-flash",
            "gpt-4o-mini",
            "qwen2.5-coder-7b",
            "llama-3.2-3b",
            "lunac-pro1",
        ] {
            assert_eq!(
                select_tool_profile(model, "fix the bug", "chat2"),
                "guided_core",
                "{model} 应走 GuidedCore"
            );
        }
    }

    /// 宿主显式覆盖 `LUNAC_TOOL_PROFILE` 时，路由器不得改写它。
    #[test]
    fn explicit_tool_profile_env_wins_over_the_router() {
        let mut explicit = Vec::new();
        apply_tool_profile_env(
            &mut explicit,
            "deepseek-flash",
            "",
            SLOT_MAIN,
            Some("desktop_full"),
        );
        assert_eq!(env_of(&explicit, TOOL_PROFILE_ENV), Some("desktop_full"));

        let mut blank = Vec::new();
        apply_tool_profile_env(&mut blank, "deepseek-flash", "", SLOT_MAIN, Some("  "));
        assert_eq!(
            env_of(&blank, TOOL_PROFILE_ENV),
            Some("guided_core"),
            "空白覆盖值不算显式配置"
        );

        let mut routed = Vec::new();
        apply_tool_profile_env(&mut routed, "claude-opus-4", "", SLOT_MAIN, None);
        assert_eq!(env_of(&routed, TOOL_PROFILE_ENV), Some("clean_core"));
    }
