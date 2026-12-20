//! Git LFS：Batch API、带签名的对象传输与文件锁。
//!
//! 对象按租户、仓库和对象标识分区存储；批次接口复用 Git HTTPS 的访问令牌
//! 认证，对象下载/上传地址使用短期 HMAC 凭证并在入口复验当前凭据与仓库权限。

use crate::App;
use crate::git;
use axum::{
    body::{Body, to_bytes},
    extract::{Path, Query, Request, State},
    http::{Method, StatusCode, header},
    response::Response,
};
use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::FromRow;
use std::collections::BTreeMap;
use std::path::{Path as FsPath, PathBuf};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

type Tx = sqlx::Transaction<'static, sqlx::Postgres>;

const MAX_BATCH_BODY: usize = 8 * 1024 * 1024;
const ACTION_TTL_SECONDS: i64 = 3600;

fn lfs_json<T: Serialize>(status: StatusCode, body: &T) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/vnd.git-lfs+json")
        .body(Body::from(serde_json::to_vec(body).unwrap_or_default()))
        .unwrap()
}

fn lfs_error(status: StatusCode, message: &str) -> Response {
    lfs_json(status, &serde_json::json!({"message": message}))
}

fn internal_error() -> Response {
    lfs_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "服务暂时不可用，请稍后重试。",
    )
}

fn valid_oid(oid: &str) -> bool {
    oid.len() == 64
        && oid
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push_str(&format!("{byte:02x}"));
    }
    output
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(text.len() / 2);
    let chars: Vec<char> = text.chars().collect();
    for pair in chars.chunks(2) {
        let high = pair[0].to_digit(16)?;
        let low = pair[1].to_digit(16)?;
        bytes.push(((high << 4) | low) as u8);
    }
    Some(bytes)
}

fn lfs_secret(app: &App) -> Result<Vec<u8>, Response> {
    if let Ok(value) = std::env::var("NEXORA_GIT_LFS_SECRET")
        && !value.is_empty()
    {
        return Ok(value.into_bytes());
    }
    let path = app.git_root().join(".lfs-secret");
    if let Ok(bytes) = std::fs::read(&path)
        && bytes.len() >= 32
    {
        return Ok(bytes);
    }
    let mut bytes = [0u8; 32];
    use ring::rand::{SecureRandom, SystemRandom};
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| internal_error())?;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&path, bytes).map_err(|_| internal_error())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(bytes.to_vec())
}

fn sign(secret: &[u8], message: &str) -> Option<String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).ok()?;
    mac.update(message.as_bytes());
    Some(hex_encode(&mac.finalize().into_bytes()))
}

fn verify(secret: &[u8], message: &str, signature: &str) -> bool {
    let Some(bytes) = hex_decode(signature) else {
        return false;
    };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret) else {
        return false;
    };
    mac.update(message.as_bytes());
    mac.verify_slice(&bytes).is_ok()
}

#[allow(clippy::too_many_arguments)]
fn action_message(
    repo_id: Uuid,
    oid: &str,
    action: &str,
    expires: i64,
    size: i64,
    tenant: Uuid,
    member: Option<Uuid>,
    credential: Option<Uuid>,
) -> String {
    format!(
        "{repo_id}|{oid}|{action}|{expires}|{size}|{tenant}|{}|{}",
        member.map(|value| value.to_string()).unwrap_or_default(),
        credential
            .map(|value| value.to_string())
            .unwrap_or_default(),
    )
}

#[allow(clippy::too_many_arguments)]
fn action_url(
    app: &App,
    repo_id: Uuid,
    oid: &str,
    action: &str,
    size: i64,
    tenant: Uuid,
    member: Option<Uuid>,
    credential: Option<Uuid>,
    secret: &[u8],
) -> Option<String> {
    let expires = Utc::now().timestamp() + ACTION_TTL_SECONDS;
    let message = action_message(
        repo_id, oid, action, expires, size, tenant, member, credential,
    );
    let signature = sign(secret, &message)?;
    let base = app.git_base().trim_end_matches('/');
    let origin = base.strip_suffix("/git").unwrap_or(base);
    let mut url =
        format!("{origin}/git-lfs/{repo_id}/{oid}?a={action}&e={expires}&n={size}&t={tenant}");
    if let Some(member) = member {
        url.push_str(&format!("&m={member}"));
    }
    if let Some(credential) = credential {
        url.push_str(&format!("&c={credential}"));
    }
    url.push_str(&format!("&s={signature}"));
    Some(url)
}

pub(crate) fn lfs_path(root: &FsPath, tenant: Uuid, repo: Uuid, oid: &str) -> PathBuf {
    root.join("lfs")
        .join(tenant.to_string())
        .join(repo.to_string())
        .join(&oid[..2])
        .join(oid)
}

async fn begin(app: &App, tenant: Uuid, write: bool) -> Result<Tx, Response> {
    let mut tx = app.pool().begin().await.map_err(|_| internal_error())?;
    crate::modules::scope(&mut tx, tenant)
        .await
        .map_err(|_| internal_error())?;
    if write {
        crate::modules::lock(&mut tx, tenant)
            .await
            .map_err(|_| internal_error())?;
    }
    Ok(tx)
}

#[derive(Deserialize)]
struct BatchRequest {
    operation: String,
    #[serde(default)]
    transfers: Vec<String>,
    #[serde(default)]
    objects: Vec<BatchObject>,
    #[serde(default)]
    hash_algo: Option<String>,
}

#[derive(Deserialize)]
struct BatchObject {
    oid: String,
    size: i64,
}

#[derive(Serialize)]
struct BatchAction {
    href: String,
}

#[derive(Serialize)]
struct BatchObjectError {
    code: i32,
    message: String,
}

#[derive(Serialize)]
struct BatchResponseObject {
    oid: String,
    size: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    actions: Option<BTreeMap<String, BatchAction>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<BatchObjectError>,
}

#[derive(Serialize)]
struct BatchResponse {
    transfer: String,
    objects: Vec<BatchResponseObject>,
}

async fn batch(app: &App, resolved: &git::Resolved, body: &[u8]) -> Result<Response, Response> {
    let input: BatchRequest = serde_json::from_slice(body)
        .map_err(|_| lfs_error(StatusCode::UNPROCESSABLE_ENTITY, "请求内容无法解析"))?;
    if !matches!(input.operation.as_str(), "upload" | "download") {
        return Err(lfs_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "仅支持 upload 与 download 操作",
        ));
    }
    if !input.transfers.is_empty() && !input.transfers.iter().any(|value| value == "basic") {
        return Err(lfs_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "仅支持 basic 传输",
        ));
    }
    if let Some(hash_algo) = &input.hash_algo
        && hash_algo != "sha256"
    {
        return Err(lfs_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "仅支持 sha256 对象标识",
        ));
    }
    if input.objects.len() > 1000 {
        return Err(lfs_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "单次批次对象过多",
        ));
    }
    let role = resolved.access.as_deref().map(git::role_rank).unwrap_or(0);
    let token = resolved.token.as_ref();
    if input.operation == "upload" {
        let Some(token) = token else {
            return Err(lfs_error(
                StatusCode::UNAUTHORIZED,
                "上传 LFS 对象需要访问令牌。",
            ));
        };
        if !token.scopes.iter().any(|scope| scope == "repo:write") {
            return Err(lfs_error(StatusCode::FORBIDDEN, "访问令牌缺少写入权限。"));
        }
        if role < git::role_rank("developer") {
            return Err(lfs_error(
                StatusCode::FORBIDDEN,
                "当前仓库角色无权上传 LFS 对象。",
            ));
        }
        if resolved.repo.archived {
            return Err(lfs_error(StatusCode::FORBIDDEN, "仓库已归档，停止写入。"));
        }
    } else if let Some(token) = token
        && !token
            .scopes
            .iter()
            .any(|scope| scope == "repo:read" || scope == "repo:write")
    {
        return Err(lfs_error(StatusCode::FORBIDDEN, "访问令牌缺少读取权限。"));
    }
    let secret = lfs_secret(app)?;
    let mut tx = begin(app, resolved.tenant, false).await?;
    let quota_bytes: i64 = sqlx::query_scalar("SELECT quota_bytes FROM repositories WHERE id=$1")
        .bind(resolved.repo.id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| internal_error())?;
    let mut used: i64 = sqlx::query_scalar(
        "SELECT COALESCE((SELECT sum(size) FROM lfs_objects
              WHERE tenant_id=current_tenant() AND repository_id=$1),0)::bigint",
    )
    .bind(resolved.repo.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| internal_error())?;
    let mut output = Vec::with_capacity(input.objects.len());
    for object in input.objects {
        if !valid_oid(&object.oid) || object.size < 0 {
            return Err(lfs_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "LFS 对象标识或大小不合法",
            ));
        }
        let stored: Option<i64> = sqlx::query_scalar(
            "SELECT size FROM lfs_objects
             WHERE tenant_id=current_tenant() AND repository_id=$1 AND oid=$2",
        )
        .bind(resolved.repo.id)
        .bind(&object.oid)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| internal_error())?;
        let path = lfs_path(
            app.git_root(),
            resolved.tenant,
            resolved.repo.id,
            &object.oid,
        );
        let present = stored.is_some() && path.is_file();
        if input.operation == "upload" {
            if present && stored == Some(object.size) {
                output.push(BatchResponseObject {
                    oid: object.oid,
                    size: object.size,
                    actions: None,
                    error: None,
                });
                continue;
            }
            if present && stored != Some(object.size) {
                output.push(BatchResponseObject {
                    oid: object.oid,
                    size: object.size,
                    actions: None,
                    error: Some(BatchObjectError {
                        code: 422,
                        message: "同名对象大小不一致".to_owned(),
                    }),
                });
                continue;
            }
            let existing_credit = if stored.is_some() {
                stored.unwrap_or(0)
            } else {
                0
            };
            if used - existing_credit + object.size > quota_bytes {
                output.push(BatchResponseObject {
                    oid: object.oid,
                    size: object.size,
                    actions: None,
                    error: Some(BatchObjectError {
                        code: 507,
                        message: "仓库容量配额不足".to_owned(),
                    }),
                });
                continue;
            }
            used += object.size;
            let href = action_url(
                app,
                resolved.repo.id,
                &object.oid,
                "upload",
                object.size,
                resolved.tenant,
                token.map(|value| value.membership_id),
                token.map(|value| value.id),
                &secret,
            )
            .ok_or_else(internal_error)?;
            let mut actions = BTreeMap::new();
            actions.insert("upload".to_owned(), BatchAction { href });
            output.push(BatchResponseObject {
                oid: object.oid,
                size: object.size,
                actions: Some(actions),
                error: None,
            });
        } else if present {
            let href = action_url(
                app,
                resolved.repo.id,
                &object.oid,
                "download",
                stored.unwrap_or(object.size),
                resolved.tenant,
                token.map(|value| value.membership_id),
                token.map(|value| value.id),
                &secret,
            )
            .ok_or_else(internal_error)?;
            let mut actions = BTreeMap::new();
            actions.insert("download".to_owned(), BatchAction { href });
            output.push(BatchResponseObject {
                oid: object.oid,
                size: stored.unwrap_or(object.size),
                actions: Some(actions),
                error: None,
            });
        } else {
            output.push(BatchResponseObject {
                oid: object.oid,
                size: object.size,
                actions: None,
                error: Some(BatchObjectError {
                    code: 404,
                    message: "对象不存在".to_owned(),
                }),
            });
        }
    }
    Ok(lfs_json(
        StatusCode::OK,
        &BatchResponse {
            transfer: "basic".to_owned(),
            objects: output,
        },
    ))
}

#[derive(Deserialize)]
pub(crate) struct SignedQuery {
    a: String,
    e: i64,
    n: i64,
    t: Uuid,
    #[serde(default)]
    m: Option<Uuid>,
    #[serde(default)]
    c: Option<Uuid>,
    s: String,
}

#[derive(FromRow)]
struct ActionRepoRow {
    id: Uuid,
    visibility: String,
    archived: bool,
    deleted: bool,
    quota_bytes: i64,
}

#[derive(FromRow)]
struct ActionTokenRow {
    membership_id: Uuid,
    scopes: Vec<String>,
    repository_ids: Option<Vec<Uuid>>,
    revoked: bool,
    expired: bool,
    member_active: bool,
    admin: bool,
}

struct ActionContext {
    tenant: Uuid,
    repo_id: Uuid,
    oid: String,
    size: i64,
    member: Uuid,
    quota_bytes: i64,
}

async fn authorize_action(
    app: &App,
    repo_id: Uuid,
    oid: &str,
    query: &SignedQuery,
    expected_action: &str,
) -> Result<ActionContext, Response> {
    if !valid_oid(oid) {
        return Err(lfs_error(StatusCode::NOT_FOUND, "对象不存在。"));
    }
    if query.a != expected_action {
        return Err(lfs_error(StatusCode::FORBIDDEN, "操作类型不匹配。"));
    }
    if query.e < Utc::now().timestamp() || query.n < 0 {
        return Err(lfs_error(StatusCode::UNAUTHORIZED, "传输凭证已过期。"));
    }
    let secret = lfs_secret(app).map_err(|_| internal_error())?;
    let message = action_message(
        repo_id, oid, &query.a, query.e, query.n, query.t, query.m, query.c,
    );
    if !verify(&secret, &message, &query.s) {
        return Err(lfs_error(StatusCode::UNAUTHORIZED, "传输凭证无效。"));
    }
    if query.m.is_some() != query.c.is_some() {
        return Err(lfs_error(StatusCode::UNAUTHORIZED, "传输凭证无效。"));
    }
    let mut tx = begin(app, query.t, false).await?;
    let tenant_active: Option<bool> = sqlx::query_scalar("SELECT active FROM tenants WHERE id=$1")
        .bind(query.t)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| internal_error())?;
    if tenant_active != Some(true) {
        return Err(lfs_error(StatusCode::NOT_FOUND, "对象不存在。"));
    }
    let repo: Option<ActionRepoRow> = sqlx::query_as(
        "SELECT id,visibility,archived,(deleted_at IS NOT NULL) deleted,quota_bytes
         FROM repositories WHERE tenant_id=current_tenant() AND id=$1",
    )
    .bind(repo_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| internal_error())?;
    let Some(repo) = repo else {
        return Err(lfs_error(StatusCode::NOT_FOUND, "对象不存在。"));
    };
    if repo.deleted {
        return Err(lfs_error(StatusCode::NOT_FOUND, "对象不存在。"));
    }
    let Some(member) = query.m else {
        if expected_action != "download" || repo.visibility != "public" {
            return Err(lfs_error(StatusCode::FORBIDDEN, "无权访问该对象。"));
        }
        return Ok(ActionContext {
            tenant: query.t,
            repo_id: repo.id,
            oid: oid.to_owned(),
            size: query.n,
            member: Uuid::nil(),
            quota_bytes: repo.quota_bytes,
        });
    };
    let token: Option<ActionTokenRow> = sqlx::query_as(
        "SELECT t.membership_id,t.scopes,t.repository_ids,
           (t.revoked_at IS NOT NULL) revoked,
           (t.expires_at IS NOT NULL AND t.expires_at<=now()) expired,
           m.active member_active,
           EXISTS(SELECT FROM membership_roles mr JOIN roles r ON r.id=mr.role_id
                  WHERE mr.membership_id=m.id AND r.builtin) admin
         FROM repository_tokens t JOIN memberships m ON m.id=t.membership_id
         WHERE t.tenant_id=current_tenant() AND t.id=$1",
    )
    .bind(query.c)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| internal_error())?;
    let Some(token) = token else {
        return Err(lfs_error(StatusCode::UNAUTHORIZED, "访问令牌无效。"));
    };
    if token.membership_id != member || token.revoked || token.expired || !token.member_active {
        return Err(lfs_error(StatusCode::UNAUTHORIZED, "访问令牌无效。"));
    }
    if let Some(ids) = &token.repository_ids
        && !ids.contains(&repo_id)
    {
        return Err(lfs_error(StatusCode::FORBIDDEN, "访问令牌不适用于该仓库。"));
    }
    let grant: Option<String> = sqlx::query_scalar(
        "SELECT role FROM repository_grants
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND membership_id=$2
           AND (expires_at IS NULL OR expires_at>now())",
    )
    .bind(repo.id)
    .bind(member)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| internal_error())?;
    let role = if token.admin {
        Some("admin".to_owned())
    } else {
        grant
    };
    let rank = role.as_deref().map(git::role_rank).unwrap_or(0);
    let can_read = role.is_some() || repo.visibility == "tenant" || repo.visibility == "public";
    if expected_action == "upload" {
        if !token.scopes.iter().any(|scope| scope == "repo:write") {
            return Err(lfs_error(StatusCode::FORBIDDEN, "访问令牌缺少写入权限。"));
        }
        if rank < git::role_rank("developer") {
            return Err(lfs_error(
                StatusCode::FORBIDDEN,
                "当前仓库角色无权上传 LFS 对象。",
            ));
        }
        if repo.archived {
            return Err(lfs_error(StatusCode::FORBIDDEN, "仓库已归档，停止写入。"));
        }
    } else {
        if !can_read {
            return Err(lfs_error(StatusCode::FORBIDDEN, "无权访问该对象。"));
        }
        if !token
            .scopes
            .iter()
            .any(|scope| scope == "repo:read" || scope == "repo:write")
        {
            return Err(lfs_error(StatusCode::FORBIDDEN, "访问令牌缺少读取权限。"));
        }
    }
    Ok(ActionContext {
        tenant: query.t,
        repo_id: repo.id,
        oid: oid.to_owned(),
        size: query.n,
        member,
        quota_bytes: repo.quota_bytes,
    })
}

pub(crate) async fn download(
    State(app): State<App>,
    Path((repo_id, oid)): Path<(Uuid, String)>,
    Query(query): Query<SignedQuery>,
) -> Response {
    match download_inner(&app, repo_id, oid, query).await {
        Ok(response) => response,
        Err(response) => response,
    }
}

async fn download_inner(
    app: &App,
    repo_id: Uuid,
    oid: String,
    query: SignedQuery,
) -> Result<Response, Response> {
    let action = authorize_action(app, repo_id, &oid, &query, "download").await?;
    let path = lfs_path(app.git_root(), action.tenant, action.repo_id, &action.oid);
    let file = match tokio::fs::File::open(&path).await {
        Ok(file) => file,
        Err(_) => return Err(lfs_error(StatusCode::NOT_FOUND, "对象不存在。")),
    };
    let size = file
        .metadata()
        .await
        .map(|metadata| metadata.len() as i64)
        .unwrap_or(action.size);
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
    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, size)
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| internal_error()))
}

struct TempPath {
    path: PathBuf,
    armed: bool,
}

impl Drop for TempPath {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

pub(crate) async fn upload(
    State(app): State<App>,
    Path((repo_id, oid)): Path<(Uuid, String)>,
    Query(query): Query<SignedQuery>,
    request: Request,
) -> Response {
    match upload_inner(&app, repo_id, oid, query, request).await {
        Ok(response) => response,
        Err(response) => response,
    }
}

async fn upload_inner(
    app: &App,
    repo_id: Uuid,
    oid: String,
    query: SignedQuery,
    request: Request,
) -> Result<Response, Response> {
    let action = authorize_action(app, repo_id, &oid, &query, "upload").await?;
    {
        let mut tx = begin(app, action.tenant, false).await?;
        let existing: i64 = sqlx::query_scalar(
            "SELECT COALESCE((SELECT size FROM lfs_objects
                  WHERE tenant_id=current_tenant() AND repository_id=$1 AND oid=$2),0)::bigint",
        )
        .bind(action.repo_id)
        .bind(&action.oid)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| internal_error())?;
        let used = crate::modules::repository::repository_used_bytes(
            &mut tx,
            action.repo_id,
            app.git_root(),
        )
        .await
        .map_err(|_| internal_error())?
        .saturating_sub(existing);
        if used.saturating_add(action.size) > action.quota_bytes {
            return Err(lfs_error(
                StatusCode::INSUFFICIENT_STORAGE,
                "仓库容量配额不足。",
            ));
        }
    }
    let temp_dir = app.git_root().join("lfs").join("tmp");
    std::fs::create_dir_all(&temp_dir).map_err(|_| internal_error())?;
    let temp = temp_dir.join(format!("{}.part", Uuid::new_v4()));
    let mut guard = TempPath {
        path: temp.clone(),
        armed: true,
    };
    let mut file = tokio::fs::File::create(&temp)
        .await
        .map_err(|_| internal_error())?;
    let mut hasher = Sha256::new();
    let mut total: i64 = 0;
    let mut stream = std::pin::pin!(request.into_body().into_data_stream());
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| lfs_error(StatusCode::BAD_REQUEST, "上传内容读取失败。"))?;
        total += chunk.len() as i64;
        if total > action.size {
            return Err(lfs_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "上传对象大小与声明不一致。",
            ));
        }
        hasher.update(&chunk);
        file.write_all(&chunk).await.map_err(|_| internal_error())?;
    }
    file.flush().await.map_err(|_| internal_error())?;
    drop(file);
    if total != action.size {
        return Err(lfs_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "上传对象大小与声明不一致。",
        ));
    }
    let digest = hex_encode(&hasher.finalize());
    if digest != action.oid {
        return Err(lfs_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "对象摘要校验失败。",
        ));
    }
    let mut tx = begin(app, action.tenant, true).await?;
    let existing: i64 = sqlx::query_scalar(
        "SELECT COALESCE((SELECT size FROM lfs_objects
              WHERE tenant_id=current_tenant() AND repository_id=$1 AND oid=$2),0)::bigint",
    )
    .bind(action.repo_id)
    .bind(&action.oid)
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| internal_error())?;
    let used =
        crate::modules::repository::repository_used_bytes(&mut tx, action.repo_id, app.git_root())
            .await
            .map_err(|_| internal_error())?
            .saturating_sub(existing);
    if used.saturating_add(action.size) > action.quota_bytes {
        return Err(lfs_error(
            StatusCode::INSUFFICIENT_STORAGE,
            "仓库容量配额不足。",
        ));
    }
    let final_path = lfs_path(app.git_root(), action.tenant, action.repo_id, &action.oid);
    if let Some(parent) = final_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|_| internal_error())?;
    }
    tokio::fs::rename(&temp, &final_path)
        .await
        .map_err(|_| internal_error())?;
    guard.armed = false;
    sqlx::query(
        "INSERT INTO lfs_objects(tenant_id,repository_id,oid,size,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4)
         ON CONFLICT(tenant_id,repository_id,oid) DO UPDATE
           SET size=EXCLUDED.size,created_by=EXCLUDED.created_by,created_at=now()",
    )
    .bind(action.repo_id)
    .bind(&action.oid)
    .bind(action.size)
    .bind(action.member)
    .execute(&mut *tx)
    .await
    .map_err(|_| internal_error())?;
    sqlx::query(
        "UPDATE repositories SET disk_bytes=COALESCE((SELECT sum(size) FROM lfs_objects
             WHERE tenant_id=current_tenant() AND repository_id=$1),0),updated_at=now()
         WHERE id=$1",
    )
    .bind(action.repo_id)
    .execute(&mut *tx)
    .await
    .map_err(|_| internal_error())?;
    tx.commit().await.map_err(|_| internal_error())?;
    Ok(Response::builder()
        .status(StatusCode::OK)
        .body(Body::empty())
        .unwrap())
}

#[derive(FromRow)]
struct LockRow {
    id: Uuid,
    path: String,
    created_at: DateTime<Utc>,
    owner_membership_id: Uuid,
    owner_name: String,
}

#[derive(Serialize)]
struct LockOwnerView {
    name: String,
}

#[derive(Serialize)]
struct LockView {
    id: Uuid,
    path: String,
    locked_at: DateTime<Utc>,
    owner: LockOwnerView,
}

impl LockRow {
    fn view(&self) -> LockView {
        LockView {
            id: self.id,
            path: self.path.clone(),
            locked_at: self.created_at,
            owner: LockOwnerView {
                name: self.owner_name.clone(),
            },
        }
    }
}

const LOCK_SELECT: &str = "SELECT l.id,l.path,l.created_at,l.owner_membership_id,m.name owner_name
    FROM lfs_locks l JOIN memberships m ON m.id=l.owner_membership_id AND m.tenant_id=l.tenant_id";

async fn lock_by_id(tx: &mut Tx, repo_id: Uuid, id: Uuid) -> Result<Option<LockRow>, Response> {
    sqlx::query_as(&format!(
        "{LOCK_SELECT} WHERE l.tenant_id=current_tenant() AND l.repository_id=$1 AND l.id=$2"
    ))
    .bind(repo_id)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| internal_error())
}

fn require_lock_writer(resolved: &git::Resolved) -> Result<&git::TokenRow, Response> {
    let Some(token) = resolved.token.as_ref() else {
        return Err(lfs_error(StatusCode::UNAUTHORIZED, "文件锁需要访问令牌。"));
    };
    if resolved.access.as_deref().map(git::role_rank).unwrap_or(0) < git::role_rank("developer") {
        return Err(lfs_error(
            StatusCode::FORBIDDEN,
            "当前仓库角色不能管理文件锁。",
        ));
    }
    Ok(token)
}

async fn list_locks(
    app: &App,
    resolved: &git::Resolved,
    query: &LockQuery,
) -> Result<Response, Response> {
    let Some(token) = resolved.token.as_ref() else {
        return Err(lfs_error(StatusCode::UNAUTHORIZED, "文件锁需要访问令牌。"));
    };
    let limit = query.limit.unwrap_or(100).clamp(1, 1000);
    let mut tx = begin(app, resolved.tenant, false).await?;
    let rows: Vec<LockRow> = sqlx::query_as(&format!(
        "{LOCK_SELECT} WHERE l.tenant_id=current_tenant() AND l.repository_id=$1
           AND ($2::text IS NULL OR l.path=$2)
           AND ($3::uuid IS NULL OR l.id=$3)
           AND ($4::text IS NULL OR l.ref_name=$4)
         ORDER BY l.created_at,l.id LIMIT $5"
    ))
    .bind(resolved.repo.id)
    .bind(query.path.as_deref())
    .bind(query.id)
    .bind(query.refspec.as_deref())
    .bind(limit)
    .fetch_all(&mut *tx)
    .await
    .map_err(|_| internal_error())?;
    let locks: Vec<LockView> = rows.iter().map(LockRow::view).collect();
    let _ = token;
    Ok(lfs_json(
        StatusCode::OK,
        &serde_json::json!({"locks": locks}),
    ))
}

#[derive(Deserialize, Default)]
struct LockQuery {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    id: Option<Uuid>,
    #[serde(default)]
    refspec: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

#[derive(Deserialize)]
struct LockRef {
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct LockRequest {
    path: String,
    #[serde(default)]
    r#ref: Option<LockRef>,
}

#[derive(Deserialize, Default)]
struct UnlockRequest {
    #[serde(default)]
    force: bool,
}

fn valid_lock_path(path: &str) -> bool {
    !path.is_empty()
        && path.chars().count() <= 512
        && !path.starts_with('/')
        && !path.ends_with('/')
        && !path.contains('\\')
        && !path.contains('\0')
        && !path
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
}

async fn create_lock(
    app: &App,
    resolved: &git::Resolved,
    body: &[u8],
) -> Result<Response, Response> {
    let token = require_lock_writer(resolved)?;
    if resolved.repo.archived {
        return Err(lfs_error(StatusCode::FORBIDDEN, "仓库已归档，停止写入。"));
    }
    let input: LockRequest = serde_json::from_slice(body)
        .map_err(|_| lfs_error(StatusCode::UNPROCESSABLE_ENTITY, "请求内容无法解析"))?;
    if !valid_lock_path(&input.path) {
        return Err(lfs_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "锁定路径不合法",
        ));
    }
    let ref_name = input
        .r#ref
        .as_ref()
        .map(|value| value.name.trim().to_owned())
        .unwrap_or_default();
    if ref_name.chars().count() > 200 || ref_name.chars().any(char::is_control) {
        return Err(lfs_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "引用名称不合法",
        ));
    }
    let mut tx = begin(app, resolved.tenant, true).await?;
    let existing: Option<LockRow> = sqlx::query_as(&format!(
        "{LOCK_SELECT} WHERE l.tenant_id=current_tenant() AND l.repository_id=$1 AND l.path=$2"
    ))
    .bind(resolved.repo.id)
    .bind(&input.path)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| internal_error())?;
    if let Some(existing) = existing {
        return Ok(lfs_json(
            StatusCode::CONFLICT,
            &serde_json::json!({"lock": existing.view(), "message": "文件已被锁定"}),
        ));
    }
    let inserted: Option<(Uuid, DateTime<Utc>)> = sqlx::query_as(
        "INSERT INTO lfs_locks(tenant_id,repository_id,path,ref_name,owner_membership_id)
         VALUES(current_tenant(),$1,$2,$3,$4)
         ON CONFLICT(tenant_id,repository_id,path) DO NOTHING
         RETURNING id,created_at",
    )
    .bind(resolved.repo.id)
    .bind(&input.path)
    .bind(&ref_name)
    .bind(token.membership_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| internal_error())?;
    let Some((id, created_at)) = inserted else {
        let existing: Option<LockRow> = sqlx::query_as(&format!(
            "{LOCK_SELECT} WHERE l.tenant_id=current_tenant() AND l.repository_id=$1 AND l.path=$2"
        ))
        .bind(resolved.repo.id)
        .bind(&input.path)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| internal_error())?;
        return Ok(lfs_json(
            StatusCode::CONFLICT,
            &serde_json::json!({
                "lock": existing.map(|row| row.view()),
                "message": "文件已被锁定",
            }),
        ));
    };
    let owner_name: String = sqlx::query_scalar("SELECT name FROM memberships WHERE id=$1")
        .bind(token.membership_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| internal_error())?;
    tx.commit().await.map_err(|_| internal_error())?;
    let lock = LockView {
        id,
        path: input.path,
        locked_at: created_at,
        owner: LockOwnerView { name: owner_name },
    };
    Ok(lfs_json(
        StatusCode::CREATED,
        &serde_json::json!({"lock": lock}),
    ))
}

async fn verify_locks(
    app: &App,
    resolved: &git::Resolved,
    _body: &[u8],
) -> Result<Response, Response> {
    let Some(token) = resolved.token.as_ref() else {
        return Err(lfs_error(StatusCode::UNAUTHORIZED, "文件锁需要访问令牌。"));
    };
    let mut tx = begin(app, resolved.tenant, false).await?;
    let rows: Vec<LockRow> = sqlx::query_as(&format!(
        "{LOCK_SELECT} WHERE l.tenant_id=current_tenant() AND l.repository_id=$1
         ORDER BY l.created_at,l.id"
    ))
    .bind(resolved.repo.id)
    .fetch_all(&mut *tx)
    .await
    .map_err(|_| internal_error())?;
    let mut ours = Vec::new();
    let mut theirs = Vec::new();
    for row in rows {
        if row.owner_membership_id == token.membership_id {
            ours.push(row.view());
        } else {
            theirs.push(row.view());
        }
    }
    Ok(lfs_json(
        StatusCode::OK,
        &serde_json::json!({"ours": ours, "theirs": theirs}),
    ))
}

async fn unlock(
    app: &App,
    resolved: &git::Resolved,
    id: Uuid,
    body: &[u8],
) -> Result<Response, Response> {
    let token = require_lock_writer(resolved)?;
    let input: UnlockRequest = if body.is_empty() {
        UnlockRequest::default()
    } else {
        serde_json::from_slice(body)
            .map_err(|_| lfs_error(StatusCode::UNPROCESSABLE_ENTITY, "请求内容无法解析"))?
    };
    let mut tx = begin(app, resolved.tenant, true).await?;
    let lock = lock_by_id(&mut tx, resolved.repo.id, id).await?;
    let Some(lock) = lock else {
        return Err(lfs_error(StatusCode::NOT_FOUND, "文件锁不存在。"));
    };
    if lock.owner_membership_id != token.membership_id {
        let rank = resolved.access.as_deref().map(git::role_rank).unwrap_or(0);
        if !input.force || rank < git::role_rank("maintainer") {
            return Err(lfs_error(
                StatusCode::FORBIDDEN,
                "只有锁持有人或维护者可以解除该锁。",
            ));
        }
    }
    sqlx::query(
        "DELETE FROM lfs_locks WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(resolved.repo.id)
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(|_| internal_error())?;
    tx.commit().await.map_err(|_| internal_error())?;
    Ok(lfs_json(
        StatusCode::OK,
        &serde_json::json!({"lock": lock.view()}),
    ))
}

pub(crate) async fn handle(State(app): State<App>, request: Request) -> Response {
    match handle_inner(&app, request).await {
        Ok(response) => response,
        Err(response) => response,
    }
}

async fn handle_inner(app: &App, request: Request) -> Result<Response, Response> {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path().to_owned();
    let method = parts.method.clone();
    let Some(rest) = path.strip_prefix("/git/") else {
        return Err(lfs_error(StatusCode::NOT_FOUND, "不支持的 LFS 请求。"));
    };
    let (tenant, tail) = rest
        .split_once('/')
        .ok_or_else(|| lfs_error(StatusCode::NOT_FOUND, "不支持的 LFS 请求。"))?;
    let (namespace, tail) = tail
        .split_once('/')
        .ok_or_else(|| lfs_error(StatusCode::NOT_FOUND, "不支持的 LFS 请求。"))?;
    let Some(index) = tail.find("/info/lfs/") else {
        return Err(lfs_error(StatusCode::NOT_FOUND, "不支持的 LFS 请求。"));
    };
    let repo_part = &tail[..index];
    let subpath = &tail[index + "/info/lfs/".len()..];
    let repo_path = repo_part.strip_suffix(".git").unwrap_or(repo_part);
    if tenant.is_empty() || namespace.is_empty() || repo_path.is_empty() {
        return Err(lfs_error(StatusCode::NOT_FOUND, "不支持的 LFS 请求。"));
    }
    let resolved = git::resolve_access(app, tenant, namespace, repo_path, &parts.headers).await?;
    let body = if method == Method::POST {
        to_bytes(body, MAX_BATCH_BODY)
            .await
            .map_err(|_| lfs_error(StatusCode::PAYLOAD_TOO_LARGE, "请求内容过大。"))?
            .to_vec()
    } else {
        Vec::new()
    };
    if subpath == "objects/batch" && method == Method::POST {
        return batch(app, &resolved, &body).await;
    }
    if subpath == "locks" && method == Method::GET {
        let query = axum::extract::Query::<LockQuery>::try_from_uri(&parts.uri)
            .map(|query| query.0)
            .unwrap_or_default();
        return list_locks(app, &resolved, &query).await;
    }
    if subpath == "locks" && method == Method::POST {
        return create_lock(app, &resolved, &body).await;
    }
    if subpath == "locks/verify" && method == Method::POST {
        return verify_locks(app, &resolved, &body).await;
    }
    if let Some(id_text) = subpath
        .strip_prefix("locks/")
        .and_then(|value| value.strip_suffix("/unlock"))
        && method == Method::POST
    {
        let id = Uuid::parse_str(id_text)
            .map_err(|_| lfs_error(StatusCode::NOT_FOUND, "文件锁不存在。"))?;
        return unlock(app, &resolved, id, &body).await;
    }
    Err(lfs_error(StatusCode::NOT_FOUND, "不支持的 LFS 请求。"))
}
