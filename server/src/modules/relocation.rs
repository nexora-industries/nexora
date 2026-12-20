use super::repository::{
    field_error, load_repo, normalize_repo_path, repo_not_found, valid_namespace_slug,
};
use super::*;
use axum::extract::{Query, State};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use utoipa::IntoParams;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(rename_impact))
        .routes(routes!(path_aliases))
}

#[derive(Deserialize, IntoParams)]
struct RenameImpactQuery {
    #[serde(default)]
    namespace: Option<String>,
    #[serde(default)]
    path: Option<String>,
}

#[derive(FromRow, Serialize, ToSchema)]
struct ImpactMember {
    membership_id: Uuid,
    name: String,
    username: String,
    role: String,
}

#[derive(FromRow, Serialize, ToSchema)]
struct ImpactMirror {
    id: Uuid,
    direction: String,
    url: String,
    status: String,
}

#[derive(FromRow, Serialize, ToSchema)]
struct ImpactProject {
    project_id: Uuid,
    project_name: String,
    status: String,
    is_default: bool,
    target_branch: String,
}

#[derive(Serialize, ToSchema)]
struct RenameImpact {
    old_full_name: String,
    new_full_name: String,
    old_clone_url: String,
    new_clone_url: String,
    old_ssh_url: String,
    new_ssh_url: String,
    path_available: bool,
    blockers: Vec<String>,
    members: Vec<ImpactMember>,
    mirrors: Vec<ImpactMirror>,
    pipelines: Vec<String>,
    projects: Vec<ImpactProject>,
}

#[utoipa::path(get,path="/repositories/{id}/rename-impact",params(RenameImpactQuery),responses((status=200,body=RenameImpact),(status=403),(status=404),(status=422)))]
async fn rename_impact(
    a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Query(query): Query<RenameImpactQuery>,
) -> Result<Json<RenameImpact>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("admin")?;
    let namespace = match query
        .namespace
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value) => {
            if !valid_namespace_slug(value) {
                return Err(field_error("namespace", "命名空间标识不合法"));
            }
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM repository_namespaces
                 WHERE tenant_id=current_tenant() AND slug=$1)",
            )
            .bind(value)
            .fetch_one(&mut *tx)
            .await?;
            if !exists {
                return Err(field_error("namespace", "命名空间不存在"));
            }
            value.to_owned()
        }
        None => access.row.namespace.clone(),
    };
    let path = match query
        .path
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value) => normalize_repo_path(value)?,
        None => access.row.path.clone(),
    };
    let moved = namespace != access.row.namespace || path != access.row.path;
    let mut blockers = Vec::new();
    let mut path_available = true;
    if moved {
        let conflict: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM repositories WHERE tenant_id=current_tenant()
               AND namespace=$1 AND path=$2 AND id<>$3",
        )
        .bind(&namespace)
        .bind(&path)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        let alias_conflict: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM repository_path_aliases
             WHERE tenant_id=current_tenant() AND namespace=$1 AND path=$2
               AND repository_id<>$3 AND expires_at>now())",
        )
        .bind(&namespace)
        .bind(&path)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        if conflict.is_some() || alias_conflict {
            path_available = false;
            blockers.push("目标访问路径已被其他仓库或旧路径保留占用".to_owned());
        }
    }
    let members: Vec<ImpactMember> = sqlx::query_as(
        "SELECT g.membership_id,m.name,u.username,g.role
         FROM repository_grants g
         JOIN memberships m ON m.id=g.membership_id
         JOIN users u ON u.id=m.user_id
         WHERE g.tenant_id=current_tenant() AND g.repository_id=$1
         ORDER BY m.name",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let mirrors: Vec<ImpactMirror> = sqlx::query_as(
        "SELECT id,direction,url,status FROM repository_mirrors
         WHERE tenant_id=current_tenant() AND repository_id=$1 ORDER BY created_at",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let pipelines: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT name FROM pipeline_definitions
         WHERE tenant_id=current_tenant() AND repository_id=$1 ORDER BY name",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let projects: Vec<ImpactProject> = sqlx::query_as(
        "SELECT pr.project_id,p.name project_name,pr.status,pr.is_default,pr.target_branch
         FROM project_repositories pr JOIN projects p ON p.id=pr.project_id
         WHERE pr.tenant_id=current_tenant() AND pr.repository_id=$1 ORDER BY p.name",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let (old_clone, new_clone) = (
        format!(
            "{}/{}/{}/{}.git",
            app.git_base().trim_end_matches('/'),
            access.row.tenant_code,
            access.row.namespace,
            access.row.path
        ),
        format!(
            "{}/{}/{}/{}.git",
            app.git_base().trim_end_matches('/'),
            access.row.tenant_code,
            namespace,
            path
        ),
    );
    let (old_ssh, new_ssh) = (
        format!(
            "{}/{}/{}/{}.git",
            app.ssh_base().trim_end_matches('/'),
            access.row.tenant_code,
            access.row.namespace,
            access.row.path
        ),
        format!(
            "{}/{}/{}/{}.git",
            app.ssh_base().trim_end_matches('/'),
            access.row.tenant_code,
            namespace,
            path
        ),
    );
    Ok(Json(RenameImpact {
        old_full_name: format!("{}/{}", access.row.namespace, access.row.path),
        new_full_name: format!("{namespace}/{path}"),
        old_clone_url: old_clone,
        new_clone_url: new_clone,
        old_ssh_url: old_ssh,
        new_ssh_url: new_ssh,
        path_available,
        blockers,
        members,
        mirrors,
        pipelines,
        projects,
    }))
}

#[derive(FromRow, Serialize, ToSchema)]
struct PathAliasView {
    id: Uuid,
    namespace: String,
    path: String,
    expires_at: DateTime<Utc>,
    created_by: Uuid,
    created_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/repositories/{id}/path-aliases",responses((status=200,body=[PathAliasView]),(status=403),(status=404)))]
async fn path_aliases(a: Auth, Path(id): Path<Uuid>) -> Result<Json<Vec<PathAliasView>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, true)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("admin")?;
    let rows: Vec<PathAliasView> = sqlx::query_as(
        "SELECT id,namespace,path,expires_at,created_by,created_at
         FROM repository_path_aliases
         WHERE tenant_id=current_tenant() AND repository_id=$1
         ORDER BY expires_at DESC",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows))
}
