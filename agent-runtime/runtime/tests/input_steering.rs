//! End-to-end steering tests for the real runtime loop. The fake manager only
//! offers an input after a persisted tool result or a provisional final answer;
//! the runtime must accept it at the next safe boundary and call the model again.

use std::sync::{Arc, Mutex};

use axum::{
    Json, Router,
    body::Body,
    extract::State,
    http::{StatusCode, header},
    response::Response,
    routing::post,
};
use chrono::{Duration, Utc};
use nexora_agent_protocol::*;
use nexora_agent_runtime::{client::Client, runtime::AgentRuntime};
use serde_json::json;
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scenario {
    AfterTool,
    BeforeFinish,
}

struct ManagerState {
    run_id: Uuid,
    thread_id: Uuid,
    input_id: Uuid,
    scenario: Scenario,
    thread_seq: i64,
    event_seq: i64,
    ack_seq: u64,
    offer: bool,
    accepted_message: Option<Message>,
    accepted_at_safe_boundary: bool,
    model_requests: Vec<ModelRequest>,
    events: Vec<RuntimeEvent>,
}

impl ManagerState {
    fn control(&self) -> RuntimeControl {
        RuntimeControl {
            cancel_requested: false,
            permission_revoked: false,
            state: RunState::Running,
            lease_expires_at: Utc::now() + Duration::seconds(600),
            cancel_task_ids: Vec::new(),
            pending_inputs: if self.offer && self.accepted_message.is_none() {
                vec![PendingInput {
                    input_id: self.input_id,
                    position: 1,
                    content: "补充：请把新指示纳入本次回答".into(),
                    created_at: Utc::now(),
                }]
            } else {
                Vec::new()
            },
        }
    }
}

async fn bootstrap(State(state): State<Arc<Mutex<ManagerState>>>) -> Json<BootstrapResponse> {
    let state = state.lock().unwrap();
    let now = Utc::now();
    let (toolbox, tools) = if state.scenario == Scenario::AfterTool {
        (
            vec![ToolBinding {
                name: "mock_echo".into(),
                location: ToolLocation::Manager,
                policy: ToolPolicy::default(),
                config: None,
            }],
            vec![ToolDescriptor {
                name: "mock_echo".into(),
                description: "echo".into(),
                parameters: json!({"type":"object"}),
            }],
        )
    } else {
        (Vec::new(), Vec::new())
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
        spec: RunSpec {
            system_prompt: "test".into(),
            model: ModelBinding {
                model_id: Uuid::new_v4(),
                display_name: "test-model".into(),
            },
            environment: EnvironmentBinding::Empty,
            toolbox,
            mcp_servers: Vec::new(),
            context: ContextPolicy {
                max_context_chars: 60_000,
                output_reserve_chars: 8_192,
            },
            limits: RunLimits {
                max_tokens: None,
                max_cost: None,
            },
            output: OutputSpec::default(),
        },
        thread: ThreadSnapshot {
            id: state.thread_id,
            summary: None,
            summary_before_seq: 0,
            event_seq: state.event_seq,
            messages: vec![Message {
                id: Uuid::new_v4(),
                seq: Some(1),
                role: MessageRole::User,
                content: "开始执行".into(),
                status: MessageStatus::Complete,
                tool_calls: Vec::new(),
                tool_call_id: None,
                name: None,
                created_at: now,
            }],
        },
        tools,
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
    for agent_event in &request.events {
        if agent_event.client_seq <= state.ack_seq {
            continue;
        }
        state.ack_seq = agent_event.client_seq;
        state.event_seq += 1;
        if let RuntimeEvent::MessageCreated(payload) = &agent_event.event {
            state.thread_seq += 1;
            assignments.push(MessageSeqAssignment {
                message_id: payload.message.id,
                seq: state.thread_seq,
            });
        }
        let offer_now = match (&state.scenario, &agent_event.event) {
            (Scenario::AfterTool, RuntimeEvent::ToolCompleted(_)) => true,
            (Scenario::BeforeFinish, RuntimeEvent::StepCompleted(_)) => {
                state.model_requests.len() == 1
            }
            _ => false,
        };
        state.events.push(agent_event.event.clone());
        if offer_now {
            state.offer = true;
        }
    }
    Json(EventBatchResponse {
        protocol_version: PROTOCOL_VERSION,
        ack_seq: state.ack_seq,
        thread_event_seq: state.event_seq,
        assignments,
        control: state.control(),
    })
}

async fn heartbeat(State(state): State<Arc<Mutex<ManagerState>>>) -> Json<HeartbeatResponse> {
    let state = state.lock().unwrap();
    Json(HeartbeatResponse {
        protocol_version: PROTOCOL_VERSION,
        server_time: Utc::now(),
        control: state.control(),
    })
}

async fn accept_inputs(
    State(state): State<Arc<Mutex<ManagerState>>>,
    Json(request): Json<AcceptInputsRequest>,
) -> Json<AcceptInputsResponse> {
    let mut state = state.lock().unwrap();
    let mut messages = Vec::new();
    if request.input_ids.contains(&state.input_id) {
        if let Some(message) = &state.accepted_message {
            messages.push(message.clone());
        } else {
            state.accepted_at_safe_boundary = match state.scenario {
                Scenario::AfterTool => state.events.iter().any(|event| {
                    matches!(event, RuntimeEvent::MessageCreated(payload) if payload.message.role == MessageRole::Tool)
                }),
                Scenario::BeforeFinish => state.events.iter().any(|event| {
                    matches!(event, RuntimeEvent::StepCompleted(_))
                }),
            };
            state.thread_seq += 1;
            let message = Message {
                id: Uuid::new_v4(),
                seq: Some(state.thread_seq),
                role: MessageRole::User,
                content: "补充：请把新指示纳入本次回答".into(),
                status: MessageStatus::Complete,
                tool_calls: Vec::new(),
                tool_call_id: None,
                name: None,
                created_at: Utc::now(),
            };
            state.accepted_message = Some(message.clone());
            messages.push(message);
        }
    }
    Json(AcceptInputsResponse {
        protocol_version: PROTOCOL_VERSION,
        messages,
    })
}

async fn model_calls(
    State(state): State<Arc<Mutex<ManagerState>>>,
    Json(request): Json<ModelRequest>,
) -> Response {
    let mut state = state.lock().unwrap();
    state.model_requests.push(request);
    let call_no = state.model_requests.len();
    let mut events = vec![ModelStreamEvent::Started(ModelStarted {
        model_call_id: Uuid::new_v4(),
    })];
    if state.scenario == Scenario::AfterTool && call_no == 1 {
        events.push(ModelStreamEvent::ToolCallDelta(ModelToolCallDelta {
            index: 0,
            id: Some("call_echo".into()),
            name: Some("mock_echo".into()),
            arguments_delta: "{}".into(),
        }));
        events.push(ModelStreamEvent::Finished(ModelFinished {
            finish_reason: FinishReason::ToolCalls,
        }));
    } else {
        events.push(ModelStreamEvent::TextDelta(ModelTextDelta {
            delta: if call_no == 1 {
                "provisional".into()
            } else {
                "final".into()
            },
        }));
        events.push(ModelStreamEvent::Finished(ModelFinished {
            finish_reason: FinishReason::Stop,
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

async fn tool_calls() -> Json<ToolCallResponse> {
    Json(ToolCallResponse {
        protocol_version: PROTOCOL_VERSION,
        call_id: "call_echo".into(),
        success: true,
        content: "{\"ok\":true}".into(),
        error_code: None,
        error_message: None,
    })
}

async fn run_scenario(scenario: Scenario) -> (String, Arc<Mutex<ManagerState>>) {
    let workspace = std::env::temp_dir().join(format!("nexora-input-rt-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&workspace).unwrap();
    let run_id = Uuid::new_v4();
    let state = Arc::new(Mutex::new(ManagerState {
        run_id,
        thread_id: Uuid::new_v4(),
        input_id: Uuid::new_v4(),
        scenario,
        thread_seq: 1,
        event_seq: 0,
        ack_seq: 0,
        offer: false,
        accepted_message: None,
        accepted_at_safe_boundary: false,
        model_requests: Vec::new(),
        events: Vec::new(),
    }));
    let base = format!("/internal/agent-runtime/v1/runs/{run_id}");
    let app = Router::new()
        .route(&format!("{base}/bootstrap"), post(bootstrap))
        .route(&format!("{base}/events"), post(events))
        .route(&format!("{base}/heartbeat"), post(heartbeat))
        .route(&format!("{base}/accept-inputs"), post(accept_inputs))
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
    let _ = std::fs::remove_dir_all(workspace);
    (completed.output_text, state)
}

#[tokio::test]
async fn steering_is_appended_after_the_complete_tool_result() {
    let (output, state) = run_scenario(Scenario::AfterTool).await;
    assert_eq!(output, "final");
    let state = state.lock().unwrap();
    assert!(state.accepted_at_safe_boundary);
    assert_eq!(state.model_requests.len(), 2);
    let roles: Vec<ModelRole> = state.model_requests[1]
        .messages
        .iter()
        .filter(|message| message.role != ModelRole::System)
        .map(|message| message.role.clone())
        .collect();
    assert_eq!(
        roles,
        vec![
            ModelRole::User,
            ModelRole::Assistant,
            ModelRole::Tool,
            ModelRole::User
        ]
    );
    assert_eq!(
        state.model_requests[1].messages.last().unwrap().content,
        "补充：请把新指示纳入本次回答"
    );
}

#[tokio::test]
async fn steering_before_finish_supersedes_the_provisional_answer() {
    let (output, state) = run_scenario(Scenario::BeforeFinish).await;
    assert_eq!(output, "final");
    let state = state.lock().unwrap();
    assert!(state.accepted_at_safe_boundary);
    assert_eq!(state.model_requests.len(), 2);
    let roles: Vec<ModelRole> = state.model_requests[1]
        .messages
        .iter()
        .filter(|message| message.role != ModelRole::System)
        .map(|message| message.role.clone())
        .collect();
    assert_eq!(
        roles,
        vec![ModelRole::User, ModelRole::Assistant, ModelRole::User]
    );
    let assistant = state.model_requests[1]
        .messages
        .iter()
        .find(|message| message.role == ModelRole::Assistant)
        .unwrap();
    assert_eq!(assistant.content, "provisional");
    assert_eq!(
        state.model_requests[1].messages.last().unwrap().content,
        "补充：请把新指示纳入本次回答"
    );
}
