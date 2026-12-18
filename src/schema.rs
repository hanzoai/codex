//! `--output-schema` JSON Schema validation and bounded Hanzo retry/recovery policy.
//!
//! Carries forward the bounded recovery policy from `hanzoai/codex` PR #17:
//! when `--output-schema` is active, BOTH the initial `slow_down` recovery wait
//! AND the post-retry Hanzo recovery fallback wait are strictly bounded by
//! `allow_unbounded_slow_down` so deterministic upstream 5xx/408 rejections of
//! incompatible `json_schema` constraints fail cleanly instead of looping forever.

use std::fmt;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

/// Default maximum slow-down recovery waits permitted when `--output-schema` is active.
pub const DEFAULT_SCHEMA_MAX_SLOW_DOWN_WAITS: u64 = 2;

/// Default bounded schema validation retry attempts when model text fails JSON Schema validation.
pub const DEFAULT_SCHEMA_VALIDATION_RETRIES: u32 = 2;

const SLOW_DOWN_BASE_DELAY: Duration = Duration::from_secs(1);
const MAX_SLOW_DOWN_DELAY: Duration = Duration::from_secs(60);

/// Error returned when loading or validating an `--output-schema` payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaValidationError {
    pub message: String,
    pub violations: Vec<String>,
}

impl SchemaValidationError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            violations: Vec::new(),
        }
    }

    pub fn with_violations(message: impl Into<String>, violations: Vec<String>) -> Self {
        Self {
            message: message.into(),
            violations,
        }
    }
}

impl fmt::Display for SchemaValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.violations.is_empty() {
            f.write_str(&self.message)
        } else {
            write!(f, "{}: {}", self.message, self.violations.join("; "))
        }
    }
}

impl std::error::Error for SchemaValidationError {}

/// Loads and parses a JSON Schema document from disk, returning a structured error
/// suitable for pre-flight JSONL error emission.
pub fn load_output_schema(path: &Path) -> Result<Value, SchemaValidationError> {
    let raw = std::fs::read_to_string(path).map_err(|err| {
        SchemaValidationError::new(format!(
            "Failed to read output schema file {}: {err}",
            path.display()
        ))
    })?;
    let value: Value = serde_json::from_str(&raw).map_err(|err| {
        SchemaValidationError::new(format!(
            "Output schema file {} is not valid JSON: {err}",
            path.display()
        ))
    })?;
    if !value.is_object() {
        return Err(SchemaValidationError::new(format!(
            "Output schema file {} must be a JSON object",
            path.display()
        )));
    }
    Ok(value)
}

/// Compiled JSON Schema validator for `--output-schema` final responses.
pub struct OutputSchemaValidator {
    raw: Value,
    compiled: jsonschema::Validator,
}

impl fmt::Debug for OutputSchemaValidator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutputSchemaValidator")
            .field("raw", &self.raw)
            .finish()
    }
}

impl OutputSchemaValidator {
    /// Compiles a JSON Schema object.
    pub fn compile(schema: Value) -> Result<Self, SchemaValidationError> {
        if !schema.is_object() {
            return Err(SchemaValidationError::new(
                "Output schema must be a JSON object",
            ));
        }
        let compiled = jsonschema::validator_for(&schema).map_err(|err| {
            SchemaValidationError::new(format!("Invalid output JSON Schema: {err}"))
        })?;
        Ok(Self {
            raw: schema,
            compiled,
        })
    }

    /// Loads and compiles a JSON Schema file from disk.
    pub fn from_file(path: &Path) -> Result<Self, SchemaValidationError> {
        let schema = load_output_schema(path)?;
        Self::compile(schema)
    }

    /// Returns the underlying JSON Schema definition.
    pub fn schema(&self) -> &Value {
        &self.raw
    }

    /// Validates an already-parsed JSON value against the schema.
    pub fn validate_value(&self, instance: &Value) -> Result<(), SchemaValidationError> {
        let violations: Vec<String> = self
            .compiled
            .iter_errors(instance)
            .map(|e| e.to_string())
            .collect();
        if violations.is_empty() {
            Ok(())
        } else {
            Err(SchemaValidationError::with_violations(
                "Output does not match --output-schema",
                violations,
            ))
        }
    }

    /// Parses and validates an assistant response string (handling optional Markdown
    /// ```json ... ``` fences) against the schema, returning the validated JSON value.
    pub fn validate_text(&self, text: &str) -> Result<Value, SchemaValidationError> {
        let candidate = strip_json_fence(text);
        let parsed: Value = serde_json::from_str(candidate).map_err(|err| {
            SchemaValidationError::new(format!(
                "Assistant output is not valid JSON for --output-schema: {err}"
            ))
        })?;
        self.validate_value(&parsed)?;
        Ok(parsed)
    }
}

fn strip_json_fence(text: &str) -> &str {
    let trimmed = text.trim();
    let rest = if let Some(after) = trimmed.strip_prefix("```json") {
        after
    } else if let Some(after) = trimmed.strip_prefix("```JSON") {
        after
    } else if let Some(after) = trimmed.strip_prefix("```") {
        after
    } else {
        return trimmed;
    };
    let body = rest.trim_start_matches(['\r', '\n']);
    body.strip_suffix("```").unwrap_or(body).trim()
}

/// Reason a turn is waiting before retrying a Hanzo gateway request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryReason {
    RateLimit,
    ServerCapacity,
    ServerRecovery,
}

impl RecoveryReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            RecoveryReason::RateLimit => "waiting for rate limit",
            RecoveryReason::ServerCapacity => "waiting for server capacity",
            RecoveryReason::ServerRecovery => "waiting for server recovery",
        }
    }
}

/// Classification of an upstream stream/response failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryErrorKind {
    RateLimitExceeded,
    RetryLimit { status: u16 },
    UnexpectedStatus { status: u16 },
    ServerOverloaded,
    PolicyCapacityUnavailable,
    TransientStreamError,
    Fatal,
}

impl RetryErrorKind {
    fn is_retryable(self) -> bool {
        !matches!(self, RetryErrorKind::Fatal)
    }
}

/// Decision returned by [`RetryPolicy::on_stream_error`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetryDecision {
    /// Wait for upstream recovery (emits `turn.waiting`, does not count as an error).
    WaitForRecovery {
        reason: RecoveryReason,
        waits: u64,
        delay_ceiling: Duration,
    },
    /// Standard bounded stream reconnect attempt (`attempt / max_retries`).
    RetryStream { attempt: u64, max_retries: u64 },
    /// Retry budget exhausted or terminal error: abort the turn cleanly.
    Abort,
}

/// Mutable retry & wait counters tracked across one sampling step.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RetryState {
    pub retries: u64,
    pub waits: u64,
    pub schema_validation_attempts: u32,
}

/// Bounded retry & recovery policy for Hanzo gateway turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Maximum standard stream reconnect attempts before falling back or aborting.
    pub max_retries: u64,
    /// True when the turn is sampling against Hanzo's gateway (`hanzo` / `hanzocode`).
    pub hanzo_sampling: bool,
    /// True when `--output-schema` is active on this turn.
    pub has_output_schema: bool,
    /// Maximum slow-down/recovery waits permitted while `has_output_schema` is true.
    pub max_schema_slow_down_waits: u64,
    /// Maximum schema-conformance repair attempts after a JSON validation failure.
    pub max_schema_validation_retries: u32,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 5,
            hanzo_sampling: true,
            has_output_schema: false,
            max_schema_slow_down_waits: DEFAULT_SCHEMA_MAX_SLOW_DOWN_WAITS,
            max_schema_validation_retries: DEFAULT_SCHEMA_VALIDATION_RETRIES,
        }
    }
}

impl RetryPolicy {
    /// Constructs a retry policy for a Hanzo turn with or without `--output-schema`.
    pub fn for_hanzo(has_output_schema: bool) -> Self {
        Self {
            has_output_schema,
            ..Self::default()
        }
    }

    /// Whether unbounded slow-down / server-recovery waiting is allowed on the current error.
    ///
    /// Mirrors `hanzoai/codex` PR #17: when `--output-schema` is active, recovery waits are
    /// capped at `max_schema_slow_down_waits` (default 2) on BOTH the initial `slow_down`
    /// branch AND the post-retry `hanzo_sampling` fallback branch.
    pub fn allow_unbounded_slow_down(&self, state: &RetryState) -> bool {
        !self.has_output_schema || state.waits < self.max_schema_slow_down_waits
    }

    /// Evaluates the next retry action for an upstream stream error.
    pub fn on_stream_error(&self, state: &mut RetryState, err: RetryErrorKind) -> RetryDecision {
        let allow_unbounded = self.allow_unbounded_slow_down(state);

        if allow_unbounded {
            if let Some(reason) = slow_down_reason(err, self.hanzo_sampling) {
                state.waits = state.waits.saturating_add(1);
                return RetryDecision::WaitForRecovery {
                    reason,
                    waits: state.waits,
                    delay_ceiling: slow_down_ceiling(state.waits),
                };
            }
        }

        if !err.is_retryable() {
            return RetryDecision::Abort;
        }

        if state.retries < self.max_retries {
            state.retries = state.retries.saturating_add(1);
            return RetryDecision::RetryStream {
                attempt: state.retries,
                max_retries: self.max_retries,
            };
        }

        // PR #17 guard: post-retry Hanzo recovery fallback MUST also be gated by
        // `allow_unbounded_slow_down` so `--output-schema` never loops forever on 5xx.
        if self.hanzo_sampling && allow_unbounded {
            state.waits = state.waits.saturating_add(1);
            return RetryDecision::WaitForRecovery {
                reason: RecoveryReason::ServerRecovery,
                waits: state.waits,
                delay_ceiling: slow_down_ceiling(state.waits),
            };
        }

        RetryDecision::Abort
    }

    /// Records a schema validation failure and reports whether another bounded repair
    /// attempt is allowed.
    pub fn can_retry_schema_validation(&self, state: &mut RetryState) -> bool {
        if state.schema_validation_attempts < self.max_schema_validation_retries {
            state.schema_validation_attempts += 1;
            true
        } else {
            false
        }
    }
}

fn slow_down_reason(err: RetryErrorKind, hanzo_sampling: bool) -> Option<RecoveryReason> {
    match err {
        RetryErrorKind::RateLimitExceeded => Some(RecoveryReason::RateLimit),
        RetryErrorKind::RetryLimit { status } => match status {
            429 => Some(RecoveryReason::RateLimit),
            502 | 503 | 520..=529 => Some(RecoveryReason::ServerCapacity),
            408 | 500 | 504 if hanzo_sampling => Some(RecoveryReason::ServerRecovery),
            _ => None,
        },
        RetryErrorKind::UnexpectedStatus { status } => match status {
            429 => Some(RecoveryReason::RateLimit),
            502 | 503 | 520..=529 => Some(RecoveryReason::ServerCapacity),
            _ => None,
        },
        RetryErrorKind::ServerOverloaded | RetryErrorKind::PolicyCapacityUnavailable => {
            Some(RecoveryReason::ServerCapacity)
        }
        RetryErrorKind::TransientStreamError | RetryErrorKind::Fatal => None,
    }
}

/// Deterministic ceiling for the `wait`-th recovery backoff: `min(60s, 1s * 2^(wait - 1))`.
pub fn slow_down_ceiling(wait: u64) -> Duration {
    let doublings = u32::try_from(wait.saturating_sub(1))
        .unwrap_or(u32::MAX)
        .min(16);
    SLOW_DOWN_BASE_DELAY
        .saturating_mul(1 << doublings)
        .min(MAX_SLOW_DOWN_DELAY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_valid_and_fenced_json_against_schema() {
        let schema = json!({
            "type": "object",
            "properties": {
                "status": { "type": "string", "enum": ["ok", "fail"] },
                "count": { "type": "integer", "minimum": 0 }
            },
            "required": ["status", "count"],
            "additionalProperties": false
        });
        let validator = OutputSchemaValidator::compile(schema).expect("compile");

        let ok = validator
            .validate_text(r#"{"status":"ok","count":3}"#)
            .expect("valid json");
        assert_eq!(ok["count"], 3);

        let fenced = validator
            .validate_text("```json\n{\"status\":\"fail\",\"count\":0}\n```")
            .expect("valid fenced json");
        assert_eq!(fenced["status"], "fail");

        let bad = validator
            .validate_text(r#"{"status":"maybe","count":-1}"#)
            .expect_err("schema violation");
        assert!(!bad.violations.is_empty());
    }

    #[test]
    fn load_output_schema_reports_missing_and_invalid_files() {
        let missing = load_output_schema(Path::new("/nonexistent/schema.json"))
            .expect_err("missing file must error");
        assert!(missing.message.contains("Failed to read output schema"));

        let dir = tempfile::tempdir().expect("tempdir");
        let bad_file = dir.path().join("bad.json");
        std::fs::write(&bad_file, "{not json").unwrap();
        let bad = load_output_schema(&bad_file).expect_err("invalid json");
        assert!(bad.message.contains("not valid JSON"));

        let array_file = dir.path().join("arr.json");
        std::fs::write(&array_file, "[1, 2, 3]").unwrap();
        let non_obj = load_output_schema(&array_file).expect_err("must be object");
        assert!(non_obj.message.contains("must be a JSON object"));
    }

    /// PR #17 regression test 1: `--output-schema` bounds post-retry Hanzo recovery waits
    /// on deterministic upstream 500 `UnexpectedStatus`.
    #[test]
    fn output_schema_bounds_hanzo_post_retry_recovery_waits() {
        let policy = RetryPolicy {
            max_retries: 2,
            hanzo_sampling: true,
            has_output_schema: true,
            max_schema_slow_down_waits: 2,
            max_schema_validation_retries: 2,
        };
        let mut state = RetryState::default();
        let err = RetryErrorKind::UnexpectedStatus { status: 500 };

        // 2 bounded stream retries
        assert_eq!(
            policy.on_stream_error(&mut state, err),
            RetryDecision::RetryStream {
                attempt: 1,
                max_retries: 2
            }
        );
        assert_eq!(
            policy.on_stream_error(&mut state, err),
            RetryDecision::RetryStream {
                attempt: 2,
                max_retries: 2
            }
        );
        // 2 bounded post-retry recovery waits
        assert!(matches!(
            policy.on_stream_error(&mut state, err),
            RetryDecision::WaitForRecovery {
                reason: RecoveryReason::ServerRecovery,
                waits: 1,
                ..
            }
        ));
        assert!(matches!(
            policy.on_stream_error(&mut state, err),
            RetryDecision::WaitForRecovery {
                reason: RecoveryReason::ServerRecovery,
                waits: 2,
                ..
            }
        ));
        // Next error MUST abort cleanly rather than looping forever!
        assert_eq!(
            policy.on_stream_error(&mut state, err),
            RetryDecision::Abort
        );
    }

    /// PR #17 regression test 2: `--output-schema` bounds `slow_down` waits on `RetryLimit(500)`.
    #[test]
    fn output_schema_bounds_hanzo_slow_down_waits_on_retry_limit() {
        let policy = RetryPolicy {
            max_retries: 1,
            hanzo_sampling: true,
            has_output_schema: true,
            max_schema_slow_down_waits: 2,
            max_schema_validation_retries: 2,
        };
        let mut state = RetryState::default();
        let err = RetryErrorKind::RetryLimit { status: 500 };

        // 2 bounded slow_down waits
        assert!(matches!(
            policy.on_stream_error(&mut state, err),
            RetryDecision::WaitForRecovery { waits: 1, .. }
        ));
        assert!(matches!(
            policy.on_stream_error(&mut state, err),
            RetryDecision::WaitForRecovery { waits: 2, .. }
        ));
        // 1 bounded stream retry
        assert_eq!(
            policy.on_stream_error(&mut state, err),
            RetryDecision::RetryStream {
                attempt: 1,
                max_retries: 1
            }
        );
        // Post-retry fallback is gated by the same wait cap -> Abort!
        assert_eq!(
            policy.on_stream_error(&mut state, err),
            RetryDecision::Abort
        );
    }

    /// PR #17 regression test 3: normal Hanzo sampling without `--output-schema` keeps
    /// waiting for upstream server recovery.
    #[test]
    fn hanzo_sampling_without_output_schema_continues_recovery_wait() {
        let policy = RetryPolicy {
            max_retries: 1,
            hanzo_sampling: true,
            has_output_schema: false,
            max_schema_slow_down_waits: 2,
            max_schema_validation_retries: 2,
        };
        let mut state = RetryState::default();
        let err = RetryErrorKind::UnexpectedStatus { status: 500 };

        assert_eq!(
            policy.on_stream_error(&mut state, err),
            RetryDecision::RetryStream {
                attempt: 1,
                max_retries: 1
            }
        );
        for expected_wait in 1..=5 {
            assert!(matches!(
                policy.on_stream_error(&mut state, err),
                RetryDecision::WaitForRecovery {
                    reason: RecoveryReason::ServerRecovery,
                    waits,
                    ..
                } if waits == expected_wait
            ));
        }
    }

    #[test]
    fn schema_validation_retry_budget_is_bounded() {
        let policy = RetryPolicy::for_hanzo(true);
        let mut state = RetryState::default();
        assert!(policy.can_retry_schema_validation(&mut state));
        assert!(policy.can_retry_schema_validation(&mut state));
        assert!(!policy.can_retry_schema_validation(&mut state));
    }
}
