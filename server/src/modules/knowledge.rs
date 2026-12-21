use super::*;
use axum::extract::Query;
use chrono::{DateTime, Utc};
use regex::RegexBuilder;
use std::collections::HashSet;
use utoipa::IntoParams;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(knowledge_bases, knowledge_base_create))
        .routes(routes!(knowledge_base_grants, knowledge_base_grants_update))
        .routes(routes!(documents, document_create))
        .routes(routes!(document_versions, document_version_create))
        .routes(routes!(document_content))
        .routes(routes!(knowledge_query))
}

#[derive(FromRow, Clone)]
pub(super) struct BaseRow {
    pub project_id: Option<Uuid>,
    pub created_by: Option<Uuid>,
}

async fn member_role(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    project_id: Uuid,
) -> Result<Option<String>> {
    let role: Option<Option<String>> = sqlx::query_scalar(
        "SELECT COALESCE((SELECT role FROM project_members WHERE project_id=$1 AND membership_id=$2),
            CASE WHEN $3 THEN 'owner' END)
         FROM projects WHERE id=$1",
    )
    .bind(project_id)
    .bind(member)
    .bind(admin)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(role.flatten())
}

pub(super) async fn load_base(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    id: Uuid,
    write: bool,
) -> Result<Option<BaseRow>> {
    let row: Option<BaseRow> =
        sqlx::query_as("SELECT kb.project_id,kb.created_by FROM knowledge_bases kb WHERE kb.id=$1")
            .bind(id)
            .fetch_optional(&mut **tx)
            .await?;
    let Some(base) = row else {
        return Ok(None);
    };
    if let Some(project_id) = base.project_id {
        let Some(role) = member_role(tx, member, admin, project_id).await? else {
            return Ok(None);
        };
        if write && !matches!(role.as_str(), "owner" | "editor") {
            return Ok(None);
        }
    } else if !admin && base.created_by != Some(member) {
        let access: Option<String> = sqlx::query_scalar(
            "SELECT access FROM knowledge_base_grants
             WHERE knowledge_base_id=$1 AND membership_id=$2",
        )
        .bind(id)
        .bind(member)
        .fetch_optional(&mut **tx)
        .await?;
        let allowed = match access.as_deref() {
            Some("edit") => true,
            Some("view") => !write,
            _ => false,
        };
        if !allowed {
            return Ok(None);
        }
    }
    Ok(Some(base))
}

pub(super) async fn can_access_base(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    id: Uuid,
    write: bool,
) -> Result<bool> {
    Ok(load_base(tx, member, admin, id, write).await?.is_some())
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn tool_base(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    id: Uuid,
    write: bool,
    project_id: Option<Uuid>,
    allowed_project_ids: &[Uuid],
    allowed_base_ids: &[Uuid],
    runtime: bool,
) -> Result<Option<BaseRow>> {
    if (runtime && allowed_base_ids.is_empty())
        || (!allowed_base_ids.is_empty() && !allowed_base_ids.contains(&id))
    {
        return Ok(None);
    }
    let Some(base) = load_base(tx, member, admin, id, write).await? else {
        return Ok(None);
    };
    if project_id.is_some_and(|project| base.project_id.is_some_and(|id| id != project))
        || (!allowed_project_ids.is_empty()
            && base
                .project_id
                .is_some_and(|id| !allowed_project_ids.contains(&id)))
    {
        return Ok(None);
    }
    Ok(Some(base))
}

pub(super) async fn member_is_admin(tx: &mut Tx, member: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
           SELECT 1 FROM membership_roles mr
           JOIN roles r ON r.id=mr.role_id
           WHERE mr.membership_id=$1 AND r.builtin AND r.scope='tenant'
         )",
    )
    .bind(member)
    .fetch_one(&mut **tx)
    .await?)
}

#[derive(FromRow)]
struct BaseListRow {
    id: Uuid,
    name: String,
    description: String,
    project_id: Option<Uuid>,
    project_name: Option<String>,
    document_count: i64,
    created_by: Option<Uuid>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct KnowledgeBaseSummary {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub project_id: Option<Uuid>,
    pub project_name: Option<String>,
    pub document_count: i64,
    pub can_edit: bool,
    pub can_manage: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

async fn base_rows(tx: &mut Tx) -> Result<Vec<BaseListRow>> {
    Ok(sqlx::query_as(
        "SELECT kb.id,kb.name,kb.description,kb.project_id,p.name project_name,
           (SELECT count(*) FROM documents d WHERE d.knowledge_base_id=kb.id) document_count,
           kb.created_by,kb.created_at,kb.updated_at
         FROM knowledge_bases kb LEFT JOIN projects p ON p.id=kb.project_id
         ORDER BY kb.project_id NULLS FIRST,kb.name",
    )
    .fetch_all(&mut **tx)
    .await?)
}

async fn base_summary(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    row: BaseListRow,
) -> Result<Option<KnowledgeBaseSummary>> {
    if load_base(tx, member, admin, row.id, false).await?.is_none() {
        return Ok(None);
    }
    let can_edit = load_base(tx, member, admin, row.id, true).await?.is_some();
    let can_manage = row.project_id.is_none() && (admin || row.created_by == Some(member));
    Ok(Some(KnowledgeBaseSummary {
        id: row.id,
        name: row.name,
        description: row.description,
        project_id: row.project_id,
        project_name: row.project_name,
        document_count: row.document_count,
        can_edit,
        can_manage,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }))
}

#[utoipa::path(get,path="/knowledge-bases",responses((status=200,body=[KnowledgeBaseSummary]),(status=403)))]
async fn knowledge_bases(mut a: Auth) -> Result<Json<Vec<KnowledgeBaseSummary>>> {
    a = a.require("knowledge").await?;
    let rows = base_rows(&mut a.tx).await?;
    let mut list = Vec::new();
    for row in rows {
        if let Some(summary) = base_summary(&mut a.tx, a.member, a.admin, row).await? {
            list.push(summary);
        }
    }
    Ok(Json(list))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn tool_base_list(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    project_id: Option<Uuid>,
    allowed_project_ids: &[Uuid],
    allowed_base_ids: &[Uuid],
    runtime: bool,
) -> Result<Vec<KnowledgeBaseSummary>> {
    let rows = base_rows(tx).await?;
    let mut list = Vec::new();
    for row in rows {
        if project_id.is_some_and(|project| row.project_id.is_some_and(|id| id != project))
            || (!allowed_project_ids.is_empty()
                && row
                    .project_id
                    .is_some_and(|id| !allowed_project_ids.contains(&id)))
            || (runtime && allowed_base_ids.is_empty())
            || (!allowed_base_ids.is_empty() && !allowed_base_ids.contains(&row.id))
        {
            continue;
        }
        if let Some(summary) = base_summary(tx, member, admin, row).await? {
            list.push(summary);
        }
    }
    Ok(list)
}

#[derive(Deserialize, ToSchema)]
struct BaseInput {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    project_id: Option<Uuid>,
}

#[derive(Serialize, ToSchema)]
struct BaseMutation {
    request_id: Uuid,
    knowledge_base_id: Uuid,
}

#[utoipa::path(post,path="/knowledge-bases",request_body=BaseInput,responses((status=200,body=BaseMutation),(status=403),(status=409),(status=422)))]
async fn knowledge_base_create(
    mut a: Auth,
    Json(input): Json<BaseInput>,
) -> Result<Json<BaseMutation>> {
    a = a.require("knowledge").await?;
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(Error::invalid("知识库名称应为 1 到 80 个字符"));
    }
    if let Some(project_id) = input.project_id {
        let Some(role) = member_role(&mut a.tx, a.member, a.admin, project_id).await? else {
            return a.deny("knowledge", &project_id.to_string()).await;
        };
        if !matches!(role.as_str(), "owner" | "editor") {
            return a.deny("knowledge", &project_id.to_string()).await;
        }
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO knowledge_bases(tenant_id,project_id,name,description,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4) RETURNING id",
    )
    .bind(input.project_id)
    .bind(name)
    .bind(input.description.trim())
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    let request_id = a
        .finish_id(
            "knowledge.create",
            format!("{id} project={:?}", input.project_id),
        )
        .await?;
    Ok(Json(BaseMutation {
        request_id,
        knowledge_base_id: id,
    }))
}

#[derive(Serialize, ToSchema, FromRow)]
struct KnowledgeGrant {
    membership_id: Uuid,
    name: String,
    username: String,
    access: String,
}

#[derive(Serialize, ToSchema)]
struct KnowledgeGrantView {
    knowledge_base_id: Uuid,
    can_manage: bool,
    grants: Vec<KnowledgeGrant>,
}

async fn tenant_base_management(tx: &mut Tx, member: Uuid, admin: bool, id: Uuid) -> Result<()> {
    let row: Option<(Option<Uuid>, Option<Uuid>)> =
        sqlx::query_as("SELECT project_id,created_by FROM knowledge_bases WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut **tx)
            .await?;
    let Some((project_id, created_by)) = row else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "知识库不存在",
        ));
    };
    if project_id.is_some() {
        return Err(Error::invalid("项目知识库沿用项目成员授权"));
    }
    if !admin && created_by != Some(member) {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "只有创建者或租户管理员可以管理知识库授权",
        ));
    }
    Ok(())
}

#[utoipa::path(get,path="/knowledge-bases/{id}/grants",responses((status=200,body=KnowledgeGrantView),(status=403),(status=404),(status=422)))]
async fn knowledge_base_grants(
    mut a: Auth,
    Path(id): Path<Uuid>,
) -> Result<Json<KnowledgeGrantView>> {
    a = a.require("knowledge").await?;
    if let Err(error) = tenant_base_management(&mut a.tx, a.member, a.admin, id).await {
        if error.0 == StatusCode::FORBIDDEN {
            return a.deny("knowledge.grants", &id.to_string()).await;
        }
        return Err(error);
    }
    let grants: Vec<KnowledgeGrant> = sqlx::query_as(
        "SELECT g.membership_id,m.name,u.username,g.access
         FROM knowledge_base_grants g
         JOIN memberships m ON m.id=g.membership_id
         JOIN users u ON u.id=m.user_id
         WHERE g.knowledge_base_id=$1
         ORDER BY m.name,u.username",
    )
    .bind(id)
    .fetch_all(&mut *a.tx)
    .await?;
    Ok(Json(KnowledgeGrantView {
        knowledge_base_id: id,
        can_manage: true,
        grants,
    }))
}

#[derive(Deserialize, ToSchema)]
struct KnowledgeGrantInput {
    membership_id: Uuid,
    access: String,
}

#[derive(Deserialize, ToSchema)]
struct KnowledgeGrantUpdate {
    grants: Vec<KnowledgeGrantInput>,
}

#[utoipa::path(put,path="/knowledge-bases/{id}/grants",request_body=KnowledgeGrantUpdate,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn knowledge_base_grants_update(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<KnowledgeGrantUpdate>,
) -> Result<Json<Change>> {
    a = a.require("knowledge").await?;
    if let Err(error) = tenant_base_management(&mut a.tx, a.member, a.admin, id).await {
        if error.0 == StatusCode::FORBIDDEN {
            return a.deny("knowledge.grants", &id.to_string()).await;
        }
        return Err(error);
    }
    let mut seen = HashSet::new();
    for grant in &input.grants {
        if !matches!(grant.access.as_str(), "view" | "edit") {
            return Err(Error::invalid("授权级别只能是查看或编辑"));
        }
        if !seen.insert(grant.membership_id) {
            return Err(Error::invalid("同一成员只能有一条授权"));
        }
        let active: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT FROM memberships WHERE id=$1 AND active)")
                .bind(grant.membership_id)
                .fetch_one(&mut *a.tx)
                .await?;
        if !active {
            return Err(Error::invalid("被授权成员不存在或已停用"));
        }
    }
    sqlx::query("DELETE FROM knowledge_base_grants WHERE knowledge_base_id=$1")
        .bind(id)
        .execute(&mut *a.tx)
        .await?;
    for grant in &input.grants {
        sqlx::query(
            "INSERT INTO knowledge_base_grants(tenant_id,knowledge_base_id,membership_id,access)
             VALUES(current_tenant(),$1,$2,$3)",
        )
        .bind(id)
        .bind(grant.membership_id)
        .bind(&grant.access)
        .execute(&mut *a.tx)
        .await?;
    }
    a.finish("knowledge.grants", format!("{id} {}", input.grants.len()))
        .await
}

#[derive(Serialize, ToSchema, FromRow)]
pub(super) struct DocumentMeta {
    pub id: Uuid,
    pub name: String,
    pub path: String,
    pub content_type: String,
    pub version: i32,
    pub status: String,
    pub sha256: String,
    pub size: i64,
    pub line_count: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

async fn document_list(tx: &mut Tx, base_id: Uuid) -> Result<Vec<DocumentMeta>> {
    Ok(sqlx::query_as(
        "SELECT d.id,d.name,d.path,d.content_type,d.version,d.status,
           d.sha256,d.size,d.line_count,d.created_at,d.updated_at
         FROM documents d WHERE d.knowledge_base_id=$1 ORDER BY d.path,d.id",
    )
    .bind(base_id)
    .fetch_all(&mut **tx)
    .await?)
}

#[utoipa::path(get,path="/knowledge-bases/{id}/documents",responses((status=200,body=[DocumentMeta]),(status=403),(status=404)))]
async fn documents(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Vec<DocumentMeta>>> {
    a = a.require("knowledge").await?;
    if load_base(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .is_none()
    {
        return a.deny("knowledge", &id.to_string()).await;
    }
    Ok(Json(document_list(&mut a.tx, id).await?))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn tool_document_list(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    base_id: Uuid,
    path_prefix: Option<&str>,
    project_id: Option<Uuid>,
    allowed_project_ids: &[Uuid],
    allowed_base_ids: &[Uuid],
    runtime: bool,
) -> Result<Vec<DocumentMeta>> {
    if tool_base(
        tx,
        member,
        admin,
        base_id,
        false,
        project_id,
        allowed_project_ids,
        allowed_base_ids,
        runtime,
    )
    .await?
    .is_none()
    {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "无权读取知识库",
        ));
    }
    let prefix = path_prefix.map(validate_prefix).transpose()?;
    Ok(document_list(tx, base_id)
        .await?
        .into_iter()
        .filter(|document| {
            prefix
                .as_ref()
                .is_none_or(|prefix| document.path.starts_with(prefix))
        })
        .collect())
}

#[derive(Deserialize, ToSchema)]
struct DocumentInput {
    name: String,
    #[serde(default)]
    path: Option<String>,
    content: String,
}

#[derive(Serialize, ToSchema)]
pub(super) struct DocumentWrite {
    pub document_id: Uuid,
    pub path: String,
    pub version: i32,
    pub sha256: String,
    pub size: i64,
    pub line_count: i32,
}

#[derive(Serialize, ToSchema)]
struct DocumentMutation {
    request_id: Uuid,
    document_id: Uuid,
    path: String,
    version: i32,
    sha256: String,
    size: i64,
    line_count: i32,
}

impl DocumentWrite {
    fn with_request(self, request_id: Uuid) -> DocumentMutation {
        DocumentMutation {
            request_id,
            document_id: self.document_id,
            path: self.path,
            version: self.version,
            sha256: self.sha256,
            size: self.size,
            line_count: self.line_count,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn create_document_version(
    tx: &mut Tx,
    base: Uuid,
    name: &str,
    requested_path: Option<&str>,
    content: &str,
    member: Uuid,
    source: &str,
    source_run_id: Option<Uuid>,
    change_summary: &str,
) -> Result<DocumentWrite> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 200 {
        return Err(Error::invalid("文档名称应为 1 到 200 个字符"));
    }
    let tenant: Uuid = sqlx::query_scalar("SELECT current_tenant()")
        .fetch_one(&mut **tx)
        .await?;
    let document_id = Uuid::new_v4();
    let version_id = Uuid::new_v4();
    let path = match requested_path {
        Some(path) => super::knowledge_store::logical_path(path)?,
        None => format!("documents/{document_id}.md"),
    };
    let stored =
        super::knowledge_store::write_version(tenant, base, document_id, version_id, content)
            .await?;
    sqlx::query(
        "INSERT INTO documents(id,tenant_id,knowledge_base_id,name,path,content_type,version,
           current_version_id,status,sha256,size,line_count,created_by)
         VALUES($1,current_tenant(),$2,$3,$4,'text/markdown',1,$5,'indexed',$6,$7,$8,$9)",
    )
    .bind(document_id)
    .bind(base)
    .bind(name)
    .bind(&path)
    .bind(version_id)
    .bind(&stored.sha256)
    .bind(stored.size)
    .bind(stored.line_count)
    .bind(member)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO document_versions(id,tenant_id,document_id,version,storage_key,sha256,size,
           line_count,source,source_run_id,created_by,change_summary)
         VALUES($1,current_tenant(),$2,1,$3,$4,$5,$6,$7,$8,$9,$10)",
    )
    .bind(version_id)
    .bind(document_id)
    .bind(&stored.storage_key)
    .bind(&stored.sha256)
    .bind(stored.size)
    .bind(stored.line_count)
    .bind(source)
    .bind(source_run_id)
    .bind(member)
    .bind(change_summary)
    .execute(&mut **tx)
    .await?;
    Ok(DocumentWrite {
        document_id,
        path,
        version: 1,
        sha256: stored.sha256,
        size: stored.size,
        line_count: stored.line_count,
    })
}

pub(super) async fn create_document(
    tx: &mut Tx,
    base: Uuid,
    name: &str,
    _kind: &str,
    content: &str,
    member: Uuid,
) -> Result<DocumentWrite> {
    create_document_version(tx, base, name, None, content, member, "sync", None, "").await
}

#[utoipa::path(post,path="/knowledge-bases/{id}/documents",request_body=DocumentInput,responses((status=200,body=DocumentMutation),(status=403),(status=409),(status=422)))]
async fn document_create(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<DocumentInput>,
) -> Result<Json<DocumentMutation>> {
    a = a.require("knowledge").await?;
    if load_base(&mut a.tx, a.member, a.admin, id, true)
        .await?
        .is_none()
    {
        return a.deny("knowledge", &id.to_string()).await;
    }
    let write = create_document_version(
        &mut a.tx,
        id,
        &input.name,
        input.path.as_deref(),
        &input.content,
        a.member,
        "web",
        None,
        "",
    )
    .await?;
    let request_id = a
        .finish_id(
            "knowledge.document",
            format!("{id}/{} v1", write.document_id),
        )
        .await?;
    Ok(Json(write.with_request(request_id)))
}

#[derive(Serialize, ToSchema, FromRow)]
pub(super) struct DocumentVersionMeta {
    pub version: i32,
    pub sha256: String,
    pub size: i64,
    pub line_count: i32,
    pub source: String,
    pub source_run_id: Option<Uuid>,
    pub change_summary: String,
    pub created_at: DateTime<Utc>,
}

async fn version_list(tx: &mut Tx, document_id: Uuid) -> Result<Vec<DocumentVersionMeta>> {
    Ok(sqlx::query_as(
        "SELECT version,sha256,size,line_count,source,source_run_id,change_summary,created_at
         FROM document_versions WHERE document_id=$1 ORDER BY version DESC",
    )
    .bind(document_id)
    .fetch_all(&mut **tx)
    .await?)
}

#[utoipa::path(get,path="/knowledge-bases/{id}/documents/{document}/versions",responses((status=200,body=[DocumentVersionMeta]),(status=403),(status=404)))]
async fn document_versions(
    mut a: Auth,
    Path((id, document_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Vec<DocumentVersionMeta>>> {
    a = a.require("knowledge").await?;
    if load_base(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .is_none()
    {
        return a.deny("knowledge", &id.to_string()).await;
    }
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM documents WHERE id=$1 AND knowledge_base_id=$2)",
    )
    .bind(document_id)
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    if !exists {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "文档不存在"));
    }
    Ok(Json(version_list(&mut a.tx, document_id).await?))
}

#[derive(Deserialize, ToSchema)]
struct VersionInput {
    expected_version: i32,
    content: String,
    #[serde(default)]
    change_summary: String,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn revise_document_version(
    tx: &mut Tx,
    base: Uuid,
    id: Uuid,
    name: Option<&str>,
    expected_version: Option<i32>,
    content: &str,
    member: Uuid,
    source: &str,
    source_run_id: Option<Uuid>,
    change_summary: &str,
) -> Result<DocumentWrite> {
    let current: Option<(Uuid, i32, String)> = sqlx::query_as(
        "SELECT tenant_id,version,path FROM documents
         WHERE id=$1 AND knowledge_base_id=$2 FOR UPDATE",
    )
    .bind(id)
    .bind(base)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((tenant, version, path)) = current else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "知识文档不存在",
        ));
    };
    if expected_version.is_some_and(|expected| expected != version) {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "version_conflict",
            "文档版本已变化，请重新下载后合并",
            json!({"current_version":version}),
        ));
    }
    let version_id = Uuid::new_v4();
    let stored =
        super::knowledge_store::write_version(tenant, base, id, version_id, content).await?;
    let next = version + 1;
    sqlx::query(
        "INSERT INTO document_versions(id,tenant_id,document_id,version,storage_key,sha256,size,
           line_count,source,source_run_id,created_by,change_summary)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
    )
    .bind(version_id)
    .bind(tenant)
    .bind(id)
    .bind(next)
    .bind(&stored.storage_key)
    .bind(&stored.sha256)
    .bind(stored.size)
    .bind(stored.line_count)
    .bind(source)
    .bind(source_run_id)
    .bind(member)
    .bind(change_summary)
    .execute(&mut **tx)
    .await?;
    let updated: Option<i32> = sqlx::query_scalar(
        "UPDATE documents SET name=COALESCE($3,name),version=$4,current_version_id=$5,
           status='indexed',sha256=$6,size=$7,line_count=$8,updated_at=now()
         WHERE id=$1 AND knowledge_base_id=$2 AND version=$9 RETURNING version",
    )
    .bind(id)
    .bind(base)
    .bind(name)
    .bind(next)
    .bind(version_id)
    .bind(&stored.sha256)
    .bind(stored.size)
    .bind(stored.line_count)
    .bind(version)
    .fetch_optional(&mut **tx)
    .await?;
    if updated.is_none() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "version_conflict",
            "文档版本已变化，请重新下载后合并",
        ));
    }
    Ok(DocumentWrite {
        document_id: id,
        path,
        version: next,
        sha256: stored.sha256,
        size: stored.size,
        line_count: stored.line_count,
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn revise_document(
    tx: &mut Tx,
    base: Uuid,
    id: Uuid,
    name: Option<&str>,
    content: &str,
    member: Uuid,
) -> Result<DocumentWrite> {
    revise_document_version(tx, base, id, name, None, content, member, "sync", None, "").await
}

#[utoipa::path(post,path="/knowledge-bases/{id}/documents/{document}/versions",request_body=VersionInput,responses((status=200,body=DocumentMutation),(status=403),(status=404),(status=409),(status=422)))]
async fn document_version_create(
    mut a: Auth,
    Path((id, document_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<VersionInput>,
) -> Result<Json<DocumentMutation>> {
    a = a.require("knowledge").await?;
    if load_base(&mut a.tx, a.member, a.admin, id, true)
        .await?
        .is_none()
    {
        return a.deny("knowledge", &id.to_string()).await;
    }
    let write = revise_document_version(
        &mut a.tx,
        id,
        document_id,
        None,
        Some(input.expected_version),
        &input.content,
        a.member,
        "web",
        None,
        &input.change_summary,
    )
    .await?;
    let request_id = a
        .finish_id(
            "knowledge.version",
            format!("{id}/{document_id} v{}", write.version),
        )
        .await?;
    Ok(Json(write.with_request(request_id)))
}

#[derive(Deserialize, ToSchema, IntoParams)]
struct ContentQuery {
    version: Option<i32>,
    start_line: Option<i32>,
    end_line: Option<i32>,
}

#[derive(FromRow)]
struct DocumentFileRow {
    id: Uuid,
    name: String,
    path: String,
    current_version: i32,
    version: i32,
    storage_key: String,
    sha256: String,
    line_count: i32,
}

#[derive(Serialize, ToSchema)]
pub(super) struct DocumentContent {
    pub document_id: Uuid,
    pub document_name: String,
    pub path: String,
    pub version: i32,
    pub current_version: i32,
    pub sha256: String,
    pub line_count: i32,
    pub start_line: i32,
    pub end_line: i32,
    pub content: String,
}

async fn document_file(
    tx: &mut Tx,
    base: Uuid,
    document_id: Option<Uuid>,
    path: Option<&str>,
    version: Option<i32>,
) -> Result<Option<DocumentFileRow>> {
    if version.is_some_and(|version| version < 1) {
        return Err(Error::invalid("文档版本必须大于 0"));
    }
    let path = path.map(super::knowledge_store::logical_path).transpose()?;
    let row = if let Some(document_id) = document_id {
        sqlx::query_as(
            "SELECT d.id,d.name,d.path,d.version current_version,dv.version,dv.storage_key,
               dv.sha256,dv.line_count
             FROM documents d JOIN document_versions dv ON dv.document_id=d.id
              AND dv.version=COALESCE($3,d.version)
             WHERE d.id=$1 AND d.knowledge_base_id=$2",
        )
        .bind(document_id)
        .bind(base)
        .bind(version)
        .fetch_optional(&mut **tx)
        .await?
    } else if let Some(path) = path {
        sqlx::query_as(
            "SELECT d.id,d.name,d.path,d.version current_version,dv.version,dv.storage_key,
               dv.sha256,dv.line_count
             FROM documents d JOIN document_versions dv ON dv.document_id=d.id
              AND dv.version=COALESCE($3,d.version)
             WHERE d.path=$1 AND d.knowledge_base_id=$2",
        )
        .bind(path)
        .bind(base)
        .bind(version)
        .fetch_optional(&mut **tx)
        .await?
    } else {
        return Err(Error::invalid("必须指定知识文档"));
    };
    Ok(row)
}

async fn content_from_row(
    row: DocumentFileRow,
    start: Option<i32>,
    end: Option<i32>,
) -> Result<DocumentContent> {
    let content = super::knowledge_store::read_version(&row.storage_key).await?;
    let start = start.unwrap_or(1);
    let end = end.unwrap_or(row.line_count);
    if start < 1 || end < start || (row.line_count > 0 && start > row.line_count) {
        return Err(Error::invalid("读取行范围无效"));
    }
    let selected = if start == 1 && end >= row.line_count {
        content
    } else {
        content
            .lines()
            .skip((start - 1) as usize)
            .take((end - start + 1) as usize)
            .collect::<Vec<_>>()
            .join("\n")
    };
    Ok(DocumentContent {
        document_id: row.id,
        document_name: row.name,
        path: row.path,
        version: row.version,
        current_version: row.current_version,
        sha256: row.sha256,
        line_count: row.line_count,
        start_line: start,
        end_line: end.min(row.line_count),
        content: selected,
    })
}

#[utoipa::path(get,path="/knowledge-bases/{id}/documents/{document}/content",params(ContentQuery),responses((status=200,body=DocumentContent),(status=403),(status=404),(status=422)))]
async fn document_content(
    mut a: Auth,
    Path((id, document_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<ContentQuery>,
) -> Result<Json<DocumentContent>> {
    a = a.require("knowledge").await?;
    if load_base(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .is_none()
    {
        return a.deny("knowledge", &id.to_string()).await;
    }
    let row = document_file(&mut a.tx, id, Some(document_id), None, query.version)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "文档或版本不存在"))?;
    Ok(Json(
        content_from_row(row, query.start_line, query.end_line).await?,
    ))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn tool_document_content(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    base: Uuid,
    path: &str,
    version: Option<i32>,
    start_line: Option<i32>,
    end_line: Option<i32>,
    project_id: Option<Uuid>,
    allowed_project_ids: &[Uuid],
    allowed_base_ids: &[Uuid],
    runtime: bool,
) -> Result<DocumentContent> {
    if tool_base(
        tx,
        member,
        admin,
        base,
        false,
        project_id,
        allowed_project_ids,
        allowed_base_ids,
        runtime,
    )
    .await?
    .is_none()
    {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "无权读取知识库",
        ));
    }
    let row = document_file(tx, base, None, Some(path), version)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "知识文档或版本不存在"))?;
    content_from_row(row, start_line, end_line).await
}

#[derive(Deserialize, ToSchema)]
pub(super) struct GropInput {
    pub query: String,
    #[serde(default)]
    pub path_prefix: Option<String>,
    #[serde(default)]
    pub regex: bool,
    #[serde(default)]
    pub case_sensitive: bool,
    #[serde(default)]
    pub context_lines: i32,
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub cursor: Option<i64>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct KnowledgeHit {
    pub document_id: Uuid,
    pub document_name: String,
    pub path: String,
    pub document_version: i32,
    pub line: i32,
    pub column: i32,
    pub content: String,
    pub before: Vec<String>,
    pub after: Vec<String>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct KnowledgeQueryResult {
    pub hits: Vec<KnowledgeHit>,
    pub query: String,
    pub truncated: bool,
    pub next_cursor: Option<i64>,
}

fn validate_prefix(value: &str) -> Result<String> {
    let prefix = value.trim();
    if prefix.starts_with('/')
        || prefix.contains('\\')
        || prefix.chars().any(char::is_control)
        || prefix
            .split('/')
            .any(|part| matches!(part, "..") || part.is_empty())
    {
        return Err(Error::invalid("知识目录前缀无效"));
    }
    Ok(prefix.to_owned())
}

async fn grop_in_base(tx: &mut Tx, base: Uuid, input: &GropInput) -> Result<KnowledgeQueryResult> {
    let query = input.query.trim();
    if query.is_empty() || query.chars().count() > 200 {
        return Err(Error::invalid("检索内容应为 1 到 200 个字符"));
    }
    if !(0..=5).contains(&input.context_lines) {
        return Err(Error::invalid("上下文行数应在 0 到 5 之间"));
    }
    let prefix = input
        .path_prefix
        .as_deref()
        .map(validate_prefix)
        .transpose()?;
    let expression = if input.regex {
        query.to_owned()
    } else {
        regex::escape(query)
    };
    let matcher = RegexBuilder::new(&expression)
        .case_insensitive(!input.case_sensitive)
        .build()
        .map_err(|_| Error::invalid("检索正则表达式无效"))?;
    let limit = input.limit.unwrap_or(50).clamp(1, 100) as usize;
    let cursor = input.cursor.unwrap_or(0).max(0) as usize;
    let documents: Vec<DocumentFileRow> = sqlx::query_as(
        "SELECT d.id,d.name,d.path,d.version current_version,dv.version,dv.storage_key,
           dv.sha256,dv.line_count
         FROM documents d JOIN document_versions dv ON dv.id=d.current_version_id
         WHERE d.knowledge_base_id=$1 AND d.status='indexed' ORDER BY d.path,d.id",
    )
    .bind(base)
    .fetch_all(&mut **tx)
    .await?;
    let mut hits = Vec::new();
    let mut matched = 0usize;
    let mut truncated = false;
    'files: for document in documents {
        if prefix
            .as_ref()
            .is_some_and(|prefix| !document.path.starts_with(prefix))
        {
            continue;
        }
        let content = super::knowledge_store::read_version(&document.storage_key).await?;
        let lines: Vec<&str> = content.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            let Some(found) = matcher.find(line) else {
                continue;
            };
            if matched < cursor {
                matched += 1;
                continue;
            }
            if hits.len() == limit {
                truncated = true;
                break 'files;
            }
            let context = input.context_lines as usize;
            let before = lines[index.saturating_sub(context)..index]
                .iter()
                .map(|line| (*line).to_owned())
                .collect();
            let after = lines[index + 1..(index + 1 + context).min(lines.len())]
                .iter()
                .map(|line| (*line).to_owned())
                .collect();
            hits.push(KnowledgeHit {
                document_id: document.id,
                document_name: document.name.clone(),
                path: document.path.clone(),
                document_version: document.version,
                line: index as i32 + 1,
                column: line[..found.start()].chars().count() as i32 + 1,
                content: (*line).to_owned(),
                before,
                after,
            });
            matched += 1;
        }
    }
    let next_cursor = truncated.then_some((cursor + hits.len()) as i64);
    Ok(KnowledgeQueryResult {
        hits,
        query: query.to_owned(),
        truncated,
        next_cursor,
    })
}

#[utoipa::path(post,path="/knowledge-bases/{id}/query",request_body=GropInput,responses((status=200,body=KnowledgeQueryResult),(status=403),(status=422)))]
async fn knowledge_query(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<GropInput>,
) -> Result<Json<KnowledgeQueryResult>> {
    a = a.require("knowledge").await?;
    if load_base(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .is_none()
    {
        return a.deny("knowledge", &id.to_string()).await;
    }
    Ok(Json(grop_in_base(&mut a.tx, id, &input).await?))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn tool_grop(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    base: Uuid,
    input: &GropInput,
    project_id: Option<Uuid>,
    allowed_project_ids: &[Uuid],
    allowed_base_ids: &[Uuid],
    runtime: bool,
) -> Result<KnowledgeQueryResult> {
    if tool_base(
        tx,
        member,
        admin,
        base,
        false,
        project_id,
        allowed_project_ids,
        allowed_base_ids,
        runtime,
    )
    .await?
    .is_none()
    {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "无权读取知识库",
        ));
    }
    grop_in_base(tx, base, input).await
}
