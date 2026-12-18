//! Canonical `hanzo-mcp` 19-tool catalog and `/v1/chat/completions` namespace tool flattening.
//!
//! Carries forward commit `38cef5d6a7`: OpenAI-compatible `/v1/chat/completions` endpoints
//! do not accept nested `type: "namespace"` tool groups directly, so nested MCP tools are
//! flattened to `<namespace>__<name>` function tools and mapped back to `(namespace, name)`
//! when tool calls stream back from the model.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};

/// The 19 canonical `hanzo-mcp` domain tools.
pub const CANONICAL_HANZO_MCP_TOOLS: &[&str] = &[
    "fs",
    "exec",
    "code",
    "git",
    "fetch",
    "workspace",
    "browser",
    "computer",
    "ui",
    "kai",
    "think",
    "plan",
    "memory",
    "tasks",
    "tracker",
    "coding",
    "research",
    "skills",
    "hanzo",
];

/// Reverse lookup metadata produced while flattening tool declarations for `/v1/chat/completions`.
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct ChatToolMetadata {
    /// Exposed function names that wrap freeform `type: "custom"` tools (`{"input": "..."}`).
    pub custom_tool_names: HashSet<String>,
    /// Mapping from flattened `<ns>__<name>` tool name back to `(namespace, inner_name)`.
    pub namespaced_tools: HashMap<String, (String, String)>,
}

/// Resolved tool call identity after reversing `/v1/chat/completions` flattening.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedToolCall {
    pub namespace: Option<String>,
    pub name: String,
    pub is_custom: bool,
}

fn flat_tool_name(namespace: Option<&str>, name: &str) -> String {
    match namespace.filter(|ns| !ns.is_empty() && *ns != "functions") {
        Some(ns) => format!("{ns}__{name}"),
        None => name.to_string(),
    }
}

fn push_single_chat_tool(
    obj: &Map<String, Value>,
    raw: &Value,
    namespace: Option<&str>,
    chat_tools: &mut Vec<Value>,
    meta: &mut ChatToolMetadata,
) {
    let tool_type = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("function");
    match tool_type {
        "function" => {
            if namespace.is_none() && obj.contains_key("function") {
                chat_tools.push(raw.clone());
            } else if let Some(inner_name) = obj.get("name").and_then(Value::as_str) {
                let exposed_name = flat_tool_name(namespace, inner_name);
                if let Some(ns) = namespace.filter(|ns| !ns.is_empty() && *ns != "functions") {
                    meta.namespaced_tools.insert(
                        exposed_name.clone(),
                        (ns.to_string(), inner_name.to_string()),
                    );
                }
                let mut fn_obj = Map::new();
                fn_obj.insert("name".to_string(), Value::String(exposed_name));
                if let Some(desc) = obj.get("description") {
                    fn_obj.insert("description".to_string(), desc.clone());
                }
                if let Some(params) = obj.get("parameters") {
                    fn_obj.insert("parameters".to_string(), params.clone());
                } else {
                    fn_obj.insert(
                        "parameters".to_string(),
                        json!({ "type": "object", "properties": {} }),
                    );
                }
                chat_tools.push(json!({
                    "type": "function",
                    "function": Value::Object(fn_obj),
                }));
            }
        }
        "custom" => {
            if let Some(inner_name) = obj.get("name").and_then(Value::as_str) {
                let exposed_name = flat_tool_name(namespace, inner_name);
                if let Some(ns) = namespace.filter(|ns| !ns.is_empty() && *ns != "functions") {
                    meta.namespaced_tools.insert(
                        exposed_name.clone(),
                        (ns.to_string(), inner_name.to_string()),
                    );
                }
                meta.custom_tool_names.insert(exposed_name.clone());
                let description = obj
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("Custom freeform tool");
                chat_tools.push(json!({
                    "type": "function",
                    "function": {
                        "name": exposed_name,
                        "description": description,
                        "parameters": {
                            "type": "object",
                            "properties": {
                                "input": {
                                    "type": "string",
                                    "description": "Raw freeform input payload for this tool."
                                }
                            },
                            "required": ["input"]
                        }
                    }
                }));
            }
        }
        "namespace" => {
            let Some(ns_name) = obj.get("name").and_then(Value::as_str) else {
                return;
            };
            let Some(ns_tools) = obj.get("tools").and_then(Value::as_array) else {
                return;
            };
            for nested in ns_tools {
                if let Some(nested_obj) = nested.as_object() {
                    push_single_chat_tool(nested_obj, nested, Some(ns_name), chat_tools, meta);
                }
            }
        }
        _ => {}
    }
}

/// Flattens Responses-style `function`, `custom`, and `namespace` tool declarations into
/// standard `/v1/chat/completions` `type: "function"` entries plus reverse-lookup metadata.
pub fn flatten_chat_tools(tools: &[Value]) -> (Vec<Value>, ChatToolMetadata) {
    let mut chat_tools = Vec::new();
    let mut meta = ChatToolMetadata::default();
    for raw in tools {
        if let Some(obj) = raw.as_object() {
            push_single_chat_tool(obj, raw, None, &mut chat_tools, &mut meta);
        }
    }
    (chat_tools, meta)
}

/// Resolves a flattened `/v1/chat/completions` tool call name back to its original
/// `(namespace, name)` and whether it was a freeform `custom` tool.
pub fn resolve_tool_call(exposed_name: &str, meta: &ChatToolMetadata) -> ResolvedToolCall {
    let is_custom = meta.custom_tool_names.contains(exposed_name);
    let (namespace, name) = match meta.namespaced_tools.get(exposed_name) {
        Some((ns, inner)) => (Some(ns.clone()), inner.clone()),
        None => (None, exposed_name.to_string()),
    };
    ResolvedToolCall {
        namespace,
        name,
        is_custom,
    }
}

/// Returns true if `name` is one of the 19 canonical `hanzo-mcp` domain tools.
pub fn is_canonical_hanzo_mcp_tool(name: &str) -> bool {
    CANONICAL_HANZO_MCP_TOOLS.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_catalog_has_all_19_tools() {
        assert_eq!(CANONICAL_HANZO_MCP_TOOLS.len(), 19);
        assert!(is_canonical_hanzo_mcp_tool("fs"));
        assert!(is_canonical_hanzo_mcp_tool("hanzo"));
        assert!(!is_canonical_hanzo_mcp_tool("retired_tool"));
    }

    #[test]
    fn flattens_namespace_and_custom_tools_and_resolves_back() {
        let tools = vec![
            json!({
                "type": "namespace",
                "name": "mcp__hanzo",
                "tools": [
                    { "type": "function", "name": "fs", "description": "Filesystem" },
                    { "type": "custom", "name": "apply_patch", "description": "Patch files" }
                ]
            }),
            json!({
                "type": "function",
                "name": "exec_command",
                "parameters": { "type": "object", "properties": { "cmd": { "type": "string" } } }
            }),
        ];

        let (flattened, meta) = flatten_chat_tools(&tools);
        assert_eq!(flattened.len(), 3);
        assert_eq!(flattened[0]["function"]["name"], "mcp__hanzo__fs");
        assert_eq!(flattened[1]["function"]["name"], "mcp__hanzo__apply_patch");
        assert_eq!(flattened[2]["function"]["name"], "exec_command");

        assert_eq!(
            resolve_tool_call("mcp__hanzo__fs", &meta),
            ResolvedToolCall {
                namespace: Some("mcp__hanzo".into()),
                name: "fs".into(),
                is_custom: false,
            }
        );
        assert_eq!(
            resolve_tool_call("mcp__hanzo__apply_patch", &meta),
            ResolvedToolCall {
                namespace: Some("mcp__hanzo".into()),
                name: "apply_patch".into(),
                is_custom: true,
            }
        );
        assert_eq!(
            resolve_tool_call("exec_command", &meta),
            ResolvedToolCall {
                namespace: None,
                name: "exec_command".into(),
                is_custom: false,
            }
        );
    }
}
