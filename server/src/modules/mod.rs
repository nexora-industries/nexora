mod agent;
pub(crate) mod agent_access;
pub(crate) mod agent_activity;
pub(crate) mod agent_catalog;
pub(crate) mod agent_presets;
pub(crate) mod agent_roles;
pub(crate) mod agent_runtime;
mod agent_workspace;
mod audit;
mod calendar;
pub(crate) mod cost;
mod delivery;
pub(crate) mod deploy;
pub(crate) mod discussion;
mod evidence;
pub(crate) mod export;
pub(crate) mod fork;
pub(crate) mod html_store;
mod identity;
pub(crate) mod import;
mod integration;
pub(crate) mod issue;
pub(crate) mod jobs;
mod knowledge;
pub(crate) mod knowledge_store;
pub(crate) mod mcp;
pub(crate) mod mirror;
mod model;
pub(crate) mod model_gateway;
mod monitoring;
pub(crate) mod notification;
mod oidc;
pub(crate) mod package;
pub(crate) mod pipeline;
mod plan;
mod plan_view;
mod policy;
pub(crate) mod portrait;
mod project;
pub(crate) mod project_code;
pub(crate) mod public;
pub(crate) mod pull;
mod record;
mod record_html_tools;
mod record_service;
pub(crate) mod recycle;
pub(crate) mod ref_operation;
pub(crate) mod release;
pub(crate) mod relocation;
pub(crate) mod repository;
mod repository_template;
mod resource;
pub(crate) mod security;
mod session;
pub(crate) mod stats;
pub(crate) mod task_delegation;
mod template;
pub(crate) mod tool_service;
pub(crate) mod webhook;
pub(crate) mod wiki;
mod workflow;
pub(crate) mod workspace;
pub(crate) mod workspace_storage;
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

pub(crate) type Result<T> = std::result::Result<T, Error>;
pub(crate) type Tx = sqlx::Transaction<'static, sqlx::Postgres>;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .merge(session::router())
        .merge(identity::router())
        .merge(audit::router())
        .merge(calendar::router())
        .merge(agent::router())
        .merge(agent_access::router())
        .merge(agent_activity::router())
        .merge(agent_catalog::router())
        .merge(agent_roles::router())
        .merge(agent_workspace::router())
        .merge(knowledge::router())
        .merge(resource::router())
        .merge(integration::router())
        .merge(monitoring::router())
        .merge(template::router())
        .merge(project::router())
        .merge(record::router())
        .merge(release::router())
        .merge(deploy::router())
        .merge(issue::router())
        .merge(pull::router())
        .merge(pipeline::router())
        .merge(package::router())
        .merge(webhook::router())
        .merge(fork::router())
        .merge(discussion::router())
        .merge(wiki::router())
        .merge(security::router())
        .merge(stats::router())
        .merge(notification::router())
        .merge(import::router())
        .merge(export::router())
        .merge(mirror::router())
        .merge(project_code::router())
        .merge(recycle::router())
        .merge(relocation::router())
        .merge(public::router())
        .merge(repository_template::router())
        .merge(repository::router())
        .merge(workflow::router())
        .merge(task_delegation::router())
        .merge(plan::router())
        .merge(delivery::router())
        .merge(cost::router())
        .merge(portrait::router())
        .merge(workspace::router())
        .merge(mcp::router())
}

pub(crate) async fn resume_agent_tasks(
    pool: &sqlx::PgPool,
    tenant: Uuid,
    git_root: &std::path::Path,
) -> Result<usize> {
    let mut tx = pool.begin().await?;
    scope(&mut tx, tenant).await?;
    let rows: Vec<(Uuid, Uuid, Uuid, String)> = sqlx::query_as(
        "SELECT DISTINCT ON (t.id) t.id,t.project_id,i.started_by,t.status
         FROM agent_runs r
         JOIN agent_threads th ON th.id=r.thread_id AND th.origin_kind='workflow_task'
         JOIN tasks t ON t.id=th.origin_id
         JOIN flow_instances i ON i.id=t.instance_id
         WHERE r.status IN ('completed','failed','cancelled','interrupted')
           AND r.tenant_id=$1 AND th.tenant_id=$1 AND t.tenant_id=$1 AND i.tenant_id=$1
           AND i.status='running'
           AND (t.status='pending' OR (t.status='failed'
                AND (SELECT ta.reason FROM task_actions ta
                     WHERE ta.task_id=t.id AND ta.action='agent_failed'
                     ORDER BY ta.created_at DESC,ta.id DESC LIMIT 1)
                    = '等待模型调用：runtime:' || r.id::text))
           AND NOT EXISTS(
               SELECT 1 FROM agent_runs newer
               WHERE newer.thread_id=r.thread_id
                 AND (newer.created_at>r.created_at
                      OR (newer.created_at=r.created_at AND newer.id>r.id)))
         ORDER BY t.id,r.created_at DESC,r.id DESC",
    )
    .bind(tenant)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let mut resumed = 0;
    for (task_id, project_id, actor, task_status) in rows {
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
        if task_status == "pending" || updated.is_some() {
            workflow::run_agent_tasks(&mut tx, project_id, &loaded, git_root).await?;
            resumed += 1;
        }
        tx.commit().await?;
    }
    Ok(resumed)
}

pub(crate) async fn audit_result(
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

pub(crate) async fn scope(tx: &mut Tx, tenant: Uuid) -> Result<()> {
    sqlx::query("SELECT set_config('nexora.tenant_id',$1,true),pg_advisory_xact_lock_shared(824617289045617293)")
        .bind(tenant.to_string())
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub(crate) async fn lock(tx: &mut Tx, tenant: Uuid) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(tenant.to_string())
        .execute(&mut **tx)
        .await?;
    Ok(())
}
