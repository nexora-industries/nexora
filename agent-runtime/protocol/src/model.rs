//! Normalised model gateway protocol. Provider wire formats (OpenAI,
//! Azure, ...) stay on the manager side; the container only sees these
//! frames. Provider API keys never enter the container.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::message::{TokenUsage, ToolCall};

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ModelRole {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct ModelMessage {
    pub role: ModelRole,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default)]
    pub tool_call_id: Option<String>,
}

/// The manager wraps this in the provider's function-tool shape.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct ModelRequest {
    pub protocol_version: u32,
    pub attempt: u32,
    /// Idempotency key chosen by the container. A retried completed call
    /// must return the same stored stream instead of being billed twice.
    pub client_request_id: Uuid,
    pub step_no: u32,
    pub messages: Vec<ModelMessage>,
    #[serde(default)]
    pub tools: Vec<ToolDefinition>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct ModelStarted {
    pub model_call_id: Uuid,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct ModelTextDelta {
    pub delta: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct ModelToolCallDelta {
    #[serde(default)]
    pub index: u32,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub arguments_delta: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct ModelUsage {
    pub usage: TokenUsage,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    Stop,
    ToolCalls,
    Length,
    ContentFilter,
    Other,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct ModelFinished {
    pub finish_reason: FinishReason,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct ModelFailed {
    pub code: String,
    pub message: String,
}

/// SSE `data:` JSON for the model gateway response. The stream always starts
/// with `started` and ends with exactly one `finished` or `failed`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum ModelStreamEvent {
    Started(ModelStarted),
    TextDelta(ModelTextDelta),
    ToolCallDelta(ModelToolCallDelta),
    Usage(ModelUsage),
    Finished(ModelFinished),
    Failed(ModelFailed),
}

impl ModelStreamEvent {
    pub fn event_type(&self) -> &'static str {
        match self {
            ModelStreamEvent::Started(_) => "started",
            ModelStreamEvent::TextDelta(_) => "text_delta",
            ModelStreamEvent::ToolCallDelta(_) => "tool_call_delta",
            ModelStreamEvent::Usage(_) => "usage",
            ModelStreamEvent::Finished(_) => "finished",
            ModelStreamEvent::Failed(_) => "failed",
        }
    }
}
