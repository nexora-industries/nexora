use super::repository::{
    field_error, git_internal, load_repo, normalize_repo_path, repo_not_found, slug_from_name,
    valid_namespace_slug, visibility_rank,
};
use super::*;
use crate::git;
use axum::extract::State;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::Path as FsPath;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(fork_create))
        .routes(routes!(fork_status))
        .routes(routes!(fork_sync))
}

struct DirGuard {
    path: std::path::PathBuf,
    armed: bool,
}
impl Drop for DirGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

fn source_commit(
    refs: &std::collections::HashMap<String, String>,
    default_branch: &str,
) -> Option<String> {
    refs.get(&format!("refs/heads/{default_branch}")).cloned()
}

async fn copy_lfs_objects(
    tx: &mut Tx,
    git_root: &FsPath,
    tenant: Uuid,
    source_id: Uuid,
    fork_id: Uuid,
) -> Result<usize> {
    let objects: Vec<(String, i64, Uuid)> = sqlx::query_as(
        "SELECT oid,size,created_by FROM lfs_objects
         WHERE tenant_id=current_tenant() AND repository_id=$1
           AND oid NOT IN (SELECT oid FROM lfs_objects
                           WHERE tenant_id=current_tenant() AND repository_id=$2)",
    )
    .bind(source_id)
    .bind(fork_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut copied = 0;
    for (oid, size, created_by) in objects {
        let source_path = git_root
            .join("lfs")
            .join(tenant.to_string())
            .join(source_id.to_string())
            .join(&oid[..2])
            .join(&oid);
        let destination = git_root
            .join("lfs")
            .join(tenant.to_string())
            .join(fork_id.to_string())
            .join(&oid[..2])
            .join(&oid);
        if let Some(parent) = destination.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::copy(&source_path, &destination).is_ok() {
            sqlx::query(
                "INSERT INTO lfs_objects(tenant_id,repository_id,oid,size,created_by)
                 VALUES(current_tenant(),$1,$2,$3,$4) ON CONFLICT DO NOTHING",
            )
            .bind(fork_id)
            .bind(&oid)
            .bind(size)
            .bind(created_by)
            .execute(&mut **tx)
            .await?;
            copied += 1;
        }
    }
    Ok(copied)
}

#[derive(Deserialize, ToSchema)]
struct ForkInput {
    name: String,
    #[serde(default)]
    namespace: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    visibility: Option<String>,
    #[serde(default)]
    quota_bytes: Option<i64>,
}

#[derive(Serialize, ToSchema)]
struct ForkCreated {
    request_id: Uuid,
    repository_id: Uuid,
    full_name: String,
    access_path: String,
    default_branch: String,
    clone_url: String,
    ssh_url: String,
    fork_source_repository_id: Uuid,
}

#[utoipa::path(post,path="/repositories/{id}/forks",request_body=ForkInput,responses((status=200,body=ForkCreated),(status=403),(status=404),(status=409),(status=422)))]
async fn fork_create(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Json(input): Json<ForkInput>,
) -> Result<Json<ForkCreated>> {
    a = a.require("repositories.create").await?;
    let source = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    source.require_read()?;
    let source_row = source.row.clone();
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(field_error("name", "仓库名称应为 1 到 80 个字符"));
    }
    let description = input
        .description
        .unwrap_or_else(|| source_row.description.clone());
    if description.chars().count() > 500 {
        return Err(field_error("description", "描述不能超过 500 个字符"));
    }
    let visibility = input.visibility.as_deref().unwrap_or("private");
    if !matches!(visibility, "private" | "tenant" | "public") {
        return Err(field_error(
            "visibility",
            "可见范围只能是私有、租户内可读或公开",
        ));
    }
    if visibility_rank(visibility) > visibility_rank(&source_row.visibility) {
        return Err(field_error("visibility", "派生库可见范围不能超过上游仓库"));
    }
    if visibility == "public" {
        let allowed: bool =
            sqlx::query_scalar("SELECT public_repositories FROM tenants WHERE id=current_tenant()")
                .fetch_one(&mut *a.tx)
                .await?;
        if !allowed || !a.admin {
            return Err(field_error(
                "visibility",
                "当前租户未开启公开仓库，或需要租户管理员确认",
            ));
        }
    }
    let quota_bytes = input.quota_bytes.unwrap_or(1024 * 1024 * 1024);
    if quota_bytes <= 0 || quota_bytes > 1024_i64.pow(4) {
        return Err(field_error("quota_bytes", "容量配额应为正数且不超过 1TB"));
    }
    let username: String = sqlx::query_scalar(
        "SELECT u.username FROM memberships m JOIN users u ON u.id=m.user_id WHERE m.id=$1",
    )
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    let member_name: String = sqlx::query_scalar("SELECT name FROM memberships WHERE id=$1")
        .bind(a.member)
        .fetch_one(&mut *a.tx)
        .await?;
    let namespace = match input.namespace.as_deref().map(str::trim) {
        Some(value) if !value.is_empty() => {
            if !valid_namespace_slug(value) {
                return Err(field_error("namespace", "命名空间标识不合法"));
            }
            let exists: Option<Uuid> =
                sqlx::query_scalar("SELECT id FROM repository_namespaces WHERE slug=$1")
                    .bind(value)
                    .fetch_optional(&mut *a.tx)
                    .await?;
            if exists.is_none() {
                if !a.admin {
                    return Err(field_error("namespace", "命名空间不存在"));
                }
                sqlx::query(
                    "INSERT INTO repository_namespaces(tenant_id,slug,kind,display_name)
                     VALUES(current_tenant(),$1,'organization',$1)",
                )
                .bind(value)
                .execute(&mut *a.tx)
                .await?;
            }
            value.to_owned()
        }
        _ => {
            if !valid_namespace_slug(&username) {
                return Err(field_error("namespace", "个人空间标识不合法"));
            }
            let existing: Option<(String, Option<Uuid>)> = sqlx::query_as(
                "SELECT kind,owner_membership_id FROM repository_namespaces WHERE slug=$1",
            )
            .bind(&username)
            .fetch_optional(&mut *a.tx)
            .await?;
            match existing {
                Some((_, Some(owner))) if owner == a.member => {}
                Some(_) => {
                    return Err(field_error(
                        "namespace",
                        "个人空间名称已被占用，请填写其他命名空间",
                    ));
                }
                None => {
                    sqlx::query(
                        "INSERT INTO repository_namespaces(tenant_id,slug,kind,display_name,owner_membership_id)
                         VALUES(current_tenant(),$1,'personal',$2,$3)",
                    )
                    .bind(&username)
                    .bind(&member_name)
                    .bind(a.member)
                    .execute(&mut *a.tx)
                    .await?;
                }
            }
            username.clone()
        }
    };
    let repo_path = match input
        .path
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value) => normalize_repo_path(value)?,
        None => {
            let slug = slug_from_name(name);
            if slug.is_empty() {
                return Err(field_error("path", "请填写访问路径"));
            }
            normalize_repo_path(&slug)?
        }
    };
    let taken: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM repositories WHERE tenant_id=current_tenant() AND namespace=$1 AND path=$2",
    )
    .bind(&namespace)
    .bind(&repo_path)
    .fetch_optional(&mut *a.tx)
    .await?;
    if taken.is_some() {
        return Err(field_error("path", "该访问路径在当前命名空间内已被占用"));
    }
    let source_dir = git::repo_git_dir(app.git_root(), a.tenant, id);
    let source_refs = git::all_refs(&source_dir)
        .await
        .map_err(|_| git_internal())?;
    let fork_commit = source_commit(&source_refs, &source_row.default_branch);
    let tenant_code: String =
        sqlx::query_scalar("SELECT code FROM tenants WHERE id=current_tenant()")
            .fetch_one(&mut *a.tx)
            .await?;
    let repo_id = Uuid::new_v4();
    let destination = git::repo_git_dir(app.git_root(), a.tenant, repo_id);
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent).map_err(|_| git_internal())?;
    }
    let cloned = git::git(
        app.git_root(),
        &[
            "clone",
            "--mirror",
            "--quiet",
            &source_dir.to_string_lossy(),
            &destination.to_string_lossy(),
        ],
        None,
        &[],
    )
    .await;
    if !cloned.is_ok_and(|output| output.status.success()) {
        let _ = std::fs::remove_dir_all(&destination);
        return Err(Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "无法复制仓库",
        ));
    }
    let mut guard = DirGuard {
        path: destination.clone(),
        armed: true,
    };
    let _ = git::git(&destination, &["remote", "remove", "origin"], None, &[]).await;
    sqlx::query(
        "INSERT INTO repositories(id,tenant_id,namespace,path,name,description,visibility,
           default_branch,created_by,quota_bytes,fork_source_repository_id,
           fork_source_commit_oid,fork_synced_at)
         VALUES($1,current_tenant(),$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,now())",
    )
    .bind(repo_id)
    .bind(&namespace)
    .bind(&repo_path)
    .bind(name)
    .bind(&description)
    .bind(visibility)
    .bind(&source_row.default_branch)
    .bind(a.member)
    .bind(quota_bytes)
    .bind(id)
    .bind(&fork_commit)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO repository_grants(tenant_id,repository_id,membership_id,role,
           review_eligible,expires_at,created_by)
         SELECT tenant_id,$2,membership_id,role,review_eligible,expires_at,created_by
         FROM repository_grants WHERE tenant_id=current_tenant() AND repository_id=$1
         ON CONFLICT DO NOTHING",
    )
    .bind(id)
    .bind(repo_id)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO repository_grants(tenant_id,repository_id,membership_id,role,
           review_eligible,created_by)
         VALUES(current_tenant(),$1,$2,'admin',true,$2)
         ON CONFLICT(tenant_id,repository_id,membership_id)
         DO UPDATE SET role='admin',review_eligible=true",
    )
    .bind(repo_id)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO ref_rules(tenant_id,repository_id,pattern,rules)
         VALUES(current_tenant(),$1,$2,$3)",
    )
    .bind(repo_id)
    .bind(&source_row.default_branch)
    .bind(serde_json::to_value(git::RuleSet::protect_main()).unwrap_or(Value::Null))
    .execute(&mut *a.tx)
    .await?;
    copy_lfs_objects(&mut a.tx, app.git_root(), a.tenant, id, repo_id).await?;
    sqlx::query(
        "INSERT INTO repository_events(tenant_id,repository_id,event_key,kind,
           actor_membership_id,payload)
         VALUES(current_tenant(),$1,$2,'fork.created',$3,$4)",
    )
    .bind(repo_id)
    .bind(format!("fork.created:{repo_id}"))
    .bind(a.member)
    .bind(json!({"fork_source_repository_id":id,"synced_commit_oid":fork_commit}))
    .execute(&mut *a.tx)
    .await?;
    let request_id = a.finish_id("repository.fork.create", repo_id).await?;
    guard.armed = false;
    let access_path = format!("{tenant_code}/{namespace}/{repo_path}");
    let clone_url = format!(
        "{}/{}/{}/{}.git",
        app.git_base().trim_end_matches('/'),
        tenant_code,
        namespace,
        repo_path
    );
    let ssh_url = format!(
        "{}/{}/{}/{}.git",
        app.ssh_base().trim_end_matches('/'),
        tenant_code,
        namespace,
        repo_path
    );
    Ok(Json(ForkCreated {
        request_id,
        repository_id: repo_id,
        full_name: format!("{namespace}/{repo_path}"),
        access_path,
        default_branch: source_row.default_branch,
        clone_url,
        ssh_url,
        fork_source_repository_id: id,
    }))
}

#[derive(Serialize, ToSchema)]
struct ForkStatus {
    is_fork: bool,
    source_repository_id: Option<Uuid>,
    source_full_name: Option<String>,
    source_visibility: Option<String>,
    source_default_branch: Option<String>,
    last_synced_commit_oid: Option<String>,
    synced_at: Option<DateTime<Utc>>,
    fork_default_branch: String,
    ahead: i64,
    behind: i64,
    upstream_head_oid: Option<String>,
    fork_head_oid: Option<String>,
}

async fn read_upstream_refs(tx: &mut Tx, source_id: Uuid) -> Result<(String, String, String)> {
    sqlx::query_as(
        "SELECT namespace,path,visibility FROM repositories
         WHERE tenant_id=current_tenant() AND id=$1 AND deleted_at IS NULL",
    )
    .bind(source_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(Error::from)
}

#[utoipa::path(get,path="/repositories/{id}/fork",responses((status=200,body=ForkStatus),(status=403),(status=404)))]
async fn fork_status(
    a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
) -> Result<Json<ForkStatus>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let row = &access.row;
    let Some(source_id) = row.fork_source_repository_id else {
        return Ok(Json(ForkStatus {
            is_fork: false,
            source_repository_id: None,
            source_full_name: None,
            source_visibility: None,
            source_default_branch: None,
            last_synced_commit_oid: None,
            synced_at: None,
            fork_default_branch: row.default_branch.clone(),
            ahead: 0,
            behind: 0,
            upstream_head_oid: None,
            fork_head_oid: None,
        }));
    };
    let (source_namespace, source_path, source_visibility) =
        read_upstream_refs(&mut tx, source_id).await?;
    let source_default_branch: String = sqlx::query_scalar(
        "SELECT default_branch FROM repositories WHERE tenant_id=current_tenant() AND id=$1",
    )
    .bind(source_id)
    .fetch_one(&mut *tx)
    .await?;
    let fork_dir = git::repo_git_dir(app.git_root(), row.tenant_id, id);
    let source_dir = git::repo_git_dir(app.git_root(), row.tenant_id, source_id);
    let fork_refs = git::all_refs(&fork_dir).await.map_err(|_| git_internal())?;
    let source_refs = git::all_refs(&source_dir)
        .await
        .map_err(|_| git_internal())?;
    let fork_head = fork_refs
        .get(&format!("refs/heads/{}", row.default_branch))
        .cloned();
    let upstream_head = source_refs
        .get(&format!("refs/heads/{source_default_branch}"))
        .cloned();
    let (mut ahead, mut behind) = (0_i64, 0_i64);
    if let (Some(fork_head), Some(upstream_head)) = (&fork_head, &upstream_head) {
        let fetch = git::git(
            &fork_dir,
            &[
                "fetch",
                "--no-tags",
                "--quiet",
                &source_dir.to_string_lossy(),
                &format!("refs/heads/{source_default_branch}:refs/fork/compare"),
            ],
            None,
            &[],
        )
        .await;
        if fetch.is_ok_and(|output| output.status.success()) {
            let _ = git::git(
                &fork_dir,
                &["update-ref", "refs/fork/compare/upstream", upstream_head],
                None,
                &[],
            )
            .await;
            if let Ok(text) = git::git_text(
                &fork_dir,
                &[
                    "rev-list",
                    "--left-right",
                    "--count",
                    &format!("refs/fork/compare...{fork_head}"),
                ],
            )
            .await
            {
                let mut parts = text.split_whitespace();
                behind = parts
                    .next()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(0);
                ahead = parts
                    .next()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(0);
            }
            let _ = git::git(
                &fork_dir,
                &["update-ref", "-d", "refs/fork/compare"],
                None,
                &[],
            )
            .await;
            let _ = git::git(
                &fork_dir,
                &["update-ref", "-d", "refs/fork/compare/upstream"],
                None,
                &[],
            )
            .await;
        }
    }
    Ok(Json(ForkStatus {
        is_fork: true,
        source_repository_id: Some(source_id),
        source_full_name: Some(format!("{source_namespace}/{source_path}")),
        source_visibility: Some(source_visibility),
        source_default_branch: Some(source_default_branch),
        last_synced_commit_oid: row.fork_source_commit_oid.clone(),
        synced_at: row.fork_synced_at,
        fork_default_branch: row.default_branch.clone(),
        ahead,
        behind,
        upstream_head_oid: upstream_head,
        fork_head_oid: fork_head,
    }))
}

#[derive(Serialize, ToSchema)]
struct ForkSynced {
    request_id: Uuid,
    default_branch: String,
    upstream_oid: Option<String>,
    updated_branches: Vec<String>,
    skipped_branches: Vec<String>,
    added_tags: Vec<String>,
    skipped_tags: Vec<String>,
    copied_lfs_objects: usize,
}

#[utoipa::path(post,path="/repositories/{id}/sync-upstream",responses((status=200,body=ForkSynced),(status=403),(status=404),(status=409)))]
async fn fork_sync(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
) -> Result<Json<ForkSynced>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    if access.row.archived {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "仓库已归档，停止同步",
        ));
    }
    let Some(source_id) = access.row.fork_source_repository_id else {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "当前仓库不是派生仓库",
        ));
    };
    let source_default_branch: Option<String> = sqlx::query_scalar(
        "SELECT default_branch FROM repositories
         WHERE tenant_id=current_tenant() AND id=$1 AND deleted_at IS NULL",
    )
    .bind(source_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(source_default_branch) = source_default_branch else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "上游仓库不存在",
        ));
    };
    let fork_dir = git::repo_git_dir(app.git_root(), a.tenant, id);
    let source_dir = git::repo_git_dir(app.git_root(), a.tenant, source_id);
    let source_refs = git::all_refs(&source_dir)
        .await
        .map_err(|_| git_internal())?;
    let upstream_oid = source_refs
        .get(&format!("refs/heads/{source_default_branch}"))
        .cloned();
    let lock = git::push_lock(id);
    let _guard = lock.lock().await;
    let fetched = git::git(
        &fork_dir,
        &[
            "fetch",
            "--no-tags",
            "--quiet",
            &source_dir.to_string_lossy(),
            "+refs/heads/*:refs/upstream/heads/*",
            "+refs/tags/*:refs/upstream/tags/*",
        ],
        None,
        &[],
    )
    .await;
    if !fetched.is_ok_and(|output| output.status.success()) {
        return Err(Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "无法获取上游更新",
        ));
    }
    let upstream_refs = git::all_refs(&fork_dir).await.map_err(|_| git_internal())?;
    let mut skipped_branches = Vec::new();
    let mut skipped_tags = Vec::new();
    let mut plans = Vec::new();
    for (reference, upstream) in &upstream_refs {
        let Some(name) = reference.strip_prefix("refs/upstream/heads/") else {
            continue;
        };
        let target = format!("refs/heads/{name}");
        let old_oid = match upstream_refs.get(&target) {
            None => git::ZERO_OID,
            Some(current) if current == upstream => continue,
            Some(current) => {
                let fast_forward = git::git_maybe(
                    &fork_dir,
                    &["merge-base", "--is-ancestor", current, upstream],
                )
                .await
                .ok()
                .flatten()
                .is_some();
                if !fast_forward {
                    skipped_branches.push(name.to_owned());
                    continue;
                }
                current
            }
        };
        plans.push((
            super::ref_operation::RefIntent::session(
                id,
                a.request_id(),
                a.member,
                "fork.sync",
                &target,
                old_oid,
                upstream,
            )
            .with_detail(json!({"source_repository_id":source_id})),
            name.to_owned(),
            true,
        ));
    }
    for (reference, upstream) in &upstream_refs {
        let Some(name) = reference.strip_prefix("refs/upstream/tags/") else {
            continue;
        };
        let target = format!("refs/tags/{name}");
        let old_oid = match upstream_refs.get(&target) {
            None => git::ZERO_OID,
            Some(current) if current == upstream => continue,
            Some(_) => {
                skipped_tags.push(name.to_owned());
                continue;
            }
        };
        plans.push((
            super::ref_operation::RefIntent::session(
                id,
                a.request_id(),
                a.member,
                "fork.sync",
                &target,
                old_oid,
                upstream,
            )
            .with_detail(json!({"source_repository_id":source_id})),
            name.to_owned(),
            false,
        ));
    }
    // Persist every business-ref intent before moving any ref. Final events,
    // PR refreshes and pipelines are recovered after the request transaction.
    let intents = plans
        .iter()
        .map(|(intent, _, _)| intent.clone())
        .collect::<Vec<_>>();
    let operation_ids = super::ref_operation::persist_intents(&a.pool, a.tenant, &intents)
        .await
        .map_err(|error| {
            Error::detail(
                StatusCode::CONFLICT,
                "ref_operation_pending",
                "引用存在待核对操作，暂停上游同步",
                json!({"reason":error}),
            )
        })?;
    let mut updated_branches = Vec::new();
    let mut added_tags = Vec::new();
    for ((intent, name, branch), _) in plans.iter().zip(&operation_ids) {
        let updated = super::ref_operation::update_ref(
            &fork_dir,
            &intent.ref_name,
            &intent.old_oid,
            &intent.new_oid,
        )
        .await
        .is_ok();
        match (branch, updated) {
            (true, true) => updated_branches.push(name.clone()),
            (true, false) => skipped_branches.push(name.clone()),
            (false, true) => added_tags.push(name.clone()),
            (false, false) => skipped_tags.push(name.clone()),
        }
    }
    let cleanup: Vec<String> = upstream_refs
        .keys()
        .filter(|reference| reference.starts_with("refs/upstream/"))
        .cloned()
        .collect();
    for reference in cleanup {
        let _ = git::git_ok(&fork_dir, &["update-ref", "-d", reference.as_str()]).await;
    }
    let copied = copy_lfs_objects(&mut a.tx, app.git_root(), a.tenant, source_id, id).await?;
    sqlx::query(
        "UPDATE repositories SET fork_source_commit_oid=$2,fork_synced_at=now(),updated_at=now()
         WHERE tenant_id=current_tenant() AND id=$1",
    )
    .bind(id)
    .bind(&upstream_oid)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO repository_events(tenant_id,repository_id,event_key,kind,
           actor_membership_id,payload)
         VALUES(current_tenant(),$1,$2,'fork.synced',$3,$4)",
    )
    .bind(id)
    .bind(format!("fork.synced:{}", Uuid::new_v4()))
    .bind(a.member)
    .bind(json!({
        "upstream_repository_id":source_id,
        "updated_branches":updated_branches,
        "skipped_branches":skipped_branches,
        "added_tags":added_tags,
    }))
    .execute(&mut *a.tx)
    .await?;
    let pool = a.pool.clone();
    let tenant = a.tenant;
    let request_id = a.finish_id("repository.fork.sync", id).await?;
    for operation_id in operation_ids {
        if let Err(error) =
            super::ref_operation::recover_operation(&pool, tenant, app.git_root(), operation_id)
                .await
        {
            tracing::error!("finalize fork sync operation {operation_id} failed: {error}");
        }
    }
    Ok(Json(ForkSynced {
        request_id,
        default_branch: access.row.default_branch.clone(),
        upstream_oid,
        updated_branches,
        skipped_branches,
        added_tags,
        skipped_tags,
        copied_lfs_objects: copied,
    }))
}
