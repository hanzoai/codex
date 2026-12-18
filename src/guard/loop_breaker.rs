//! Repeated identical tool-step recovery and loop circuit breaker.
//!
//! Carries forward `hanzoai/codex` PR #14: two consecutive tool steps with the same
//! calls (name, namespace, arguments — never call id) and the same normalized results
//! (ignoring per-run `Chunk ID:` and `Wall time:` headers) receive ONE recovery
//! instruction (`RECOVERY_INSTRUCTION`). If the loop persists, the breaker halts the
//! turn with [`REPEATED_TOOL_CYCLE_MARK`]. The one-shot reminder budget is preserved
//! across history compaction (`reset`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Marker prefix emitted when a repeated tool-use cycle halts a turn.
/// Downstream supervisors (such as `hanzoai/cloud` `apps/coding/loop.go`) match this marker.
pub const REPEATED_TOOL_CYCLE_MARK: &str =
    "repeated identical tool-use cycle detected; refusing to continue after duplicate tool calls:";

/// One-shot course-correction instruction injected into the conversation on first repeat.
pub const RECOVERY_INSTRUCTION: &str =
    "The last two tool steps made the same calls and returned the same results. \
     Use the results already in the conversation and continue the task with a different next action.";

/// One tool call recorded in a step, excluding transient call IDs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallRecord {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    pub arguments: Value,
}

impl ToolCallRecord {
    pub fn new(name: impl Into<String>, namespace: Option<String>, arguments: Value) -> Self {
        Self {
            name: name.into(),
            namespace,
            arguments,
        }
    }
}

/// One step's tool calls and normalized outputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolStep {
    pub calls: Vec<ToolCallRecord>,
    pub results: Vec<String>,
}

impl ToolStep {
    pub fn new(calls: Vec<ToolCallRecord>, raw_results: Vec<String>) -> Self {
        let results = raw_results.iter().map(|r| steady_output(r)).collect();
        Self { calls, results }
    }

    pub fn is_empty(&self) -> bool {
        self.calls.is_empty() || self.results.is_empty()
    }
}

/// Action returned by [`ToolLoopBreaker::observe`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoopAction {
    /// No repeat detected; continue normally.
    Continue,
    /// First repeat detected; inject this developer/system reminder once.
    Remind(&'static str),
    /// Loop persisted after reminder; halt the turn with this error message.
    Halt { message: String },
}

/// Tracks consecutive tool steps within a turn and breaks identical retry loops.
#[derive(Debug, Default, Clone)]
pub struct ToolLoopBreaker {
    previous: Option<ToolStep>,
    reminded: bool,
}

impl ToolLoopBreaker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Observe one completed step. An empty step (no tool calls) clears `previous`.
    pub fn observe(&mut self, step: ToolStep) -> LoopAction {
        if step.is_empty() {
            self.previous = None;
            return LoopAction::Continue;
        }
        if self.previous.as_ref() == Some(&step) {
            if !self.reminded {
                self.reminded = true;
                return LoopAction::Remind(RECOVERY_INSTRUCTION);
            }
            let serialized_calls = step
                .calls
                .iter()
                .map(|c| serde_json::to_string(c).unwrap_or_default())
                .collect::<Vec<_>>()
                .join(", ");
            return LoopAction::Halt {
                message: format!("{REPEATED_TOOL_CYCLE_MARK} {serialized_calls}"),
            };
        }
        self.previous = Some(step);
        LoopAction::Continue
    }

    /// Call when a new user message arrives or history is compacted.
    /// Clears the previous step while preserving the turn's bounded one-shot reminder budget.
    pub fn reset_step_window(&mut self) {
        self.previous = None;
    }

    /// Whether the one-shot recovery reminder has already been used in this turn.
    pub fn has_reminded(&self) -> bool {
        self.reminded
    }
}

/// Strips volatile `Chunk ID:` and `Wall time:` header lines from exec output envelopes
/// while preserving the `Output:` payload verbatim.
pub fn steady_output(text: &str) -> String {
    let Some((header, output)) = text.split_once("Output:") else {
        return text.to_string();
    };
    let normalized_header = header
        .lines()
        .filter(|line| !line.starts_with("Chunk ID: ") && !line.starts_with("Wall time: "))
        .collect::<Vec<_>>()
        .join("\n");
    format!("{normalized_header}\nOutput:{output}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read_step(chunk_id: &str, wall_time: &str) -> ToolStep {
        ToolStep::new(
            vec![ToolCallRecord::new(
                "exec_command",
                None,
                json!({ "cmd": "cat src/ensoRing.ts" }),
            )],
            vec![format!(
                "Chunk ID: {chunk_id}\nWall time: {wall_time}\nProcess exited with code 0\nOutput:\nexport const ring = 1;\n"
            )],
        )
    }

    #[test]
    fn reminds_once_then_allows_different_next_action() {
        let mut breaker = ToolLoopBreaker::new();
        assert_eq!(
            breaker.observe(read_step("c1", "0.01s")),
            LoopAction::Continue
        );
        assert_eq!(
            breaker.observe(read_step("c2", "0.02s")),
            LoopAction::Remind(RECOVERY_INSTRUCTION)
        );
        assert!(breaker.has_reminded());

        let edit_step = ToolStep::new(
            vec![ToolCallRecord::new(
                "apply_patch",
                None,
                json!({ "path": "src/ensoRing.ts" }),
            )],
            vec!["Success".to_string()],
        );
        assert_eq!(breaker.observe(edit_step), LoopAction::Continue);
    }

    #[test]
    fn halts_when_repeat_persists_after_reminder_even_across_compaction() {
        let mut breaker = ToolLoopBreaker::new();
        assert_eq!(
            breaker.observe(read_step("c1", "0.01s")),
            LoopAction::Continue
        );
        assert_eq!(
            breaker.observe(read_step("c2", "0.02s")),
            LoopAction::Remind(RECOVERY_INSTRUCTION)
        );

        // Compaction resets previous step window, but reminder budget stays spent.
        breaker.reset_step_window();
        assert_eq!(
            breaker.observe(read_step("c3", "0.03s")),
            LoopAction::Continue
        );
        match breaker.observe(read_step("c4", "0.04s")) {
            LoopAction::Halt { message } => {
                assert!(message.starts_with(REPEATED_TOOL_CYCLE_MARK));
                assert!(message.contains("exec_command"));
            }
            other => panic!("expected Halt, got {other:?}"),
        }
    }
}
