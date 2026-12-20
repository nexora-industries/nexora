use super::repository::{field_error, git_internal, load_repo, repo_not_found};
use super::*;
use crate::git;
use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::Response;
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha512};
use tokio::io::AsyncReadExt;
use utoipa::IntoParams;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(package_list, package_publish))
        .routes(routes!(package_get))
        .routes(routes!(package_version_withdraw))
        .routes(routes!(package_version_deprecate))
        .routes(routes!(package_version_download))
        .routes(routes!(npm_get))
        .routes(routes!(pypi_simple_index))
        .routes(routes!(pypi_simple_package))
        .routes(routes!(pypi_file))
        .routes(routes!(cargo_config))
        .routes(routes!(cargo_index_two))
        .routes(routes!(cargo_index_three))
        .routes(routes!(cargo_download))
        .routes(routes!(nuget_index))
        .routes(routes!(nuget_flat_index))
        .routes(routes!(nuget_download))
        .routes(routes!(maven_get))
        .routes(routes!(oci_get, oci_head))
}

fn valid_kind(kind: &str) -> bool {
    matches!(
        kind,
        "npm" | "container" | "generic" | "maven" | "pypi" | "cargo" | "nuget"
    )
}

fn valid_package_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= 200
        && !name.contains("..")
        && !name.starts_with('/')
        && !name.ends_with('/')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '/' | '.' | '_' | '-' | ':'))
        && name
            .split('/')
            .all(|segment| !segment.is_empty() && segment != ".")
}

fn valid_version(version: &str) -> bool {
    !version.is_empty()
        && version.chars().count() <= 100
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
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
struct PackageRow {
    id: Uuid,
    repository_id: Uuid,
    kind: String,
    name: String,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

async fn load_package(tx: &mut Tx, repo_id: Uuid, package_id: Uuid) -> Result<Option<PackageRow>> {
    Ok(sqlx::query_as(
        "SELECT id,repository_id,kind,name,created_by,created_at,updated_at
         FROM packages
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(repo_id)
    .bind(package_id)
    .fetch_optional(&mut **tx)
    .await?)
}

#[derive(Serialize, ToSchema)]
struct PackageSummary {
    id: Uuid,
    kind: String,
    name: String,
    description: String,
    latest_version: Option<String>,
    version_count: i64,
    withdrawn_count: i64,
    deprecated_count: i64,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(FromRow)]
struct PackageListRow {
    id: Uuid,
    kind: String,
    name: String,
    description: Option<String>,
    version_count: i64,
    withdrawn_count: i64,
    deprecated_count: i64,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(FromRow)]
struct ArtifactSource {
    run_id: Uuid,
    commit_oid: String,
    artifact_name: String,
    storage_path: String,
    expires_at: Option<DateTime<Utc>>,
    sha256: String,
}

#[derive(Deserialize, IntoParams)]
struct PackageFilters {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

#[utoipa::path(get,path="/repositories/{id}/packages",params(PackageFilters),responses((status=200,body=[PackageSummary]),(status=403),(status=404)))]
async fn package_list(
    a: Auth,
    Path(id): Path<Uuid>,
    Query(filters): Query<PackageFilters>,
) -> Result<Json<Vec<PackageSummary>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let limit = filters.limit.unwrap_or(100).clamp(1, 500);
    let rows: Vec<PackageListRow> = sqlx::query_as(
        "SELECT p.id,p.kind,p.name,
           (SELECT v.description FROM package_versions v
             WHERE v.tenant_id=p.tenant_id AND v.package_id=p.id
               AND v.withdrawn_at IS NULL
             ORDER BY v.created_at DESC,v.id DESC LIMIT 1) description,
           (SELECT count(*) FROM package_versions v
             WHERE v.tenant_id=p.tenant_id AND v.package_id=p.id) version_count,
           (SELECT count(*) FROM package_versions v
             WHERE v.tenant_id=p.tenant_id AND v.package_id=p.id
               AND v.withdrawn_at IS NOT NULL) withdrawn_count,
           (SELECT count(*) FROM package_versions v
             WHERE v.tenant_id=p.tenant_id AND v.package_id=p.id
               AND v.deprecated_at IS NOT NULL AND v.withdrawn_at IS NULL) deprecated_count,
           p.created_by,p.created_at,p.updated_at
         FROM packages p
         WHERE p.tenant_id=current_tenant() AND p.repository_id=$1
           AND ($2::text IS NULL OR p.kind=$2)
           AND ($3::text IS NULL OR p.name ILIKE '%'||$3||'%')
         ORDER BY p.name,p.kind,p.id LIMIT $4",
    )
    .bind(id)
    .bind(filters.kind.as_deref())
    .bind(filters.q.as_deref())
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    let mut packages = Vec::new();
    for row in rows {
        let latest_version: Option<String> = sqlx::query_scalar(
            "SELECT version FROM package_versions
             WHERE tenant_id=current_tenant() AND package_id=$1 AND withdrawn_at IS NULL
             ORDER BY created_at DESC,id DESC LIMIT 1",
        )
        .bind(row.id)
        .fetch_optional(&mut *tx)
        .await?;
        packages.push(PackageSummary {
            id: row.id,
            kind: row.kind,
            name: row.name,
            description: row.description.unwrap_or_default(),
            latest_version,
            version_count: row.version_count,
            withdrawn_count: row.withdrawn_count,
            deprecated_count: row.deprecated_count,
            created_by: row.created_by,
            created_at: row.created_at,
            updated_at: row.updated_at,
        });
    }
    Ok(Json(packages))
}

#[derive(FromRow)]
struct VersionRow {
    id: Uuid,
    package_id: Uuid,
    version: String,
    description: String,
    manifest: Value,
    source_artifact_id: Uuid,
    source_run_id: Uuid,
    source_commit_oid: String,
    file_name: String,
    size: i64,
    sha256: String,
    storage_path: String,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    withdrawn_at: Option<DateTime<Utc>>,
    withdrawn_by: Option<Uuid>,
    deprecated_at: Option<DateTime<Utc>>,
    deprecated_by: Option<Uuid>,
    deprecation_message: String,
}

const VERSION_SELECT: &str = "SELECT id,package_id,version,description,manifest,
    source_artifact_id,source_run_id,source_commit_oid,file_name,size,sha256,storage_path,
    created_by,created_at,withdrawn_at,withdrawn_by,deprecated_at,deprecated_by,
    deprecation_message FROM package_versions";

fn version_status(row: &VersionRow) -> &'static str {
    if row.withdrawn_at.is_some() {
        "withdrawn"
    } else if row.deprecated_at.is_some() {
        "deprecated"
    } else {
        "active"
    }
}

#[derive(Serialize, ToSchema)]
struct PackageVersionView {
    id: Uuid,
    package_id: Uuid,
    version: String,
    description: String,
    manifest: Value,
    source_artifact_id: Uuid,
    source_run_id: Uuid,
    source_commit_oid: String,
    file_name: String,
    size: i64,
    sha256: String,
    status: String,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    withdrawn_at: Option<DateTime<Utc>>,
    withdrawn_by: Option<Uuid>,
    deprecated_at: Option<DateTime<Utc>>,
    deprecated_by: Option<Uuid>,
    deprecation_message: String,
}

fn version_view(row: VersionRow) -> PackageVersionView {
    let status = version_status(&row).to_owned();
    PackageVersionView {
        id: row.id,
        package_id: row.package_id,
        version: row.version,
        description: row.description,
        manifest: row.manifest,
        source_artifact_id: row.source_artifact_id,
        source_run_id: row.source_run_id,
        source_commit_oid: row.source_commit_oid,
        file_name: row.file_name,
        size: row.size,
        sha256: row.sha256,
        status,
        created_by: row.created_by,
        created_at: row.created_at,
        withdrawn_at: row.withdrawn_at,
        withdrawn_by: row.withdrawn_by,
        deprecated_at: row.deprecated_at,
        deprecated_by: row.deprecated_by,
        deprecation_message: row.deprecation_message,
    }
}

#[derive(Serialize, ToSchema)]
struct PackageDetail {
    id: Uuid,
    repository_id: Uuid,
    kind: String,
    name: String,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    versions: Vec<PackageVersionView>,
}

#[utoipa::path(get,path="/repositories/{id}/packages/{package_id}",responses((status=200,body=PackageDetail),(status=403),(status=404)))]
async fn package_get(
    a: Auth,
    Path((id, package_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<PackageDetail>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let package = load_package(&mut tx, id, package_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "包不存在"))?;
    let versions: Vec<VersionRow> = sqlx::query_as(&format!(
        "{VERSION_SELECT} WHERE tenant_id=current_tenant() AND package_id=$1
         ORDER BY created_at DESC,id DESC"
    ))
    .bind(package_id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(PackageDetail {
        id: package.id,
        repository_id: package.repository_id,
        kind: package.kind,
        name: package.name,
        created_by: package.created_by,
        created_at: package.created_at,
        updated_at: package.updated_at,
        versions: versions.into_iter().map(version_view).collect(),
    }))
}

#[derive(Deserialize, ToSchema)]
struct PackagePublish {
    kind: String,
    name: String,
    version: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    manifest: Option<Value>,
    artifact_id: Uuid,
}

#[derive(Serialize, ToSchema)]
struct PackagePublished {
    request_id: Uuid,
    package_id: Uuid,
    version_id: Uuid,
    kind: String,
    name: String,
    version: String,
}

fn artifact_file_name(name: &str) -> String {
    let base = name.rsplit('/').next().unwrap_or("package.bin");
    let clean: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if clean.is_empty() || clean == "." || clean == ".." {
        "package.bin".to_owned()
    } else {
        clean
    }
}

#[utoipa::path(post,path="/repositories/{id}/packages",request_body=PackagePublish,responses((status=200,body=PackagePublished),(status=403),(status=404),(status=409),(status=422)))]
async fn package_publish(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Json(input): Json<PackagePublish>,
) -> Result<Json<PackagePublished>> {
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
    let kind = input.kind.trim().to_ascii_lowercase();
    if !valid_kind(&kind) {
        return Err(field_error("kind", "不支持的包类型"));
    }
    let name = input.name.trim();
    if !valid_package_name(name) {
        return Err(field_error(
            "name",
            "包名称不合法，可使用 @scope/name、镜像仓库路径等格式",
        ));
    }
    let version = input.version.trim();
    if !valid_version(version) {
        return Err(field_error("version", "包版本号不合法"));
    }
    let description = input.description.unwrap_or_default();
    if description.chars().count() > 2000 {
        return Err(field_error("description", "包版本说明不能超过 2000 个字符"));
    }
    let manifest = input.manifest.unwrap_or_else(|| json!({}));
    if !manifest.is_object() {
        return Err(field_error("manifest", "包清单必须是 JSON 对象"));
    }
    if manifest.to_string().chars().count() > 100_000 {
        return Err(field_error("manifest", "包清单过大"));
    }
    let artifact: Option<ArtifactSource> = sqlx::query_as(
        "SELECT p.id run_id,p.commit_oid,a.name artifact_name,a.storage_path,a.expires_at,a.sha256
             FROM pipeline_artifacts a JOIN pipeline_runs p ON p.id=a.run_id
             WHERE a.tenant_id=current_tenant() AND a.repository_id=$1 AND a.id=$2",
    )
    .bind(id)
    .bind(input.artifact_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(artifact) = artifact else {
        return Err(field_error("artifact_id", "制品不存在"));
    };
    let run_id = artifact.run_id;
    let commit_oid = artifact.commit_oid;
    let artifact_name = artifact.artifact_name;
    let storage_path = artifact.storage_path;
    let sha256 = artifact.sha256;
    if artifact.expires_at.is_some_and(|value| value <= Utc::now()) {
        return Err(field_error("artifact_id", "制品已过保留期"));
    }
    let source = app.git_root().join(&storage_path);
    let source_size = match tokio::fs::metadata(&source).await {
        Ok(metadata) => metadata.len() as i64,
        Err(_) => {
            return Err(Error::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "制品文件不存在",
            ));
        }
    };
    super::repository::ensure_repository_capacity(&mut a.tx, id, source_size, app.git_root())
        .await?;
    let package_id: Uuid = sqlx::query_scalar(
        "INSERT INTO packages(tenant_id,repository_id,kind,name,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4)
         ON CONFLICT(tenant_id,repository_id,kind,name)
         DO UPDATE SET updated_at=now()
         RETURNING id",
    )
    .bind(id)
    .bind(&kind)
    .bind(name)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    let exists: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM package_versions
         WHERE tenant_id=current_tenant() AND package_id=$1 AND version=$2",
    )
    .bind(package_id)
    .bind(version)
    .fetch_optional(&mut *a.tx)
    .await?;
    if exists.is_some() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "包版本已存在，不可覆盖",
        ));
    }
    let version_id = Uuid::new_v4();
    let file_name = artifact_file_name(&artifact_name);
    let relative = format!(
        "packages/{}/{}/{}/{}/{}",
        access.row.tenant_id, id, package_id, version_id, file_name
    );
    let destination = app.git_root().join(&relative);
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent).map_err(|_| git_internal())?;
    }
    tokio::fs::copy(&source, &destination).await.map_err(|_| {
        Error::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_input",
            "无法复制制品文件",
        )
    })?;
    let size = tokio::fs::metadata(&destination)
        .await
        .map(|metadata| metadata.len() as i64)
        .unwrap_or(0);
    sqlx::query(
        "INSERT INTO package_versions(id,tenant_id,repository_id,package_id,version,description,
           manifest,source_artifact_id,source_run_id,source_commit_oid,file_name,size,
           sha256,storage_path,created_by)
         VALUES($1,current_tenant(),$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
    )
    .bind(version_id)
    .bind(id)
    .bind(package_id)
    .bind(version)
    .bind(&description)
    .bind(&manifest)
    .bind(input.artifact_id)
    .bind(run_id)
    .bind(&commit_oid)
    .bind(&file_name)
    .bind(size)
    .bind(&sha256)
    .bind(&relative)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "UPDATE packages SET updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(package_id)
    .execute(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "package.published",
        a.member,
        json!({
            "package_id":package_id,
            "kind":kind,
            "name":name,
            "version":version,
            "source_run_id":run_id,
            "source_commit_oid":commit_oid,
            "sha256":sha256,
        }),
    )
    .await?;
    let request_id = a
        .finish_id(
            "repository.package.publish",
            format!("{package_id} {version}"),
        )
        .await?;
    Ok(Json(PackagePublished {
        request_id,
        package_id,
        version_id,
        kind,
        name: name.to_owned(),
        version: version.to_owned(),
    }))
}

async fn load_version(
    tx: &mut Tx,
    package_id: Uuid,
    version_id: Uuid,
) -> Result<Option<VersionRow>> {
    Ok(sqlx::query_as(&format!(
        "{VERSION_SELECT} WHERE tenant_id=current_tenant() AND package_id=$1 AND id=$2"
    ))
    .bind(package_id)
    .bind(version_id)
    .fetch_optional(&mut **tx)
    .await?)
}

#[utoipa::path(post,path="/repositories/{id}/packages/{package_id}/versions/{version_id}/withdraw",responses((status=200,body=Change),(status=403),(status=404),(status=409)))]
async fn package_version_withdraw(
    mut a: Auth,
    Path((id, package_id, version_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<Json<Change>> {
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
    load_package(&mut a.tx, id, package_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "包不存在"))?;
    let version = load_version(&mut a.tx, package_id, version_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "包版本不存在"))?;
    if version.withdrawn_at.is_some() {
        return Err(Error::new(StatusCode::CONFLICT, "conflict", "包版本已撤回"));
    }
    sqlx::query(
        "UPDATE package_versions SET withdrawn_at=now(),withdrawn_by=$3
         WHERE tenant_id=current_tenant() AND package_id=$1 AND id=$2",
    )
    .bind(package_id)
    .bind(version_id)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "package.withdrawn",
        a.member,
        json!({"package_id":package_id,"version":version.version,"version_id":version_id}),
    )
    .await?;
    a.finish(
        "repository.package.withdraw",
        format!("{package_id} {version_id}"),
    )
    .await
}

#[derive(Deserialize, ToSchema)]
struct DeprecateInput {
    #[serde(default)]
    message: String,
}

#[utoipa::path(post,path="/repositories/{id}/packages/{package_id}/versions/{version_id}/deprecate",request_body=DeprecateInput,responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn package_version_deprecate(
    mut a: Auth,
    Path((id, package_id, version_id)): Path<(Uuid, Uuid, Uuid)>,
    Json(input): Json<DeprecateInput>,
) -> Result<Json<Change>> {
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
    load_package(&mut a.tx, id, package_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "包不存在"))?;
    let version = load_version(&mut a.tx, package_id, version_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "包版本不存在"))?;
    if version.withdrawn_at.is_some() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "已撤回的包版本不能再弃用",
        ));
    }
    let message = input.message.trim();
    if message.chars().count() > 1000 {
        return Err(field_error("message", "弃用说明不能超过 1000 个字符"));
    }
    sqlx::query(
        "UPDATE package_versions SET deprecated_at=COALESCE(deprecated_at,now()),
           deprecated_by=$3,deprecation_message=$4
         WHERE tenant_id=current_tenant() AND package_id=$1 AND id=$2",
    )
    .bind(package_id)
    .bind(version_id)
    .bind(a.member)
    .bind(message)
    .execute(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "package.deprecated",
        a.member,
        json!({"package_id":package_id,"version":version.version,"version_id":version_id,"message":message}),
    )
    .await?;
    a.finish(
        "repository.package.deprecate",
        format!("{package_id} {version_id}"),
    )
    .await
}

#[utoipa::path(get,path="/repositories/{id}/packages/{package_id}/versions/{version_id}/download",responses((status=200),(status=403),(status=404),(status=410)))]
async fn package_version_download(
    a: Auth,
    State(app): State<App>,
    Path((id, package_id, version_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<Response> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    load_package(&mut tx, id, package_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "包不存在"))?;
    let version = load_version(&mut tx, package_id, version_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "包版本不存在"))?;
    if version.withdrawn_at.is_some() {
        return Err(Error::new(StatusCode::GONE, "gone", "包版本已撤回"));
    }
    let file = tokio::fs::File::open(app.git_root().join(&version.storage_path))
        .await
        .map_err(|_| Error::new(StatusCode::NOT_FOUND, "not_found", "包文件不存在"))?;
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
            format!(
                "attachment; filename=\"{}\"",
                version.file_name.replace('"', "")
            ),
        )
        .body(Body::from_stream(stream))
        .map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "包下载失败",
            )
        })
}
#[derive(Deserialize, IntoParams)]
struct NpmQuery {
    #[serde(default)]
    tarball: Option<String>,
}

fn package_auth_headers(headers: &HeaderMap) -> HeaderMap {
    let mut copy = headers.clone();
    if let Some(value) = copy
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
    {
        let token = value
            .strip_prefix("Bearer ")
            .or_else(|| value.strip_prefix("bearer "))
            .or_else(|| value.strip_prefix("token "));
        if let Some(token) = token
            && let Ok(value) = HeaderValue::from_str(&format!(
                "Basic {}",
                STANDARD.encode(format!("token:{}", token.trim()))
            ))
        {
            copy.insert(header::AUTHORIZATION, value);
        }
    }
    copy
}

fn npm_access_error(response: Response) -> Error {
    let status = response.status();
    let (code, message) = match status {
        StatusCode::NOT_FOUND => ("not_found", "仓库不存在"),
        StatusCode::UNAUTHORIZED => ("unauthorized", "请提供有效的访问令牌"),
        _ => ("forbidden", "无权读取该仓库的包"),
    };
    Error::new(status, code, message)
}

#[utoipa::path(get,path="/packages/npm/{tenant}/{namespace}/{path}/{package}",params(NpmQuery),responses((status=200),(status=401),(status=403),(status=404),(status=410)))]
async fn npm_get(
    State(app): State<App>,
    Path((tenant, namespace, repo_path, package)): Path<(String, String, String, String)>,
    Query(query): Query<NpmQuery>,
    headers: HeaderMap,
) -> Result<Response> {
    let resolved = match git::resolve_access(
        &app,
        &tenant,
        &namespace,
        &repo_path,
        &package_auth_headers(&headers),
    )
    .await
    {
        Ok(resolved) => resolved,
        Err(mut response) => {
            if response.status() == StatusCode::UNAUTHORIZED {
                response.headers_mut().insert(
                    header::WWW_AUTHENTICATE,
                    HeaderValue::from_static("Basic realm=\"Nexora OCI Registry\""),
                );
            }
            return Ok(response);
        }
    };
    let mut tx = app.pool().begin().await?;
    super::scope(&mut tx, resolved.tenant).await?;
    let name = package.replace("%2F", "/").replace("%2f", "/");
    let package_row: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT id,name FROM packages
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND kind='npm' AND name=$2",
    )
    .bind(resolved.repo.id)
    .bind(&name)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((package_id, _)) = package_row else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "npm 包不存在",
        ));
    };
    if let Some(tarball) = query.tarball.as_deref() {
        let Some((package_text, version_text)) = tarball.split_once('/') else {
            return Err(Error::new(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "包下载标识不合法",
            ));
        };
        let requested_package = Uuid::parse_str(package_text).map_err(|_| {
            Error::new(StatusCode::BAD_REQUEST, "invalid_input", "包下载标识不合法")
        })?;
        let requested_version = Uuid::parse_str(version_text).map_err(|_| {
            Error::new(StatusCode::BAD_REQUEST, "invalid_input", "包下载标识不合法")
        })?;
        if requested_package != package_id {
            return Err(Error::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "包版本不存在",
            ));
        }
        let version: Option<VersionRow> = sqlx::query_as(&format!(
            "{VERSION_SELECT} WHERE tenant_id=current_tenant() AND package_id=$1 AND id=$2"
        ))
        .bind(package_id)
        .bind(requested_version)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(version) = version else {
            return Err(Error::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "包版本不存在",
            ));
        };
        if version.withdrawn_at.is_some() {
            return Err(Error::new(StatusCode::GONE, "gone", "包版本已撤回"));
        }
        let file = tokio::fs::File::open(app.git_root().join(&version.storage_path))
            .await
            .map_err(|_| Error::new(StatusCode::NOT_FOUND, "not_found", "包文件不存在"))?;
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
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::CONTENT_LENGTH, size)
            .header(
                header::CONTENT_DISPOSITION,
                format!(
                    "attachment; filename=\"{}\"",
                    version.file_name.replace('"', "")
                ),
            )
            .body(Body::from_stream(stream))
            .map_err(|_| {
                Error::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "包下载失败",
                )
            });
    }
    let versions: Vec<VersionRow> = sqlx::query_as(&format!(
        "{VERSION_SELECT} WHERE tenant_id=current_tenant() AND package_id=$1
         ORDER BY created_at,id"
    ))
    .bind(package_id)
    .fetch_all(&mut *tx)
    .await?;
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("localhost");
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("http");
    let encoded_name = name.replace('/', "%2F");
    let mut dist_tags = serde_json::Map::new();
    let mut version_map = serde_json::Map::new();
    for version in versions {
        if version.withdrawn_at.is_some() {
            continue;
        }
        let tarball_url = format!(
            "{proto}://{host}/api/v1/packages/npm/{tenant}/{namespace}/{repo_path}/{encoded_name}?tarball={package_id}/{}",
            version.id
        );
        let mut entry = if version.manifest.is_object() {
            version.manifest.clone()
        } else {
            json!({})
        };
        entry["name"] = json!(name);
        entry["version"] = json!(version.version);
        entry["description"] = json!(version.description);
        let mut dist = json!({"tarball": tarball_url});
        if let Ok(bytes) = std::fs::read(app.git_root().join(&version.storage_path)) {
            let digest = Sha512::digest(&bytes);
            dist["integrity"] = json!(format!("sha512-{}", STANDARD.encode(digest)));
        }
        entry["dist"] = dist;
        if version.deprecated_at.is_some() {
            entry["deprecated"] = json!(if version.deprecation_message.trim().is_empty() {
                "deprecated"
            } else {
                version.deprecation_message.as_str()
            });
        }
        dist_tags.insert("latest".to_owned(), json!(version.version));
        version_map.insert(version.version, entry);
    }
    let response = json!({
        "name": name,
        "dist-tags": if dist_tags.is_empty() { json!({}) } else { Value::Object(dist_tags) },
        "versions": Value::Object(version_map),
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(response.to_string()))
        .map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "npm 元数据生成失败",
            )
        })
}
fn normalize_pypi_name(input: &str) -> String {
    let mut output = String::new();
    let mut separated = false;
    for character in input.chars() {
        if character.is_ascii_alphanumeric() {
            output.push(character.to_ascii_lowercase());
            separated = false;
        } else if !separated && !output.is_empty() {
            output.push('-');
            separated = true;
        }
    }
    output.trim_end_matches('-').to_owned()
}

fn html_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn url_path_escape(input: &str) -> String {
    let mut output = String::new();
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            output.push(byte as char);
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}

fn html_response(status: StatusCode, body: String) -> Result<Response> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .body(Body::from(body))
        .map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "PyPI 页面生成失败",
            )
        })
}

#[utoipa::path(get,path="/packages/pypi/{tenant}/{namespace}/{path}/simple/",responses((status=200),(status=401),(status=403),(status=404)))]
async fn pypi_simple_index(
    State(app): State<App>,
    Path((tenant, namespace, repo_path)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Result<Response> {
    let resolved = git::resolve_access(
        &app,
        &tenant,
        &namespace,
        &repo_path,
        &package_auth_headers(&headers),
    )
    .await
    .map_err(npm_access_error)?;
    let mut tx = app.pool().begin().await?;
    super::scope(&mut tx, resolved.tenant).await?;
    let packages: Vec<String> = sqlx::query_scalar(
        "SELECT p.name FROM packages p
         WHERE p.tenant_id=current_tenant() AND p.repository_id=$1 AND p.kind='pypi'
           AND EXISTS (
             SELECT 1 FROM package_versions v
             WHERE v.tenant_id=p.tenant_id AND v.package_id=p.id AND v.withdrawn_at IS NULL
           )
         ORDER BY p.name",
    )
    .bind(resolved.repo.id)
    .fetch_all(&mut *tx)
    .await?;
    let mut html = String::from(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>简单索引</title></head><body><h1>简单索引</h1>",
    );
    for name in packages {
        let normalized = html_escape(
            &name
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() {
                        c.to_ascii_lowercase()
                    } else {
                        '-'
                    }
                })
                .collect::<String>(),
        );
        html.push_str(&format!(
            "<a href=\"{}/\">{}</a><br>",
            url_path_escape(&normalized),
            html_escape(&name)
        ));
    }
    html.push_str("</body></html>");
    html_response(StatusCode::OK, html)
}

#[utoipa::path(get,path="/packages/pypi/{tenant}/{namespace}/{path}/simple/{package}/",responses((status=200),(status=401),(status=403),(status=404)))]
async fn pypi_simple_package(
    State(app): State<App>,
    Path((tenant, namespace, repo_path, package)): Path<(String, String, String, String)>,
    headers: HeaderMap,
) -> Result<Response> {
    let resolved = git::resolve_access(
        &app,
        &tenant,
        &namespace,
        &repo_path,
        &package_auth_headers(&headers),
    )
    .await
    .map_err(npm_access_error)?;
    let mut tx = app.pool().begin().await?;
    super::scope(&mut tx, resolved.tenant).await?;
    let name = package.replace("%2F", "/").replace("%2f", "/");
    let normalized = normalize_pypi_name(&name);
    let rows: Vec<(Uuid, Uuid, String, String, String)> = sqlx::query_as(
        "SELECT p.id,v.id,v.version,v.file_name,v.sha256
         FROM packages p JOIN package_versions v ON v.package_id=p.id
         WHERE p.tenant_id=current_tenant() AND p.repository_id=$1 AND p.kind='pypi'
           AND lower(regexp_replace(p.name,'[-_.]+','-','g'))=$2
           AND v.withdrawn_at IS NULL
         ORDER BY v.created_at,v.id",
    )
    .bind(resolved.repo.id)
    .bind(&normalized)
    .fetch_all(&mut *tx)
    .await?;
    if rows.is_empty() {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "PyPI 包不存在",
        ));
    }
    let mut html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Links for {}</title></head><body><h1>Links for {}</h1>",
        html_escape(&name),
        html_escape(&name)
    );
    for (package_id, version_id, version, file_name, sha256) in rows {
        let href = format!(
            "../../files/{package_id}/{version_id}/{}#sha256={}",
            url_path_escape(&file_name),
            sha256
        );
        html.push_str(&format!(
            "<a href=\"{}\" data-version=\"{}\" data-sha256=\"{}\">{}</a><br>",
            html_escape(&href),
            html_escape(&version),
            html_escape(&sha256),
            html_escape(&file_name)
        ));
    }
    html.push_str("</body></html>");
    html_response(StatusCode::OK, html)
}

#[utoipa::path(get,path="/packages/pypi/{tenant}/{namespace}/{path}/files/{package_id}/{version_id}/{file_name}",responses((status=200),(status=401),(status=403),(status=404),(status=410)))]
async fn pypi_file(
    State(app): State<App>,
    Path((tenant, namespace, repo_path, package_id, version_id, file_name)): Path<(
        String,
        String,
        String,
        Uuid,
        Uuid,
        String,
    )>,
    headers: HeaderMap,
) -> Result<Response> {
    let resolved = git::resolve_access(
        &app,
        &tenant,
        &namespace,
        &repo_path,
        &package_auth_headers(&headers),
    )
    .await
    .map_err(npm_access_error)?;
    let mut tx = app.pool().begin().await?;
    super::scope(&mut tx, resolved.tenant).await?;
    let version: Option<VersionRow> = sqlx::query_as(&format!(
        "{VERSION_SELECT} WHERE tenant_id=current_tenant() AND package_id=$1 AND id=$2
         AND package_id IN (
           SELECT id FROM packages
           WHERE tenant_id=current_tenant() AND repository_id=$3 AND kind='pypi'
         )"
    ))
    .bind(package_id)
    .bind(version_id)
    .bind(resolved.repo.id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(version) = version else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "PyPI 文件不存在",
        ));
    };
    if version.withdrawn_at.is_some() {
        return Err(Error::new(StatusCode::GONE, "gone", "包版本已撤回"));
    }
    if version.file_name != file_name {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "PyPI 文件不存在",
        ));
    }
    let file = tokio::fs::File::open(app.git_root().join(&version.storage_path))
        .await
        .map_err(|_| Error::new(StatusCode::NOT_FOUND, "not_found", "PyPI 文件不存在"))?;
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
            format!(
                "attachment; filename=\"{}\"",
                version.file_name.replace('"', "")
            ),
        )
        .body(Body::from_stream(stream))
        .map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "PyPI 文件下载失败",
            )
        })
}
#[derive(sqlx::FromRow)]
struct CargoIndexRow {
    name: String,
    version: String,
    sha256: String,
    manifest: Value,
    withdrawn_at: Option<DateTime<Utc>>,
}

fn cargo_headers(headers: &HeaderMap) -> (&str, &str) {
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("localhost");
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("http");
    (host, proto)
}

#[utoipa::path(get,path="/packages/cargo/{tenant}/{namespace}/{path}/config.json",responses((status=200),(status=401),(status=403),(status=404)))]
async fn cargo_config(
    State(app): State<App>,
    Path((tenant, namespace, repo_path)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Result<Response> {
    let _resolved = git::resolve_access(
        &app,
        &tenant,
        &namespace,
        &repo_path,
        &package_auth_headers(&headers),
    )
    .await
    .map_err(npm_access_error)?;
    let (host, proto) = cargo_headers(&headers);
    let dl = format!(
        "{proto}://{host}/api/v1/packages/cargo/{tenant}/{namespace}/{repo_path}/crates/{{crate}}/{{version}}/download"
    );
    let body = json!({"dl": dl});
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "Cargo 索引配置生成失败",
            )
        })
}

async fn cargo_index(
    app: &App,
    tenant: &str,
    namespace: &str,
    repo_path: &str,
    name: &str,
    headers: &HeaderMap,
) -> Result<Response> {
    let resolved = git::resolve_access(
        app,
        tenant,
        namespace,
        repo_path,
        &package_auth_headers(headers),
    )
    .await
    .map_err(npm_access_error)?;
    let mut tx = app.pool().begin().await?;
    super::scope(&mut tx, resolved.tenant).await?;
    let rows: Vec<CargoIndexRow> = sqlx::query_as(
        "SELECT p.name,v.version,v.sha256,v.manifest,v.withdrawn_at
         FROM packages p JOIN package_versions v ON v.package_id=p.id
         WHERE p.tenant_id=current_tenant() AND p.repository_id=$1 AND p.kind='cargo'
           AND lower(p.name)=lower($2)
         ORDER BY v.created_at,v.id",
    )
    .bind(resolved.repo.id)
    .bind(name)
    .fetch_all(&mut *tx)
    .await?;
    if rows.is_empty() {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "Cargo 包不存在",
        ));
    }
    let mut lines = String::new();
    for row in rows {
        let dependencies = row
            .manifest
            .get("deps")
            .cloned()
            .filter(Value::is_array)
            .unwrap_or_else(|| json!([]));
        let features = row
            .manifest
            .get("features")
            .cloned()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        let line = json!({
            "name": row.name,
            "vers": row.version,
            "deps": dependencies,
            "cksum": row.sha256,
            "features": features,
            "yanked": row.withdrawn_at.is_some(),
            "links": row.manifest.get("links").cloned().unwrap_or(Value::Null),
        });
        lines.push_str(&line.to_string());
        lines.push('\n');
    }
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Body::from(lines))
        .map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "Cargo 索引生成失败",
            )
        })
}

#[utoipa::path(get,path="/packages/cargo/{tenant}/{namespace}/{path}/{first}/{second}",responses((status=200),(status=401),(status=403),(status=404)))]
async fn cargo_index_two(
    State(app): State<App>,
    Path((tenant, namespace, repo_path, _first, name)): Path<(
        String,
        String,
        String,
        String,
        String,
    )>,
    headers: HeaderMap,
) -> Result<Response> {
    cargo_index(&app, &tenant, &namespace, &repo_path, &name, &headers).await
}

#[utoipa::path(get,path="/packages/cargo/{tenant}/{namespace}/{path}/{first}/{second}/{name}",responses((status=200),(status=401),(status=403),(status=404)))]
async fn cargo_index_three(
    State(app): State<App>,
    Path((tenant, namespace, repo_path, _first, _second, name)): Path<(
        String,
        String,
        String,
        String,
        String,
        String,
    )>,
    headers: HeaderMap,
) -> Result<Response> {
    cargo_index(&app, &tenant, &namespace, &repo_path, &name, &headers).await
}

#[utoipa::path(get,path="/packages/cargo/{tenant}/{namespace}/{path}/crates/{crate}/{version}/download",responses((status=200),(status=401),(status=403),(status=404),(status=410)))]
async fn cargo_download(
    State(app): State<App>,
    Path((tenant, namespace, repo_path, crate_name, version)): Path<(
        String,
        String,
        String,
        String,
        String,
    )>,
    headers: HeaderMap,
) -> Result<Response> {
    let resolved = git::resolve_access(
        &app,
        &tenant,
        &namespace,
        &repo_path,
        &package_auth_headers(&headers),
    )
    .await
    .map_err(npm_access_error)?;
    let mut tx = app.pool().begin().await?;
    super::scope(&mut tx, resolved.tenant).await?;
    let row: Option<VersionRow> = sqlx::query_as(
        "SELECT v.id,v.package_id,v.version,v.description,v.manifest,v.source_artifact_id,
           v.source_run_id,v.source_commit_oid,v.file_name,v.size,v.sha256,v.storage_path,
           v.created_by,v.created_at,v.withdrawn_at,v.withdrawn_by,v.deprecated_at,
           v.deprecated_by,v.deprecation_message
         FROM package_versions v JOIN packages p ON p.id=v.package_id
         WHERE v.tenant_id=current_tenant() AND p.repository_id=$1 AND p.kind='cargo'
           AND lower(p.name)=lower($2) AND v.version=$3",
    )
    .bind(resolved.repo.id)
    .bind(&crate_name)
    .bind(&version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "Cargo 包版本不存在",
        ));
    };
    if row.withdrawn_at.is_some() {
        return Err(Error::new(StatusCode::GONE, "gone", "包版本已撤回"));
    }
    let file = tokio::fs::File::open(app.git_root().join(&row.storage_path))
        .await
        .map_err(|_| Error::new(StatusCode::NOT_FOUND, "not_found", "包文件不存在"))?;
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
            format!(
                "attachment; filename=\"{}\"",
                row.file_name.replace('"', "")
            ),
        )
        .body(Body::from_stream(stream))
        .map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "Cargo 包下载失败",
            )
        })
}
#[utoipa::path(get,path="/packages/nuget/{tenant}/{namespace}/{path}/index.json",responses((status=200),(status=401),(status=403),(status=404)))]
async fn nuget_index(
    State(app): State<App>,
    Path((tenant, namespace, repo_path)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Result<Response> {
    let _resolved = git::resolve_access(
        &app,
        &tenant,
        &namespace,
        &repo_path,
        &package_auth_headers(&headers),
    )
    .await
    .map_err(npm_access_error)?;
    let (host, proto) = cargo_headers(&headers);
    let flat = format!(
        "{proto}://{host}/api/v1/packages/nuget/{tenant}/{namespace}/{repo_path}/flatcontainer"
    );
    let body = json!({
        "version": "3.0.0",
        "resources": [
            {"@id": flat, "@type": "PackageBaseAddress/3.0.0"},
        ],
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "NuGet 服务索引生成失败",
            )
        })
}

#[utoipa::path(get,path="/packages/nuget/{tenant}/{namespace}/{path}/flatcontainer/{package}/index.json",responses((status=200),(status=401),(status=403),(status=404)))]
async fn nuget_flat_index(
    State(app): State<App>,
    Path((tenant, namespace, repo_path, package)): Path<(String, String, String, String)>,
    headers: HeaderMap,
) -> Result<Response> {
    let resolved = git::resolve_access(
        &app,
        &tenant,
        &namespace,
        &repo_path,
        &package_auth_headers(&headers),
    )
    .await
    .map_err(npm_access_error)?;
    let mut tx = app.pool().begin().await?;
    super::scope(&mut tx, resolved.tenant).await?;
    let versions: Vec<String> = sqlx::query_scalar(
        "SELECT v.version FROM packages p JOIN package_versions v ON v.package_id=p.id
         WHERE p.tenant_id=current_tenant() AND p.repository_id=$1 AND p.kind='nuget'
           AND lower(p.name)=lower($2) AND v.withdrawn_at IS NULL
         ORDER BY v.created_at,v.id",
    )
    .bind(resolved.repo.id)
    .bind(&package)
    .fetch_all(&mut *tx)
    .await?;
    if versions.is_empty() {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "NuGet 包不存在",
        ));
    }
    let body = json!({"versions": versions});
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "NuGet 版本索引生成失败",
            )
        })
}

#[utoipa::path(get,path="/packages/nuget/{tenant}/{namespace}/{path}/flatcontainer/{package}/{version}/{file_name}",responses((status=200),(status=401),(status=403),(status=404),(status=410)))]
async fn nuget_download(
    State(app): State<App>,
    Path((tenant, namespace, repo_path, package, version, _file_name)): Path<(
        String,
        String,
        String,
        String,
        String,
        String,
    )>,
    headers: HeaderMap,
) -> Result<Response> {
    let resolved = git::resolve_access(
        &app,
        &tenant,
        &namespace,
        &repo_path,
        &package_auth_headers(&headers),
    )
    .await
    .map_err(npm_access_error)?;
    let mut tx = app.pool().begin().await?;
    super::scope(&mut tx, resolved.tenant).await?;
    let row: Option<VersionRow> = sqlx::query_as(
        "SELECT v.id,v.package_id,v.version,v.description,v.manifest,v.source_artifact_id,
           v.source_run_id,v.source_commit_oid,v.file_name,v.size,v.sha256,v.storage_path,
           v.created_by,v.created_at,v.withdrawn_at,v.withdrawn_by,v.deprecated_at,
           v.deprecated_by,v.deprecation_message
         FROM package_versions v JOIN packages p ON p.id=v.package_id
         WHERE v.tenant_id=current_tenant() AND p.repository_id=$1 AND p.kind='nuget'
           AND lower(p.name)=lower($2) AND v.version=$3",
    )
    .bind(resolved.repo.id)
    .bind(&package)
    .bind(&version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "NuGet 包版本不存在",
        ));
    };
    if row.withdrawn_at.is_some() {
        return Err(Error::new(StatusCode::GONE, "gone", "包版本已撤回"));
    }
    let file = tokio::fs::File::open(app.git_root().join(&row.storage_path))
        .await
        .map_err(|_| Error::new(StatusCode::NOT_FOUND, "not_found", "NuGet 包文件不存在"))?;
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
            format!(
                "attachment; filename=\"{}\"",
                row.file_name.replace('"', "")
            ),
        )
        .body(Body::from_stream(stream))
        .map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "NuGet 包下载失败",
            )
        })
}
fn xml_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn xml_response(body: String) -> Result<Response> {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
        .body(Body::from(body))
        .map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "Maven 元数据生成失败",
            )
        })
}

fn parse_maven_path(rest: &str) -> Option<(String, String, Option<String>, Option<String>)> {
    let segments: Vec<&str> = rest.trim_matches('/').split('/').collect();
    if segments.len() < 3 || segments.iter().any(|segment| segment.is_empty()) {
        return None;
    }
    if segments[segments.len() - 1] == "maven-metadata.xml" {
        let artifact = segments[segments.len() - 2];
        let group = segments[..segments.len() - 2].join(".");
        return (!group.is_empty()).then_some((group, artifact.to_owned(), None, None));
    }
    if segments.len() < 4 {
        return None;
    }
    let file = segments[segments.len() - 1];
    let version = segments[segments.len() - 2];
    let artifact = segments[segments.len() - 3];
    let group = segments[..segments.len() - 3].join(".");
    (!group.is_empty()).then_some((
        group,
        artifact.to_owned(),
        Some(version.to_owned()),
        Some(file.to_owned()),
    ))
}

async fn maven_package(
    tx: &mut Tx,
    repo_id: Uuid,
    group: &str,
    artifact: &str,
) -> Result<Option<(Uuid, String)>> {
    let colon = format!("{group}:{artifact}");
    let slash = format!("{group}/{artifact}");
    Ok(sqlx::query_as(
        "SELECT id,name FROM packages
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND kind='maven'
           AND name IN ($2,$3)",
    )
    .bind(repo_id)
    .bind(colon)
    .bind(slash)
    .fetch_optional(&mut **tx)
    .await?)
}

#[utoipa::path(get,path="/packages/maven/{tenant}/{namespace}/{path}/{*rest}",responses((status=200),(status=401),(status=403),(status=404),(status=410)))]
async fn maven_get(
    State(app): State<App>,
    Path((tenant, namespace, repo_path, rest)): Path<(String, String, String, String)>,
    headers: HeaderMap,
) -> Result<Response> {
    let resolved = git::resolve_access(
        &app,
        &tenant,
        &namespace,
        &repo_path,
        &package_auth_headers(&headers),
    )
    .await
    .map_err(npm_access_error)?;
    let Some((group, artifact, version, file)) = parse_maven_path(&rest) else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "Maven 路径不存在",
        ));
    };
    let mut tx = app.pool().begin().await?;
    super::scope(&mut tx, resolved.tenant).await?;
    let Some((package_id, _)) = maven_package(&mut tx, resolved.repo.id, &group, &artifact).await?
    else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "Maven 构件不存在",
        ));
    };
    let Some(version) = version else {
        let versions: Vec<String> = sqlx::query_scalar(
            "SELECT version FROM package_versions
             WHERE tenant_id=current_tenant() AND package_id=$1 AND withdrawn_at IS NULL
             ORDER BY created_at,id",
        )
        .bind(package_id)
        .fetch_all(&mut *tx)
        .await?;
        if versions.is_empty() {
            return Err(Error::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "Maven 构件无可用版本",
            ));
        }
        let latest = versions.last().cloned().unwrap_or_default();
        let now = Utc::now().format("%Y%m%d%H%M%S");
        let versions_xml = versions
            .iter()
            .map(|version| format!("<version>{}</version>", xml_escape(version)))
            .collect::<String>();
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><metadata><groupId>{}</groupId><artifactId>{}</artifactId><versioning><latest>{}</latest><release>{}</release><versions>{}</versions><lastUpdated>{}</lastUpdated></versioning></metadata>",
            xml_escape(&group),
            xml_escape(&artifact),
            xml_escape(&latest),
            xml_escape(&latest),
            versions_xml,
            now
        );
        return xml_response(body);
    };
    let row: Option<VersionRow> = sqlx::query_as(&format!(
        "{VERSION_SELECT} WHERE tenant_id=current_tenant() AND package_id=$1 AND version=$2"
    ))
    .bind(package_id)
    .bind(&version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "Maven 版本不存在",
        ));
    };
    if row.withdrawn_at.is_some() {
        return Err(Error::new(StatusCode::GONE, "gone", "包版本已撤回"));
    }
    let file = file.unwrap_or_default();
    if file.ends_with(".pom") {
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><project xmlns=\"http://maven.apache.org/POM/4.0.0\"><modelVersion>4.0.0</modelVersion><groupId>{}</groupId><artifactId>{}</artifactId><version>{}</version><packaging>jar</packaging></project>",
            xml_escape(&group),
            xml_escape(&artifact),
            xml_escape(&version)
        );
        return xml_response(body);
    }
    let extension = row
        .file_name
        .rsplit_once('.')
        .map(|(_, extension)| extension)
        .unwrap_or("jar");
    let expected = format!("{artifact}-{version}.{extension}");
    if file != expected && file != row.file_name {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "Maven 文件不存在",
        ));
    }
    let file = tokio::fs::File::open(app.git_root().join(&row.storage_path))
        .await
        .map_err(|_| Error::new(StatusCode::NOT_FOUND, "not_found", "Maven 文件不存在"))?;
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
            format!(
                "attachment; filename=\"{}\"",
                row.file_name.replace('"', "")
            ),
        )
        .body(Body::from_stream(stream))
        .map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "Maven 文件下载失败",
            )
        })
}
fn oci_digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    format!("sha256:{hex}")
}

fn oci_config_bytes(version: &VersionRow) -> Vec<u8> {
    let architecture = version
        .manifest
        .get("architecture")
        .and_then(Value::as_str)
        .unwrap_or("amd64");
    let os = version
        .manifest
        .get("os")
        .and_then(Value::as_str)
        .unwrap_or("linux");
    let config = version
        .manifest
        .get("config")
        .cloned()
        .unwrap_or_else(|| json!({}));
    serde_json::to_vec(&json!({
        "architecture": architecture,
        "os": os,
        "config": config,
        "rootfs": {
            "type": "layers",
            "diff_ids": [format!("sha256:{}", version.sha256)]
        }
    }))
    .unwrap_or_else(|_| b"{}".to_vec())
}

fn oci_manifest_bytes(version: &VersionRow) -> Vec<u8> {
    let config = oci_config_bytes(version);
    serde_json::to_vec(&json!({
        "schemaVersion": 2,
        "mediaType": "application/vnd.oci.image.manifest.v1+json",
        "config": {
            "mediaType": "application/vnd.oci.image.config.v1+json",
            "digest": oci_digest(&config),
            "size": config.len()
        },
        "layers": [{
            "mediaType": "application/vnd.oci.image.layer.v1.tar",
            "digest": format!("sha256:{}", version.sha256),
            "size": version.size
        }]
    }))
    .unwrap_or_else(|_| b"{}".to_vec())
}

async fn oci_versions(tx: &mut Tx, package_id: Uuid) -> Result<Vec<VersionRow>> {
    Ok(sqlx::query_as(&format!(
        "{VERSION_SELECT} WHERE tenant_id=current_tenant() AND package_id=$1
         AND withdrawn_at IS NULL ORDER BY created_at,id"
    ))
    .bind(package_id)
    .fetch_all(&mut **tx)
    .await?)
}

async fn oci_file_response(path: &std::path::Path, content_type: &str) -> Result<Response> {
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|_| Error::new(StatusCode::NOT_FOUND, "not_found", "包文件不存在"))?;
    let size = file.metadata().await.map(|value| value.len()).unwrap_or(0);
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
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, size)
        .body(Body::from_stream(stream))
        .map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "包文件读取失败",
            )
        })
}

#[utoipa::path(get,path="/packages/oci/{tenant}/{namespace}/{path}/v2/{*rest}",responses((status=200),(status=401),(status=403),(status=404),(status=410)))]
async fn oci_get(
    State(app): State<App>,
    Path((tenant, namespace, repo_path, rest)): Path<(String, String, String, String)>,
    headers: HeaderMap,
) -> Result<Response> {
    oci_response(
        State(app),
        Path((tenant, namespace, repo_path, rest)),
        headers,
    )
    .await
}

#[utoipa::path(head,path="/packages/oci/{tenant}/{namespace}/{path}/v2/{*rest}",responses((status=200),(status=401),(status=403),(status=404),(status=410)))]
async fn oci_head(
    State(app): State<App>,
    Path((tenant, namespace, repo_path, rest)): Path<(String, String, String, String)>,
    headers: HeaderMap,
) -> Result<Response> {
    let mut response = oci_response(
        State(app),
        Path((tenant, namespace, repo_path, rest)),
        headers,
    )
    .await?;
    *response.body_mut() = Body::empty();
    Ok(response)
}

async fn oci_response(
    State(app): State<App>,
    Path((tenant, namespace, repo_path, rest)): Path<(String, String, String, String)>,
    headers: HeaderMap,
) -> Result<Response> {
    let resolved = git::resolve_access(
        &app,
        &tenant,
        &namespace,
        &repo_path,
        &package_auth_headers(&headers),
    )
    .await
    .map_err(npm_access_error)?;
    let mut tx = app.pool().begin().await?;
    super::scope(&mut tx, resolved.tenant).await?;
    let rest = rest.trim_matches('/');
    if rest.is_empty() {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .map_err(|_| {
                Error::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "响应失败",
                )
            });
    }
    let (name, reference, kind) = if let Some(name) = rest.strip_suffix("/tags/list") {
        (name.to_owned(), String::new(), "tags")
    } else if let Some((name, reference)) = rest.rsplit_once("/manifests/") {
        (
            name.to_owned(),
            reference.replace("%3A", ":").replace("%3a", ":"),
            "manifest",
        )
    } else if let Some((name, reference)) = rest.rsplit_once("/blobs/") {
        (
            name.to_owned(),
            reference.replace("%3A", ":").replace("%3a", ":"),
            "blob",
        )
    } else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "OCI 路径不存在",
        ));
    };
    let package: Option<(Uuid,)> = sqlx::query_as(
        "SELECT id FROM packages
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND kind='container' AND name=$2",
    )
    .bind(resolved.repo.id)
    .bind(&name)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((package_id,)) = package else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "容器包不存在",
        ));
    };
    let versions = oci_versions(&mut tx, package_id).await?;
    if kind == "tags" {
        let tags: Vec<String> = versions.into_iter().map(|row| row.version).collect();
        let body = serde_json::to_vec(&json!({"name": name, "tags": tags})).unwrap_or_default();
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body))
            .map_err(|_| {
                Error::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "响应失败",
                )
            });
    }
    if kind == "manifest" {
        let version = versions.into_iter().find(|row| {
            if !reference.starts_with("sha256:") {
                return row.version == reference;
            }
            let manifest = oci_manifest_bytes(row);
            oci_digest(&manifest) == reference
        });
        let Some(version) = version else {
            return Err(Error::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "容器包版本不存在",
            ));
        };
        let manifest = oci_manifest_bytes(&version);
        return Response::builder()
            .status(StatusCode::OK)
            .header(
                header::CONTENT_TYPE,
                "application/vnd.oci.image.manifest.v1+json",
            )
            .header(header::CONTENT_LENGTH, manifest.len())
            .header("Docker-Content-Digest", oci_digest(&manifest))
            .body(Body::from(manifest))
            .map_err(|_| {
                Error::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "响应失败",
                )
            });
    }
    let mut matched = None;
    for version in versions {
        let layer_digest = format!("sha256:{}", version.sha256);
        let config = oci_config_bytes(&version);
        if reference == layer_digest {
            matched = Some((version, config, true));
            break;
        }
        if reference == oci_digest(&config) {
            matched = Some((version, config, false));
            break;
        }
    }
    let Some((version, config, is_layer)) = matched else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "容器包对象不存在",
        ));
    };
    if is_layer {
        oci_file_response(
            &app.git_root().join(&version.storage_path),
            "application/vnd.oci.image.layer.v1.tar",
        )
        .await
    } else {
        Response::builder()
            .status(StatusCode::OK)
            .header(
                header::CONTENT_TYPE,
                "application/vnd.oci.image.config.v1+json",
            )
            .header(header::CONTENT_LENGTH, config.len())
            .body(Body::from(config))
            .map_err(|_| {
                Error::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "响应失败",
                )
            })
    }
}
