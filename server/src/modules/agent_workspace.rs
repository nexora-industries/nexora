use super::*;
use axum::{
    extract::{DefaultBodyLimit, Multipart, Path as AxumPath, Query},
    http::HeaderMap,
    response::sse::{Event as SseEvent, KeepAlive, Sse},
};
use chrono::{DateTime, Utc};
use futures_util::{Stream, stream::unfold};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    convert::Infallible,
    fs,
    path::{Path as FsPath, PathBuf},
    time::Duration,
};
use utoipa_axum::router::UtoipaMethodRouterExt;

const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_ATTACHMENT_BYTES: usize = 20 * 1024 * 1024;
const MAX_ATTACHMENTS: usize = 5;
const ATTACHMENT_PREFIX: &str = ".nexora/uploads/";

#[derive(sqlx::FromRow)]
struct ChatBindingScope {
    status: String,
    current_revision: i32,
    scope_kind: String,
    personal_member_id: Option<Uuid>,
    project_id: Option<Uuid>,
}

#[derive(sqlx::FromRow)]
struct ChatBindingRevision {
    agent_id: Uuid,
    agent_version: i32,
    purposes: Vec<String>,
    audience: Value,
    revoked_at: Option<DateTime<Utc>>,
    spec: Value,
}

struct ChatBinding {
    binding_id: Uuid,
    binding_revision: i32,
    agent_id: Uuid,
    agent_version: i32,
    def: super::agent::AgentDef,
    effective: Vec<String>,
    scenario: String,
    project_id: Option<Uuid>,
}

/// 加载并校验用于对话的智能体授权修订：授权 active、修订未撤销、开放 chat、
/// 调用者在 audience 内、同一租户范围内可读。返回该修订的已发布定义。
async fn load_chat_binding(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    binding_id: Uuid,
    revision: Option<i32>,
    purpose: &str,
) -> Result<ChatBinding> {
    let binding: Option<ChatBindingScope> = sqlx::query_as(
        "SELECT status,current_revision,scope_kind,personal_member_id,project_id
         FROM agent_bindings WHERE id=$1 AND tenant_id=current_tenant()",
    )
    .bind(binding_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(ChatBindingScope {
        status,
        current_revision,
        scope_kind,
        personal_member_id: personal,
        project_id: project,
    }) = binding
    else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "智能体授权不存在",
        ));
    };
    if status != "active" {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "agent_binding_unavailable",
            "该智能体授权已暂停或撤销",
            json!({"blockers":[{"code":format!("binding_{status}"),"remedy":"resume_binding"}],
                   "binding_id":binding_id}),
        ));
    }
    let revision = revision.unwrap_or(current_revision);
    if revision <= 0 {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "agent_binding_unavailable",
            "该授权尚未配置版本",
            json!({"blockers":[{"code":"binding_not_configured"}],"binding_id":binding_id}),
        ));
    }
    let role = match scope_kind.as_str() {
        "project" => {
            let project = project.ok_or_else(not_found)?;
            let loaded = super::project::load(tx, member, admin, project)
                .await?
                .ok_or_else(not_found)?;
            loaded.role
        }
        "personal" => {
            if personal != Some(member) && !admin {
                return Err(not_found());
            }
            String::new()
        }
        "tenant" => {
            if !admin {
                return Err(Error::new(
                    StatusCode::FORBIDDEN,
                    "forbidden",
                    "当前账号没有此权限",
                ));
            }
            String::new()
        }
        _ => return Err(invalid("测试授权不能用于正式会话")),
    };
    let row: Option<ChatBindingRevision> = sqlx::query_as(
        "SELECT r.agent_id,r.agent_version,r.purposes,r.audience,r.revoked_at,v.spec
         FROM agent_binding_revisions r
         JOIN agent_versions v ON v.tenant_id=r.tenant_id AND v.agent_id=r.agent_id
           AND v.version=r.agent_version
         WHERE r.binding_id=$1 AND r.revision=$2",
    )
    .bind(binding_id)
    .bind(revision)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(ChatBindingRevision {
        agent_id,
        agent_version,
        purposes,
        audience,
        revoked_at,
        spec,
    }) = row
    else {
        return Err(invalid("授权修订不存在"));
    };
    if revoked_at.is_some() {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "permission_revoked",
            "该授权修订已撤销",
        ));
    }
    if !purposes.iter().any(|value| value == purpose) {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "agent_binding_unavailable",
            "该授权未开放所需使用场景",
            json!({"blockers":[{"code":"purpose_not_allowed","remedy":"enable_purpose"}],
                   "binding_id":binding_id,"binding_revision":revision,"purpose":purpose}),
        ));
    }
    if !super::agent_access::audience_allows(&audience, &role, member) {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "当前成员不在该授权允许调用的范围内",
        ));
    }
    let def: super::agent::AgentDef =
        serde_json::from_value(spec).map_err(|_| invalid("智能体版本定义无法解析"))?;
    let (effective, _) =
        super::agent_access::binding_revision_effective(tx, binding_id, revision, "chat").await?;
    Ok(ChatBinding {
        binding_id,
        binding_revision: revision,
        agent_id,
        agent_version,
        def,
        effective,
        scenario: purpose.to_owned(),
        project_id: project,
    })
}

async fn session_chat_binding(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    session_id: Uuid,
) -> Result<ChatBinding> {
    let row: Option<(Option<Uuid>, Option<i32>, bool)> = sqlx::query_as(
        "SELECT s.binding_id,s.binding_revision,
                EXISTS(SELECT 1 FROM record_html_edit_sessions b
                  WHERE b.session_id=s.id AND b.status='active')
         FROM agent_workspace_sessions s WHERE s.id=$1",
    )
    .bind(session_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((Some(binding_id), revision, field_edit)) = row else {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "agent_binding_required",
            "该会话尚未绑定智能体授权，请从「我的助手」选择智能体重新开始会话",
            json!({"blockers":[{"code":"session_binding_missing","remedy":"choose_agent"}]}),
        ));
    };
    let purpose = if field_edit { "field_edit" } else { "chat" };
    load_chat_binding(tx, member, admin, binding_id, revision, purpose).await
}

/// 会话新建 Run 时写入统一运行主表的身份/版本/授权绑定与本次有效范围。
async fn mark_chat_run_bound(tx: &mut Tx, run_id: Uuid, binding: &ChatBinding) -> Result<()> {
    let effective_scope = json!({
        "scenario": binding.scenario,
        "binding_id": binding.binding_id,
        "binding_revision": binding.binding_revision,
        "agent_id": binding.agent_id,
        "agent_version": binding.agent_version,
        "effective": binding.effective,
    });
    sqlx::query(
        "UPDATE agent_runs SET scenario=$6,agent_id=$2,agent_version=$3,
           binding_id=$4,binding_revision=$5,effective_scope=$7,
           project_id=COALESCE(project_id,$8) WHERE id=$1",
    )
    .bind(run_id)
    .bind(binding.agent_id)
    .bind(binding.agent_version)
    .bind(binding.binding_id)
    .bind(binding.binding_revision)
    .bind(&binding.scenario)
    .bind(&effective_scope)
    .bind(binding.project_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(crate) fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(workspace_options))
        .routes(routes!(workspace_resolve))
        .routes(routes!(workspaces_list, workspace_create))
        .routes(routes!(
            workspace_detail,
            workspace_update,
            workspace_delete
        ))
        .routes(routes!(workspace_tree))
        .routes(
            routes!(attachment_upload)
                .layer(DefaultBodyLimit::max(MAX_ATTACHMENT_BYTES + 1024 * 1024)),
        )
        .routes(routes!(file_read, file_save))
        .routes(routes!(changes_list))
        .routes(routes!(sessions_list, session_create))
        .routes(routes!(session_detail, session_update, session_delete))
        .routes(routes!(message_send))
        .routes(routes!(input_steer))
        .routes(routes!(input_cancel))
        .routes(routes!(input_queue_resume))
        .routes(routes!(question_answer))
        .routes(routes!(session_stream))
        .routes(routes!(run_cancel))
        .routes(routes!(run_resume))
        .routes(routes!(run_tasks))
        .routes(routes!(run_task_stop))
        .routes(routes!(directories_list, directory_create))
        .routes(routes!(members_list, member_upsert))
        .routes(routes!(member_delete))
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn invalid(message: &'static str) -> Error {
    Error::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_input", message)
}

fn forbidden() -> Error {
    Error::new(StatusCode::FORBIDDEN, "forbidden", "当前账号没有此权限")
}

fn not_found() -> Error {
    Error::new(StatusCode::NOT_FOUND, "not_found", "对象不存在或无权访问")
}

fn unavailable() -> Error {
    Error::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "workspace_unavailable",
        "工作空间目录当前不可用",
    )
}

async fn require_agent_access(a: Auth) -> Result<Auth> {
    if a.permissions
        .iter()
        .any(|permission| permission == "agent-workspaces" || permission == "projects")
    {
        Ok(a)
    } else {
        a.require("agent-workspaces").await
    }
}

fn rank(role: &str) -> u8 {
    match role {
        "admin" => 3,
        "editor" => 2,
        "viewer" => 1,
        _ => 0,
    }
}

fn clean_name(value: &str, message: &'static str) -> Result<String> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 80 {
        return Err(invalid(message));
    }
    Ok(value.to_owned())
}

#[derive(Serialize, ToSchema, Clone, FromRow)]
pub(super) struct RunView {
    pub id: Uuid,
    pub session_id: Uuid,
    pub status: String,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema, Clone)]
pub(super) struct SessionView {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub title: String,
    pub model_id: Option<Uuid>,
    pub model_name: Option<String>,
    pub created_by: Uuid,
    pub created_by_name: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_activity_at: DateTime<Utc>,
    pub active_run: Option<RunView>,
    pub event_seq: i64,
    pub message_seq: i64,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub(super) struct ToolCallView {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Serialize, ToSchema, Clone)]
pub(super) struct MessageView {
    pub id: Uuid,
    pub seq: i64,
    pub role: String,
    pub content: String,
    pub status: String,
    pub tool_calls: Vec<ToolCallView>,
    pub tool_call_id: Option<String>,
    pub name: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(FromRow)]
pub(super) struct MessageRow {
    pub id: Uuid,
    pub seq: i64,
    pub role: String,
    pub content: String,
    pub status: String,
    pub tool_calls: sqlx::types::Json<Vec<ToolCallView>>,
    pub tool_call_id: Option<String>,
    pub name: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl From<MessageRow> for MessageView {
    fn from(row: MessageRow) -> Self {
        Self {
            id: row.id,
            seq: row.seq,
            role: row.role,
            content: row.content,
            status: row.status,
            tool_calls: row.tool_calls.0,
            tool_call_id: row.tool_call_id,
            name: row.name,
            created_at: row.created_at,
        }
    }
}

#[derive(Serialize, ToSchema)]
struct WorkspaceView {
    id: Uuid,
    name: String,
    source_kind: String,
    source_label: String,
    role: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Clone, sqlx::FromRow)]
struct WorkspaceRow {
    id: Uuid,
    name: String,
    source_kind: String,
    source_label: String,
    root_path: String,
    project_workspace_root_id: Option<Uuid>,
    workspace_key: Option<String>,
    #[allow(dead_code)]
    owner_membership_id: Option<Uuid>,
    status: String,
    #[allow(dead_code)]
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl WorkspaceRow {
    fn view(&self, role: String) -> WorkspaceView {
        WorkspaceView {
            id: self.id,
            name: self.name.clone(),
            source_kind: self.source_kind.clone(),
            source_label: self.source_label.clone(),
            role,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}

#[derive(Serialize, ToSchema)]
struct DirectoryHint {
    input: String,
    suggested_name: String,
}

#[derive(Serialize, ToSchema)]
struct ResolveView {
    kind: String,
    workspace: Option<WorkspaceView>,
    directory: Option<DirectoryHint>,
}

#[derive(Deserialize, ToSchema)]
struct ResolveInput {
    input: String,
}

#[derive(Deserialize, ToSchema)]
struct WorkspaceInput {
    name: String,
    #[serde(default)]
    directory: Option<String>,
}

#[derive(Deserialize, ToSchema)]
struct WorkspacePatch {
    name: Option<String>,
}

#[derive(Deserialize, ToSchema)]
struct SessionInput {
    #[serde(default)]
    title: Option<String>,
    /// 预置版本未固定模型时可选；其他版本以定义里的 model_id 为准。
    #[serde(default)]
    model_id: Option<Uuid>,
    /// 必填：会话固定这一个智能体授权修订与版本。
    binding_id: Uuid,
}

#[derive(Deserialize, ToSchema)]
struct SessionPatch {
    title: Option<String>,
}

#[derive(Deserialize, ToSchema)]
struct MessageInput {
    content: String,
    #[serde(default)]
    attachment_paths: Vec<String>,
    #[serde(default)]
    client_id: Option<String>,
    #[serde(default)]
    delivery: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct Created {
    id: Uuid,
}

#[derive(Serialize, ToSchema)]
struct ModelOption {
    id: Uuid,
    name: String,
    identifier: String,
    provider_name: String,
    kind: String,
    capabilities: Value,
}

#[derive(Serialize, ToSchema)]
struct OptionsView {
    models: Vec<ModelOption>,
    directory_roots: Vec<String>,
    can_manage_directories: bool,
}

#[derive(Serialize, ToSchema, FromRow)]
struct DirectoryRootView {
    id: Uuid,
    alias: String,
    created_at: DateTime<Utc>,
}

#[derive(FromRow)]
struct DirectoryRootRow {
    #[allow(dead_code)]
    id: Uuid,
    alias: String,
    root_path: String,
    #[allow(dead_code)]
    created_at: DateTime<Utc>,
}

#[derive(Deserialize, ToSchema)]
struct DirectoryRootInput {
    alias: String,
    root_path: String,
}

#[derive(Clone, FromRow)]
struct SessionRow {
    id: Uuid,
    workspace_id: Uuid,
    title: String,
    model_id: Option<Uuid>,
    model_name: Option<String>,
    created_by: Uuid,
    created_by_name: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    last_activity_at: DateTime<Utc>,
    event_seq: i64,
    message_seq: i64,
}

const SESSION_SELECT: &str = "SELECT s.id,s.workspace_id,s.title,s.model_id,m.name model_name,
  s.created_by,c.name created_by_name,s.created_at,s.updated_at,s.last_activity_at,
  s.event_seq,s.message_seq
  FROM agent_workspace_sessions s
  JOIN memberships c ON c.id=s.created_by
  LEFT JOIN models m ON m.id=s.model_id";

#[derive(FromRow)]
struct RunRow {
    id: Uuid,
    session_id: Uuid,
    status: String,
    error: Option<String>,
    created_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
}

impl From<RunRow> for RunView {
    fn from(row: RunRow) -> Self {
        Self {
            id: row.id,
            session_id: row.session_id,
            status: row.status,
            error: row.error,
            created_at: row.created_at,
            started_at: row.started_at,
            finished_at: row.finished_at,
        }
    }
}

async fn role_for(tx: &mut Tx, workspace_id: Uuid, member: Uuid) -> Result<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT role FROM agent_workspace_members WHERE workspace_id=$1 AND membership_id=$2",
    )
    .bind(workspace_id)
    .bind(member)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn workspace_row(tx: &mut Tx, workspace_id: Uuid) -> Result<Option<WorkspaceRow>> {
    Ok(sqlx::query_as(
        "SELECT id,name,source_kind,source_label,root_path,project_workspace_root_id,
                workspace_key,owner_membership_id,status,created_by,created_at,updated_at
         FROM agent_workspaces WHERE id=$1",
    )
    .bind(workspace_id)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn accessible_workspace(
    tx: &mut Tx,
    workspace_id: Uuid,
    member: Uuid,
    minimum: &str,
) -> Result<(WorkspaceRow, String)> {
    let row = workspace_row(tx, workspace_id)
        .await?
        .ok_or_else(not_found)?;
    let (role, project_archived) = effective_role(tx, &row, member)
        .await?
        .ok_or_else(not_found)?;
    if rank(&role) < rank(minimum) {
        return Err(forbidden());
    }
    if (row.status != "active" || project_archived) && minimum != "viewer" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "workspace_archived",
            "工作空间已归档",
        ));
    }
    Ok((row, role))
}

pub(super) async fn member_can_edit(tx: &mut Tx, workspace_id: Uuid, member: Uuid) -> Result<bool> {
    let Some(row) = workspace_row(tx, workspace_id).await? else {
        return Ok(false);
    };
    Ok(effective_role(tx, &row, member)
        .await?
        .is_some_and(|(role, archived)| !archived && rank(&role) >= 2))
}

async fn workspace_view_for(
    tx: &mut Tx,
    workspace_id: Uuid,
    member: Uuid,
) -> Result<WorkspaceView> {
    let row = workspace_row(tx, workspace_id)
        .await?
        .ok_or_else(not_found)?;
    let (role, _) = effective_role(tx, &row, member)
        .await?
        .ok_or_else(not_found)?;
    Ok(row.view(role))
}

async fn try_workspace_view_for(
    tx: &mut Tx,
    workspace_id: Uuid,
    member: Uuid,
) -> Result<Option<WorkspaceView>> {
    let Some(row) = workspace_row(tx, workspace_id).await? else {
        return Ok(None);
    };
    let Some((role, _)) = effective_role(tx, &row, member).await? else {
        return Ok(None);
    };
    Ok(Some(row.view(role)))
}

async fn ensure_user_default_workspace(
    tx: &mut Tx,
    workspace_root: &FsPath,
    tenant: Uuid,
    member: Uuid,
) -> Result<WorkspaceView> {
    // Serialise only first-time resolution for this member. The second lookup
    // after the lock also handles two browser tabs opening at the same time.
    let locked: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM memberships WHERE id=$1 AND active FOR UPDATE")
            .bind(member)
            .fetch_optional(&mut **tx)
            .await?;
    if locked.is_none() {
        return Err(not_found());
    }
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM agent_workspaces
         WHERE owner_membership_id=$1 AND workspace_key='default'
           AND project_workspace_root_id IS NULL",
    )
    .bind(member)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(id) = existing {
        return try_workspace_view_for(tx, id, member)
            .await?
            .ok_or_else(not_found);
    }

    let id = Uuid::new_v4();
    let relative = super::workspace_storage::user_default_relative(tenant, member);
    let root = super::workspace_storage::ensure_relative(workspace_root, &relative)
        .map_err(|_| unavailable())?;
    sqlx::query(
        "INSERT INTO workspace_roots(
           id,tenant_id,project_id,kind,owner_kind,owner_membership_id,relative_path)
         VALUES($1,current_tenant(),NULL,'user_default','user',$2,$3)",
    )
    .bind(id)
    .bind(member)
    .bind(&relative)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO agent_workspaces(
           id,tenant_id,name,source_kind,root_path,source_label,created_by,
           workspace_key,owner_membership_id,workspace_root_id)
         VALUES($1,current_tenant(),'默认工作空间','managed',$2,'用户默认工作空间',$3,
                'default',$3,$1)",
    )
    .bind(id)
    .bind(root.to_string_lossy().to_string())
    .bind(member)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO agent_workspace_members(tenant_id,workspace_id,membership_id,role,created_by)
         VALUES(current_tenant(),$1,$2,'admin',$2)",
    )
    .bind(id)
    .bind(member)
    .execute(&mut **tx)
    .await?;
    workspace_view_for(tx, id, member).await
}

async fn ensure_project_default_workspace(
    tx: &mut Tx,
    project_id: Uuid,
    member: Uuid,
    actor_name: &str,
) -> Result<Option<WorkspaceView>> {
    let Some(root_id) =
        super::workspace::ensure_user_agent_root(tx, project_id, member, actor_name).await?
    else {
        return Ok(None);
    };
    ensure_project_workspace_for_root(tx, root_id, member, actor_name).await
}

async fn ensure_project_workspace_for_root(
    tx: &mut Tx,
    root_id: Uuid,
    member: Uuid,
    actor_name: &str,
) -> Result<Option<WorkspaceView>> {
    let project_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT project_id FROM workspace_roots
         WHERE id=$1 AND owner_kind='user' AND owner_membership_id=$2 AND active",
    )
    .bind(root_id)
    .bind(member)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(project_id) = project_id else {
        return Ok(None);
    };
    let Some(ensured_root) =
        super::workspace::ensure_user_agent_root(tx, project_id, member, actor_name).await?
    else {
        return Ok(None);
    };
    if ensured_root != root_id {
        return Ok(None);
    }
    let project_name: String = sqlx::query_scalar("SELECT name FROM projects WHERE id=$1")
        .bind(project_id)
        .fetch_optional(&mut **tx)
        .await?
        .unwrap_or_default();
    let name = format!("{project_name} · 我的工作空间");
    let source_label = format!("项目：{project_name}");
    let relative: String = sqlx::query_scalar(
        "SELECT relative_path FROM workspace_roots WHERE id=$1 AND kind='user_project'",
    )
    .bind(root_id)
    .fetch_one(&mut **tx)
    .await?;
    let root =
        super::workspace_storage::ensure_relative(&super::workspace_storage::root_dir(), &relative)
            .map_err(|_| unavailable())?;
    sqlx::query(
        "INSERT INTO agent_workspaces(
           id,tenant_id,name,source_kind,root_path,source_label,created_by,
           project_workspace_root_id,workspace_key,owner_membership_id,workspace_root_id)
         VALUES($1,current_tenant(),$2,'managed',$5,$3,$4,$1,'default',$4,$1)
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(root_id)
    .bind(&name)
    .bind(&source_label)
    .bind(member)
    .bind(root.to_string_lossy().to_string())
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO agent_workspace_members(tenant_id,workspace_id,membership_id,role,created_by)
         VALUES(current_tenant(),$1,$2,'admin',$2)
         ON CONFLICT (workspace_id,membership_id) DO NOTHING",
    )
    .bind(root_id)
    .bind(member)
    .execute(&mut **tx)
    .await?;
    try_workspace_view_for(tx, root_id, member).await
}

async fn effective_role(
    tx: &mut Tx,
    row: &WorkspaceRow,
    member: Uuid,
) -> Result<Option<(String, bool)>> {
    let Some(member_role) = role_for(tx, row.id, member).await? else {
        return Ok(None);
    };
    let Some(root_id) = row.project_workspace_root_id else {
        return Ok(Some((member_role, false)));
    };
    let Some(project_access) =
        super::workspace::agent_workspace_root_access(tx, root_id, member).await?
    else {
        return Ok(None);
    };
    let role = if rank(project_access.role) < rank(&member_role) {
        project_access.role.to_owned()
    } else {
        member_role
    };
    Ok(Some((role, project_access.archived)))
}

fn session_view_from(row: SessionRow, active_run: Option<RunView>) -> SessionView {
    SessionView {
        id: row.id,
        workspace_id: row.workspace_id,
        title: row.title,
        model_id: row.model_id,
        model_name: row.model_name,
        created_by: row.created_by,
        created_by_name: row.created_by_name,
        created_at: row.created_at,
        updated_at: row.updated_at,
        last_activity_at: row.last_activity_at,
        active_run,
        event_seq: row.event_seq,
        message_seq: row.message_seq,
    }
}

async fn load_session_row(tx: &mut Tx, session_id: Uuid) -> Result<Option<SessionRow>> {
    Ok(sqlx::query_as(&format!("{SESSION_SELECT} WHERE s.id=$1"))
        .bind(session_id)
        .fetch_optional(&mut **tx)
        .await?)
}

#[allow(dead_code)]
#[derive(Clone, FromRow)]
struct RuntimeThreadRow {
    id: Uuid,
    summary: Option<String>,
    summary_before_seq: i64,
    event_seq: i64,
    message_seq: i64,
}

const RUNTIME_MESSAGE_SELECT: &str = "SELECT id,seq,role,content,status,tool_calls,
  tool_call_id,name,created_at FROM agent_runtime_messages";

async fn runtime_thread_for_session(
    tx: &mut Tx,
    session_id: Uuid,
) -> Result<Option<RuntimeThreadRow>> {
    Ok(sqlx::query_as(
        "SELECT id,summary,summary_before_seq,event_seq,message_seq
         FROM agent_threads
         WHERE origin_kind='workspace_session' AND origin_id=$1",
    )
    .bind(session_id)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn runtime_run_for_session_view(
    tx: &mut Tx,
    run_id: Uuid,
    session_id: Uuid,
) -> Result<Option<RunView>> {
    let row: Option<RunRow> = sqlx::query_as(
        "SELECT id,$2::uuid session_id,
           CASE WHEN status='starting' THEN 'queued' ELSE status END status,
           COALESCE(error_message,error_code) error,
           created_at,started_at,finished_at
         FROM agent_runs WHERE id=$1",
    )
    .bind(run_id)
    .bind(session_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.map(Into::into))
}

pub(super) async fn load_active_run(tx: &mut Tx, session_id: Uuid) -> Result<Option<RunView>> {
    if let Some(thread) = runtime_thread_for_session(tx, session_id).await? {
        let row: Option<RunRow> = sqlx::query_as(
            "SELECT id,$2::uuid session_id,
               CASE WHEN status='starting' THEN 'queued' ELSE status END status,
               COALESCE(error_message,error_code) error,
               created_at,started_at,finished_at
             FROM agent_runs
             WHERE thread_id=$1 AND status IN ('queued','starting','running')
             ORDER BY (status IN ('starting','running')) DESC,created_at,id LIMIT 1",
        )
        .bind(thread.id)
        .bind(session_id)
        .fetch_optional(&mut **tx)
        .await?;
        return Ok(row.map(Into::into));
    }
    Ok(None)
}

async fn session_view(tx: &mut Tx, session_id: Uuid) -> Result<Option<SessionView>> {
    let Some(mut row) = load_session_row(tx, session_id).await? else {
        return Ok(None);
    };
    if let Some(thread) = runtime_thread_for_session(tx, session_id).await? {
        row.event_seq = thread.event_seq;
        row.message_seq = thread.message_seq;
    }
    let active_run = load_active_run(tx, session_id).await?;
    Ok(Some(session_view_from(row, active_run)))
}

async fn messages_for(tx: &mut Tx, session_id: Uuid) -> Result<Vec<MessageView>> {
    if let Some(thread) = runtime_thread_for_session(tx, session_id).await? {
        let rows: Vec<MessageRow> = sqlx::query_as(&format!(
            "{RUNTIME_MESSAGE_SELECT} WHERE thread_id=$1 ORDER BY seq"
        ))
        .bind(thread.id)
        .fetch_all(&mut **tx)
        .await?;
        return Ok(rows.into_iter().map(Into::into).collect());
    }
    Ok(Vec::new())
}

pub(super) fn normalize_rel(input: &str) -> std::result::Result<String, &'static str> {
    let raw = input.trim();
    if raw.is_empty() {
        return Ok(String::new());
    }
    if raw.contains('\0') || raw.starts_with('/') || raw.starts_with('\\') {
        return Err("路径必须是相对工作空间根的路径");
    }
    let mut parts = Vec::new();
    for part in raw.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err("路径不能越过工作空间根");
        }
        if part == ".git" {
            return Err("不允许访问 .git 目录");
        }
        parts.push(part);
    }
    Ok(parts.join("/"))
}

pub(super) fn safe_existing(
    root: &FsPath,
    rel: &str,
) -> std::result::Result<(String, PathBuf), &'static str> {
    let rel = normalize_rel(rel)?;
    let target = if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(&rel)
    };
    let target = fs::canonicalize(&target).map_err(|_| "路径不存在")?;
    if !target.starts_with(root) {
        return Err("路径不能越过工作空间根");
    }
    Ok((rel, target))
}

fn workspace_root(row: &WorkspaceRow) -> Result<PathBuf> {
    let root = fs::canonicalize(&row.root_path).map_err(|_| unavailable())?;
    if !root.is_dir() {
        return Err(unavailable());
    }
    Ok(root)
}

fn modified_at(meta: &fs::Metadata) -> Option<DateTime<Utc>> {
    meta.modified().ok().map(DateTime::<Utc>::from)
}

fn truncate_chars(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

// ---- Workspaces -----------------------------------------------------------

#[utoipa::path(operation_id="agent_workspace_options",get,path="/agent-workspaces/options",responses((status=200,body=OptionsView),(status=403)))]
async fn workspace_options(mut a: Auth) -> Result<Json<OptionsView>> {
    a = require_agent_access(a).await?;
    let rows: Vec<(Uuid, String, String, String, String, Value)> = sqlx::query_as(
        "SELECT m.id,m.name,m.identifier,p.name,p.kind,m.capabilities
         FROM models m JOIN providers p ON p.id=m.provider_id
         WHERE m.active AND p.active ORDER BY p.name,m.name",
    )
    .fetch_all(&mut *a.tx)
    .await?;
    let directory_roots: Vec<String> =
        sqlx::query_scalar("SELECT alias FROM agent_workspace_directory_roots ORDER BY alias")
            .fetch_all(&mut *a.tx)
            .await?;
    Ok(Json(OptionsView {
        models: rows
            .into_iter()
            .map(
                |(id, name, identifier, provider_name, kind, capabilities)| ModelOption {
                    id,
                    name,
                    identifier,
                    provider_name,
                    kind,
                    capabilities,
                },
            )
            .collect(),
        directory_roots,
        can_manage_directories: a.admin,
    }))
}

#[utoipa::path(operation_id="agent_workspace_list",get,path="/agent-workspaces",responses((status=200,body=[WorkspaceView]),(status=403)))]
async fn workspaces_list(mut a: Auth) -> Result<Json<Vec<WorkspaceView>>> {
    a = require_agent_access(a).await?;
    type WorkspaceListRow = (
        Uuid,
        String,
        String,
        String,
        String,
        Option<Uuid>,
        Option<String>,
        Option<Uuid>,
        String,
        Uuid,
        DateTime<Utc>,
        DateTime<Utc>,
        String,
    );
    let rows: Vec<WorkspaceListRow> = sqlx::query_as(
        "SELECT w.id,w.name,w.source_kind,w.source_label,w.root_path,w.project_workspace_root_id,
                w.workspace_key,w.owner_membership_id,w.status,w.created_by,
                w.created_at,w.updated_at,m.role
         FROM agent_workspaces w JOIN agent_workspace_members m ON m.workspace_id=w.id
         WHERE m.membership_id=$1 AND w.status='active'
         ORDER BY w.updated_at DESC,w.name",
    )
    .bind(a.member)
    .fetch_all(&mut *a.tx)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(
                |(
                    id,
                    name,
                    source_kind,
                    source_label,
                    root_path,
                    project_workspace_root_id,
                    workspace_key,
                    owner_membership_id,
                    status,
                    created_by,
                    created_at,
                    updated_at,
                    role,
                )| {
                    WorkspaceRow {
                        id,
                        name,
                        source_kind,
                        source_label,
                        root_path,
                        project_workspace_root_id,
                        workspace_key,
                        owner_membership_id,
                        status,
                        created_by,
                        created_at,
                        updated_at,
                    }
                    .view(role)
                },
            )
            .collect(),
    ))
}

#[derive(Clone)]
struct DirectoryCandidate {
    alias: String,
    path: PathBuf,
    relative: String,
    display: String,
    suggested_name: String,
}

enum DirectoryOverlap {
    None,
    Existing(Uuid),
    Contains,
}

async fn directory_candidate(tx: &mut Tx, input: &str) -> Result<DirectoryCandidate> {
    let input = input.trim();
    if input.is_empty() {
        return Err(invalid("请输入工作空间 ID 或目录"));
    }
    let roots: Vec<DirectoryRootRow> = sqlx::query_as(
        "SELECT id,alias,root_path,created_at FROM agent_workspace_directory_roots ORDER BY alias",
    )
    .fetch_all(&mut **tx)
    .await?;
    let mut found = Vec::new();
    let wants_alias = input.split_once(':');
    for root in &roots {
        let (alias, relative) = if let Some((alias, relative)) = wants_alias {
            if alias != root.alias {
                continue;
            }
            (alias.to_owned(), relative.to_owned())
        } else {
            (root.alias.clone(), input.to_owned())
        };
        let relative = normalize_rel(&relative).map_err(invalid)?;
        let root_canon = match fs::canonicalize(&root.root_path) {
            Ok(path) if path.is_dir() => path,
            _ => continue,
        };
        let candidate = if relative.is_empty() {
            root_canon.clone()
        } else {
            root_canon.join(&relative)
        };
        let candidate = match fs::canonicalize(&candidate) {
            Ok(path) if path.is_dir() && path.starts_with(&root_canon) => path,
            _ => continue,
        };
        let actual_relative = candidate
            .strip_prefix(&root_canon)
            .unwrap_or(FsPath::new(""))
            .to_string_lossy()
            .replace('\\', "/");
        let display = if actual_relative.is_empty() {
            alias.clone()
        } else {
            format!("{alias}:{actual_relative}")
        };
        let suggested_name = candidate
            .file_name()
            .map(|v| v.to_string_lossy().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| alias.clone());
        found.push(DirectoryCandidate {
            alias,
            path: candidate,
            relative: actual_relative,
            display,
            suggested_name,
        });
    }
    match found.len() {
        0 => Err(Error::new(
            StatusCode::NOT_FOUND,
            "directory_not_found",
            "找不到有权使用的目录",
        )),
        1 => Ok(found.remove(0)),
        _ => Err(invalid("目录输入有歧义，请写成「目录源:相对路径」")),
    }
}

async fn directory_overlap(
    tx: &mut Tx,
    candidate: &DirectoryCandidate,
) -> Result<DirectoryOverlap> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id,COALESCE(source_path,root_path) FROM agent_workspaces
         WHERE source_kind='directory' AND status='active'",
    )
    .fetch_all(&mut **tx)
    .await?;
    for (id, root) in rows {
        let root = PathBuf::from(root);
        if candidate.path == root {
            return Ok(DirectoryOverlap::Existing(id));
        }
        if candidate.path.starts_with(&root) {
            return Ok(DirectoryOverlap::Existing(id));
        }
        if root.starts_with(&candidate.path) {
            return Ok(DirectoryOverlap::Contains);
        }
    }
    Ok(DirectoryOverlap::None)
}

#[utoipa::path(operation_id="agent_workspace_resolve",post,path="/agent-workspaces/resolve",request_body=ResolveInput,responses((status=200,body=ResolveView),(status=403),(status=404),(status=409),(status=422)))]
async fn workspace_resolve(
    mut a: Auth,
    State(s): State<App>,
    Json(input): Json<ResolveInput>,
) -> Result<Json<ResolveView>> {
    a = require_agent_access(a).await?;
    let raw = input.input.trim();
    if raw.is_empty() {
        return Err(invalid("请输入工作空间 ID 或目录"));
    }
    if raw == "default" {
        let view = ensure_user_default_workspace(&mut a.tx, s.workspace_root(), a.tenant, a.member)
            .await?;
        let id = view.id;
        a.finish_audit("agent_workspace.user_default.ensure", id.to_string())
            .await?;
        return Ok(Json(ResolveView {
            kind: "workspace".into(),
            workspace: Some(view),
            directory: None,
        }));
    }
    if let Some(project) = raw
        .strip_prefix("project:")
        .and_then(|value| value.strip_suffix(":default"))
    {
        let project_id = Uuid::parse_str(project)
            .map_err(|_| invalid("项目默认工作空间标识应为 project:<项目ID>:default"))?;
        let actor_name = a.profile_name().to_owned();
        let Some(view) =
            ensure_project_default_workspace(&mut a.tx, project_id, a.member, &actor_name).await?
        else {
            return Err(not_found());
        };
        a.finish_audit(
            "agent_workspace.project_default.ensure",
            project_id.to_string(),
        )
        .await?;
        return Ok(Json(ResolveView {
            kind: "workspace".into(),
            workspace: Some(view),
            directory: None,
        }));
    }
    if let Ok(id) = Uuid::parse_str(raw) {
        if let Some(view) = try_workspace_view_for(&mut a.tx, id, a.member).await? {
            return Ok(Json(ResolveView {
                kind: "workspace".into(),
                workspace: Some(view),
                directory: None,
            }));
        }
        let actor_name = a.profile_name().to_owned();
        if let Some(view) =
            ensure_project_workspace_for_root(&mut a.tx, id, a.member, &actor_name).await?
        {
            a.finish_audit("agent_workspace.project.ensure", id.to_string())
                .await?;
            return Ok(Json(ResolveView {
                kind: "workspace".into(),
                workspace: Some(view),
                directory: None,
            }));
        }
        return Err(not_found());
    }
    let candidate = directory_candidate(&mut a.tx, raw).await?;
    match directory_overlap(&mut a.tx, &candidate).await? {
        DirectoryOverlap::Existing(id) => {
            let Some(role) = role_for(&mut a.tx, id, a.member).await? else {
                return Err(not_found());
            };
            let row = workspace_row(&mut a.tx, id).await?.ok_or_else(not_found)?;
            return Ok(Json(ResolveView {
                kind: "workspace".into(),
                workspace: Some(row.view(role)),
                directory: None,
            }));
        }
        DirectoryOverlap::Contains => {
            return Err(Error::new(
                StatusCode::CONFLICT,
                "directory_overlaps_workspace",
                "该目录包含另一个工作空间，不能绑定",
            ));
        }
        DirectoryOverlap::None => {}
    }
    Ok(Json(ResolveView {
        kind: "directory".into(),
        workspace: None,
        directory: Some(DirectoryHint {
            input: if candidate.relative.is_empty() {
                format!("{}:", candidate.alias)
            } else {
                candidate.display
            },
            suggested_name: candidate.suggested_name,
        }),
    }))
}

#[utoipa::path(operation_id="agent_workspace_create",post,path="/agent-workspaces",request_body=WorkspaceInput,responses((status=200,body=Created),(status=403),(status=404),(status=409),(status=422)))]
async fn workspace_create(
    mut a: Auth,
    State(s): State<App>,
    Json(input): Json<WorkspaceInput>,
) -> Result<Json<Created>> {
    a = require_agent_access(a).await?;
    let name = clean_name(&input.name, "工作空间名称应为 1 到 80 个字符")?;
    let id = Uuid::new_v4();
    let relative = super::workspace_storage::user_managed_relative(a.tenant, a.member, id);
    let (root, source_kind, source_label, source_path) = if let Some(directory) =
        input.directory.as_deref()
    {
        let candidate = directory_candidate(&mut a.tx, directory).await?;
        match directory_overlap(&mut a.tx, &candidate).await? {
            DirectoryOverlap::None => {}
            DirectoryOverlap::Existing(_) | DirectoryOverlap::Contains => {
                return Err(Error::new(
                    StatusCode::CONFLICT,
                    "directory_already_bound",
                    "该目录或其上级、下级已有活跃的目录工作空间",
                ));
            }
        }
        let source_path = candidate.path.to_string_lossy().to_string();
        let root =
            super::workspace_storage::copy_verified(&candidate.path, s.workspace_root(), &relative)
                .map_err(|_| unavailable())?;
        let label = if candidate.relative.is_empty() {
            candidate.alias
        } else {
            format!("{}:{}", candidate.alias, candidate.relative)
        };
        (root, "directory", label, Some(source_path))
    } else {
        let root = super::workspace_storage::ensure_relative(s.workspace_root(), &relative)
            .map_err(|_| unavailable())?;
        (root, "managed", "托管工作空间".to_owned(), None)
    };
    sqlx::query(
        "INSERT INTO workspace_roots(
           id,tenant_id,project_id,kind,owner_kind,owner_membership_id,relative_path)
         VALUES($1,current_tenant(),NULL,'user_managed','user',$2,$3)",
    )
    .bind(id)
    .bind(a.member)
    .bind(&relative)
    .execute(&mut *a.tx)
    .await?;
    let root_text = root.to_string_lossy().to_string();
    sqlx::query(
        "INSERT INTO agent_workspaces(
           id,tenant_id,name,source_kind,root_path,source_label,created_by,
           workspace_root_id,source_path)
         VALUES($1,current_tenant(),$2,$3,$4,$5,$6,$1,$7)",
    )
    .bind(id)
    .bind(&name)
    .bind(source_kind)
    .bind(&root_text)
    .bind(&source_label)
    .bind(a.member)
    .bind(source_path)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO agent_workspace_members(tenant_id,workspace_id,membership_id,role,created_by)
         VALUES(current_tenant(),$1,$2,'admin',$2)",
    )
    .bind(id)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    a.finish_audit("agent_workspace.create", id.to_string())
        .await?;
    Ok(Json(Created { id }))
}

#[utoipa::path(operation_id="agent_workspace_detail",get,path="/agent-workspaces/{ws}",params(("ws"=Uuid, Path)),responses((status=200,body=WorkspaceView),(status=403),(status=404)))]
async fn workspace_detail(
    mut a: Auth,
    AxumPath(ws): AxumPath<Uuid>,
) -> Result<Json<WorkspaceView>> {
    a = require_agent_access(a).await?;
    let view = workspace_view_for(&mut a.tx, ws, a.member).await?;
    Ok(Json(view))
}

#[utoipa::path(operation_id="agent_workspace_update",patch,path="/agent-workspaces/{ws}",params(("ws"=Uuid, Path)),request_body=WorkspacePatch,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn workspace_update(
    mut a: Auth,
    AxumPath(ws): AxumPath<Uuid>,
    Json(input): Json<WorkspacePatch>,
) -> Result<Json<Change>> {
    a = require_agent_access(a).await?;
    accessible_workspace(&mut a.tx, ws, a.member, "admin").await?;
    if let Some(name) = input.name.as_deref() {
        let name = clean_name(name, "工作空间名称应为 1 到 80 个字符")?;
        sqlx::query("UPDATE agent_workspaces SET name=$1,updated_at=now() WHERE id=$2")
            .bind(name)
            .bind(ws)
            .execute(&mut *a.tx)
            .await?;
    }
    a.finish("agent_workspace.update", ws).await
}

#[utoipa::path(operation_id="agent_workspace_archive",delete,path="/agent-workspaces/{ws}",params(("ws"=Uuid, Path)),responses((status=200,body=Change),(status=403),(status=404)))]
async fn workspace_delete(mut a: Auth, AxumPath(ws): AxumPath<Uuid>) -> Result<Json<Change>> {
    a = require_agent_access(a).await?;
    let (workspace, _) = accessible_workspace(&mut a.tx, ws, a.member, "admin").await?;
    if workspace.workspace_key.as_deref() == Some("default") {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "default_workspace_archived",
            "默认工作空间不能归档，可继续使用或修改名称",
        ));
    }
    sqlx::query(
        "UPDATE agent_workspaces SET status='archived',archived_at=now(),updated_at=now() WHERE id=$1",
    )
    .bind(ws)
    .execute(&mut *a.tx)
    .await?;
    a.finish("agent_workspace.archive", ws).await
}

// ---- Directories and files -----------------------------------------------

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct TreeQuery {
    #[serde(default)]
    path: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct AgentWorkspaceTreeEntry {
    name: String,
    path: String,
    kind: String,
    size: u64,
    modified_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema)]
struct AgentWorkspaceTreeView {
    path: String,
    entries: Vec<AgentWorkspaceTreeEntry>,
}

async fn project_tree_view(
    tx: &mut Tx,
    root_id: Uuid,
    raw_path: &str,
) -> Result<AgentWorkspaceTreeView> {
    let path = normalize_rel(raw_path).map_err(invalid)?;
    let parent: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM workspace_entries
         WHERE root_id=$1 AND path=$2 AND kind='folder' AND trashed_at IS NULL
         ORDER BY is_root DESC LIMIT 1",
    )
    .bind(root_id)
    .bind(&path)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(parent) = parent else {
        return Err(invalid("目录不存在"));
    };
    let rows: Vec<(String, String, String, i64, DateTime<Utc>)> = sqlx::query_as(
        "SELECT name,path,kind,size,updated_at FROM workspace_entries
         WHERE root_id=$1 AND parent_id=$2 AND trashed_at IS NULL
         ORDER BY CASE WHEN kind='folder' THEN 0 ELSE 1 END, lower(name)",
    )
    .bind(root_id)
    .bind(parent)
    .fetch_all(&mut **tx)
    .await?;
    let entries = rows
        .into_iter()
        .filter(|(name, ..)| name != ".git")
        .map(
            |(name, path, kind, size, modified_at)| AgentWorkspaceTreeEntry {
                name,
                path,
                kind,
                size: size.max(0) as u64,
                modified_at: Some(modified_at),
            },
        )
        .collect();
    Ok(AgentWorkspaceTreeView { path, entries })
}

async fn project_read_file(
    tx: &mut Tx,
    root_id: Uuid,
    raw_path: &str,
) -> Result<AgentWorkspaceFileView> {
    let path = normalize_rel(raw_path).map_err(invalid)?;
    if path.is_empty() {
        return Err(invalid("路径不是文件"));
    }
    type ProjectFileRow = (String, Uuid, String, i64, DateTime<Utc>);
    let row: Option<ProjectFileRow> = sqlx::query_as(
        "SELECT e.path,v.id,v.sha256,v.size,e.updated_at
         FROM workspace_entries e
         JOIN workspace_versions v ON v.id=e.current_version_id
         WHERE e.root_id=$1 AND e.path=$2 AND e.kind='file' AND e.trashed_at IS NULL
         LIMIT 1 FOR UPDATE OF e",
    )
    .bind(root_id)
    .bind(&path)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((path, version_id, version, size, modified_at)) = row else {
        return Err(invalid("文件不存在"));
    };
    let bytes = super::html_store::workspace_version_bytes(tx, version_id).await?;
    if size < 0 || size as u64 > MAX_FILE_BYTES {
        return Err(invalid("文件过大，暂不支持在页面预览和编辑"));
    }
    let content =
        String::from_utf8(bytes).map_err(|_| invalid("文件不是 UTF-8 文本，暂不支持预览"))?;
    Ok(AgentWorkspaceFileView {
        path,
        content,
        version,
        size: size as u64,
        modified_at,
    })
}

async fn project_save_file(
    tx: &mut Tx,
    root_id: Uuid,
    actor_id: Uuid,
    actor_name: &str,
    input: &AgentWorkspaceFileInput,
) -> Result<AgentWorkspaceFileView> {
    let path = normalize_rel(&input.path).map_err(invalid)?;
    if path.is_empty() {
        return Err(invalid("路径不是文件"));
    }
    if input.content.len() as u64 > MAX_FILE_BYTES {
        return Err(invalid("文件过大，暂不支持保存"));
    }
    let row: Option<(Uuid, String, Uuid, String)> = sqlx::query_as(
        "SELECT e.id,e.content_type,v.id,v.sha256
         FROM workspace_entries e
         JOIN workspace_versions v ON v.id=e.current_version_id
         WHERE e.root_id=$1 AND e.path=$2 AND e.kind='file' AND e.trashed_at IS NULL
         LIMIT 1 FOR UPDATE OF e",
    )
    .bind(root_id)
    .bind(&path)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((entry_id, content_type, old_version_id, current_version)) = row else {
        return Err(invalid("文件不存在"));
    };
    let old_bytes = super::html_store::workspace_version_bytes(tx, old_version_id).await?;
    if current_version != input.base_version {
        let current_content = String::from_utf8(old_bytes).unwrap_or_default();
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "version_conflict",
            "文件已被其他修改更新，请先对比或重新加载",
            json!({"current_version":current_version,"current_content":current_content}),
        ));
    }
    let bytes = input.content.as_bytes();
    let actor = super::workspace::ActorInfo {
        kind: "member",
        id: Some(actor_id),
        name: actor_name.into(),
        task_id: None,
        run_id: None,
        note: "Agent 工作空间保存".into(),
    };
    super::workspace::add_file_version(tx, root_id, entry_id, &content_type, bytes, &actor).await?;
    let updated_at: DateTime<Utc> =
        sqlx::query_scalar("SELECT updated_at FROM workspace_entries WHERE id=$1")
            .bind(entry_id)
            .fetch_one(&mut **tx)
            .await?;
    sqlx::query(
        "INSERT INTO agent_workspace_changes(tenant_id,workspace_id,path,action,actor)
         VALUES(current_tenant(),$1,$2,'update','member')",
    )
    .bind(root_id)
    .bind(&path)
    .execute(&mut **tx)
    .await?;
    sqlx::query("UPDATE agent_workspaces SET updated_at=now() WHERE id=$1")
        .bind(root_id)
        .execute(&mut **tx)
        .await?;
    Ok(AgentWorkspaceFileView {
        path,
        content: input.content.clone(),
        version: sha256_hex(bytes),
        size: bytes.len() as u64,
        modified_at: updated_at,
    })
}

#[utoipa::path(operation_id="agent_workspace_tree",get,path="/agent-workspaces/{ws}/tree",params(("ws"=Uuid, Path),TreeQuery),responses((status=200,body=AgentWorkspaceTreeView),(status=403),(status=404),(status=422)))]
async fn workspace_tree(
    mut a: Auth,
    AxumPath(ws): AxumPath<Uuid>,
    Query(query): Query<TreeQuery>,
) -> Result<Json<AgentWorkspaceTreeView>> {
    a = require_agent_access(a).await?;
    let (workspace, _) = accessible_workspace(&mut a.tx, ws, a.member, "viewer").await?;
    if let Some(root_id) = workspace.project_workspace_root_id {
        let view =
            project_tree_view(&mut a.tx, root_id, query.path.as_deref().unwrap_or("")).await?;
        return Ok(Json(view));
    }
    let root = workspace_root(&workspace)?;
    let (path, dir) = safe_existing(&root, query.path.as_deref().unwrap_or("")).map_err(invalid)?;
    let mut entries = Vec::new();
    for item in fs::read_dir(&dir).map_err(|_| unavailable())? {
        let Ok(item) = item else { continue };
        let name = item.file_name().to_string_lossy().to_string();
        if name == ".git" {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(item.path()) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let kind = if meta.is_dir() { "folder" } else { "file" };
        let child = if path.is_empty() {
            name.clone()
        } else {
            format!("{path}/{name}")
        };
        entries.push(AgentWorkspaceTreeEntry {
            name,
            path: child,
            kind: kind.into(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            modified_at: modified_at(&meta),
        });
    }
    entries.sort_by(|a, b| {
        (a.kind != "folder")
            .cmp(&(b.kind != "folder"))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(Json(AgentWorkspaceTreeView { path, entries }))
}

#[derive(Serialize, ToSchema)]
struct AttachmentView {
    path: String,
    name: String,
    size: usize,
    content_type: String,
}

fn attachment_name(raw: Option<&str>) -> String {
    let base = FsPath::new(raw.unwrap_or("file"))
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("file");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(120)
        .collect();
    let cleaned = cleaned.trim_matches(|c| c == '.' || c == ' ');
    if cleaned.is_empty() {
        "file".into()
    } else {
        cleaned.into()
    }
}

#[utoipa::path(operation_id="agent_workspace_attachment_upload",post,path="/agent-workspaces/{ws}/attachments",params(("ws"=Uuid, Path)),responses((status=200,body=AttachmentView),(status=403),(status=404),(status=422)))]
async fn attachment_upload(
    mut a: Auth,
    AxumPath(ws): AxumPath<Uuid>,
    mut multipart: Multipart,
) -> Result<Json<AttachmentView>> {
    a = require_agent_access(a).await?;
    let (workspace, _) = accessible_workspace(&mut a.tx, ws, a.member, "editor").await?;
    let mut upload = None;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| invalid("附件读取失败"))?
    {
        if field.name() != Some("file") {
            continue;
        }
        let name = attachment_name(field.file_name());
        let content_type = field
            .content_type()
            .map(str::to_owned)
            .filter(|value| value.len() <= 200)
            .unwrap_or_else(|| "application/octet-stream".into());
        let bytes = field.bytes().await.map_err(|_| invalid("附件读取失败"))?;
        if bytes.is_empty() || bytes.len() > MAX_ATTACHMENT_BYTES {
            return Err(invalid("附件不能为空，且不能超过 20 MiB"));
        }
        upload = Some((name, content_type, bytes));
        break;
    }
    let Some((name, content_type, bytes)) = upload else {
        return Err(invalid("请选择要上传的附件"));
    };
    let directory = format!("{ATTACHMENT_PREFIX}{}", Uuid::new_v4().simple());
    let path = if let Some(root_id) = workspace.project_workspace_root_id {
        let actor_name = a.profile_name().to_owned();
        super::workspace::add_agent_attachment(
            &mut a.tx,
            root_id,
            &directory,
            &name,
            &content_type,
            &bytes,
            a.member,
            &actor_name,
        )
        .await?
    } else {
        let root = workspace_root(&workspace)?;
        let relative = normalize_rel(&format!("{directory}/{name}")).map_err(invalid)?;
        let parent = root.join(&directory);
        fs::create_dir_all(&parent).map_err(|_| unavailable())?;
        let parent = fs::canonicalize(&parent).map_err(|_| unavailable())?;
        if !parent.starts_with(&root) {
            return Err(invalid("附件路径越过工作空间根目录"));
        }
        let target = parent.join(&name);
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(|_| unavailable())?;
        std::io::Write::write_all(&mut file, &bytes).map_err(|_| unavailable())?;
        relative
    };
    sqlx::query(
        "INSERT INTO agent_workspace_changes(tenant_id,workspace_id,path,action,actor)
         VALUES(current_tenant(),$1,$2,'create','member')",
    )
    .bind(workspace.project_workspace_root_id.unwrap_or(ws))
    .bind(&path)
    .execute(&mut *a.tx)
    .await?;
    a.finish_audit("agent_workspace.attachment.upload", path.clone())
        .await?;
    Ok(Json(AttachmentView {
        path,
        name,
        size: bytes.len(),
        content_type,
    }))
}

#[derive(Serialize, ToSchema, FromRow)]
struct AgentWorkspaceFileView {
    path: String,
    content: String,
    version: String,
    size: u64,
    modified_at: DateTime<Utc>,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct FileQuery {
    path: String,
}

#[derive(Deserialize, ToSchema)]
struct AgentWorkspaceFileInput {
    path: String,
    content: String,
    base_version: String,
}

fn read_text_file(
    root: &FsPath,
    rel: &str,
) -> std::result::Result<AgentWorkspaceFileView, &'static str> {
    let (rel, path) = safe_existing(root, rel)?;
    let meta = fs::metadata(&path).map_err(|_| "文件不存在")?;
    if !meta.is_file() {
        return Err("路径不是文件");
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err("文件过大，暂不支持在页面预览和编辑");
    }
    let bytes = fs::read(&path).map_err(|_| "无法读取文件")?;
    let content =
        String::from_utf8(bytes.clone()).map_err(|_| "文件不是 UTF-8 文本，暂不支持预览")?;
    Ok(AgentWorkspaceFileView {
        path: rel,
        content,
        version: sha256_hex(&bytes),
        size: meta.len(),
        modified_at: modified_at(&meta).unwrap_or_else(Utc::now),
    })
}

#[utoipa::path(operation_id="agent_workspace_file_read",get,path="/agent-workspaces/{ws}/file",params(("ws"=Uuid, Path),FileQuery),responses((status=200,body=AgentWorkspaceFileView),(status=403),(status=404),(status=422)))]
async fn file_read(
    mut a: Auth,
    AxumPath(ws): AxumPath<Uuid>,
    Query(query): Query<FileQuery>,
) -> Result<Json<AgentWorkspaceFileView>> {
    a = require_agent_access(a).await?;
    let (workspace, _) = accessible_workspace(&mut a.tx, ws, a.member, "viewer").await?;
    if let Some(root_id) = workspace.project_workspace_root_id {
        let view = project_read_file(&mut a.tx, root_id, &query.path).await?;
        return Ok(Json(view));
    }
    let root = workspace_root(&workspace)?;
    read_text_file(&root, &query.path)
        .map(Json)
        .map_err(invalid)
}

#[utoipa::path(operation_id="agent_workspace_file_save",put,path="/agent-workspaces/{ws}/file",params(("ws"=Uuid, Path)),request_body=AgentWorkspaceFileInput,responses((status=200,body=AgentWorkspaceFileView),(status=403),(status=404),(status=409),(status=422)))]
async fn file_save(
    mut a: Auth,
    AxumPath(ws): AxumPath<Uuid>,
    Json(input): Json<AgentWorkspaceFileInput>,
) -> Result<Json<AgentWorkspaceFileView>> {
    a = require_agent_access(a).await?;
    let (workspace, _) = accessible_workspace(&mut a.tx, ws, a.member, "editor").await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("agent_ws_files:{ws}"))
        .execute(&mut *a.tx)
        .await?;
    if let Some(root_id) = workspace.project_workspace_root_id {
        let actor_name = a.profile_name().to_owned();
        let view = project_save_file(&mut a.tx, root_id, a.member, &actor_name, &input).await?;
        a.finish_audit(
            "agent_workspace.file.save",
            format!("project:{root_id}/{}", view.path),
        )
        .await?;
        return Ok(Json(view));
    }
    let root = workspace_root(&workspace)?;
    let (rel, path) = safe_existing(&root, &input.path).map_err(invalid)?;
    if input.content.len() as u64 > MAX_FILE_BYTES {
        return Err(invalid("文件过大，暂不支持保存"));
    }
    let old_meta = fs::metadata(&path).map_err(|_| invalid("文件不存在"))?;
    if !old_meta.is_file() {
        return Err(invalid("路径不是文件"));
    }
    let old_bytes = fs::read(&path).map_err(|_| unavailable())?;
    let current_version = sha256_hex(&old_bytes);
    if current_version != input.base_version {
        let current_content = String::from_utf8(old_bytes.clone()).unwrap_or_default();
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "version_conflict",
            "文件已被其他修改更新，请先对比或重新加载",
            json!({"current_version":current_version,"current_content":current_content}),
        ));
    }
    let bytes = input.content.as_bytes();
    let tmp = path.with_file_name(format!(
        ".{}.{}.tmp",
        path.file_name().and_then(|v| v.to_str()).unwrap_or("file"),
        Uuid::new_v4()
    ));
    fs::write(&tmp, bytes).map_err(|_| unavailable())?;
    fs::rename(&tmp, &path).map_err(|_| unavailable())?;
    sqlx::query(
        "INSERT INTO agent_workspace_changes(tenant_id,workspace_id,path,action,actor)
         VALUES(current_tenant(),$1,$2,'update','member')",
    )
    .bind(ws)
    .bind(&rel)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query("UPDATE agent_workspaces SET updated_at=now() WHERE id=$1")
        .bind(ws)
        .execute(&mut *a.tx)
        .await?;
    let meta = fs::metadata(&path).map_err(|_| unavailable())?;
    let version = sha256_hex(input.content.as_bytes());
    let view = AgentWorkspaceFileView {
        path: rel,
        content: input.content,
        version,
        size: meta.len(),
        modified_at: modified_at(&meta).unwrap_or_else(Utc::now),
    };
    a.finish_audit("agent_workspace.file.save", path.to_string_lossy())
        .await?;
    Ok(Json(view))
}

#[derive(Serialize, ToSchema, FromRow)]
struct ChangeView {
    id: Uuid,
    path: String,
    action: String,
    actor: String,
    session_id: Option<Uuid>,
    run_id: Option<Uuid>,
    created_at: DateTime<Utc>,
}

#[utoipa::path(operation_id="agent_workspace_changes",get,path="/agent-workspaces/{ws}/changes",params(("ws"=Uuid, Path)),responses((status=200,body=[ChangeView]),(status=403),(status=404)))]
async fn changes_list(mut a: Auth, AxumPath(ws): AxumPath<Uuid>) -> Result<Json<Vec<ChangeView>>> {
    a = require_agent_access(a).await?;
    accessible_workspace(&mut a.tx, ws, a.member, "viewer").await?;
    let rows = sqlx::query_as(
        "SELECT id,path,action,actor,session_id,run_id,created_at
         FROM agent_workspace_changes WHERE workspace_id=$1 ORDER BY created_at DESC,id DESC LIMIT 80",
    )
    .bind(ws)
    .fetch_all(&mut *a.tx)
    .await?;
    Ok(Json(rows))
}

// ---- Directory roots ------------------------------------------------------

#[utoipa::path(operation_id="agent_workspace_directories_list",get,path="/agent-workspace-directories",responses((status=200,body=[DirectoryRootView]),(status=403)))]
async fn directories_list(mut a: Auth) -> Result<Json<Vec<DirectoryRootView>>> {
    a = require_agent_access(a).await?;
    let rows: Vec<DirectoryRootView> = sqlx::query_as(
        "SELECT id,alias,created_at FROM agent_workspace_directory_roots ORDER BY alias",
    )
    .fetch_all(&mut *a.tx)
    .await?;
    Ok(Json(rows))
}

#[utoipa::path(operation_id="agent_workspace_directory_create",post,path="/agent-workspace-directories",request_body=DirectoryRootInput,responses((status=200,body=Created),(status=403),(status=409),(status=422)))]
async fn directory_create(
    mut a: Auth,
    State(s): State<App>,
    Json(input): Json<DirectoryRootInput>,
) -> Result<Json<Created>> {
    a = require_agent_access(a).await?;
    if !a.admin {
        return Err(forbidden());
    }
    let alias = input.alias.trim().to_owned();
    if alias.is_empty()
        || alias.len() > 40
        || !alias
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(invalid("目录源别名只能包含字母、数字、短横线和下划线"));
    }
    let root = fs::canonicalize(input.root_path.trim()).map_err(|_| invalid("目录不存在"))?;
    if !root.is_dir() {
        return Err(invalid("路径不是目录"));
    }
    let allowlist: Vec<PathBuf> = std::env::var_os("NEXORA_AGENT_DIRECTORY_ALLOWLIST")
        .map(|value| {
            std::env::split_paths(&value)
                .filter_map(|path| fs::canonicalize(path).ok())
                .filter(|path| path.is_dir())
                .collect()
        })
        .unwrap_or_default();
    if allowlist.is_empty() {
        return Err(invalid("当前部署未配置可登记的目录根"));
    }
    if !allowlist.iter().any(|allowed| root.starts_with(allowed)) {
        return Err(invalid("目录不在部署允许的目录根内"));
    }
    if let Ok(git_root) = fs::canonicalize(s.git_root())
        && root.starts_with(git_root)
    {
        return Err(invalid("不能登记平台 Git 数据目录"));
    }
    if let Ok(workspace_root) = fs::canonicalize(s.workspace_root())
        && root.starts_with(workspace_root)
    {
        return Err(invalid("不能登记平台统一工作空间目录"));
    }
    let root_text = root.to_string_lossy().to_string();
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO agent_workspace_directory_roots(id,tenant_id,alias,root_path,created_by)
         VALUES($1,current_tenant(),$2,$3,$4)",
    )
    .bind(id)
    .bind(&alias)
    .bind(&root_text)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await
    .map_err(|e| match e {
        sqlx::Error::Database(db) if db.is_unique_violation() => {
            Error::new(StatusCode::CONFLICT, "conflict", "目录源别名或目录已登记")
        }
        other => Error::from(other),
    })?;
    a.finish_audit("agent_workspace.directory.create", id.to_string())
        .await?;
    Ok(Json(Created { id }))
}

// ---- Sessions -------------------------------------------------------------

#[utoipa::path(operation_id="agent_workspace_sessions_list",get,path="/agent-workspaces/{ws}/sessions",params(("ws"=Uuid, Path)),responses((status=200,body=[SessionView]),(status=403),(status=404)))]
async fn sessions_list(
    mut a: Auth,
    AxumPath(ws): AxumPath<Uuid>,
) -> Result<Json<Vec<SessionView>>> {
    a = require_agent_access(a).await?;
    accessible_workspace(&mut a.tx, ws, a.member, "viewer").await?;
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM agent_workspace_sessions WHERE workspace_id=$1 AND archived_at IS NULL
         ORDER BY last_activity_at DESC,id",
    )
    .bind(ws)
    .fetch_all(&mut *a.tx)
    .await?;
    let mut out = Vec::new();
    for id in ids {
        if let Some(view) = session_view(&mut a.tx, id).await? {
            out.push(view);
        }
    }
    Ok(Json(out))
}

async fn active_model_exists(tx: &mut Tx, model_id: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM models m JOIN providers p ON p.id=m.provider_id
         WHERE m.id=$1 AND m.active AND p.active)",
    )
    .bind(model_id)
    .fetch_one(&mut **tx)
    .await?)
}

async fn first_model(tx: &mut Tx) -> Result<Option<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT m.id FROM models m JOIN providers p ON p.id=m.provider_id
         WHERE m.active AND p.active ORDER BY p.name,m.name LIMIT 1",
    )
    .fetch_optional(&mut **tx)
    .await?)
}

#[utoipa::path(operation_id="agent_workspace_session_create",post,path="/agent-workspaces/{ws}/sessions",params(("ws"=Uuid, Path)),request_body=SessionInput,responses((status=200,body=Created),(status=403),(status=404),(status=422)))]
async fn session_create(
    mut a: Auth,
    AxumPath(ws): AxumPath<Uuid>,
    Json(input): Json<SessionInput>,
) -> Result<Json<Created>> {
    a = require_agent_access(a).await?;
    accessible_workspace(&mut a.tx, ws, a.member, "editor").await?;
    let title = match input.title.as_deref() {
        Some(value) => clean_name(value, "会话标题应为 1 到 80 个字符")?,
        None => "新会话".to_owned(),
    };
    // 会话必须绑定一个智能体授权；创建时固定 binding 修订与版本。
    let binding =
        load_chat_binding(&mut a.tx, a.member, a.admin, input.binding_id, None, "chat").await?;
    let model_id = match binding.def.model_id {
        Some(model_id) => {
            if !active_model_exists(&mut a.tx, model_id).await? {
                return Err(invalid("模型不可用"));
            }
            Some(model_id)
        }
        // 预置版本不固定具体模型：由本次会话或租户可用模型解析。
        None => match input.model_id {
            Some(id) if active_model_exists(&mut a.tx, id).await? => Some(id),
            Some(_) => return Err(invalid("模型不可用")),
            None => first_model(&mut a.tx).await?,
        },
    };
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO agent_workspace_sessions(id,tenant_id,workspace_id,title,model_id,created_by,
           binding_id,binding_revision)
         VALUES($1,current_tenant(),$2,$3,$4,$5,$6,$7)",
    )
    .bind(id)
    .bind(ws)
    .bind(&title)
    .bind(model_id)
    .bind(a.member)
    .bind(binding.binding_id)
    .bind(binding.binding_revision)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO agent_threads(id,tenant_id,origin_kind,origin_id,title,created_by,
           binding_id,binding_revision,kind)
         VALUES($1,current_tenant(),'workspace_session',$2,$3,$4,$5,$6,'chat')",
    )
    .bind(Uuid::new_v4())
    .bind(id)
    .bind(&title)
    .bind(a.member)
    .bind(binding.binding_id)
    .bind(binding.binding_revision)
    .execute(&mut *a.tx)
    .await?;
    a.finish_audit("agent_workspace.session.create", id.to_string())
        .await?;
    Ok(Json(Created { id }))
}

#[derive(Serialize, ToSchema)]
struct SessionSnapshot {
    session: SessionView,
    messages: Vec<MessageView>,
    inputs: Vec<super::agent_runtime::InputView>,
    input_queue_paused: bool,
    questions: Vec<super::agent_runtime::QuestionView>,
    cursor: i64,
    summary: Option<String>,
}

async fn pending_inputs_for(
    tx: &mut Tx,
    session_id: Uuid,
) -> Result<Vec<super::agent_runtime::InputView>> {
    if let Some(thread) = runtime_thread_for_session(tx, session_id).await? {
        let rows = sqlx::query_as(&format!(
            "SELECT {} FROM agent_runtime_inputs
             WHERE thread_id=$1 AND status IN ('queued','pending') ORDER BY position",
            super::agent_runtime::INPUT_COLUMNS
        ))
        .bind(thread.id)
        .fetch_all(&mut **tx)
        .await?;
        return Ok(rows);
    }
    Ok(Vec::new())
}

#[utoipa::path(operation_id="agent_workspace_session_detail",get,path="/agent-workspaces/{ws}/sessions/{sid}",params(("ws"=Uuid, Path),("sid"=Uuid, Path)),responses((status=200,body=SessionSnapshot),(status=403),(status=404)))]
async fn session_detail(
    mut a: Auth,
    AxumPath((ws, sid)): AxumPath<(Uuid, Uuid)>,
) -> Result<Json<SessionSnapshot>> {
    a = require_agent_access(a).await?;
    accessible_workspace(&mut a.tx, ws, a.member, "viewer").await?;
    let pool = a.pool.clone();
    let tenant = a.tenant;
    drop(a);
    // The session cursor and message contents must come from one snapshot;
    // otherwise a concurrent token delta could be both in the snapshot and
    // replayed by the stream.
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    scope(&mut tx, tenant).await?;
    let Some(session) = session_view(&mut tx, sid).await? else {
        return Err(not_found());
    };
    if session.workspace_id != ws {
        return Err(not_found());
    }
    let messages = messages_for(&mut tx, sid).await?;
    let inputs = pending_inputs_for(&mut tx, sid).await?;
    let input_queue_paused = sqlx::query_scalar(
        "SELECT COALESCE((SELECT input_queue_paused FROM agent_threads
          WHERE origin_kind='workspace_session' AND origin_id=$1),false)",
    )
    .bind(sid)
    .fetch_one(&mut *tx)
    .await?;
    let questions: Vec<super::agent_runtime::QuestionView> = sqlx::query_as(
        "SELECT q.id,q.run_id,q.call_id,q.question,q.options,q.status,q.answer,q.created_at,q.answered_at
         FROM agent_runtime_questions q
         JOIN agent_runs r ON r.id=q.run_id
         JOIN agent_threads t ON t.id=r.thread_id
         WHERE t.origin_kind='workspace_session' AND t.origin_id=$1 ORDER BY q.created_at",
    )
    .bind(sid)
    .fetch_all(&mut *tx)
    .await?;
    let summary: Option<String> =
        if let Some(thread) = runtime_thread_for_session(&mut tx, sid).await? {
            thread.summary
        } else {
            sqlx::query_scalar("SELECT summary FROM agent_workspace_sessions WHERE id=$1")
                .bind(sid)
                .fetch_one(&mut *tx)
                .await?
        };
    tx.commit().await?;
    Ok(Json(SessionSnapshot {
        cursor: session.event_seq,
        session,
        messages,
        inputs,
        input_queue_paused,
        questions,
        summary,
    }))
}

#[utoipa::path(operation_id="agent_workspace_session_update",patch,path="/agent-workspaces/{ws}/sessions/{sid}",params(("ws"=Uuid, Path),("sid"=Uuid, Path)),request_body=SessionPatch,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn session_update(
    mut a: Auth,
    AxumPath((ws, sid)): AxumPath<(Uuid, Uuid)>,
    Json(input): Json<SessionPatch>,
) -> Result<Json<Change>> {
    a = require_agent_access(a).await?;
    accessible_workspace(&mut a.tx, ws, a.member, "editor").await?;
    let Some(row) = load_session_row(&mut a.tx, sid).await? else {
        return Err(not_found());
    };
    if row.workspace_id != ws {
        return Err(not_found());
    }
    let title = match input.title.as_deref() {
        Some(value) => clean_name(value, "会话标题应为 1 到 80 个字符")?,
        None => row.title.clone(),
    };
    sqlx::query("UPDATE agent_workspace_sessions SET title=$1,updated_at=now() WHERE id=$2")
        .bind(&title)
        .bind(sid)
        .execute(&mut *a.tx)
        .await?;
    a.finish("agent_workspace.session.update", sid).await
}

#[utoipa::path(operation_id="agent_workspace_session_archive",delete,path="/agent-workspaces/{ws}/sessions/{sid}",params(("ws"=Uuid, Path),("sid"=Uuid, Path)),responses((status=200,body=Change),(status=403),(status=404)))]
async fn session_delete(
    mut a: Auth,
    AxumPath((ws, sid)): AxumPath<(Uuid, Uuid)>,
) -> Result<Json<Change>> {
    a = require_agent_access(a).await?;
    let (_, role) = accessible_workspace(&mut a.tx, ws, a.member, "editor").await?;
    let Some(row) = load_session_row(&mut a.tx, sid).await? else {
        return Err(not_found());
    };
    if row.workspace_id != ws {
        return Err(not_found());
    }
    if role != "admin" && row.created_by != a.member {
        return Err(forbidden());
    }
    sqlx::query(
        "UPDATE agent_workspace_sessions SET archived_at=now(),updated_at=now() WHERE id=$1",
    )
    .bind(sid)
    .execute(&mut *a.tx)
    .await?;
    if let Some(thread) = runtime_thread_for_session(&mut a.tx, sid).await? {
        let ids:Vec<Uuid>=sqlx::query_scalar("SELECT id FROM agent_runs WHERE thread_id=$1 AND status IN ('queued','starting','running') ORDER BY id").bind(thread.id).fetch_all(&mut *a.tx).await?;
        for id in ids {
            super::agent_runtime::cancel_run(&mut a.tx, id).await?;
        }
    }
    a.finish("agent_workspace.session.archive", sid).await
}

#[derive(Serialize, ToSchema)]
struct SendView {
    message: Option<MessageView>,
    input: Option<super::agent_runtime::InputView>,
    run: RunView,
}

async fn ensure_runtime_thread(tx: &mut Tx, session: &SessionRow) -> Result<RuntimeThreadRow> {
    if let Some(thread) = runtime_thread_for_session(tx, session.id).await? {
        return Ok(thread);
    }
    let thread_id = Uuid::new_v4();
    let (event_seq, message_seq, summary, summary_before_seq): (i64, i64, Option<String>, i64) =
        sqlx::query_as(
            "SELECT event_seq,message_seq,summary,summary_before_seq
         FROM agent_workspace_sessions WHERE id=$1",
        )
        .bind(session.id)
        .fetch_one(&mut **tx)
        .await?;
    sqlx::query(
        "INSERT INTO agent_threads(id,tenant_id,origin_kind,origin_id,title,created_by,
           summary,summary_before_seq,event_seq,message_seq)
         VALUES($1,current_tenant(),'workspace_session',$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(thread_id)
    .bind(session.id)
    .bind(&session.title)
    .bind(session.created_by)
    .bind(&summary)
    .bind(summary_before_seq)
    .bind(event_seq)
    .bind(message_seq)
    .execute(&mut **tx)
    .await?;
    Ok(RuntimeThreadRow {
        id: thread_id,
        summary,
        summary_before_seq,
        event_seq,
        message_seq,
    })
}

async fn append_runtime_compat_event(
    tx: &mut Tx,
    thread_id: Uuid,
    run_id: Option<Uuid>,
    kind: &str,
    payload: Value,
) -> Result<i64> {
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
    .bind(kind)
    .bind(payload)
    .execute(&mut **tx)
    .await?;
    Ok(seq)
}

fn runtime_toolbox() -> Vec<nexora_agent_protocol::ToolBinding> {
    use nexora_agent_protocol::{ToolBinding, ToolLocation, ToolPolicy};
    let local = |name: &str, read_only: bool| ToolBinding {
        name: name.into(),
        location: ToolLocation::Container,
        policy: ToolPolicy {
            read_only,
            requires_approval: false,
            max_calls: None,
        },
        config: None,
    };
    let manager = |name: &str| ToolBinding {
        name: name.into(),
        location: ToolLocation::Manager,
        policy: ToolPolicy {
            read_only: true,
            requires_approval: false,
            max_calls: None,
        },
        config: None,
    };
    vec![
        local("bash", false),
        local("edit", false),
        local("write", false),
        local("read", true),
        local("update_plan", true),
        local("task_list", true),
        local("task_output", true),
        local("task_stop", false),
        manager("ask_user"),
        manager("get_answer"),
    ]
}

fn env_limited(name: &str, default: u32, low: u32, high: u32) -> u32 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(default)
        .clamp(low, high)
}

async fn runtime_spec_for_session(
    tx: &mut Tx,
    model_id: Uuid,
    model_name: String,
    workspace: &WorkspaceRow,
    session_id: Uuid,
    agent: &super::agent::AgentDef,
) -> Result<nexora_agent_protocol::RunSpec> {
    use nexora_agent_protocol::{
        ContextPolicy, EnvironmentBinding, ModelBinding, OutputSpec, RunLimits, RunSpec,
    };
    let environment = match workspace.project_workspace_root_id {
        Some(root_id) => EnvironmentBinding::WorkspaceSnapshot {
            snapshot_id: root_id.to_string(),
            workspace_name: Some(workspace.name.clone()),
        },
        None => EnvironmentBinding::WorkspaceSnapshot {
            snapshot_id: super::agent_runtime::standalone_workspace_snapshot_id(workspace.id),
            workspace_name: Some(workspace.name.clone()),
        },
    };
    let html_binding: Option<(Uuid, Uuid, String)> = sqlx::query_as(
        "SELECT record_id,project_id,field_key FROM record_html_edit_sessions
         WHERE tenant_id=current_tenant() AND session_id=$1 AND status='active'",
    )
    .bind(session_id)
    .fetch_optional(&mut **tx)
    .await?;
    let mut mcp = super::agent_runtime::manager_mcp_server();
    let html_binding_present = html_binding.is_some();
    let system_prompt = if let Some((record_id, project_id, field_key)) = html_binding {
        mcp.required = true;
        mcp.enabled_tools = ["read_record_field", "write_record_field"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let mut prompt = format!(
            "你正在通过 MCP 编辑一条记录的一个 HTML 字段，而不是直接编辑数据库或工作空间文件。目标信息：project_id={project_id}，record_id={record_id}，field_key={field_key}。\n\
             必须遵循以下流程：\n\
             1. 首先调用 mcp__nexora__read_record_field，读取返回的 content、revision 和 source_file_version。HTML 正文只通过 MCP 读写，不使用 read、edit、write、bash 等文件工具，也不要查找任何内部副本路径。\n\
             2. 根据用户要求修改读取到的 content。准备保存时可再次调用 read_record_field，获取最新 expected_revision 和 source_file_version，并确认 stale=false。\n\
             3. 调用 mcp__nexora__write_record_field，传入 record_id、field_key、完整的新 content、expected_revision 和 source_file_version，保存为新的不可变字段版本。保存后向用户报告新 revision。\n\
             4. 如果 stale=true、返回 conflict、记录或内容版本变化，不得强行覆盖，不得修改参数绕过冲突；说明情况并请用户从记录页重新打开智能体编辑。\n\
             这些 MCP 工具只能操作当前会话获授权的记录字段，其他记录或字段不可用。"
        );
        if !agent.prompt.trim().is_empty() {
            prompt.push_str("\n\n");
            prompt.push_str(&agent.prompt);
        }
        prompt
    } else {
        agent.prompt.clone()
    };
    if !html_binding_present {
        // 绑定版本的已发布定义决定可用工具；未声明的工具不进入发现列表。
        let spec = serde_json::to_value(agent).unwrap_or_default();
        let capabilities = super::agent_access::capabilities_from_spec(&spec);
        let mut tools: Vec<String> = agent
            .tools
            .iter()
            .filter(|tool| super::tool_service::is_mcp_tool(tool))
            .cloned()
            .collect();
        if capabilities
            .iter()
            .any(|capability| capability == "record.read")
            && !tools.iter().any(|tool| tool == "read_record")
        {
            tools.push("read_record".to_owned());
        }
        mcp.enabled_tools = tools;
        if capabilities
            .iter()
            .any(|capability| capability.starts_with("field."))
        {
            mcp.required = true;
        }
    }
    Ok(RunSpec {
        system_prompt,
        model: ModelBinding {
            model_id,
            display_name: model_name,
        },
        // 字段编辑只允许字段读写 MCP 工具，不挂载整个项目目录、不给容器文件工具。
        environment: if html_binding_present {
            EnvironmentBinding::Empty
        } else {
            environment
        },
        toolbox: if html_binding_present {
            vec![]
        } else {
            runtime_toolbox()
        },
        // Platform read tools now come from the manager's own MCP server;
        // the legacy manager Tool Gateway bindings stay supported for old,
        // already-frozen RunSpecs but are no longer included in new ones.
        mcp_servers: vec![mcp],
        context: ContextPolicy {
            max_context_chars: env_limited("NEXORA_AGENT_CONTEXT_CHARS", 60_000, 8_000, 400_000),
            output_reserve_chars: 8_192,
        },
        limits: RunLimits {
            max_tokens: agent.limits.max_tokens.map(i64::from),
            max_cost: agent.limits.max_cost,
        },
        output: OutputSpec {
            json_schema: agent.output_schema.clone(),
        },
    })
}

type RuntimeRunViewRow = (
    Uuid,
    Uuid,
    i32,
    String,
    Option<String>,
    Option<String>,
    bool,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Value,
);

async fn runtime_new_run_view(tx: &mut Tx, run_id: Uuid) -> Result<Value> {
    let row: RuntimeRunViewRow = sqlx::query_as(
        "SELECT id,thread_id,attempt,status,error_code,error_message,cancel_requested,
           created_at,started_at,finished_at,usage
         FROM agent_runs WHERE id=$1",
    )
    .bind(run_id)
    .fetch_one(&mut **tx)
    .await?;
    Ok(json!({
        "id": row.0,
        "thread_id": row.1,
        "attempt": row.2,
        "state": row.3,
        "error_code": row.4,
        "error_message": row.5,
        "cancel_requested": row.6,
        "created_at": row.7,
        "started_at": row.8,
        "finished_at": row.9,
        "usage": row.10,
    }))
}

async fn validate_attachment_paths(
    tx: &mut Tx,
    workspace: &WorkspaceRow,
    raw_paths: &[String],
) -> Result<Vec<String>> {
    if raw_paths.len() > MAX_ATTACHMENTS {
        return Err(invalid("一次最多携带 5 个附件"));
    }
    let mut paths = Vec::with_capacity(raw_paths.len());
    for raw in raw_paths {
        let path = normalize_rel(raw).map_err(invalid)?;
        if !path.starts_with(ATTACHMENT_PREFIX) || paths.contains(&path) {
            return Err(invalid("附件路径无效或重复"));
        }
        let exists = if let Some(root_id) = workspace.project_workspace_root_id {
            sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM workspace_entries
                 WHERE root_id=$1 AND path=$2 AND kind='file' AND trashed_at IS NULL)",
            )
            .bind(root_id)
            .bind(&path)
            .fetch_one(&mut **tx)
            .await?
        } else {
            let root = workspace_root(workspace)?;
            safe_existing(&root, &path)
                .ok()
                .and_then(|(_, full)| fs::metadata(full).ok())
                .is_some_and(|meta| meta.is_file())
        };
        if !exists {
            return Err(invalid("附件不存在或不属于当前工作空间"));
        }
        paths.push(path);
    }
    Ok(paths)
}

#[allow(clippy::too_many_arguments)]
async fn message_send_active_runtime(
    a: &mut Auth,
    row: &SessionRow,
    workspace: &WorkspaceRow,
    thread_id: Uuid,
    model_id: Uuid,
    model_name: String,
    content: String,
    client_id: String,
    delivery: &str,
    active: RunRow,
    binding: &ChatBinding,
) -> Result<SendView> {
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agent_runtime_inputs
         WHERE thread_id=$1 AND status IN ('queued','pending')",
    )
    .bind(thread_id)
    .fetch_one(&mut *a.tx)
    .await?;
    if pending >= 20 {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "input_queue_full",
            "当前会话最多保留 20 条待处理消息",
        ));
    }
    let position: i64 = sqlx::query_scalar(
        "UPDATE agent_threads SET input_seq=input_seq+1,updated_at=now()
         WHERE id=$1 RETURNING input_seq",
    )
    .bind(thread_id)
    .fetch_one(&mut *a.tx)
    .await?;
    let input_id = Uuid::new_v4();
    let steer = delivery == "steer";
    let target_run_id = if steer {
        active.id
    } else {
        let run_id = Uuid::new_v4();
        let spec = runtime_spec_for_session(
            &mut a.tx,
            model_id,
            model_name,
            workspace,
            row.id,
            &binding.def,
        )
        .await?;
        sqlx::query(
            "INSERT INTO agent_runs(id,tenant_id,thread_id,spec,spec_hash,status,attempt,created_by,input_versions)
             VALUES($1,current_tenant(),$2,$3,'','queued',0,$4,'[]'::jsonb)",
        )
        .bind(run_id)
        .bind(thread_id)
        .bind(serde_json::to_value(spec).map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "invalid_run_spec",
                "无法序列化运行配置",
            )
        })?)
        .bind(a.member)
        .execute(&mut *a.tx)
        .await?;
        mark_chat_run_bound(&mut a.tx, run_id, binding).await?;
        run_id
    };
    sqlx::query(
        "INSERT INTO agent_runtime_inputs(id,tenant_id,thread_id,position,mode,status,target_run_id,content,client_id,created_by)
         VALUES($1,current_tenant(),$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .bind(input_id)
    .bind(thread_id)
    .bind(position)
    .bind(if steer { "steer" } else { "queue" })
    .bind(if steer { "pending" } else { "queued" })
    .bind(target_run_id)
    .bind(content)
    .bind(client_id)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    if !steer {
        sqlx::query("UPDATE agent_runs SET trigger_input_id=$2 WHERE id=$1")
            .bind(target_run_id)
            .bind(input_id)
            .execute(&mut *a.tx)
            .await?;
    }
    let input = super::agent_runtime::load_input(&mut a.tx, input_id)
        .await
        .map_err(super::agent_runtime::rt_error_to_api)?;
    super::agent_runtime::emit_input_updated(&mut a.tx, &input).await?;
    if !steer {
        let new_run = runtime_new_run_view(&mut a.tx, target_run_id).await?;
        append_runtime_compat_event(
            &mut a.tx,
            thread_id,
            Some(target_run_id),
            "run_updated",
            json!({"type": "run_updated", "payload": new_run}),
        )
        .await?;
    }
    let (event_seq, message_seq): (i64, i64) =
        sqlx::query_as("SELECT event_seq,message_seq FROM agent_threads WHERE id=$1")
            .bind(thread_id)
            .fetch_one(&mut *a.tx)
            .await?;
    sqlx::query(
        "UPDATE agent_workspace_sessions SET last_activity_at=now(),updated_at=now(),
           event_seq=$1,message_seq=$2 WHERE id=$3",
    )
    .bind(event_seq)
    .bind(message_seq)
    .bind(row.id)
    .execute(&mut *a.tx)
    .await?;
    let run = runtime_run_for_session_view(&mut a.tx, target_run_id, row.id)
        .await?
        .ok_or_else(not_found)?;
    Ok(SendView {
        message: None,
        input: Some(input),
        run,
    })
}

async fn message_send_runtime(
    a: &mut Auth,
    row: &SessionRow,
    workspace: &WorkspaceRow,
    input: MessageInput,
) -> Result<SendView> {
    let sid = row.id;
    let thread = ensure_runtime_thread(&mut a.tx, row).await?;
    let session_binding = session_chat_binding(&mut a.tx, a.member, a.admin, sid).await?;
    if let Some(client) = input.client_id.as_deref() {
        let existing: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM agent_runtime_messages WHERE thread_id=$1 AND client_id=$2",
        )
        .bind(thread.id)
        .bind(client)
        .fetch_optional(&mut *a.tx)
        .await?;
        if let Some(message_id) = existing {
            let existing_message: Option<MessageRow> =
                sqlx::query_as(&format!("{RUNTIME_MESSAGE_SELECT} WHERE id=$1"))
                    .bind(message_id)
                    .fetch_optional(&mut *a.tx)
                    .await?;
            let Some(existing_message) = existing_message else {
                return Err(not_found());
            };
            let message: MessageView = existing_message.into();
            let run: Option<RunRow> = sqlx::query_as(
                "SELECT id,$2::uuid session_id,
                   CASE WHEN status='starting' THEN 'queued' ELSE status END status,
                   COALESCE(error_message,error_code) error,created_at,started_at,finished_at
                 FROM agent_runs WHERE trigger_message_id=$1",
            )
            .bind(message_id)
            .bind(sid)
            .fetch_optional(&mut *a.tx)
            .await?;
            let run = run.ok_or_else(not_found)?;
            return Ok(SendView {
                message: Some(message),
                input: None,
                run: run.into(),
            });
        }
    }
    let delivery = input.delivery.as_deref().unwrap_or("auto");
    if !["auto", "queue", "steer"].contains(&delivery) {
        return Err(invalid("消息投递方式无效"));
    }
    let attachments =
        validate_attachment_paths(&mut a.tx, workspace, &input.attachment_paths).await?;
    if input.content.trim().is_empty() && attachments.is_empty() {
        return Err(invalid("消息和附件不能同时为空"));
    }
    let mut rendered = input.content.trim().to_owned();
    if !attachments.is_empty() {
        if !rendered.is_empty() {
            rendered.push_str("\n\n");
        }
        rendered.push_str("附件已放入工作空间，可用 read 读取文本或用 bash 处理：\n");
        for path in &attachments {
            rendered.push_str(&format!("- {path}\n"));
        }
    }
    let content = rendered.trim_end().to_owned();
    if content.chars().count() > 30_000 {
        return Err(invalid("消息不能超过 30000 个字符"));
    }
    let model_id = match session_binding.def.model_id {
        Some(model_id) => model_id,
        None => match row.model_id {
            Some(id) => id,
            None => first_model(&mut a.tx)
                .await?
                .ok_or_else(|| invalid("还没有可用模型，请先在模型管理中配置"))?,
        },
    };
    if !active_model_exists(&mut a.tx, model_id).await? {
        return Err(invalid("该智能体版本的模型不可用"));
    }
    let model_name: String = sqlx::query_scalar("SELECT name FROM models WHERE id=$1")
        .bind(model_id)
        .fetch_one(&mut *a.tx)
        .await?;
    let client_id = input
        .client_id
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    sqlx::query("SELECT id FROM agent_threads WHERE id=$1 FOR UPDATE")
        .bind(thread.id)
        .execute(&mut *a.tx)
        .await?;
    if let Some(existing) = sqlx::query_as::<_, super::agent_runtime::InputView>(&format!(
        "SELECT {} FROM agent_runtime_inputs WHERE thread_id=$1 AND client_id=$2",
        super::agent_runtime::INPUT_COLUMNS
    ))
    .bind(thread.id)
    .bind(&client_id)
    .fetch_optional(&mut *a.tx)
    .await?
    {
        let run = runtime_run_for_session_view(&mut a.tx, existing.target_run_id, sid)
            .await?
            .ok_or_else(not_found)?;
        let message = if let Some(message_id) = existing.message_id {
            sqlx::query_as::<_, MessageRow>(&format!("{RUNTIME_MESSAGE_SELECT} WHERE id=$1"))
                .bind(message_id)
                .fetch_optional(&mut *a.tx)
                .await?
                .map(MessageView::from)
        } else {
            None
        };
        return Ok(SendView {
            message,
            input: Some(existing),
            run,
        });
    }
    let active_run = sqlx::query_as::<_, RunRow>(
        "SELECT id,$2::uuid session_id,
           CASE WHEN status='starting' THEN 'queued' ELSE status END status,
           COALESCE(error_message,error_code) error,created_at,started_at,finished_at
         FROM agent_runs WHERE thread_id=$1 AND status IN ('queued','starting','running')
         ORDER BY (status IN ('starting','running')) DESC,created_at,id LIMIT 1",
    )
    .bind(thread.id)
    .bind(sid)
    .fetch_optional(&mut *a.tx)
    .await?;
    if let Some(active) = active_run {
        return message_send_active_runtime(
            a,
            row,
            workspace,
            thread.id,
            model_id,
            model_name,
            content,
            client_id,
            delivery,
            active,
            &session_binding,
        )
        .await;
    }
    let old_title: String =
        sqlx::query_scalar("SELECT title FROM agent_workspace_sessions WHERE id=$1")
            .bind(sid)
            .fetch_one(&mut *a.tx)
            .await?;
    let new_title = if old_title == "新会话" {
        truncate_chars(
            content.lines().next().unwrap_or(content.as_str()).trim(),
            28,
        )
    } else {
        old_title
    };
    let seq: i64 = sqlx::query_scalar(
        "UPDATE agent_threads SET message_seq=message_seq+1,updated_at=now()
         WHERE id=$1 RETURNING message_seq",
    )
    .bind(thread.id)
    .fetch_one(&mut *a.tx)
    .await?;
    let message_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO agent_runtime_messages(id,tenant_id,thread_id,seq,role,content,status,client_id,created_at)
         VALUES($1,current_tenant(),$2,$3,'user',$4,'complete',$5,now())",
    )
    .bind(message_id)
    .bind(thread.id)
    .bind(seq)
    .bind(content)
    .bind(&client_id)
    .execute(&mut *a.tx)
    .await?;
    let spec = runtime_spec_for_session(
        &mut a.tx,
        model_id,
        model_name,
        workspace,
        sid,
        &session_binding.def,
    )
    .await?;
    let run_id = super::agent_runtime::enqueue(
        &mut a.tx,
        thread.id,
        message_id,
        a.member,
        &spec,
        &json!([]),
    )
    .await?;
    mark_chat_run_bound(&mut a.tx, run_id, &session_binding).await?;
    sqlx::query(
        "UPDATE agent_workspace_sessions SET title=$1,model_id=$2,last_activity_at=now(),
           updated_at=now() WHERE id=$3",
    )
    .bind(&new_title)
    .bind(model_id)
    .bind(sid)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query("UPDATE agent_threads SET title=$1,updated_at=now() WHERE id=$2")
        .bind(&new_title)
        .bind(thread.id)
        .execute(&mut *a.tx)
        .await?;
    let message_row: MessageRow = sqlx::query_as(&format!("{RUNTIME_MESSAGE_SELECT} WHERE id=$1"))
        .bind(message_id)
        .fetch_one(&mut *a.tx)
        .await?;
    let message: MessageView = message_row.into();
    let message_json = serde_json::to_value(&message).unwrap_or(Value::Null);
    append_runtime_compat_event(
        &mut a.tx,
        thread.id,
        Some(run_id),
        "message_created",
        json!({"type": "message_created", "payload": {"message": message_json}}),
    )
    .await?;
    let new_run_view = runtime_new_run_view(&mut a.tx, run_id).await?;
    append_runtime_compat_event(
        &mut a.tx,
        thread.id,
        Some(run_id),
        "run_updated",
        json!({"type": "run_updated", "payload": new_run_view}),
    )
    .await?;
    let (event_seq, message_seq): (i64, i64) =
        sqlx::query_as("SELECT event_seq,message_seq FROM agent_threads WHERE id=$1")
            .bind(thread.id)
            .fetch_one(&mut *a.tx)
            .await?;
    sqlx::query("UPDATE agent_workspace_sessions SET event_seq=$1,message_seq=$2 WHERE id=$3")
        .bind(event_seq)
        .bind(message_seq)
        .bind(sid)
        .execute(&mut *a.tx)
        .await?;
    let run_view = runtime_run_for_session_view(&mut a.tx, run_id, sid)
        .await?
        .ok_or_else(not_found)?;
    Ok(SendView {
        message: Some(message),
        input: None,
        run: run_view,
    })
}

#[derive(Serialize, ToSchema)]
pub(super) struct RecordHtmlSessionView {
    pub workspace_id: Uuid,
    pub session_id: Uuid,
    pub file_path: String,
    pub revision: i32,
}

/// Create the user's managed project workspace, bind exactly one HTML field,
/// and seed its working copy. The first Run starts only when the user sends a
/// message. The caller has already checked normal record-update permission and
/// supplied bytes read from the current immutable field version.
#[allow(clippy::too_many_arguments)]
pub(super) async fn create_record_html_session(
    a: &mut Auth,
    project_id: Uuid,
    record_id: Uuid,
    field_key: &str,
    field_name: &str,
    record_title: &str,
    revision: i32,
    bytes: &[u8],
    binding_id: Uuid,
) -> Result<RecordHtmlSessionView> {
    let actor_name = a.profile_name().to_owned();
    let root_id =
        super::workspace::ensure_user_agent_root(&mut a.tx, project_id, a.member, &actor_name)
            .await?
            .ok_or_else(forbidden)?;
    let workspace_view =
        ensure_project_workspace_for_root(&mut a.tx, root_id, a.member, &actor_name)
            .await?
            .ok_or_else(forbidden)?;
    let (workspace, _) =
        accessible_workspace(&mut a.tx, workspace_view.id, a.member, "editor").await?;
    let binding =
        load_chat_binding(&mut a.tx, a.member, a.admin, binding_id, None, "field_edit").await?;
    let model_id = match binding.def.model_id {
        Some(model_id) => {
            if !active_model_exists(&mut a.tx, model_id).await? {
                return Err(invalid("该智能体版本的模型不可用"));
            }
            model_id
        }
        None => {
            let model_id = first_model(&mut a.tx)
                .await?
                .ok_or_else(|| invalid("还没有可用模型，请先在模型管理中配置"))?;
            if !active_model_exists(&mut a.tx, model_id).await? {
                return Err(invalid("当前没有可用模型，请先在模型管理中配置"));
            }
            model_id
        }
    };
    let session_id = Uuid::new_v4();
    let title = truncate_chars(&format!("编辑 {field_name} · {record_title}"), 80);
    sqlx::query(
        "INSERT INTO agent_workspace_sessions(id,tenant_id,workspace_id,title,model_id,created_by,
           binding_id,binding_revision)
         VALUES($1,current_tenant(),$2,$3,$4,$5,$6,$7)",
    )
    .bind(session_id)
    .bind(workspace.id)
    .bind(&title)
    .bind(model_id)
    .bind(a.member)
    .bind(binding.binding_id)
    .bind(binding.binding_revision)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO agent_threads(id,tenant_id,origin_kind,origin_id,title,created_by,
           binding_id,binding_revision,kind)
         VALUES($1,current_tenant(),'workspace_session',$2,$3,$4,$5,$6,'chat')",
    )
    .bind(Uuid::new_v4())
    .bind(session_id)
    .bind(&title)
    .bind(a.member)
    .bind(binding.binding_id)
    .bind(binding.binding_revision)
    .execute(&mut *a.tx)
    .await?;
    let content_hash = super::workspace::seed_record_html(
        &mut a.tx,
        project_id,
        root_id,
        session_id,
        bytes,
        a.member,
        &actor_name,
    )
    .await?;
    let file_path = format!(
        "{}{session_id}/content.html",
        super::html_store::AGENT_HTML_PREFIX
    );
    sqlx::query(
        "INSERT INTO record_html_edit_sessions(tenant_id,session_id,project_id,record_id,field_key,
           workspace_root_id,file_path,base_revision,last_saved_revision,last_saved_content_hash,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$7,$8,$9)",
    )
    .bind(session_id)
    .bind(project_id)
    .bind(record_id)
    .bind(field_key)
    .bind(root_id)
    .bind(&file_path)
    .bind(revision)
    .bind(&content_hash)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    Ok(RecordHtmlSessionView {
        workspace_id: workspace.id,
        session_id,
        file_path,
        revision,
    })
}

#[derive(Deserialize, ToSchema)]
struct AnswerInput {
    answer: String,
}

#[utoipa::path(operation_id="agent_workspace_question_answer",post,path="/agent-workspaces/{ws}/sessions/{sid}/questions/{question}/answer",params(("ws"=Uuid, Path),("sid"=Uuid, Path),("question"=Uuid, Path)),request_body=AnswerInput,responses((status=200,body=super::agent_runtime::QuestionView),(status=403),(status=404),(status=409),(status=422)))]
async fn question_answer(
    mut a: Auth,
    AxumPath((ws, sid, question_id)): AxumPath<(Uuid, Uuid, Uuid)>,
    Json(input): Json<AnswerInput>,
) -> Result<Json<super::agent_runtime::QuestionView>> {
    a = require_agent_access(a).await?;
    accessible_workspace(&mut a.tx, ws, a.member, "editor").await?;
    let Some(session) = load_session_row(&mut a.tx, sid).await? else {
        return Err(not_found());
    };
    if session.workspace_id != ws {
        return Err(not_found());
    }
    let answer = input.answer.trim();
    if answer.is_empty() || answer.chars().count() > 4000 {
        return Err(invalid("回答应为 1 到 4000 个字符"));
    }
    let question: Option<super::agent_runtime::QuestionView> = sqlx::query_as(&format!(
        "UPDATE agent_runtime_questions q SET status='answered',answer=$2,answered_at=now()
         WHERE q.id=$1 AND q.status='pending'
           AND (q.options='[]'::jsonb OR q.options @> to_jsonb($2::text))
           AND EXISTS(SELECT 1 FROM agent_runs r
             JOIN agent_threads t ON t.id=r.thread_id
             WHERE r.id=q.run_id AND t.origin_kind='workspace_session' AND t.origin_id=$3)
         RETURNING {}",
        super::agent_runtime::QUESTION_COLUMNS
    ))
    .bind(question_id)
    .bind(answer)
    .bind(sid)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(question) = question else {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "question_unavailable",
            "问题已回答、已取消，或回答不在选项中",
        ));
    };
    super::agent_runtime::emit_question_event(&mut a.tx, &question).await?;
    a.finish_audit("agent_workspace.question.answer", question_id.to_string())
        .await?;
    Ok(Json(question))
}

#[utoipa::path(operation_id="agent_workspace_message_send",post,path="/agent-workspaces/{ws}/sessions/{sid}/messages",params(("ws"=Uuid, Path),("sid"=Uuid, Path)),request_body=MessageInput,responses((status=202,body=SendView),(status=403),(status=404),(status=409),(status=422)))]
async fn message_send(
    mut a: Auth,
    AxumPath((ws, sid)): AxumPath<(Uuid, Uuid)>,
    Json(input): Json<MessageInput>,
) -> Result<(StatusCode, Json<SendView>)> {
    a = require_agent_access(a).await?;
    let (workspace, _) = accessible_workspace(&mut a.tx, ws, a.member, "editor").await?;
    let Some(row) = load_session_row(&mut a.tx, sid).await? else {
        return Err(not_found());
    };
    if row.workspace_id != ws {
        return Err(not_found());
    }
    let archived: Option<DateTime<Utc>> =
        sqlx::query_scalar("SELECT archived_at FROM agent_workspace_sessions WHERE id=$1")
            .bind(sid)
            .fetch_one(&mut *a.tx)
            .await?;
    if archived.is_some() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "session_archived",
            "会话已归档",
        ));
    }
    let view = message_send_runtime(&mut a, &row, &workspace, input).await?;
    a.finish_audit("agent_workspace.message.send", format!("{sid}"))
        .await?;
    Ok((StatusCode::ACCEPTED, Json(view)))
}

async fn authorize_workspace_input(
    a: &mut Auth,
    input_id: Uuid,
) -> Result<super::agent_runtime::InputView> {
    let input = super::agent_runtime::load_input(&mut a.tx, input_id)
        .await
        .map_err(super::agent_runtime::rt_error_to_api)?;
    let session_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT origin_id FROM agent_threads
         WHERE id=$1 AND origin_kind='workspace_session'",
    )
    .bind(input.thread_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(session_id) = session_id else {
        return Err(not_found());
    };
    let Some(session) = load_session_row(&mut a.tx, session_id).await? else {
        return Err(not_found());
    };
    accessible_workspace(&mut a.tx, session.workspace_id, a.member, "editor").await?;
    sqlx::query("SELECT id FROM agent_threads WHERE id=$1 FOR UPDATE")
        .bind(input.thread_id)
        .execute(&mut *a.tx)
        .await?;
    sqlx::query_as::<_, super::agent_runtime::InputView>(&format!(
        "SELECT {} FROM agent_runtime_inputs WHERE id=$1 AND thread_id=$2",
        super::agent_runtime::INPUT_COLUMNS
    ))
    .bind(input_id)
    .bind(input.thread_id)
    .fetch_optional(&mut *a.tx)
    .await?
    .ok_or_else(not_found)
}

#[utoipa::path(operation_id="agent_workspace_input_steer",post,path="/agent-workspace-inputs/{input}/steer",params(("input"=Uuid, Path)),responses((status=200,body=super::agent_runtime::InputView),(status=403),(status=404),(status=409)))]
async fn input_steer(
    mut a: Auth,
    AxumPath(input_id): AxumPath<Uuid>,
) -> Result<Json<super::agent_runtime::InputView>> {
    a = require_agent_access(a).await?;
    let input = authorize_workspace_input(&mut a, input_id).await?;
    if input.status == "pending" {
        return Ok(Json(input));
    }
    if input.status != "queued" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "input_not_promotable",
            "只有排队中的消息可以立即发送",
        ));
    }
    let target_run: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM agent_runs
         WHERE thread_id=$1 AND status IN ('starting','running')
         ORDER BY created_at,id LIMIT 1",
    )
    .bind(input.thread_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(target_run) = target_run else {
        // The active run ended while the request was in flight. Its original
        // queued run is still the correct delivery vehicle.
        return Ok(Json(input));
    };
    let paused: bool =
        sqlx::query_scalar("SELECT input_queue_paused FROM agent_threads WHERE id=$1")
            .bind(input.thread_id)
            .fetch_one(&mut *a.tx)
            .await?;
    sqlx::query(
        "UPDATE agent_runtime_inputs SET mode='steer',status='pending',target_run_id=$2
         WHERE id=$1 AND status='queued'",
    )
    .bind(input.id)
    .bind(target_run)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query("UPDATE agent_runs SET trigger_input_id=NULL WHERE id=$1 AND trigger_input_id=$2")
        .bind(input.target_run_id)
        .bind(input.id)
        .execute(&mut *a.tx)
        .await?;
    super::agent_runtime::cancel_run(&mut a.tx, input.target_run_id).await?;
    // Cancelling the now-empty queued run must not pause the remaining inbox.
    sqlx::query("UPDATE agent_threads SET input_queue_paused=$2 WHERE id=$1")
        .bind(input.thread_id)
        .bind(paused)
        .execute(&mut *a.tx)
        .await?;
    super::agent_runtime::emit_input_queue_updated(
        &mut a.tx,
        input.thread_id,
        input.target_run_id,
        paused,
    )
    .await?;
    let input = super::agent_runtime::load_input(&mut a.tx, input_id)
        .await
        .map_err(super::agent_runtime::rt_error_to_api)?;
    super::agent_runtime::emit_input_updated(&mut a.tx, &input).await?;
    a.finish_audit("agent_workspace.input.steer", input_id.to_string())
        .await?;
    Ok(Json(input))
}

#[utoipa::path(operation_id="agent_workspace_input_cancel",post,path="/agent-workspace-inputs/{input}/cancel",params(("input"=Uuid, Path)),responses((status=200,body=super::agent_runtime::InputView),(status=403),(status=404),(status=409)))]
async fn input_cancel(
    mut a: Auth,
    AxumPath(input_id): AxumPath<Uuid>,
) -> Result<Json<super::agent_runtime::InputView>> {
    a = require_agent_access(a).await?;
    let input = authorize_workspace_input(&mut a, input_id).await?;
    if input.status == "cancelled" {
        return Ok(Json(input));
    }
    if input.status == "delivered" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "input_delivered",
            "消息已投递，不能取消",
        ));
    }
    let paused: bool =
        sqlx::query_scalar("SELECT input_queue_paused FROM agent_threads WHERE id=$1")
            .bind(input.thread_id)
            .fetch_one(&mut *a.tx)
            .await?;
    sqlx::query("UPDATE agent_runtime_inputs SET status='cancelled' WHERE id=$1")
        .bind(input.id)
        .execute(&mut *a.tx)
        .await?;
    if input.status == "queued" {
        super::agent_runtime::cancel_run(&mut a.tx, input.target_run_id).await?;
        // Removing one queued message does not stop the rest of the inbox.
        sqlx::query("UPDATE agent_threads SET input_queue_paused=$2 WHERE id=$1")
            .bind(input.thread_id)
            .bind(paused)
            .execute(&mut *a.tx)
            .await?;
        super::agent_runtime::emit_input_queue_updated(
            &mut a.tx,
            input.thread_id,
            input.target_run_id,
            paused,
        )
        .await?;
    }
    let input = super::agent_runtime::load_input(&mut a.tx, input_id)
        .await
        .map_err(super::agent_runtime::rt_error_to_api)?;
    super::agent_runtime::emit_input_updated(&mut a.tx, &input).await?;
    a.finish_audit("agent_workspace.input.cancel", input_id.to_string())
        .await?;
    Ok(Json(input))
}

#[utoipa::path(operation_id="agent_workspace_input_queue_resume",post,path="/agent-workspaces/{ws}/sessions/{sid}/input-queue/resume",params(("ws"=Uuid, Path),("sid"=Uuid, Path)),responses((status=200,body=Change),(status=403),(status=404),(status=409)))]
async fn input_queue_resume(
    mut a: Auth,
    AxumPath((ws, sid)): AxumPath<(Uuid, Uuid)>,
) -> Result<Json<Change>> {
    a = require_agent_access(a).await?;
    accessible_workspace(&mut a.tx, ws, a.member, "editor").await?;
    let Some(session) = load_session_row(&mut a.tx, sid).await? else {
        return Err(not_found());
    };
    if session.workspace_id != ws {
        return Err(not_found());
    }
    let archived: Option<DateTime<Utc>> =
        sqlx::query_scalar("SELECT archived_at FROM agent_workspace_sessions WHERE id=$1")
            .bind(sid)
            .fetch_one(&mut *a.tx)
            .await?;
    if archived.is_some() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "session_archived",
            "会话已归档",
        ));
    }
    let thread = ensure_runtime_thread(&mut a.tx, &session).await?;
    sqlx::query("UPDATE agent_threads SET input_queue_paused=false,updated_at=now() WHERE id=$1")
        .bind(thread.id)
        .execute(&mut *a.tx)
        .await?;
    let event_run: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM agent_runs WHERE thread_id=$1 ORDER BY created_at DESC,id DESC LIMIT 1",
    )
    .bind(thread.id)
    .fetch_optional(&mut *a.tx)
    .await?;
    if let Some(run_id) = event_run {
        super::agent_runtime::emit_input_queue_updated(&mut a.tx, thread.id, run_id, false).await?;
    }
    a.finish("agent_workspace.input_queue.resume", sid).await
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct StreamQuery {
    after: Option<i64>,
}

#[derive(Clone, FromRow)]
struct EventRow {
    seq: i64,
    kind: String,
    payload: Value,
    created_at: DateTime<Utc>,
}

async fn next_events(
    pool: &sqlx::PgPool,
    tenant: Uuid,
    workspace_id: Uuid,
    member: Uuid,
    session_id: Uuid,
    after: i64,
) -> Result<Option<Vec<EventRow>>> {
    let mut tx = pool.begin().await?;
    scope(&mut tx, tenant).await?;
    if accessible_workspace(&mut tx, workspace_id, member, "viewer")
        .await
        .is_err()
    {
        tx.commit().await?;
        return Ok(None);
    }
    let belongs: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM agent_workspace_sessions
         WHERE id=$1 AND workspace_id=$2)",
    )
    .bind(session_id)
    .bind(workspace_id)
    .fetch_one(&mut *tx)
    .await?;
    if !belongs {
        tx.commit().await?;
        return Ok(None);
    }
    let rows: Vec<EventRow> =
        if let Some(thread) = runtime_thread_for_session(&mut tx, session_id).await? {
            let raw: Vec<(i64, String, Value, DateTime<Utc>)> = sqlx::query_as(
                "SELECT seq,type,payload,created_at FROM agent_runtime_events
             WHERE thread_id=$1 AND seq>$2 ORDER BY seq LIMIT 200",
            )
            .bind(thread.id)
            .bind(after)
            .fetch_all(&mut *tx)
            .await?;
            raw.into_iter()
                .map(|(seq, kind, payload, created_at)| {
                    let (kind, payload) = legacy_runtime_event(session_id, &kind, &payload);
                    EventRow {
                        seq,
                        kind,
                        payload,
                        created_at,
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
    tx.commit().await?;
    Ok(Some(rows))
}

/// Translates the unified runtime event payload into the dot-named SSE
/// envelopes the existing Agent-workspace frontend already subscribes to.
fn legacy_runtime_event(session_id: Uuid, kind: &str, payload: &Value) -> (String, Value) {
    match kind {
        "message_created" | "message_completed" => {
            let message = payload
                .get("payload")
                .and_then(|value| value.get("message"))
                .cloned()
                .unwrap_or(Value::Null);
            let legacy = if kind == "message_created" {
                "message.created"
            } else {
                "message.completed"
            };
            (legacy.to_owned(), message)
        }
        "message_delta" => (
            "message.delta".to_owned(),
            payload.get("payload").cloned().unwrap_or(Value::Null),
        ),
        "run_updated" => {
            let event = payload.get("payload").cloned().unwrap_or(Value::Null);
            let state = event.get("state").and_then(Value::as_str).unwrap_or("");
            let status = if state == "starting" { "queued" } else { state };
            let error = event
                .get("error_message")
                .and_then(Value::as_str)
                .or_else(|| event.get("error_code").and_then(Value::as_str))
                .map(Value::from)
                .unwrap_or(Value::Null);
            (
                "run.updated".to_owned(),
                json!({
                    "id": event.get("id").cloned().unwrap_or(Value::Null),
                    "session_id": session_id,
                    "status": status,
                    "error": error,
                    "created_at": event.get("created_at").cloned().unwrap_or(Value::Null),
                    "started_at": event.get("started_at").cloned().unwrap_or(Value::Null),
                    "finished_at": event.get("finished_at").cloned().unwrap_or(Value::Null),
                }),
            )
        }
        "input_updated" => (
            "input.updated".to_owned(),
            payload.get("input").cloned().unwrap_or(Value::Null),
        ),
        "input_queue_updated" => (
            "input_queue.updated".to_owned(),
            json!({"paused": payload.get("paused").cloned().unwrap_or(Value::Bool(false))}),
        ),
        _ => (kind.to_owned(), payload.clone()),
    }
}

#[utoipa::path(operation_id="agent_workspace_session_stream",get,path="/agent-workspaces/{ws}/sessions/{sid}/stream",params(("ws"=Uuid, Path),("sid"=Uuid, Path),StreamQuery),responses((status=200),(status=403),(status=404)))]
async fn session_stream(
    mut a: Auth,
    AxumPath((ws, sid)): AxumPath<(Uuid, Uuid)>,
    Query(query): Query<StreamQuery>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = std::result::Result<SseEvent, Infallible>>>> {
    a = require_agent_access(a).await?;
    accessible_workspace(&mut a.tx, ws, a.member, "viewer").await?;
    let session_ws: Uuid =
        sqlx::query_scalar("SELECT workspace_id FROM agent_workspace_sessions WHERE id=$1")
            .bind(sid)
            .fetch_optional(&mut *a.tx)
            .await?
            .ok_or_else(not_found)?;
    if session_ws != ws {
        return Err(not_found());
    }
    let latest: i64 = if let Some(thread) = runtime_thread_for_session(&mut a.tx, sid).await? {
        thread.event_seq
    } else {
        sqlx::query_scalar("SELECT event_seq FROM agent_workspace_sessions WHERE id=$1")
            .bind(sid)
            .fetch_one(&mut *a.tx)
            .await?
    };
    let last = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<i64>().ok())
        .or(query.after)
        .unwrap_or(latest)
        .max(0);
    let pool = a.pool.clone();
    let tenant = a.tenant;
    let member = a.member;
    drop(a);
    let stream = unfold(
        (pool, tenant, ws, member, sid, last),
        |(pool, tenant, ws, member, sid, last)| async move {
            loop {
                match next_events(&pool, tenant, ws, member, sid, last).await {
                    Ok(Some(events)) if !events.is_empty() => {
                        let mut iter = events.into_iter();
                        let event = iter.next().unwrap();
                        let seq = event.seq;
                        let data = serde_json::to_string(&json!({
                            "seq":event.seq,
                            "type":event.kind,
                            "payload":event.payload,
                            "created_at":event.created_at,
                        }))
                        .unwrap_or_default();
                        let sse = SseEvent::default()
                            .id(seq.to_string())
                            .event(event.kind)
                            .data(data);
                        return Some((
                            Ok::<SseEvent, Infallible>(sse),
                            (pool, tenant, ws, member, sid, seq),
                        ));
                    }
                    Ok(Some(_)) => tokio::time::sleep(Duration::from_millis(350)).await,
                    Ok(None) => return None,
                    Err(_) => tokio::time::sleep(Duration::from_secs(2)).await,
                }
            }
        },
    );
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

// ---- Runs -----------------------------------------------------------------

#[utoipa::path(operation_id="agent_workspace_run_cancel",post,path="/agent-workspace-runs/{run}/cancel",params(("run"=Uuid, Path)),responses((status=200,body=Change),(status=403),(status=404)))]
async fn run_cancel(mut a: Auth, AxumPath(run): AxumPath<Uuid>) -> Result<Json<Change>> {
    a = require_agent_access(a).await?;
    let runtime: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT r.thread_id,t.origin_id FROM agent_runs r
         JOIN agent_threads t ON t.id=r.thread_id AND t.origin_kind='workspace_session'
         WHERE r.id=$1",
    )
    .bind(run)
    .fetch_optional(&mut *a.tx)
    .await?;
    if let Some((_thread_id, session_id)) = runtime {
        let Some(session) = load_session_row(&mut a.tx, session_id).await? else {
            return Err(not_found());
        };
        accessible_workspace(&mut a.tx, session.workspace_id, a.member, "editor").await?;
        super::agent_runtime::cancel_run(&mut a.tx, run).await?;
        return a.finish("agent_workspace.run.cancel", run).await;
    }
    Err(not_found())
}

#[utoipa::path(operation_id="agent_workspace_run_resume",post,path="/agent-workspace-runs/{run}/resume",params(("run"=Uuid, Path)),responses((status=200,body=Change),(status=403),(status=404),(status=409)))]
async fn run_resume(mut a: Auth, AxumPath(run): AxumPath<Uuid>) -> Result<Json<Change>> {
    a = require_agent_access(a).await?;
    authorize_workspace_run(&mut a, run, "editor").await?;
    super::agent_runtime::resume_run(&mut a.tx, run).await?;
    a.finish("agent_workspace.run.resume", run).await
}

/// Resolves a runtime run to its workspace session and checks access, so all
/// workspace members can watch and stop command tasks of shared sessions.
async fn authorize_workspace_run(a: &mut Auth, run: Uuid, role: &str) -> Result<Uuid> {
    let session_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT t.origin_id FROM agent_runs r
         JOIN agent_threads t ON t.id=r.thread_id AND t.origin_kind='workspace_session'
         WHERE r.id=$1",
    )
    .bind(run)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(session_id) = session_id else {
        return Err(not_found());
    };
    let Some(session) = load_session_row(&mut a.tx, session_id).await? else {
        return Err(not_found());
    };
    accessible_workspace(&mut a.tx, session.workspace_id, a.member, role).await?;
    Ok(session_id)
}

#[utoipa::path(operation_id="agent_workspace_run_tasks",get,path="/agent-workspace-runs/{run}/tasks",params(("run"=Uuid, Path)),responses((status=200),(status=403),(status=404)))]
async fn run_tasks(a: Auth, AxumPath(run): AxumPath<Uuid>) -> Result<Json<Value>> {
    let mut a = require_agent_access(a).await?;
    authorize_workspace_run(&mut a, run, "viewer").await?;
    let rows = sqlx::query_as::<_, super::agent_runtime::RuntimeTaskRow>(&format!(
        "SELECT {} FROM agent_runtime_tasks WHERE run_id=$1
         ORDER BY (state='running') DESC,created_at DESC LIMIT 100",
        super::agent_runtime::RUNTIME_TASK_COLUMNS
    ))
    .bind(run)
    .fetch_all(&mut *a.tx)
    .await?;
    a.tx.commit().await?;
    Ok(Json(json!({"tasks": rows})))
}

#[utoipa::path(operation_id="agent_workspace_run_task_stop",post,path="/agent-workspace-runs/{run}/tasks/{task}/stop",params(("run"=Uuid, Path),("task"=Uuid, Path)),responses((status=200,body=Change),(status=403),(status=404),(status=409)))]
async fn run_task_stop(
    a: Auth,
    AxumPath((run, task)): AxumPath<(Uuid, Uuid)>,
) -> Result<Json<Change>> {
    let mut a = require_agent_access(a).await?;
    authorize_workspace_run(&mut a, run, "editor").await?;
    let updated = sqlx::query(
        "UPDATE agent_runtime_tasks SET cancel_requested=true,updated_at=now()
         WHERE run_id=$1 AND task_id=$2 AND state='running'",
    )
    .bind(run)
    .bind(task)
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
    a.finish("agent_workspace.run.task.stop", task.to_string())
        .await
}

// ---- Members --------------------------------------------------------------
#[derive(Serialize, ToSchema, FromRow)]
struct MemberView {
    membership_id: Uuid,
    name: String,
    username: String,
    role: String,
}

#[derive(Deserialize, ToSchema)]
struct MemberInput {
    membership_id: Uuid,
    role: String,
}

#[utoipa::path(operation_id="agent_workspace_members_list",get,path="/agent-workspaces/{ws}/members",params(("ws"=Uuid, Path)),responses((status=200,body=[MemberView]),(status=403),(status=404)))]
async fn members_list(mut a: Auth, AxumPath(ws): AxumPath<Uuid>) -> Result<Json<Vec<MemberView>>> {
    a = require_agent_access(a).await?;
    accessible_workspace(&mut a.tx, ws, a.member, "viewer").await?;
    let rows = sqlx::query_as(
        "SELECT m.membership_id,c.name,u.username,m.role
         FROM agent_workspace_members m JOIN memberships c ON c.id=m.membership_id
         JOIN users u ON u.id=c.user_id WHERE m.workspace_id=$1 ORDER BY c.name",
    )
    .bind(ws)
    .fetch_all(&mut *a.tx)
    .await?;
    Ok(Json(rows))
}

#[utoipa::path(operation_id="agent_workspace_member_upsert",post,path="/agent-workspaces/{ws}/members",params(("ws"=Uuid, Path)),request_body=MemberInput,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn member_upsert(
    mut a: Auth,
    AxumPath(ws): AxumPath<Uuid>,
    Json(input): Json<MemberInput>,
) -> Result<Json<Change>> {
    a = require_agent_access(a).await?;
    accessible_workspace(&mut a.tx, ws, a.member, "admin").await?;
    if !["viewer", "editor", "admin"].contains(&input.role.as_str()) {
        return Err(invalid("成员角色无效"));
    }
    let active: Option<bool> = sqlx::query_scalar("SELECT active FROM memberships WHERE id=$1")
        .bind(input.membership_id)
        .fetch_optional(&mut *a.tx)
        .await?;
    let Some(active) = active else {
        return Err(invalid("成员不存在"));
    };
    if !active {
        return Err(invalid("成员已停用"));
    }
    let previous_role: Option<String> = sqlx::query_scalar(
        "SELECT role FROM agent_workspace_members WHERE workspace_id=$1 AND membership_id=$2",
    )
    .bind(ws)
    .bind(input.membership_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    if previous_role.as_deref() == Some("admin") && input.role != "admin" {
        let admin_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM agent_workspace_members WHERE workspace_id=$1 AND role='admin'",
        )
        .bind(ws)
        .fetch_one(&mut *a.tx)
        .await?;
        if admin_count <= 1 {
            return Err(Error::new(
                StatusCode::CONFLICT,
                "last_admin",
                "工作空间至少要保留一名管理员",
            ));
        }
    }
    sqlx::query(
        "INSERT INTO agent_workspace_members(tenant_id,workspace_id,membership_id,role,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4)
         ON CONFLICT(workspace_id,membership_id) DO UPDATE SET role=EXCLUDED.role",
    )
    .bind(ws)
    .bind(input.membership_id)
    .bind(&input.role)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    if input.role == "viewer" {
        super::agent_runtime::cancel_workspace_member(&mut a.tx, ws, input.membership_id).await?;
    }
    a.finish("agent_workspace.member.upsert", ws).await
}

#[utoipa::path(operation_id="agent_workspace_member_delete",delete,path="/agent-workspaces/{ws}/members/{member}",params(("ws"=Uuid, Path),("member"=Uuid, Path)),responses((status=200,body=Change),(status=403),(status=404),(status=409)))]
async fn member_delete(
    mut a: Auth,
    AxumPath((ws, member)): AxumPath<(Uuid, Uuid)>,
) -> Result<Json<Change>> {
    a = require_agent_access(a).await?;
    accessible_workspace(&mut a.tx, ws, a.member, "admin").await?;
    let admin_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agent_workspace_members WHERE workspace_id=$1 AND role='admin'",
    )
    .bind(ws)
    .fetch_one(&mut *a.tx)
    .await?;
    let target_role: Option<String> = sqlx::query_scalar(
        "SELECT role FROM agent_workspace_members WHERE workspace_id=$1 AND membership_id=$2",
    )
    .bind(ws)
    .bind(member)
    .fetch_optional(&mut *a.tx)
    .await?;
    if target_role.is_none() {
        return Err(not_found());
    }
    if target_role.as_deref() == Some("admin") && admin_count <= 1 {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "last_admin",
            "工作空间至少要保留一名管理员",
        ));
    }
    sqlx::query("DELETE FROM agent_workspace_members WHERE workspace_id=$1 AND membership_id=$2")
        .bind(ws)
        .bind(member)
        .execute(&mut *a.tx)
        .await?;
    super::agent_runtime::cancel_workspace_member(&mut a.tx, ws, member).await?;
    a.finish("agent_workspace.member.delete", ws).await
}

#[cfg(test)]
mod runtime_compat_tests {
    use super::*;

    #[test]
    fn runtime_events_translate_to_legacy_sse_shapes() {
        let session = Uuid::new_v4();
        let (kind, payload) = legacy_runtime_event(
            session,
            "message_created",
            &json!({"type":"message_created","payload":{"message":{"id":"m1","content":"hi"}}}),
        );
        assert_eq!(kind, "message.created");
        assert_eq!(payload["content"], "hi");

        let (kind, payload) = legacy_runtime_event(
            session,
            "message_delta",
            &json!({"type":"message_delta","payload":{"message_id":"m1","delta":"x"}}),
        );
        assert_eq!(kind, "message.delta");
        assert_eq!(payload["message_id"], "m1");

        let (kind, payload) = legacy_runtime_event(
            session,
            "run_updated",
            &json!({"type":"run_updated","payload":{
                "id":"r1","state":"starting","error_code":null,"error_message":null,
                "created_at":"2026-12-18T00:00:00Z","started_at":null,"finished_at":null
            }}),
        );
        assert_eq!(kind, "run.updated");
        assert_eq!(payload["status"], "queued");
        assert_eq!(payload["session_id"], session.to_string());

        let (kind, payload) =
            legacy_runtime_event(session, "tool_started", &json!({"type":"tool_started"}));
        assert_eq!(kind, "tool_started");
        assert_eq!(payload["type"], "tool_started");
    }
}
