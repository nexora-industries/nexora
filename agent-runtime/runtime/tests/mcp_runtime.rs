//! End-to-end runtime test: a fake manager drives the real main loop, which
//! discovers an MCP tool over stdio, exposes it to the model as
//! `mcp__<server>__<tool>`, calls it and reports the result.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    body::Body,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use chrono::{Duration, Utc};
use nexora_agent_protocol::*;
use nexora_agent_runtime::client::Client;
use nexora_agent_runtime::runtime::AgentRuntime;
use serde_json::json;
use uuid::Uuid;

const SERVER_BIN: &str = env!("CARGO_BIN_EXE_nexora-mcp-test-server");

struct ManagerState {
    run_id: Uuid,
    thread_id: Uuid,
    thread_seq: i64,
    event_seq: i64,
    model_requests: Vec<ModelRequest>,
    events: Vec<RuntimeEvent>,
    tool_calls: u32,
}

fn control() -> RuntimeControl {
    RuntimeControl {
        cancel_requested: false,
        permission_revoked: false,
        state: RunState::Running,
        lease_expires_at: Utc::now() + Duration::seconds(600),
        cancel_task_ids: Vec::new(),
        pending_inputs: Vec::new(),
    }
}

async fn bootstrap(State(state): State<Arc<Mutex<ManagerState>>>) -> Json<BootstrapResponse> {
    let state = state.lock().unwrap();
    let now = Utc::now();
    let config = McpServerConfig {
        name: "Test Server".into(),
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
    };
    let spec = RunSpec {
        system_prompt: "test".into(),
        model: ModelBinding {
            model_id: Uuid::new_v4(),
            display_name: "test-model".into(),
        },
        environment: EnvironmentBinding::Empty,
        toolbox: vec![],
        mcp_servers: vec![config],
        context: ContextPolicy {
            max_context_chars: 60_000,
            output_reserve_chars: 8_192,
        },
        limits: RunLimits {
            max_tokens: None,
            max_cost: None,
        },
        output: OutputSpec::default(),
    };
    Json(BootstrapResponse {
        protocol_version: PROTOCOL_VERSION,
        server_time: now,
        run: RunView {
            id: state.run_id,
            thread_id: state.thread_id,
            attempt: 1,
            state: RunState::Running,
            error_code: None,
            error_message: None,
            cancel_requested: false,
            created_at: now,
            started_at: Some(now),
            finished_at: None,
            usage: TokenUsage::default(),
        },
        spec,
        thread: ThreadSnapshot {
            id: state.thread_id,
            summary: None,
            summary_before_seq: 0,
            event_seq: state.event_seq,
            messages: vec![Message {
                id: Uuid::new_v4(),
                seq: Some(1),
                role: MessageRole::User,
                content: "run the echo tool".into(),
                status: MessageStatus::Complete,
                tool_calls: vec![],
                tool_call_id: None,
                name: None,
                created_at: now,
            }],
        },
        tools: vec![],
        workspace: None,
        lease: LeaseInfo {
            lease_expires_at: now + Duration::seconds(600),
            heartbeat_interval_ms: 10_000,
        },
        checkpoint: None,
    })
}

async fn events(
    State(state): State<Arc<Mutex<ManagerState>>>,
    Json(request): Json<EventBatchRequest>,
) -> Json<EventBatchResponse> {
    let mut state = state.lock().unwrap();
    let mut assignments = Vec::new();
    let mut ack = 0;
    for agent_event in &request.events {
        ack = agent_event.client_seq;
        state.event_seq += 1;
        if let RuntimeEvent::MessageCreated(payload) = &agent_event.event {
            state.thread_seq += 1;
            assignments.push(MessageSeqAssignment {
                message_id: payload.message.id,
                seq: state.thread_seq,
            });
        }
        state.events.push(agent_event.event.clone());
    }
    Json(EventBatchResponse {
        protocol_version: PROTOCOL_VERSION,
        ack_seq: ack,
        thread_event_seq: state.event_seq,
        assignments,
        control: control(),
    })
}

async fn heartbeat(State(state): State<Arc<Mutex<ManagerState>>>) -> Json<HeartbeatResponse> {
    let _ = state;
    Json(HeartbeatResponse {
        protocol_version: PROTOCOL_VERSION,
        server_time: Utc::now(),
        control: control(),
    })
}

async fn model_calls(
    State(state): State<Arc<Mutex<ManagerState>>>,
    Json(request): Json<ModelRequest>,
) -> Response {
    let has_tool_result = request
        .messages
        .iter()
        .any(|message| message.role == ModelRole::Tool);
    state.lock().unwrap().model_requests.push(request);
    let mut events = vec![ModelStreamEvent::Started(ModelStarted {
        model_call_id: Uuid::new_v4(),
    })];
    if has_tool_result {
        events.push(ModelStreamEvent::TextDelta(ModelTextDelta {
            delta: "done".into(),
        }));
        events.push(ModelStreamEvent::Finished(ModelFinished {
            finish_reason: FinishReason::Stop,
        }));
    } else {
        events.push(ModelStreamEvent::ToolCallDelta(ModelToolCallDelta {
            index: 0,
            id: Some("call_mcp_echo".into()),
            name: Some("mcp__Test_Server__echo".into()),
            arguments_delta: json!({"text": "hi"}).to_string(),
        }));
        events.push(ModelStreamEvent::Finished(ModelFinished {
            finish_reason: FinishReason::ToolCalls,
        }));
    }
    let mut body = String::new();
    for event in events {
        body.push_str("data: ");
        body.push_str(&serde_json::to_string(&event).unwrap());
        body.push_str("\n\n");
    }
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from(body))
        .unwrap()
}

async fn tool_calls(State(state): State<Arc<Mutex<ManagerState>>>) -> impl IntoResponse {
    state.lock().unwrap().tool_calls += 1;
    Json(json!({
        "protocol_version": 1,
        "call_id": "unexpected",
        "success": false,
        "content": "MCP tools must not go through the manager tool gateway",
        "error_code": "unexpected_manager_tool_call"
    }))
}

#[tokio::test]
async fn runtime_exposes_and_executes_mcp_tools_end_to_end() {
    let workspace = std::env::temp_dir().join(format!("nexora-mcp-rt-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&workspace).unwrap();
    let run_id = Uuid::new_v4();
    let thread_id = Uuid::new_v4();
    let state = Arc::new(Mutex::new(ManagerState {
        run_id,
        thread_id,
        thread_seq: 1,
        event_seq: 0,
        model_requests: Vec::new(),
        events: Vec::new(),
        tool_calls: 0,
    }));
    let base = format!("/internal/agent-runtime/v1/runs/{run_id}");
    let app = Router::new()
        .route(&format!("{base}/bootstrap"), post(bootstrap))
        .route(&format!("{base}/events"), post(events))
        .route(&format!("{base}/heartbeat"), post(heartbeat))
        .route(&format!("{base}/model-calls"), post(model_calls))
        .route(&format!("{base}/tool-calls"), post(tool_calls))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let client = Client::new(&format!("http://{address}"), run_id, 1, "test-token").unwrap();
    let boot = client.bootstrap().await.unwrap();
    let mut runtime = AgentRuntime::new(client, boot, workspace.clone(), 1).unwrap();
    let completed = runtime.drive().await.unwrap();
    assert_eq!(completed.output_text, "done");

    let state = state.lock().unwrap();
    assert_eq!(
        state.tool_calls, 0,
        "MCP tools are executed by the runtime, not the manager gateway"
    );
    assert_eq!(state.model_requests.len(), 2);
    let first = &state.model_requests[0];
    let descriptor = first
        .tools
        .iter()
        .find(|tool| tool.name == "mcp__Test_Server__echo")
        .expect("qualified MCP tool is offered to the model");
    assert!(descriptor.description.contains("Echo text back."));
    assert_eq!(
        descriptor.parameters["required"][0], "text",
        "MCP inputSchema is forwarded to the model"
    );
    assert!(
        state.events.iter().any(|event| matches!(
            event,
            RuntimeEvent::ToolStarted(payload)
                if payload.name == "mcp__Test_Server__echo" && payload.location == "mcp"
        )),
        "tool_started reports the mcp location"
    );
    assert!(
        state.events.iter().any(|event| matches!(
            event,
            RuntimeEvent::ToolCompleted(payload)
                if payload.name == "mcp__Test_Server__echo"
                    && payload.content.contains("echo:hi")
                    && payload.success
        )),
        "tool_completed carries the MCP result"
    );
    assert!(
        state.events.iter().any(|event| matches!(
            event,
            RuntimeEvent::MessageCreated(payload)
                if payload.message.role == MessageRole::Tool
                    && payload.message.content.contains("echo:hi")
        )),
        "the MCP result is stored as a tool message for the next model turn"
    );
    let _ = std::fs::remove_dir_all(workspace);
}
