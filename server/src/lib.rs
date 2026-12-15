use axum::{
    Json, Router,
    extract::{Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::time::Instant;
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;
mod modules;
pub mod runner;
pub mod worker;

#[derive(Clone)]
pub struct App {
    pool: PgPool,
    secure: bool,
}

pub async fn connect(
    owner: &str,
    runtime: Option<&str>,
) -> Result<PgPool, Box<dyn std::error::Error>> {
    let migrations = PgPoolOptions::new()
        .max_connections(1)
        .connect(owner)
        .await?;
    sqlx::migrate!().run(&migrations).await?;
    let migrator: String = sqlx::query_scalar("SELECT session_user::text")
        .fetch_one(&migrations)
        .await?;
    migrations.close().await;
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

pub fn api() -> (Router<App>, utoipa::openapi::OpenApi) {
    let (router, mut doc) = OpenApiRouter::new()
        .nest("/api/v1", modules::router())
        .split_for_parts();
    doc.info = utoipa::openapi::Info::new("天枢 · NEXORA", env!("CARGO_PKG_VERSION"));
    (router, doc)
}

pub fn app(pool: PgPool, secure: bool) -> Router {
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
        .layer(middleware::from_fn(request_context))
        .with_state(App { pool, secure })
}

async fn request_context(mut req: Request, next: Next) -> Response {
    let id = Uuid::new_v4();
    let started = Instant::now();
    let method = req.method().to_string();
    let path = req.uri().path().to_owned();
    req.extensions_mut().insert(id);
    let mut res = next.run(req).await;
    if res.status().is_client_error()
        && !res
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|v| v == "application/json")
    {
        res = Error::new(res.status(), "invalid_request", "请求格式不正确").into_response();
    }
    res.headers_mut()
        .insert("x-request-id", id.to_string().parse().unwrap());
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    eprintln!(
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
            "请重新登录，或检查租户、账号和密码",
            None,
        )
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
        eprintln!(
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
