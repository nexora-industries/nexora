mod agent;
mod audit;
mod identity;
mod integration;
mod knowledge;
mod model;
mod monitoring;
mod oidc;
mod project;
mod record;
mod resource;
mod session;
mod template;
mod workflow;
use crate::{App, Error};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use session::Auth;
use session::Change;
use sqlx::FromRow;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;

type Result<T> = std::result::Result<T, Error>;
type Tx = sqlx::Transaction<'static, sqlx::Postgres>;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .merge(session::router())
        .merge(identity::router())
        .merge(audit::router())
        .merge(agent::router())
        .merge(knowledge::router())
        .merge(resource::router())
        .merge(integration::router())
        .merge(monitoring::router())
        .merge(template::router())
        .merge(project::router())
        .merge(record::router())
        .merge(workflow::router())
}

pub(crate) async fn resume_agent_tasks(pool: &sqlx::PgPool, tenant: Uuid) -> Result<usize> {
    let mut tx = pool.begin().await?;
    scope(&mut tx, tenant).await?;
    let rows: Vec<(Uuid, Uuid, Uuid)> = sqlx::query_as(
        "SELECT DISTINCT ON (t.id) t.id,t.project_id,i.started_by
         FROM jobs j
         JOIN tasks t ON t.id=(j.payload->>'agent_task_id')::uuid
         JOIN flow_instances i ON i.id=t.instance_id
         WHERE j.kind IN ('agent_tool','agent_model')
           AND j.status IN ('completed','failed','cancelled','uncertain')
           AND t.status='failed' AND i.status='running'
           AND (SELECT ta.reason FROM task_actions ta
                WHERE ta.task_id=t.id AND ta.action='agent_failed'
                ORDER BY ta.created_at DESC,ta.id DESC LIMIT 1)
               IN ('等待执行任务：' || j.id::text,'等待模型调用：' || j.id::text)
         ORDER BY t.id,j.created_at DESC",
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let mut resumed = 0;
    for (task_id, project_id, actor) in rows {
        let mut tx = pool.begin().await?;
        scope(&mut tx, tenant).await?;
        lock(&mut tx, tenant).await?;
        // The worker performs write-back with the starter's current project
        // membership and role, not with administrator bypass.
        let Some(loaded) = project::load(&mut tx, actor, false, project_id).await? else {
            tx.commit().await?;
            continue;
        };
        let updated: Option<i32> = sqlx::query_scalar(
            "UPDATE tasks SET status='pending',action=NULL,version=version+1,updated_at=now(),
               completed_at=NULL,completed_by=NULL
             WHERE id=$1 AND status='failed' RETURNING version",
        )
        .bind(task_id)
        .fetch_optional(&mut *tx)
        .await?;
        if updated.is_some() {
            workflow::run_agent_tasks(&mut tx, project_id, &loaded).await?;
            resumed += 1;
        }
        tx.commit().await?;
    }
    Ok(resumed)
}

pub(super) async fn audit_result(
    pool: &sqlx::PgPool,
    tenant: Uuid,
    member: Uuid,
    action: &str,
    target: &str,
    result: &str,
    request: Uuid,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    scope(&mut tx, tenant).await?;
    sqlx::query(
        "INSERT INTO audit_logs(tenant_id,membership_id,actor,action,target,result,request_id)
         SELECT current_tenant(),m.id,u.username,$2,$3,$4,$5
         FROM memberships m JOIN users u ON u.id=m.user_id WHERE m.id=$1",
    )
    .bind(member)
    .bind(action)
    .bind(target)
    .bind(result)
    .bind(request)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn execute_model_job(payload: &Value) -> std::result::Result<Value, String> {
    let kind = payload
        .get("provider_kind")
        .and_then(Value::as_str)
        .ok_or("模型任务缺少供应商类型")?;
    let base_url = payload
        .get("base_url")
        .and_then(Value::as_str)
        .ok_or("模型任务缺少服务地址")?;
    let credential_ref = payload
        .get("credential_ref")
        .and_then(Value::as_str)
        .unwrap_or("");
    let model = payload
        .get("model")
        .and_then(Value::as_str)
        .ok_or("模型任务缺少模型标识")?;
    let prompt = payload.get("prompt").and_then(Value::as_str).unwrap_or("");
    let input = payload
        .get("input")
        .and_then(Value::as_str)
        .ok_or("模型任务缺少输入")?;
    let max_tokens = payload
        .get("max_tokens")
        .and_then(Value::as_i64)
        .map(|value| value.clamp(1, i64::from(i32::MAX)) as i32);
    let images: Vec<(String, String)> = payload
        .get("images")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let media_type = item.get("media_type").and_then(Value::as_str)?;
                    let data = item.get("data").and_then(Value::as_str)?;
                    Some((media_type.to_owned(), data.to_owned()))
                })
                .collect()
        })
        .unwrap_or_default();
    let text = model::complete_chat(
        kind,
        base_url,
        credential_ref,
        model,
        prompt,
        input,
        &images,
        max_tokens,
    )
    .await?;
    Ok(json!({"text":text}))
}

async fn scope(tx: &mut Tx, tenant: Uuid) -> Result<()> {
    sqlx::query("SELECT set_config('nexora.tenant_id',$1,true)")
        .bind(tenant.to_string())
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn lock(tx: &mut Tx, tenant: Uuid) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(tenant.to_string())
        .execute(&mut **tx)
        .await?;
    Ok(())
}
