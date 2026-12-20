use super::repository::{field_error, load_repo, repo_not_found};
use super::*;
use crate::git;
use axum::extract::State;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(wiki_list))
        .routes(routes!(wiki_get, wiki_put))
        .routes(routes!(wiki_revisions))
        .routes(routes!(wiki_revision_get))
        .routes(routes!(wiki_revert))
        .routes(routes!(wiki_sync_knowledge))
        .routes(routes!(wiki_knowledge_links))
}

fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.chars().count() <= 80
        && !slug.contains("..")
        && slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_'))
}

async fn record_event(
    tx: &mut Tx,
    repo_id: Uuid,
    kind: &str,
    actor: Uuid,
    payload: Value,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO repository_events(tenant_id,repository_id,event_key,kind,actor_membership_id,payload)
         VALUES(current_tenant(),$1,$2,$3,$4,$5)",
    )
    .bind(repo_id)
    .bind(format!("{kind}:{}", Uuid::new_v4()))
    .bind(kind)
    .bind(actor)
    .bind(payload)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[derive(Serialize, ToSchema, FromRow)]
struct WikiSummary {
    id: Uuid,
    slug: String,
    title: String,
    version: i32,
    updated_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/repositories/{id}/wiki",responses((status=200,body=[WikiSummary]),(status=403),(status=404)))]
async fn wiki_list(a: Auth, Path(id): Path<Uuid>) -> Result<Json<Vec<WikiSummary>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let rows: Vec<WikiSummary> = sqlx::query_as(
        "SELECT id,slug,title,version,updated_at FROM wiki_pages
         WHERE tenant_id=current_tenant() AND repository_id=$1 ORDER BY slug",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows))
}

#[derive(FromRow)]
struct WikiPageRow {
    id: Uuid,
    slug: String,
    title: String,
    body: String,
    version: i32,
    source_commit_oid: Option<String>,
    created_by: Uuid,
    updated_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
struct WikiPageView {
    id: Uuid,
    slug: String,
    title: String,
    body: String,
    version: i32,
    source_commit_oid: Option<String>,
    created_by: Uuid,
    updated_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

async fn load_page(tx: &mut Tx, repo_id: Uuid, slug: &str) -> Result<Option<WikiPageRow>> {
    Ok(sqlx::query_as(
        "SELECT id,slug,title,body,version,source_commit_oid,created_by,updated_by,
           created_at,updated_at
         FROM wiki_pages
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND slug=$2",
    )
    .bind(repo_id)
    .bind(slug)
    .fetch_optional(&mut **tx)
    .await?)
}

#[utoipa::path(get,path="/repositories/{id}/wiki/{slug}",responses((status=200,body=WikiPageView),(status=403),(status=404)))]
async fn wiki_get(a: Auth, Path((id, slug)): Path<(Uuid, String)>) -> Result<Json<WikiPageView>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    if !valid_slug(&slug) {
        return Err(field_error("slug", "Wiki 页面标识不合法"));
    }
    let page = load_page(&mut tx, id, &slug)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "Wiki 页面不存在"))?;
    Ok(Json(WikiPageView {
        id: page.id,
        slug: page.slug,
        title: page.title,
        body: page.body,
        version: page.version,
        source_commit_oid: page.source_commit_oid,
        created_by: page.created_by,
        updated_by: page.updated_by,
        created_at: page.created_at,
        updated_at: page.updated_at,
    }))
}

#[derive(Deserialize, ToSchema)]
struct WikiInput {
    title: String,
    body: String,
    #[serde(default)]
    source_commit_oid: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct WikiUpdated {
    request_id: Uuid,
    page_id: Uuid,
    slug: String,
    version: i32,
}

#[utoipa::path(put,path="/repositories/{id}/wiki/{slug}",request_body=WikiInput,responses((status=200,body=WikiUpdated),(status=403),(status=404),(status=409),(status=422)))]
async fn wiki_put(
    mut a: Auth,
    State(app): State<App>,
    Path((id, slug)): Path<(Uuid, String)>,
    Json(input): Json<WikiInput>,
) -> Result<Json<WikiUpdated>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("collaborator")?;
    if access.row.archived {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "仓库已归档，停止写入",
        ));
    }
    if !valid_slug(&slug) {
        return Err(field_error(
            "slug",
            "Wiki 页面标识只能包含小写字母、数字、短横线和下划线",
        ));
    }
    let title = input.title.trim();
    if title.is_empty() || title.chars().count() > 200 {
        return Err(field_error("title", "Wiki 标题应为 1 到 200 个字符"));
    }
    if input.body.chars().count() > 200_000 {
        return Err(field_error("body", "Wiki 正文过长"));
    }
    let source_commit_oid = match input
        .source_commit_oid
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(oid) => {
            if !git::valid_oid(oid) {
                return Err(field_error("source_commit_oid", "引用的提交标识不合法"));
            }
            let dir = git::repo_git_dir(app.git_root(), access.row.tenant_id, id);
            Some(
                git::resolve_commit(&dir, oid)
                    .await
                    .map_err(|_| field_error("source_commit_oid", "引用的提交不存在"))?,
            )
        }
        None => None,
    };
    let existing = load_page(&mut a.tx, id, &slug).await?;
    let (page_id, version) = match existing {
        Some(page) => {
            let version = page.version + 1;
            sqlx::query(
                "UPDATE wiki_pages SET title=$2,body=$3,version=$4,
                   source_commit_oid=$5,updated_by=$6,updated_at=now()
                 WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$7",
            )
            .bind(id)
            .bind(title)
            .bind(&input.body)
            .bind(version)
            .bind(&source_commit_oid)
            .bind(a.member)
            .bind(page.id)
            .execute(&mut *a.tx)
            .await?;
            (page.id, version)
        }
        None => {
            let page_id: Uuid = sqlx::query_scalar(
                "INSERT INTO wiki_pages(tenant_id,repository_id,slug,title,body,version,
                   source_commit_oid,created_by,updated_by)
                 VALUES(current_tenant(),$1,$2,$3,$4,1,$5,$6,$6) RETURNING id",
            )
            .bind(id)
            .bind(&slug)
            .bind(title)
            .bind(&input.body)
            .bind(&source_commit_oid)
            .bind(a.member)
            .fetch_one(&mut *a.tx)
            .await?;
            (page_id, 1)
        }
    };
    sqlx::query(
        "INSERT INTO wiki_revisions(tenant_id,repository_id,page_id,version,title,body,
           source_commit_oid,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7)",
    )
    .bind(id)
    .bind(page_id)
    .bind(version)
    .bind(title)
    .bind(&input.body)
    .bind(&source_commit_oid)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        if version == 1 {
            "wiki.created"
        } else {
            "wiki.updated"
        },
        a.member,
        json!({"page_id":page_id,"slug":slug,"version":version}),
    )
    .await?;
    let request_id = a
        .finish_id("repository.wiki.update", format!("{page_id} {version}"))
        .await?;
    Ok(Json(WikiUpdated {
        request_id,
        page_id,
        slug,
        version,
    }))
}

#[derive(Serialize, ToSchema, FromRow)]
struct WikiRevisionView {
    id: Uuid,
    page_id: Uuid,
    version: i32,
    title: String,
    body: String,
    source_commit_oid: Option<String>,
    created_by: Uuid,
    author_name: String,
    created_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/repositories/{id}/wiki/{slug}/revisions",responses((status=200,body=[WikiRevisionView]),(status=403),(status=404)))]
async fn wiki_revisions(
    a: Auth,
    Path((id, slug)): Path<(Uuid, String)>,
) -> Result<Json<Vec<WikiRevisionView>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    if !valid_slug(&slug) {
        return Err(field_error("slug", "Wiki 页面标识不合法"));
    }
    let page = load_page(&mut tx, id, &slug)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "Wiki 页面不存在"))?;
    let rows: Vec<WikiRevisionView> = sqlx::query_as(
        "SELECT r.id,r.page_id,r.version,r.title,r.body,r.source_commit_oid,
           r.created_by,m.name author_name,r.created_at
         FROM wiki_revisions r JOIN memberships m ON m.id=r.created_by
         WHERE r.tenant_id=current_tenant() AND r.page_id=$1
         ORDER BY r.version DESC",
    )
    .bind(page.id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows))
}

#[utoipa::path(get,path="/repositories/{id}/wiki/{slug}/revisions/{version}",responses((status=200,body=WikiRevisionView),(status=403),(status=404)))]
async fn wiki_revision_get(
    a: Auth,
    Path((id, slug, version)): Path<(Uuid, String, i32)>,
) -> Result<Json<WikiRevisionView>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    if !valid_slug(&slug) {
        return Err(field_error("slug", "Wiki 页面标识不合法"));
    }
    let page = load_page(&mut tx, id, &slug)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "Wiki 页面不存在"))?;
    let row: Option<WikiRevisionView> = sqlx::query_as(
        "SELECT r.id,r.page_id,r.version,r.title,r.body,r.source_commit_oid,
           r.created_by,m.name author_name,r.created_at
         FROM wiki_revisions r JOIN memberships m ON m.id=r.created_by
         WHERE r.tenant_id=current_tenant() AND r.page_id=$1 AND r.version=$2",
    )
    .bind(page.id)
    .bind(version)
    .fetch_optional(&mut *tx)
    .await?;
    let row =
        row.ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "Wiki 版本不存在"))?;
    Ok(Json(row))
}

#[derive(Deserialize, ToSchema)]
struct WikiRevertInput {
    version: i32,
}

#[derive(Serialize, ToSchema, FromRow)]
struct WikiKnowledgeLinkView {
    document_id: Uuid,
    knowledge_base_id: Uuid,
    knowledge_base_name: String,
    document_version: i32,
    source_version: i32,
    source_commit_oid: Option<String>,
    synced_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/repositories/{id}/wiki/{slug}/knowledge-links",responses((status=200,body=[WikiKnowledgeLinkView]),(status=403),(status=404)))]
async fn wiki_knowledge_links(
    a: Auth,
    Path((id, slug)): Path<(Uuid, String)>,
) -> Result<Json<Vec<WikiKnowledgeLinkView>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    if !valid_slug(&slug) {
        return Err(field_error("slug", "Wiki 页面路径不合法"));
    }
    let page = load_page(&mut tx, id, &slug)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "Wiki 页面不存在"))?;
    let rows: Vec<WikiKnowledgeLinkView> = sqlx::query_as(
        "SELECT l.document_id,l.knowledge_base_id,kb.name knowledge_base_name,
           d.version document_version,l.source_version,l.source_commit_oid,l.synced_at
         FROM wiki_knowledge_links l
         JOIN knowledge_bases kb ON kb.id=l.knowledge_base_id
         JOIN documents d ON d.id=l.document_id
         WHERE l.tenant_id=current_tenant() AND l.page_id=$1
         ORDER BY l.synced_at DESC,l.document_id",
    )
    .bind(page.id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct WikiSyncInput {
    knowledge_base_id: Uuid,
}

#[derive(Serialize, ToSchema)]
struct WikiSyncResult {
    request_id: Uuid,
    document_id: Uuid,
    knowledge_base_id: Uuid,
    version: i32,
    source_version: i32,
    source_commit_oid: Option<String>,
    chunk_count: i64,
}

#[utoipa::path(post,path="/repositories/{id}/wiki/{slug}/sync-knowledge",request_body=WikiSyncInput,responses((status=200,body=WikiSyncResult),(status=403),(status=404),(status=422)))]
async fn wiki_sync_knowledge(
    mut a: Auth,
    Path((id, slug)): Path<(Uuid, String)>,
    Json(input): Json<WikiSyncInput>,
) -> Result<Json<WikiSyncResult>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    if !valid_slug(&slug) {
        return Err(field_error("slug", "Wiki 页面路径不合法"));
    }
    let page = load_page(&mut a.tx, id, &slug)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "Wiki 页面不存在"))?;
    if !super::knowledge::can_access_base(
        &mut a.tx,
        a.member,
        a.admin,
        input.knowledge_base_id,
        true,
    )
    .await?
    {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "无权写入所选知识库",
        ));
    }
    let content = format!("{}\n\n{}", page.title, page.body);
    if content.len() > 2 * 1024 * 1024 {
        return Err(field_error("body", "Wiki 内容超过知识文档上限"));
    }
    let existing: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT document_id,id FROM wiki_knowledge_links
         WHERE tenant_id=current_tenant() AND page_id=$1 AND knowledge_base_id=$2",
    )
    .bind(page.id)
    .bind(input.knowledge_base_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let name = format!(
        "{}/{} / {}",
        access.row.namespace, access.row.path, page.title
    )
    .chars()
    .take(200)
    .collect::<String>();
    let (document_id, version) = if let Some((document_id, link_id)) = existing {
        let next = super::knowledge::revise_document(
            &mut a.tx,
            input.knowledge_base_id,
            document_id,
            Some(&name),
            &content,
        )
        .await?;
        sqlx::query(
            "UPDATE wiki_knowledge_links SET source_version=$2,source_commit_oid=$3,
               synced_by=$4,synced_at=now()
             WHERE tenant_id=current_tenant() AND id=$1",
        )
        .bind(link_id)
        .bind(page.version)
        .bind(&page.source_commit_oid)
        .bind(a.member)
        .execute(&mut *a.tx)
        .await?;
        (document_id, next)
    } else {
        let document_id = super::knowledge::create_document(
            &mut a.tx,
            input.knowledge_base_id,
            &name,
            "text/markdown",
            &content,
            a.member,
        )
        .await?;
        sqlx::query(
            "INSERT INTO wiki_knowledge_links(tenant_id,repository_id,page_id,knowledge_base_id,
               document_id,source_version,source_commit_oid,synced_by)
             VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(id)
        .bind(page.id)
        .bind(input.knowledge_base_id)
        .bind(document_id)
        .bind(page.version)
        .bind(&page.source_commit_oid)
        .bind(a.member)
        .execute(&mut *a.tx)
        .await?;
        (document_id, 1)
    };
    let chunk_count =
        super::knowledge::insert_chunks(&mut a.tx, document_id, version, &content).await?;
    record_event(
        &mut a.tx,
        id,
        "wiki.knowledge.synced",
        a.member,
        json!({
            "slug":slug,
            "page_id":page.id,
            "source_version":page.version,
            "knowledge_base_id":input.knowledge_base_id,
            "document_id":document_id,
            "version":version
        }),
    )
    .await?;
    let request_id = a
        .finish_id(
            "repository.wiki.knowledge.sync",
            format!("{id}/{slug}/{document_id}"),
        )
        .await?;
    Ok(Json(WikiSyncResult {
        request_id,
        document_id,
        knowledge_base_id: input.knowledge_base_id,
        version,
        source_version: page.version,
        source_commit_oid: page.source_commit_oid,
        chunk_count,
    }))
}

#[utoipa::path(post,path="/repositories/{id}/wiki/{slug}/revert",request_body=WikiRevertInput,responses((status=200,body=WikiUpdated),(status=403),(status=404),(status=409),(status=422)))]
async fn wiki_revert(
    mut a: Auth,
    Path((id, slug)): Path<(Uuid, String)>,
    Json(input): Json<WikiRevertInput>,
) -> Result<Json<WikiUpdated>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("collaborator")?;
    if access.row.archived {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "仓库已归档，停止写入",
        ));
    }
    if !valid_slug(&slug) {
        return Err(field_error("slug", "Wiki 页面标识不合法"));
    }
    let page = load_page(&mut a.tx, id, &slug)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "Wiki 页面不存在"))?;
    let revision: Option<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT title,body,source_commit_oid FROM wiki_revisions
         WHERE tenant_id=current_tenant() AND page_id=$1 AND version=$2",
    )
    .bind(page.id)
    .bind(input.version)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((title, body, source_commit_oid)) = revision else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "Wiki 版本不存在",
        ));
    };
    let version = page.version + 1;
    sqlx::query(
        "UPDATE wiki_pages SET title=$2,body=$3,version=$4,source_commit_oid=$5,
           updated_by=$6,updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$7",
    )
    .bind(id)
    .bind(&title)
    .bind(&body)
    .bind(version)
    .bind(&source_commit_oid)
    .bind(a.member)
    .bind(page.id)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO wiki_revisions(tenant_id,repository_id,page_id,version,title,body,
           source_commit_oid,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7)",
    )
    .bind(id)
    .bind(page.id)
    .bind(version)
    .bind(&title)
    .bind(&body)
    .bind(&source_commit_oid)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "wiki.reverted",
        a.member,
        json!({"page_id":page.id,"slug":slug,"from_version":input.version,"version":version}),
    )
    .await?;
    let request_id = a
        .finish_id("repository.wiki.revert", format!("{id} {}", page.id))
        .await?;
    Ok(Json(WikiUpdated {
        request_id,
        page_id: page.id,
        slug,
        version,
    }))
}
