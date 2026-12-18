//! Codex-compatible `ThreadEvent` JSONL schema and bidirectional mapping with
//! [`hanzo_gen::event::Mapped`].
//!
//! Preserves the wire-compatible JSONL event contract (`thread.started`,
//! `turn.started`, `item.started`, `item.updated`, `item.completed`,
//! `turn.completed` with served `model`, `turn.waiting`, `turn.failed`, `error`)
//! and structured pre-flight JSON error emission.

use std::collections::HashMap;

use hanzo_gen::event::{cap, Kind, Mapped, Usage as GenUsage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as JsonValue};

/// Top-level JSONL events emitted by a Codex-compatible coding-agent stream.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type")]
pub enum ThreadEvent {
    #[serde(rename = "thread.started")]
    ThreadStarted(ThreadStartedEvent),
    #[serde(rename = "turn.started")]
    TurnStarted(TurnStartedEvent),
    #[serde(rename = "turn.completed")]
    TurnCompleted(TurnCompletedEvent),
    #[serde(rename = "turn.failed")]
    TurnFailed(TurnFailedEvent),
    #[serde(rename = "item.started")]
    ItemStarted(ItemStartedEvent),
    #[serde(rename = "item.updated")]
    ItemUpdated(ItemUpdatedEvent),
    #[serde(rename = "item.completed")]
    ItemCompleted(ItemCompletedEvent),
    /// Turn is waiting to retry a transient rate-limit or upstream recovery event.
    #[serde(rename = "turn.waiting")]
    TurnWaiting(TurnWaitingEvent),
    /// Fatal or pre-flight error emitted directly on the JSONL stream.
    #[serde(rename = "error")]
    Error(ThreadErrorEvent),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThreadStartedEvent {
    pub thread_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct TurnStartedEvent {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TurnCompletedEvent {
    /// Actual model served by the gateway (e.g., resolved `enso-auto` target).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub usage: TurnUsage,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TurnFailedEvent {
    pub error: ThreadErrorEvent,
}

/// Token usage counters for a turn in Codex JSONL format.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct TurnUsage {
    pub input_tokens: i64,
    #[serde(default)]
    pub cached_input_tokens: i64,
    #[serde(default)]
    pub cache_write_input_tokens: i64,
    pub output_tokens: i64,
    #[serde(default)]
    pub reasoning_output_tokens: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ItemStartedEvent {
    pub item: ThreadItem,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ItemUpdatedEvent {
    pub item: ThreadItem,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ItemCompletedEvent {
    pub item: ThreadItem,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThreadErrorEvent {
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TurnWaitingEvent {
    pub message: String,
}

/// Canonical representation of one thread item and its tagged payload.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ThreadItem {
    pub id: String,
    #[serde(flatten)]
    pub details: ThreadItemDetails,
}

/// Typed payloads for each supported thread item variant.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ThreadItemDetails {
    AgentMessage(AgentMessageItem),
    Reasoning(ReasoningItem),
    CommandExecution(CommandExecutionItem),
    FileChange(FileChangeItem),
    McpToolCall(McpToolCallItem),
    CollabToolCall(CollabToolCallItem),
    WebSearch(WebSearchItem),
    TodoList(TodoListItem),
    Error(ErrorItem),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentMessageItem {
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReasoningItem {
    pub text: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum CommandExecutionStatus {
    #[default]
    InProgress,
    Completed,
    Failed,
    Declined,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CommandExecutionItem {
    pub command: String,
    pub aggregated_output: String,
    pub exit_code: Option<i32>,
    pub status: CommandExecutionStatus,
    #[serde(default)]
    pub command_actions: Vec<CommandAction>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum CommandAction {
    Read {
        command: String,
        name: String,
        path: String,
    },
    ListFiles {
        command: String,
        path: Option<String>,
    },
    Search {
        command: String,
        query: Option<String>,
        path: Option<String>,
    },
    Unknown {
        command: String,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PatchChangeKind {
    Add,
    Delete,
    Update,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileUpdateChange {
    pub path: String,
    pub kind: PatchChangeKind,
    #[serde(default)]
    pub added: usize,
    #[serde(default)]
    pub removed: usize,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PatchApplyStatus {
    InProgress,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileChangeItem {
    pub changes: Vec<FileUpdateChange>,
    pub status: PatchApplyStatus,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum McpToolCallStatus {
    #[default]
    InProgress,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpToolCallItemResult {
    pub content: Vec<JsonValue>,
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub meta: Option<JsonValue>,
    pub structured_content: Option<JsonValue>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpToolCallItemError {
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpToolCallItem {
    pub server: String,
    pub tool: String,
    #[serde(default)]
    pub arguments: JsonValue,
    pub result: Option<McpToolCallItemResult>,
    pub error: Option<McpToolCallItemError>,
    pub status: McpToolCallStatus,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum CollabToolCallStatus {
    #[default]
    InProgress,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CollabTool {
    SpawnAgent,
    SendInput,
    Wait,
    CloseAgent,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CollabAgentStatus {
    PendingInit,
    Running,
    Interrupted,
    Completed,
    Errored,
    Shutdown,
    NotFound,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CollabAgentState {
    pub status: CollabAgentStatus,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CollabToolCallItem {
    pub tool: CollabTool,
    pub sender_thread_id: String,
    pub receiver_thread_ids: Vec<String>,
    pub prompt: Option<String>,
    pub agents_states: HashMap<String, CollabAgentState>,
    pub status: CollabToolCallStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WebSearchItem {
    pub id: String,
    pub query: String,
    #[serde(default)]
    pub action: JsonValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub results: Option<Vec<JsonValue>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ErrorItem {
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TodoItem {
    pub text: String,
    pub completed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TodoListItem {
    pub items: Vec<TodoItem>,
}

/// Builds a structured pre-flight `{"type":"error","message":...}` event.
pub fn preflight_error_event(message: impl Into<String>) -> ThreadEvent {
    ThreadEvent::Error(ThreadErrorEvent {
        message: message.into(),
    })
}

/// Encodes a pre-flight error directly into a single JSONL line.
pub fn preflight_error_jsonl(message: impl Into<String>) -> String {
    let event = preflight_error_event(message);
    serde_json::to_string(&event)
        .unwrap_or_else(|_| r#"{"type":"error","message":"serialization failed"}"#.to_string())
}

/// Serializes any [`ThreadEvent`] into a single JSONL line.
pub fn to_jsonl_line(event: &ThreadEvent) -> Result<String, serde_json::Error> {
    serde_json::to_string(event)
}

/// Parses one JSONL line into a [`ThreadEvent`].
pub fn parse_jsonl_line(line: &str) -> Result<ThreadEvent, serde_json::Error> {
    serde_json::from_str(line.trim())
}

/// Converts [`hanzo_gen::event::Usage`] into Codex [`TurnUsage`].
pub fn usage_from_gen(u: &GenUsage) -> TurnUsage {
    TurnUsage {
        input_tokens: u.input_tokens.unwrap_or(0) as i64,
        cached_input_tokens: u.cache_read_tokens.unwrap_or(0) as i64,
        cache_write_input_tokens: u.cache_write_tokens.unwrap_or(0) as i64,
        output_tokens: u.output_tokens.unwrap_or(0) as i64,
        reasoning_output_tokens: 0,
    }
}

/// Converts Codex [`TurnUsage`] + optional served model into [`hanzo_gen::event::Usage`].
pub fn usage_to_gen(u: &TurnUsage, served_model: Option<&str>) -> GenUsage {
    GenUsage {
        input_tokens: Some(u.input_tokens.max(0) as u64),
        output_tokens: Some(u.output_tokens.max(0) as u64),
        cache_read_tokens: (u.cached_input_tokens > 0).then_some(u.cached_input_tokens as u64),
        cache_write_tokens: (u.cache_write_input_tokens > 0)
            .then_some(u.cache_write_input_tokens as u64),
        total_cost_usd: None,
        num_turns: None,
        duration_ms: None,
        served_model: served_model
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from),
    }
}

/// Maps one normalized [`hanzo_gen::event::Mapped`] event into zero or more Codex
/// [`ThreadEvent`] values.
///
/// `item_id` is used as a fallback identifier when the incoming payload carries no `id`.
pub fn from_gen_mapped(mapped: &Mapped, item_id: &str) -> Vec<ThreadEvent> {
    match mapped {
        Mapped::BackendSession(id) => vec![ThreadEvent::ThreadStarted(ThreadStartedEvent {
            thread_id: id.clone(),
        })],
        Mapped::Usage(usage) => vec![ThreadEvent::TurnCompleted(TurnCompletedEvent {
            model: usage.served_model.clone(),
            usage: usage_from_gen(usage),
        })],
        Mapped::Terminal { ok: true, .. } => Vec::new(),
        Mapped::Terminal { ok: false, summary } => {
            vec![ThreadEvent::TurnFailed(TurnFailedEvent {
                error: ThreadErrorEvent {
                    message: summary.clone().unwrap_or_else(|| "turn failed".to_string()),
                },
            })]
        }
        Mapped::Event { kind, payload } => event_from_gen(*kind, payload, item_id),
    }
}

fn event_from_gen(kind: Kind, payload: &JsonValue, fallback_id: &str) -> Vec<ThreadEvent> {
    let id = payload
        .get("id")
        .and_then(JsonValue::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_id)
        .to_string();

    match kind {
        Kind::Message => {
            let role = payload
                .get("role")
                .and_then(JsonValue::as_str)
                .unwrap_or("assistant");
            if role != "assistant" {
                return Vec::new();
            }
            let Some(text) = payload.get("text").and_then(JsonValue::as_str) else {
                return Vec::new();
            };
            vec![ThreadEvent::ItemCompleted(ItemCompletedEvent {
                item: ThreadItem {
                    id,
                    details: ThreadItemDetails::AgentMessage(AgentMessageItem {
                        text: text.to_string(),
                    }),
                },
            })]
        }
        Kind::Log => {
            let tag = payload
                .get("type")
                .and_then(JsonValue::as_str)
                .unwrap_or("");
            match tag {
                "reasoning" => payload
                    .get("text")
                    .and_then(JsonValue::as_str)
                    .map(|text| {
                        vec![ThreadEvent::ItemCompleted(ItemCompletedEvent {
                            item: ThreadItem {
                                id,
                                details: ThreadItemDetails::Reasoning(ReasoningItem {
                                    text: text.to_string(),
                                }),
                            },
                        })]
                    })
                    .unwrap_or_default(),
                "error" => {
                    let message = payload
                        .get("text")
                        .or_else(|| payload.get("message"))
                        .and_then(JsonValue::as_str)
                        .unwrap_or("error")
                        .to_string();
                    vec![ThreadEvent::ItemCompleted(ItemCompletedEvent {
                        item: ThreadItem {
                            id,
                            details: ThreadItemDetails::Error(ErrorItem { message }),
                        },
                    })]
                }
                "waiting" => {
                    let message = payload
                        .get("text")
                        .or_else(|| payload.get("message"))
                        .and_then(JsonValue::as_str)
                        .unwrap_or("waiting for recovery")
                        .to_string();
                    vec![ThreadEvent::TurnWaiting(TurnWaitingEvent { message })]
                }
                "todo" => {
                    let text = payload
                        .get("text")
                        .and_then(JsonValue::as_str)
                        .unwrap_or("[]");
                    let items: Vec<TodoItem> = serde_json::from_str(text).unwrap_or_default();
                    vec![ThreadEvent::ItemCompleted(ItemCompletedEvent {
                        item: ThreadItem {
                            id,
                            details: ThreadItemDetails::TodoList(TodoListItem { items }),
                        },
                    })]
                }
                _ => Vec::new(),
            }
        }
        Kind::ToolCall => {
            let name = payload
                .get("name")
                .and_then(JsonValue::as_str)
                .unwrap_or("tool");
            let status_str = payload.get("status").and_then(JsonValue::as_str);
            let exit_code = payload
                .get("exitCode")
                .and_then(JsonValue::as_i64)
                .map(|c| c as i32);

            if name == "shell" || name == "Bash" || name == "exec_command" {
                let command = payload
                    .pointer("/input/command")
                    .and_then(JsonValue::as_str)
                    .unwrap_or_default()
                    .to_string();
                let aggregated_output = payload
                    .get("output")
                    .and_then(JsonValue::as_str)
                    .unwrap_or_default()
                    .to_string();
                let status = match status_str {
                    Some("failed") => CommandExecutionStatus::Failed,
                    Some("declined") => CommandExecutionStatus::Declined,
                    Some("in_progress") => CommandExecutionStatus::InProgress,
                    _ if exit_code.is_some_and(|c| c != 0) => CommandExecutionStatus::Failed,
                    _ => CommandExecutionStatus::Completed,
                };
                return vec![ThreadEvent::ItemCompleted(ItemCompletedEvent {
                    item: ThreadItem {
                        id,
                        details: ThreadItemDetails::CommandExecution(CommandExecutionItem {
                            command,
                            aggregated_output,
                            exit_code,
                            status,
                            command_actions: Vec::new(),
                        }),
                    },
                })];
            }

            if name == "apply_patch" {
                let changes: Vec<FileUpdateChange> = payload
                    .pointer("/input/changes")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                let status = match status_str {
                    Some("failed") => PatchApplyStatus::Failed,
                    Some("in_progress") => PatchApplyStatus::InProgress,
                    _ => PatchApplyStatus::Completed,
                };
                return vec![ThreadEvent::ItemCompleted(ItemCompletedEvent {
                    item: ThreadItem {
                        id,
                        details: ThreadItemDetails::FileChange(FileChangeItem { changes, status }),
                    },
                })];
            }

            if name == "web_search" {
                let query = payload
                    .pointer("/input/query")
                    .and_then(JsonValue::as_str)
                    .unwrap_or_default()
                    .to_string();
                return vec![ThreadEvent::ItemCompleted(ItemCompletedEvent {
                    item: ThreadItem {
                        id: id.clone(),
                        details: ThreadItemDetails::WebSearch(WebSearchItem {
                            id,
                            query,
                            action: JsonValue::Null,
                            results: None,
                        }),
                    },
                })];
            }

            let (server, tool) = match name.split_once('/') {
                Some((s, t)) => (s.to_string(), t.to_string()),
                None => ("hanzo".to_string(), name.to_string()),
            };
            let error_msg =
                payload
                    .get("error")
                    .and_then(JsonValue::as_str)
                    .map(|m| McpToolCallItemError {
                        message: m.to_string(),
                    });
            let status = match status_str {
                Some("failed") => McpToolCallStatus::Failed,
                Some("in_progress") => McpToolCallStatus::InProgress,
                _ if error_msg.is_some() => McpToolCallStatus::Failed,
                _ => McpToolCallStatus::Completed,
            };
            vec![ThreadEvent::ItemCompleted(ItemCompletedEvent {
                item: ThreadItem {
                    id,
                    details: ThreadItemDetails::McpToolCall(McpToolCallItem {
                        server,
                        tool,
                        arguments: payload.get("input").cloned().unwrap_or(JsonValue::Null),
                        result: None,
                        error: error_msg,
                        status,
                    }),
                },
            })]
        }
        Kind::Spawn => {
            let tool = match payload.get("agent").and_then(JsonValue::as_str) {
                Some("send_input") => CollabTool::SendInput,
                Some("wait") => CollabTool::Wait,
                Some("close_agent") => CollabTool::CloseAgent,
                _ => CollabTool::SpawnAgent,
            };
            let receiver_thread_ids: Vec<String> = payload
                .pointer("/input/receivers")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let prompt = payload
                .pointer("/input/prompt")
                .and_then(JsonValue::as_str)
                .map(String::from);
            vec![ThreadEvent::ItemCompleted(ItemCompletedEvent {
                item: ThreadItem {
                    id,
                    details: ThreadItemDetails::CollabToolCall(CollabToolCallItem {
                        tool,
                        sender_thread_id: String::new(),
                        receiver_thread_ids,
                        prompt,
                        agents_states: HashMap::new(),
                        status: CollabToolCallStatus::Completed,
                    }),
                },
            })]
        }
        Kind::Status | Kind::Control => Vec::new(),
    }
}

/// Maps one Codex [`ThreadEvent`] into normalized [`hanzo_gen::event::Mapped`] values.
pub fn to_gen_mapped(event: &ThreadEvent) -> Vec<Mapped> {
    match event {
        ThreadEvent::ThreadStarted(ev) => vec![Mapped::BackendSession(ev.thread_id.clone())],
        ThreadEvent::TurnStarted(_) => Vec::new(),
        ThreadEvent::TurnCompleted(ev) => {
            let u = usage_to_gen(&ev.usage, ev.model.as_deref());
            if u.is_empty() {
                Vec::new()
            } else {
                vec![Mapped::Usage(u)]
            }
        }
        ThreadEvent::TurnFailed(ev) => vec![Mapped::Terminal {
            ok: false,
            summary: Some(ev.error.message.clone()),
        }],
        ThreadEvent::Error(ev) => vec![Mapped::Terminal {
            ok: false,
            summary: Some(ev.message.clone()),
        }],
        ThreadEvent::TurnWaiting(ev) => vec![Mapped::note("waiting", ev.message.clone())],
        ThreadEvent::ItemStarted(_) | ThreadEvent::ItemUpdated(_) => Vec::new(),
        ThreadEvent::ItemCompleted(ev) => item_to_gen(&ev.item),
    }
}

fn item_to_gen(item: &ThreadItem) -> Vec<Mapped> {
    let id = Some(item.id.as_str());
    match &item.details {
        ThreadItemDetails::AgentMessage(msg) => {
            if msg.text.trim().is_empty() {
                Vec::new()
            } else {
                vec![Mapped::message("assistant", msg.text.clone())]
            }
        }
        ThreadItemDetails::Reasoning(r) => {
            if r.text.trim().is_empty() {
                Vec::new()
            } else {
                vec![Mapped::note("reasoning", r.text.clone())]
            }
        }
        ThreadItemDetails::CommandExecution(cmd) => vec![Mapped::Event {
            kind: Kind::ToolCall,
            payload: cap(json!({
                "name": "shell",
                "id": id,
                "input": { "command": cmd.command },
                "output": cmd.aggregated_output,
                "exitCode": cmd.exit_code,
                "status": cmd.status,
            })),
        }],
        ThreadItemDetails::FileChange(fc) => vec![Mapped::tool_call(
            "apply_patch",
            json!({ "changes": fc.changes, "status": fc.status }),
            id,
        )],
        ThreadItemDetails::McpToolCall(mc) => vec![Mapped::Event {
            kind: Kind::ToolCall,
            payload: cap(json!({
                "name": format!("{}/{}", mc.server, mc.tool),
                "id": id,
                "input": mc.arguments,
                "status": mc.status,
                "error": mc.error.as_ref().map(|e| e.message.as_str()),
            })),
        }],
        ThreadItemDetails::CollabToolCall(ct) => vec![Mapped::spawn(
            serde_json::to_value(ct.tool)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .as_deref()
                .unwrap_or("spawn_agent"),
            json!({
                "receivers": ct.receiver_thread_ids,
                "prompt": ct.prompt,
            }),
        )],
        ThreadItemDetails::WebSearch(ws) => {
            vec![Mapped::tool_call(
                "web_search",
                json!({ "query": ws.query }),
                id,
            )]
        }
        ThreadItemDetails::TodoList(todo) => vec![Mapped::note(
            "todo",
            serde_json::to_string(&todo.items).unwrap_or_else(|_| "[]".to_string()),
        )],
        ThreadItemDetails::Error(err) => vec![Mapped::note("error", err.message.clone())],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_completed_carries_served_model_and_roundtrips_jsonl() {
        let ev = ThreadEvent::TurnCompleted(TurnCompletedEvent {
            model: Some("zen7-coder".to_string()),
            usage: TurnUsage {
                input_tokens: 1200,
                cached_input_tokens: 400,
                cache_write_input_tokens: 100,
                output_tokens: 350,
                reasoning_output_tokens: 50,
            },
        });
        let line = to_jsonl_line(&ev).expect("serialize");
        assert!(line.contains(r#""type":"turn.completed""#));
        assert!(line.contains(r#""model":"zen7-coder""#));

        let decoded = parse_jsonl_line(&line).expect("deserialize");
        assert_eq!(decoded, ev);

        let mapped = to_gen_mapped(&decoded);
        assert_eq!(mapped.len(), 1);
        match &mapped[0] {
            Mapped::Usage(u) => {
                assert_eq!(u.served_model.as_deref(), Some("zen7-coder"));
                assert_eq!(u.input_tokens, Some(1200));
                assert_eq!(u.output_tokens, Some(350));
                assert_eq!(u.cache_read_tokens, Some(400));
                assert_eq!(u.cache_write_tokens, Some(100));
            }
            other => panic!("expected Usage, got {other:?}"),
        }

        let back = from_gen_mapped(&mapped[0], "item_0");
        assert_eq!(back.len(), 1);
        match &back[0] {
            ThreadEvent::TurnCompleted(tc) => {
                assert_eq!(tc.model.as_deref(), Some("zen7-coder"));
                assert_eq!(tc.usage.input_tokens, 1200);
                assert_eq!(tc.usage.output_tokens, 350);
            }
            other => panic!("expected TurnCompleted, got {other:?}"),
        }
    }

    #[test]
    fn maps_gen_events_to_codex_thread_events() {
        let session = from_gen_mapped(&Mapped::BackendSession("thr_42".into()), "item_0");
        assert_eq!(
            session,
            vec![ThreadEvent::ThreadStarted(ThreadStartedEvent {
                thread_id: "thr_42".into(),
            })]
        );

        let msg = from_gen_mapped(&Mapped::message("assistant", "all green"), "item_1");
        assert_eq!(
            msg,
            vec![ThreadEvent::ItemCompleted(ItemCompletedEvent {
                item: ThreadItem {
                    id: "item_1".into(),
                    details: ThreadItemDetails::AgentMessage(AgentMessageItem {
                        text: "all green".into(),
                    }),
                },
            })]
        );

        let mcp = from_gen_mapped(
            &Mapped::tool_call("hanzo/fs", json!({"action": "read"}), Some("tc_7")),
            "fallback",
        );
        assert_eq!(mcp.len(), 1);
        match &mcp[0] {
            ThreadEvent::ItemCompleted(ItemCompletedEvent { item }) => {
                assert_eq!(item.id, "tc_7");
                match &item.details {
                    ThreadItemDetails::McpToolCall(mc) => {
                        assert_eq!(mc.server, "hanzo");
                        assert_eq!(mc.tool, "fs");
                        assert_eq!(mc.status, McpToolCallStatus::Completed);
                    }
                    other => panic!("expected McpToolCall, got {other:?}"),
                }
            }
            other => panic!("expected ItemCompleted, got {other:?}"),
        }
    }

    #[test]
    fn preflight_error_emits_structured_jsonl() {
        let line = preflight_error_jsonl("Invalid --output-schema JSON");
        let parsed = parse_jsonl_line(&line).expect("valid ThreadEvent JSON");
        assert_eq!(
            parsed,
            ThreadEvent::Error(ThreadErrorEvent {
                message: "Invalid --output-schema JSON".into(),
            })
        );
    }
}
