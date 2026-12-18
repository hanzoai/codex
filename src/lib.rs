//! `hanzo-codex` — library-only Hanzo coding-agent package built on top of [`hanzo_gen`].
//!
//! This crate emits **zero standalone binaries**. It layers Hanzo's coding-agent
//! protocol types, Zen 7 model catalog, `--output-schema` bounded retry & validation,
//! Windows/POSIX file-truncation and `.bak` loop guards, repeated-tool-step recovery,
//! PowerShell `-EncodedCommand` / CLIXML helpers, and canonical `hanzo-mcp` tool
//! flattening directly on top of [`hanzo_gen`].

pub use hanzo_gen;

pub mod agent;
pub mod catalog;
pub mod guard;
pub mod mcp;
pub mod protocol;
pub mod schema;

pub use agent::{CodexCodingAgent, CodexCodingAgentBuilder, SandboxPolicy, TurnOutcome};
pub use catalog::{Model, API_BASE, DEFAULT_MODEL, MODELS, SERVICE_TIERS};
pub use guard::{
    validate_add_file_not_empty_wipe, FileTruncationGuard, LoopAction, ToolCallRecord,
    ToolLoopBreaker, ToolStep, WorkspaceSnapshot, REPEATED_TOOL_CYCLE_MARK,
};
pub use mcp::{
    flatten_chat_tools, resolve_tool_call, ChatToolMetadata, ResolvedToolCall,
    CANONICAL_HANZO_MCP_TOOLS,
};
pub use protocol::{
    from_gen_mapped, preflight_error_event, preflight_error_jsonl, to_gen_mapped, ThreadErrorEvent,
    ThreadEvent, ThreadItem, ThreadItemDetails, TurnCompletedEvent, TurnUsage,
};
pub use schema::{
    load_output_schema, OutputSchemaValidator, RecoveryReason, RetryDecision, RetryErrorKind,
    RetryPolicy, RetryState, SchemaValidationError,
};
