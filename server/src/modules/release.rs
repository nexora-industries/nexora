use super::repository::{RepoAccess, field_error, git_internal, load_repo, repo_not_found};
use super::*;
use crate::git;
use axum::body::{Body, to_bytes};
use axum::extract::{Query, State};
use axum::http::header;
use axum::response::Response;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use utoipa::IntoParams;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(release_list, release_create))
        .routes(routes!(release_get, release_update))
        .routes(routes!(release_publish))
        .routes(routes!(release_withdraw))
        .routes(routes!(release_asset_upload))
        .routes(routes!(release_asset_download))
}

fn rank(access: &RepoAccess) -> u8 {
    access.role.as_deref().map(git::role_rank).unwrap_or(0)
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
struct ReleaseRow {
    id: Uuid,
    repository_id: Uuid,
    tag_name: String,
    name: String,
    body: String,
    draft: bool,
    prerelease: bool,
    target_commit_oid: String,
    previous_tag: Option<String>,
    changelog: String,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    published_at: Option<DateTime<Utc>>,
    published_by: Option<Uuid>,
    withdrawn_at: Option<DateTime<Utc>>,
    withdrawn_by: Option<Uuid>,
    external_source: String,
    external_author: String,
}

const RELEASE_SELECT: &str = "SELECT id,repository_id,tag_name,name,body,draft,prerelease,
    target_commit_oid,previous_tag,changelog,created_by,created_at,updated_at,
    published_at,published_by,withdrawn_at,withdrawn_by,external_source,external_author
    FROM releases";

async fn load_release(tx: &mut Tx, repo_id: Uuid, release_id: Uuid) -> Result<Option<ReleaseRow>> {
    Ok(sqlx::query_as(&format!(
        "{RELEASE_SELECT} WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2"
    ))
    .bind(repo_id)
    .bind(release_id)
    .fetch_optional(&mut **tx)
    .await?)
}

fn release_status(row: &ReleaseRow) -> &'static str {
    if row.withdrawn_at.is_some() {
        "withdrawn"
    } else if row.draft {
        "draft"
    } else {
        "published"
    }
}

#[derive(Serialize, ToSchema, FromRow)]
struct ReleaseAssetView {
    id: Uuid,
    name: String,
    size: i64,
    sha256: String,
    created_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
struct ReleaseView {
    id: Uuid,
    repository_id: Uuid,
    tag_name: String,
    name: String,
    body: String,
    draft: bool,
    prerelease: bool,
    status: String,
    target_commit_oid: String,
    previous_tag: Option<String>,
    changelog: String,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    published_at: Option<DateTime<Utc>>,
    published_by: Option<Uuid>,
    withdrawn_at: Option<DateTime<Utc>>,
    withdrawn_by: Option<Uuid>,
    external_source: String,
    external_author: String,
    asset_count: i64,
}

#[derive(Serialize, ToSchema)]
struct ReleaseDetail {
    id: Uuid,
    repository_id: Uuid,
    tag_name: String,
    name: String,
    body: String,
    draft: bool,
    prerelease: bool,
    status: String,
    target_commit_oid: String,
    previous_tag: Option<String>,
    changelog: String,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    published_at: Option<DateTime<Utc>>,
    published_by: Option<Uuid>,
    withdrawn_at: Option<DateTime<Utc>>,
    withdrawn_by: Option<Uuid>,
    assets: Vec<ReleaseAssetView>,
}

fn summary(row: &ReleaseRow, asset_count: i64) -> ReleaseView {
    ReleaseView {
        id: row.id,
        repository_id: row.repository_id,
        tag_name: row.tag_name.clone(),
        name: row.name.clone(),
        body: row.body.clone(),
        draft: row.draft,
        prerelease: row.prerelease,
        status: release_status(row).to_owned(),
        target_commit_oid: row.target_commit_oid.clone(),
        previous_tag: row.previous_tag.clone(),
        changelog: row.changelog.clone(),
        created_by: row.created_by,
        created_at: row.created_at,
        updated_at: row.updated_at,
        published_at: row.published_at,
        published_by: row.published_by,
        withdrawn_at: row.withdrawn_at,
        withdrawn_by: row.withdrawn_by,
        external_source: row.external_source.clone(),
        external_author: row.external_author.clone(),
        asset_count,
    }
}

#[utoipa::path(get,path="/repositories/{id}/releases",responses((status=200,body=[ReleaseView]),(status=403),(status=404)))]
async fn release_list(a: Auth, Path(id): Path<Uuid>) -> Result<Json<Vec<ReleaseView>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let can_see_drafts = access.row.admin_override || rank(&access) >= git::role_rank("maintainer");
    let rows: Vec<ReleaseRow> = sqlx::query_as(
        "SELECT id,repository_id,tag_name,name,body,draft,prerelease,
           target_commit_oid,previous_tag,changelog,created_by,created_at,
           updated_at,published_at,published_by,withdrawn_at,withdrawn_by
         FROM releases
         WHERE tenant_id=current_tenant() AND repository_id=$1
         ORDER BY created_at DESC,id DESC",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let mut releases = Vec::new();
    for row in rows {
        if row.draft && !can_see_drafts {
            continue;
        }
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM release_assets
             WHERE tenant_id=current_tenant() AND release_id=$1",
        )
        .bind(row.id)
        .fetch_one(&mut *tx)
        .await?;
        releases.push(summary(&row, count));
    }
    Ok(Json(releases))
}

#[derive(Deserialize, ToSchema)]
struct ReleaseInput {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    prerelease: Option<bool>,
    #[serde(default)]
    target_commit_oid: Option<String>,
    #[serde(default)]
    draft: Option<bool>,
}

#[derive(Serialize, ToSchema)]
struct ReleaseMutation {
    request_id: Uuid,
    release_id: Uuid,
    tag_name: String,
    status: String,
}

fn validate_tag_name(tag: &str) -> Result<()> {
    if !git::valid_branch_name(tag) {
        return Err(field_error("tag_name", "标签名称不合法"));
    }
    Ok(())
}

async fn previous_release(
    tx: &mut Tx,
    repo_id: Uuid,
    exclude: Uuid,
) -> Result<Option<(String, String, Option<DateTime<Utc>>)>> {
    Ok(sqlx::query_as(
        "SELECT tag_name,target_commit_oid,published_at FROM releases
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id<>$2
           AND draft=false AND withdrawn_at IS NULL AND published_at IS NOT NULL
         ORDER BY published_at DESC,id DESC LIMIT 1",
    )
    .bind(repo_id)
    .bind(exclude)
    .fetch_optional(&mut **tx)
    .await?)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

async fn ensure_archive_asset(
    app: &App,
    tx: &mut Tx,
    access: &RepoAccess,
    release: &ReleaseRow,
) -> Result<()> {
    let dir = git::repo_git_dir(app.git_root(), access.row.tenant_id, release.repository_id);
    let safe_tag = release.tag_name.replace('/', "-");
    let archive_name = format!("{}-{safe_tag}.tar.gz", access.row.path);
    let prefix = format!("{}-{safe_tag}/", access.row.path);
    let output = git::git(
        &dir,
        &[
            "archive",
            "--format=tar.gz",
            "--prefix",
            &prefix,
            &release.target_commit_oid,
        ],
        None,
        &[],
    )
    .await
    .map_err(|_| git_internal())?;
    if !output.status.success() {
        return Err(git_internal());
    }
    let storage_relative = format!(
        "releases/{}/{}/{}/{}",
        access.row.tenant_id, release.repository_id, release.id, archive_name
    );
    let destination = app.git_root().join(&storage_relative);
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent).map_err(|_| git_internal())?;
    }
    std::fs::write(&destination, &output.stdout).map_err(|_| git_internal())?;
    let checksum = sha256_hex(&output.stdout);
    sqlx::query(
        "INSERT INTO release_assets(tenant_id,repository_id,release_id,name,size,sha256,storage_path)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6)
         ON CONFLICT(tenant_id,release_id,name) DO UPDATE
           SET size=EXCLUDED.size,sha256=EXCLUDED.sha256,storage_path=EXCLUDED.storage_path",
    )
    .bind(release.repository_id)
    .bind(release.id)
    .bind(&archive_name)
    .bind(output.stdout.len() as i64)
    .bind(&checksum)
    .bind(&storage_relative)
    .execute(&mut **tx)
    .await?;
    let checksum_name = format!("{archive_name}.sha256");
    let checksum_content = format!("{checksum}  {archive_name}\n");
    let checksum_digest = sha256_hex(checksum_content.as_bytes());
    let checksum_relative = format!(
        "releases/{}/{}/{}/{}",
        access.row.tenant_id, release.repository_id, release.id, checksum_name
    );
    std::fs::write(
        app.git_root().join(&checksum_relative),
        checksum_content.as_bytes(),
    )
    .map_err(|_| git_internal())?;
    sqlx::query(
        "INSERT INTO release_assets(tenant_id,repository_id,release_id,name,size,sha256,storage_path)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6)
         ON CONFLICT(tenant_id,release_id,name) DO UPDATE
           SET size=EXCLUDED.size,sha256=EXCLUDED.sha256,storage_path=EXCLUDED.storage_path",
    )
    .bind(release.repository_id)
    .bind(release.id)
    .bind(&checksum_name)
    .bind(checksum_content.len() as i64)
    .bind(&checksum_digest)
    .bind(&checksum_relative)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn build_changelog(
    dir: &std::path::Path,
    tx: &mut Tx,
    repo_id: Uuid,
    release: &ReleaseRow,
    previous: Option<&(String, String, Option<DateTime<Utc>>)>,
) -> Result<(Option<String>, String)> {
    let mut changelog = String::new();
    let mut range = release.target_commit_oid.clone();
    if let Some((_, previous_oid, _)) = previous {
        range = format!("{previous_oid}..{}", release.target_commit_oid);
    }
    let log = git::git_text(
        dir,
        &[
            "log",
            "-n",
            "200",
            "--format=%H%x1f%an%x1f%ae%x1f%s%x1e",
            &range,
        ],
    )
    .await
    .unwrap_or_default();
    let mut contributors = Vec::new();
    let mut changes = Vec::new();
    for record in log.split('\x1e') {
        let record = record.trim_matches(['\n', '\r']);
        if record.is_empty() {
            continue;
        }
        let fields: Vec<&str> = record.split('\x1f').collect();
        if fields.len() < 4 {
            continue;
        }
        changes.push(format!("- {}（{}）", fields[3], fields[1]));
        let label = format!("{} <{}>", fields[1], fields[2]);
        if !contributors.contains(&label) {
            contributors.push(label);
        }
    }
    if !changes.is_empty() {
        changelog.push_str("## 变更\n");
        changelog.push_str(&changes.join("\n"));
        changelog.push('\n');
    }
    #[derive(FromRow)]
    struct MergedPull {
        number: i32,
        title: String,
        author_name: String,
        merged_at: Option<DateTime<Utc>>,
    }
    let since = previous.and_then(|(_, _, published_at)| *published_at);
    let pulls: Vec<MergedPull> = sqlx::query_as(
        "SELECT p.number,p.title,m.name author_name,p.merged_at
         FROM pull_requests p JOIN memberships m ON m.id=p.author_membership_id
         WHERE p.tenant_id=current_tenant() AND p.repository_id=$1 AND p.state='merged'
           AND ($2::timestamptz IS NULL OR p.merged_at > $2)
         ORDER BY p.number",
    )
    .bind(repo_id)
    .bind(since)
    .fetch_all(&mut **tx)
    .await?;
    if !pulls.is_empty() {
        changelog.push_str("\n## 合并请求\n");
        for pull in pulls {
            changelog.push_str(&format!(
                "- #{} {}（{}）\n",
                pull.number, pull.title, pull.author_name
            ));
            let _ = pull.merged_at;
        }
    }
    if !contributors.is_empty() {
        changelog.push_str("\n## 贡献者\n");
        for contributor in contributors {
            changelog.push_str(&format!("- {contributor}\n"));
        }
    }
    if changelog.trim().is_empty() {
        changelog.push_str("暂无变更\n");
    }
    Ok((previous.map(|(tag, _, _)| tag.clone()), changelog))
}

async fn publish_in_tx(
    app: &App,
    tx: &mut Tx,
    access: &RepoAccess,
    release_id: Uuid,
    actor: Uuid,
    request_id: Uuid,
) -> Result<(ReleaseRow, Option<Uuid>)> {
    let Some(release) = load_release(tx, access.row.id, release_id).await? else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "发行版不存在",
        ));
    };
    if !release.draft {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "发行版已发布或已撤回",
        ));
    }
    let dir = git::repo_git_dir(app.git_root(), access.row.tenant_id, access.row.id);
    let tag_ref = format!("refs/tags/{}", release.tag_name);
    let refs = git::all_refs(&dir).await.map_err(|_| git_internal())?;
    if refs.contains_key(&tag_ref) {
        let tag_commit = git::resolve_commit(&dir, &tag_ref)
            .await
            .map_err(|_| git_internal())?;
        if tag_commit != release.target_commit_oid {
            return Err(Error::new(
                StatusCode::CONFLICT,
                "conflict",
                "标签指向的提交与发行版提交不一致",
            ));
        }
    }
    let previous = previous_release(tx, access.row.id, release.id).await?;
    let (previous_tag, changelog) =
        build_changelog(&dir, tx, access.row.id, &release, previous.as_ref()).await?;
    ensure_archive_asset(app, tx, access, &release).await?;
    let tag_operation = if !refs.contains_key(&tag_ref) {
        let operation_id = super::ref_operation::persist_intent(
            app.pool(),
            access.row.tenant_id,
            super::ref_operation::RefIntent::session(
                access.row.id,
                request_id,
                actor,
                "tag.created",
                &tag_ref,
                git::ZERO_OID,
                &release.target_commit_oid,
            )
            .with_detail(json!({"release_id":release.id})),
        )
        .await
        .map_err(|_| git_internal())?;
        if super::ref_operation::update_ref(
            &dir,
            &tag_ref,
            git::ZERO_OID,
            &release.target_commit_oid,
        )
        .await
        .is_err()
        {
            let _ = super::ref_operation::recover_operation(
                app.pool(),
                access.row.tenant_id,
                app.git_root(),
                operation_id,
            )
            .await;
            return Err(git_internal());
        }
        Some(operation_id)
    } else {
        None
    };
    sqlx::query(
        "UPDATE releases SET draft=false,published_at=now(),published_by=$3,
           previous_tag=$4,changelog=$5,updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(access.row.id)
    .bind(release.id)
    .bind(actor)
    .bind(&previous_tag)
    .bind(&changelog)
    .execute(&mut **tx)
    .await?;
    // 发布后锁定标签，禁止移动或删除。
    let existing: Option<Value> = sqlx::query_scalar(
        "SELECT rules FROM ref_rules
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND pattern=$2",
    )
    .bind(access.row.id)
    .bind(&tag_ref)
    .fetch_optional(&mut **tx)
    .await?;
    let mut rule = existing
        .and_then(|value| serde_json::from_value::<git::RuleSet>(value).ok())
        .unwrap_or_default();
    rule.block_force = true;
    rule.block_delete = true;
    sqlx::query(
        "INSERT INTO ref_rules(tenant_id,repository_id,pattern,rules)
         VALUES(current_tenant(),$1,$2,$3)
         ON CONFLICT(tenant_id,repository_id,pattern)
         DO UPDATE SET rules=EXCLUDED.rules,updated_at=now()",
    )
    .bind(access.row.id)
    .bind(&tag_ref)
    .bind(serde_json::to_value(&rule).unwrap_or(Value::Null))
    .execute(&mut **tx)
    .await?;
    sqlx::query("UPDATE repositories SET rule_version=rule_version+1,updated_at=now() WHERE id=$1")
        .bind(access.row.id)
        .execute(&mut **tx)
        .await?;
    record_event(
        tx,
        access.row.id,
        "release.published",
        actor,
        json!({
            "release_id":release.id,
            "tag_name":release.tag_name,
            "target_commit_oid":release.target_commit_oid,
            "prerelease":release.prerelease,
        }),
    )
    .await?;
    let release = load_release(tx, access.row.id, release_id)
        .await?
        .ok_or_else(git_internal)?;
    Ok((release, tag_operation))
}

#[utoipa::path(post,path="/repositories/{id}/releases",request_body=ReleaseInput,responses((status=200,body=ReleaseMutation),(status=403),(status=404),(status=409),(status=422)))]
async fn release_create(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Json(input): Json<ReleaseInput>,
) -> Result<Json<ReleaseMutation>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    access.require_writable()?;
    let tag_name = input.tag_name.trim();
    validate_tag_name(tag_name)?;
    let name = input
        .name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(tag_name)
        .to_owned();
    if name.chars().count() > 200 {
        return Err(field_error("name", "发行版名称不能超过 200 个字符"));
    }
    let body = input.body.unwrap_or_default();
    if body.chars().count() > 100_000 {
        return Err(field_error("body", "发行说明过长"));
    }
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM releases
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND tag_name=$2",
    )
    .bind(id)
    .bind(tag_name)
    .fetch_optional(&mut *a.tx)
    .await?;
    if existing.is_some() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "该标签已存在发行版，修订请新建版本",
        ));
    }
    let dir = git::repo_git_dir(app.git_root(), access.row.tenant_id, id);
    let tag_ref = format!("refs/tags/{tag_name}");
    let refs = git::all_refs(&dir).await.map_err(|_| git_internal())?;
    let tag_target = if refs.contains_key(&tag_ref) {
        Some(
            git::resolve_commit(&dir, &tag_ref)
                .await
                .map_err(|_| git_internal())?,
        )
    } else {
        None
    };
    let target = match (tag_target.as_deref(), input.target_commit_oid.as_deref()) {
        (Some(existing), Some(expected)) => {
            let expected = expected.trim();
            if !git::valid_oid(expected) {
                return Err(field_error("target_commit_oid", "目标提交标识不合法"));
            }
            let expected = git::resolve_commit(&dir, expected)
                .await
                .map_err(|_| field_error("target_commit_oid", "目标提交不存在"))?;
            if expected != existing {
                return Err(field_error(
                    "target_commit_oid",
                    "标签指向的提交与指定的提交不一致",
                ));
            }
            existing.to_owned()
        }
        (Some(existing), None) => existing.to_owned(),
        (None, Some(expected)) => {
            let expected = expected.trim();
            if !git::valid_oid(expected) {
                return Err(field_error("target_commit_oid", "目标提交标识不合法"));
            }
            git::resolve_commit(&dir, expected)
                .await
                .map_err(|_| field_error("target_commit_oid", "目标提交不存在"))?
        }
        (None, None) => {
            return Err(field_error(
                "target_commit_oid",
                "标签不存在时必须指定目标提交",
            ));
        }
    };
    let release_id: Uuid = sqlx::query_scalar(
        "INSERT INTO releases(tenant_id,repository_id,tag_name,name,body,draft,prerelease,
           target_commit_oid,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,true,$5,$6,$7) RETURNING id",
    )
    .bind(id)
    .bind(tag_name)
    .bind(&name)
    .bind(&body)
    .bind(input.prerelease.unwrap_or(false))
    .bind(&target)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    let request_id = a.request_id();
    let tag_operation = if input.draft == Some(false) {
        let (_, operation) =
            publish_in_tx(&app, &mut a.tx, &access, release_id, a.member, request_id).await?;
        operation
    } else {
        None
    };
    let status: String = sqlx::query_scalar(
        "SELECT CASE WHEN draft THEN 'draft' ELSE 'published' END FROM releases WHERE id=$1",
    )
    .bind(release_id)
    .fetch_one(&mut *a.tx)
    .await?;
    let pool = a.pool.clone();
    let tenant = a.tenant;
    let request_id = a
        .finish_id("repository.release.create", format!("{id} {release_id}"))
        .await?;
    if let Some(operation_id) = tag_operation
        && let Err(error) =
            super::ref_operation::recover_operation(&pool, tenant, app.git_root(), operation_id)
                .await
    {
        tracing::error!("finalize release tag operation failed: {error}");
    }
    Ok(Json(ReleaseMutation {
        request_id,
        release_id,
        tag_name: tag_name.to_owned(),
        status,
    }))
}

#[utoipa::path(get,path="/repositories/{id}/releases/{release_id}",responses((status=200,body=ReleaseDetail),(status=403),(status=404)))]
async fn release_get(
    a: Auth,
    Path((id, release_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<ReleaseDetail>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let row = load_release(&mut tx, id, release_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "发行版不存在"))?;
    if row.draft && !(access.row.admin_override || rank(&access) >= git::role_rank("maintainer")) {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "发行版不存在",
        ));
    }
    let assets: Vec<ReleaseAssetView> = sqlx::query_as(
        "SELECT id,name,size,sha256,created_at FROM release_assets
         WHERE tenant_id=current_tenant() AND release_id=$1 ORDER BY name",
    )
    .bind(release_id)
    .fetch_all(&mut *tx)
    .await?;
    let status = release_status(&row).to_owned();
    Ok(Json(ReleaseDetail {
        id: row.id,
        repository_id: row.repository_id,
        tag_name: row.tag_name,
        name: row.name,
        body: row.body,
        draft: row.draft,
        prerelease: row.prerelease,
        status,
        target_commit_oid: row.target_commit_oid,
        previous_tag: row.previous_tag,
        changelog: row.changelog,
        created_by: row.created_by,
        created_at: row.created_at,
        updated_at: row.updated_at,
        published_at: row.published_at,
        published_by: row.published_by,
        withdrawn_at: row.withdrawn_at,
        withdrawn_by: row.withdrawn_by,
        assets,
    }))
}

#[derive(Deserialize, ToSchema)]
struct ReleaseUpdate {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    prerelease: Option<bool>,
}

#[utoipa::path(patch,path="/repositories/{id}/releases/{release_id}",request_body=ReleaseUpdate,responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn release_update(
    mut a: Auth,
    Path((id, release_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<ReleaseUpdate>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let row = load_release(&mut a.tx, id, release_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "发行版不存在"))?;
    if !row.draft {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "已发布或已撤回的发行版不能修改，修订请新建版本",
        ));
    }
    let name = match input.name {
        Some(value) => {
            let value = value.trim();
            if value.is_empty() || value.chars().count() > 200 {
                return Err(field_error("name", "发行版名称应为 1 到 200 个字符"));
            }
            value.to_owned()
        }
        None => row.name,
    };
    let body = match input.body {
        Some(value) => {
            if value.chars().count() > 100_000 {
                return Err(field_error("body", "发行说明过长"));
            }
            value
        }
        None => row.body,
    };
    sqlx::query(
        "UPDATE releases SET name=$3,body=$4,prerelease=$5,updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(release_id)
    .bind(&name)
    .bind(&body)
    .bind(input.prerelease.unwrap_or(row.prerelease))
    .execute(&mut *a.tx)
    .await?;
    a.finish("repository.release.update", format!("{id} {release_id}"))
        .await
}

#[utoipa::path(post,path="/repositories/{id}/releases/{release_id}/publish",responses((status=200,body=ReleaseMutation),(status=403),(status=404),(status=409)))]
async fn release_publish(
    mut a: Auth,
    State(app): State<App>,
    Path((id, release_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<ReleaseMutation>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let publish_request_id = a.request_id();
    let (row, tag_operation) = publish_in_tx(
        &app,
        &mut a.tx,
        &access,
        release_id,
        a.member,
        publish_request_id,
    )
    .await?;
    let pool = a.pool.clone();
    let tenant = a.tenant;
    let request_id = a
        .finish_id("repository.release.publish", format!("{id} {release_id}"))
        .await?;
    if let Some(operation_id) = tag_operation
        && let Err(error) =
            super::ref_operation::recover_operation(&pool, tenant, app.git_root(), operation_id)
                .await
    {
        tracing::error!("finalize release tag operation failed: {error}");
    }
    Ok(Json(ReleaseMutation {
        request_id,
        release_id,
        tag_name: row.tag_name,
        status: "published".to_owned(),
    }))
}

#[utoipa::path(post,path="/repositories/{id}/releases/{release_id}/withdraw",responses((status=200,body=Change),(status=403),(status=404),(status=409)))]
async fn release_withdraw(
    mut a: Auth,
    Path((id, release_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let row = load_release(&mut a.tx, id, release_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "发行版不存在"))?;
    if row.draft || row.withdrawn_at.is_some() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "只有已发布未撤回的发行版可以撤回",
        ));
    }
    sqlx::query(
        "UPDATE releases SET withdrawn_at=now(),withdrawn_by=$3,updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(release_id)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "release.withdrawn",
        a.member,
        json!({"release_id":release_id,"tag_name":row.tag_name}),
    )
    .await?;
    a.finish("repository.release.withdraw", format!("{id} {release_id}"))
        .await
}

#[derive(Deserialize, IntoParams)]
struct AssetQuery {
    name: String,
}

#[derive(Serialize, ToSchema)]
struct ReleaseAssetMutation {
    request_id: Uuid,
    asset_id: Uuid,
}

#[utoipa::path(put,path="/repositories/{id}/releases/{release_id}/assets",params(AssetQuery),responses((status=200,body=ReleaseAssetMutation),(status=403),(status=404),(status=409),(status=422)))]
async fn release_asset_upload(
    mut a: Auth,
    State(app): State<App>,
    Path((id, release_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<AssetQuery>,
    request: axum::extract::Request,
) -> Result<Json<ReleaseAssetMutation>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let row = load_release(&mut a.tx, id, release_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "发行版不存在"))?;
    if !row.draft {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "已发布发行版的附件不可覆盖",
        ));
    }
    let name = query.name.trim();
    if name.is_empty()
        || name.chars().count() > 200
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(field_error(
            "name",
            "附件名称只能包含字母、数字、短横线、下划线和点",
        ));
    }
    let bytes = to_bytes(request.into_body(), 512 * 1024 * 1024)
        .await
        .map_err(|_| field_error("body", "附件过大"))?;
    super::repository::ensure_repository_capacity(
        &mut a.tx,
        id,
        bytes.len() as i64,
        app.git_root(),
    )
    .await?;
    let digest = sha256_hex(&bytes);
    let relative = format!(
        "releases/{}/{}/{}/assets/{}-{}",
        access.row.tenant_id,
        id,
        release_id,
        Uuid::new_v4().simple(),
        name
    );
    let destination = app.git_root().join(&relative);
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent).map_err(|_| git_internal())?;
    }
    std::fs::write(&destination, &bytes).map_err(|_| git_internal())?;
    let asset_id: Uuid = sqlx::query_scalar(
        "INSERT INTO release_assets(tenant_id,repository_id,release_id,name,size,sha256,storage_path)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6)
         ON CONFLICT(tenant_id,release_id,name) DO UPDATE
           SET size=EXCLUDED.size,sha256=EXCLUDED.sha256,storage_path=EXCLUDED.storage_path
         RETURNING id",
    )
    .bind(id)
    .bind(release_id)
    .bind(name)
    .bind(bytes.len() as i64)
    .bind(&digest)
    .bind(&relative)
    .fetch_one(&mut *a.tx)
    .await?;
    let request_id = a
        .finish_id(
            "repository.release.asset",
            format!("{id} {release_id} {name}"),
        )
        .await?;
    Ok(Json(ReleaseAssetMutation {
        request_id,
        asset_id,
    }))
}

#[utoipa::path(get,path="/repositories/{id}/releases/{release_id}/assets/{asset_id}",responses((status=200),(status=403),(status=404)))]
async fn release_asset_download(
    a: Auth,
    State(app): State<App>,
    Path((id, release_id, asset_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<Response> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let release = load_release(&mut tx, id, release_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "发行版不存在"))?;
    if release.draft
        && !(access.row.admin_override || rank(&access) >= git::role_rank("maintainer"))
    {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "发行版不存在",
        ));
    }
    let asset: Option<(String, String)> = sqlx::query_as(
        "SELECT name,storage_path FROM release_assets
         WHERE tenant_id=current_tenant() AND release_id=$1 AND id=$2",
    )
    .bind(release_id)
    .bind(asset_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((name, storage_path)) = asset else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "发行附件不存在",
        ));
    };
    let file = tokio::fs::File::open(app.git_root().join(&storage_path))
        .await
        .map_err(|_| Error::new(StatusCode::NOT_FOUND, "not_found", "发行附件文件不存在"))?;
    let size = file
        .metadata()
        .await
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    let stream = futures_util::stream::unfold(file, |mut file| async move {
        let mut buffer = vec![0u8; 64 * 1024];
        match file.read(&mut buffer).await {
            Ok(0) => None,
            Ok(count) => {
                buffer.truncate(count);
                Some((Ok::<Vec<u8>, std::io::Error>(buffer), file))
            }
            Err(error) => Some((Err(error), file)),
        }
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, size)
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"", name.replace('"', "")),
        )
        .body(Body::from_stream(stream))
        .map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "发行附件下载失败",
            )
        })
}
