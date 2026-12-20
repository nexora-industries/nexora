use super::repository::{
    field_error, load_repo, normalize_repo_path, repo_not_found, slug_from_name,
    valid_namespace_slug,
};
use super::*;
use crate::git;
use axum::extract::State;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::Digest;
use sqlx::FromRow;
use sqlx::PgPool;
use std::path::Path as FsPath;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(import_preflight))
        .routes(routes!(import_create))
        .routes(routes!(import_get))
        .routes(routes!(import_retry))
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

fn valid_source_url(url: &str) -> Result<reqwest::Url> {
    let parsed =
        reqwest::Url::parse(url).map_err(|_| field_error("source_url", "来源地址不合法"))?;
    if !matches!(parsed.scheme(), "http" | "https" | "ssh") || parsed.host_str().is_none() {
        return Err(field_error(
            "source_url",
            "来源地址必须使用 http、https 或 ssh 协议",
        ));
    }
    if parsed.password().is_some() {
        return Err(field_error(
            "source_url",
            "来源地址不能包含密码，请使用访问令牌字段",
        ));
    }
    if url.chars().count() > 2000 {
        return Err(field_error("source_url", "来源地址过长"));
    }
    Ok(parsed)
}

async fn resolve_namespace(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    namespace: Option<&str>,
) -> Result<String> {
    let username: String = sqlx::query_scalar(
        "SELECT u.username FROM memberships m JOIN users u ON u.id=m.user_id WHERE m.id=$1",
    )
    .bind(member)
    .fetch_one(&mut **tx)
    .await?;
    let member_name: String = sqlx::query_scalar("SELECT name FROM memberships WHERE id=$1")
        .bind(member)
        .fetch_one(&mut **tx)
        .await?;
    match namespace.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => {
            if !valid_namespace_slug(value) {
                return Err(field_error("namespace", "命名空间标识不合法"));
            }
            let exists: Option<Uuid> =
                sqlx::query_scalar("SELECT id FROM repository_namespaces WHERE slug=$1")
                    .bind(value)
                    .fetch_optional(&mut **tx)
                    .await?;
            if exists.is_none() {
                if !admin {
                    return Err(field_error("namespace", "命名空间不存在"));
                }
                sqlx::query(
                    "INSERT INTO repository_namespaces(tenant_id,slug,kind,display_name)
                     VALUES(current_tenant(),$1,'organization',$1)",
                )
                .bind(value)
                .execute(&mut **tx)
                .await?;
            }
            Ok(value.to_owned())
        }
        None => {
            if !valid_namespace_slug(&username) {
                return Err(field_error("namespace", "个人空间标识不合法"));
            }
            let existing: Option<(String, Option<Uuid>)> = sqlx::query_as(
                "SELECT kind,owner_membership_id FROM repository_namespaces WHERE slug=$1",
            )
            .bind(&username)
            .fetch_optional(&mut **tx)
            .await?;
            match existing {
                Some((_, Some(owner))) if owner == member => {}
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
                    .bind(member)
                    .execute(&mut **tx)
                    .await?;
                }
            }
            Ok(username)
        }
    }
}

#[derive(Deserialize, ToSchema)]
struct ImportInput {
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
    default_branch: Option<String>,
    source_url: String,
    #[serde(default)]
    source_token: Option<String>,
    #[serde(default)]
    quota_bytes: Option<i64>,
    #[serde(default)]
    metadata_adapter: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct ImportCreated {
    request_id: Uuid,
    repository_id: Uuid,
    import_id: Uuid,
    full_name: String,
    access_path: String,
    default_branch: String,
    clone_url: String,
    ssh_url: String,
}

#[derive(Deserialize, ToSchema)]
struct ImportPreflightInput {
    source_url: String,
    #[serde(default)]
    source_token: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct ImportPreflight {
    request_id: Uuid,
    source_url: String,
    default_branch: String,
    head_oid: Option<String>,
    branches: Vec<String>,
    tags: Vec<String>,
    branch_count: i64,
    tag_count: i64,
    submodules: Vec<String>,
    lfs_detected: bool,
    lfs_objects: i64,
    size_bytes: i64,
}

fn dir_size(dir: &FsPath) -> i64 {
    let mut total = 0i64;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            total += dir_size(&path);
        } else if let Ok(metadata) = entry.metadata() {
            total += metadata.len() as i64;
        }
    }
    total
}

fn parse_submodule_specs(content: &str) -> Vec<(String, String)> {
    let mut result = Vec::new();
    let mut path: Option<String> = None;
    let mut url: Option<String> = None;
    for line in content.lines().map(str::trim) {
        if line.starts_with('[') {
            if let (Some(path), Some(url)) = (path.take(), url.take()) {
                result.push((path, url));
            }
            continue;
        }
        if let Some(value) = line.strip_prefix("path") {
            let value = value.trim_start();
            if let Some(value) = value.strip_prefix('=') {
                path = Some(value.trim().to_owned());
            }
        } else if let Some(value) = line.strip_prefix("url") {
            let value = value.trim_start();
            if let Some(value) = value.strip_prefix('=') {
                url = Some(value.trim().to_owned());
            }
        }
    }
    if let (Some(path), Some(url)) = (path, url) {
        result.push((path, url));
    }
    result
}

fn resolve_submodule_source(base: &str, url: &str) -> String {
    if url.starts_with("./") || url.starts_with("../") {
        reqwest::Url::parse(&format!("{}/", base.trim_end_matches('/')))
            .ok()
            .and_then(|base| base.join(url).ok())
            .map(|value| value.to_string())
            .unwrap_or_else(|| url.to_owned())
    } else {
        url.to_owned()
    }
}

fn submodule_repository_path(parent: &str, submodule_path: &str) -> String {
    let suffix: String = submodule_path
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_owned();
    let suffix = if suffix.is_empty() {
        "submodule".to_owned()
    } else {
        suffix
    };
    let candidate = format!("{parent}-sub-{suffix}");
    super::repository::normalize_repo_path(&candidate)
        .unwrap_or_else(|_| format!("sub-{}", &Uuid::new_v4().simple().to_string()[..10]))
}

fn parse_submodules(content: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for line in content.lines() {
        let line = line.trim();
        if let Some(value) = line.strip_prefix("path") {
            let value = value.trim_start();
            if let Some(value) = value.strip_prefix('=') {
                let value = value.trim();
                if !value.is_empty() && !paths.iter().any(|item| item == value) {
                    paths.push(value.to_owned());
                }
            }
        }
    }
    paths
}

async fn probe_source(
    git_root: &FsPath,
    source_url: &str,
    token: Option<&str>,
) -> std::result::Result<ImportPreflight, String> {
    let mut url = reqwest::Url::parse(source_url).map_err(|_| "来源地址不合法".to_owned())?;
    if let Some(token) = token
        && matches!(url.scheme(), "http" | "https")
    {
        url.set_username("token")
            .map_err(|_| "来源地址不支持凭据".to_owned())?;
        url.set_password(Some(token))
            .map_err(|_| "来源地址不支持凭据".to_owned())?;
    }
    let auth_url = url.to_string();
    let temp = git_root
        .join(".preflight")
        .join(Uuid::new_v4().simple().to_string());
    std::fs::create_dir_all(&temp).map_err(|error| error.to_string())?;
    let guard = DirGuard {
        path: temp.clone(),
        armed: true,
    };
    let init = git::git(&temp, &["init", "--bare", "--quiet"], None, &[])
        .await
        .map_err(|_| "无法初始化预检目录".to_owned())?;
    if !init.status.success() {
        return Err("无法初始化预检目录".to_owned());
    }
    let symref = git::git_text(&temp, &["ls-remote", "--symref", &auth_url, "HEAD"])
        .await
        .unwrap_or_default();
    let detected_branch: Option<String> = symref.lines().find_map(|line| {
        let rest = line.strip_prefix("ref: ")?;
        let reference = rest.split('\t').next()?;
        reference.strip_prefix("refs/heads/").map(ToOwned::to_owned)
    });
    let fetched = git::git(
        &temp,
        &[
            "fetch",
            "--quiet",
            &auth_url,
            "+refs/heads/*:refs/heads/*",
            "+refs/tags/*:refs/tags/*",
        ],
        None,
        &[],
    )
    .await
    .map_err(|_| "无法读取来源仓库".to_owned())?;
    if !fetched.status.success() {
        let error = String::from_utf8_lossy(&fetched.stderr);
        let error = token
            .map(|token| error.replace(token, "***"))
            .unwrap_or_else(|| error.to_string());
        return Err(error.trim().chars().take(1000).collect());
    }
    let refs = git::all_refs(&temp).await?;
    let mut branches: Vec<String> = refs
        .keys()
        .filter_map(|reference| reference.strip_prefix("refs/heads/").map(ToOwned::to_owned))
        .collect();
    let mut tags: Vec<String> = refs
        .keys()
        .filter_map(|reference| reference.strip_prefix("refs/tags/").map(ToOwned::to_owned))
        .collect();
    branches.sort();
    tags.sort();
    if branches.is_empty() {
        return Err("上游没有可预检的分支".to_owned());
    }
    let default_branch = detected_branch
        .filter(|branch| branches.iter().any(|item| item == branch))
        .unwrap_or_else(|| branches[0].clone());
    let head_oid = refs.get(&format!("refs/heads/{default_branch}")).cloned();
    let mut submodules = Vec::new();
    if let Some(head) = head_oid.as_deref()
        && let Ok(output) =
            git::git(&temp, &["show", &format!("{head}:.gitmodules")], None, &[]).await
        && output.status.success()
    {
        submodules = parse_submodules(&String::from_utf8_lossy(&output.stdout));
    }
    let mut lfs_objects = 0i64;
    if let Some(head) = head_oid.as_deref() {
        let output = git::git(
            &temp,
            &[
                "grep",
                "-I",
                "-l",
                "-F",
                "version https://git-lfs.github.com/spec/v1",
                head,
                "--",
            ],
            None,
            &[],
        )
        .await;
        if let Ok(output) = output
            && output.status.success()
        {
            lfs_objects = String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter(|line| !line.trim().is_empty())
                .count() as i64;
        }
    }
    let branch_count = branches.len() as i64;
    let tag_count = tags.len() as i64;
    branches.truncate(500);
    tags.truncate(500);
    let size_bytes = dir_size(&temp);
    let mut guard = guard;
    guard.armed = false;
    let _ = std::fs::remove_dir_all(&temp);
    Ok(ImportPreflight {
        request_id: Uuid::nil(),
        source_url: source_url.to_owned(),
        default_branch,
        head_oid,
        branches,
        tags,
        branch_count,
        tag_count,
        submodules,
        lfs_detected: lfs_objects > 0,
        lfs_objects,
        size_bytes,
    })
}

#[utoipa::path(post,path="/repositories/imports/preflight",request_body=ImportPreflightInput,responses((status=200,body=ImportPreflight),(status=403),(status=422)))]
async fn import_preflight(
    mut a: Auth,
    State(app): State<App>,
    Json(input): Json<ImportPreflightInput>,
) -> Result<Json<ImportPreflight>> {
    a = a.require("repositories.import").await?;
    let source_url = input.source_url.trim().to_owned();
    valid_source_url(&source_url)?;
    let source_token = input
        .source_token
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    if source_token
        .as_ref()
        .is_some_and(|value| value.chars().count() > 500)
    {
        return Err(field_error("source_token", "访问令牌过长"));
    }
    let request_id = a.request_id();
    let (_, _, _, _) = a.commit_external().await?;
    let git_root = app.git_root().to_path_buf();
    let url = source_url.clone();
    let token = source_token.clone();
    let mut result = probe_source(&git_root, &url, token.as_deref())
        .await
        .map_err(|message| {
            Error::detail(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_input",
                "无法预检来源仓库",
                json!({"reason":message}),
            )
        })?;
    result.request_id = request_id;
    Ok(Json(result))
}

#[utoipa::path(post,path="/repositories/imports",request_body=ImportInput,responses((status=200,body=ImportCreated),(status=403),(status=409),(status=422)))]
async fn import_create(
    mut a: Auth,
    State(app): State<App>,
    Json(input): Json<ImportInput>,
) -> Result<Json<ImportCreated>> {
    a = a.require("repositories.import").await?;
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(field_error("name", "仓库名称应为 1 到 80 个字符"));
    }
    let description = input.description.unwrap_or_default();
    if description.chars().count() > 500 {
        return Err(field_error("description", "描述不能超过 500 个字符"));
    }
    let default_branch = input
        .default_branch
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("main")
        .to_owned();
    if !git::valid_branch_name(&default_branch) {
        return Err(field_error("default_branch", "默认分支名称不合法"));
    }
    let visibility = input.visibility.as_deref().unwrap_or("private");
    if !matches!(visibility, "private" | "tenant" | "public") {
        return Err(field_error(
            "visibility",
            "可见范围只能是私有、租户内可读或公开",
        ));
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
    let source_url = input.source_url.trim();
    valid_source_url(source_url)?;
    let metadata_adapter = input
        .metadata_adapter
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !matches!(metadata_adapter.as_str(), "" | "github" | "gitlab") {
        return Err(field_error(
            "metadata_adapter",
            "元数据适配器只能是空值、github 或 gitlab",
        ));
    }
    let source_token = input
        .source_token
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    if source_token
        .as_ref()
        .is_some_and(|value| value.chars().count() > 500)
    {
        return Err(field_error("source_token", "访问令牌过长"));
    }
    let username: String = sqlx::query_scalar(
        "SELECT u.username FROM memberships m JOIN users u ON u.id=m.user_id WHERE m.id=$1",
    )
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    let namespace =
        resolve_namespace(&mut a.tx, a.member, a.admin, input.namespace.as_deref()).await?;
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
    let tenant_code: String =
        sqlx::query_scalar("SELECT code FROM tenants WHERE id=current_tenant()")
            .fetch_one(&mut *a.tx)
            .await?;
    let repository_id = Uuid::new_v4();
    let message = "导入仓库";
    let email = format!("{username}@nexora.local");
    let (created, _) = git::create_bare(
        app.git_root(),
        a.tenant,
        repository_id,
        git::BareInit {
            default_branch: &default_branch,
            files: &[],
            author_name: &username,
            author_email: &email,
            message,
        },
    )
    .await
    .map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "无法初始化导入仓库",
        )
    })?;
    let mut guard = DirGuard {
        path: created,
        armed: true,
    };
    sqlx::query(
        "INSERT INTO repositories(id,tenant_id,namespace,path,name,description,visibility,
           default_branch,archived,created_by,quota_bytes)
         VALUES($1,current_tenant(),$2,$3,$4,$5,$6,$7,true,$8,$9)",
    )
    .bind(repository_id)
    .bind(&namespace)
    .bind(&repo_path)
    .bind(name)
    .bind(description.trim())
    .bind(visibility)
    .bind(&default_branch)
    .bind(a.member)
    .bind(quota_bytes)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO repository_grants(tenant_id,repository_id,membership_id,role,
           review_eligible,created_by)
         VALUES(current_tenant(),$1,$2,'admin',true,$2)",
    )
    .bind(repository_id)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO ref_rules(tenant_id,repository_id,pattern,rules)
         VALUES(current_tenant(),$1,$2,$3)",
    )
    .bind(repository_id)
    .bind(&default_branch)
    .bind(serde_json::to_value(git::RuleSet::protect_main()).unwrap_or(Value::Null))
    .execute(&mut *a.tx)
    .await?;
    let key = super::deploy::secret_key(&app)?;
    let import_id: Uuid = sqlx::query_scalar(
        "INSERT INTO repository_imports(tenant_id,repository_id,source_url,
           source_token_encrypted,created_by,metadata_adapter)
         VALUES(current_tenant(),$1,$2,
           CASE WHEN $3::text IS NULL THEN NULL ELSE pgp_sym_encrypt($3,$4) END,$5,$6)
         RETURNING id",
    )
    .bind(repository_id)
    .bind(source_url)
    .bind(source_token.as_deref())
    .bind(&key)
    .bind(a.member)
    .bind(&metadata_adapter)
    .fetch_one(&mut *a.tx)
    .await?;
    let request_id = a
        .finish_id("repository.import.create", repository_id)
        .await?;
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
    Ok(Json(ImportCreated {
        request_id,
        repository_id,
        import_id,
        full_name: format!("{namespace}/{repo_path}"),
        access_path,
        default_branch,
        clone_url,
        ssh_url,
    }))
}

#[derive(Serialize, ToSchema, FromRow, Clone)]
struct ImportView {
    id: Uuid,
    repository_id: Uuid,
    source_url: String,
    status: String,
    progress: Value,
    error: String,
    attempts: i32,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
}

const IMPORT_SELECT: &str = "SELECT id,repository_id,source_url,status,progress,error,
    attempts,created_by,created_at,updated_at,started_at,finished_at FROM repository_imports";

#[utoipa::path(get,path="/repositories/{id}/import",responses((status=200,body=ImportView),(status=403),(status=404)))]
async fn import_get(a: Auth, Path(id): Path<Uuid>) -> Result<Json<ImportView>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let row: Option<ImportView> = sqlx::query_as(&format!(
        "{IMPORT_SELECT} WHERE tenant_id=current_tenant() AND repository_id=$1
         ORDER BY created_at DESC,id DESC LIMIT 1"
    ))
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let row =
        row.ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "导入记录不存在"))?;
    Ok(Json(row))
}

#[utoipa::path(post,path="/repositories/{id}/imports/{import_id}/retry",responses((status=200,body=Change),(status=403),(status=404),(status=409)))]
async fn import_retry(
    mut a: Auth,
    Path((id, import_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM repository_imports
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(import_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(status) = status else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "导入记录不存在",
        ));
    };
    if status == "queued" || status == "running" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "导入任务尚未结束",
        ));
    }
    sqlx::query(
        "UPDATE repository_imports SET status='queued',error='',progress='{}'::jsonb,
           updated_at=now(),started_at=NULL,finished_at=NULL
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(import_id)
    .execute(&mut *a.tx)
    .await?;
    a.finish("repository.import.retry", import_id).await
}

struct ImportedIssue {
    number: i64,
    title: String,
    body: String,
    state: String,
    author: String,
    labels: Vec<String>,
    milestone: Option<String>,
    comments: Vec<(String, String)>,
    source: String,
}

struct ImportedMilestone {
    title: String,
    description: String,
    due_on: Option<String>,
    state: String,
    author: String,
}

struct ImportedReleaseAsset {
    name: String,
    url: String,
    platform: String,
}

struct ImportedRelease {
    tag_name: String,
    name: String,
    body: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<ImportedReleaseAsset>,
    author: String,
    source: String,
}

struct ImportedLineComment {
    path: String,
    side: String,
    start_line: i64,
    end_line: i64,
    body: String,
    author: String,
}

struct ImportedPull {
    number: i64,
    title: String,
    body: String,
    state: String,
    draft: bool,
    source_branch: String,
    target_branch: String,
    base_oid: String,
    head_oid: String,
    merged_oid: Option<String>,
    labels: Vec<String>,
    author: String,
    comments: Vec<(String, String)>,
    line_comments: Vec<ImportedLineComment>,
    source: String,
}

struct ImportOutcome {
    default_branch: String,
    branches: i64,
    tags: i64,
    head_oid: Option<String>,
    lfs_objects: Vec<(String, i64)>,
    submodules: Vec<(String, String)>,
    issues: Vec<ImportedIssue>,
    milestones: Vec<ImportedMilestone>,
    releases: Vec<ImportedRelease>,
    pulls: Vec<ImportedPull>,
}

fn github_api_base(source_url: &str) -> std::result::Result<String, String> {
    let url = reqwest::Url::parse(source_url).map_err(|_| "来源地址不合法".to_owned())?;
    let host = url.host_str().ok_or_else(|| "来源地址不合法".to_owned())?;
    if host == "github.com" {
        Ok("https://api.github.com".to_owned())
    } else {
        Ok(format!("{}://{host}/api/v3", url.scheme()))
    }
}

fn github_repo_from_url(source_url: &str) -> std::result::Result<(String, String), String> {
    let url = reqwest::Url::parse(source_url).map_err(|_| "来源地址不合法".to_owned())?;
    let path = url
        .path()
        .trim_matches('/')
        .trim_end_matches(".git")
        .to_owned();
    let mut parts = path.split('/');
    let owner = parts.next().filter(|value| !value.is_empty());
    let repo = parts.next().filter(|value| !value.is_empty());
    match (owner, repo, parts.next()) {
        (Some(owner), Some(repo), None) => Ok((owner.to_owned(), repo.to_owned())),
        _ => Err("无法从来源地址识别 GitHub 仓库".to_owned()),
    }
}

async fn fetch_json_pages<F>(mut build: F) -> std::result::Result<Vec<Value>, String>
where
    F: FnMut(u32) -> reqwest::RequestBuilder,
{
    let mut all = Vec::new();
    for page in 1..=10 {
        let response = build(page)
            .send()
            .await
            .map_err(|error| format!("元数据请求失败：{error}"))?;
        if !response.status().is_success() {
            return Err(format!("元数据返回状态 {}", response.status()));
        }
        let value = response
            .json::<Value>()
            .await
            .map_err(|error| format!("元数据响应无法解析：{error}"))?;
        let chunk = value.as_array().cloned().unwrap_or_default();
        let count = chunk.len();
        all.extend(chunk);
        if count < 100 {
            break;
        }
    }
    Ok(all)
}

async fn fetch_github_issues(
    source_url: &str,
    token: Option<&str>,
) -> std::result::Result<Vec<ImportedIssue>, String> {
    let (owner, repo) = github_repo_from_url(source_url)?;
    let client = reqwest::Client::builder()
        .user_agent("nexora-import")
        .build()
        .map_err(|_| "无法创建 GitHub 客户端".to_owned())?;
    let api = format!("{}/repos/{owner}/{repo}", github_api_base(source_url)?);
    let request = async |url: String| -> std::result::Result<Value, String> {
        let mut builder = client
            .get(&url)
            .header("Accept", "application/vnd.github+json");
        if let Some(token) = token {
            builder = builder.bearer_auth(token);
        }
        let response = builder
            .send()
            .await
            .map_err(|error| format!("GitHub 请求失败：{error}"))?;
        if !response.status().is_success() {
            return Err(format!("GitHub 返回状态 {}", response.status()));
        }
        response
            .json::<Value>()
            .await
            .map_err(|error| format!("GitHub 响应无法解析：{error}"))
    };
    let mut all_issues = Vec::new();
    for page in 1..=10 {
        let rows = request(format!("{api}/issues?state=all&per_page=100&page={page}")).await?;
        let chunk = rows.as_array().cloned().unwrap_or_default();
        let count = chunk.len();
        all_issues.extend(chunk);
        if count < 100 {
            break;
        }
    }
    let mut imported = Vec::new();
    for item in all_issues {
        if item.get("pull_request").is_some() {
            continue;
        }
        let Some(number) = item.get("number").and_then(Value::as_i64) else {
            continue;
        };
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let body = item
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let state = if item.get("state").and_then(Value::as_str) == Some("closed") {
            "closed"
        } else {
            "open"
        }
        .to_owned();
        let author = item
            .get("user")
            .and_then(|user| user.get("login"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let labels: Vec<String> = item
            .get("labels")
            .and_then(Value::as_array)
            .map(|labels| {
                labels
                    .iter()
                    .filter_map(|label| label.get("name").and_then(Value::as_str))
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let milestone = item
            .get("milestone")
            .and_then(|value| value.get("title"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let mut comments = Vec::new();
        if item.get("comments").and_then(Value::as_u64).unwrap_or(0) > 0 {
            let rows = fetch_json_pages(|page| {
                let mut builder = client
                    .get(format!(
                        "{api}/issues/{number}/comments?per_page=100&page={page}"
                    ))
                    .header("Accept", "application/vnd.github+json");
                if let Some(token) = token {
                    builder = builder.bearer_auth(token);
                }
                builder
            })
            .await
            .unwrap_or_default();
            for comment in rows {
                let author = comment
                    .get("user")
                    .and_then(|user| user.get("login"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let body = comment
                    .get("body")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                comments.push((author, body));
            }
        }
        imported.push(ImportedIssue {
            number,
            title,
            body,
            state,
            author,
            labels,
            milestone,
            comments,
            source: "github".to_owned(),
        });
    }
    Ok(imported)
}

fn valid_lfs_oid(name: &str) -> bool {
    name.len() == 64
        && name
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

fn collect_lfs_object_files(dir: &FsPath, output: &mut Vec<(String, std::path::PathBuf, u64)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_lfs_object_files(&path, output);
        } else if let Some(name) = path.file_name().and_then(|value| value.to_str())
            && valid_lfs_oid(name)
            && let Ok(metadata) = entry.metadata()
        {
            output.push((name.to_owned(), path, metadata.len()));
        }
    }
}

async fn fetch_github_milestones(
    source_url: &str,
    token: Option<&str>,
) -> std::result::Result<Vec<ImportedMilestone>, String> {
    let (owner, repo) = github_repo_from_url(source_url)?;
    let client = reqwest::Client::builder()
        .user_agent("nexora-import")
        .build()
        .map_err(|_| "无法创建 GitHub 客户端".to_owned())?;
    let api = format!("{}/repos/{owner}/{repo}", github_api_base(source_url)?);
    let rows = fetch_json_pages(|page| {
        let mut builder = client
            .get(format!(
                "{api}/milestones?state=all&per_page=100&page={page}"
            ))
            .header("Accept", "application/vnd.github+json");
        if let Some(token) = token {
            builder = builder.bearer_auth(token);
        }
        builder
    })
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|item| {
            let title = item.get("title").and_then(Value::as_str)?.trim();
            if title.is_empty() {
                return None;
            }
            Some(ImportedMilestone {
                title: title.chars().take(200).collect(),
                description: item
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .chars()
                    .take(4000)
                    .collect(),
                due_on: item
                    .get("due_on")
                    .and_then(Value::as_str)
                    .map(|value| value.chars().take(10).collect()),
                state: if item.get("state").and_then(Value::as_str) == Some("closed") {
                    "closed".to_owned()
                } else {
                    "open".to_owned()
                },
                author: item
                    .get("creator")
                    .and_then(|creator| creator.get("login"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            })
        })
        .collect())
}

async fn fetch_github_releases(
    source_url: &str,
    token: Option<&str>,
) -> std::result::Result<Vec<ImportedRelease>, String> {
    let (owner, repo) = github_repo_from_url(source_url)?;
    let client = reqwest::Client::builder()
        .user_agent("nexora-import")
        .build()
        .map_err(|_| "无法创建 GitHub 客户端".to_owned())?;
    let mut builder = client
        .get(format!(
            "{}/repos/{owner}/{repo}/releases?per_page=100&page=1",
            github_api_base(source_url)?
        ))
        .header("Accept", "application/vnd.github+json");
    if let Some(token) = token {
        builder = builder.bearer_auth(token);
    }
    let response = builder
        .send()
        .await
        .map_err(|error| format!("GitHub 发行版请求失败：{error}"))?;
    if !response.status().is_success() {
        return Err(format!("GitHub 发行版返回状态 {}", response.status()));
    }
    let mut releases = Vec::new();
    let first_rows = response
        .json::<Value>()
        .await
        .map_err(|error| format!("GitHub 发行版响应无法解析：{error}"))?;
    let mut all_rows = first_rows.as_array().cloned().unwrap_or_default();
    for page in 2..=10 {
        if all_rows.len() % 100 != 0 {
            break;
        }
        let mut builder = client
            .get(format!(
                "{}/repos/{owner}/{repo}/releases?per_page=100&page={page}",
                github_api_base(source_url)?
            ))
            .header("Accept", "application/vnd.github+json");
        if let Some(token) = token {
            builder = builder.bearer_auth(token);
        }
        let Ok(response) = builder.send().await else {
            break;
        };
        if !response.status().is_success() {
            break;
        }
        let Ok(rows) = response.json::<Value>().await else {
            break;
        };
        let chunk = rows.as_array().cloned().unwrap_or_default();
        let count = chunk.len();
        all_rows.extend(chunk);
        if count < 100 {
            break;
        }
    }
    for item in all_rows {
        let Some(tag_name) = item.get("tag_name").and_then(Value::as_str) else {
            continue;
        };
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .unwrap_or(tag_name)
            .to_owned();
        let body = item
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let assets = item
            .get("assets")
            .and_then(Value::as_array)
            .map(|assets| {
                assets
                    .iter()
                    .filter_map(|asset| {
                        let name = asset.get("name").and_then(Value::as_str)?;
                        let url = asset.get("url").and_then(Value::as_str).or_else(|| {
                            asset.get("browser_download_url").and_then(Value::as_str)
                        })?;
                        Some(ImportedReleaseAsset {
                            name: name.to_owned(),
                            url: url.to_owned(),
                            platform: "github".to_owned(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        releases.push(ImportedRelease {
            tag_name: tag_name.to_owned(),
            name,
            body,
            draft: item.get("draft").and_then(Value::as_bool).unwrap_or(false),
            prerelease: item
                .get("prerelease")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            assets,
            author: item
                .get("author")
                .and_then(|author| author.get("login"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            source: "github".to_owned(),
        });
    }
    Ok(releases)
}

async fn fetch_github_pulls(
    source_url: &str,
    token: Option<&str>,
) -> std::result::Result<Vec<ImportedPull>, String> {
    let (owner, repo) = github_repo_from_url(source_url)?;
    let client = reqwest::Client::builder()
        .user_agent("nexora-import")
        .build()
        .map_err(|_| "无法创建 GitHub 客户端".to_owned())?;
    let mut builder = client
        .get(format!(
            "{}/repos/{owner}/{repo}/pulls?state=all&per_page=100&page=1",
            github_api_base(source_url)?
        ))
        .header("Accept", "application/vnd.github+json");
    if let Some(token) = token {
        builder = builder.bearer_auth(token);
    }
    let response = builder
        .send()
        .await
        .map_err(|error| format!("GitHub PR 请求失败：{error}"))?;
    if !response.status().is_success() {
        return Err(format!("GitHub PR 返回状态 {}", response.status()));
    }
    let mut pulls = Vec::new();
    let full_name = format!("{owner}/{repo}");
    let first_rows = response
        .json::<Value>()
        .await
        .map_err(|error| format!("GitHub PR 响应无法解析：{error}"))?;
    let mut all_rows = first_rows.as_array().cloned().unwrap_or_default();
    for page in 2..=10 {
        if all_rows.len() % 100 != 0 {
            break;
        }
        let mut builder = client
            .get(format!(
                "{}/repos/{owner}/{repo}/pulls?state=all&per_page=100&page={page}",
                github_api_base(source_url)?
            ))
            .header("Accept", "application/vnd.github+json");
        if let Some(token) = token {
            builder = builder.bearer_auth(token);
        }
        let Ok(response) = builder.send().await else {
            break;
        };
        if !response.status().is_success() {
            break;
        }
        let Ok(rows) = response.json::<Value>().await else {
            break;
        };
        let chunk = rows.as_array().cloned().unwrap_or_default();
        let count = chunk.len();
        all_rows.extend(chunk);
        if count < 100 {
            break;
        }
    }
    for item in all_rows {
        let head_full = item
            .get("head")
            .and_then(|head| head.get("repo"))
            .and_then(|repo| repo.get("full_name"))
            .and_then(Value::as_str);
        let base_full = item
            .get("base")
            .and_then(|base| base.get("repo"))
            .and_then(|repo| repo.get("full_name"))
            .and_then(Value::as_str);
        if head_full != Some(full_name.as_str()) || base_full != Some(full_name.as_str()) {
            continue;
        }
        let head_branch = item
            .get("head")
            .and_then(|head| head.get("ref"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let target_branch = item
            .get("base")
            .and_then(|base| base.get("ref"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let head_oid = item
            .get("head")
            .and_then(|head| head.get("sha"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let base_oid = item
            .get("base")
            .and_then(|base| base.get("sha"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if head_branch.is_empty()
            || target_branch.is_empty()
            || !git::valid_oid(head_oid)
            || !git::valid_oid(base_oid)
        {
            continue;
        }
        let merged = item.get("merged_at").is_some_and(|value| !value.is_null());
        let state = if merged {
            "merged"
        } else if item.get("state").and_then(Value::as_str) == Some("closed") {
            "closed"
        } else {
            "open"
        };
        let labels: Vec<String> = item
            .get("labels")
            .and_then(Value::as_array)
            .map(|labels| {
                labels
                    .iter()
                    .filter_map(|label| label.get("name").and_then(Value::as_str))
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let author = item
            .get("user")
            .and_then(|user| user.get("login"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let pull_number = item.get("number").and_then(Value::as_i64).unwrap_or(0);
        let mut comments = Vec::new();
        if item.get("comments").and_then(Value::as_u64).unwrap_or(0) > 0 {
            let rows = fetch_json_pages(|page| {
                let mut builder = client
                    .get(format!(
                        "{}/repos/{owner}/{repo}/issues/{pull_number}/comments?per_page=100&page={page}",
                        github_api_base(source_url).unwrap_or_default()
                    ))
                    .header("Accept", "application/vnd.github+json");
                if let Some(token) = token {
                    builder = builder.bearer_auth(token);
                }
                builder
            })
            .await
            .unwrap_or_default();
            for comment in rows {
                let author = comment
                    .get("user")
                    .and_then(|user| user.get("login"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let body = comment
                    .get("body")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                comments.push((author, body));
            }
        }
        let reviews = fetch_json_pages(|page| {
            let mut builder = client
                .get(format!(
                    "{}/repos/{owner}/{repo}/pulls/{pull_number}/reviews?per_page=100&page={page}",
                    github_api_base(source_url).unwrap_or_default()
                ))
                .header("Accept", "application/vnd.github+json");
            if let Some(token) = token {
                builder = builder.bearer_auth(token);
            }
            builder
        })
        .await
        .unwrap_or_default();
        for review in reviews {
            let body = review
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if body.is_empty() {
                continue;
            }
            let author = review
                .get("user")
                .and_then(|user| user.get("login"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            comments.push((author, body.to_owned()));
        }
        let mut line_comments = Vec::new();
        if item
            .get("review_comments")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            > 0
        {
            let rows = fetch_json_pages(|page| {
                let mut builder = client
                    .get(format!(
                        "{}/repos/{owner}/{repo}/pulls/{pull_number}/comments?per_page=100&page={page}",
                        github_api_base(source_url).unwrap_or_default()
                    ))
                    .header("Accept", "application/vnd.github+json");
                if let Some(token) = token {
                    builder = builder.bearer_auth(token);
                }
                builder
            })
            .await
            .unwrap_or_default();
            {
                for comment in rows {
                    let Some(path) = comment.get("path").and_then(Value::as_str) else {
                        continue;
                    };
                    let end_line = comment
                        .get("line")
                        .and_then(Value::as_i64)
                        .or_else(|| comment.get("original_line").and_then(Value::as_i64))
                        .unwrap_or(0);
                    let start_line = comment
                        .get("start_line")
                        .and_then(Value::as_i64)
                        .or_else(|| comment.get("original_start_line").and_then(Value::as_i64))
                        .unwrap_or(end_line);
                    if end_line <= 0 || start_line <= 0 || start_line > end_line {
                        continue;
                    }
                    let side = if comment.get("side").and_then(Value::as_str) == Some("LEFT") {
                        "old"
                    } else {
                        "new"
                    };
                    let author = comment
                        .get("user")
                        .and_then(|user| user.get("login"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let body = comment
                        .get("body")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    line_comments.push(ImportedLineComment {
                        path: path.to_owned(),
                        side: side.to_owned(),
                        start_line,
                        end_line,
                        body,
                        author,
                    });
                }
            }
        }
        pulls.push(ImportedPull {
            number: item.get("number").and_then(Value::as_i64).unwrap_or(0),
            title: item
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            body: item
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            state: state.to_owned(),
            draft: item.get("draft").and_then(Value::as_bool).unwrap_or(false),
            source_branch: head_branch.to_owned(),
            target_branch: target_branch.to_owned(),
            base_oid: base_oid.to_owned(),
            head_oid: head_oid.to_owned(),
            merged_oid: item
                .get("merge_commit_sha")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            labels,
            author,
            comments,
            line_comments,
            source: "github".to_owned(),
        });
    }
    Ok(pulls)
}

fn gitlab_api_base(source_url: &str) -> std::result::Result<String, String> {
    let url = reqwest::Url::parse(source_url).map_err(|_| "来源地址不合法".to_owned())?;
    let host = url.host_str().ok_or_else(|| "来源地址不合法".to_owned())?;
    Ok(format!("{}://{host}/api/v4", url.scheme()))
}

fn gitlab_project_from_url(source_url: &str) -> std::result::Result<String, String> {
    let url = reqwest::Url::parse(source_url).map_err(|_| "来源地址不合法".to_owned())?;
    let path = url
        .path()
        .trim_matches('/')
        .trim_end_matches(".git")
        .trim_matches('/')
        .to_owned();
    if path.split('/').filter(|part| !part.is_empty()).count() < 2 {
        return Err("无法从来源地址识别 GitLab 项目".to_owned());
    }
    let encoded: String = path
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.') {
                character.to_string()
            } else {
                format!("%{:02X}", character as u8)
            }
        })
        .collect();
    Ok(encoded)
}

fn gitlab_headers(
    builder: reqwest::RequestBuilder,
    token: Option<&str>,
) -> reqwest::RequestBuilder {
    let builder = builder.header("Accept", "application/json");
    if let Some(token) = token {
        builder.header("PRIVATE-TOKEN", token)
    } else {
        builder
    }
}

async fn fetch_gitlab_issues(
    source_url: &str,
    token: Option<&str>,
) -> std::result::Result<Vec<ImportedIssue>, String> {
    let project = gitlab_project_from_url(source_url)?;
    let client = reqwest::Client::builder()
        .user_agent("nexora-import")
        .build()
        .map_err(|_| "无法创建 GitLab 客户端".to_owned())?;
    let api = format!("{}/projects/{project}", gitlab_api_base(source_url)?);
    let request = async |url: String| -> std::result::Result<Value, String> {
        let builder = gitlab_headers(client.get(&url), token);
        let response = builder
            .send()
            .await
            .map_err(|error| format!("GitLab 请求失败：{error}"))?;
        if !response.status().is_success() {
            return Err(format!("GitLab 返回状态 {}", response.status()));
        }
        response
            .json::<Value>()
            .await
            .map_err(|error| format!("GitLab 响应无法解析：{error}"))
    };
    let mut all_issues = Vec::new();
    for page in 1..=10 {
        let rows = request(format!("{api}/issues?per_page=100&page={page}")).await?;
        let chunk = rows.as_array().cloned().unwrap_or_default();
        let count = chunk.len();
        all_issues.extend(chunk);
        if count < 100 {
            break;
        }
    }
    let mut imported = Vec::new();
    for item in all_issues {
        let Some(number) = item.get("iid").and_then(Value::as_i64) else {
            continue;
        };
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let body = item
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let state = if item.get("state").and_then(Value::as_str) == Some("closed") {
            "closed"
        } else {
            "open"
        }
        .to_owned();
        let author = item
            .get("author")
            .and_then(|value| value.get("username"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let labels = item
            .get("labels")
            .and_then(Value::as_array)
            .map(|labels| {
                labels
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let milestone = item
            .get("milestone")
            .and_then(|value| value.get("title"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let mut comments = Vec::new();
        if item
            .get("user_notes_count")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            > 0
        {
            let rows = fetch_json_pages(|page| {
                gitlab_headers(
                    client.get(format!(
                        "{api}/issues/{number}/notes?per_page=100&page={page}"
                    )),
                    token,
                )
            })
            .await
            .unwrap_or_default();
            for note in rows {
                if note.get("system").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                let author = note
                    .get("author")
                    .and_then(|value| value.get("username"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let body = note
                    .get("body")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                comments.push((author, body));
            }
        }
        imported.push(ImportedIssue {
            number,
            title,
            body,
            state,
            author,
            labels,
            milestone,
            comments,
            source: "gitlab".to_owned(),
        });
    }
    Ok(imported)
}

async fn fetch_gitlab_milestones(
    source_url: &str,
    token: Option<&str>,
) -> std::result::Result<Vec<ImportedMilestone>, String> {
    let project = gitlab_project_from_url(source_url)?;
    let client = reqwest::Client::builder()
        .user_agent("nexora-import")
        .build()
        .map_err(|_| "无法创建 GitLab 客户端".to_owned())?;
    let api = format!("{}/projects/{project}", gitlab_api_base(source_url)?);
    let rows = fetch_json_pages(|page| {
        gitlab_headers(
            client.get(format!(
                "{api}/milestones?state=all&per_page=100&page={page}"
            )),
            token,
        )
    })
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|item| {
            let title = item.get("title").and_then(Value::as_str)?.trim();
            if title.is_empty() {
                return None;
            }
            Some(ImportedMilestone {
                title: title.chars().take(200).collect(),
                description: item
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .chars()
                    .take(4000)
                    .collect(),
                due_on: item
                    .get("due_date")
                    .and_then(Value::as_str)
                    .map(|value| value.chars().take(10).collect()),
                state: if item.get("state").and_then(Value::as_str) == Some("closed") {
                    "closed".to_owned()
                } else {
                    "open".to_owned()
                },
                author: item
                    .get("author")
                    .and_then(|author| author.get("username"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            })
        })
        .collect())
}

async fn fetch_gitlab_releases(
    source_url: &str,
    token: Option<&str>,
) -> std::result::Result<Vec<ImportedRelease>, String> {
    let project = gitlab_project_from_url(source_url)?;
    let client = reqwest::Client::builder()
        .user_agent("nexora-import")
        .build()
        .map_err(|_| "无法创建 GitLab 客户端".to_owned())?;
    let builder = gitlab_headers(
        client.get(format!(
            "{}/projects/{project}/releases?per_page=100&page=1",
            gitlab_api_base(source_url)?
        )),
        token,
    );
    let response = builder
        .send()
        .await
        .map_err(|error| format!("GitLab 发行版请求失败：{error}"))?;
    if !response.status().is_success() {
        return Err(format!("GitLab 发行版返回状态 {}", response.status()));
    }
    let mut releases = Vec::new();
    let first_rows = response
        .json::<Value>()
        .await
        .map_err(|error| format!("GitLab 发行版响应无法解析：{error}"))?;
    let mut all_rows = first_rows.as_array().cloned().unwrap_or_default();
    for page in 2..=10 {
        if all_rows.len() % 100 != 0 {
            break;
        }
        let builder = gitlab_headers(
            client.get(format!(
                "{}/projects/{project}/releases?per_page=100&page={page}",
                gitlab_api_base(source_url)?
            )),
            token,
        );
        let Ok(response) = builder.send().await else {
            break;
        };
        if !response.status().is_success() {
            break;
        }
        let Ok(rows) = response.json::<Value>().await else {
            break;
        };
        let chunk = rows.as_array().cloned().unwrap_or_default();
        let count = chunk.len();
        all_rows.extend(chunk);
        if count < 100 {
            break;
        }
    }
    for item in all_rows {
        let Some(tag_name) = item.get("tag_name").and_then(Value::as_str) else {
            continue;
        };
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .unwrap_or(tag_name)
            .to_owned();
        let body = item
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let assets = item
            .get("assets")
            .and_then(|assets| assets.get("links"))
            .and_then(Value::as_array)
            .map(|assets| {
                assets
                    .iter()
                    .filter_map(|asset| {
                        let name = asset.get("name").and_then(Value::as_str)?;
                        let url = asset
                            .get("direct_asset_url")
                            .and_then(Value::as_str)
                            .or_else(|| asset.get("url").and_then(Value::as_str))?;
                        Some(ImportedReleaseAsset {
                            name: name.to_owned(),
                            url: url.to_owned(),
                            platform: "gitlab".to_owned(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        releases.push(ImportedRelease {
            tag_name: tag_name.to_owned(),
            name,
            body,
            draft: false,
            prerelease: false,
            assets,
            author: item
                .get("author")
                .and_then(|author| author.get("username"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            source: "gitlab".to_owned(),
        });
    }
    Ok(releases)
}

async fn fetch_gitlab_pulls(
    source_url: &str,
    token: Option<&str>,
) -> std::result::Result<Vec<ImportedPull>, String> {
    let project = gitlab_project_from_url(source_url)?;
    let client = reqwest::Client::builder()
        .user_agent("nexora-import")
        .build()
        .map_err(|_| "无法创建 GitLab 客户端".to_owned())?;
    let builder = gitlab_headers(
        client.get(format!(
            "{}/projects/{project}/merge_requests?state=all&per_page=100&page=1",
            gitlab_api_base(source_url)?
        )),
        token,
    );
    let response = builder
        .send()
        .await
        .map_err(|error| format!("GitLab MR 请求失败：{error}"))?;
    if !response.status().is_success() {
        return Err(format!("GitLab MR 返回状态 {}", response.status()));
    }
    let mut pulls = Vec::new();
    let first_rows = response
        .json::<Value>()
        .await
        .map_err(|error| format!("GitLab MR 响应无法解析：{error}"))?;
    let mut all_rows = first_rows.as_array().cloned().unwrap_or_default();
    for page in 2..=10 {
        if all_rows.len() % 100 != 0 {
            break;
        }
        let builder = gitlab_headers(
            client.get(format!(
                "{}/projects/{project}/merge_requests?state=all&per_page=100&page={page}",
                gitlab_api_base(source_url)?
            )),
            token,
        );
        let Ok(response) = builder.send().await else {
            break;
        };
        if !response.status().is_success() {
            break;
        }
        let Ok(rows) = response.json::<Value>().await else {
            break;
        };
        let chunk = rows.as_array().cloned().unwrap_or_default();
        let count = chunk.len();
        all_rows.extend(chunk);
        if count < 100 {
            break;
        }
    }
    for item in all_rows {
        let source_project = item.get("source_project_id").and_then(Value::as_u64);
        let target_project = item.get("target_project_id").and_then(Value::as_u64);
        if source_project.is_some() && target_project.is_some() && source_project != target_project
        {
            continue;
        }
        let source_branch = item
            .get("source_branch")
            .and_then(Value::as_str)
            .unwrap_or("");
        let target_branch = item
            .get("target_branch")
            .and_then(Value::as_str)
            .unwrap_or("");
        let diff_refs = item.get("diff_refs");
        let base_oid = diff_refs
            .and_then(|value| value.get("base_sha"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let head_oid = diff_refs
            .and_then(|value| value.get("head_sha"))
            .and_then(Value::as_str)
            .or_else(|| item.get("sha").and_then(Value::as_str))
            .unwrap_or("");
        if source_branch.is_empty()
            || target_branch.is_empty()
            || !git::valid_oid(base_oid)
            || !git::valid_oid(head_oid)
        {
            continue;
        }
        let raw_state = item
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("opened");
        let state = if raw_state == "merged" {
            "merged"
        } else if raw_state == "closed" || raw_state == "locked" {
            "closed"
        } else {
            "open"
        };
        let labels = item
            .get("labels")
            .and_then(Value::as_array)
            .map(|labels| {
                labels
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let author = item
            .get("author")
            .and_then(|value| value.get("username"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let mr_iid = item.get("iid").and_then(Value::as_i64).unwrap_or(0);
        let mut comments = Vec::new();
        if item
            .get("user_notes_count")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            > 0
        {
            let rows = fetch_json_pages(|page| {
                gitlab_headers(
                    client.get(format!(
                        "{}/projects/{project}/merge_requests/{mr_iid}/notes?per_page=100&page={page}",
                        gitlab_api_base(source_url).unwrap_or_default()
                    )),
                    token,
                )
            })
            .await
            .unwrap_or_default();
            {
                for note in rows {
                    if note.get("system").and_then(Value::as_bool) == Some(true) {
                        continue;
                    }
                    let author = note
                        .get("author")
                        .and_then(|value| value.get("username"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let body = note
                        .get("body")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    comments.push((author, body));
                }
            }
        }
        let mut line_comments = Vec::new();
        if item
            .get("user_notes_count")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            > 0
        {
            let rows = fetch_json_pages(|page| {
                gitlab_headers(
                    client.get(format!(
                        "{}/projects/{project}/merge_requests/{mr_iid}/discussions?per_page=100&page={page}",
                        gitlab_api_base(source_url).unwrap_or_default()
                    )),
                    token,
                )
            })
            .await
            .unwrap_or_default();
            {
                for discussion in rows {
                    for note in discussion
                        .get("notes")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default()
                    {
                        if note.get("system").and_then(Value::as_bool) == Some(true) {
                            continue;
                        }
                        let Some(position) = note.get("position") else {
                            continue;
                        };
                        if position.get("position_type").and_then(Value::as_str) != Some("text") {
                            continue;
                        }
                        let new_line = position.get("new_line").and_then(Value::as_i64);
                        let old_line = position.get("old_line").and_then(Value::as_i64);
                        let (side, fallback_line, path) =
                            if let Some(line) = new_line {
                                (
                                    "new",
                                    line,
                                    position.get("new_path").and_then(Value::as_str).or_else(
                                        || position.get("old_path").and_then(Value::as_str),
                                    ),
                                )
                            } else if let Some(line) = old_line {
                                (
                                    "old",
                                    line,
                                    position.get("old_path").and_then(Value::as_str).or_else(
                                        || position.get("new_path").and_then(Value::as_str),
                                    ),
                                )
                            } else {
                                continue;
                            };
                        let Some(path) = path else {
                            continue;
                        };
                        let line_range = position.get("line_range");
                        let range_start = line_range.and_then(|range| {
                            if side == "new" {
                                range.get("start_new_line").and_then(Value::as_i64)
                            } else {
                                range.get("start_old_line").and_then(Value::as_i64)
                            }
                        });
                        let range_end = line_range.and_then(|range| {
                            if side == "new" {
                                range.get("end_new_line").and_then(Value::as_i64)
                            } else {
                                range.get("end_old_line").and_then(Value::as_i64)
                            }
                        });
                        let start_line = range_start.unwrap_or(fallback_line);
                        let end_line = range_end.unwrap_or(fallback_line);
                        if start_line <= 0 || end_line <= 0 || start_line > end_line {
                            continue;
                        }
                        let author = note
                            .get("author")
                            .and_then(|value| value.get("username"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let body = note
                            .get("body")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        line_comments.push(ImportedLineComment {
                            path: path.to_owned(),
                            side: side.to_owned(),
                            start_line,
                            end_line,
                            body,
                            author,
                        });
                    }
                }
            }
        }
        pulls.push(ImportedPull {
            number: item.get("iid").and_then(Value::as_i64).unwrap_or(0),
            title: item
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            body: item
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            state: state.to_owned(),
            draft: item.get("draft").and_then(Value::as_bool).unwrap_or(false),
            source_branch: source_branch.to_owned(),
            target_branch: target_branch.to_owned(),
            base_oid: base_oid.to_owned(),
            head_oid: head_oid.to_owned(),
            merged_oid: item
                .get("merge_commit_sha")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            labels,
            author,
            comments,
            line_comments: Vec::new(),
            source: "gitlab".to_owned(),
        });
    }
    Ok(pulls)
}

#[allow(clippy::too_many_arguments)]
async fn run_import(
    pool: &PgPool,
    git_root: &FsPath,
    tenant: Uuid,
    repo_id: Uuid,
    import_id: Uuid,
    actor: Uuid,
    source_url: &str,
    token: Option<&str>,
    metadata_adapter: &str,
) -> std::result::Result<ImportOutcome, String> {
    let target_dir = git::repo_git_dir(git_root, tenant, repo_id);
    let lock = git::push_lock(repo_id);
    let _guard = lock.lock().await;
    super::ref_operation::recover_pending_for_repository(
        pool,
        tenant,
        git_root,
        repo_id,
        "import.refs",
    )
    .await?;
    let mut url = reqwest::Url::parse(source_url).map_err(|_| "来源地址不合法".to_owned())?;
    if let Some(token) = token
        && matches!(url.scheme(), "http" | "https")
    {
        url.set_username("token")
            .map_err(|_| "来源地址不支持凭据".to_owned())?;
        url.set_password(Some(token))
            .map_err(|_| "来源地址不支持凭据".to_owned())?;
    }
    let auth_url = url.to_string();
    let symref = git::git_text(&target_dir, &["ls-remote", "--symref", &auth_url, "HEAD"])
        .await
        .unwrap_or_default();
    let detected_branch: Option<String> = symref.lines().find_map(|line| {
        let rest = line.strip_prefix("ref: ")?;
        let reference = rest.split('\t').next()?;
        reference.strip_prefix("refs/heads/").map(ToOwned::to_owned)
    });
    let fetched = git::git(
        &target_dir,
        &[
            "fetch",
            "--prune",
            "--quiet",
            "--no-tags",
            &auth_url,
            "+refs/heads/*:refs/import/heads/*",
            "+refs/tags/*:refs/import/tags/*",
        ],
        None,
        &[],
    )
    .await?;
    if !fetched.status.success() {
        return Err(String::from_utf8_lossy(&fetched.stderr).trim().to_owned());
    }
    let before = git::all_refs(&target_dir).await?;
    let mut planned: Vec<(String, String)> = before
        .iter()
        .filter_map(|(staging, oid)| {
            staging
                .strip_prefix("refs/import/heads/")
                .map(|name| (format!("refs/heads/{name}"), oid.clone()))
                .or_else(|| {
                    staging
                        .strip_prefix("refs/import/tags/")
                        .map(|name| (format!("refs/tags/{name}"), oid.clone()))
                })
        })
        .collect();
    // Import retains its existing prune semantics. Deleted upstream refs are
    // planned explicitly; mirror sync never enters this deletion path.
    planned.extend(
        before
            .keys()
            .filter(|reference| {
                reference.starts_with("refs/heads/") || reference.starts_with("refs/tags/")
            })
            .filter(|reference| {
                let staging = if let Some(name) = reference.strip_prefix("refs/heads/") {
                    format!("refs/import/heads/{name}")
                } else {
                    format!(
                        "refs/import/tags/{}",
                        reference.strip_prefix("refs/tags/").unwrap_or("")
                    )
                };
                !before.contains_key(&staging)
            })
            .map(|reference| (reference.clone(), git::ZERO_OID.to_owned())),
    );
    planned.sort_by(|left, right| left.0.cmp(&right.0));
    planned.dedup_by(|left, right| left.0 == right.0);
    planned.retain(|(reference, oid)| {
        before
            .get(reference)
            .map(String::as_str)
            .unwrap_or(git::ZERO_OID)
            != oid
    });
    let mut branches: Vec<String> = before
        .keys()
        .filter_map(|reference| {
            reference
                .strip_prefix("refs/import/heads/")
                .map(ToOwned::to_owned)
        })
        .collect();
    branches.sort();
    if branches.is_empty() {
        return Err("上游没有可导入的分支".to_owned());
    }
    let staged_head = |branch: &str| before.get(&format!("refs/import/heads/{branch}")).cloned();
    let default_branch = detected_branch
        .filter(|branch| staged_head(branch).is_some())
        .unwrap_or_else(|| branches[0].clone());
    let head_oid = staged_head(&default_branch);
    let request_id = Uuid::new_v4();
    let intents: Vec<super::ref_operation::RefIntent> = planned
        .into_iter()
        .map(|(reference, new_oid)| {
            let old_oid = before
                .get(&reference)
                .cloned()
                .unwrap_or_else(|| git::ZERO_OID.to_owned());
            super::ref_operation::RefIntent::session(
                repo_id,
                request_id,
                actor,
                "import.refs",
                reference,
                old_oid,
                new_oid,
            )
            .with_detail(json!({"import_id":import_id}))
        })
        .collect();
    let ids = super::ref_operation::persist_intents(pool, tenant, &intents).await?;
    for (operation_id, intent) in ids.into_iter().zip(&intents) {
        super::ref_operation::apply_intent(
            pool,
            tenant,
            git_root,
            &target_dir,
            operation_id,
            intent,
        )
        .await?;
    }
    for reference in before
        .keys()
        .filter(|name| name.starts_with("refs/import/"))
    {
        let _ = git::git(&target_dir, &["update-ref", "-d", reference], None, &[]).await;
    }
    let refs = git::all_refs(&target_dir).await?;
    let mut lfs_objects = Vec::new();
    let mut has_lfs = false;
    for oid in refs.values().take(100) {
        let pointers = git::git(
            &target_dir,
            &[
                "grep",
                "-I",
                "-l",
                "-F",
                "version https://git-lfs.github.com/spec/v1",
                oid,
                "--",
            ],
            None,
            &[],
        )
        .await;
        if pointers.is_ok_and(|output| output.status.success() && !output.stdout.is_empty()) {
            has_lfs = true;
            break;
        }
    }
    if has_lfs {
        let version = git::git(&target_dir, &["lfs", "version"], None, &[])
            .await
            .map_err(|_| "无法检查 git-lfs".to_owned())?;
        if !version.status.success() {
            return Err("来源仓库包含 LFS 对象，但导入执行器未安装 git-lfs".to_owned());
        }
        let remote = "nexora-import";
        let _ = git::git(&target_dir, &["remote", "remove", remote], None, &[]).await;
        let added = git::git(
            &target_dir,
            &["remote", "add", remote, &auth_url],
            None,
            &[],
        )
        .await?;
        if !added.status.success() {
            return Err("无法配置 LFS 来源".to_owned());
        }
        let fetched = git::git(&target_dir, &["lfs", "fetch", "--all", remote], None, &[]).await?;
        let _ = git::git(&target_dir, &["remote", "remove", remote], None, &[]).await;
        if !fetched.status.success() {
            return Err(String::from_utf8_lossy(&fetched.stderr)
                .trim()
                .chars()
                .take(1000)
                .collect());
        }
        let mut files = Vec::new();
        collect_lfs_object_files(&target_dir.join("lfs").join("objects"), &mut files);
        for (oid, path, size) in files {
            let final_path = crate::git_lfs::lfs_path(git_root, tenant, repo_id, &oid);
            if let Some(parent) = final_path.parent()
                && let Err(error) = std::fs::create_dir_all(parent)
            {
                return Err(format!("无法保存 LFS 对象：{error}"));
            }
            if !final_path.exists()
                && let Err(error) = tokio::fs::copy(&path, &final_path).await
            {
                return Err(format!("无法保存 LFS 对象 {oid}：{error}"));
            }
            lfs_objects.push((oid, size as i64));
        }
        let _ = std::fs::remove_dir_all(target_dir.join("lfs").join("objects"));
    }
    let mut submodules = Vec::new();
    if let Some(head) = head_oid.as_deref()
        && let Ok(output) = git::git(
            &target_dir,
            &["show", &format!("{head}:.gitmodules")],
            None,
            &[],
        )
        .await
        && output.status.success()
    {
        submodules = parse_submodule_specs(&String::from_utf8_lossy(&output.stdout));
    }
    let (issues, releases, pulls, milestones) = match metadata_adapter {
        "github" => (
            fetch_github_issues(source_url, token).await?,
            fetch_github_releases(source_url, token).await?,
            fetch_github_pulls(source_url, token).await?,
            fetch_github_milestones(source_url, token).await?,
        ),
        "gitlab" => (
            fetch_gitlab_issues(source_url, token).await?,
            fetch_gitlab_releases(source_url, token).await?,
            fetch_gitlab_pulls(source_url, token).await?,
            fetch_gitlab_milestones(source_url, token).await?,
        ),
        _ => (Vec::new(), Vec::new(), Vec::new(), Vec::new()),
    };
    Ok(ImportOutcome {
        default_branch,
        branches: branches.len() as i64,
        tags: refs
            .keys()
            .filter(|reference| reference.starts_with("refs/tags/"))
            .count() as i64,
        head_oid,
        lfs_objects,
        submodules,
        issues,
        milestones,
        releases,
        pulls,
    })
}

async fn imported_author(
    tx: &mut Tx,
    username: &str,
    fallback: Uuid,
) -> std::result::Result<Uuid, sqlx::Error> {
    let username = username.trim();
    if username.is_empty() {
        return Ok(fallback);
    }
    let mapped: Option<Uuid> = sqlx::query_scalar(
        "SELECT m.id FROM memberships m
         JOIN users u ON u.id=m.user_id
         WHERE m.tenant_id=current_tenant() AND m.active AND u.username=$1
         ORDER BY m.created_at,m.id LIMIT 1",
    )
    .bind(username)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(mapped.unwrap_or(fallback))
}

#[allow(clippy::too_many_arguments)]
async fn finish_import(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &FsPath,
    import_id: Uuid,
    repository_id: Uuid,
    created_by: Uuid,
    source_url: &str,
    token: Option<&str>,
    key: &str,
    submodule_depth: i32,
    outcome: std::result::Result<ImportOutcome, String>,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let mut tx = pool.begin().await?;
    crate::modules::scope(&mut tx, tenant)
        .await
        .map_err(|_| "无法设置租户上下文")?;
    match outcome {
        Ok(outcome) => {
            for (oid, size) in &outcome.lfs_objects {
                sqlx::query(
                    "INSERT INTO lfs_objects(tenant_id,repository_id,oid,size,created_by)
                     VALUES(current_tenant(),$1,$2,$3,$4)
                     ON CONFLICT(tenant_id,repository_id,oid) DO UPDATE
                       SET size=EXCLUDED.size,created_by=EXCLUDED.created_by,created_at=now()",
                )
                .bind(repository_id)
                .bind(oid)
                .bind(*size)
                .bind(created_by)
                .execute(&mut *tx)
                .await?;
            }
            sqlx::query(
                "UPDATE repositories SET default_branch=$2,archived=false,updated_at=now(),
                   disk_bytes=COALESCE((SELECT sum(size) FROM lfs_objects
                     WHERE tenant_id=current_tenant() AND repository_id=$1),0)
                 WHERE tenant_id=current_tenant() AND id=$1",
            )
            .bind(repository_id)
            .bind(&outcome.default_branch)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO ref_rules(tenant_id,repository_id,pattern,rules)
                 VALUES(current_tenant(),$1,$2,$3)
                 ON CONFLICT(tenant_id,repository_id,pattern) DO NOTHING",
            )
            .bind(repository_id)
            .bind(&outcome.default_branch)
            .bind(serde_json::to_value(git::RuleSet::protect_main()).unwrap_or(Value::Null))
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "UPDATE repository_imports SET status='completed',progress=$3,error='',
                   finished_at=now(),updated_at=now()
                 WHERE tenant_id=current_tenant() AND id=$1 AND repository_id=$2",
            )
            .bind(import_id)
            .bind(repository_id)
            .bind(json!({
                "default_branch":outcome.default_branch,
                "branches":outcome.branches,
                "tags":outcome.tags,
                "head_oid":outcome.head_oid,
                "lfs_migrated":!outcome.lfs_objects.is_empty(),
                "lfs_objects":outcome.lfs_objects.len(),
                "submodules":outcome.submodules.len(),
                "issues":outcome.issues.len(),
                "releases":outcome.releases.len(),
                "pull_requests":outcome.pulls.len(),
            }))
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO repository_events(tenant_id,repository_id,event_key,kind,
                   actor_membership_id,payload)
                 VALUES(current_tenant(),$1,$2,'import.completed',$3,$4)",
            )
            .bind(repository_id)
            .bind(format!("import.completed:{import_id}"))
            .bind(created_by)
            .bind(json!({
                "import_id":import_id,
                "branches":outcome.branches,
                "tags":outcome.tags,
                "default_branch":outcome.default_branch,
            }))
            .execute(&mut *tx)
            .await?;
            let mut milestone_ids: std::collections::HashMap<String, Uuid> =
                std::collections::HashMap::new();
            for milestone in &outcome.milestones {
                let milestone_author = imported_author(&mut tx, &milestone.author, created_by)
                    .await
                    .map_err(|error| -> Box<dyn std::error::Error> { Box::new(error) })?;
                let milestone_id: Uuid = sqlx::query_scalar(
                    "INSERT INTO milestones(tenant_id,repository_id,title,description,
                       due_on,state,created_by)
                     VALUES(current_tenant(),$1,$2,$3,NULLIF($4,'')::date,$5,$6)
                     ON CONFLICT(tenant_id,repository_id,title) DO UPDATE
                       SET description=EXCLUDED.description,due_on=EXCLUDED.due_on,
                           state=EXCLUDED.state,updated_at=now()
                     RETURNING id",
                )
                .bind(repository_id)
                .bind(&milestone.title)
                .bind(&milestone.description)
                .bind(milestone.due_on.as_deref().unwrap_or(""))
                .bind(&milestone.state)
                .bind(milestone_author)
                .fetch_one(&mut *tx)
                .await?;
                milestone_ids.insert(milestone.title.clone(), milestone_id);
            }
            for issue in &outcome.issues {
                let existing: Option<Uuid> = sqlx::query_scalar(
                    "SELECT id FROM issues
                     WHERE tenant_id=current_tenant() AND repository_id=$1
                       AND external_source=$3 AND external_number=$2",
                )
                .bind(repository_id)
                .bind(issue.number)
                .bind(&issue.source)
                .fetch_optional(&mut *tx)
                .await?;
                if existing.is_some() {
                    continue;
                }
                let next_number: i32 = sqlx::query_scalar(
                    "SELECT COALESCE(max(number),0)+1 FROM issues
                     WHERE tenant_id=current_tenant() AND repository_id=$1",
                )
                .bind(repository_id)
                .fetch_one(&mut *tx)
                .await?;
                let kind = if issue.labels.iter().any(|label| label == "bug") {
                    "bug"
                } else if issue
                    .labels
                    .iter()
                    .any(|label| label == "enhancement" || label == "suggestion")
                {
                    "suggestion"
                } else {
                    "task"
                };
                let issue_author = imported_author(&mut tx, &issue.author, created_by)
                    .await
                    .map_err(|error| -> Box<dyn std::error::Error> { Box::new(error) })?;
                let issue_id: Uuid = sqlx::query_scalar(
                    "INSERT INTO issues(tenant_id,repository_id,number,title,body,kind,state,
                       author_membership_id,labels,milestone_id,external_source,external_number,
                       external_author,created_at)
                     VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,now())
                     RETURNING id",
                )
                .bind(repository_id)
                .bind(next_number)
                .bind(issue.title.chars().take(300).collect::<String>())
                .bind(issue.body.chars().take(100_000).collect::<String>())
                .bind(kind)
                .bind(&issue.state)
                .bind(issue_author)
                .bind(&issue.labels)
                .bind(
                    issue
                        .milestone
                        .as_deref()
                        .and_then(|title| milestone_ids.get(title).copied()),
                )
                .bind(&issue.source)
                .bind(issue.number as i32)
                .bind(issue.author.chars().take(200).collect::<String>())
                .fetch_one(&mut *tx)
                .await?;
                for (author, body) in &issue.comments {
                    let comment_author = imported_author(&mut tx, author, created_by)
                        .await
                        .map_err(|error| -> Box<dyn std::error::Error> { Box::new(error) })?;
                    sqlx::query(
                        "INSERT INTO issue_comments(tenant_id,repository_id,issue_id,
                           author_membership_id,body,external_author)
                         VALUES(current_tenant(),$1,$2,$3,$4,$5)",
                    )
                    .bind(repository_id)
                    .bind(issue_id)
                    .bind(comment_author)
                    .bind(body.chars().take(100_000).collect::<String>())
                    .bind(author.chars().take(200).collect::<String>())
                    .execute(&mut *tx)
                    .await?;
                }
            }
            let repo_dir = git::repo_git_dir(git_root, tenant, repository_id);
            for release in &outcome.releases {
                let existing: Option<Uuid> = sqlx::query_scalar(
                    "SELECT id FROM releases
                     WHERE tenant_id=current_tenant() AND repository_id=$1 AND tag_name=$2",
                )
                .bind(repository_id)
                .bind(&release.tag_name)
                .fetch_optional(&mut *tx)
                .await?;
                if existing.is_some() {
                    continue;
                }
                let Ok(target_commit) = git::resolve_commit(&repo_dir, &release.tag_name).await
                else {
                    continue;
                };
                let release_author = imported_author(&mut tx, &release.author, created_by)
                    .await
                    .map_err(|error| -> Box<dyn std::error::Error> { Box::new(error) })?;
                let release_id: Uuid = sqlx::query_scalar(
                    "INSERT INTO releases(tenant_id,repository_id,tag_name,name,body,draft,
                       prerelease,target_commit_oid,previous_tag,changelog,created_by,
                       published_at,published_by,external_source,external_author)
                     VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,NULL,'',$8,
                       CASE WHEN $5 THEN NULL ELSE now() END,
                       CASE WHEN $5 THEN NULL ELSE $8 END,$9,$10)
                     RETURNING id",
                )
                .bind(repository_id)
                .bind(&release.tag_name)
                .bind(release.name.chars().take(200).collect::<String>())
                .bind(release.body.chars().take(100_000).collect::<String>())
                .bind(release.draft)
                .bind(release.prerelease)
                .bind(target_commit)
                .bind(release_author)
                .bind(&release.source)
                .bind(release.author.chars().take(200).collect::<String>())
                .fetch_one(&mut *tx)
                .await?;
                if !release.assets.is_empty() {
                    let client = reqwest::Client::builder()
                        .user_agent("nexora-import")
                        .build();
                    if let Ok(client) = client {
                        for asset in &release.assets {
                            let name: String = asset
                                .name
                                .chars()
                                .map(|character| {
                                    if character.is_ascii_alphanumeric()
                                        || matches!(character, '-' | '_' | '.')
                                    {
                                        character
                                    } else {
                                        '_'
                                    }
                                })
                                .take(200)
                                .collect();
                            if name.is_empty() || name == "." || name == ".." {
                                continue;
                            }
                            let mut builder = client
                                .get(&asset.url)
                                .header("Accept", "application/octet-stream");
                            if let Some(token) = token {
                                builder = if asset.platform == "gitlab" {
                                    builder.header("PRIVATE-TOKEN", token)
                                } else {
                                    builder.bearer_auth(token)
                                };
                            }
                            let Ok(response) = builder.send().await else {
                                continue;
                            };
                            if !response.status().is_success() {
                                continue;
                            }
                            let Ok(bytes) = response.bytes().await else {
                                continue;
                            };
                            if bytes.len() > 128 * 1024 * 1024 {
                                continue;
                            }
                            let digest = sha2::Sha256::digest(&bytes);
                            let mut sha256 = String::with_capacity(digest.len() * 2);
                            for byte in digest {
                                sha256.push_str(&format!("{byte:02x}"));
                            }
                            let relative = format!(
                                "releases/{}/{}/{}/assets/{}-{}",
                                tenant,
                                repository_id,
                                release_id,
                                Uuid::new_v4().simple(),
                                name
                            );
                            let destination = git_root.join(&relative);
                            let Some(parent) = destination.parent() else {
                                continue;
                            };
                            if std::fs::create_dir_all(parent).is_err()
                                || std::fs::write(&destination, &bytes).is_err()
                            {
                                continue;
                            }
                            sqlx::query(
                                "INSERT INTO release_assets(tenant_id,repository_id,release_id,
                                   name,size,sha256,storage_path)
                                 VALUES(current_tenant(),$1,$2,$3,$4,$5,$6)
                                 ON CONFLICT(tenant_id,release_id,name) DO UPDATE
                                   SET size=EXCLUDED.size,sha256=EXCLUDED.sha256,
                                       storage_path=EXCLUDED.storage_path",
                            )
                            .bind(repository_id)
                            .bind(release_id)
                            .bind(&name)
                            .bind(bytes.len() as i64)
                            .bind(&sha256)
                            .bind(&relative)
                            .execute(&mut *tx)
                            .await?;
                        }
                    }
                }
            }
            for pull in &outcome.pulls {
                let existing: Option<Uuid> = sqlx::query_scalar(
                    "SELECT id FROM pull_requests
                     WHERE tenant_id=current_tenant() AND repository_id=$1
                       AND (number=$2 OR (external_source=$3 AND external_number=$2))",
                )
                .bind(repository_id)
                .bind(pull.number as i32)
                .bind(&pull.source)
                .fetch_optional(&mut *tx)
                .await?;
                if existing.is_some() || pull.number <= 0 {
                    continue;
                }
                let Ok(base) = git::resolve_commit(&repo_dir, &pull.base_oid).await else {
                    continue;
                };
                let Ok(head) = git::resolve_commit(&repo_dir, &pull.head_oid).await else {
                    continue;
                };
                let merge_base = git::git_maybe(&repo_dir, &["merge-base", &base, &head])
                    .await
                    .ok()
                    .flatten()
                    .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned())
                    .filter(|value| !value.is_empty());
                let merged_at = (pull.state == "merged").then(|| "now()".to_owned());
                let _ = merged_at;
                let pull_author = imported_author(&mut tx, &pull.author, created_by)
                    .await
                    .map_err(|error| -> Box<dyn std::error::Error> { Box::new(error) })?;
                let pr_id: Uuid = sqlx::query_scalar(
                    "INSERT INTO pull_requests(tenant_id,repository_id,number,title,body,
                       author_membership_id,source_repository_id,source_branch,target_branch,
                       state,draft,base_oid,head_oid,merge_base_oid,merged_oid,merged_by,
                       merged_at,closed_by,closed_at,labels,external_source,external_number,
                       external_author)
                     VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,
                       CASE WHEN $9='merged' THEN $5 ELSE NULL END,
                       CASE WHEN $9='merged' THEN now() ELSE NULL END,
                       CASE WHEN $9 IN ('closed','merged') THEN $5 ELSE NULL END,
                       CASE WHEN $9 IN ('closed','merged') THEN now() ELSE NULL END,
                       $15,$17,$2,$16)
                     RETURNING id",
                )
                .bind(repository_id)
                .bind(pull.number as i32)
                .bind(pull.title.chars().take(200).collect::<String>())
                .bind(pull.body.chars().take(100_000).collect::<String>())
                .bind(pull_author)
                .bind(repository_id)
                .bind(pull.source_branch.chars().take(200).collect::<String>())
                .bind(pull.target_branch.chars().take(200).collect::<String>())
                .bind(&pull.state)
                .bind(pull.draft)
                .bind(&base)
                .bind(&head)
                .bind(&merge_base)
                .bind(&pull.merged_oid)
                .bind(&pull.labels)
                .bind(pull.author.chars().take(200).collect::<String>())
                .fetch_one(&mut *tx)
                .await?;
                let round_id: Uuid = sqlx::query_scalar(
                    "INSERT INTO review_rounds(tenant_id,repository_id,pull_request_id,round,
                       head_oid,base_oid,merge_base_oid,created_by)
                     VALUES(current_tenant(),$1,$2,1,$3,$4,$5,$6) RETURNING id",
                )
                .bind(repository_id)
                .bind(pr_id)
                .bind(&head)
                .bind(&base)
                .bind(&merge_base)
                .bind(created_by)
                .fetch_one(&mut *tx)
                .await?;
                for (author, body) in &pull.comments {
                    let comment_author = imported_author(&mut tx, author, created_by)
                        .await
                        .map_err(|error| -> Box<dyn std::error::Error> { Box::new(error) })?;
                    sqlx::query(
                        "INSERT INTO pull_request_reviews(tenant_id,repository_id,
                           pull_request_id,round_id,reviewer_membership_id,verdict,body)
                         VALUES(current_tenant(),$1,$2,$3,$4,'comment',$5)",
                    )
                    .bind(repository_id)
                    .bind(pr_id)
                    .bind(round_id)
                    .bind(comment_author)
                    .bind(body.chars().take(100_000).collect::<String>())
                    .execute(&mut *tx)
                    .await?;
                }
                for comment in &pull.line_comments {
                    if super::repository::valid_file_path(&comment.path).is_err() {
                        continue;
                    }
                    let comment_author = imported_author(&mut tx, &comment.author, created_by)
                        .await
                        .map_err(|error| -> Box<dyn std::error::Error> { Box::new(error) })?;
                    sqlx::query(
                        "INSERT INTO review_comments(tenant_id,repository_id,pull_request_id,
                           round_id,review_id,author_membership_id,path,side,start_line,
                           end_line,body)
                         VALUES(current_tenant(),$1,$2,$3,NULL,$4,$5,$6,$7,$8,$9)",
                    )
                    .bind(repository_id)
                    .bind(pr_id)
                    .bind(round_id)
                    .bind(comment_author)
                    .bind(&comment.path)
                    .bind(&comment.side)
                    .bind(comment.start_line as i32)
                    .bind(comment.end_line as i32)
                    .bind(comment.body.chars().take(100_000).collect::<String>())
                    .execute(&mut *tx)
                    .await?;
                }
            }
            if submodule_depth < 2 && !outcome.submodules.is_empty() {
                let parent: Option<(String, String, i64)> = sqlx::query_as(
                    "SELECT namespace,path,quota_bytes FROM repositories
                     WHERE tenant_id=current_tenant() AND id=$1",
                )
                .bind(repository_id)
                .fetch_optional(&mut *tx)
                .await?;
                if let Some((namespace, parent_path, quota_bytes)) = parent {
                    let username: String = sqlx::query_scalar(
                        "SELECT u.username FROM memberships m JOIN users u ON u.id=m.user_id
                         WHERE m.id=$1",
                    )
                    .bind(created_by)
                    .fetch_one(&mut *tx)
                    .await?;
                    let email = format!("{username}@nexora.local");
                    for (submodule_path, submodule_url) in &outcome.submodules {
                        if submodule_url.trim().is_empty() {
                            continue;
                        }
                        let child_path = submodule_repository_path(&parent_path, submodule_path);
                        let taken: Option<Uuid> = sqlx::query_scalar(
                            "SELECT id FROM repositories
                             WHERE tenant_id=current_tenant() AND namespace=$1 AND path=$2",
                        )
                        .bind(&namespace)
                        .bind(&child_path)
                        .fetch_optional(&mut *tx)
                        .await?;
                        if taken.is_some() {
                            continue;
                        }
                        let child_id = Uuid::new_v4();
                        let created = git::create_bare(
                            git_root,
                            tenant,
                            child_id,
                            git::BareInit {
                                default_branch: "main",
                                files: &[],
                                author_name: &username,
                                author_email: &email,
                                message: "导入子模块仓库",
                            },
                        )
                        .await;
                        if created.is_err() {
                            continue;
                        }
                        let name: String = submodule_path.chars().take(80).collect();
                        sqlx::query(
                            "INSERT INTO repositories(id,tenant_id,namespace,path,name,description,
                               visibility,default_branch,archived,created_by,quota_bytes)
                             VALUES($1,current_tenant(),$2,$3,$4,'由导入的子模块创建',
                               'private','main',true,$5,$6)",
                        )
                        .bind(child_id)
                        .bind(&namespace)
                        .bind(&child_path)
                        .bind(name)
                        .bind(created_by)
                        .bind(quota_bytes.max(1024 * 1024))
                        .execute(&mut *tx)
                        .await?;
                        sqlx::query(
                            "INSERT INTO repository_grants(tenant_id,repository_id,membership_id,
                               role,review_eligible,created_by)
                             VALUES(current_tenant(),$1,$2,'admin',true,$2)",
                        )
                        .bind(child_id)
                        .bind(created_by)
                        .execute(&mut *tx)
                        .await?;
                        sqlx::query(
                            "INSERT INTO ref_rules(tenant_id,repository_id,pattern,rules)
                             VALUES(current_tenant(),$1,'main',$2)",
                        )
                        .bind(child_id)
                        .bind(
                            serde_json::to_value(git::RuleSet::protect_main())
                                .unwrap_or(Value::Null),
                        )
                        .execute(&mut *tx)
                        .await?;
                        let source = resolve_submodule_source(source_url, submodule_url);
                        sqlx::query(
                            "INSERT INTO repository_imports(tenant_id,repository_id,source_url,
                               source_token_encrypted,created_by,submodule_depth)
                             VALUES(current_tenant(),$1,$2,
                               CASE WHEN $3::text IS NULL THEN NULL ELSE pgp_sym_encrypt($3,$4) END,
                               $5,$6)",
                        )
                        .bind(child_id)
                        .bind(source)
                        .bind(token)
                        .bind(key)
                        .bind(created_by)
                        .bind(submodule_depth + 1)
                        .execute(&mut *tx)
                        .await?;
                    }
                }
            }
        }
        Err(error) => {
            let error: String = error.chars().take(2000).collect();
            sqlx::query(
                "UPDATE repository_imports SET status='failed',error=$3,
                   finished_at=now(),updated_at=now()
                 WHERE tenant_id=current_tenant() AND id=$1 AND repository_id=$2",
            )
            .bind(import_id)
            .bind(repository_id)
            .bind(&error)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO repository_events(tenant_id,repository_id,event_key,kind,
                   actor_membership_id,payload)
                 VALUES(current_tenant(),$1,$2,'import.failed',$3,$4)",
            )
            .bind(repository_id)
            .bind(format!("import.failed:{import_id}:{}", Uuid::new_v4()))
            .bind(created_by)
            .bind(json!({"import_id":import_id,"error":error}))
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

/// 由 worker 处理导入任务，一次最多处理 2 个，避免长时间阻塞其他任务。
pub(crate) async fn process_imports(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &FsPath,
) -> std::result::Result<usize, Box<dyn std::error::Error>> {
    let key = super::deploy::secret_key_at(git_root)
        .map_err(|_| std::io::Error::other("无法读取导入密钥"))?;
    let mut processed = 0;
    while processed < 2 {
        let mut tx = pool.begin().await?;
        crate::modules::scope(&mut tx, tenant)
            .await
            .map_err(|_| "无法设置租户上下文")?;
        #[derive(FromRow)]
        struct PendingImport {
            id: Uuid,
            repository_id: Uuid,
            source_url: String,
            token: Option<String>,
            created_by: Uuid,
            submodule_depth: i32,
            metadata_adapter: String,
        }
        let job: Option<PendingImport> = sqlx::query_as(
            "SELECT id,repository_id,source_url,
               CASE WHEN source_token_encrypted IS NULL THEN NULL
                    ELSE pgp_sym_decrypt(source_token_encrypted,$1)::text END token,
               created_by,submodule_depth,metadata_adapter
             FROM repository_imports
             WHERE tenant_id=current_tenant() AND status='queued'
             ORDER BY created_at,id LIMIT 1 FOR UPDATE SKIP LOCKED",
        )
        .bind(&key)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(job) = job else {
            tx.commit().await?;
            break;
        };
        sqlx::query(
            "UPDATE repository_imports SET status='running',attempts=attempts+1,
               started_at=now(),updated_at=now() WHERE tenant_id=current_tenant() AND id=$1",
        )
        .bind(job.id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        let outcome = run_import(
            pool,
            git_root,
            tenant,
            job.repository_id,
            job.id,
            job.created_by,
            &job.source_url,
            job.token.as_deref(),
            &job.metadata_adapter,
        )
        .await;
        let outcome = outcome.map_err(|error| {
            if let Some(token) = job.token.as_deref() {
                error.replace(token, "***")
            } else {
                error
            }
        });
        finish_import(
            pool,
            tenant,
            git_root,
            job.id,
            job.repository_id,
            job.created_by,
            &job.source_url,
            job.token.as_deref(),
            &key,
            job.submodule_depth,
            outcome,
        )
        .await?;
        processed += 1;
    }
    Ok(processed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_submodule_paths_and_urls() {
        let specs = parse_submodule_specs(
            "[submodule \"lib\"]\n\tpath = libs/lib\n\turl = ../lib.git\n[submodule \"x\"]\n\tpath = x\n\turl = https://example.test/x.git\n",
        );
        assert_eq!(
            specs,
            vec![
                ("libs/lib".to_owned(), "../lib.git".to_owned()),
                ("x".to_owned(), "https://example.test/x.git".to_owned()),
            ]
        );
    }

    #[test]
    fn resolves_relative_submodule_sources() {
        assert_eq!(
            resolve_submodule_source("https://example.test/org/parent.git", "../lib.git"),
            "https://example.test/org/lib.git"
        );
        assert_eq!(
            resolve_submodule_source(
                "https://example.test/org/parent.git",
                "https://other.test/x.git"
            ),
            "https://other.test/x.git"
        );
    }

    #[test]
    fn extracts_github_repository_from_source_url() {
        assert_eq!(
            github_repo_from_url("https://github.com/acme/demo.git").unwrap(),
            ("acme".to_owned(), "demo".to_owned())
        );
        assert_eq!(
            github_api_base("https://github.example.test/acme/demo.git").unwrap(),
            "https://github.example.test/api/v3"
        );
    }

    #[test]
    fn encodes_gitlab_project_path() {
        assert_eq!(
            gitlab_project_from_url("https://gitlab.com/group/sub/repo.git").unwrap(),
            "group%2Fsub%2Frepo"
        );
        assert_eq!(
            gitlab_api_base("https://gitlab.example.test/group/repo.git").unwrap(),
            "https://gitlab.example.test/api/v4"
        );
    }

    #[test]
    fn creates_safe_child_repository_paths() {
        let path = submodule_repository_path("parent", "libs/My Lib");
        assert!(path.starts_with("parent-sub-libs-my-lib"));
        assert!(path.chars().count() <= 150);
    }
}
