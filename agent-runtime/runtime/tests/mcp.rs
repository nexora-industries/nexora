//! Integration tests for the standalone runtime's MCP client.

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    body::Body,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::Response,
    routing::post,
};
use nexora_agent_protocol::{McpServerConfig, McpTransport};
use nexora_agent_runtime::mcp::{connect_all, format_call_result};
use serde_json::{Value, json};
use uuid::Uuid;

const SERVER_BIN: &str = env!("CARGO_BIN_EXE_nexora-mcp-test-server");

fn temp_workspace() -> PathBuf {
    let path = std::env::temp_dir().join(format!("nexora-mcp-test-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn stdio_config(name: &str) -> McpServerConfig {
    McpServerConfig {
        name: name.into(),
        transport: McpTransport::Stdio {
            command: SERVER_BIN.into(),
            args: vec![],
            env: BTreeMap::new(),
            env_vars: vec![],
            cwd: None,
        },
        enabled: true,
        required: true,
        startup_timeout_ms: Some(5_000),
        tool_timeout_ms: Some(5_000),
        enabled_tools: vec![],
        disabled_tools: vec![],
    }
}

#[tokio::test]
async fn stdio_discovers_paginated_tools_and_calls_them() {
    let workspace = temp_workspace();
    let mut registry = connect_all(&[stdio_config("Test Server")], &workspace, &["read".into()])
        .await
        .unwrap();
    assert!(registry.warnings.is_empty());
    assert_eq!(registry.instructions.len(), 1);
    assert_eq!(registry.instructions[0].0, "Test Server");
    assert!(registry.instructions[0].1.contains("echo"));

    let names: Vec<&str> = registry
        .tools
        .iter()
        .map(|tool| tool.qualified_name.as_str())
        .collect();
    assert_eq!(
        names,
        vec![
            "mcp__Test_Server__echo",
            "mcp__Test_Server__write_note",
            "mcp__Test_Server__fail",
            "mcp__Test_Server__slow",
        ]
    );
    let echo = registry.tool("mcp__Test_Server__echo").unwrap();
    assert!(echo.read_only);
    assert_eq!(echo.server, "Test Server");
    assert_eq!(echo.name, "echo");
    assert!(
        !registry
            .tool("mcp__Test_Server__write_note")
            .unwrap()
            .read_only
    );
    assert!(echo.description.contains("Echo text back."));

    let result = registry
        .call_tool("Test Server", "echo", json!({"text": "hi"}))
        .await
        .unwrap();
    assert!(!result.is_error);
    assert_eq!(result.content[0]["text"], "echo:hi");
    assert_eq!(result.structured_content.as_ref().unwrap()["echo"], "hi");
    let (success, content, code) = format_call_result(&result);
    assert!(success);
    assert!(code.is_none());
    assert!(content.contains("echo:hi"));

    let failed = registry
        .call_tool("Test Server", "fail", json!({"message": "x"}))
        .await
        .unwrap();
    assert!(failed.is_error);
    let (success, content, code) = format_call_result(&failed);
    assert!(!success);
    assert_eq!(code.as_deref(), Some("mcp_tool_error"));
    assert!(content.contains("boom"));

    let error = registry
        .call_tool("Test Server", "does_not_exist", json!({}))
        .await
        .unwrap_err();
    assert_eq!(error.code, "mcp_error");
    assert!(error.message.contains("-32602"));

    let _ = std::fs::remove_dir_all(workspace);
}

#[tokio::test]
async fn tool_filters_are_applied_after_discovery() {
    let workspace = temp_workspace();
    let mut config = stdio_config("filtered");
    config.enabled_tools = vec!["echo".into(), "fail".into()];
    config.disabled_tools = vec!["fail".into()];
    let registry = connect_all(&[config], &workspace, &[]).await.unwrap();
    let names: Vec<&str> = registry
        .tools
        .iter()
        .map(|tool| tool.qualified_name.as_str())
        .collect();
    assert_eq!(names, vec!["mcp__filtered__echo"]);
    let _ = std::fs::remove_dir_all(workspace);
}

#[tokio::test]
async fn startup_and_tool_timeouts_are_reported() {
    let workspace = temp_workspace();
    let mut slow = stdio_config("slow");
    slow.tool_timeout_ms = Some(50);
    let mut registry = connect_all(&[slow], &workspace, &[]).await.unwrap();
    let error = registry
        .call_tool("slow", "slow", json!({"sleep_ms": 600}))
        .await
        .unwrap_err();
    assert_eq!(error.code, "mcp_timeout");

    let mut failing_startup = stdio_config("missing");
    failing_startup.transport = McpTransport::Stdio {
        command: format!("definitely-not-a-real-mcp-command-{}", Uuid::new_v4()),
        args: vec![],
        env: BTreeMap::new(),
        env_vars: vec![],
        cwd: None,
    };
    let error = match connect_all(&[failing_startup.clone()], &workspace, &[]).await {
        Ok(_) => panic!("expected a required MCP server startup failure"),
        Err(error) => error,
    };
    assert_eq!(error.code, "mcp_server_failed");

    failing_startup.required = false;
    let optional = connect_all(&[failing_startup], &workspace, &[])
        .await
        .unwrap();
    assert!(optional.tools.is_empty());
    assert_eq!(optional.warnings.len(), 1);
    let _ = std::fs::remove_dir_all(workspace);
}

#[derive(Default)]
struct HttpState {
    init_calls: u32,
    list_calls: u32,
    call_calls: u32,
    expire_next_call: bool,
}

fn json_response(status: StatusCode, value: &Value) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(value.to_string()))
        .unwrap()
}

fn sse_response(body: String) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from(body))
        .unwrap()
}

async fn mcp_http_handler(
    State(state): State<Arc<Mutex<HttpState>>>,
    headers: HeaderMap,
    axum::Json(message): axum::Json<Value>,
) -> Response {
    if headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        != Some("Bearer test-token")
    {
        return json_response(StatusCode::UNAUTHORIZED, &json!({"error": "unauthorized"}));
    }
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    match method {
        "initialize" => {
            state.lock().unwrap().init_calls += 1;
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/json")
                .header("mcp-session-id", "test-session")
                .body(Body::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": "2025-03-26",
                            "capabilities": {"tools": {}},
                            "serverInfo": {"name": "test-http", "version": "0.1.0"}
                        }
                    })
                    .to_string(),
                ))
                .unwrap()
        }
        "notifications/initialized" => Response::builder()
            .status(StatusCode::ACCEPTED)
            .body(Body::empty())
            .unwrap(),
        "tools/list" => {
            if headers
                .get("mcp-protocol-version")
                .and_then(|value| value.to_str().ok())
                != Some("2025-03-26")
                || headers
                    .get("mcp-session-id")
                    .and_then(|value| value.to_str().ok())
                    != Some("test-session")
            {
                return json_response(StatusCode::BAD_REQUEST, &json!({"error": "bad session"}));
            }
            state.lock().unwrap().list_calls += 1;
            let notification = json!({
                "jsonrpc": "2.0",
                "method": "notifications/message",
                "params": {"level": "info", "data": "listing"}
            });
            let result = json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "tools": [{
                        "name": "echo",
                        "description": "Echo text back.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {"text": {"type": "string"}},
                            "required": ["text"]
                        },
                        "annotations": {"readOnlyHint": true}
                    }]
                }
            });
            sse_response(format!("data: {notification}\n\ndata: {result}\n\n"))
        }
        "tools/call" => {
            if state.lock().unwrap().expire_next_call {
                state.lock().unwrap().expire_next_call = false;
                return json_response(StatusCode::NOT_FOUND, &json!({"error": "session expired"}));
            }
            state.lock().unwrap().call_calls += 1;
            let text = message["params"]["arguments"]["text"]
                .as_str()
                .unwrap_or_default();
            json_response(
                StatusCode::OK,
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{"type": "text", "text": format!("http-echo:{text}")}],
                        "structuredContent": {"echo": text}
                    }
                }),
            )
        }
        other => json_response(
            StatusCode::OK,
            &json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32601, "message": format!("unknown method {other}")}
            }),
        ),
    }
}

#[tokio::test]
async fn streamable_http_uses_session_headers_sse_and_reinitializes() {
    let state = Arc::new(Mutex::new(HttpState {
        expire_next_call: true,
        ..HttpState::default()
    }));
    let app = Router::new()
        .route("/mcp", post(mcp_http_handler))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let mut http_headers = BTreeMap::new();
    http_headers.insert("authorization".into(), "Bearer test-token".into());
    let config = McpServerConfig {
        name: "http server".into(),
        transport: McpTransport::StreamableHttp {
            url: format!("http://{address}/mcp"),
            bearer_token_env_var: None,
            http_headers,
            env_http_headers: BTreeMap::new(),
        },
        enabled: true,
        required: true,
        startup_timeout_ms: Some(5_000),
        tool_timeout_ms: Some(5_000),
        enabled_tools: vec![],
        disabled_tools: vec![],
    };
    let workspace = temp_workspace();
    let mut registry = connect_all(&[config], &workspace, &[]).await.unwrap();
    assert_eq!(registry.tools.len(), 1);
    assert_eq!(registry.tools[0].qualified_name, "mcp__http_server__echo");
    assert!(registry.tools[0].read_only);
    assert_eq!(
        registry.tools[0].description,
        "[MCP 服务器 http server] Echo text back."
    );

    let result = registry
        .call_tool("http server", "echo", json!({"text": "hi"}))
        .await
        .unwrap();
    assert_eq!(result.content[0]["text"], "http-echo:hi");
    let state = state.lock().unwrap();
    assert_eq!(state.list_calls, 1);
    assert_eq!(state.call_calls, 1);
    // The first tools/call got a 404 (expired session); the client
    // re-initialized once and retried the call transparently.
    assert_eq!(state.init_calls, 2);
    let _ = std::fs::remove_dir_all(workspace);
}
