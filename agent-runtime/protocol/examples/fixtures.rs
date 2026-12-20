//! Writes the golden protocol fixtures used by `tests/contract.rs`.
//! Run: `cargo run -p nexora-agent-protocol --example fixtures -- <out-dir>`

use chrono::{DateTime, Utc};
use nexora_agent_protocol::*;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use uuid::Uuid;

fn dt(seconds: u32) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-12-18T00:00:00Z")
        .unwrap()
        .with_timezone(&Utc)
        + chrono::Duration::seconds(seconds as i64)
}

fn id(n: u128) -> Uuid {
    Uuid::from_u128(0x0a00_0000_0000_0000_0000_0000_0000_0000 + n)
}

fn main() {
    let out = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("protocol/tests/fixtures"));
    std::fs::create_dir_all(&out).unwrap();

    let run = RunView {
        id: id(1),
        thread_id: id(2),
        attempt: 1,
        state: RunState::Running,
        error_code: None,
        error_message: None,
        cancel_requested: false,
        created_at: dt(0),
        started_at: Some(dt(1)),
        finished_at: None,
        usage: TokenUsage::default(),
    };
    let user_message = Message {
        id: id(3),
        seq: Some(1),
        role: MessageRole::User,
        content: "请检查当前工作空间。".into(),
        status: MessageStatus::Complete,
        tool_calls: vec![],
        tool_call_id: None,
        name: None,
        created_at: dt(0),
    };
    let spec = RunSpec {
        system_prompt: "你是测试智能体。".into(),
        model: ModelBinding {
            model_id: id(10),
            display_name: "mock-model".into(),
        },
        environment: EnvironmentBinding::WorkspaceSnapshot {
            snapshot_id: "snapshot-1".into(),
            workspace_name: Some("mock-workspace".into()),
        },
        toolbox: vec![ToolBinding {
            name: "read".into(),
            location: ToolLocation::Container,
            policy: ToolPolicy {
                read_only: true,
                requires_approval: false,
                max_calls: None,
            },
            config: None,
        }],
        mcp_servers: vec![
            McpServerConfig {
                name: "demo".into(),
                transport: McpTransport::Stdio {
                    command: "npx".into(),
                    args: vec![
                        "-y".into(),
                        "@modelcontextprotocol/server-everything".into(),
                    ],
                    env: BTreeMap::new(),
                    env_vars: vec![],
                    cwd: None,
                },
                enabled: true,
                required: false,
                startup_timeout_ms: Some(10_000),
                tool_timeout_ms: Some(60_000),
                enabled_tools: vec![],
                disabled_tools: vec![],
            },
            McpServerConfig {
                name: "gateway".into(),
                transport: McpTransport::StreamableHttp {
                    url: "https://mcp.example.test/mcp".into(),
                    bearer_token_env_var: Some("NEXORA_MCP_TOKEN".into()),
                    http_headers: BTreeMap::new(),
                    env_http_headers: BTreeMap::new(),
                },
                enabled: true,
                required: false,
                startup_timeout_ms: None,
                tool_timeout_ms: None,
                enabled_tools: vec!["search".into()],
                disabled_tools: vec![],
            },
        ],
        context: ContextPolicy::default(),
        limits: RunLimits {
            max_tokens: None,
            max_cost: None,
        },
        output: OutputSpec::default(),
    };
    let bootstrap = BootstrapResponse {
        protocol_version: PROTOCOL_VERSION,
        server_time: dt(1),
        run: run.clone(),
        spec,
        thread: ThreadSnapshot {
            id: id(2),
            summary: None,
            summary_before_seq: 0,
            event_seq: 2,
            messages: vec![user_message.clone()],
        },
        tools: vec![ToolDescriptor {
            name: "read".into(),
            description: "按行范围读取 UTF-8 文本并返回文件版本。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "start_line": {"type": "integer", "minimum": 1},
                    "end_line": {"type": "integer", "minimum": 1}
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        }],
        workspace: Some(WorkspaceSnapshot {
            snapshot_id: "snapshot-1".into(),
            workspace_name: Some("mock-workspace".into()),
        }),
        lease: LeaseInfo {
            lease_expires_at: dt(30),
            heartbeat_interval_ms: 10_000,
        },
        checkpoint: None,
    };
    write(
        &out,
        "bootstrap_request.json",
        &BootstrapRequest {
            protocol_version: PROTOCOL_VERSION,
            attempt: 1,
        },
    );
    write(&out, "bootstrap_response.json", &bootstrap);

    let assistant = Message {
        id: id(4),
        seq: None,
        role: MessageRole::Assistant,
        content: String::new(),
        status: MessageStatus::Streaming,
        tool_calls: vec![],
        tool_call_id: None,
        name: None,
        created_at: dt(2),
    };
    let batch = EventBatchRequest {
        protocol_version: PROTOCOL_VERSION,
        attempt: 1,
        events: vec![
            AgentEvent {
                client_seq: 1,
                event: RuntimeEvent::MessageCreated(MessageCreatedPayload {
                    message: assistant.clone(),
                }),
            },
            AgentEvent {
                client_seq: 2,
                event: RuntimeEvent::MessageDelta(MessageDeltaPayload {
                    message_id: assistant.id,
                    delta: "我先查看".into(),
                }),
            },
            AgentEvent {
                client_seq: 3,
                event: RuntimeEvent::ToolStarted(ToolStartedPayload {
                    tool_call_id: "call_1".into(),
                    name: "read".into(),
                    location: "container".into(),
                }),
            },
            AgentEvent {
                client_seq: 4,
                event: RuntimeEvent::TaskStarted(TaskStartedPayload {
                    task_id: id(30),
                    tool_call_id: Some("call_1".into()),
                    command: "ls -1".into(),
                    workdir: String::new(),
                    mode: TaskMode::Sync,
                    pid: Some(123),
                }),
            },
            AgentEvent {
                client_seq: 5,
                event: RuntimeEvent::TaskFinished(TaskFinishedPayload {
                    task_id: id(30),
                    tool_call_id: Some("call_1".into()),
                    state: TaskState::Succeeded,
                    exit_code: Some(0),
                    duration_ms: 12,
                }),
            },
        ],
    };
    write(&out, "event_batch_request.json", &batch);
    let batch_response = EventBatchResponse {
        protocol_version: PROTOCOL_VERSION,
        ack_seq: 5,
        thread_event_seq: 5,
        assignments: vec![MessageSeqAssignment {
            message_id: assistant.id,
            seq: 2,
        }],
        control: RuntimeControl {
            cancel_requested: false,
            permission_revoked: false,
            state: RunState::Running,
            lease_expires_at: dt(30),
            cancel_task_ids: vec![],
            pending_inputs: vec![],
        },
    };
    write(&out, "event_batch_response.json", &batch_response);
    let pending_input = PendingInput {
        input_id: id(40),
        position: 2,
        content: "请优先检查权限边界。".into(),
        created_at: dt(3),
    };
    write(
        &out,
        "accept_inputs_request.json",
        &AcceptInputsRequest {
            protocol_version: PROTOCOL_VERSION,
            attempt: 1,
            input_ids: vec![pending_input.input_id],
        },
    );
    write(
        &out,
        "accept_inputs_response.json",
        &AcceptInputsResponse {
            protocol_version: PROTOCOL_VERSION,
            messages: vec![Message {
                id: id(41),
                seq: Some(3),
                role: MessageRole::User,
                content: pending_input.content,
                status: MessageStatus::Complete,
                tool_calls: vec![],
                tool_call_id: None,
                name: None,
                created_at: dt(3),
            }],
        },
    );
    let stream_event = StreamEvent {
        seq: 5,
        run_id: Some(id(1)),
        event: RuntimeEvent::MessageDelta(MessageDeltaPayload {
            message_id: assistant.id,
            delta: "我先查看".into(),
        }),
        created_at: dt(2),
    };
    write(&out, "stream_event.json", &stream_event);

    let model_request = ModelRequest {
        protocol_version: PROTOCOL_VERSION,
        attempt: 1,
        client_request_id: id(20),
        step_no: 1,
        messages: vec![
            ModelMessage {
                role: ModelRole::System,
                content: "你是测试智能体。".into(),
                tool_calls: vec![],
                tool_call_id: None,
            },
            ModelMessage {
                role: ModelRole::User,
                content: user_message.content.clone(),
                tool_calls: vec![],
                tool_call_id: None,
            },
        ],
        tools: vec![ToolDefinition {
            name: "read".into(),
            description: "按行范围读取 UTF-8 文本并返回文件版本。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "start_line": {"type": "integer", "minimum": 1},
                    "end_line": {"type": "integer", "minimum": 1}
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        }],
    };
    write(&out, "model_request.json", &model_request);

    let model_stream = vec![
        ModelStreamEvent::Started(ModelStarted {
            model_call_id: id(21),
        }),
        ModelStreamEvent::ToolCallDelta(ModelToolCallDelta {
            index: 0,
            id: Some("call_1".into()),
            name: Some("read".into()),
            arguments_delta: "{\"path\":\"README.md\"}".into(),
        }),
        ModelStreamEvent::Usage(ModelUsage {
            usage: TokenUsage {
                input_tokens: 120,
                cache_hit_input_tokens: 0,
                output_tokens: 8,
            },
        }),
        ModelStreamEvent::Finished(ModelFinished {
            finish_reason: FinishReason::ToolCalls,
        }),
    ];
    write(&out, "model_stream.json", &model_stream);

    let commit = WorkspaceCommitRequest {
        protocol_version: PROTOCOL_VERSION,
        attempt: 1,
        commit_id: id(30),
        tool_call_id: None,
        changes: vec![
            WorkspaceChange {
                path: "notes/hello.md".into(),
                action: ChangeAction::Upsert,
                base_version: None,
                content: Some("hello\n".into()),
                content_type: Some("text/plain".into()),
            },
            WorkspaceChange {
                path: "old.txt".into(),
                action: ChangeAction::Delete,
                base_version: Some(
                    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into(),
                ),
                content: None,
                content_type: None,
            },
        ],
    };
    write(&out, "workspace_commit_request.json", &commit);
    let commit_response = WorkspaceCommitResponse {
        protocol_version: PROTOCOL_VERSION,
        commit_id: id(30),
        applied: true,
        results: vec![WorkspaceChangeResult {
            path: "notes/hello.md".into(),
            status: ChangeStatus::Applied,
            version: Some(
                "5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03".into(),
            ),
            current_version: None,
            error_code: None,
            error_message: None,
        }],
    };
    write(&out, "workspace_commit_response.json", &commit_response);
    let finish = FinishRequest {
        protocol_version: PROTOCOL_VERSION,
        attempt: 1,
        outcome: FinishOutcome::Completed,
        result: Some(FinishResult {
            output_text: "已完成。".into(),
            structured: None,
        }),
        error: None,
    };
    write(&out, "finish_request.json", &finish);
    write(
        &out,
        "finish_response.json",
        &FinishResponse {
            protocol_version: PROTOCOL_VERSION,
            state: RunState::Completed,
        },
    );
    write(
        &out,
        "error_response.json",
        &ErrorResponse {
            protocol_version: PROTOCOL_VERSION,
            error: ProtocolError {
                code: "attempt_stale".into(),
                message: "this token belongs to another attempt".into(),
                retryable: false,
                details: None,
            },
            request_id: None,
        },
    );
}

fn write<T: serde::Serialize>(out: &Path, name: &str, value: &T) {
    let json = serde_json::to_string_pretty(value).unwrap();
    std::fs::write(out.join(name), format!("{json}\n")).unwrap();
}
