use super::*;
use chrono::{DateTime, Utc};

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(knowledge_bases, knowledge_base_create))
        .routes(routes!(documents, document_create))
        .routes(routes!(document_versions, document_version_create))
        .routes(routes!(document_reindex))
        .routes(routes!(knowledge_query))
}

#[derive(FromRow, Clone)]
struct BaseRow {
    project_id: Option<Uuid>,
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
        sqlx::query_as("SELECT kb.project_id FROM knowledge_bases kb WHERE kb.id=$1")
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
    }
    Ok(Some(base))
}

#[derive(Serialize, ToSchema, FromRow)]
struct KnowledgeBaseSummary {
    id: Uuid,
    name: String,
    description: String,
    project_id: Option<Uuid>,
    project_name: Option<String>,
    document_count: i64,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/knowledge-bases",responses((status=200,body=[KnowledgeBaseSummary]),(status=403)))]
async fn knowledge_bases(mut a: Auth) -> Result<Json<Vec<KnowledgeBaseSummary>>> {
    a = a.require("knowledge").await?;
    let rows: Vec<KnowledgeBaseSummary> = sqlx::query_as(
        "SELECT kb.id,kb.name,kb.description,kb.project_id,p.name project_name,
           (SELECT count(*) FROM documents d WHERE d.knowledge_base_id=kb.id) document_count,
           kb.created_at,kb.updated_at
         FROM knowledge_bases kb LEFT JOIN projects p ON p.id=kb.project_id
         ORDER BY kb.project_id NULLS FIRST,kb.name",
    )
    .fetch_all(&mut *a.tx)
    .await?;
    let mut list = Vec::new();
    for base in rows {
        if let Some(project_id) = base.project_id
            && member_role(&mut a.tx, a.member, a.admin, project_id)
                .await?
                .is_none()
        {
            continue;
        }
        list.push(base);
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
        "INSERT INTO knowledge_bases(tenant_id,project_id,name,description)
         VALUES(current_tenant(),$1,$2,$3) RETURNING id",
    )
    .bind(input.project_id)
    .bind(name)
    .bind(input.description.trim())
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

async fn insert_chunks(tx: &mut Tx, document_id: Uuid, version: i32, content: &str) -> Result<i64> {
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
    let document_id: Uuid = sqlx::query_scalar(
        "INSERT INTO documents(tenant_id,knowledge_base_id,name,content_type,content,version,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,1,$5) RETURNING id",
    )
    .bind(id)
    .bind(name)
    .bind(content_type)
    .bind(&input.content)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO document_versions(tenant_id,document_id,version,content)
         VALUES(current_tenant(),$1,1,$2)",
    )
    .bind(document_id)
    .bind(&input.content)
    .execute(&mut *a.tx)
    .await?;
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
    let current: Option<i32> = sqlx::query_scalar(
        "SELECT version FROM documents WHERE id=$1 AND knowledge_base_id=$2 FOR UPDATE",
    )
    .bind(document_id)
    .bind(id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(version) = current else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "文档不存在"));
    };
    let next = version + 1;
    sqlx::query(
        "INSERT INTO document_versions(tenant_id,document_id,version,content)
         VALUES(current_tenant(),$1,$2,$3)",
    )
    .bind(document_id)
    .bind(next)
    .bind(&input.content)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "UPDATE documents SET content=$1,version=$2,status='indexed',updated_at=now() WHERE id=$3",
    )
    .bind(&input.content)
    .bind(next)
    .bind(document_id)
    .execute(&mut *a.tx)
    .await?;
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
