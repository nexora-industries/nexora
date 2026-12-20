//! All job state transitions take place in the caller's tenant-scoped transaction.
use super::Tx;
use chrono::{DateTime, Utc};
use serde_json::Value;
use uuid::Uuid;

pub(crate) async fn expire(tx: &mut Tx, pool_id: Option<Uuid>) -> Result<Vec<Uuid>, sqlx::Error> {
    let expired: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE jobs SET status='uncertain',
           error=COALESCE(error,'租约过期，结果待核对'),lease_token=NULL,lease_expires_at=NULL,updated_at=now()
         WHERE ($1::uuid IS NULL OR pool_id=$1) AND status IN ('leased','running')
           AND lease_expires_at IS NOT NULL AND lease_expires_at < now()
         RETURNING id",
    )
    .bind(pool_id)
    .fetch_all(&mut **tx)
    .await?;
    for id in &expired {
        sqlx::query(
            "INSERT INTO job_logs(tenant_id,job_id,level,message)
             VALUES(current_tenant(),$1,'warn','后台任务检查发现租约过期，任务标记为待核对')",
        )
        .bind(id)
        .execute(&mut **tx)
        .await?;
    }
    Ok(expired)
}
pub(crate) async fn enqueue(
    tx: &mut Tx,
    project: Option<Uuid>,
    pool: Uuid,
    kind: &str,
    payload: &Value,
    max_attempts: i32,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO jobs(tenant_id,project_id,pool_id,kind,payload,max_attempts)
         VALUES(current_tenant(),$1,$2,$3,$4,$5) RETURNING id",
    )
    .bind(project)
    .bind(pool)
    .bind(kind)
    .bind(payload)
    .bind(max_attempts)
    .fetch_one(&mut **tx)
    .await
}
pub(crate) async fn claim(
    tx: &mut Tx,
    id: Uuid,
    runner: Uuid,
    token: Uuid,
) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE jobs j SET status='leased',runner_id=$1,attempts=attempts+1,lease_token=$2,
           lease_expires_at=now() + interval '30 seconds',started_at=COALESCE(started_at,now()),updated_at=now()
         WHERE j.id=$3 AND j.status='queued'
           AND (j.kind<>'deployment' OR EXISTS(
             SELECT 1 FROM deployments d
             WHERE d.tenant_id=j.tenant_id AND d.id::text=j.payload->>'deployment_id'
               AND d.status='running' AND d.execution_job_id=j.id
               AND d.execution_attempt=j.attempts+1
               AND j.created_at + COALESCE((j.payload->>'timeout_seconds')::int,300)
                 * interval '1 second' > now()))
         RETURNING j.lease_expires_at",
    )
    .bind(runner)
    .bind(token)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
}
pub(crate) async fn heartbeat(
    tx: &mut Tx,
    id: Uuid,
    runner: Uuid,
    token: Uuid,
) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE jobs SET lease_expires_at=now() + interval '30 seconds',updated_at=now()
         WHERE id=$1 AND runner_id=$2 AND lease_token=$3 AND status IN ('leased','running')
           AND lease_expires_at > now() RETURNING lease_expires_at",
    )
    .bind(id)
    .bind(runner)
    .bind(token)
    .fetch_optional(&mut **tx)
    .await
}
pub(crate) async fn complete(
    tx: &mut Tx,
    id: Uuid,
    runner: Uuid,
    token: Uuid,
    result: &Value,
    receipt_key: Option<&str>,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE jobs SET status='completed',result=$1,receipt_key=COALESCE($2,receipt_key),error=NULL,
           lease_token=NULL,lease_expires_at=NULL,completed_at=now(),updated_at=now()
         WHERE id=$3 AND runner_id=$4 AND lease_token=$5 AND status IN ('leased','running')
           AND lease_expires_at > now() RETURNING id",
    )
    .bind(result)
    .bind(receipt_key)
    .bind(id)
    .bind(runner)
    .bind(token)
    .fetch_optional(&mut **tx)
    .await
}
pub(crate) async fn fail(
    tx: &mut Tx,
    id: Uuid,
    runner: Uuid,
    token: Uuid,
    error: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE jobs SET status='failed',error=$1,lease_token=NULL,lease_expires_at=NULL,
           completed_at=now(),updated_at=now()
         WHERE id=$2 AND runner_id=$3 AND lease_token=$4 AND status IN ('leased','running')
           AND lease_expires_at > now() RETURNING id",
    )
    .bind(error)
    .bind(id)
    .bind(runner)
    .bind(token)
    .fetch_optional(&mut **tx)
    .await
}
pub(crate) async fn cancel(tx: &mut Tx, id: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE jobs SET status='cancelled',error='已取消',lease_token=NULL,lease_expires_at=NULL,
           completed_at=now(),updated_at=now()
         WHERE id=$1 AND status IN ('queued','leased','running') RETURNING id",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
}
pub(crate) async fn retry(tx: &mut Tx, id: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE jobs SET status='queued',runner_id=NULL,lease_token=NULL,lease_expires_at=NULL,
           result=NULL,error=NULL,completed_at=NULL,started_at=NULL,updated_at=now()
         WHERE id=$1 AND status IN ('failed','uncertain') RETURNING id",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
}
pub(crate) async fn cancel_deployment(tx: &mut Tx, deployment_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE jobs SET status='cancelled',lease_token=NULL,lease_expires_at=NULL,completed_at=now(),updated_at=now(),
           error='部署已取消'
         WHERE tenant_id=current_tenant() AND kind='deployment'
           AND payload->>'deployment_id'=$1
           AND status IN ('queued','leased','running')",
    )
    .bind(deployment_id.to_string())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(crate) async fn timeout(
    tx: &mut Tx,
    id: Uuid,
    queued: bool,
    reason: &str,
) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query(
        "UPDATE jobs SET status=CASE WHEN $2 THEN 'cancelled' ELSE 'uncertain' END,
   error=$3,lease_token=NULL,lease_expires_at=NULL,completed_at=now(),updated_at=now()
   WHERE id=$1 AND (($2 AND status='queued') OR (NOT $2 AND status IN ('leased','running')))",
    )
    .bind(id)
    .bind(queued)
    .bind(reason)
    .execute(&mut **tx)
    .await?
    .rows_affected())
}
