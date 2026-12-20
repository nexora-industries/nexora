//! The one event vocabulary used by the runtime upload stream and by the
//! public cursor-based SSE stream. The manager allocates the thread `seq`.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::message::{Message, TokenUsage};

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Queued,
    Starting,
    Running,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}

impl RunState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            RunState::Completed | RunState::Failed | RunState::Cancelled | RunState::Interrupted
        )
    }
}

/// State of a run as shown in the public snapshot/event. It intentionally
/// carries no prompt, message text or tool arguments.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct RunView {
    pub id: Uuid,
    pub thread_id: Uuid,
    pub attempt: u32,
    pub state: RunState,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub error_message: Option<String>,
    #[serde(default)]
    pub cancel_requested: bool,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub finished_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub usage: TokenUsage,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct MessageCreatedPayload {
    pub message: Message,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct MessageDeltaPayload {
    pub message_id: Uuid,
    pub delta: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct MessageCompletedPayload {
    /// The final message is authoritative for `content`, `tool_calls` and
    /// `status`; deltas are incremental view updates before this arrives.
    pub message: Message,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct ToolStartedPayload {
    pub tool_call_id: String,
    pub name: String,
    pub location: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct ToolCompletedPayload {
    pub tool_call_id: String,
    pub name: String,
    /// Text handed back to the model (usually a JSON object as a string).
    pub content: String,
    #[serde(default)]
    pub success: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct ToolFailedPayload {
    pub tool_call_id: String,
    pub name: String,
    pub code: String,
    pub message: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct ContextCompactedPayload {
    pub summary: String,
    /// New summary covers messages through this message seq.
    pub through_seq: i64,
    pub covered_messages: u32,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct ContextManifest {
    #[serde(default)]
    pub context_start_seq: Option<i64>,
    #[serde(default)]
    pub context_end_seq: Option<i64>,
    pub summary_before_seq: i64,
    pub included_messages: u32,
    pub used_chars: u64,
    pub budget_chars: u64,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct StepCompletedPayload {
    pub step_no: u32,
    pub assistant_message_id: Uuid,
    /// The manager allocated this in the model stream `started` event.
    pub model_call_id: Uuid,
    pub context: ContextManifest,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct NoticePayload {
    pub text: String,
    #[serde(default)]
    pub kind: Option<String>,
}

/// Execution mode of a managed command task. `sync` tasks are awaited by the
/// calling tool; `async` tasks run in the background and are polled/stopped
/// through the task tools or the public task API.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskMode {
    Sync,
    Async,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Running,
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
    Interrupted,
}

impl TaskState {
    pub fn is_terminal(self) -> bool {
        !matches!(self, TaskState::Running)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            TaskState::Running => "running",
            TaskState::Succeeded => "succeeded",
            TaskState::Failed => "failed",
            TaskState::Cancelled => "cancelled",
            TaskState::TimedOut => "timed_out",
            TaskState::Interrupted => "interrupted",
        }
    }
}

/// A bash command started as a managed task. Every bash call (sync or async)
/// produces exactly one `task_started` and one `task_finished` event.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct TaskStartedPayload {
    pub task_id: Uuid,
    #[serde(default)]
    pub tool_call_id: Option<String>,
    pub command: String,
    #[serde(default)]
    pub workdir: String,
    pub mode: TaskMode,
    #[serde(default)]
    pub pid: Option<u32>,
}

/// Incremental combined stdout/stderr of a running task, throttled by the
/// runtime's heartbeat/drain cadence. The manager appends it to the task's
/// retained output (right-truncated).
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct TaskOutputPayload {
    pub task_id: Uuid,
    pub delta: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct TaskFinishedPayload {
    pub task_id: Uuid,
    #[serde(default)]
    pub tool_call_id: Option<String>,
    pub state: TaskState,
    #[serde(default)]
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
}

/// Events the manager writes into a thread's event log. The `run_updated`
/// variant is manager-only; a container must not report it.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum RuntimeEvent {
    RunUpdated(RunView),
    MessageCreated(MessageCreatedPayload),
    MessageDelta(MessageDeltaPayload),
    MessageCompleted(MessageCompletedPayload),
    ToolStarted(ToolStartedPayload),
    ToolCompleted(ToolCompletedPayload),
    ToolFailed(ToolFailedPayload),
    ContextCompacted(ContextCompactedPayload),
    StepCompleted(StepCompletedPayload),
    Notice(NoticePayload),
    TaskStarted(TaskStartedPayload),
    TaskOutput(TaskOutputPayload),
    TaskFinished(TaskFinishedPayload),
}

impl RuntimeEvent {
    pub fn event_type(&self) -> &'static str {
        match self {
            RuntimeEvent::RunUpdated(_) => "run_updated",
            RuntimeEvent::MessageCreated(_) => "message_created",
            RuntimeEvent::MessageDelta(_) => "message_delta",
            RuntimeEvent::MessageCompleted(_) => "message_completed",
            RuntimeEvent::ToolStarted(_) => "tool_started",
            RuntimeEvent::ToolCompleted(_) => "tool_completed",
            RuntimeEvent::ToolFailed(_) => "tool_failed",
            RuntimeEvent::ContextCompacted(_) => "context_compacted",
            RuntimeEvent::StepCompleted(_) => "step_completed",
            RuntimeEvent::Notice(_) => "notice",
            RuntimeEvent::TaskStarted(_) => "task_started",
            RuntimeEvent::TaskOutput(_) => "task_output",
            RuntimeEvent::TaskFinished(_) => "task_finished",
        }
    }
}

/// One frame on the public cursor-based SSE stream:
/// `{"seq":123,"run_id":"...","event":{"type":"message_delta","payload":{...}},"created_at":"..."}`.
/// The event object is nested on purpose: the schema can then describe both
/// the envelope and the event without serde-flatten ambiguity.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct StreamEvent {
    pub seq: i64,
    #[serde(default)]
    pub run_id: Option<Uuid>,
    pub event: RuntimeEvent,
    pub created_at: DateTime<Utc>,
}

/// A single event container -> manager upload. The container picks
/// `client_seq` (contiguous per attempt, starting at 1); the manager maps it
/// to a thread event seq and never trusts it as a global cursor.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct AgentEvent {
    pub client_seq: u64,
    pub event: RuntimeEvent,
}

/// A JSON object payload escape hatch used only where an event carries a
/// provider/structured-output document that is already validated elsewhere.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct JsonBlob(pub Value);
