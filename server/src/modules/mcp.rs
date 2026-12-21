//! MCP (Model Context Protocol) server and Bearer-token management.
//!
//! The public MCP endpoint exposes scoped platform read tools and ordinary
//! record writes from [`super::tool_service`] to arbitrary MCP clients.
//! Management endpoints below create/rotate/revoke authentication tokens.

use super::*;
use axum::{
    Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Extension, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::FromRow;
use std::time::Instant;
use utoipa::ToSchema;
use uuid::Uuid;

const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
const MCP_TOKEN_PREFIX: &str = "nxmcp_";
const MCP_TOKEN_LIMIT: i64 = 100;
/// Environment variable the manager uses to hand a Run's scoped MCP token to
/// the agent runtime when starting its attempt.
pub(crate) const RUNTIME_MCP_TOKEN_ENV: &str = "NEXORA_MCP_TOKEN";

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(mcp_tokens, mcp_token_create))
        .routes(routes!(mcp_tools))
        .routes(routes!(mcp_token_rotate, mcp_token_delete))
}

/// Public MCP transport route. This is merged outside `/api/v1` in `lib.rs`.
pub fn extra_router() -> Router<App> {
    Router::new()
        .route("/mcp", post(mcp_endpoint))
        .layer(DefaultBodyLimit::max(3 * 1024 * 1024))
}

/// A started receipt is only visible after its transaction commits. If the
/// process then crashes before recording the outcome, never replay the write:
/// mark it uncertain for explicit reconciliation.
pub(crate) async fn expire_stale_invocations(
    tx: &mut Tx,
) -> std::result::Result<usize, sqlx::Error> {
    let count = sqlx::query(
        "UPDATE mcp_tool_invocations SET status='uncertain',error_code='tool_result_uncertain',
           error_message='调用中断，结果未知，未自动重放',completed_at=now(),updated_at=now()
         WHERE status='started' AND updated_at < now() - interval '15 minutes'",
    )
    .execute(&mut **tx)
    .await?
    .rows_affected();
    Ok(count as usize)
}

#[derive(Serialize, ToSchema, FromRow)]
struct McpTokenView {
    id: Uuid,
    name: String,
    token_prefix: String,
    membership_id: Uuid,
    owner_name: String,
    allowed_tools: Vec<String>,
    project_ids: Vec<Uuid>,
    workspace_ids: Vec<Uuid>,
    repository_ids: Vec<Uuid>,
    knowledge_base_ids: Vec<Uuid>,
    expires_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
    last_used_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

const TOKEN_SELECT: &str = "SELECT t.id,t.name,t.token_prefix,t.membership_id,m.name owner_name,
       t.allowed_tools,t.project_ids,t.workspace_ids,t.repository_ids,t.knowledge_base_ids,
       t.expires_at,t.revoked_at,t.last_used_at,t.created_at
     FROM mcp_tokens t JOIN memberships m ON m.id=t.membership_id";

#[utoipa::path(get,path="/mcp-tokens",responses((status=200,body=[McpTokenView]),(status=403)))]
async fn mcp_tokens(mut a: Auth) -> Result<Json<Vec<McpTokenView>>> {
    a = a.require(mcp_permission()).await?;
    let rows: Vec<McpTokenView> = sqlx::query_as(&format!(
        "{TOKEN_SELECT} WHERE t.tenant_id=current_tenant() AND t.kind='user'
         AND ($1 OR t.membership_id=$2)
         ORDER BY t.created_at DESC"
    ))
    .bind(a.admin)
    .bind(a.member)
    .fetch_all(&mut *a.tx)
    .await?;
    Ok(Json(rows))
}

fn mcp_permission() -> &'static str {
    "mcp"
}

/// Who may discover and call a tool. Mirrors `tool_service::ToolExposure`
/// without exposing Rust-only concepts over the management API.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
enum McpToolSource {
    /// Can be granted to a user MCP token.
    UserToken,
    /// Only workflow task runs.
    WorkflowTask,
    /// Only workspace sessions with the corresponding binding.
    WorkspaceSession,
    /// Only workflow and delegation runs completing their task.
    TaskCompletion,
}

#[derive(Serialize, ToSchema)]
struct McpToolView {
    name: String,
    title: String,
    description: String,
    read_only: bool,
    /// Whether a user MCP token may select this tool in `allowed_tools`.
    grantable: bool,
    source: McpToolSource,
    /// The same JSON Schema advertised by MCP `tools/list` as `inputSchema`.
    input_schema: Value,
}

#[utoipa::path(get,path="/mcp-tools",responses((status=200,body=[McpToolView]),(status=403)))]
async fn mcp_tools(a: Auth) -> Result<Json<Vec<McpToolView>>> {
    a.require(mcp_permission()).await?;
    let tools = super::tool_service::TOOL_SPECS
        .iter()
        .filter_map(|spec| {
            let descriptor = super::agent_runtime::tool_descriptor_for(spec.name)?;
            Some(McpToolView {
                name: spec.name.to_owned(),
                title: spec.title.to_owned(),
                description: descriptor.description,
                read_only: spec.read_only,
                grantable: super::tool_service::user_tool(spec.name),
                source: match spec.exposure {
                    super::tool_service::ToolExposure::PublicRead
                    | super::tool_service::ToolExposure::PublicWrite => McpToolSource::UserToken,
                    super::tool_service::ToolExposure::WorkflowRun => McpToolSource::WorkflowTask,
                    super::tool_service::ToolExposure::HtmlSessionRun => {
                        McpToolSource::WorkspaceSession
                    }
                    super::tool_service::ToolExposure::TaskCompletionRun => {
                        McpToolSource::TaskCompletion
                    }
                },
                input_schema: descriptor.parameters,
            })
        })
        .collect();
    Ok(Json(tools))
}

#[derive(Deserialize, ToSchema)]
struct McpTokenInput {
    name: String,
    allowed_tools: Vec<String>,
    #[serde(default)]
    project_ids: Vec<Uuid>,
    #[serde(default)]
    workspace_ids: Vec<Uuid>,
    #[serde(default)]
    repository_ids: Vec<Uuid>,
    #[serde(default)]
    knowledge_base_ids: Vec<Uuid>,
    #[serde(default)]
    expires_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema)]
struct McpTokenCreated {
    request_id: Uuid,
    id: Uuid,
    name: String,
    token: String,
    token_prefix: String,
    membership_id: Uuid,
    owner_name: String,
    allowed_tools: Vec<String>,
    project_ids: Vec<Uuid>,
    workspace_ids: Vec<Uuid>,
    repository_ids: Vec<Uuid>,
    knowledge_base_ids: Vec<Uuid>,
    expires_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

fn dedup_ids(values: &mut Vec<Uuid>) {
    values.sort();
    values.dedup();
}

fn validate_token_tools(tools: &mut Vec<String>) -> Result<()> {
    tools.sort();
    tools.dedup();
    if tools.is_empty()
        || tools
            .iter()
            .any(|tool| !super::tool_service::user_tool(tool))
    {
        return Err(super::repository::field_error(
            "allowed_tools",
            "至少选择一项受支持的 MCP 工具",
        ));
    }
    Ok(())
}

async fn validate_resource_scopes(a: &mut Auth, input: &McpTokenInput) -> Result<()> {
    for project in &input.project_ids {
        if super::project::load(&mut a.tx, a.member, a.admin, *project)
            .await?
            .is_none()
        {
            return Err(super::repository::field_error(
                "project_ids",
                "Token 不能授权给无权访问的项目",
            ));
        }
    }
    for repository in &input.repository_ids {
        match super::repository::load_repo(&mut a.tx, a.member, a.admin, *repository, false).await?
        {
            Some(access) if access.can_read() => {}
            _ => {
                return Err(super::repository::field_error(
                    "repository_ids",
                    "Token 不能授权给无权访问的仓库",
                ));
            }
        }
    }
    for base in &input.knowledge_base_ids {
        if !super::knowledge::can_access_base(&mut a.tx, a.member, a.admin, *base, false).await? {
            return Err(super::repository::field_error(
                "knowledge_base_ids",
                "Token 不能授权给无权访问的知识库",
            ));
        }
    }
    Ok(())
}

fn random_mcp_token() -> Result<String> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0u8; 32];
    SystemRandom::new().fill(&mut bytes).map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "无法生成 MCP Token",
        )
    })?;
    let mut token = String::from(MCP_TOKEN_PREFIX);
    for byte in bytes {
        token.push_str(&format!("{byte:02x}"));
    }
    Ok(token)
}

fn token_hash(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

fn token_prefix(token: &str) -> String {
    token.chars().take(14).collect()
}

/// Issue the short-lived MCP token a Run attempt uses against the manager's
/// own `/mcp` endpoint. The token acts as the Run initiator (never wider than
/// their live permissions), is narrowed to the Run project when known, and is
/// revoked when the attempt ends. It is stored with `kind='runtime'`, so it
/// does not appear in (or count against) the user MCP token management UI.
pub(crate) async fn issue_runtime_mcp_token(
    tx: &mut Tx,
    membership_id: Uuid,
    run_id: Uuid,
    attempt_no: i32,
    project_id: Option<Uuid>,
    repository_ids: &[Uuid],
) -> std::result::Result<String, String> {
    let token = random_mcp_token().map_err(|_| "无法生成运行时 MCP Token".to_owned())?;
    let hash = token_hash(&token);
    let prefix = token_prefix(&token);
    let run: Option<(Value, Value)> =
        sqlx::query_as("SELECT spec,input_versions FROM agent_runs WHERE id=$1")
            .bind(run_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|error| error.to_string())?;
    let configured: Vec<String> = run
        .as_ref()
        .and_then(|(spec, _)| spec.get("mcp_servers"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|server| server.get("name").and_then(Value::as_str) == Some("nexora"))
        .filter_map(|server| server.get("enabled_tools"))
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let allowed_tools: Vec<String> = if configured.is_empty() {
        super::tool_service::default_runtime_tools()
    } else {
        configured
            .into_iter()
            .filter(|name| super::tool_service::is_mcp_tool(name))
            .filter(|name| {
                !repository_ids.is_empty() || !super::tool_service::repository_tool(name)
            })
            .collect()
    };
    let project_ids: Vec<Uuid> = project_id.into_iter().collect();
    let knowledge_base_ids: Vec<Uuid> = run
        .as_ref()
        .and_then(|(_, input)| input.get("knowledge_base_ids"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|value| Uuid::parse_str(value).ok())
        .collect();
    sqlx::query(
        "INSERT INTO mcp_tokens(tenant_id,membership_id,name,token_prefix,token_hash,
           allowed_tools,project_ids,repository_ids,knowledge_base_ids,expires_at,kind,run_id,attempt_no)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,now()+interval '24 hours','runtime',$9,$10)",
    )
    .bind(membership_id)
    .bind(format!("agent-runtime:{run_id}:{attempt_no}"))
    .bind(&prefix)
    .bind(&hash)
    .bind(&allowed_tools)
    .bind(&project_ids)
    .bind(repository_ids)
    .bind(&knowledge_base_ids)
    .bind(run_id)
    .bind(attempt_no)
    .execute(&mut **tx)
    .await
    .map_err(|error| error.to_string())?;
    Ok(token)
}

/// Revoke all runtime-issued MCP tokens of a Run (every attempt). Called
/// when an attempt finishes, is reaped as interrupted, fails to start, or a
/// new attempt supersedes it.
pub(crate) async fn revoke_runtime_mcp_tokens(
    tx: &mut Tx,
    run_id: Uuid,
) -> std::result::Result<(), String> {
    sqlx::query(
        "UPDATE mcp_tokens SET revoked_at=COALESCE(revoked_at,now())
         WHERE kind='runtime' AND run_id=$1 AND revoked_at IS NULL",
    )
    .bind(run_id)
    .execute(&mut **tx)
    .await
    .map_err(|error| error.to_string())?;
    Ok(())
}

async fn token_view(a: &mut Auth, id: Uuid) -> Result<McpTokenView> {
    let row: McpTokenView = sqlx::query_as(&format!(
        "{TOKEN_SELECT} WHERE t.id=$1 AND t.tenant_id=current_tenant()"
    ))
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    Ok(row)
}

#[utoipa::path(post,path="/mcp-tokens",request_body=McpTokenInput,responses((status=200,body=McpTokenCreated),(status=403),(status=409),(status=422)))]
async fn mcp_token_create(
    mut a: Auth,
    Json(mut input): Json<McpTokenInput>,
) -> Result<Json<McpTokenCreated>> {
    a = a.require(mcp_permission()).await?;
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(super::repository::field_error(
            "name",
            "Token 名称应为 1 到 80 个字符",
        ));
    }
    if let Some(expires_at) = input.expires_at
        && expires_at <= Utc::now()
    {
        return Err(super::repository::field_error(
            "expires_at",
            "到期时间必须晚于当前时间",
        ));
    }
    validate_token_tools(&mut input.allowed_tools)?;
    if input.project_ids.is_empty()
        && input
            .allowed_tools
            .iter()
            .any(|name| matches!(name.as_str(), "create_record" | "update_record"))
    {
        return Err(super::repository::field_error(
            "project_ids",
            "使用记录写工具时必须显式选择项目范围",
        ));
    }
    if input.knowledge_base_ids.is_empty()
        && input.allowed_tools.iter().any(|name| {
            matches!(
                name.as_str(),
                "create_knowledge_document" | "update_knowledge_document"
            )
        })
    {
        return Err(super::repository::field_error(
            "knowledge_base_ids",
            "使用知识写工具时必须显式选择知识库范围",
        ));
    }
    validate_resource_scopes(&mut a, &input).await?;
    let allowed_tools = input.allowed_tools.clone();
    let mut project_ids = input.project_ids.clone();
    let mut workspace_ids = input.workspace_ids.clone();
    let mut repository_ids = input.repository_ids.clone();
    let mut knowledge_base_ids = input.knowledge_base_ids.clone();
    dedup_ids(&mut project_ids);
    dedup_ids(&mut workspace_ids);
    dedup_ids(&mut repository_ids);
    dedup_ids(&mut knowledge_base_ids);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mcp_tokens
         WHERE tenant_id=current_tenant() AND membership_id=$1 AND revoked_at IS NULL
           AND kind='user'",
    )
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    if count >= MCP_TOKEN_LIMIT {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "MCP Token 数量已达上限",
        ));
    }
    let token = random_mcp_token()?;
    let hash = token_hash(&token);
    let prefix = token_prefix(&token);
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO mcp_tokens(tenant_id,membership_id,name,token_prefix,token_hash,
           allowed_tools,project_ids,workspace_ids,repository_ids,knowledge_base_ids,expires_at)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10) RETURNING id",
    )
    .bind(a.member)
    .bind(name)
    .bind(&prefix)
    .bind(&hash)
    .bind(&allowed_tools)
    .bind(&project_ids)
    .bind(&workspace_ids)
    .bind(&repository_ids)
    .bind(&knowledge_base_ids)
    .bind(input.expires_at)
    .fetch_one(&mut *a.tx)
    .await?;
    let row = token_view(&mut a, id).await?;
    let request_id = a.finish_id("mcp.token.create", id).await?;
    Ok(Json(McpTokenCreated {
        request_id,
        id: row.id,
        name: row.name,
        token,
        token_prefix: row.token_prefix,
        membership_id: row.membership_id,
        owner_name: row.owner_name,
        allowed_tools: row.allowed_tools,
        project_ids: row.project_ids,
        workspace_ids: row.workspace_ids,
        repository_ids: row.repository_ids,
        knowledge_base_ids: row.knowledge_base_ids,
        expires_at: row.expires_at,
        created_at: row.created_at,
    }))
}

#[derive(FromRow)]
struct TokenTimes {
    expires_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
}

#[utoipa::path(post,path="/mcp-tokens/{id}/rotate",responses((status=200,body=McpTokenCreated),(status=403),(status=404),(status=409)))]
async fn mcp_token_rotate(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<McpTokenCreated>> {
    a = a.require(mcp_permission()).await?;
    let existing: Option<TokenTimes> = sqlx::query_as(
        "SELECT expires_at,revoked_at FROM mcp_tokens
         WHERE id=$1 AND tenant_id=current_tenant() AND kind='user'
           AND ($2 OR membership_id=$3)",
    )
    .bind(id)
    .bind(a.admin)
    .bind(a.member)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(TokenTimes {
        expires_at,
        revoked_at,
    }) = existing
    else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "MCP Token 不存在",
        ));
    };
    if revoked_at.is_some() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "MCP Token 已撤销",
        ));
    }
    if expires_at.is_some_and(|value| value <= Utc::now()) {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "MCP Token 已过期，请新建 Token",
        ));
    }
    let token = random_mcp_token()?;
    let hash = token_hash(&token);
    let prefix = token_prefix(&token);
    sqlx::query("UPDATE mcp_tokens SET token_prefix=$2,token_hash=$3 WHERE id=$1")
        .bind(id)
        .bind(&prefix)
        .bind(&hash)
        .execute(&mut *a.tx)
        .await?;
    let row = token_view(&mut a, id).await?;
    let request_id = a.finish_id("mcp.token.rotate", id).await?;
    Ok(Json(McpTokenCreated {
        request_id,
        id: row.id,
        name: row.name,
        token,
        token_prefix: row.token_prefix,
        membership_id: row.membership_id,
        owner_name: row.owner_name,
        allowed_tools: row.allowed_tools,
        project_ids: row.project_ids,
        workspace_ids: row.workspace_ids,
        repository_ids: row.repository_ids,
        knowledge_base_ids: row.knowledge_base_ids,
        expires_at: row.expires_at,
        created_at: row.created_at,
    }))
}

#[utoipa::path(delete,path="/mcp-tokens/{id}",responses((status=200,body=Change),(status=403),(status=404)))]
async fn mcp_token_delete(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Change>> {
    a = a.require(mcp_permission()).await?;
    let updated = sqlx::query(
        "UPDATE mcp_tokens SET revoked_at=COALESCE(revoked_at,now())
         WHERE id=$1 AND tenant_id=current_tenant() AND kind='user'
           AND ($2 OR membership_id=$3)",
    )
    .bind(id)
    .bind(a.admin)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?
    .rows_affected();
    if updated == 0 {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "MCP Token 不存在",
        ));
    }
    a.finish("mcp.token.revoke", id).await
}

// ---- Public MCP Streamable HTTP endpoint ---------------------------------

#[derive(FromRow)]
struct TokenScopes {
    run_id: Option<Uuid>,
    admin: bool,
    allowed_tools: Vec<String>,
    project_ids: Vec<Uuid>,
    repository_ids: Vec<Uuid>,
    knowledge_base_ids: Vec<Uuid>,
}

struct McpAuth {
    tx: Tx,
    tenant: Uuid,
    token_id: Uuid,
    membership_id: Uuid,
    admin: bool,
    allowed_tools: Vec<String>,
    project_ids: Vec<Uuid>,
    repository_ids: Vec<Uuid>,
    knowledge_base_ids: Vec<Uuid>,
    run_id: Option<Uuid>,
}

fn mcp_auth_error() -> Response {
    let mut response = (
        StatusCode::UNAUTHORIZED,
        Json(json!({"error":"invalid_token","message":"无效或已过期的 MCP Token"})),
    )
        .into_response();
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Bearer realm=\"nexora-mcp\""),
    );
    response
}

fn mcp_server_error() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({"error":"internal_error","message":"MCP 服务暂时不可用"})),
    )
        .into_response()
}

async fn authenticate_mcp(
    app: &App,
    headers: &HeaderMap,
) -> std::result::Result<McpAuth, Response> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(mcp_auth_error)?
        .to_owned();
    let hash = token_hash(&token);
    let mut tx = app.pool.begin().await.map_err(|_| mcp_server_error())?;
    let lookup: Option<(Uuid, Uuid, Uuid)> =
        sqlx::query_as("SELECT tenant_id,token_id,membership_id FROM mcp_auth_token($1)")
            .bind(hash.as_slice())
            .fetch_optional(&mut *tx)
            .await
            .map_err(|_| mcp_server_error())?;
    let Some((tenant, token_id, membership_id)) = lookup else {
        return Err(mcp_auth_error());
    };
    if scope(&mut tx, tenant).await.is_err() {
        return Err(mcp_auth_error());
    }
    let row: Option<TokenScopes> = sqlx::query_as(
        "SELECT t.allowed_tools,t.project_ids,t.repository_ids,t.knowledge_base_ids,t.run_id,
           EXISTS(SELECT FROM membership_roles mr JOIN roles r ON r.id=mr.role_id
                  WHERE mr.membership_id=m.id AND r.builtin) admin
         FROM mcp_tokens t
         JOIN memberships m ON m.id=t.membership_id AND m.tenant_id=t.tenant_id AND m.active
         JOIN tenants tn ON tn.id=t.tenant_id AND tn.active
         WHERE t.id=$1 AND t.tenant_id=$2 AND t.membership_id=$3
           AND t.revoked_at IS NULL AND (t.expires_at IS NULL OR t.expires_at > now())",
    )
    .bind(token_id)
    .bind(tenant)
    .bind(membership_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| mcp_server_error())?;
    let Some(TokenScopes {
        allowed_tools,
        project_ids,
        repository_ids,
        knowledge_base_ids,
        run_id,
        admin,
    }) = row
    else {
        return Err(mcp_auth_error());
    };
    sqlx::query("UPDATE mcp_tokens SET last_used_at=now() WHERE id=$1")
        .bind(token_id)
        .execute(&mut *tx)
        .await
        .map_err(|_| mcp_server_error())?;
    Ok(McpAuth {
        tx,
        tenant,
        token_id,
        membership_id,
        admin,
        allowed_tools,
        project_ids,
        repository_ids,
        knowledge_base_ids,
        run_id,
    })
}

fn rpc_error(id: Option<Value>, code: i64, message: impl Into<String>) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id.unwrap_or(Value::Null),
            "error": {"code": code, "message": message.into()}
        })),
    )
        .into_response()
}

fn rpc_result(id: Value, result: Value) -> Response {
    (
        StatusCode::OK,
        Json(json!({"jsonrpc": "2.0", "id": id, "result": result})),
    )
        .into_response()
}

fn initialize_result(params: &Value) -> Value {
    let requested = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .unwrap_or(MCP_PROTOCOL_VERSION);
    let version = match requested {
        "2024-11-05" | "2025-03-26" | "2025-06-18" => requested,
        _ => MCP_PROTOCOL_VERSION,
    };
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {"listChanged": false}},
        "serverInfo": {"name": "Nexora MCP", "version": env!("CARGO_PKG_VERSION")}
    })
}

async fn tools_list_result(auth: &mut McpAuth) -> std::result::Result<Value, (i64, String)> {
    let origin = super::tool_service::runtime_origin_kind(&mut auth.tx, auth.run_id)
        .await
        .map_err(|(code, message)| (-32603, format!("{code}: {message}")))?;
    let tools: Vec<Value> = super::tool_service::TOOL_SPECS
        .iter()
        .filter(|spec| {
            auth.allowed_tools
                .iter()
                .any(|allowed| allowed == spec.name)
        })
        .filter(|spec| super::tool_service::visible_to_origin(spec.name, origin.as_deref()))
        .filter(|spec| {
            auth.run_id.is_none()
                || !super::tool_service::repository_tool(spec.name)
                || !auth.repository_ids.is_empty()
        })
        .filter_map(|spec| {
            super::agent_runtime::tool_descriptor_for(spec.name)
                .map(|descriptor| (spec, descriptor))
        })
        .map(|(spec, descriptor)| {
            json!({
                "name": descriptor.name,
                "description": descriptor.description,
                "inputSchema": descriptor.parameters,
                "annotations": {"readOnlyHint": spec.read_only}
            })
        })
        .collect();
    Ok(json!({"tools": tools}))
}

fn tool_result(ok: bool, content: String, error: Option<(&str, &str)>) -> Value {
    let text = if ok {
        content
    } else {
        let (code, message) = error.unwrap_or(("tool_failed", "工具执行失败"));
        json!({"ok": false, "code": code, "error": message}).to_string()
    };
    json!({"content": [{"type": "text", "text": text}], "isError": !ok})
}

fn idempotency_key(headers: &HeaderMap, params: &Value) -> Option<String> {
    headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            let meta = params.get("_meta")?;
            let nexora = meta.get("nexora").unwrap_or(meta);
            ["idempotency_key", "idempotencyKey"]
                .iter()
                .find_map(|key| nexora.get(*key).and_then(Value::as_str))
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        })
}

fn args_hash(args: &Value) -> String {
    let serialized = serde_json::to_string(args).unwrap_or_default();
    format!("{:x}", Sha256::digest(serialized.as_bytes()))
}

fn tool_error_code(result: &Value) -> Option<String> {
    (result.get("isError").and_then(Value::as_bool) == Some(true)).then(|| {
        result["content"][0]["text"]
            .as_str()
            .and_then(|text| serde_json::from_str::<Value>(text).ok())
            .and_then(|body| body["code"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "tool_failed".to_owned())
    })
}

fn audit_result(result: &Value) -> &'static str {
    match tool_error_code(result).as_deref() {
        None => "success",
        Some("tool_not_allowed" | "forbidden") => "denied",
        Some("tool_result_uncertain") => "uncertain",
        Some(_) => "failed",
    }
}

async fn audit_tool_call(
    auth: &mut McpAuth,
    request_id: Uuid,
    name: &str,
    result: &str,
) -> std::result::Result<(), (i64, String)> {
    sqlx::query(
        "INSERT INTO audit_logs(tenant_id,membership_id,actor,action,target,result,request_id)
         SELECT current_tenant(),m.id,u.username,$2,$3,$4,$5
         FROM memberships m JOIN users u ON u.id=m.user_id
         WHERE m.tenant_id=current_tenant() AND m.id=$1",
    )
    .bind(auth.membership_id)
    .bind(format!("mcp.tool.{name}"))
    .bind(auth.token_id.to_string())
    .bind(result)
    .bind(request_id)
    .execute(&mut *auth.tx)
    .await
    .map_err(|_| (-32603, "写入工具调用审计失败".to_owned()))?;
    Ok(())
}

struct CalledTool {
    result: Value,
    record_event: Option<super::workflow::RecordEvent>,
}

async fn call_tool(
    app: &App,
    auth: &mut McpAuth,
    params: &Value,
    headers: &HeaderMap,
    request_id: Uuid,
) -> std::result::Result<CalledTool, (i64, String)> {
    let started_at = Instant::now();
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or((-32602, "缺少工具名称".to_owned()))?;
    let Some(spec) = super::tool_service::tool_spec(name) else {
        return Err((-32602, "工具不存在或当前 Token 无权调用".into()));
    };
    let origin = super::tool_service::runtime_origin_kind(&mut auth.tx, auth.run_id)
        .await
        .map_err(|(code, message)| (-32603, format!("{code}: {message}")))?;
    if !auth.allowed_tools.iter().any(|allowed| allowed == name)
        || !super::tool_service::visible_to_origin(name, origin.as_deref())
        || (auth.run_id.is_some()
            && super::tool_service::repository_tool(name)
            && auth.repository_ids.is_empty())
    {
        return Err((-32602, "工具不存在或当前 Token 无权调用".into()));
    }
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if !arguments.is_object() {
        return Err((-32602, "arguments 必须是对象".into()));
    }
    let descriptor =
        super::agent_runtime::tool_descriptor_for(name).ok_or((-32602, "工具不存在".to_owned()))?;
    if let Err(error) = super::agent::validate_structured(&descriptor.parameters, &arguments) {
        return Err((-32602, format!("工具参数不符合 schema：{error}")));
    }
    let key = idempotency_key(headers, params);
    if let Some(key) = key.as_deref()
        && key.chars().count() > 200
    {
        return Err((-32602, "Idempotency-Key 过长".into()));
    }
    if !spec.read_only && key.is_none() {
        return Err((-32602, "写工具必须提供 Idempotency-Key".into()));
    }
    let hash = args_hash(&arguments);
    let context = super::tool_service::ToolContext {
        membership_id: auth.membership_id,
        admin: auth.admin,
        request_id: Some(request_id),
        project_id: None,
        runtime_run_id: auth.run_id,
        allowed_project_ids: auth.project_ids.clone(),
        allowed_repository_ids: auth.repository_ids.clone(),
        allowed_knowledge_base_ids: auth.knowledge_base_ids.clone(),
    };
    let mut replay = None;
    let mut receipt_exists = false;
    if let Some(key) = key.as_deref() {
        // Runtime attempts receive fresh tokens. A Run-scoped receipt lets a
        // resumed attempt replay the original result instead of executing a
        // non-idempotent write a second time.
        let existing: Option<(String, String, String, Option<Value>)> = if let Some(run_id) =
            auth.run_id
        {
            sqlx::query_as(
                "SELECT tool_name,arguments_hash,status,result FROM mcp_tool_invocations
                 WHERE tenant_id=current_tenant() AND run_id=$1 AND idempotency_key=$2 FOR UPDATE",
            )
            .bind(run_id)
            .bind(key)
            .fetch_optional(&mut *auth.tx)
            .await
            .map_err(|_| (-32603, "读取调用回执失败".to_owned()))?
        } else {
            sqlx::query_as(
                "SELECT tool_name,arguments_hash,status,result FROM mcp_tool_invocations
                 WHERE tenant_id=current_tenant() AND token_id=$1 AND idempotency_key=$2 FOR UPDATE",
            )
            .bind(auth.token_id)
            .bind(key)
            .fetch_optional(&mut *auth.tx)
            .await
            .map_err(|_| (-32603, "读取调用回执失败".to_owned()))?
        };
        if let Some((existing_tool, existing_hash, status, result)) = existing {
            receipt_exists = true;
            if existing_tool != name || existing_hash != hash {
                return Err((-32602, "相同 Idempotency-Key 已用于不同的工具或参数".into()));
            }
            // A cached read result must never bypass a permission revoked after
            // the original call. Reads are side-effect free, so authorization
            // can safely be repeated before returning the original receipt.
            if spec.read_only
                && status == "completed"
                && let Err((code, message)) = super::tool_service::execute(
                    &mut auth.tx,
                    &context,
                    name,
                    &arguments,
                    app.git_root(),
                )
                .await
            {
                replay = Some(tool_result(false, String::new(), Some((&code, &message))));
            }
            if replay.is_none() {
                replay = Some(match status.as_str() {
                    "completed" | "failed" => result.unwrap_or_else(|| {
                        tool_result(
                            false,
                            String::new(),
                            Some(("tool_result_missing", "调用回执缺少结果")),
                        )
                    }),
                    _ => tool_result(
                        false,
                        String::new(),
                        Some((
                            "tool_result_uncertain",
                            "该调用正在执行或上次结果未知，未自动重放",
                        )),
                    ),
                });
            }
        }
    }
    if let Some(result) = replay {
        let audit = audit_result(&result);
        audit_tool_call(auth, request_id, name, audit).await?;
        return Ok(CalledTool {
            result,
            record_event: None,
        });
    }
    let receipt_key = key
        .clone()
        .unwrap_or_else(|| format!("call_{}", Uuid::new_v4().simple()));
    if !receipt_exists {
        sqlx::query(
            "INSERT INTO mcp_tool_invocations(tenant_id,token_id,run_id,idempotency_key,tool_name,
               arguments_hash,status,request_id,actor_membership_id,risk_level)
             VALUES(current_tenant(),$1,$2,$3,$4,$5,'started',$6,$7,$8)",
        )
        .bind(auth.token_id)
        .bind(auth.run_id)
        .bind(&receipt_key)
        .bind(name)
        .bind(&hash)
        .bind(request_id)
        .bind(auth.membership_id)
        .bind(if spec.read_only { "read" } else { "write" })
        .execute(&mut *auth.tx)
        .await
        .map_err(|_| (-32603, "写入调用回执失败".to_owned()))?;
    }
    let outcome =
        super::tool_service::execute(&mut auth.tx, &context, name, &arguments, app.git_root())
            .await;
    let (result, error_code, error_message, record_event) = match outcome {
        Ok(output) => (
            tool_result(true, output.content, None),
            None,
            None,
            output.record_event,
        ),
        Err((code, message)) => {
            let result = tool_result(false, String::new(), Some((&code, &message)));
            (result, Some(code), Some(message), None)
        }
    };
    let status = if result.get("isError").and_then(Value::as_bool) == Some(false) {
        "completed"
    } else {
        "failed"
    };
    let duration_ms = started_at.elapsed().as_millis() as i64;
    let updated = if let Some(run_id) = auth.run_id {
        sqlx::query(
            "UPDATE mcp_tool_invocations SET status=$3,result=$4,error_code=$5,error_message=$6,
               duration_ms=$7,completed_at=now(),updated_at=now()
             WHERE tenant_id=current_tenant() AND run_id=$1 AND idempotency_key=$2",
        )
        .bind(run_id)
        .bind(&receipt_key)
        .bind(status)
        .bind(&result)
        .bind(error_code)
        .bind(error_message)
        .bind(duration_ms)
        .execute(&mut *auth.tx)
        .await
    } else {
        sqlx::query(
            "UPDATE mcp_tool_invocations SET status=$3,result=$4,error_code=$5,error_message=$6,
               duration_ms=$7,completed_at=now(),updated_at=now()
             WHERE tenant_id=current_tenant() AND token_id=$1 AND idempotency_key=$2",
        )
        .bind(auth.token_id)
        .bind(&receipt_key)
        .bind(status)
        .bind(&result)
        .bind(error_code)
        .bind(error_message)
        .bind(duration_ms)
        .execute(&mut *auth.tx)
        .await
    };
    updated.map_err(|_| (-32603, "更新调用回执失败".to_owned()))?;
    let audit = audit_result(&result);
    audit_tool_call(auth, request_id, name, audit).await?;
    Ok(CalledTool {
        result,
        record_event,
    })
}

async fn mcp_endpoint(
    State(app): State<App>,
    Extension(request_id): Extension<Uuid>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut auth = match authenticate_mcp(&app, &headers).await {
        Ok(auth) => auth,
        Err(response) => return response,
    };
    let value: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => return rpc_error(None, -32700, "无法解析 JSON"),
    };
    let Some(object) = value.as_object() else {
        return rpc_error(None, -32600, "请求必须是 JSON-RPC 对象");
    };
    let method = object
        .get("method")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty());
    let id = object.get("id").cloned();
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    let Some(method) = method else {
        return rpc_error(id, -32600, "缺少 method");
    };
    if id.is_none() {
        let _ = auth.tx.commit().await;
        return StatusCode::ACCEPTED.into_response();
    }
    let mut record_event = None;
    let result: std::result::Result<Value, (i64, String)> = match method {
        "initialize" => Ok(initialize_result(&params)),
        "ping" => Ok(json!({})),
        "tools/list" => tools_list_result(&mut auth).await,
        "tools/call" => call_tool(&app, &mut auth, &params, &headers, request_id)
            .await
            .map(|called| {
                record_event = called.record_event;
                called.result
            }),
        _ => Err((-32601, format!("不支持的方法：{method}"))),
    };
    match result {
        Ok(result) => {
            if auth.tx.commit().await.is_err() {
                return mcp_server_error();
            }
            if let Some(event) = record_event
                && super::workflow::process_record_event(
                    &app.pool,
                    auth.tenant,
                    auth.membership_id,
                    auth.admin,
                    event,
                    app.git_root(),
                )
                .await
                .is_err()
            {
                tracing::error!("MCP record event processing failed");
            }
            rpc_result(id.unwrap_or(Value::Null), result)
        }
        Err((code, message)) => {
            if method == "tools/call" {
                let name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                match audit_tool_call(&mut auth, request_id, name, "failed").await {
                    Ok(()) => {
                        let _ = auth.tx.commit().await;
                    }
                    Err(_) => {
                        let _ = auth.tx.rollback().await;
                    }
                }
            } else {
                let _ = auth.tx.rollback().await;
            }
            rpc_error(id, code, message)
        }
    }
}
