//! Container -> manager internal API payloads.
//!
//! Wire prefix:  `/internal/agent-runtime/v1/runs/{run_id}`
//! Auth:         `Authorization: Bearer <NEXORA_RUNTIME_TOKEN>`
//! Version:      `X-Nexora-Protocol: 1` (and `protocol_version` in each body)
//! Encoding:     JSON, except the model gateway response which is SSE.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::events::{AgentEvent, RunState, RunView, RuntimeEvent, StreamEvent};
use crate::message::{Message, TokenUsage};

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct ProtocolError {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub retryable: bool,
    #[serde(default)]
    pub details: Option<Value>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct ErrorResponse {
    pub protocol_version: u32,
    pub error: ProtocolError,
    #[serde(default)]
    pub request_id: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct BootstrapRequest {
    pub protocol_version: u32,
    pub attempt: u32,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct ThreadSnapshot {
    pub id: Uuid,
    #[serde(default)]
    pub summary: Option<String>,
    /// Message seq covered by `summary`; 0 when there is no summary.
    #[serde(default)]
    pub summary_before_seq: i64,
    /// Current thread event cursor for the public snapshot + SSE contract.
    #[serde(default)]
    pub event_seq: i64,
    #[serde(default)]
    pub messages: Vec<Message>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct WorkspaceSnapshot {
    pub snapshot_id: String,
    #[serde(default)]
    pub workspace_name: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct LeaseInfo {
    pub lease_expires_at: DateTime<Utc>,
    pub heartbeat_interval_ms: u64,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct ToolDescriptor {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallStatus {
    Started,
    Completed,
    Failed,
    Uncertain,
}

/// Durable receipt/checkpoint of a tool call for a Run. The manager is the
/// source of truth; the runtime reads this on resume to reconcile missing
/// tool messages without executing a side effect twice.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct ToolCallCheckpoint {
    pub call_id: String,
    #[serde(default)]
    pub step_no: u32,
    pub name: String,
    pub status: ToolCallStatus,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub error_message: Option<String>,
    /// Receipt of the authoritative workspace commit for write tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_commit: Option<WorkspaceCommitResponse>,
}

/// Cumulative execution checkpoint for one Run across attempts. Counters are
/// restored so a resumed attempt cannot reset budgets or reuse step numbers.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
pub struct RunCheckpoint {
    /// Main model steps consumed by this Run (cumulative across attempts).
    #[serde(default)]
    pub steps_used: u32,
    /// Highest step number already allocated for this Run.
    #[serde(default)]
    pub next_step_no: u32,
    /// Tool calls recorded for this Run (cumulative across attempts).
    #[serde(default)]
    pub tool_calls_used: u32,
    /// Active execution time consumed by this Run (cumulative, excluding
    /// time spent queued or interrupted).
    #[serde(default)]
    pub elapsed_ms: u64,
    /// Messages after this seq belong to the current Run's execution.
    #[serde(default)]
    pub start_seq: i64,
    #[serde(default)]
    pub tool_calls: Vec<ToolCallCheckpoint>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct BootstrapResponse {
    pub protocol_version: u32,
    pub server_time: DateTime<Utc>,
    pub run: RunView,
    pub spec: crate::spec::RunSpec,
    pub thread: ThreadSnapshot,
    #[serde(default)]
    pub tools: Vec<ToolDescriptor>,
    #[serde(default)]
    pub workspace: Option<WorkspaceSnapshot>,
    pub lease: LeaseInfo,
    /// Present when resuming or when progress has been recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<RunCheckpoint>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct EventBatchRequest {
    pub protocol_version: u32,
    pub attempt: u32,
    pub events: Vec<AgentEvent>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct MessageSeqAssignment {
    pub message_id: Uuid,
    pub seq: i64,
}

/// The manager's authoritative controls piggy-backed on every ack/heartbeat.
/// A runtime that sees a non-running terminal state or a revoked permission
/// must not start another model or tool step.
/// A persisted user input waiting to be accepted by the current Run. It is
/// deliberately not a thread Message yet: the runtime accepts it only at a
/// safe model/tool boundary, and the manager then allocates its message seq.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct PendingInput {
    pub input_id: Uuid,
    pub position: i64,
    pub content: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct RuntimeControl {
    pub cancel_requested: bool,
    pub permission_revoked: bool,
    pub state: RunState,
    pub lease_expires_at: DateTime<Utc>,
    /// Tasks the manager wants stopped. The runtime kills the matching
    /// process group on receipt and reports the usual `task_finished`.
    #[serde(default)]
    pub cancel_task_ids: Vec<Uuid>,
    /// Steering inputs offered on every control response until accepted.
    /// Offers may repeat; the runtime deduplicates by input_id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_inputs: Vec<PendingInput>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct AcceptInputsRequest {
    pub protocol_version: u32,
    pub attempt: u32,
    pub input_ids: Vec<Uuid>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct AcceptInputsResponse {
    pub protocol_version: u32,
    /// Manager-persisted user messages in input position order. Retrying an
    /// accepted id returns the same message and never allocates another seq.
    pub messages: Vec<Message>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct EventBatchResponse {
    pub protocol_version: u32,
    /// Highest contiguous client_seq persisted (0 when none).
    pub ack_seq: u64,
    pub thread_event_seq: i64,
    #[serde(default)]
    pub assignments: Vec<MessageSeqAssignment>,
    pub control: RuntimeControl,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct HeartbeatRequest {
    pub protocol_version: u32,
    pub attempt: u32,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct HeartbeatResponse {
    pub protocol_version: u32,
    pub server_time: DateTime<Utc>,
    pub control: RuntimeControl,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct ToolCallRequest {
    pub protocol_version: u32,
    pub attempt: u32,
    /// Provider tool-call id. A retry with the same id is the same call.
    pub call_id: String,
    pub name: String,
    pub arguments: Value,
    pub step_no: u32,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct ToolCallResponse {
    pub protocol_version: u32,
    pub call_id: String,
    pub success: bool,
    /// Model-visible text result. Errors are represented here with
    /// `success=false`, not as a transport error, so the model can react.
    pub content: String,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub error_message: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChangeAction {
    Upsert,
    Delete,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceChange {
    /// POSIX path relative to the workspace root; no absolute paths, `..`,
    /// `.git`, or root-escaping symlinks.
    pub path: String,
    pub action: ChangeAction,
    /// The content version (sha256 in the first implementation) the change
    /// was based on. `None` means the path must not exist (create).
    #[serde(default)]
    pub base_version: Option<String>,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub content_type: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct WorkspaceCommitRequest {
    pub protocol_version: u32,
    pub attempt: u32,
    /// Idempotency key for this commit attempt.
    pub commit_id: Uuid,
    pub changes: Vec<WorkspaceChange>,
    /// Tool call that produced this commit. Lets the manager attach the
    /// commit receipt to the tool checkpoint for crash reconciliation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChangeStatus {
    Applied,
    Conflict,
    Rejected,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceChangeResult {
    pub path: String,
    pub status: ChangeStatus,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub current_version: Option<String>,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub error_message: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct WorkspaceCommitResponse {
    pub protocol_version: u32,
    pub commit_id: Uuid,
    pub applied: bool,
    #[serde(default)]
    pub results: Vec<WorkspaceChangeResult>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FinishOutcome {
    Completed,
    Failed,
    Cancelled,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct FinishResult {
    pub output_text: String,
    #[serde(default)]
    pub structured: Option<Value>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct RunFailure {
    pub code: String,
    pub message: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct FinishRequest {
    pub protocol_version: u32,
    pub attempt: u32,
    pub outcome: FinishOutcome,
    #[serde(default)]
    pub result: Option<FinishResult>,
    #[serde(default)]
    pub error: Option<RunFailure>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct FinishResponse {
    pub protocol_version: u32,
    pub state: RunState,
}

/// Canonical JSON bodies used by contract fixtures. This is only a schema
/// aid: it does not add a route.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct ContractEnvelope {
    pub bootstrap_request: BootstrapRequest,
    pub bootstrap_response: BootstrapResponse,
    pub event_batch_request: EventBatchRequest,
    pub event_batch_response: EventBatchResponse,
    pub heartbeat_request: HeartbeatRequest,
    pub heartbeat_response: HeartbeatResponse,
    pub accept_inputs_request: AcceptInputsRequest,
    pub accept_inputs_response: AcceptInputsResponse,
    pub tool_call_request: ToolCallRequest,
    pub tool_call_response: ToolCallResponse,
    pub workspace_commit_request: WorkspaceCommitRequest,
    pub workspace_commit_response: WorkspaceCommitResponse,
    pub finish_request: FinishRequest,
    pub finish_response: FinishResponse,
    pub error_response: ErrorResponse,
    pub model_request: crate::model::ModelRequest,
    pub model_stream_event: crate::model::ModelStreamEvent,
    pub runtime_event: RuntimeEvent,
    pub stream_event: StreamEvent,
    pub run_view: RunView,
    pub message: Message,
    pub token_usage: TokenUsage,
}
