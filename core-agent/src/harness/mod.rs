//! Phase-1 Agent Harness primitives (CMD-083).
//!
//! Implements the DeepSeek-harness-inspired (dsh) building blocks described in
//! `docs/unified-mind-architecture.md` with **zero new Cargo crates**:
//!
//! 1. [`SessionTracker`] — explicit 3-level `Session -> Turn -> Step` lifecycle.
//! 2. [`SessionEvent`] + [`SessionLog`] — append-only, event-sourced JSONL trace
//!    (optional file sink controlled by `LUNAC_SESSION_TRACE`) and [`SessionMetrics`]
//!    summary for `D:\test` A/B benchmarking.
//! 3. [`ToolPipeline`] / [`run_pipeline`] — deterministic 5-stage tool pipeline
//!    (`PreExecute -> Guard -> Execute -> PostExecute -> FormatResult`).
//! 4. [`ContextAssembler`] — immutable [`FrozenPrefix`] with a deterministic FNV-1a
//!    fingerprint plus a non-accumulative per-turn [`TurnOverlay`].
//! 5. [`SlowLoopQueue`] — bounded `CognitiveEvent` queue that only drains on
//!    `Idle` / `Ended` boundaries (never mid-step).
//!
//! Hard invariants enforced here:
//! - The fast loop never blocks on slow-loop work: queuing is O(1) and bounded.
//! - The frozen prefix never mutates within a session; drift is reported, not "fixed".
//! - `PostExecute` cannot inject a synchronous reflection loop: its closure returns `()`
//!   and the only side effect the runner performs is pushing a read-only `CognitiveEvent`.
//!
//! Phase-1 deliberately ships a complete primitive surface (including pieces that the
//! current `main.rs` wiring does not consume yet). Unit tests exercise all of it; the
//! `dead_code` allowance keeps `cargo check --release` at zero warnings for the parts
//! that later phases will wire in.
#![allow(dead_code)]

mod checkpoint;
mod context;
mod events;
mod heuristics;
mod keys;
mod lifecycle;
mod log;
mod pipeline;
mod profile;
mod session;
mod slow_loop;
mod tracker;

// ─────────────────────────────────────────────────────────────────────────────
// Unit tests
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests_pipeline;
#[cfg(test)]
mod tests_session;
#[cfg(test)]
mod tests_trace;

pub use checkpoint::*;
pub use context::*;
pub use events::*;
pub use heuristics::*;
pub use keys::*;
pub use lifecycle::*;
pub use log::*;
pub use pipeline::*;
pub use profile::*;
pub use session::*;
pub use slow_loop::*;
pub use tracker::*;
