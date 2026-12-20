use super::repository::{field_error, load_repo, repo_not_found};
use super::*;
use crate::git;
use axum::extract::State;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgPool};

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(mirror_list, mirror_create))
        .routes(routes!(mirror_update, mirror_delete))
        .routes(routes!(mirror_sync))
}

fn valid_url(value: &str) -> Result<reqwest::Url> {
    let parsed = reqwest::Url::parse(value).map_err(|_| field_error("url", "镜像地址不合法"))?;
    if !matches!(parsed.scheme(), "http" | "https" | "ssh") || parsed.host_str().is_none() {
        return Err(field_error(
            "url",
            "镜像地址必须使用 http、https 或 ssh 协议",
        ));
    }
    if parsed.password().is_some() {
        return Err(field_error(
            "url",
            "镜像地址不能包含密码，请使用访问令牌字段",
        ));
    }
    if value.chars().count() > 2000 {
        return Err(field_error("url", "镜像地址过长"));
    }
    Ok(parsed)
}

fn validate_branches(branches: Vec<String>) -> Result<Vec<String>> {
    if branches.len() > 100 {
        return Err(field_error("branches", "分支范围不能超过 100 个"));
    }
    let mut result = Vec::new();
    for branch in branches {
        let branch = branch.trim().to_owned();
        if branch.is_empty() {
            continue;
        }
        if branch.contains('*') || !git::valid_branch_name(&branch) {
            return Err(field_error(
                "branches",
                "分支名称不合法；镜像同步仅支持精确分支名称",
            ));
        }
        if !result.contains(&branch) {
            result.push(branch);
        }
    }
    Ok(result)
}

async fn sync_read_only(tx: &mut Tx, repo_id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE repositories r SET mirror_read_only=EXISTS(
           SELECT 1 FROM repository_mirrors m
           WHERE m.tenant_id=r.tenant_id AND m.repository_id=r.id AND m.direction='pull'
         ),updated_at=now()
         WHERE r.tenant_id=current_tenant() AND r.id=$1",
    )
    .bind(repo_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[derive(FromRow)]
struct MirrorRow {
    id: Uuid,
    repository_id: Uuid,
    direction: String,
    url: String,
    branches: Vec<String>,
    include_tags: bool,
    interval_seconds: i32,
    enabled: bool,
    status: String,
    last_error: String,
    last_sync_at: Option<DateTime<Utc>>,
    next_sync_at: DateTime<Utc>,
    last_oid: Option<String>,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    credential_configured: bool,
}

#[derive(Serialize, ToSchema)]
struct MirrorView {
    id: Uuid,
    repository_id: Uuid,
    direction: String,
    url: String,
    branches: Vec<String>,
    include_tags: bool,
    interval_seconds: i32,
    enabled: bool,
    status: String,
    last_error: String,
    last_sync_at: Option<DateTime<Utc>>,
    next_sync_at: DateTime<Utc>,
    last_oid: Option<String>,
    credential_configured: bool,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

fn view(row: MirrorRow) -> MirrorView {
    MirrorView {
        id: row.id,
        repository_id: row.repository_id,
        direction: row.direction,
        url: row.url,
        branches: row.branches,
        include_tags: row.include_tags,
        interval_seconds: row.interval_seconds,
        enabled: row.enabled,
        status: row.status,
        last_error: row.last_error,
        last_sync_at: row.last_sync_at,
        next_sync_at: row.next_sync_at,
        last_oid: row.last_oid,
        credential_configured: row.credential_configured,
        created_by: row.created_by,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

const MIRROR_SELECT: &str = "SELECT id,repository_id,direction,url,branches,include_tags,
    interval_seconds,enabled,status,last_error,last_sync_at,next_sync_at,last_oid,
    created_by,created_at,updated_at,(token_encrypted IS NOT NULL) credential_configured
    FROM repository_mirrors";

async fn load_mirror(tx: &mut Tx, repo_id: Uuid, mirror_id: Uuid) -> Result<Option<MirrorRow>> {
    Ok(sqlx::query_as(&format!(
        "{MIRROR_SELECT} WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2"
    ))
    .bind(repo_id)
    .bind(mirror_id)
    .fetch_optional(&mut **tx)
    .await?)
}

#[utoipa::path(get,path="/repositories/{id}/mirrors",responses((status=200,body=[MirrorView]),(status=403),(status=404)))]
async fn mirror_list(a: Auth, Path(id): Path<Uuid>) -> Result<Json<Vec<MirrorView>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let rows: Vec<MirrorRow> = sqlx::query_as(&format!(
        "{MIRROR_SELECT} WHERE tenant_id=current_tenant() AND repository_id=$1
         ORDER BY created_at,id"
    ))
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows.into_iter().map(view).collect()))
}

#[derive(Deserialize, ToSchema)]
struct MirrorInput {
    direction: String,
    url: String,
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    branches: Option<Vec<String>>,
    #[serde(default)]
    include_tags: Option<bool>,
    #[serde(default)]
    interval_seconds: Option<i32>,
    #[serde(default)]
    enabled: Option<bool>,
}

#[derive(Serialize, ToSchema)]
struct MirrorCreated {
    request_id: Uuid,
    mirror_id: Uuid,
}

#[utoipa::path(post,path="/repositories/{id}/mirrors",request_body=MirrorInput,responses((status=200,body=MirrorCreated),(status=403),(status=404),(status=422)))]
async fn mirror_create(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Json(input): Json<MirrorInput>,
) -> Result<Json<MirrorCreated>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    if access.row.archived {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "仓库已归档，停止写入",
        ));
    }
    let direction = input.direction.trim();
    if !matches!(direction, "pull" | "push") {
        return Err(field_error("direction", "镜像方向只能是 pull 或 push"));
    }
    let url = input.url.trim();
    valid_url(url)?;
    let branches = validate_branches(input.branches.unwrap_or_default())?;
    let include_tags = input.include_tags.unwrap_or(true);
    let interval_seconds = input.interval_seconds.unwrap_or(300);
    if !(0..=604_800).contains(&interval_seconds) {
        return Err(field_error(
            "interval_seconds",
            "同步间隔应在 0 到 604800 秒之间",
        ));
    }
    let token = input
        .token
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    if token
        .as_ref()
        .is_some_and(|value| value.chars().count() > 500)
    {
        return Err(field_error("token", "访问令牌过长"));
    }
    let key = super::deploy::secret_key(&app)?;
    let mirror_id: Uuid = sqlx::query_scalar(
        "INSERT INTO repository_mirrors(tenant_id,repository_id,direction,url,
           token_encrypted,branches,include_tags,interval_seconds,enabled,created_by)
         VALUES(current_tenant(),$1,$2,$3,
           CASE WHEN $4::text IS NULL THEN NULL ELSE pgp_sym_encrypt($4,$5) END,
           $6,$7,$8,$9,$10) RETURNING id",
    )
    .bind(id)
    .bind(direction)
    .bind(url)
    .bind(token.as_deref())
    .bind(&key)
    .bind(&branches)
    .bind(include_tags)
    .bind(interval_seconds)
    .bind(input.enabled.unwrap_or(true))
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    sync_read_only(&mut a.tx, id).await?;
    let request_id = a.finish_id("repository.mirror.create", mirror_id).await?;
    Ok(Json(MirrorCreated {
        request_id,
        mirror_id,
    }))
}

#[derive(Deserialize, ToSchema)]
struct MirrorUpdate {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    branches: Option<Vec<String>>,
    #[serde(default)]
    include_tags: Option<bool>,
    #[serde(default)]
    interval_seconds: Option<i32>,
    #[serde(default)]
    enabled: Option<bool>,
}

#[utoipa::path(patch,path="/repositories/{id}/mirrors/{mirror_id}",request_body=MirrorUpdate,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn mirror_update(
    mut a: Auth,
    State(app): State<App>,
    Path((id, mirror_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<MirrorUpdate>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let mirror = load_mirror(&mut a.tx, id, mirror_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "镜像不存在"))?;
    let url = match input.url {
        Some(value) => {
            let value = value.trim().to_owned();
            valid_url(&value)?;
            value
        }
        None => mirror.url,
    };
    let branches = match input.branches {
        Some(values) => validate_branches(values)?,
        None => mirror.branches,
    };
    let include_tags = input.include_tags.unwrap_or(mirror.include_tags);
    let interval_seconds = input.interval_seconds.unwrap_or(mirror.interval_seconds);
    if !(0..=604_800).contains(&interval_seconds) {
        return Err(field_error(
            "interval_seconds",
            "同步间隔应在 0 到 604800 秒之间",
        ));
    }
    let enabled = input.enabled.unwrap_or(mirror.enabled);
    if let Some(token) = input
        .token
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if token.chars().count() > 500 {
            return Err(field_error("token", "访问令牌过长"));
        }
        let key = super::deploy::secret_key(&app)?;
        sqlx::query(
            "UPDATE repository_mirrors SET token_encrypted=pgp_sym_encrypt($3,$4)
             WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
        )
        .bind(id)
        .bind(mirror_id)
        .bind(token)
        .bind(&key)
        .execute(&mut *a.tx)
        .await?;
    }
    sqlx::query(
        "UPDATE repository_mirrors SET url=$3,branches=$4,include_tags=$5,
           interval_seconds=$6,enabled=$7,
           status=CASE WHEN $8 THEN 'idle' ELSE status END,
           next_sync_at=CASE WHEN $8 THEN now() ELSE next_sync_at END,
           updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(mirror_id)
    .bind(&url)
    .bind(&branches)
    .bind(include_tags)
    .bind(interval_seconds)
    .bind(enabled)
    .bind(enabled)
    .execute(&mut *a.tx)
    .await?;
    sync_read_only(&mut a.tx, id).await?;
    a.finish("repository.mirror.update", mirror_id).await
}

#[utoipa::path(delete,path="/repositories/{id}/mirrors/{mirror_id}",responses((status=200,body=Change),(status=403),(status=404)))]
async fn mirror_delete(
    mut a: Auth,
    Path((id, mirror_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let removed = sqlx::query(
        "DELETE FROM repository_mirrors
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(mirror_id)
    .execute(&mut *a.tx)
    .await?
    .rows_affected();
    if removed == 0 {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "镜像不存在"));
    }
    sync_read_only(&mut a.tx, id).await?;
    a.finish("repository.mirror.delete", mirror_id).await
}

#[utoipa::path(post,path="/repositories/{id}/mirrors/{mirror_id}/sync",responses((status=200,body=Change),(status=403),(status=404)))]
async fn mirror_sync(
    mut a: Auth,
    Path((id, mirror_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let updated = sqlx::query(
        "UPDATE repository_mirrors SET enabled=true,status='idle',last_error='',
           next_sync_at=now(),updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(mirror_id)
    .execute(&mut *a.tx)
    .await?
    .rows_affected();
    if updated == 0 {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "镜像不存在"));
    }
    sync_read_only(&mut a.tx, id).await?;
    a.finish("repository.mirror.sync", mirror_id).await
}

fn auth_url(source_url: &str, token: Option<&str>) -> std::result::Result<String, String> {
    let mut url = reqwest::Url::parse(source_url).map_err(|_| "镜像地址不合法".to_owned())?;
    if let Some(token) = token
        && matches!(url.scheme(), "http" | "https")
    {
        url.set_username("token")
            .map_err(|_| "镜像地址不支持凭据".to_owned())?;
        url.set_password(Some(token))
            .map_err(|_| "镜像地址不支持凭据".to_owned())?;
    }
    Ok(url.to_string())
}

fn looks_paused(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    [
        "non-fast-forward",
        "fetch first",
        "rejected",
        "authentication failed",
        "could not read username",
        "permission denied",
        "repository not found",
        "401",
        "403",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

#[allow(clippy::too_many_arguments)]
async fn run_pull(
    pool: &PgPool,
    git_root: &std::path::Path,
    tenant: Uuid,
    repository_id: Uuid,
    mirror_id: Uuid,
    actor: Uuid,
    url: &str,
    token: Option<&str>,
    branches: &[String],
    include_tags: bool,
    default_branch: &str,
) -> std::result::Result<Option<String>, String> {
    let dir = git::repo_git_dir(git_root, tenant, repository_id);
    let lock = git::push_lock(repository_id);
    let _guard = lock.lock().await;
    super::ref_operation::recover_pending_for_repository(
        pool,
        tenant,
        git_root,
        repository_id,
        "mirror.pull",
    )
    .await?;
    let auth = auth_url(url, token)?;
    let mut args: Vec<String> = vec![
        "fetch".to_owned(),
        "--quiet".to_owned(),
        "--force".to_owned(),
        "--prune".to_owned(),
        "--no-tags".to_owned(),
        auth,
    ];
    if branches.is_empty() {
        args.push("+refs/heads/*:refs/mirror/heads/*".to_owned());
    } else {
        for branch in branches {
            args.push(format!("+refs/heads/{branch}:refs/mirror/heads/{branch}"));
        }
    }
    if include_tags {
        args.push("+refs/tags/*:refs/mirror/tags/*".to_owned());
    }
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = git::git(&dir, &arg_refs, None, &[]).await?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    let refs = git::all_refs(&dir).await?;
    let mut staged: Vec<(String, String)> = refs
        .iter()
        .filter_map(|(staging, oid)| {
            let (reference, selected) =
                if let Some(branch) = staging.strip_prefix("refs/mirror/heads/") {
                    (
                        format!("refs/heads/{branch}"),
                        branches.is_empty() || branches.iter().any(|item| item == branch),
                    )
                } else {
                    let tag = staging.strip_prefix("refs/mirror/tags/")?;
                    (format!("refs/tags/{tag}"), include_tags)
                };
            selected.then_some((reference, oid.clone()))
        })
        .filter(|(reference, oid)| refs.get(reference) != Some(oid))
        .collect();
    staged.sort_by(|left, right| left.0.cmp(&right.0));
    let request_id = Uuid::new_v4();
    let intents: Vec<super::ref_operation::RefIntent> = staged
        .into_iter()
        .map(|(reference, new_oid)| {
            let old_oid = refs
                .get(&reference)
                .cloned()
                .unwrap_or_else(|| git::ZERO_OID.to_owned());
            super::ref_operation::RefIntent::session(
                repository_id,
                request_id,
                actor,
                "mirror.pull",
                reference,
                old_oid,
                new_oid,
            )
            .with_detail(json!({"mirror_id":mirror_id}))
        })
        .collect();
    let ids = super::ref_operation::persist_intents(pool, tenant, &intents).await?;
    for (operation_id, intent) in ids.into_iter().zip(&intents) {
        super::ref_operation::apply_intent(pool, tenant, git_root, &dir, operation_id, intent)
            .await?;
    }
    // Staging refs are implementation details, not business refs. A later
    // --prune rebuild also cleans anything left by an interrupted attempt.
    for reference in refs.keys().filter(|name| name.starts_with("refs/mirror/")) {
        let _ = git::git(&dir, &["update-ref", "-d", reference], None, &[]).await;
    }
    let refs = git::all_refs(&dir).await?;
    Ok(refs
        .get(&format!("refs/heads/{default_branch}"))
        .cloned()
        .or_else(|| {
            refs.iter()
                .find(|(reference, _)| reference.starts_with("refs/heads/"))
                .map(|(_, oid)| oid.clone())
        }))
}

#[allow(clippy::too_many_arguments)]
async fn run_push(
    git_root: &std::path::Path,
    tenant: Uuid,
    repository_id: Uuid,
    url: &str,
    token: Option<&str>,
    branches: &[String],
    include_tags: bool,
    default_branch: &str,
) -> std::result::Result<Option<String>, String> {
    let dir = git::repo_git_dir(git_root, tenant, repository_id);
    let refs = git::all_refs(&dir).await?;
    let auth = auth_url(url, token)?;
    let mut args: Vec<String> = vec!["push".to_owned(), "--quiet".to_owned(), auth];
    let selected: Vec<&String> = refs
        .keys()
        .filter(|reference| reference.starts_with("refs/heads/"))
        .filter(|reference| {
            branches.is_empty()
                || branches
                    .iter()
                    .any(|branch| reference.as_str() == format!("refs/heads/{branch}"))
        })
        .collect();
    for reference in selected {
        args.push(format!("{reference}:{reference}"));
    }
    if include_tags {
        let has_tags = refs
            .keys()
            .any(|reference| reference.starts_with("refs/tags/"));
        if has_tags {
            args.push("+refs/tags/*:refs/tags/*".to_owned());
        }
    }
    if args.len() == 3 {
        return Ok(None);
    }
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = git::git(&dir, &arg_refs, None, &[]).await?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    Ok(refs.get(&format!("refs/heads/{default_branch}")).cloned())
}

struct MirrorOutcome {
    status: &'static str,
    last_oid: Option<String>,
    error: String,
}

async fn finish_mirror(
    pool: &PgPool,
    tenant: Uuid,
    mirror_id: Uuid,
    repository_id: Uuid,
    outcome: MirrorOutcome,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let mut tx = pool.begin().await?;
    crate::modules::scope(&mut tx, tenant)
        .await
        .map_err(|_| "无法设置租户上下文")?;
    match outcome.status {
        "idle" => {
            sqlx::query(
                "UPDATE repository_mirrors SET status='idle',last_error='',
                   last_sync_at=now(),last_oid=$3,
                   next_sync_at=CASE WHEN interval_seconds>0
                     THEN now()+make_interval(secs => interval_seconds)
                     ELSE now()+interval '100 years' END,
                   updated_at=now()
                 WHERE tenant_id=current_tenant() AND id=$1 AND repository_id=$2",
            )
            .bind(mirror_id)
            .bind(repository_id)
            .bind(outcome.last_oid)
            .execute(&mut *tx)
            .await?;
        }
        "paused" => {
            sqlx::query(
                "UPDATE repository_mirrors SET status='paused',enabled=false,
                   last_error=$3,last_sync_at=now(),updated_at=now()
                 WHERE tenant_id=current_tenant() AND id=$1 AND repository_id=$2",
            )
            .bind(mirror_id)
            .bind(repository_id)
            .bind(&outcome.error)
            .execute(&mut *tx)
            .await?;
        }
        _ => {
            sqlx::query(
                "UPDATE repository_mirrors SET status='error',last_error=$3,
                   next_sync_at=CASE WHEN interval_seconds>0
                     THEN now()+make_interval(secs => GREATEST(interval_seconds,60))
                     ELSE now()+interval '100 years' END,
                   updated_at=now()
                 WHERE tenant_id=current_tenant() AND id=$1 AND repository_id=$2",
            )
            .bind(mirror_id)
            .bind(repository_id)
            .bind(&outcome.error)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

/// 由 worker 同步到期镜像，一次最多处理 2 个。
pub(crate) async fn process_mirrors(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &std::path::Path,
) -> std::result::Result<usize, Box<dyn std::error::Error>> {
    let key = super::deploy::secret_key_at(git_root)
        .map_err(|_| std::io::Error::other("无法读取镜像密钥"))?;
    let mut processed = 0;
    while processed < 2 {
        let mut tx = pool.begin().await?;
        crate::modules::scope(&mut tx, tenant)
            .await
            .map_err(|_| "无法设置租户上下文")?;
        #[derive(FromRow)]
        struct PendingMirror {
            id: Uuid,
            repository_id: Uuid,
            direction: String,
            url: String,
            token: Option<String>,
            branches: Vec<String>,
            include_tags: bool,
            default_branch: String,
            created_by: Uuid,
        }
        let mirror: Option<PendingMirror> = sqlx::query_as(
            "SELECT m.id,m.repository_id,m.direction,m.url,
               CASE WHEN m.token_encrypted IS NULL THEN NULL
                    ELSE pgp_sym_decrypt(m.token_encrypted,$1)::text END token,
               m.branches,m.include_tags,r.default_branch,m.created_by
             FROM repository_mirrors m JOIN repositories r
               ON r.tenant_id=m.tenant_id AND r.id=m.repository_id
             WHERE m.tenant_id=current_tenant() AND m.enabled
               AND m.status IN ('idle','error') AND m.next_sync_at<=now()
             ORDER BY m.next_sync_at,m.id LIMIT 1 FOR UPDATE OF m SKIP LOCKED",
        )
        .bind(&key)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(mirror) = mirror else {
            tx.commit().await?;
            break;
        };
        sqlx::query(
            "UPDATE repository_mirrors SET status='syncing',updated_at=now()
             WHERE tenant_id=current_tenant() AND id=$1",
        )
        .bind(mirror.id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        let result = if mirror.direction == "pull" {
            run_pull(
                pool,
                git_root,
                tenant,
                mirror.repository_id,
                mirror.id,
                mirror.created_by,
                &mirror.url,
                mirror.token.as_deref(),
                &mirror.branches,
                mirror.include_tags,
                &mirror.default_branch,
            )
            .await
        } else {
            run_push(
                git_root,
                tenant,
                mirror.repository_id,
                &mirror.url,
                mirror.token.as_deref(),
                &mirror.branches,
                mirror.include_tags,
                &mirror.default_branch,
            )
            .await
        };
        let outcome = match result {
            Ok(last_oid) => MirrorOutcome {
                status: "idle",
                last_oid,
                error: String::new(),
            },
            Err(error) => {
                let error = if let Some(token) = mirror.token.as_deref() {
                    error.replace(token, "***")
                } else {
                    error
                };
                let paused = looks_paused(&error);
                MirrorOutcome {
                    status: if paused { "paused" } else { "error" },
                    last_oid: None,
                    error: error.chars().take(2000).collect(),
                }
            }
        };
        finish_mirror(pool, tenant, mirror.id, mirror.repository_id, outcome).await?;
        processed += 1;
    }
    Ok(processed)
}
