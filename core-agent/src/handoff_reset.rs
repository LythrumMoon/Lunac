// core-agent/src/handoff_reset.rs
// Batch V4-2: structured handoff card for high-water context resets.
// Replaces vague prose loss with an exact, deterministic fact card.

pub const HANDOFF_CARD_START: &str = "<structured-handoff>";
pub const HANDOFF_CARD_END: &str = "</structured-handoff>";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HandoffSnapshot {
    pub objective: String,
    pub modified_files: Vec<String>,
    pub verified_commands: Vec<String>,
    pub read_files: Vec<String>,
    pub pending_todos: Vec<String>,
}

impl HandoffSnapshot {
    pub fn is_empty(&self) -> bool {
        self.objective.trim().is_empty()
            && self.modified_files.is_empty()
            && self.verified_commands.is_empty()
            && self.read_files.is_empty()
            && self.pending_todos.is_empty()
    }
}

fn push_section(out: &mut String, title: &str, items: &[String], empty_label: &str) {
    out.push_str(title);
    out.push_str(":\n");
    if items.is_empty() {
        out.push_str("- ");
        out.push_str(empty_label);
        out.push('\n');
        return;
    }
    for item in items {
        let cleaned = item.trim().replace(['\r', '\n'], " ");
        if cleaned.is_empty() {
            continue;
        }
        out.push_str("- ");
        out.push_str(&cleaned);
        out.push('\n');
    }
}

/// Render a crisp deterministic `<structured-handoff>` card preserving exact
/// facts, edited files, verified commands, read files, and pending todos.
pub fn render_handoff_card(snapshot: &HandoffSnapshot) -> String {
    let mut out = String::new();
    out.push_str(HANDOFF_CARD_START);
    out.push('\n');
    let objective = snapshot.objective.trim().replace(['\r', '\n'], " ");
    if objective.is_empty() {
        out.push_str("objective: (none)\n");
    } else {
        out.push_str("objective: ");
        out.push_str(&objective);
        out.push('\n');
    }
    push_section(
        &mut out,
        "modified_files",
        &snapshot.modified_files,
        "(none)",
    );
    push_section(
        &mut out,
        "verified_commands",
        &snapshot.verified_commands,
        "(none)",
    );
    push_section(&mut out, "read_files", &snapshot.read_files, "(none)");
    push_section(
        &mut out,
        "pending_todos",
        &snapshot.pending_todos,
        "(none)",
    );
    out.push_str(HANDOFF_CARD_END);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handoff_reset_card_is_deterministic_and_preserves_exact_facts() {
        let snapshot = HandoffSnapshot {
            objective: "Fix the parser and run tests".to_string(),
            modified_files: vec!["src/lib.rs".to_string(), "src/main.rs".to_string()],
            verified_commands: vec!["cargo check -j 1".to_string()],
            read_files: vec!["README.md".to_string()],
            pending_todos: vec!["add regression test".to_string()],
        };
        let a = render_handoff_card(&snapshot);
        let b = render_handoff_card(&snapshot);
        assert_eq!(a, b, "same snapshot must render identically");
        assert!(a.starts_with(HANDOFF_CARD_START));
        assert!(a.ends_with(HANDOFF_CARD_END));
        for needle in [
            "objective: Fix the parser and run tests",
            "- src/lib.rs",
            "- src/main.rs",
            "- cargo check -j 1",
            "- README.md",
            "- add regression test",
            "modified_files:",
            "verified_commands:",
            "read_files:",
            "pending_todos:",
        ] {
            assert!(a.contains(needle), "missing {needle:?} in card:\n{a}");
        }
    }

    #[test]
    fn handoff_reset_empty_sections_are_explicit_and_sanitized() {
        let snapshot = HandoffSnapshot {
            objective: "line1\nline2".to_string(),
            ..Default::default()
        };
        let card = render_handoff_card(&snapshot);
        assert!(card.contains("objective: line1 line2"));
        assert_eq!(card.matches("(none)").count(), 4);
        assert!(HandoffSnapshot::default().is_empty());
    }
}
