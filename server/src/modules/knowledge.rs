use super::*;
use chrono::{DateTime, Utc};
use std::collections::HashSet;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(knowledge_bases, knowledge_base_create))
        .routes(routes!(knowledge_base_grants, knowledge_base_grants_update))
        .routes(routes!(documents, document_create))
        .routes(routes!(document_versions, document_version_create))
        .routes(routes!(document_reindex))
        .routes(routes!(knowledge_query))
}

#[derive(FromRow, Clone)]
struct BaseRow {
    project_id: Option<Uuid>,
    created_by: Option<Uuid>,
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

async fn load_base(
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
struct KnowledgeBaseSummary {
    id: Uuid,
    name: String,
    description: String,
    project_id: Option<Uuid>,
    project_name: Option<String>,
    document_count: i64,
    can_edit: bool,
    can_manage: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/knowledge-bases",responses((status=200,body=[KnowledgeBaseSummary]),(status=403)))]
async fn knowledge_bases(mut a: Auth) -> Result<Json<Vec<KnowledgeBaseSummary>>> {
    a = a.require("knowledge").await?;
    let rows: Vec<BaseListRow> = sqlx::query_as(
        "SELECT kb.id,kb.name,kb.description,kb.project_id,p.name project_name,
           (SELECT count(*) FROM documents d WHERE d.knowledge_base_id=kb.id) document_count,
           kb.created_by,kb.created_at,kb.updated_at
         FROM knowledge_bases kb LEFT JOIN projects p ON p.id=kb.project_id
         ORDER BY kb.project_id NULLS FIRST,kb.name",
    )
    .fetch_all(&mut *a.tx)
    .await?;
    let mut list = Vec::new();
    for base in rows {
        if load_base(&mut a.tx, a.member, a.admin, base.id, false)
            .await?
            .is_none()
        {
            continue;
        }
        let can_edit = load_base(&mut a.tx, a.member, a.admin, base.id, true)
            .await?
            .is_some();
        let can_manage =
            base.project_id.is_none() && (a.admin || base.created_by == Some(a.member));
        list.push(KnowledgeBaseSummary {
            id: base.id,
            name: base.name,
            description: base.description,
            project_id: base.project_id,
            project_name: base.project_name,
            document_count: base.document_count,
            can_edit,
            can_manage,
            created_at: base.created_at,
            updated_at: base.updated_at,
        });
    }
    Ok(Json(list))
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
struct DocumentMeta {
    id: Uuid,
    name: String,
    content_type: String,
    version: i32,
    status: String,
    chunk_count: i64,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

async fn document_list(tx: &mut Tx, base_id: Uuid) -> Result<Vec<DocumentMeta>> {
    Ok(sqlx::query_as(
        "SELECT d.id,d.name,d.content_type,d.version,d.status,
           (SELECT count(*) FROM chunks c WHERE c.document_id=d.id AND c.document_version=d.version) chunk_count,
           d.created_at,d.updated_at
         FROM documents d WHERE d.knowledge_base_id=$1 ORDER BY d.name,d.id",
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

fn split_chunks(content: &str) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut count = 0usize;
    for line in content.lines() {
        let line = line.trim_end();
        if line.is_empty() && current.is_empty() {
            continue;
        }
        let line_len = line.chars().count();
        if count > 0 && count + line_len > 400 {
            chunks.push(current.trim().to_owned());
            current.clear();
            count = 0;
        }
        if !current.is_empty() {
            current.push('\n');
            count += 1;
        }
        current.push_str(line);
        count += line_len;
        if count >= 800 {
            chunks.push(current.trim().to_owned());
            current.clear();
            count = 0;
        }
    }
    if !current.trim().is_empty() {
        chunks.push(current.trim().to_owned());
    }
    if chunks.is_empty() && !content.trim().is_empty() {
        chunks.push(content.trim().chars().take(800).collect());
    }
    chunks
}

pub(super) async fn insert_chunks(
    tx: &mut Tx,
    document_id: Uuid,
    version: i32,
    content: &str,
) -> Result<i64> {
    let chunks = split_chunks(content);
    for (position, chunk) in chunks.iter().enumerate() {
        sqlx::query(
            "INSERT INTO chunks(tenant_id,document_id,document_version,position,content)
             VALUES(current_tenant(),$1,$2,$3,$4)",
        )
        .bind(document_id)
        .bind(version)
        .bind(position as i32)
        .bind(chunk)
        .execute(&mut **tx)
        .await?;
    }
    Ok(chunks.len() as i64)
}

#[derive(Deserialize, ToSchema)]
struct DocumentInput {
    name: String,
    #[serde(default)]
    content_type: Option<String>,
    content: String,
}

#[derive(Serialize, ToSchema)]
struct DocumentMutation {
    request_id: Uuid,
    document_id: Uuid,
    version: i32,
    chunk_count: i64,
}

#[utoipa::path(post,path="/knowledge-bases/{id}/documents",request_body=DocumentInput,responses((status=200,body=DocumentMutation),(status=403),(status=422)))]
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
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 200 {
        return Err(Error::invalid("文档名称应为 1 到 200 个字符"));
    }
    if input.content.trim().is_empty() || input.content.len() > 2 * 1024 * 1024 {
        return Err(Error::invalid("文档内容不能为空且不能超过 2MB"));
    }
    let content_type = input.content_type.as_deref().unwrap_or("text/plain").trim();
    let content_type = if content_type.is_empty() {
        "text/plain"
    } else {
        content_type
    };
    let document_id =
        create_document(&mut a.tx, id, name, content_type, &input.content, a.member).await?;
    let chunk_count = insert_chunks(&mut a.tx, document_id, 1, &input.content).await?;
    let request_id = a
        .finish_id("knowledge.document", format!("{id}/{document_id} v1"))
        .await?;
    Ok(Json(DocumentMutation {
        request_id,
        document_id,
        version: 1,
        chunk_count,
    }))
}

#[derive(Serialize, ToSchema, FromRow)]
struct DocumentVersionRow {
    version: i32,
    content: String,
    created_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/knowledge-bases/{id}/documents/{document}/versions",responses((status=200,body=[DocumentVersionRow]),(status=403),(status=404)))]
async fn document_versions(
    mut a: Auth,
    Path((id, document_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Vec<DocumentVersionRow>>> {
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
    Ok(Json(
        sqlx::query_as(
            "SELECT version,content,created_at FROM document_versions
             WHERE document_id=$1 ORDER BY version DESC",
        )
        .bind(document_id)
        .fetch_all(&mut *a.tx)
        .await?,
    ))
}

#[derive(Deserialize, ToSchema)]
struct VersionInput {
    content: String,
}

#[utoipa::path(post,path="/knowledge-bases/{id}/documents/{document}/versions",request_body=VersionInput,responses((status=200,body=DocumentMutation),(status=403),(status=404),(status=422)))]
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
    if input.content.trim().is_empty() || input.content.len() > 2 * 1024 * 1024 {
        return Err(Error::invalid("文档内容不能为空且不能超过 2MB"));
    }
    let next = revise_document(&mut a.tx, id, document_id, None, &input.content).await?;
    let chunk_count = insert_chunks(&mut a.tx, document_id, next, &input.content).await?;
    let request_id = a
        .finish_id("knowledge.version", format!("{id}/{document_id} v{next}"))
        .await?;
    Ok(Json(DocumentMutation {
        request_id,
        document_id,
        version: next,
        chunk_count,
    }))
}

#[utoipa::path(post,path="/knowledge-bases/{id}/documents/{document}/reindex",responses((status=200,body=DocumentMutation),(status=403),(status=404),(status=422)))]
async fn document_reindex(
    mut a: Auth,
    Path((id, document_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<DocumentMutation>> {
    a = a.require("knowledge").await?;
    if load_base(&mut a.tx, a.member, a.admin, id, true)
        .await?
        .is_none()
    {
        return a.deny("knowledge", &id.to_string()).await;
    }
    let current: Option<(i32, String)> = sqlx::query_as(
        "SELECT version,content FROM documents WHERE id=$1 AND knowledge_base_id=$2",
    )
    .bind(document_id)
    .bind(id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((version, content)) = current else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "文档不存在"));
    };
    if content.trim().is_empty() {
        return Err(Error::invalid("文档内容为空，无法重建索引"));
    }
    sqlx::query("DELETE FROM chunks WHERE document_id=$1 AND document_version=$2")
        .bind(document_id)
        .bind(version)
        .execute(&mut *a.tx)
        .await?;
    let chunk_count = insert_chunks(&mut a.tx, document_id, version, &content).await?;
    sqlx::query("UPDATE documents SET status='indexed',updated_at=now() WHERE id=$1")
        .bind(document_id)
        .execute(&mut *a.tx)
        .await?;
    let request_id = a
        .finish_id(
            "knowledge.reindex",
            format!("{id}/{document_id} v{version}"),
        )
        .await?;
    Ok(Json(DocumentMutation {
        request_id,
        document_id,
        version,
        chunk_count,
    }))
}

#[derive(Deserialize, ToSchema)]
struct KnowledgeQueryInput {
    query: String,
    #[serde(default)]
    limit: Option<i64>,
}

#[derive(Serialize, ToSchema)]
struct KnowledgeHit {
    document_id: Uuid,
    document_name: String,
    document_version: i32,
    position: i32,
    content: String,
    score: i32,
}

#[derive(Serialize, ToSchema)]
struct KnowledgeQueryResult {
    hits: Vec<KnowledgeHit>,
    query: String,
}

#[utoipa::path(post,path="/knowledge-bases/{id}/query",request_body=KnowledgeQueryInput,responses((status=200,body=KnowledgeQueryResult),(status=403),(status=422)))]
async fn knowledge_query(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<KnowledgeQueryInput>,
) -> Result<Json<KnowledgeQueryResult>> {
    a = a.require("knowledge").await?;
    if load_base(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .is_none()
    {
        return a.deny("knowledge", &id.to_string()).await;
    }
    let query = input.query.trim();
    if query.is_empty() || query.chars().count() > 200 {
        return Err(Error::invalid("检索内容应为 1 到 200 个字符"));
    }
    let terms: Vec<String> = query
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .filter(|term| !term.is_empty())
        .collect();
    let rows: Vec<(Uuid, String, i32, i32, String)> = sqlx::query_as(
        "SELECT c.document_id,d.name,c.document_version,c.position,c.content
         FROM chunks c JOIN documents d ON d.id=c.document_id
         WHERE d.knowledge_base_id=$1 AND c.document_version=d.version AND d.status='indexed'
         ORDER BY d.name,c.position",
    )
    .bind(id)
    .fetch_all(&mut *a.tx)
    .await?;
    let mut hits = Vec::new();
    for (document_id, document_name, document_version, position, content) in rows {
        let lower = content.to_lowercase();
        let score = terms
            .iter()
            .filter(|term| lower.contains(term.as_str()))
            .count() as i32;
        if score > 0 {
            hits.push(KnowledgeHit {
                document_id,
                document_name,
                document_version,
                position,
                content: content.chars().take(500).collect(),
                score,
            });
        }
    }
    hits.sort_by(|a, b| b.score.cmp(&a.score).then(a.position.cmp(&b.position)));
    let limit = input.limit.unwrap_or(10).clamp(1, 50) as usize;
    hits.truncate(limit);
    Ok(Json(KnowledgeQueryResult {
        hits,
        query: query.to_owned(),
    }))
}

pub(super) async fn create_document(
    tx: &mut Tx,
    base: Uuid,
    name: &str,
    kind: &str,
    content: &str,
    member: Uuid,
) -> Result<Uuid> {
    let id=sqlx::query_scalar("INSERT INTO documents(tenant_id,knowledge_base_id,name,content_type,content,version,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,1,$5) RETURNING id")
    .bind(base).bind(name).bind(kind).bind(content).bind(member).fetch_one(&mut **tx).await?;
    save_version(tx, id, 1, content).await?;
    Ok(id)
}

pub(super) async fn revise_document(
    tx: &mut Tx,
    base: Uuid,
    id: Uuid,
    name: Option<&str>,
    content: &str,
) -> Result<i32> {
    let version=sqlx::query_scalar("UPDATE documents SET name=COALESCE($3,name),content=$4,version=version+1,status='indexed',updated_at=now()
   WHERE id=$1 AND knowledge_base_id=$2 RETURNING version").bind(id).bind(base).bind(name).bind(content)
    .fetch_optional(&mut **tx).await?.ok_or_else(||Error::new(StatusCode::NOT_FOUND,"not_found","知识文档不存在"))?;
    save_version(tx, id, version, content).await?;
    Ok(version)
}

async fn save_version(tx: &mut Tx, id: Uuid, version: i32, content: &str) -> Result<()> {
    sqlx::query("INSERT INTO document_versions(tenant_id,document_id,version,content) VALUES(current_tenant(),$1,$2,$3)")
    .bind(id).bind(version).bind(content).execute(&mut **tx).await?;
    Ok(())
}
