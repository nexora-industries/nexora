use super::repository::{load_repo, repo_not_found};
use super::*;
use axum::extract::Query;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use utoipa::IntoParams;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(notification_list))
        .routes(routes!(notification_read))
        .routes(routes!(notification_read_all))
        .routes(routes!(
            subscription_get,
            subscription_create,
            subscription_delete
        ))
}

#[derive(Serialize, ToSchema, FromRow, Clone)]
pub(crate) struct NotificationView {
    id: Uuid,
    repository_id: Uuid,
    repository_name: String,
    kind: String,
    title: String,
    body: String,
    payload: Value,
    read_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
struct NotificationList {
    unread_count: i64,
    notifications: Vec<NotificationView>,
}

#[derive(Deserialize, IntoParams)]
struct NotificationFilters {
    #[serde(default)]
    unread: Option<bool>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

pub(crate) async fn list_notifications(
    tx: &mut Tx,
    member: Uuid,
    unread: Option<bool>,
    kind: Option<&str>,
    limit: i64,
) -> Result<Vec<NotificationView>> {
    Ok(sqlx::query_as(
        "SELECT n.id,n.repository_id,r.namespace||'/'||r.path repository_name,
           n.kind,n.title,n.body,n.payload,n.read_at,n.created_at
         FROM repository_notifications n
         JOIN repositories r ON r.id=n.repository_id
         WHERE n.tenant_id=current_tenant() AND n.membership_id=$1
           AND ($2::bool IS NOT TRUE OR n.read_at IS NULL)
           AND ($3::text IS NULL OR n.kind=$3)
         ORDER BY n.created_at DESC,n.id DESC LIMIT $4",
    )
    .bind(member)
    .bind(unread)
    .bind(kind)
    .bind(limit)
    .fetch_all(&mut **tx)
    .await?)
}

pub(crate) async fn unread_notifications(tx: &mut Tx, member: Uuid) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM repository_notifications
         WHERE tenant_id=current_tenant() AND membership_id=$1 AND read_at IS NULL",
    )
    .bind(member)
    .fetch_one(&mut **tx)
    .await?)
}

#[utoipa::path(get,path="/notifications",params(NotificationFilters),responses((status=200,body=NotificationList)))]
async fn notification_list(
    a: Auth,
    Query(filters): Query<NotificationFilters>,
) -> Result<Json<NotificationList>> {
    let mut tx = a.tx;
    let limit = filters.limit.unwrap_or(100).clamp(1, 500);
    let notifications = list_notifications(
        &mut tx,
        a.member,
        filters.unread,
        filters.kind.as_deref(),
        limit,
    )
    .await?;
    let unread_count = unread_notifications(&mut tx, a.member).await?;
    Ok(Json(NotificationList {
        unread_count,
        notifications,
    }))
}

#[utoipa::path(post,path="/notifications/{id}/read",responses((status=200,body=Change),(status=404)))]
async fn notification_read(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Change>> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM repository_notifications
         WHERE tenant_id=current_tenant() AND membership_id=$1 AND id=$2)",
    )
    .bind(a.member)
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    if !exists {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "通知不存在"));
    }
    sqlx::query(
        "UPDATE repository_notifications SET read_at=COALESCE(read_at,now())
         WHERE tenant_id=current_tenant() AND membership_id=$1 AND id=$2",
    )
    .bind(a.member)
    .bind(id)
    .execute(&mut *a.tx)
    .await?;
    a.finish("notification.read", id).await
}

#[utoipa::path(post,path="/notifications/read-all",responses((status=200,body=Change)))]
async fn notification_read_all(mut a: Auth) -> Result<Json<Change>> {
    let member = a.member;
    sqlx::query(
        "UPDATE repository_notifications SET read_at=COALESCE(read_at,now())
         WHERE tenant_id=current_tenant() AND membership_id=$1 AND read_at IS NULL",
    )
    .bind(member)
    .execute(&mut *a.tx)
    .await?;
    a.finish("notification.read_all", member).await
}

#[derive(Serialize, ToSchema)]
struct SubscriptionView {
    repository_id: Uuid,
    subscribed: bool,
}

#[utoipa::path(get,path="/repositories/{id}/subscription",responses((status=200,body=SubscriptionView),(status=403),(status=404)))]
async fn subscription_get(a: Auth, Path(id): Path<Uuid>) -> Result<Json<SubscriptionView>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let subscribed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM repository_subscriptions
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND membership_id=$2)",
    )
    .bind(id)
    .bind(a.member)
    .fetch_one(&mut *tx)
    .await?;
    Ok(Json(SubscriptionView {
        repository_id: id,
        subscribed,
    }))
}

#[utoipa::path(post,path="/repositories/{id}/subscription",responses((status=200,body=Change),(status=403),(status=404)))]
async fn subscription_create(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    sqlx::query(
        "INSERT INTO repository_subscriptions(tenant_id,repository_id,membership_id)
         VALUES(current_tenant(),$1,$2) ON CONFLICT DO NOTHING",
    )
    .bind(id)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    a.finish("repository.subscription.create", id).await
}

#[utoipa::path(delete,path="/repositories/{id}/subscription",responses((status=200,body=Change),(status=403),(status=404)))]
async fn subscription_delete(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    sqlx::query(
        "DELETE FROM repository_subscriptions
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND membership_id=$2",
    )
    .bind(id)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    a.finish("repository.subscription.delete", id).await
}

fn mentioned_usernames(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    for token in text.split_whitespace() {
        let token = token
            .trim_start_matches(['(', '[', '{', '"', '\''])
            .trim_end_matches([',', '.', ':', ';', ')', ']', '}', '!', '?', '"', '\'']);
        let Some(name) = token.strip_prefix('@') else {
            continue;
        };
        let name = name.trim_end_matches('.');
        if name.len() >= 2
            && name.chars().count() <= 80
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
            && !names.iter().any(|existing: &String| existing == name)
        {
            names.push(name.to_owned());
        }
    }
    names
}

/// 在议题、评论、合并请求或评审正文中解析 @提及并通知有仓库读取权的成员。
pub(crate) async fn notify_mentions(
    tx: &mut Tx,
    repo_id: Uuid,
    actor: Uuid,
    admin: bool,
    text: &str,
    context: Value,
) -> Result<()> {
    let names = mentioned_usernames(text);
    if names.is_empty() {
        return Ok(());
    }
    let snippet: String = text.chars().take(300).collect();
    let actor_name: String = sqlx::query_scalar("SELECT name FROM memberships WHERE id=$1")
        .bind(actor)
        .fetch_one(&mut **tx)
        .await?;
    for name in names {
        let recipient: Option<Uuid> = sqlx::query_scalar(
            "SELECT m.id FROM memberships m JOIN users u ON u.id=m.user_id
             JOIN repositories r ON r.id=$2 AND r.tenant_id=m.tenant_id
             LEFT JOIN repository_grants g ON g.tenant_id=m.tenant_id
               AND g.repository_id=$2 AND g.membership_id=m.id
               AND (g.expires_at IS NULL OR g.expires_at>now())
             WHERE m.tenant_id=current_tenant() AND m.active AND u.username=$1
               AND ($3::bool OR g.role IS NOT NULL OR r.visibility IN ('tenant','public'))",
        )
        .bind(&name)
        .bind(repo_id)
        .bind(admin)
        .fetch_optional(&mut **tx)
        .await?;
        let Some(recipient) = recipient else {
            continue;
        };
        if recipient == actor {
            continue;
        }
        let mut payload = context.clone();
        if let Some(object) = payload.as_object_mut() {
            object.insert("mentioned_username".to_owned(), Value::String(name));
        }
        sqlx::query(
            "INSERT INTO repository_notifications(tenant_id,repository_id,membership_id,
               kind,title,body,payload)
             VALUES(current_tenant(),$1,$2,'mention',$3,$4,$5)",
        )
        .bind(repo_id)
        .bind(recipient)
        .bind(format!("{actor_name} 在仓库中提及了你"))
        .bind(&snippet)
        .bind(&payload)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// 通知环境审批人与仓库维护者有待审批的部署。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn notify_deployment_approval(
    tx: &mut Tx,
    repo_id: Uuid,
    environment_id: Uuid,
    deployment_id: Uuid,
    title: &str,
    body: &str,
    actor: Uuid,
) -> Result<usize> {
    let recipients: Vec<Uuid> = sqlx::query_scalar(
        "SELECT membership_id FROM (
           SELECT a.membership_id FROM environment_approvers a
           WHERE a.tenant_id=current_tenant() AND a.environment_id=$1
           UNION
           SELECT g.membership_id FROM repository_grants g
           WHERE g.tenant_id=current_tenant() AND g.repository_id=$2
             AND g.role IN ('maintainer','admin')
             AND (g.expires_at IS NULL OR g.expires_at>now())
         ) recipients WHERE membership_id<>$3",
    )
    .bind(environment_id)
    .bind(repo_id)
    .bind(actor)
    .fetch_all(&mut **tx)
    .await?;
    let mut notified = 0;
    for recipient in recipients {
        sqlx::query(
            "INSERT INTO repository_notifications(tenant_id,repository_id,membership_id,
               kind,title,body,payload)
             VALUES(current_tenant(),$1,$2,'approval_requested',$3,$4,$5)",
        )
        .bind(repo_id)
        .bind(recipient)
        .bind(title)
        .bind(body)
        .bind(json!({
            "environment_id":environment_id,
            "deployment_id":deployment_id,
        }))
        .execute(&mut **tx)
        .await?;
        notified += 1;
    }
    Ok(notified)
}
