use std::collections::VecDeque;

use super::*;

/// Bound of the slow-loop ring queue. Bounded on purpose: a broken slow loop must
/// never grow memory without limit or back-pressure the fast loop.
pub const SLOW_LOOP_CAPACITY: usize = 256;

// ─────────────────────────────────────────────────────────────────────────────
// 5. Fast-loop / slow-loop isolation
// ─────────────────────────────────────────────────────────────────────────────

/// Read-only signal handed from the fast loop to the slow loop.
#[derive(Debug, Clone, PartialEq)]
pub enum CognitiveEvent {
    ToolObserved {
        tool: String,
        target_key: String,
        ok: bool,
    },
    TurnCompleted {
        turn: u64,
        stop_reason: String,
        steps: u64,
    },
    SessionCompleted {
        session_id: String,
        metrics: SessionMetrics,
    },
}

/// Bounded ring queue. `drain_on_boundary` is the **only** way out, and it refuses to
/// drain unless the lifecycle phase is `Idle` or `Ended` (anti-loop invariant).
#[derive(Debug, Clone)]
pub struct SlowLoopQueue {
    capacity: usize,
    items: VecDeque<CognitiveEvent>,
    dropped: u64,
}

impl SlowLoopQueue {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            items: VecDeque::new(),
            dropped: 0,
        }
    }

    /// Non-blocking push. When full, the oldest item is dropped.
    pub fn push(&mut self, event: CognitiveEvent) {
        if self.items.len() >= self.capacity {
            self.items.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.items.push_back(event);
    }

    /// Drain **only** at `Idle` / `Ended`. Mid-step calls return an empty vec and leave
    /// queued items untouched.
    pub fn drain_on_boundary(&mut self, phase: LifecyclePhase) -> Vec<CognitiveEvent> {
        if !phase.is_slow_loop_boundary() {
            return Vec::new();
        }
        self.items.drain(..).collect()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }
}
