//! Line-delimited stdio JSON-RPC 2.0 MCP transport and lifecycle handlers.

use crate::tools::{call_tool, tool_definitions};
use crate::McpError;
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

/// Stateful MCP server bound to a default DocxWright project directory.
#[derive(Debug, Clone)]
pub struct McpServer {
    pub default_dir: PathBuf,
    pub initialized: bool,
}

impl McpServer {
    pub fn new(default_dir: impl Into<PathBuf>) -> Self {
        Self {
            default_dir: default_dir.into(),
            initialized: false,
        }
    }

    /// Processes a single JSON-RPC 2.0 request/notification line and returns an optional response JSON object.
    /// Returns `None` for notifications (requests without `id`).
    pub fn handle_line(&mut self, line: &str) -> Option<Value> {
        let trimmed = dw_model::strip_utf8_bom(line).trim();
        if trimmed.is_empty() {
            return None;
        }
        let msg: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                return Some(json_rpc_error(
                    Value::Null,
                    -32700,
                    format!("Parse error: {err}"),
                ));
            }
        };
        if !msg.is_object() {
            return Some(json_rpc_error(
                Value::Null,
                -32600,
                "Invalid Request: JSON-RPC message must be an object".to_string(),
            ));
        }

        let id = msg.get("id").cloned();
        let method = match msg.get("method").and_then(Value::as_str) {
            Some(m) => m,
            None => {
                return id.map(|req_id| {
                    json_rpc_error(
                        req_id,
                        -32600,
                        "Invalid Request: missing `method`".to_string(),
                    )
                });
            }
        };
        let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

        // Notifications carry no `id` and never produce a response frame.
        let req_id = match id {
            Some(v) => v,
            None => {
                if method == "notifications/initialized" {
                    self.initialized = true;
                }
                return None;
            }
        };

        let response = match method {
            "initialize" => {
                let requested_version = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or(MCP_PROTOCOL_VERSION);
                self.initialized = true;
                json_rpc_result(
                    req_id,
                    json!({
                        "protocolVersion": requested_version,
                        "capabilities": {
                            "tools": { "listChanged": false }
                        },
                        "serverInfo": {
                            "name": "docxwright-mcp",
                            "version": env!("CARGO_PKG_VERSION")
                        }
                    }),
                )
            }
            "ping" => json_rpc_result(req_id, json!({})),
            "tools/list" => json_rpc_result(req_id, json!({ "tools": tool_definitions() })),
            "tools/call" => {
                let Some(tool_name) = params.get("name").and_then(Value::as_str) else {
                    return Some(json_rpc_error(
                        req_id,
                        -32602,
                        "Invalid params: `name` must be a string".to_string(),
                    ));
                };
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                if !args.is_object() {
                    return Some(json_rpc_error(
                        req_id,
                        -32602,
                        "Invalid params: `arguments` must be a JSON object".to_string(),
                    ));
                }
                match call_tool(&self.default_dir, tool_name, &args) {
                    Ok(exec) => {
                        let text = serde_json::to_string_pretty(&exec.payload)
                            .unwrap_or_else(|_| exec.payload.to_string());
                        json_rpc_result(
                            req_id,
                            json!({
                                "content": [{ "type": "text", "text": text }],
                                "structuredContent": exec.payload,
                                "isError": exec.is_error
                            }),
                        )
                    }
                    Err(code_and_msg) => json_rpc_error(req_id, code_and_msg.0, code_and_msg.1),
                }
            }
            other => json_rpc_error(req_id, -32601, format!("Method not found: {other}")),
        };
        Some(response)
    }
}

/// Stateless convenience helper for single-line dispatch.
pub fn handle_json_rpc_line(default_dir: &Path, line: &str) -> Option<Value> {
    let mut server = McpServer::new(default_dir);
    server.handle_line(line)
}

/// Runs the MCP server synchronously on stdin/stdout until EOF.
pub fn run_stdio_server(default_dir: &Path) -> Result<(), McpError> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let reader = stdin.lock();
    let writer = stdout.lock();
    run_stdio_with_rw(default_dir, reader, writer)
}

/// Runs the MCP server over any `BufRead`/`Write` pair (used by E2E integration tests).
pub fn run_stdio_with_rw<R: BufRead, W: Write>(
    default_dir: &Path,
    mut reader: R,
    mut writer: W,
) -> Result<(), McpError> {
    let mut server = McpServer::new(default_dir);
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        if let Some(resp) = server.handle_line(&line) {
            let encoded = serde_json::to_string(&resp)?;
            writer.write_all(encoded.as_bytes())?;
            writer.write_all(b"\n")?;
            writer.flush()?;
        }
    }
    Ok(())
}

fn json_rpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn json_rpc_error(id: Value, code: i32, message: String) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}
