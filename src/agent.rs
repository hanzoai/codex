//! [`CodexCodingAgent`] builder and runtime facade built directly on top of [`hanzo_gen`].
//!
//! Configures and executes coding-agent sessions using `hanzo-gen` (native Hanzo
//! gateway routing, Zen 7 catalog metadata, `--no-tools`, MCP attachment, sandbox
//! policy, structured `--output-schema` validation, bounded retry policy, and Codex
//! `ThreadEvent` JSONL output) with **zero** forked OpenAI binary or runtime.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use hanzo_gen::backend::{Approval, BackendKind};
use hanzo_gen::embedded::{
    run_embedded_turn, EmbeddedAction, EmbeddedTurnRequest, EmbeddedTurnResult, MinimalPolicy,
};
use hanzo_gen::{HarnessProfile, Host, Options, ReasoningEffort, Root};
use serde_json::Value;

use crate::catalog;
use crate::guard::{FileTruncationGuard, ToolLoopBreaker};
use crate::protocol::{
    to_jsonl_line, usage_from_gen, AgentMessageItem, CommandExecutionItem, CommandExecutionStatus,
    ErrorItem, ItemCompletedEvent, McpToolCallItem, McpToolCallItemError, McpToolCallStatus,
    ThreadErrorEvent, ThreadEvent, ThreadItem, ThreadItemDetails, ThreadStartedEvent,
    TurnCompletedEvent, TurnFailedEvent, TurnStartedEvent,
};
use crate::schema::{OutputSchemaValidator, RetryPolicy, SchemaValidationError};

/// Workspace sandbox policy enforced by the agent session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SandboxPolicy {
    /// Strict read-only workspace containment.
    ReadOnly,
    /// Writes allowed inside the active workspace (default).
    #[default]
    WorkspaceWrite,
    /// Unconfined execution (requires deliberate opt-in).
    DangerFullAccess,
}

impl SandboxPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            SandboxPolicy::ReadOnly => "read-only",
            SandboxPolicy::WorkspaceWrite => "workspace-write",
            SandboxPolicy::DangerFullAccess => "danger-full-access",
        }
    }

    pub const fn is_read_only(self) -> bool {
        matches!(self, SandboxPolicy::ReadOnly)
    }
}

/// Output of one [`CodexCodingAgent::run_turn`] execution on top of `hanzo-gen`.
#[derive(Debug, Clone)]
pub struct TurnOutcome {
    /// Raw embedded turn result returned by `hanzo-gen`.
    pub result: EmbeddedTurnResult,
    /// Codex-compatible `ThreadEvent` stream synthesized from the turn.
    pub events: Vec<ThreadEvent>,
    /// Validated structured JSON payload when `--output-schema` was configured.
    pub structured_output: Option<Value>,
}

impl TurnOutcome {
    /// Encodes all events in this turn into Codex-compatible JSONL lines.
    pub fn to_jsonl(&self) -> Result<Vec<String>> {
        self.events
            .iter()
            .map(|ev| to_jsonl_line(ev).map_err(Into::into))
            .collect()
    }
}

/// Builder for [`CodexCodingAgent`].
#[derive(Debug, Clone)]
pub struct CodexCodingAgentBuilder {
    model: String,
    cwd: Option<PathBuf>,
    root: Option<Root>,
    backend: BackendKind,
    mcp: bool,
    project_mcp: bool,
    no_tools: bool,
    output_schema_path: Option<PathBuf>,
    output_schema_inline: Option<Value>,
    sandbox: SandboxPolicy,
    approval: Approval,
    effort: Option<ReasoningEffort>,
    profile: HarnessProfile,
    link: bool,
    no_link: bool,
    cloud: bool,
    brand: String,
    resume: Option<String>,
    instructions: Option<String>,
    minimal_policy: Option<MinimalPolicy>,
    passthrough: Vec<String>,
}

impl Default for CodexCodingAgentBuilder {
    fn default() -> Self {
        Self {
            model: catalog::DEFAULT_MODEL.to_string(),
            cwd: None,
            root: None,
            backend: BackendKind::Dev,
            mcp: true,
            project_mcp: false,
            no_tools: false,
            output_schema_path: None,
            output_schema_inline: None,
            sandbox: SandboxPolicy::WorkspaceWrite,
            approval: Approval::Auto,
            effort: None,
            profile: HarnessProfile::Structured,
            link: false,
            no_link: false,
            cloud: true,
            brand: hanzo_gen::host::BRAND.to_string(),
            resume: None,
            instructions: None,
            minimal_policy: None,
            passthrough: Vec::new(),
        }
    }
}

impl CodexCodingAgentBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the target model slug (e.g. `"enso-auto"`, `"zen7-coder"`, `"zen7"`).
    pub fn model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
    }

    /// Sets the working directory for the coding session.
    pub fn cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    /// Sets the [`hanzo_gen::Root`] directory holding settings, kits, and session records.
    pub fn root(mut self, root: Root) -> Self {
        self.root = Some(root);
        self
    }

    /// Selects the underlying `hanzo-gen` backend (defaults to `BackendKind::Dev`).
    pub fn backend(mut self, backend: BackendKind) -> Self {
        self.backend = backend;
        self
    }

    /// Enables or disables `hanzo-mcp` attachment (always disabled when `no_tools(true)`).
    pub fn mcp(mut self, enabled: bool) -> Self {
        self.mcp = enabled;
        self
    }

    /// Enables or disables loading trusted repo-local `.mcp.json` servers.
    pub fn project_mcp(mut self, enabled: bool) -> Self {
        self.project_mcp = enabled;
        self
    }

    /// Disables all model tools (no shell, file, or MCP tools) for pure text/JSON runs.
    pub fn no_tools(mut self, no_tools: bool) -> Self {
        self.no_tools = no_tools;
        if no_tools {
            self.mcp = false;
        }
        self
    }

    /// Attaches a JSON Schema file path for `--output-schema` validation and bounded retries.
    pub fn output_schema_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.output_schema_path = Some(path.into());
        self
    }

    /// Attaches an inline JSON Schema object for `--output-schema` validation and bounded retries.
    pub fn output_schema_value(mut self, schema: Value) -> Self {
        self.output_schema_inline = Some(schema);
        self
    }

    /// Sets the workspace sandbox policy.
    pub fn sandbox(mut self, sandbox: SandboxPolicy) -> Self {
        self.sandbox = sandbox;
        self
    }

    /// Sets the approval policy (`Ask`, `Auto`, or `Bypass`).
    pub fn approval(mut self, approval: Approval) -> Self {
        self.approval = approval;
        self
    }

    /// Sets the reasoning effort level.
    pub fn effort(mut self, effort: ReasoningEffort) -> Self {
        self.effort = Some(effort);
        self
    }

    /// Sets the `hanzo-gen` harness profile (`Adaptive`, `Minimal`, `Structured`).
    pub fn profile(mut self, profile: HarnessProfile) -> Self {
        self.profile = profile;
        self
    }

    /// Forces cloud session linking on or off.
    pub fn link(mut self, enabled: bool) -> Self {
        self.link = enabled;
        self.no_link = !enabled;
        self
    }

    /// Routes model calls through Hanzo Cloud (`api.hanzo.ai`).
    pub fn cloud(mut self, enabled: bool) -> Self {
        self.cloud = enabled;
        self
    }

    /// Sets the tenant/brand for IAM auth (`"hanzo"`, `"lux"`, `"zoo"`, etc.).
    pub fn brand(mut self, brand: impl Into<String>) -> Self {
        self.brand = brand.into();
        self
    }

    /// Resumes an existing session ID.
    pub fn resume(mut self, session_id: impl Into<String>) -> Self {
        self.resume = Some(session_id.into());
        self
    }

    /// Appends system/developer instructions to embedded turns.
    pub fn instructions(mut self, instructions: impl Into<String>) -> Self {
        self.instructions = Some(instructions.into());
        self
    }

    /// Sets an optional minimal-harness policy override.
    pub fn minimal_policy(mut self, policy: MinimalPolicy) -> Self {
        self.minimal_policy = Some(policy);
        self
    }

    /// Appends passthrough arguments forwarded to the underlying `hanzo-gen` runner.
    pub fn passthrough(mut self, args: Vec<String>) -> Self {
        self.passthrough = args;
        self
    }

    /// Validates configuration (including compiling `--output-schema` if provided) and builds
    /// a [`CodexCodingAgent`].
    pub fn build(self) -> Result<CodexCodingAgent> {
        let validator = match (&self.output_schema_inline, &self.output_schema_path) {
            (Some(val), _) => Some(OutputSchemaValidator::compile(val.clone())?),
            (None, Some(path)) => Some(OutputSchemaValidator::from_file(path)?),
            (None, None) => None,
        };

        let cwd = match self.cwd {
            Some(dir) => dir,
            None => std::env::current_dir()?,
        };
        let root = match self.root {
            Some(r) => r,
            None => Root::user().unwrap_or_else(|| Root::at(std::env::temp_dir().join("hanzo"))),
        };
        let has_output_schema = validator.is_some();

        Ok(CodexCodingAgent {
            model: self.model,
            cwd,
            root,
            backend: self.backend,
            mcp: self.mcp && !self.no_tools,
            project_mcp: self.project_mcp && !self.no_tools,
            no_tools: self.no_tools,
            output_schema_path: self.output_schema_path,
            validator,
            retry_policy: RetryPolicy::for_hanzo(has_output_schema),
            sandbox: self.sandbox,
            approval: self.approval,
            effort: self.effort,
            profile: self.profile,
            link: self.link,
            no_link: self.no_link,
            cloud: self.cloud,
            brand: self.brand,
            resume: self.resume,
            instructions: self.instructions,
            minimal_policy: self.minimal_policy,
            passthrough: self.passthrough,
            file_guard: FileTruncationGuard::new(),
        })
    }
}

/// Library-only coding-agent facade layered directly on top of [`hanzo_gen`].
#[derive(Debug)]
pub struct CodexCodingAgent {
    model: String,
    cwd: PathBuf,
    root: Root,
    backend: BackendKind,
    mcp: bool,
    project_mcp: bool,
    no_tools: bool,
    output_schema_path: Option<PathBuf>,
    validator: Option<OutputSchemaValidator>,
    retry_policy: RetryPolicy,
    sandbox: SandboxPolicy,
    approval: Approval,
    effort: Option<ReasoningEffort>,
    profile: HarnessProfile,
    link: bool,
    no_link: bool,
    cloud: bool,
    brand: String,
    resume: Option<String>,
    instructions: Option<String>,
    minimal_policy: Option<MinimalPolicy>,
    passthrough: Vec<String>,
    file_guard: FileTruncationGuard,
}

impl CodexCodingAgent {
    pub fn builder() -> CodexCodingAgentBuilder {
        CodexCodingAgentBuilder::new()
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    /// Catalog metadata for the configured model slug, if listed in [`catalog::MODELS`].
    pub fn catalog_model(&self) -> Option<&'static catalog::Model> {
        catalog::find(&self.model)
    }

    /// Effective context window for the configured model (1M for Zen 7 / Enso).
    pub fn context_window(&self) -> u64 {
        catalog::context_window(&self.model)
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn root(&self) -> &Root {
        &self.root
    }

    pub fn no_tools(&self) -> bool {
        self.no_tools
    }

    pub fn mcp_enabled(&self) -> bool {
        self.mcp
    }

    pub fn sandbox(&self) -> SandboxPolicy {
        self.sandbox
    }

    /// Bounded retry & recovery policy (automatically caps waits when `--output-schema` is active).
    pub fn retry_policy(&self) -> RetryPolicy {
        self.retry_policy
    }

    /// Returns the per-agent file-truncation & `.bak` loop guard.
    pub fn file_guard(&self) -> &FileTruncationGuard {
        &self.file_guard
    }

    /// Creates a fresh per-turn repeated-tool-step loop breaker.
    pub fn new_loop_breaker(&self) -> ToolLoopBreaker {
        ToolLoopBreaker::new()
    }

    /// Validates assistant text against the configured `--output-schema`, if any.
    pub fn validate_output(&self, text: &str) -> Result<Option<Value>, SchemaValidationError> {
        match &self.validator {
            Some(v) => v.validate_text(text).map(Some),
            None => Ok(None),
        }
    }

    /// Builds [`hanzo_gen::Options`] to launch a full `hanzo-gen` session.
    pub fn to_gen_options(&self, task: Option<String>) -> Options {
        Options {
            backend: self.backend,
            link: self.link,
            no_link: self.no_link,
            cloud: self.cloud,
            mcp: self.mcp && !self.no_tools,
            no_tools: self.no_tools,
            output_schema: self.output_schema_path.clone(),
            project_mcp: self.project_mcp && !self.no_tools,
            ask: self.approval == Approval::Ask,
            no_sandbox: self.sandbox == SandboxPolicy::DangerFullAccess
                || self.approval == Approval::Bypass,
            resume: self.resume.clone(),
            brand: self.brand.clone(),
            theme: None,
            model: Some(self.model.clone()),
            learn: false,
            effort: self.effort,
            profile: Some(self.profile),
            task,
            passthrough: self.passthrough.clone(),
            root: self.root.clone(),
        }
    }

    /// Builds an in-process [`hanzo_gen::embedded::EmbeddedTurnRequest`] for `prompt`.
    pub fn to_embedded_request(&self, prompt: impl Into<String>) -> EmbeddedTurnRequest {
        let mut req = EmbeddedTurnRequest::new(self.root.clone(), self.cwd.clone(), prompt);
        req.backend = Some(self.backend);
        req.model = Some(self.model.clone());
        req.effort = self.effort.map(|e| e.as_str().to_string());
        req.instructions = self.instructions.clone();
        req.resume_backend_session = self.resume.clone();
        req.mcp = self.mcp && !self.no_tools;
        req.profile = self.profile;
        req.sandbox = Some(self.sandbox.as_str().to_string());
        req.read_only = self.sandbox.is_read_only();
        req.approval = self.approval;
        req.minimal_policy = self.minimal_policy.clone();
        req
    }

    /// Runs a session via [`hanzo_gen::run`].
    pub async fn run(&self, host: Arc<dyn Host>, task: Option<String>) -> Result<()> {
        hanzo_gen::run(host, self.to_gen_options(task)).await
    }

    /// Executes a supervised in-process coding turn via [`hanzo_gen::embedded::run_embedded_turn`],
    /// validates structured output if `--output-schema` is configured, and synthesizes a
    /// Codex-compatible [`ThreadEvent`] stream.
    pub async fn run_turn(
        &self,
        host: Arc<dyn Host>,
        prompt: impl Into<String>,
    ) -> Result<TurnOutcome> {
        let req = self.to_embedded_request(prompt);
        let result = run_embedded_turn(host, req).await?;
        let structured_output = match (&self.validator, result.text.as_deref()) {
            (Some(validator), Some(text)) if result.ok => Some(validator.validate_text(text)?),
            (Some(_), None) if result.ok => {
                return Err(SchemaValidationError::new(
                    "Turn completed without assistant text to validate against --output-schema",
                )
                .into());
            }
            _ => None,
        };
        let events = events_from_embedded_result(&result);
        Ok(TurnOutcome {
            result,
            events,
            structured_output,
        })
    }
}

/// Converts a [`hanzo_gen::embedded::EmbeddedTurnResult`] into a Codex-compatible
/// [`ThreadEvent`] sequence (`thread.started`, `turn.started`, `item.completed`*,
/// `turn.completed` with served `model` or `turn.failed`).
pub fn events_from_embedded_result(result: &EmbeddedTurnResult) -> Vec<ThreadEvent> {
    let mut events = Vec::new();
    if let Some(sid) = result
        .backend_session_id
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        events.push(ThreadEvent::ThreadStarted(ThreadStartedEvent {
            thread_id: sid.to_string(),
        }));
    }
    events.push(ThreadEvent::TurnStarted(TurnStartedEvent::default()));

    let mut seq = 0usize;
    for action in &result.actions {
        seq += 1;
        if let Some(ev) = action_to_thread_event(action, &format!("item_{seq}")) {
            events.push(ev);
        }
    }

    if let Some(text) = result.text.as_deref().filter(|t| !t.trim().is_empty()) {
        seq += 1;
        events.push(ThreadEvent::ItemCompleted(ItemCompletedEvent {
            item: ThreadItem {
                id: format!("item_{seq}"),
                details: ThreadItemDetails::AgentMessage(AgentMessageItem {
                    text: text.to_string(),
                }),
            },
        }));
    }

    if result.ok {
        let served_model = result
            .usage
            .served_model
            .clone()
            .or_else(|| (!result.model.trim().is_empty()).then(|| result.model.clone()));
        events.push(ThreadEvent::TurnCompleted(TurnCompletedEvent {
            model: served_model,
            usage: usage_from_gen(&result.usage),
        }));
    } else {
        let message = result
            .error
            .clone()
            .unwrap_or_else(|| format!("turn ended with status {}", result.status));
        events.push(ThreadEvent::TurnFailed(TurnFailedEvent {
            error: ThreadErrorEvent { message },
        }));
    }

    events
}

fn action_to_thread_event(action: &EmbeddedAction, id: &str) -> Option<ThreadEvent> {
    match action.kind.as_str() {
        "tool_call" if matches!(action.name.as_str(), "shell" | "Bash" | "exec_command") => {
            Some(ThreadEvent::ItemCompleted(ItemCompletedEvent {
                item: ThreadItem {
                    id: id.to_string(),
                    details: ThreadItemDetails::CommandExecution(CommandExecutionItem {
                        command: action.summary.clone(),
                        aggregated_output: String::new(),
                        exit_code: if action.failed { Some(1) } else { Some(0) },
                        status: if action.failed {
                            CommandExecutionStatus::Failed
                        } else {
                            CommandExecutionStatus::Completed
                        },
                        command_actions: Vec::new(),
                    }),
                },
            }))
        }
        "tool_call" => {
            let (server, tool) = match action.name.split_once('/') {
                Some((s, t)) => (s.to_string(), t.to_string()),
                None => ("hanzo".to_string(), action.name.clone()),
            };
            Some(ThreadEvent::ItemCompleted(ItemCompletedEvent {
                item: ThreadItem {
                    id: id.to_string(),
                    details: ThreadItemDetails::McpToolCall(McpToolCallItem {
                        server,
                        tool,
                        arguments: Value::String(action.summary.clone()),
                        result: None,
                        error: action.failed.then(|| McpToolCallItemError {
                            message: action.summary.clone(),
                        }),
                        status: if action.failed {
                            McpToolCallStatus::Failed
                        } else {
                            McpToolCallStatus::Completed
                        },
                    }),
                },
            }))
        }
        "log" if action.failed => Some(ThreadEvent::ItemCompleted(ItemCompletedEvent {
            item: ThreadItem {
                id: id.to_string(),
                details: ThreadItemDetails::Error(ErrorItem {
                    message: action.summary.clone(),
                }),
            },
        })),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hanzo_gen::event::Usage as GenUsage;
    use serde_json::json;

    #[test]
    fn builder_configures_zen7_no_tools_and_bounded_output_schema() {
        let dir = tempfile::tempdir().expect("tempdir");
        let schema_path = dir.path().join("out.schema.json");
        std::fs::write(
            &schema_path,
            serde_json::to_string(&json!({
                "type": "object",
                "properties": { "ok": { "type": "boolean" } },
                "required": ["ok"]
            }))
            .unwrap(),
        )
        .unwrap();

        let agent = CodexCodingAgent::builder()
            .model("zen7-coder")
            .cwd(dir.path())
            .root(Root::at(dir.path()))
            .no_tools(true)
            .output_schema_path(&schema_path)
            .sandbox(SandboxPolicy::ReadOnly)
            .effort(ReasoningEffort::High)
            .build()
            .expect("build agent");

        assert_eq!(agent.model(), "zen7-coder");
        assert_eq!(agent.context_window(), 1_000_000);
        assert!(agent.no_tools());
        assert!(!agent.mcp_enabled(), "--no-tools must disable MCP");
        assert!(agent.retry_policy().has_output_schema);
        assert_eq!(agent.retry_policy().max_schema_slow_down_waits, 2);

        let opts = agent.to_gen_options(Some("review code".into()));
        assert!(opts.no_tools);
        assert!(!opts.mcp);
        assert_eq!(opts.model.as_deref(), Some("zen7-coder"));
        assert_eq!(opts.output_schema.as_deref(), Some(schema_path.as_path()));
        assert_eq!(opts.effort, Some(ReasoningEffort::High));

        let req = agent.to_embedded_request("review code");
        assert!(!req.mcp);
        assert!(req.read_only);
        assert_eq!(req.sandbox.as_deref(), Some("read-only"));
        assert_eq!(req.effort.as_deref(), Some("high"));

        let validated = agent
            .validate_output(r#"{"ok":true}"#)
            .expect("valid json")
            .expect("schema active");
        assert_eq!(validated["ok"], true);
        assert!(agent.validate_output(r#"{"ok":"nope"}"#).is_err());
    }

    #[test]
    fn synthesizes_codex_thread_events_from_embedded_turn_result() {
        let result = EmbeddedTurnResult {
            ok: true,
            status: "done".into(),
            backend: "dev".into(),
            backend_session_id: Some("thr_99".into()),
            model: "enso-auto".into(),
            text: Some("All checks passed.".into()),
            messages: vec!["All checks passed.".into()],
            actions: vec![EmbeddedAction {
                kind: "tool_call".into(),
                name: "shell".into(),
                summary: "cargo test".into(),
                failed: false,
            }],
            surfaces: Vec::new(),
            tool_calls: 1,
            usage: GenUsage {
                input_tokens: Some(500),
                output_tokens: Some(120),
                served_model: Some("zen7-coder".into()),
                ..Default::default()
            },
            error: None,
            profile_status: None,
            policy_violations: 0,
            profile_events: Vec::new(),
        };

        let events = events_from_embedded_result(&result);
        assert_eq!(events.len(), 5);
        assert!(matches!(
            &events[0],
            ThreadEvent::ThreadStarted(ThreadStartedEvent { thread_id }) if thread_id == "thr_99"
        ));
        assert!(matches!(&events[1], ThreadEvent::TurnStarted(_)));
        assert!(matches!(
            &events[2],
            ThreadEvent::ItemCompleted(ItemCompletedEvent {
                item: ThreadItem {
                    details: ThreadItemDetails::CommandExecution(_),
                    ..
                }
            })
        ));
        assert!(matches!(
            &events[3],
            ThreadEvent::ItemCompleted(ItemCompletedEvent {
                item: ThreadItem {
                    details: ThreadItemDetails::AgentMessage(AgentMessageItem { text }),
                    ..
                }
            }) if text == "All checks passed."
        ));
        match &events[4] {
            ThreadEvent::TurnCompleted(tc) => {
                assert_eq!(tc.model.as_deref(), Some("zen7-coder"));
                assert_eq!(tc.usage.input_tokens, 500);
                assert_eq!(tc.usage.output_tokens, 120);
            }
            other => panic!("expected TurnCompleted, got {other:?}"),
        }
    }
}
