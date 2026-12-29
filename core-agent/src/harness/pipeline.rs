use std::time::Instant;

use serde_json::Value;

use super::*;

// ─────────────────────────────────────────────────────────────────────────────
// 3. Structured 5-stage tool pipeline
// ─────────────────────────────────────────────────────────────────────────────

/// Explicit stage ordering. The runner visits these in order and records each one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStage {
    PreExecute,
    Guard,
    Execute,
    PostExecute,
    FormatResult,
}

impl ToolStage {
    pub fn as_str(self) -> &'static str {
        match self {
            ToolStage::PreExecute => "pre_execute",
            ToolStage::Guard => "guard",
            ToolStage::Execute => "execute",
            ToolStage::PostExecute => "post_execute",
            ToolStage::FormatResult => "format_result",
        }
    }
}

/// Deterministic guard outcome. Safety policy lives strictly in `Guard`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardVerdict {
    Allow,
    Deny(String),
    RequireApproval(String),
}

/// Normalized tool invocation handed to the pipeline.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolExecutionRequest {
    pub id: String,
    pub tool: String,
    pub target_key: String,
    pub input: Value,
}

impl ToolExecutionRequest {
    pub fn new(tool: impl Into<String>, target_key: impl Into<String>, input: Value) -> Self {
        let tool = tool.into();
        let target_key = target_key.into();
        let id = format!("call-{:016x}", fnv1a_64(target_key.as_bytes()));
        Self {
            id,
            tool,
            target_key,
            input,
        }
    }

    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }
}

/// Pipeline outcome. `stages` is the exact visited prefix (useful for tests / audits).
#[derive(Debug, Clone, PartialEq)]
pub struct ToolExecutionResult {
    pub tool: String,
    pub target_key: String,
    pub ok: bool,
    pub denied: bool,
    pub requires_approval: bool,
    pub output: String,
    pub stages: Vec<ToolStage>,
}

fn emit_stage(
    log: &mut SessionLog,
    session_id: &str,
    turn: u64,
    step: u64,
    request: &ToolExecutionRequest,
    stage: ToolStage,
    ok: Option<bool>,
    elapsed_ms: u64,
) {
    log.append(SessionEvent::ToolStage {
        session_id: session_id.to_string(),
        turn,
        step,
        tool: request.tool.clone(),
        stage: stage.as_str().to_string(),
        target_key: request.target_key.clone(),
        ok,
        elapsed_ms,
    });
}

/// Execute the five stages in order.
///
/// `PostExecute` **returns `()`**: it cannot inject a synchronous reflection loop or
/// alter the result. The runner then pushes exactly one read-only [`CognitiveEvent`]
/// into the slow-loop queue, which only drains on `Idle` / `Ended`.
///
/// `Guard(Deny)` / `Guard(RequireApproval)` short-circuit before `Execute`.
pub fn run_pipeline<P, G, E, O, F>(
    log: &mut SessionLog,
    slow_loop: &mut SlowLoopQueue,
    session_id: &str,
    turn: u64,
    step: u64,
    request: &ToolExecutionRequest,
    mut pre_execute: P,
    mut guard: G,
    mut execute: E,
    mut post_execute: O,
    mut format_result: F,
) -> ToolExecutionResult
where
    P: FnMut(&ToolExecutionRequest),
    G: FnMut(&ToolExecutionRequest) -> GuardVerdict,
    E: FnMut(&ToolExecutionRequest) -> (bool, String),
    O: FnMut(&ToolExecutionRequest, bool),
    F: FnMut(&ToolExecutionRequest, bool, String) -> String,
{
    let started = Instant::now();
    let mut stages = Vec::with_capacity(5);

    // Stage 1: PreExecute
    stages.push(ToolStage::PreExecute);
    pre_execute(request);
    emit_stage(
        log,
        session_id,
        turn,
        step,
        request,
        ToolStage::PreExecute,
        None,
        started.elapsed().as_millis() as u64,
    );

    // Stage 2: Guard
    stages.push(ToolStage::Guard);
    let verdict = guard(request);
    let allowed = matches!(verdict, GuardVerdict::Allow);
    emit_stage(
        log,
        session_id,
        turn,
        step,
        request,
        ToolStage::Guard,
        Some(allowed),
        started.elapsed().as_millis() as u64,
    );
    match verdict {
        GuardVerdict::Allow => {}
        GuardVerdict::Deny(reason) => {
            return ToolExecutionResult {
                tool: request.tool.clone(),
                target_key: request.target_key.clone(),
                ok: false,
                denied: true,
                requires_approval: false,
                output: reason,
                stages,
            };
        }
        GuardVerdict::RequireApproval(reason) => {
            return ToolExecutionResult {
                tool: request.tool.clone(),
                target_key: request.target_key.clone(),
                ok: false,
                denied: false,
                requires_approval: true,
                output: format!("approval required: {reason}"),
                stages,
            };
        }
    }

    // Stage 3: Execute
    stages.push(ToolStage::Execute);
    let (ok, raw_output) = execute(request);
    emit_stage(
        log,
        session_id,
        turn,
        step,
        request,
        ToolStage::Execute,
        Some(ok),
        started.elapsed().as_millis() as u64,
    );

    // Stage 4: PostExecute — read-only observation only.
    stages.push(ToolStage::PostExecute);
    post_execute(request, ok);
    emit_stage(
        log,
        session_id,
        turn,
        step,
        request,
        ToolStage::PostExecute,
        Some(ok),
        started.elapsed().as_millis() as u64,
    );
    slow_loop.push(CognitiveEvent::ToolObserved {
        tool: request.tool.clone(),
        target_key: request.target_key.clone(),
        ok,
    });

    // Stage 5: FormatResult
    stages.push(ToolStage::FormatResult);
    let output = format_result(request, ok, raw_output);
    emit_stage(
        log,
        session_id,
        turn,
        step,
        request,
        ToolStage::FormatResult,
        Some(ok),
        started.elapsed().as_millis() as u64,
    );

    ToolExecutionResult {
        tool: request.tool.clone(),
        target_key: request.target_key.clone(),
        ok,
        denied: false,
        requires_approval: false,
        output,
        stages,
    }
}

/// Convenience runner bound to a trace context.
#[derive(Debug)]
pub struct ToolPipeline<'a> {
    pub log: &'a mut SessionLog,
    pub slow_loop: &'a mut SlowLoopQueue,
    pub session_id: &'a str,
    pub turn: u64,
    pub step: u64,
}

impl<'a> ToolPipeline<'a> {
    pub fn new(
        log: &'a mut SessionLog,
        slow_loop: &'a mut SlowLoopQueue,
        session_id: &'a str,
        turn: u64,
        step: u64,
    ) -> Self {
        Self {
            log,
            slow_loop,
            session_id,
            turn,
            step,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn run<P, G, E, O, F>(
        &mut self,
        request: &ToolExecutionRequest,
        pre_execute: P,
        guard: G,
        execute: E,
        post_execute: O,
        format_result: F,
    ) -> ToolExecutionResult
    where
        P: FnMut(&ToolExecutionRequest),
        G: FnMut(&ToolExecutionRequest) -> GuardVerdict,
        E: FnMut(&ToolExecutionRequest) -> (bool, String),
        O: FnMut(&ToolExecutionRequest, bool),
        F: FnMut(&ToolExecutionRequest, bool, String) -> String,
    {
        run_pipeline(
            self.log,
            self.slow_loop,
            self.session_id,
            self.turn,
            self.step,
            request,
            pre_execute,
            guard,
            execute,
            post_execute,
            format_result,
        )
    }
}
