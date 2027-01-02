//! `agent` 模块单测（前半）。

use std::collections::VecDeque;
use std::path::PathBuf;

use super::*;

    pub(super) fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lunac-agent-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    /// 项目模式隐藏 `sandbox-workspace`，退出时只撤回本项目模式加的那一条：
    /// 用户自己隐藏的技能（这里是 `debug`）必须原样保留。
    #[test]
    fn project_mode_hides_sandbox_skill_and_restores_only_its_own_entry() {
        let root = temp_dir("project-skills");
        let hidden = crate::paths::ai_extensions_dir(&root).join(".hidden-skills.json");
        std::fs::create_dir_all(hidden.parent().unwrap()).unwrap();
        std::fs::write(&hidden, "[\"debug\"]\n").unwrap();

        sync_project_skill_visibility(&root, true).expect("hide in project mode");
        let keys = read_json_string_list(&hidden);
        assert!(keys.iter().any(|k| k == "debug"), "user-hidden skill must stay");
        assert!(
            keys.iter().any(|k| k == "sandbox-workspace"),
            "sandbox-workspace must be hidden in project mode: {keys:?}"
        );

        sync_project_skill_visibility(&root, false).expect("restore outside project mode");
        let keys = read_json_string_list(&hidden);
        assert_eq!(keys, vec!["debug".to_string()], "only our own entry is restored");
        assert!(
            !crate::paths::ai_extensions_dir(&root)
                .join(".hidden-skills.project.json")
                .exists(),
            "marker is removed after restore"
        );

        // If the user had already hidden it themselves, we must not claim it.
        std::fs::write(&hidden, "[\"sandbox-workspace\"]\n").unwrap();
        sync_project_skill_visibility(&root, true).expect("idempotent project hide");
        sync_project_skill_visibility(&root, false).expect("no-op restore");
        let keys = read_json_string_list(&hidden);
        assert_eq!(
            keys,
            vec!["sandbox-workspace".to_string()],
            "a user-hidden skill must not be un-hidden by leaving project mode"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn endpoint_strips_v1_and_appends_anthropic() {
        assert_eq!(
            agent_endpoint("https://api.deepseek.com/v1", ""),
            "https://api.deepseek.com/anthropic"
        );
        assert_eq!(
            agent_endpoint("https://api.deepseek.com", ""),
            "https://api.deepseek.com/anthropic"
        );
        assert_eq!(
            agent_endpoint("https://x.test/v1/", ""),
            "https://x.test/anthropic"
        );
        // 显式 agent_url 优先。
        assert_eq!(
            agent_endpoint("https://ignored", " https://explicit.test/anthropic "),
            "https://explicit.test/anthropic"
        );
        // 空 url 不会拼出 "/anthropic"。
        assert_eq!(agent_endpoint("", ""), "");
    }

    /// OpenCode Go：base 本身**就是**端点，不追加 `/anthropic`；带不带 `/v1`、尾斜杠、
    /// 大小写都得归一成同一个 `https://opencode.ai/zen/go`。
    #[test]
    fn endpoint_opencode_zen_go_has_no_anthropic_suffix() {
        for raw in [
            "https://opencode.ai/zen/go",
            "https://opencode.ai/zen/go/",
            "https://opencode.ai/zen/go/v1",
            "https://opencode.ai/zen/go/v1/",
            "  https://OpenCode.ai/zen/go/  ",
        ] {
            assert_eq!(
                agent_endpoint(raw, ""),
                "https://opencode.ai/zen/go",
                "{raw} 应归一成 zen/go 端点"
            );
        }
        // 同级但不同路径的 opencode 端点仍走通用规则（不能把整家都当 zen/go）。
        assert_eq!(
            agent_endpoint("https://opencode.ai/inference/go", ""),
            "https://opencode.ai/inference/go/anthropic"
        );
    }

    #[test]
    fn config_is_read_from_exe_root_and_validated() {
        let dir = temp_dir("config");
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::write(
            dir.join("config").join("ai.json"),
            r#"{"provider":"deepseek","url":"https://api.deepseek.com/v1","key":"sk-test","model":""}"#,
        )
        .unwrap();
        let (config, path) = load_config(&dir).expect("config must load");
        assert_eq!(config.provider, "deepseek");
        assert_eq!(config.model, "deepseek-flash", "空 model 回落默认");
        assert_eq!(config.endpoint(), "https://api.deepseek.com/anthropic");
        assert!(path.ends_with("config/ai.json"));

        // 缺 key 时给出可读原因，而不是启动一个必然 401 的 agent。
        std::fs::write(
            dir.join("config").join("ai.json"),
            r#"{"url":"https://api.deepseek.com","key":""}"#,
        )
        .unwrap();
        assert!(load_config(&dir).unwrap_err().contains("key"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// CMD-078：多模型存储 —— `savedModels` + `activeModelId` 生效，同时顶层字段
    /// 保留（向后兼容）；缺失 `savedModels` 时用顶层字段合成一条。
    #[test]
    fn saved_models_are_backward_compatible_and_active_model_wins() {
        let dir = temp_dir("models");
        std::fs::create_dir_all(dir.join("config")).unwrap();
        let path = dir.join("config").join("ai.json");

        // 老配置：没有 savedModels ⇒ 合成一条，字段照旧。
        std::fs::write(
            &path,
            r#"{"provider":"deepseek","url":"https://a.test/v1","key":"sk-a","model":"m-a","thinkingEffort":"low"}"#,
        )
        .unwrap();
        let (config, _) = load_config(&dir).expect("legacy config must load");
        assert_eq!(config.saved_models.len(), 1);
        assert_eq!(config.active_model().id, "default");
        assert_eq!(config.model, "m-a");
        assert_eq!(config.thinking_effort, "low");

        // 新配置：选中第二条；顶层字段仍是旧值但生效值来自 activeModel。
        std::fs::write(
            &path,
            serde_json::json!({
                "provider": "deepseek",
                "url": "https://a.test/v1",
                "key": "sk-a",
                "model": "m-a",
                "activeModelId": "two",
                "savedModels": [
                    { "id": "one", "name": "One", "provider": "deepseek", "url": "https://a.test/v1", "key": "sk-a", "model": "m-a", "thinkingEffort": "off", "vision": false },
                    { "id": "two", "name": "Two", "provider": "openai", "url": "https://b.test/v1", "key": "sk-b", "model": "m-b", "thinkingEffort": "high", "vision": true }
                ]
            })
            .to_string(),
        )
        .unwrap();
        let (config, _) = load_config(&dir).expect("multi-model config must load");
        assert_eq!(config.saved_models.len(), 2);
        assert_eq!(config.active_model_id, "two");
        assert_eq!(config.provider, "openai");
        assert_eq!(config.model, "m-b");
        assert_eq!(config.key, "sk-b");
        assert_eq!(config.endpoint(), "https://b.test/anthropic");
        assert_eq!(config.thinking_effort, "high");
        assert!(config.saved_models[1].vision);

        // 未知 activeModelId ⇒ 回落第一条（不启动一个没有凭据的 agent）。
        std::fs::write(
            &path,
            serde_json::json!({
                "provider": "deepseek",
                "url": "https://a.test/v1",
                "key": "sk-a",
                "model": "m-a",
                "activeModelId": "missing",
                "savedModels": [
                    { "id": "one", "provider": "deepseek", "url": "https://a.test/v1", "key": "sk-a", "model": "m-a" }
                ]
            })
            .to_string(),
        )
        .unwrap();
        let (config, _) = load_config(&dir).expect("fallback config must load");
        assert_eq!(config.model, "m-a");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// U2-A：`visionModelId` 落盘往返 + `resolve_vision_model()` 查找。
    #[test]
    fn vision_model_round_trip_and_resolution() {
        let dir = temp_dir("vision_model");
        std::fs::create_dir_all(dir.join("config")).unwrap();
        let path = dir.join("config").join("ai.json");

        // 老配置：没有 `visionModelId` ⇒ 反序列化干净（None）+ 不注入视觉槽位。
        let legacy: AiConfig = serde_json::from_str(
            r#"{"provider":"deepseek","url":"https://a.test/v1","key":"sk-a","model":"deepseek-chat"}"#,
        )
        .expect("config without visionModelId must deserialize");
        assert!(legacy.vision_model_id.is_none());
        assert!(legacy.resolve_vision_model().is_none());

        // 没配 `visionModelId` 的盘上配置：`vision_model_id` = None，查找返回 None。
        std::fs::write(
            &path,
            r#"{"provider":"deepseek","url":"https://a.test/v1","key":"sk-a","model":"deepseek-chat","savedModels":[{"id":"m1","provider":"deepseek","url":"https://a.test/v1","key":"sk-a","model":"deepseek-chat"}],"activeModelId":"m1"}"#,
        )
        .unwrap();
        let (config, _) = load_config(&dir).expect("legacy config must load");
        assert!(config.vision_model_id.is_none());
        assert!(config.resolve_vision_model().is_none());

        // 配了 `visionModelId`：按 id 命中视觉模型。
        std::fs::write(
            &path,
            serde_json::json!({
                "provider": "deepseek",
                "url": "https://a.test/v1",
                "key": "sk-a",
                "model": "deepseek-chat",
                "activeModelId": "m1",
                "visionModelId": "m2",
                "savedModels": [
                    { "id": "m1", "provider": "deepseek", "url": "https://a.test/v1", "key": "sk-a", "model": "deepseek-chat" },
                    { "id": "m2", "provider": "openai", "url": "https://b.test/v1", "key": "sk-b", "model": "gpt-5-vision", "vision": true }
                ]
            })
            .to_string(),
        )
        .unwrap();
        let (config, _) = load_config(&dir).expect("vision config must load");
        assert_eq!(config.vision_model_id.as_deref(), Some("m2"));
        let vision = config.resolve_vision_model().expect("vision slot resolves");
        assert_eq!(vision.id, "m2");
        assert_eq!(vision.model, "gpt-5-vision");
        assert_eq!(vision.key, "sk-b");

        // 序列化往返：带上 `visionModelId`，没配时不输出该键。
        let text = serde_json::to_string(&config).unwrap();
        assert!(text.contains("\"visionModelId\":\"m2\""));
        let round: AiConfig = serde_json::from_str(&text).unwrap();
        assert_eq!(round.vision_model_id.as_deref(), Some("m2"));
        let bare = serde_json::to_string(&legacy).unwrap();
        assert!(!bare.contains("visionModelId"));

        // 按 `model` 名也能命中；指向已删除的模型 ⇒ None（不注入半个坏槽位）。
        let mut by_name = config.clone();
        by_name.vision_model_id = Some("gpt-5-vision".to_string());
        assert_eq!(by_name.resolve_vision_model().map(|m| m.id.as_str()), Some("m2"));
        let mut gone = config.clone();
        gone.vision_model_id = Some("deleted".to_string());
        assert!(gone.resolve_vision_model().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// CMD-078：思考力度优先取模型配置，缺省从旧 `thinking` 开关推出来。
    #[test]
    fn thinking_effort_falls_back_to_legacy_thinking_switch() {
        let mut prefs = crate::chat_settings::ChatPrefs::default();
        let mut config = AiConfig::default();
        assert_eq!(thinking_effort_value(&config, &prefs), "medium");

        prefs.thinking = false;
        assert_eq!(thinking_effort_value(&config, &prefs), "off");

        prefs.thinking = true;
        for effort in ["off", "low", "medium", "high", " HIGH "] {
            config.thinking_effort = effort.to_string();
            assert_eq!(
                thinking_effort_value(&config, &prefs),
                effort.trim().to_ascii_lowercase()
            );
        }

        // 坏值 / 空值回落旧开关，不把「关」误读成「开」。
        config.thinking_effort = "extreme".to_string();
        assert_eq!(thinking_effort_value(&config, &prefs), "medium");
        prefs.thinking = false;
        assert_eq!(thinking_effort_value(&config, &prefs), "off");
    }

    /// M10：三档模型 + 有序容灾链 + 会话预算要桥接成 `provider_router` 能直接解析
    /// 的 `{providers, router}` JSON，并逐条落到子进程环境变量。
    #[test]
    fn routing_config_round_trips_and_injects_provider_router_payload() {
        let dir = temp_dir("routing");
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::write(
            dir.join("config").join("ai.json"),
            serde_json::json!({
                "provider": "openai",
                "url": "https://a.test/v1",
                "key": "sk-a",
                "model": "gpt-fast",
                "activeModelId": "m2",
                "savedModels": [
                    { "id": "m1", "name": "Fast", "provider": "openai", "url": "https://a.test/v1", "key": "sk-a", "model": "gpt-fast" },
                    { "id": "m2", "name": "Balanced", "provider": "deepseek", "url": "https://b.test/v1", "key": "sk-b", "model": "deepseek-chat" },
                    { "id": "m3", "name": "Deep", "provider": "anthropic", "url": "https://c.test/v1", "key": "sk-c", "model": "claude-sonnet" }
                ]
            })
            .to_string(),
        )
        .unwrap();
        let (config, _) = load_config(&dir).expect("config loads");
        assert!(
            routing_env(&dir, &config).is_none(),
            "没有 routing.json 时不得注入任何新变量"
        );

        let saved = save_routing_config(
            &dir,
            &serde_json::json!({
                "tiers": { "fast": "m1", "balanced": null, "deep": "m3" },
                "fallbackChain": [" m2 ", "m2", "", "m1"],
                "budget": { "maxCostCny": 5.5, "maxTokens": 120000 }
            }),
        )
        .expect("save routing");
        assert_eq!(saved.fallback_chain, vec!["m2", "m1"], "空项 / 重复项被归一");
        assert!(routing_config_path(&dir).ends_with("config/ai/routing.json"));
        assert_eq!(load_routing_config(&dir).expect("read back"), saved);

        let env = routing_env(&dir, &config).expect("routing env");
        let payload: serde_json::Value =
            serde_json::from_str(env_of(&env, PROVIDER_ROUTING_ENV).expect("inline payload"))
                .expect("payload json");
        assert_eq!(payload["providers"].as_array().unwrap().len(), 3);
        assert_eq!(payload["router"]["chains"]["fast"]["primary"], "m1");
        assert_eq!(payload["router"]["chains"]["fast"]["fallback_1"], "m2");
        assert_eq!(
            payload["router"]["chains"]["fast"]["fallback_2"],
            serde_json::Value::Null,
            "主模型不会同时出现在自己的降级链里"
        );
        // 均衡档留空 = 跟随当前模型（activeModelId = m2）。
        assert_eq!(payload["router"]["chains"]["balanced"]["primary"], "m2");
        assert_eq!(payload["router"]["chains"]["deep"]["primary"], "m3");
        assert_eq!(payload["router"]["chains"]["deep"]["fallback_1"], "m2");
        assert_eq!(payload["router"]["chains"]["deep"]["fallback_2"], "m1");
        assert_eq!(payload["router"]["budget"]["max_cost_cny"], 5.5);
        assert_eq!(payload["router"]["budget"]["max_tokens"], 120000);
        assert_eq!(payload["router"]["budget"]["warn_ratio"], 0.8);
        assert_eq!(env_of(&env, MAX_COST_ENV), Some("5.5"));
        assert_eq!(env_of(&env, MAX_TOKENS_ENV), Some("120000"));
        let file = env_of(&env, MODEL_ROUTING_FILE_ENV).expect("file env");
        assert!(std::path::Path::new(file).is_file(), "落盘文件必须存在");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 删除模型后旧路由配置不能把 agent 卡住：坏引用在保存时被拒绝，全空配置
    /// 视为「不启用」而不是注入一份空的切换策略。
    #[test]
    fn routing_config_rejects_unknown_models_and_empty_policy_stays_off() {
        let dir = temp_dir("routing-guard");
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::write(
            dir.join("config").join("ai.json"),
            serde_json::json!({
                "url": "https://a.test/v1",
                "key": "sk-a",
                "model": "m-a",
                "savedModels": [
                    { "id": "m1", "model": "m-a", "url": "https://a.test/v1", "key": "sk-a" }
                ]
            })
            .to_string(),
        )
        .unwrap();
        let (config, _) = load_config(&dir).expect("config loads");

        let unknown_tier = save_routing_config(
            &dir,
            &serde_json::json!({ "tiers": { "fast": "ghost" } }),
        )
        .unwrap_err();
        assert!(unknown_tier.contains("ghost"), "{unknown_tier}");
        let unknown_fallback = save_routing_config(
            &dir,
            &serde_json::json!({ "fallbackChain": ["m1", "ghost"] }),
        )
        .unwrap_err();
        assert!(unknown_fallback.contains("ghost"), "{unknown_fallback}");
        let negative = save_routing_config(
            &dir,
            &serde_json::json!({ "budget": { "maxCostCny": -1 } }),
        )
        .unwrap_err();
        assert!(negative.contains("大于 0"), "{negative}");

        save_routing_config(&dir, &serde_json::json!({})).expect("empty is valid");
        assert!(
            routing_env(&dir, &config).is_none(),
            "全空配置不得改变默认行为"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A5：人格 / 模型 / 思考力度 / 审批方式都必须有同一条进入 agent 的路径。
    #[test]
    fn settings_env_carries_persona_model_effort_and_run_mode() {        let dir = temp_dir("settings-env");
        let mut config = AiConfig::default();
        config.model = "lunac-pro".to_string();
        config.thinking_effort = "high".to_string();
        let mut prefs = crate::chat_settings::ChatPrefs::default();
        prefs.run_mode = "auto".to_string();
        let env = settings_env(&dir, &config, &prefs);
        assert_eq!(env_of(&env, "LUNAC_AGENT_MODEL"), Some("lunac-pro"));
        assert_eq!(env_of(&env, "LUNAC_THINKING_EFFORT"), Some("high"));
        assert_eq!(env_of(&env, "LUNAC_RUN_MODE"), Some("auto"));
        assert_eq!(
            env_of(&env, "LUNAC_PERSONA_FILE"),
            Some(
                crate::chat_settings::persona_path(&dir)
                    .display()
                    .to_string()
                    .as_str()
            )
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A5 / R4（2026-12-12）：所有运行方式都保留审批通道；auto 只影响前端的
    /// “普通 Ask 自动批准”，不再把 `--dangerously-skip-permissions` 传给 agent。
    #[test]
    fn run_mode_always_keeps_the_approval_channel() {
        let mcp: Vec<String> = Vec::new();
        for mode in ["auto", "manual", "allowlist"] {
            let args = args_for_policy_mode(SLOT_MAIN, &[], "W", &mcp, mode);
            assert!(
                args.contains(&"--permission-prompt-tool".to_string()),
                "{mode} 仍要保留审批通道"
            );
            assert!(
                !args.contains(&"--dangerously-skip-permissions".to_string()),
                "{mode} 不该绕过审批"
            );
        }
        let side = args_for_policy_mode(SLOT_SIDE, &[], "W", &mcp, "auto");
        assert!(side
            .windows(2)
            .any(|pair| pair == ["--permission-mode", "plan"]));
    }

    /// E8.5：`LUNAC_SANDBOX_STRICT` 只在宿主显式设置时透传；空串 = 不注入
    /// （core-agent 默认走顺滑用户态 Job 限额，并在输出里如实标注无内核隔离）。
    #[test]
    fn e85_sandbox_strict_env_is_passed_through() {
        assert_eq!(
            sandbox_strict_env(Some(" 1 ")),
            Some(("LUNAC_SANDBOX_STRICT", "1".to_string()))
        );
        assert_eq!(
            sandbox_strict_env(Some("strict")),
            Some(("LUNAC_SANDBOX_STRICT", "strict".to_string()))
        );
        assert_eq!(sandbox_strict_env(Some("   ")), None);
        assert_eq!(sandbox_strict_env(None), None);
    }

    #[test]
    fn saved_config_merges_and_preserves_unknown_fields() {
        let dir = temp_dir("save");
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::write(
            dir.join("config").join("ai.json"),
            r#"{"provider":"old","key":"sk-old","image_model":"img","search_key":"s"}"#,
        )
        .unwrap();

        save_config(
            &dir,
            &serde_json::json!({
                "provider": "deepseek",
                "url": "https://api.deepseek.com",
                "key": "sk-new",
                "model": "deepseek-chat",
                "vision": true,
            }),
        )
        .expect("save must succeed");

        let raw = std::fs::read_to_string(dir.join("config").join("ai.json")).unwrap();
        let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(value["provider"], "deepseek");
        assert_eq!(value["key"], "sk-new");
        assert_eq!(value["image_model"], "img", "未编辑的字段必须原样保留");
        assert_eq!(value["search_key"], "s");
        assert_eq!(value["vision"], true);

        let (config, _) = load_config(&dir).expect("saved config must load");
        assert_eq!(config.model, "deepseek-chat");
        assert_eq!(config.endpoint(), "https://api.deepseek.com/anthropic");

        // 非对象输入被拒绝，不写坏文件。
        assert!(save_config(&dir, &serde_json::json!([1, 2])).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `cargo test` 绝不许碰线上 `config/ai.json`：即使环境里设了 `LUNAC_AI_CONFIG`，
    /// 显式传入的临时目录也必须只写 `<temp_dir>/config/ai.json`。
    #[test]
    fn save_config_ignores_env_override_for_explicit_root() {
        let dir = temp_dir("isolation");
        let outside = temp_dir("isolation-live");
        let live = outside.join("live-ai.json");
        // 模拟宿主编译期 / 宿主 shell 里带进来的覆盖路径（就是用户线上那份）。
        std::env::set_var("LUNAC_AI_CONFIG", &live);
        let saved = save_config(
            &dir,
            &serde_json::json!({"provider": "deepseek", "url": "https://api.deepseek.com", "key": "sk-test"}),
        );
        std::env::remove_var("LUNAC_AI_CONFIG");
        saved.expect("save must succeed");
        assert!(
            dir.join("config").join("ai").join("ai.json").is_file(),
            "必须写进显式传入的 root"
        );
        assert!(!live.exists(), "不得写到 LUNAC_AI_CONFIG 指的那份线上配置");
        let (config, path) = load_config(&dir).expect("saved config must load");
        assert_eq!(config.key, "sk-test");
        assert_eq!(path, dir.join("config").join("ai").join("ai.json"));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside);
    }

    /// 取「最新」的那份：安装目录里的旧副本 / target/release 的旧产物都不许顶掉新构建。
    #[test]
    fn agent_exe_takes_the_freshest_build() {
        let dir = temp_dir("find");
        let root_exe = dir.join(AGENT_EXE);
        std::fs::write(&root_exe, b"stub").unwrap();
        assert_eq!(find_agent_exe(&dir), Some(root_exe.clone()));

        let nested = dir.join("app-flutter").join("build").join("Debug");
        std::fs::create_dir_all(&nested).unwrap();
        let repo_release = dir
            .join("core-agent")
            .join("target")
            .join("release")
            .join(AGENT_EXE);
        std::fs::create_dir_all(repo_release.parent().unwrap()).unwrap();
        std::fs::write(&repo_release, b"stub").unwrap();

        // 刚构建的 debug 比安装目录那份、也比 release 新 ⇒ 用它。
        std::thread::sleep(std::time::Duration::from_millis(20));
        let repo_debug = dir
            .join("core-agent")
            .join("target")
            .join("debug")
            .join(AGENT_EXE);
        std::fs::create_dir_all(repo_debug.parent().unwrap()).unwrap();
        std::fs::write(&repo_debug, b"stub").unwrap();
        assert_eq!(find_agent_exe(&nested), Some(repo_debug));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// CMD-091：`resources/agent.exe` 是正式布局，根目录的散装副本只作回退。
    #[test]
    fn agent_exe_prefers_the_packaged_resources_copy() {
        let dir = temp_dir("find-resources");
        let root_exe = dir.join(AGENT_EXE);
        std::fs::write(&root_exe, b"legacy").unwrap();
        let packaged = dir.join("resources").join(AGENT_EXE);
        std::fs::create_dir_all(packaged.parent().unwrap()).unwrap();
        // 故意让根目录副本“更新”：mtime 不得改变正式布局的优先级。
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&packaged, b"packaged").unwrap();
        std::fs::write(&root_exe, b"legacy-newer").unwrap();

        assert_eq!(find_agent_exe(&dir), Some(packaged));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 记忆注入 A/B：宿主只透传非空的 `LUNAC_MEMORY_MODE`，空值不下发。
    #[test]
    fn memory_mode_env_passthrough_skips_empty_values() {
        assert_eq!(memory_mode_env_from(None), None);
        assert_eq!(memory_mode_env_from(Some("")), None);
        assert_eq!(memory_mode_env_from(Some("   ")), None);
        assert_eq!(memory_mode_env_from(Some(" index ")), Some("index".to_string()));
        assert_eq!(memory_mode_env_from(Some("full")), Some("full".to_string()));
    }

    /// 队列满时先丢最旧的增量流事件：审批卡 / init / assistant / result 不许被挤掉。
    #[test]
    fn push_event_evicts_stream_delta_before_critical_events() {
        let cap = 3;
        let mut events: VecDeque<String> = VecDeque::new();
        push_event(&mut events, r#"{"type":"stream_event","index":0}"#.to_string(), cap);
        push_event(&mut events, r#"{"type":"system","subtype":"init"}"#.to_string(), cap);
        push_event(
            &mut events,
            r#"{"type":"control_request","request_id":"r1"}"#.to_string(),
            cap,
        );
        assert_eq!(events.len(), cap);

        // 第 4 条进来时队首是增量流 ⇒ 踢它，控制请求留在队里。
        push_event(&mut events, r#"{"type":"assistant"}"#.to_string(), cap);
        assert_eq!(events.len(), cap);
        assert!(
            !events.iter().any(|e| e.contains("\"stream_event\"")),
            "增量流应最先被淘汰: {events:?}"
        );
        assert!(events.iter().any(|e| e.contains("control_request")));
        assert!(events.iter().any(|e| e.contains("\"init\"")));
        assert!(events.iter().any(|e| e.contains("\"assistant\"")));

        // 队列里已经没有增量流 ⇒ 退化为丢队首，长度仍被 cap 卡住。
        push_event(&mut events, r#"{"type":"result"}"#.to_string(), cap);
        assert_eq!(events.len(), cap);
        assert!(events.iter().any(|e| e.contains("\"assistant\"")));
        assert!(events.iter().any(|e| e.contains("\"result\"")));

        // 新来的增量流先占位、随后自己先被踢，result 依然在。
        push_event(&mut events, r#"{"type":"stream_event","index":1}"#.to_string(), cap);
        push_event(&mut events, r#"{"type":"user"}"#.to_string(), cap);
        assert!(!events.iter().any(|e| e.contains("\"stream_event\"")));
        assert!(events.iter().any(|e| e.contains("\"result\"")));
        assert_eq!(events.len(), cap);
    }

    /// 代次守卫：上一轮残留的读线程不许把事件塞进新会话队列。
    #[test]
    fn generation_guards_against_stale_event_enqueue() {
        let mut state = AgentState {
            child: None,
            job: None,
            events: VecDeque::new(),
            event_log: VecDeque::new(),
            next_seq: 0,
            last_observed_seq: 0,
            generation: 7,
        };
        // 当前会话自己的读线程：入队成功。
        assert!(enqueue_if_current(
            &mut state,
            7,
            r#"{"type":"system","subtype":"init"}"#
        ));
        assert_eq!(state.events.len(), 1);
        // 上一轮遗留的线程（gen=6）：被拒，队列原样不动。
        assert!(!enqueue_if_current(&mut state, 6, r#"{"type":"result"}"#));
        assert_eq!(state.events.len(), 1);
        assert!(state.events[0].contains("\"init\""));

        // stop() 换代次之后，连「自己的」线程也立刻停手。
        state.generation = state.generation.wrapping_add(1);
        assert!(!enqueue_if_current(
            &mut state,
            7,
            r#"{"type":"assistant"}"#
        ));
        assert_eq!(state.events.len(), 1);

        // 代次用 wrapping 递增：u64 回绕不会 panic。
        state.generation = u64::MAX;
        state.generation = state.generation.wrapping_add(1);
        assert_eq!(state.generation, 0);
        assert!(enqueue_if_current(&mut state, 0, r#"{"type":"user"}"#));
    }

    /// 桌宠模型目录读禁（CMD-035）：读 `ModuleData/pet/lunac.pet.v1.json` 的 `model`，
    /// 取父目录。没有模型 / 没有配置文件 / 坏 JSON ⇒ 不设闸（`None`）。
    #[test]
    fn pet_model_deny_dir_uses_model_parent_and_tolerates_missing() {
        let root = temp_dir("deny-read");
        let cfg_path = crate::pet::config_path(&root);

        // 没配过桌宠 ⇒ 不设闸。
        assert_eq!(pet_model_deny_dir(&root), None);

        // 模型路径的父目录就是读禁目录（不校验文件是否真的存在：配置口径与 v1 一致）。
        let model = root.join("Models").join("hiyori").join("hiyori.model3.json");
        std::fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        std::fs::write(
            &cfg_path,
            serde_json::json!({ "model": model.display().to_string() }).to_string(),
        )
        .unwrap();
        assert_eq!(
            pet_model_deny_dir(&root),
            Some(
                root.join("Models")
                    .join("hiyori")
                    .display()
                    .to_string()
            )
        );

        // 空 model ⇒ 不设闸；坏 JSON ⇒ 不设闸（不 panic）。
        std::fs::write(&cfg_path, r#"{"model":"  "}"#).unwrap();
        assert_eq!(pet_model_deny_dir(&root), None);
        std::fs::write(&cfg_path, "{{{").unwrap();
        assert_eq!(pet_model_deny_dir(&root), None);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 槽位名归一化：main / pet / side + `chat<N>`，其余（含空串 / 乱码）落到 main。
    #[test]
    fn slot_names_normalize_to_the_three_known_slots() {
        assert_eq!(normalize_slot("main"), SLOT_MAIN);
        assert_eq!(normalize_slot(" pet "), SLOT_PET);
        assert_eq!(normalize_slot("SIDE"), SLOT_SIDE);
        assert_eq!(normalize_slot(""), SLOT_MAIN);
        assert_eq!(normalize_slot("worker-2"), SLOT_MAIN);
        // 同一槽位名拿到的是同一个实例（不是每次新开一套状态）。
        assert!(std::ptr::eq(slot("pet"), slot(" PET ")));
        assert!(!std::ptr::eq(slot("pet"), slot("side")));
    }

    /// 多会话槽位（2026-12-05）：`chat<N>` 单独成槽，乱写的变体仍落回 main。
    ///
    /// 这一条守的是「物理隔离」的地基：如果 `chat1` 和 `chat2` 归一化到同一个
    /// 槽位，两条会话就会共用一个 `agent.exe` —— 上下文互相污染，正是用户要避免的。
    #[test]
    fn chat_slots_are_distinct_and_junk_falls_back_to_main() {
        assert_eq!(normalize_slot("chat1"), "chat1");
        assert_eq!(normalize_slot(" CHAT12 "), "chat12");
        // 两条会话必须落在不同槽位（不同进程）。
        assert!(!std::ptr::eq(slot("chat1"), slot("chat2")));
        // `chat` 后面必须是数字：`chat` / `chatx` / `chat1x` 一律落回 main，
        // 免得乱码凭空造一条没人管的孤儿进程。
        assert_eq!(normalize_slot("chat"), SLOT_MAIN);
        assert_eq!(normalize_slot("chatx"), SLOT_MAIN);
        assert_eq!(normalize_slot("chat1x"), SLOT_MAIN);
        assert_eq!(normalize_slot("chat 1"), SLOT_MAIN);
    }

    pub(super) fn env_of<'a>(env: &'a [(&'static str, String)], key: &str) -> Option<&'a str> {
        env.iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value.as_str())
    }

    /// U2-A：`visionModelId` 命中时注入四个 `LUNAC_VISION_*`；没配则一个都不注入。
    #[test]
    fn vision_env_is_injected_only_when_configured() {
        let mut config = AiConfig::default();
        config.provider = "deepseek".to_string();
        config.url = "https://a.test/v1".to_string();
        config.key = "sk-main".to_string();
        config.model = "deepseek-chat".to_string();
        config.saved_models = vec![
            AiModelProfile {
                id: "m1".to_string(),
                provider: "deepseek".to_string(),
                url: "https://a.test/v1".to_string(),
                key: "sk-main".to_string(),
                model: "deepseek-chat".to_string(),
                ..Default::default()
            },
            AiModelProfile {
                id: "v1".to_string(),
                provider: "OpenAI".to_string(),
                url: "https://b.test/v1".to_string(),
                key: "sk-vision".to_string(),
                model: "gpt-5-vision".to_string(),
                vision: true,
                ..Default::default()
            },
        ];

        assert!(vision_slot_env(&config).is_none(), "未配 visionModelId 不得注入");

        config.vision_model_id = Some("v1".to_string());
        let env = vision_slot_env(&config).expect("配了 visionModelId 必须注入");
        assert_eq!(env_of(&env, "LUNAC_VISION_BASE_URL"), Some("https://b.test/anthropic"));
        assert_eq!(env_of(&env, "LUNAC_VISION_MODEL"), Some("gpt-5-vision"));
        assert_eq!(env_of(&env, "LUNAC_VISION_TOKEN"), Some("sk-vision"));
        assert_eq!(env_of(&env, "LUNAC_VISION_PROVIDER"), Some("openai"));

        // 槽位缺 key ⇒ 不注入（否则会往错端点发 401）。
        config.saved_models[1].key.clear();
        assert!(vision_slot_env(&config).is_none());
    }
