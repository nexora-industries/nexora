use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Default, Clone)]
pub struct WorkerReport {
    pub tenant: Uuid,
    pub offline_runners: usize,
    pub uncertain_jobs: usize,
    pub resumed_agents: usize,
    pub model_calls: usize,
    pub reminders: usize,
}

async fn set_tenant(
    tx: &mut sqlx::Transaction<'static, sqlx::Postgres>,
    tenant: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT set_config('nexora.tenant_id',$1,true)")
        .bind(tenant.to_string())
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn emit_reminders(pool: &PgPool, tenant: Uuid) -> Result<usize, Box<dyn std::error::Error>> {
    let mut tx = pool.begin().await?;
    set_tenant(&mut tx, tenant).await?;
    let task_reminders = sqlx::query(
        "INSERT INTO events(tenant_id,project_id,kind,payload)
         SELECT t.tenant_id,t.project_id,'reminder',jsonb_build_object(
           'reminder','task_overdue','task_id',t.id,'instance_id',t.instance_id,
           'node_key',t.node_key,'node_name',t.node_name,'due_at',t.due_at,'status',t.status)
         FROM tasks t
         WHERE t.status IN ('pending','claimed') AND t.due_at IS NOT NULL AND t.due_at < now()
           AND NOT EXISTS (
             SELECT 1 FROM events e
             WHERE e.tenant_id=t.tenant_id AND e.kind='reminder'
               AND e.payload->>'reminder'='task_overdue'
               AND e.payload->>'task_id'=t.id::text
           )",
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let wait_reminders = sqlx::query(
        "INSERT INTO events(tenant_id,project_id,kind,payload)
         SELECT w.tenant_id,w.project_id,'reminder',jsonb_build_object(
           'reminder','wait_overdue','wait_id',w.id,'instance_id',w.instance_id,
           'from_node_key',w.from_node_key,'target_node_key',w.target_node_key,'due_at',w.due_at)
         FROM flow_waits w
         WHERE w.status='waiting' AND w.due_at IS NOT NULL AND w.due_at < now()
           AND NOT EXISTS (
             SELECT 1 FROM events e
             WHERE e.tenant_id=w.tenant_id AND e.kind='reminder'
               AND e.payload->>'reminder'='wait_overdue'
               AND e.payload->>'wait_id'=w.id::text
           )",
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let recheck_reminders = sqlx::query(
        "INSERT INTO events(tenant_id,project_id,kind,payload)
         SELECT r.tenant_id,r.project_id,'reminder',jsonb_build_object(
           'reminder','recheck_overdue','record_id',r.id,'view_key',r.view_key,
           'title',r.title,'recheck_date',r.data->>'recheck_date')
         FROM records r
         WHERE r.deleted_at IS NULL
           AND COALESCE((r.data->>'signed')::boolean,false)
           AND r.data->>'recheck_date' ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}$'
           AND (r.data->>'recheck_date') < to_char(now(),'YYYY-MM-DD')
           AND NOT EXISTS (
             SELECT 1 FROM events e
             WHERE e.tenant_id=r.tenant_id AND e.kind='reminder'
               AND e.payload->>'reminder'='recheck_overdue'
               AND e.payload->>'record_id'=r.id::text
           )",
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok((task_reminders + wait_reminders + recheck_reminders) as usize)
}

async fn process_model_jobs(
    pool: &PgPool,
    tenant: Uuid,
) -> Result<usize, Box<dyn std::error::Error>> {
    let mut processed = 0;
    while processed < 8 {
        let mut tx = pool.begin().await?;
        set_tenant(&mut tx, tenant).await?;
        let claimed: Option<(Uuid, Value, Uuid)> = sqlx::query_as(
            "WITH candidate AS (
               SELECT id FROM jobs
               WHERE kind='agent_model' AND status='queued' AND pool_id IS NULL
               ORDER BY created_at,id LIMIT 1 FOR UPDATE SKIP LOCKED
             )
             UPDATE jobs j
             SET status='leased',attempts=attempts+1,lease_token=gen_random_uuid(),
                 lease_expires_at=now()+interval '5 minutes',
                 started_at=COALESCE(j.started_at,now()),updated_at=now()
             FROM candidate c WHERE j.id=c.id
             RETURNING j.id,j.payload,j.lease_token",
        )
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        let Some((id, payload, token)) = claimed else {
            break;
        };
        let result = crate::modules::execute_model_job(&payload).await;
        let mut tx = pool.begin().await?;
        set_tenant(&mut tx, tenant).await?;
        match result {
            Ok(result) => {
                let updated: Option<Uuid> = sqlx::query_scalar(
                    "UPDATE jobs SET status='completed',result=$1,error=NULL,lease_token=NULL,
                       lease_expires_at=NULL,completed_at=now(),updated_at=now()
                     WHERE id=$2 AND lease_token=$3 AND status='leased' RETURNING id",
                )
                .bind(result)
                .bind(id)
                .bind(token)
                .fetch_optional(&mut *tx)
                .await?;
                if updated.is_some() {
                    sqlx::query(
                        "INSERT INTO job_logs(tenant_id,job_id,message)
                         VALUES(current_tenant(),$1,'模型调用完成')",
                    )
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                }
            }
            Err(error) => {
                let error: String = error.chars().take(500).collect();
                let updated: Option<Uuid> = sqlx::query_scalar(
                    "UPDATE jobs SET status='failed',error=$1,lease_token=NULL,
                       lease_expires_at=NULL,completed_at=now(),updated_at=now()
                     WHERE id=$2 AND lease_token=$3 AND status='leased' RETURNING id",
                )
                .bind(&error)
                .bind(id)
                .bind(token)
                .fetch_optional(&mut *tx)
                .await?;
                if updated.is_some() {
                    sqlx::query(
                        "INSERT INTO job_logs(tenant_id,job_id,level,message)
                         VALUES(current_tenant(),$1,'error',$2)",
                    )
                    .bind(id)
                    .bind(format!("模型调用失败：{error}"))
                    .execute(&mut *tx)
                    .await?;
                }
            }
        }
        tx.commit().await?;
        processed += 1;
    }
    Ok(processed)
}

pub async fn tick_tenant(
    pool: &PgPool,
    tenant: Uuid,
) -> Result<WorkerReport, Box<dyn std::error::Error>> {
    let mut tx = pool.begin().await?;
    set_tenant(&mut tx, tenant).await?;
    let offline: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE runners SET status='offline',updated_at=now()
         WHERE status IN ('online','busy')
           AND (last_heartbeat_at IS NULL OR last_heartbeat_at < now() - interval '120 seconds')
         RETURNING id",
    )
    .fetch_all(&mut *tx)
    .await?;
    let uncertain: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE jobs SET status='uncertain',error=COALESCE(error,'租约过期，结果待核对'),
           lease_token=NULL,lease_expires_at=NULL,updated_at=now()
         WHERE status IN ('leased','running')
           AND lease_expires_at IS NOT NULL AND lease_expires_at < now()
         RETURNING id",
    )
    .fetch_all(&mut *tx)
    .await?;
    for id in &uncertain {
        sqlx::query(
            "INSERT INTO job_logs(tenant_id,job_id,level,message)
             VALUES(current_tenant(),$1,'warn','后台任务检查：租约过期，任务标记为待核对')",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    let reminders = emit_reminders(pool, tenant).await?;
    let model_calls = process_model_jobs(pool, tenant).await?;
    let resumed_agents = crate::modules::resume_agent_tasks(pool, tenant)
        .await
        .map_err(|error| std::io::Error::other(error.2))?;
    Ok(WorkerReport {
        tenant,
        offline_runners: offline.len(),
        uncertain_jobs: uncertain.len(),
        resumed_agents,
        model_calls,
        reminders,
    })
}

pub async fn tick_all(pool: &PgPool) -> Result<Vec<WorkerReport>, Box<dyn std::error::Error>> {
    let tenants: Vec<Uuid> = sqlx::query_scalar("SELECT worker_tenant_ids()")
        .fetch_all(pool)
        .await?;
    let mut reports = Vec::with_capacity(tenants.len());
    for tenant in tenants {
        reports.push(tick_tenant(pool, tenant).await?);
    }
    Ok(reports)
}
