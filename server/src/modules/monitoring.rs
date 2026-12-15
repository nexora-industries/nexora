use super::*;
use chrono::{DateTime, Utc};

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(metrics))
        .routes(routes!(backup_runs, backup_create))
}

#[derive(Serialize, ToSchema, FromRow)]
struct ModelCost {
    currency: String,
    cost: f64,
}

#[derive(Serialize, ToSchema)]
struct Metrics {
    generated_at: DateTime<Utc>,
    pending_tasks: i64,
    failed_tasks: i64,
    overdue_tasks: i64,
    overdue_waits: i64,
    queued_jobs: i64,
    active_jobs: i64,
    uncertain_jobs: i64,
    offline_runners: i64,
    agent_runs_24h: i64,
    agent_failures_24h: i64,
    integration_events_24h: i64,
    denied_actions_24h: i64,
    avg_pending_task_minutes: Option<f64>,
    oldest_pending_task_minutes: Option<f64>,
    avg_waiting_minutes: Option<f64>,
    oldest_waiting_minutes: Option<f64>,
    oldest_queued_job_minutes: Option<f64>,
    model_cost_30d: Vec<ModelCost>,
    backup_last_success_at: Option<DateTime<Utc>>,
    backup_last_failure_at: Option<DateTime<Utc>>,
}

async fn count(tx: &mut Tx, sql: &'static str) -> Result<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(&mut **tx).await?)
}

async fn duration(tx: &mut Tx, sql: &'static str) -> Result<Option<f64>> {
    Ok(sqlx::query_scalar(sql).fetch_one(&mut **tx).await?)
}

#[utoipa::path(get,path="/metrics",responses((status=200,body=Metrics),(status=403)))]
async fn metrics(mut a: Auth) -> Result<Json<Metrics>> {
    a = a.require("admin").await?;
    let pending_tasks = count(
        &mut a.tx,
        "SELECT count(*) FROM tasks WHERE status='pending'",
    )
    .await?;
    let failed_tasks = count(
        &mut a.tx,
        "SELECT count(*) FROM tasks WHERE status='failed'",
    )
    .await?;
    let overdue_tasks = count(
        &mut a.tx,
        "SELECT count(*) FROM tasks WHERE status IN ('pending','claimed') AND due_at IS NOT NULL AND due_at < now()",
    )
    .await?;
    let overdue_waits = count(
        &mut a.tx,
        "SELECT count(*) FROM flow_waits WHERE status='waiting' AND due_at IS NOT NULL AND due_at < now()",
    )
    .await?;
    let queued_jobs = count(&mut a.tx, "SELECT count(*) FROM jobs WHERE status='queued'").await?;
    let active_jobs = count(
        &mut a.tx,
        "SELECT count(*) FROM jobs WHERE status IN ('leased','running')",
    )
    .await?;
    let uncertain_jobs = count(
        &mut a.tx,
        "SELECT count(*) FROM jobs WHERE status='uncertain'",
    )
    .await?;
    let offline_runners = count(
        &mut a.tx,
        "SELECT count(*) FROM runners WHERE status='offline' OR last_heartbeat_at IS NULL
           OR last_heartbeat_at < now() - interval '120 seconds'",
    )
    .await?;
    let agent_runs_24h = count(
        &mut a.tx,
        "SELECT count(*) FROM agent_runs WHERE created_at > now() - interval '24 hours'",
    )
    .await?;
    let agent_failures_24h = count(
        &mut a.tx,
        "SELECT count(*) FROM agent_runs WHERE status='failed' AND created_at > now() - interval '24 hours'",
    )
    .await?;
    let integration_events_24h = count(
        &mut a.tx,
        "SELECT count(*) FROM integration_events WHERE created_at > now() - interval '24 hours'",
    )
    .await?;
    let denied_actions_24h = count(
        &mut a.tx,
        "SELECT count(*) FROM audit_logs WHERE result='denied' AND created_at > now() - interval '24 hours'",
    )
    .await?;
    let avg_pending_task_minutes = duration(
        &mut a.tx,
        "SELECT AVG(EXTRACT(EPOCH FROM (now()-created_at))/60)::float8 FROM tasks WHERE status='pending'",
    )
    .await?;
    let oldest_pending_task_minutes = duration(
        &mut a.tx,
        "SELECT MAX(EXTRACT(EPOCH FROM (now()-created_at))/60)::float8 FROM tasks WHERE status='pending'",
    )
    .await?;
    let avg_waiting_minutes = duration(
        &mut a.tx,
        "SELECT AVG(EXTRACT(EPOCH FROM (now()-created_at))/60)::float8 FROM flow_waits WHERE status='waiting'",
    )
    .await?;
    let oldest_waiting_minutes = duration(
        &mut a.tx,
        "SELECT MAX(EXTRACT(EPOCH FROM (now()-created_at))/60)::float8 FROM flow_waits WHERE status='waiting'",
    )
    .await?;
    let oldest_queued_job_minutes = duration(
        &mut a.tx,
        "SELECT MAX(EXTRACT(EPOCH FROM (now()-created_at))/60)::float8 FROM jobs WHERE status='queued'",
    )
    .await?;
    let model_cost_30d: Vec<ModelCost> = sqlx::query_as(
        "SELECT currency,COALESCE(SUM(cost),0)::float8 cost FROM usage_entries
         WHERE created_at > now() - interval '30 days' GROUP BY currency ORDER BY currency",
    )
    .fetch_all(&mut *a.tx)
    .await?;
    let backup_last_success_at: Option<DateTime<Utc>> =
        sqlx::query_scalar("SELECT max(finished_at) FROM backup_runs WHERE status='success'")
            .fetch_one(&mut *a.tx)
            .await?;
    let backup_last_failure_at: Option<DateTime<Utc>> =
        sqlx::query_scalar("SELECT max(finished_at) FROM backup_runs WHERE status='failed'")
            .fetch_one(&mut *a.tx)
            .await?;
    Ok(Json(Metrics {
        generated_at: Utc::now(),
        pending_tasks,
        failed_tasks,
        overdue_tasks,
        overdue_waits,
        queued_jobs,
        active_jobs,
        uncertain_jobs,
        offline_runners,
        agent_runs_24h,
        agent_failures_24h,
        integration_events_24h,
        denied_actions_24h,
        avg_pending_task_minutes,
        oldest_pending_task_minutes,
        avg_waiting_minutes,
        oldest_waiting_minutes,
        oldest_queued_job_minutes,
        model_cost_30d,
        backup_last_success_at,
        backup_last_failure_at,
    }))
}

#[derive(Serialize, ToSchema, FromRow)]
struct BackupRun {
    id: Uuid,
    status: String,
    location: String,
    note: String,
    started_at: DateTime<Utc>,
    finished_at: DateTime<Utc>,
    created_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/backup-runs",responses((status=200,body=[BackupRun]),(status=403)))]
async fn backup_runs(mut a: Auth) -> Result<Json<Vec<BackupRun>>> {
    a = a.require("admin").await?;
    Ok(Json(
        sqlx::query_as(
            "SELECT id,status,location,note,started_at,finished_at,created_at
             FROM backup_runs ORDER BY created_at DESC LIMIT 50",
        )
        .fetch_all(&mut *a.tx)
        .await?,
    ))
}

#[derive(Deserialize, ToSchema)]
struct BackupInput {
    status: String,
    #[serde(default)]
    location: Option<String>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema)]
struct BackupMutation {
    request_id: Uuid,
    backup_id: Uuid,
}

#[utoipa::path(post,path="/backup-runs",request_body=BackupInput,responses((status=200,body=BackupMutation),(status=403),(status=422)))]
async fn backup_create(
    mut a: Auth,
    Json(input): Json<BackupInput>,
) -> Result<Json<BackupMutation>> {
    a = a.require("admin").await?;
    if !["success", "failed"].contains(&input.status.as_str()) {
        return Err(Error::invalid("备份结果只能是成功或失败"));
    }
    let location = input.location.unwrap_or_default();
    let note = input.note.unwrap_or_default();
    if location.chars().count() > 300 || note.chars().count() > 500 {
        return Err(Error::invalid(
            "备份位置不能超过 300 个字符，备注不能超过 500 个字符",
        ));
    }
    if let (Some(started), Some(finished)) = (input.started_at, input.finished_at)
        && finished < started
    {
        return Err(Error::invalid("完成时间不能早于开始时间"));
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO backup_runs(tenant_id,status,location,note,started_at,finished_at,created_by)
         VALUES(current_tenant(),$1,$2,$3,COALESCE($4,now()),COALESCE($5,now()),$6) RETURNING id",
    )
    .bind(&input.status)
    .bind(location.trim())
    .bind(note.trim())
    .bind(input.started_at)
    .bind(input.finished_at)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    let request_id = a.finish_id("monitoring.backup", id).await?;
    Ok(Json(BackupMutation {
        request_id,
        backup_id: id,
    }))
}
