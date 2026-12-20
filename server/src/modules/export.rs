use super::repository::{field_error, load_repo, repo_not_found};
use super::*;
use crate::git;
use axum::body::Body;
use axum::extract::State;
use axum::http::header;
use axum::response::Response;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgPool};
use tokio::io::AsyncReadExt;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(export_list, export_create))
        .routes(routes!(export_get))
        .routes(routes!(export_download))
}

#[derive(Deserialize, ToSchema)]
struct ExportInput {
    #[serde(default)]
    include: Option<Value>,
}

#[derive(Serialize, ToSchema)]
struct ExportCreated {
    request_id: Uuid,
    export_id: Uuid,
}

#[derive(FromRow)]
struct ExportRow {
    id: Uuid,
    repository_id: Uuid,
    status: String,
    include: Value,
    archive_path: String,
    size: i64,
    sha256: String,
    error: String,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema)]
struct ExportView {
    id: Uuid,
    repository_id: Uuid,
    status: String,
    include: Value,
    size: i64,
    sha256: String,
    error: String,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    archive_available: bool,
}

fn view(row: ExportRow) -> ExportView {
    ExportView {
        id: row.id,
        repository_id: row.repository_id,
        status: row.status,
        include: row.include,
        size: row.size,
        sha256: row.sha256,
        error: row.error,
        created_by: row.created_by,
        created_at: row.created_at,
        updated_at: row.updated_at,
        started_at: row.started_at,
        finished_at: row.finished_at,
        archive_available: !row.archive_path.is_empty(),
    }
}

const EXPORT_SELECT: &str = "SELECT id,repository_id,status,include,archive_path,size,
    sha256,error,created_by,created_at,updated_at,started_at,finished_at
    FROM repository_exports";

async fn validate_include(include: Option<Value>) -> Result<Value> {
    let Some(include) = include else {
        return Ok(json!({}));
    };
    let Some(object) = include.as_object() else {
        return Err(field_error("include", "导出范围必须是 JSON 对象"));
    };
    for (key, value) in object {
        if !matches!(
            key.as_str(),
            "git" | "lfs" | "issues" | "pull_requests" | "wiki" | "releases"
        ) {
            return Err(field_error("include", "导出范围包含不支持的字段"));
        }
        if !value.is_boolean() {
            return Err(field_error("include", "导出范围字段必须为布尔值"));
        }
    }
    Ok(include)
}

fn include_flag(include: &Value, key: &str) -> bool {
    include.get(key).and_then(Value::as_bool).unwrap_or(true)
}

#[utoipa::path(post,path="/repositories/{id}/exports",request_body=ExportInput,responses((status=200,body=ExportCreated),(status=403),(status=404),(status=422)))]
async fn export_create(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<ExportInput>,
) -> Result<Json<ExportCreated>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let include = validate_include(input.include).await?;
    let export_id: Uuid = sqlx::query_scalar(
        "INSERT INTO repository_exports(tenant_id,repository_id,include,created_by)
         VALUES(current_tenant(),$1,$2,$3) RETURNING id",
    )
    .bind(id)
    .bind(&include)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    let request_id = a.finish_id("repository.export.create", export_id).await?;
    Ok(Json(ExportCreated {
        request_id,
        export_id,
    }))
}

#[utoipa::path(get,path="/repositories/{id}/exports",responses((status=200,body=[ExportView]),(status=403),(status=404)))]
async fn export_list(a: Auth, Path(id): Path<Uuid>) -> Result<Json<Vec<ExportView>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let rows: Vec<ExportRow> = sqlx::query_as(&format!(
        "{EXPORT_SELECT} WHERE tenant_id=current_tenant() AND repository_id=$1
         ORDER BY created_at DESC,id DESC LIMIT 100"
    ))
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows.into_iter().map(view).collect()))
}

#[utoipa::path(get,path="/repositories/{id}/exports/{export_id}",responses((status=200,body=ExportView),(status=403),(status=404)))]
async fn export_get(
    a: Auth,
    Path((id, export_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<ExportView>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let row: Option<ExportRow> = sqlx::query_as(&format!(
        "{EXPORT_SELECT} WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2"
    ))
    .bind(id)
    .bind(export_id)
    .fetch_optional(&mut *tx)
    .await?;
    let row =
        row.ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "导出任务不存在"))?;
    Ok(Json(view(row)))
}

#[utoipa::path(get,path="/repositories/{id}/exports/{export_id}/download",responses((status=200),(status=403),(status=404),(status=409)))]
async fn export_download(
    a: Auth,
    State(app): State<App>,
    Path((id, export_id)): Path<(Uuid, Uuid)>,
) -> Result<Response> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let row: Option<(String, String)> = sqlx::query_as(
        "SELECT status,archive_path FROM repository_exports
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(export_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((status, archive_path)) = row else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "导出任务不存在",
        ));
    };
    if status != "completed" || archive_path.is_empty() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "导出任务尚未完成",
        ));
    }
    let file = tokio::fs::File::open(app.git_root().join(&archive_path))
        .await
        .map_err(|_| Error::new(StatusCode::NOT_FOUND, "not_found", "导出归档不存在"))?;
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
        .header(header::CONTENT_TYPE, "application/gzip")
        .header(header::CONTENT_LENGTH, size)
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"repository-export-{export_id}.tar.gz\""),
        )
        .body(Body::from_stream(stream))
        .map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "导出下载失败",
            )
        })
}

fn sha256_file(path: &std::path::Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    let digest = Sha256::digest(&bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    Ok(hex)
}

fn collect_files(
    root: &std::path::Path,
    directory: &std::path::Path,
    out: &mut Vec<Value>,
) -> std::io::Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_files(root, &path, out)?;
        } else if path.is_file() {
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let size = entry.metadata()?.len() as i64;
            out.push(json!({
                "path":relative,
                "size":size,
                "sha256":sha256_file(&path)?,
            }));
        }
    }
    Ok(())
}

#[derive(FromRow)]
struct ExportReleaseAsset {
    id: Uuid,
    release_id: Uuid,
    name: String,
    size: i64,
    sha256: String,
    storage_path: String,
}

async fn build_export(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &std::path::Path,
    repository_id: Uuid,
    export_id: Uuid,
    include: &Value,
) -> std::result::Result<(String, i64, String), String> {
    let canonical_root = std::fs::canonicalize(git_root).map_err(|e| e.to_string())?;
    let temp_dir = canonical_root
        .join(".exports-tmp")
        .join(tenant.to_string())
        .join(export_id.to_string());
    let _ = std::fs::remove_dir_all(&temp_dir);
    std::fs::create_dir_all(temp_dir.join("git")).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(temp_dir.join("data")).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(temp_dir.join("lfs").join("objects")).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(temp_dir.join("releases")).map_err(|e| e.to_string())?;
    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
    crate::modules::scope(&mut tx, tenant)
        .await
        .map_err(|_| "无法设置租户上下文".to_owned())?;
    let repository: Option<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(r) - 'fork_source_repository_id' FROM repositories r
         WHERE r.tenant_id=current_tenant() AND r.id=$1",
    )
    .bind(repository_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    let Some(repository) = repository else {
        return Err("仓库不存在".to_owned());
    };
    let mut counts = serde_json::Map::new();
    async fn rows(
        tx: &mut Tx,
        sql: &str,
        repository_id: Uuid,
    ) -> std::result::Result<Vec<Value>, sqlx::Error> {
        sqlx::query_scalar(sql)
            .bind(repository_id)
            .fetch_all(&mut **tx)
            .await
    }
    if include_flag(include, "issues") {
        let issues = rows(
            &mut tx,
            "SELECT to_jsonb(t) FROM issues t WHERE t.tenant_id=current_tenant()
             AND t.repository_id=$1 ORDER BY t.number",
            repository_id,
        )
        .await
        .map_err(|e| e.to_string())?;
        let issue_comments = rows(
            &mut tx,
            "SELECT to_jsonb(t) FROM issue_comments t WHERE t.tenant_id=current_tenant()
             AND t.repository_id=$1 ORDER BY t.created_at,t.id",
            repository_id,
        )
        .await
        .map_err(|e| e.to_string())?;
        let issue_dependencies = rows(
            &mut tx,
            "SELECT to_jsonb(t) FROM issue_dependencies t WHERE t.tenant_id=current_tenant()
             AND t.repository_id=$1 ORDER BY t.issue_id,t.blocked_by_issue_id",
            repository_id,
        )
        .await
        .map_err(|e| e.to_string())?;
        let milestones = rows(
            &mut tx,
            "SELECT to_jsonb(t) FROM milestones t WHERE t.tenant_id=current_tenant()
             AND t.repository_id=$1 ORDER BY t.created_at,t.id",
            repository_id,
        )
        .await
        .map_err(|e| e.to_string())?;
        std::fs::write(
            temp_dir.join("data/issues.json"),
            serde_json::to_vec_pretty(&json!({
                "issues":issues,
                "comments":issue_comments,
                "dependencies":issue_dependencies,
                "milestones":milestones,
            }))
            .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        counts.insert("issues".to_owned(), json!(issues.len()));
        counts.insert("issue_comments".to_owned(), json!(issue_comments.len()));
    }
    if include_flag(include, "pull_requests") {
        let pulls = rows(
            &mut tx,
            "SELECT to_jsonb(t) FROM pull_requests t WHERE t.tenant_id=current_tenant()
             AND t.repository_id=$1 ORDER BY t.number",
            repository_id,
        )
        .await
        .map_err(|e| e.to_string())?;
        let reviews = rows(
            &mut tx,
            "SELECT to_jsonb(t) FROM pull_request_reviews t WHERE t.tenant_id=current_tenant()
             AND t.repository_id=$1 ORDER BY t.created_at,t.id",
            repository_id,
        )
        .await
        .map_err(|e| e.to_string())?;
        let review_comments = rows(
            &mut tx,
            "SELECT to_jsonb(t) FROM review_comments t WHERE t.tenant_id=current_tenant()
             AND t.repository_id=$1 ORDER BY t.created_at,t.id",
            repository_id,
        )
        .await
        .map_err(|e| e.to_string())?;
        let rounds = rows(
            &mut tx,
            "SELECT to_jsonb(t) FROM review_rounds t WHERE t.tenant_id=current_tenant()
             AND t.repository_id=$1 ORDER BY t.round,t.id",
            repository_id,
        )
        .await
        .map_err(|e| e.to_string())?;
        let linked_issues = rows(
            &mut tx,
            "SELECT to_jsonb(t) FROM pull_request_issues t WHERE t.tenant_id=current_tenant()
             AND t.repository_id=$1",
            repository_id,
        )
        .await
        .map_err(|e| e.to_string())?;
        std::fs::write(
            temp_dir.join("data/pull_requests.json"),
            serde_json::to_vec_pretty(&json!({
                "pull_requests":pulls,
                "reviews":reviews,
                "review_comments":review_comments,
                "review_rounds":rounds,
                "linked_issues":linked_issues,
            }))
            .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        counts.insert("pull_requests".to_owned(), json!(pulls.len()));
        counts.insert("pull_request_reviews".to_owned(), json!(reviews.len()));
    }
    if include_flag(include, "wiki") {
        let pages = rows(
            &mut tx,
            "SELECT to_jsonb(t) FROM wiki_pages t WHERE t.tenant_id=current_tenant()
             AND t.repository_id=$1 ORDER BY t.slug",
            repository_id,
        )
        .await
        .map_err(|e| e.to_string())?;
        let revisions = rows(
            &mut tx,
            "SELECT to_jsonb(t) FROM wiki_revisions t WHERE t.tenant_id=current_tenant()
             AND t.repository_id=$1 ORDER BY t.page_id,t.version",
            repository_id,
        )
        .await
        .map_err(|e| e.to_string())?;
        std::fs::write(
            temp_dir.join("data/wiki.json"),
            serde_json::to_vec_pretty(&json!({
                "pages":pages,
                "revisions":revisions,
            }))
            .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        counts.insert("wiki_pages".to_owned(), json!(pages.len()));
        counts.insert("wiki_revisions".to_owned(), json!(revisions.len()));
    }
    let mut release_asset_files = Vec::new();
    let mut release_files = 0;
    if include_flag(include, "releases") {
        let releases = rows(
            &mut tx,
            "SELECT to_jsonb(t) FROM releases t WHERE t.tenant_id=current_tenant()
             AND t.repository_id=$1 ORDER BY t.created_at,t.id",
            repository_id,
        )
        .await
        .map_err(|e| e.to_string())?;
        let assets: Vec<ExportReleaseAsset> = sqlx::query_as(
            "SELECT id,release_id,name,size,sha256,storage_path FROM release_assets
             WHERE tenant_id=current_tenant() AND repository_id=$1
             ORDER BY name,id",
        )
        .bind(repository_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        for asset in assets {
            let source = canonical_root.join(&asset.storage_path);
            let relative = format!("releases/{}/{}", asset.release_id, asset.name);
            if let Ok(bytes) = std::fs::read(&source) {
                let destination = temp_dir.join(&relative);
                if let Some(parent) = destination.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                std::fs::write(&destination, bytes).map_err(|e| e.to_string())?;
                release_files += 1;
            }
            release_asset_files.push(json!({
                "id":asset.id,
                "release_id":asset.release_id,
                "name":asset.name,
                "size":asset.size,
                "sha256":asset.sha256,
                "file":relative,
            }));
        }
        std::fs::write(
            temp_dir.join("data/releases.json"),
            serde_json::to_vec_pretty(&json!({
                "releases":releases,
                "assets":release_asset_files,
            }))
            .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        counts.insert("releases".to_owned(), json!(releases.len()));
        counts.insert("release_assets".to_owned(), json!(release_files));
    }
    let mut lfs_count = 0;
    if include_flag(include, "lfs") {
        let objects: Vec<(String, i64)> = sqlx::query_as(
            "SELECT oid,size FROM lfs_objects
             WHERE tenant_id=current_tenant() AND repository_id=$1 ORDER BY oid",
        )
        .bind(repository_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        let mut exported_objects = Vec::new();
        for (oid, size) in objects {
            let source = canonical_root
                .join("lfs")
                .join(tenant.to_string())
                .join(repository_id.to_string())
                .join(&oid[..2])
                .join(&oid);
            if std::fs::copy(&source, temp_dir.join("lfs").join("objects").join(&oid)).is_ok() {
                exported_objects.push(json!({"oid":oid,"size":size}));
                lfs_count += 1;
            }
        }
        std::fs::write(
            temp_dir.join("data/lfs.json"),
            serde_json::to_vec_pretty(&json!({"objects":exported_objects}))
                .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        counts.insert("lfs_objects".to_owned(), json!(lfs_count));
    }
    let dir = git::repo_git_dir(&canonical_root, tenant, repository_id);
    let refs = git::all_refs(&dir).await?;
    let mut git_bundle = false;
    if include_flag(include, "git") && !refs.is_empty() {
        let bundle = temp_dir.join("git").join("repository.bundle");
        let output = git::git(
            &dir,
            &["bundle", "create", &bundle.to_string_lossy(), "--all"],
            None,
            &[],
        )
        .await?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
        }
        git_bundle = true;
    }
    std::fs::write(
        temp_dir.join("data/repository.json"),
        serde_json::to_vec_pretty(&json!({"repository":repository})).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    counts.insert("git_bundle".to_owned(), json!(git_bundle));
    let mut files = Vec::new();
    collect_files(&temp_dir, &temp_dir, &mut files).map_err(|e| e.to_string())?;
    let manifest = json!({
        "format":"nexora-repository-export/1",
        "generated_at":Utc::now(),
        "repository":repository,
        "counts":counts,
        "files":files,
        "excluded":["token","ssh_key","webhook_secret","environment_secret","provider_key"],
    });
    std::fs::write(
        temp_dir.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let relative_archive = format!("exports/{}/{}/{}.tar.gz", tenant, repository_id, export_id);
    let archive = canonical_root.join(&relative_archive);
    if let Some(parent) = archive.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let output = tokio::process::Command::new("tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(&temp_dir)
        .arg(".")
        .output()
        .await
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    let size = std::fs::metadata(&archive)
        .map_err(|e| e.to_string())?
        .len() as i64;
    let sha256 = sha256_file(&archive).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&temp_dir);
    Ok((relative_archive, size, sha256))
}

async fn finish_export(
    pool: &PgPool,
    tenant: Uuid,
    export_id: Uuid,
    repository_id: Uuid,
    created_by: Uuid,
    result: std::result::Result<(String, i64, String), String>,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let mut tx = pool.begin().await?;
    crate::modules::scope(&mut tx, tenant)
        .await
        .map_err(|_| "无法设置租户上下文")?;
    match result {
        Ok((path, size, sha256)) => {
            sqlx::query(
                "UPDATE repository_exports SET status='completed',archive_path=$3,size=$4,
                   sha256=$5,error='',finished_at=now(),updated_at=now()
                 WHERE tenant_id=current_tenant() AND id=$1 AND repository_id=$2",
            )
            .bind(export_id)
            .bind(repository_id)
            .bind(&path)
            .bind(size)
            .bind(&sha256)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO repository_events(tenant_id,repository_id,event_key,kind,
                   actor_membership_id,payload)
                 VALUES(current_tenant(),$1,$2,'export.completed',$3,$4)",
            )
            .bind(repository_id)
            .bind(format!("export.completed:{export_id}"))
            .bind(created_by)
            .bind(json!({"export_id":export_id,"size":size,"sha256":sha256}))
            .execute(&mut *tx)
            .await?;
        }
        Err(error) => {
            let error: String = error.chars().take(2000).collect();
            sqlx::query(
                "UPDATE repository_exports SET status='failed',error=$3,
                   finished_at=now(),updated_at=now()
                 WHERE tenant_id=current_tenant() AND id=$1 AND repository_id=$2",
            )
            .bind(export_id)
            .bind(repository_id)
            .bind(&error)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO repository_events(tenant_id,repository_id,event_key,kind,
                   actor_membership_id,payload)
                 VALUES(current_tenant(),$1,$2,'export.failed',$3,$4)",
            )
            .bind(repository_id)
            .bind(format!("export.failed:{export_id}:{}", Uuid::new_v4()))
            .bind(created_by)
            .bind(json!({"export_id":export_id,"error":error}))
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

/// 由 worker 处理导出任务，一次最多处理 1 个。
pub(crate) async fn process_exports(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &std::path::Path,
) -> std::result::Result<usize, Box<dyn std::error::Error>> {
    let mut tx = pool.begin().await?;
    crate::modules::scope(&mut tx, tenant)
        .await
        .map_err(|_| "无法设置租户上下文")?;
    #[derive(FromRow)]
    struct PendingExport {
        id: Uuid,
        repository_id: Uuid,
        include: Value,
        created_by: Uuid,
    }
    let job: Option<PendingExport> = sqlx::query_as(
        "SELECT id,repository_id,include,created_by FROM repository_exports
         WHERE tenant_id=current_tenant() AND status='queued'
         ORDER BY created_at,id LIMIT 1 FOR UPDATE SKIP LOCKED",
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(job) = job else {
        tx.commit().await?;
        return Ok(0);
    };
    sqlx::query(
        "UPDATE repository_exports SET status='running',started_at=now(),updated_at=now()
         WHERE tenant_id=current_tenant() AND id=$1",
    )
    .bind(job.id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let result = build_export(
        pool,
        tenant,
        git_root,
        job.repository_id,
        job.id,
        &job.include,
    )
    .await;
    finish_export(
        pool,
        tenant,
        job.id,
        job.repository_id,
        job.created_by,
        result,
    )
    .await?;
    Ok(1)
}
