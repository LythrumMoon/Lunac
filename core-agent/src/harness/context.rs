use super::*;

// ─────────────────────────────────────────────────────────────────────────────
// 4. Prefix-cache-safe context assembly
// ─────────────────────────────────────────────────────────────────────────────

/// Result of comparing the observed prefix against the frozen baseline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefixCheck {
    /// No baseline existed yet; this observation became the baseline.
    Frozen,
    /// Observed text matches the frozen prefix.
    Stable,
    /// Observed text drifted from the frozen prefix.
    Drifted { expected: u64, actual: u64 },
}

/// Immutable session prefix (system prompt + persona + static tool schemas).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrozenPrefix {
    text: String,
    fingerprint: u64,
}

impl FrozenPrefix {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let fingerprint = fnv1a_64(text.as_bytes());
        Self { text, fingerprint }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn fingerprint(&self) -> u64 {
        self.fingerprint
    }

    pub fn len_chars(&self) -> usize {
        self.text.chars().count()
    }
}

/// Non-accumulative per-turn dynamic context. Cleared at every turn boundary; never
/// mutates [`FrozenPrefix`] and never gets appended to the permanent message history.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnOverlay {
    sections: Vec<(String, String)>,
}

impl TurnOverlay {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, kind: impl Into<String>, content: impl Into<String>) {
        self.sections.push((kind.into(), content.into()));
    }

    pub fn clear(&mut self) {
        self.sections.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.sections
            .iter()
            .all(|(_, content)| content.trim().is_empty())
    }

    pub fn len(&self) -> usize {
        self.sections.len()
    }

    /// Deterministic rendering (insertion order, blank sections skipped).
    pub fn render(&self) -> String {
        let mut out = String::new();
        for (kind, content) in &self.sections {
            if content.trim().is_empty() {
                continue;
            }
            if !out.is_empty() {
                out.push('\n');
            }
            out.push('[');
            out.push_str(kind);
            out.push_str("]\n");
            out.push_str(content);
        }
        out
    }
}

/// Frozen prefix + turn overlay. `verify_prefix` never rewrites the baseline.
#[derive(Debug, Clone)]
pub struct ContextAssembler {
    frozen: Option<FrozenPrefix>,
    overlay: TurnOverlay,
}

impl ContextAssembler {
    /// Start with an explicit baseline.
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            frozen: Some(FrozenPrefix::new(prefix)),
            overlay: TurnOverlay::new(),
        }
    }

    /// Start without a baseline; the first `verify_prefix` call freezes it.
    pub fn unfrozen() -> Self {
        Self {
            frozen: None,
            overlay: TurnOverlay::new(),
        }
    }

    /// Freeze (or re-freeze explicitly at process start) the baseline.
    pub fn freeze(&mut self, prefix: impl Into<String>) -> u64 {
        let frozen = FrozenPrefix::new(prefix);
        let fingerprint = frozen.fingerprint();
        self.frozen = Some(frozen);
        fingerprint
    }

    pub fn frozen(&self) -> Option<&FrozenPrefix> {
        self.frozen.as_ref()
    }

    pub fn fingerprint(&self) -> Option<u64> {
        self.frozen.as_ref().map(FrozenPrefix::fingerprint)
    }

    /// Clear the overlay at the turn boundary (non-accumulative rule).
    pub fn begin_turn(&mut self) {
        self.overlay.clear();
    }

    pub fn overlay_mut(&mut self) -> &mut TurnOverlay {
        &mut self.overlay
    }

    pub fn overlay(&self) -> &TurnOverlay {
        &self.overlay
    }

    pub fn render_overlay(&self) -> String {
        self.overlay.render()
    }

    /// Compare `observed` with the frozen baseline.
    ///
    /// Lazy freeze: if no baseline exists yet, `observed` becomes it (returns `Frozen`).
    /// The baseline is never silently updated after that; drift is reported up.
    pub fn prefix_check(&mut self, observed: &str) -> PrefixCheck {
        match &self.frozen {
            None => {
                self.frozen = Some(FrozenPrefix::new(observed));
                PrefixCheck::Frozen
            }
            Some(frozen) if frozen.text == observed => PrefixCheck::Stable,
            Some(frozen) => PrefixCheck::Drifted {
                expected: frozen.fingerprint,
                actual: fnv1a_64(observed.as_bytes()),
            },
        }
    }

    /// `true` when the prefix is stable (or was just frozen).
    pub fn verify_prefix(&mut self, observed: &str) -> bool {
        !matches!(
            self.prefix_check(observed),
            PrefixCheck::Drifted { .. }
        )
    }
}
