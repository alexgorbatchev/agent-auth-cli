//! Model Context Protocol (MCP) JSON-RPC 2.0 stdio server for `agent-auth`.

pub mod http;
pub mod protocol;
pub mod remote_client;
pub mod tools;

use crate::error::Result;
use protocol::{
    INVALID_PARAMS, INVALID_REQUEST, JSONRPC_VERSION, JsonRpcRequest, JsonRpcResponse,
    METHOD_NOT_FOUND, PARSE_ERROR, negotiate_protocol_version,
};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
};

const SERVER_INSTRUCTIONS: &str = "\
Non-blocking CLI authentication, usage quota inspection, session management, CLI token administration, and fleet handoff server. \
Always start with provider_status or provider_list before provider_login. \
provider_login returns immediately without opening a browser; relay auth_url, optional user_code, and expected_input.prompt to the user, then call session_wait or session_submit. \
Never log, echo, or persist submitted codes, callback URLs, cookies, or token file contents.";

#[derive(Clone, Debug)]
pub struct McpConfig {
    pub runtime_dir: PathBuf,
    pub worker_exe: PathBuf,
    pub fold_home: Option<PathBuf>,
    pub provider_home: Option<PathBuf>,
    pub provider_bins: BTreeMap<String, PathBuf>,
    pub url: Option<String>,
    pub token_file: Option<PathBuf>,
    pub dashboard_token_file: Option<PathBuf>,
    pub trusted_user: Option<(String, String)>,
    pub allow_insecure_http: bool,
}

pub async fn serve_io(
    stdin: &mut dyn Read,
    output: &mut dyn Write,
    config: McpConfig,
) -> Result<()> {
    let mut reader = BufReader::new(stdin);
    let mut line = String::new();
    loop {
        line.clear();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(response) = handle_line(&config, trimmed).await {
            let encoded = serde_json::to_string(&response)?;
            output.write_all(encoded.as_bytes())?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
    Ok(())
}

pub async fn handle_line(config: &McpConfig, line: &str) -> Option<JsonRpcResponse> {
    let req: JsonRpcRequest = match serde_json::from_str(line) {
        Ok(r) => r,
        Err(err) => {
            return Some(JsonRpcResponse::err(
                Value::Null,
                PARSE_ERROR,
                format!("Parse error: {err}"),
            ));
        }
    };

    if req.jsonrpc != JSONRPC_VERSION {
        return req
            .id
            .map(|id| JsonRpcResponse::err(id, INVALID_REQUEST, "jsonrpc field must be \"2.0\""));
    }

    // Notifications carry no id and must not receive a response.
    let id = req.id?;

    let response = match req.method.as_str() {
        "initialize" => {
            let requested = req
                .params
                .as_ref()
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str);
            let version = negotiate_protocol_version(requested);
            JsonRpcResponse::ok(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": "agent-auth",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": SERVER_INSTRUCTIONS
                }),
            )
        }
        "ping" => JsonRpcResponse::ok(id, json!({})),
        "tools/list" => JsonRpcResponse::ok(
            id,
            json!({
                "tools": tools::definitions()
            }),
        ),
        "tools/call" => handle_tool_call(config, id, req.params).await,
        other => JsonRpcResponse::err(id, METHOD_NOT_FOUND, format!("Unknown method: {other}")),
    };

    Some(response)
}

async fn handle_tool_call(config: &McpConfig, id: Value, params: Option<Value>) -> JsonRpcResponse {
    let Some(obj) = params.and_then(|v| v.as_object().cloned()) else {
        return JsonRpcResponse::err(id, INVALID_PARAMS, "tools/call requires an object params");
    };
    let Some(name) = obj.get("name").and_then(Value::as_str) else {
        return JsonRpcResponse::err(
            id,
            INVALID_PARAMS,
            "tools/call requires string field `name`",
        );
    };
    let arguments = match obj.get("arguments") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => {
            return JsonRpcResponse::err(
                id,
                INVALID_PARAMS,
                "tools/call field `arguments` must be an object",
            );
        }
    };

    match tools::dispatch(config, name, arguments).await {
        tools::DispatchOutcome::Result(result) => JsonRpcResponse::ok(
            id,
            serde_json::to_value(result).unwrap_or_else(|_| json!({})),
        ),
        tools::DispatchOutcome::UnknownTool(unknown) => {
            JsonRpcResponse::err(id, INVALID_PARAMS, format!("Unknown tool: {unknown}"))
        }
    }
}
