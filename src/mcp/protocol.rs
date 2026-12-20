//! JSON-RPC 2.0 and Model Context Protocol (MCP) wire types.

use crate::{
    cli::render,
    protocol::{ErrorDetail, ErrorEnvelope, SCHEMA_VERSION},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

pub const JSONRPC_VERSION: &str = "2.0";
pub const LATEST_PROTOCOL_VERSION: &str = "2025-06-18";
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;

pub fn negotiate_protocol_version(requested: Option<&str>) -> &'static str {
    if let Some(req) = requested {
        for &supported in SUPPORTED_PROTOCOL_VERSIONS {
            if supported == req {
                return supported;
            }
        }
    }
    LATEST_PROTOCOL_VERSION
}

#[derive(Clone, Debug, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    #[serde(default)]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

impl JsonRpcResponse {
    pub fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.into(),
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: Value, code: i64, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.into(),
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data: None,
            }),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
    pub read_only_hint: bool,
    pub destructive_hint: bool,
    pub idempotent_hint: bool,
    pub open_world_hint: bool,
}

impl ToolAnnotations {
    pub fn read_only() -> Self {
        Self {
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: true,
            open_world_hint: true,
        }
    }

    pub fn write(destructive: bool, idempotent: bool) -> Self {
        Self {
            read_only_hint: false,
            destructive_hint: destructive,
            idempotent_hint: idempotent,
            open_world_hint: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ToolDefinition {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
    pub annotations: ToolAnnotations,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ContentBlock {
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CallToolResult {
    pub content: Vec<ContentBlock>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<Value>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_error: bool,
}

impl CallToolResult {
    pub fn success(value: Value, home: Option<&Path>) -> Self {
        let folded = fold_json_value(value, home);
        let text = serde_json::to_string_pretty(&folded).unwrap_or_else(|_| "{}".into());
        Self {
            content: vec![ContentBlock {
                kind: "text".into(),
                text,
            }],
            structured_content: Some(folded),
            is_error: false,
        }
    }

    pub fn error(detail: ErrorDetail, home: Option<&Path>) -> Self {
        let envelope = ErrorEnvelope {
            schema_version: SCHEMA_VERSION,
            error: detail,
        };
        let value = serde_json::to_value(envelope).unwrap_or_else(|_| json!({}));
        let folded = fold_json_value(value, home);
        let text = serde_json::to_string_pretty(&folded).unwrap_or_else(|_| "{}".into());
        Self {
            content: vec![ContentBlock {
                kind: "text".into(),
                text,
            }],
            structured_content: Some(folded),
            is_error: true,
        }
    }
}

pub fn fold_json_value(value: Value, home: Option<&Path>) -> Value {
    let Some(home) = home else {
        return value;
    };
    match value {
        Value::String(s) => Value::String(render::fold_text(&s, Some(home))),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| fold_json_value(item, Some(home)))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (k, fold_json_value(v, Some(home))))
                .collect(),
        ),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiates_supported_and_fallback_versions() {
        assert_eq!(negotiate_protocol_version(Some("2024-11-05")), "2024-11-05");
        assert_eq!(negotiate_protocol_version(Some("2025-03-26")), "2025-03-26");
        assert_eq!(negotiate_protocol_version(Some("2025-06-18")), "2025-06-18");
        assert_eq!(
            negotiate_protocol_version(Some("2099-01-01")),
            LATEST_PROTOCOL_VERSION
        );
        assert_eq!(negotiate_protocol_version(None), LATEST_PROTOCOL_VERSION);
    }

    #[test]
    fn folds_home_paths_recursively_in_tool_results() {
        let home = Path::new("/home/alice");
        let res = CallToolResult::success(
            json!({
                "path": "/home/alice/.config/agent-auth/token",
                "items": ["/home/alice/a", 42, true],
                "nested": { "msg": "saved to /home/alice/out" }
            }),
            Some(home),
        );
        assert!(!res.is_error);
        let structured = res.structured_content.unwrap();
        assert_eq!(structured["path"], "~/.config/agent-auth/token");
        assert_eq!(structured["items"][0], "~/a");
        assert_eq!(structured["nested"]["msg"], "saved to ~/out");
        assert!(!res.content[0].text.contains("/home/alice"));
    }

    #[test]
    fn wraps_error_detail_as_structured_error_envelope() {
        let detail = ErrorDetail {
            reason: Some("unreachable".into()),
            code: "provider_failed".into(),
            message: "failed reading /home/alice/.codex".into(),
            retryable: true,
            hint: Some("Check /home/alice/.codex".into()),
        };
        let res = CallToolResult::error(detail, Some(Path::new("/home/alice")));
        assert!(res.is_error);
        let structured = res.structured_content.unwrap();
        assert_eq!(structured["schema_version"], SCHEMA_VERSION);
        assert_eq!(structured["error"]["code"], "provider_failed");
        assert_eq!(structured["error"]["message"], "failed reading ~/.codex");
        assert_eq!(structured["error"]["hint"], "Check ~/.codex");
    }
}
