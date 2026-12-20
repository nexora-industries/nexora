use super::repository::{field_error, load_repo, repo_not_found};
use super::*;
use axum::extract::{Query, State};
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use sqlx::{FromRow, PgPool};
use std::path::Path as FsPath;
use utoipa::IntoParams;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(webhook_list, webhook_create))
        .routes(routes!(webhook_update, webhook_delete))
        .routes(routes!(webhook_deliveries))
        .routes(routes!(webhook_delivery_get))
        .routes(routes!(webhook_delivery_retry))
        .routes(routes!(webhook_delivery_replay))
}

fn valid_url(url: &str) -> bool {
    if url.is_empty() || url.chars().count() > 2000 {
        return false;
    }
    reqwest::Url::parse(url)
        .map(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
        .unwrap_or(false)
}

fn normalize_events(events: Option<Vec<String>>) -> Result<Vec<String>> {
    let Some(events) = events else {
        return Ok(Vec::new());
    };
    if events.len() > 100 {
        return Err(field_error("events", "事件订阅数量不能超过 100"));
    }
    let mut result = Vec::new();
    for event in events {
        let event = event.trim().to_owned();
        if event.is_empty()
            || event.chars().count() > 100
            || !event
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '*'))
        {
            return Err(field_error("events", "事件名称不合法"));
        }
        if !result.contains(&event) {
            result.push(event);
        }
    }
    Ok(result)
}

fn validate_secret(secret: &str) -> Result<()> {
    let length = secret.chars().count();
    if !(8..=200).contains(&length) {
        return Err(field_error("secret", "Webhook 密钥应为 8 到 200 个字符"));
    }
    Ok(())
}

fn generate_secret() -> Result<String> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0u8; 32];
    SystemRandom::new().fill(&mut bytes).map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "无法生成 Webhook 密钥",
        )
    })?;
    let mut secret = String::new();
    for byte in bytes {
        secret.push_str(&format!("{byte:02x}"));
    }
    Ok(secret)
}

#[derive(FromRow)]
struct WebhookRow {
    url: String,
    events: Vec<String>,
    active: bool,
    description: String,
    deleted_at: Option<DateTime<Utc>>,
}

#[derive(FromRow)]
struct WebhookListRow {
    id: Uuid,
    repository_id: Uuid,
    url: String,
    events: Vec<String>,
    active: bool,
    description: String,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    deleted_at: Option<DateTime<Utc>>,
    pending_count: i64,
    delivered_count: i64,
    failed_count: i64,
}

#[derive(Serialize, ToSchema)]
struct WebhookView {
    id: Uuid,
    repository_id: Uuid,
    url: String,
    events: Vec<String>,
    active: bool,
    description: String,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    deleted_at: Option<DateTime<Utc>>,
    pending_count: i64,
    delivered_count: i64,
    failed_count: i64,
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

async fn load_webhook(tx: &mut Tx, repo_id: Uuid, webhook_id: Uuid) -> Result<Option<WebhookRow>> {
    Ok(sqlx::query_as(
        "SELECT url,events,active,description,deleted_at
         FROM repository_webhooks
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(repo_id)
    .bind(webhook_id)
    .fetch_optional(&mut **tx)
    .await?)
}

#[utoipa::path(get,path="/repositories/{id}/webhooks",responses((status=200,body=[WebhookView]),(status=403),(status=404)))]
async fn webhook_list(a: Auth, Path(id): Path<Uuid>) -> Result<Json<Vec<WebhookView>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let rows: Vec<WebhookListRow> = sqlx::query_as(
        "SELECT w.id,w.repository_id,w.url,w.events,w.active,w.description,w.created_by,
           w.created_at,w.updated_at,w.deleted_at,
           (SELECT count(*) FROM webhook_deliveries d
             WHERE d.tenant_id=w.tenant_id AND d.webhook_id=w.id
               AND d.status IN ('pending','processing')) pending_count,
           (SELECT count(*) FROM webhook_deliveries d
             WHERE d.tenant_id=w.tenant_id AND d.webhook_id=w.id
               AND d.status='success') delivered_count,
           (SELECT count(*) FROM webhook_deliveries d
             WHERE d.tenant_id=w.tenant_id AND d.webhook_id=w.id
               AND d.status='failure') failed_count
         FROM repository_webhooks w
         WHERE w.tenant_id=current_tenant() AND w.repository_id=$1 AND w.deleted_at IS NULL
         ORDER BY w.created_at,w.id",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|row| WebhookView {
                id: row.id,
                repository_id: row.repository_id,
                url: row.url,
                events: row.events,
                active: row.active,
                description: row.description,
                created_by: row.created_by,
                created_at: row.created_at,
                updated_at: row.updated_at,
                deleted_at: row.deleted_at,
                pending_count: row.pending_count,
                delivered_count: row.delivered_count,
                failed_count: row.failed_count,
            })
            .collect(),
    ))
}

#[derive(Deserialize, ToSchema)]
struct WebhookInput {
    url: String,
    #[serde(default)]
    events: Option<Vec<String>>,
    #[serde(default)]
    active: Option<bool>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    secret: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct WebhookCreated {
    request_id: Uuid,
    webhook_id: Uuid,
    secret: String,
}

#[utoipa::path(post,path="/repositories/{id}/webhooks",request_body=WebhookInput,responses((status=200,body=WebhookCreated),(status=403),(status=404),(status=422)))]
async fn webhook_create(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Json(input): Json<WebhookInput>,
) -> Result<Json<WebhookCreated>> {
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
    let url = input.url.trim();
    if !valid_url(url) {
        return Err(field_error("url", "Webhook 地址必须是 http 或 https URL"));
    }
    let events = normalize_events(input.events)?;
    let description = input.description.unwrap_or_default();
    if description.chars().count() > 500 {
        return Err(field_error(
            "description",
            "Webhook 说明不能超过 500 个字符",
        ));
    }
    let secret = match input.secret {
        Some(secret) if !secret.is_empty() => {
            validate_secret(&secret)?;
            secret
        }
        _ => generate_secret()?,
    };
    let key = super::deploy::secret_key(&app)?;
    let webhook_id: Uuid = sqlx::query_scalar(
        "INSERT INTO repository_webhooks(tenant_id,repository_id,url,secret_encrypted,
           events,active,description,created_by)
         VALUES(current_tenant(),$1,$2,pgp_sym_encrypt($3,$4),$5,$6,$7,$8)
         RETURNING id",
    )
    .bind(id)
    .bind(url)
    .bind(&secret)
    .bind(&key)
    .bind(&events)
    .bind(input.active.unwrap_or(true))
    .bind(description.trim())
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "webhook.created",
        a.member,
        json!({"webhook_id":webhook_id,"url":url,"events":events}),
    )
    .await?;
    let request_id = a.finish_id("repository.webhook.create", webhook_id).await?;
    Ok(Json(WebhookCreated {
        request_id,
        webhook_id,
        secret,
    }))
}

#[derive(Deserialize, ToSchema)]
struct WebhookUpdate {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    events: Option<Vec<String>>,
    #[serde(default)]
    active: Option<bool>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    secret: Option<String>,
}

#[utoipa::path(patch,path="/repositories/{id}/webhooks/{webhook_id}",request_body=WebhookUpdate,responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn webhook_update(
    mut a: Auth,
    State(app): State<App>,
    Path((id, webhook_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<WebhookUpdate>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let webhook = load_webhook(&mut a.tx, id, webhook_id)
        .await?
        .filter(|webhook| webhook.deleted_at.is_none())
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "Webhook 不存在"))?;
    let url = match input.url {
        Some(value) => {
            let value = value.trim().to_owned();
            if !valid_url(&value) {
                return Err(field_error("url", "Webhook 地址必须是 http 或 https URL"));
            }
            value
        }
        None => webhook.url,
    };
    let events = if input.events.is_some() {
        normalize_events(input.events)?
    } else {
        webhook.events
    };
    let active = input.active.unwrap_or(webhook.active);
    let description = match input.description {
        Some(value) => {
            if value.chars().count() > 500 {
                return Err(field_error(
                    "description",
                    "Webhook 说明不能超过 500 个字符",
                ));
            }
            value
        }
        None => webhook.description,
    };
    if let Some(secret) = input.secret.as_deref().filter(|value| !value.is_empty()) {
        validate_secret(secret)?;
        let key = super::deploy::secret_key(&app)?;
        sqlx::query(
            "UPDATE repository_webhooks SET secret_encrypted=pgp_sym_encrypt($3,$4)
             WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
        )
        .bind(id)
        .bind(webhook_id)
        .bind(secret)
        .bind(&key)
        .execute(&mut *a.tx)
        .await?;
    }
    sqlx::query(
        "UPDATE repository_webhooks SET url=$3,events=$4,active=$5,description=$6,
           updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(webhook_id)
    .bind(&url)
    .bind(&events)
    .bind(active)
    .bind(description.trim())
    .execute(&mut *a.tx)
    .await?;
    if !active {
        sqlx::query(
            "UPDATE webhook_deliveries SET status='failure',last_error='订阅已停用',
               processing_started_at=NULL,updated_at=now()
             WHERE tenant_id=current_tenant() AND webhook_id=$1
               AND status IN ('pending','processing')",
        )
        .bind(webhook_id)
        .execute(&mut *a.tx)
        .await?;
    }
    record_event(
        &mut a.tx,
        id,
        "webhook.updated",
        a.member,
        json!({"webhook_id":webhook_id,"url":url,"events":events,"active":active}),
    )
    .await?;
    a.finish("repository.webhook.update", webhook_id).await
}

#[utoipa::path(delete,path="/repositories/{id}/webhooks/{webhook_id}",responses((status=200,body=Change),(status=403),(status=404)))]
async fn webhook_delete(
    mut a: Auth,
    Path((id, webhook_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    load_webhook(&mut a.tx, id, webhook_id)
        .await?
        .filter(|webhook| webhook.deleted_at.is_none())
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "Webhook 不存在"))?;
    sqlx::query(
        "UPDATE repository_webhooks SET active=false,deleted_at=now(),updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(webhook_id)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "UPDATE webhook_deliveries SET status='failure',last_error='订阅已删除',
           processing_started_at=NULL,updated_at=now()
         WHERE tenant_id=current_tenant() AND webhook_id=$1
           AND status IN ('pending','processing')",
    )
    .bind(webhook_id)
    .execute(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "webhook.deleted",
        a.member,
        json!({"webhook_id":webhook_id}),
    )
    .await?;
    a.finish("repository.webhook.delete", webhook_id).await
}

#[derive(Deserialize, IntoParams)]
struct DeliveryFilters {
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

#[derive(Serialize, ToSchema, FromRow)]
struct DeliverySummary {
    id: Uuid,
    webhook_id: Uuid,
    event_id: Option<Uuid>,
    event_key: String,
    event_kind: String,
    status: String,
    attempts: i32,
    max_attempts: i32,
    last_status_code: Option<i32>,
    last_error: Option<String>,
    next_attempt_at: DateTime<Utc>,
    delivered_at: Option<DateTime<Utc>>,
    replay_of: Option<Uuid>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

const DELIVERY_SELECT: &str = "SELECT id,webhook_id,event_id,event_key,event_kind,status,
    attempts,max_attempts,last_status_code,last_error,next_attempt_at,delivered_at,
    replay_of,created_at,updated_at FROM webhook_deliveries";

#[utoipa::path(get,path="/repositories/{id}/webhooks/{webhook_id}/deliveries",params(DeliveryFilters),responses((status=200,body=[DeliverySummary]),(status=403),(status=404)))]
async fn webhook_deliveries(
    a: Auth,
    Path((id, webhook_id)): Path<(Uuid, Uuid)>,
    Query(filters): Query<DeliveryFilters>,
) -> Result<Json<Vec<DeliverySummary>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    load_webhook(&mut tx, id, webhook_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "Webhook 不存在"))?;
    let limit = filters.limit.unwrap_or(100).clamp(1, 500);
    let rows: Vec<DeliverySummary> = sqlx::query_as(&format!(
        "{DELIVERY_SELECT}
         WHERE tenant_id=current_tenant() AND webhook_id=$1
           AND ($2::text IS NULL OR status=$2)
         ORDER BY created_at DESC,id DESC LIMIT $3"
    ))
    .bind(webhook_id)
    .bind(filters.status.as_deref())
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows))
}

#[derive(FromRow)]
struct DeliveryRow {
    id: Uuid,
    repository_id: Uuid,
    webhook_id: Uuid,
    event_id: Option<Uuid>,
    event_key: String,
    event_kind: String,
    payload: Value,
    status: String,
    attempts: i32,
    max_attempts: i32,
    last_status_code: Option<i32>,
    last_error: Option<String>,
    next_attempt_at: DateTime<Utc>,
    delivered_at: Option<DateTime<Utc>>,
    replay_of: Option<Uuid>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

async fn load_delivery(
    tx: &mut Tx,
    webhook_id: Uuid,
    delivery_id: Uuid,
) -> Result<Option<DeliveryRow>> {
    Ok(sqlx::query_as(
        "SELECT id,repository_id,webhook_id,event_id,event_key,event_kind,payload,status,
           attempts,max_attempts,last_status_code,last_error,next_attempt_at,delivered_at,
           replay_of,created_at,updated_at
         FROM webhook_deliveries
         WHERE tenant_id=current_tenant() AND webhook_id=$1 AND id=$2",
    )
    .bind(webhook_id)
    .bind(delivery_id)
    .fetch_optional(&mut **tx)
    .await?)
}

#[derive(Serialize, ToSchema, FromRow)]
struct DeliveryAttemptView {
    attempt: i32,
    status: String,
    response_status: Option<i32>,
    error: Option<String>,
    duration_ms: Option<i32>,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema)]
struct DeliveryDetail {
    id: Uuid,
    webhook_id: Uuid,
    event_id: Option<Uuid>,
    event_key: String,
    event_kind: String,
    status: String,
    attempt_count: i32,
    max_attempts: i32,
    last_status_code: Option<i32>,
    last_error: Option<String>,
    next_attempt_at: DateTime<Utc>,
    delivered_at: Option<DateTime<Utc>>,
    replay_of: Option<Uuid>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    payload: Value,
    attempts: Vec<DeliveryAttemptView>,
}

#[utoipa::path(get,path="/repositories/{id}/webhooks/{webhook_id}/deliveries/{delivery_id}",responses((status=200,body=DeliveryDetail),(status=403),(status=404)))]
async fn webhook_delivery_get(
    a: Auth,
    Path((id, webhook_id, delivery_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<Json<DeliveryDetail>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    load_webhook(&mut tx, id, webhook_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "Webhook 不存在"))?;
    let row = load_delivery(&mut tx, webhook_id, delivery_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "投递记录不存在"))?;
    let attempts: Vec<DeliveryAttemptView> = sqlx::query_as(
        "SELECT attempt,status,response_status,error,duration_ms,started_at,finished_at
         FROM webhook_delivery_attempts
         WHERE tenant_id=current_tenant() AND delivery_id=$1
         ORDER BY attempt",
    )
    .bind(delivery_id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(DeliveryDetail {
        id: row.id,
        webhook_id: row.webhook_id,
        event_id: row.event_id,
        event_key: row.event_key,
        event_kind: row.event_kind,
        status: row.status,
        attempt_count: row.attempts,
        max_attempts: row.max_attempts,
        last_status_code: row.last_status_code,
        last_error: row.last_error,
        next_attempt_at: row.next_attempt_at,
        delivered_at: row.delivered_at,
        replay_of: row.replay_of,
        created_at: row.created_at,
        updated_at: row.updated_at,
        payload: row.payload,
        attempts,
    }))
}

#[utoipa::path(post,path="/repositories/{id}/webhooks/{webhook_id}/deliveries/{delivery_id}/retry",responses((status=200,body=Change),(status=403),(status=404),(status=409)))]
async fn webhook_delivery_retry(
    mut a: Auth,
    Path((id, webhook_id, delivery_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let webhook = load_webhook(&mut a.tx, id, webhook_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "Webhook 不存在"))?;
    if webhook.deleted_at.is_some() || !webhook.active {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "Webhook 订阅未启用",
        ));
    }
    let delivery = load_delivery(&mut a.tx, webhook_id, delivery_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "投递记录不存在"))?;
    if delivery.status == "success" || delivery.status == "processing" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "当前投递状态不能重试",
        ));
    }
    sqlx::query(
        "UPDATE webhook_deliveries SET status='pending',next_attempt_at=now(),
           processing_started_at=NULL,max_attempts=GREATEST(max_attempts,attempts+5),
           updated_at=now()
         WHERE tenant_id=current_tenant() AND webhook_id=$1 AND id=$2",
    )
    .bind(webhook_id)
    .bind(delivery_id)
    .execute(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "webhook.retry_requested",
        a.member,
        json!({"webhook_id":webhook_id,"delivery_id":delivery_id}),
    )
    .await?;
    a.finish("repository.webhook.retry", delivery_id).await
}

#[derive(Serialize, ToSchema)]
struct DeliveryReplayed {
    request_id: Uuid,
    delivery_id: Uuid,
}

#[utoipa::path(post,path="/repositories/{id}/webhooks/{webhook_id}/deliveries/{delivery_id}/replay",responses((status=200,body=DeliveryReplayed),(status=403),(status=404),(status=409)))]
async fn webhook_delivery_replay(
    mut a: Auth,
    Path((id, webhook_id, delivery_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<Json<DeliveryReplayed>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let webhook = load_webhook(&mut a.tx, id, webhook_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "Webhook 不存在"))?;
    if webhook.deleted_at.is_some() || !webhook.active {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "Webhook 订阅未启用",
        ));
    }
    let delivery = load_delivery(&mut a.tx, webhook_id, delivery_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "投递记录不存在"))?;
    let new_id: Uuid = sqlx::query_scalar(
        "INSERT INTO webhook_deliveries(tenant_id,repository_id,webhook_id,event_id,
           event_key,event_kind,payload,status,attempts,max_attempts,next_attempt_at,replay_of)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,'pending',0,$7,now(),$8)
         RETURNING id",
    )
    .bind(delivery.repository_id)
    .bind(webhook_id)
    .bind(delivery.event_id)
    .bind(&delivery.event_key)
    .bind(&delivery.event_kind)
    .bind(&delivery.payload)
    .bind(delivery.max_attempts)
    .bind(delivery_id)
    .fetch_one(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "webhook.replayed",
        a.member,
        json!({"webhook_id":webhook_id,"delivery_id":new_id,"replay_of":delivery_id}),
    )
    .await?;
    let request_id = a.finish_id("repository.webhook.replay", new_id).await?;
    Ok(Json(DeliveryReplayed {
        request_id,
        delivery_id: new_id,
    }))
}

#[derive(FromRow)]
struct PendingDelivery {
    id: Uuid,
    repository_id: Uuid,
    webhook_id: Uuid,
    url: String,
    secret: String,
    event_key: String,
    event_kind: String,
    payload: Value,
    attempts: i32,
    max_attempts: i32,
}

fn signature(secret: &str, body: &[u8]) -> Option<String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(body);
    let bytes = mac.finalize().into_bytes();
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        hex.push_str(&format!("{byte:02x}"));
    }
    Some(hex)
}

async fn process_one(
    pool: &PgPool,
    tenant: Uuid,
    key: &str,
) -> std::result::Result<bool, Box<dyn std::error::Error>> {
    let mut tx = pool.begin().await?;
    crate::modules::scope(&mut tx, tenant)
        .await
        .map_err(|_| "无法设置租户上下文")?;
    let delivery: Option<PendingDelivery> = sqlx::query_as(
        "SELECT d.id,d.repository_id,d.webhook_id,w.url,
           pgp_sym_decrypt(w.secret_encrypted,$1)::text secret,
           d.event_key,d.event_kind,d.payload,d.attempts,d.max_attempts
         FROM webhook_deliveries d JOIN repository_webhooks w
           ON w.id=d.webhook_id AND w.tenant_id=d.tenant_id
         WHERE d.tenant_id=current_tenant() AND d.status='pending'
           AND d.next_attempt_at<=now() AND d.attempts<d.max_attempts
           AND w.active AND w.deleted_at IS NULL
         ORDER BY d.created_at,d.id LIMIT 1 FOR UPDATE OF d SKIP LOCKED",
    )
    .bind(key)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(delivery) = delivery else {
        tx.commit().await?;
        return Ok(false);
    };
    let attempt = delivery.attempts + 1;
    sqlx::query(
        "UPDATE webhook_deliveries SET status='processing',attempts=$2,
           processing_started_at=now(),updated_at=now()
         WHERE tenant_id=current_tenant() AND id=$1",
    )
    .bind(delivery.id)
    .bind(attempt)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let body = json!({
        "id": delivery.id,
        "event": delivery.event_kind,
        "event_key": delivery.event_key,
        "repository_id": delivery.repository_id,
        "webhook_id": delivery.webhook_id,
        "data": delivery.payload,
    })
    .to_string();
    let signature = signature(&delivery.secret, body.as_bytes());
    let started_at = Utc::now();
    let started = std::time::Instant::now();
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .build()?;
    let mut request = client
        .post(&delivery.url)
        .header("content-type", "application/json")
        .header("user-agent", "Nexora-Webhook/1.0")
        .header("x-nexora-event", &delivery.event_kind)
        .header("x-nexora-delivery", delivery.id.to_string())
        .body(body);
    if let Some(signature) = signature {
        let header_value = format!("sha256={signature}");
        request = request
            .header("x-nexora-signature", &header_value)
            .header("x-nexora-signature-256", header_value);
    }
    let response = request.send().await;
    let duration_ms = started.elapsed().as_millis().min(i32::MAX as u128) as i32;
    let (success, status_code, error) = match response {
        Ok(response) => {
            let code = response.status().as_u16() as i32;
            if response.status().is_success() {
                (true, Some(code), None)
            } else {
                let text = response.text().await.unwrap_or_default();
                let error: String = text.chars().take(1000).collect();
                (false, Some(code), Some(error))
            }
        }
        Err(error) => (false, None, Some(error.to_string())),
    };
    let mut tx = pool.begin().await?;
    crate::modules::scope(&mut tx, tenant)
        .await
        .map_err(|_| "无法设置租户上下文")?;
    let current: Option<String> = sqlx::query_scalar(
        "SELECT status FROM webhook_deliveries
         WHERE tenant_id=current_tenant() AND id=$1 FOR UPDATE",
    )
    .bind(delivery.id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(current) = current else {
        tx.commit().await?;
        return Ok(true);
    };
    sqlx::query(
        "INSERT INTO webhook_delivery_attempts(tenant_id,delivery_id,attempt,status,
           response_status,error,duration_ms,started_at,finished_at)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,now())
         ON CONFLICT(tenant_id,delivery_id,attempt) DO NOTHING",
    )
    .bind(delivery.id)
    .bind(attempt)
    .bind(if success { "success" } else { "failure" })
    .bind(status_code)
    .bind(&error)
    .bind(duration_ms)
    .bind(started_at)
    .execute(&mut *tx)
    .await?;
    if current == "processing" {
        if success {
            sqlx::query(
                "UPDATE webhook_deliveries SET status='success',last_status_code=$2,
                   last_error=NULL,delivered_at=now(),processing_started_at=NULL,updated_at=now()
                 WHERE tenant_id=current_tenant() AND id=$1",
            )
            .bind(delivery.id)
            .bind(status_code)
            .execute(&mut *tx)
            .await?;
        } else if delivery.attempts >= delivery.max_attempts {
            sqlx::query(
                "UPDATE webhook_deliveries SET status='failure',last_status_code=$2,
                   last_error=$3,processing_started_at=NULL,updated_at=now()
                 WHERE tenant_id=current_tenant() AND id=$1",
            )
            .bind(delivery.id)
            .bind(status_code)
            .bind(&error)
            .execute(&mut *tx)
            .await?;
        } else {
            let backoff = 5_i64 << (delivery.attempts.min(6) as u32);
            sqlx::query(
                "UPDATE webhook_deliveries SET status='pending',
                   next_attempt_at=now()+make_interval(secs => $4),
                   last_status_code=$2,last_error=$3,processing_started_at=NULL,updated_at=now()
                 WHERE tenant_id=current_tenant() AND id=$1",
            )
            .bind(delivery.id)
            .bind(status_code)
            .bind(&error)
            .bind(backoff)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    Ok(true)
}

/// 由 worker 投递到期的 Webhook，一次最多处理 16 条。
pub(crate) async fn process_webhooks(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &FsPath,
) -> std::result::Result<usize, Box<dyn std::error::Error>> {
    let key = super::deploy::secret_key_at(git_root)
        .map_err(|_| std::io::Error::other("无法读取 Webhook 密钥"))?;
    let mut processed = 0;
    while processed < 16 {
        if !process_one(pool, tenant, &key).await? {
            break;
        }
        processed += 1;
    }
    Ok(processed)
}
