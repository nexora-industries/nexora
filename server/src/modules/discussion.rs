use super::repository::{field_error, load_repo, repo_not_found};
use super::*;
use crate::git;
use axum::extract::Query;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use utoipa::IntoParams;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(discussion_list, discussion_create))
        .routes(routes!(discussion_get))
        .routes(routes!(discussion_post_create))
        .routes(routes!(discussion_pin))
        .routes(routes!(discussion_accept))
        .routes(routes!(discussion_to_issue))
        .routes(routes!(discussion_sync_knowledge))
        .routes(routes!(discussion_knowledge_links))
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

#[derive(FromRow)]
struct TopicRow {
    id: Uuid,
    number: i32,
    title: String,
    body: String,
    category: String,
    pinned: bool,
    accepted_post_id: Option<Uuid>,
    accepted_by: Option<Uuid>,
    accepted_at: Option<DateTime<Utc>>,
    issue_id: Option<Uuid>,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

const TOPIC_SELECT: &str = "SELECT id,number,title,body,category,pinned,accepted_post_id,
    accepted_by,accepted_at,issue_id,created_by,created_at,updated_at FROM discussion_topics";

async fn load_topic(tx: &mut Tx, repo_id: Uuid, number: i32) -> Result<Option<TopicRow>> {
    Ok(sqlx::query_as(&format!(
        "{TOPIC_SELECT} WHERE tenant_id=current_tenant() AND repository_id=$1 AND number=$2"
    ))
    .bind(repo_id)
    .bind(number)
    .fetch_optional(&mut **tx)
    .await?)
}

#[derive(Serialize, ToSchema, FromRow)]
struct DiscussionSummary {
    id: Uuid,
    number: i32,
    title: String,
    category: String,
    pinned: bool,
    accepted_post_id: Option<Uuid>,
    issue_id: Option<Uuid>,
    created_by: Uuid,
    author_name: String,
    reply_count: i64,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Deserialize, IntoParams)]
struct DiscussionFilters {
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

#[utoipa::path(get,path="/repositories/{id}/discussions",params(DiscussionFilters),responses((status=200,body=[DiscussionSummary]),(status=403),(status=404)))]
async fn discussion_list(
    a: Auth,
    Path(id): Path<Uuid>,
    Query(filters): Query<DiscussionFilters>,
) -> Result<Json<Vec<DiscussionSummary>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let limit = filters.limit.unwrap_or(100).clamp(1, 500);
    let rows: Vec<DiscussionSummary> = sqlx::query_as(
        "SELECT t.id,t.number,t.title,t.category,t.pinned,t.accepted_post_id,t.issue_id,
           t.created_by,m.name author_name,
           (SELECT count(*) FROM discussion_posts p
             WHERE p.tenant_id=t.tenant_id AND p.topic_id=t.id) reply_count,
           t.created_at,t.updated_at
         FROM discussion_topics t JOIN memberships m ON m.id=t.created_by
         WHERE t.tenant_id=current_tenant() AND t.repository_id=$1
           AND ($2::text IS NULL OR t.category=$2)
           AND ($3::text IS NULL OR t.title ILIKE '%'||$3||'%')
         ORDER BY t.pinned DESC,t.created_at DESC,t.id DESC LIMIT $4",
    )
    .bind(id)
    .bind(filters.category.as_deref())
    .bind(filters.q.as_deref())
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct DiscussionInput {
    title: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    category: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct DiscussionCreated {
    request_id: Uuid,
    topic_id: Uuid,
    number: i32,
}

#[utoipa::path(post,path="/repositories/{id}/discussions",request_body=DiscussionInput,responses((status=200,body=DiscussionCreated),(status=403),(status=404),(status=409),(status=422)))]
async fn discussion_create(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<DiscussionInput>,
) -> Result<Json<DiscussionCreated>> {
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
    let title = input.title.trim();
    if title.is_empty() || title.chars().count() > 200 {
        return Err(field_error("title", "讨论标题应为 1 到 200 个字符"));
    }
    let body = input.body.unwrap_or_default();
    if body.chars().count() > 50_000 {
        return Err(field_error("body", "讨论正文过长"));
    }
    let category = input.category.unwrap_or_else(|| "general".to_owned());
    let category = category.trim();
    if category.is_empty()
        || category.chars().count() > 40
        || category.chars().any(char::is_control)
    {
        return Err(field_error("category", "讨论分类不合法"));
    }
    let number: i32 = sqlx::query_scalar(
        "SELECT COALESCE(max(number),0)+1 FROM discussion_topics
         WHERE tenant_id=current_tenant() AND repository_id=$1",
    )
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    let topic_id: Uuid = sqlx::query_scalar(
        "INSERT INTO discussion_topics(tenant_id,repository_id,number,title,body,
           category,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6) RETURNING id",
    )
    .bind(id)
    .bind(number)
    .bind(title)
    .bind(&body)
    .bind(category)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "discussion.created",
        a.member,
        json!({"topic_id":topic_id,"number":number,"title":title,"category":category}),
    )
    .await?;
    let request_id = a
        .finish_id("repository.discussion.create", topic_id)
        .await?;
    Ok(Json(DiscussionCreated {
        request_id,
        topic_id,
        number,
    }))
}

#[derive(Serialize, ToSchema, FromRow)]
struct DiscussionPostView {
    id: Uuid,
    author_membership_id: Uuid,
    author_name: String,
    body: String,
    accepted: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
struct DiscussionDetail {
    id: Uuid,
    number: i32,
    title: String,
    body: String,
    category: String,
    pinned: bool,
    accepted_post_id: Option<Uuid>,
    accepted_by: Option<Uuid>,
    accepted_at: Option<DateTime<Utc>>,
    issue_id: Option<Uuid>,
    created_by: Uuid,
    author_name: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    posts: Vec<DiscussionPostView>,
}

#[utoipa::path(get,path="/repositories/{id}/discussions/{number}",responses((status=200,body=DiscussionDetail),(status=403),(status=404)))]
async fn discussion_get(
    a: Auth,
    Path((id, number)): Path<(Uuid, i32)>,
) -> Result<Json<DiscussionDetail>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let topic = load_topic(&mut tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "讨论不存在"))?;
    let author_name: String = sqlx::query_scalar("SELECT name FROM memberships WHERE id=$1")
        .bind(topic.created_by)
        .fetch_one(&mut *tx)
        .await?;
    let posts: Vec<DiscussionPostView> = sqlx::query_as(
        "SELECT p.id,p.author_membership_id,m.name author_name,p.body,
           COALESCE(p.id = $2,false) accepted,p.created_at,p.updated_at
         FROM discussion_posts p JOIN memberships m ON m.id=p.author_membership_id
         WHERE p.tenant_id=current_tenant() AND p.topic_id=$1
         ORDER BY p.created_at,p.id",
    )
    .bind(topic.id)
    .bind(topic.accepted_post_id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(DiscussionDetail {
        id: topic.id,
        number: topic.number,
        title: topic.title,
        body: topic.body,
        category: topic.category,
        pinned: topic.pinned,
        accepted_post_id: topic.accepted_post_id,
        accepted_by: topic.accepted_by,
        accepted_at: topic.accepted_at,
        issue_id: topic.issue_id,
        created_by: topic.created_by,
        author_name,
        created_at: topic.created_at,
        updated_at: topic.updated_at,
        posts,
    }))
}

#[derive(Deserialize, ToSchema)]
struct DiscussionPostInput {
    body: String,
}

#[derive(Serialize, ToSchema)]
struct DiscussionPostCreated {
    request_id: Uuid,
    post_id: Uuid,
}

#[utoipa::path(post,path="/repositories/{id}/discussions/{number}/posts",request_body=DiscussionPostInput,responses((status=200,body=DiscussionPostCreated),(status=403),(status=404),(status=409),(status=422)))]
async fn discussion_post_create(
    mut a: Auth,
    Path((id, number)): Path<(Uuid, i32)>,
    Json(input): Json<DiscussionPostInput>,
) -> Result<Json<DiscussionPostCreated>> {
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
    let topic = load_topic(&mut a.tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "讨论不存在"))?;
    let body = input.body.trim();
    if body.is_empty() || body.chars().count() > 20_000 {
        return Err(field_error("body", "回复内容应为 1 到 20000 个字符"));
    }
    let post_id: Uuid = sqlx::query_scalar(
        "INSERT INTO discussion_posts(tenant_id,repository_id,topic_id,
           author_membership_id,body)
         VALUES(current_tenant(),$1,$2,$3,$4) RETURNING id",
    )
    .bind(id)
    .bind(topic.id)
    .bind(a.member)
    .bind(body)
    .fetch_one(&mut *a.tx)
    .await?;
    sqlx::query("UPDATE discussion_topics SET updated_at=now() WHERE id=$1")
        .bind(topic.id)
        .execute(&mut *a.tx)
        .await?;
    record_event(
        &mut a.tx,
        id,
        "discussion.commented",
        a.member,
        json!({"topic_id":topic.id,"number":number,"post_id":post_id}),
    )
    .await?;
    let request_id = a
        .finish_id("repository.discussion.comment", post_id)
        .await?;
    Ok(Json(DiscussionPostCreated {
        request_id,
        post_id,
    }))
}

#[derive(Deserialize, ToSchema)]
struct PinInput {
    pinned: bool,
}

#[utoipa::path(post,path="/repositories/{id}/discussions/{number}/pin",request_body=PinInput,responses((status=200,body=Change),(status=403),(status=404)))]
async fn discussion_pin(
    mut a: Auth,
    Path((id, number)): Path<(Uuid, i32)>,
    Json(input): Json<PinInput>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let topic = load_topic(&mut a.tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "讨论不存在"))?;
    sqlx::query("UPDATE discussion_topics SET pinned=$2,updated_at=now() WHERE id=$1")
        .bind(topic.id)
        .bind(input.pinned)
        .execute(&mut *a.tx)
        .await?;
    record_event(
        &mut a.tx,
        id,
        if input.pinned {
            "discussion.pinned"
        } else {
            "discussion.unpinned"
        },
        a.member,
        json!({"topic_id":topic.id,"number":number}),
    )
    .await?;
    a.finish("repository.discussion.pin", topic.id).await
}

#[derive(Deserialize, ToSchema)]
struct AcceptInput {
    post_id: Uuid,
}

#[utoipa::path(post,path="/repositories/{id}/discussions/{number}/accept",request_body=AcceptInput,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn discussion_accept(
    mut a: Auth,
    Path((id, number)): Path<(Uuid, i32)>,
    Json(input): Json<AcceptInput>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    let topic = load_topic(&mut a.tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "讨论不存在"))?;
    let rank = access.role.as_deref().map(git::role_rank).unwrap_or(0);
    if topic.created_by != a.member && rank < git::role_rank("maintainer") {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "只有讨论发起人或维护者可以采纳答案",
        ));
    }
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM discussion_posts
         WHERE tenant_id=current_tenant() AND topic_id=$1 AND id=$2)",
    )
    .bind(topic.id)
    .bind(input.post_id)
    .fetch_one(&mut *a.tx)
    .await?;
    if !exists {
        return Err(field_error("post_id", "回复不存在或不属于该讨论"));
    }
    sqlx::query(
        "UPDATE discussion_topics SET accepted_post_id=$3,accepted_by=$4,
           accepted_at=now(),updated_at=now() WHERE id=$1 AND number=$2",
    )
    .bind(topic.id)
    .bind(topic.number)
    .bind(input.post_id)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "discussion.answer_accepted",
        a.member,
        json!({"topic_id":topic.id,"number":number,"post_id":input.post_id}),
    )
    .await?;
    a.finish("repository.discussion.accept", topic.id).await
}

#[derive(Serialize, ToSchema)]
struct DiscussionConverted {
    request_id: Uuid,
    issue_id: Uuid,
    issue_number: i32,
}

#[derive(Serialize, ToSchema, FromRow)]
struct DiscussionKnowledgeLinkView {
    document_id: Uuid,
    knowledge_base_id: Uuid,
    knowledge_base_name: String,
    document_version: i32,
    source_post_count: i32,
    source_updated_at: DateTime<Utc>,
    synced_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/repositories/{id}/discussions/{number}/knowledge-links",responses((status=200,body=[DiscussionKnowledgeLinkView]),(status=403),(status=404)))]
async fn discussion_knowledge_links(
    a: Auth,
    Path((id, number)): Path<(Uuid, i32)>,
) -> Result<Json<Vec<DiscussionKnowledgeLinkView>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let topic = load_topic(&mut tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "讨论不存在"))?;
    let rows: Vec<DiscussionKnowledgeLinkView> = sqlx::query_as(
        "SELECT l.document_id,l.knowledge_base_id,kb.name knowledge_base_name,
           d.version document_version,l.source_post_count,l.source_updated_at,l.synced_at
         FROM discussion_knowledge_links l
         JOIN knowledge_bases kb ON kb.id=l.knowledge_base_id
         JOIN documents d ON d.id=l.document_id
         WHERE l.tenant_id=current_tenant() AND l.topic_id=$1
         ORDER BY l.synced_at DESC,l.document_id",
    )
    .bind(topic.id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct DiscussionSyncInput {
    knowledge_base_id: Uuid,
}

#[derive(Serialize, ToSchema)]
struct DiscussionSyncResult {
    request_id: Uuid,
    document_id: Uuid,
    knowledge_base_id: Uuid,
    version: i32,
    source_post_count: i64,
    source_updated_at: DateTime<Utc>,
    chunk_count: i64,
}

#[utoipa::path(post,path="/repositories/{id}/discussions/{number}/sync-knowledge",request_body=DiscussionSyncInput,responses((status=200,body=DiscussionSyncResult),(status=403),(status=404),(status=422)))]
async fn discussion_sync_knowledge(
    mut a: Auth,
    Path((id, number)): Path<(Uuid, i32)>,
    Json(input): Json<DiscussionSyncInput>,
) -> Result<Json<DiscussionSyncResult>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let topic = load_topic(&mut a.tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "讨论不存在"))?;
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
    let posts: Vec<(String, String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT m.name,p.body,p.created_at FROM discussion_posts p
         JOIN memberships m ON m.id=p.author_membership_id
         WHERE p.tenant_id=current_tenant() AND p.topic_id=$1
         ORDER BY p.created_at,p.id",
    )
    .bind(topic.id)
    .fetch_all(&mut *a.tx)
    .await?;
    let source_post_count = posts.len() as i64;
    let mut content = format!("{}\n\n{}", topic.title, topic.body);
    for (author, body, created_at) in &posts {
        content.push_str(&format!(
            "\n\n---\n{} · {}\n\n{}",
            author,
            created_at.to_rfc3339(),
            body
        ));
    }
    if content.len() > 2 * 1024 * 1024 {
        return Err(field_error("body", "讨论内容超过知识文档上限"));
    }
    let existing: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT document_id,id FROM discussion_knowledge_links
         WHERE tenant_id=current_tenant() AND topic_id=$1 AND knowledge_base_id=$2",
    )
    .bind(topic.id)
    .bind(input.knowledge_base_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let name = format!(
        "{}/{} / {}",
        access.row.namespace, access.row.path, topic.title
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
            "UPDATE discussion_knowledge_links SET source_post_count=$2,
               source_updated_at=$3,synced_by=$4,synced_at=now()
             WHERE tenant_id=current_tenant() AND id=$1",
        )
        .bind(link_id)
        .bind(source_post_count)
        .bind(topic.updated_at)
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
            "INSERT INTO discussion_knowledge_links(tenant_id,repository_id,topic_id,
               knowledge_base_id,document_id,source_post_count,source_updated_at,synced_by)
             VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(id)
        .bind(topic.id)
        .bind(input.knowledge_base_id)
        .bind(document_id)
        .bind(source_post_count)
        .bind(topic.updated_at)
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
        "discussion.knowledge.synced",
        a.member,
        json!({
            "number":number,
            "topic_id":topic.id,
            "source_post_count":source_post_count,
            "knowledge_base_id":input.knowledge_base_id,
            "document_id":document_id,
            "version":version
        }),
    )
    .await?;
    let request_id = a
        .finish_id(
            "repository.discussion.knowledge.sync",
            format!("{id}/{number}/{document_id}"),
        )
        .await?;
    Ok(Json(DiscussionSyncResult {
        request_id,
        document_id,
        knowledge_base_id: input.knowledge_base_id,
        version,
        source_post_count,
        source_updated_at: topic.updated_at,
        chunk_count,
    }))
}

#[utoipa::path(post,path="/repositories/{id}/discussions/{number}/to-issue",responses((status=200,body=DiscussionConverted),(status=403),(status=404),(status=409),(status=422)))]
async fn discussion_to_issue(
    mut a: Auth,
    Path((id, number)): Path<(Uuid, i32)>,
) -> Result<Json<DiscussionConverted>> {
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
    let topic = load_topic(&mut a.tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "讨论不存在"))?;
    if let Some(issue_id) = topic.issue_id {
        let issue_number: Option<i32> = sqlx::query_scalar(
            "SELECT number FROM issues WHERE tenant_id=current_tenant() AND id=$1",
        )
        .bind(issue_id)
        .fetch_optional(&mut *a.tx)
        .await?;
        if let Some(issue_number) = issue_number {
            let request_id = a
                .finish_id("repository.discussion.convert", issue_id)
                .await?;
            return Ok(Json(DiscussionConverted {
                request_id,
                issue_id,
                issue_number,
            }));
        }
    }
    let mut body = topic.body.clone();
    if let Some(post_id) = topic.accepted_post_id {
        let answer: Option<String> = sqlx::query_scalar(
            "SELECT body FROM discussion_posts
             WHERE tenant_id=current_tenant() AND topic_id=$1 AND id=$2",
        )
        .bind(topic.id)
        .bind(post_id)
        .fetch_optional(&mut *a.tx)
        .await?;
        if let Some(answer) = answer {
            body.push_str("\n\n采纳答案：\n");
            body.push_str(&answer);
        }
    }
    body.push_str(&format!("\n\n来自讨论 #{number}"));
    if body.chars().count() > 100_000 {
        return Err(field_error("body", "转换后的议题正文过长"));
    }
    let issue_number: i32 = sqlx::query_scalar(
        "SELECT COALESCE(max(number),0)+1 FROM issues
         WHERE tenant_id=current_tenant() AND repository_id=$1",
    )
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    let issue_id: Uuid = sqlx::query_scalar(
        "INSERT INTO issues(tenant_id,repository_id,number,title,body,kind,
           author_membership_id)
         VALUES(current_tenant(),$1,$2,$3,$4,'task',$5) RETURNING id",
    )
    .bind(id)
    .bind(issue_number)
    .bind(&topic.title)
    .bind(&body)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    sqlx::query(
        "UPDATE discussion_topics SET issue_id=$3,updated_at=now()
         WHERE id=$1 AND number=$2",
    )
    .bind(topic.id)
    .bind(topic.number)
    .bind(issue_id)
    .execute(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "discussion.converted",
        a.member,
        json!({"topic_id":topic.id,"number":number,"issue_id":issue_id,"issue_number":issue_number}),
    )
    .await?;
    let request_id = a
        .finish_id("repository.discussion.convert", issue_id)
        .await?;
    Ok(Json(DiscussionConverted {
        request_id,
        issue_id,
        issue_number,
    }))
}
