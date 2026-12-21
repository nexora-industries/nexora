//! Agent runtime manager (protocol v1).
//!
//! The *internal* endpoints are the manager side of the contract in
//! `agent-runtime/PROTOCOL.md` (agent container -> manager, bearer attempt
//! token). Public snapshot/SSE/cancel/resume endpoints will also live here.
//! The agent loop itself does not: it lives in `agent-runtime/runtime`.

use super::*;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::{
    Router,
    body::Body,
    extract::Query,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use chrono::{DateTime, Utc};
use futures_util::{Stream, StreamExt, stream::unfold};
use nexora_agent_protocol as proto;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgPool};
use std::{convert::Infallible, time::Duration};
use tokio::sync::mpsc;

pub(crate) type RtResult<T> = std::result::Result<T, RtError>;

pub(crate) struct RtError {
    status: StatusCode,
    error: proto::ProtocolError,
}

impl RtError {
    fn new(status: StatusCode, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            error: proto::ProtocolError {
                code: code.into(),
                message: message.into(),
                retryable: false,
                details: None,
            },
        }
    }

    fn retryable(status: StatusCode, code: &str, message: impl Into<String>) -> Self {
        let mut error = Self::new(status, code, message).error;
        error.retryable = true;
        Self { status, error }
    }
}

impl IntoResponse for RtError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(proto::ErrorResponse {
                protocol_version: proto::PROTOCOL_VERSION,
                error: self.error,
                request_id: None,
            }),
        )
            .into_response()
    }
}

fn db_error(error: sqlx::Error) -> RtError {
    tracing::error!(
        "agent-runtime database error: {:?}",
        error.as_database_error()
    );
    RtError::retryable(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal_error",
        "管理程序数据库错误",
    )
}

fn bad(code: &str, message: impl Into<String>) -> RtError {
    RtError::new(StatusCode::UNPROCESSABLE_ENTITY, code, message)
}

fn conflict(code: &str, message: impl Into<String>) -> RtError {
    RtError::new(StatusCode::CONFLICT, code, message)
}

fn sha256_hex(value: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(value.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn lease_seconds() -> i64 {
    std::env::var("NEXORA_AGENT_LEASE_SECONDS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(60)
        .clamp(15, 600)
}

fn heartbeat_interval_ms() -> u64 {
    std::env::var("NEXORA_AGENT_HEARTBEAT_MS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(10_000)
        .clamp(1_000, 30_000)
}

struct TokenAuth {
    tenant: Uuid,
    run_id: Uuid,
    attempt_no: i32,
}

async fn token_auth(app: &App, headers: &HeaderMap) -> RtResult<TokenAuth> {
    let value = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| RtError::new(StatusCode::UNAUTHORIZED, "invalid_token", "缺少 Run token"))?;
    let hash = sha256_hex(value);
    let row: Option<(Uuid, Uuid, i32)> =
        sqlx::query_as("SELECT tenant_id,run_id,attempt_no FROM agent_runtime_auth_token($1)")
            .bind(hash)
            .fetch_optional(&app.pool)
            .await
            .map_err(db_error)?;
    let (tenant, run_id, attempt_no) = row.ok_or_else(|| {
        RtError::new(
            StatusCode::UNAUTHORIZED,
            "invalid_token",
            "无效的 Run token",
        )
    })?;
    Ok(TokenAuth {
        tenant,
        run_id,
        attempt_no,
    })
}

async fn set_tenant(tx: &mut Tx, tenant: Uuid) -> RtResult<()> {
    sqlx::query("SELECT set_config('nexora.tenant_id',$1,true),pg_advisory_xact_lock_shared(824617289045617293)")
        .bind(tenant.to_string())
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(())
}

fn validate_version(version: u32) -> RtResult<()> {
    if proto::check_protocol_version(version) {
        Ok(())
    } else {
        Err(RtError::new(
            StatusCode::PRECONDITION_FAILED,
            "unsupported_protocol_version",
            "只支持 agent-runtime 协议 v1",
        ))
    }
}

#[allow(dead_code)]
#[derive(FromRow, Clone)]
struct RunRow {
    id: Uuid,
    thread_id: Uuid,
    trigger_message_id: Option<Uuid>,
    trigger_input_id: Option<Uuid>,
    spec: Value,
    status: String,
    attempt: i32,
    error_code: Option<String>,
    error_message: Option<String>,
    cancel_requested: bool,
    created_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    usage: Value,
    result: Option<Value>,
    created_by: Uuid,
}

const RUN_COLUMNS: &str = "id,thread_id,trigger_message_id,trigger_input_id,spec,status,attempt,error_code,error_message,cancel_requested,created_at,started_at,finished_at,usage,result,created_by";

#[derive(Serialize, utoipa::ToSchema, FromRow, Clone)]
pub(crate) struct InputView {
    pub id: Uuid,
    pub thread_id: Uuid,
    pub position: i64,
    pub mode: String,
    pub status: String,
    pub target_run_id: Uuid,
    pub message_id: Option<Uuid>,
    pub content: String,
    pub created_at: DateTime<Utc>,
    pub delivered_at: Option<DateTime<Utc>>,
}

pub(crate) const INPUT_COLUMNS: &str =
    "id,thread_id,position,mode,status,target_run_id,message_id,content,created_at,delivered_at";

pub(crate) async fn load_input(tx: &mut Tx, input_id: Uuid) -> RtResult<InputView> {
    sqlx::query_as(&format!(
        "SELECT {INPUT_COLUMNS} FROM agent_runtime_inputs WHERE id=$1"
    ))
    .bind(input_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| RtError::new(StatusCode::NOT_FOUND, "input_not_found", "输入不存在"))
}

async fn load_run(tx: &mut Tx, run_id: Uuid) -> RtResult<RunRow> {
    sqlx::query_as::<_, RunRow>(&format!("SELECT {RUN_COLUMNS} FROM agent_runs WHERE id=$1"))
        .bind(run_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or_else(|| RtError::new(StatusCode::NOT_FOUND, "run_not_found", "Run 不存在"))
}

/// 复验此 Run 的原始授权是否仍然有效：绑定 active、修订未撤销、智能体/版本可用。
/// 暂停只阻止新工作，不阻断已受理的 Run，所以这里不把 paused 视为失效。
#[derive(sqlx::FromRow)]
struct RunAuthorizationRow {
    binding_id: Option<Uuid>,
    binding_revision: Option<i32>,
    agent_id: Option<Uuid>,
    agent_version: Option<i32>,
}

async fn run_authorization_valid(tx: &mut Tx, run_id: Uuid) -> RtResult<bool> {
    let row: Option<RunAuthorizationRow> = sqlx::query_as(
        "SELECT binding_id,binding_revision,agent_id,agent_version FROM agent_runs WHERE id=$1",
    )
    .bind(run_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    let Some(RunAuthorizationRow {
        binding_id,
        binding_revision,
        agent_id,
        agent_version,
    }) = row
    else {
        return Ok(false);
    };
    if let Some(agent_id) = agent_id {
        let active: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM agents WHERE id=$1 AND status='active' AND active)",
        )
        .bind(agent_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?;
        if !active {
            return Ok(false);
        }
        if let Some(version) = agent_version {
            let published: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM agent_versions
                 WHERE agent_id=$1 AND version=$2 AND status='published')",
            )
            .bind(agent_id)
            .bind(version)
            .fetch_one(&mut **tx)
            .await
            .map_err(db_error)?;
            if !published {
                return Ok(false);
            }
        }
    }
    if let Some(binding_id) = binding_id {
        let valid: bool = sqlx::query_scalar(
            "SELECT EXISTS(
               SELECT 1 FROM agent_bindings b
               JOIN agent_binding_revisions br ON br.tenant_id=b.tenant_id
                 AND br.binding_id=b.id AND br.revision=$2
               WHERE b.id=$1 AND b.status='active' AND br.revoked_at IS NULL
             )",
        )
        .bind(binding_id)
        .bind(binding_revision.unwrap_or(0))
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?;
        if !valid {
            return Ok(false);
        }
    }
    // 人工委托：委托人失去项目办理资格（owner/editor）且不再是租户管理员时，
    // 已受理的委托也不能继续执行。
    let delegator_lost: bool = sqlx::query_scalar(
        "SELECT EXISTS(
           SELECT 1 FROM task_delegations td
           WHERE td.agent_run_id=$1
             AND td.status IN ('queued','running','waiting_action')
             AND NOT EXISTS (
               SELECT 1 FROM project_members pm
               WHERE pm.project_id=td.project_id AND pm.membership_id=td.delegated_by
                 AND pm.role IN ('owner','editor')
             )
             AND NOT EXISTS (
               SELECT 1 FROM membership_roles mr JOIN roles r ON r.id=mr.role_id
               WHERE mr.membership_id=td.delegated_by AND r.builtin
             )
         )",
    )
    .bind(run_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    if delegator_lost {
        return Ok(false);
    }
    Ok(true)
}

#[derive(FromRow, Clone)]
struct ThreadRow {
    id: Uuid,
    summary: Option<String>,
    summary_before_seq: i64,
    message_seq: i64,
    event_seq: i64,
}

async fn load_thread(tx: &mut Tx, thread_id: Uuid, for_update: bool) -> RtResult<ThreadRow> {
    let lock = if for_update { " FOR UPDATE" } else { "" };
    sqlx::query_as::<_, ThreadRow>(&format!(
        "SELECT id,summary,summary_before_seq,message_seq,event_seq
         FROM agent_threads WHERE id=$1{lock}"
    ))
    .bind(thread_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| RtError::new(StatusCode::NOT_FOUND, "thread_not_found", "Thread 不存在"))
}

#[allow(dead_code)]
#[derive(FromRow, Clone)]
struct AttemptRow {
    run_id: Uuid,
    attempt_no: i32,
    ack_seq: i64,
    lease_expires_at: Option<DateTime<Utc>>,
}

async fn load_attempt(tx: &mut Tx, run_id: Uuid, attempt_no: i32) -> RtResult<AttemptRow> {
    sqlx::query_as::<_, AttemptRow>(
        "SELECT run_id,attempt_no,ack_seq,lease_expires_at
         FROM agent_attempts WHERE run_id=$1 AND attempt_no=$2",
    )
    .bind(run_id)
    .bind(attempt_no)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| conflict("attempt_stale", "attempt 不存在"))
}

#[allow(dead_code)]
#[derive(FromRow, Clone)]
struct MessageRow {
    id: Uuid,
    seq: i64,
    run_id: Option<Uuid>,
    role: String,
    content: String,
    status: String,
    tool_calls: Value,
    tool_call_id: Option<String>,
    name: Option<String>,
    created_at: DateTime<Utc>,
}

fn parse_role(value: &str) -> proto::MessageRole {
    match value {
        "user" => proto::MessageRole::User,
        "assistant" => proto::MessageRole::Assistant,
        "tool" => proto::MessageRole::Tool,
        _ => proto::MessageRole::Notice,
    }
}

fn parse_message_status(value: &str) -> proto::MessageStatus {
    match value {
        "streaming" => proto::MessageStatus::Streaming,
        "failed" => proto::MessageStatus::Failed,
        _ => proto::MessageStatus::Complete,
    }
}

fn parse_run_state(value: &str) -> proto::RunState {
    match value {
        "queued" => proto::RunState::Queued,
        "starting" => proto::RunState::Starting,
        "completed" => proto::RunState::Completed,
        "failed" => proto::RunState::Failed,
        "cancelled" => proto::RunState::Cancelled,
        "interrupted" => proto::RunState::Interrupted,
        _ => proto::RunState::Running,
    }
}

fn role_text(value: proto::MessageRole) -> &'static str {
    match value {
        proto::MessageRole::User => "user",
        proto::MessageRole::Assistant => "assistant",
        proto::MessageRole::Tool => "tool",
        proto::MessageRole::Notice => "notice",
    }
}

fn message_status_text(value: proto::MessageStatus) -> &'static str {
    match value {
        proto::MessageStatus::Streaming => "streaming",
        proto::MessageStatus::Complete => "complete",
        proto::MessageStatus::Failed => "failed",
    }
}

fn run_view(row: &RunRow) -> proto::RunView {
    proto::RunView {
        id: row.id,
        thread_id: row.thread_id,
        attempt: row.attempt as u32,
        state: parse_run_state(&row.status),
        error_code: row.error_code.clone(),
        error_message: row.error_message.clone(),
        cancel_requested: row.cancel_requested,
        created_at: row.created_at,
        started_at: row.started_at,
        finished_at: row.finished_at,
        usage: serde_json::from_value::<proto::TokenUsage>(row.usage.clone()).unwrap_or_default(),
    }
}

fn message_from_row(row: &MessageRow) -> proto::Message {
    proto::Message {
        id: row.id,
        seq: Some(row.seq),
        role: parse_role(&row.role),
        content: row.content.clone(),
        status: parse_message_status(&row.status),
        tool_calls: serde_json::from_value::<Vec<proto::ToolCall>>(row.tool_calls.clone())
            .unwrap_or_default(),
        tool_call_id: row.tool_call_id.clone(),
        name: row.name.clone(),
        created_at: row.created_at,
    }
}

async fn thread_messages(tx: &mut Tx, thread_id: Uuid) -> RtResult<Vec<proto::Message>> {
    let rows: Vec<MessageRow> = sqlx::query_as(
        "SELECT id,seq,run_id,role,content,status,tool_calls,tool_call_id,name,created_at
         FROM agent_runtime_messages WHERE thread_id=$1 ORDER BY seq",
    )
    .bind(thread_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(rows.iter().map(message_from_row).collect())
}

fn parse_tool_checkpoint_status(value: &str) -> proto::ToolCallStatus {
    match value {
        "completed" => proto::ToolCallStatus::Completed,
        "failed" => proto::ToolCallStatus::Failed,
        "uncertain" => proto::ToolCallStatus::Uncertain,
        _ => proto::ToolCallStatus::Started,
    }
}

#[derive(FromRow)]
struct ToolReceiptRow {
    call_id: String,
    step_no: i32,
    name: String,
    status: String,
    content: Option<String>,
    error_code: Option<String>,
    error_message: Option<String>,
    commit_response: Option<Value>,
}

/// Builds the cumulative run checkpoint from durable manager state. Steps,
/// model calls, tool receipts and the linked workspace commit are the source
/// of truth; the runtime only mirrors them into its local counters.
async fn load_run_checkpoint(tx: &mut Tx, run: &RunRow) -> RtResult<proto::RunCheckpoint> {
    let start_seq: i64 = sqlx::query_scalar(
        "SELECT COALESCE((SELECT seq FROM agent_runtime_messages WHERE id=$1 AND thread_id=$2),0)",
    )
    .bind(run.trigger_message_id)
    .bind(run.thread_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    let steps_used: i64 = sqlx::query_scalar(
        "SELECT GREATEST(
           (SELECT count(*) FROM agent_runtime_steps WHERE run_id=$1),
           (SELECT count(*) FROM agent_runtime_messages
            WHERE run_id=$1 AND role='assistant' AND status='complete')
         )",
    )
    .bind(run.id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    let max_step: i32 = sqlx::query_scalar(
        "SELECT GREATEST(
           COALESCE((SELECT max(step_no) FROM agent_runtime_steps WHERE run_id=$1),0),
           COALESCE((SELECT max(step_no) FROM model_calls WHERE run_id=$1),0)
         )",
    )
    .bind(run.id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    let tool_calls_used: i64 =
        sqlx::query_scalar("SELECT count(*) FROM tool_receipts WHERE run_id=$1")
            .bind(run.id)
            .fetch_one(&mut **tx)
            .await
            .map_err(db_error)?;
    let elapsed_ms: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(GREATEST(0,
           (EXTRACT(EPOCH FROM (COALESCE(finished_at, now()) - started_at)) * 1000)::bigint
         )),0)::bigint FROM agent_attempts WHERE run_id=$1",
    )
    .bind(run.id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    let rows: Vec<ToolReceiptRow> = sqlx::query_as(
        "SELECT tc.call_id,tc.step_no,tc.name,tc.status,tc.content,tc.error_code,tc.error_message,
                wc.response AS commit_response
         FROM tool_receipts tc
         LEFT JOIN LATERAL (
           SELECT response FROM agent_runtime_workspace_commits c
           WHERE c.run_id=tc.run_id AND c.tool_call_id=tc.call_id
           ORDER BY c.created_at DESC LIMIT 1
         ) wc ON true
         WHERE tc.run_id=$1
         ORDER BY tc.created_at, tc.call_id",
    )
    .bind(run.id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    let tool_calls = rows
        .into_iter()
        .map(|row| proto::ToolCallCheckpoint {
            call_id: row.call_id,
            step_no: row.step_no.max(0) as u32,
            name: row.name,
            status: parse_tool_checkpoint_status(&row.status),
            content: row.content,
            error_code: row.error_code,
            error_message: row.error_message,
            workspace_commit: row
                .commit_response
                .and_then(|value| serde_json::from_value(value).ok()),
        })
        .collect();
    Ok(proto::RunCheckpoint {
        steps_used: steps_used.max(0) as u32,
        next_step_no: max_step.max(0) as u32,
        tool_calls_used: tool_calls_used.max(0) as u32,
        elapsed_ms: elapsed_ms.max(0) as u64,
        start_seq,
        tool_calls,
    })
}

async fn pending_inputs_for_run(tx: &mut Tx, run_id: Uuid) -> RtResult<Vec<proto::PendingInput>> {
    let rows: Vec<(Uuid, i64, String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT id,position,content,created_at FROM agent_runtime_inputs
         WHERE target_run_id=$1 AND mode='steer' AND status='pending' ORDER BY position LIMIT 20",
    )
    .bind(run_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(rows
        .into_iter()
        .map(
            |(input_id, position, content, created_at)| proto::PendingInput {
                input_id,
                position,
                content,
                created_at,
            },
        )
        .collect())
}

fn control_for(
    run: &RunRow,
    lease_expires_at: Option<DateTime<Utc>>,
    cancel_task_ids: Vec<Uuid>,
    pending_inputs: Vec<proto::PendingInput>,
) -> proto::RuntimeControl {
    proto::RuntimeControl {
        cancel_requested: run.cancel_requested,
        permission_revoked: false,
        state: parse_run_state(&run.status),
        lease_expires_at: lease_expires_at
            .unwrap_or_else(|| Utc::now() + chrono::Duration::seconds(lease_seconds())),
        cancel_task_ids,
        pending_inputs,
    }
}

/// Unfulfilled per-task stop requests for the current attempt, handed to the
/// container on every event ack / heartbeat. Tasks drop out of this list as
/// soon as the runtime reports their terminal state.
async fn pending_task_cancels(tx: &mut Tx, run_id: Uuid, attempt_no: i32) -> RtResult<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT task_id FROM agent_runtime_tasks
         WHERE run_id=$1 AND attempt_no=$2 AND cancel_requested AND state='running'
         ORDER BY created_at",
    )
    .bind(run_id)
    .bind(attempt_no)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)
}

fn task_mode_text(mode: proto::TaskMode) -> &'static str {
    match mode {
        proto::TaskMode::Sync => "sync",
        proto::TaskMode::Async => "async",
    }
}

/// Terminal-state backstop for tasks: once the run finishes or is reaped, no
/// command may remain `running` in the manager's records. The runtime kills
/// the process groups itself on exit; this covers crashed/killed containers.
async fn interrupt_running_tasks(tx: &mut Tx, run_id: Uuid) -> RtResult<()> {
    sqlx::query(
        "UPDATE agent_runtime_tasks SET state='interrupted',finished_at=now(),updated_at=now()
         WHERE run_id=$1 AND state='running'",
    )
    .bind(run_id)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

pub(crate) fn tool_descriptor_for(name: &str) -> Option<proto::ToolDescriptor> {
    let (description, parameters) = match name {
        "list_files" => (
            "列出一个工作空间相对目录中的文件和子目录。只读。路径必须是相对工作空间根的路径。",
            json!({"type":"object","properties":{"path":{"type":"string"}},"additionalProperties":false}),
        ),
        "read_file" => (
            "按行范围读取 UTF-8 文本并返回文件版本。修改文件前必须调用。",
            json!({"type":"object","properties":{"path":{"type":"string"},"start_line":{"type":"integer","minimum":1},"end_line":{"type":"integer","minimum":1}},"required":["path"],"additionalProperties":false}),
        ),
        "search_files" => (
            "在工作空间文本文件中按字面内容搜索，返回相对路径、行号和片段。只读。",
            json!({"type":"object","properties":{"query":{"type":"string"},"path":{"type":"string"}},"required":["query"],"additionalProperties":false}),
        ),
        "echo" => (
            "平台工具网关连通性测试：回显调用参数。",
            json!({"type":"object","additionalProperties":true}),
        ),
        "read_record" => (
            "按记录 ID 读取当前成员有权访问的项目记录（只读）。",
            json!({"type":"object","properties":{"record_id":{"type":"string"}},"required":["record_id"],"additionalProperties":false}),
        ),
        "read_record_field" => (
            "读取当前 HTML 编辑会话所涉记录字段的正文、记录版本和内容 SHA-256。正文通过 MCP 返回，不需要读取工作空间文件。",
            json!({"type":"object","properties":{"record_id":{"type":"string"},"field_key":{"type":"string"}},"required":["record_id","field_key"],"additionalProperties":false}),
        ),
        "write_record_field" => (
            "通过 MCP 把 content 保存为当前 HTML 字段的新不可变版本，并同步内部编辑状态。必须提供读取时的记录版本和内容 SHA-256；任一变化都会拒绝覆盖。",
            json!({"type":"object","properties":{"record_id":{"type":"string"},"field_key":{"type":"string"},"content":{"type":"string"},"expected_revision":{"type":"integer","minimum":1},"source_file_version":{"type":"string","minLength":64,"maxLength":64}},"required":["record_id","field_key","content","expected_revision","source_file_version"],"additionalProperties":false}),
        ),
        "list_knowledge_bases" => (
            "列出发起人可读且 Token 范围允许的知识库（只读）。",
            json!({"type":"object","properties":{},"additionalProperties":false}),
        ),
        "list_knowledge_documents" => (
            "列出知识库中的 Markdown 文档及版本元数据；path_prefix 可收窄目录范围（只读）。",
            json!({"type":"object","properties":{"knowledge_base_id":{"type":"string","format":"uuid"},"path_prefix":{"type":"string"}},"required":["knowledge_base_id"],"additionalProperties":false}),
        ),
        "grop_knowledge" => (
            "跨知识库内所有匹配的当前 Markdown 文件搜索，返回文件路径、行号、列号和上下文；path_prefix 仅用于收窄目录范围（只读）。",
            json!({"type":"object","properties":{"knowledge_base_id":{"type":"string","format":"uuid"},"query":{"type":"string","minLength":1,"maxLength":200},"path_prefix":{"type":"string"},"regex":{"type":"boolean","default":false},"case_sensitive":{"type":"boolean","default":false},"context_lines":{"type":"integer","minimum":0,"maximum":5,"default":0},"limit":{"type":"integer","minimum":1,"maximum":100,"default":50},"cursor":{"type":"integer","minimum":0,"default":0}},"required":["knowledge_base_id","query"],"additionalProperties":false}),
        ),
        "download_knowledge_document" => (
            "按逻辑路径下载 Markdown 正文和版本元数据；可指定历史版本及行范围（只读）。",
            json!({"type":"object","properties":{"knowledge_base_id":{"type":"string","format":"uuid"},"path":{"type":"string"},"version":{"type":"integer","minimum":1},"start_line":{"type":"integer","minimum":1},"end_line":{"type":"integer","minimum":1}},"required":["knowledge_base_id","path"],"additionalProperties":false}),
        ),
        "create_knowledge_document" => (
            "在指定知识库创建 Markdown 文档的第一个不可变版本。外部 Token 必须显式限定知识库范围。",
            json!({"type":"object","properties":{"knowledge_base_id":{"type":"string","format":"uuid"},"name":{"type":"string","minLength":1,"maxLength":200},"path":{"type":"string"},"content":{"type":"string","minLength":1},"change_summary":{"type":"string"}},"required":["knowledge_base_id","name","path","content"],"additionalProperties":false}),
        ),
        "update_knowledge_document" => (
            "按 expected_version 乐观并发控制创建 Markdown 新不可变版本，不覆盖历史文件。外部 Token 必须显式限定知识库范围。",
            json!({"type":"object","properties":{"knowledge_base_id":{"type":"string","format":"uuid"},"path":{"type":"string"},"expected_version":{"type":"integer","minimum":1},"content":{"type":"string","minLength":1},"change_summary":{"type":"string"}},"required":["knowledge_base_id","path","expected_version","content"],"additionalProperties":false}),
        ),
        "list_projects" => (
            "列出发起人可访问且 Token 范围允许的项目（只读）。",
            json!({"type":"object","properties":{"limit":{"type":"integer","minimum":1,"maximum":100}},"additionalProperties":false}),
        ),
        "search_records" => (
            "按标题或正文检索发起人可查看的项目记录（只读）。可指定 project_id 收窄范围。",
            json!({"type":"object","properties":{"query":{"type":"string"},"project_id":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":50}},"required":["query"],"additionalProperties":false}),
        ),
        "list_inbox" => (
            "列出发起人的流程待办和仓库通知（只读）。可指定 project_id 收窄范围。",
            json!({"type":"object","properties":{"project_id":{"type":"string"}},"additionalProperties":false}),
        ),
        "list_repositories" => (
            "列出发起人可读取且 Token 范围允许的 Git 仓库（只读）。",
            json!({"type":"object","properties":{"limit":{"type":"integer","minimum":1,"maximum":100}},"additionalProperties":false}),
        ),
        "list_pipeline_runs" => (
            "列出指定可读取仓库的流水线运行及状态（只读）。",
            json!({"type":"object","properties":{"repository_id":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":100}},"required":["repository_id"],"additionalProperties":false}),
        ),
        "list_deployments" => (
            "列出指定可读取仓库的部署记录；返回状态和制品摘要，不返回密钥（只读）。",
            json!({"type":"object","properties":{"repository_id":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":100}},"required":["repository_id"],"additionalProperties":false}),
        ),
        "create_record" => (
            "新增普通项目记录。外部 Token 必须提供 project_id 且 Token 必须显式限定该项目；流程 Run 使用冻结任务项目与节点授权。标题、正文和字段均来自本次显式工具参数。",
            json!({"type":"object","properties":{"project_id":{"type":"string"},"view_key":{"type":"string"},"title":{"type":"string"},"body":{"type":"string"},"data":{"type":"object"}},"required":["view_key","title"],"additionalProperties":false}),
        ),
        "update_record" => (
            "修改有权更新的普通项目记录。外部 Token 必须显式限定记录所在项目；流程 Run 使用冻结任务授权。必须提供读取时看到的 expected_revision，版本变化时拒绝覆盖。",
            json!({"type":"object","properties":{"record_id":{"type":"string"},"expected_revision":{"type":"integer","minimum":1},"title":{"type":"string"},"body":{"type":"string"},"data":{"type":"object"}},"required":["record_id","expected_revision"],"additionalProperties":false}),
        ),
        "start_flow" => (
            "通过当前智能体获准的 agent 触发器发起流程。只能使用当前项目模板中显式配置的触发器。",
            json!({"type":"object","properties":{"trigger_key":{"type":"string"},"record_ids":{"type":"array","items":{"type":"string"}},"inputs":{"type":"object"}},"required":["trigger_key"],"additionalProperties":false}),
        ),
        "write_workspace" | "manage_workspace" => (
            "在当前流程任务固定的工作空间授权内执行显式文件操作。write 写入文本，manage 还可 mkdir、move、delete；已有文件使用固定 base_version。",
            json!({"type":"object","properties":{"operations":{"type":"array","items":{"type":"object","properties":{"op":{"type":"string","enum":["write","mkdir","move","delete"]},"path":{"type":"string"},"to":{"type":"string"},"content":{"type":"string"},"content_base64":{"type":"string"},"content_type":{"type":"string"},"base_version":{"type":"integer","minimum":1}},"required":["op","path"],"additionalProperties":false}}},"required":["operations"],"additionalProperties":false}),
        ),
        "complete_task" => (
            "完成当前流程或委托任务并真实推进流程。action 必须使用任务包给定的 completion_action；只有 success=true 才表示流程已推进。",
            json!({"type":"object","properties":{"action":{"type":"string","enum":["complete","submit","approve"]},"summary":{"type":"string"},"evidence":{"type":"array","items":{"type":"string"}}},"required":["action","summary"],"additionalProperties":false}),
        ),
        "apply_patch" => (
            "以结构化变更修改工作空间文件。action=create 创建文件；update 需要 base_version 和 content；delete 需要 base_version。",
            json!({"type":"object","properties":{"changes":{"type":"array","items":{"type":"object","properties":{"action":{"type":"string","enum":["create","update","delete"]},"path":{"type":"string"},"content":{"type":"string"},"base_version":{"type":"string"}},"required":["action","path"],"additionalProperties":false}}},"required":["changes"],"additionalProperties":false}),
        ),
        "bash" => (
            "在工作空间内执行 bash 命令，返回退出码、标准输出和标准错误。同步命令产生的文件变化会按工作区版本提交。run_in_background=true 时立即返回 task_id，命令在后台运行（不参与自动工作区提交），用 task_list/task_output/task_stop 管理。每条命令都是受管任务，运行超时或被停止会终止整个进程组。",
            json!({"type":"object","properties":{"command":{"type":"string"},"workdir":{"type":"string"},"timeout_ms":{"type":"integer","minimum":100,"maximum":600000},"run_in_background":{"type":"boolean"}},"required":["command"],"additionalProperties":false}),
        ),
        "task_list" => (
            "列出本次运行的全部命令任务：运行中的在前，随后是最近完成的任务，含命令、状态、退出码和耗时。只读。",
            json!({"type":"object","additionalProperties":false}),
        ),
        "task_output" => (
            "查看指定命令任务的当前输出与状态（只读）。task_id 来自后台 bash 调用或 task_list。",
            json!({"type":"object","properties":{"task_id":{"type":"string","format":"uuid"}},"required":["task_id"],"additionalProperties":false}),
        ),
        "task_stop" => (
            "停止指定命令任务：向整个进程组发 SIGTERM，2 秒后仍未退出则 SIGKILL。已结束的任务返回其终态。",
            json!({"type":"object","properties":{"task_id":{"type":"string","format":"uuid"}},"required":["task_id"],"additionalProperties":false}),
        ),
        "ask_user" => (
            "需要用户决定或补充信息时提问。wait=true 时等待回答，否则立即返回 question_id，稍后可用 get_answer 查询。options 可提供最多 6 个选项。",
            json!({"type":"object","properties":{"question":{"type":"string","minLength":1,"maxLength":2000},"options":{"type":"array","items":{"type":"string","minLength":1,"maxLength":200},"maxItems":6},"wait":{"type":"boolean","default":true}},"required":["question"],"additionalProperties":false}),
        ),
        "get_answer" => (
            "查询当前 Run 中由 ask_user 创建的问题及回答，不阻塞。",
            json!({"type":"object","properties":{"question_id":{"type":"string","format":"uuid"}},"required":["question_id"],"additionalProperties":false}),
        ),
        "update_plan" => (
            "复杂任务用完整步骤列表创建或更新计划，每步状态为 pending、in_progress 或 completed；简单任务无需计划。",
            json!({"type":"object","properties":{"steps":{"type":"array","minItems":1,"maxItems":20,"items":{"type":"object","properties":{"id":{"type":"string","minLength":1,"maxLength":80},"title":{"type":"string","minLength":1,"maxLength":300},"status":{"type":"string","enum":["pending","in_progress","completed"]}},"required":["id","title","status"],"additionalProperties":false}}},"required":["steps"],"additionalProperties":false}),
        ),
        "read" => (
            "按行范围读取工作空间中的 UTF-8 文本文件并返回当前版本。",
            json!({"type":"object","properties":{"path":{"type":"string"},"start_line":{"type":"integer","minimum":1},"end_line":{"type":"integer","minimum":1}},"required":["path"],"additionalProperties":false}),
        ),
        "write" => (
            "创建或整文件写入工作空间文本文件。可选 base_version 防止覆盖并发修改。",
            json!({"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"},"base_version":{"type":"string"}},"required":["path","content"],"additionalProperties":false}),
        ),
        "edit" => (
            "在工作空间现有文件中用 old_string 替换 new_string。可选 base_version 防止覆盖并发修改。",
            json!({"type":"object","properties":{"path":{"type":"string"},"old_string":{"type":"string"},"new_string":{"type":"string"},"replace_all":{"type":"boolean"},"base_version":{"type":"string"}},"required":["path","old_string","new_string"],"additionalProperties":false}),
        ),
        _ => return None,
    };
    Some(proto::ToolDescriptor {
        name: name.to_owned(),
        description: description.to_owned(),
        parameters,
    })
}

fn tools_for(spec: &proto::RunSpec) -> Vec<proto::ToolDescriptor> {
    spec.toolbox
        .iter()
        .filter_map(|binding| tool_descriptor_for(&binding.name))
        .collect()
}

async fn bootstrap(
    State(app): State<App>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<proto::BootstrapRequest>,
) -> RtResult<Json<proto::BootstrapResponse>> {
    validate_version(request.protocol_version)?;
    let auth = token_auth(&app, &headers).await?;
    if auth.run_id != run_id {
        return Err(RtError::new(
            StatusCode::NOT_FOUND,
            "run_not_found",
            "Run 不存在",
        ));
    }
    if auth.attempt_no != request.attempt as i32 {
        return Err(conflict("attempt_stale", "attempt 不匹配"));
    }
    let mut tx = app.pool.begin().await.map_err(db_error)?;
    set_tenant(&mut tx, auth.tenant).await?;
    let run = load_run(&mut tx, run_id).await?;
    if run.attempt != auth.attempt_no {
        return Err(conflict("attempt_stale", "attempt 不匹配"));
    }
    let spec: proto::RunSpec = serde_json::from_value(run.spec.clone()).map_err(|error| {
        RtError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            format!("Run spec 无效：{error}"),
        )
    })?;
    let thread = load_thread(&mut tx, run.thread_id, false).await?;
    let attempt = load_attempt(&mut tx, run_id, auth.attempt_no).await?;
    let messages = thread_messages(&mut tx, run.thread_id).await?;
    let workspace = match &spec.environment {
        proto::EnvironmentBinding::WorkspaceSnapshot {
            snapshot_id,
            workspace_name,
        } => Some(proto::WorkspaceSnapshot {
            snapshot_id: snapshot_id.clone(),
            workspace_name: workspace_name.clone(),
        }),
        proto::EnvironmentBinding::Empty => None,
    };
    let response = proto::BootstrapResponse {
        protocol_version: proto::PROTOCOL_VERSION,
        server_time: Utc::now(),
        run: run_view(&run),
        spec: spec.clone(),
        thread: proto::ThreadSnapshot {
            id: thread.id,
            summary: thread.summary,
            summary_before_seq: thread.summary_before_seq,
            event_seq: thread.event_seq,
            messages,
        },
        tools: tools_for(&spec),
        workspace,
        lease: proto::LeaseInfo {
            lease_expires_at: attempt
                .lease_expires_at
                .unwrap_or_else(|| Utc::now() + chrono::Duration::seconds(lease_seconds())),
            heartbeat_interval_ms: heartbeat_interval_ms(),
        },
        checkpoint: Some(load_run_checkpoint(&mut tx, &run).await?),
    };
    tx.commit().await.map_err(db_error)?;
    Ok(Json(response))
}

async fn events(
    State(app): State<App>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<proto::EventBatchRequest>,
) -> RtResult<Json<proto::EventBatchResponse>> {
    validate_version(request.protocol_version)?;
    let auth = token_auth(&app, &headers).await?;
    if auth.run_id != run_id {
        return Err(RtError::new(
            StatusCode::NOT_FOUND,
            "run_not_found",
            "Run 不存在",
        ));
    }
    if auth.attempt_no != request.attempt as i32 {
        return Err(conflict("attempt_stale", "attempt 不匹配"));
    }
    let mut tx = app.pool.begin().await.map_err(db_error)?;
    set_tenant(&mut tx, auth.tenant).await?;
    let run = load_run(&mut tx, run_id).await?;
    if run.attempt != auth.attempt_no {
        return Err(conflict("attempt_stale", "attempt 不匹配"));
    }
    if run.status != "running" {
        return Err(conflict("run_terminal", "Run 已不在运行状态"));
    }
    if run.cancel_requested {
        return Err(conflict("run_cancelled", "运行已收到取消或撤权请求"));
    }
    let mut thread = load_thread(&mut tx, run.thread_id, true).await?;
    let attempt = load_attempt(&mut tx, run_id, auth.attempt_no).await?;
    let mut ack = attempt.ack_seq;
    let mut message_seq = thread.message_seq;
    let mut event_seq = thread.event_seq;
    let mut assignments: Vec<proto::MessageSeqAssignment> = Vec::new();
    let mut created_ids: Vec<Uuid> = Vec::new();

    for agent_event in &request.events {
        let client_seq = agent_event.client_seq as i64;
        if client_seq <= ack {
            continue;
        }
        if client_seq != ack + 1 {
            return Err(conflict(
                "event_sequence_gap",
                format!("期望 client_seq {}，收到 {client_seq}", ack + 1),
            ));
        }
        let mut event = agent_event.event.clone();
        match &mut event {
            proto::RuntimeEvent::RunUpdated(_) => {
                return Err(conflict("event_not_allowed", "容器不能上报 run_updated"));
            }
            proto::RuntimeEvent::MessageCreated(payload) => {
                let message = &mut payload.message;
                let exists: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM agent_runtime_messages WHERE id=$1)",
                )
                .bind(message.id)
                .fetch_one(&mut *tx)
                .await
                .map_err(db_error)?;
                if exists {
                    return Err(conflict("message_exists", "消息 id 已存在"));
                }
                message_seq += 1;
                let seq = message_seq;
                message.seq = Some(seq);
                let tool_calls =
                    serde_json::to_value(&message.tool_calls).unwrap_or_else(|_| json!([]));
                sqlx::query(
                    "INSERT INTO agent_runtime_messages(id,tenant_id,thread_id,seq,run_id,role,content,status,tool_calls,tool_call_id,name,created_at)
                     VALUES($1,current_tenant(),$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
                )
                .bind(message.id)
                .bind(thread.id)
                .bind(seq)
                .bind(run_id)
                .bind(role_text(message.role))
                .bind(&message.content)
                .bind(message_status_text(message.status))
                .bind(tool_calls)
                .bind(&message.tool_call_id)
                .bind(&message.name)
                .bind(message.created_at)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
                created_ids.push(message.id);
            }
            proto::RuntimeEvent::MessageDelta(payload) => {
                let affected = sqlx::query(
                    "UPDATE agent_runtime_messages SET content=content||$1,updated_at=now()
                     WHERE id=$2 AND thread_id=$3",
                )
                .bind(&payload.delta)
                .bind(payload.message_id)
                .bind(thread.id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?
                .rows_affected();
                if affected == 0 {
                    return Err(conflict("message_not_found", "delta 的消息不存在"));
                }
            }
            proto::RuntimeEvent::MessageCompleted(payload) => {
                let message = &payload.message;
                let tool_calls =
                    serde_json::to_value(&message.tool_calls).unwrap_or_else(|_| json!([]));
                let affected = sqlx::query(
                    "UPDATE agent_runtime_messages SET content=$1,status=$2,tool_calls=$3,
                       tool_call_id=$4,name=$5,updated_at=now()
                     WHERE id=$6 AND thread_id=$7",
                )
                .bind(&message.content)
                .bind(message_status_text(message.status))
                .bind(tool_calls)
                .bind(&message.tool_call_id)
                .bind(&message.name)
                .bind(message.id)
                .bind(thread.id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?
                .rows_affected();
                if affected == 0 {
                    return Err(conflict("message_not_found", "完成事件的消息不存在"));
                }
            }
            proto::RuntimeEvent::ContextCompacted(payload) => {
                if payload.through_seq < thread.summary_before_seq
                    || payload.through_seq > message_seq
                    || payload.covered_messages == 0
                {
                    return Err(bad("invalid_compaction", "摘要范围不合法"));
                }
                thread.summary = Some(payload.summary.clone());
                thread.summary_before_seq = payload.through_seq;
            }
            proto::RuntimeEvent::StepCompleted(payload) => {
                let manifest = serde_json::to_value(&payload.context).unwrap_or_else(|_| json!({}));
                sqlx::query(
                    "INSERT INTO agent_runtime_steps(tenant_id,run_id,step_no,assistant_message_id,model_call_id,context_manifest)
                     VALUES(current_tenant(),$1,$2,$3,$4,$5)
                     ON CONFLICT (run_id,step_no) DO NOTHING",
                )
                .bind(run_id)
                .bind(payload.step_no as i32)
                .bind(payload.assistant_message_id)
                .bind(payload.model_call_id)
                .bind(manifest)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            }
            proto::RuntimeEvent::ToolStarted(payload) => {
                sqlx::query(
                    "INSERT INTO tool_receipts(tenant_id,run_id,call_id,attempt_no,name,status)
                     VALUES(current_tenant(),$1,$2,$3,$4,'started')
                     ON CONFLICT (run_id,call_id) DO NOTHING",
                )
                .bind(run_id)
                .bind(&payload.tool_call_id)
                .bind(auth.attempt_no)
                .bind(&payload.name)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            }
            proto::RuntimeEvent::ToolCompleted(payload) => {
                sqlx::query(
                    "INSERT INTO tool_receipts(tenant_id,run_id,call_id,attempt_no,name,status,content)
                     VALUES(current_tenant(),$1,$2,$3,$4,'completed',$5)
                     ON CONFLICT (run_id,call_id) DO UPDATE
                       SET status='completed',content=EXCLUDED.content,attempt_no=EXCLUDED.attempt_no,
                           updated_at=now()",
                )
                .bind(run_id)
                .bind(&payload.tool_call_id)
                .bind(auth.attempt_no)
                .bind(&payload.name)
                .bind(&payload.content)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            }
            proto::RuntimeEvent::ToolFailed(payload) => {
                sqlx::query(
                    "INSERT INTO tool_receipts(tenant_id,run_id,call_id,attempt_no,name,status,error_code,error_message)
                     VALUES(current_tenant(),$1,$2,$3,$4,'failed',$5,$6)
                     ON CONFLICT (run_id,call_id) DO UPDATE
                       SET status=CASE WHEN tool_receipts.status='uncertain'
                                            AND EXCLUDED.error_code='tool_result_uncertain'
                                       THEN 'uncertain' ELSE 'failed' END,
                           error_code=EXCLUDED.error_code,error_message=EXCLUDED.error_message,
                           attempt_no=EXCLUDED.attempt_no,updated_at=now()",
                )
                .bind(run_id)
                .bind(&payload.tool_call_id)
                .bind(auth.attempt_no)
                .bind(&payload.name)
                .bind(&payload.code)
                .bind(&payload.message)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            }
            proto::RuntimeEvent::Notice(_) => {}
            proto::RuntimeEvent::TaskStarted(payload) => {
                sqlx::query(
                    "INSERT INTO agent_runtime_tasks(tenant_id,run_id,task_id,attempt_no,tool_call_id,command,workdir,mode,state,pid)
                     VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,'running',$8)
                     ON CONFLICT (run_id,task_id) DO NOTHING",
                )
                .bind(run_id)
                .bind(payload.task_id)
                .bind(auth.attempt_no)
                .bind(&payload.tool_call_id)
                .bind(&payload.command)
                .bind(&payload.workdir)
                .bind(task_mode_text(payload.mode))
                .bind(payload.pid.map(|pid| pid as i32))
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            }
            proto::RuntimeEvent::TaskOutput(payload) => {
                sqlx::query(
                    "UPDATE agent_runtime_tasks SET output=right(output||$3,65536),updated_at=now()
                     WHERE run_id=$1 AND task_id=$2",
                )
                .bind(run_id)
                .bind(payload.task_id)
                .bind(&payload.delta)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            }
            proto::RuntimeEvent::TaskFinished(payload) => {
                sqlx::query(
                    "UPDATE agent_runtime_tasks SET state=$3,exit_code=$4,duration_ms=$5,
                       finished_at=now(),updated_at=now()
                     WHERE run_id=$1 AND task_id=$2 AND state='running'",
                )
                .bind(run_id)
                .bind(payload.task_id)
                .bind(payload.state.as_str())
                .bind(payload.exit_code)
                .bind(payload.duration_ms as i64)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            }
        }

        event_seq += 1;
        let payload = serde_json::to_value(&event).unwrap_or_else(|_| json!({}));
        let event_type = event.event_type();
        sqlx::query(
            "INSERT INTO agent_runtime_events(tenant_id,thread_id,seq,run_id,type,payload)
             VALUES(current_tenant(),$1,$2,$3,$4,$5)",
        )
        .bind(thread.id)
        .bind(event_seq)
        .bind(run_id)
        .bind(event_type)
        .bind(payload)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        ack = client_seq;
    }

    // Assignments are returned for every message created in this request,
    // including a retried batch that was already acked before the response
    // was lost.
    if !created_ids.is_empty() || !request.events.is_empty() {
        for agent_event in &request.events {
            if let proto::RuntimeEvent::MessageCreated(payload) = &agent_event.event
                && let Some(seq) = sqlx::query_scalar::<_, i64>(
                    "SELECT seq FROM agent_runtime_messages WHERE id=$1 AND thread_id=$2",
                )
                .bind(payload.message.id)
                .bind(thread.id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?
            {
                assignments.push(proto::MessageSeqAssignment {
                    message_id: payload.message.id,
                    seq,
                });
            }
        }
    }

    sqlx::query(
        "UPDATE agent_threads SET message_seq=$1,event_seq=$2,summary=$3,
           summary_before_seq=$4,updated_at=now() WHERE id=$5",
    )
    .bind(message_seq)
    .bind(event_seq)
    .bind(&thread.summary)
    .bind(thread.summary_before_seq)
    .bind(thread.id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "UPDATE agent_attempts SET ack_seq=$1,heartbeat_at=now(),
           lease_expires_at=now()+make_interval(secs => $2)
         WHERE run_id=$3 AND attempt_no=$4",
    )
    .bind(ack)
    .bind(lease_seconds() as f64)
    .bind(run_id)
    .bind(auth.attempt_no)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    let lease: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT lease_expires_at FROM agent_attempts WHERE run_id=$1 AND attempt_no=$2",
    )
    .bind(run_id)
    .bind(auth.attempt_no)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    let response = proto::EventBatchResponse {
        protocol_version: proto::PROTOCOL_VERSION,
        ack_seq: ack as u64,
        thread_event_seq: event_seq,
        assignments,
        control: control_for(
            &run,
            lease,
            pending_task_cancels(&mut tx, run_id, auth.attempt_no).await?,
            pending_inputs_for_run(&mut tx, run_id).await?,
        ),
    };
    tx.commit().await.map_err(db_error)?;
    Ok(Json(response))
}

async fn heartbeat(
    State(app): State<App>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<proto::HeartbeatRequest>,
) -> RtResult<Json<proto::HeartbeatResponse>> {
    validate_version(request.protocol_version)?;
    let auth = token_auth(&app, &headers).await?;
    if auth.run_id != run_id {
        return Err(RtError::new(
            StatusCode::NOT_FOUND,
            "run_not_found",
            "Run 不存在",
        ));
    }
    if auth.attempt_no != request.attempt as i32 {
        return Err(conflict("attempt_stale", "attempt 不匹配"));
    }
    let mut tx = app.pool.begin().await.map_err(db_error)?;
    set_tenant(&mut tx, auth.tenant).await?;
    let run = load_run(&mut tx, run_id).await?;
    if run.attempt != auth.attempt_no {
        return Err(conflict("attempt_stale", "attempt 不匹配"));
    }
    sqlx::query(
        "UPDATE agent_attempts SET heartbeat_at=now(),
           lease_expires_at=now()+make_interval(secs => $1)
         WHERE run_id=$2 AND attempt_no=$3",
    )
    .bind(lease_seconds() as f64)
    .bind(run_id)
    .bind(auth.attempt_no)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "UPDATE repository_tokens SET expires_at=now()+make_interval(secs => $1)
         WHERE kind='runtime' AND run_id=$2 AND attempt_no=$3 AND revoked_at IS NULL",
    )
    .bind(lease_seconds().clamp(60, 86_400) as f64 + 300.0)
    .bind(run_id)
    .bind(auth.attempt_no)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    let lease: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT lease_expires_at FROM agent_attempts WHERE run_id=$1 AND attempt_no=$2",
    )
    .bind(run_id)
    .bind(auth.attempt_no)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    let response = proto::HeartbeatResponse {
        protocol_version: proto::PROTOCOL_VERSION,
        server_time: Utc::now(),
        control: control_for(
            &run,
            lease,
            pending_task_cancels(&mut tx, run_id, auth.attempt_no).await?,
            pending_inputs_for_run(&mut tx, run_id).await?,
        ),
    };
    tx.commit().await.map_err(db_error)?;
    Ok(Json(response))
}

#[derive(FromRow)]
struct InputDeliveryRow {
    id: Uuid,
    position: i64,
    status: String,
    message_id: Option<Uuid>,
    content: String,
    created_by: Uuid,
    created_at: DateTime<Utc>,
}

async fn delivery_input(tx: &mut Tx, run_id: Uuid, input_id: Uuid) -> RtResult<InputDeliveryRow> {
    sqlx::query_as(
        "SELECT id,position,status,message_id,content,created_by,created_at
         FROM agent_runtime_inputs WHERE id=$1 AND target_run_id=$2 FOR UPDATE",
    )
    .bind(input_id)
    .bind(run_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or_else(|| conflict("input_not_pending", "输入不属于当前 Run 或已被处理"))
}

async fn materialize_input(
    tx: &mut Tx,
    run: &RunRow,
    input_id: Uuid,
    expected_status: &str,
) -> RtResult<proto::Message> {
    let input = delivery_input(tx, run.id, input_id).await?;
    if input.status == "delivered" {
        let message_id = input
            .message_id
            .ok_or_else(|| conflict("input_delivery_invalid", "输入投递记录缺少消息"))?;
        let row: MessageRow = sqlx::query_as(
            "SELECT id,seq,run_id,role,content,status,tool_calls,tool_call_id,name,created_at
             FROM agent_runtime_messages WHERE id=$1 AND thread_id=$2",
        )
        .bind(message_id)
        .bind(run.thread_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?;
        return Ok(message_from_row(&row));
    }
    if input.status != expected_status {
        return Err(conflict(
            "input_not_pending",
            "输入已取消、已投递或状态已变化",
        ));
    }
    let seq: i64 = sqlx::query_scalar(
        "UPDATE agent_threads SET message_seq=message_seq+1,updated_at=now()
         WHERE id=$1 RETURNING message_seq",
    )
    .bind(run.thread_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    let message_id = Uuid::new_v4();
    let created_at = Utc::now();
    sqlx::query(
        "INSERT INTO agent_runtime_messages(id,tenant_id,thread_id,seq,run_id,role,content,status,created_at)
         VALUES($1,current_tenant(),$2,$3,$4,'user',$5,'complete',$6)",
    )
    .bind(message_id)
    .bind(run.thread_id)
    .bind(seq)
    .bind(run.id)
    .bind(&input.content)
    .bind(created_at)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "UPDATE agent_runtime_inputs SET status='delivered',message_id=$2,delivered_at=now()
         WHERE id=$1",
    )
    .bind(input.id)
    .bind(message_id)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    let message = proto::Message {
        id: message_id,
        seq: Some(seq),
        role: proto::MessageRole::User,
        content: input.content,
        status: proto::MessageStatus::Complete,
        tool_calls: vec![],
        tool_call_id: None,
        name: None,
        created_at,
    };
    append_thread_event(
        tx,
        run.thread_id,
        run.id,
        proto::RuntimeEvent::MessageCreated(proto::MessageCreatedPayload {
            message: message.clone(),
        }),
    )
    .await
    .map_err(db_error)?;
    let view = load_input(tx, input.id).await?;
    emit_input_updated(tx, &view).await.map_err(db_error)?;
    Ok(message)
}

/// Moves steering inputs that a terminal run never accepted into independent
/// queued runs. The caller holds the thread lock, so a concurrent send/accept
/// cannot change an input between selection and the state transition.
async fn settle_inputs_for_terminal(tx: &mut Tx, run: &RunRow, pause_queue: bool) -> RtResult<()> {
    let was_paused: bool =
        sqlx::query_scalar("SELECT input_queue_paused FROM agent_threads WHERE id=$1")
            .bind(run.thread_id)
            .fetch_one(&mut **tx)
            .await
            .map_err(db_error)?;
    if let Some(input_id) = run.trigger_input_id {
        let input = delivery_input(tx, run.id, input_id).await?;
        if input.status == "queued" {
            sqlx::query(
                "UPDATE agent_runtime_inputs SET status='cancelled'
                 WHERE id=$1 AND target_run_id=$2 AND status='queued'",
            )
            .bind(input_id)
            .bind(run.id)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
            let view = load_input(tx, input_id).await?;
            emit_input_updated(tx, &view).await.map_err(db_error)?;
        }
    }

    let inputs: Vec<InputDeliveryRow> = sqlx::query_as(
        "SELECT id,position,status,message_id,content,created_by,created_at
         FROM agent_runtime_inputs
         WHERE target_run_id=$1 AND status='pending' ORDER BY position FOR UPDATE",
    )
    .bind(run.id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    for input in inputs {
        let new_run_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO agent_runs(id,tenant_id,thread_id,spec,spec_hash,status,attempt,
                    created_by,input_versions,created_at)
             SELECT $1,tenant_id,thread_id,spec,spec_hash,'queued',0,$2,input_versions,$3
             FROM agent_runs WHERE id=$4",
        )
        .bind(new_run_id)
        .bind(input.created_by)
        .bind(input.created_at)
        .bind(run.id)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
        sqlx::query(
            "UPDATE agent_runtime_inputs SET mode='queue',status='queued',target_run_id=$2
             WHERE id=$1 AND target_run_id=$3 AND status='pending'",
        )
        .bind(input.id)
        .bind(new_run_id)
        .bind(run.id)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
        sqlx::query("UPDATE agent_runs SET trigger_input_id=$2 WHERE id=$1")
            .bind(new_run_id)
            .bind(input.id)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
        let view = load_input(tx, input.id).await?;
        emit_input_updated(tx, &view).await.map_err(db_error)?;
        let queued = load_run(tx, new_run_id).await?;
        append_thread_event(
            tx,
            run.thread_id,
            new_run_id,
            proto::RuntimeEvent::RunUpdated(run_view(&queued)),
        )
        .await
        .map_err(db_error)?;
    }
    if was_paused != pause_queue {
        sqlx::query("UPDATE agent_threads SET input_queue_paused=$2,updated_at=now() WHERE id=$1")
            .bind(run.thread_id)
            .bind(pause_queue)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
        emit_input_queue_updated(tx, run.thread_id, run.id, pause_queue)
            .await
            .map_err(db_error)?;
    }
    Ok(())
}

async fn accept_inputs(
    State(app): State<App>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<proto::AcceptInputsRequest>,
) -> RtResult<Json<proto::AcceptInputsResponse>> {
    validate_version(request.protocol_version)?;
    if request.input_ids.is_empty() || request.input_ids.len() > 20 {
        return Err(bad("invalid_inputs", "一次应接受 1 到 20 条输入"));
    }
    let auth = token_auth(&app, &headers).await?;
    if auth.run_id != run_id {
        return Err(RtError::new(
            StatusCode::NOT_FOUND,
            "run_not_found",
            "Run 不存在",
        ));
    }
    if auth.attempt_no != request.attempt as i32 {
        return Err(conflict("attempt_stale", "attempt 不匹配"));
    }
    let mut tx = app.pool.begin().await.map_err(db_error)?;
    set_tenant(&mut tx, auth.tenant).await?;
    let run = load_run(&mut tx, run_id).await?;
    let _thread = load_thread(&mut tx, run.thread_id, true).await?;
    let run = load_run(&mut tx, run_id).await?;
    if run.attempt != auth.attempt_no {
        return Err(conflict("attempt_stale", "attempt 不匹配"));
    }
    if run.status != "running" {
        return Err(conflict("run_terminal", "Run 已不在运行状态"));
    }
    let mut ids = request.input_ids.clone();
    ids.sort();
    ids.dedup();
    let mut inputs = Vec::new();
    for input_id in ids {
        let input = delivery_input(&mut tx, run_id, input_id).await?;
        if input.status == "cancelled" {
            // Cancellation may race a control offer. The runtime can safely
            // forget that offer without failing the whole accept batch.
            continue;
        }
        inputs.push((input.position, input.id));
    }
    inputs.sort();
    let mut messages = Vec::new();
    for (_, input_id) in inputs {
        messages.push(materialize_input(&mut tx, &run, input_id, "pending").await?);
    }
    tx.commit().await.map_err(db_error)?;
    Ok(Json(proto::AcceptInputsResponse {
        protocol_version: proto::PROTOCOL_VERSION,
        messages,
    }))
}

async fn finish(
    State(app): State<App>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<proto::FinishRequest>,
) -> RtResult<Json<proto::FinishResponse>> {
    validate_version(request.protocol_version)?;
    let auth = token_auth(&app, &headers).await?;
    if auth.run_id != run_id {
        return Err(RtError::new(
            StatusCode::NOT_FOUND,
            "run_not_found",
            "Run 不存在",
        ));
    }
    if auth.attempt_no != request.attempt as i32 {
        return Err(conflict("attempt_stale", "attempt 不匹配"));
    }
    let mut tx = app.pool.begin().await.map_err(db_error)?;
    set_tenant(&mut tx, auth.tenant).await?;
    let run = load_run(&mut tx, run_id).await?;
    let _thread = load_thread(&mut tx, run.thread_id, true).await?;
    let run = load_run(&mut tx, run_id).await?;
    if run.attempt != auth.attempt_no {
        return Err(conflict("attempt_stale", "attempt 不匹配"));
    }
    if run.status == "completed" || run.status == "failed" || run.status == "cancelled" {
        let response = proto::FinishResponse {
            protocol_version: proto::PROTOCOL_VERSION,
            state: parse_run_state(&run.status),
        };
        tx.commit().await.map_err(db_error)?;
        return Ok(Json(response));
    }
    let (status, error_code, error_message, result) = match request.outcome {
        proto::FinishOutcome::Completed => (
            "completed",
            None,
            None,
            request
                .result
                .as_ref()
                .map(|result| json!({"output_text": result.output_text, "structured": result.structured})),
        ),
        proto::FinishOutcome::Failed => (
            "failed",
            request.error.as_ref().map(|error| error.code.clone()),
            request.error.as_ref().map(|error| error.message.clone()),
            None,
        ),
        proto::FinishOutcome::Cancelled => ("cancelled", None, None, None),
    };
    sqlx::query(
        "UPDATE agent_runs SET status=$1,error_code=$2,error_message=$3,result=$4,
           finished_at=now(),updated_at=now(),cancel_requested=CASE WHEN $1='cancelled' THEN true ELSE cancel_requested END
         WHERE id=$5 AND status IN ('starting','running')",
    )
    .bind(status)
    .bind(&error_code)
    .bind(&error_message)
    .bind(&result)
    .bind(run_id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "UPDATE agent_runtime_messages SET status='failed',updated_at=now()
         WHERE run_id=$1 AND status='streaming'",
    )
    .bind(run_id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "UPDATE agent_attempts SET state=$1,finished_at=now(),lease_expires_at=NULL
         WHERE run_id=$2 AND attempt_no=$3",
    )
    .bind(status)
    .bind(run_id)
    .bind(auth.attempt_no)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    interrupt_running_tasks(&mut tx, run_id).await?;
    super::mcp::revoke_runtime_mcp_tokens(&mut tx, run_id)
        .await
        .map_err(|error| {
            RtError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error)
        })?;
    super::repository::revoke_runtime_git_tokens(&mut tx, run_id)
        .await
        .map_err(|error| {
            RtError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", error)
        })?;
    let ended = load_run(&mut tx, run_id).await?;
    settle_inputs_for_terminal(&mut tx, &ended, status != "completed").await?;

    // The runtime process has called finish and is exiting. Put its warm
    // container back into the idle pool for a short, bounded reuse window
    // instead of removing it immediately. If the number of idle containers is
    // over the cap, the extra ones are marked expired and swept by the worker.
    let attempt_container: Option<Option<String>> = sqlx::query_scalar(
        "SELECT container_id FROM agent_attempts WHERE run_id=$1 AND attempt_no=$2",
    )
    .bind(run_id)
    .bind(auth.attempt_no)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    if let Some(Some(container)) = attempt_container {
        let ttl = warm_container_idle_seconds();
        let updated = sqlx::query(
            "UPDATE agent_runtime_warm_containers
             SET state='idle',assigned_at=NULL,last_used_at=now(),
                 reusable_at=now(),
                 idle_expires_at=now()+make_interval(secs => $2)
             WHERE container_id=$1 AND state='assigned'",
        )
        .bind(&container)
        .bind(ttl as f64)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?
        .rows_affected();
        if updated > 0 {
            let limit = warm_container_limit();
            sqlx::query(
                "WITH ranked AS (
                   SELECT id,row_number() OVER (
                     ORDER BY COALESCE(last_used_at,created_at) DESC,created_at DESC,id DESC) rn
                   FROM agent_runtime_warm_containers
                   WHERE tenant_id=current_tenant() AND state='idle'
                 )
                 UPDATE agent_runtime_warm_containers w
                 SET idle_expires_at=now()
                 FROM ranked WHERE w.id=ranked.id AND ranked.rn > $1",
            )
            .bind(limit)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        }
    }

    append_thread_event(
        &mut tx,
        ended.thread_id,
        run_id,
        proto::RuntimeEvent::RunUpdated(run_view(&ended)),
    )
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(Json(proto::FinishResponse {
        protocol_version: proto::PROTOCOL_VERSION,
        state: parse_run_state(status),
    }))
}

#[allow(dead_code)]
#[derive(FromRow, Clone)]
struct ModelCallRow {
    id: Uuid,
    status: String,
    response: Option<Value>,
    error_code: Option<String>,
    error_message: Option<String>,
}

fn finish_reason_from_provider(value: &str) -> proto::FinishReason {
    match value {
        "stop" => proto::FinishReason::Stop,
        "tool_calls" => proto::FinishReason::ToolCalls,
        "length" => proto::FinishReason::Length,
        "content_filter" => proto::FinishReason::ContentFilter,
        _ => proto::FinishReason::Other,
    }
}

fn provider_messages(messages: &[proto::ModelMessage]) -> Vec<Value> {
    messages
        .iter()
        .map(|message| {
            let role = match message.role {
                proto::ModelRole::System => "system",
                proto::ModelRole::User => "user",
                proto::ModelRole::Assistant => "assistant",
                proto::ModelRole::Tool => "tool",
            };
            if message.role == proto::ModelRole::Assistant {
                let content = if message.content.is_empty() && !message.tool_calls.is_empty() {
                    Value::Null
                } else {
                    Value::String(message.content.clone())
                };
                let mut object = json!({"role": role, "content": content});
                if !message.tool_calls.is_empty() {
                    object["tool_calls"] = Value::Array(
                        message
                            .tool_calls
                            .iter()
                            .map(|call| {
                                json!({
                                    "id": call.id,
                                    "type": "function",
                                    "function": {"name": call.name, "arguments": call.arguments}
                                })
                            })
                            .collect(),
                    );
                }
                object
            } else if message.role == proto::ModelRole::Tool {
                json!({
                    "role": "tool",
                    "content": message.content,
                    "tool_call_id": message.tool_call_id
                })
            } else {
                json!({"role": role, "content": message.content})
            }
        })
        .collect()
}

fn provider_tools(tools: &[proto::ToolDefinition]) -> Vec<Value> {
    tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters
                }
            })
        })
        .collect()
}

fn sse_from_events(events: &[proto::ModelStreamEvent]) -> Response {
    let mut body = String::new();
    for event in events {
        body.push_str("data: ");
        body.push_str(&serde_json::to_string(event).unwrap_or_default());
        body.push_str("\n\n");
    }
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from(body))
        .unwrap()
}

fn sse_from_receiver(receiver: mpsc::Receiver<String>) -> Response {
    let stream = futures_util::stream::unfold(receiver, |mut receiver| async move {
        receiver
            .recv()
            .await
            .map(|chunk| (Ok::<_, std::convert::Infallible>(chunk), receiver))
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from_stream(stream))
        .unwrap()
}

async fn emit_model_event(
    sender: &mpsc::Sender<String>,
    events: &mut Vec<proto::ModelStreamEvent>,
    event: proto::ModelStreamEvent,
) {
    events.push(event.clone());
    let chunk = format!(
        "data: {}\n\n",
        serde_json::to_string(&event).unwrap_or_default()
    );
    let _ = sender.send(chunk).await;
}

async fn mark_model_call_failed(
    pool: &PgPool,
    tenant: Uuid,
    model_call_id: Uuid,
    code: &str,
    message: &str,
) {
    let Ok(mut tx) = pool.begin().await else {
        return;
    };
    if set_tenant(&mut tx, tenant).await.is_err() {
        return;
    }
    let _ = sqlx::query(
        "UPDATE model_calls SET status='failed',error_code=$1,error_message=$2,
           finished_at=now() WHERE id=$3",
    )
    .bind(code)
    .bind(message)
    .bind(model_call_id)
    .execute(&mut *tx)
    .await;
    let _ = tx.commit().await;
}

#[allow(clippy::too_many_arguments)]
async fn persist_model_usage(
    pool: &PgPool,
    tenant: Uuid,
    run_id: Uuid,
    model_id: Uuid,
    model_call_id: Uuid,
    status: &str,
    events: &[proto::ModelStreamEvent],
    usage: proto::TokenUsage,
    error: Option<(&str, &str)>,
) {
    let Ok(mut tx) = pool.begin().await else {
        return;
    };
    if set_tenant(&mut tx, tenant).await.is_err() {
        return;
    }
    let price = super::model::current_price(&mut tx, model_id)
        .await
        .unwrap_or_default();
    let (cost, currency) = match price {
        Some((input_price, cache_price, output_price, currency)) => (
            super::model::usage_cost(
                usage.input_tokens,
                usage.cache_hit_input_tokens,
                usage.output_tokens,
                input_price,
                cache_price,
                output_price,
            ),
            currency,
        ),
        None => (0.0, "CNY".to_owned()),
    };
    let response = serde_json::to_value(events).unwrap_or_else(|_| json!([]));
    let _ = sqlx::query(
        "UPDATE model_calls SET status=$1,response=$2,usage=$3,cost=$4,
           currency=$5,error_code=$6,error_message=$7,finished_at=now() WHERE id=$8",
    )
    .bind(status)
    .bind(response)
    .bind(serde_json::to_value(usage).unwrap_or_else(|_| json!({})))
    .bind(cost)
    .bind(&currency)
    .bind(error.map(|value| value.0))
    .bind(error.map(|value| value.1))
    .bind(model_call_id)
    .execute(&mut *tx)
    .await;
    if status == "completed" {
        let _ = sqlx::query(
            "INSERT INTO usage_entries(tenant_id,project_id,agent_run_id,model_id,
               input_tokens,cache_hit_input_tokens,output_tokens,cost,currency,receipt_key)
             VALUES(current_tenant(),NULL,$1,$2,$3,$4,$5,$6::numeric,$7,$8)
             ON CONFLICT DO NOTHING",
        )
        .bind(run_id)
        .bind(model_id)
        .bind(usage.input_tokens as i32)
        .bind(usage.cache_hit_input_tokens as i32)
        .bind(usage.output_tokens as i32)
        .bind(format!("{cost:.6}"))
        .bind(&currency)
        .bind(format!("agent-runtime:{model_call_id}"))
        .execute(&mut *tx)
        .await;
        let _ = sqlx::query(
            "UPDATE agent_runs SET usage=jsonb_build_object(
               'input_tokens',COALESCE((usage->>'input_tokens')::bigint,0)+$2,
               'cache_hit_input_tokens',COALESCE((usage->>'cache_hit_input_tokens')::bigint,0)+$3,
               'output_tokens',COALESCE((usage->>'output_tokens')::bigint,0)+$4
             ),updated_at=now() WHERE id=$1",
        )
        .bind(run_id)
        .bind(usage.input_tokens)
        .bind(usage.cache_hit_input_tokens)
        .bind(usage.output_tokens)
        .execute(&mut *tx)
        .await;
    }
    let _ = tx.commit().await;
}

/// Reads an OpenAI-compatible SSE stream, normalises it and records the
/// result even if the reader has gone away (a retry then replays it).
#[allow(clippy::too_many_arguments)]
async fn read_provider_stream(
    pool: PgPool,
    tenant: Uuid,
    run_id: Uuid,
    model_id: Uuid,
    model_call_id: Uuid,
    request: proto::ModelRequest,
    response: reqwest::Response,
    sender: mpsc::Sender<String>,
) {
    let mut events: Vec<proto::ModelStreamEvent> = Vec::new();
    let mut usage = proto::TokenUsage::default();
    let mut saw_usage = false;
    let mut finish_reason: Option<proto::FinishReason> = None;
    let mut text_chars = 0i64;
    let mut stream = response.bytes_stream();
    let mut buffer: Vec<u8> = Vec::new();
    let mut failure: Option<(String, String)> = None;

    emit_model_event(
        &sender,
        &mut events,
        proto::ModelStreamEvent::Started(proto::ModelStarted { model_call_id }),
    )
    .await;

    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(chunk) => buffer.extend_from_slice(&chunk),
            Err(error) => {
                failure = Some(("model_stream_error".into(), error.to_string()));
                break;
            }
        }
        while let Some(position) = buffer.iter().position(|byte| *byte == b'\n') {
            let mut line: Vec<u8> = buffer.drain(..=position).collect();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let line = String::from_utf8_lossy(&line);
            let Some(rest) = line.trim_start().strip_prefix("data:") else {
                continue;
            };
            let data = rest.trim();
            if data.is_empty() || data == "[DONE]" {
                continue;
            }
            let Ok(value) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            if let Some(usage_value) = value.get("usage").filter(|value| value.is_object()) {
                let input = usage_value
                    .get("prompt_tokens")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let output = usage_value
                    .get("completion_tokens")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let cached = usage_value
                    .get("prompt_cache_hit_tokens")
                    .or_else(|| usage_value.pointer("/prompt_tokens_details/cached_tokens"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0)
                    .clamp(0, input.max(0));
                usage = proto::TokenUsage {
                    input_tokens: input.max(0),
                    cache_hit_input_tokens: cached,
                    output_tokens: output.max(0),
                };
                saw_usage = true;
                emit_model_event(
                    &sender,
                    &mut events,
                    proto::ModelStreamEvent::Usage(proto::ModelUsage { usage }),
                )
                .await;
            }
            let Some(choice) = value.pointer("/choices/0") else {
                continue;
            };
            if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                finish_reason = Some(finish_reason_from_provider(reason));
            }
            let Some(delta) = choice.get("delta") else {
                continue;
            };
            if let Some(content) = delta.get("content").and_then(Value::as_str)
                && !content.is_empty()
            {
                text_chars += content.chars().count() as i64;
                emit_model_event(
                    &sender,
                    &mut events,
                    proto::ModelStreamEvent::TextDelta(proto::ModelTextDelta {
                        delta: content.to_owned(),
                    }),
                )
                .await;
            }
            if let Some(parts) = delta.get("tool_calls").and_then(Value::as_array) {
                for part in parts {
                    let index = part.get("index").and_then(Value::as_u64).unwrap_or(0) as u32;
                    let id = part
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned);
                    let name = part
                        .pointer("/function/name")
                        .and_then(Value::as_str)
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned);
                    let arguments_delta = part
                        .pointer("/function/arguments")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    emit_model_event(
                        &sender,
                        &mut events,
                        proto::ModelStreamEvent::ToolCallDelta(proto::ModelToolCallDelta {
                            index,
                            id,
                            name,
                            arguments_delta,
                        }),
                    )
                    .await;
                }
            }
        }
    }

    if let Some((code, message)) = failure {
        emit_model_event(
            &sender,
            &mut events,
            proto::ModelStreamEvent::Failed(proto::ModelFailed {
                code: code.clone(),
                message: message.clone(),
            }),
        )
        .await;
        persist_model_usage(
            &pool,
            tenant,
            run_id,
            model_id,
            model_call_id,
            "failed",
            &events,
            usage,
            Some((&code, &message)),
        )
        .await;
        return;
    }

    if !saw_usage {
        let input_estimate = provider_messages(&request.messages)
            .iter()
            .map(|value| value.to_string().chars().count())
            .sum::<usize>()
            / 4
            + 1;
        usage = proto::TokenUsage {
            input_tokens: input_estimate as i64,
            cache_hit_input_tokens: 0,
            output_tokens: (text_chars / 4 + 1).max(1),
        };
        emit_model_event(
            &sender,
            &mut events,
            proto::ModelStreamEvent::Usage(proto::ModelUsage { usage }),
        )
        .await;
    }
    let reason = finish_reason.unwrap_or(proto::FinishReason::Other);
    emit_model_event(
        &sender,
        &mut events,
        proto::ModelStreamEvent::Finished(proto::ModelFinished {
            finish_reason: reason,
        }),
    )
    .await;
    persist_model_usage(
        &pool,
        tenant,
        run_id,
        model_id,
        model_call_id,
        "completed",
        &events,
        usage,
        None,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn run_mock_model(
    pool: PgPool,
    tenant: Uuid,
    run_id: Uuid,
    model_id: Uuid,
    model_call_id: Uuid,
    request: proto::ModelRequest,
    output_schema: Option<Value>,
    sender: mpsc::Sender<String>,
) {
    let mut events: Vec<proto::ModelStreamEvent> = Vec::new();
    emit_model_event(
        &sender,
        &mut events,
        proto::ModelStreamEvent::Started(proto::ModelStarted { model_call_id }),
    )
    .await;
    let last_role = request.messages.last().map(|message| message.role);
    let has_list = request.tools.iter().any(|tool| tool.name == "list_files");
    let has_bash = request.tools.iter().any(|tool| tool.name == "bash");
    let mock_tool = if has_list {
        Some(("list_files", "{\"path\":\"\"}"))
    } else if has_bash {
        Some(("bash", "{\"command\":\"ls -1\"}"))
    } else {
        None
    };
    if last_role != Some(proto::ModelRole::Tool)
        && let Some((tool_name, arguments)) = mock_tool
    {
        emit_model_event(
            &sender,
            &mut events,
            proto::ModelStreamEvent::ToolCallDelta(proto::ModelToolCallDelta {
                index: 0,
                id: Some(format!("call_mock_{tool_name}")),
                name: Some(tool_name.into()),
                arguments_delta: arguments.into(),
            }),
        )
        .await;
        let usage = proto::TokenUsage {
            input_tokens: 10,
            cache_hit_input_tokens: 0,
            output_tokens: 4,
        };
        emit_model_event(
            &sender,
            &mut events,
            proto::ModelStreamEvent::Usage(proto::ModelUsage { usage }),
        )
        .await;
        emit_model_event(
            &sender,
            &mut events,
            proto::ModelStreamEvent::Finished(proto::ModelFinished {
                finish_reason: proto::FinishReason::ToolCalls,
            }),
        )
        .await;
        persist_model_usage(
            &pool,
            tenant,
            run_id,
            model_id,
            model_call_id,
            "completed",
            &events,
            usage,
            None,
        )
        .await;
    } else {
        let last_user = request
            .messages
            .iter()
            .rev()
            .find(|message| message.role == proto::ModelRole::User)
            .map(|message| message.content.clone())
            .unwrap_or_default();
        let text = match output_schema.as_ref() {
            Some(schema) => match super::agent::mock_structured(schema, &last_user) {
                Ok(value) => value.to_string(),
                Err(_) => "模拟模型：结构化输出生成失败。".to_owned(),
            },
            None => format!("模拟模型：{last_user}"),
        };
        emit_model_event(
            &sender,
            &mut events,
            proto::ModelStreamEvent::TextDelta(proto::ModelTextDelta { delta: text }),
        )
        .await;
        let usage = proto::TokenUsage {
            input_tokens: 10,
            cache_hit_input_tokens: 0,
            output_tokens: 4,
        };
        emit_model_event(
            &sender,
            &mut events,
            proto::ModelStreamEvent::Usage(proto::ModelUsage { usage }),
        )
        .await;
        emit_model_event(
            &sender,
            &mut events,
            proto::ModelStreamEvent::Finished(proto::ModelFinished {
                finish_reason: proto::FinishReason::Stop,
            }),
        )
        .await;
        persist_model_usage(
            &pool,
            tenant,
            run_id,
            model_id,
            model_call_id,
            "completed",
            &events,
            usage,
            None,
        )
        .await;
    }
}

async fn model_calls(
    State(app): State<App>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<proto::ModelRequest>,
) -> RtResult<Response> {
    validate_version(request.protocol_version)?;
    let auth = token_auth(&app, &headers).await?;
    if auth.run_id != run_id {
        return Err(RtError::new(
            StatusCode::NOT_FOUND,
            "run_not_found",
            "Run 不存在",
        ));
    }
    if auth.attempt_no != request.attempt as i32 {
        return Err(conflict("attempt_stale", "attempt 不匹配"));
    }
    let mut tx = app.pool.begin().await.map_err(db_error)?;
    set_tenant(&mut tx, auth.tenant).await?;
    let run = load_run(&mut tx, run_id).await?;
    if run.attempt != auth.attempt_no {
        return Err(conflict("attempt_stale", "attempt 不匹配"));
    }
    if run.status != "running" {
        return Err(conflict("run_terminal", "Run 已不在运行状态"));
    }
    if run.cancel_requested {
        return Err(conflict("run_cancelled", "运行已收到取消或撤权请求"));
    }
    let spec: proto::RunSpec = serde_json::from_value(run.spec.clone()).map_err(|error| {
        RtError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            format!("Run spec 无效：{error}"),
        )
    })?;
    let existing: Option<ModelCallRow> = sqlx::query_as(
        "SELECT id,status,response,error_code,error_message FROM model_calls
         WHERE run_id=$1 AND client_request_id=$2",
    )
    .bind(run_id)
    .bind(request.client_request_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    if let Some(row) = existing {
        match row.status.as_str() {
            "completed" => {
                let events: Vec<proto::ModelStreamEvent> =
                    serde_json::from_value(row.response.unwrap_or(Value::Null)).unwrap_or_default();
                tx.commit().await.map_err(db_error)?;
                return Ok(sse_from_events(&events));
            }
            "running" => return Err(conflict("model_call_in_progress", "相同的模型请求正在执行")),
            _ => {
                return Err(RtError::new(
                    StatusCode::BAD_GATEWAY,
                    row.error_code.as_deref().unwrap_or("model_call_failed"),
                    row.error_message.unwrap_or_else(|| "模型调用失败".into()),
                ));
            }
        }
    }

    let totals: (f64, i64, i64) = sqlx::query_as(
        "SELECT COALESCE(SUM(cost),0)::float8,
                COALESCE(SUM((usage->>'input_tokens')::bigint),0)::bigint,
                COALESCE(SUM((usage->>'output_tokens')::bigint),0)::bigint
         FROM model_calls WHERE run_id=$1 AND status='completed'",
    )
    .bind(run_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    if let Some(max_cost) = spec.limits.max_cost
        && totals.0 >= max_cost
    {
        return Err(RtError::new(
            StatusCode::FORBIDDEN,
            "budget_exceeded",
            "已达到运行费用上限",
        ));
    }
    if let Some(max_tokens) = spec.limits.max_tokens {
        let estimate = provider_messages(&request.messages)
            .iter()
            .map(|value| value.to_string().chars().count())
            .sum::<usize>();
        let input_estimate = (estimate / 4 + 1) as i64;
        if totals.1 + totals.2 + input_estimate > max_tokens {
            return Err(RtError::new(
                StatusCode::FORBIDDEN,
                "budget_exceeded",
                "已达到运行总 Token 预算",
            ));
        }
    }

    let provider: Option<(bool, String, String, String, String)> = sqlx::query_as(
        "SELECT (m.active AND p.active),p.kind,p.base_url,p.api_key,m.identifier
         FROM models m JOIN providers p ON p.id=m.provider_id WHERE m.id=$1",
    )
    .bind(spec.model.model_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let Some((active, kind, base_url, api_key, identifier)) = provider else {
        return Err(bad("model_unavailable", "Run 使用的模型不存在"));
    };
    if !active {
        return Err(bad("model_unavailable", "模型或供应商已停用"));
    }

    let model_call_id = Uuid::new_v4();
    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO model_calls(id,tenant_id,run_id,step_no,client_request_id,status)
         VALUES($1,current_tenant(),$2,$3,$4,'running')
         ON CONFLICT (run_id,client_request_id) DO NOTHING RETURNING id",
    )
    .bind(model_call_id)
    .bind(run_id)
    .bind(request.step_no as i32)
    .bind(request.client_request_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    if inserted.is_none() {
        return Err(conflict("model_call_in_progress", "相同的模型请求正在执行"));
    }
    tx.commit().await.map_err(db_error)?;

    let (sender, receiver) = mpsc::channel::<String>(64);
    let pool = app.pool.clone();
    let tenant = auth.tenant;
    let model_id = spec.model.model_id;

    if kind == "mock" {
        let output_schema = spec.output.json_schema.clone();
        tokio::spawn(async move {
            run_mock_model(
                pool,
                tenant,
                run_id,
                model_id,
                model_call_id,
                request,
                output_schema,
                sender,
            )
            .await;
        });
    } else {
        let mut body = json!({
            "model": identifier,
            "messages": provider_messages(&request.messages),
            "stream": true
        });
        let tools = provider_tools(&request.tools);
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools);
            body["tool_choice"] = json!("auto");
        }
        let url = if kind == "azure" {
            base_url.trim().to_owned()
        } else {
            format!("{}/chat/completions", base_url.trim_end_matches('/'))
        };
        let client = match reqwest::Client::builder().build() {
            Ok(client) => client,
            Err(error) => {
                mark_model_call_failed(
                    &pool,
                    tenant,
                    model_call_id,
                    "model_client_error",
                    &error.to_string(),
                )
                .await;
                return Err(RtError::new(
                    StatusCode::BAD_GATEWAY,
                    "model_client_error",
                    error.to_string(),
                ));
            }
        };
        let mut builder = client.post(url).json(&body);
        if !api_key.trim().is_empty() {
            builder = if kind == "azure" {
                builder.header("api-key", api_key.trim())
            } else {
                builder.bearer_auth(api_key.trim())
            };
        }
        let response = match builder.send().await {
            Ok(response) => response,
            Err(error) => {
                let message = error.to_string();
                mark_model_call_failed(
                    &pool,
                    tenant,
                    model_call_id,
                    "model_request_error",
                    &message,
                )
                .await;
                return Err(RtError::new(
                    StatusCode::BAD_GATEWAY,
                    "model_request_error",
                    message,
                ));
            }
        };
        let status = response.status();
        if !status.is_success() {
            let message = format!("模型服务返回 HTTP {}", status.as_u16());
            mark_model_call_failed(&pool, tenant, model_call_id, "model_error", &message).await;
            return Err(RtError::new(
                StatusCode::BAD_GATEWAY,
                "model_error",
                message,
            ));
        }
        tokio::spawn(async move {
            read_provider_stream(
                pool,
                tenant,
                run_id,
                model_id,
                model_call_id,
                request,
                response,
                sender,
            )
            .await;
        });
    }
    Ok(sse_from_receiver(receiver))
}

pub(super) fn rt_error_to_api(error: RtError) -> Error {
    Error::new(error.status, "not_found", "运行不存在")
}

async fn authorize_public_run(a: &mut Auth, run_id: Uuid) -> Result<RunRow> {
    let run = load_run(&mut a.tx, run_id).await.map_err(rt_error_to_api)?;
    if run.created_by != a.member {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "运行不存在"));
    }
    Ok(run)
}

async fn append_thread_event(
    tx: &mut Tx,
    thread_id: Uuid,
    run_id: Uuid,
    event: proto::RuntimeEvent,
) -> std::result::Result<(), sqlx::Error> {
    let event_type = event.event_type();
    let payload = serde_json::to_value(&event).unwrap_or_else(|_| json!({}));
    append_raw_thread_event(tx, thread_id, run_id, event_type, payload).await
}

async fn append_raw_thread_event(
    tx: &mut Tx,
    thread_id: Uuid,
    run_id: Uuid,
    event_type: &str,
    payload: Value,
) -> std::result::Result<(), sqlx::Error> {
    let seq: i64 = sqlx::query_scalar(
        "UPDATE agent_threads SET event_seq=event_seq+1,updated_at=now()
         WHERE id=$1 RETURNING event_seq",
    )
    .bind(thread_id)
    .fetch_one(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO agent_runtime_events(tenant_id,thread_id,seq,run_id,type,payload)
         VALUES(current_tenant(),$1,$2,$3,$4,$5)",
    )
    .bind(thread_id)
    .bind(seq)
    .bind(run_id)
    .bind(event_type)
    .bind(payload)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(crate) async fn emit_input_queue_updated(
    tx: &mut Tx,
    thread_id: Uuid,
    run_id: Uuid,
    paused: bool,
) -> std::result::Result<(), sqlx::Error> {
    append_raw_thread_event(
        tx,
        thread_id,
        run_id,
        "input_queue_updated",
        json!({"paused": paused}),
    )
    .await
}

pub(crate) async fn emit_input_updated(
    tx: &mut Tx,
    input: &InputView,
) -> std::result::Result<(), sqlx::Error> {
    append_raw_thread_event(
        tx,
        input.thread_id,
        input.target_run_id,
        "input_updated",
        json!({"input": input}),
    )
    .await
}

async fn public_run(mut a: Auth, Path(run_id): Path<Uuid>) -> Result<Json<Value>> {
    let run = authorize_public_run(&mut a, run_id).await?;
    let thread = load_thread(&mut a.tx, run.thread_id, false)
        .await
        .map_err(rt_error_to_api)?;
    let messages = thread_messages(&mut a.tx, run.thread_id)
        .await
        .map_err(rt_error_to_api)?;
    a.tx.commit().await?;
    Ok(Json(json!({
        "protocol_version": proto::PROTOCOL_VERSION,
        "run": serde_json::to_value(run_view(&run)).unwrap_or(Value::Null),
        "thread": {
            "id": thread.id,
            "summary": thread.summary,
            "summary_before_seq": thread.summary_before_seq,
            "event_seq": thread.event_seq,
            "message_seq": thread.message_seq,
            "messages": serde_json::to_value(messages).unwrap_or(Value::Null),
        }
    })))
}

#[derive(Deserialize)]
struct RunEventQuery {
    #[serde(default)]
    after: Option<i64>,
}

async fn public_run_events(
    mut a: Auth,
    Path(run_id): Path<Uuid>,
    Query(query): Query<RunEventQuery>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = std::result::Result<SseEvent, Infallible>>>> {
    let run = authorize_public_run(&mut a, run_id).await?;
    let thread = load_thread(&mut a.tx, run.thread_id, false)
        .await
        .map_err(rt_error_to_api)?;
    let latest = thread.event_seq;
    let last = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<i64>().ok())
        .or(query.after)
        .unwrap_or(latest)
        .max(0);
    let pool = a.pool.clone();
    let tenant = a.tenant;
    let thread_id = thread.id;
    a.tx.commit().await?;
    let stream = unfold(
        (pool, tenant, thread_id, last),
        |(pool, tenant, thread_id, last)| async move {
            loop {
                let next: std::result::Result<Vec<ThreadEventTuple>, sqlx::Error> = async {
                    let mut tx = pool.begin().await?;
                    sqlx::query("SELECT set_config('nexora.tenant_id',$1,true),pg_advisory_xact_lock_shared(824617289045617293)")
                        .bind(tenant.to_string())
                        .execute(&mut *tx)
                        .await?;
                    let rows = sqlx::query_as(
                        "SELECT seq,run_id,payload,created_at FROM agent_runtime_events
                             WHERE thread_id=$1 AND seq>$2 ORDER BY seq LIMIT 200",
                    )
                    .bind(thread_id)
                    .bind(last)
                    .fetch_all(&mut *tx)
                    .await?;
                    tx.commit().await?;
                    Ok(rows)
                }
                .await;
                match next {
                    Ok(rows) if !rows.is_empty() => {
                        let mut iter = rows.into_iter();
                        let (seq, run_id, payload, created_at) = iter.next().unwrap();
                        let data = json!({
                            "seq": seq,
                            "run_id": run_id,
                            "event": payload,
                            "created_at": created_at,
                        });
                        let sse = SseEvent::default()
                            .id(seq.to_string())
                            .data(data.to_string());
                        return Some((
                            Ok::<SseEvent, Infallible>(sse),
                            (pool, tenant, thread_id, seq),
                        ));
                    }
                    Ok(_) => tokio::time::sleep(Duration::from_millis(350)).await,
                    Err(_) => tokio::time::sleep(Duration::from_secs(2)).await,
                }
            }
        },
    );
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

// The caller checks its origin-specific grant. A queued run cannot be
// claimed after cancellation. Running attempts stop via the next control ack.
pub(super) async fn cancel_run(tx: &mut Tx, run_id: Uuid) -> Result<()> {
    let run = load_run(tx, run_id).await.map_err(rt_error_to_api)?;
    let _thread = load_thread(tx, run.thread_id, true)
        .await
        .map_err(rt_error_to_api)?;
    let changed: Option<String> = sqlx::query_scalar(
        "UPDATE agent_runs SET cancel_requested=true,
       status=CASE WHEN status='running' THEN status ELSE 'cancelled' END,
       finished_at=CASE WHEN status='running' THEN finished_at ELSE now() END, updated_at=now()
       WHERE id=$1 AND status IN ('queued','starting','running')
       AND (NOT cancel_requested OR status<>'running') RETURNING status",
    )
    .bind(run_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(status) = changed else { return Ok(()) };
    let questions: Vec<QuestionView> = sqlx::query_as(&format!(
        "UPDATE agent_runtime_questions SET status='cancelled',answered_at=now()
         WHERE run_id=$1 AND status='pending' RETURNING {QUESTION_COLUMNS}"
    ))
    .bind(run_id)
    .fetch_all(&mut **tx)
    .await?;
    for question in questions {
        emit_question_event(tx, &question).await?;
    }
    if status == "cancelled" {
        sqlx::query(
            "UPDATE agent_attempts SET state='cancelled',finished_at=now()
          WHERE run_id=$1 AND state IN ('starting','running')",
        )
        .bind(run_id)
        .execute(&mut **tx)
        .await?;
    }
    let revoke_error = |_: String| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "无法撤销运行凭据",
        )
    };
    super::repository::revoke_runtime_git_tokens(tx, run_id)
        .await
        .map_err(revoke_error)?;
    super::mcp::revoke_runtime_mcp_tokens(tx, run_id)
        .await
        .map_err(revoke_error)?;
    let current = load_run(tx, run_id).await.map_err(rt_error_to_api)?;
    if current.status == "cancelled" {
        settle_inputs_for_terminal(tx, &current, true)
            .await
            .map_err(rt_error_to_api)?;
    } else {
        sqlx::query(
            "UPDATE agent_threads SET input_queue_paused=true,updated_at=now() WHERE id=$1",
        )
        .bind(current.thread_id)
        .execute(&mut **tx)
        .await?;
        emit_input_queue_updated(tx, current.thread_id, run_id, true).await?;
    }
    append_thread_event(
        tx,
        current.thread_id,
        run_id,
        proto::RuntimeEvent::RunUpdated(run_view(&current)),
    )
    .await?;
    Ok(())
}

pub(super) async fn cancel_workspace_member(tx: &mut Tx, ws: Uuid, member: Uuid) -> Result<()> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT r.id FROM agent_runs r JOIN agent_threads t ON t.id=r.thread_id
       JOIN agent_workspace_sessions s ON s.id=t.origin_id
       WHERE t.origin_kind='workspace_session' AND s.workspace_id=$1 AND r.created_by=$2
       AND r.status IN ('queued','starting','running') ORDER BY r.id",
    )
    .bind(ws)
    .bind(member)
    .fetch_all(&mut **tx)
    .await?;
    for id in ids {
        cancel_run(tx, id).await?;
    }
    Ok(())
}

async fn public_run_cancel(mut a: Auth, Path(run_id): Path<Uuid>) -> Result<Json<Change>> {
    authorize_public_run(&mut a, run_id).await?;
    cancel_run(&mut a.tx, run_id).await?;
    a.finish("agent_runtime.cancel", run_id.to_string()).await
}

/// Requeues a stopped run without adding another user message. The next claim
/// allocates a fresh attempt; checkpoint reconciliation preserves completed
/// work and marks unfinished side-effecting calls as uncertain.
pub(super) async fn resume_run(tx: &mut Tx, run_id: Uuid) -> Result<()> {
    let run = load_run(tx, run_id).await.map_err(rt_error_to_api)?;
    if run.status != "interrupted" && run.status != "cancelled" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "not_resumable",
            "只有已中断或已停止的运行可以恢复",
        ));
    }
    if !run_authorization_valid(tx, run_id)
        .await
        .map_err(rt_error_to_api)?
    {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "permission_revoked",
            "授权已撤销或智能体/版本已停用，不能恢复",
        ));
    }
    let _thread = load_thread(tx, run.thread_id, true)
        .await
        .map_err(rt_error_to_api)?;
    sqlx::query(
        "UPDATE tool_receipts
         SET status='uncertain',error_code=COALESCE(error_code,'tool_result_uncertain'),
             error_message=COALESCE(error_message,'运行中断，工具调用结果未知'),updated_at=now()
         WHERE run_id=$1 AND status='started'",
    )
    .bind(run_id)
    .execute(&mut **tx)
    .await?;
    let updated = sqlx::query(
        "UPDATE agent_runs SET status='queued',cancel_requested=false,
           error_code=NULL,error_message=NULL,finished_at=NULL,updated_at=now()
         WHERE id=$1 AND status IN ('interrupted','cancelled')",
    )
    .bind(run_id)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if updated == 0 {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "运行状态已变化",
        ));
    }
    let current = load_run(tx, run_id).await.map_err(rt_error_to_api)?;
    sqlx::query("UPDATE agent_threads SET input_queue_paused=false,updated_at=now() WHERE id=$1")
        .bind(current.thread_id)
        .execute(&mut **tx)
        .await?;
    emit_input_queue_updated(tx, current.thread_id, run_id, false).await?;
    append_thread_event(
        tx,
        current.thread_id,
        run_id,
        proto::RuntimeEvent::RunUpdated(run_view(&current)),
    )
    .await?;
    Ok(())
}

async fn public_run_resume(mut a: Auth, Path(run_id): Path<Uuid>) -> Result<Json<Change>> {
    authorize_public_run(&mut a, run_id).await?;
    resume_run(&mut a.tx, run_id).await?;
    a.finish("agent_runtime.resume", run_id.to_string()).await
}

#[derive(Serialize, FromRow)]
pub(crate) struct RuntimeTaskRow {
    pub task_id: Uuid,
    pub tool_call_id: Option<String>,
    pub command: String,
    pub workdir: String,
    pub mode: String,
    pub state: String,
    pub pid: Option<i32>,
    pub exit_code: Option<i32>,
    pub duration_ms: i64,
    pub output: String,
    pub cancel_requested: bool,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

pub(crate) const RUNTIME_TASK_COLUMNS: &str = "task_id,tool_call_id,command,workdir,mode,state,pid,exit_code,duration_ms,output,cancel_requested,created_at,finished_at";

/// Lists the run's managed command tasks (running first by recency of the
/// query; output is the retained combined stream). Powers the frontend's
/// "what is the agent running right now" panel.
async fn public_run_tasks(mut a: Auth, Path(run_id): Path<Uuid>) -> Result<Json<Value>> {
    authorize_public_run(&mut a, run_id).await?;
    let rows = sqlx::query_as::<_, RuntimeTaskRow>(
        "SELECT task_id,tool_call_id,command,workdir,mode,state,pid,exit_code,duration_ms,output,cancel_requested,created_at,finished_at
         FROM agent_runtime_tasks WHERE run_id=$1
         ORDER BY (state='running') DESC,created_at DESC LIMIT 100",
    )
    .bind(run_id)
    .fetch_all(&mut *a.tx)
    .await?;
    a.tx.commit().await?;
    Ok(Json(json!({"tasks": rows})))
}

/// Requests a per-task stop. The container receives the task id through
/// control `cancel_task_ids` on its next heartbeat/event ack and kills the
/// whole process group (SIGTERM, then SIGKILL after a grace period).
async fn public_run_task_stop(
    mut a: Auth,
    Path((run_id, task_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Change>> {
    authorize_public_run(&mut a, run_id).await?;
    let updated = sqlx::query(
        "UPDATE agent_runtime_tasks SET cancel_requested=true,updated_at=now()
         WHERE run_id=$1 AND task_id=$2 AND state='running'",
    )
    .bind(run_id)
    .bind(task_id)
    .execute(&mut *a.tx)
    .await?
    .rows_affected();
    if updated == 0 {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "task_not_running",
            "任务不存在或已结束",
        ));
    }
    a.finish("agent_runtime.task.stop", task_id.to_string())
        .await
}

async fn runtime_question(
    State(app): State<App>,
    Path((run_id, question_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> RtResult<Json<QuestionView>> {
    let auth = token_auth(&app, &headers).await?;
    if auth.run_id != run_id {
        return Err(RtError::new(
            StatusCode::NOT_FOUND,
            "run_not_found",
            "Run 不存在",
        ));
    }
    let mut tx = app.pool.begin().await.map_err(db_error)?;
    set_tenant(&mut tx, auth.tenant).await?;
    let run = load_run(&mut tx, run_id).await?;
    if run.attempt != auth.attempt_no {
        return Err(conflict("attempt_stale", "attempt 不匹配"));
    }
    let question: Option<QuestionView> = sqlx::query_as(&format!(
        "SELECT {QUESTION_COLUMNS} FROM agent_runtime_questions WHERE run_id=$1 AND id=$2"
    ))
    .bind(run_id)
    .bind(question_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let question = question
        .ok_or_else(|| RtError::new(StatusCode::NOT_FOUND, "question_not_found", "问题不存在"))?;
    tx.commit().await.map_err(db_error)?;
    Ok(Json(question))
}

pub(crate) fn extra_router() -> Router<App> {
    Router::new()
        .route(
            "/internal/agent-runtime/v1/runs/{run_id}/bootstrap",
            post(bootstrap),
        )
        .route(
            "/internal/agent-runtime/v1/runs/{run_id}/events",
            post(events),
        )
        .route(
            "/internal/agent-runtime/v1/runs/{run_id}/heartbeat",
            post(heartbeat),
        )
        .route(
            "/internal/agent-runtime/v1/runs/{run_id}/accept-inputs",
            post(accept_inputs),
        )
        .route(
            "/internal/agent-runtime/v1/runs/{run_id}/finish",
            post(finish),
        )
        .route(
            "/internal/agent-runtime/v1/runs/{run_id}/model-calls",
            post(model_calls),
        )
        .route(
            "/internal/agent-runtime/v1/runs/{run_id}/workspace/commit",
            post(workspace_commit_handler),
        )
        .route(
            "/internal/agent-runtime/v1/runs/{run_id}/tool-calls",
            post(tool_calls),
        )
        .route(
            "/internal/agent-runtime/v1/runs/{run_id}/questions/{question_id}",
            get(runtime_question),
        )
        .route("/api/v1/agent-runtime/runs/{run_id}", get(public_run))
        .route(
            "/api/v1/agent-runtime/runs/{run_id}/events",
            get(public_run_events),
        )
        .route(
            "/api/v1/agent-runtime/runs/{run_id}/cancel",
            post(public_run_cancel),
        )
        .route(
            "/api/v1/agent-runtime/runs/{run_id}/resume",
            post(public_run_resume),
        )
        .route(
            "/api/v1/agent-runtime/runs/{run_id}/tasks",
            get(public_run_tasks),
        )
        .route(
            "/api/v1/agent-runtime/runs/{run_id}/tasks/{task_id}/stop",
            post(public_run_task_stop),
        )
}

// ---- Scheduler: claim queued runs, start/stop Docker, reap leases ----------

fn agent_image() -> String {
    std::env::var("NEXORA_AGENT_IMAGE").unwrap_or_else(|_| "nexora-agent-runtime:local".into())
}

fn docker_bin() -> String {
    std::env::var("NEXORA_DOCKER_BIN").unwrap_or_else(|_| "docker".into())
}

fn agent_workspace_root() -> std::path::PathBuf {
    std::env::var("NEXORA_AGENT_WORKSPACE_ROOT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::path::PathBuf::from("./data/agent-runtime-workspaces"))
}

/// When the worker itself runs in a container, `NEXORA_AGENT_WORKSPACE_ROOT`
/// is its view of the host directory. Docker needs the same directory's host
/// path for the per-run `-v` mount; set this to that host path (mounted at
/// NEXORA_AGENT_WORKSPACE_ROOT in the worker). Unset in local/worker-on-host
/// deployments, where both paths are identical.
fn agent_workspace_host_root() -> Option<std::path::PathBuf> {
    std::env::var("NEXORA_AGENT_WORKSPACE_HOST_ROOT")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
}

const AGENT_LOG_CONTAINER_ROOT: &str = "/var/log/nexora-agent-runtime";

fn agent_log_root() -> std::path::PathBuf {
    std::env::var("NEXORA_AGENT_LOG_ROOT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::path::PathBuf::from("./data/agent-runtime-logs"))
}

fn agent_log_host_root() -> Option<std::path::PathBuf> {
    std::env::var("NEXORA_AGENT_LOG_HOST_ROOT")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
}

fn agent_log_path(tenant: Uuid) -> std::path::PathBuf {
    agent_log_root().join(tenant.to_string())
}

fn agent_log_host_path(tenant: Uuid) -> std::path::PathBuf {
    match agent_log_host_root() {
        Some(host_root) => host_root.join(tenant.to_string()),
        None => agent_log_path(tenant),
    }
}

fn prepare_agent_log_path(tenant: Uuid) -> std::result::Result<(), String> {
    let path = agent_log_path(tenant);
    std::fs::create_dir_all(&path)
        .map_err(|error| format!("无法创建 Agent 日志目录 {}：{error}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o777))
            .map_err(|error| format!("无法设置 Agent 日志目录权限 {}：{error}", path.display()))?;
    }
    Ok(())
}

pub(crate) fn agent_git_http_base() -> String {
    if let Ok(value) = std::env::var("NEXORA_AGENT_GIT_HTTP_BASE")
        && !value.trim().is_empty()
    {
        return value.trim_end_matches('/').to_owned();
    }
    format!("{}/git", agent_manager_url().trim_end_matches('/'))
}

pub(crate) fn agent_manager_url() -> String {
    if let Ok(value) = std::env::var("NEXORA_AGENT_MANAGER_URL")
        && !value.trim().is_empty()
    {
        return value;
    }
    let port = std::env::var("NEXORA_HTTP_ADDR")
        .ok()
        .and_then(|value| {
            value
                .rsplit(':')
                .next()
                .and_then(|port| port.parse::<u16>().ok())
        })
        .unwrap_or(3000);
    format!("http://host.docker.internal:{port}")
}

/// The manager's own MCP server, injected into new workspace-session
/// RunSpecs in place of the legacy manager Tool Gateway bindings. The token
/// is not part of the spec: it is minted per attempt and passed to the
/// container through `NEXORA_MCP_TOKEN` at start-up.
pub(crate) fn manager_mcp_server() -> proto::McpServerConfig {
    proto::McpServerConfig {
        name: "nexora".into(),
        transport: proto::McpTransport::StreamableHttp {
            url: format!("{}/mcp", agent_manager_url().trim_end_matches('/')),
            bearer_token_env_var: Some(super::mcp::RUNTIME_MCP_TOKEN_ENV.into()),
            http_headers: std::collections::BTreeMap::new(),
            env_http_headers: std::collections::BTreeMap::new(),
        },
        enabled: true,
        required: false,
        startup_timeout_ms: None,
        tool_timeout_ms: None,
        enabled_tools: ["read_record"].into_iter().map(str::to_owned).collect(),
        disabled_tools: Vec::new(),
    }
}

fn uses_runtime_mcp_token(spec: &proto::RunSpec) -> bool {
    spec.mcp_servers.iter().any(|server| {
        matches!(
            &server.transport,
            proto::McpTransport::StreamableHttp {
                bearer_token_env_var: Some(variable),
                ..
            } if variable == super::mcp::RUNTIME_MCP_TOKEN_ENV
        )
    })
}

struct ClaimedRun {
    run_id: Uuid,
    attempt_no: i32,
    token: String,
    spec: proto::RunSpec,
    /// Run-scoped MCP credential passed to the container as an env var.
    mcp_token: Option<String>,
    /// Raw Git credentials live only in this in-memory claim and the runtime
    /// helper. Frozen grants contain repository metadata, never the token.
    git_token: Option<String>,
    git_grants: Vec<super::agent::RuntimeRepositoryGrant>,
    git_metadata: Value,
}

type ThreadEventTuple = (i64, Option<Uuid>, Value, DateTime<Utc>);

async fn claim_next(
    pool: &PgPool,
    tenant: Uuid,
) -> std::result::Result<Option<ClaimedRun>, String> {
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    set_tenant(&mut tx, tenant)
        .await
        .map_err(|error| error.error.message)?;
    let row: Option<(Uuid, i32, Value, Value, Uuid, Uuid)> = sqlx::query_as(
        "SELECT r.id,r.attempt,r.spec,r.input_versions,r.created_by,r.thread_id
         FROM agent_runs r
         JOIN agent_threads t ON t.id=r.thread_id
         WHERE r.status='queued' AND NOT r.cancel_requested
           AND NOT EXISTS(SELECT 1 FROM agent_runs active
             WHERE active.thread_id=r.thread_id AND active.status IN ('starting','running'))
           AND (r.trigger_input_id IS NULL OR NOT t.input_queue_paused)
           AND (r.binding_id IS NULL
             OR COALESCE((SELECT (br.limits->>'max_concurrent')::int
                          FROM agent_binding_revisions br
                          WHERE br.tenant_id=r.tenant_id AND br.binding_id=r.binding_id
                            AND br.revision=r.binding_revision),0) <= 0
             OR (SELECT count(*) FROM agent_runs running
                 WHERE running.tenant_id=r.tenant_id AND running.binding_id=r.binding_id
                   AND running.status IN ('starting','running'))
                < (SELECT (br.limits->>'max_concurrent')::int
                   FROM agent_binding_revisions br
                   WHERE br.tenant_id=r.tenant_id AND br.binding_id=r.binding_id
                     AND br.revision=r.binding_revision))
         ORDER BY r.created_at,r.id LIMIT 1",
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    let Some((run_id, previous_attempt, spec_value, input_versions, created_by, thread_id)) = row
    else {
        tx.commit().await.map_err(|error| error.to_string())?;
        return Ok(None);
    };
    // All input/claim/finish paths lock the thread before changing run state.
    // This serialises two workers choosing different queued runs in one thread.
    sqlx::query("SELECT id FROM agent_threads WHERE id=$1 FOR UPDATE")
        .bind(thread_id)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
    sqlx::query("SELECT id FROM agent_runs WHERE id=$1 FOR UPDATE")
        .bind(run_id)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
    let runnable: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM agent_runs r
           JOIN agent_threads t ON t.id=r.thread_id
           WHERE r.id=$1 AND r.status='queued' AND NOT r.cancel_requested
             AND (r.trigger_input_id IS NULL OR NOT t.input_queue_paused)
           AND (r.binding_id IS NULL
             OR COALESCE((SELECT (br.limits->>'max_concurrent')::int
                          FROM agent_binding_revisions br
                          WHERE br.tenant_id=r.tenant_id AND br.binding_id=r.binding_id
                            AND br.revision=r.binding_revision),0) <= 0
             OR (SELECT count(*) FROM agent_runs running
                 WHERE running.tenant_id=r.tenant_id AND running.binding_id=r.binding_id
                   AND running.status IN ('starting','running'))
                < (SELECT (br.limits->>'max_concurrent')::int
                   FROM agent_binding_revisions br
                   WHERE br.tenant_id=r.tenant_id AND br.binding_id=r.binding_id
                     AND br.revision=r.binding_revision)))
           AND NOT EXISTS(SELECT 1 FROM agent_runs
             WHERE thread_id=$2 AND status IN ('starting','running'))",
    )
    .bind(run_id)
    .bind(thread_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    if !runnable {
        tx.commit().await.map_err(|error| error.to_string())?;
        return Ok(None);
    }
    let run_row = load_run(&mut tx, run_id)
        .await
        .map_err(|error| error.error.message)?;
    if !run_authorization_valid(&mut tx, run_id)
        .await
        .map_err(|error| error.error.message)?
    {
        // 领取代之前复验授权：已撤销的授权不能再取得新尝试或新凭据。
        sqlx::query(
            "UPDATE agent_runs SET status='cancelled',error_code='permission_revoked',
               error_message='授权已撤销或智能体/版本已停用',
               finished_at=COALESCE(finished_at,now()),updated_at=now()
             WHERE id=$1 AND status='queued'",
        )
        .bind(run_id)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
        let cancelled = load_run(&mut tx, run_id)
            .await
            .map_err(|error| error.error.message)?;
        settle_inputs_for_terminal(&mut tx, &cancelled, true)
            .await
            .map_err(|error| error.error.message)?;
        append_thread_event(
            &mut tx,
            cancelled.thread_id,
            run_id,
            proto::RuntimeEvent::RunUpdated(run_view(&cancelled)),
        )
        .await
        .map_err(|error| error.to_string())?;
        tx.commit().await.map_err(|error| error.to_string())?;
        return Ok(None);
    }
    if run_row.trigger_message_id.is_none()
        && let Some(input_id) = run_row.trigger_input_id
    {
        let message = materialize_input(&mut tx, &run_row, input_id, "queued")
            .await
            .map_err(|error| error.error.message)?;
        sqlx::query("UPDATE agent_runs SET trigger_message_id=$2 WHERE id=$1")
            .bind(run_id)
            .bind(message.id)
            .execute(&mut *tx)
            .await
            .map_err(|error| error.to_string())?;
    }
    let spec: proto::RunSpec = match serde_json::from_value(spec_value) {
        Ok(spec) => spec,
        Err(error) => {
            let message = format!("Run spec 无效：{error}");
            sqlx::query(
                "UPDATE agent_runs SET status='failed',error_code='invalid_spec',
                   error_message=$1,finished_at=now(),updated_at=now() WHERE id=$2",
            )
            .bind(&message)
            .bind(run_id)
            .execute(&mut *tx)
            .await
            .map_err(|db| db.to_string())?;
            let current = load_run(&mut tx, run_id)
                .await
                .map_err(|error| error.error.message)?;
            settle_inputs_for_terminal(&mut tx, &current, true)
                .await
                .map_err(|error| error.error.message)?;
            append_thread_event(
                &mut tx,
                current.thread_id,
                run_id,
                proto::RuntimeEvent::RunUpdated(run_view(&current)),
            )
            .await
            .map_err(|error| error.to_string())?;
            tx.commit().await.map_err(|error| error.to_string())?;
            return Err(message);
        }
    };
    let attempt_no = previous_attempt + 1;
    let token = format!("{}.{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let digest = agent_image();
    sqlx::query(
        "UPDATE agent_runs SET status='running',attempt=$1,error_code=NULL,
           error_message=NULL,updated_at=now(),started_at=COALESCE(started_at,now()),
           image_digest=$2 WHERE id=$3",
    )
    .bind(attempt_no)
    .bind(&digest)
    .bind(run_id)
    .execute(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    sqlx::query(
        "INSERT INTO agent_attempts(tenant_id,run_id,attempt_no,token_hash,state,
           lease_expires_at,image_digest,started_at)
         VALUES($1,$2,$3,$4,'starting',now()+make_interval(secs => $5),$6,now())",
    )
    .bind(tenant)
    .bind(run_id)
    .bind(attempt_no)
    .bind(sha256_hex(&token))
    .bind(lease_seconds() as f64)
    .bind(&digest)
    .execute(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    let git_grants: Vec<super::agent::RuntimeRepositoryGrant> = input_versions
        .get("repository_grants")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|error| format!("Run 仓库授权无效：{error}"))?
        .unwrap_or_default();
    let repository_ids: Vec<Uuid> = git_grants.iter().map(|grant| grant.repository_id).collect();
    let mcp_token = if uses_runtime_mcp_token(&spec) {
        // A new attempt supersedes old credentials. The runtime receives the
        // fresh token through its container environment (never in the spec).
        super::mcp::revoke_runtime_mcp_tokens(&mut tx, run_id)
            .await
            .map_err(|error| format!("无法撤销旧 MCP Token：{error}"))?;
        let project_id = project_id_for_thread(&mut tx, thread_id)
            .await
            .unwrap_or(None);
        Some(
            super::mcp::issue_runtime_mcp_token(
                &mut tx,
                created_by,
                run_id,
                attempt_no,
                project_id,
                &repository_ids,
            )
            .await
            .map_err(|error| format!("无法签发运行时 MCP Token：{error}"))?,
        )
    } else {
        None
    };
    super::repository::revoke_runtime_git_tokens(&mut tx, run_id)
        .await
        .map_err(|error| format!("无法撤销旧 Git Token：{error}"))?;
    let git_token = super::repository::issue_runtime_git_token(
        &mut tx,
        created_by,
        run_id,
        attempt_no,
        &git_grants,
        lease_seconds(),
    )
    .await
    .map_err(|error| format!("无法签发运行时 Git Token：{error}"))?;
    let git_metadata = json!({
        "run_id": run_id,
        "agent_id": input_versions.get("agent_id"),
        "agent_version": input_versions.get("agent_version"),
        "task_id": input_versions.get("task_id"),
        "agent_name": input_versions.get("agent_name"),
    });
    tx.commit().await.map_err(|error| error.to_string())?;
    Ok(Some(ClaimedRun {
        run_id,
        attempt_no,
        token,
        spec,
        mcp_token,
        git_token,
        git_grants,
        git_metadata,
    }))
}

#[derive(Clone)]
struct WarmLease {
    container_id: String,
    slot: String,
    workspace_path: String,
}

fn warm_container_limit() -> i64 {
    std::env::var("NEXORA_AGENT_WARM_MAX")
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(4)
        .clamp(1, 64)
}

fn warm_container_idle_seconds() -> i64 {
    std::env::var("NEXORA_AGENT_WARM_IDLE_SECONDS")
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(300)
        .clamp(0, 86_400)
}

fn warm_workspace_path(tenant: Uuid, slot: &str) -> std::path::PathBuf {
    agent_workspace_root()
        .join(tenant.to_string())
        .join("warm")
        .join(slot)
}

fn warm_workspace_host_path(tenant: Uuid, slot: &str) -> std::path::PathBuf {
    match agent_workspace_host_root() {
        Some(host_root) => host_root.join(tenant.to_string()).join("warm").join(slot),
        None => warm_workspace_path(tenant, slot),
    }
}

async fn warm_container_running(container_id: &str) -> bool {
    tokio::process::Command::new(docker_bin())
        .args(["inspect", "--format", "{{.State.Running}}", container_id])
        .output()
        .await
        .ok()
        .is_some_and(|output| {
            output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "true"
        })
}

async fn discard_warm_container(pool: &PgPool, tenant: Uuid, container_id: &str) {
    let workspace_path: Option<String> = async {
        let mut tx = pool.begin().await.ok()?;
        if set_tenant(&mut tx, tenant).await.is_err() {
            return None;
        }
        let path = sqlx::query_scalar(
            "DELETE FROM agent_runtime_warm_containers WHERE container_id=$1 RETURNING workspace_path",
        )
        .bind(container_id)
        .fetch_optional(&mut *tx)
        .await
        .ok()
        .flatten();
        let _ = tx.commit().await;
        path
    }
    .await;
    let _ = tokio::process::Command::new(docker_bin())
        .args(["rm", "-f", container_id])
        .output()
        .await;
    if let Some(path) = workspace_path {
        let _ = std::fs::remove_dir_all(path);
    }
}

async fn acquire_warm_lease(
    pool: &PgPool,
    tenant: Uuid,
) -> std::result::Result<Option<WarmLease>, String> {
    for _ in 0..3 {
        let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
        set_tenant(&mut tx, tenant)
            .await
            .map_err(|error| error.error.message)?;
        let row: Option<(String, String, String)> = sqlx::query_as(
            "WITH candidate AS (
               SELECT id FROM agent_runtime_warm_containers
               WHERE state='idle' AND reusable_at <= now() AND idle_expires_at > now()
               ORDER BY idle_expires_at,id
               LIMIT 1 FOR UPDATE SKIP LOCKED
             )
             UPDATE agent_runtime_warm_containers w
             SET state='assigned',assigned_at=now(),last_used_at=now()
             FROM candidate WHERE w.id=candidate.id
             RETURNING w.container_id,w.slot,w.workspace_path",
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
        tx.commit().await.map_err(|error| error.to_string())?;
        let Some((container_id, slot, workspace_path)) = row else {
            return Ok(None);
        };
        if warm_container_running(&container_id).await {
            return Ok(Some(WarmLease {
                container_id,
                slot,
                workspace_path,
            }));
        }
        discard_warm_container(pool, tenant, &container_id).await;
    }
    Ok(None)
}

fn warm_container_run_args(
    slot: &str,
    image: &str,
    manager_url: &str,
    mount_source: &std::path::Path,
    log_mount_source: &std::path::Path,
) -> Vec<String> {
    let mut args = vec![
        "run".into(),
        "-d".into(),
        "--init".into(),
        "--name".into(),
        format!("nexora-agent-warm-{slot}"),
        "--label".into(),
        "nexora.agent.warm=1".into(),
        "--label".into(),
        format!("nexora.agent.slot={slot}"),
        "--read-only".into(),
        "--tmpfs".into(),
        // Docker's tmpfs default is noexec on this runtime. Git credential
        // helpers and provenance hooks live in the private /tmp directory and
        // must be executable; the root filesystem remains read-only.
        "/tmp:rw,exec,size=64m".into(),
        "--cap-drop=ALL".into(),
        "--security-opt".into(),
        "no-new-privileges".into(),
        "--pids-limit".into(),
        "256".into(),
        "--memory".into(),
        "2g".into(),
        "--cpus".into(),
        "2".into(),
        "--user".into(),
        "10001:10001".into(),
        "--add-host".into(),
        "host.docker.internal:host-gateway".into(),
        "-v".into(),
        format!("{}:/workspace:rw", mount_source.display()),
        "-v".into(),
        format!(
            "{}:{AGENT_LOG_CONTAINER_ROOT}:rw",
            log_mount_source.display()
        ),
        "-e".into(),
        format!("NEXORA_MANAGER_URL={manager_url}"),
        "-e".into(),
        "NEXORA_WORKSPACE_DIR=/workspace".into(),
        "-e".into(),
        format!("NEXORA_LOG_DIR={AGENT_LOG_CONTAINER_ROOT}"),
    ];
    if let Ok(network) = std::env::var("NEXORA_AGENT_DOCKER_NETWORK")
        && !network.trim().is_empty()
    {
        args.extend(["--network".into(), network.trim().to_owned()]);
    }
    for key in ["RUST_LOG", "NEXORA_LOG_RETENTION_DAYS"] {
        if let Ok(value) = std::env::var(key) {
            args.push("-e".into());
            args.push(format!("{key}={value}"));
        }
    }
    // Everything after the image is an argument to the keeper process.
    args.extend([
        "--entrypoint".into(),
        "sleep".into(),
        image.to_owned(),
        "infinity".into(),
    ]);
    args
}

#[cfg(test)]
mod log_mount_tests {
    #[test]
    fn warm_container_mounts_persistent_log_directory() {
        let args = super::warm_container_run_args(
            "slot-1",
            "nexora-agent-runtime:local",
            "http://host.docker.internal:3000",
            std::path::Path::new("/host/workspaces/tenant/warm/slot-1"),
            std::path::Path::new("/host/logs/tenant"),
        );
        assert_eq!(
            &args[args.len() - 4..],
            [
                "--entrypoint",
                "sleep",
                "nexora-agent-runtime:local",
                "infinity"
            ]
        );
        assert!(args.contains(&"/host/logs/tenant:/var/log/nexora-agent-runtime:rw".into()));
        assert!(args.contains(&"NEXORA_LOG_DIR=/var/log/nexora-agent-runtime".into()));
    }
}

async fn register_warm_container(
    pool: &PgPool,
    tenant: Uuid,
    container_id: &str,
    container_name: &str,
    slot: &str,
    workspace_path: &str,
    image: &str,
) -> std::result::Result<(), String> {
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    set_tenant(&mut tx, tenant)
        .await
        .map_err(|error| error.error.message)?;
    sqlx::query(
        "INSERT INTO agent_runtime_warm_containers(tenant_id,container_id,container_name,slot,
           workspace_path,state,image_digest,assigned_at,last_used_at,reusable_at)
         VALUES(current_tenant(),$1,$2,$3,$4,'assigned',$5,now(),now(),now())",
    )
    .bind(container_id)
    .bind(container_name)
    .bind(slot)
    .bind(workspace_path)
    .bind(image)
    .execute(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    tx.commit().await.map_err(|error| error.to_string())?;
    Ok(())
}

async fn clean_warm_container(container_id: &str) -> std::result::Result<(), String> {
    // Kill everything except PID 1 (docker-init with --init) and the `sleep
    // infinity` keeper. Container-local leftovers from the previous Run must
    // never be visible to the next one; docker-init reaps the zombies.
    let script = r#"for d in /proc/[0-9]*; do p=${d#/proc/}; [ "$p" = 1 ] && continue; [ "$p" = "$$" ] && continue; c=$(tr "\0" " " < "$d/cmdline" 2>/dev/null); c=${c% }; [ "$c" = "sleep infinity" ] && continue; kill -9 "$p" 2>/dev/null || true; done; rm -rf /tmp/* /tmp/.[!.]* /tmp/..?* 2>/dev/null; exit 0"#;
    let output = tokio::process::Command::new(docker_bin())
        .args(["exec", container_id, "/bin/sh", "-c", script])
        .output()
        .await
        .map_err(|error| format!("无法清理暖容器：{error}"))?;
    if !output.status.success() {
        return Err(format!(
            "暖容器清理失败（exit {:?}）：{} {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stdout)
                .trim()
                .chars()
                .take(200)
                .collect::<String>(),
            String::from_utf8_lossy(&output.stderr)
                .trim()
                .chars()
                .take(400)
                .collect::<String>()
        ));
    }
    Ok(())
}

async fn start_warm_runtime(
    container_id: &str,
    claim: &ClaimedRun,
    manager_url: &str,
) -> std::result::Result<(), String> {
    // Run-specific identity is supplied to the new exec process only. The
    // cached container never keeps a previous attempt's token or Run id.
    let mut args: Vec<String> = vec!["exec".into(), "-d".into()];
    for variable in [
        format!("NEXORA_RUN_ID={}", claim.run_id),
        format!("NEXORA_ATTEMPT={}", claim.attempt_no),
        format!("NEXORA_RUNTIME_TOKEN={}", claim.token),
        format!("NEXORA_MANAGER_URL={manager_url}"),
        "NEXORA_WORKSPACE_DIR=/workspace".into(),
    ] {
        args.push("-e".into());
        args.push(variable);
    }
    if let Some(mcp_token) = &claim.mcp_token {
        // The manager's own MCP server credentials are per attempt and only
        // enter the container here (RunSpec only names this env var).
        args.push("-e".into());
        args.push(format!("{}={mcp_token}", super::mcp::RUNTIME_MCP_TOKEN_ENV));
    }
    if let Some(git_token) = &claim.git_token {
        for variable in [
            format!("NEXORA_AGENT_GIT_TOKEN={git_token}"),
            format!(
                "NEXORA_AGENT_GIT_REPOSITORIES={}",
                serde_json::to_string(&claim.git_grants).unwrap_or_else(|_| "[]".into())
            ),
            format!("NEXORA_AGENT_GIT_METADATA={}", claim.git_metadata),
        ] {
            args.push("-e".into());
            args.push(variable);
        }
    }
    args.push(container_id.to_owned());
    args.push("/usr/local/bin/nexora-agent-runtime".into());
    let output = tokio::process::Command::new(docker_bin())
        .args(&args)
        .output()
        .await
        .map_err(|error| format!("无法执行 docker exec：{error}"))?;
    if !output.status.success() {
        return Err(format!(
            "docker exec 失败：{}",
            String::from_utf8_lossy(&output.stderr)
                .trim()
                .chars()
                .take(400)
                .collect::<String>()
        ));
    }
    Ok(())
}

async fn reset_warm_workspace(
    pool: &PgPool,
    tenant: Uuid,
    spec: &proto::RunSpec,
    workspace: &std::path::Path,
) -> std::result::Result<std::path::PathBuf, String> {
    if workspace.exists() {
        // A live warm container bind-mounts this directory. Removing the root
        // itself would invalidate the mount (and Docker exec would refuse its
        // working directory); clear the contents while keeping the inode.
        for entry in std::fs::read_dir(workspace).map_err(|error| error.to_string())? {
            let entry = entry.map_err(|error| error.to_string())?;
            let path = entry.path();
            let file_type = entry.file_type().map_err(|error| error.to_string())?;
            if file_type.is_dir() {
                std::fs::remove_dir_all(&path).map_err(|error| error.to_string())?;
            } else {
                std::fs::remove_file(&path).map_err(|error| error.to_string())?;
            }
        }
    } else {
        std::fs::create_dir_all(workspace).map_err(|error| error.to_string())?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(workspace, std::fs::Permissions::from_mode(0o777));
    }
    let canonical = std::fs::canonicalize(workspace).map_err(|error| error.to_string())?;
    materialize_workspace(pool, tenant, spec, &canonical).await?;
    Ok(canonical)
}

async fn launch_claimed(
    pool: &PgPool,
    tenant: Uuid,
    claim: &ClaimedRun,
) -> std::result::Result<bool, String> {
    let image = agent_image();
    let manager_url = agent_manager_url();
    let lease = acquire_warm_lease(pool, tenant).await?;
    let slot = match &lease {
        Some(lease) => lease.slot.clone(),
        None => Uuid::new_v4().simple().to_string(),
    };
    let workspace = match &lease {
        Some(lease) => std::path::PathBuf::from(&lease.workspace_path),
        None => warm_workspace_path(tenant, &slot),
    };
    let mut container_id: Option<String> = lease.as_ref().map(|lease| lease.container_id.clone());
    let mut failure: Option<String> = None;

    // For a reused container, remove the previous Run's leftover processes
    // and /tmp BEFORE the new snapshot is written, so nothing left behind can
    // observe the next Run's files.
    if failure.is_none()
        && lease.is_some()
        && let Some(container) = container_id.as_deref()
        && let Err(error) = clean_warm_container(container).await
    {
        failure = Some(error);
    }

    let canonical = if failure.is_none() {
        match reset_warm_workspace(pool, tenant, &claim.spec, &workspace).await {
            Ok(path) => Some(path),
            Err(error) => {
                failure = Some(format!("workspace snapshot 失败：{error}"));
                None
            }
        }
    } else {
        None
    };

    if failure.is_none()
        && lease.is_none()
        && let Err(error) = prepare_agent_log_path(tenant)
    {
        failure = Some(error);
    }

    if failure.is_none() && lease.is_none() {
        let mount_source = warm_workspace_host_path(tenant, &slot);
        let log_mount_source = agent_log_host_path(tenant);
        let args = warm_container_run_args(
            &slot,
            &image,
            &manager_url,
            &mount_source,
            &log_mount_source,
        );
        match tokio::process::Command::new(docker_bin())
            .args(&args)
            .output()
            .await
        {
            Ok(output) if output.status.success() => {
                let cid = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                container_id = Some(cid.clone());
                let path = canonical
                    .as_ref()
                    .map(|path| path.to_string_lossy().to_string())
                    .unwrap_or_else(|| workspace.to_string_lossy().to_string());
                if let Err(error) = register_warm_container(
                    pool,
                    tenant,
                    &cid,
                    &format!("nexora-agent-warm-{slot}"),
                    &slot,
                    &path,
                    &image,
                )
                .await
                {
                    failure = Some(error);
                }
            }
            Ok(output) => {
                failure = Some(format!(
                    "docker run 失败：{}",
                    String::from_utf8_lossy(&output.stderr)
                        .trim()
                        .chars()
                        .take(400)
                        .collect::<String>()
                ));
            }
            Err(error) => failure = Some(format!("无法执行 docker：{error}")),
        }
    }

    if failure.is_none()
        && let Some(container) = container_id.as_deref()
        && let Err(error) = start_warm_runtime(container, claim, &manager_url).await
    {
        failure = Some(error);
    }

    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    set_tenant(&mut tx, tenant)
        .await
        .map_err(|error| error.error.message)?;
    let run = load_run(&mut tx, claim.run_id)
        .await
        .map_err(|error| error.error.message)?;
    let _thread = load_thread(&mut tx, run.thread_id, true)
        .await
        .map_err(|error| error.error.message)?;
    let ended = if let Some(failure) = &failure {
        sqlx::query(
            "UPDATE agent_runs SET status='failed',error_code='container_start_failed',
               error_message=$1,finished_at=now(),updated_at=now() WHERE id=$2",
        )
        .bind(failure.chars().take(500).collect::<String>())
        .bind(claim.run_id)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
        sqlx::query(
            "UPDATE agent_attempts SET state='failed',finished_at=now(),
               error_code='container_start_failed',error_message=$1
             WHERE run_id=$2 AND attempt_no=$3",
        )
        .bind(failure.chars().take(500).collect::<String>())
        .bind(claim.run_id)
        .bind(claim.attempt_no)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
        super::mcp::revoke_runtime_mcp_tokens(&mut tx, claim.run_id)
            .await
            .map_err(|error| error.to_string())?;
        super::repository::revoke_runtime_git_tokens(&mut tx, claim.run_id)
            .await
            .map_err(|error| error.to_string())?;
        true
    } else {
        sqlx::query(
            "UPDATE agent_attempts SET state='running',container_id=$1
             WHERE run_id=$2 AND attempt_no=$3",
        )
        .bind(container_id.as_deref())
        .bind(claim.run_id)
        .bind(claim.attempt_no)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
        false
    };
    let current = load_run(&mut tx, claim.run_id)
        .await
        .map_err(|error| error.error.message)?;
    if ended {
        settle_inputs_for_terminal(&mut tx, &current, true)
            .await
            .map_err(|error| error.error.message)?;
    }
    append_thread_event(
        &mut tx,
        run.thread_id,
        claim.run_id,
        proto::RuntimeEvent::RunUpdated(run_view(&current)),
    )
    .await
    .map_err(|error| error.to_string())?;
    tx.commit().await.map_err(|error| error.to_string())?;

    // If the run was cancelled while we were starting it, or the container
    // could not start/attach, discard the warm lease and its container now.
    if let Some(container) = container_id.as_deref()
        && (failure.is_some() || (!ended && current.status != "running"))
    {
        discard_warm_container(pool, tenant, container).await;
    }
    Ok(failure.is_none())
}

async fn reap_expired(pool: &PgPool, tenant: Uuid) -> std::result::Result<usize, String> {
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    set_tenant(&mut tx, tenant)
        .await
        .map_err(|error| error.error.message)?;
    let expired: Vec<(Uuid, i32, Option<String>)> = sqlx::query_as(
        "SELECT a.run_id,a.attempt_no,a.container_id
         FROM agent_attempts a
         JOIN agent_runs r ON r.id=a.run_id
         WHERE r.status IN ('starting','running')
           AND a.state IN ('starting','running')
           AND (a.lease_expires_at IS NULL OR a.lease_expires_at < now())",
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    let mut reaped = 0usize;
    let mut containers = Vec::new();
    for (run_id, attempt_no, container_id) in &expired {
        let run = load_run(&mut tx, *run_id)
            .await
            .map_err(|error| error.error.message)?;
        let _thread = load_thread(&mut tx, run.thread_id, true)
            .await
            .map_err(|error| error.error.message)?;
        let changed = sqlx::query(
            "UPDATE agent_runs SET status='interrupted',error_code='lease_expired',
               error_message='运行租约过期，结果待确认',finished_at=now(),updated_at=now()
             WHERE id=$1 AND status IN ('starting','running')",
        )
        .bind(run_id)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?
        .rows_affected();
        if changed == 0 {
            continue;
        }
        reaped += 1;
        sqlx::query(
            "UPDATE agent_attempts SET state='interrupted',finished_at=now()
             WHERE run_id=$1 AND attempt_no=$2",
        )
        .bind(run_id)
        .bind(attempt_no)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
        super::mcp::revoke_runtime_mcp_tokens(&mut tx, *run_id)
            .await
            .map_err(|error| error.to_string())?;
        super::repository::revoke_runtime_git_tokens(&mut tx, *run_id)
            .await
            .map_err(|error| error.to_string())?;
        sqlx::query(
            "UPDATE tool_receipts
             SET status='uncertain',error_code=COALESCE(error_code,'tool_result_uncertain'),
                 error_message=COALESCE(error_message,'运行中断，工具调用结果未知'),updated_at=now()
             WHERE run_id=$1 AND status='started'",
        )
        .bind(run_id)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
        sqlx::query(
            "UPDATE agent_runtime_tasks SET state='interrupted',finished_at=now(),updated_at=now()
             WHERE run_id=$1 AND state='running'",
        )
        .bind(run_id)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
        sqlx::query(
            "UPDATE agent_runtime_messages SET status='failed',updated_at=now()
             WHERE run_id=$1 AND status='streaming'",
        )
        .bind(run_id)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
        let current = load_run(&mut tx, *run_id)
            .await
            .map_err(|error| error.error.message)?;
        settle_inputs_for_terminal(&mut tx, &current, true)
            .await
            .map_err(|error| error.error.message)?;
        append_thread_event(
            &mut tx,
            current.thread_id,
            *run_id,
            proto::RuntimeEvent::RunUpdated(run_view(&current)),
        )
        .await
        .map_err(|error| error.to_string())?;
        if let Some(container) = container_id {
            containers.push(container.clone());
        }
    }
    tx.commit().await.map_err(|error| error.to_string())?;
    for container in containers {
        discard_warm_container(pool, tenant, &container).await;
    }
    Ok(reaped)
}

/// Removes idle warm containers whose lease expired or that exceed the
/// per-tenant cache cap. Containers are always removed oldest-first by last
/// use, so a cap of N keeps the N most recently used idle containers.
async fn sweep_warm_containers(pool: &PgPool, tenant: Uuid) -> std::result::Result<usize, String> {
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    set_tenant(&mut tx, tenant)
        .await
        .map_err(|error| error.error.message)?;
    let limit = warm_container_limit();
    let evicted: Vec<(String, String)> = sqlx::query_as(
        "WITH ranked AS (
           SELECT id,row_number() OVER (
             ORDER BY COALESCE(last_used_at,created_at) DESC,created_at DESC,id DESC) rn
           FROM agent_runtime_warm_containers
           WHERE tenant_id=current_tenant() AND state='idle'
         )
         DELETE FROM agent_runtime_warm_containers w
         USING (
           SELECT w.id FROM agent_runtime_warm_containers w
           LEFT JOIN ranked r ON r.id=w.id
           WHERE w.tenant_id=current_tenant() AND w.state='idle'
             AND (w.idle_expires_at IS NULL OR w.idle_expires_at <= now() OR COALESCE(r.rn,0) > $1)
         ) doomed
         WHERE w.id=doomed.id
         RETURNING w.container_id,w.workspace_path",
    )
    .bind(limit)
    .fetch_all(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    tx.commit().await.map_err(|error| error.to_string())?;
    let evicted_count = evicted.len();
    for (container_id, workspace_path) in evicted {
        let _ = tokio::process::Command::new(docker_bin())
            .args(["rm", "-f", &container_id])
            .output()
            .await;
        let _ = std::fs::remove_dir_all(workspace_path);
    }
    Ok(evicted_count)
}

/// Called from the worker tick for one tenant. Returns the number of runs
/// claimed (not counting expired ones).
pub(crate) async fn tick(pool: &PgPool, tenant: Uuid) -> std::result::Result<usize, String> {
    let _ = sweep_warm_containers(pool, tenant).await?;
    let _ = reap_expired(pool, tenant).await?;
    let mut processed = 0usize;
    while processed < 2 {
        let Some(claim) = claim_next(pool, tenant).await? else {
            break;
        };
        let _ = launch_claimed(pool, tenant, &claim).await?;
        processed += 1;
    }
    Ok(processed)
}

// ---- Workspace snapshot + versioned commit ---------------------------------

fn workspace_relative(path: &str) -> std::result::Result<String, String> {
    let clean = super::agent_workspace::normalize_rel(path).map_err(str::to_owned)?;
    if clean.is_empty() {
        return Err("文件路径不能为空".into());
    }
    Ok(clean)
}

fn hex_sha(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// Standalone (managed / imported-directory) agent workspaces keep the opaque
/// `agent-workspace:<uuid>` snapshot protocol. Their durable storage metadata is
/// unified in `workspace_roots`, while project commits remain versioned in SQL.
pub(crate) fn standalone_workspace_snapshot_id(workspace_id: Uuid) -> String {
    format!("agent-workspace:{workspace_id}")
}

fn standalone_workspace_id_from_snapshot(snapshot_id: &str) -> Option<Uuid> {
    snapshot_id
        .strip_prefix("agent-workspace:")
        .and_then(|value| Uuid::parse_str(value).ok())
}

fn snapshot_limits() -> (u64, u64) {
    let bytes = std::env::var("NEXORA_AGENT_SNAPSHOT_MAX_BYTES")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(128 * 1024 * 1024);
    let files = std::env::var("NEXORA_AGENT_SNAPSHOT_MAX_FILES")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(10_000);
    (bytes, files)
}

struct SnapshotBudget {
    bytes: u64,
    files: u64,
    max_bytes: u64,
    max_files: u64,
}

fn copy_snapshot_tree(
    source: &std::path::Path,
    target: &std::path::Path,
    budget: &mut SnapshotBudget,
) -> std::result::Result<(), String> {
    let entries = std::fs::read_dir(source).map_err(|error| error.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let file_type = entry.file_type().map_err(|error| error.to_string())?;
        // Symlinks are not copied: a run-local snapshot must never become a
        // path to host files outside the registered workspace.
        if file_type.is_symlink() {
            continue;
        }
        let from = entry.path();
        let to = target.join(&name);
        if file_type.is_dir() {
            std::fs::create_dir_all(&to).map_err(|error| error.to_string())?;
            copy_snapshot_tree(&from, &to, budget)?;
        } else if file_type.is_file() {
            let size = entry
                .metadata()
                .map(|meta| meta.len())
                .map_err(|error| error.to_string())?;
            budget.files += 1;
            budget.bytes = budget.bytes.saturating_add(size);
            if budget.files > budget.max_files || budget.bytes > budget.max_bytes {
                return Err(format!(
                    "工作空间快照超过上限（{} 个文件 / {} 字节，可调 NEXORA_AGENT_SNAPSHOT_MAX_FILES / NEXORA_AGENT_SNAPSHOT_MAX_BYTES）",
                    budget.max_files, budget.max_bytes
                ));
            }
            std::fs::copy(&from, &to).map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

/// Copies the authoritative standalone workspace directory into this Run's
/// isolated host directory (the only path mounted into the container as
/// `/workspace`). The host directory itself is never mounted.
async fn materialize_standalone_workspace(
    pool: &PgPool,
    tenant: Uuid,
    workspace_id: Uuid,
    directory: &std::path::Path,
) -> std::result::Result<(), String> {
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    set_tenant(&mut tx, tenant)
        .await
        .map_err(|error| error.error.message)?;
    let row: Option<(String, Option<Uuid>, String)> = sqlx::query_as(
        "SELECT root_path,project_workspace_root_id,status FROM agent_workspaces WHERE id=$1",
    )
    .bind(workspace_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    tx.commit().await.map_err(|error| error.to_string())?;
    let Some((root_path, project_root, status)) = row else {
        return Err("工作空间快照不存在".into());
    };
    if project_root.is_some() {
        return Err("该工作空间不是独立工作空间".into());
    }
    if status != "active" {
        return Err("工作空间已归档".into());
    }
    let source = std::fs::canonicalize(&root_path).map_err(|_| "工作空间目录不存在".to_owned())?;
    if !source.is_dir() {
        return Err("工作空间目录不存在".into());
    }
    let (max_bytes, max_files) = snapshot_limits();
    let mut budget = SnapshotBudget {
        bytes: 0,
        files: 0,
        max_bytes,
        max_files,
    };
    copy_snapshot_tree(&source, directory, &mut budget)?;
    #[cfg(unix)]
    make_workspace_writable(directory);
    Ok(())
}

#[cfg(unix)]
fn make_workspace_writable(root: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    fn visit(path: &std::path::Path) {
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            return;
        };
        if meta.is_dir() {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o777));
            if let Ok(entries) = std::fs::read_dir(path) {
                for entry in entries.flatten() {
                    visit(&entry.path());
                }
            }
        } else if meta.is_file() {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666));
        }
    }
    visit(root);
}

/// Internal HTML edit state belongs to the MCP service, never to a Run's
/// filesystem. The rule is identical for ordinary and HTML editing sessions.
#[cfg(test)]
fn workspace_snapshot_includes(path: &str) -> bool {
    !path.starts_with(super::html_store::AGENT_HTML_PREFIX)
}

#[cfg(test)]
mod workspace_snapshot_tests {
    #[test]
    fn all_sessions_exclude_internal_html_state_without_exceptions() {
        assert!(super::workspace_snapshot_includes("README.md"));
        assert!(super::workspace_snapshot_includes("src/main.rs"));
        assert!(super::workspace_snapshot_includes(
            "examples/record-html/demo.html"
        ));
        assert!(!super::workspace_snapshot_includes(
            ".agent/record-html/01fb3cea-5236-4fcf-b25c-ff1acd63921a/content.html"
        ));
        assert!(!super::workspace_snapshot_includes(
            ".agent/record-html/another-session/content.html"
        ));
    }
}

/// Materialises the workspace snapshot named by RunSpec's `snapshot_id` into
/// the per-run host directory. A project workspace root is identified by its
/// uuid; a standalone agent workspace by the `agent-workspace:<uuid>` prefix.
/// A non-UUID snapshot id is an empty snapshot (used by tests/dev); otherwise
/// the id must name a real workspace or the materialisation is refused (fail
/// closed, the run never starts with an unexpected filesystem state).
async fn materialize_workspace(
    pool: &PgPool,
    tenant: Uuid,
    spec: &proto::RunSpec,
    directory: &std::path::Path,
) -> std::result::Result<(), String> {
    let proto::EnvironmentBinding::WorkspaceSnapshot { snapshot_id, .. } = &spec.environment else {
        return Ok(());
    };
    if let Some(workspace_id) = standalone_workspace_id_from_snapshot(snapshot_id) {
        return materialize_standalone_workspace(pool, tenant, workspace_id, directory).await;
    }
    let Ok(root_id) = Uuid::parse_str(snapshot_id) else {
        return Ok(());
    };
    let source = super::workspace_storage::sync_project_current(
        pool,
        tenant,
        root_id,
        &super::workspace_storage::root_dir(),
    )
    .await?;
    let (max_bytes, max_files) = snapshot_limits();
    let mut budget = SnapshotBudget {
        bytes: 0,
        files: 0,
        max_bytes,
        max_files,
    };
    copy_snapshot_tree(&source, directory, &mut budget)?;
    #[cfg(unix)]
    make_workspace_writable(directory);
    Ok(())
}

#[derive(Clone)]
enum CommitPlan {
    Upsert {
        path: String,
        entry: Option<Uuid>,
        content: String,
        content_type: String,
    },
    Delete {
        path: String,
        entry: Uuid,
    },
}

#[derive(Clone)]
struct CurrentEntry {
    id: Uuid,
    kind: String,
    version: Option<String>,
}

fn commit_conflict(
    path: &str,
    current: Option<String>,
    code: &str,
    message: &str,
) -> proto::WorkspaceChangeResult {
    proto::WorkspaceChangeResult {
        path: path.to_owned(),
        status: proto::ChangeStatus::Conflict,
        version: None,
        current_version: current,
        error_code: Some(code.into()),
        error_message: Some(message.into()),
    }
}

fn commit_applied(path: &str, version: Option<String>) -> proto::WorkspaceChangeResult {
    proto::WorkspaceChangeResult {
        path: path.to_owned(),
        status: proto::ChangeStatus::Applied,
        version,
        current_version: None,
        error_code: None,
        error_message: None,
    }
}

struct StandaloneCommitPlan {
    index: usize,
    path: String,
    upsert: bool,
    content: Vec<u8>,
    previous: Option<Vec<u8>>,
}

fn standalone_current_file(
    root: &std::path::Path,
    path: &str,
) -> std::result::Result<Option<Vec<u8>>, String> {
    let parts: Vec<&str> = path.split('/').collect();
    let mut current = root.to_path_buf();
    for (index, part) in parts.iter().enumerate() {
        current.push(part);
        match std::fs::symlink_metadata(&current) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("无法检查工作空间路径：{error}")),
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err("路径不能包含符号链接".into());
                }
                if index + 1 == parts.len() {
                    if !meta.is_file() {
                        return Err("路径不是文件".into());
                    }
                    return std::fs::read(&current)
                        .map(Some)
                        .map_err(|error| format!("无法读取文件：{error}"));
                }
                if !meta.is_dir() {
                    return Err("父路径不是目录".into());
                }
            }
        }
    }
    Ok(None)
}

fn ensure_standalone_parent(root: &std::path::Path, path: &str) -> std::result::Result<(), String> {
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() < 2 {
        return Ok(());
    }
    let mut current = root.to_path_buf();
    for part in &parts[..parts.len() - 1] {
        current.push(part);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err("路径不能包含符号链接".into());
            }
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err("父路径不是目录".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&current)
                    .map_err(|error| format!("无法创建父目录：{error}"))?;
            }
            Err(error) => return Err(format!("无法检查父目录：{error}")),
        }
    }
    Ok(())
}

fn write_standalone_file(
    root: &std::path::Path,
    path: &str,
    content: &[u8],
) -> std::result::Result<(), String> {
    let target = root.join(path);
    let parent = target.parent().ok_or_else(|| "文件路径无效".to_owned())?;
    let tmp = parent.join(format!(".nexora-agent-{}.tmp", Uuid::new_v4().simple()));
    std::fs::write(&tmp, content).map_err(|error| format!("无法写入文件：{error}"))?;
    if let Err(error) = std::fs::rename(&tmp, &target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("无法保存文件：{error}"));
    }
    Ok(())
}

fn restore_standalone_plan(root: &std::path::Path, plan: &StandaloneCommitPlan) {
    let target = root.join(&plan.path);
    match &plan.previous {
        Some(bytes) => {
            let _ = std::fs::write(&target, bytes);
        }
        None => {
            let _ = std::fs::remove_file(&target);
        }
    }
}

/// Applies a container-generated change set to the authoritative standalone
/// workspace directory, using the same content-sha256 CAS and all-or-nothing
/// semantics as the project-workspace commit path. The container only ever
/// saw its run-local snapshot; this is the single write-back path.
async fn commit_standalone_workspace(
    tx: &mut Tx,
    run: &RunRow,
    request: &proto::WorkspaceCommitRequest,
    workspace_id: Uuid,
) -> RtResult<proto::WorkspaceCommitResponse> {
    let workspace: Option<(String, Option<Uuid>, String)> = sqlx::query_as(
        "SELECT root_path,project_workspace_root_id,status FROM agent_workspaces WHERE id=$1",
    )
    .bind(workspace_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?;
    let Some((root_path, project_root, status)) = workspace else {
        return Err(bad("workspace_unavailable", "独立工作空间不存在"));
    };
    if project_root.is_some() || status != "active" {
        return Err(bad("workspace_unavailable", "独立工作空间不可提交"));
    }
    let root = std::fs::canonicalize(&root_path)
        .map_err(|_| bad("workspace_unavailable", "工作空间目录不存在"))?;
    if !root.is_dir() {
        return Err(bad("workspace_unavailable", "工作空间目录不存在"));
    }
    // The member-facing file save endpoint takes the same advisory lock. Hold
    // it until the commit transaction ends so a commit and a human save never
    // interleave.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("agent_ws_files:{workspace_id}"))
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;

    let mut seen = std::collections::HashSet::new();
    let mut results: Vec<Option<proto::WorkspaceChangeResult>> = vec![None; request.changes.len()];
    let mut plans: Vec<StandaloneCommitPlan> = Vec::new();
    let mut conflict_found = false;
    for (index, change) in request.changes.iter().enumerate() {
        let path = match workspace_relative(&change.path) {
            Ok(path) => path,
            Err(message) => {
                results[index] = Some(proto::WorkspaceChangeResult {
                    path: change.path.clone(),
                    status: proto::ChangeStatus::Rejected,
                    version: None,
                    current_version: None,
                    error_code: Some("invalid_path".into()),
                    error_message: Some(message),
                });
                conflict_found = true;
                continue;
            }
        };
        if !seen.insert(path.clone()) {
            return Err(bad("duplicate_path", "同一 commit 不能重复修改同一路径"));
        }
        if change.action == proto::ChangeAction::Upsert
            && change
                .content
                .as_ref()
                .is_none_or(|content| content.len() > 1024 * 1024)
        {
            return Err(bad("content_too_large", "文件内容为空或超过 1 MiB"));
        }
        let current = match standalone_current_file(&root, &path) {
            Ok(current) => current,
            Err(message) => {
                results[index] = Some(proto::WorkspaceChangeResult {
                    path: change.path.clone(),
                    status: proto::ChangeStatus::Rejected,
                    version: None,
                    current_version: None,
                    error_code: Some("invalid_path".into()),
                    error_message: Some(message),
                });
                conflict_found = true;
                continue;
            }
        };
        let current_version = current.as_deref().map(hex_sha);
        match change.action {
            proto::ChangeAction::Upsert => {
                let base = change.base_version.as_deref();
                let valid = match (&current_version, base) {
                    (None, None) => true,
                    (Some(current), Some(base)) => current == base,
                    _ => false,
                };
                if !valid {
                    results[index] = Some(commit_conflict(
                        &path,
                        current_version,
                        if base.is_none() {
                            "already_exists"
                        } else {
                            "version_conflict"
                        },
                        if base.is_none() {
                            "文件已存在"
                        } else {
                            "base_version 与当前版本不一致"
                        },
                    ));
                    conflict_found = true;
                    continue;
                }
                plans.push(StandaloneCommitPlan {
                    index,
                    path,
                    upsert: true,
                    content: change.content.clone().unwrap_or_default().into_bytes(),
                    previous: current,
                });
            }
            proto::ChangeAction::Delete => {
                let valid = matches!(
                    (&current_version, change.base_version.as_deref()),
                    (Some(current), Some(base)) if current == base
                );
                if !valid {
                    let missing = current_version.is_none();
                    results[index] = Some(commit_conflict(
                        &path,
                        current_version,
                        if missing {
                            "not_found"
                        } else {
                            "version_conflict"
                        },
                        if missing {
                            "文件不存在"
                        } else {
                            "base_version 与当前版本不一致"
                        },
                    ));
                    conflict_found = true;
                    continue;
                }
                plans.push(StandaloneCommitPlan {
                    index,
                    path,
                    upsert: false,
                    content: Vec::new(),
                    previous: current,
                });
            }
        }
    }

    if conflict_found {
        for (index, entry) in results.iter_mut().enumerate() {
            if entry.is_none() {
                *entry = Some(proto::WorkspaceChangeResult {
                    path: request.changes[index].path.clone(),
                    status: proto::ChangeStatus::Rejected,
                    version: None,
                    current_version: None,
                    error_code: Some("atomic_commit_failed".into()),
                    error_message: Some("同一 commit 的其它变更失败，本项未应用".into()),
                });
            }
        }
        let response = proto::WorkspaceCommitResponse {
            protocol_version: proto::PROTOCOL_VERSION,
            commit_id: request.commit_id,
            applied: false,
            results: results.into_iter().flatten().collect(),
        };
        sqlx::query(
            "INSERT INTO agent_runtime_workspace_commits(tenant_id,run_id,commit_id,applied,request,response,tool_call_id)
             VALUES(current_tenant(),$1,$2,false,$3,$4,$5)",
        )
        .bind(run.id)
        .bind(request.commit_id)
        .bind(serde_json::to_value(request).unwrap_or(Value::Null))
        .bind(serde_json::to_value(&response).unwrap_or(Value::Null))
        .bind(&request.tool_call_id)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
        return Ok(response);
    }

    for (applied_count, plan) in plans.iter().enumerate() {
        let result = if plan.upsert {
            ensure_standalone_parent(&root, &plan.path)
                .and_then(|_| write_standalone_file(&root, &plan.path, &plan.content))
        } else {
            std::fs::remove_file(root.join(&plan.path))
                .map_err(|error| format!("无法删除文件：{error}"))
        };
        if let Err(message) = result {
            for prior in plans[..applied_count].iter().rev() {
                restore_standalone_plan(&root, prior);
            }
            return Err(RtError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "workspace_io_error",
                message,
            ));
        }
        results[plan.index] = Some(commit_applied(
            &plan.path,
            plan.upsert.then(|| hex_sha(&plan.content)),
        ));
    }

    let applied_paths: Vec<String> = plans.iter().map(|plan| plan.path.clone()).collect();
    let origin: Option<(String, Uuid)> =
        sqlx::query_as("SELECT origin_kind,origin_id FROM agent_threads WHERE id=$1")
            .bind(run.thread_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_error)?;
    if let Some((kind, session_id)) = origin
        && kind == "workspace_session"
    {
        for plan in &plans {
            let change = &request.changes[plan.index];
            let action = if change.action == proto::ChangeAction::Delete {
                "delete"
            } else if change.base_version.is_none() {
                "create"
            } else {
                "update"
            };
            sqlx::query(
                "INSERT INTO agent_workspace_changes(tenant_id,workspace_id,session_id,run_id,path,action,actor)
                 VALUES(current_tenant(),$1,$2,$3,$4,$5,'agent')",
            )
            .bind(workspace_id)
            .bind(session_id)
            .bind(run.id)
            .bind(&plan.path)
            .bind(action)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
        }
        let seq: i64 = sqlx::query_scalar(
            "UPDATE agent_threads SET event_seq=event_seq+1,updated_at=now()
             WHERE id=$1 RETURNING event_seq",
        )
        .bind(run.thread_id)
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?;
        sqlx::query(
            "INSERT INTO agent_runtime_events(tenant_id,thread_id,seq,run_id,type,payload)
             VALUES(current_tenant(),$1,$2,$3,'workspace.changed',$4)",
        )
        .bind(run.thread_id)
        .bind(seq)
        .bind(run.id)
        .bind(json!({"paths": applied_paths}))
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
        sqlx::query("UPDATE agent_workspace_sessions SET event_seq=$1 WHERE id=$2")
            .bind(seq)
            .bind(session_id)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
        sqlx::query("UPDATE agent_workspaces SET updated_at=now() WHERE id=$1")
            .bind(workspace_id)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
    }

    let response = proto::WorkspaceCommitResponse {
        protocol_version: proto::PROTOCOL_VERSION,
        commit_id: request.commit_id,
        applied: true,
        results: results.into_iter().flatten().collect(),
    };
    sqlx::query(
        "INSERT INTO agent_runtime_workspace_commits(tenant_id,run_id,commit_id,applied,request,response,tool_call_id)
         VALUES(current_tenant(),$1,$2,true,$3,$4,$5)",
    )
    .bind(run.id)
    .bind(request.commit_id)
    .bind(serde_json::to_value(request).unwrap_or(Value::Null))
    .bind(serde_json::to_value(&response).unwrap_or(Value::Null))
    .bind(&request.tool_call_id)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(response)
}

async fn workspace_commit_handler(
    State(app): State<App>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<proto::WorkspaceCommitRequest>,
) -> RtResult<Json<proto::WorkspaceCommitResponse>> {
    validate_version(request.protocol_version)?;
    let auth = token_auth(&app, &headers).await?;
    if auth.run_id != run_id {
        return Err(RtError::new(
            StatusCode::NOT_FOUND,
            "run_not_found",
            "Run 不存在",
        ));
    }
    if auth.attempt_no != request.attempt as i32 {
        return Err(conflict("attempt_stale", "attempt 不匹配"));
    }
    let mut tx = app.pool.begin().await.map_err(db_error)?;
    set_tenant(&mut tx, auth.tenant).await?;
    let run = load_run(&mut tx, run_id).await?;
    if run.attempt != auth.attempt_no {
        return Err(conflict("attempt_stale", "attempt 不匹配"));
    }

    let existing: Option<Value> = sqlx::query_scalar(
        "SELECT response FROM agent_runtime_workspace_commits WHERE run_id=$1 AND commit_id=$2",
    )
    .bind(run_id)
    .bind(request.commit_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    if let Some(response) = existing {
        let response: proto::WorkspaceCommitResponse =
            serde_json::from_value(response).map_err(|error| {
                RtError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    error.to_string(),
                )
            })?;
        tx.commit().await.map_err(db_error)?;
        return Ok(Json(response));
    }
    if run.status != "running" {
        return Err(conflict("run_terminal", "Run 已不在运行状态"));
    }
    if run.cancel_requested {
        return Err(conflict("run_cancelled", "运行已收到取消或撤权请求"));
    }
    if request.changes.is_empty() || request.changes.len() > 20 {
        return Err(bad("invalid_commit", "一次 commit 需要 1 到 20 个变更"));
    }
    let spec: proto::RunSpec = serde_json::from_value(run.spec.clone()).map_err(|error| {
        RtError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            format!("Run spec 无效：{error}"),
        )
    })?;
    let proto::EnvironmentBinding::WorkspaceSnapshot { snapshot_id, .. } = &spec.environment else {
        return Err(bad("workspace_unavailable", "该 Run 没有工作空间"));
    };
    if let Some(workspace_id) = standalone_workspace_id_from_snapshot(snapshot_id) {
        let response = commit_standalone_workspace(&mut tx, &run, &request, workspace_id).await?;
        tx.commit().await.map_err(db_error)?;
        return Ok(Json(response));
    }
    let root_id = Uuid::parse_str(snapshot_id)
        .map_err(|_| bad("workspace_unavailable", "工作空间快照不可提交"))?;
    let root: Option<(Uuid,)> =
        sqlx::query_as("SELECT project_id FROM workspace_roots WHERE id=$1 FOR UPDATE")
            .bind(root_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?;
    let Some((project_id,)) = root else {
        return Err(bad("workspace_unavailable", "工作空间根不存在"));
    };
    super::task_delegation::validate_workspace_write(&mut tx, run_id, root_id)
        .await
        .map_err(|error| conflict("delegation_invalidated", error))?;

    let mut seen = std::collections::HashSet::new();
    let mut plans: Vec<CommitPlan> = Vec::new();
    let mut results: Vec<proto::WorkspaceChangeResult> = Vec::new();
    let mut conflict_found = false;
    for change in &request.changes {
        let path = match workspace_relative(&change.path) {
            Ok(path) => path,
            Err(message) => {
                results.push(proto::WorkspaceChangeResult {
                    path: change.path.clone(),
                    status: proto::ChangeStatus::Rejected,
                    version: None,
                    current_version: None,
                    error_code: Some("invalid_path".into()),
                    error_message: Some(message),
                });
                conflict_found = true;
                continue;
            }
        };
        if !seen.insert(path.clone()) {
            return Err(bad("duplicate_path", "同一 commit 不能重复修改同一路径"));
        }
        if change.action == proto::ChangeAction::Upsert
            && change
                .content
                .as_ref()
                .is_none_or(|content| content.len() > 1024 * 1024)
        {
            return Err(bad("content_too_large", "文件内容为空或超过 1 MiB"));
        }
        let current: Option<(Uuid, String, Option<String>)> = sqlx::query_as(
            "SELECT e.id,e.kind,v.sha256 FROM workspace_entries e
             LEFT JOIN workspace_versions v ON v.id=e.current_version_id
             WHERE e.root_id=$1 AND e.path=$2 AND e.trashed_at IS NULL LIMIT 1",
        )
        .bind(root_id)
        .bind(&path)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?;
        let entry = current.as_ref().map(|(id, kind, version)| CurrentEntry {
            id: *id,
            kind: kind.clone(),
            version: version.clone(),
        });
        let is_file = entry.as_ref().is_some_and(|entry| entry.kind == "file");
        match change.action {
            proto::ChangeAction::Upsert => {
                let base = change.base_version.as_deref();
                let valid = if base.is_none() {
                    entry.is_none()
                } else {
                    is_file && entry.as_ref().and_then(|entry| entry.version.as_deref()) == base
                };
                if !valid {
                    results.push(commit_conflict(
                        &path,
                        entry.and_then(|entry| entry.version),
                        if base.is_none() {
                            "already_exists"
                        } else {
                            "version_conflict"
                        },
                        if base.is_none() {
                            "文件已存在"
                        } else {
                            "base_version 与当前版本不一致"
                        },
                    ));
                    conflict_found = true;
                    continue;
                }
                plans.push(CommitPlan::Upsert {
                    path,
                    entry: entry.filter(|_| is_file).map(|entry| entry.id),
                    content: change.content.clone().unwrap_or_default(),
                    content_type: change
                        .content_type
                        .clone()
                        .unwrap_or_else(|| "text/plain".into()),
                });
            }
            proto::ChangeAction::Delete => {
                let base = change.base_version.as_deref();
                let valid =
                    is_file && entry.as_ref().and_then(|entry| entry.version.as_deref()) == base;
                if !valid {
                    results.push(commit_conflict(
                        &path,
                        entry.and_then(|entry| entry.version),
                        "version_conflict",
                        "base_version 与当前版本不一致",
                    ));
                    conflict_found = true;
                    continue;
                }
                let Some(entry) = entry else { continue };
                plans.push(CommitPlan::Delete {
                    path,
                    entry: entry.id,
                });
            }
        }
    }

    if conflict_found {
        // All-or-nothing: every path is reported, none is written.
        for change in &request.changes {
            if !results.iter().any(|result| result.path == change.path) {
                results.push(proto::WorkspaceChangeResult {
                    path: change.path.clone(),
                    status: proto::ChangeStatus::Rejected,
                    version: None,
                    current_version: None,
                    error_code: Some("atomic_commit_failed".into()),
                    error_message: Some("同一 commit 的其它变更失败，本项未应用".into()),
                });
            }
        }
        let response = proto::WorkspaceCommitResponse {
            protocol_version: proto::PROTOCOL_VERSION,
            commit_id: request.commit_id,
            applied: false,
            results,
        };
        let response_value = serde_json::to_value(&response).unwrap_or(Value::Null);
        sqlx::query(
            "INSERT INTO agent_runtime_workspace_commits(tenant_id,run_id,commit_id,applied,request,response,tool_call_id)
             VALUES(current_tenant(),$1,$2,false,$3,$4,$5)",
        )
        .bind(run_id)
        .bind(request.commit_id)
        .bind(serde_json::to_value(&request).unwrap_or(Value::Null))
        .bind(&response_value)
        .bind(&request.tool_call_id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        return Ok(Json(response));
    }

    for plan in &plans {
        match plan {
            CommitPlan::Upsert {
                path,
                entry,
                content,
                content_type,
                ..
            } => {
                let entry_id = match entry {
                    Some(id) => *id,
                    None => {
                        let parent_path = path
                            .rsplit_once('/')
                            .map(|(parent, _)| parent)
                            .unwrap_or("");
                        let parent =
                            ensure_project_folder(&mut tx, root_id, project_id, parent_path)
                                .await
                                .map_err(|error| bad("workspace_unavailable", error))?;
                        let name = path.rsplit('/').next().unwrap_or(path).to_owned();
                        let new_id = Uuid::new_v4();
                        sqlx::query(
                            "INSERT INTO workspace_entries(id,tenant_id,project_id,root_id,parent_id,kind,name,path,
                               content_type,size,created_by_kind,created_by_id,created_by_name,
                               updated_by_kind,updated_by_id,updated_by_name)
                             VALUES($1,current_tenant(),$2,$3,$4,'file',$5,$6,$7,0,
                               'agent',NULL,'Agent 工作空间','agent',NULL,'Agent 工作空间')",
                        )
                        .bind(new_id)
                        .bind(project_id)
                        .bind(root_id)
                        .bind(parent)
                        .bind(&name)
                        .bind(path)
                        .bind(content_type)
                        .execute(&mut *tx)
                        .await
                        .map_err(db_error)?;
                        new_id
                    }
                };
                let version = add_project_version(
                    &mut tx,
                    root_id,
                    entry_id,
                    content_type,
                    content.as_bytes(),
                    run_id,
                )
                .await
                .map_err(|error| bad("workspace_unavailable", error))?;
                results.push(commit_applied(path, Some(version)));
            }
            CommitPlan::Delete { path, entry, .. } => {
                let group = Uuid::new_v4();
                let affected = sqlx::query(
                    "UPDATE workspace_entries SET trash_group=$1,trashed_at=now(),
                       trashed_by_kind='agent',trashed_by_id=NULL,trashed_by_name='Agent 工作空间',
                       original_parent_id=parent_id,original_path=path,
                       expires_at=now()+interval '30 days'
                     WHERE id=$2 AND root_id=$3 AND trashed_at IS NULL",
                )
                .bind(group)
                .bind(entry)
                .bind(root_id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?
                .rows_affected();
                if affected == 0 {
                    return Err(conflict("version_conflict", "文件已被修改，无法删除"));
                }
                results.push(commit_applied(path, None));
            }
        }
    }

    // Legacy Agent workspace UI reads agent_workspace_changes and listens
    // for the old `workspace.changed` event. Mirror accepted changes for
    // origin=workspace_session so existing screens refresh without changes.
    let applied_paths: Vec<String> = results
        .iter()
        .filter(|result| result.status == proto::ChangeStatus::Applied)
        .map(|result| result.path.clone())
        .collect();
    if !applied_paths.is_empty() {
        let origin: Option<(String, Uuid)> =
            sqlx::query_as("SELECT origin_kind,origin_id FROM agent_threads WHERE id=$1")
                .bind(run.thread_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?;
        if let Some((kind, session_id)) = origin
            && kind == "workspace_session"
        {
            let workspace_id: Option<Uuid> =
                sqlx::query_scalar("SELECT workspace_id FROM agent_workspace_sessions WHERE id=$1")
                    .bind(session_id)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db_error)?;
            if let Some(workspace_id) = workspace_id {
                for change in &request.changes {
                    if !results.iter().any(|result| {
                        result.path == change.path && result.status == proto::ChangeStatus::Applied
                    }) {
                        continue;
                    }
                    let action = if change.action == proto::ChangeAction::Delete {
                        "delete"
                    } else if change.base_version.is_none() {
                        "create"
                    } else {
                        "update"
                    };
                    sqlx::query(
                        "INSERT INTO agent_workspace_changes(tenant_id,workspace_id,session_id,run_id,path,action,actor)
                         VALUES(current_tenant(),$1,$2,$3,$4,$5,'agent')",
                    )
                    .bind(workspace_id)
                    .bind(session_id)
                    .bind(run_id)
                    .bind(&change.path)
                    .bind(action)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_error)?;
                }
                let seq: i64 = sqlx::query_scalar(
                    "UPDATE agent_threads SET event_seq=event_seq+1,updated_at=now()
                     WHERE id=$1 RETURNING event_seq",
                )
                .bind(run.thread_id)
                .fetch_one(&mut *tx)
                .await
                .map_err(db_error)?;
                sqlx::query(
                    "INSERT INTO agent_runtime_events(tenant_id,thread_id,seq,run_id,type,payload)
                     VALUES(current_tenant(),$1,$2,$3,'workspace.changed',$4)",
                )
                .bind(run.thread_id)
                .bind(seq)
                .bind(run_id)
                .bind(json!({"paths": applied_paths}))
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
                sqlx::query("UPDATE agent_workspace_sessions SET event_seq=$1 WHERE id=$2")
                    .bind(seq)
                    .bind(session_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_error)?;
            }
        }
    }
    let response = proto::WorkspaceCommitResponse {
        protocol_version: proto::PROTOCOL_VERSION,
        commit_id: request.commit_id,
        applied: true,
        results,
    };
    let response_value = serde_json::to_value(&response).unwrap_or(Value::Null);
    sqlx::query(
        "INSERT INTO agent_runtime_workspace_commits(tenant_id,run_id,commit_id,applied,request,response,tool_call_id)
         VALUES(current_tenant(),$1,$2,true,$3,$4,$5)",
    )
    .bind(run_id)
    .bind(request.commit_id)
    .bind(serde_json::to_value(&request).unwrap_or(Value::Null))
    .bind(&response_value)
    .bind(&request.tool_call_id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(Json(response))
}

async fn ensure_project_folder(
    tx: &mut Tx,
    root_id: Uuid,
    project_id: Uuid,
    parent_path: &str,
) -> std::result::Result<Uuid, String> {
    let mut parent: Uuid = sqlx::query_scalar(
        "SELECT id FROM workspace_entries
         WHERE root_id=$1 AND path='' AND kind='folder' AND is_root
         ORDER BY is_root DESC LIMIT 1",
    )
    .bind(root_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(|error| error.to_string())?;
    let mut prefix = String::new();
    for part in parent_path.split('/').filter(|part| !part.is_empty()) {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(part);
        let existing: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM workspace_entries
             WHERE root_id=$1 AND path=$2 AND kind='folder' AND trashed_at IS NULL LIMIT 1",
        )
        .bind(root_id)
        .bind(&prefix)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|error| error.to_string())?;
        if let Some(id) = existing {
            parent = id;
            continue;
        }
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO workspace_entries(id,tenant_id,project_id,root_id,parent_id,kind,name,path,
               content_type,size,created_by_kind,created_by_id,created_by_name,
               updated_by_kind,updated_by_id,updated_by_name)
             VALUES($1,current_tenant(),$2,$3,$4,'folder',$5,$6,'application/x-directory',0,
               'agent',NULL,'Agent 工作空间','agent',NULL,'Agent 工作空间')",
        )
        .bind(id)
        .bind(project_id)
        .bind(root_id)
        .bind(parent)
        .bind(part)
        .bind(&prefix)
        .execute(&mut **tx)
        .await
        .map_err(|error| error.to_string())?;
        parent = id;
    }
    Ok(parent)
}

#[allow(clippy::too_many_arguments)]
async fn add_project_version(
    tx: &mut Tx,
    root_id: Uuid,
    entry_id: Uuid,
    content_type: &str,
    bytes: &[u8],
    run_id: Uuid,
) -> std::result::Result<String, String> {
    let sha = hex_sha(bytes);
    let actor = super::workspace::ActorInfo {
        kind: "agent",
        id: None,
        name: "Agent 工作空间".into(),
        task_id: None,
        run_id: Some(run_id),
        note: "Agent 工作空间修改".into(),
    };
    super::workspace::add_file_version(tx, root_id, entry_id, content_type, bytes, &actor)
        .await
        .map_err(|e| e.message().to_owned())?;
    Ok(sha)
}

// ---- Platform tool gateway ------------------------------------------------

#[derive(Serialize, ToSchema, Clone, FromRow)]
pub(super) struct QuestionView {
    pub id: Uuid,
    pub run_id: Uuid,
    pub call_id: String,
    pub question: String,
    pub options: Value,
    pub status: String,
    pub answer: Option<String>,
    pub created_at: DateTime<Utc>,
    pub answered_at: Option<DateTime<Utc>>,
}

pub(super) const QUESTION_COLUMNS: &str =
    "id,run_id,call_id,question,options,status,answer,created_at,answered_at";

pub(super) async fn emit_question_event(
    tx: &mut Tx,
    question: &QuestionView,
) -> std::result::Result<(), sqlx::Error> {
    let origin: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT r.thread_id,t.origin_id FROM agent_runs r
         JOIN agent_threads t ON t.id=r.thread_id AND t.origin_kind='workspace_session'
         WHERE r.id=$1",
    )
    .bind(question.run_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((thread_id, session_id)) = origin else {
        return Ok(());
    };
    let seq: i64 = sqlx::query_scalar(
        "UPDATE agent_threads SET event_seq=event_seq+1,updated_at=now()
         WHERE id=$1 RETURNING event_seq",
    )
    .bind(thread_id)
    .fetch_one(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO agent_runtime_events(tenant_id,thread_id,seq,run_id,type,payload)
         VALUES(current_tenant(),$1,$2,$3,'question.updated',$4)",
    )
    .bind(thread_id)
    .bind(seq)
    .bind(question.run_id)
    .bind(serde_json::to_value(question).unwrap_or(Value::Null))
    .execute(&mut **tx)
    .await?;
    sqlx::query("UPDATE agent_workspace_sessions SET event_seq=$1 WHERE id=$2")
        .bind(seq)
        .bind(session_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

fn question_result(question: &QuestionView) -> String {
    json!({
        "ok": question.status != "cancelled",
        "question_id": question.id,
        "status": question.status,
        "answer": question.answer,
    })
    .to_string()
}

fn tool_failure_response(call_id: &str, code: &str, message: &str) -> proto::ToolCallResponse {
    proto::ToolCallResponse {
        protocol_version: proto::PROTOCOL_VERSION,
        call_id: call_id.to_owned(),
        success: false,
        content: json!({"ok": false, "code": code, "error": message}).to_string(),
        error_code: Some(code.to_owned()),
        error_message: Some(message.to_owned()),
    }
}

async fn runtime_initiator_can_use_tools(tx: &mut Tx, run: &RunRow) -> RtResult<bool> {
    let origin: Option<(String, Uuid)> =
        sqlx::query_as("SELECT origin_kind,origin_id FROM agent_threads WHERE id=$1")
            .bind(run.thread_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_error)?;
    let Some((kind, origin_id)) = origin else {
        return Ok(false);
    };
    if kind == "workspace_session" {
        let workspace_id: Option<Uuid> =
            sqlx::query_scalar("SELECT workspace_id FROM agent_workspace_sessions WHERE id=$1")
                .bind(origin_id)
                .fetch_optional(&mut **tx)
                .await
                .map_err(db_error)?;
        let Some(workspace_id) = workspace_id else {
            return Ok(false);
        };
        // Uses the same effective-role calculation as the Agent workspace
        // API (project role and explicit workspace role, whichever is lower).
        return Ok(
            super::agent_workspace::member_can_edit(tx, workspace_id, run.created_by)
                .await
                .unwrap_or(false),
        );
    }
    let active: bool = sqlx::query_scalar("SELECT active FROM memberships WHERE id=$1")
        .bind(run.created_by)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .unwrap_or(false);
    Ok(active)
}

type ExistingToolCall = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    i32,
    String,
);

async fn tool_calls(
    State(app): State<App>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<proto::ToolCallRequest>,
) -> RtResult<Json<proto::ToolCallResponse>> {
    validate_version(request.protocol_version)?;
    let auth = token_auth(&app, &headers).await?;
    if auth.run_id != run_id {
        return Err(RtError::new(
            StatusCode::NOT_FOUND,
            "run_not_found",
            "Run 不存在",
        ));
    }
    if auth.attempt_no != request.attempt as i32 {
        return Err(conflict("attempt_stale", "attempt 不匹配"));
    }
    let mut tx = app.pool.begin().await.map_err(db_error)?;
    set_tenant(&mut tx, auth.tenant).await?;
    let run = load_run(&mut tx, run_id).await?;
    if run.attempt != auth.attempt_no {
        return Err(conflict("attempt_stale", "attempt 不匹配"));
    }
    let request_hash = sha256_hex(&serde_json::to_string(&request.arguments).unwrap_or_default());
    let existing: Option<ExistingToolCall> = sqlx::query_as(
        "SELECT status,content,error_code,error_message,name,attempt_no,args_hash
         FROM tool_receipts WHERE run_id=$1 AND call_id=$2 FOR UPDATE",
    )
    .bind(run_id)
    .bind(&request.call_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let mut resume_existing = false;
    if let Some((status, content, error_code, error_message, name, attempt_no, args_hash)) =
        existing
    {
        if name != request.name || (!args_hash.is_empty() && args_hash != request_hash) {
            return Err(conflict(
                "tool_call_conflict",
                "相同 call_id 的工具调用名称或参数不一致",
            ));
        }
        match status.as_str() {
            "completed" => {
                tx.commit().await.map_err(db_error)?;
                return Ok(Json(proto::ToolCallResponse {
                    protocol_version: proto::PROTOCOL_VERSION,
                    call_id: request.call_id.clone(),
                    success: true,
                    content: content.unwrap_or_default(),
                    error_code: None,
                    error_message: None,
                }));
            }
            "failed" => {
                tx.commit().await.map_err(db_error)?;
                return Ok(Json(proto::ToolCallResponse {
                    protocol_version: proto::PROTOCOL_VERSION,
                    call_id: request.call_id.clone(),
                    success: false,
                    content: content.unwrap_or_default(),
                    error_code,
                    error_message,
                }));
            }
            "started" | "uncertain" => {
                if run.status != "running" {
                    return Err(conflict("run_terminal", "Run 已不在运行状态"));
                }
                let spec: proto::RunSpec =
                    serde_json::from_value(run.spec.clone()).map_err(|error| {
                        RtError::new(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "internal_error",
                            format!("Run spec 无效：{error}"),
                        )
                    })?;
                let Some(binding) = spec
                    .toolbox
                    .iter()
                    .find(|binding| binding.name == request.name)
                else {
                    tx.commit().await.map_err(db_error)?;
                    return Ok(Json(tool_failure_response(
                        &request.call_id,
                        "tool_not_allowed",
                        "工具不在该 Run 的 toolbox 中",
                    )));
                };
                if binding.location != proto::ToolLocation::Manager {
                    tx.commit().await.map_err(db_error)?;
                    return Ok(Json(tool_failure_response(
                        &request.call_id,
                        "tool_location_mismatch",
                        "该工具在容器内执行，不经过平台工具网关",
                    )));
                }
                let retryable = if status == "started" {
                    attempt_no == auth.attempt_no || binding.policy.read_only
                } else {
                    binding.policy.read_only
                };
                if !retryable {
                    return Err(conflict(
                        "tool_result_uncertain",
                        "该工具调用结果未知，不会自动重放",
                    ));
                }
                resume_existing = true;
            }
            _ => return Err(conflict("tool_call_in_progress", "工具调用正在执行")),
        }
    }
    if run.status != "running" {
        return Err(conflict("run_terminal", "Run 已不在运行状态"));
    }
    if run.cancel_requested {
        return Err(conflict("run_cancelled", "运行已收到取消或撤权请求"));
    }
    let spec: proto::RunSpec = serde_json::from_value(run.spec.clone()).map_err(|error| {
        RtError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            format!("Run spec 无效：{error}"),
        )
    })?;
    let Some(binding) = spec
        .toolbox
        .iter()
        .find(|binding| binding.name == request.name)
    else {
        tx.commit().await.map_err(db_error)?;
        return Ok(Json(tool_failure_response(
            &request.call_id,
            "tool_not_allowed",
            "工具不在该 Run 的 toolbox 中",
        )));
    };
    if binding.location != proto::ToolLocation::Manager {
        tx.commit().await.map_err(db_error)?;
        return Ok(Json(tool_failure_response(
            &request.call_id,
            "tool_location_mismatch",
            "该工具在容器内执行，不经过平台工具网关",
        )));
    }
    if !runtime_initiator_can_use_tools(&mut tx, &run).await? {
        tx.commit().await.map_err(db_error)?;
        return Ok(Json(tool_failure_response(
            &request.call_id,
            "permission_revoked",
            "发起人已失去使用该工具的运行权限",
        )));
    }
    if let Some(descriptor) = tool_descriptor_for(&request.name)
        && let Err(error) =
            super::agent::validate_structured(&descriptor.parameters, &request.arguments)
    {
        tx.commit().await.map_err(db_error)?;
        return Ok(Json(tool_failure_response(
            &request.call_id,
            "invalid_arguments",
            &format!("工具参数不符合 schema：{error}"),
        )));
    }
    if resume_existing {
        sqlx::query(
            "UPDATE tool_receipts SET status='started',attempt_no=$2,step_no=$3,
               arguments=$4,args_hash=$5,content=NULL,error_code=NULL,error_message=NULL,updated_at=now()
             WHERE run_id=$1 AND call_id=$6",
        )
        .bind(run_id)
        .bind(auth.attempt_no)
        .bind(request.step_no as i32)
        .bind(&request.arguments)
        .bind(&request_hash)
        .bind(&request.call_id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    } else {
        let inserted = sqlx::query(
            "INSERT INTO tool_receipts(tenant_id,run_id,call_id,step_no,attempt_no,
               name,arguments,args_hash,status)
             VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,'started')
             ON CONFLICT (run_id,call_id) DO NOTHING",
        )
        .bind(run_id)
        .bind(&request.call_id)
        .bind(request.step_no as i32)
        .bind(auth.attempt_no)
        .bind(&request.name)
        .bind(&request.arguments)
        .bind(&request_hash)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?
        .rows_affected();
        if inserted == 0 {
            return Err(conflict("tool_call_in_progress", "工具调用正在执行"));
        }
    }

    let outcome = execute_platform_tool(
        &mut tx,
        &run,
        &request.call_id,
        &request.name,
        &request.arguments,
        app.git_root(),
    )
    .await;
    let response = match outcome {
        Ok(content) => {
            sqlx::query(
                "UPDATE tool_receipts SET status='completed',content=$3,
                   error_code=NULL,error_message=NULL,updated_at=now()
                 WHERE run_id=$1 AND call_id=$2",
            )
            .bind(run_id)
            .bind(&request.call_id)
            .bind(&content)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
            proto::ToolCallResponse {
                protocol_version: proto::PROTOCOL_VERSION,
                call_id: request.call_id.clone(),
                success: true,
                content,
                error_code: None,
                error_message: None,
            }
        }
        Err((code, message)) => {
            let content = json!({"ok": false, "code": &code, "error": &message}).to_string();
            sqlx::query(
                "UPDATE tool_receipts SET status='failed',content=$3,
                   error_code=$4,error_message=$5,updated_at=now()
                 WHERE run_id=$1 AND call_id=$2",
            )
            .bind(run_id)
            .bind(&request.call_id)
            .bind(&content)
            .bind(&code)
            .bind(&message)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
            proto::ToolCallResponse {
                protocol_version: proto::PROTOCOL_VERSION,
                call_id: request.call_id.clone(),
                success: false,
                content,
                error_code: Some(code),
                error_message: Some(message),
            }
        }
    };
    tx.commit().await.map_err(db_error)?;
    Ok(Json(response))
}

/// Creates (or reuses) the `workflow_task` thread for a workflow agent node,
/// appends its frozen input message, and queues one one-shot runtime run.
/// The task remains pending while the runtime executes MCP tools. Terminal
/// runs are reconciled by the normal worker resume loop.
pub(crate) async fn create_workflow_run(
    tx: &mut Tx,
    task_id: Uuid,
    title: &str,
    created_by: Uuid,
    input_text: &str,
    spec: &proto::RunSpec,
    input_versions: &Value,
) -> std::result::Result<Uuid, sqlx::Error> {
    create_origin_run(
        tx,
        "workflow_task",
        task_id,
        title,
        created_by,
        input_text,
        spec,
        input_versions,
    )
    .await
}

pub(crate) async fn create_task_delegation_run(
    tx: &mut Tx,
    delegation_id: Uuid,
    title: &str,
    created_by: Uuid,
    input_text: &str,
    spec: &proto::RunSpec,
    input_versions: &Value,
) -> std::result::Result<Uuid, sqlx::Error> {
    create_origin_run(
        tx,
        "task_delegation",
        delegation_id,
        title,
        created_by,
        input_text,
        spec,
        input_versions,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn create_origin_run(
    tx: &mut Tx,
    origin_kind: &str,
    origin_id: Uuid,
    title: &str,
    created_by: Uuid,
    input_text: &str,
    spec: &proto::RunSpec,
    input_versions: &Value,
) -> std::result::Result<Uuid, sqlx::Error> {
    let thread_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM agent_threads
         WHERE origin_kind=$1 AND origin_id=$2",
    )
    .bind(origin_kind)
    .bind(origin_id)
    .fetch_optional(&mut **tx)
    .await?;
    let thread_id = match thread_id {
        Some(id) => id,
        None => {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO agent_threads(id,tenant_id,origin_kind,origin_id,title,created_by)
                 VALUES($1,current_tenant(),$2,$3,$4,$5)",
            )
            .bind(id)
            .bind(origin_kind)
            .bind(origin_id)
            .bind(title)
            .bind(created_by)
            .execute(&mut **tx)
            .await?;
            id
        }
    };
    let seq: i64 = sqlx::query_scalar(
        "UPDATE agent_threads SET message_seq=message_seq+1,updated_at=now()
         WHERE id=$1 RETURNING message_seq",
    )
    .bind(thread_id)
    .fetch_one(&mut **tx)
    .await?;
    let message_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO agent_runtime_messages(id,tenant_id,thread_id,seq,role,content,status,created_at)
         VALUES($1,current_tenant(),$2,$3,'user',$4,'complete',now())",
    )
    .bind(message_id)
    .bind(thread_id)
    .bind(seq)
    .bind(input_text)
    .execute(&mut **tx)
    .await?;
    enqueue(tx, thread_id, message_id, created_by, spec, input_versions).await
}

pub(super) async fn enqueue(
    tx: &mut Tx,
    thread_id: Uuid,
    message_id: Uuid,
    created_by: Uuid,
    spec: &proto::RunSpec,
    input_versions: &Value,
) -> std::result::Result<Uuid, sqlx::Error> {
    let run_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO agent_runs(id,tenant_id,thread_id,trigger_message_id,spec,spec_hash,
           status,attempt,created_by,input_versions)
         VALUES($1,current_tenant(),$2,$3,$4,'','queued',0,$5,$6)",
    )
    .bind(run_id)
    .bind(thread_id)
    .bind(message_id)
    .bind(serde_json::to_value(spec).map_err(|e| sqlx::Error::Protocol(e.to_string()))?)
    .bind(created_by)
    .bind(input_versions)
    .execute(&mut **tx)
    .await?;
    Ok(run_id)
}

// ---- Read-only platform tools ---------------------------------------------

async fn run_project_id(tx: &mut Tx, run: &RunRow) -> RtResult<Option<Uuid>> {
    project_id_for_thread(tx, run.thread_id).await
}

async fn project_id_for_thread(tx: &mut Tx, thread_id: Uuid) -> RtResult<Option<Uuid>> {
    let origin: Option<(String, Uuid)> =
        sqlx::query_as("SELECT origin_kind,origin_id FROM agent_threads WHERE id=$1")
            .bind(thread_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_error)?;
    let Some((kind, origin_id)) = origin else {
        return Ok(None);
    };
    match kind.as_str() {
        "workflow_task" => Ok(
            sqlx::query_scalar("SELECT project_id FROM tasks WHERE id=$1")
                .bind(origin_id)
                .fetch_optional(&mut **tx)
                .await
                .map_err(db_error)?,
        ),
        "task_delegation" => Ok(sqlx::query_scalar(
            "SELECT project_id FROM task_delegations WHERE id=$1",
        )
        .bind(origin_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?),
        "workspace_session" => Ok(sqlx::query_scalar(
            "SELECT wr.project_id
             FROM agent_workspace_sessions s
             JOIN agent_workspaces w ON w.id=s.workspace_id
             JOIN workspace_roots wr ON wr.id=w.project_workspace_root_id
             WHERE s.id=$1",
        )
        .bind(origin_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?),
        _ => Ok(None),
    }
}

async fn execute_platform_tool(
    tx: &mut Tx,
    run: &RunRow,
    call_id: &str,
    name: &str,
    args: &Value,
    git_root: &std::path::Path,
) -> std::result::Result<String, (String, String)> {
    let db = |error: sqlx::Error| ("tool_failed".into(), error.to_string());
    if name == "ask_user" {
        let question = args
            .get("question")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let options = args.get("options").cloned().unwrap_or_else(|| json!([]));
        let inserted: Option<QuestionView> = sqlx::query_as(&format!(
            "INSERT INTO agent_runtime_questions(tenant_id,run_id,call_id,question,options)
             VALUES(current_tenant(),$1,$2,$3,$4)
             ON CONFLICT(run_id,call_id) DO NOTHING RETURNING {QUESTION_COLUMNS}"
        ))
        .bind(run.id)
        .bind(call_id)
        .bind(question)
        .bind(options)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db)?;
        if let Some(question) = &inserted {
            emit_question_event(tx, question).await.map_err(db)?;
        }
        let question = match inserted {
            Some(question) => question,
            None => sqlx::query_as(&format!(
                "SELECT {QUESTION_COLUMNS} FROM agent_runtime_questions WHERE run_id=$1 AND call_id=$2"
            ))
            .bind(run.id)
            .bind(call_id)
            .fetch_one(&mut **tx)
            .await
            .map_err(db)?,
        };
        return Ok(question_result(&question));
    }
    if name == "get_answer" {
        let question_id = args
            .get("question_id")
            .and_then(Value::as_str)
            .and_then(|value| Uuid::parse_str(value).ok())
            .ok_or_else(|| ("invalid_arguments".into(), "question_id 无效".into()))?;
        let question: Option<QuestionView> = sqlx::query_as(&format!(
            "SELECT {QUESTION_COLUMNS} FROM agent_runtime_questions WHERE run_id=$1 AND id=$2"
        ))
        .bind(run.id)
        .bind(question_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db)?;
        return question
            .map(|question| question_result(&question))
            .ok_or_else(|| {
                (
                    "question_not_found".into(),
                    "问题不存在或不属于当前 Run".into(),
                )
            });
    }
    let input_versions: Value =
        sqlx::query_scalar("SELECT input_versions FROM agent_runs WHERE id=$1")
            .bind(run.id)
            .fetch_one(&mut **tx)
            .await
            .map_err(|error| ("tool_failed".into(), error.to_string()))?;
    let allowed_repository_ids = input_versions
        .get("repository_grants")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|grant| grant.get("repository_id"))
        .filter_map(Value::as_str)
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    let allowed_knowledge_base_ids = input_versions
        .get("knowledge_base_ids")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    let context = super::tool_service::ToolContext {
        membership_id: run.created_by,
        project_id: run_project_id(tx, run).await.unwrap_or(None),
        runtime_run_id: Some(run.id),
        allowed_repository_ids,
        allowed_knowledge_base_ids,
        ..Default::default()
    };
    match name {
        "echo" => Ok(json!({"ok": true, "echo": args}).to_string()),
        _ if super::tool_service::is_mcp_tool(name) => {
            super::tool_service::execute(tx, &context, name, args, git_root)
                .await
                .map(|output| output.content)
        }
        _ => Err((
            "tool_unavailable".into(),
            "该平台工具尚未接入本管理器".into(),
        )),
    }
}
