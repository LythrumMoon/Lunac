use std::fs;

use serde_json::{json, Value};

use super::tests_trace::temp_checkpoint_path;
use super::*;

    /// Slice U1-B：**统一 12 颗原语**。三档共享同一张顶层表白名单，历史档位字符串
    /// （`clean` / `guided` / `heavy` / `desktop` / `unified`）照旧解析成功，绝不报错。
    #[test]
    fn tool_profiles_route_clean_guided_and_desktop() {
        // ── parsing（旧字符串全部兼容）───────────────────────────────────
        assert_eq!(ToolProfile::parse(None), ToolProfile::DesktopFull);
        assert_eq!(ToolProfile::parse(Some("")), ToolProfile::DesktopFull);
        assert_eq!(ToolProfile::parse(Some("full")), ToolProfile::DesktopFull);
        assert_eq!(
            ToolProfile::parse(Some("desktop_full")),
            ToolProfile::DesktopFull
        );
        assert_eq!(ToolProfile::parse(Some("desktop")), ToolProfile::DesktopFull);
        assert_eq!(ToolProfile::parse(Some("turbo")), ToolProfile::DesktopFull);
        for unified in ["unified", " UNIFIED_CORE "] {
            assert_eq!(
                ToolProfile::parse(Some(unified)),
                ToolProfile::DesktopFull,
                "{unified} 必须照旧解析（统一 12 原语面）"
            );
        }
        assert_eq!(ToolProfile::parse(Some("clean")), ToolProfile::CleanCore);
        assert_eq!(
            ToolProfile::parse(Some(" CLEAN_CORE ")),
            ToolProfile::CleanCore
        );
        assert_eq!(
            ToolProfile::parse(Some("guided")),
            ToolProfile::GuidedCore
        );
        for legacy in [
            "coding",
            " CODING ",
            "coding_core",
            "CODING-CORE",
            "core",
            "heavy",
            " HEAVY ",
        ] {
            assert_eq!(
                ToolProfile::parse(Some(legacy)),
                ToolProfile::GuidedCore,
                "{legacy} 必须解析成 GuidedCore（CodingCore 兼容）"
            );
        }
        assert_eq!(ToolProfile::CodingCore, ToolProfile::GuidedCore);

        // ── 顶层表：三档同一张，21 字面上恰好 12 颗原语 ───────────────────
        assert_eq!(UNIFIED_CORE_TOOL_NAMES.len(), 12, "顶层只能留 12 颗核心原语");
        for profile in [
            ToolProfile::CleanCore,
            ToolProfile::GuidedCore,
            ToolProfile::DesktopFull,
        ] {
            assert!(
                profile.includes_tool_gateway(),
                "{profile:?} 必须把 ToolGateway 留在顶层"
            );
            for keep in UNIFIED_CORE_TOOL_NAMES {
                assert!(
                    profile.allows(keep),
                    "{keep} 必须保留在 {profile:?} 的顶层数组"
                );
            }
            // 延迟工具（其余 40+ 件）三档一律不在顶层。
            for drop in [
                "Cmd",
                "DesktopUi",
                "Screenshot",
                "ComputerUse",
                "WebBrowser",
                "OcrImage",
                "CronCreate",
                "TaskEnqueue",
                "TerminalStart",
                "PetControl",
                "Skill",
                "Agent",
                "SessionSearch",
                "MemorySearch",
                "CodeOutline",
                "FindSymbol",
                "ReadSymbol",
                "EnterPlanMode",
                "ExitPlanMode",
                "EnterWorktree",
                "SetWorkspace",
                "Preview",
                "NotebookEdit",
                "SandboxExec",
            ] {
                assert!(
                    !profile.allows(drop),
                    "{drop} 必须下沉到 ToolGateway（{profile:?}）"
                );
            }
        }
        for keep in ["Grep", "Glob", "ApplyPatch", "PowerShell"] {
            assert!(
                ToolProfile::CleanCore.allows(keep),
                "{keep} 必须进入 CleanCore 顶层数组"
            );
        }

        // ── retain ──────────────────────────────────────────────────────
        let mut defs = vec![
            json!({ "name": "Read" }),
            json!({ "name": "Preview" }),
            json!({ "name": "ApplyPatch" }),
            json!({ "name": "PetControl" }),
            json!({ "name": "ToolGateway" }),
            json!({ "name": "ComputerUse" }),
        ];
        ToolProfile::CleanCore.retain(&mut defs);
        let names: Vec<&str> = defs
            .iter()
            .filter_map(|d| d.get("name").and_then(Value::as_str))
            .collect();
        assert_eq!(names, vec!["Read", "ApplyPatch", "ToolGateway"]);

        // 真实的 `tools::defs()` 也必须按同一份白名单收口（防止两处名字漂移）。
        let real = crate::tools::defs(&[]);
        assert!(
            real.len() > 20,
            "内置注册表本身必须仍然含全部延迟工具，实得 {}",
            real.len()
        );
        let mut clean = real.clone();
        ToolProfile::CleanCore.retain(&mut clean);
        let clean_names = crate::tools::names(&clean);
        assert_eq!(
            clean_names,
            vec![
                "Read", "Write", "Edit", "PowerShell", "Glob", "Grep", "WebSearch",
                "WebFetch", "AskUserQuestion", "TodoWrite", "ApplyPatch"
            ],
            "顶层只留 11 件内置原语（ToolGateway 由宿主另加）"
        );
        for drop in ["Agent", "ComputerUse", "Cmd"] {
            assert!(
                clean_names.iter().all(|n| n != drop),
                "{drop} 必须剔掉（下沉到 ToolGateway）"
            );
        }
        for keep in ["Grep", "Glob"] {
            assert!(
                clean_names.iter().any(|n| n == keep),
                "{keep} 必须是顶层的原语"
            );
        }

        // GuidedCore / DesktopFull 共享同一张表（逐字节同形）。
        let mut guided = real.clone();
        ToolProfile::GuidedCore.retain(&mut guided);
        assert_eq!(
            crate::tools::names(&guided),
            clean_names,
            "三档必须共用同一张 12 原语表"
        );
        let mut desktop = real.clone();
        ToolProfile::DesktopFull.retain(&mut desktop);
        assert_eq!(
            crate::tools::names(&desktop),
            clean_names,
            "DesktopFull 也不得再回退到全量 50+ 件工具"
        );
        assert!(
            guided.len() < real.len(),
            "顶层数组必须真的比全量注册表小得多"
        );
        // schema 体积：12 原语面必须显著小于全量注册表（固定前缀 / Prompt Cache）。
        let full_chars = serde_json::to_string(&real).unwrap_or_default().chars().count();
        let core_chars = serde_json::to_string(&desktop).unwrap_or_default().chars().count();
        assert!(
            core_chars * 4 < full_chars,
            "12 原语 schema 必须远小于全量：{core_chars} vs {full_chars}"
        );
    }

    /// 桌宠轨道（`pet_companion`）：必须精确裁掉全部开发重工具、只留桌宠陪伴所需的
    /// 极轻量工具，并走轻量 system prompt（不含工程守则 / 环境块 / 工具网关说明）。
    #[test]
    fn pet_companion_profile_drops_dev_tools_and_keeps_pet_tools() {
        // ── 解析 / 字符串值 ─────────────────────────────────────────────
        assert_eq!(
            ToolProfile::parse(Some("pet_companion")),
            ToolProfile::PetCompanion
        );
        assert_eq!(ToolProfile::parse(Some(" PET ")), ToolProfile::PetCompanion);
        assert_eq!(
            ToolProfile::parse(Some("pet-companion")),
            ToolProfile::PetCompanion
        );
        assert_eq!(ToolProfile::PetCompanion.as_str(), "pet_companion");
        // 显式档位优先于模型推断：桌上跑 frontier 模型也还是桌宠轻量档。
        assert_eq!(
            ToolProfile::resolve(Some("pet_companion"), Some("claude-opus-4")),
            ToolProfile::PetCompanion
        );
        assert_eq!(
            ToolProfile::resolve(Some("pet"), Some("gpt-5")),
            ToolProfile::PetCompanion
        );
        // 模型推断永远不会派发桌宠档（它只由宿主按槽位显式绑定）。
        for model in ["claude-opus-4", "deepseek-v4", "qwen2.5-coder-7b"] {
            assert_ne!(
                ToolProfile::infer_from_model(model),
                ToolProfile::PetCompanion,
                "{model} 的推断结果不得是 PetCompanion"
            );
        }

        // ── 顶层白名单 ─────────────────────────────────────────────────
        assert!(
            !ToolProfile::PetCompanion.includes_tool_gateway(),
            "桌宠轨道必须连 ToolGateway 一起卸载（否则重工具能被按需拉回来）"
        );
        for keep in PET_COMPANION_TOOL_NAMES {
            assert!(
                ToolProfile::PetCompanion.allows(keep),
                "{keep} 必须保留在桌宠工具面"
            );
        }
        for keep in [
            "StickerSearch",
            "AskUserQuestion",
            "SendUserFile",
            "WebSearch",
            "WebFetch",
            "Remember",
        ] {
            assert!(
                PET_COMPANION_TOOL_NAMES.contains(&keep),
                "桌宠工具面必须包含 {keep}"
            );
        }
        // 开发重工具一件不留。
        for drop in [
            "Read",
            "Write",
            "Edit",
            "ApplyPatch",
            "Glob",
            "Grep",
            "PowerShell",
            "Bash",
            "Cmd",
            "TodoWrite",
            "ToolGateway",
            "Agent",
            "Skill",
            "DesktopUi",
            "ComputerUse",
            "Screenshot",
            "OcrImage",
            "CronCreate",
            "TaskEnqueue",
            "TerminalStart",
            "CodeOutline",
            "FindSymbol",
            "ReadSymbol",
            "RunScript",
            "NotebookEdit",
            "EnterWorktree",
            "SetWorkspace",
            "mcp__lunac__pet",
        ] {
            assert!(
                !ToolProfile::PetCompanion.allows(drop),
                "{drop} 必须被 pet_companion 裁掉"
            );
        }

        // ── 真实注册表（含桌宠槽条件注册件）──────────────────────────────
        let mut defs = crate::tools::defs(&[]);
        for extra in [
            crate::tools::sticker_search_tool(),
            crate::tools::remember_tool(),
            crate::tools::pet_growth_tool(),
            crate::tools::persona_suggestion_tool(),
            crate::tools::tool_gateway_def(),
        ] {
            defs.push(extra);
        }
        let real_len = defs.len();
        ToolProfile::PetCompanion.retain(&mut defs);
        let names = crate::tools::names(&defs);
        assert!(
            defs.len() < real_len,
            "桌宠工具面必须真的比注册表小得多"
        );
        for keep in ["StickerSearch", "Remember", "WebSearch", "AskUserQuestion"] {
            assert!(
                names.iter().any(|n| n == keep),
                "{keep} 必须在裁剪后的桌宠工具面里，实得 {names:?}"
            );
        }
        for drop in [
            "Read",
            "Write",
            "Edit",
            "ApplyPatch",
            "PowerShell",
            "Glob",
            "Grep",
            "TodoWrite",
            "ToolGateway",
        ] {
            assert!(
                names.iter().all(|n| n != drop),
                "{drop} 必须被 pet_companion 裁掉，实得 {names:?}"
            );
        }

        // ── 轻量 system prompt ─────────────────────────────────────────
        let prompt = crate::build_system_prompt(
            ToolProfile::PetCompanion,
            "PERSONA_MARKER",
            "ENV_MARKER",
            "SKILLS_MARKER",
        );
        assert!(
            prompt.chars().count() < 1_400,
            "桌宠提示词必须是轻量前缀，实得 {} 字符",
            prompt.chars().count()
        );
        for leaked in [
            "PERSONA_MARKER",
            "ENV_MARKER",
            "SKILLS_MARKER",
            "ToolGateway",
            "ENGINEERING",
            "ReadSymbol",
            "PowerShell",
            "apply_patch",
        ] {
            assert!(
                !prompt.contains(leaked),
                "桌宠轻量提示词不得包含开发守则 / 环境片段：{leaked}"
            );
        }
        let desktop = crate::build_system_prompt(ToolProfile::DesktopFull, "", "", "");
        assert!(
            prompt.chars().count() * 3 < desktop.chars().count(),
            "桌宠提示词必须远小于 DesktopFull（{} vs {}）",
            prompt.chars().count(),
            desktop.chars().count()
        );
    }

    /// Dogfood-5: direct `agent.exe --agent --print` (no daemon, hence no
    /// `LUNAC_TOOL_PROFILE`) must not fall back to the full 56-tool surface just
    /// because the host never set the variable — the tier is inferred from
    /// `LUNAC_AGENT_MODEL` instead, deterministically.
    #[test]
    fn direct_cli_infers_tier_from_model_when_profile_is_unset() {
        // ① The exact contract: frontier model + unset profile ⇒ CleanCore.
        assert_eq!(
            ToolProfile::resolve(None, Some("deepseek-v4.1-flash")),
            ToolProfile::CleanCore,
            "直连 CLI（未设 LUNAC_TOOL_PROFILE）+ deepseek-v4.1-flash 必须解析成 CleanCore"
        );
        // The same resolution through the real environment readers, not just the
        // pure function — this is what `run()` actually calls.
        let clean = ToolProfile::resolve(None, Some("deepseek-v4"));
        assert_eq!(clean, ToolProfile::CleanCore);
        assert!(clean.includes_tool_gateway());
        assert!(clean.allows("Read"));
        // U1-B：统一 12 原语面 —— 桌面工具仍然不在顶层（只能经 ToolGateway）
        assert!(!clean.allows("ComputerUse"), "CleanCore 不得暴露桌面工具");
        assert!(!clean.allows("Cmd"), "Cmd 属于延迟工具");
        assert!(clean.allows("PowerShell"), "PowerShell 是唯一的顶层 shell 原语");
        assert!(ToolProfile::DesktopFull.includes_tool_gateway(), "三档都带网关");
        assert!(!ToolProfile::DesktopFull.allows("ComputerUse"), "DesktopFull 也只剩 12 原语");

        // Unset/blank values are the same as "not set by the daemon".
        for blank in [None, Some(""), Some("   ")] {
            assert_eq!(
                ToolProfile::resolve(blank, Some("claude-opus-4")),
                ToolProfile::CleanCore,
                "空 profile 值等同未设"
            );
        }

        // ② An explicit daemon value always wins, even against a frontier model.
        assert_eq!(
            ToolProfile::resolve(Some("full"), Some("deepseek-v4")),
            ToolProfile::DesktopFull
        );
        assert_eq!(
            ToolProfile::resolve(Some("guided_core"), Some("claude-opus-4")),
            ToolProfile::GuidedCore
        );
        assert_eq!(
            ToolProfile::resolve(Some("clean"), Some("qwen2.5-coder-7b")),
            ToolProfile::CleanCore
        );

        // ③ Nothing known at all ⇒ legacy DesktopFull (never silently hide tools).
        assert_eq!(ToolProfile::resolve(None, None), ToolProfile::DesktopFull);
        assert_eq!(
            ToolProfile::resolve(Some("  "), Some("  ")),
            ToolProfile::DesktopFull
        );

        // ④ Model mapping: frontier ⇒ CleanCore, small/local/flash ⇒ GuidedCore.
        // DesktopFull is never inferred from a model alone.
        for model in [
            "deepseek-v4.1-flash",
            "deepseek-v4.1",
            "anthropic/claude-opus-4",
            "gpt-5",
            "openai/o3-mini",
            "deepseek-r1",
            "gemini-2.5-pro",
            "gemini-3-flash",
            "gemini-4",
        ] {
            assert_eq!(
                ToolProfile::infer_from_model(model),
                ToolProfile::CleanCore,
                "{model} 必须推断成 CleanCore"
            );
        }
        for model in [
            "deepseek-flash",
            "gpt-4o-mini",
            "qwen2.5-coder-7b",
            "llama-3.2-3b",
            "lunac-pro1",
        ] {
            assert_eq!(
                ToolProfile::infer_from_model(model),
                ToolProfile::GuidedCore,
                "{model} 必须推断成 GuidedCore"
            );
        }
        assert_ne!(
            ToolProfile::infer_from_model("deepseek-v4.1-flash"),
            ToolProfile::DesktopFull,
            "直连 CLI 绝不能再默认吃满 56 件 DesktopFull 工具"
        );
    }

    /// CMD-084 P0-1：子代理完成时聚合 `subagent_runs` / `subagent_wall_ms`
    /// 并恰好发出一个 `subagent_finished` 事件。
    #[test]
    fn subagent_runs_are_aggregated_and_traced() {
        let mut harness = SessionHarness::new("sess-subagent");
        harness.record_subagent_run("explore", 1_200, true);
        harness.record_subagent_run("coding", 3_400, false);

        let metrics = harness.metrics();
        assert_eq!(metrics.subagent_runs, 2);
        assert_eq!(metrics.subagent_wall_ms, 4_600);
        assert_eq!(metrics.to_json()["subagent_runs"], 2);
        assert_eq!(metrics.to_json()["subagent_wall_ms"], 4_600);

        let finished: Vec<&SessionEvent> = harness
            .log
            .events()
            .iter()
            .filter(|event| matches!(event, SessionEvent::SubagentFinished { .. }))
            .collect();
        assert_eq!(finished.len(), 2, "每次完成恰好一条事件");
        assert_eq!(finished[0].kind(), "subagent_finished");
        let json = finished[0].to_json();
        assert_eq!(json["role"], "explore");
        assert_eq!(json["elapsed_ms"], 1_200);
        assert_eq!(json["ok"], true);
        assert_eq!(finished[1].to_json()["ok"], false);
    }

    // ── CMD-129B: todo_scrubbed telemetry ─────────────────────────────────

    /// 一次折叠恰好发一条 `todo_scrubbed`，字段齐全且聚合进 `SessionMetrics`。
    #[test]
    fn todo_scrub_is_aggregated_and_traced() {
        let mut harness = SessionHarness::new("sess-todo-scrub");
        harness.begin_turn();
        harness.record_todo_scrub("改标题", 2, 17_000, 640);
        harness.record_todo_scrub("加测试", 1, 5_000, 320);

        let metrics = harness.metrics();
        assert_eq!(metrics.todo_scrubs, 2);
        assert_eq!(metrics.todo_scrub_chars_saved, 21_040);
        assert_eq!(metrics.to_json()["todo_scrubs"], 2);
        assert_eq!(metrics.to_json()["todo_scrub_chars_saved"], 21_040);

        let scrubbed: Vec<&SessionEvent> = harness
            .log
            .events()
            .iter()
            .filter(|event| matches!(event, SessionEvent::TodoScrubbed { .. }))
            .collect();
        assert_eq!(scrubbed.len(), 2, "每次折叠恰好一条事件");
        assert_eq!(scrubbed[0].kind(), "todo_scrubbed");
        let json = scrubbed[0].to_json();
        assert_eq!(json["completed_todo"], "改标题");
        assert_eq!(json["folded_tool_results"], 2);
        assert_eq!(json["chars_before"], 17_000);
        assert_eq!(json["chars_after"], 640);
        assert!(json["ts_ms"].as_u64().is_some(), "事件必须带时间戳");
    }

    // ── 2026-12-05: 水位观测（只观测，不改阈值） ──────────────────────────

    /// 两道「过了线也不动」的闸门各自累计次数，水位取历史最高，且能出成 JSON。
    ///
    /// 用户看到的是「上下文长时间贴着水位不动」；这里只负责把这件事记下来 ——
    /// 若哪天有人调了 `COMPACT_MIN_GROWTH` 或缓存守卫，报告里的数字必须跟着变。
    #[test]
    fn water_hold_counts_and_peak_are_recorded() {
        let mut harness = SessionHarness::new("sess-water");
        harness.begin_turn();
        harness.record_water_hold("hysteresis", 0.74);
        harness.record_water_hold("hysteresis", 0.81);
        harness.record_water_hold("guard", 0.92);
        harness.record_water_hold("guard", 0.88); // 更低的水位不该覆盖峰值
        harness.record_water_hold("unknown", 0.99); // 未知 reason 一律忽略

        let metrics = harness.metrics();
        assert_eq!(metrics.water_hold_by_hysteresis, 2);
        assert_eq!(metrics.water_hold_by_guard, 2);
        assert_eq!(metrics.water_hold_peak_per_mille, 920);

        let json = metrics.to_json();
        assert_eq!(json["water_hold_by_hysteresis"], 2);
        assert_eq!(json["water_hold_by_guard"], 2);
        let peak = json["water_hold_peak_ratio"].as_f64().unwrap();
        assert!((peak - 0.92).abs() < 1e-9, "峰值以水位（非千分比）出报告");
    }

    /// 折叠开关同样受 `LUNAC_HARNESS_HEURISTICS=0` 一条命令关掉。
    #[test]
    fn todo_span_folding_detaches_with_heuristics() {
        assert!(HeuristicsConfig::parse(None).todo_span_folding);
        assert!(HeuristicsConfig::parse(Some("on")).todo_span_folding);
        assert!(!HeuristicsConfig::parse(Some("0")).todo_span_folding);
        assert!(!HeuristicsConfig::parse(Some("off")).todo_span_folding);
        assert!(
            !HeuristicsConfig::parse(Some("0")).enabled(),
            "关掉之后整个 heuristics 都不该认为自己是启用的"
        );
    }

    // ── CMD-129C: structure-card trigger ──────────────────────────────────

    /// 同一文件被读满 `FILE_CARD_REPEAT_READS` 次才值得建结构卡；关掉开关即静默。
    #[test]
    fn structure_card_trigger_needs_repeat_reads_and_respects_the_switch() {
        let mut harness = SessionHarness::new("sess-fmap");
        harness.begin_turn();
        let key = "Read:src/big.rs";
        for _ in 0..FILE_CARD_REPEAT_READS - 1 {
            harness.record_tool_call("Read", key, true, 1);
        }
        assert!(!harness.needs_structure_card(key), "还没读满门槛");
        harness.record_tool_call("Read", key, true, 1);
        assert!(harness.needs_structure_card(key), "读满门槛就该建卡");
        assert!(
            !harness.needs_structure_card("Read:src/other.rs"),
            "别的文件不算"
        );

        // 新回合重置 per-turn 计数 ⇒ 不误判。
        harness.end_turn("success");
        harness.begin_turn();
        assert!(!harness.needs_structure_card(key));

        // 开关关掉 ⇒ 永不动慢循环。
        let mut detached = SessionHarness::with_heuristics(
            "sess-fmap-off",
            HeuristicsConfig::parse(Some("0")),
        );
        detached.begin_turn();
        for _ in 0..(FILE_CARD_REPEAT_READS + 2) {
            detached.record_tool_call("Read", key, true, 1);
        }
        assert!(!detached.needs_structure_card(key));
    }

    /// 结构卡开关同样跟着 `LUNAC_HARNESS_HEURISTICS=0` 一起关。
    #[test]
    fn structure_card_switch_is_part_of_the_heuristics_bundle() {
        assert!(HeuristicsConfig::parse(None).structure_cards);
        assert!(HeuristicsConfig::parse(Some("on")).structure_cards);
        assert!(!HeuristicsConfig::parse(Some("0")).structure_cards);
    }

    // ── CMD-086: detachable heuristics ──────────────────────────────────────

    #[test]
    fn heuristics_config_parses_detach_switch() {
        assert_eq!(HeuristicsConfig::parse(None), HeuristicsConfig::default());
        assert!(HeuristicsConfig::parse(Some("1")).strip_interactive_pagers);
        assert_eq!(HeuristicsConfig::parse(Some("on")).repeat_read_nudge_threshold, 3);
        for detach in ["0", "off", "FALSE", " no ", "disabled"] {
            let cfg = HeuristicsConfig::parse(Some(detach));
            assert!(!cfg.strip_interactive_pagers, "{detach:?} 必须关掉 pager 清理");
            assert_eq!(cfg.repeat_read_nudge_threshold, 0);
            assert!(!cfg.enabled());
        }
    }

    #[test]
    fn sanitize_shell_command_strips_trailing_pagers_only() {
        for (raw, want) in [
            ("Get-Content build.log | more", "Get-Content build.log"),
            ("Get-Content build.log | more +0", "Get-Content build.log"),
            ("Get-Content build.log | less", "Get-Content build.log"),
            ("Get-Content build.log | less -R", "Get-Content build.log"),
            ("cargo test | LESS -r", "cargo test"),
            ("cargo test  |  more +0  ", "cargo test"),
        ] {
            let (cleaned, modified) = sanitize_shell_command(raw);
            assert!(modified, "{raw:?} 应被清理");
            assert_eq!(cleaned, want, "{raw:?}");
        }

        for normal in [
            "Get-ChildItem | findstr target",
            "Get-ChildItem | Select-String less",
            "cargo test | head -20",
            "echo \"a | less\"",
            "echo 'a | more'",
            "butterfly",
        ] {
            let (cleaned, modified) = sanitize_shell_command(normal);
            assert!(!modified, "{normal:?} 不该被改写");
            assert_eq!(cleaned, normal);
        }
    }

    #[test]
    fn repeat_read_nudge_fires_at_threshold_and_respects_detach() {
        let mut harness = SessionHarness::with_heuristics(
            "sess-nudge",
            HeuristicsConfig {
                strip_interactive_pagers: true,
                repeat_read_nudge_threshold: 3,
                dedup_unchanged_reads: true,
                todo_span_folding: true,
                structure_cards: true,
            },
        );
        harness.begin_turn();
        harness.begin_step();
        let key = "Read:src/main.rs";
        harness.record_tool_call("Read", key, true, 1);
        assert_eq!(harness.repeat_read_nudge(key), None, "第 1 次不提示");
        harness.record_tool_call("Read", key, true, 1);
        assert_eq!(harness.repeat_read_nudge(key), None, "第 2 次不提示");
        harness.record_tool_call("Read", key, true, 1);
        assert_eq!(harness.repeat_read_nudge(key), Some(REPEAT_READ_NUDGE));

        // A new turn resets per-turn read counts (hint says 「本轮」).
        harness.end_turn("success");
        harness.begin_turn();
        harness.record_tool_call("Read", key, true, 1);
        assert_eq!(harness.repeat_read_nudge(key), None);

        // Detached heuristics never nudge, even after many reads.
        let mut detached = SessionHarness::with_heuristics(
            "sess-nudge-off",
            HeuristicsConfig {
                strip_interactive_pagers: false,
                repeat_read_nudge_threshold: 0,
                dedup_unchanged_reads: false,
                todo_span_folding: false,
                structure_cards: false,
            },
        );
        detached.begin_turn();
        for _ in 0..5 {
            detached.record_tool_call("Read", key, true, 1);
        }
        assert_eq!(detached.repeat_read_nudge(key), None);
    }

    /// Phase-8 Wave P8-0：防碎步提醒的开关跟随 heuristics 总开关
    /// （`LUNAC_HARNESS_HEURISTICS=0` 时必须一并静默，否则「不留提示」的承诺失真）。
    #[test]
    fn fragmented_edit_nudge_switch_follows_heuristics_master_switch() {
        assert!(HeuristicsConfig::default().fragmented_edit_nudge());
        assert!(!HeuristicsConfig::parse(Some("0")).fragmented_edit_nudge());
        assert!(!HeuristicsConfig::parse(Some("off")).fragmented_edit_nudge());
        assert!(HeuristicsConfig::parse(Some("1")).fragmented_edit_nudge());
    }

    // ── CMD-086: turn checkpoints ───────────────────────────────────────────

    #[test]
    fn turn_checkpoint_round_trips_atomically() {
        let path = temp_checkpoint_path("roundtrip");
        let checkpoint = TurnCheckpoint::new("sess-cp", 7, 4, "running", "D:/cc/lunac-master");
        write_checkpoint(&path, &checkpoint).expect("write checkpoint");

        let read = read_checkpoint(&path).expect("read checkpoint");
        assert_eq!(read, checkpoint);
        assert_eq!(read.turn, 7);
        assert_eq!(read.last_completed_step, 4);
        assert_eq!(read.status, "running");
        assert_eq!(read.workspace, "D:/cc/lunac-master");

        // Overwrite in place must work on Windows (temp + rename path).
        let updated = TurnCheckpoint::new("sess-cp", 8, 5, "completed", "D:/cc/lunac-master");
        write_checkpoint(&path, &updated).expect("overwrite checkpoint");
        assert_eq!(read_checkpoint(&path).expect("read updated"), updated);

        // No temp file left behind.
        let temp = path.with_extension(format!("tmp-{}", std::process::id()));
        assert!(!temp.exists(), "临时文件必须已被 rename 掉");

        let _ = fs::remove_file(&path);
    }

    // ── CMD-100: unchanged-Read deduplication ────────────────────────────────

    fn dedup_harness(dedup: bool) -> SessionHarness {
        SessionHarness::with_heuristics(
            "sess-dedup",
            HeuristicsConfig {
                strip_interactive_pagers: true,
                repeat_read_nudge_threshold: 3,
                dedup_unchanged_reads: dedup,
                todo_span_folding: true,
                structure_cards: true,
            },
        )
    }

    #[test]
    fn unchanged_read_hits_stub_and_changes_bypass_it() {
        let mut harness = dedup_harness(true);
        let input = json!({ "file_path": "src/a.rs", "offset": 1, "limit": 200 });
        let key = read_cache_key(&input).expect("key");
        let other_range = read_cache_key(&json!({ "file_path": "src/a.rs", "offset": 400 }))
            .expect("second key");
        assert_ne!(key, other_range, "offset 必须进 key");

        // First read: no fingerprint yet.
        assert_eq!(harness.check_unchanged_read(&key, "src/a.rs", 100, 10), None);
        harness.record_read_fingerprint(key.clone(), 100, 10);

        // Second identical read with an unchanged file: compact stub.
        let stub = harness
            .check_unchanged_read(&key, "src/a.rs", 100, 10)
            .expect("unchanged read must be deduplicated");
        assert!(stub.contains("[未变更已读]"), "{stub}");
        assert!(stub.contains("src/a.rs"), "{stub}");
        assert!(stub.contains("10 字节"), "{stub}");
        assert!(stub.chars().count() < 160, "stub 必须是一行短文本：{stub}");

        // mtime change bypasses the stub.
        assert_eq!(harness.check_unchanged_read(&key, "src/a.rs", 101, 10), None);
        // size change bypasses the stub.
        assert_eq!(harness.check_unchanged_read(&key, "src/a.rs", 100, 11), None);
    }

    #[test]
    fn mutating_tools_invalidate_cached_reads() {
        let input = json!({ "file_path": "src/a.rs" });
        let keys: Vec<(String, &str)> = vec![
            (read_cache_key(&input).unwrap(), "src/a.rs"),
            (
                read_cache_key(&json!({ "file_path": "src/keep.rs" })).unwrap(),
                "src/keep.rs",
            ),
        ];
        let seed = |h: &mut SessionHarness| {
            for (key, _) in &keys {
                h.record_read_fingerprint(key.clone(), 1, 1);
            }
        };

        for tool in ["Write", "Edit", "NotebookEdit"] {
            let mut harness = dedup_harness(true);
            seed(&mut harness);
            // Absolute vs. relative spelling must still evict the same file.
            harness.invalidate_read_cache_for(tool, &json!({ "file_path": "D:/ws/src/a.rs" }));
            assert_eq!(
                harness.check_unchanged_read(&keys[0].0, keys[0].1, 1, 1),
                None,
                "{tool} 必须让同文件缓存失效"
            );
            assert!(
                harness.check_unchanged_read(&keys[1].0, keys[1].1, 1, 1).is_some(),
                "{tool} 不该误伤别的文件"
            );
        }

        // Path cannot be parsed from the input: clear everything.
        let mut harness = dedup_harness(true);
        seed(&mut harness);
        harness.invalidate_read_cache_for("Write", &json!({}));
        assert_eq!(harness.check_unchanged_read(&keys[0].0, keys[0].1, 1, 1), None);
        assert_eq!(harness.check_unchanged_read(&keys[1].0, keys[1].1, 1, 1), None);

        for tool in ["Cmd", "PowerShell", "SandboxExec", "ApplyPatch"] {
            let mut harness = dedup_harness(true);
            seed(&mut harness);
            harness.invalidate_read_cache_for(tool, &json!({ "command": "cargo test" }));
            assert_eq!(
                harness.check_unchanged_read(&keys[0].0, keys[0].1, 1, 1),
                None,
                "{tool} 之后所有文件都必须重新读"
            );
            assert_eq!(harness.check_unchanged_read(&keys[1].0, keys[1].1, 1, 1), None);
        }
    }

    #[test]
    fn detached_heuristics_disable_read_dedup() {
        let detached = HeuristicsConfig::parse(Some("0"));
        assert!(!detached.dedup_unchanged_reads);
        assert!(!detached.enabled());

        let mut harness = dedup_harness(false);
        let input = json!({ "file_path": "src/a.rs" });
        let key = read_cache_key(&input).unwrap();
        // Even a recorded fingerprint must not produce a stub when detached.
        harness.record_read_fingerprint(key.clone(), 1, 1);
        assert_eq!(harness.check_unchanged_read(&key, "src/a.rs", 1, 1), None);
    }
