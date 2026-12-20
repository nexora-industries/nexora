use super::repository::{RepoAccess, field_error, load_repo, repo_not_found};
use super::*;
use crate::git;
use axum::extract::{Query, State};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use utoipa::IntoParams;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(project_repositories, project_repository_link))
        .routes(routes!(project_repository_confirm))
        .routes(routes!(project_repository_unlink))
        .routes(routes!(repository_projects, repository_project_link))
        .routes(routes!(record_code_links, record_code_link_create))
        .routes(routes!(record_code_link_delete))
        .routes(routes!(record_code_evidence))
        .routes(routes!(issue_record_preview))
        .routes(routes!(issue_record_link, issue_record_convert))
        .routes(routes!(project_code_overview))
}

#[derive(Clone)]
struct ProjectContext {
    archived: bool,
    role: String,
}

async fn project_context(
    tx: &mut Tx,
    project_id: Uuid,
    member: Uuid,
    admin: bool,
) -> Result<Option<ProjectContext>> {
    let row: Option<(bool, Option<String>)> = sqlx::query_as(
        "SELECT p.archived,COALESCE(pm.role,CASE WHEN $3 THEN 'owner' END)
         FROM projects p
         LEFT JOIN project_members pm ON pm.tenant_id=p.tenant_id
           AND pm.project_id=p.id AND pm.membership_id=$2
         WHERE p.tenant_id=current_tenant() AND p.id=$1",
    )
    .bind(project_id)
    .bind(member)
    .bind(admin)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.and_then(|(archived, role)| role.map(|role| ProjectContext { archived, role })))
}

async fn project_exists(tx: &mut Tx, project_id: Uuid) -> Result<Option<(String, bool)>> {
    Ok(sqlx::query_as(
        "SELECT name,archived FROM projects
         WHERE tenant_id=current_tenant() AND id=$1",
    )
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?)
}

fn repo_rank(access: &RepoAccess) -> u8 {
    access.role.as_deref().map(git::role_rank).unwrap_or(0)
}

fn is_repo_admin(access: &RepoAccess) -> bool {
    access.row.admin_override || repo_rank(access) >= git::role_rank("admin")
}

fn project_owner(ctx: &ProjectContext) -> bool {
    ctx.role == "owner"
}

fn project_editor(ctx: &ProjectContext) -> bool {
    matches!(ctx.role.as_str(), "owner" | "editor")
}

#[derive(FromRow)]
struct LinkRow {
    status: String,
    project_confirmed_by: Option<Uuid>,
    repo_confirmed_by: Option<Uuid>,
    is_default: bool,
    target_branch: String,
    require_hosted_evidence: bool,
}

async fn load_link(tx: &mut Tx, project_id: Uuid, repository_id: Uuid) -> Result<Option<LinkRow>> {
    Ok(sqlx::query_as(
        "SELECT status,project_confirmed_by,repo_confirmed_by,is_default,
           target_branch,require_hosted_evidence
         FROM project_repositories
         WHERE tenant_id=current_tenant() AND project_id=$1 AND repository_id=$2",
    )
    .bind(project_id)
    .bind(repository_id)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn clear_default(tx: &mut Tx, project_id: Uuid, repository_id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE project_repositories SET is_default=false,updated_at=now()
         WHERE tenant_id=current_tenant() AND project_id=$1 AND repository_id<>$2",
    )
    .bind(project_id)
    .bind(repository_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn link_status(project_confirmed: Option<Uuid>, repo_confirmed: Option<Uuid>) -> &'static str {
    if project_confirmed.is_some() && repo_confirmed.is_some() {
        "active"
    } else if project_confirmed.is_some() {
        "pending_repository"
    } else {
        "pending_project"
    }
}

#[derive(Deserialize, ToSchema)]
struct ProjectRepositoryInput {
    repository_id: Uuid,
    #[serde(default)]
    target_branch: Option<String>,
    #[serde(default)]
    is_default: Option<bool>,
    #[serde(default)]
    require_hosted_evidence: Option<bool>,
}

#[derive(Serialize, ToSchema)]
struct ProjectRepositoryMutation {
    request_id: Uuid,
    project_id: Uuid,
    repository_id: Uuid,
    status: String,
}

#[utoipa::path(get,path="/projects/{id}/repositories",responses((status=200,body=[ProjectRepositoryView]),(status=403),(status=404)))]
async fn project_repositories(
    a: Auth,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<ProjectRepositoryView>>> {
    let mut tx = a.tx;
    let ctx = project_context(&mut tx, id, a.member, a.admin)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let rows: Vec<ProjectRepositoryView> = sqlx::query_as(
        "SELECT pr.project_id,pr.repository_id,
           r.namespace||'/'||r.path repository_full_name,r.visibility repository_visibility,
           r.archived repository_archived,r.default_branch repository_default_branch,
           pr.target_branch,pr.is_default,pr.require_hosted_evidence,pr.status,
           pr.project_confirmed_by,pr.repo_confirmed_by,pr.created_by,
           pr.created_at,pr.updated_at
         FROM project_repositories pr
         JOIN repositories r ON r.tenant_id=pr.tenant_id AND r.id=pr.repository_id
         WHERE pr.tenant_id=current_tenant() AND pr.project_id=$1
         ORDER BY pr.is_default DESC,r.namespace,r.path",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let _ = ctx;
    Ok(Json(rows))
}

#[derive(Serialize, ToSchema, FromRow)]
struct ProjectRepositoryView {
    project_id: Uuid,
    repository_id: Uuid,
    repository_full_name: String,
    repository_visibility: String,
    repository_archived: bool,
    repository_default_branch: String,
    target_branch: String,
    is_default: bool,
    require_hosted_evidence: bool,
    status: String,
    project_confirmed_by: Option<Uuid>,
    repo_confirmed_by: Option<Uuid>,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[utoipa::path(post,path="/projects/{id}/repositories",request_body=ProjectRepositoryInput,responses((status=200,body=ProjectRepositoryMutation),(status=403),(status=404),(status=409),(status=422)))]
async fn project_repository_link(
    mut a: Auth,
    State(app): State<App>,
    Path(project_id): Path<Uuid>,
    Json(input): Json<ProjectRepositoryInput>,
) -> Result<Json<ProjectRepositoryMutation>> {
    let ctx = project_context(&mut a.tx, project_id, a.member, a.admin)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    if !project_owner(&ctx) {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "只有项目负责人可以发起代码库关联",
        ));
    }
    if ctx.archived {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "项目已归档，停止写入",
        ));
    }
    let access = load_repo(&mut a.tx, a.member, a.admin, input.repository_id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let mut target_branch = match input
        .target_branch
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value) => {
            if !git::valid_branch_name(value) {
                return Err(field_error("target_branch", "目标分支名称不合法"));
            }
            value.to_owned()
        }
        None => access.row.default_branch.clone(),
    };
    let dir = git::repo_git_dir(app.git_root(), access.row.tenant_id, access.row.id);
    let refs = git::all_refs(&dir).await.map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "无法读取分支",
        )
    })?;
    if !refs.is_empty() && !refs.contains_key(&format!("refs/heads/{target_branch}")) {
        return Err(field_error("target_branch", "目标分支不存在"));
    }
    let mut project_confirmed = Some(a.member);
    let mut repo_confirmed = is_repo_admin(&access).then_some(a.member);
    let is_default = input.is_default.unwrap_or(false);
    let mut require_hosted = input.require_hosted_evidence.unwrap_or(false);
    if let Some(existing) = load_link(&mut a.tx, project_id, input.repository_id).await? {
        if input.target_branch.is_none() {
            target_branch = existing.target_branch.clone();
        }
        require_hosted = input
            .require_hosted_evidence
            .unwrap_or(existing.require_hosted_evidence);
        if existing.project_confirmed_by.is_some() {
            project_confirmed = existing.project_confirmed_by;
        }
        if existing.repo_confirmed_by.is_some() {
            repo_confirmed = existing.repo_confirmed_by;
        }
        if is_default {
            clear_default(&mut a.tx, project_id, input.repository_id).await?;
        }
        sqlx::query(
            "UPDATE project_repositories SET project_confirmed_by=$3,repo_confirmed_by=$4,
               target_branch=$5,is_default=$6,require_hosted_evidence=$7,
               status=$8,updated_at=now()
             WHERE tenant_id=current_tenant() AND project_id=$1 AND repository_id=$2",
        )
        .bind(project_id)
        .bind(input.repository_id)
        .bind(project_confirmed)
        .bind(repo_confirmed)
        .bind(&target_branch)
        .bind(if is_default {
            true
        } else {
            existing.is_default
        })
        .bind(require_hosted)
        .bind(link_status(project_confirmed, repo_confirmed))
        .execute(&mut *a.tx)
        .await?;
    } else {
        if is_default {
            clear_default(&mut a.tx, project_id, input.repository_id).await?;
        }
        sqlx::query(
            "INSERT INTO project_repositories(tenant_id,project_id,repository_id,
               is_default,target_branch,require_hosted_evidence,status,
               project_confirmed_by,repo_confirmed_by,created_by)
             VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9)",
        )
        .bind(project_id)
        .bind(input.repository_id)
        .bind(is_default)
        .bind(&target_branch)
        .bind(require_hosted)
        .bind(link_status(project_confirmed, repo_confirmed))
        .bind(project_confirmed)
        .bind(repo_confirmed)
        .bind(a.member)
        .execute(&mut *a.tx)
        .await?;
    }
    let status = link_status(project_confirmed, repo_confirmed).to_owned();
    let request_id = a
        .finish_id(
            "project.repository.link",
            format!("{project_id} {}", input.repository_id),
        )
        .await?;
    Ok(Json(ProjectRepositoryMutation {
        request_id,
        project_id,
        repository_id: input.repository_id,
        status,
    }))
}

#[derive(Deserialize, ToSchema)]
struct RepositoryProjectInput {
    project_id: Uuid,
    #[serde(default)]
    target_branch: Option<String>,
    #[serde(default)]
    is_default: Option<bool>,
    #[serde(default)]
    require_hosted_evidence: Option<bool>,
}

#[utoipa::path(post,path="/repositories/{id}/projects",request_body=RepositoryProjectInput,responses((status=200,body=ProjectRepositoryMutation),(status=403),(status=404),(status=409),(status=422)))]
async fn repository_project_link(
    mut a: Auth,
    State(app): State<App>,
    Path(repository_id): Path<Uuid>,
    Json(input): Json<RepositoryProjectInput>,
) -> Result<Json<ProjectRepositoryMutation>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, repository_id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    if !is_repo_admin(&access) {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "只有仓库管理员可以发起项目关联",
        ));
    }
    let Some((_, project_archived)) = project_exists(&mut a.tx, input.project_id).await? else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"));
    };
    if project_archived {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "项目已归档，停止写入",
        ));
    }
    let project_ctx = project_context(&mut a.tx, input.project_id, a.member, a.admin).await?;
    let mut target_branch = match input
        .target_branch
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value) => {
            if !git::valid_branch_name(value) {
                return Err(field_error("target_branch", "目标分支名称不合法"));
            }
            value.to_owned()
        }
        None => access.row.default_branch.clone(),
    };
    let dir = git::repo_git_dir(app.git_root(), access.row.tenant_id, repository_id);
    let refs = git::all_refs(&dir).await.map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "无法读取分支",
        )
    })?;
    if !refs.is_empty() && !refs.contains_key(&format!("refs/heads/{target_branch}")) {
        return Err(field_error("target_branch", "目标分支不存在"));
    }
    let project_confirmed = project_ctx
        .as_ref()
        .filter(|ctx| project_owner(ctx))
        .map(|_| a.member);
    let repo_confirmed = Some(a.member);
    let is_default = input.is_default.unwrap_or(false);
    let mut require_hosted = input.require_hosted_evidence.unwrap_or(false);
    if let Some(existing) = load_link(&mut a.tx, input.project_id, repository_id).await? {
        if input.target_branch.is_none() {
            target_branch = existing.target_branch.clone();
        }
        require_hosted = input
            .require_hosted_evidence
            .unwrap_or(existing.require_hosted_evidence);
        let project_confirmed = existing.project_confirmed_by.or(project_confirmed);
        if is_default {
            clear_default(&mut a.tx, input.project_id, repository_id).await?;
        }
        sqlx::query(
            "UPDATE project_repositories SET project_confirmed_by=$3,repo_confirmed_by=$4,
               target_branch=$5,is_default=$6,require_hosted_evidence=$7,status=$8,
               updated_at=now()
             WHERE tenant_id=current_tenant() AND project_id=$1 AND repository_id=$2",
        )
        .bind(input.project_id)
        .bind(repository_id)
        .bind(project_confirmed)
        .bind(repo_confirmed)
        .bind(&target_branch)
        .bind(if is_default {
            true
        } else {
            existing.is_default
        })
        .bind(require_hosted)
        .bind(link_status(project_confirmed, repo_confirmed))
        .execute(&mut *a.tx)
        .await?;
        let status = link_status(project_confirmed, repo_confirmed).to_owned();
        let request_id = a
            .finish_id(
                "repository.project.link",
                format!("{repository_id} {}", input.project_id),
            )
            .await?;
        return Ok(Json(ProjectRepositoryMutation {
            request_id,
            project_id: input.project_id,
            repository_id,
            status,
        }));
    }
    if is_default {
        clear_default(&mut a.tx, input.project_id, repository_id).await?;
    }
    let status = link_status(project_confirmed, repo_confirmed);
    sqlx::query(
        "INSERT INTO project_repositories(tenant_id,project_id,repository_id,
           is_default,target_branch,require_hosted_evidence,status,
           project_confirmed_by,repo_confirmed_by,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .bind(input.project_id)
    .bind(repository_id)
    .bind(is_default)
    .bind(&target_branch)
    .bind(require_hosted)
    .bind(status)
    .bind(project_confirmed)
    .bind(repo_confirmed)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    let request_id = a
        .finish_id(
            "repository.project.link",
            format!("{repository_id} {}", input.project_id),
        )
        .await?;
    Ok(Json(ProjectRepositoryMutation {
        request_id,
        project_id: input.project_id,
        repository_id,
        status: status.to_owned(),
    }))
}

#[utoipa::path(post,path="/projects/{id}/repositories/{repository_id}/confirm",responses((status=200,body=ProjectRepositoryMutation),(status=403),(status=404),(status=409)))]
async fn project_repository_confirm(
    mut a: Auth,
    Path((project_id, repository_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<ProjectRepositoryMutation>> {
    let ctx = project_context(&mut a.tx, project_id, a.member, a.admin).await?;
    if ctx.as_ref().is_some_and(|ctx| ctx.archived) {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "项目已归档，停止写入",
        ));
    }
    let link = load_link(&mut a.tx, project_id, repository_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目仓库关联不存在"))?;
    let access = load_repo(&mut a.tx, a.member, a.admin, repository_id, false).await?;
    let mut project_confirmed = link.project_confirmed_by;
    let mut repo_confirmed = link.repo_confirmed_by;
    let mut changed = false;
    if project_confirmed.is_none() && ctx.as_ref().is_some_and(project_owner) {
        project_confirmed = Some(a.member);
        changed = true;
    }
    if repo_confirmed.is_none() && access.as_ref().is_some_and(is_repo_admin) {
        repo_confirmed = Some(a.member);
        changed = true;
    }
    if !changed && link.status != "active" {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "当前账号无权确认该关联",
        ));
    }
    let status = link_status(project_confirmed, repo_confirmed);
    sqlx::query(
        "UPDATE project_repositories SET project_confirmed_by=$3,repo_confirmed_by=$4,
           status=$5,updated_at=now()
         WHERE tenant_id=current_tenant() AND project_id=$1 AND repository_id=$2",
    )
    .bind(project_id)
    .bind(repository_id)
    .bind(project_confirmed)
    .bind(repo_confirmed)
    .bind(status)
    .execute(&mut *a.tx)
    .await?;
    let request_id = a
        .finish_id(
            "project.repository.confirm",
            format!("{project_id} {repository_id}"),
        )
        .await?;
    Ok(Json(ProjectRepositoryMutation {
        request_id,
        project_id,
        repository_id,
        status: status.to_owned(),
    }))
}

#[utoipa::path(delete,path="/projects/{id}/repositories/{repository_id}",responses((status=200,body=Change),(status=403),(status=404),(status=409)))]
async fn project_repository_unlink(
    mut a: Auth,
    Path((project_id, repository_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Change>> {
    let ctx = project_context(&mut a.tx, project_id, a.member, a.admin).await?;
    if ctx.as_ref().is_some_and(|ctx| ctx.archived) {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "项目已归档，停止写入",
        ));
    }
    load_link(&mut a.tx, project_id, repository_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目仓库关联不存在"))?;
    let allowed = ctx.as_ref().is_some_and(project_owner)
        || load_repo(&mut a.tx, a.member, a.admin, repository_id, false)
            .await?
            .is_some_and(|access| is_repo_admin(&access));
    if !allowed {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "只有项目负责人或仓库管理员可以解除关联",
        ));
    }
    sqlx::query(
        "DELETE FROM project_repositories
         WHERE tenant_id=current_tenant() AND project_id=$1 AND repository_id=$2",
    )
    .bind(project_id)
    .bind(repository_id)
    .execute(&mut *a.tx)
    .await?;
    a.finish(
        "project.repository.unlink",
        format!("{project_id} {repository_id}"),
    )
    .await
}

#[derive(Serialize, ToSchema, FromRow)]
struct RepositoryProjectView {
    project_id: Uuid,
    project_name: String,
    project_archived: bool,
    repository_id: Uuid,
    target_branch: String,
    is_default: bool,
    require_hosted_evidence: bool,
    status: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/repositories/{id}/projects",responses((status=200,body=[RepositoryProjectView]),(status=403),(status=404)))]
async fn repository_projects(
    a: Auth,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<RepositoryProjectView>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let can_manage =
        access.row.admin_override || repo_rank(&access) >= git::role_rank("maintainer");
    let rows: Vec<RepositoryProjectView> = sqlx::query_as(
        "SELECT pr.project_id,p.name project_name,p.archived project_archived,
           pr.repository_id,pr.target_branch,pr.is_default,pr.require_hosted_evidence,
           pr.status,pr.created_at,pr.updated_at
         FROM project_repositories pr JOIN projects p ON p.id=pr.project_id
         WHERE pr.tenant_id=current_tenant() AND pr.repository_id=$1
           AND ($2::bool OR pr.status='active')
         ORDER BY pr.is_default DESC,p.name",
    )
    .bind(id)
    .bind(can_manage)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct CodeLinkInput {
    repository_id: Uuid,
    kind: String,
    reference: String,
    #[serde(default)]
    oid: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    metadata: Option<Value>,
}

#[derive(Serialize, ToSchema)]
struct CodeLinkCreated {
    request_id: Uuid,
    link_id: Uuid,
}

#[derive(Serialize, ToSchema, FromRow)]
struct CodeLinkView {
    id: Uuid,
    project_id: Uuid,
    record_id: Uuid,
    record_title: String,
    repository_id: Uuid,
    repository_full_name: String,
    kind: String,
    reference: String,
    oid: String,
    title: String,
    metadata: Value,
    created_by: Uuid,
    created_at: DateTime<Utc>,
}

async fn resolve_code_link(
    tx: &mut Tx,
    app: &App,
    access: &RepoAccess,
    kind: &str,
    reference: &str,
    oid: Option<&str>,
    title: Option<&str>,
) -> Result<(String, String)> {
    let dir = git::repo_git_dir(app.git_root(), access.row.tenant_id, access.row.id);
    let mut final_oid = oid.unwrap_or("").trim().to_owned();
    let mut final_title = title.unwrap_or("").trim().to_owned();
    match kind {
        "branch" => {
            if !git::valid_branch_name(reference) {
                return Err(field_error("reference", "分支名称不合法"));
            }
            let refs = git::all_refs(&dir).await.map_err(|_| {
                Error::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "无法读取分支",
                )
            })?;
            let Some(branch_oid) = refs.get(&format!("refs/heads/{reference}")).cloned() else {
                return Err(field_error("reference", "分支不存在"));
            };
            final_oid = branch_oid;
        }
        "commit" => {
            let resolved = git::resolve_commit(&dir, reference)
                .await
                .map_err(|_| field_error("reference", "提交不存在"))?;
            final_oid = resolved;
        }
        "pull_request" => {
            let number: i32 = reference
                .parse()
                .map_err(|_| field_error("reference", "合并请求编号不合法"))?;
            let pull: Option<(String, Option<String>, String)> = sqlx::query_as(
                "SELECT title,merged_oid,head_oid FROM pull_requests
                 WHERE tenant_id=current_tenant() AND repository_id=$1 AND number=$2",
            )
            .bind(access.row.id)
            .bind(number)
            .fetch_optional(&mut **tx)
            .await?;
            let Some((pull_title, merged_oid, head_oid)) = pull else {
                return Err(field_error("reference", "合并请求不存在"));
            };
            if final_title.is_empty() {
                final_title = pull_title;
            }
            if final_oid.is_empty() {
                final_oid = merged_oid.unwrap_or(head_oid);
            }
        }
        "issue" => {
            let number: i32 = reference
                .parse()
                .map_err(|_| field_error("reference", "议题编号不合法"))?;
            let issue_title: Option<String> = sqlx::query_scalar(
                "SELECT title FROM issues
                 WHERE tenant_id=current_tenant() AND repository_id=$1 AND number=$2",
            )
            .bind(access.row.id)
            .bind(number)
            .fetch_optional(&mut **tx)
            .await?;
            let Some(issue_title) = issue_title else {
                return Err(field_error("reference", "议题不存在"));
            };
            if final_title.is_empty() {
                final_title = issue_title;
            }
        }
        "build" => {
            let run_id = Uuid::parse_str(reference)
                .map_err(|_| field_error("reference", "流水线运行标识不合法"))?;
            let run: Option<String> = sqlx::query_scalar(
                "SELECT pipeline_name FROM pipeline_runs
                 WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
            )
            .bind(access.row.id)
            .bind(run_id)
            .fetch_optional(&mut **tx)
            .await?;
            let Some(pipeline_name) = run else {
                return Err(field_error("reference", "流水线运行不存在"));
            };
            if final_title.is_empty() {
                final_title = pipeline_name;
            }
        }
        "deployment" => {
            let deployment_id = Uuid::parse_str(reference)
                .map_err(|_| field_error("reference", "部署记录标识不合法"))?;
            let name: Option<String> = sqlx::query_scalar(
                "SELECT e.name FROM deployments d JOIN deploy_environments e
                   ON e.id=d.environment_id
                 WHERE d.tenant_id=current_tenant() AND d.repository_id=$1 AND d.id=$2",
            )
            .bind(access.row.id)
            .bind(deployment_id)
            .fetch_optional(&mut **tx)
            .await?;
            let Some(name) = name else {
                return Err(field_error("reference", "部署记录不存在"));
            };
            if final_title.is_empty() {
                final_title = name;
            }
        }
        _ => {
            return Err(field_error(
                "kind",
                "关联类型只能是 branch、commit、pull_request、issue、build 或 deployment",
            ));
        }
    }
    if !final_oid.is_empty() && !git::valid_oid(&final_oid) {
        return Err(field_error("oid", "对象标识不合法"));
    }
    Ok((final_oid, final_title))
}

async fn list_code_links(
    tx: &mut Tx,
    project_id: Uuid,
    record_id: Option<Uuid>,
    limit: i64,
) -> Result<Vec<CodeLinkView>> {
    Ok(sqlx::query_as(
        "SELECT l.id,l.project_id,l.record_id,rec.title record_title,l.repository_id,
           r.namespace||'/'||r.path repository_full_name,l.kind,l.reference,l.oid,
           l.title,l.metadata,l.created_by,l.created_at
         FROM record_code_links l
         JOIN records rec ON rec.id=l.record_id
         JOIN repositories r ON r.id=l.repository_id
         WHERE l.tenant_id=current_tenant() AND l.project_id=$1
           AND ($2::uuid IS NULL OR l.record_id=$2)
         ORDER BY l.created_at DESC,l.id DESC LIMIT $3",
    )
    .bind(project_id)
    .bind(record_id)
    .bind(limit)
    .fetch_all(&mut **tx)
    .await?)
}

#[utoipa::path(post,path="/projects/{id}/records/{record_id}/code-links",request_body=CodeLinkInput,responses((status=200,body=CodeLinkCreated),(status=403),(status=404),(status=409),(status=422)))]
async fn record_code_link_create(
    mut a: Auth,
    State(app): State<App>,
    Path((project_id, record_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<CodeLinkInput>,
) -> Result<Json<CodeLinkCreated>> {
    let ctx = project_context(&mut a.tx, project_id, a.member, a.admin)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    if !project_editor(&ctx) {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "当前项目角色不能关联代码对象",
        ));
    }
    if ctx.archived {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "项目已归档，停止写入",
        ));
    }
    let record: Option<(String, i32)> = sqlx::query_as(
        "SELECT title,revision FROM records
         WHERE tenant_id=current_tenant() AND project_id=$1 AND id=$2 AND deleted_at IS NULL",
    )
    .bind(project_id)
    .bind(record_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((_, record_revision)) = record else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "项目记录不存在",
        ));
    };
    let linked: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM project_repositories
         WHERE tenant_id=current_tenant() AND project_id=$1 AND repository_id=$2
           AND status='active')",
    )
    .bind(project_id)
    .bind(input.repository_id)
    .fetch_one(&mut *a.tx)
    .await?;
    if !linked {
        return Err(field_error("repository_id", "仓库尚未与项目建立有效关联"));
    }
    let access = load_repo(&mut a.tx, a.member, a.admin, input.repository_id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let kind = input.kind.trim();
    let reference = input.reference.trim();
    if reference.is_empty() || reference.chars().count() > 200 {
        return Err(field_error("reference", "代码对象引用应为 1 到 200 个字符"));
    }
    let metadata = input.metadata.unwrap_or_else(|| json!({}));
    if !metadata.is_object() {
        return Err(field_error("metadata", "关联元数据必须是 JSON 对象"));
    }
    if metadata.to_string().chars().count() > 20_000 {
        return Err(field_error("metadata", "关联元数据过大"));
    }
    let (oid, title) = resolve_code_link(
        &mut a.tx,
        &app,
        &access,
        kind,
        reference,
        input.oid.as_deref(),
        input.title.as_deref(),
    )
    .await?;
    if let Some(existing) = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM record_code_links
         WHERE tenant_id=current_tenant() AND project_id=$1 AND record_id=$2
           AND repository_id=$3 AND kind=$4 AND reference=$5",
    )
    .bind(project_id)
    .bind(record_id)
    .bind(input.repository_id)
    .bind(kind)
    .bind(reference)
    .fetch_optional(&mut *a.tx)
    .await?
    {
        sqlx::query(
            "UPDATE record_code_links SET oid=$6,title=$7,metadata=$8,
               record_revision=$9,created_by=$10,created_at=now()
             WHERE tenant_id=current_tenant() AND project_id=$1 AND record_id=$2
               AND repository_id=$3 AND kind=$4 AND reference=$5",
        )
        .bind(project_id)
        .bind(record_id)
        .bind(input.repository_id)
        .bind(kind)
        .bind(reference)
        .bind(&oid)
        .bind(&title)
        .bind(&metadata)
        .bind(record_revision)
        .bind(a.member)
        .execute(&mut *a.tx)
        .await?;
        let request_id = a.finish_id("project.code_link.create", existing).await?;
        return Ok(Json(CodeLinkCreated {
            request_id,
            link_id: existing,
        }));
    }
    let link_id: Uuid = sqlx::query_scalar(
        "INSERT INTO record_code_links(tenant_id,project_id,record_id,repository_id,
           kind,reference,oid,title,metadata,record_revision,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10) RETURNING id",
    )
    .bind(project_id)
    .bind(record_id)
    .bind(input.repository_id)
    .bind(kind)
    .bind(reference)
    .bind(&oid)
    .bind(&title)
    .bind(&metadata)
    .bind(record_revision)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    let request_id = a.finish_id("project.code_link.create", link_id).await?;
    Ok(Json(CodeLinkCreated {
        request_id,
        link_id,
    }))
}

#[utoipa::path(get,path="/projects/{id}/records/{record_id}/code-links",responses((status=200,body=[CodeLinkView]),(status=403),(status=404)))]
async fn record_code_links(
    a: Auth,
    Path((project_id, record_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Vec<CodeLinkView>>> {
    let mut tx = a.tx;
    project_context(&mut tx, project_id, a.member, a.admin)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM records
         WHERE tenant_id=current_tenant() AND project_id=$1 AND id=$2 AND deleted_at IS NULL)",
    )
    .bind(project_id)
    .bind(record_id)
    .fetch_one(&mut *tx)
    .await?;
    if !exists {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "项目记录不存在",
        ));
    }
    Ok(Json(
        list_code_links(&mut tx, project_id, Some(record_id), 500).await?,
    ))
}

#[utoipa::path(delete,path="/projects/{id}/records/{record_id}/code-links/{link_id}",responses((status=200,body=Change),(status=403),(status=404),(status=409)))]
async fn record_code_link_delete(
    mut a: Auth,
    Path((project_id, record_id, link_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<Json<Change>> {
    let ctx = project_context(&mut a.tx, project_id, a.member, a.admin)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    if !project_editor(&ctx) {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "当前项目角色不能解除代码关联",
        ));
    }
    if ctx.archived {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "项目已归档，停止写入",
        ));
    }
    let removed = sqlx::query(
        "DELETE FROM record_code_links
         WHERE tenant_id=current_tenant() AND project_id=$1 AND record_id=$2 AND id=$3",
    )
    .bind(project_id)
    .bind(record_id)
    .bind(link_id)
    .execute(&mut *a.tx)
    .await?
    .rows_affected();
    if removed == 0 {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "代码关联不存在",
        ));
    }
    a.finish("project.code_link.delete", link_id).await
}

#[derive(FromRow, Serialize, ToSchema)]
struct EvidencePull {
    number: i32,
    title: String,
    merged_oid: Option<String>,
}

#[derive(FromRow, Serialize, ToSchema)]
struct EvidenceBuild {
    id: Uuid,
    pipeline_name: String,
    commit_oid: String,
}

#[derive(Serialize, ToSchema)]
struct EvidenceRepository {
    repository_id: Uuid,
    repository_full_name: String,
    target_branch: String,
    require_hosted_evidence: bool,
    ready: bool,
    merged_prs: Vec<EvidencePull>,
    successful_builds: Vec<EvidenceBuild>,
    missing: Vec<String>,
}

#[derive(Serialize, ToSchema)]
struct RecordCodeEvidence {
    record_id: Uuid,
    ready: bool,
    required_repositories: usize,
    repositories: Vec<EvidenceRepository>,
}

#[utoipa::path(get,path="/projects/{id}/records/{record_id}/code-evidence",responses((status=200,body=RecordCodeEvidence),(status=403),(status=404)))]
async fn record_code_evidence(
    a: Auth,
    Path((project_id, record_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<RecordCodeEvidence>> {
    let mut tx = a.tx;
    project_context(&mut tx, project_id, a.member, a.admin)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM records
         WHERE tenant_id=current_tenant() AND project_id=$1 AND id=$2 AND deleted_at IS NULL)",
    )
    .bind(project_id)
    .bind(record_id)
    .fetch_one(&mut *tx)
    .await?;
    if !exists {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "项目记录不存在",
        ));
    }
    let links: Vec<(Uuid, String, String, bool)> = sqlx::query_as(
        "SELECT pr.repository_id,r.namespace||'/'||r.path,pr.target_branch,
           pr.require_hosted_evidence
         FROM project_repositories pr
         JOIN repositories r ON r.tenant_id=pr.tenant_id AND r.id=pr.repository_id
         WHERE pr.tenant_id=current_tenant() AND pr.project_id=$1
           AND pr.status='active'
         ORDER BY pr.is_default DESC,r.namespace,r.path",
    )
    .bind(project_id)
    .fetch_all(&mut *tx)
    .await?;
    let mut repositories = Vec::new();
    let mut required_repositories = 0;
    let mut all_ready = true;
    for (repository_id, full_name, target_branch, required) in links {
        if required {
            required_repositories += 1;
        }
        let merged_prs: Vec<EvidencePull> = sqlx::query_as(
            "SELECT p.number,p.title,p.merged_oid
             FROM record_code_links l
             JOIN records rec ON rec.tenant_id=l.tenant_id AND rec.project_id=l.project_id
               AND rec.id=l.record_id AND rec.revision=l.record_revision
             JOIN pull_requests p ON p.tenant_id=l.tenant_id
               AND p.repository_id=l.repository_id AND p.number::text=l.reference
             WHERE l.tenant_id=current_tenant() AND l.project_id=$1
               AND l.record_id=$2 AND l.repository_id=$3
               AND l.kind='pull_request' AND p.state='merged' AND p.target_branch=$4
             ORDER BY p.number",
        )
        .bind(project_id)
        .bind(record_id)
        .bind(repository_id)
        .bind(&target_branch)
        .fetch_all(&mut *tx)
        .await?;
        let builds: Vec<EvidenceBuild> = sqlx::query_as(
            "SELECT DISTINCT r.id,r.pipeline_name,r.commit_oid
             FROM record_code_links lb
             JOIN records rec ON rec.tenant_id=lb.tenant_id AND rec.project_id=lb.project_id
               AND rec.id=lb.record_id AND rec.revision=lb.record_revision
             JOIN pipeline_runs r ON r.tenant_id=lb.tenant_id
               AND r.repository_id=lb.repository_id AND r.id::text=lb.reference
             WHERE lb.tenant_id=current_tenant() AND lb.project_id=$1
               AND lb.record_id=$2 AND lb.repository_id=$3
               AND lb.kind='build' AND r.status='success'
               AND EXISTS(
                 SELECT 1 FROM record_code_links lp
                 JOIN pull_requests p ON p.tenant_id=lp.tenant_id
                   AND p.repository_id=lp.repository_id AND p.number::text=lp.reference
                 WHERE lp.tenant_id=current_tenant() AND lp.project_id=$1
                   AND lp.record_id=$2 AND lp.repository_id=$3
                   AND lp.kind='pull_request' AND p.state='merged'
                   AND lp.record_revision=rec.revision
                   AND p.target_branch=$4 AND p.merged_oid=r.commit_oid
               )
               AND EXISTS(SELECT 1 FROM pipeline_artifacts a
                 WHERE a.tenant_id=r.tenant_id AND a.repository_id=r.repository_id
                   AND a.run_id=r.id AND a.sha256<>''
                   AND (a.expires_at IS NULL OR a.expires_at>now()))
             ORDER BY r.id",
        )
        .bind(project_id)
        .bind(record_id)
        .bind(repository_id)
        .bind(&target_branch)
        .fetch_all(&mut *tx)
        .await?;
        let mut missing = Vec::new();
        if merged_prs.is_empty() {
            missing.push("缺少已合并的合并请求".to_owned());
        }
        if builds.is_empty() {
            missing.push("缺少针对合并提交且包含有效制品摘要的成功构建".to_owned());
        }
        let ready = missing.is_empty();
        if required && !ready {
            all_ready = false;
        }
        repositories.push(EvidenceRepository {
            repository_id,
            repository_full_name: full_name,
            target_branch,
            require_hosted_evidence: required,
            ready,
            merged_prs,
            successful_builds: builds,
            missing,
        });
    }
    Ok(Json(RecordCodeEvidence {
        record_id,
        ready: all_ready,
        required_repositories,
        repositories,
    }))
}

#[derive(Deserialize, IntoParams)]
struct IssueRecordPreviewQuery {
    project_id: Uuid,
    view_key: String,
}

#[derive(Serialize, ToSchema)]
struct IssueRecordPreview {
    issue_id: Uuid,
    issue_number: i32,
    issue_title: String,
    issue_body: String,
    project_id: Uuid,
    view_key: String,
    view_name: String,
    title: String,
    body: String,
    linked_record_id: Option<Uuid>,
    linked_project_id: Option<Uuid>,
    can_convert: bool,
    blockers: Vec<String>,
}

#[derive(Deserialize, ToSchema)]
struct IssueRecordInput {
    project_id: Uuid,
    #[serde(default)]
    view_key: Option<String>,
    #[serde(default)]
    record_id: Option<Uuid>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    data: Option<serde_json::Map<String, Value>>,
    #[serde(default)]
    parent_id: Option<Uuid>,
}

#[derive(Serialize, ToSchema)]
struct IssueRecordResult {
    request_id: Uuid,
    issue_id: Uuid,
    project_id: Uuid,
    record_id: Uuid,
    created: bool,
}

async fn issue_row(
    tx: &mut Tx,
    repository_id: Uuid,
    number: i32,
) -> Result<Option<(Uuid, String, String)>> {
    Ok(sqlx::query_as(
        "SELECT id,title,body FROM issues
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND number=$2",
    )
    .bind(repository_id)
    .bind(number)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn existing_issue_link(tx: &mut Tx, issue_id: Uuid) -> Result<Option<(Uuid, Uuid)>> {
    Ok(sqlx::query_as(
        "SELECT project_id,record_id FROM issue_record_links
         WHERE tenant_id=current_tenant() AND issue_id=$1",
    )
    .bind(issue_id)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn create_issue_link(
    tx: &mut Tx,
    repository_id: Uuid,
    issue_id: Uuid,
    project_id: Uuid,
    record_id: Uuid,
    member: Uuid,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO issue_record_links(tenant_id,repository_id,issue_id,project_id,
           record_id,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5)",
    )
    .bind(repository_id)
    .bind(issue_id)
    .bind(project_id)
    .bind(record_id)
    .bind(member)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[utoipa::path(get,path="/repositories/{id}/issues/{number}/project-record-preview",params(IssueRecordPreviewQuery),responses((status=200,body=IssueRecordPreview),(status=403),(status=404),(status=422)))]
async fn issue_record_preview(
    mut a: Auth,
    Path((repository_id, number)): Path<(Uuid, i32)>,
    Query(query): Query<IssueRecordPreviewQuery>,
) -> Result<Json<IssueRecordPreview>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, repository_id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let Some((issue_id, issue_title, issue_body)) =
        issue_row(&mut a.tx, repository_id, number).await?
    else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "议题不存在"));
    };
    let ctx = project_context(&mut a.tx, query.project_id, a.member, a.admin)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let linked = existing_issue_link(&mut a.tx, issue_id).await?;
    let linked_active = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM project_repositories
         WHERE tenant_id=current_tenant() AND project_id=$1 AND repository_id=$2
           AND status='active')",
    )
    .bind(query.project_id)
    .bind(repository_id)
    .fetch_one(&mut *a.tx)
    .await?;
    let view_key = query.view_key.trim().to_owned();
    let view_name: String = sqlx::query_scalar(
        "SELECT COALESCE((
           SELECT view->>'name' FROM projects p,
             jsonb_array_elements(p.snapshot->'views') view
           WHERE p.tenant_id=current_tenant() AND p.id=$1
             AND view->>'key'=$2 LIMIT 1
         ),$2)",
    )
    .bind(query.project_id)
    .bind(&view_key)
    .fetch_one(&mut *a.tx)
    .await?;
    let mut blockers = Vec::new();
    if !linked_active && linked.is_none() {
        blockers.push("仓库尚未与项目建立有效关联".to_owned());
    }
    if !project_editor(&ctx) {
        blockers.push("当前项目角色不能创建记录".to_owned());
    }
    if ctx.archived {
        blockers.push("项目已归档".to_owned());
    }
    Ok(Json(IssueRecordPreview {
        issue_id,
        issue_number: number,
        issue_title: issue_title.clone(),
        issue_body: issue_body.clone(),
        project_id: query.project_id,
        view_key,
        view_name,
        title: issue_title,
        body: issue_body,
        linked_record_id: linked.map(|(_, record_id)| record_id),
        linked_project_id: linked.map(|(project_id, _)| project_id),
        can_convert: blockers.is_empty(),
        blockers,
    }))
}

#[utoipa::path(get,path="/repositories/{id}/issues/{number}/project-record",responses((status=200,body=IssueRecordResult),(status=403),(status=404)))]
async fn issue_record_link(
    a: Auth,
    Path((repository_id, number)): Path<(Uuid, i32)>,
) -> Result<Json<IssueRecordResult>> {
    let request_id = a.request_id();
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, repository_id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let Some((issue_id, _, _)) = issue_row(&mut tx, repository_id, number).await? else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "议题不存在"));
    };
    let Some((project_id, record_id)) = existing_issue_link(&mut tx, issue_id).await? else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "该议题尚未关联项目记录",
        ));
    };
    Ok(Json(IssueRecordResult {
        request_id,
        issue_id,
        project_id,
        record_id,
        created: false,
    }))
}

async fn insert_issue_record_link(
    a: &mut Auth,
    repository_id: Uuid,
    issue_id: Uuid,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<()> {
    create_issue_link(
        &mut a.tx,
        repository_id,
        issue_id,
        project_id,
        record_id,
        a.member,
    )
    .await
}

#[utoipa::path(post,path="/repositories/{id}/issues/{number}/project-record",request_body=IssueRecordInput,responses((status=200,body=IssueRecordResult),(status=403),(status=404),(status=409),(status=422)))]
async fn issue_record_convert(
    mut a: Auth,
    axum::extract::State(app): axum::extract::State<App>,
    Path((repository_id, number)): Path<(Uuid, i32)>,
    Json(input): Json<IssueRecordInput>,
) -> Result<Json<IssueRecordResult>> {
    a = a.require("projects").await?;
    let access = load_repo(&mut a.tx, a.member, a.admin, repository_id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let Some((issue_id, issue_title, issue_body)) =
        issue_row(&mut a.tx, repository_id, number).await?
    else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "议题不存在"));
    };
    let ctx = project_context(&mut a.tx, input.project_id, a.member, a.admin)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    if ctx.archived {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "项目已归档，停止写入",
        ));
    }
    if !project_editor(&ctx) {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "当前项目角色不能关联代码对象",
        ));
    }
    // 重复点击返回已有关系。
    if let Some((existing_project, existing_record)) =
        existing_issue_link(&mut a.tx, issue_id).await?
    {
        let request_id = a
            .finish_id("repository.issue.project_record", issue_id)
            .await?;
        return Ok(Json(IssueRecordResult {
            request_id,
            issue_id,
            project_id: existing_project,
            record_id: existing_record,
            created: false,
        }));
    }
    let linked: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM project_repositories
         WHERE tenant_id=current_tenant() AND project_id=$1 AND repository_id=$2
           AND status='active')",
    )
    .bind(input.project_id)
    .bind(repository_id)
    .fetch_one(&mut *a.tx)
    .await?;
    if !linked {
        return Err(field_error("project_id", "仓库尚未与项目建立有效关联"));
    }
    if let Some(record_id) = input.record_id {
        let record_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM records
             WHERE tenant_id=current_tenant() AND project_id=$1 AND id=$2
               AND deleted_at IS NULL)",
        )
        .bind(input.project_id)
        .bind(record_id)
        .fetch_one(&mut *a.tx)
        .await?;
        if !record_exists {
            return Err(field_error("record_id", "项目记录不存在"));
        }
        insert_issue_record_link(&mut a, repository_id, issue_id, input.project_id, record_id)
            .await?;
        let request_id = a
            .finish_id("repository.issue.project_record", issue_id)
            .await?;
        return Ok(Json(IssueRecordResult {
            request_id,
            issue_id,
            project_id: input.project_id,
            record_id,
            created: false,
        }));
    }
    let Some(view_key) = input
        .view_key
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Err(field_error("view_key", "请选择目标项目视图"));
    };
    let title = input
        .title
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(&issue_title)
        .to_owned();
    if title.chars().count() > 200 {
        return Err(field_error("title", "标题不能超过 200 个字符"));
    }
    let body = input.body.unwrap_or(issue_body);
    let data = input.data.unwrap_or_default();
    let created = super::record::create_record_core(
        &mut a,
        input.project_id,
        view_key,
        title,
        body,
        data,
        input.parent_id,
    )
    .await?;
    insert_issue_record_link(
        &mut a,
        repository_id,
        issue_id,
        input.project_id,
        created.record_id,
    )
    .await?;
    let pool = a.pool.clone();
    let (tenant, member, admin) = (a.tenant, a.member, a.admin);
    let request_id = a
        .finish_id("repository.issue.project_record", issue_id)
        .await?;
    if super::workflow::process_record_event(
        &pool,
        tenant,
        member,
        admin,
        created.event,
        app.git_root(),
    )
    .await
    .is_err()
    {
        tracing::error!("issue conversion record event processing failed");
    }
    Ok(Json(IssueRecordResult {
        request_id,
        issue_id,
        project_id: input.project_id,
        record_id: created.record_id,
        created: true,
    }))
}

#[derive(Serialize, ToSchema)]
struct ProjectCodeOverview {
    project_id: Uuid,
    repositories: Vec<ProjectRepositoryView>,
    code_links: Vec<CodeLinkView>,
}

#[utoipa::path(get,path="/projects/{id}/code",responses((status=200,body=ProjectCodeOverview),(status=403),(status=404)))]
async fn project_code_overview(
    a: Auth,
    Path(project_id): Path<Uuid>,
) -> Result<Json<ProjectCodeOverview>> {
    let mut tx = a.tx;
    project_context(&mut tx, project_id, a.member, a.admin)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let repositories: Vec<ProjectRepositoryView> = sqlx::query_as(
        "SELECT pr.project_id,pr.repository_id,
           r.namespace||'/'||r.path repository_full_name,r.visibility repository_visibility,
           r.archived repository_archived,r.default_branch repository_default_branch,
           pr.target_branch,pr.is_default,pr.require_hosted_evidence,pr.status,
           pr.project_confirmed_by,pr.repo_confirmed_by,pr.created_by,
           pr.created_at,pr.updated_at
         FROM project_repositories pr
         JOIN repositories r ON r.tenant_id=pr.tenant_id AND r.id=pr.repository_id
         WHERE pr.tenant_id=current_tenant() AND pr.project_id=$1
         ORDER BY pr.is_default DESC,r.namespace,r.path",
    )
    .bind(project_id)
    .fetch_all(&mut *tx)
    .await?;
    let code_links = list_code_links(&mut tx, project_id, None, 200).await?;
    Ok(Json(ProjectCodeOverview {
        project_id,
        repositories,
        code_links,
    }))
}
