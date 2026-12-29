use serde_json::json;

use super::*;

    #[test]
    fn pipeline_runs_five_stages_in_order() {
        use std::cell::RefCell;

        let mut log = SessionLog::disabled();
        let mut slow = SlowLoopQueue::new(8);
        let request = ToolExecutionRequest::new(
            "Read",
            "Read:a.rs",
            json!({ "file_path": "a.rs" }),
        );
        let visited = RefCell::new(Vec::<&'static str>::new());

        let result = run_pipeline(
            &mut log,
            &mut slow,
            "sess-pipe",
            1,
            1,
            &request,
            |_req| visited.borrow_mut().push("pre"),
            |_req| {
                visited.borrow_mut().push("guard");
                GuardVerdict::Allow
            },
            |_req| {
                visited.borrow_mut().push("execute");
                (true, "done".to_string())
            },
            |_req, ok| {
                visited.borrow_mut().push("post");
                assert!(ok);
            },
            |_req, ok, raw| {
                visited.borrow_mut().push("format");
                assert!(ok);
                format!("OK:{raw}")
            },
        );

        assert_eq!(
            *visited.borrow(),
            vec!["pre", "guard", "execute", "post", "format"]
        );
        assert!(result.ok);
        assert!(!result.denied);
        assert!(!result.requires_approval);
        assert_eq!(result.output, "OK:done");
        assert_eq!(
            result.stages,
            vec![
                ToolStage::PreExecute,
                ToolStage::Guard,
                ToolStage::Execute,
                ToolStage::PostExecute,
                ToolStage::FormatResult,
            ]
        );
        // Five `ToolStage` events recorded.
        assert_eq!(log.len(), 5);
        assert!(log
            .events()
            .iter()
            .all(|event| matches!(event, SessionEvent::ToolStage { .. })));
        // PostExecute emitted exactly one read-only slow-loop event.
        assert_eq!(slow.len(), 1);
        assert!(slow.is_empty() == false);
        let drained = slow.drain_on_boundary(LifecyclePhase::Idle);
        assert_eq!(drained.len(), 1);
        assert!(matches!(
            drained[0],
            CognitiveEvent::ToolObserved { ok: true, .. }
        ));
    }

    #[test]
    fn pipeline_guard_deny_short_circuits_execute() {
        let mut log = SessionLog::disabled();
        let mut slow = SlowLoopQueue::new(4);
        let request =
            ToolExecutionRequest::new("Bash", "Bash:rm -rf /", json!({ "command": "rm -rf /" }));
        let mut executed = false;

        let result = run_pipeline(
            &mut log,
            &mut slow,
            "sess-deny",
            1,
            1,
            &request,
            |_req| {},
            |_req| GuardVerdict::Deny("blocked by safety".into()),
            |_req| {
                executed = true;
                (true, "should not run".to_string())
            },
            |_req, _ok| {},
            |_req, _ok, raw| raw,
        );

        assert!(!executed, "Guard(Deny) must never reach Execute");
        assert!(!result.ok);
        assert!(result.denied);
        assert_eq!(result.output, "blocked by safety");
        assert_eq!(result.stages, vec![ToolStage::PreExecute, ToolStage::Guard]);
        // No slow-loop event for a denied call (only Execute results are observed).
        assert!(slow.is_empty());

        // RequireApproval also short-circuits before Execute.
        let mut executed_approval = false;
        let approval = run_pipeline(
            &mut log,
            &mut slow,
            "sess-approval",
            1,
            1,
            &request,
            |_req| {},
            |_req| GuardVerdict::RequireApproval("needs a human".into()),
            |_req| {
                executed_approval = true;
                (true, "nope".to_string())
            },
            |_req, _ok| {},
            |_req, _ok, raw| raw,
        );
        assert!(!executed_approval);
        assert!(approval.requires_approval);
        assert!(!approval.ok);
    }

    #[test]
    fn frozen_prefix_stability_and_drift_detection() {
        let mut assembler = ContextAssembler::new("system+persona+tools");
        let baseline = assembler.fingerprint().expect("explicit baseline");
        assert_ne!(baseline, 0);
        assert!(assembler.verify_prefix("system+persona+tools"));
        assert!(assembler.verify_prefix("system+persona+tools"));
        assert!(!assembler.verify_prefix("system+persona+tools+mutated"));
        // The baseline is never silently repaired.
        assert_eq!(assembler.fingerprint(), Some(baseline));
        assert!(assembler.verify_prefix("system+persona+tools"));

        // Lazy freeze: first observation becomes the baseline.
        let mut lazy = ContextAssembler::unfrozen();
        assert_eq!(
            lazy.prefix_check("first-prefix"),
            PrefixCheck::Frozen
        );
        assert!(lazy.verify_prefix("first-prefix"));
        assert_eq!(
            lazy.prefix_check("second-prefix"),
            PrefixCheck::Drifted {
                expected: fnv1a_64(b"first-prefix"),
                actual: fnv1a_64(b"second-prefix"),
            }
        );

        // Harness-level drift is counted and traced.
        let mut harness = SessionHarness::new("sess-drift");
        assert!(harness.verify_prefix("stable-prefix"));
        assert!(harness.verify_prefix("stable-prefix"));
        assert_eq!(harness.tracker.metrics.prefix_drifts, 0);
        assert!(!harness.verify_prefix("changed-prefix"));
        assert_eq!(harness.tracker.metrics.prefix_drifts, 1);
        assert!(harness
            .log
            .events()
            .iter()
            .any(|event| matches!(event, SessionEvent::PrefixDriftDetected { .. })));
    }

    #[test]
    fn turn_overlay_is_non_accumulative() {
        let mut assembler = ContextAssembler::new("frozen-prefix");
        let frozen_before = assembler.frozen().cloned().expect("frozen");

        assembler.begin_turn();
        assembler
            .overlay_mut()
            .push("memory", "remembered fact from turn 1");
        assembler
            .overlay_mut()
            .push("workspace", "delta from turn 1");
        let first = assembler.render_overlay();
        assert!(first.contains("remembered fact from turn 1"));
        assert!(first.contains("delta from turn 1"));
        assert_eq!(assembler.overlay().len(), 2);

        // Next turn boundary clears the overlay completely.
        assembler.begin_turn();
        assert_eq!(assembler.overlay().len(), 0);
        assert!(assembler.overlay().is_empty());
        assert_eq!(assembler.render_overlay(), "");
        assert!(!assembler.render_overlay().contains("turn 1"));

        // Frozen prefix is untouched by overlay rendering.
        assert_eq!(assembler.frozen().cloned(), Some(frozen_before));
    }

    #[test]
    fn slow_loop_drains_only_on_idle_or_ended() {
        let mut queue = SlowLoopQueue::new(8);
        queue.push(CognitiveEvent::TurnCompleted {
            turn: 1,
            stop_reason: "success".into(),
            steps: 1,
        });
        queue.push(CognitiveEvent::ToolObserved {
            tool: "Read".into(),
            target_key: "Read:a.rs".into(),
            ok: true,
        });
        assert_eq!(queue.len(), 2);
        assert!(queue.is_empty() == false);

        // Mid-step / mid-turn: nothing leaves the queue.
        for phase in [
            LifecyclePhase::TurnRunning,
            LifecyclePhase::StepStreaming,
            LifecyclePhase::ToolExecuting,
            LifecyclePhase::Compacting,
        ] {
            let drained = queue.drain_on_boundary(phase);
            assert!(drained.is_empty(), "drained mid-step at {phase:?}");
            assert_eq!(queue.len(), 2);
        }

        assert_eq!(queue.drain_on_boundary(LifecyclePhase::Idle).len(), 2);
        assert!(queue.is_empty());

        // `Ended` is also a boundary.
        queue.push(CognitiveEvent::SessionCompleted {
            session_id: "sess".into(),
            metrics: SessionMetrics::default(),
        });
        assert_eq!(queue.drain_on_boundary(LifecyclePhase::Ended).len(), 1);

        // Bounded ring: oldest item is dropped when full.
        let mut bounded = SlowLoopQueue::new(2);
        for turn in 1..=3 {
            bounded.push(CognitiveEvent::TurnCompleted {
                turn,
                stop_reason: "success".into(),
                steps: 0,
            });
        }
        assert_eq!(bounded.len(), 2);
        assert_eq!(bounded.dropped(), 1);
        let items = bounded.drain_on_boundary(LifecyclePhase::Idle);
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0],
            CognitiveEvent::TurnCompleted {
                turn: 2,
                stop_reason: "success".into(),
                steps: 0,
            }
        );
    }

    #[test]
    fn harness_session_summary_and_target_keys() {        let mut harness = SessionHarness::new("sess-summary");
        harness.begin_turn();
        harness.begin_step();
        harness.record_usage(1000, 9000, 0, 500);
        harness.record_tool_call(
            "Read",
            &target_key("Read", &json!({ "file_path": "src/main.rs" })),
            true,
            12,
        );
        harness.record_tool_call(
            "Read",
            &target_key("Read", &json!({ "file_path": "src/main.rs" })),
            true,
            9,
        );
        harness.record_compaction("auto");
        harness.end_turn("success");
        harness.end_session();

        let metrics = harness.metrics();
        assert_eq!(metrics.turns, 1);
        assert_eq!(metrics.steps, 1);
        assert_eq!(metrics.tool_calls, 2);
        assert_eq!(metrics.repeat_reads, 1);
        assert_eq!(metrics.compactions, 1);
        assert_eq!(metrics.total_input_tokens, 1000);
        assert_eq!(metrics.total_cache_read_tokens, 9000);
        assert_eq!(metrics.total_output_tokens, 500);
        assert!((metrics.cache_hit_ratio() - 0.9).abs() < 1e-9);
        assert!(metrics.wall_ms < 60_000);
        assert_eq!(harness.tracker.phase, LifecyclePhase::Ended);

        let json = harness.metrics_json();
        assert_eq!(json["turns"], 1);
        assert_eq!(json["repeat_reads"], 1);
        assert_eq!(json["compactions"], 1);
        assert!(json["cache_hit_ratio"].as_f64().unwrap() > 0.89);
        assert!(harness
            .log
            .events()
            .iter()
            .any(|event| matches!(event, SessionEvent::SessionEnded { .. })));

        // `target_key` extraction + deterministic fallback.
        assert_eq!(
            target_key("Read", &json!({ "file_path": "a.rs" })),
            "Read:a.rs"
        );
        assert_eq!(
            target_key("Bash", &json!({ "command": "cargo test" })),
            "Bash:cargo test"
        );
        let fallback_a = target_key("Mystery", &json!({ "value": 1 }));
        let fallback_b = target_key("Mystery", &json!({ "value": 1 }));
        assert_eq!(fallback_a, fallback_b);
        assert!(fallback_a.starts_with("Mystery:#"));
    }
