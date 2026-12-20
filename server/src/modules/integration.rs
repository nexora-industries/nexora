use super::project::load;
use super::*;
use axum::extract::Query;
use axum::http::HeaderMap;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use chrono::{DateTime, Utc};
use futures_util::Stream;
use futures_util::stream::unfold;
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use std::convert::Infallible;
use std::time::Duration;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(integrations, integration_create))
        .routes(routes!(integration_update))
        .routes(routes!(integration_events, integration_receive_event))
        .routes(routes!(event_stream))
}

fn label<'a>(value: &'a str, message: &'static str) -> Result<&'a str> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 80 {
        return Err(Error::invalid(message));
    }
    Ok(value)
}

fn secret_ok(value: &str) -> Result<&str> {
    let value = value.trim();
    if value.len() < 16 || value.len() > 200 {
        return Err(Error::invalid("签名密钥应为 16 到 200 个字符"));
    }
    Ok(value)
}

#[derive(Serialize, ToSchema, FromRow)]
struct IntegrationSummary {
    id: Uuid,
    name: String,
    description: String,
    project_id: Option<Uuid>,
    project_name: Option<String>,
    active: bool,
    event_count: i64,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/integrations",responses((status=200,body=[IntegrationSummary]),(status=403)))]
async fn integrations(mut a: Auth) -> Result<Json<Vec<IntegrationSummary>>> {
    a = a.require("admin").await?;
    Ok(Json(
        sqlx::query_as(
            "SELECT i.id,i.name,i.description,i.project_id,p.name project_name,i.active,
               (SELECT count(*) FROM integration_events e WHERE e.integration_id=i.id) event_count,
               i.created_at,i.updated_at
             FROM integrations i LEFT JOIN projects p ON p.id=i.project_id
             ORDER BY i.name",
        )
        .fetch_all(&mut *a.tx)
        .await?,
    ))
}

#[derive(Deserialize, ToSchema)]
struct IntegrationInput {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    project_id: Option<Uuid>,
    secret: String,
}

#[derive(Serialize, ToSchema)]
struct IntegrationMutation {
    request_id: Uuid,
    integration_id: Uuid,
}

#[utoipa::path(post,path="/integrations",request_body=IntegrationInput,responses((status=200,body=IntegrationMutation),(status=403),(status=409),(status=422)))]
async fn integration_create(
    mut a: Auth,
    Json(input): Json<IntegrationInput>,
) -> Result<Json<IntegrationMutation>> {
    a = a.require("admin").await?;
    let name = label(&input.name, "集成名称应为 1 到 80 个字符")?;
    let secret = secret_ok(&input.secret)?;
    if let Some(project_id) = input.project_id
        && load(&mut a.tx, a.member, a.admin, project_id)
            .await?
            .is_none()
    {
        return a.deny("integrations.create", &project_id.to_string()).await;
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO integrations(tenant_id,name,description,project_id,secret)
         VALUES(current_tenant(),$1,$2,$3,$4) RETURNING id",
    )
    .bind(name)
    .bind(input.description.trim())
    .bind(input.project_id)
    .bind(secret)
    .fetch_one(&mut *a.tx)
    .await?;
    let request_id = a.finish_id("integrations.create", id).await?;
    Ok(Json(IntegrationMutation {
        request_id,
        integration_id: id,
    }))
}

#[derive(Deserialize, ToSchema)]
struct IntegrationPatch {
    name: Option<String>,
    description: Option<String>,
    active: Option<bool>,
    secret: Option<String>,
}

#[utoipa::path(patch,path="/integrations/{id}",request_body=IntegrationPatch,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn integration_update(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<IntegrationPatch>,
) -> Result<Json<Change>> {
    a = a.require("admin").await?;
    let row: Option<(String, String, bool)> =
        sqlx::query_as("SELECT name,description,active FROM integrations WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some((name, description, active)) = row else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "集成不存在"));
    };
    let name = match input.name {
        Some(value) => label(&value, "集成名称应为 1 到 80 个字符")?.to_owned(),
        None => name,
    };
    let secret = match input.secret {
        Some(value) => Some(secret_ok(&value)?.to_owned()),
        None => None,
    };
    sqlx::query(
        "UPDATE integrations SET name=$1,description=$2,active=$3,
           secret=COALESCE($4,secret),updated_at=now() WHERE id=$5",
    )
    .bind(&name)
    .bind(input.description.unwrap_or(description).trim())
    .bind(input.active.unwrap_or(active))
    .bind(secret)
    .bind(id)
    .execute(&mut *a.tx)
    .await?;
    a.finish("integrations.update", id).await
}

#[derive(Serialize, ToSchema, FromRow)]
struct IntegrationEventRow {
    id: Uuid,
    integration_id: Uuid,
    event_id: String,
    payload: Value,
    status: String,
    response: Option<Value>,
    created_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/integrations/{id}/events",responses((status=200,body=[IntegrationEventRow]),(status=403),(status=404)))]
async fn integration_events(
    mut a: Auth,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<IntegrationEventRow>>> {
    a = a.require("admin").await?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM integrations WHERE id=$1)")
        .bind(id)
        .fetch_one(&mut *a.tx)
        .await?;
    if !exists {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "集成不存在"));
    }
    Ok(Json(
        sqlx::query_as(
            "SELECT id,integration_id,event_id,payload,status,response,created_at
             FROM integration_events WHERE integration_id=$1 ORDER BY created_at DESC LIMIT 200",
        )
        .bind(id)
        .fetch_all(&mut *a.tx)
        .await?,
    ))
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn verify_signature(secret: &str, event_id: &str, body: &[u8], signature: &str) -> bool {
    let mut mac = match Hmac::<Sha256>::new_from_slice(secret.as_bytes()) {
        Ok(mac) => mac,
        Err(_) => return false,
    };
    mac.update(event_id.as_bytes());
    mac.update(b".");
    mac.update(body);
    let hex = signature.trim();
    if !hex.len().is_multiple_of(2) {
        return false;
    }
    let bytes: Vec<u8> = (0..hex.len() / 2)
        .map(|index| u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).ok())
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default();
    if bytes.is_empty() || bytes.len() != 32 {
        return false;
    }
    mac.verify_slice(&bytes).is_ok()
}

#[derive(Serialize, ToSchema)]
struct IntegrationEventResult {
    request_id: Uuid,
    integration_id: Uuid,
    event_id: String,
    received: bool,
    duplicate: bool,
}

#[utoipa::path(post,path="/integrations/{id}/events",responses((status=200,body=IntegrationEventResult),(status=401),(status=403),(status=404),(status=422)))]
async fn integration_receive_event(
    State(app): State<App>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    body: String,
) -> Result<Json<IntegrationEventResult>> {
    let tenant_code = header(&headers, "x-tenant")
        .ok_or_else(|| Error::new(StatusCode::UNAUTHORIZED, "unauthenticated", "缺少来源租户"))?;
    let event_id = header(&headers, "x-event-id").ok_or_else(|| Error::invalid("缺少事件编号"))?;
    if event_id.chars().count() > 200 {
        return Err(Error::invalid("事件编号不能超过 200 个字符"));
    }
    let signature = header(&headers, "x-signature")
        .ok_or_else(|| Error::new(StatusCode::UNAUTHORIZED, "unauthenticated", "缺少签名"))?;
    let tenant: Option<Uuid> = sqlx::query_scalar("SELECT tenant_by_code($1)")
        .bind(tenant_code)
        .fetch_one(&app.pool)
        .await?;
    let Some(tenant) = tenant else {
        return Err(Error::new(
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
            "来源租户不存在",
        ));
    };
    let mut tx = app.pool.begin().await?;
    scope(&mut tx, tenant).await?;
    let integration: Option<(bool, String)> =
        sqlx::query_as("SELECT active,secret FROM integrations WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((active, secret)) = integration else {
        tx.commit().await?;
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "集成不存在"));
    };
    if !active {
        tx.commit().await?;
        return Err(Error::new(StatusCode::FORBIDDEN, "forbidden", "集成已停用"));
    }
    if !verify_signature(&secret, event_id, body.as_bytes(), signature) {
        tx.commit().await?;
        return Err(Error::new(
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
            "签名校验失败",
        ));
    }
    let payload: Value =
        serde_json::from_str(&body).map_err(|_| Error::invalid("外部事件必须是合法 JSON"))?;
    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO integration_events(tenant_id,integration_id,event_id,payload)
         VALUES(current_tenant(),$1,$2,$3)
         ON CONFLICT(tenant_id,integration_id,event_id) DO NOTHING RETURNING id",
    )
    .bind(id)
    .bind(event_id)
    .bind(&payload)
    .fetch_optional(&mut *tx)
    .await?;
    let duplicate = inserted.is_none();
    if let Some(receipt_id) = inserted {
        sqlx::query(
            "INSERT INTO events(tenant_id,project_id,kind,payload)
             SELECT current_tenant(),project_id,'integration',$2 FROM integrations WHERE id=$1",
        )
        .bind(id)
        .bind(json!({
            "integration_id":id,
            "event_id":event_id,
            "receipt_id":receipt_id,
            "payload":payload
        }))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(IntegrationEventResult {
        request_id: Uuid::new_v4(),
        integration_id: id,
        event_id: event_id.to_owned(),
        received: true,
        duplicate,
    }))
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct EventCursor {
    after: Option<i64>,
}

#[derive(FromRow)]
struct StreamEvent {
    id: i64,
    kind: String,
    project_id: Option<Uuid>,
    payload: Value,
    created_at: DateTime<Utc>,
}

async fn next_event(
    pool: &sqlx::PgPool,
    tenant: Uuid,
    after: i64,
    digest: &[u8],
) -> Result<Option<StreamEvent>> {
    let mut tx = pool.begin().await?;
    scope(&mut tx, tenant).await?;
    let row: Option<StreamEvent> = sqlx::query_as(
        "WITH active_session AS (
            SELECT 1 FROM sessions WHERE token_hash=$2 AND expires_at>now()
         )
         (SELECT id,kind,project_id,payload,created_at FROM events
          WHERE id>$1 AND EXISTS(SELECT FROM active_session) ORDER BY id LIMIT 1)
         UNION ALL
         SELECT $1,'session_revoked',NULL,'{}'::jsonb,now()
         WHERE NOT EXISTS(SELECT FROM active_session)",
    )
    .bind(after)
    .bind(digest)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(row)
}

async fn latest_event_id(pool: &sqlx::PgPool, tenant: Uuid) -> Result<i64> {
    let mut tx = pool.begin().await?;
    scope(&mut tx, tenant).await?;
    let id: Option<i64> = sqlx::query_scalar("SELECT max(id) FROM events")
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(id.unwrap_or(0))
}

#[utoipa::path(get,path="/events",params(EventCursor),responses((status=200)))]
async fn event_stream(
    a: Auth,
    Query(cursor): Query<EventCursor>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = std::result::Result<SseEvent, Infallible>>>> {
    let pool = a.pool.clone();
    let tenant = a.tenant;
    let last = if let Some(after) = cursor.after {
        after
    } else if let Some(header) =
        header(&headers, "last-event-id").and_then(|value| value.parse().ok())
    {
        header
    } else {
        latest_event_id(&a.pool, a.tenant).await?
    };
    let digest = a.session_digest();
    drop(a);
    let stream = unfold(Some((pool, tenant, last, digest)), |state| async move {
        let (pool, tenant, last, digest) = state?;
        loop {
            match next_event(&pool, tenant, last, &digest).await {
                Ok(Some(event)) if event.kind == "session_revoked" => {
                    let sse = SseEvent::default().event("session_revoked").data("{}");
                    return Some((Ok::<SseEvent, Infallible>(sse), None));
                }
                Ok(Some(event)) => {
                    let data = serde_json::to_string(&json!({
                        "id":event.id,
                        "kind":event.kind,
                        "project_id":event.project_id,
                        "payload":event.payload,
                        "created_at":event.created_at
                    }))
                    .unwrap_or_default();
                    let sse = SseEvent::default()
                        .id(event.id.to_string())
                        .event(event.kind.clone())
                        .data(data);
                    return Some((
                        Ok::<SseEvent, Infallible>(sse),
                        Some((pool, tenant, event.id, digest)),
                    ));
                }
                Ok(None) => tokio::time::sleep(Duration::from_secs(2)).await,
                Err(_) => tokio::time::sleep(Duration::from_secs(5)).await,
            }
        }
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}
