use super::agent::AgentDef;
use super::project::{has_action, load as load_project, view_for};
use super::*;
use axum::body::Body;
use axum::extract::{Path as AxumPath, Query};
use axum::http::header;
use axum::response::Response;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashSet};

const TRASH_RETENTION_DAYS: i64 = 30;
const MAX_WORKSPACE_FILE_BYTES: usize = 5 * 1024 * 1024;
const MAX_PREVIEW_BYTES: usize = 300 * 1024;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Access {
    Read,
    Write,
    Manage,
}

impl Access {
    fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Manage => "manage",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "read" | "view" => Some(Self::Read),
            "write" => Some(Self::Write),
            "manage" => Some(Self::Manage),
            _ => None,
        }
    }

    fn cap(self, cap: Self) -> Self {
        self.min(cap)
    }
}

#[derive(Clone, Debug)]
struct ScopeAccess {
    path: String,
    access: Access,
}

#[derive(Clone, Debug)]
struct DirectoryAccess {
    scopes: Vec<ScopeAccess>,
    max: Access,
}

impl DirectoryAccess {
    fn full(access: Access) -> Self {
        Self {
            scopes: vec![ScopeAccess {
                path: String::new(),
                access,
            }],
            max: access,
        }
    }

    fn new(mut scopes: Vec<ScopeAccess>) -> Option<Self> {
        scopes.retain(|scope| scope.access >= Access::Read);
        let max = scopes.iter().map(|scope| scope.access).max()?;
        Some(Self { scopes, max })
    }

    fn covers(scope_path: &str, path: &str) -> bool {
        scope_path.is_empty()
            || path == scope_path
            || path
                .strip_prefix(scope_path)
                .is_some_and(|rest| rest.starts_with('/'))
    }

    /// Access to the entry itself. Access to a directory does not imply access
    /// to an ancestor above the granted subdirectory.
    fn at(&self, path: &str) -> Option<Access> {
        self.scopes
            .iter()
            .filter(|scope| Self::covers(&scope.path, path))
            .map(|scope| scope.access)
            .max()
    }

    fn can(&self, path: &str, required: Access) -> bool {
        self.at(path).is_some_and(|access| access >= required)
    }

    /// Folder traversal may reveal an ancestor folder that contains a granted
    /// subdirectory, but never its siblings.
    fn visible_folder(&self, path: &str) -> bool {
        self.scopes
            .iter()
            .any(|scope| Self::covers(&scope.path, path) || Self::covers(path, &scope.path))
    }
}

#[derive(FromRow, Clone)]
struct RootRow {
    id: Uuid,
    project_id: Uuid,
    owner_kind: String,
    owner_membership_id: Option<Uuid>,
    owner_agent_id: Option<Uuid>,
    active: bool,
    quota_bytes: i64,
    archived: bool,
    owner_name: String,
}

async fn root_row(tx: &mut Tx, root_id: Uuid, project_id: Uuid) -> Result<Option<RootRow>> {
    Ok(sqlx::query_as(
        "SELECT r.id,r.project_id,r.owner_kind,r.owner_membership_id,r.owner_agent_id,
           r.active,r.quota_bytes,p.archived,
           CASE r.owner_kind
             WHEN 'user' THEN COALESCE((SELECT name FROM memberships WHERE id=r.owner_membership_id),'')
             ELSE COALESCE((SELECT name FROM agents WHERE id=r.owner_agent_id),'')
           END owner_name
         FROM workspace_roots r JOIN projects p ON p.id=r.project_id
         WHERE r.id=$1 AND r.project_id=$2",
    )
    .bind(root_id)
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn actual_project_member(tx: &mut Tx, project_id: Uuid, member: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM project_members WHERE project_id=$1 AND membership_id=$2)",
    )
    .bind(project_id)
    .bind(member)
    .fetch_one(&mut **tx)
    .await?)
}

async fn project_role(
    tx: &mut Tx,
    project_id: Uuid,
    member: Uuid,
    admin: bool,
) -> Result<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT COALESCE(pm.role,CASE WHEN $3 THEN 'owner' END)
         FROM projects p LEFT JOIN project_members pm
           ON pm.project_id=p.id AND pm.membership_id=$2
         WHERE p.id=$1",
    )
    .bind(project_id)
    .bind(member)
    .bind(admin)
    .fetch_optional(&mut **tx)
    .await?
    .flatten())
}

async fn ensure_root_entry(tx: &mut Tx, root: &RootRow, actor_name: &str) -> Result<()> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM workspace_entries WHERE id=$1 AND tenant_id=current_tenant())",
    )
    .bind(root.id)
    .fetch_one(&mut **tx)
    .await?;
    if !exists {
        sqlx::query(
            "INSERT INTO workspace_entries(id,tenant_id,project_id,root_id,parent_id,is_root,kind,
               name,path,created_by_kind,created_by_id,created_by_name,updated_by_kind,updated_by_id,
               updated_by_name)
             VALUES($1,current_tenant(),$2,$1,NULL,true,'folder','','',
               CASE WHEN $3::uuid IS NULL THEN 'agent' ELSE 'member' END,
               $3,$4,CASE WHEN $3::uuid IS NULL THEN 'agent' ELSE 'member' END,$3,$4)",
        )
        .bind(root.id)
        .bind(root.project_id)
        .bind(root.owner_membership_id)
        .bind(if root.owner_kind == "agent" {
            root.owner_name.as_str()
        } else {
            actor_name
        })
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn ensure_user_root(
    tx: &mut Tx,
    project_id: Uuid,
    member: Uuid,
    actor_name: &str,
) -> Result<Option<RootRow>> {
    if !actual_project_member(tx, project_id, member).await? {
        return Ok(None);
    }
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM workspace_roots
         WHERE project_id=$1 AND owner_kind='user' AND owner_membership_id=$2 AND active",
    )
    .bind(project_id)
    .bind(member)
    .fetch_optional(&mut **tx)
    .await?;
    let id = match existing {
        Some(id) => id,
        None => {
            let tenant: Uuid = sqlx::query_scalar("SELECT current_tenant()")
                .fetch_one(&mut **tx)
                .await?;
            let relative =
                super::workspace_storage::user_project_relative(tenant, member, project_id);
            let id: Uuid = sqlx::query_scalar(
                "INSERT INTO workspace_roots(
                   tenant_id,project_id,kind,owner_kind,owner_membership_id,relative_path)
                 VALUES(current_tenant(),$1,'user_project','user',$2,$3) RETURNING id",
            )
            .bind(project_id)
            .bind(member)
            .bind(&relative)
            .fetch_one(&mut **tx)
            .await?;
            super::workspace_storage::ensure_relative(
                &super::workspace_storage::root_dir(),
                &relative,
            )
            .map_err(|_| {
                Error::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "workspace_unavailable",
                    "工作空间目录当前不可用",
                )
            })?;
            id
        }
    };
    let root = root_row(tx, id, project_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "工作空间不存在"))?;
    ensure_root_entry(tx, &root, actor_name).await?;
    Ok(Some(root))
}

pub(crate) async fn ensure_delegation_user_root(
    tx: &mut Tx,
    project_id: Uuid,
    member: Uuid,
    actor_name: &str,
) -> Result<Uuid> {
    ensure_user_root(tx, project_id, member, actor_name)
        .await?
        .map(|root| root.id)
        .ok_or_else(|| Error::new(StatusCode::FORBIDDEN, "forbidden", "委托人已不是项目成员"))
}

async fn ensure_independent_agent_default(tx: &mut Tx, agent_id: Uuid) -> Result<()> {
    // The agent row lock serialises first use across concurrent project runs.
    let independent: Option<bool> =
        sqlx::query_scalar("SELECT owner_membership_id IS NULL FROM agents WHERE id=$1 FOR UPDATE")
            .bind(agent_id)
            .fetch_optional(&mut **tx)
            .await?;
    if independent != Some(true) {
        return Ok(());
    }
    let tenant: Uuid = sqlx::query_scalar("SELECT current_tenant()")
        .fetch_one(&mut **tx)
        .await?;
    let relative = super::workspace_storage::agent_default_relative(tenant, agent_id);
    sqlx::query(
        "INSERT INTO workspace_roots(
           tenant_id,project_id,kind,owner_kind,owner_agent_id,relative_path)
         VALUES(current_tenant(),NULL,'agent_default','agent',$1,$2)
         ON CONFLICT DO NOTHING",
    )
    .bind(agent_id)
    .bind(&relative)
    .execute(&mut **tx)
    .await?;
    super::workspace_storage::ensure_relative(&super::workspace_storage::root_dir(), &relative)
        .map_err(|_| {
            Error::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "workspace_unavailable",
                "工作空间目录当前不可用",
            )
        })?;
    Ok(())
}

async fn ensure_independent_root(
    tx: &mut Tx,
    project_id: Uuid,
    agent_id: Uuid,
    agent_name: &str,
) -> Result<Option<RootRow>> {
    ensure_independent_agent_default(tx, agent_id).await?;
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM workspace_roots
         WHERE project_id=$1 AND owner_kind='agent' AND owner_agent_id=$2 AND active",
    )
    .bind(project_id)
    .bind(agent_id)
    .fetch_optional(&mut **tx)
    .await?;
    let id = if let Some(id) = existing {
        id
    } else {
        // A directory detached by a temporary attachment is restored inside
        // its retention window; an expired directory is never silently reused.
        let reusable: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM workspace_roots
             WHERE project_id=$1 AND owner_kind='agent' AND owner_agent_id=$2
               AND NOT active AND detached_at IS NOT NULL
               AND detached_at > now()-($3 || ' days')::interval
             ORDER BY detached_at DESC LIMIT 1",
        )
        .bind(project_id)
        .bind(agent_id)
        .bind(TRASH_RETENTION_DAYS.to_string())
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(id) = reusable {
            sqlx::query("UPDATE workspace_roots SET active=true,detached_at=NULL,updated_at=now() WHERE id=$1")
                .bind(id)
                .execute(&mut **tx)
                .await?;
            id
        } else {
            let tenant: Uuid = sqlx::query_scalar("SELECT current_tenant()")
                .fetch_one(&mut **tx)
                .await?;
            let relative =
                super::workspace_storage::agent_project_relative(tenant, agent_id, project_id);
            let id: Uuid = sqlx::query_scalar(
                "INSERT INTO workspace_roots(
                   tenant_id,project_id,kind,owner_kind,owner_agent_id,relative_path)
                 VALUES(current_tenant(),$1,'agent_project','agent',$2,$3) RETURNING id",
            )
            .bind(project_id)
            .bind(agent_id)
            .bind(&relative)
            .fetch_one(&mut **tx)
            .await?;
            super::workspace_storage::ensure_relative(
                &super::workspace_storage::root_dir(),
                &relative,
            )
            .map_err(|_| {
                Error::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "workspace_unavailable",
                    "工作空间目录当前不可用",
                )
            })?;
            id
        }
    };
    let root = root_row(tx, id, project_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "工作空间不存在"))?;
    ensure_root_entry(tx, &root, agent_name).await?;
    Ok(Some(root))
}

/// Human access is deliberately independent of tenant-administrator status for
/// user directories. A tenant admin can administer project workspace policy
/// without reading anybody's files.
async fn human_access(
    tx: &mut Tx,
    project_id: Uuid,
    root: &RootRow,
    member: Uuid,
) -> Result<Option<DirectoryAccess>> {
    if !root.active {
        return Ok(None);
    }
    if !actual_project_member(tx, project_id, member).await? {
        return Ok(None);
    }
    match root.owner_kind.as_str() {
        "user" if root.owner_membership_id == Some(member) => {
            Ok(Some(DirectoryAccess::full(Access::Manage)))
        }
        "user" => Ok(None),
        "agent" => {
            let access: Option<String> = sqlx::query_scalar(
                "SELECT g.access FROM workspace_agent_admins g
                 JOIN agents a ON a.id=g.agent_id
                 JOIN project_agents pa ON pa.project_id=g.project_id AND pa.agent_id=g.agent_id
                 WHERE g.root_id=$1 AND g.membership_id=$2 AND g.agent_id=$3
                   AND a.active AND a.owner_membership_id IS NULL AND pa.enabled",
            )
            .bind(root.id)
            .bind(member)
            .bind(root.owner_agent_id)
            .fetch_optional(&mut **tx)
            .await?;
            Ok(access.and_then(|value| Access::parse(&value)).map(|value| {
                let mapped = if value >= Access::Manage {
                    Access::Manage
                } else {
                    Access::Read
                };
                DirectoryAccess::full(mapped)
            }))
        }
        _ => Ok(None),
    }
}

async fn root_access(
    tx: &mut Tx,
    project_id: Uuid,
    root_id: Uuid,
    member: Uuid,
) -> Result<Option<(RootRow, DirectoryAccess)>> {
    let Some(root) = root_row(tx, root_id, project_id).await? else {
        return Ok(None);
    };
    let Some(access) = human_access(tx, project_id, &root, member).await? else {
        return Ok(None);
    };
    Ok(Some((root, access)))
}

pub(super) struct AgentWorkspaceRootAccess {
    pub role: &'static str,
    pub archived: bool,
}

/// Project workspace access and role for an Agent workbench bound to a root.
/// This reuses the exact project workspace ACL instead of creating a second
/// membership system for the same files.
pub(super) async fn agent_workspace_root_access(
    tx: &mut Tx,
    root_id: Uuid,
    member: Uuid,
) -> Result<Option<AgentWorkspaceRootAccess>> {
    let Some(project_id): Option<Uuid> =
        sqlx::query_scalar("SELECT project_id FROM workspace_roots WHERE id=$1")
            .bind(root_id)
            .fetch_optional(&mut **tx)
            .await?
    else {
        return Ok(None);
    };
    let Some((root, access)) = root_access(tx, project_id, root_id, member).await? else {
        return Ok(None);
    };
    let role = if access.max >= Access::Manage {
        "admin"
    } else if access.max >= Access::Write {
        "editor"
    } else {
        "viewer"
    };
    Ok(Some(AgentWorkspaceRootAccess {
        role,
        archived: root.archived,
    }))
}

pub(super) async fn ensure_user_agent_root(
    tx: &mut Tx,
    project_id: Uuid,
    member: Uuid,
    actor_name: &str,
) -> Result<Option<Uuid>> {
    Ok(ensure_user_root(tx, project_id, member, actor_name)
        .await?
        .map(|root| root.id))
}

fn denied<T>(status: StatusCode, message: &'static str) -> Result<T> {
    Err(Error::new(status, "not_found", message))
}

async fn used_bytes(tx: &mut Tx, root_id: Uuid) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COALESCE(SUM(size),0)::bigint FROM workspace_versions WHERE root_id=$1",
    )
    .bind(root_id)
    .fetch_one(&mut **tx)
    .await?)
}

async fn check_quota(tx: &mut Tx, root: &RootRow, additional: i64) -> Result<()> {
    let used = used_bytes(tx, root.id).await?;
    if used.saturating_add(additional) > root.quota_bytes {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "workspace_quota_exceeded",
            "工作空间容量不足，仍可读取、下载或清理文件",
            json!({
                "used_bytes": used,
                "quota_bytes": root.quota_bytes,
                "needed_bytes": additional,
                "available_bytes": (root.quota_bytes - used).max(0),
            }),
        ));
    }
    Ok(())
}

fn bad_name() -> Error {
    Error::invalid("名称应为 1 到 200 个字符，且不能包含路径分隔符或控制字符")
}

fn clean_name(value: &str) -> Result<String> {
    let value = value.trim();
    if value.is_empty()
        || value.chars().count() > 200
        || value == "."
        || value == ".."
        || value
            .chars()
            .any(|ch| ch == '/' || ch == '\\' || ch.is_control())
    {
        return Err(bad_name());
    }
    Ok(value.to_owned())
}

fn child_path(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent}/{name}")
    }
}

fn is_textual(content_type: &str, name: &str) -> bool {
    let content_type = content_type.to_ascii_lowercase();
    content_type.starts_with("text/")
        || content_type == "application/json"
        || content_type == "application/xml"
        || content_type == "application/javascript"
        || content_type == "application/x-yaml"
        || content_type == "application/yaml"
        || content_type == "image/svg+xml"
        || name.to_ascii_lowercase().ends_with(".md")
        || name.to_ascii_lowercase().ends_with(".svg")
        || name.to_ascii_lowercase().ends_with(".html")
}

fn preview_kind(content_type: &str, name: &str) -> &'static str {
    let content_type = content_type.to_ascii_lowercase();
    let lower_name = name.to_ascii_lowercase();
    if content_type == "image/svg+xml"
        || lower_name.ends_with(".svg")
        || content_type == "text/html"
        || lower_name.ends_with(".html")
        || lower_name.ends_with(".htm")
    {
        "source"
    } else if content_type.starts_with("image/") {
        "image"
    } else if content_type == "text/markdown" || lower_name.ends_with(".md") {
        "markdown"
    } else if is_textual(&content_type, name) {
        "text"
    } else {
        "unsupported"
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn decode_data(data: &str) -> Result<Vec<u8>> {
    let encoded = data.trim();
    let content = STANDARD
        .decode(encoded)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(encoded))
        .map_err(|_| Error::invalid("文件内容编码无效"))?;
    if content.len() > MAX_WORKSPACE_FILE_BYTES {
        return Err(Error::invalid("单个工作空间文件不能超过 5MB"));
    }
    Ok(content)
}

fn content_type_or_default(value: Option<&str>, name: &str) -> String {
    let value = value.map(str::trim).filter(|value| !value.is_empty());
    if let Some(value) = value {
        return value.to_owned();
    }
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".md") {
        "text/markdown".into()
    } else if lower.ends_with(".txt") || lower.ends_with(".log") {
        "text/plain; charset=utf-8".into()
    } else if lower.ends_with(".json") {
        "application/json".into()
    } else if lower.ends_with(".html") || lower.ends_with(".htm") {
        "text/html".into()
    } else if lower.ends_with(".svg") {
        "image/svg+xml".into()
    } else if lower.ends_with(".png") {
        "image/png".into()
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg".into()
    } else if lower.ends_with(".gif") {
        "image/gif".into()
    } else if lower.ends_with(".webp") {
        "image/webp".into()
    } else {
        "application/octet-stream".into()
    }
}

fn content_disposition(name: &str) -> String {
    let mut encoded = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("attachment; filename*=UTF-8''{encoded}")
}

fn bin_response(name: &str, content_type: &str, content: Vec<u8>) -> Result<Response> {
    Response::builder()
        .header(axum::http::header::CONTENT_TYPE, content_type)
        .header(
            axum::http::header::CONTENT_DISPOSITION,
            content_disposition(name),
        )
        .header(axum::http::header::CACHE_CONTROL, "no-store")
        .body(Body::from(content))
        .map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "文件读取失败",
            )
        })
}

fn archived_error() -> Error {
    Error::new(
        StatusCode::CONFLICT,
        "project_archived",
        "项目已归档，只能查看和下载工作空间文件",
    )
}

const ENTRY_SELECT: &str = "e.id,e.kind,e.name,e.path,e.parent_id,e.is_root,e.size,e.content_type,e.current_version_id,
  COALESCE(v.version,0)::int version,e.created_by_kind,e.created_by_name,e.updated_by_kind,
  e.updated_by_name,e.created_at,e.updated_at,e.trash_group,e.trashed_at,e.expires_at,
  e.retention_until,e.retention_reason,e.original_parent_id,e.original_path,e.trashed_by_name,
  v.source_task_id,(SELECT t.instance_id FROM tasks t WHERE t.id=v.source_task_id) source_task_instance_id";

const ENTRY_FROM: &str = "workspace_entries e
  LEFT JOIN workspace_versions v ON v.id=e.current_version_id";

#[derive(FromRow, Clone)]
struct EntryRow {
    id: Uuid,
    kind: String,
    name: String,
    path: String,
    parent_id: Option<Uuid>,
    is_root: bool,
    size: i64,
    content_type: String,
    current_version_id: Option<Uuid>,
    version: i32,
    created_by_kind: String,
    created_by_name: String,
    updated_by_kind: String,
    updated_by_name: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    trash_group: Option<Uuid>,
    trashed_at: Option<DateTime<Utc>>,
    expires_at: Option<DateTime<Utc>>,
    retention_until: Option<DateTime<Utc>>,
    retention_reason: Option<String>,
    original_parent_id: Option<Uuid>,
    original_path: Option<String>,
    trashed_by_name: Option<String>,
    source_task_id: Option<Uuid>,
    source_task_instance_id: Option<Uuid>,
}

#[derive(Serialize, ToSchema, Clone)]
struct WorkspaceEntryView {
    id: Uuid,
    kind: String,
    name: String,
    path: String,
    size: i64,
    content_type: String,
    version: i32,
    created_by_kind: String,
    created_by_name: String,
    updated_by_kind: String,
    updated_by_name: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    source_task_id: Option<Uuid>,
    source_task_instance_id: Option<Uuid>,
    source_task_url: Option<String>,
    allowed_actions: Vec<String>,
}

fn entry_view(
    entry: &EntryRow,
    access: &DirectoryAccess,
    archived: bool,
    project_id: Uuid,
) -> WorkspaceEntryView {
    let exact = access.at(&entry.path);
    let mut actions = Vec::new();
    if entry.kind == "folder" && (exact >= Some(Access::Read) || access.visible_folder(&entry.path))
    {
        actions.push("list".to_owned());
    }
    if exact >= Some(Access::Read) {
        actions.push("read".to_owned());
        actions.push("download".to_owned());
    }
    if entry.kind == "file" && exact >= Some(Access::Write) && !archived {
        actions.push("write".to_owned());
    }
    if exact >= Some(Access::Manage) && !archived && !entry.path.is_empty() {
        actions.push("manage".to_owned());
    }
    let source_task_url = entry
        .source_task_instance_id
        .map(|instance| format!("/projects/{project_id}?instance={instance}"));
    WorkspaceEntryView {
        id: entry.id,
        kind: entry.kind.clone(),
        name: entry.name.clone(),
        path: entry.path.clone(),
        size: entry.size,
        content_type: entry.content_type.clone(),
        version: entry.version,
        created_by_kind: entry.created_by_kind.clone(),
        created_by_name: entry.created_by_name.clone(),
        updated_by_kind: entry.updated_by_kind.clone(),
        updated_by_name: entry.updated_by_name.clone(),
        created_at: entry.created_at,
        updated_at: entry.updated_at,
        source_task_id: entry.source_task_id,
        source_task_instance_id: entry.source_task_instance_id,
        source_task_url,
        allowed_actions: actions,
    }
}

#[derive(Serialize, ToSchema, Clone)]
struct WorkspaceCapacity {
    used_bytes: i64,
    quota_bytes: i64,
}

#[derive(Serialize, ToSchema, Clone)]
struct WorkspaceRootInfo {
    id: Uuid,
    project_id: Uuid,
    owner_kind: String,
    owner_name: String,
    owner_membership_id: Option<Uuid>,
    owner_agent_id: Option<Uuid>,
    access: String,
    active: bool,
    archived: bool,
    is_mine: bool,
    capacity: WorkspaceCapacity,
}

async fn root_info(
    tx: &mut Tx,
    root: &RootRow,
    access: Access,
    member: Uuid,
) -> Result<WorkspaceRootInfo> {
    let used = used_bytes(tx, root.id).await?;
    Ok(WorkspaceRootInfo {
        id: root.id,
        project_id: root.project_id,
        owner_kind: root.owner_kind.clone(),
        owner_name: root.owner_name.clone(),
        owner_membership_id: root.owner_membership_id,
        owner_agent_id: root.owner_agent_id,
        access: access.as_str().to_owned(),
        active: root.active,
        archived: root.archived,
        is_mine: root.owner_kind == "user" && root.owner_membership_id == Some(member),
        capacity: WorkspaceCapacity {
            used_bytes: used,
            quota_bytes: root.quota_bytes,
        },
    })
}

#[derive(Serialize, ToSchema, Clone, FromRow)]
struct SharedAgentGrantView {
    id: Uuid,
    scope_entry_id: Option<Uuid>,
    scope_path: String,
    access: String,
}

#[derive(Serialize, ToSchema, Clone)]
struct SharedAgentView {
    agent_id: Uuid,
    name: String,
    active: bool,
    owner_membership_id: Uuid,
    grants: Vec<SharedAgentGrantView>,
}

#[derive(Serialize, ToSchema)]
struct WorkspaceOverview {
    project_id: Uuid,
    project_name: String,
    project_archived: bool,
    role: Option<String>,
    is_member: bool,
    my_root_id: Option<Uuid>,
    roots: Vec<WorkspaceRootInfo>,
    shared_agents: Vec<SharedAgentView>,
}

#[utoipa::path(operation_id="workspace_overview",get,path="/projects/{id}/workspace",params(("id"=Uuid, Path)),responses((status=200,body=WorkspaceOverview),(status=403),(status=404)))]
async fn overview(
    mut a: Auth,
    AxumPath(project_id): AxumPath<Uuid>,
) -> Result<Json<WorkspaceOverview>> {
    a = a.require("projects").await?;
    let project: Option<(String, bool)> =
        sqlx::query_as("SELECT name,archived FROM projects WHERE id=$1")
            .bind(project_id)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some((project_name, project_archived)) = project else {
        return denied(StatusCode::NOT_FOUND, "项目不存在");
    };
    let role = project_role(&mut a.tx, project_id, a.member, a.admin).await?;
    if role.is_none() {
        return a.deny("workspace.read", project_id.to_string()).await;
    }
    let is_member = actual_project_member(&mut a.tx, project_id, a.member).await?;
    let mut roots = Vec::new();
    let mut my_root_id = None;
    if is_member {
        let actor_name = a.profile_name().to_owned();
        if let Some(root) = ensure_user_root(&mut a.tx, project_id, a.member, &actor_name).await? {
            my_root_id = Some(root.id);
            roots.push(root_info(&mut a.tx, &root, Access::Manage, a.member).await?);
        }
    }
    let agent_roots: Vec<Uuid> = sqlx::query_scalar(
        "SELECT g.root_id FROM workspace_agent_admins g
         JOIN workspace_roots r ON r.id=g.root_id AND r.active
         JOIN agents ag ON ag.id=g.agent_id AND ag.active AND ag.owner_membership_id IS NULL
         JOIN project_agents pa ON pa.project_id=g.project_id AND pa.agent_id=g.agent_id AND pa.enabled
         WHERE g.project_id=$1 AND g.membership_id=$2
         ORDER BY g.created_at,g.root_id",
    )
    .bind(project_id)
    .bind(a.member)
    .fetch_all(&mut *a.tx)
    .await?;
    for root_id in agent_roots {
        let Some((root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await?
        else {
            continue;
        };
        if roots
            .iter()
            .any(|item: &WorkspaceRootInfo| item.id == root.id)
        {
            continue;
        }
        roots.push(root_info(&mut a.tx, &root, access.max, a.member).await?);
    }
    let agent_rows: Vec<(Uuid, String, bool, Uuid)> = if is_member {
        sqlx::query_as(
            "SELECT id,name,active,owner_membership_id FROM agents
             WHERE owner_membership_id=$1 ORDER BY name,id",
        )
        .bind(a.member)
        .fetch_all(&mut *a.tx)
        .await?
    } else {
        Vec::new()
    };
    let mut shared_agents = Vec::new();
    for (agent_id, name, active, owner_membership_id) in agent_rows {
        let grants: Vec<SharedAgentGrantView> = sqlx::query_as(
            "SELECT g.id,g.scope_entry_id,COALESCE(e.path,'') scope_path,g.access
             FROM workspace_agent_grants g
             LEFT JOIN workspace_entries e ON e.id=g.scope_entry_id
             WHERE g.project_id=$1 AND g.owner_membership_id=$2 AND g.agent_id=$3
             ORDER BY g.created_at,g.id",
        )
        .bind(project_id)
        .bind(a.member)
        .bind(agent_id)
        .fetch_all(&mut *a.tx)
        .await?;
        shared_agents.push(SharedAgentView {
            agent_id,
            name,
            active,
            owner_membership_id,
            grants,
        });
    }
    let response = WorkspaceOverview {
        project_id,
        project_name,
        project_archived,
        role,
        is_member,
        my_root_id,
        roots,
        shared_agents,
    };
    // Opening "my workspace" creates its root on first use, and that creation
    // must survive this otherwise read-only request.
    a.tx.commit().await?;
    Ok(Json(response))
}

#[utoipa::path(operation_id="workspace_root_detail",get,path="/projects/{id}/workspace/roots/{root}",params(("id"=Uuid, Path), ("root"=Uuid, Path)),responses((status=200,body=WorkspaceRootInfo),(status=403),(status=404)))]
async fn root_detail(
    mut a: Auth,
    AxumPath((project_id, root_id)): AxumPath<(Uuid, Uuid)>,
) -> Result<Json<WorkspaceRootInfo>> {
    a = a.require("projects").await?;
    let Some((root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.read", root_id.to_string()).await;
    };
    let info = root_info(&mut a.tx, &root, access.max, a.member).await?;
    Ok(Json(info))
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct ListingQuery {
    parent_id: Option<Uuid>,
    sort: Option<String>,
    order: Option<String>,
}

#[derive(Serialize, ToSchema, Clone)]
struct WorkspaceCrumb {
    id: Uuid,
    name: String,
    path: String,
}

#[derive(Serialize, ToSchema)]
struct WorkspaceListing {
    root: WorkspaceRootInfo,
    parent_id: Uuid,
    parent_path: String,
    breadcrumbs: Vec<WorkspaceCrumb>,
    access: String,
    entries: Vec<WorkspaceEntryView>,
}

async fn entry_by_id(tx: &mut Tx, root_id: Uuid, entry_id: Uuid) -> Result<Option<EntryRow>> {
    Ok(sqlx::query_as(&format!(
        "SELECT {ENTRY_SELECT} FROM {ENTRY_FROM} WHERE e.root_id=$1 AND e.id=$2"
    ))
    .bind(root_id)
    .bind(entry_id)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn breadcrumbs(tx: &mut Tx, entry_id: Uuid) -> Result<Vec<WorkspaceCrumb>> {
    let rows: Vec<(Uuid, String, String, bool)> = sqlx::query_as(
        "WITH RECURSIVE chain AS (
           SELECT id,parent_id,name,path,is_root,0 depth FROM workspace_entries WHERE id=$1
           UNION ALL
           SELECT e.id,e.parent_id,e.name,e.path,e.is_root,c.depth+1
           FROM workspace_entries e JOIN chain c ON e.id=c.parent_id
         )
         SELECT id,name,path,is_root FROM chain ORDER BY depth DESC",
    )
    .bind(entry_id)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .filter(|(_, _, _, is_root)| !*is_root)
        .map(|(id, name, path, _)| WorkspaceCrumb { id, name, path })
        .collect())
}

fn sort_entries(entries: &mut [WorkspaceEntryView], sort: Option<&str>, order: Option<&str>) {
    let sort = sort.unwrap_or("name");
    let descending = order == Some("desc");
    entries.sort_by(|left, right| {
        let folder_order = (right.kind == "folder").cmp(&(left.kind == "folder"));
        let value = match sort {
            "size" => left.size.cmp(&right.size),
            "updated_at" | "updated" => left.updated_at.cmp(&right.updated_at),
            _ => left.name.to_lowercase().cmp(&right.name.to_lowercase()),
        };
        let value = if descending { value.reverse() } else { value };
        folder_order.then(value).then(left.id.cmp(&right.id))
    });
}

#[utoipa::path(operation_id="workspace_entries_list",get,path="/projects/{id}/workspace/roots/{root}/entries",params(("id"=Uuid, Path), ("root"=Uuid, Path), ListingQuery),responses((status=200,body=WorkspaceListing),(status=403),(status=404)))]
async fn entries(
    mut a: Auth,
    AxumPath((project_id, root_id)): AxumPath<(Uuid, Uuid)>,
    Query(query): Query<ListingQuery>,
) -> Result<Json<WorkspaceListing>> {
    a = a.require("projects").await?;
    let Some((root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.read", root_id.to_string()).await;
    };
    let parent_id = query.parent_id.unwrap_or(root.id);
    let Some(parent) = entry_by_id(&mut a.tx, root_id, parent_id).await? else {
        return denied(StatusCode::NOT_FOUND, "目录不存在");
    };
    if parent.kind != "folder" || parent.trashed_at.is_some() {
        return denied(StatusCode::NOT_FOUND, "目录不存在");
    }
    if !access.visible_folder(&parent.path) {
        return a.deny("workspace.read", parent_id.to_string()).await;
    }
    let rows: Vec<EntryRow> = sqlx::query_as(&format!(
        "SELECT {ENTRY_SELECT} FROM {ENTRY_FROM}
         WHERE e.root_id=$1 AND e.parent_id=$2 AND e.trashed_at IS NULL
         ORDER BY (e.kind='folder') DESC,lower(e.name),e.id"
    ))
    .bind(root_id)
    .bind(parent_id)
    .fetch_all(&mut *a.tx)
    .await?;
    let mut entries: Vec<WorkspaceEntryView> = rows
        .iter()
        .filter(|row| {
            access.at(&row.path).is_some()
                || (row.kind == "folder" && access.visible_folder(&row.path))
        })
        .map(|row| entry_view(row, &access, root.archived, project_id))
        .collect();
    sort_entries(&mut entries, query.sort.as_deref(), query.order.as_deref());
    let crumbs = breadcrumbs(&mut a.tx, parent_id).await?;
    let root_info = root_info(&mut a.tx, &root, access.max, a.member).await?;
    Ok(Json(WorkspaceListing {
        root: root_info,
        parent_id,
        parent_path: parent.path,
        breadcrumbs: crumbs,
        access: access.max.as_str().to_owned(),
        entries,
    }))
}

#[derive(Serialize, ToSchema, FromRow)]
struct WorkspaceTreeFolder {
    id: Uuid,
    parent_id: Option<Uuid>,
    name: String,
    path: String,
}

#[utoipa::path(operation_id="workspace_tree",get,path="/projects/{id}/workspace/roots/{root}/tree",params(("id"=Uuid, Path), ("root"=Uuid, Path)),responses((status=200,body=[WorkspaceTreeFolder]),(status=403),(status=404)))]
async fn tree(
    mut a: Auth,
    AxumPath((project_id, root_id)): AxumPath<(Uuid, Uuid)>,
) -> Result<Json<Vec<WorkspaceTreeFolder>>> {
    a = a.require("projects").await?;
    let Some((_root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.read", root_id.to_string()).await;
    };
    let rows: Vec<WorkspaceTreeFolder> = sqlx::query_as(
        "SELECT id,parent_id,name,path FROM workspace_entries
         WHERE root_id=$1 AND kind='folder' AND NOT is_root AND trashed_at IS NULL
         ORDER BY path,id",
    )
    .bind(root_id)
    .fetch_all(&mut *a.tx)
    .await?;
    Ok(Json(
        rows.into_iter()
            .filter(|row| access.visible_folder(&row.path))
            .collect(),
    ))
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct SearchQuery {
    q: String,
    folder_id: Option<Uuid>,
}

#[utoipa::path(operation_id="workspace_search",get,path="/projects/{id}/workspace/roots/{root}/search",params(("id"=Uuid, Path), ("root"=Uuid, Path), SearchQuery),responses((status=200,body=[WorkspaceEntryView]),(status=403),(status=404)))]
async fn search(
    mut a: Auth,
    AxumPath((project_id, root_id)): AxumPath<(Uuid, Uuid)>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Vec<WorkspaceEntryView>>> {
    a = a.require("projects").await?;
    let Some((root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.read", root_id.to_string()).await;
    };
    let keyword = query.q.trim();
    if keyword.is_empty() || keyword.chars().count() > 200 {
        return Err(Error::invalid("搜索名称应为 1 到 200 个字符"));
    }
    let folder_id = query.folder_id.unwrap_or(root.id);
    let Some(folder) = entry_by_id(&mut a.tx, root_id, folder_id).await? else {
        return denied(StatusCode::NOT_FOUND, "目录不存在");
    };
    if folder.kind != "folder"
        || folder.trashed_at.is_some()
        || !access.visible_folder(&folder.path)
    {
        return a.deny("workspace.read", folder_id.to_string()).await;
    }
    let rows: Vec<EntryRow> = sqlx::query_as(&format!(
        "SELECT {ENTRY_SELECT} FROM {ENTRY_FROM}
         WHERE e.root_id=$1 AND e.trashed_at IS NULL
           AND lower(e.name) LIKE '%'||lower($2)||'%'
           AND ($3='' OR e.path=$3 OR left(e.path,length($3)+1)=$3||'/')
         ORDER BY lower(e.name),e.path,e.id LIMIT 500"
    ))
    .bind(root_id)
    .bind(keyword)
    .bind(&folder.path)
    .fetch_all(&mut *a.tx)
    .await?;
    let entries: Vec<WorkspaceEntryView> = rows
        .iter()
        .filter(|row| {
            access.at(&row.path).is_some()
                || (row.kind == "folder" && access.visible_folder(&row.path))
        })
        .take(200)
        .map(|row| entry_view(row, &access, root.archived, project_id))
        .collect();
    Ok(Json(entries))
}

#[derive(Serialize, ToSchema, FromRow, Clone)]
struct WorkspaceVersionView {
    id: Uuid,
    version: i32,
    size: i64,
    content_type: String,
    sha256: String,
    actor_kind: String,
    actor_name: String,
    source_task_id: Option<Uuid>,
    source_task_instance_id: Option<Uuid>,
    note: String,
    created_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
struct WorkspaceEntryDetail {
    entry: WorkspaceEntryView,
    preview_kind: String,
    editable: bool,
    content: Option<String>,
    unavailable_reason: Option<String>,
    versions: Vec<WorkspaceVersionView>,
    retention_until: Option<DateTime<Utc>>,
    retention_reason: Option<String>,
}

async fn version_rows(tx: &mut Tx, entry_id: Uuid) -> Result<Vec<WorkspaceVersionView>> {
    Ok(sqlx::query_as(
        "SELECT v.id,v.version,v.size,v.content_type,v.sha256,v.actor_kind,v.actor_name,
           v.source_task_id,(SELECT t.instance_id FROM tasks t WHERE t.id=v.source_task_id) source_task_instance_id,
           v.note,v.created_at
         FROM workspace_versions v WHERE v.entry_id=$1 ORDER BY v.version DESC",
    )
    .bind(entry_id)
    .fetch_all(&mut **tx)
    .await?)
}

#[utoipa::path(operation_id="workspace_entry_detail",get,path="/projects/{id}/workspace/roots/{root}/entries/{entry}",params(("id"=Uuid, Path), ("root"=Uuid, Path), ("entry"=Uuid, Path)),responses((status=200,body=WorkspaceEntryDetail),(status=403),(status=404)))]
async fn entry_detail(
    mut a: Auth,
    AxumPath((project_id, root_id, entry_id)): AxumPath<(Uuid, Uuid, Uuid)>,
) -> Result<Json<WorkspaceEntryDetail>> {
    a = a.require("projects").await?;
    let Some((root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.read", root_id.to_string()).await;
    };
    let Some(entry) = entry_by_id(&mut a.tx, root_id, entry_id).await? else {
        return denied(StatusCode::NOT_FOUND, "文件不存在");
    };
    if entry.trashed_at.is_some() || !access.can(&entry.path, Access::Read) {
        return a.deny("workspace.read", entry_id.to_string()).await;
    }
    if entry.kind == "folder" {
        let view = entry_view(&entry, &access, root.archived, project_id);
        return Ok(Json(WorkspaceEntryDetail {
            entry: view,
            preview_kind: "folder".into(),
            editable: false,
            content: None,
            unavailable_reason: None,
            versions: Vec::new(),
            retention_until: entry.retention_until,
            retention_reason: entry.retention_reason.clone(),
        }));
    }
    let mut content = None;
    let mut reason = None;
    let kind = preview_kind(&entry.content_type, &entry.name);
    if kind != "image" && kind != "unsupported" {
        if entry.size > MAX_PREVIEW_BYTES as i64 {
            reason = Some("文件较大，未展示预览内容，请下载查看".to_owned());
        } else if let Some(version_id) = entry.current_version_id {
            let bytes = super::html_store::workspace_version_bytes(&mut a.tx, version_id).await?;
            if is_textual(&entry.content_type, &entry.name) {
                match String::from_utf8(bytes) {
                    Ok(text) => content = Some(text),
                    Err(_) => reason = Some("文件不是有效的 UTF-8 文本，请下载查看".to_owned()),
                }
            } else {
                reason = Some("此类型不支持预览，请下载查看".to_owned());
            }
        }
    } else if kind == "image" {
        reason = Some("图片可预览；HTML 和 SVG 仅显示源码".to_owned());
        if kind == "image" {
            reason = None;
        }
    } else {
        reason = Some("此类型不支持预览，请下载查看".to_owned());
    }
    let view = entry_view(&entry, &access, root.archived, project_id);
    let editable = !root.archived
        && matches!(kind, "text" | "markdown")
        && access.can(&entry.path, Access::Write);
    Ok(Json(WorkspaceEntryDetail {
        entry: view,
        preview_kind: kind.to_owned(),
        editable,
        content,
        unavailable_reason: reason,
        versions: version_rows(&mut a.tx, entry_id).await?,
        retention_until: entry.retention_until,
        retention_reason: entry.retention_reason.clone(),
    }))
}

#[derive(Serialize, ToSchema)]
struct WorkspaceMutation {
    request_id: Uuid,
    entry: WorkspaceEntryView,
    version: Option<i32>,
    skipped: bool,
}

pub(super) struct ActorInfo {
    pub kind: &'static str,
    pub id: Option<Uuid>,
    pub name: String,
    pub task_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub note: String,
}

fn member_actor(a: &Auth, note: &str) -> ActorInfo {
    ActorInfo {
        kind: "member",
        id: Some(a.member),
        name: a.profile_name().to_owned(),
        task_id: None,
        run_id: None,
        note: note.to_owned(),
    }
}

pub(super) async fn add_file_version(
    tx: &mut Tx,
    root_id: Uuid,
    entry_id: Uuid,
    content_type: &str,
    bytes: &[u8],
    actor: &ActorInfo,
) -> Result<i32> {
    let version: i32 = sqlx::query_scalar(
        "SELECT COALESCE(max(version),0)+1 FROM workspace_versions WHERE entry_id=$1",
    )
    .bind(entry_id)
    .fetch_one(&mut **tx)
    .await?;
    let version_id = Uuid::new_v4();
    let path: String = sqlx::query_scalar("SELECT path FROM workspace_entries WHERE id=$1")
        .bind(entry_id)
        .fetch_one(&mut **tx)
        .await?;
    let storage_key =
        super::html_store::workspace_storage_for_write(tx, version_id, &path, bytes).await?;
    sqlx::query(
        "INSERT INTO workspace_versions(id,tenant_id,project_id,root_id,entry_id,version,content,storage_key,
           size,sha256,content_type,actor_kind,actor_id,actor_name,source_task_id,source_run_id,note)
         SELECT $1,current_tenant(),project_id,root_id,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14
         FROM workspace_entries WHERE id=$2",
    )
    .bind(version_id)
    .bind(entry_id)
    .bind(version)
    .bind(storage_key.is_none().then_some(bytes))
    .bind(&storage_key)
    .bind(bytes.len() as i64)
    .bind(sha256_hex(bytes))
    .bind(content_type)
    .bind(actor.kind)
    .bind(actor.id)
    .bind(&actor.name)
    .bind(actor.task_id)
    .bind(actor.run_id)
    .bind(&actor.note)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE workspace_entries SET current_version_id=$1,size=$2,content_type=$3,
           updated_by_kind=$4,updated_by_id=$5,updated_by_name=$6,updated_at=now()
         WHERE id=$7 AND root_id=$8",
    )
    .bind(version_id)
    .bind(bytes.len() as i64)
    .bind(content_type)
    .bind(actor.kind)
    .bind(actor.id)
    .bind(&actor.name)
    .bind(entry_id)
    .bind(root_id)
    .execute(&mut **tx)
    .await?;
    Ok(version)
}

async fn insert_file_entry(
    tx: &mut Tx,
    root: &RootRow,
    parent: &EntryRow,
    name: &str,
    content_type: &str,
    bytes: &[u8],
    actor: &ActorInfo,
) -> Result<(Uuid, i32)> {
    let id = Uuid::new_v4();
    let path = child_path(&parent.path, name);
    sqlx::query(
        "INSERT INTO workspace_entries(id,tenant_id,project_id,root_id,parent_id,kind,name,path,
           content_type,size,created_by_kind,created_by_id,created_by_name,updated_by_kind,
           updated_by_id,updated_by_name)
         VALUES($1,current_tenant(),$2,$3,$4,'file',$5,$6,$7,0,$8,$9,$10,$8,$9,$10)",
    )
    .bind(id)
    .bind(root.project_id)
    .bind(root.id)
    .bind(parent.id)
    .bind(name)
    .bind(&path)
    .bind(content_type)
    .bind(actor.kind)
    .bind(actor.id)
    .bind(&actor.name)
    .execute(&mut **tx)
    .await?;
    add_file_version(tx, root.id, id, content_type, bytes, actor).await?;
    Ok((id, 1))
}

async fn child_named(
    tx: &mut Tx,
    root_id: Uuid,
    parent_id: Uuid,
    name: &str,
) -> Result<Option<EntryRow>> {
    Ok(sqlx::query_as(&format!(
        "SELECT {ENTRY_SELECT} FROM {ENTRY_FROM}
         WHERE e.root_id=$1 AND e.parent_id=$2 AND e.trashed_at IS NULL
           AND lower(e.name)=lower($3)"
    ))
    .bind(root_id)
    .bind(parent_id)
    .bind(name)
    .fetch_optional(&mut **tx)
    .await?)
}

fn suggested_name(name: &str, index: i32, is_folder: bool) -> String {
    if index <= 1 {
        return name.to_owned();
    }
    if is_folder {
        return format!("{name} ({index})");
    }
    if let Some(dot) = name.rfind('.')
        && dot > 0
    {
        return format!("{} ({index}){}", &name[..dot], &name[dot..]);
    }
    format!("{name} ({index})")
}

async fn unique_name(
    tx: &mut Tx,
    root_id: Uuid,
    parent_id: Uuid,
    name: &str,
    is_folder: bool,
) -> Result<String> {
    for index in 1..=10000 {
        let candidate = suggested_name(name, index, is_folder);
        if child_named(tx, root_id, parent_id, &candidate)
            .await?
            .is_none()
        {
            return Ok(candidate);
        }
    }
    Err(Error::invalid("无法生成不重复的文件名称"))
}

fn name_conflict(existing: &EntryRow, suggested: &str) -> Error {
    Error::detail(
        StatusCode::CONFLICT,
        "name_conflict",
        "当前目录已有同名文件或文件夹",
        json!({
            "existing_id": existing.id,
            "existing_kind": existing.kind,
            "existing_size": existing.size,
            "existing_version": existing.version,
            "suggested_name": suggested,
        }),
    )
}

fn version_conflict(entry: &EntryRow) -> Error {
    Error::detail(
        StatusCode::CONFLICT,
        "version_conflict",
        "文件已被其他人或智能体更新，请对比最新内容、另存或重新加载",
        json!({
            "current_version": entry.version,
            "current_version_id": entry.current_version_id,
            "updated_by_kind": entry.updated_by_kind,
            "updated_by_name": entry.updated_by_name,
            "updated_at": entry.updated_at,
        }),
    )
}

#[derive(Deserialize, ToSchema)]
struct CreateFolderInput {
    parent_id: Option<Uuid>,
    name: String,
}

#[utoipa::path(operation_id="workspace_folder_create",post,path="/projects/{id}/workspace/roots/{root}/folders",request_body=CreateFolderInput,params(("id"=Uuid, Path), ("root"=Uuid, Path)),responses((status=200,body=WorkspaceMutation),(status=403),(status=409),(status=422)))]
async fn create_folder(
    mut a: Auth,
    AxumPath((project_id, root_id)): AxumPath<(Uuid, Uuid)>,
    Json(input): Json<CreateFolderInput>,
) -> Result<Json<WorkspaceMutation>> {
    a = a.require("projects").await?;
    let Some((root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.write", root_id.to_string()).await;
    };
    if root.archived {
        return Err(archived_error());
    }
    let parent_id = input.parent_id.unwrap_or(root.id);
    let Some(parent) = entry_by_id(&mut a.tx, root_id, parent_id).await? else {
        return denied(StatusCode::NOT_FOUND, "目录不存在");
    };
    if parent.kind != "folder" || parent.trashed_at.is_some() {
        return denied(StatusCode::NOT_FOUND, "目录不存在");
    }
    if !access.can(&parent.path, Access::Manage) {
        return a.deny("workspace.manage", parent_id.to_string()).await;
    }
    let name = clean_name(&input.name)?;
    if let Some(existing) = child_named(&mut a.tx, root_id, parent_id, &name).await? {
        let suggestion = unique_name(&mut a.tx, root_id, parent_id, &name, true).await?;
        return Err(name_conflict(&existing, &suggestion));
    }
    let id = Uuid::new_v4();
    let path = child_path(&parent.path, &name);
    let actor = member_actor(&a, "");
    sqlx::query(
        "INSERT INTO workspace_entries(id,tenant_id,project_id,root_id,parent_id,kind,name,path,
           created_by_kind,created_by_id,created_by_name,updated_by_kind,updated_by_id,updated_by_name)
         VALUES($1,current_tenant(),$2,$3,$4,'folder',$5,$6,$7,$8,$9,$7,$8,$9)",
    )
    .bind(id)
    .bind(project_id)
    .bind(root_id)
    .bind(parent_id)
    .bind(&name)
    .bind(&path)
    .bind(actor.kind)
    .bind(actor.id)
    .bind(&actor.name)
    .execute(&mut *a.tx)
    .await?;
    let entry = entry_by_id(&mut a.tx, root_id, id).await?.ok_or_else(|| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "目录创建失败",
        )
    })?;
    let view = entry_view(&entry, &access, root.archived, project_id);
    let request_id = a
        .finish_id(
            "workspace.folder.create",
            format!("{project_id}/{root_id}/{path}"),
        )
        .await?;
    Ok(Json(WorkspaceMutation {
        request_id,
        entry: view,
        version: None,
        skipped: false,
    }))
}

#[derive(Deserialize, ToSchema)]
struct FileInput {
    parent_id: Option<Uuid>,
    name: String,
    content_type: Option<String>,
    /// Base64 encoded file content.
    data: String,
    /// `keep_both`, `skip` or `new_version`.
    conflict: Option<String>,
    base_version: Option<i32>,
}

#[utoipa::path(operation_id="workspace_file_create",post,path="/projects/{id}/workspace/roots/{root}/files",request_body=FileInput,params(("id"=Uuid, Path), ("root"=Uuid, Path)),responses((status=200,body=WorkspaceMutation),(status=403),(status=409),(status=422)))]
async fn create_file(
    mut a: Auth,
    AxumPath((project_id, root_id)): AxumPath<(Uuid, Uuid)>,
    Json(input): Json<FileInput>,
) -> Result<Json<WorkspaceMutation>> {
    a = a.require("projects").await?;
    let Some((root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.write", root_id.to_string()).await;
    };
    if root.archived {
        return Err(archived_error());
    }
    let parent_id = input.parent_id.unwrap_or(root.id);
    let Some(parent) = entry_by_id(&mut a.tx, root_id, parent_id).await? else {
        return denied(StatusCode::NOT_FOUND, "目录不存在");
    };
    if parent.kind != "folder" || parent.trashed_at.is_some() {
        return denied(StatusCode::NOT_FOUND, "目录不存在");
    }
    if !access.can(&parent.path, Access::Write) {
        return a.deny("workspace.write", parent_id.to_string()).await;
    }
    let mut name = clean_name(&input.name)?;
    let content_type = content_type_or_default(input.content_type.as_deref(), &name);
    let bytes = decode_data(&input.data)?;
    let existing = child_named(&mut a.tx, root_id, parent_id, &name).await?;
    let mode = input.conflict.as_deref();
    if !matches!(mode, None | Some("keep_both" | "skip" | "new_version")) {
        return Err(Error::invalid("同名处理方式无效"));
    }
    if let Some(existing) = &existing {
        if mode == Some("skip") {
            let entry = entry_by_id(&mut a.tx, root_id, existing.id)
                .await?
                .unwrap_or_else(|| existing.clone());
            let view = entry_view(&entry, &access, root.archived, project_id);
            let request_id = a
                .finish_id(
                    "workspace.file.skip",
                    format!("{project_id}/{root_id}/{}", entry.path),
                )
                .await?;
            return Ok(Json(WorkspaceMutation {
                request_id,
                entry: view,
                version: Some(entry.version),
                skipped: true,
            }));
        }
        if mode == Some("new_version") {
            if existing.kind != "file" {
                return Err(Error::new(
                    StatusCode::CONFLICT,
                    "name_conflict",
                    "同名文件夹已存在，不能作为文件的新版本",
                ));
            }
            if !access.can(&existing.path, Access::Write) {
                return a.deny("workspace.write", existing.id.to_string()).await;
            }
            if let Some(base) = input.base_version
                && base != existing.version
            {
                return Err(version_conflict(existing));
            }
            check_quota(&mut a.tx, &root, bytes.len() as i64).await?;
            let actor = member_actor(&a, "same-name upload");
            let version = add_file_version(
                &mut a.tx,
                root_id,
                existing.id,
                &content_type,
                &bytes,
                &actor,
            )
            .await?;
            let entry = entry_by_id(&mut a.tx, root_id, existing.id)
                .await?
                .ok_or_else(|| {
                    Error::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "internal_error",
                        "上传失败",
                    )
                })?;
            let view = entry_view(&entry, &access, root.archived, project_id);
            let request_id = a
                .finish_id(
                    "workspace.file.upload.new_version",
                    format!("{project_id}/{root_id}/{}", entry.path),
                )
                .await?;
            return Ok(Json(WorkspaceMutation {
                request_id,
                entry: view,
                version: Some(version),
                skipped: false,
            }));
        }
        if mode.is_none() {
            let suggestion = unique_name(
                &mut a.tx,
                root_id,
                parent_id,
                &name,
                existing.kind == "folder",
            )
            .await?;
            return Err(name_conflict(existing, &suggestion));
        }
        // keep_both: choose a display-preserving name and create a separate file.
        name = unique_name(&mut a.tx, root_id, parent_id, &name, false).await?;
    }
    if !access.can(&parent.path, Access::Write) {
        return a.deny("workspace.write", parent_id.to_string()).await;
    }
    check_quota(&mut a.tx, &root, bytes.len() as i64).await?;
    let actor = member_actor(&a, "");
    let (id, version) = insert_file_entry(
        &mut a.tx,
        &root,
        &parent,
        &name,
        &content_type,
        &bytes,
        &actor,
    )
    .await?;
    let entry = entry_by_id(&mut a.tx, root_id, id).await?.ok_or_else(|| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "文件创建失败",
        )
    })?;
    let view = entry_view(&entry, &access, root.archived, project_id);
    let request_id = a
        .finish_id(
            "workspace.file.create",
            format!("{project_id}/{root_id}/{}", entry.path),
        )
        .await?;
    Ok(Json(WorkspaceMutation {
        request_id,
        entry: view,
        version: Some(version),
        skipped: false,
    }))
}

#[derive(Deserialize, ToSchema)]
struct ContentInput {
    /// Base64 encoded file content.
    data: String,
    content_type: Option<String>,
    base_version: Option<i32>,
}

#[utoipa::path(operation_id="workspace_file_update",put,path="/projects/{id}/workspace/roots/{root}/entries/{entry}/content",request_body=ContentInput,params(("id"=Uuid, Path), ("root"=Uuid, Path), ("entry"=Uuid, Path)),responses((status=200,body=WorkspaceMutation),(status=403),(status=409),(status=422)))]
async fn update_content(
    mut a: Auth,
    AxumPath((project_id, root_id, entry_id)): AxumPath<(Uuid, Uuid, Uuid)>,
    Json(input): Json<ContentInput>,
) -> Result<Json<WorkspaceMutation>> {
    a = a.require("projects").await?;
    let Some((root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.write", root_id.to_string()).await;
    };
    if root.archived {
        return Err(archived_error());
    }
    let Some(entry) = entry_by_id(&mut a.tx, root_id, entry_id).await? else {
        return denied(StatusCode::NOT_FOUND, "文件不存在");
    };
    if entry.kind != "file" || entry.trashed_at.is_some() {
        return denied(StatusCode::NOT_FOUND, "文件不存在");
    }
    if !access.can(&entry.path, Access::Write) {
        return a.deny("workspace.write", entry_id.to_string()).await;
    }
    if let Some(base) = input.base_version
        && base != entry.version
    {
        return Err(version_conflict(&entry));
    }
    let bytes = decode_data(&input.data)?;
    let content_type = input
        .content_type
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| entry.content_type.clone());
    check_quota(&mut a.tx, &root, bytes.len() as i64).await?;
    let actor = member_actor(&a, "");
    let version =
        add_file_version(&mut a.tx, root_id, entry.id, &content_type, &bytes, &actor).await?;
    let entry = entry_by_id(&mut a.tx, root_id, entry_id)
        .await?
        .ok_or_else(|| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "保存失败",
            )
        })?;
    let view = entry_view(&entry, &access, root.archived, project_id);
    let request_id = a
        .finish_id(
            "workspace.file.update",
            format!("{project_id}/{root_id}/{}", entry.path),
        )
        .await?;
    Ok(Json(WorkspaceMutation {
        request_id,
        entry: view,
        version: Some(version),
        skipped: false,
    }))
}

#[derive(Deserialize, ToSchema)]
struct SaveAsInput {
    parent_id: Option<Uuid>,
    name: String,
    content_type: Option<String>,
    data: String,
    conflict: Option<String>,
}

#[utoipa::path(operation_id="workspace_file_save_as",post,path="/projects/{id}/workspace/roots/{root}/entries/{entry}/save-as",request_body=SaveAsInput,params(("id"=Uuid, Path), ("root"=Uuid, Path), ("entry"=Uuid, Path)),responses((status=200,body=WorkspaceMutation),(status=403),(status=409),(status=422)))]
async fn save_as(
    mut a: Auth,
    AxumPath((project_id, root_id, entry_id)): AxumPath<(Uuid, Uuid, Uuid)>,
    Json(input): Json<SaveAsInput>,
) -> Result<Json<WorkspaceMutation>> {
    a = a.require("projects").await?;
    let Some((root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.write", root_id.to_string()).await;
    };
    if root.archived {
        return Err(archived_error());
    }
    let Some(source) = entry_by_id(&mut a.tx, root_id, entry_id).await? else {
        return denied(StatusCode::NOT_FOUND, "文件不存在");
    };
    if source.kind != "file" || source.trashed_at.is_some() {
        return denied(StatusCode::NOT_FOUND, "文件不存在");
    }
    if !access.can(&source.path, Access::Read) {
        return a.deny("workspace.read", entry_id.to_string()).await;
    }
    let parent_id = input.parent_id.unwrap_or(root.id);
    let Some(parent) = entry_by_id(&mut a.tx, root_id, parent_id).await? else {
        return denied(StatusCode::NOT_FOUND, "目录不存在");
    };
    if parent.kind != "folder" || parent.trashed_at.is_some() {
        return denied(StatusCode::NOT_FOUND, "目录不存在");
    }
    if !access.can(&parent.path, Access::Write) {
        return a.deny("workspace.write", parent_id.to_string()).await;
    }
    let mut name = clean_name(&input.name)?;
    if let Some(existing) = child_named(&mut a.tx, root_id, parent_id, &name).await? {
        match input.conflict.as_deref() {
            Some("keep_both") => {
                name = unique_name(&mut a.tx, root_id, parent_id, &name, false).await?;
            }
            Some("skip") => {
                let view = entry_view(&existing, &access, root.archived, project_id);
                let request_id = a
                    .finish_id(
                        "workspace.file.save_as.skip",
                        format!("{project_id}/{root_id}/{}", existing.path),
                    )
                    .await?;
                return Ok(Json(WorkspaceMutation {
                    request_id,
                    entry: view,
                    version: Some(existing.version),
                    skipped: true,
                }));
            }
            _ => {
                let suggestion = unique_name(&mut a.tx, root_id, parent_id, &name, false).await?;
                return Err(name_conflict(&existing, &suggestion));
            }
        }
    }
    let bytes = decode_data(&input.data)?;
    let content_type = input
        .content_type
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| content_type_or_default(None, &name));
    check_quota(&mut a.tx, &root, bytes.len() as i64).await?;
    let actor = member_actor(&a, &format!("save-as from v{}", source.version));
    let (id, version) = insert_file_entry(
        &mut a.tx,
        &root,
        &parent,
        &name,
        &content_type,
        &bytes,
        &actor,
    )
    .await?;
    let entry = entry_by_id(&mut a.tx, root_id, id).await?.ok_or_else(|| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "另存失败",
        )
    })?;
    let view = entry_view(&entry, &access, root.archived, project_id);
    let request_id = a
        .finish_id(
            "workspace.file.save_as",
            format!("{project_id}/{root_id}/{}", entry.path),
        )
        .await?;
    Ok(Json(WorkspaceMutation {
        request_id,
        entry: view,
        version: Some(version),
        skipped: false,
    }))
}

async fn perform_move(
    tx: &mut Tx,
    root_id: Uuid,
    entry: &EntryRow,
    target_parent: &EntryRow,
    new_name: &str,
    actor: &ActorInfo,
) -> Result<String> {
    if entry.is_root {
        return Err(Error::invalid("根目录不能改名、移动或删除"));
    }
    let new_path = child_path(&target_parent.path, new_name);
    if entry.kind == "folder"
        && (target_parent.path == entry.path
            || target_parent
                .path
                .strip_prefix(&entry.path)
                .is_some_and(|rest| rest.starts_with('/')))
    {
        return Err(Error::invalid("不能将文件夹移动到自身或子目录"));
    }
    if new_path == entry.path && target_parent.id == entry.parent_id.unwrap_or(Uuid::nil()) {
        return Ok(new_path);
    }
    sqlx::query(
        "WITH RECURSIVE sub AS (
           SELECT id,parent_id,path FROM workspace_entries
             WHERE root_id=$1 AND id=$2
           UNION ALL
           SELECT e.id,e.parent_id,e.path FROM workspace_entries e
             JOIN sub s ON e.parent_id=s.id AND e.root_id=$1
         )
         UPDATE workspace_entries e
         SET path=$4 || substr(e.path,char_length($3)+1),
             parent_id=CASE WHEN e.id=$2 THEN $5 ELSE e.parent_id END,
             name=CASE WHEN e.id=$2 THEN $6 ELSE e.name END,
             updated_by_kind=$7,updated_by_id=$8,updated_by_name=$9,updated_at=now()
         FROM sub s WHERE e.id=s.id",
    )
    .bind(root_id)
    .bind(entry.id)
    .bind(&entry.path)
    .bind(&new_path)
    .bind(target_parent.id)
    .bind(new_name)
    .bind(actor.kind)
    .bind(actor.id)
    .bind(&actor.name)
    .execute(&mut **tx)
    .await?;
    Ok(new_path)
}

#[derive(Deserialize, ToSchema)]
struct PatchEntryInput {
    name: Option<String>,
    parent_id: Option<Uuid>,
}

#[utoipa::path(operation_id="workspace_entry_patch",patch,path="/projects/{id}/workspace/roots/{root}/entries/{entry}",request_body=PatchEntryInput,params(("id"=Uuid, Path), ("root"=Uuid, Path), ("entry"=Uuid, Path)),responses((status=200,body=WorkspaceMutation),(status=403),(status=409),(status=422)))]
async fn patch_entry(
    mut a: Auth,
    AxumPath((project_id, root_id, entry_id)): AxumPath<(Uuid, Uuid, Uuid)>,
    Json(input): Json<PatchEntryInput>,
) -> Result<Json<WorkspaceMutation>> {
    a = a.require("projects").await?;
    let Some((root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.manage", root_id.to_string()).await;
    };
    if root.archived {
        return Err(archived_error());
    }
    if input.name.is_none() && input.parent_id.is_none() {
        return Err(Error::invalid("请填写新名称或目标目录"));
    }
    let Some(entry) = entry_by_id(&mut a.tx, root_id, entry_id).await? else {
        return denied(StatusCode::NOT_FOUND, "文件不存在");
    };
    if entry.trashed_at.is_some() {
        return denied(StatusCode::NOT_FOUND, "文件不存在");
    }
    if entry.path.is_empty() {
        return Err(Error::invalid("根目录不能改名、移动或删除"));
    }
    if !access.can(&entry.path, Access::Manage) {
        return a.deny("workspace.manage", entry_id.to_string()).await;
    }
    let target_parent_id = input
        .parent_id
        .unwrap_or_else(|| entry.parent_id.unwrap_or(root.id));
    let Some(target_parent) = entry_by_id(&mut a.tx, root_id, target_parent_id).await? else {
        return denied(StatusCode::NOT_FOUND, "目标目录不存在");
    };
    if target_parent.kind != "folder" || target_parent.trashed_at.is_some() {
        return denied(StatusCode::NOT_FOUND, "目标目录不存在");
    }
    if !access.can(&target_parent.path, Access::Manage) {
        return a
            .deny("workspace.manage", target_parent_id.to_string())
            .await;
    }
    let new_name = match input.name.as_deref() {
        Some(value) => clean_name(value)?,
        None => entry.name.clone(),
    };
    if target_parent.id == entry.parent_id.unwrap_or(root.id) && new_name == entry.name {
        let view = entry_view(&entry, &access, root.archived, project_id);
        let request_id = a
            .finish_id(
                "workspace.entry.rename",
                format!("{project_id}/{root_id}/{}", entry.path),
            )
            .await?;
        return Ok(Json(WorkspaceMutation {
            request_id,
            entry: view,
            version: (entry.kind == "file").then_some(entry.version),
            skipped: true,
        }));
    }
    if let Some(existing) = child_named(&mut a.tx, root_id, target_parent_id, &new_name).await?
        && existing.id != entry.id
    {
        let suggestion = unique_name(
            &mut a.tx,
            root_id,
            target_parent_id,
            &new_name,
            entry.kind == "folder",
        )
        .await?;
        return Err(name_conflict(&existing, &suggestion));
    }
    let actor = member_actor(&a, "");
    let new_path = perform_move(
        &mut a.tx,
        root_id,
        &entry,
        &target_parent,
        &new_name,
        &actor,
    )
    .await?;
    let entry = entry_by_id(&mut a.tx, root_id, entry_id)
        .await?
        .ok_or_else(|| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "移动失败",
            )
        })?;
    let view = entry_view(&entry, &access, root.archived, project_id);
    let request_id = a
        .finish_id(
            "workspace.entry.move",
            format!("{project_id}/{root_id}/{new_path}"),
        )
        .await?;
    Ok(Json(WorkspaceMutation {
        request_id,
        entry: view,
        version: (entry.kind == "file").then_some(entry.version),
        skipped: false,
    }))
}

#[derive(Deserialize, ToSchema)]
struct MoveEntriesInput {
    entry_ids: Vec<Uuid>,
    target_parent_id: Uuid,
}

#[utoipa::path(operation_id="workspace_entries_move",post,path="/projects/{id}/workspace/roots/{root}/move",request_body=MoveEntriesInput,params(("id"=Uuid, Path), ("root"=Uuid, Path)),responses((status=200,body=[WorkspaceEntryView]),(status=403),(status=409),(status=422)))]
async fn move_entries(
    mut a: Auth,
    AxumPath((project_id, root_id)): AxumPath<(Uuid, Uuid)>,
    Json(input): Json<MoveEntriesInput>,
) -> Result<Json<Vec<WorkspaceEntryView>>> {
    a = a.require("projects").await?;
    let Some((root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.manage", root_id.to_string()).await;
    };
    if root.archived {
        return Err(archived_error());
    }
    let ids: Vec<Uuid> = input
        .entry_ids
        .into_iter()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if ids.is_empty() || ids.len() > 100 {
        return Err(Error::invalid("请选择 1 到 100 个文件或文件夹"));
    }
    let Some(target_parent) = entry_by_id(&mut a.tx, root_id, input.target_parent_id).await? else {
        return denied(StatusCode::NOT_FOUND, "目标目录不存在");
    };
    if target_parent.kind != "folder" || target_parent.trashed_at.is_some() {
        return denied(StatusCode::NOT_FOUND, "目标目录不存在");
    }
    if !access.can(&target_parent.path, Access::Manage) {
        return a
            .deny("workspace.manage", target_parent.id.to_string())
            .await;
    }
    let actor = member_actor(&a, "");
    let mut moved = Vec::new();
    for id in ids {
        let Some(entry) = entry_by_id(&mut a.tx, root_id, id).await? else {
            return denied(StatusCode::NOT_FOUND, "文件不存在");
        };
        if entry.trashed_at.is_some() || entry.path.is_empty() {
            return Err(Error::invalid("所选项目不能移动"));
        }
        if !access.can(&entry.path, Access::Manage) {
            return a.deny("workspace.manage", id.to_string()).await;
        }
        if !access.can(&target_parent.path, Access::Manage) {
            return a
                .deny("workspace.manage", target_parent.id.to_string())
                .await;
        }
        if let Some(existing) =
            child_named(&mut a.tx, root_id, target_parent.id, &entry.name).await?
            && existing.id != entry.id
        {
            let suggestion = unique_name(
                &mut a.tx,
                root_id,
                target_parent.id,
                &entry.name,
                entry.kind == "folder",
            )
            .await?;
            return Err(name_conflict(&existing, &suggestion));
        }
        perform_move(
            &mut a.tx,
            root_id,
            &entry,
            &target_parent,
            &entry.name,
            &actor,
        )
        .await?;
        if let Some(updated) = entry_by_id(&mut a.tx, root_id, id).await? {
            moved.push(entry_view(&updated, &access, root.archived, project_id));
        }
    }
    let _ = a
        .finish_id("workspace.entries.move", format!("{project_id}/{root_id}"))
        .await?;
    Ok(Json(moved))
}

#[derive(Deserialize, ToSchema)]
struct CopyEntryInput {
    parent_id: Option<Uuid>,
    name: Option<String>,
}

#[utoipa::path(operation_id="workspace_entry_copy",post,path="/projects/{id}/workspace/roots/{root}/entries/{entry}/copy",request_body=CopyEntryInput,params(("id"=Uuid, Path), ("root"=Uuid, Path), ("entry"=Uuid, Path)),responses((status=200,body=WorkspaceMutation),(status=403),(status=409),(status=422)))]
async fn copy_entry(
    mut a: Auth,
    AxumPath((project_id, root_id, entry_id)): AxumPath<(Uuid, Uuid, Uuid)>,
    Json(input): Json<CopyEntryInput>,
) -> Result<Json<WorkspaceMutation>> {
    a = a.require("projects").await?;
    let Some((root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.write", root_id.to_string()).await;
    };
    if root.archived {
        return Err(archived_error());
    }
    let Some(source) = entry_by_id(&mut a.tx, root_id, entry_id).await? else {
        return denied(StatusCode::NOT_FOUND, "文件不存在");
    };
    if source.trashed_at.is_some() || source.path.is_empty() {
        return Err(Error::invalid("根目录不能复制"));
    }
    if !access.can(&source.path, Access::Read) {
        return a.deny("workspace.read", entry_id.to_string()).await;
    }
    let target_parent_id = input
        .parent_id
        .unwrap_or_else(|| source.parent_id.unwrap_or(root.id));
    let Some(target_parent) = entry_by_id(&mut a.tx, root_id, target_parent_id).await? else {
        return denied(StatusCode::NOT_FOUND, "目标目录不存在");
    };
    if target_parent.kind != "folder" || target_parent.trashed_at.is_some() {
        return denied(StatusCode::NOT_FOUND, "目标目录不存在");
    }
    if !access.can(&target_parent.path, Access::Write) {
        return a
            .deny("workspace.write", target_parent_id.to_string())
            .await;
    }
    if source.kind == "folder"
        && (target_parent.path == source.path
            || target_parent
                .path
                .strip_prefix(&source.path)
                .is_some_and(|rest| rest.starts_with('/')))
    {
        return Err(Error::invalid("不能将文件夹复制到自身或子目录"));
    }
    let explicit_name = input.name.as_deref().map(clean_name).transpose()?;
    let requested_name = explicit_name.clone().unwrap_or_else(|| {
        if target_parent.id == source.parent_id.unwrap_or(root.id) {
            suggested_name(&source.name, 2, source.kind == "folder")
        } else {
            source.name.clone()
        }
    });
    let target_name = if explicit_name.is_some()
        || child_named(&mut a.tx, root_id, target_parent.id, &requested_name)
            .await?
            .is_some()
    {
        if explicit_name.is_some() {
            if let Some(existing) =
                child_named(&mut a.tx, root_id, target_parent.id, &requested_name).await?
            {
                let suggestion = unique_name(
                    &mut a.tx,
                    root_id,
                    target_parent.id,
                    &requested_name,
                    source.kind == "folder",
                )
                .await?;
                return Err(name_conflict(&existing, &suggestion));
            }
            requested_name
        } else {
            unique_name(
                &mut a.tx,
                root_id,
                target_parent.id,
                &requested_name,
                source.kind == "folder",
            )
            .await?
        }
    } else {
        requested_name
    };
    let rows: Vec<EntryRow> = sqlx::query_as(&format!(
        "SELECT {ENTRY_SELECT} FROM {ENTRY_FROM}
         WHERE e.root_id=$1 AND e.trashed_at IS NULL
           AND (e.path=$2 OR left(e.path,length($2)+1)=$2||'/')
         ORDER BY length(e.path),e.id"
    ))
    .bind(root_id)
    .bind(&source.path)
    .fetch_all(&mut *a.tx)
    .await?;
    if rows.iter().any(|row| !access.can(&row.path, Access::Read)) {
        return a.deny("workspace.read", entry_id.to_string()).await;
    }
    let additional: i64 = rows
        .iter()
        .filter(|row| row.kind == "file")
        .map(|row| row.size)
        .sum();
    check_quota(&mut a.tx, &root, additional).await?;
    let mut mapping: BTreeMap<Uuid, (Uuid, String)> = BTreeMap::new();
    let mut top_id = None;
    for row in &rows {
        let (new_parent_id, new_path, new_name) = if row.id == source.id {
            (
                target_parent.id,
                child_path(&target_parent.path, &target_name),
                target_name.clone(),
            )
        } else {
            let parent_old = row.parent_id.unwrap_or(source.id);
            let Some((parent_new, parent_path)) = mapping.get(&parent_old) else {
                continue;
            };
            (
                *parent_new,
                child_path(parent_path, &row.name),
                row.name.clone(),
            )
        };
        let actor = member_actor(&a, &format!("copied_from:{}", row.id));
        let new_id = if row.kind == "folder" {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO workspace_entries(id,tenant_id,project_id,root_id,parent_id,kind,name,path,
                   created_by_kind,created_by_id,created_by_name,updated_by_kind,updated_by_id,updated_by_name)
                 VALUES($1,current_tenant(),$2,$3,$4,'folder',$5,$6,$7,$8,$9,$7,$8,$9)",
            )
            .bind(id)
            .bind(project_id)
            .bind(root_id)
            .bind(new_parent_id)
            .bind(&new_name)
            .bind(&new_path)
            .bind(actor.kind)
            .bind(actor.id)
            .bind(&actor.name)
            .execute(&mut *a.tx)
            .await?;
            id
        } else {
            let parent = entry_by_id(&mut a.tx, root_id, new_parent_id)
                .await?
                .ok_or_else(|| {
                    Error::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "internal_error",
                        "复制目标不存在",
                    )
                })?;
            let bytes: Vec<u8> = if let Some(version_id) = row.current_version_id {
                super::html_store::workspace_version_bytes(&mut a.tx, version_id).await?
            } else {
                Vec::new()
            };
            let (id, _) = insert_file_entry(
                &mut a.tx,
                &root,
                &parent,
                &new_name,
                &row.content_type,
                &bytes,
                &actor,
            )
            .await?;
            id
        };
        mapping.insert(row.id, (new_id, new_path));
        if row.id == source.id {
            top_id = Some(new_id);
        }
    }
    let id = top_id.ok_or_else(|| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "复制失败",
        )
    })?;
    let entry = entry_by_id(&mut a.tx, root_id, id).await?.ok_or_else(|| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "复制失败",
        )
    })?;
    let view = entry_view(&entry, &access, root.archived, project_id);
    let version = (entry.kind == "file").then_some(entry.version);
    let request_id = a
        .finish_id(
            "workspace.entry.copy",
            format!("{project_id}/{root_id}/{}", entry.path),
        )
        .await?;
    Ok(Json(WorkspaceMutation {
        request_id,
        entry: view,
        version,
        skipped: false,
    }))
}

#[derive(Serialize, ToSchema)]
struct WorkspaceImpact {
    entry_id: Uuid,
    affected_items: i64,
    protected_items: i64,
}

async fn impact_count(tx: &mut Tx, root_id: Uuid, entry_id: Uuid) -> Result<(i64, i64)> {
    let (affected, protected): (i64, i64) = sqlx::query_as(
        "WITH RECURSIVE sub AS (
           SELECT id,retention_until FROM workspace_entries
             WHERE root_id=$1 AND id=$2 AND trashed_at IS NULL
           UNION ALL
           SELECT e.id,e.retention_until FROM workspace_entries e
             JOIN sub s ON e.parent_id=s.id AND e.root_id=$1
             WHERE e.trashed_at IS NULL
         )
         SELECT count(*)::bigint,
           count(*) FILTER (WHERE retention_until IS NOT NULL AND retention_until>now())::bigint
         FROM sub",
    )
    .bind(root_id)
    .bind(entry_id)
    .fetch_one(&mut **tx)
    .await?;
    Ok((affected, protected))
}

#[utoipa::path(operation_id="workspace_entry_impact",get,path="/projects/{id}/workspace/roots/{root}/entries/{entry}/impact",params(("id"=Uuid, Path), ("root"=Uuid, Path), ("entry"=Uuid, Path)),responses((status=200,body=WorkspaceImpact),(status=403),(status=404)))]
async fn entry_impact(
    mut a: Auth,
    AxumPath((project_id, root_id, entry_id)): AxumPath<(Uuid, Uuid, Uuid)>,
) -> Result<Json<WorkspaceImpact>> {
    a = a.require("projects").await?;
    let Some((root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.read", root_id.to_string()).await;
    };
    let Some(entry) = entry_by_id(&mut a.tx, root_id, entry_id).await? else {
        return denied(StatusCode::NOT_FOUND, "文件不存在");
    };
    if entry.trashed_at.is_some() || !access.can(&entry.path, Access::Read) {
        return a.deny("workspace.read", entry_id.to_string()).await;
    }
    let (affected_items, protected_items) = if entry.kind == "folder" {
        impact_count(&mut a.tx, root_id, entry_id).await?
    } else {
        (
            1,
            i64::from(
                entry
                    .retention_until
                    .is_some_and(|until| until > Utc::now()),
            ),
        )
    };
    let _ = root;
    Ok(Json(WorkspaceImpact {
        entry_id,
        affected_items,
        protected_items,
    }))
}

#[derive(Deserialize, ToSchema)]
struct TrashInput {
    entry_ids: Vec<Uuid>,
}

#[derive(Serialize, ToSchema)]
struct TrashMutation {
    request_id: Uuid,
    trashed: usize,
    affected_items: i64,
}

async fn trash_one(tx: &mut Tx, root_id: Uuid, entry: &EntryRow, actor: &ActorInfo) -> Result<i64> {
    let now = Utc::now();
    let result = sqlx::query(
        "WITH RECURSIVE sub AS (
           SELECT id FROM workspace_entries WHERE root_id=$1 AND id=$2 AND trashed_at IS NULL
           UNION ALL
           SELECT e.id FROM workspace_entries e JOIN sub s ON e.parent_id=s.id
             WHERE e.root_id=$1 AND e.trashed_at IS NULL
         )
         UPDATE workspace_entries e
         SET trash_group=$2,trashed_at=$3,trashed_by_kind=$4,trashed_by_id=$5,
             trashed_by_name=$6,original_parent_id=e.parent_id,original_path=e.path,
             expires_at=$3 + interval '30 days'
         FROM sub s WHERE e.id=s.id",
    )
    .bind(root_id)
    .bind(entry.id)
    .bind(now)
    .bind(actor.kind)
    .bind(actor.id)
    .bind(&actor.name)
    .execute(&mut **tx)
    .await?;
    Ok(result.rows_affected() as i64)
}

#[utoipa::path(operation_id="workspace_trash",post,path="/projects/{id}/workspace/roots/{root}/trash",request_body=TrashInput,params(("id"=Uuid, Path), ("root"=Uuid, Path)),responses((status=200,body=TrashMutation),(status=403),(status=404),(status=422)))]
async fn trash_entries(
    mut a: Auth,
    AxumPath((project_id, root_id)): AxumPath<(Uuid, Uuid)>,
    Json(input): Json<TrashInput>,
) -> Result<Json<TrashMutation>> {
    a = a.require("projects").await?;
    let Some((root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.manage", root_id.to_string()).await;
    };
    if root.archived {
        return Err(archived_error());
    }
    let mut ids: Vec<Uuid> = input
        .entry_ids
        .into_iter()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if ids.is_empty() || ids.len() > 100 {
        return Err(Error::invalid("请选择 1 到 100 个文件或文件夹"));
    }
    let mut entries = Vec::new();
    for id in ids.drain(..) {
        let Some(entry) = entry_by_id(&mut a.tx, root_id, id).await? else {
            return denied(StatusCode::NOT_FOUND, "文件不存在");
        };
        if entry.trashed_at.is_some() {
            continue;
        }
        if entry.path.is_empty() {
            return Err(Error::invalid("根目录不能删除"));
        }
        if !access.can(&entry.path, Access::Manage) {
            return a.deny("workspace.manage", id.to_string()).await;
        }
        entries.push(entry);
    }
    entries.sort_by_key(|entry| entry.path.matches('/').count());
    let actor = member_actor(&a, "");
    let mut trashed = 0usize;
    let mut affected = 0i64;
    for entry in &entries {
        let Some(live) = entry_by_id(&mut a.tx, root_id, entry.id).await? else {
            continue;
        };
        if live.trashed_at.is_some() {
            continue;
        }
        affected += trash_one(&mut a.tx, root_id, &live, &actor).await?;
        trashed += 1;
    }
    let request_id = a
        .finish_id("workspace.trash", format!("{project_id}/{root_id}"))
        .await?;
    Ok(Json(TrashMutation {
        request_id,
        trashed,
        affected_items: affected,
    }))
}

#[derive(Serialize, ToSchema)]
struct WorkspaceTrashItem {
    id: Uuid,
    kind: String,
    name: String,
    path: String,
    original_path: String,
    original_parent_id: Option<Uuid>,
    size: i64,
    deleted_by_kind: Option<String>,
    deleted_by_name: Option<String>,
    deleted_at: Option<DateTime<Utc>>,
    expires_at: Option<DateTime<Utc>>,
    remaining_seconds: i64,
    affected_items: i64,
    protected_items: i64,
    retention_until: Option<DateTime<Utc>>,
    retention_reason: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct WorkspaceTrashListing {
    root: WorkspaceRootInfo,
    items: Vec<WorkspaceTrashItem>,
}

#[utoipa::path(operation_id="workspace_trash_list",get,path="/projects/{id}/workspace/roots/{root}/trash",params(("id"=Uuid, Path), ("root"=Uuid, Path)),responses((status=200,body=WorkspaceTrashListing),(status=403),(status=404)))]
async fn trash_list(
    mut a: Auth,
    AxumPath((project_id, root_id)): AxumPath<(Uuid, Uuid)>,
) -> Result<Json<WorkspaceTrashListing>> {
    a = a.require("projects").await?;
    let Some((root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.read", root_id.to_string()).await;
    };
    let rows: Vec<EntryRow> = sqlx::query_as(&format!(
        "SELECT {ENTRY_SELECT} FROM {ENTRY_FROM}
         WHERE e.root_id=$1 AND e.trashed_at IS NOT NULL AND e.trash_group=e.id
         ORDER BY e.trashed_at DESC,e.id"
    ))
    .bind(root_id)
    .fetch_all(&mut *a.tx)
    .await?;
    let now = Utc::now();
    let mut items = Vec::new();
    for row in rows {
        let scoped = access.can(&row.path, Access::Read)
            || access
                .at(row.original_path.as_deref().unwrap_or(""))
                .is_some();
        if !scoped {
            continue;
        }
        let (affected_items, protected_items): (i64, i64) = sqlx::query_as(
            "WITH RECURSIVE sub AS (
               SELECT id,retention_until FROM workspace_entries WHERE root_id=$1 AND trash_group=$2
               UNION ALL
               SELECT e.id,e.retention_until FROM workspace_entries e JOIN sub s ON e.parent_id=s.id
                 WHERE e.root_id=$1 AND e.trash_group=$2
             )
             SELECT count(*)::bigint,
               count(*) FILTER (WHERE retention_until IS NOT NULL AND retention_until>now())::bigint
             FROM sub",
        )
        .bind(root_id)
        .bind(row.id)
        .fetch_one(&mut *a.tx)
        .await?;
        let trashed_suffix: Option<String> =
            sqlx::query_scalar("SELECT trashed_by_kind FROM workspace_entries WHERE id=$1")
                .bind(row.id)
                .fetch_optional(&mut *a.tx)
                .await?
                .flatten();
        let remaining_seconds = row
            .expires_at
            .map(|expires| (expires - now).num_seconds().max(0))
            .unwrap_or(0);
        items.push(WorkspaceTrashItem {
            id: row.id,
            kind: row.kind,
            name: row.name,
            path: row.path,
            original_path: row.original_path.unwrap_or_default(),
            original_parent_id: row.original_parent_id,
            size: row.size,
            deleted_by_kind: trashed_suffix,
            deleted_by_name: row.trashed_by_name,
            deleted_at: row.trashed_at,
            expires_at: row.expires_at,
            remaining_seconds,
            affected_items,
            protected_items,
            retention_until: row.retention_until,
            retention_reason: row.retention_reason,
        });
    }
    let info = root_info(&mut a.tx, &root, access.max, a.member).await?;
    Ok(Json(WorkspaceTrashListing { root: info, items }))
}

#[derive(Deserialize, ToSchema)]
struct RestoreInput {
    target_parent_id: Option<Uuid>,
    name: Option<String>,
}

fn restore_parent_required() -> Error {
    Error::detail(
        StatusCode::CONFLICT,
        "restore_parent_required",
        "原父目录已删除，请选择新的恢复位置",
        json!({}),
    )
}

#[utoipa::path(operation_id="workspace_trash_restore",post,path="/projects/{id}/workspace/roots/{root}/trash/{entry}/restore",request_body=RestoreInput,params(("id"=Uuid, Path), ("root"=Uuid, Path), ("entry"=Uuid, Path)),responses((status=200,body=WorkspaceMutation),(status=403),(status=409),(status=422)))]
async fn restore_entry(
    mut a: Auth,
    AxumPath((project_id, root_id, entry_id)): AxumPath<(Uuid, Uuid, Uuid)>,
    Json(input): Json<RestoreInput>,
) -> Result<Json<WorkspaceMutation>> {
    a = a.require("projects").await?;
    let Some((root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.manage", root_id.to_string()).await;
    };
    if root.archived {
        return Err(archived_error());
    }
    let Some(entry) = entry_by_id(&mut a.tx, root_id, entry_id).await? else {
        return denied(StatusCode::NOT_FOUND, "回收站项目不存在");
    };
    if entry.trashed_at.is_none() || entry.trash_group != Some(entry.id) {
        return denied(StatusCode::NOT_FOUND, "回收站项目不存在");
    }
    let old_path = entry.path.clone();
    if !access.can(&old_path, Access::Manage)
        && !access
            .at(entry.original_path.as_deref().unwrap_or(""))
            .is_some_and(|level| level >= Access::Manage)
    {
        return a.deny("workspace.manage", entry_id.to_string()).await;
    }
    let target_parent_id = match input.target_parent_id.or(entry.original_parent_id) {
        Some(id) => id,
        None => return Err(restore_parent_required()),
    };
    let Some(target_parent) = entry_by_id(&mut a.tx, root_id, target_parent_id).await? else {
        if input.target_parent_id.is_none() {
            return Err(restore_parent_required());
        }
        return denied(StatusCode::NOT_FOUND, "目标目录不存在");
    };
    if target_parent.kind != "folder" || target_parent.trashed_at.is_some() {
        if input.target_parent_id.is_none() {
            return Err(restore_parent_required());
        }
        return denied(StatusCode::NOT_FOUND, "目标目录不存在");
    }
    if !access.can(&target_parent.path, Access::Manage) {
        return a
            .deny("workspace.manage", target_parent_id.to_string())
            .await;
    }
    let name = match input.name.as_deref() {
        Some(value) => clean_name(value)?,
        None => entry.name.clone(),
    };
    if let Some(existing) = child_named(&mut a.tx, root_id, target_parent_id, &name).await? {
        let suggestion = unique_name(
            &mut a.tx,
            root_id,
            target_parent_id,
            &name,
            entry.kind == "folder",
        )
        .await?;
        return Err(name_conflict(&existing, &suggestion));
    }
    let new_path = child_path(&target_parent.path, &name);
    let actor = member_actor(&a, "");
    sqlx::query(
        "WITH RECURSIVE sub AS (
           SELECT id FROM workspace_entries WHERE root_id=$1 AND id=$2
           UNION ALL
           SELECT e.id FROM workspace_entries e JOIN sub s ON e.parent_id=s.id
             WHERE e.root_id=$1 AND e.trash_group=$2
         )
         UPDATE workspace_entries e
         SET path=$4 || substr(e.path,char_length($3)+1),
             parent_id=CASE WHEN e.id=$2 THEN $5 ELSE e.parent_id END,
             name=CASE WHEN e.id=$2 THEN $6 ELSE e.name END,
             trash_group=NULL,trashed_at=NULL,trashed_by_kind=NULL,trashed_by_id=NULL,
             trashed_by_name=NULL,original_parent_id=NULL,original_path=NULL,expires_at=NULL,
             updated_by_kind=$7,updated_by_id=$8,updated_by_name=$9,updated_at=now()
         FROM sub s WHERE e.id=s.id",
    )
    .bind(root_id)
    .bind(entry_id)
    .bind(&old_path)
    .bind(&new_path)
    .bind(target_parent_id)
    .bind(&name)
    .bind(actor.kind)
    .bind(actor.id)
    .bind(&actor.name)
    .execute(&mut *a.tx)
    .await?;
    let entry = entry_by_id(&mut a.tx, root_id, entry_id)
        .await?
        .ok_or_else(|| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "恢复失败",
            )
        })?;
    let view = entry_view(&entry, &access, root.archived, project_id);
    let version = (entry.kind == "file").then_some(entry.version);
    let request_id = a
        .finish_id(
            "workspace.trash.restore",
            format!("{project_id}/{root_id}/{new_path}"),
        )
        .await?;
    Ok(Json(WorkspaceMutation {
        request_id,
        entry: view,
        version,
        skipped: false,
    }))
}

#[utoipa::path(operation_id="workspace_trash_delete",delete,path="/projects/{id}/workspace/roots/{root}/trash/{entry}",params(("id"=Uuid, Path), ("root"=Uuid, Path), ("entry"=Uuid, Path)),responses((status=200,body=Change),(status=403),(status=409),(status=422)))]
async fn delete_forever(
    mut a: Auth,
    AxumPath((project_id, root_id, entry_id)): AxumPath<(Uuid, Uuid, Uuid)>,
) -> Result<Json<Change>> {
    a = a.require("projects").await?;
    let Some((root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.manage", root_id.to_string()).await;
    };
    if root.archived {
        return Err(archived_error());
    }
    let Some(entry) = entry_by_id(&mut a.tx, root_id, entry_id).await? else {
        return denied(StatusCode::NOT_FOUND, "回收站项目不存在");
    };
    if entry.trashed_at.is_none() || entry.trash_group != Some(entry.id) {
        return denied(StatusCode::NOT_FOUND, "回收站项目不存在");
    }
    if !access.can(&entry.path, Access::Manage) {
        return a.deny("workspace.manage", entry_id.to_string()).await;
    }
    let protected: Option<i64> = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM workspace_entries
         WHERE root_id=$1 AND trash_group=$2 AND retention_until IS NOT NULL AND retention_until>now()",
    )
    .bind(root_id)
    .bind(entry_id)
    .fetch_one(&mut *a.tx)
    .await?;
    if protected.unwrap_or(0) > 0 {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "retention_hold",
            "内容仍在保留策略保护期内，不能彻底清除",
            json!({ "protected_items": protected }),
        ));
    }
    sqlx::query("DELETE FROM workspace_entries WHERE root_id=$1 AND id=$2")
        .bind(root_id)
        .bind(entry_id)
        .execute(&mut *a.tx)
        .await?;
    a.finish(
        "workspace.trash.delete",
        format!("{project_id}/{root_id}/{entry_id}"),
    )
    .await
}

#[derive(Deserialize, ToSchema)]
struct RetentionInput {
    until: Option<DateTime<Utc>>,
    reason: Option<String>,
}

#[utoipa::path(operation_id="workspace_entry_retention",put,path="/projects/{id}/workspace/roots/{root}/entries/{entry}/retention",request_body=RetentionInput,params(("id"=Uuid, Path), ("root"=Uuid, Path), ("entry"=Uuid, Path)),responses((status=200,body=Change),(status=403),(status=422)))]
async fn set_retention(
    mut a: Auth,
    AxumPath((project_id, root_id, entry_id)): AxumPath<(Uuid, Uuid, Uuid)>,
    Json(input): Json<RetentionInput>,
) -> Result<Json<Change>> {
    a = a.require("projects").await?;
    let Some((root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.manage", root_id.to_string()).await;
    };
    if root.archived {
        return Err(archived_error());
    }
    let Some(entry) = entry_by_id(&mut a.tx, root_id, entry_id).await? else {
        return denied(StatusCode::NOT_FOUND, "文件不存在");
    };
    if !access.can(&entry.path, Access::Manage) {
        return a.deny("workspace.manage", entry_id.to_string()).await;
    }
    if let Some(until) = input.until
        && until <= Utc::now()
    {
        return Err(Error::invalid("保留截止时间必须晚于当前时间"));
    }
    let reason = input
        .reason
        .unwrap_or_default()
        .trim()
        .chars()
        .take(300)
        .collect::<String>();
    sqlx::query(
        "UPDATE workspace_entries SET retention_until=$1,retention_reason=$2,updated_at=now()
         WHERE root_id=$3 AND id=$4",
    )
    .bind(input.until)
    .bind(if input.until.is_some() {
        Some(reason)
    } else {
        None
    })
    .bind(root_id)
    .bind(entry_id)
    .execute(&mut *a.tx)
    .await?;
    a.finish(
        "workspace.retention.set",
        format!("{project_id}/{root_id}/{entry_id}"),
    )
    .await
}

async fn load_version_bytes(
    tx: &mut Tx,
    entry_id: Uuid,
    version: Option<i32>,
) -> Result<Option<(String, String, Vec<u8>)>> {
    let row: Option<(Uuid, String, String)> = match version {
        Some(version) => {
            sqlx::query_as(
                "SELECT id,content_type,sha256 FROM workspace_versions
                 WHERE entry_id=$1 AND version=$2",
            )
            .bind(entry_id)
            .bind(version)
            .fetch_optional(&mut **tx)
            .await?
        }
        None => {
            sqlx::query_as(
                "SELECT v.id,v.content_type,v.sha256 FROM workspace_entries e
                 JOIN workspace_versions v ON v.id=e.current_version_id WHERE e.id=$1",
            )
            .bind(entry_id)
            .fetch_optional(&mut **tx)
            .await?
        }
    };
    let Some((version_id, content_type, sha256)) = row else {
        return Ok(None);
    };
    let bytes = super::html_store::workspace_version_bytes(tx, version_id).await?;
    Ok(Some((content_type, sha256, bytes)))
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct DownloadQuery {
    version: Option<i32>,
}

#[utoipa::path(operation_id="workspace_file_download",get,path="/projects/{id}/workspace/roots/{root}/entries/{entry}/download",params(("id"=Uuid, Path), ("root"=Uuid, Path), ("entry"=Uuid, Path), DownloadQuery),responses((status=200),(status=403),(status=404)))]
async fn download_entry(
    mut a: Auth,
    AxumPath((project_id, root_id, entry_id)): AxumPath<(Uuid, Uuid, Uuid)>,
    Query(query): Query<DownloadQuery>,
) -> Result<Response> {
    a = a.require("projects").await?;
    let Some((_root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.read", root_id.to_string()).await;
    };
    let Some(entry) = entry_by_id(&mut a.tx, root_id, entry_id).await? else {
        return denied(StatusCode::NOT_FOUND, "文件不存在");
    };
    if entry.kind != "file" || !access.can(&entry.path, Access::Read) {
        return a.deny("workspace.read", entry_id.to_string()).await;
    }
    let Some((content_type, _sha, content)) =
        load_version_bytes(&mut a.tx, entry_id, query.version).await?
    else {
        return denied(StatusCode::NOT_FOUND, "文件版本不存在");
    };
    let target = format!(
        "{project_id}/{root_id}/{entry_id}@v{}",
        query.version.unwrap_or(entry.version)
    );
    a.finish_audit("workspace.file.download", target).await?;
    bin_response(&entry.name, &content_type, content)
}

#[utoipa::path(operation_id="workspace_file_version_download",get,path="/projects/{id}/workspace/roots/{root}/entries/{entry}/versions/{version}/download",params(("id"=Uuid, Path), ("root"=Uuid, Path), ("entry"=Uuid, Path), ("version"=i32, Path)),responses((status=200),(status=403),(status=404)))]
async fn download_version(
    mut a: Auth,
    AxumPath((project_id, root_id, entry_id, version)): AxumPath<(Uuid, Uuid, Uuid, i32)>,
) -> Result<Response> {
    a = a.require("projects").await?;
    let Some((_root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.read", root_id.to_string()).await;
    };
    let Some(entry) = entry_by_id(&mut a.tx, root_id, entry_id).await? else {
        return denied(StatusCode::NOT_FOUND, "文件不存在");
    };
    if entry.kind != "file" || !access.can(&entry.path, Access::Read) {
        return a.deny("workspace.read", entry_id.to_string()).await;
    }
    let Some((content_type, _sha, content)) =
        load_version_bytes(&mut a.tx, entry_id, Some(version)).await?
    else {
        return denied(StatusCode::NOT_FOUND, "文件版本不存在");
    };
    a.finish_audit(
        "workspace.file.download",
        format!("{project_id}/{root_id}/{entry_id}@v{version}"),
    )
    .await?;
    bin_response(&entry.name, &content_type, content)
}

#[derive(Deserialize, ToSchema)]
struct BulkDownloadInput {
    entry_ids: Vec<Uuid>,
}

fn tar_octal(value: u64, width: usize) -> Vec<u8> {
    let digits = width.saturating_sub(1);
    let text = format!("{value:0digits$o}");
    let mut bytes = text.bytes().take(digits).collect::<Vec<_>>();
    bytes.resize(width, 0);
    bytes
}

fn tar_header(path: &str, size: u64, directory: bool) -> Result<[u8; 512]> {
    let mut name_bytes = path.as_bytes().to_vec();
    if directory && !name_bytes.ends_with(b"/") {
        name_bytes.push(b'/');
    }
    if name_bytes.len() > 255 {
        return Err(Error::invalid("归档路径过长，无法打包下载"));
    }
    let (prefix, name) = if name_bytes.len() > 100 {
        let split = name_bytes[..100]
            .iter()
            .rposition(|byte| *byte == b'/')
            .ok_or_else(|| Error::invalid("归档路径过长，无法打包下载"))?;
        (
            name_bytes[..split].to_vec(),
            name_bytes[split + 1..].to_vec(),
        )
    } else {
        (Vec::new(), name_bytes)
    };
    let mut header = [0u8; 512];
    header[..name.len()].copy_from_slice(&name);
    header[100..108].copy_from_slice(&tar_octal(0o644, 8));
    header[108..116].copy_from_slice(&tar_octal(0, 8));
    header[116..124].copy_from_slice(&tar_octal(0, 8));
    header[124..136].copy_from_slice(&tar_octal(size, 12));
    header[136..148].copy_from_slice(&tar_octal(0, 12));
    header[148..156].copy_from_slice(b"        ");
    header[156] = if directory { b'5' } else { b'0' };
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    header[345..345 + prefix.len()].copy_from_slice(&prefix);
    let checksum: u32 = header.iter().map(|byte| u32::from(*byte)).sum();
    let encoded = format!("{checksum:06o}\0 ");
    header[148..156].copy_from_slice(encoded.as_bytes());
    Ok(header)
}

fn append_tar_file(archive: &mut Vec<u8>, path: &str, content: &[u8]) -> Result<()> {
    archive.extend_from_slice(&tar_header(path, content.len() as u64, false)?);
    archive.extend_from_slice(content);
    let padding = (512 - content.len() % 512) % 512;
    archive.resize(archive.len() + padding, 0);
    Ok(())
}

#[utoipa::path(operation_id="workspace_files_download",post,path="/projects/{id}/workspace/roots/{root}/download",request_body=BulkDownloadInput,params(("id"=Uuid, Path), ("root"=Uuid, Path)),responses((status=200),(status=403),(status=404),(status=422)))]
async fn download_entries(
    mut a: Auth,
    AxumPath((project_id, root_id)): AxumPath<(Uuid, Uuid)>,
    Json(input): Json<BulkDownloadInput>,
) -> Result<Response> {
    a = a.require("projects").await?;
    let Some((root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.read", root_id.to_string()).await;
    };
    let ids: Vec<Uuid> = input
        .entry_ids
        .into_iter()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if ids.is_empty() || ids.len() > 100 {
        return Err(Error::invalid("请选择 1 到 100 个文件或文件夹"));
    }
    // Build a plain ustar archive so selecting several entries still produces
    // one download and preserves the visible directory structure.
    let mut archive = Vec::new();
    for id in ids {
        let Some(top) = entry_by_id(&mut a.tx, root_id, id).await? else {
            return denied(StatusCode::NOT_FOUND, "文件不存在");
        };
        if top.trashed_at.is_some() || !access.can(&top.path, Access::Read) {
            return a.deny("workspace.read", id.to_string()).await;
        }
        let rows: Vec<EntryRow> = sqlx::query_as(&format!(
            "SELECT {ENTRY_SELECT} FROM {ENTRY_FROM}
             WHERE e.root_id=$1 AND e.trashed_at IS NULL
               AND (e.path=$2 OR left(e.path,length($2)+1)=$2||'/')
             ORDER BY e.path,e.id"
        ))
        .bind(root_id)
        .bind(&top.path)
        .fetch_all(&mut *a.tx)
        .await?;
        for row in rows {
            if row.id != top.id && !access.can(&row.path, Access::Read) {
                continue;
            }
            if row.path == top.path {
                if row.kind == "folder" {
                    archive.extend_from_slice(&tar_header(&row.name, 0, true)?);
                } else if let Some(version_id) = row.current_version_id {
                    let content =
                        super::html_store::workspace_version_bytes(&mut a.tx, version_id).await?;
                    append_tar_file(&mut archive, &row.name, &content)?;
                }
            } else {
                let suffix = row
                    .path
                    .strip_prefix(&format!("{}/", top.path))
                    .unwrap_or(&row.name);
                let path = format!("{}/{}", top.name, suffix);
                if row.kind == "folder" {
                    archive.extend_from_slice(&tar_header(&path, 0, true)?);
                } else if let Some(version_id) = row.current_version_id {
                    let content =
                        super::html_store::workspace_version_bytes(&mut a.tx, version_id).await?;
                    append_tar_file(&mut archive, &path, &content)?;
                }
            }
        }
    }
    archive.resize(archive.len() + 1024, 0);
    let _ = root;
    a.finish_audit(
        "workspace.files.download",
        format!("{project_id}/{root_id}"),
    )
    .await?;
    Response::builder()
        .header(header::CONTENT_TYPE, "application/x-tar")
        .header(
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"workspace-files.tar\"",
        )
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(archive))
        .map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "归档生成失败",
            )
        })
}

#[utoipa::path(operation_id="workspace_file_version_restore",post,path="/projects/{id}/workspace/roots/{root}/entries/{entry}/versions/{version}/restore",params(("id"=Uuid, Path), ("root"=Uuid, Path), ("entry"=Uuid, Path), ("version"=i32, Path)),responses((status=200,body=WorkspaceMutation),(status=403),(status=409),(status=422)))]
async fn restore_version(
    mut a: Auth,
    AxumPath((project_id, root_id, entry_id, version)): AxumPath<(Uuid, Uuid, Uuid, i32)>,
) -> Result<Json<WorkspaceMutation>> {
    a = a.require("projects").await?;
    let Some((root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.write", root_id.to_string()).await;
    };
    if root.archived {
        return Err(archived_error());
    }
    let Some(entry) = entry_by_id(&mut a.tx, root_id, entry_id).await? else {
        return denied(StatusCode::NOT_FOUND, "文件不存在");
    };
    if entry.kind != "file" || entry.trashed_at.is_some() || !access.can(&entry.path, Access::Write)
    {
        return a.deny("workspace.write", entry_id.to_string()).await;
    }
    let Some((content_type, _sha, content)) =
        load_version_bytes(&mut a.tx, entry_id, Some(version)).await?
    else {
        return denied(StatusCode::NOT_FOUND, "文件版本不存在");
    };
    check_quota(&mut a.tx, &root, content.len() as i64).await?;
    let actor = member_actor(&a, &format!("restored_from:v{version}"));
    let new_version = add_file_version(
        &mut a.tx,
        root_id,
        entry_id,
        &content_type,
        &content,
        &actor,
    )
    .await?;
    let entry = entry_by_id(&mut a.tx, root_id, entry_id)
        .await?
        .ok_or_else(|| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "恢复版本失败",
            )
        })?;
    let view = entry_view(&entry, &access, root.archived, project_id);
    let request_id = a
        .finish_id(
            "workspace.file.version.restore",
            format!("{project_id}/{root_id}/{entry_id}@v{version}->v{new_version}"),
        )
        .await?;
    Ok(Json(WorkspaceMutation {
        request_id,
        entry: view,
        version: Some(new_version),
        skipped: false,
    }))
}

#[derive(Deserialize, ToSchema)]
struct SharedGrantInput {
    scope_entry_id: Option<Uuid>,
    access: String,
}

#[derive(Serialize, ToSchema)]
struct WorkspaceGrantMutation {
    request_id: Uuid,
    grant_id: Uuid,
    scope_entry_id: Option<Uuid>,
    scope_path: String,
    access: String,
}

#[utoipa::path(operation_id="workspace_shared_agent_grant",put,path="/projects/{id}/workspace/shared-agents/{agent}/grant",request_body=SharedGrantInput,params(("id"=Uuid, Path), ("agent"=Uuid, Path)),responses((status=200,body=WorkspaceGrantMutation),(status=403),(status=404),(status=422)))]
async fn grant_shared_agent(
    mut a: Auth,
    AxumPath((project_id, agent_id)): AxumPath<(Uuid, Uuid)>,
    Json(input): Json<SharedGrantInput>,
) -> Result<Json<WorkspaceGrantMutation>> {
    a = a.require("projects").await?;
    if !actual_project_member(&mut a.tx, project_id, a.member).await? {
        return a.deny("workspace.share", agent_id.to_string()).await;
    }
    let archived: bool = sqlx::query_scalar("SELECT archived FROM projects WHERE id=$1")
        .bind(project_id)
        .fetch_optional(&mut *a.tx)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    if archived {
        return Err(archived_error());
    }
    let Some(access) = Access::parse(input.access.trim()) else {
        return Err(Error::invalid("授权范围只能是只读、读写或整理"));
    };
    if access == Access::Manage && input.access.trim() != "manage" {
        return Err(Error::invalid("整理权限需明确授予"));
    }
    let agent: Option<(Option<Uuid>, String)> =
        sqlx::query_as("SELECT owner_membership_id,name FROM agents WHERE id=$1")
            .bind(agent_id)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some((Some(owner), agent_name)) = agent else {
        return a.deny("workspace.share", agent_id.to_string()).await;
    };
    if owner != a.member {
        return a.deny("workspace.share", agent_id.to_string()).await;
    }
    let owner_name = a.profile_name().to_owned();
    let Some(root) = ensure_user_root(&mut a.tx, project_id, a.member, &owner_name).await? else {
        return a.deny("workspace.share", project_id.to_string()).await;
    };
    let scope_entry_id = match input.scope_entry_id {
        Some(id) if id == root.id => None,
        Some(id) => {
            let Some(entry) = entry_by_id(&mut a.tx, root.id, id).await? else {
                return Err(Error::invalid("所选共享目录不存在"));
            };
            if entry.kind != "folder" || entry.trashed_at.is_some() {
                return Err(Error::invalid("只能共享当前目录或子目录"));
            }
            Some(id)
        }
        None => None,
    };
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM workspace_agent_grants
         WHERE root_id=$1 AND agent_id=$2 AND scope_entry_id IS NOT DISTINCT FROM $3",
    )
    .bind(root.id)
    .bind(agent_id)
    .bind(scope_entry_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let grant_id = if let Some(id) = existing {
        sqlx::query(
            "UPDATE workspace_agent_grants SET access=$1,updated_at=now()
             WHERE id=$2 AND owner_membership_id=$3",
        )
        .bind(access.as_str())
        .bind(id)
        .bind(a.member)
        .execute(&mut *a.tx)
        .await?;
        id
    } else {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO workspace_agent_grants(tenant_id,project_id,root_id,owner_membership_id,
               agent_id,scope_entry_id,access,created_by)
             VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$3) RETURNING id",
        )
        .bind(project_id)
        .bind(root.id)
        .bind(a.member)
        .bind(agent_id)
        .bind(scope_entry_id)
        .bind(access.as_str())
        .fetch_one(&mut *a.tx)
        .await?;
        id
    };
    sqlx::query(
        "INSERT INTO project_agents(tenant_id,project_id,agent_id,enabled,added_by)
         VALUES(current_tenant(),$1,$2,true,$3)
         ON CONFLICT(tenant_id,project_id,agent_id) DO NOTHING",
    )
    .bind(project_id)
    .bind(agent_id)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    let scope_path: String = if let Some(id) = scope_entry_id {
        entry_by_id(&mut a.tx, root.id, id)
            .await?
            .map(|entry| entry.path)
            .unwrap_or_default()
    } else {
        String::new()
    };
    let request_id = a
        .finish_id(
            "workspace.shared.grant",
            format!(
                "{project_id}/{agent_id}/{grant_id}:{scope_path}:{}",
                access.as_str()
            ),
        )
        .await?;
    let _ = agent_name;
    Ok(Json(WorkspaceGrantMutation {
        request_id,
        grant_id,
        scope_entry_id,
        scope_path,
        access: access.as_str().to_owned(),
    }))
}

#[utoipa::path(operation_id="workspace_shared_agent_revoke",delete,path="/projects/{id}/workspace/shared-agents/{agent}/grants/{grant}",params(("id"=Uuid, Path), ("agent"=Uuid, Path), ("grant"=Uuid, Path)),responses((status=200,body=Change),(status=403),(status=404)))]
async fn revoke_shared_agent(
    mut a: Auth,
    AxumPath((project_id, agent_id, grant_id)): AxumPath<(Uuid, Uuid, Uuid)>,
) -> Result<Json<Change>> {
    a = a.require("projects").await?;
    let deleted = sqlx::query(
        "DELETE FROM workspace_agent_grants
         WHERE id=$1 AND project_id=$2 AND agent_id=$3 AND owner_membership_id=$4",
    )
    .bind(grant_id)
    .bind(project_id)
    .bind(agent_id)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    if deleted.rows_affected() == 0 {
        return a.deny("workspace.share", grant_id.to_string()).await;
    }
    a.finish(
        "workspace.shared.revoke",
        format!("{project_id}/{agent_id}/{grant_id}"),
    )
    .await
}

#[derive(Serialize, ToSchema, FromRow)]
struct AgentAdminGrantView {
    id: Uuid,
    membership_id: Uuid,
    name: String,
    username: String,
    access: String,
}

#[derive(Serialize, ToSchema)]
struct ProjectAgentWorkspaceView {
    agent_id: Uuid,
    name: String,
    active: bool,
    enabled: bool,
    root_id: Option<Uuid>,
    grants: Vec<AgentAdminGrantView>,
}

#[derive(Serialize, ToSchema)]
struct WorkspaceAgentsSettingsView {
    agents: Vec<ProjectAgentWorkspaceView>,
    available: Vec<ProjectAgentOption>,
}

#[derive(Serialize, ToSchema, FromRow)]
struct ProjectAgentOption {
    id: Uuid,
    name: String,
}

async fn require_workspace_settings_owner(a: &mut Auth, project_id: Uuid) -> Result<()> {
    let Some(loaded) = load_project(&mut a.tx, a.member, a.admin, project_id).await? else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"));
    };
    if loaded.role != "owner" {
        Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "仅项目负责人可管理独立智能体目录授权",
        ))
    } else {
        Ok(())
    }
}

#[utoipa::path(operation_id="workspace_agents_settings",get,path="/projects/{id}/workspace/agents",params(("id"=Uuid, Path)),responses((status=200,body=WorkspaceAgentsSettingsView),(status=403),(status=404)))]
async fn workspace_agents_settings(
    mut a: Auth,
    AxumPath(project_id): AxumPath<Uuid>,
) -> Result<Json<WorkspaceAgentsSettingsView>> {
    a = a.require("projects").await?;
    if let Err(error) = require_workspace_settings_owner(&mut a, project_id).await {
        if error.code() == "forbidden" {
            return a.deny("workspace.settings", project_id.to_string()).await;
        }
        return Err(error);
    }
    let rows: Vec<(Uuid, String, bool, bool, Option<Uuid>)> = sqlx::query_as(
        "SELECT a.id,a.name,a.active,pa.enabled,r.id FROM project_agents pa
         JOIN agents a ON a.id=pa.agent_id AND a.owner_membership_id IS NULL
         LEFT JOIN workspace_roots r
           ON r.project_id=pa.project_id AND r.owner_agent_id=pa.agent_id AND r.active
         WHERE pa.project_id=$1 ORDER BY a.name,a.id",
    )
    .bind(project_id)
    .fetch_all(&mut *a.tx)
    .await?;
    let mut agents = Vec::new();
    for (agent_id, name, active, enabled, root_id) in rows {
        let grants: Vec<AgentAdminGrantView> = if let Some(root_id) = root_id {
            sqlx::query_as(
                "SELECT g.id,g.membership_id,m.name,u.username,g.access
                 FROM workspace_agent_admins g
                 JOIN memberships m ON m.id=g.membership_id
                 JOIN users u ON u.id=m.user_id
                 WHERE g.root_id=$1 AND g.membership_id IS NOT NULL
                 ORDER BY m.name,m.id",
            )
            .bind(root_id)
            .fetch_all(&mut *a.tx)
            .await?
        } else {
            Vec::new()
        };
        agents.push(ProjectAgentWorkspaceView {
            agent_id,
            name,
            active,
            enabled,
            root_id,
            grants,
        });
    }
    let available: Vec<ProjectAgentOption> = sqlx::query_as(
        "SELECT a.id,a.name FROM agents a
         WHERE a.owner_membership_id IS NULL AND a.active
           AND NOT EXISTS(SELECT 1 FROM project_agents pa
             WHERE pa.project_id=$1 AND pa.agent_id=a.id)
         ORDER BY a.name,a.id",
    )
    .bind(project_id)
    .fetch_all(&mut *a.tx)
    .await?;
    Ok(Json(WorkspaceAgentsSettingsView { agents, available }))
}

#[derive(Deserialize, ToSchema)]
struct EnableProjectAgentInput {
    agent_id: Uuid,
}

#[utoipa::path(operation_id="workspace_project_agent_enable",post,path="/projects/{id}/workspace/agents",request_body=EnableProjectAgentInput,params(("id"=Uuid, Path)),responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn enable_project_agent(
    mut a: Auth,
    AxumPath(project_id): AxumPath<Uuid>,
    Json(input): Json<EnableProjectAgentInput>,
) -> Result<Json<Change>> {
    a = a.require("projects").await?;
    if let Err(error) = require_workspace_settings_owner(&mut a, project_id).await {
        if error.code() == "forbidden" {
            return a.deny("workspace.settings", project_id.to_string()).await;
        }
        return Err(error);
    }
    let valid: Option<bool> =
        sqlx::query_scalar("SELECT active FROM agents WHERE id=$1 AND owner_membership_id IS NULL")
            .bind(input.agent_id)
            .fetch_optional(&mut *a.tx)
            .await?;
    if valid != Some(true) {
        return Err(Error::invalid("只能启用独立且已启用的智能体"));
    }
    sqlx::query(
        "INSERT INTO project_agents(tenant_id,project_id,agent_id,enabled,added_by)
         VALUES(current_tenant(),$1,$2,true,$3)
         ON CONFLICT(tenant_id,project_id,agent_id)
           DO UPDATE SET enabled=true,updated_at=now(),added_by=EXCLUDED.added_by",
    )
    .bind(project_id)
    .bind(input.agent_id)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    a.finish(
        "workspace.project_agent.enable",
        format!("{project_id}/{}", input.agent_id),
    )
    .await
}

#[utoipa::path(operation_id="workspace_project_agent_disable",delete,path="/projects/{id}/workspace/agents/{agent}",params(("id"=Uuid, Path), ("agent"=Uuid, Path)),responses((status=200,body=Change),(status=403),(status=404)))]
async fn disable_project_agent(
    mut a: Auth,
    AxumPath((project_id, agent_id)): AxumPath<(Uuid, Uuid)>,
) -> Result<Json<Change>> {
    a = a.require("projects").await?;
    if let Err(error) = require_workspace_settings_owner(&mut a, project_id).await {
        if error.code() == "forbidden" {
            return a.deny("workspace.settings", project_id.to_string()).await;
        }
        return Err(error);
    }
    let changed = sqlx::query(
        "UPDATE project_agents SET enabled=false,updated_at=now()
         WHERE project_id=$1 AND agent_id=$2",
    )
    .bind(project_id)
    .bind(agent_id)
    .execute(&mut *a.tx)
    .await?;
    if changed.rows_affected() == 0 {
        return denied(StatusCode::NOT_FOUND, "项目未启用该智能体");
    }
    a.finish(
        "workspace.project_agent.disable",
        format!("{project_id}/{agent_id}"),
    )
    .await
}

#[derive(Deserialize, ToSchema)]
struct AgentAdminGrantInput {
    membership_id: Uuid,
    /// `view` or `manage`.
    access: String,
}

#[utoipa::path(operation_id="workspace_agent_admin_grant",put,path="/projects/{id}/workspace/agents/{agent}/grants",request_body=AgentAdminGrantInput,params(("id"=Uuid, Path), ("agent"=Uuid, Path)),responses((status=200,body=WorkspaceGrantMutation),(status=403),(status=404),(status=422)))]
async fn grant_agent_admin(
    mut a: Auth,
    AxumPath((project_id, agent_id)): AxumPath<(Uuid, Uuid)>,
    Json(input): Json<AgentAdminGrantInput>,
) -> Result<Json<WorkspaceGrantMutation>> {
    a = a.require("projects").await?;
    if let Err(error) = require_workspace_settings_owner(&mut a, project_id).await {
        if error.code() == "forbidden" {
            return a.deny("workspace.settings", project_id.to_string()).await;
        }
        return Err(error);
    }
    let archived: bool = sqlx::query_scalar("SELECT archived FROM projects WHERE id=$1")
        .bind(project_id)
        .fetch_one(&mut *a.tx)
        .await?;
    if archived {
        return Err(archived_error());
    }
    let agent: Option<(String, Option<Uuid>)> = sqlx::query_as(
        "SELECT a.name,a.owner_membership_id FROM agents a
         JOIN project_agents pa ON pa.project_id=$2 AND pa.agent_id=a.id AND pa.enabled
         WHERE a.id=$1 AND a.active",
    )
    .bind(agent_id)
    .bind(project_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((agent_name, None)) = agent else {
        return Err(Error::invalid("只能为项目中已启用的独立智能体授权"));
    };
    if !actual_project_member(&mut a.tx, project_id, input.membership_id).await? {
        return Err(Error::invalid("只能授权给当前项目成员"));
    }
    let access = match input.access.trim() {
        "view" => "view",
        "manage" => "manage",
        _ => return Err(Error::invalid("授权范围只能是查看或管理")),
    };
    let Some(root) = ensure_independent_root(&mut a.tx, project_id, agent_id, &agent_name).await?
    else {
        return Err(Error::invalid("无法创建智能体工作空间"));
    };
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM workspace_agent_admins WHERE root_id=$1 AND membership_id=$2",
    )
    .bind(root.id)
    .bind(input.membership_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let grant_id = if let Some(id) = existing {
        sqlx::query("UPDATE workspace_agent_admins SET access=$1,updated_at=now() WHERE id=$2")
            .bind(access)
            .bind(id)
            .execute(&mut *a.tx)
            .await?;
        id
    } else {
        sqlx::query_scalar(
            "INSERT INTO workspace_agent_admins(tenant_id,project_id,root_id,agent_id,membership_id,access,granted_by)
             VALUES(current_tenant(),$1,$2,$3,$4,$5,$6) RETURNING id",
        )
        .bind(project_id)
        .bind(root.id)
        .bind(agent_id)
        .bind(input.membership_id)
        .bind(access)
        .bind(a.member)
        .fetch_one(&mut *a.tx)
        .await?
    };
    let request_id = a
        .finish_id(
            "workspace.agent_admin.grant",
            format!("{project_id}/{agent_id}/{}/{}", input.membership_id, access),
        )
        .await?;
    Ok(Json(WorkspaceGrantMutation {
        request_id,
        grant_id,
        scope_entry_id: None,
        scope_path: String::new(),
        access: access.to_owned(),
    }))
}

#[utoipa::path(operation_id="workspace_agent_admin_revoke",delete,path="/projects/{id}/workspace/agents/{agent}/grants/{member}",params(("id"=Uuid, Path), ("agent"=Uuid, Path), ("member"=Uuid, Path)),responses((status=200,body=Change),(status=403),(status=404)))]
async fn revoke_agent_admin(
    mut a: Auth,
    AxumPath((project_id, agent_id, membership_id)): AxumPath<(Uuid, Uuid, Uuid)>,
) -> Result<Json<Change>> {
    a = a.require("projects").await?;
    if let Err(error) = require_workspace_settings_owner(&mut a, project_id).await {
        if error.code() == "forbidden" {
            return a.deny("workspace.settings", project_id.to_string()).await;
        }
        return Err(error);
    }
    let deleted = sqlx::query(
        "DELETE FROM workspace_agent_admins g
         USING workspace_roots r
         WHERE g.root_id=r.id AND r.active AND g.project_id=$1 AND g.agent_id=$2
           AND g.membership_id=$3",
    )
    .bind(project_id)
    .bind(agent_id)
    .bind(membership_id)
    .execute(&mut *a.tx)
    .await?;
    if deleted.rows_affected() == 0 {
        return denied(StatusCode::NOT_FOUND, "授权不存在");
    }
    a.finish(
        "workspace.agent_admin.revoke",
        format!("{project_id}/{agent_id}/{membership_id}"),
    )
    .await
}

#[derive(Deserialize, ToSchema)]
struct AddToRecordInput {
    record_id: Uuid,
    version: Option<i32>,
}

#[derive(Serialize, ToSchema)]
struct RecordAttachmentSnapshot {
    request_id: Uuid,
    attachment_id: Uuid,
    attachment_version: i32,
    name: String,
    version: i32,
    sha256: String,
}

#[utoipa::path(operation_id="workspace_add_to_record",post,path="/projects/{id}/workspace/roots/{root}/entries/{entry}/add-to-record",request_body=AddToRecordInput,params(("id"=Uuid, Path), ("root"=Uuid, Path), ("entry"=Uuid, Path)),responses((status=200,body=RecordAttachmentSnapshot),(status=403),(status=404),(status=422)))]
async fn add_to_record(
    mut a: Auth,
    AxumPath((project_id, root_id, entry_id)): AxumPath<(Uuid, Uuid, Uuid)>,
    Json(input): Json<AddToRecordInput>,
) -> Result<Json<RecordAttachmentSnapshot>> {
    a = a.require("projects").await?;
    let Some((root, access)) = root_access(&mut a.tx, project_id, root_id, a.member).await? else {
        return a.deny("workspace.read", root_id.to_string()).await;
    };
    if root.archived {
        return Err(archived_error());
    }
    let Some(entry) = entry_by_id(&mut a.tx, root_id, entry_id).await? else {
        return denied(StatusCode::NOT_FOUND, "文件不存在");
    };
    if entry.kind != "file" || entry.trashed_at.is_some() || !access.can(&entry.path, Access::Read)
    {
        return a.deny("workspace.read", entry_id.to_string()).await;
    }
    let Some(loaded) = load_project(&mut a.tx, a.member, a.admin, project_id).await? else {
        return a.deny("records.update", input.record_id.to_string()).await;
    };
    if loaded.row.archived {
        return Err(archived_error());
    }
    let record: Option<(String, Option<DateTime<Utc>>)> =
        sqlx::query_as("SELECT view_key,deleted_at FROM records WHERE project_id=$1 AND id=$2")
            .bind(project_id)
            .bind(input.record_id)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some((view_key, deleted_at)) = record else {
        return denied(StatusCode::NOT_FOUND, "记录不存在");
    };
    if deleted_at.is_some() {
        return denied(StatusCode::NOT_FOUND, "记录不存在");
    }
    let has_write = view_for(&loaded.def, &view_key)
        .is_some_and(|view| has_action(view, &loaded.role, "update"));
    if !has_write {
        return a.deny("records.update", input.record_id.to_string()).await;
    }
    let version = input.version.unwrap_or(entry.version);
    let Some((content_type, sha256, content)) =
        load_version_bytes(&mut a.tx, entry_id, Some(version)).await?
    else {
        return denied(StatusCode::NOT_FOUND, "文件版本不存在");
    };
    let version_id: Uuid =
        sqlx::query_scalar("SELECT id FROM workspace_versions WHERE entry_id=$1 AND version=$2")
            .bind(entry_id)
            .bind(version)
            .fetch_one(&mut *a.tx)
            .await?;
    let attachment_version: i32 = sqlx::query_scalar(
        "SELECT COALESCE(max(version),0)+1 FROM attachments
         WHERE project_id=$1 AND record_id=$2 AND name=$3",
    )
    .bind(project_id)
    .bind(input.record_id)
    .bind(&entry.name)
    .fetch_one(&mut *a.tx)
    .await?;
    let attachment_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO attachments(id,tenant_id,project_id,record_id,name,content_type,size,content,
           uploaded_by,version,created_at,source_workspace_entry_id,source_workspace_version_id,
           source_workspace_path)
         VALUES($1,current_tenant(),$2,$3,$4,$5,$6,$7,$8,$9,now(),$10,$11,$12)",
    )
    .bind(attachment_id)
    .bind(project_id)
    .bind(input.record_id)
    .bind(&entry.name)
    .bind(&content_type)
    .bind(content.len() as i32)
    .bind(&content)
    .bind(a.member)
    .bind(attachment_version)
    .bind(entry_id)
    .bind(version_id)
    .bind(&entry.path)
    .execute(&mut *a.tx)
    .await?;
    let request_id = a
        .finish_id(
            "workspace.add_to_record",
            format!(
                "{project_id}/{root_id}/{entry_id}@v{version}->{}",
                input.record_id
            ),
        )
        .await?;
    Ok(Json(RecordAttachmentSnapshot {
        request_id,
        attachment_id,
        attachment_version,
        name: entry.name,
        version,
        sha256,
    }))
}

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(overview))
        .routes(routes!(root_detail))
        .routes(routes!(entries))
        .routes(routes!(tree))
        .routes(routes!(search))
        .routes(routes!(entry_detail, patch_entry))
        .routes(routes!(create_folder))
        .routes(routes!(create_file))
        .routes(routes!(update_content))
        .routes(routes!(save_as))
        .routes(routes!(copy_entry))
        .routes(routes!(move_entries))
        .routes(routes!(trash_entries, trash_list))
        .routes(routes!(restore_entry))
        .routes(routes!(delete_forever))
        .routes(routes!(entry_impact))
        .routes(routes!(download_entry))
        .routes(routes!(download_version))
        .routes(routes!(download_entries))
        .routes(routes!(restore_version))
        .routes(routes!(set_retention))
        .routes(routes!(add_to_record))
        .routes(routes!(grant_shared_agent))
        .routes(routes!(revoke_shared_agent))
        .routes(routes!(workspace_agents_settings))
        .routes(routes!(enable_project_agent))
        .routes(routes!(disable_project_agent))
        .routes(routes!(grant_agent_admin))
        .routes(routes!(revoke_agent_admin))
}

/// Applies the directory consequences of an agent ownership change. The caller
/// updates `agents.owner_membership_id` in the same transaction.
pub(super) async fn ownership_changed(
    tx: &mut Tx,
    agent_id: Uuid,
    old_owner: Option<Uuid>,
    new_owner: Option<Uuid>,
) -> Result<()> {
    if old_owner == new_owner {
        return Ok(());
    }
    let name: Option<String> = sqlx::query_scalar("SELECT name FROM agents WHERE id=$1")
        .bind(agent_id)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(agent_name) = name else {
        return Ok(());
    };
    sqlx::query(
        "UPDATE workspace_task_bindings SET invalidated_at=now(),invalidated_reason='ownership changed'
         WHERE agent_id=$1 AND invalidated_at IS NULL",
    )
    .bind(agent_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query("DELETE FROM workspace_agent_grants WHERE agent_id=$1")
        .bind(agent_id)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM workspace_agent_admins WHERE agent_id=$1")
        .bind(agent_id)
        .execute(&mut **tx)
        .await?;
    if new_owner.is_some() {
        // Old independent directories remain on disk for retention, but no
        // longer belong to the attached agent.
        sqlx::query(
            "UPDATE workspace_roots SET active=false,detached_at=now(),updated_at=now()
             WHERE owner_kind='agent' AND owner_agent_id=$1 AND active",
        )
        .bind(agent_id)
        .execute(&mut **tx)
        .await?;
    } else {
        let projects: Vec<Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT project_id FROM project_agents
             WHERE agent_id=$1 AND enabled",
        )
        .bind(agent_id)
        .fetch_all(&mut **tx)
        .await?;
        for project_id in projects {
            ensure_independent_root(tx, project_id, agent_id, &agent_name).await?;
        }
    }
    Ok(())
}

/// Removes expired recycle-bin entries while preserving retention holds. The
/// worker calls this per tenant; normal read/download remains available even
/// when quota cleanup is needed.
pub(crate) async fn process_expired_trash(
    pool: &PgPool,
    tenant: Uuid,
) -> std::result::Result<usize, Box<dyn std::error::Error>> {
    let mut processed = 0;
    while processed < 50 {
        let mut tx = pool.begin().await?;
        crate::modules::scope(&mut tx, tenant)
            .await
            .map_err(|_| "无法设置租户上下文")?;
        let candidate: Option<Uuid> = sqlx::query_scalar(
            "SELECT e.id FROM workspace_entries e
             WHERE e.tenant_id=current_tenant() AND e.trashed_at IS NOT NULL
               AND e.trash_group=e.id AND e.expires_at IS NOT NULL AND e.expires_at<=now()
               AND NOT EXISTS(
                 SELECT 1 FROM workspace_entries held
                 WHERE held.tenant_id=e.tenant_id AND held.trash_group=e.id
                   AND held.retention_until IS NOT NULL AND held.retention_until>now()
               )
             ORDER BY e.expires_at,e.id LIMIT 1 FOR UPDATE SKIP LOCKED",
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(id) = candidate else {
            tx.commit().await?;
            break;
        };
        let deleted = sqlx::query(
            "DELETE FROM workspace_entries WHERE tenant_id=current_tenant() AND trash_group=$1",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        if deleted > 0 {
            processed += 1;
        }
    }
    Ok(processed)
}

#[derive(Serialize, Deserialize, Clone)]
struct BindingScope {
    scope_entry_id: Option<Uuid>,
    path: String,
    access: String,
}

type ExistingBindingRow = (
    Uuid,
    Uuid,
    i32,
    Option<Uuid>,
    String,
    Value,
    Option<DateTime<Utc>>,
);

#[derive(Clone)]
pub(super) struct TaskWorkspaceContext {
    pub prompt: Option<String>,
}

fn binding_access(scopes: &[BindingScope]) -> Option<DirectoryAccess> {
    DirectoryAccess::new(
        scopes
            .iter()
            .filter_map(|scope| {
                Access::parse(&scope.access).map(|access| ScopeAccess {
                    path: scope.path.clone(),
                    access,
                })
            })
            .collect(),
    )
}

async fn live_agent_access(
    tx: &mut Tx,
    root: &RootRow,
    agent_id: Uuid,
    pinned_owner: Option<Uuid>,
) -> Result<Option<DirectoryAccess>> {
    let agent: Option<(bool, Option<Uuid>)> =
        sqlx::query_as("SELECT active,owner_membership_id FROM agents WHERE id=$1")
            .bind(agent_id)
            .fetch_optional(&mut **tx)
            .await?;
    let Some((active, owner)) = agent else {
        return Ok(None);
    };
    if !active || !root.active || owner != pinned_owner {
        return Ok(None);
    }
    if let Some(owner) = owner {
        let valid_owner: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM memberships m
               JOIN project_members pm ON pm.membership_id=m.id AND pm.project_id=$2
               WHERE m.id=$1 AND m.active)",
        )
        .bind(owner)
        .bind(root.project_id)
        .fetch_one(&mut **tx)
        .await?;
        if !valid_owner {
            return Ok(None);
        }
        let grants: Vec<(Option<Uuid>, String)> = sqlx::query_as(
            "SELECT scope_entry_id,access FROM workspace_agent_grants
             WHERE root_id=$1 AND agent_id=$2 AND owner_membership_id=$3",
        )
        .bind(root.id)
        .bind(agent_id)
        .bind(owner)
        .fetch_all(&mut **tx)
        .await?;
        let mut scopes = Vec::new();
        for (scope_entry_id, access) in grants {
            let Some(access) = Access::parse(&access) else {
                continue;
            };
            let path = if let Some(entry_id) = scope_entry_id {
                let entry: Option<(String, String, Option<DateTime<Utc>>)> = sqlx::query_as(
                    "SELECT path,kind,trashed_at FROM workspace_entries
                     WHERE root_id=$1 AND id=$2",
                )
                .bind(root.id)
                .bind(entry_id)
                .fetch_optional(&mut **tx)
                .await?;
                match entry {
                    Some((path, kind, None)) if kind == "folder" => path,
                    _ => continue,
                }
            } else {
                String::new()
            };
            scopes.push(ScopeAccess { path, access });
        }
        Ok(DirectoryAccess::new(scopes))
    } else {
        let enabled: Option<bool> = sqlx::query_scalar(
            "SELECT enabled FROM project_agents WHERE project_id=$1 AND agent_id=$2",
        )
        .bind(root.project_id)
        .bind(agent_id)
        .fetch_optional(&mut **tx)
        .await?;
        if enabled != Some(true) {
            return Ok(None);
        }
        Ok(Some(DirectoryAccess::full(Access::Manage)))
    }
}

async fn workspace_input_rows(
    tx: &mut Tx,
    task_id: Uuid,
) -> Result<Vec<(String, i32, i64, String, Vec<u8>)>> {
    let rows: Vec<(String, i32, i64, String, Uuid)> = sqlx::query_as(
        "SELECT i.path,i.version,i.size,i.content_type,v.id
         FROM workspace_task_inputs i JOIN workspace_versions v ON v.id=i.version_id
         WHERE i.task_id=$1 ORDER BY i.path,i.entry_id",
    )
    .bind(task_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut output = Vec::with_capacity(rows.len());
    for (path, version, size, content_type, version_id) in rows {
        let bytes = super::html_store::workspace_version_bytes(tx, version_id).await?;
        output.push((path, version, size, content_type, bytes));
    }
    Ok(output)
}

async fn build_workspace_prompt(
    tx: &mut Tx,
    task_id: Uuid,
    root: &RootRow,
    live: &DirectoryAccess,
) -> Result<String> {
    let rows = workspace_input_rows(tx, task_id).await?;
    let mut prompt = format!(
        "固定输入来自{}目录（根 {}），任务开始时已固定下列文件版本；只可使用这些获准输入。",
        if root.owner_kind == "user" {
            "共用用户"
        } else {
            "独立智能体"
        },
        root.owner_name
    );
    let mut used_chars = 0usize;
    for (path, version, size, content_type, content) in rows {
        if !live.can(&path, Access::Read) {
            continue;
        }
        if used_chars > 16000 {
            prompt.push_str("；其余输入因上下文长度限制未展示，请缩小任务范围");
            break;
        }
        let name = path.rsplit('/').next().unwrap_or(&path);
        if is_textual(&content_type, name) && size <= 120_000 {
            let text = String::from_utf8_lossy(&content);
            let snippet: String = text.chars().take(4000).collect();
            used_chars += snippet.chars().count();
            prompt.push_str(&format!(
                "；文件《{path}》v{version}（{size} 字节）：{snippet}"
            ));
        } else {
            prompt.push_str(&format!(
                "；文件《{path}》v{version}（{size} 字节，二进制或过大，未提供内容）"
            ));
        }
    }
    Ok(prompt)
}

/// Freezes the effective workspace directory, scopes and readable input
/// versions at the start of an agent task attempt. The returned prompt is the
/// only workspace content exposed to the model, never the live directory.
#[allow(clippy::too_many_arguments)]
pub(super) async fn prepare_agent_task(
    tx: &mut Tx,
    project_id: Uuid,
    task_id: Uuid,
    task_version: i32,
    instance_id: Uuid,
    actor_member: Uuid,
    agent_id: Uuid,
    agent_version: i32,
    agent_name: &str,
    def: &AgentDef,
) -> Result<Option<TaskWorkspaceContext>> {
    let _ = (instance_id, agent_version);
    let read_tool = def.tools.iter().any(|tool| tool == "read_workspace");
    let write_tool = def.tools.iter().any(|tool| tool == "write_workspace");
    let manage_tool = def.tools.iter().any(|tool| tool == "manage_workspace");
    let cap = if manage_tool {
        Access::Manage
    } else if write_tool {
        Access::Write
    } else if read_tool {
        Access::Read
    } else {
        return Ok(None);
    };
    let agent: Option<(bool, Option<Uuid>)> =
        sqlx::query_as("SELECT active,owner_membership_id FROM agents WHERE id=$1")
            .bind(agent_id)
            .fetch_optional(&mut **tx)
            .await?;
    let Some((active, owner)) = agent else {
        return Ok(None);
    };
    if !active {
        return Ok(None);
    }
    // A workflow reference is the first use of an agent in the project. This
    // inserts membership only when none exists; an explicit disable is kept.
    sqlx::query(
        "INSERT INTO project_agents(tenant_id,project_id,agent_id,enabled,added_by)
         VALUES(current_tenant(),$1,$2,true,$3)
         ON CONFLICT(tenant_id,project_id,agent_id) DO NOTHING",
    )
    .bind(project_id)
    .bind(agent_id)
    .bind(actor_member)
    .execute(&mut **tx)
    .await?;
    let enabled: Option<bool> = sqlx::query_scalar(
        "SELECT enabled FROM project_agents WHERE project_id=$1 AND agent_id=$2",
    )
    .bind(project_id)
    .bind(agent_id)
    .fetch_optional(&mut **tx)
    .await?;
    if enabled != Some(true) {
        return Ok(None);
    }
    let (root, scopes) = if let Some(owner) = owner {
        let owner_row: Option<(String, bool)> =
            sqlx::query_as("SELECT name,active FROM memberships WHERE id=$1")
                .bind(owner)
                .fetch_optional(&mut **tx)
                .await?;
        let Some((owner_name, owner_active)) = owner_row else {
            return Ok(None);
        };
        if !owner_active {
            return Ok(None);
        }
        let Some(root) = ensure_user_root(tx, project_id, owner, &owner_name).await? else {
            return Ok(None);
        };
        let grants: Vec<(Option<Uuid>, String)> = sqlx::query_as(
            "SELECT scope_entry_id,access FROM workspace_agent_grants
             WHERE root_id=$1 AND agent_id=$2 AND owner_membership_id=$3",
        )
        .bind(root.id)
        .bind(agent_id)
        .bind(owner)
        .fetch_all(&mut **tx)
        .await?;
        let mut scopes = Vec::new();
        for (scope_entry_id, access) in grants {
            let Some(access) = Access::parse(&access).map(|a| a.cap(cap)) else {
                continue;
            };
            let path = if let Some(entry_id) = scope_entry_id {
                let entry: Option<(String, String, Option<DateTime<Utc>>)> = sqlx::query_as(
                    "SELECT path,kind,trashed_at FROM workspace_entries
                     WHERE root_id=$1 AND id=$2",
                )
                .bind(root.id)
                .bind(entry_id)
                .fetch_optional(&mut **tx)
                .await?;
                match entry {
                    Some((path, kind, None)) if kind == "folder" => path,
                    _ => continue,
                }
            } else {
                String::new()
            };
            scopes.push(BindingScope {
                scope_entry_id,
                path,
                access: access.as_str().to_owned(),
            });
        }
        (root, scopes)
    } else {
        let Some(root) = ensure_independent_root(tx, project_id, agent_id, agent_name).await?
        else {
            return Ok(None);
        };
        (
            root,
            vec![BindingScope {
                scope_entry_id: None,
                path: String::new(),
                access: cap.as_str().to_owned(),
            }],
        )
    };
    let access = binding_access(&scopes);
    let Some(access) = access else {
        return Ok(None);
    };
    let existing: Option<ExistingBindingRow> = sqlx::query_as(
        "SELECT root_id,agent_id,task_version,owner_membership_id,access,scopes,invalidated_at
             FROM workspace_task_bindings WHERE task_id=$1 FOR UPDATE",
    )
    .bind(task_id)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((old_root, old_agent, _old_version, old_owner, _old_access, old_scopes, invalid)) =
        existing.as_ref()
    {
        let same_binding = *old_root == root.id
            && *old_agent == agent_id
            && *old_owner == root.owner_membership_id;
        if !same_binding || invalid.is_some() {
            return Ok(None);
        }
        // A queued model call resumes the same logical task attempt with a
        // bumped task version. Keep the original input snapshot in that case.
        // An explicitly retried task deletes this binding in the workflow
        // retry handler before reaching this point, so it can pin fresh inputs.
        let parsed: Vec<BindingScope> =
            serde_json::from_value(old_scopes.clone()).unwrap_or_default();
        let Some(_bound_access) = binding_access(&parsed) else {
            return Ok(None);
        };
        let Some(live) = live_agent_access(tx, &root, agent_id, root.owner_membership_id).await?
        else {
            return Ok(None);
        };
        let prompt = if read_tool {
            Some(build_workspace_prompt(tx, task_id, &root, &live).await?)
        } else {
            None
        };
        return Ok(Some(TaskWorkspaceContext { prompt }));
    }
    sqlx::query(
        "INSERT INTO workspace_task_bindings(task_id,tenant_id,project_id,root_id,agent_id,
           agent_version,task_version,owner_membership_id,access,scopes)
         VALUES($1,current_tenant(),$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .bind(task_id)
    .bind(project_id)
    .bind(root.id)
    .bind(agent_id)
    .bind(agent_version)
    .bind(task_version)
    .bind(root.owner_membership_id)
    .bind(access.max.as_str())
    .bind(serde_json::to_value(&scopes).unwrap())
    .execute(&mut **tx)
    .await?;
    let candidates: Vec<(Uuid, Uuid, String, i32, i64, String, String)> = sqlx::query_as(
        "SELECT e.id,v.id,e.path,v.version,e.size,v.content_type,v.sha256
         FROM workspace_entries e JOIN workspace_versions v ON v.id=e.current_version_id
         WHERE e.root_id=$1 AND e.kind='file' AND e.trashed_at IS NULL
         ORDER BY e.path,e.id",
    )
    .bind(root.id)
    .fetch_all(&mut **tx)
    .await?;
    for (entry_id, version_id, path, version, size, content_type, sha256) in candidates {
        if !access.can(&path, Access::Read) {
            continue;
        }
        sqlx::query(
            "INSERT INTO workspace_task_inputs(tenant_id,task_id,entry_id,version_id,path,version,
               size,content_type,sha256)
             VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8)",
        )
        .bind(task_id)
        .bind(entry_id)
        .bind(version_id)
        .bind(&path)
        .bind(version)
        .bind(size)
        .bind(&content_type)
        .bind(&sha256)
        .execute(&mut **tx)
        .await?;
    }
    let live = live_agent_access(tx, &root, agent_id, root.owner_membership_id)
        .await?
        .unwrap_or_else(|| DirectoryAccess::full(Access::Read));
    let prompt = if read_tool {
        Some(build_workspace_prompt(tx, task_id, &root, &live).await?)
    } else {
        None
    };
    Ok(Some(TaskWorkspaceContext { prompt }))
}

#[derive(FromRow)]
struct TaskBindingRow {
    root_id: Uuid,
    agent_id: Uuid,
    owner_membership_id: Option<Uuid>,
    access: String,
    scopes: Value,
    invalidated_at: Option<DateTime<Utc>>,
    task_status: String,
    live_task_version: i32,
    assignee: Option<Uuid>,
    instance_status: String,
}

async fn workspace_entry_by_path(
    tx: &mut Tx,
    root_id: Uuid,
    path: &str,
) -> Result<Option<EntryRow>> {
    Ok(sqlx::query_as(&format!(
        "SELECT {ENTRY_SELECT} FROM {ENTRY_FROM}
         WHERE e.root_id=$1 AND e.path=$2 AND e.trashed_at IS NULL"
    ))
    .bind(root_id)
    .bind(path)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn ensure_agent_folder_path(
    tx: &mut Tx,
    root: &RootRow,
    path: &str,
    actor: &ActorInfo,
) -> Result<EntryRow> {
    if path.is_empty() {
        return entry_by_id(tx, root.id, root.id).await?.ok_or_else(|| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "工作空间根目录不存在",
            )
        });
    }
    let mut parent = entry_by_id(tx, root.id, root.id).await?.ok_or_else(|| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "工作空间根目录不存在",
        )
    })?;
    let mut current_path = String::new();
    for part in path.split('/') {
        current_path = child_path(&current_path, part);
        if let Some(existing) = workspace_entry_by_path(tx, root.id, &current_path).await? {
            if existing.kind != "folder" {
                return Err(Error::detail(
                    StatusCode::CONFLICT,
                    "workspace_conflict",
                    "写入路径中的同名项不是文件夹",
                    json!({"path": current_path}),
                ));
            }
            parent = existing;
            continue;
        }
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO workspace_entries(id,tenant_id,project_id,root_id,parent_id,kind,name,path,
               created_by_kind,created_by_id,created_by_name,updated_by_kind,updated_by_id,updated_by_name)
             VALUES($1,current_tenant(),$2,$3,$4,'folder',$5,$6,$7,$8,$9,$7,$8,$9)",
        )
        .bind(id)
        .bind(root.project_id)
        .bind(root.id)
        .bind(parent.id)
        .bind(part)
        .bind(&current_path)
        .bind(actor.kind)
        .bind(actor.id)
        .bind(&actor.name)
        .execute(&mut **tx)
        .await?;
        parent = entry_by_id(tx, root.id, id).await?.ok_or_else(|| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "文件夹创建失败",
            )
        })?;
    }
    Ok(parent)
}

/// Adds an Agent composer upload through the same versioned workspace store.
/// The next Run materialises it into its isolated `/workspace` snapshot.
pub(super) async fn add_agent_attachment(
    tx: &mut Tx,
    root_id: Uuid,
    directory: &str,
    name: &str,
    content_type: &str,
    bytes: &[u8],
    member: Uuid,
    actor_name: &str,
) -> Result<String> {
    let project_id: Uuid = sqlx::query_scalar("SELECT project_id FROM workspace_roots WHERE id=$1")
        .bind(root_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "工作空间不存在"))?;
    let root = root_row(tx, root_id, project_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "工作空间不存在"))?;
    if !root.active || root.archived {
        return Err(Error::invalid("工作空间已归档"));
    }
    let actor = ActorInfo {
        kind: "member",
        id: Some(member),
        name: actor_name.into(),
        task_id: None,
        run_id: None,
        note: "Agent 会话附件".into(),
    };
    let parent = ensure_agent_folder_path(tx, &root, directory, &actor).await?;
    check_quota(tx, &root, bytes.len() as i64).await?;
    insert_file_entry(tx, &root, &parent, name, content_type, bytes, &actor).await?;
    Ok(child_path(&parent.path, name))
}

pub(super) async fn seed_record_html(
    tx: &mut Tx,
    project_id: Uuid,
    root_id: Uuid,
    session_id: Uuid,
    bytes: &[u8],
    member: Uuid,
    actor_name: &str,
) -> Result<String> {
    let root = root_row(tx, root_id, project_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "工作空间不存在"))?;
    let actor = ActorInfo {
        kind: "member",
        id: Some(member),
        name: actor_name.to_owned(),
        task_id: None,
        run_id: None,
        note: "HTML 智能体编辑工作副本".into(),
    };
    let path = format!("{}{session_id}", super::html_store::AGENT_HTML_PREFIX);
    let parent = ensure_agent_folder_path(tx, &root, &path, &actor).await?;
    check_quota(tx, &root, bytes.len() as i64).await?;
    if workspace_entry_by_path(tx, root_id, &format!("{path}/content.html"))
        .await?
        .is_some()
    {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "HTML 编辑工作副本已存在",
        ));
    }
    insert_file_entry(
        tx,
        &root,
        &parent,
        "content.html",
        "text/html",
        bytes,
        &actor,
    )
    .await?;
    Ok(sha256_hex(bytes))
}

/// Read the latest committed Agent working copy for a bound HTML edit session.
/// The caller supplies both ids from that binding; an arbitrary workspace path
/// can therefore never be used as an HTML field save source.
pub(super) async fn record_html_working_bytes(
    tx: &mut Tx,
    root_id: Uuid,
    path: &str,
) -> Result<Vec<u8>> {
    let entry = workspace_entry_by_path(tx, root_id, path)
        .await?
        .filter(|entry| entry.kind == "file")
        .ok_or_else(|| {
            Error::new(
                StatusCode::NOT_FOUND,
                "html_working_copy_missing",
                "HTML 工作副本不存在或已删除",
            )
        })?;
    let version_id = entry.current_version_id.ok_or_else(|| {
        Error::new(
            StatusCode::NOT_FOUND,
            "html_working_copy_missing",
            "HTML 工作副本没有可读取的版本",
        )
    })?;
    super::html_store::workspace_version_bytes(tx, version_id).await
}

/// Update the MCP service's internal HTML edit state with content supplied by
/// the model. The caller performs record permission and revision checks; this
/// function independently locks the entry and compare-and-swaps its content
/// hash so a concurrent workspace edit can never be overwritten silently.
pub(super) async fn update_record_html_working_copy(
    tx: &mut Tx,
    project_id: Uuid,
    root_id: Uuid,
    path: &str,
    source_file_version: &str,
    bytes: &[u8],
    run_id: Option<Uuid>,
) -> Result<String> {
    if !path.starts_with(super::html_store::AGENT_HTML_PREFIX) {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "tool_not_allowed",
            "只能更新 HTML 编辑会话的内部状态",
        ));
    }
    let root = root_row(tx, root_id, project_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "工作空间不存在"))?;
    let entry = sqlx::query_as::<_, EntryRow>(&format!(
        "SELECT {ENTRY_SELECT} FROM {ENTRY_FROM}
         WHERE e.root_id=$1 AND e.path=$2 AND e.trashed_at IS NULL
         FOR UPDATE OF e"
    ))
    .bind(root_id)
    .bind(path)
    .fetch_optional(&mut **tx)
    .await?
    .filter(|entry| entry.kind == "file")
    .ok_or_else(|| {
        Error::new(
            StatusCode::NOT_FOUND,
            "html_working_copy_missing",
            "HTML 工作副本不存在或已删除",
        )
    })?;
    let version_id = entry.current_version_id.ok_or_else(|| {
        Error::new(
            StatusCode::NOT_FOUND,
            "html_working_copy_missing",
            "HTML 工作副本没有可读取的版本",
        )
    })?;
    let current = super::html_store::workspace_version_bytes(tx, version_id).await?;
    if sha256_hex(&current) != source_file_version {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "工作副本已变化，请重新读取并传入最新 source_file_version",
        ));
    }
    check_quota(tx, &root, bytes.len() as i64).await?;
    let actor = ActorInfo {
        kind: "agent",
        id: None,
        name: "HTML 编辑智能体".into(),
        task_id: None,
        run_id,
        note: "通过 MCP 保存 HTML 字段".into(),
    };
    add_file_version(tx, root_id, entry.id, "text/html", bytes, &actor).await?;
    Ok(sha256_hex(bytes))
}

fn normalize_agent_path(value: &str) -> Result<String> {
    if value.trim().is_empty() || value.starts_with('/') || value.ends_with('/') {
        return Err(Error::invalid("文件路径不合法"));
    }
    let mut parts = Vec::new();
    for part in value.split('/') {
        parts.push(clean_name(part)?);
    }
    if parts.len() > 40 {
        return Err(Error::invalid("文件路径层级过深"));
    }
    let path = parts.join("/");
    if path.chars().count() > 1000 {
        return Err(Error::invalid("文件路径过长"));
    }
    Ok(path)
}

fn path_parent(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some((parent, name)) => (parent, name),
        None => ("", path),
    }
}

fn workspace_forbidden() -> Error {
    Error::new(
        StatusCode::FORBIDDEN,
        "workspace_forbidden",
        "智能体未获得对该工作空间路径的此操作授权",
    )
}

fn workspace_changed(path: &str, message: &'static str) -> Error {
    Error::detail(
        StatusCode::CONFLICT,
        "workspace_conflict",
        message,
        json!({"path": path}),
    )
}

async fn invalidate_task_binding(tx: &mut Tx, task_id: Uuid, reason: &str) -> Result<()> {
    sqlx::query(
        "UPDATE workspace_task_bindings SET invalidated_at=now(),invalidated_reason=$2
         WHERE task_id=$1 AND invalidated_at IS NULL",
    )
    .bind(task_id)
    .bind(reason)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn live_binding_for_write(
    tx: &mut Tx,
    task_id: Uuid,
    task_version: i32,
    project_id: Uuid,
) -> Result<(TaskBindingRow, RootRow, DirectoryAccess, DirectoryAccess)> {
    let binding: Option<TaskBindingRow> = sqlx::query_as(
        "SELECT b.root_id,b.agent_id,b.owner_membership_id,b.access,b.scopes,
           b.invalidated_at,t.status task_status,t.version live_task_version,
           t.assignee_membership_id assignee,i.status instance_status
         FROM workspace_task_bindings b
         JOIN tasks t ON t.id=b.task_id
         JOIN flow_instances i ON i.id=t.instance_id
         WHERE b.task_id=$1 FOR UPDATE OF b,t",
    )
    .bind(task_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(binding) = binding else {
        return Err(workspace_forbidden());
    };
    let invalid = |reason: &'static str| -> Error {
        Error::detail(
            StatusCode::CONFLICT,
            "workspace_task_invalidated",
            reason,
            json!({"task_id":task_id}),
        )
    };
    if binding.invalidated_at.is_some() {
        return Err(invalid("智能体任务的工作空间授权已失效，旧结果不能写回"));
    }
    if binding.live_task_version != task_version
        || binding.task_status != "pending"
        || binding.assignee.is_some()
        || binding.instance_status != "running"
    {
        let _ = invalidate_task_binding(tx, task_id, "task state or assignment changed").await;
        return Err(invalid("智能体任务状态或负责人已变化，停止写入工作空间"));
    }
    let Some(root) = root_row(tx, binding.root_id, project_id).await? else {
        return Err(workspace_forbidden());
    };
    if !root.active {
        let _ = invalidate_task_binding(tx, task_id, "workspace ownership changed").await;
        return Err(invalid("工作空间归属已变化，停止写入"));
    }
    if root.archived {
        let _ = invalidate_task_binding(tx, task_id, "project archived").await;
        return Err(archived_error());
    }
    let Some(live) =
        live_agent_access(tx, &root, binding.agent_id, binding.owner_membership_id).await?
    else {
        let _ = invalidate_task_binding(tx, task_id, "workspace access revoked").await;
        return Err(invalid("工作空间授权已被撤销或归属已变化，停止写入"));
    };
    let parsed: Vec<BindingScope> =
        serde_json::from_value(binding.scopes.clone()).unwrap_or_default();
    let Some(bound) = binding_access(&parsed) else {
        return Err(workspace_forbidden());
    };
    let _ = &binding.access;
    Ok((binding, root, live, bound))
}

#[allow(clippy::too_many_arguments)]
async fn apply_agent_workspace_inner(
    tx: &mut Tx,
    project_id: Uuid,
    task_id: Uuid,
    task_version: i32,
    agent_id: Uuid,
    agent_name: &str,
    run_id: Uuid,
    operations: &[Value],
) -> Result<Vec<Value>> {
    let (_binding, root, live, bound) =
        live_binding_for_write(tx, task_id, task_version, project_id).await?;
    let pinned_rows: Vec<(String, Uuid, Uuid, i32)> = sqlx::query_as(
        "SELECT path,entry_id,version_id,version FROM workspace_task_inputs WHERE task_id=$1",
    )
    .bind(task_id)
    .fetch_all(&mut **tx)
    .await?;
    let pinned: BTreeMap<String, (Uuid, Uuid, i32)> = pinned_rows
        .into_iter()
        .map(|(path, entry_id, version_id, version)| (path, (entry_id, version_id, version)))
        .collect();
    let mut changes = Vec::new();
    for operation in operations {
        let Some(op) = operation.get("op").and_then(Value::as_str) else {
            return Err(Error::invalid("工作空间操作缺少 op"));
        };
        let raw_path = operation
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::invalid("工作空间操作缺少 path"))?;
        let path = normalize_agent_path(raw_path)?;
        match op {
            "write" => {
                if !bound.can(&path, Access::Write) || !live.can(&path, Access::Write) {
                    return Err(workspace_forbidden());
                }
                let (content_type, bytes) =
                    if let Some(content) = operation.get("content").and_then(Value::as_str) {
                        let bytes = content.as_bytes().to_vec();
                        if bytes.len() > MAX_WORKSPACE_FILE_BYTES {
                            return Err(Error::invalid("单个工作空间文件不能超过 5MB"));
                        }
                        let name = path.rsplit('/').next().unwrap_or(&path);
                        let content_type = operation
                            .get("content_type")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                            .map(str::to_owned)
                            .unwrap_or_else(|| content_type_or_default(None, name));
                        (content_type, bytes)
                    } else if let Some(encoded) =
                        operation.get("content_base64").and_then(Value::as_str)
                    {
                        let bytes = base64::engine::general_purpose::STANDARD
                            .decode(encoded.trim())
                            .map_err(|_| Error::invalid("工作空间文件内容编码无效"))?;
                        if bytes.len() > MAX_WORKSPACE_FILE_BYTES {
                            return Err(Error::invalid("单个工作空间文件不能超过 5MB"));
                        }
                        let name = path.rsplit('/').next().unwrap_or(&path);
                        let content_type = operation
                            .get("content_type")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                            .map(str::to_owned)
                            .unwrap_or_else(|| content_type_or_default(None, name));
                        (content_type, bytes)
                    } else {
                        return Err(Error::invalid("工作空间写入缺少 content 或 content_base64"));
                    };
                let requested_base = operation.get("base_version").and_then(Value::as_i64);
                let actor = ActorInfo {
                    kind: "agent",
                    id: Some(agent_id),
                    name: agent_name.to_owned(),
                    task_id: Some(task_id),
                    run_id: Some(run_id),
                    note: String::new(),
                };
                if let Some((_entry_id, version_id, pinned_version)) = pinned.get(&path) {
                    if let Some(base) = requested_base
                        && base != i64::from(*pinned_version)
                    {
                        return Err(workspace_changed(
                            &path,
                            "文件基线版本与任务开始时固定的输入版本不一致，停止覆盖",
                        ));
                    }
                    let Some(current) = workspace_entry_by_path(tx, root.id, &path).await? else {
                        return Err(workspace_changed(
                            &path,
                            "文件已移动或删除，智能体不能继续覆盖",
                        ));
                    };
                    if current.kind != "file"
                        || current.current_version_id != Some(*version_id)
                        || current.version != *pinned_version
                    {
                        return Err(workspace_changed(
                            &path,
                            "文件已被其他修改更新，任务开始时读取的版本已过期，停止覆盖",
                        ));
                    }
                    check_quota(tx, &root, bytes.len() as i64).await?;
                    let next =
                        add_file_version(tx, root.id, current.id, &content_type, &bytes, &actor)
                            .await?;
                    changes.push(json!({
                        "op":"write","path":path,"entry_id":current.id,
                        "version":next,"previous_version":pinned_version
                    }));
                } else {
                    if workspace_entry_by_path(tx, root.id, &path).await?.is_some() {
                        return Err(workspace_changed(
                            &path,
                            "文件在任务开始后才出现，未在固定输入中，智能体不能覆盖",
                        ));
                    }
                    let (parent_path, name) = path_parent(&path);
                    if !bound.can(parent_path, Access::Write)
                        || !live.can(parent_path, Access::Write)
                    {
                        return Err(workspace_forbidden());
                    }
                    let parent = ensure_agent_folder_path(tx, &root, parent_path, &actor).await?;
                    check_quota(tx, &root, bytes.len() as i64).await?;
                    let (entry_id, version) =
                        insert_file_entry(tx, &root, &parent, name, &content_type, &bytes, &actor)
                            .await?;
                    changes.push(json!({
                        "op":"write","path":path,"entry_id":entry_id,
                        "version":version,"previous_version":Value::Null
                    }));
                }
            }
            "mkdir" => {
                if !bound.can(&path, Access::Manage) || !live.can(&path, Access::Manage) {
                    return Err(workspace_forbidden());
                }
                let actor = ActorInfo {
                    kind: "agent",
                    id: Some(agent_id),
                    name: agent_name.to_owned(),
                    task_id: Some(task_id),
                    run_id: Some(run_id),
                    note: String::new(),
                };
                let folder = ensure_agent_folder_path(tx, &root, &path, &actor).await?;
                changes.push(json!({"op":"mkdir","path":path,"entry_id":folder.id}));
            }
            "delete" => {
                if !bound.can(&path, Access::Manage) || !live.can(&path, Access::Manage) {
                    return Err(workspace_forbidden());
                }
                let Some(entry) = workspace_entry_by_path(tx, root.id, &path).await? else {
                    return Err(workspace_changed(&path, "要删除的文件或文件夹不存在"));
                };
                if entry.is_root {
                    return Err(Error::invalid("根目录不能删除"));
                }
                if entry.kind == "file" {
                    let Some((_entry, version_id, pinned_version)) = pinned.get(&path) else {
                        return Err(workspace_changed(
                            &path,
                            "文件不在任务开始时的固定输入中，不能删除",
                        ));
                    };
                    if entry.current_version_id != Some(*version_id)
                        || entry.version != *pinned_version
                    {
                        return Err(workspace_changed(&path, "文件版本已变化，旧任务不能删除"));
                    }
                } else {
                    // Refuse to trash a directory if any pinned descendant has
                    // advanced since the task started.
                    let prefix = format!("{path}/");
                    for (pinned_path, (_, version_id, pinned_version)) in &pinned {
                        if pinned_path.starts_with(&prefix)
                            && let Some(current) =
                                workspace_entry_by_path(tx, root.id, pinned_path).await?
                            && (current.current_version_id != Some(*version_id)
                                || current.version != *pinned_version)
                        {
                            return Err(workspace_changed(
                                pinned_path,
                                "目录内文件版本已变化，旧任务不能删除",
                            ));
                        }
                    }
                }
                let actor = ActorInfo {
                    kind: "agent",
                    id: Some(agent_id),
                    name: agent_name.to_owned(),
                    task_id: Some(task_id),
                    run_id: Some(run_id),
                    note: String::new(),
                };
                trash_one(tx, root.id, &entry, &actor).await?;
                changes.push(json!({"op":"delete","path":path,"entry_id":entry.id}));
            }
            "move" => {
                let Some(destination_raw) = operation.get("to").and_then(Value::as_str) else {
                    return Err(Error::invalid("移动操作缺少 to 目标路径"));
                };
                let destination = normalize_agent_path(destination_raw)?;
                if !bound.can(&path, Access::Manage)
                    || !live.can(&path, Access::Manage)
                    || !bound.can(&destination, Access::Manage)
                    || !live.can(&destination, Access::Manage)
                {
                    return Err(workspace_forbidden());
                }
                let Some(entry) = workspace_entry_by_path(tx, root.id, &path).await? else {
                    return Err(workspace_changed(&path, "要移动的文件或文件夹不存在"));
                };
                if entry.is_root {
                    return Err(Error::invalid("根目录不能移动"));
                }
                if entry.kind == "file" {
                    let Some((_entry, version_id, pinned_version)) = pinned.get(&path) else {
                        return Err(workspace_changed(
                            &path,
                            "文件不在任务开始时的固定输入中，不能移动",
                        ));
                    };
                    if entry.current_version_id != Some(*version_id)
                        || entry.version != *pinned_version
                    {
                        return Err(workspace_changed(&path, "文件版本已变化，旧任务不能移动"));
                    }
                }
                let (target_parent_path, new_name) = path_parent(&destination);
                if !bound.can(target_parent_path, Access::Manage)
                    || !live.can(target_parent_path, Access::Manage)
                {
                    return Err(workspace_forbidden());
                }
                let actor = ActorInfo {
                    kind: "agent",
                    id: Some(agent_id),
                    name: agent_name.to_owned(),
                    task_id: Some(task_id),
                    run_id: Some(run_id),
                    note: String::new(),
                };
                let target_parent =
                    ensure_agent_folder_path(tx, &root, target_parent_path, &actor).await?;
                if let Some(existing) = child_named(tx, root.id, target_parent.id, new_name).await?
                    && existing.id != entry.id
                {
                    return Err(workspace_changed(
                        &destination,
                        "目标位置已有同名文件或文件夹",
                    ));
                }
                perform_move(tx, root.id, &entry, &target_parent, new_name, &actor).await?;
                changes.push(json!({
                    "op":"move","from":path,"to":destination,"entry_id":entry.id
                }));
            }
            _ => return Err(Error::invalid("未知的工作空间操作")),
        }
    }
    Ok(changes)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn apply_agent_workspace_tool(
    tx: &mut Tx,
    project_id: Uuid,
    task_id: Uuid,
    task_version: i32,
    agent_id: Uuid,
    agent_name: &str,
    run_id: Uuid,
    operations: &[Value],
) -> Result<Vec<Value>> {
    if operations.is_empty() {
        return Err(Error::invalid("工作空间操作不能为空"));
    }
    sqlx::query("SAVEPOINT workspace_agent_ops")
        .execute(&mut **tx)
        .await?;
    let result = apply_agent_workspace_inner(
        tx,
        project_id,
        task_id,
        task_version,
        agent_id,
        agent_name,
        run_id,
        operations,
    )
    .await;
    match result {
        Ok(changes) => {
            if !changes.is_empty() {
                let target = changes
                    .iter()
                    .filter_map(|change| {
                        change
                            .get("path")
                            .or_else(|| change.get("to"))
                            .and_then(Value::as_str)
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                sqlx::query(
                    "INSERT INTO audit_logs(tenant_id,membership_id,actor,action,target,result,request_id)
                     SELECT current_tenant(),i.started_by,$2,'workspace.agent.operation',$3,'success',gen_random_uuid()
                     FROM tasks t JOIN flow_instances i ON i.id=t.instance_id WHERE t.id=$1",
                )
                .bind(task_id)
                .bind(format!("agent:{agent_name}"))
                .bind(target.chars().take(1000).collect::<String>())
                .execute(&mut **tx)
                .await?;
            }
            sqlx::query("RELEASE SAVEPOINT workspace_agent_ops")
                .execute(&mut **tx)
                .await?;
            Ok(changes)
        }
        Err(error) => {
            let _ = sqlx::query("ROLLBACK TO SAVEPOINT workspace_agent_ops")
                .execute(&mut **tx)
                .await;
            let _ = sqlx::query("RELEASE SAVEPOINT workspace_agent_ops")
                .execute(&mut **tx)
                .await;
            if matches!(
                error.code(),
                "workspace_conflict"
                    | "workspace_task_invalidated"
                    | "workspace_forbidden"
                    | "project_archived"
            ) {
                let _ = invalidate_task_binding(tx, task_id, error.message()).await;
            }
            Err(error)
        }
    }
}
