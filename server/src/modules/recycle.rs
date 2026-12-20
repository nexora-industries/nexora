use super::repository::{
    RepoAccess, RepoRow, RepositorySummary, field_error, load_repo, repo_not_found, summary,
};
use super::*;
use axum::extract::State;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgPool};

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(trash_list))
        .routes(routes!(repository_delete_impact))
        .routes(routes!(repository_retention_holds, retention_hold_create))
        .routes(routes!(retention_hold_release))
        .routes(routes!(repository_purge))
}

#[utoipa::path(get,path="/repositories/trash",responses((status=200,body=[RepositorySummary]),(status=403)))]
async fn trash_list(mut a: Auth, State(app): State<App>) -> Result<Json<Vec<RepositorySummary>>> {
    let rows: Vec<RepoRow> = sqlx::query_as(
        "SELECT r.id,r.tenant_id,r.namespace,r.path,r.name,r.description,r.visibility,
           r.default_branch,r.archived,r.mirror_read_only,(r.deleted_at IS NOT NULL) deleted,
           r.purge_after,r.artifact_retention_days,r.created_by,r.rule_version,r.quota_bytes,r.disk_bytes,
           t.code tenant_code,g.role grant_role,g.review_eligible,$1::bool admin_override,
           r.fork_source_repository_id,r.fork_source_commit_oid,r.fork_synced_at,
           r.created_at,r.updated_at
         FROM repositories r JOIN tenants t ON t.id=r.tenant_id
         LEFT JOIN repository_grants g ON g.tenant_id=r.tenant_id AND g.repository_id=r.id
           AND g.membership_id=$2 AND (g.expires_at IS NULL OR g.expires_at>now())
         WHERE r.deleted_at IS NOT NULL
           AND ($1::bool OR g.role='admin')
         ORDER BY r.deleted_at DESC,r.id
         LIMIT 200",
    )
    .bind(a.admin)
    .bind(a.member)
    .fetch_all(&mut *a.tx)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|row| {
                let access = RepoAccess {
                    role: row
                        .grant_role
                        .clone()
                        .or_else(|| a.admin.then(|| "admin".to_owned())),
                    can_review: row.review_eligible.unwrap_or(false),
                    rules: Vec::new(),
                    row,
                };
                summary(&access, &app)
            })
            .collect(),
    ))
}

#[derive(Serialize, ToSchema, FromRow)]
struct ProjectImpact {
    project_id: Uuid,
    project_name: String,
    status: String,
    target_branch: String,
    is_default: bool,
}

#[derive(Serialize, ToSchema)]
struct DeletionImpact {
    repository_full_name: String,
    purge_after: Option<DateTime<Utc>>,
    projects: Vec<ProjectImpact>,
    active_retention_holds: i64,
}

#[utoipa::path(get,path="/repositories/{id}/delete-impact",responses((status=200,body=DeletionImpact),(status=403),(status=404)))]
async fn repository_delete_impact(a: Auth, Path(id): Path<Uuid>) -> Result<Json<DeletionImpact>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, true)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("admin")?;
    let projects: Vec<ProjectImpact> = sqlx::query_as(
        "SELECT pr.project_id,p.name project_name,pr.status,pr.target_branch,pr.is_default
         FROM project_repositories pr JOIN projects p ON p.id=pr.project_id
         WHERE pr.tenant_id=current_tenant() AND pr.repository_id=$1
         ORDER BY p.name",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let active_retention_holds: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM repository_retention_holds
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND released_at IS NULL",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    Ok(Json(DeletionImpact {
        repository_full_name: format!("{}/{}", access.row.namespace, access.row.path),
        purge_after: access.row.purge_after,
        projects,
        active_retention_holds,
    }))
}

#[derive(FromRow, Serialize, ToSchema)]
struct RetentionHoldView {
    id: Uuid,
    kind: String,
    reference: String,
    reason: String,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    released_by: Option<Uuid>,
    released_at: Option<DateTime<Utc>>,
}

#[utoipa::path(get,path="/repositories/{id}/retention-holds",responses((status=200,body=[RetentionHoldView]),(status=403),(status=404)))]
async fn repository_retention_holds(
    a: Auth,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<RetentionHoldView>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, true)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("admin")?;
    let rows: Vec<RetentionHoldView> = sqlx::query_as(
        "SELECT id,kind,reference,reason,created_by,created_at,released_by,released_at
         FROM repository_retention_holds
         WHERE tenant_id=current_tenant() AND repository_id=$1
         ORDER BY released_at NULLS FIRST,created_at DESC",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct RetentionHoldInput {
    kind: String,
    #[serde(default)]
    reference: String,
    #[serde(default)]
    reason: String,
}

#[derive(Serialize, ToSchema)]
struct RetentionHoldCreated {
    request_id: Uuid,
    hold_id: Uuid,
}

#[utoipa::path(post,path="/repositories/{id}/retention-holds",request_body=RetentionHoldInput,responses((status=200,body=RetentionHoldCreated),(status=403),(status=404),(status=422)))]
async fn retention_hold_create(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<RetentionHoldInput>,
) -> Result<Json<RetentionHoldCreated>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, true)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("admin")?;
    let kind = input.kind.trim();
    if !matches!(kind, "signoff" | "audit" | "retention") {
        return Err(field_error(
            "kind",
            "保留类型只能是 signoff、audit 或 retention",
        ));
    }
    let reference = input.reference.trim();
    if reference.chars().count() > 200 {
        return Err(field_error("reference", "保留引用不能超过 200 个字符"));
    }
    let reason = input.reason.trim();
    if reason.chars().count() > 1000 {
        return Err(field_error("reason", "保留原因不能超过 1000 个字符"));
    }
    let hold_id: Uuid = sqlx::query_scalar(
        "INSERT INTO repository_retention_holds(tenant_id,repository_id,kind,
           reference,reason,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5) RETURNING id",
    )
    .bind(id)
    .bind(kind)
    .bind(reference)
    .bind(reason)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    let request_id = a.finish_id("repository.retention.create", hold_id).await?;
    Ok(Json(RetentionHoldCreated {
        request_id,
        hold_id,
    }))
}

#[utoipa::path(post,path="/repositories/{id}/retention-holds/{hold_id}/release",responses((status=200,body=Change),(status=403),(status=404)))]
async fn retention_hold_release(
    mut a: Auth,
    Path((id, hold_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, true)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("admin")?;
    let updated = sqlx::query(
        "UPDATE repository_retention_holds SET released_by=$3,released_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2
           AND released_at IS NULL",
    )
    .bind(id)
    .bind(hold_id)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?
    .rows_affected();
    if updated == 0 {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "有效保留要求不存在",
        ));
    }
    a.finish("repository.retention.release", hold_id).await
}

fn storage_paths(tenant: Uuid, repository_id: Uuid) -> Vec<String> {
    vec![
        format!("{tenant}/{repository_id}.git"),
        format!("lfs/{tenant}/{repository_id}"),
        format!("artifacts/{tenant}/{repository_id}"),
        format!("releases/{tenant}/{repository_id}"),
        format!("exports/{tenant}/{repository_id}"),
    ]
}

fn remove_storage(git_root: &std::path::Path, tenant: Uuid, repository_id: Uuid) {
    for relative in storage_paths(tenant, repository_id) {
        let path = git_root.join(relative);
        if path.exists()
            && let Err(error) = std::fs::remove_dir_all(&path)
        {
            tracing::error!(
                "failed to purge repository storage {}: {error}",
                path.display()
            );
        }
    }
}

async fn purge_blockers(tx: &mut Tx, repository_id: Uuid) -> Result<Vec<Value>> {
    let holds: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM repository_retention_holds
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND released_at IS NULL",
    )
    .bind(repository_id)
    .fetch_one(&mut **tx)
    .await?;
    let projects: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM project_repositories
         WHERE tenant_id=current_tenant() AND repository_id=$1",
    )
    .bind(repository_id)
    .fetch_one(&mut **tx)
    .await?;
    let evidence: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM record_code_links
         WHERE tenant_id=current_tenant() AND repository_id=$1",
    )
    .bind(repository_id)
    .fetch_one(&mut **tx)
    .await?;
    let runs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pipeline_runs
         WHERE tenant_id=current_tenant() AND repository_id=$1
           AND status IN ('queued','in_progress','waiting_approval')",
    )
    .bind(repository_id)
    .fetch_one(&mut **tx)
    .await?;
    let exports: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM repository_exports
         WHERE tenant_id=current_tenant() AND repository_id=$1
           AND status IN ('queued','in_progress','waiting_approval')",
    )
    .bind(repository_id)
    .fetch_one(&mut **tx)
    .await?;
    let mirrors: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM repository_mirrors
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND status='syncing'",
    )
    .bind(repository_id)
    .fetch_one(&mut **tx)
    .await?;
    let mut blockers = Vec::new();
    if holds > 0 {
        blockers.push(json!({
            "key":"retention_hold",
            "message":format!("仍有 {holds} 个未解除的保留要求"),
        }));
    }
    if projects > 0 {
        blockers.push(json!({
            "key":"project_link",
            "message":format!("仍被 {projects} 个项目关联"),
        }));
    }
    if evidence > 0 {
        blockers.push(json!({
            "key":"project_evidence",
            "message":format!("仍有 {evidence} 条项目记录代码证据引用"),
        }));
    }
    if runs > 0 {
        blockers.push(json!({
            "key":"active_pipeline",
            "message":format!("仍有 {runs} 个运行中的流水线"),
        }));
    }
    if exports > 0 {
        blockers.push(json!({
            "key":"active_export",
            "message":format!("仍有 {exports} 个导出任务"),
        }));
    }
    if mirrors > 0 {
        blockers.push(json!({
            "key":"active_mirror",
            "message":format!("仍有 {mirrors} 个同步中的镜像"),
        }));
    }
    Ok(blockers)
}

#[derive(Deserialize, ToSchema)]
struct PurgeInput {
    confirm: String,
}

#[utoipa::path(post,path="/repositories/{id}/purge",request_body=PurgeInput,responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn repository_purge(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Json(input): Json<PurgeInput>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, true)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("admin")?;
    if !access.row.deleted {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "仓库不在回收站中",
        ));
    }
    let expected = format!("{}/{}", access.row.namespace, access.row.path);
    if input.confirm.trim() != expected {
        return Err(field_error("confirm", "请核对仓库全名后确认彻底清理"));
    }
    let blockers = purge_blockers(&mut a.tx, id).await?;
    if !blockers.is_empty() {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "conflict",
            "仓库仍被保留或引用，不能彻底清理",
            json!({"blockers":blockers}),
        ));
    }
    let tenant = access.row.tenant_id;
    sqlx::query(
        "DELETE FROM repositories
         WHERE tenant_id=current_tenant() AND id=$1 AND deleted_at IS NOT NULL",
    )
    .bind(id)
    .execute(&mut *a.tx)
    .await?;
    let result = a.finish("repository.purge", id).await?;
    remove_storage(app.git_root(), tenant, id);
    Ok(result)
}

/// 由 worker 清理已过恢复期的仓库，一次最多处理 2 个。
pub(crate) async fn process_trash(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &std::path::Path,
) -> std::result::Result<usize, Box<dyn std::error::Error>> {
    let mut processed = 0;
    while processed < 2 {
        let mut tx = pool.begin().await?;
        crate::modules::scope(&mut tx, tenant)
            .await
            .map_err(|_| "无法设置租户上下文")?;
        let candidate: Option<Uuid> = sqlx::query_scalar(
            "SELECT r.id FROM repositories r
             WHERE r.tenant_id=current_tenant() AND r.deleted_at IS NOT NULL
               AND r.purge_after<=now()
               AND NOT EXISTS(SELECT 1 FROM repository_retention_holds h
                 WHERE h.tenant_id=r.tenant_id AND h.repository_id=r.id AND h.released_at IS NULL)
               AND NOT EXISTS(SELECT 1 FROM project_repositories p
                 WHERE p.tenant_id=r.tenant_id AND p.repository_id=r.id)
               AND NOT EXISTS(SELECT 1 FROM record_code_links l
                 WHERE l.tenant_id=r.tenant_id AND l.repository_id=r.id)
               AND NOT EXISTS(SELECT 1 FROM pipeline_runs p
                 WHERE p.tenant_id=r.tenant_id AND p.repository_id=r.id
                   AND p.status IN ('queued','in_progress','waiting_approval'))
               AND NOT EXISTS(SELECT 1 FROM repository_exports e
                 WHERE e.tenant_id=r.tenant_id AND e.repository_id=r.id
                   AND e.status IN ('queued','running'))
               AND NOT EXISTS(SELECT 1 FROM repository_mirrors m
                 WHERE m.tenant_id=r.tenant_id AND m.repository_id=r.id
                   AND m.status='syncing')
             ORDER BY r.purge_after,r.id LIMIT 1 FOR UPDATE SKIP LOCKED",
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(id) = candidate else {
            tx.commit().await?;
            break;
        };
        sqlx::query("DELETE FROM repositories WHERE tenant_id=current_tenant() AND id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        remove_storage(git_root, tenant, id);
        processed += 1;
    }
    Ok(processed)
}
