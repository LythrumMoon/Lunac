use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;

use super::log::rotated_path;
use super::*;

    /// CMD-129D: the Gen-7 block must appear in `SessionMetrics::to_json()` with the
    /// exact key names the 4-day dashboards read, and the older keys must survive.
    #[test]
    fn session_metrics_json_carries_the_gen7_trajectory_block() {
        let mut tracker = SessionTracker::new("sess-gen7");
        tracker.begin_turn();
        tracker.record_tool_call("Read", "Read:src/a.rs", true, 1);
        tracker.record_tool_call("Read", "Read:src/a.rs", true, 1);
        tracker.record_tool_call("Cmd", "Cmd:cargo test", false, 1);
        tracker.record_todo_plan(4, 1);
        tracker.metrics.todo_scrubs = 2;
        tracker.metrics.todo_scrub_chars_saved = 5_000;
        tracker.metrics.ext_dep_probe_hints = 1;
        tracker.metrics.ext_dep_probe_strongs = 1;
        tracker.metrics.ext_dep_probe_handbacks = 1;
        // `top_read_files` 是派生字段，由 `SessionHarness::metrics()` 物化；这里直接用
        // tracker 的快照，所以要自己填一次。
        tracker.metrics.top_read_files = tracker.top_read_files(TOP_READ_FILES);

        let json = tracker.metrics.to_json();
        assert_eq!(json["steps_total"], 0, "steps_total 就是 steps 的别名");
        assert_eq!(json["todo_total"], 4);
        assert_eq!(json["todo_completed"], 1);
        assert_eq!(json["todo_scrub_count"], 2, "todo_scrub_count = todo_scrubs");
        assert_eq!(json["read_total"], 2, "只有 Read 类工具计入 read_total");
        assert_eq!(json["repeat_read_hits"], 1);
        assert_eq!(json["ext_dep_probe_hints"], 1);
        assert_eq!(json["ext_dep_probe_strongs"], 1);
        assert_eq!(json["ext_dep_probe_handbacks"], 1);
        assert_eq!(json["tool_error_rate"], 1.0 / 3.0);
        let top = json["top_read_files"].as_array().expect("top_read_files 是数组");
        assert_eq!(top[0]["path"], "src/a.rs");
        assert_eq!(top[0]["count"], 2);
        // 旧键必须还在，否则既有的对比脚本会解析失败。
        assert_eq!(json["todo_scrubs"], 2);
        assert_eq!(json["repeat_reads"], 1);
        assert!(json.get("cache_hit_ratio").is_some());
    }

    /// CMD-129D privacy: an absolute path outside the workspace must be folded to its
    /// last two components — the trace must never carry a user name.
    #[test]
    fn read_paths_are_scrubbed_to_workspace_relative_form() {
        assert_eq!(read_path_from_key("Read", "Read:src/a.rs"), "src/a.rs");
        assert_eq!(
            read_path_from_key("Read", "Read:src\\nested\\b.rs"),
            "src/nested/b.rs"
        );
        assert_eq!(
            read_path_from_key("Read", r"Read:C:\Users\alice\secret\c.rs"),
            "secret/c.rs",
            "绝对路径只能留最后两段，不能带出用户名"
        );
        assert_eq!(
            read_path_from_key("Grep", "Grep:#0123456789abcdef"),
            "",
            "没有位置字段的哈希键不参与统计"
        );
    }

    /// CMD-129D: `top_read_files` keeps at most 3 rows and breaks ties by path so the
    /// output is byte-identical across runs.
    #[test]
    fn top_read_files_is_deterministic_and_capped() {
        let mut tracker = SessionTracker::new("sess-top");
        tracker.begin_turn();
        for path in ["src/z.rs", "src/y.rs", "src/x.rs", "src/w.rs"] {
            for _ in 0..3 {
                tracker.record_tool_call("Read", &format!("Read:{path}"), true, 1);
            }
        }
        for _ in 0..5 {
            tracker.record_tool_call("Read", "Read:src/hot.rs", true, 1);
        }
        let top = tracker.top_read_files(TOP_READ_FILES);
        assert_eq!(top.len(), 3);
        assert_eq!(top[0], ("src/hot.rs".to_string(), 5));
        assert_eq!(top[1], ("src/w.rs".to_string(), 3), "同分按路径升序");
        assert_eq!(top[2], ("src/x.rs".to_string(), 3));
    }

    /// CMD-129D: the trace file rotates at the cap and keeps only 3 generations.
    #[test]
    fn trace_rotates_at_the_cap_and_keeps_three_generations() {
        let path = temp_trace_path("rotate");
        // 先把主文件写到刚好够格（不真写 10MB，直接造一个超阈值的文件）。
        std::fs::write(&path, vec![b'x'; (TRACE_ROTATE_BYTES + 1) as usize]).unwrap();
        let mut log = SessionLog::at(&path);
        log.append(SessionEvent::SessionStarted {
            session_id: "s1".to_string(),
        });
        assert!(
            rotated_path(&path, 1).exists(),
            "超过 10MB 必须先轮转再追加"
        );
        let rotated = std::fs::metadata(rotated_path(&path, 1)).unwrap();
        assert_eq!(rotated.len(), TRACE_ROTATE_BYTES + 1);
        let written = read_jsonl(&path);
        assert_eq!(written.len(), 1, "轮转后新文件只应有这一条事件");
        assert_eq!(written[0]["type"], "session_started");
        // 连续轮转只保留 3 代，第 4 代被丢弃。
        for generation in 2..=(TRACE_ROTATE_KEEP + 2) {
            std::fs::write(&path, vec![b'y'; (TRACE_ROTATE_BYTES + 1) as usize]).unwrap();
            log.append(SessionEvent::SessionStarted {
                session_id: format!("s{generation}"),
            });
        }
        assert!(rotated_path(&path, TRACE_ROTATE_KEEP).exists());
        assert!(
            !rotated_path(&path, TRACE_ROTATE_KEEP + 1).exists(),
            "超过保留代数的最旧文件必须被删掉"
        );
        let _ = std::fs::remove_file(&path);
        for generation in 1..=TRACE_ROTATE_KEEP {
            let _ = std::fs::remove_file(rotated_path(&path, generation));
        }
    }

    /// CMD-129D: an unknown nudge label must not inflate an existing counter.
    #[test]
    fn ext_dep_probe_counters_ignore_unknown_labels() {
        let mut harness = SessionHarness::with_heuristics("sess-ext", HeuristicsConfig::parse(Some("0")));
        harness.record_ext_dep_probe("hint");
        harness.record_ext_dep_probe("strong");
        harness.record_ext_dep_probe("handback");
        harness.record_ext_dep_probe("something_new");
        let metrics = harness.metrics();
        assert_eq!(metrics.ext_dep_probe_hints, 1);
        assert_eq!(metrics.ext_dep_probe_strongs, 1);
        assert_eq!(metrics.ext_dep_probe_handbacks, 1);
    }

    fn temp_trace_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "lunac-harness-{tag}-{}-{nanos}.jsonl",
            std::process::id()
        ))
    }

    pub(super) fn temp_checkpoint_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "lunac-checkpoint-{tag}-{}-{nanos}.json",
            std::process::id()
        ))
    }

    #[test]
    fn lifecycle_transitions_and_counters() {
        let mut tracker = SessionTracker::new("sess-test");
        assert_eq!(tracker.phase, LifecyclePhase::Idle);
        assert_eq!(tracker.turn_index, 0);

        assert_eq!(tracker.begin_turn(), 1);
        assert_eq!(tracker.phase, LifecyclePhase::TurnRunning);
        assert_eq!(tracker.step_index, 0);

        assert_eq!(tracker.begin_step(), 1);
        assert_eq!(tracker.phase, LifecyclePhase::StepStreaming);
        assert_eq!(tracker.begin_step(), 2);

        tracker.record_tool_call("Read", "Read:a.rs", true, 5);
        assert_eq!(tracker.phase, LifecyclePhase::ToolExecuting);

        tracker.end_turn("success");
        assert_eq!(tracker.phase, LifecyclePhase::Idle);
        assert_eq!(tracker.step_index, 0);

        assert_eq!(tracker.begin_turn(), 2);
        assert_eq!(tracker.turn_index, 2);
        assert_eq!(tracker.begin_step(), 1);
        assert_eq!(tracker.metrics.turns, 2);
        assert_eq!(tracker.metrics.steps, 3);

        tracker.end_session();
        assert_eq!(tracker.phase, LifecyclePhase::Ended);
    }

    #[test]
    fn metrics_cache_hit_ratio_and_repeat_reads() {
        let mut tracker = SessionTracker::new("sess-metrics");
        tracker.record_usage(100, 900, 0, 50);
        assert!((tracker.metrics.cache_hit_ratio() - 0.9).abs() < f64::EPSILON);

        tracker.record_usage(0, 0, 100, 0);
        let ratio = tracker.metrics.cache_hit_ratio();
        assert!((ratio - 900.0 / 1100.0).abs() < 1e-9, "ratio={ratio}");
        assert_eq!(tracker.metrics.total_cache_create_tokens, 100);

        tracker.record_tool_call("Read", "Read:a.rs", true, 1);
        assert_eq!(tracker.metrics.repeat_reads, 0);
        tracker.record_tool_call("Read", "Read:a.rs", true, 1);
        assert_eq!(tracker.metrics.repeat_reads, 1);
        tracker.record_tool_call("Read", "Read:b.rs", false, 1);
        assert_eq!(tracker.metrics.repeat_reads, 1);
        tracker.record_tool_call("Read", "Read:a.rs", true, 1);
        assert_eq!(tracker.metrics.repeat_reads, 2);
        // Non-read tools never count as repeat reads.
        tracker.record_tool_call("Edit", "Edit:a.rs", true, 1);
        tracker.record_tool_call("Edit", "Edit:a.rs", true, 1);
        assert_eq!(tracker.metrics.repeat_reads, 2);

        assert_eq!(tracker.metrics.tool_calls, 6);
        assert_eq!(tracker.metrics.tool_failures, 1);
        assert_eq!(tracker.metrics.repeat_reads, 2);

        let json = tracker.metrics.to_json();
        assert_eq!(json["turns"], 0);
        assert_eq!(json["repeat_reads"], 2);
        assert!(json["cache_hit_ratio"].as_f64().is_some());
    }

    #[test]
    fn jsonl_append_and_replay_roundtrip() {
        let path = temp_trace_path("replay");
        let _ = std::fs::remove_file(&path);
        {
            let mut log = SessionLog::at(&path);
            assert!(log.enabled());
            log.append(SessionEvent::SessionStarted {
                session_id: "sess-jsonl".into(),
            });
            log.append(SessionEvent::TurnStarted {
                session_id: "sess-jsonl".into(),
                turn: 1,
            });
            log.append(SessionEvent::TurnFinished {
                session_id: "sess-jsonl".into(),
                turn: 1,
                stop_reason: "success".into(),
                steps: 2,
            });
            assert_eq!(log.len(), 3);
            assert_eq!(log.events().len(), 3);
        }

        let lines = read_jsonl(&path);
        assert_eq!(lines.len(), 3, "one JSON line per event");
        assert_eq!(lines[0]["type"], "session_started");
        assert_eq!(lines[1]["type"], "turn_started");
        assert_eq!(lines[2]["type"], "turn_finished");
        assert_eq!(lines[2]["stop_reason"], "success");
        assert!(lines[0]["ts_ms"].as_u64().is_some());
        let _ = std::fs::remove_file(&path);

        // In-memory only: no sink, no path, still records.
        let mut memory_only = SessionLog::disabled();
        assert!(!memory_only.enabled());
        memory_only.append(SessionEvent::SessionStarted {
            session_id: "mem".into(),
        });
        assert_eq!(memory_only.len(), 1);
        assert!(memory_only.path().is_none());
    }

    #[test]
    fn token_budget_probe_event_flattens_into_one_line() {
        let event = SessionEvent::TokenBudgetProbe {
            session_id: "sess-probe".into(),
            turn: 2,
            probe: json!({
                "local_estimated_input_tokens": 10_000,
                "provider_reported_input_tokens": 9_500,
                "cache_hit_ratio": 0.5,
                "compaction_triggered": false,
            }),
        };
        assert_eq!(event.kind(), "token_budget_probe");
        let value = event.to_json();
        assert_eq!(value["type"], "token_budget_probe");
        assert_eq!(value["session_id"], "sess-probe");
        assert_eq!(value["turn"], 2);
        // Probe fields must be flattened (not nested under "probe").
        assert_eq!(value["local_estimated_input_tokens"], 10_000);
        assert_eq!(value["provider_reported_input_tokens"], 9_500);
        assert_eq!(value["cache_hit_ratio"], 0.5);
        assert!(value["probe"].is_null());
        assert!(value["ts_ms"].as_u64().is_some());
    }

