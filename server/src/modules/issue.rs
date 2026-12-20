use super::repository::{field_error, load_repo, repo_not_found};
use super::*;
use crate::git;
use axum::extract::Query;
use chrono::{DateTime, NaiveDate, Utc};
use utoipa::IntoParams;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(issues, issue_create))
        .routes(routes!(issue_get, issue_update))
        .routes(routes!(issue_close))
        .routes(routes!(issue_reopen))
        .routes(routes!(issue_comment_create))
        .routes(routes!(milestones, milestone_create))
        .routes(routes!(milestone_update))
        .routes(routes!(issue_templates, issue_template_create))
        .routes(routes!(issue_template_update, issue_template_delete))
}

fn validate_kind(kind: &str) -> Result<&str> {
    if matches!(kind, "bug" | "suggestion" | "task" | "other") {
        Ok(kind)
    } else {
        Err(field_error("kind", "议题类型只能是缺陷、建议、任务或其他"))
    }
}

pub(crate) fn normalize_labels(labels: Vec<String>) -> Result<Vec<String>> {
    if labels.len() > 20 {
        return Err(field_error("labels", "标签数量不能超过 20 个"));
    }
    let mut output = Vec::new();
    for label in labels {
        let label = label.trim();
        if label.is_empty()
            || label.chars().count() > 40
            || label.chars().any(|c| c.is_control() || c == ',')
        {
            return Err(field_error(
                "labels",
                "标签应为 1 到 40 个字符，不能包含控制字符或逗号",
            ));
        }
        if !output.iter().any(|item| item == label) {
            output.push(label.to_owned());
        }
    }
    Ok(output)
}

async fn resolve_member(tx: &mut Tx, value: Option<&str>, field: &str) -> Result<Option<Uuid>> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let id: Option<Uuid> = if let Ok(uuid) = Uuid::parse_str(value) {
        sqlx::query_scalar("SELECT id FROM memberships WHERE id=$1 AND active")
            .bind(uuid)
            .fetch_optional(&mut **tx)
            .await?
    } else {
        sqlx::query_scalar(
            "SELECT m.id FROM memberships m JOIN users u ON u.id=m.user_id
             WHERE u.username=$1 AND m.active",
        )
        .bind(value)
        .fetch_optional(&mut **tx)
        .await?
    };
    id.map(Some)
        .ok_or_else(|| field_error(field, "指定的成员不存在或已停用"))
}

async fn resolve_issue_id(tx: &mut Tx, repo_id: Uuid, number: i32) -> Result<Option<Uuid>> {
    sqlx::query_scalar(
        "SELECT id FROM issues
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND number=$2",
    )
    .bind(repo_id)
    .bind(number)
    .fetch_optional(&mut **tx)
    .await
    .map_err(Into::into)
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
struct IssueRow {
    id: Uuid,
    number: i32,
    title: String,
    body: String,
    kind: String,
    state: String,
    author_membership_id: Uuid,
    author_name: String,
    author_username: String,
    assignee_membership_id: Option<Uuid>,
    assignee_name: Option<String>,
    assignee_username: Option<String>,
    milestone_id: Option<Uuid>,
    milestone_title: Option<String>,
    labels: Vec<String>,
    parent_number: Option<i32>,
    source_path: String,
    source_line: Option<i32>,
    source_oid: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    closed_at: Option<DateTime<Utc>>,
    closed_by: Option<Uuid>,
    comment_count: i64,
}

async fn load_issue(tx: &mut Tx, repo_id: Uuid, number: i32) -> Result<Option<IssueRow>> {
    Ok(sqlx::query_as(
        "SELECT i.id,i.number,i.title,i.body,i.kind,i.state,i.author_membership_id,
           am.name author_name,au.username author_username,
           i.assignee_membership_id,asg.name assignee_name,asgu.username assignee_username,
           i.milestone_id,ms.title milestone_title,i.labels,
           (SELECT pi.number FROM issues pi WHERE pi.id=i.parent_issue_id) parent_number,
           i.source_path,i.source_line,i.source_oid,
           i.created_at,i.updated_at,i.closed_at,i.closed_by,
           (SELECT count(*) FROM issue_comments c
             WHERE c.tenant_id=i.tenant_id AND c.issue_id=i.id) comment_count
         FROM issues i
         JOIN memberships am ON am.id=i.author_membership_id
         JOIN users au ON au.id=am.user_id
         LEFT JOIN memberships asg ON asg.id=i.assignee_membership_id
         LEFT JOIN users asgu ON asgu.id=asg.user_id
         LEFT JOIN milestones ms ON ms.id=i.milestone_id
         WHERE i.tenant_id=current_tenant() AND i.repository_id=$1 AND i.number=$2",
    )
    .bind(repo_id)
    .bind(number)
    .fetch_optional(&mut **tx)
    .await?)
}

#[derive(Serialize, ToSchema, FromRow)]
struct IssueCommentView {
    id: Uuid,
    author_membership_id: Uuid,
    author_name: String,
    author_username: String,
    body: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
struct IssueSummary {
    id: Uuid,
    number: i32,
    title: String,
    kind: String,
    state: String,
    labels: Vec<String>,
    author: String,
    assignee: Option<String>,
    milestone: Option<String>,
    comment_count: i64,
    parent_number: Option<i32>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    closed_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema)]
struct IssueDetail {
    id: Uuid,
    number: i32,
    title: String,
    body: String,
    kind: String,
    state: String,
    labels: Vec<String>,
    author_membership_id: Uuid,
    author_name: String,
    author_username: String,
    assignee_membership_id: Option<Uuid>,
    assignee_name: Option<String>,
    assignee_username: Option<String>,
    milestone_id: Option<Uuid>,
    milestone_title: Option<String>,
    parent_number: Option<i32>,
    source_path: String,
    source_line: Option<i32>,
    source_oid: String,
    comment_count: i64,
    blocked_by: Vec<i32>,
    blocking: Vec<i32>,
    subtasks: Vec<i32>,
    comments: Vec<IssueCommentView>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    closed_at: Option<DateTime<Utc>>,
    closed_by: Option<Uuid>,
}

fn summary(row: &IssueRow) -> IssueSummary {
    IssueSummary {
        id: row.id,
        number: row.number,
        title: row.title.clone(),
        kind: row.kind.clone(),
        state: row.state.clone(),
        labels: row.labels.clone(),
        author: row.author_name.clone(),
        assignee: row
            .assignee_name
            .clone()
            .or_else(|| row.assignee_username.clone()),
        milestone: row.milestone_title.clone(),
        comment_count: row.comment_count,
        parent_number: row.parent_number,
        created_at: row.created_at,
        updated_at: row.updated_at,
        closed_at: row.closed_at,
    }
}

async fn detail(tx: &mut Tx, row: IssueRow) -> Result<IssueDetail> {
    let comments: Vec<IssueCommentView> = sqlx::query_as(
        "SELECT c.id,c.author_membership_id,m.name author_name,u.username author_username,
           c.body,c.created_at,c.updated_at
         FROM issue_comments c JOIN memberships m ON m.id=c.author_membership_id
         JOIN users u ON u.id=m.user_id
         WHERE c.tenant_id=current_tenant() AND c.issue_id=$1
         ORDER BY c.created_at,c.id",
    )
    .bind(row.id)
    .fetch_all(&mut **tx)
    .await?;
    let blocked_by: Vec<i32> = sqlx::query_scalar(
        "SELECT i.number FROM issue_dependencies d JOIN issues i ON i.id=d.blocked_by_issue_id
         WHERE d.tenant_id=current_tenant() AND d.issue_id=$1 ORDER BY i.number",
    )
    .bind(row.id)
    .fetch_all(&mut **tx)
    .await?;
    let blocking: Vec<i32> = sqlx::query_scalar(
        "SELECT i.number FROM issue_dependencies d JOIN issues i ON i.id=d.issue_id
         WHERE d.tenant_id=current_tenant() AND d.blocked_by_issue_id=$1 ORDER BY i.number",
    )
    .bind(row.id)
    .fetch_all(&mut **tx)
    .await?;
    let subtasks: Vec<i32> = sqlx::query_scalar(
        "SELECT number FROM issues
         WHERE tenant_id=current_tenant() AND parent_issue_id=$1
         ORDER BY number",
    )
    .bind(row.id)
    .fetch_all(&mut **tx)
    .await?;
    Ok(IssueDetail {
        id: row.id,
        number: row.number,
        title: row.title,
        body: row.body,
        kind: row.kind,
        state: row.state,
        labels: row.labels,
        author_membership_id: row.author_membership_id,
        author_name: row.author_name,
        author_username: row.author_username,
        assignee_membership_id: row.assignee_membership_id,
        assignee_name: row.assignee_name,
        assignee_username: row.assignee_username,
        milestone_id: row.milestone_id,
        milestone_title: row.milestone_title,
        parent_number: row.parent_number,
        source_path: row.source_path,
        source_line: row.source_line,
        source_oid: row.source_oid,
        comment_count: row.comment_count,
        blocked_by,
        blocking,
        subtasks,
        comments,
        created_at: row.created_at,
        updated_at: row.updated_at,
        closed_at: row.closed_at,
        closed_by: row.closed_by,
    })
}

#[derive(Deserialize, IntoParams)]
struct IssueFilters {
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    assignee: Option<String>,
    #[serde(default)]
    milestone_id: Option<Uuid>,
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

#[utoipa::path(get,path="/repositories/{id}/issues",params(IssueFilters),responses((status=200,body=[IssueSummary]),(status=403),(status=404)))]
async fn issues(
    a: Auth,
    Path(id): Path<Uuid>,
    Query(filters): Query<IssueFilters>,
) -> Result<Json<Vec<IssueSummary>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let state = filters
        .state
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty());
    if let Some(state) = state
        && !matches!(state, "open" | "closed" | "all")
    {
        return Err(field_error("state", "状态筛选只能是开放、已关闭或全部"));
    }
    let state = state.filter(|value| *value != "all");
    let q = filters
        .q
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let limit = filters.limit.unwrap_or(100).clamp(1, 500);
    let rows: Vec<IssueRow> = sqlx::query_as(
        "SELECT i.id,i.number,i.title,i.body,i.kind,i.state,i.author_membership_id,
           am.name author_name,au.username author_username,
           i.assignee_membership_id,asg.name assignee_name,asgu.username assignee_username,
           i.milestone_id,ms.title milestone_title,i.labels,
           (SELECT pi.number FROM issues pi WHERE pi.id=i.parent_issue_id) parent_number,
           i.source_path,i.source_line,i.source_oid,
           i.created_at,i.updated_at,i.closed_at,i.closed_by,
           (SELECT count(*) FROM issue_comments c
             WHERE c.tenant_id=i.tenant_id AND c.issue_id=i.id) comment_count
         FROM issues i
         JOIN memberships am ON am.id=i.author_membership_id
         JOIN users au ON au.id=am.user_id
         LEFT JOIN memberships asg ON asg.id=i.assignee_membership_id
         LEFT JOIN users asgu ON asgu.id=asg.user_id
         LEFT JOIN milestones ms ON ms.id=i.milestone_id
         WHERE i.tenant_id=current_tenant() AND i.repository_id=$1
           AND ($2::text IS NULL OR i.state=$2)
           AND ($3::text IS NULL OR i.kind=$3)
           AND ($4::text IS NULL OR $4 = ANY(i.labels))
           AND ($5::text IS NULL OR asgu.username=$5 OR asg.name=$5)
           AND ($6::uuid IS NULL OR i.milestone_id=$6)
           AND ($7::text IS NULL OR i.title ILIKE '%'||$7||'%' OR i.body ILIKE '%'||$7||'%')
         ORDER BY CASE WHEN i.state='open' THEN 0 ELSE 1 END, i.updated_at DESC, i.number DESC
         LIMIT $8",
    )
    .bind(id)
    .bind(state)
    .bind(filters.kind.as_deref())
    .bind(filters.label.as_deref())
    .bind(filters.assignee.as_deref())
    .bind(filters.milestone_id)
    .bind(q)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows.iter().map(summary).collect()))
}

#[derive(Deserialize, ToSchema)]
struct IssueInput {
    title: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    labels: Option<Vec<String>>,
    #[serde(default)]
    assignee: Option<String>,
    #[serde(default)]
    milestone_id: Option<String>,
    #[serde(default)]
    parent_number: Option<i32>,
    #[serde(default)]
    blocked_by: Option<Vec<i32>>,
    #[serde(default)]
    source_path: Option<String>,
    #[serde(default)]
    source_line: Option<i32>,
    #[serde(default)]
    source_oid: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct IssueCreated {
    request_id: Uuid,
    issue_id: Uuid,
    number: i32,
}

fn valid_source(path: &str, line: Option<i32>, oid: &str) -> Result<()> {
    if path.chars().count() > 500 || path.chars().any(char::is_control) {
        return Err(field_error("source_path", "来源文件路径不合法"));
    }
    if line.is_some_and(|line| line <= 0) {
        return Err(field_error("source_line", "来源行号必须大于 0"));
    }
    if line.is_some() && path.trim().is_empty() {
        return Err(field_error("source_path", "指定来源行号时必须填写来源文件"));
    }
    if !oid.is_empty() && !git::valid_oid(oid) {
        return Err(field_error("source_oid", "来源提交标识不合法"));
    }
    Ok(())
}

async fn resolve_milestone(
    tx: &mut Tx,
    repo_id: Uuid,
    value: Option<&str>,
) -> Result<Option<Uuid>> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let id = Uuid::parse_str(value).map_err(|_| field_error("milestone_id", "里程碑不存在"))?;
    let exists: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM milestones
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(repo_id)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    exists
        .map(Some)
        .ok_or_else(|| field_error("milestone_id", "里程碑不存在"))
}

async fn parent_creates_cycle(tx: &mut Tx, issue_id: Uuid, parent_id: Uuid) -> Result<bool> {
    let result: bool = sqlx::query_scalar(
        "WITH RECURSIVE chain(id,parent) AS (
           SELECT id,parent_issue_id FROM issues WHERE id=$1 AND tenant_id=current_tenant()
           UNION ALL
           SELECT i.id,i.parent_issue_id FROM issues i JOIN chain c ON i.id=c.parent
           WHERE i.tenant_id=current_tenant()
         ) SELECT EXISTS(SELECT 1 FROM chain WHERE id=$2)",
    )
    .bind(parent_id)
    .bind(issue_id)
    .fetch_one(&mut **tx)
    .await?;
    Ok(result)
}

#[utoipa::path(post,path="/repositories/{id}/issues",request_body=IssueInput,responses((status=200,body=IssueCreated),(status=403),(status=404),(status=422)))]
async fn issue_create(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<IssueInput>,
) -> Result<Json<IssueCreated>> {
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
        return Err(field_error("title", "议题标题应为 1 到 200 个字符"));
    }
    let body = input.body.unwrap_or_default();
    if body.chars().count() > 100_000 {
        return Err(field_error("body", "议题正文过长"));
    }
    let kind = validate_kind(input.kind.as_deref().unwrap_or("task"))?;
    let labels = normalize_labels(input.labels.unwrap_or_default())?;
    let assignee = resolve_member(&mut a.tx, input.assignee.as_deref(), "assignee").await?;
    let milestone = resolve_milestone(&mut a.tx, id, input.milestone_id.as_deref()).await?;
    let source_path = input.source_path.unwrap_or_default().trim().to_owned();
    let source_oid = input.source_oid.unwrap_or_default().trim().to_owned();
    valid_source(&source_path, input.source_line, &source_oid)?;
    let parent_id = match input.parent_number {
        Some(number) => Some(
            resolve_issue_id(&mut a.tx, id, number)
                .await?
                .ok_or_else(|| field_error("parent_number", "父议题不存在"))?,
        ),
        None => None,
    };
    let number: i32 = sqlx::query_scalar(
        "SELECT COALESCE(max(number),0)+1 FROM issues
         WHERE tenant_id=current_tenant() AND repository_id=$1",
    )
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    let issue_id: Uuid = sqlx::query_scalar(
        "INSERT INTO issues(tenant_id,repository_id,number,title,body,kind,
           author_membership_id,assignee_membership_id,milestone_id,labels,parent_issue_id,
           source_path,source_line,source_oid)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)
         RETURNING id",
    )
    .bind(id)
    .bind(number)
    .bind(title)
    .bind(&body)
    .bind(kind)
    .bind(a.member)
    .bind(assignee)
    .bind(milestone)
    .bind(&labels)
    .bind(parent_id)
    .bind(&source_path)
    .bind(input.source_line)
    .bind(&source_oid)
    .fetch_one(&mut *a.tx)
    .await?;
    if let Some(numbers) = input.blocked_by {
        for blocked_by in numbers {
            if blocked_by == number {
                return Err(field_error("blocked_by", "议题不能依赖自身"));
            }
            let dependency = resolve_issue_id(&mut a.tx, id, blocked_by)
                .await?
                .ok_or_else(|| field_error("blocked_by", "被依赖的议题不存在"))?;
            sqlx::query(
                "INSERT INTO issue_dependencies(tenant_id,repository_id,issue_id,blocked_by_issue_id)
                 VALUES(current_tenant(),$1,$2,$3) ON CONFLICT DO NOTHING",
            )
            .bind(id)
            .bind(issue_id)
            .bind(dependency)
            .execute(&mut *a.tx)
            .await?;
        }
    }
    crate::modules::notification::notify_mentions(
        &mut a.tx,
        id,
        a.member,
        a.admin,
        &body,
        json!({"issue_id":issue_id,"number":number}),
    )
    .await?;
    record_event(
        &mut a.tx,
        id,
        "issue.created",
        a.member,
        json!({"issue_id":issue_id,"number":number,"title":title,"kind":kind}),
    )
    .await?;
    let request_id = a
        .finish_id("repository.issue.create", format!("{id}#{number}"))
        .await?;
    Ok(Json(IssueCreated {
        request_id,
        issue_id,
        number,
    }))
}

#[utoipa::path(get,path="/repositories/{id}/issues/{number}",responses((status=200,body=IssueDetail),(status=403),(status=404)))]
async fn issue_get(
    mut a: Auth,
    Path((id, number)): Path<(Uuid, i32)>,
) -> Result<Json<IssueDetail>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let row = load_issue(&mut a.tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "议题不存在"))?;
    Ok(Json(detail(&mut a.tx, row).await?))
}

#[derive(Deserialize, ToSchema)]
struct IssueUpdate {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    labels: Option<Vec<String>>,
    #[serde(default)]
    assignee: Option<String>,
    #[serde(default)]
    milestone_id: Option<String>,
    #[serde(default)]
    parent_number: Option<String>,
    #[serde(default)]
    blocked_by: Option<Vec<i32>>,
}

#[utoipa::path(patch,path="/repositories/{id}/issues/{number}",request_body=IssueUpdate,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn issue_update(
    mut a: Auth,
    Path((id, number)): Path<(Uuid, i32)>,
    Json(input): Json<IssueUpdate>,
) -> Result<Json<Change>> {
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
    let current = load_issue(&mut a.tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "议题不存在"))?;
    let title = match input.title {
        Some(value) => {
            let value = value.trim();
            if value.is_empty() || value.chars().count() > 200 {
                return Err(field_error("title", "议题标题应为 1 到 200 个字符"));
            }
            value.to_owned()
        }
        None => current.title.clone(),
    };
    let body = match input.body {
        Some(value) => {
            if value.chars().count() > 100_000 {
                return Err(field_error("body", "议题正文过长"));
            }
            value
        }
        None => current.body.clone(),
    };
    let kind = match input.kind.as_deref() {
        Some(value) => validate_kind(value.trim())?.to_owned(),
        None => current.kind.clone(),
    };
    let state = match input.state.as_deref() {
        Some(value) => {
            let value = value.trim();
            if !matches!(value, "open" | "closed") {
                return Err(field_error("state", "议题状态只能是开放或已关闭"));
            }
            value.to_owned()
        }
        None => current.state.clone(),
    };
    let labels = match input.labels {
        Some(values) => normalize_labels(values)?,
        None => current.labels.clone(),
    };
    let assignee = match input.assignee.as_deref() {
        Some(value) if value.trim().is_empty() => None,
        Some(value) => resolve_member(&mut a.tx, Some(value), "assignee").await?,
        None => current.assignee_membership_id,
    };
    let milestone = match input.milestone_id.as_deref() {
        Some(value) => resolve_milestone(&mut a.tx, id, Some(value)).await?,
        None => current.milestone_id,
    };
    let parent_id = match input.parent_number.as_deref().map(str::trim) {
        Some("") => None,
        Some(value) => {
            let parent_number: i32 = value
                .parse()
                .map_err(|_| field_error("parent_number", "父议题不存在"))?;
            let parent = resolve_issue_id(&mut a.tx, id, parent_number)
                .await?
                .ok_or_else(|| field_error("parent_number", "父议题不存在"))?;
            if parent == current.id {
                return Err(field_error("parent_number", "议题不能以自身为父议题"));
            }
            if parent_creates_cycle(&mut a.tx, current.id, parent).await? {
                return Err(field_error("parent_number", "父子议题不能形成循环"));
            }
            Some(parent)
        }
        None => {
            let parent: Option<Uuid> = sqlx::query_scalar(
                "SELECT parent_issue_id FROM issues
                 WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
            )
            .bind(id)
            .bind(current.id)
            .fetch_one(&mut *a.tx)
            .await?;
            parent
        }
    };
    let closed_at = if state == current.state {
        current.closed_at
    } else if state == "closed" {
        Some(Utc::now())
    } else {
        None
    };
    let closed_by = if state == current.state {
        current.closed_by
    } else if state == "closed" {
        Some(a.member)
    } else {
        None
    };
    sqlx::query(
        "UPDATE issues SET title=$3,body=$4,kind=$5,state=$6,labels=$7,
           assignee_membership_id=$8,milestone_id=$9,parent_issue_id=$10,
           closed_at=$11,closed_by=$12,updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND number=$2",
    )
    .bind(id)
    .bind(number)
    .bind(&title)
    .bind(&body)
    .bind(&kind)
    .bind(&state)
    .bind(&labels)
    .bind(assignee)
    .bind(milestone)
    .bind(parent_id)
    .bind(closed_at)
    .bind(closed_by)
    .execute(&mut *a.tx)
    .await?;
    if let Some(numbers) = input.blocked_by {
        let mut dependencies = Vec::new();
        for blocked_by in numbers {
            if blocked_by == number {
                return Err(field_error("blocked_by", "议题不能依赖自身"));
            }
            let dependency = resolve_issue_id(&mut a.tx, id, blocked_by)
                .await?
                .ok_or_else(|| field_error("blocked_by", "被依赖的议题不存在"))?;
            dependencies.push(dependency);
        }
        sqlx::query(
            "DELETE FROM issue_dependencies
             WHERE tenant_id=current_tenant() AND issue_id=$1",
        )
        .bind(current.id)
        .execute(&mut *a.tx)
        .await?;
        for dependency in dependencies {
            sqlx::query(
                "INSERT INTO issue_dependencies(tenant_id,repository_id,issue_id,blocked_by_issue_id)
                 VALUES(current_tenant(),$1,$2,$3) ON CONFLICT DO NOTHING",
            )
            .bind(id)
            .bind(current.id)
            .bind(dependency)
            .execute(&mut *a.tx)
            .await?;
        }
    }
    if state != current.state {
        record_event(
            &mut a.tx,
            id,
            if state == "closed" {
                "issue.closed"
            } else {
                "issue.reopened"
            },
            a.member,
            json!({"issue_id":current.id,"number":number}),
        )
        .await?;
    }
    a.finish("repository.issue.update", format!("{id}#{number}"))
        .await
}

#[utoipa::path(post,path="/repositories/{id}/issues/{number}/close",responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn issue_close(mut a: Auth, Path((id, number)): Path<(Uuid, i32)>) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("collaborator")?;
    let current = load_issue(&mut a.tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "议题不存在"))?;
    if current.state == "closed" {
        return Err(Error::new(StatusCode::CONFLICT, "conflict", "议题已关闭"));
    }
    sqlx::query(
        "UPDATE issues SET state='closed',closed_at=now(),closed_by=$3,updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND number=$2",
    )
    .bind(id)
    .bind(number)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "issue.closed",
        a.member,
        json!({"issue_id":current.id,"number":number}),
    )
    .await?;
    a.finish("repository.issue.close", format!("{id}#{number}"))
        .await
}

#[utoipa::path(post,path="/repositories/{id}/issues/{number}/reopen",responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn issue_reopen(mut a: Auth, Path((id, number)): Path<(Uuid, i32)>) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("collaborator")?;
    let current = load_issue(&mut a.tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "议题不存在"))?;
    if current.state == "open" {
        return Err(Error::new(StatusCode::CONFLICT, "conflict", "议题已开放"));
    }
    sqlx::query(
        "UPDATE issues SET state='open',closed_at=NULL,closed_by=NULL,updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND number=$2",
    )
    .bind(id)
    .bind(number)
    .execute(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "issue.reopened",
        a.member,
        json!({"issue_id":current.id,"number":number}),
    )
    .await?;
    a.finish("repository.issue.reopen", format!("{id}#{number}"))
        .await
}

#[derive(Deserialize, ToSchema)]
struct IssueCommentInput {
    body: String,
}

#[derive(Serialize, ToSchema)]
struct IssueCommentCreated {
    request_id: Uuid,
    comment_id: Uuid,
}

#[utoipa::path(post,path="/repositories/{id}/issues/{number}/comments",request_body=IssueCommentInput,responses((status=200,body=IssueCommentCreated),(status=403),(status=404),(status=422)))]
async fn issue_comment_create(
    mut a: Auth,
    Path((id, number)): Path<(Uuid, i32)>,
    Json(input): Json<IssueCommentInput>,
) -> Result<Json<IssueCommentCreated>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("collaborator")?;
    let issue = load_issue(&mut a.tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "议题不存在"))?;
    let body = input.body.trim();
    if body.is_empty() || body.chars().count() > 100_000 {
        return Err(field_error("body", "评论内容应为 1 到 100000 个字符"));
    }
    let comment_id: Uuid = sqlx::query_scalar(
        "INSERT INTO issue_comments(tenant_id,repository_id,issue_id,author_membership_id,body)
         VALUES(current_tenant(),$1,$2,$3,$4) RETURNING id",
    )
    .bind(id)
    .bind(issue.id)
    .bind(a.member)
    .bind(body)
    .fetch_one(&mut *a.tx)
    .await?;
    sqlx::query("UPDATE issues SET updated_at=now() WHERE id=$1")
        .bind(issue.id)
        .execute(&mut *a.tx)
        .await?;
    crate::modules::notification::notify_mentions(
        &mut a.tx,
        id,
        a.member,
        a.admin,
        body,
        json!({"issue_id":issue.id,"number":number,"comment_id":comment_id}),
    )
    .await?;
    let request_id = a
        .finish_id("repository.issue.comment", format!("{id}#{number}"))
        .await?;
    Ok(Json(IssueCommentCreated {
        request_id,
        comment_id,
    }))
}

#[derive(Serialize, ToSchema, FromRow)]
struct MilestoneView {
    id: Uuid,
    title: String,
    description: String,
    due_on: Option<String>,
    state: String,
    open_issues: i64,
    closed_issues: i64,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/repositories/{id}/milestones",responses((status=200,body=[MilestoneView]),(status=403),(status=404)))]
async fn milestones(a: Auth, Path(id): Path<Uuid>) -> Result<Json<Vec<MilestoneView>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let rows: Vec<MilestoneView> = sqlx::query_as(
        "SELECT m.id,m.title,m.description,m.due_on::text due_on,m.state,
           (SELECT count(*) FROM issues i WHERE i.milestone_id=m.id AND i.state='open') open_issues,
           (SELECT count(*) FROM issues i WHERE i.milestone_id=m.id AND i.state='closed') closed_issues,
           m.created_at,m.updated_at
         FROM milestones m
         WHERE m.tenant_id=current_tenant() AND m.repository_id=$1
         ORDER BY CASE WHEN m.state='open' THEN 0 ELSE 1 END,m.due_on NULLS LAST,m.title",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows))
}

#[derive(Serialize, ToSchema, FromRow)]
struct IssueTemplateView {
    id: Uuid,
    name: String,
    kind: String,
    title: String,
    body: String,
    labels: Vec<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Deserialize, ToSchema)]
struct IssueTemplateInput {
    name: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    labels: Option<Vec<String>>,
}

#[derive(Deserialize, ToSchema)]
struct IssueTemplateUpdate {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    labels: Option<Vec<String>>,
}

fn template_name(value: &str) -> Result<String> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 80 || value.chars().any(char::is_control) {
        return Err(field_error("name", "模板名称应为 1 到 80 个字符"));
    }
    Ok(value.to_owned())
}

#[utoipa::path(get,path="/repositories/{id}/issue-templates",responses((status=200,body=Vec<IssueTemplateView>),(status=403),(status=404)))]
async fn issue_templates(a: Auth, Path(id): Path<Uuid>) -> Result<Json<Vec<IssueTemplateView>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let rows: Vec<IssueTemplateView> = sqlx::query_as(
        "SELECT id,name,kind,title,body,labels,created_at,updated_at
         FROM issue_templates
         WHERE tenant_id=current_tenant() AND repository_id=$1
         ORDER BY name,id",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows))
}

#[utoipa::path(post,path="/repositories/{id}/issue-templates",request_body=IssueTemplateInput,responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn issue_template_create(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<IssueTemplateInput>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let name = template_name(&input.name)?;
    let kind = validate_kind(input.kind.as_deref().unwrap_or("task"))?.to_owned();
    let title = input.title.unwrap_or_default();
    let body = input.body.unwrap_or_default();
    if title.chars().count() > 200 || body.chars().count() > 20_000 {
        return Err(field_error("body", "模板标题或正文过长"));
    }
    let labels = normalize_labels(input.labels.unwrap_or_default())?;
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM issue_templates
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND name=$2",
    )
    .bind(id)
    .bind(&name)
    .fetch_optional(&mut *a.tx)
    .await?;
    if existing.is_some() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "议题模板名称已存在",
        ));
    }
    let template_id: Uuid = sqlx::query_scalar(
        "INSERT INTO issue_templates(tenant_id,repository_id,name,kind,title,body,labels,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7) RETURNING id",
    )
    .bind(id)
    .bind(&name)
    .bind(&kind)
    .bind(&title)
    .bind(&body)
    .bind(&labels)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "issue_template.created",
        a.member,
        json!({"template_id":template_id,"name":name,"kind":kind}),
    )
    .await?;
    a.finish("repository.issue_template.create", template_id)
        .await
}

#[utoipa::path(patch,path="/repositories/{id}/issue-templates/{template_id}",request_body=IssueTemplateUpdate,responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn issue_template_update(
    mut a: Auth,
    Path((id, template_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<IssueTemplateUpdate>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let row: Option<(String, String, String, String, Vec<String>)> = sqlx::query_as(
        "SELECT name,kind,title,body,labels FROM issue_templates
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(template_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((current_name, current_kind, current_title, current_body, current_labels)) = row
    else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "议题模板不存在",
        ));
    };
    let name = match input.name {
        Some(value) => template_name(&value)?,
        None => current_name,
    };
    let kind = match input.kind {
        Some(value) => validate_kind(value.trim())?.to_owned(),
        None => current_kind,
    };
    let title = input.title.unwrap_or(current_title);
    let body = input.body.unwrap_or(current_body);
    if title.chars().count() > 200 || body.chars().count() > 20_000 {
        return Err(field_error("body", "模板标题或正文过长"));
    }
    let labels = match input.labels {
        Some(values) => normalize_labels(values)?,
        None => current_labels,
    };
    let duplicate: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM issue_templates
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND name=$2 AND id<>$3",
    )
    .bind(id)
    .bind(&name)
    .bind(template_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    if duplicate.is_some() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "议题模板名称已存在",
        ));
    }
    sqlx::query(
        "UPDATE issue_templates SET name=$3,kind=$4,title=$5,body=$6,labels=$7,updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(template_id)
    .bind(&name)
    .bind(&kind)
    .bind(&title)
    .bind(&body)
    .bind(&labels)
    .execute(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "issue_template.updated",
        a.member,
        json!({"template_id":template_id,"name":name,"kind":kind}),
    )
    .await?;
    a.finish("repository.issue_template.update", template_id)
        .await
}

#[utoipa::path(delete,path="/repositories/{id}/issue-templates/{template_id}",responses((status=200,body=Change),(status=403),(status=404)))]
async fn issue_template_delete(
    mut a: Auth,
    Path((id, template_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let deleted = sqlx::query(
        "DELETE FROM issue_templates
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(template_id)
    .execute(&mut *a.tx)
    .await?
    .rows_affected();
    if deleted == 0 {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "议题模板不存在",
        ));
    }
    record_event(
        &mut a.tx,
        id,
        "issue_template.deleted",
        a.member,
        json!({"template_id":template_id}),
    )
    .await?;
    a.finish("repository.issue_template.delete", template_id)
        .await
}

#[derive(Deserialize, ToSchema)]
struct MilestoneInput {
    title: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    due_on: Option<String>,
}

fn parse_due(value: Option<&str>) -> Result<Option<NaiveDate>> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .map(Some)
        .map_err(|_| field_error("due_on", "到期日期格式应为 YYYY-MM-DD"))
}

#[derive(Serialize, ToSchema)]
struct MilestoneCreated {
    request_id: Uuid,
    milestone_id: Uuid,
}

#[utoipa::path(post,path="/repositories/{id}/milestones",request_body=MilestoneInput,responses((status=200,body=MilestoneCreated),(status=403),(status=404),(status=422)))]
async fn milestone_create(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<MilestoneInput>,
) -> Result<Json<MilestoneCreated>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let title = input.title.trim();
    if title.is_empty() || title.chars().count() > 100 {
        return Err(field_error("title", "里程碑标题应为 1 到 100 个字符"));
    }
    let due_on = parse_due(input.due_on.as_deref())?;
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM milestones
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND title=$2",
    )
    .bind(id)
    .bind(title)
    .fetch_optional(&mut *a.tx)
    .await?;
    if existing.is_some() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "里程碑标题已存在",
        ));
    }
    let milestone_id: Uuid = sqlx::query_scalar(
        "INSERT INTO milestones(tenant_id,repository_id,title,description,due_on,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5) RETURNING id",
    )
    .bind(id)
    .bind(title)
    .bind(input.description.unwrap_or_default().trim())
    .bind(due_on)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    let request_id = a
        .finish_id("repository.milestone.create", milestone_id)
        .await?;
    Ok(Json(MilestoneCreated {
        request_id,
        milestone_id,
    }))
}

#[derive(Deserialize, ToSchema)]
struct MilestoneUpdate {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    due_on: Option<String>,
    #[serde(default)]
    state: Option<String>,
}

#[utoipa::path(patch,path="/repositories/{id}/milestones/{milestone_id}",request_body=MilestoneUpdate,responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn milestone_update(
    mut a: Auth,
    Path((id, milestone_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<MilestoneUpdate>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let current: Option<(String, String, Option<String>, String)> = sqlx::query_as(
        "SELECT title,description,due_on::text,state FROM milestones
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(milestone_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((current_title, current_description, current_due, current_state)) = current else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "里程碑不存在",
        ));
    };
    let title = match input.title {
        Some(value) => {
            let value = value.trim();
            if value.is_empty() || value.chars().count() > 100 {
                return Err(field_error("title", "里程碑标题应为 1 到 100 个字符"));
            }
            value.to_owned()
        }
        None => current_title,
    };
    let description = input.description.unwrap_or(current_description);
    let due_on = match input.due_on {
        Some(value) => parse_due(Some(&value))?.map(|date| date.format("%Y-%m-%d").to_string()),
        None => current_due,
    };
    let state = match input.state.as_deref() {
        Some(value) if matches!(value.trim(), "open" | "closed") => value.trim().to_owned(),
        Some(_) => return Err(field_error("state", "里程碑状态只能是开放或已关闭")),
        None => current_state,
    };
    let duplicate: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM milestones
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND title=$2 AND id<>$3",
    )
    .bind(id)
    .bind(&title)
    .bind(milestone_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    if duplicate.is_some() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "里程碑标题已存在",
        ));
    }
    let due_date = due_on
        .as_deref()
        .map(|value| NaiveDate::parse_from_str(value, "%Y-%m-%d"))
        .transpose()
        .map_err(|_| field_error("due_on", "到期日期格式应为 YYYY-MM-DD"))?;
    sqlx::query(
        "UPDATE milestones SET title=$3,description=$4,due_on=$5,state=$6,updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(milestone_id)
    .bind(&title)
    .bind(&description)
    .bind(due_date)
    .bind(&state)
    .execute(&mut *a.tx)
    .await?;
    a.finish("repository.milestone.update", milestone_id).await
}
