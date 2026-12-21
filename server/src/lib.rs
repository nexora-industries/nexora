use axum::{
    Json, Router,
    extract::{Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::path::{Path, PathBuf};
use std::time::Instant;
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;
pub mod git;
pub mod git_lfs;
pub mod git_ssh;
pub mod logging;
mod modules;
pub mod runner;
pub mod worker;

#[derive(Clone)]
pub struct App {
    pool: PgPool,
    secure: bool,
    git_root: PathBuf,
    workspace_root: PathBuf,
    git_base: String,
    ssh_base: String,
}

impl App {
    pub(crate) fn pool(&self) -> &PgPool {
        &self.pool
    }
    pub(crate) fn git_root(&self) -> &Path {
        &self.git_root
    }
    pub(crate) fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }
    pub(crate) fn git_base(&self) -> &str {
        &self.git_base
    }
    pub(crate) fn ssh_base(&self) -> &str {
        &self.ssh_base
    }
}

pub async fn connect(
    owner: &str,
    runtime: Option<&str>,
) -> Result<PgPool, Box<dyn std::error::Error>> {
    let migrate_only = std::env::var("NEXORA_MIGRATE_ONLY")
        .is_ok_and(|value| matches!(value.as_str(), "1" | "true" | "yes"));
    let migrator = if runtime.is_none() || migrate_only {
        let migrations = PgPoolOptions::new()
            .max_connections(1)
            .connect(owner)
            .await?;
        sqlx::migrate!().run(&migrations).await?;
        modules::knowledge_store::migrate_legacy(&migrations).await?;
        modules::html_store::migrate_legacy_records(&migrations).await?;
        modules::workspace_storage::migrate_legacy(
            &migrations,
            &modules::workspace_storage::root_dir(),
            &git_root_dir(),
        )
        .await?;
        let migrator: String = sqlx::query_scalar("SELECT session_user::text")
            .fetch_one(&migrations)
            .await?;
        migrations.close().await;
        migrator
    } else {
        // Long-running processes receive only the restricted runtime URL. The
        // separate migration job is the sole component that needs DDL rights.
        String::new()
    };
    let pool = PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE nexora_app")
                    .execute(&mut *conn)
                    .await?;
                Ok(())
            })
        })
        .connect(runtime.unwrap_or(owner))
        .await?;
    let safe: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM pg_roles WHERE rolname=current_user AND (rolsuper OR rolbypassrls))
          AND ($1 OR NOT EXISTS(SELECT FROM pg_roles WHERE rolname=session_user
                AND (rolsuper OR rolbypassrls OR rolcreaterole OR rolname=$2)))",
    )
    .bind(runtime.is_none())
    .bind(migrator)
    .fetch_one(&pool)
    .await?;
    if !safe {
        return Err("unsafe runtime role".into());
    }
    Ok(pool)
}

/// Re-run the idempotent filesystem migration after restoring legacy metadata.
/// Normal service startup calls the same implementation automatically.
#[doc(hidden)]
pub async fn migrate_workspace_storage(
    pool: &PgPool,
    workspace_root: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    modules::workspace_storage::migrate_legacy(pool, workspace_root, &git_root_dir()).await
}

pub fn api() -> (Router<App>, utoipa::openapi::OpenApi) {
    let (router, mut doc) = OpenApiRouter::new()
        .nest("/api/v1", modules::router())
        .split_for_parts();
    doc.info = utoipa::openapi::Info::new("天枢 · NEXORA", env!("CARGO_PKG_VERSION"));
    (
        router
            .merge(modules::agent_runtime::extra_router())
            .merge(modules::mcp::extra_router()),
        doc,
    )
}

pub fn git_root_dir() -> PathBuf {
    std::env::var("NEXORA_GIT_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("./data/nexora-git"))
}

pub fn execution_root_dir() -> PathBuf {
    std::env::var("NEXORA_EXECUTION_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| git_root_dir())
}

pub fn app(pool: PgPool, secure: bool) -> Router {
    let root = git_root_dir();
    let base = std::env::var("NEXORA_GIT_HTTP_BASE")
        .unwrap_or_else(|_| "http://127.0.0.1:3000/git".to_owned());
    let ssh = std::env::var("NEXORA_GIT_SSH_BASE")
        .unwrap_or_else(|_| "ssh://git@127.0.0.1:2222".to_owned());
    app_with_git(pool, secure, root, base, ssh)
}

pub fn app_with_git(
    pool: PgPool,
    secure: bool,
    git_root: PathBuf,
    git_base: String,
    ssh_base: String,
) -> Router {
    api()
        .0
        .route(
            "/health",
            get(|State(s): State<App>| async move {
                match sqlx::query("SELECT 1").execute(&s.pool).await {
                    Ok(_) => StatusCode::OK,
                    Err(_) => StatusCode::SERVICE_UNAVAILABLE,
                }
            }),
        )
        .route("/git/{*path}", get(git::handle).post(git::handle))
        .route(
            "/git-lfs/{repo_id}/{oid}",
            get(git_lfs::download).put(git_lfs::upload),
        )
        .layer(middleware::from_fn(request_context))
        .with_state(App {
            pool,
            secure,
            git_root,
            workspace_root: modules::workspace_storage::root_dir(),
            git_base,
            ssh_base,
        })
}

async fn request_context(mut req: Request, next: Next) -> Response {
    let id = Uuid::new_v4();
    let started = Instant::now();
    let method = req.method().to_string();
    let path = req.uri().path().to_owned();
    req.extensions_mut().insert(id);
    let mut res = next.run(req).await;
    if path.starts_with("/api/")
        && res.status().is_client_error()
        && !res
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|v| v == "application/json")
    {
        res = Error::new(res.status(), "invalid_request", "请求格式不正确").into_response();
    }
    // 错误响应统一携带 request_id，与响应头一致，便于对账与排查。
    if res.status().is_client_error()
        && res
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|value| value == "application/json")
    {
        let (parts, body) = res.into_parts();
        let bytes = axum::body::to_bytes(body, 1024 * 1024)
            .await
            .unwrap_or_default();
        if let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&bytes)
            && let Some(object) = value.as_object_mut()
        {
            object
                .entry("request_id")
                .or_insert_with(|| serde_json::json!(id));
            if let Ok(payload) = serde_json::to_vec(&value) {
                res = Response::from_parts(parts, axum::body::Body::from(payload));
            } else {
                res = Response::from_parts(parts, axum::body::Body::from(bytes));
            }
        } else {
            res = Response::from_parts(parts, axum::body::Body::from(bytes));
        }
    }
    res.headers_mut()
        .insert("x-request-id", id.to_string().parse().unwrap());
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    tracing::info!(
        "{}",
        serde_json::json!({
            "event":"request",
            "request_id":id,
            "method":method,
            "path":path,
            "status":res.status().as_u16(),
            "duration_ms":started.elapsed().as_millis() as u64
        })
    );
    res
}

struct Error(
    StatusCode,
    &'static str,
    &'static str,
    Option<serde_json::Value>,
);
impl Error {
    fn new(status: StatusCode, code: &'static str, msg: &'static str) -> Self {
        Self(status, code, msg, None)
    }
    fn invalid(msg: &'static str) -> Self {
        Self(StatusCode::UNPROCESSABLE_ENTITY, "invalid_input", msg, None)
    }
    fn detail(
        status: StatusCode,
        code: &'static str,
        msg: &'static str,
        detail: serde_json::Value,
    ) -> Self {
        Self(status, code, msg, Some(detail))
    }
    fn unauthenticated() -> Self {
        Self(
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
            "请重新登录，或检查账号和密码",
            None,
        )
    }
}
impl Error {
    pub(crate) fn code(&self) -> &'static str {
        self.1
    }
    pub(crate) fn message(&self) -> &'static str {
        self.2
    }
    pub(crate) fn detail_value(&self) -> Option<&serde_json::Value> {
        self.3.as_ref()
    }
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let mut body = serde_json::json!({"code":self.1,"message":self.2});
        if let (Some(extra), Some(target)) = (self.3, body.as_object_mut())
            && let Some(extra) = extra.as_object()
        {
            for (key, value) in extra {
                target.insert(key.clone(), value.clone());
            }
        }
        (self.0, Json(body)).into_response()
    }
}
impl From<sqlx::Error> for Error {
    fn from(e: sqlx::Error) -> Self {
        if let Some(db) = e.as_database_error() {
            if db.is_unique_violation() {
                return Self(
                    StatusCode::CONFLICT,
                    "conflict",
                    "账号、成员、租户标识或角色名已存在",
                    None,
                );
            }
            if db.is_check_violation() {
                return Self::invalid("输入不符合要求");
            }
        }
        tracing::error!(
            "database error: {:?}",
            e.as_database_error().and_then(|e| e.code())
        );
        Self(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "数据库操作失败",
            None,
        )
    }
}

#[test]
fn contract_in_sync() {
    assert_eq!(
        api().1.to_pretty_json().unwrap(),
        include_str!("../../contracts/openapi.json").trim_end(),
        "Run ops/generate.sh"
    );
}
