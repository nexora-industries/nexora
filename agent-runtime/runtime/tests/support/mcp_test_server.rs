//! Tiny stdio MCP server used by `runtime/tests/mcp.rs`.
//!
//! Speaks newline-delimited JSON-RPC 2.0 like a real stdio MCP server and
//! exercises the client paths the runtime depends on: initialize,
//! notifications, paginated `tools/list`, `tools/call` (success, `isError`
//! and JSON-RPC error), read-only annotations and a slow call for timeout
//! tests.

use std::{
    io::{BufRead, Write},
    thread,
    time::Duration,
};

use serde_json::{Value, json};

fn main() {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = message.get("id").cloned() else {
            // Client notification (`notifications/initialized` etc.).
            continue;
        };
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match method {
            "initialize" => {
                write_message(
                    &mut stdout,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": "2025-03-26",
                            "capabilities": {"tools": {"listChanged": false}},
                            "serverInfo": {"name": "nexora-mcp-test-server", "version": "0.1.0"},
                            "instructions": "Use echo for tests."
                        }
                    }),
                );
            }
            "ping" => write_message(
                &mut stdout,
                &json!({"jsonrpc": "2.0", "id": id, "result": {}}),
            ),
            "tools/list" => {
                // A notification before the response must be skipped.
                write_message(
                    &mut stdout,
                    &json!({
                        "jsonrpc": "2.0",
                        "method": "notifications/message",
                        "params": {"level": "info", "data": "listing tools"}
                    }),
                );
                let cursor = message
                    .get("params")
                    .and_then(|params| params.get("cursor"))
                    .and_then(Value::as_str);
                let result = if cursor == Some("page-2") {
                    json!({
                        "tools": [
                            {
                                "name": "fail",
                                "description": "Returns isError=true.",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": {"message": {"type": "string"}}
                                }
                            },
                            {
                                "name": "slow",
                                "description": "Sleeps before answering.",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": {"sleep_ms": {"type": "integer"}}
                                }
                            }
                        ]
                    })
                } else {
                    json!({
                        "tools": [
                            {
                                "name": "echo",
                                "description": "Echo text back.",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": {"text": {"type": "string"}},
                                    "required": ["text"],
                                    "additionalProperties": false
                                },
                                "annotations": {"readOnlyHint": true}
                            },
                            {
                                "name": "write_note",
                                "description": "Pretend to write a note.",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": {
                                        "path": {"type": "string"},
                                        "text": {"type": "string"}
                                    },
                                    "required": ["path", "text"],
                                    "additionalProperties": false
                                }
                            }
                        ],
                        "nextCursor": "page-2"
                    })
                };
                write_message(
                    &mut stdout,
                    &json!({"jsonrpc": "2.0", "id": id, "result": result}),
                );
            }
            "tools/call" => {
                let params = message.get("params").cloned().unwrap_or_default();
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let arguments = params.get("arguments").cloned().unwrap_or_default();
                let result = match name {
                    "echo" => {
                        let text = arguments
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        json!({
                            "content": [{"type": "text", "text": format!("echo:{text}")}],
                            "structuredContent": {"echo": text}
                        })
                    }
                    "write_note" => {
                        let path = arguments
                            .get("path")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        json!({
                            "content": [{"type": "text", "text": format!("wrote:{path}")}]
                        })
                    }
                    "fail" => json!({
                        "content": [{"type": "text", "text": "boom"}],
                        "isError": true
                    }),
                    "slow" => {
                        let sleep_ms = arguments
                            .get("sleep_ms")
                            .and_then(Value::as_u64)
                            .unwrap_or(500);
                        thread::sleep(Duration::from_millis(sleep_ms));
                        json!({"content": [{"type": "text", "text": "slow done"}]})
                    }
                    other => {
                        write_message(
                            &mut stdout,
                            &json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": {"code": -32602, "message": format!("unknown tool {other}")}
                            }),
                        );
                        continue;
                    }
                };
                write_message(
                    &mut stdout,
                    &json!({"jsonrpc": "2.0", "id": id, "result": result}),
                );
            }
            other => write_message(
                &mut stdout,
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {"code": -32601, "message": format!("unknown method {other}")}
                }),
            ),
        }
    }
}

fn write_message(stdout: &mut std::io::Stdout, message: &Value) {
    let mut line = serde_json::to_vec(message).unwrap();
    line.push(b'\n');
    stdout.write_all(&line).unwrap();
    stdout.flush().unwrap();
}
