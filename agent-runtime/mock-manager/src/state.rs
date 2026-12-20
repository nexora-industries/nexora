//! In-memory state for the contract mock. It implements the manager side of
//! `agent-runtime` protocol v1 narrowly: enough to develop and test the
//! standalone agent without a database, Docker or a real model provider.

use chrono::{Duration, Utc};
use nexora_agent_protocol::*;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

pub const MOCK_TOKEN: &str = "nexora-dev-run-token";
const RUN_UUID: u128 = 0x0100_0000_0000_0000_0000_0000_0000_0001;
const THREAD_UUID: u128 = 0x0100_0000_0000_0000_0000_0000_0000_0002;
const USER_MESSAGE_UUID: u128 = 0x0100_0000_0000_0000_0000_0000_0000_0003;
const MODEL_UUID: u128 = 0x0100_0000_0000_0000_0000_0000_0000_0004;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Script {
    List,
    Patch,
    Text,
}

pub struct MockState {
    pub run_id: Uuid,
    pub thread_id: Uuid,
    pub attempt: u32,
    pub token: String,
    pub state: RunState,
    pub cancel_requested: bool,
    pub permission_revoked: bool,
    pub spec: RunSpec,
    pub messages: Vec<Message>,
    pub events: Vec<StreamEvent>,
    pub event_seq: i64,
    pub message_seq: i64,
    pub ack_seq: u64,
    pub summary: Option<String>,
    pub summary_before_seq: i64,
    pub files: BTreeMap<String, String>,
    pub model_calls: HashMap<Uuid, String>,
    pub tool_calls: HashMap<String, ToolCallResponse>,
    pub commits: HashMap<Uuid, WorkspaceCommitResponse>,
    pub pending_inputs: Vec<PendingInput>,
    pub accepted_inputs: HashMap<Uuid, Message>,
    pub finish: Option<FinishRequest>,
    pub script: Script,
    pub steps: Vec<StepCompletedPayload>,
}

pub fn default_state(script: Script) -> MockState {
    let run_id = Uuid::from_u128(RUN_UUID);
    let thread_id = Uuid::from_u128(THREAD_UUID);
    let created_at = Utc::now();
    let mut messages = vec![Message {
        id: Uuid::from_u128(USER_MESSAGE_UUID),
        seq: Some(1),
        role: MessageRole::User,
        content: "请检查当前工作空间，然后简要汇报。".into(),
        status: MessageStatus::Complete,
        tool_calls: vec![],
        tool_call_id: None,
        name: None,
        created_at,
    }];
    if script == Script::Patch {
        messages[0].content = "请在工作空间创建 MOCK_RESULT.md，然后简要汇报。".into();
    }
    let spec = RunSpec {
        system_prompt: "你是测试智能体。使用提供的工具检查工作空间，完成后简短总结。".into(),
        model: ModelBinding {
            model_id: Uuid::from_u128(MODEL_UUID),
            display_name: "mock-model".into(),
        },
        environment: EnvironmentBinding::WorkspaceSnapshot {
            snapshot_id: "mock-snapshot-1".into(),
            workspace_name: Some("mock-workspace".into()),
        },
        toolbox: toolbox(),
        mcp_servers: vec![],
        context: ContextPolicy {
            max_context_chars: 20_000,
            output_reserve_chars: 2_000,
        },
        limits: RunLimits {
            max_tokens: None,
            max_cost: None,
        },
        output: OutputSpec { json_schema: None },
    };
    MockState {
        run_id,
        thread_id,
        attempt: 1,
        token: MOCK_TOKEN.into(),
        state: RunState::Running,
        cancel_requested: false,
        permission_revoked: false,
        spec,
        messages,
        events: Vec::new(),
        event_seq: 0,
        message_seq: 1,
        ack_seq: 0,
        summary: None,
        summary_before_seq: 0,
        files: BTreeMap::new(),
        model_calls: HashMap::new(),
        tool_calls: HashMap::new(),
        commits: HashMap::new(),
        pending_inputs: Vec::new(),
        accepted_inputs: HashMap::new(),
        finish: None,
        script,
        steps: Vec::new(),
    }
    .with_started()
}

impl MockState {
    fn with_started(mut self) -> Self {
        self.push_event(None, RuntimeEvent::RunUpdated(self.run_view()));
        self
    }

    pub fn run_view(&self) -> RunView {
        let now = Utc::now();
        RunView {
            id: self.run_id,
            thread_id: self.thread_id,
            attempt: self.attempt,
            state: self.state,
            error_code: None,
            error_message: None,
            cancel_requested: self.cancel_requested,
            created_at: now,
            started_at: Some(now),
            finished_at: if self.state.is_terminal() {
                Some(now)
            } else {
                None
            },
            usage: TokenUsage::default(),
        }
    }

    pub fn control(&self) -> RuntimeControl {
        RuntimeControl {
            cancel_requested: self.cancel_requested,
            permission_revoked: self.permission_revoked,
            state: self.state,
            lease_expires_at: Utc::now() + Duration::seconds(30),
            cancel_task_ids: Vec::new(),
            pending_inputs: self.pending_inputs.clone(),
        }
    }

    pub fn accept_inputs(&mut self, input_ids: &[Uuid]) -> Vec<Message> {
        let mut input_ids = input_ids.to_vec();
        input_ids.sort_by_key(|input_id| {
            self.pending_inputs
                .iter()
                .find(|input| &input.input_id == input_id)
                .map(|input| input.position)
                .unwrap_or(i64::MAX)
        });
        let mut accepted = Vec::new();
        for input_id in input_ids {
            if let Some(message) = self.accepted_inputs.get(&input_id) {
                accepted.push(message.clone());
                continue;
            }
            let Some(index) = self
                .pending_inputs
                .iter()
                .position(|input| input.input_id == input_id)
            else {
                continue;
            };
            let input = self.pending_inputs.remove(index);
            self.message_seq += 1;
            let message = Message {
                id: Uuid::new_v4(),
                seq: Some(self.message_seq),
                role: MessageRole::User,
                content: input.content,
                status: MessageStatus::Complete,
                tool_calls: vec![],
                tool_call_id: None,
                name: None,
                created_at: input.created_at,
            };
            self.messages.push(message.clone());
            self.push_event(
                Some(self.run_id),
                RuntimeEvent::MessageCreated(MessageCreatedPayload {
                    message: message.clone(),
                }),
            );
            self.accepted_inputs.insert(input_id, message.clone());
            accepted.push(message);
        }
        accepted.sort_by_key(|message| message.seq);
        accepted
    }

    pub fn heartbeat_interval_ms(&self) -> u64 {
        10_000
    }

    pub fn bootstrap(&self) -> BootstrapResponse {
        BootstrapResponse {
            protocol_version: PROTOCOL_VERSION,
            server_time: Utc::now(),
            run: self.run_view(),
            spec: self.spec.clone(),
            thread: ThreadSnapshot {
                id: self.thread_id,
                summary: self.summary.clone(),
                summary_before_seq: self.summary_before_seq,
                event_seq: self.event_seq,
                messages: self.messages.clone(),
            },
            tools: tool_descriptors(),
            workspace: match &self.spec.environment {
                EnvironmentBinding::WorkspaceSnapshot {
                    snapshot_id,
                    workspace_name,
                } => Some(WorkspaceSnapshot {
                    snapshot_id: snapshot_id.clone(),
                    workspace_name: workspace_name.clone(),
                }),
                EnvironmentBinding::Empty => None,
            },
            lease: LeaseInfo {
                lease_expires_at: Utc::now() + Duration::seconds(30),
                heartbeat_interval_ms: self.heartbeat_interval_ms(),
            },
            checkpoint: Some(RunCheckpoint {
                steps_used: self.steps.len() as u32,
                tool_calls_used: self.tool_calls.len() as u32,
                ..RunCheckpoint::default()
            }),
        }
    }

    pub fn push_event(&mut self, run_id: Option<Uuid>, event: RuntimeEvent) -> i64 {
        self.event_seq += 1;
        let seq = self.event_seq;
        self.events.push(StreamEvent {
            seq,
            run_id: run_id.or(Some(self.run_id)),
            event,
            created_at: Utc::now(),
        });
        seq
    }

    pub fn append_events(
        &mut self,
        events: &[AgentEvent],
    ) -> Result<Vec<MessageSeqAssignment>, ProtocolError> {
        if self.state.is_terminal() {
            return Err(err("run_terminal", "run is already terminal"));
        }
        for event in events {
            if event.client_seq <= self.ack_seq {
                continue;
            }
            if event.client_seq != self.ack_seq + 1 {
                return Err(err(
                    "event_sequence_gap",
                    &format!(
                        "expected client_seq {}, got {}",
                        self.ack_seq + 1,
                        event.client_seq
                    ),
                ));
            }
            self.apply_event(&event.event)?;
            self.ack_seq = event.client_seq;
        }
        let assignments = self.assignments_for(events);
        Ok(assignments)
    }

    fn assignments_for(&self, events: &[AgentEvent]) -> Vec<MessageSeqAssignment> {
        events
            .iter()
            .filter_map(|event| match &event.event {
                RuntimeEvent::MessageCreated(p) => self
                    .messages
                    .iter()
                    .find(|m| m.id == p.message.id)
                    .and_then(|m| m.seq)
                    .map(|seq| MessageSeqAssignment {
                        message_id: p.message.id,
                        seq,
                    }),
                _ => None,
            })
            .collect()
    }

    fn apply_event(&mut self, event: &RuntimeEvent) -> Result<(), ProtocolError> {
        match event {
            RuntimeEvent::RunUpdated(_) => {
                return Err(err("event_not_allowed", "run.updated is manager-only"));
            }
            RuntimeEvent::MessageCreated(payload) => {
                if self.messages.iter().any(|m| m.id == payload.message.id) {
                    return Err(err("message_exists", "message id already exists"));
                }
                let mut message = payload.message.clone();
                self.message_seq += 1;
                message.seq = Some(self.message_seq);
                self.messages.push(message.clone());
                self.push_event(
                    None,
                    RuntimeEvent::MessageCreated(MessageCreatedPayload { message }),
                );
            }
            RuntimeEvent::MessageDelta(payload) => {
                let message = self
                    .messages
                    .iter_mut()
                    .find(|m| m.id == payload.message_id)
                    .ok_or_else(|| err("message_not_found", "delta for unknown message"))?;
                message.content.push_str(&payload.delta);
                let message = message.clone();
                self.push_event(None, RuntimeEvent::MessageDelta(payload.clone()));
                let _ = message;
            }
            RuntimeEvent::MessageCompleted(payload) => {
                let message = self
                    .messages
                    .iter_mut()
                    .find(|m| m.id == payload.message.id)
                    .ok_or_else(|| err("message_not_found", "completion for unknown message"))?;
                message.content = payload.message.content.clone();
                message.status = payload.message.status;
                message.tool_calls = payload.message.tool_calls.clone();
                message.name = payload.message.name.clone();
                message.tool_call_id = payload.message.tool_call_id.clone();
                let message = message.clone();
                self.push_event(
                    None,
                    RuntimeEvent::MessageCompleted(MessageCompletedPayload { message }),
                );
            }
            RuntimeEvent::ContextCompacted(payload) => {
                if payload.through_seq < self.summary_before_seq
                    || payload.through_seq > self.message_seq
                {
                    return Err(err(
                        "invalid_compaction",
                        "through_seq does not cover existing messages",
                    ));
                }
                self.summary = Some(payload.summary.clone());
                self.summary_before_seq = payload.through_seq;
                self.push_event(None, RuntimeEvent::ContextCompacted(payload.clone()));
            }
            RuntimeEvent::StepCompleted(payload) => {
                self.steps.push(payload.clone());
                self.push_event(None, RuntimeEvent::StepCompleted(payload.clone()));
            }
            other => {
                self.push_event(None, other.clone());
            }
        }
        Ok(())
    }

    pub fn model_stream(&mut self, request: &ModelRequest) -> Result<String, ProtocolError> {
        if let Some(body) = self.model_calls.get(&request.client_request_id) {
            return Ok(body.clone());
        }
        if self.state.is_terminal() {
            return Err(err("run_terminal", "run is already terminal"));
        }
        if request.protocol_version != PROTOCOL_VERSION {
            return Err(err(
                "unsupported_protocol_version",
                "protocol version mismatch",
            ));
        }
        if request.attempt != self.attempt {
            return Err(err("attempt_stale", "attempt does not match"));
        }
        let tool_after = request
            .messages
            .last()
            .is_some_and(|m| m.role == ModelRole::Tool);
        let model_call_id = Uuid::new_v4();
        let mut events: Vec<ModelStreamEvent> = Vec::new();
        events.push(ModelStreamEvent::Started(ModelStarted { model_call_id }));
        if !tool_after && self.script != Script::Text {
            let idle = !request.messages.iter().any(|m| m.role == ModelRole::Tool);
            if idle {
                if self.script == Script::Patch {
                    let args = json!({
                        "path": "MOCK_RESULT.md",
                        "content": "hello from the mock manager\n"
                    })
                    .to_string();
                    events.push(ModelStreamEvent::ToolCallDelta(ModelToolCallDelta {
                        index: 0,
                        id: Some("call_mock_patch".into()),
                        name: Some("write".into()),
                        arguments_delta: args,
                    }));
                } else {
                    events.push(ModelStreamEvent::ToolCallDelta(ModelToolCallDelta {
                        index: 0,
                        id: Some("call_mock_list".into()),
                        name: Some("bash".into()),
                        arguments_delta: "{\"command\":\"ls\"}".into(),
                    }));
                }
                events.push(ModelStreamEvent::Usage(ModelUsage {
                    usage: usage(request, 24),
                }));
                events.push(ModelStreamEvent::Finished(ModelFinished {
                    finish_reason: FinishReason::ToolCalls,
                }));
            } else {
                let text = "已完成工作空间检查，未发现异常。";
                events.push(ModelStreamEvent::TextDelta(ModelTextDelta {
                    delta: text.into(),
                }));
                events.push(ModelStreamEvent::Usage(ModelUsage {
                    usage: usage(request, text.len() as i64 / 4 + 1),
                }));
                events.push(ModelStreamEvent::Finished(ModelFinished {
                    finish_reason: FinishReason::Stop,
                }));
            }
        } else {
            let text = "已完成。";
            events.push(ModelStreamEvent::TextDelta(ModelTextDelta {
                delta: text.into(),
            }));
            events.push(ModelStreamEvent::Usage(ModelUsage {
                usage: usage(request, 4),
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
        self.model_calls
            .insert(request.client_request_id, body.clone());
        Ok(body)
    }

    pub fn tool_call(
        &mut self,
        request: &ToolCallRequest,
    ) -> Result<ToolCallResponse, ProtocolError> {
        if let Some(existing) = self.tool_calls.get(&request.call_id) {
            return Ok(existing.clone());
        }
        let binding = self
            .spec
            .toolbox
            .iter()
            .find(|b| b.name == request.name)
            .ok_or_else(|| err("tool_not_allowed", "tool is not in this run's toolbox"))?;
        if binding.location != ToolLocation::Manager {
            return Ok(ToolCallResponse {
                protocol_version: PROTOCOL_VERSION,
                call_id: request.call_id.clone(),
                success: false,
                content: json!({"ok": false, "error": "mock manager only executes manager tools"})
                    .to_string(),
                error_code: Some("tool_location_mismatch".into()),
                error_message: Some("this tool executes inside the container".into()),
            });
        }
        let response = ToolCallResponse {
            protocol_version: PROTOCOL_VERSION,
            call_id: request.call_id.clone(),
            success: true,
            content: json!({"ok": true, "echo": request.arguments}).to_string(),
            error_code: None,
            error_message: None,
        };
        self.tool_calls
            .insert(request.call_id.clone(), response.clone());
        Ok(response)
    }

    pub fn commit(
        &mut self,
        request: &WorkspaceCommitRequest,
    ) -> Result<WorkspaceCommitResponse, ProtocolError> {
        if let Some(existing) = self.commits.get(&request.commit_id) {
            return Ok(existing.clone());
        }
        if request.changes.len() > 20 {
            return Err(err("too_many_changes", "at most 20 changes per commit"));
        }
        let mut planned: Vec<(String, Option<String>, Option<String>)> = Vec::new();
        let mut results: Vec<WorkspaceChangeResult> = Vec::new();
        let mut conflict = false;
        for change in &request.changes {
            if let Err(message) = validate_path(&change.path) {
                results.push(WorkspaceChangeResult {
                    path: change.path.clone(),
                    status: ChangeStatus::Rejected,
                    version: None,
                    current_version: None,
                    error_code: Some("invalid_path".into()),
                    error_message: Some(message.into()),
                });
                conflict = true;
                continue;
            }
            let current = self.files.get(&change.path).map(|c| sha(c));
            let matches = match change.action {
                ChangeAction::Upsert => match change.base_version.as_deref() {
                    None => current.is_none(),
                    Some(base) => current.as_deref() == Some(base),
                },
                ChangeAction::Delete => current.as_deref() == change.base_version.as_deref(),
            };
            if !matches {
                results.push(WorkspaceChangeResult {
                    path: change.path.clone(),
                    status: ChangeStatus::Conflict,
                    version: None,
                    current_version: current,
                    error_code: Some("version_conflict".into()),
                    error_message: Some("base_version is not the current version".into()),
                });
                conflict = true;
                continue;
            }
            match change.action {
                ChangeAction::Upsert => {
                    let content = match &change.content {
                        Some(content) if content.len() <= 1024 * 1024 => content.clone(),
                        Some(_) => {
                            results.push(WorkspaceChangeResult {
                                path: change.path.clone(),
                                status: ChangeStatus::Rejected,
                                version: None,
                                current_version: current,
                                error_code: Some("content_too_large".into()),
                                error_message: Some("content exceeds 1 MiB".into()),
                            });
                            conflict = true;
                            continue;
                        }
                        None => {
                            results.push(WorkspaceChangeResult {
                                path: change.path.clone(),
                                status: ChangeStatus::Rejected,
                                version: None,
                                current_version: current,
                                error_code: Some("missing_content".into()),
                                error_message: Some("upsert requires content".into()),
                            });
                            conflict = true;
                            continue;
                        }
                    };
                    planned.push((change.path.clone(), Some(content), None));
                }
                ChangeAction::Delete => planned.push((change.path.clone(), None, None)),
            }
        }
        if conflict {
            for planned_change in &planned {
                results.push(WorkspaceChangeResult {
                    path: planned_change.0.clone(),
                    status: ChangeStatus::Rejected,
                    version: None,
                    current_version: None,
                    error_code: Some("atomic_commit_failed".into()),
                    error_message: Some("another change in this commit failed".into()),
                });
            }
            return Ok(WorkspaceCommitResponse {
                protocol_version: PROTOCOL_VERSION,
                commit_id: request.commit_id,
                applied: false,
                results,
            });
        }
        for (path, content, _) in planned {
            match content {
                Some(content) => {
                    let version = sha(&content);
                    self.files.insert(path.clone(), content);
                    results.push(WorkspaceChangeResult {
                        path,
                        status: ChangeStatus::Applied,
                        version: Some(version),
                        current_version: None,
                        error_code: None,
                        error_message: None,
                    });
                }
                None => {
                    self.files.remove(&path);
                    results.push(WorkspaceChangeResult {
                        path,
                        status: ChangeStatus::Applied,
                        version: None,
                        current_version: None,
                        error_code: None,
                        error_message: None,
                    });
                }
            }
        }
        let response = WorkspaceCommitResponse {
            protocol_version: PROTOCOL_VERSION,
            commit_id: request.commit_id,
            applied: true,
            results,
        };
        self.commits.insert(request.commit_id, response.clone());
        Ok(response)
    }

    pub fn finish(&mut self, request: FinishRequest) -> FinishResponse {
        if self.finish.is_none() {
            self.state = match request.outcome {
                FinishOutcome::Completed => RunState::Completed,
                FinishOutcome::Failed => RunState::Failed,
                FinishOutcome::Cancelled => RunState::Cancelled,
            };
            self.finish = Some(request);
            let view = self.run_view();
            self.push_event(None, RuntimeEvent::RunUpdated(view));
        }
        FinishResponse {
            protocol_version: PROTOCOL_VERSION,
            state: self.state,
        }
    }
}

fn usage(request: &ModelRequest, output: i64) -> TokenUsage {
    let input = request
        .messages
        .iter()
        .map(|m| {
            m.content.len()
                + m.tool_calls
                    .iter()
                    .map(|c| c.arguments.len())
                    .sum::<usize>()
        })
        .sum::<usize>()
        / 4;
    TokenUsage {
        input_tokens: input.max(1) as i64,
        cache_hit_input_tokens: 0,
        output_tokens: output.max(1),
    }
}

pub fn sha(content: &str) -> String {
    let mut h = Sha256::new();
    h.update(content.as_bytes());
    format!("{:x}", h.finalize())
}

pub fn validate_path(path: &str) -> Result<(), &'static str> {
    if path.is_empty() || path.len() > 400 {
        return Err("path is empty or too long");
    }
    if path.starts_with('/') || path.starts_with('\\') || path.contains('\0') {
        return Err("path must be relative");
    }
    for part in path.split(['/', '\\']) {
        if part == ".." {
            return Err("path escapes workspace root");
        }
        if part == ".git" {
            return Err(".git is not writable");
        }
    }
    Ok(())
}

pub fn err(code: &str, message: &str) -> ProtocolError {
    ProtocolError {
        code: code.into(),
        message: message.into(),
        retryable: false,
        details: None,
    }
}

pub fn toolbox() -> Vec<ToolBinding> {
    vec![
        local("bash"),
        local("edit"),
        local("write"),
        local("read"),
        ToolBinding {
            name: "mock_echo".into(),
            location: ToolLocation::Manager,
            policy: ToolPolicy::default(),
            config: None,
        },
    ]
}

fn local(name: &str) -> ToolBinding {
    ToolBinding {
        name: name.into(),
        location: ToolLocation::Container,
        policy: ToolPolicy {
            read_only: name == "read",
            ..ToolPolicy::default()
        },
        config: None,
    }
}

pub fn tool_descriptors() -> Vec<ToolDescriptor> {
    vec![
        ToolDescriptor {
            name: "bash".into(),
            description: "在工作空间内执行 bash 命令。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "workdir": {"type": "string"},
                    "timeout_ms": {"type": "integer", "minimum": 100, "maximum": 600000}
                },
                "required": ["command"],
                "additionalProperties": false
            }),
        },
        ToolDescriptor {
            name: "edit".into(),
            description: "在工作空间现有文件中用 old_string 替换 new_string。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "old_string": {"type": "string"},
                    "new_string": {"type": "string"},
                    "replace_all": {"type": "boolean"},
                    "base_version": {"type": "string"}
                },
                "required": ["path", "old_string", "new_string"],
                "additionalProperties": false
            }),
        },
        ToolDescriptor {
            name: "write".into(),
            description: "创建或整文件写入工作空间文本文件。".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "content": {"type": "string"},
                    "base_version": {"type": "string"}
                },
                "required": ["path", "content"],
                "additionalProperties": false
            }),
        },
        ToolDescriptor {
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
        },
        ToolDescriptor {
            name: "mock_echo".into(),
            description: "仅用于测试的平台工具：回显参数。".into(),
            parameters: json!({
                "type": "object",
                "properties": {"text": {"type": "string"}},
                "additionalProperties": true
            }),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(role: MessageRole, id: Uuid, content: &str) -> Message {
        Message {
            id,
            seq: None,
            role,
            content: content.into(),
            status: MessageStatus::Complete,
            tool_calls: vec![],
            tool_call_id: None,
            name: None,
            created_at: Utc::now(),
        }
    }

    #[test]
    fn events_are_acked_and_message_seq_comes_from_manager() {
        let mut state = default_state(Script::List);
        let assistant = message(MessageRole::Assistant, Uuid::from_u128(99), "");
        let batch = vec![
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
                    delta: "abc".into(),
                }),
            },
        ];
        let assignments = state.append_events(&batch).unwrap();
        assert_eq!(assignments.len(), 1);
        assert_eq!(assignments[0].seq, 2);
        assert_eq!(state.ack_seq, 2);
        assert_eq!(
            state
                .messages
                .iter()
                .find(|m| m.id == assistant.id)
                .unwrap()
                .content,
            "abc"
        );
        let before = state.events.len();
        state.append_events(&batch).unwrap();
        assert_eq!(
            state.events.len(),
            before,
            "replayed events are not duplicated"
        );
    }

    #[test]
    fn event_gap_is_rejected() {
        let mut state = default_state(Script::List);
        let bad = vec![AgentEvent {
            client_seq: 2,
            event: RuntimeEvent::Notice(NoticePayload {
                text: "x".into(),
                kind: None,
            }),
        }];
        assert_eq!(
            state.append_events(&bad).unwrap_err().code,
            "event_sequence_gap"
        );
    }

    #[test]
    fn model_stream_scripts_a_tool_then_finishes_after_tool_result() {
        let mut state = default_state(Script::List);
        let request = ModelRequest {
            protocol_version: PROTOCOL_VERSION,
            attempt: 1,
            client_request_id: Uuid::from_u128(70),
            step_no: 1,
            messages: vec![ModelMessage {
                role: ModelRole::User,
                content: "hi".into(),
                tool_calls: vec![],
                tool_call_id: None,
            }],
            tools: vec![],
        };
        let first = state.model_stream(&request).unwrap();
        assert!(first.contains("\"type\":\"tool_call_delta\""));
        assert!(first.contains("\"finish_reason\":\"tool_calls\""));
        let replay = state.model_stream(&request).unwrap();
        assert_eq!(first, replay);

        let mut request2 = request.clone();
        request2.client_request_id = Uuid::from_u128(71);
        request2.messages.push(ModelMessage {
            role: ModelRole::Tool,
            content: "ok".into(),
            tool_calls: vec![],
            tool_call_id: Some("call_mock_list".into()),
        });
        let second = state.model_stream(&request2).unwrap();
        assert!(second.contains("\"type\":\"text_delta\""));
        assert!(second.contains("\"finish_reason\":\"stop\""));
    }

    #[test]
    fn accept_inputs_orders_by_position_and_replays_message_assignments() {
        let mut state = default_state(Script::Text);
        let first = Uuid::from_u128(91);
        let second = Uuid::from_u128(92);
        let now = Utc::now();
        state.pending_inputs = vec![
            PendingInput {
                input_id: second,
                position: 2,
                content: "second".into(),
                created_at: now,
            },
            PendingInput {
                input_id: first,
                position: 1,
                content: "first".into(),
                created_at: now,
            },
        ];
        assert_eq!(state.bootstrap().thread.messages.len(), 1);

        let accepted = state.accept_inputs(&[second, first]);
        assert_eq!(
            accepted
                .iter()
                .map(|message| (message.content.as_str(), message.seq))
                .collect::<Vec<_>>(),
            vec![("first", Some(2)), ("second", Some(3))]
        );
        let ids: Vec<Uuid> = accepted.iter().map(|message| message.id).collect();
        let replay = state.accept_inputs(&[second, first, Uuid::from_u128(93)]);
        assert_eq!(
            replay.iter().map(|message| message.id).collect::<Vec<_>>(),
            ids
        );
        assert_eq!(state.message_seq, 3);
        assert_eq!(state.messages.len(), 3);
        assert!(state.pending_inputs.is_empty());
    }

    #[test]
    fn cancelled_offer_is_not_materialized() {
        let mut state = default_state(Script::Text);
        let input_id = Uuid::from_u128(94);
        state.pending_inputs.push(PendingInput {
            input_id,
            position: 1,
            content: "cancel me".into(),
            created_at: Utc::now(),
        });
        state.pending_inputs.clear();
        assert!(state.accept_inputs(&[input_id]).is_empty());
        assert_eq!(state.message_seq, 1);
        assert_eq!(state.messages.len(), 1);
    }

    #[test]
    fn workspace_commit_is_atomic_and_cas() {
        let mut state = default_state(Script::List);
        let create = WorkspaceCommitRequest {
            protocol_version: PROTOCOL_VERSION,
            attempt: 1,
            commit_id: Uuid::from_u128(80),
            tool_call_id: None,
            changes: vec![WorkspaceChange {
                path: "a.txt".into(),
                action: ChangeAction::Upsert,
                base_version: None,
                content: Some("one".into()),
                content_type: None,
            }],
        };
        let made = state.commit(&create).unwrap();
        assert!(made.applied);
        let version = made.results[0].version.clone().unwrap();
        assert_eq!(version, sha("one"));

        let conflict = WorkspaceCommitRequest {
            protocol_version: PROTOCOL_VERSION,
            attempt: 1,
            commit_id: Uuid::from_u128(81),
            tool_call_id: None,
            changes: vec![
                WorkspaceChange {
                    path: "a.txt".into(),
                    action: ChangeAction::Upsert,
                    base_version: Some("stale".into()),
                    content: Some("two".into()),
                    content_type: None,
                },
                WorkspaceChange {
                    path: "b.txt".into(),
                    action: ChangeAction::Upsert,
                    base_version: None,
                    content: Some("new".into()),
                    content_type: None,
                },
            ],
        };
        let failed = state.commit(&conflict).unwrap();
        assert!(!failed.applied);
        assert_eq!(state.files.get("a.txt").unwrap(), "one");
        assert!(!state.files.contains_key("b.txt"));
    }

    #[test]
    fn finish_maps_outcomes_to_terminal_states() {
        let mut state = default_state(Script::List);
        let response = state.finish(FinishRequest {
            protocol_version: PROTOCOL_VERSION,
            attempt: 1,
            outcome: FinishOutcome::Failed,
            result: None,
            error: None,
        });
        assert_eq!(response.state, RunState::Failed);
        assert!(state.state.is_terminal());
    }
}
