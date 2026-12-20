use super::project::load;
use super::*;
use axum::extract::Query;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use utoipa::IntoParams;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(resource_pools, pool_create))
        .routes(routes!(pool_update))
        .routes(routes!(runners, runner_create))
        .routes(routes!(runner_heartbeat))
        .routes(routes!(jobs, job_create))
        .routes(routes!(job_lease))
        .routes(routes!(job_heartbeat))
        .routes(routes!(job_complete))
        .routes(routes!(job_fail))
        .routes(routes!(job_cancel))
        .routes(routes!(job_retry))
        .routes(routes!(job_logs))
}

fn label<'a>(value: &'a str, message: &'static str) -> Result<&'a str> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 80 {
        return Err(Error::invalid(message));
    }
    Ok(value)
}

fn pool_kind(kind: &str) -> Result<&str> {
    if ["docker", "kubernetes", "vm"].contains(&kind) {
        Ok(kind)
    } else {
        Err(Error::invalid(
            "资源池类型只能是 Docker、Kubernetes 或虚拟机",
        ))
    }
}

fn non_negative(value: f64, message: &'static str) -> Result<f64> {
    if !value.is_finite() || value < 0.0 {
        return Err(Error::invalid(message));
    }
    Ok(value)
}

/// 资源成本由资源维护者按每个资源池独立设置，写入带生效区间的版本化费率。
/// `/costs/settings` 只负责人工角色等费率，不再重复配置资源成本。
async fn set_resource_cost(
    tx: &mut Tx,
    pool_id: Uuid,
    pool_name: &str,
    member: Uuid,
    price: f64,
    currency: &str,
    unit: &str,
) -> Result<()> {
    let price = non_negative(price, "资源成本不能为负数")?;
    let currency = currency.trim().to_uppercase();
    if currency.len() != 3 || !currency.chars().all(|c| c.is_ascii_uppercase()) {
        return Err(Error::invalid("资源成本币种应为三个大写字母"));
    }
    let unit = unit.trim();
    let unit = if unit.is_empty() { "小时" } else { unit };
    if unit.chars().count() > 40 {
        return Err(Error::invalid("资源成本单位最多 40 个字符"));
    }
    let latest: Option<(Uuid, f64, String, String)> = sqlx::query_as(
        "SELECT id,price::float8,currency,unit FROM cost_rates
         WHERE kind='resource' AND rate_key=$1 ORDER BY effective_from DESC,version DESC LIMIT 1",
    )
    .bind(pool_id.to_string())
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((_, latest_price, latest_currency, latest_unit)) = &latest
        && (*latest_price - price).abs() < 0.000001
        && latest_currency == &currency
        && latest_unit == unit
    {
        return Ok(());
    }
    let now = Utc::now();
    if let Some((latest_id, _, _, _)) = &latest {
        sqlx::query(
            "UPDATE cost_rates SET effective_to=$2
             WHERE id=$1 AND (effective_to IS NULL OR effective_to>$2)",
        )
        .bind(latest_id)
        .bind(now)
        .execute(&mut **tx)
        .await?;
    }
    let version: i32 = sqlx::query_scalar(
        "SELECT COALESCE(max(version),0)+1 FROM cost_rates WHERE kind='resource' AND rate_key=$1",
    )
    .bind(pool_id.to_string())
    .fetch_one(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO cost_rates(tenant_id,kind,rate_key,name,unit,currency,price,effective_from,effective_to,version,note,created_by)
         VALUES(current_tenant(),'resource',$1,$2,$3,$4,$5::numeric,$6,NULL,$7,'由资源与节点页面按资源设置',$8)",
    )
    .bind(pool_id.to_string())
    .bind(format!("{pool_name} · 资源成本"))
    .bind(unit)
    .bind(&currency)
    .bind(round_money(price))
    .bind(now)
    .bind(version)
    .bind(member)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn round_money(value: f64) -> String {
    format!("{value:.6}")
}

type PoolRowTuple = (
    String,
    String,
    String,
    String,
    String,
    f64,
    i32,
    i32,
    i32,
    bool,
);

type JobLeaseTuple = (Uuid, String, Option<Uuid>, Option<DateTime<Utc>>);

#[derive(Serialize, ToSchema, FromRow)]
struct PoolSummary {
    id: Uuid,
    name: String,
    description: String,
    kind: String,
    endpoint: String,
    credential_ref: String,
    quota_cpu: f64,
    quota_memory_mb: i32,
    quota_disk_mb: i32,
    max_concurrent: i32,
    active: bool,
    runner_count: i64,
    queued_jobs: i64,
    active_jobs: i64,
    cost_price: Option<f64>,
    cost_currency: Option<String>,
    cost_unit: Option<String>,
    cost_effective_from: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/resource-pools",responses((status=200,body=[PoolSummary]),(status=403)))]
async fn resource_pools(mut a: Auth) -> Result<Json<Vec<PoolSummary>>> {
    a = a.require("resources").await?;
    Ok(Json(
        sqlx::query_as(
            "SELECT p.id,p.name,p.description,p.kind,p.endpoint,p.credential_ref,
               p.quota_cpu::float8 quota_cpu,p.quota_memory_mb,p.quota_disk_mb,p.max_concurrent,p.active,
               (SELECT count(*) FROM runners r WHERE r.pool_id=p.id) runner_count,
               (SELECT count(*) FROM jobs j WHERE j.pool_id=p.id AND j.status='queued') queued_jobs,
               (SELECT count(*) FROM jobs j WHERE j.pool_id=p.id AND j.status IN ('leased','running')) active_jobs,
               rc.price AS cost_price,rc.currency AS cost_currency,rc.unit AS cost_unit,
               rc.effective_from AS cost_effective_from,p.created_at,p.updated_at
             FROM resource_pools p
             LEFT JOIN LATERAL (
               SELECT cr.price::float8 AS price,cr.currency,cr.unit,cr.effective_from
               FROM cost_rates cr WHERE cr.kind='resource' AND cr.rate_key=p.id::text
               ORDER BY cr.effective_from DESC,cr.version DESC LIMIT 1
             ) rc ON true
             ORDER BY p.name",
        )
        .fetch_all(&mut *a.tx)
        .await?,
    ))
}

#[derive(Deserialize, ToSchema)]
struct PoolInput {
    name: String,
    #[serde(default)]
    description: Option<String>,
    kind: String,
    #[serde(default)]
    endpoint: Option<String>,
    #[serde(default)]
    credential_ref: Option<String>,
    #[serde(default)]
    quota_cpu: Option<f64>,
    #[serde(default)]
    quota_memory_mb: Option<i32>,
    #[serde(default)]
    quota_disk_mb: Option<i32>,
    #[serde(default)]
    max_concurrent: Option<i32>,
    #[serde(default)]
    cost_price: Option<f64>,
    #[serde(default)]
    cost_currency: Option<String>,
    #[serde(default)]
    cost_unit: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct PoolMutation {
    request_id: Uuid,
    pool_id: Uuid,
}

#[utoipa::path(post,path="/resource-pools",request_body=PoolInput,responses((status=200,body=PoolMutation),(status=403),(status=409),(status=422)))]
async fn pool_create(mut a: Auth, Json(input): Json<PoolInput>) -> Result<Json<PoolMutation>> {
    a = a.require("resources").await?;
    let name = label(&input.name, "资源池名称应为 1 到 80 个字符")?;
    let kind = pool_kind(&input.kind)?;
    let cpu = non_negative(input.quota_cpu.unwrap_or(0.0), "CPU 配额不能为负")?;
    let memory = input.quota_memory_mb.unwrap_or(0);
    let disk = input.quota_disk_mb.unwrap_or(0);
    let max_concurrent = input.max_concurrent.unwrap_or(1);
    if memory < 0 || disk < 0 || max_concurrent <= 0 {
        return Err(Error::invalid("内存、磁盘配额不能为负，并发额度必须大于 0"));
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO resource_pools(tenant_id,name,description,kind,endpoint,credential_ref,
           quota_cpu,quota_memory_mb,quota_disk_mb,max_concurrent)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6::numeric,$7,$8,$9) RETURNING id",
    )
    .bind(name)
    .bind(input.description.as_deref().unwrap_or("").trim())
    .bind(kind)
    .bind(input.endpoint.as_deref().unwrap_or("").trim())
    .bind(input.credential_ref.as_deref().unwrap_or("").trim())
    .bind(format!("{cpu:.2}"))
    .bind(memory)
    .bind(disk)
    .bind(max_concurrent)
    .fetch_one(&mut *a.tx)
    .await?;
    if let Some(price) = input.cost_price {
        set_resource_cost(
            &mut a.tx,
            id,
            name,
            a.member,
            price,
            input.cost_currency.as_deref().unwrap_or("CNY"),
            input.cost_unit.as_deref().unwrap_or("小时"),
        )
        .await?;
    }
    let request_id = a.finish_id("resources.pool.create", id).await?;
    Ok(Json(PoolMutation {
        request_id,
        pool_id: id,
    }))
}

#[derive(Deserialize, ToSchema)]
struct PoolPatch {
    name: Option<String>,
    description: Option<String>,
    kind: Option<String>,
    endpoint: Option<String>,
    credential_ref: Option<String>,
    quota_cpu: Option<f64>,
    quota_memory_mb: Option<i32>,
    quota_disk_mb: Option<i32>,
    max_concurrent: Option<i32>,
    active: Option<bool>,
    cost_price: Option<f64>,
    cost_currency: Option<String>,
    cost_unit: Option<String>,
}

#[utoipa::path(patch,path="/resource-pools/{id}",request_body=PoolPatch,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn pool_update(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<PoolPatch>,
) -> Result<Json<Change>> {
    a = a.require("resources").await?;
    let row: Option<PoolRowTuple> = sqlx::query_as(
        "SELECT name,description,kind,endpoint,credential_ref,quota_cpu::float8,
               quota_memory_mb,quota_disk_mb,max_concurrent,active
             FROM resource_pools WHERE id=$1",
    )
    .bind(id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((name, description, kind, endpoint, credential_ref, cpu, memory, disk, max, active)) =
        row
    else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "资源池不存在",
        ));
    };
    let name = match input.name {
        Some(value) => label(&value, "资源池名称应为 1 到 80 个字符")?.to_owned(),
        None => name,
    };
    let kind = match input.kind {
        Some(value) => pool_kind(&value)?.to_owned(),
        None => kind,
    };
    let cpu = match input.quota_cpu {
        Some(value) => non_negative(value, "CPU 配额不能为负")?,
        None => cpu,
    };
    let memory = input.quota_memory_mb.unwrap_or(memory);
    let disk = input.quota_disk_mb.unwrap_or(disk);
    let max = input.max_concurrent.unwrap_or(max);
    if memory < 0 || disk < 0 || max <= 0 {
        return Err(Error::invalid("内存、磁盘配额不能为负，并发额度必须大于 0"));
    }
    sqlx::query(
        "UPDATE resource_pools SET name=$1,description=$2,kind=$3,endpoint=$4,credential_ref=$5,
           quota_cpu=$6::numeric,quota_memory_mb=$7,quota_disk_mb=$8,max_concurrent=$9,active=$10,updated_at=now()
         WHERE id=$11",
    )
    .bind(&name)
    .bind(input.description.unwrap_or(description).trim())
    .bind(&kind)
    .bind(input.endpoint.unwrap_or(endpoint).trim())
    .bind(input.credential_ref.unwrap_or(credential_ref).trim())
    .bind(format!("{cpu:.2}"))
    .bind(memory)
    .bind(disk)
    .bind(max)
    .bind(input.active.unwrap_or(active))
    .bind(id)
    .execute(&mut *a.tx)
    .await?;
    if let Some(price) = input.cost_price {
        set_resource_cost(
            &mut a.tx,
            id,
            &name,
            a.member,
            price,
            input.cost_currency.as_deref().unwrap_or("CNY"),
            input.cost_unit.as_deref().unwrap_or("小时"),
        )
        .await?;
    }
    a.finish("resources.pool.update", id).await
}

#[derive(Serialize, ToSchema, FromRow)]
struct RunnerSummary {
    id: Uuid,
    pool_id: Uuid,
    name: String,
    status: String,
    labels: Value,
    capacity_cpu: f64,
    capacity_memory_mb: i32,
    last_heartbeat_at: Option<DateTime<Utc>>,
    active_jobs: i64,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/resource-pools/{id}/runners",responses((status=200,body=[RunnerSummary]),(status=403),(status=404)))]
async fn runners(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Vec<RunnerSummary>>> {
    a = a.require("resources").await?;
    let _exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM resource_pools WHERE id=$1)")
        .bind(id)
        .fetch_one(&mut *a.tx)
        .await?;
    if !_exists {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "资源池不存在",
        ));
    }
    Ok(Json(
        sqlx::query_as(
            "SELECT r.id,r.pool_id,r.name,r.status,r.labels,r.capacity_cpu::float8 capacity_cpu,
               r.capacity_memory_mb,r.last_heartbeat_at,
               (SELECT count(*) FROM jobs j WHERE j.runner_id=r.id AND j.status IN ('leased','running')) active_jobs,
               r.created_at,r.updated_at
             FROM runners r WHERE r.pool_id=$1 ORDER BY r.name",
        )
        .bind(id)
        .fetch_all(&mut *a.tx)
        .await?,
    ))
}

#[derive(Deserialize, ToSchema)]
struct RunnerInput {
    name: String,
    #[serde(default)]
    labels: Option<Value>,
    #[serde(default)]
    capacity_cpu: Option<f64>,
    #[serde(default)]
    capacity_memory_mb: Option<i32>,
}

#[derive(Serialize, ToSchema)]
struct RunnerMutation {
    request_id: Uuid,
    runner_id: Uuid,
}

#[utoipa::path(post,path="/resource-pools/{id}/runners",request_body=RunnerInput,responses((status=200,body=RunnerMutation),(status=403),(status=404),(status=409),(status=422)))]
async fn runner_create(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<RunnerInput>,
) -> Result<Json<RunnerMutation>> {
    a = a.require("resources").await?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM resource_pools WHERE id=$1)")
        .bind(id)
        .fetch_one(&mut *a.tx)
        .await?;
    if !exists {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "资源池不存在",
        ));
    }
    let name = label(&input.name, "执行节点名称应为 1 到 80 个字符")?;
    let labels = input.labels.unwrap_or_else(|| json!({}));
    if !labels.is_object() {
        return Err(Error::invalid("节点标签必须是 JSON 对象"));
    }
    let cpu = non_negative(input.capacity_cpu.unwrap_or(0.0), "节点 CPU 容量不能为负")?;
    let memory = input.capacity_memory_mb.unwrap_or(0);
    if memory < 0 {
        return Err(Error::invalid("节点内存容量不能为负"));
    }
    let runner_id: Uuid = sqlx::query_scalar(
        "INSERT INTO runners(tenant_id,pool_id,name,labels,capacity_cpu,capacity_memory_mb)
         VALUES(current_tenant(),$1,$2,$3,$4::numeric,$5) RETURNING id",
    )
    .bind(id)
    .bind(name)
    .bind(labels)
    .bind(format!("{cpu:.2}"))
    .bind(memory)
    .fetch_one(&mut *a.tx)
    .await?;
    let request_id = a.finish_id("resources.runner.create", runner_id).await?;
    Ok(Json(RunnerMutation {
        request_id,
        runner_id,
    }))
}

#[derive(Deserialize, ToSchema)]
struct RunnerHeartbeatInput {
    #[serde(default)]
    status: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct RunnerHeartbeatResult {
    request_id: Uuid,
    runner_id: Uuid,
    status: String,
    last_heartbeat_at: DateTime<Utc>,
}

#[utoipa::path(post,path="/runners/{id}/heartbeat",request_body=RunnerHeartbeatInput,responses((status=200,body=RunnerHeartbeatResult),(status=403),(status=404),(status=422)))]
async fn runner_heartbeat(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<RunnerHeartbeatInput>,
) -> Result<Json<RunnerHeartbeatResult>> {
    a = a.require("resources").await?;
    let status = input.status.unwrap_or_else(|| "online".into());
    if !["online", "offline", "busy"].contains(&status.as_str()) {
        return Err(Error::invalid("节点状态只能是 online、offline 或 busy"));
    }
    let row: Option<(String, DateTime<Utc>)> = sqlx::query_as(
        "UPDATE runners SET status=$1,last_heartbeat_at=now(),updated_at=now()
         WHERE id=$2 RETURNING status,last_heartbeat_at",
    )
    .bind(&status)
    .bind(id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((status, last_heartbeat_at)) = row else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "执行节点不存在",
        ));
    };
    let request_id = a.finish_id("resources.runner.heartbeat", id).await?;
    Ok(Json(RunnerHeartbeatResult {
        request_id,
        runner_id: id,
        status,
        last_heartbeat_at,
    }))
}

#[derive(Serialize, ToSchema, FromRow)]
struct JobSummary {
    id: Uuid,
    project_id: Option<Uuid>,
    pool_id: Uuid,
    runner_id: Option<Uuid>,
    runner_name: Option<String>,
    kind: String,
    status: String,
    payload: Value,
    result: Option<Value>,
    attempts: i32,
    max_attempts: i32,
    lease_expires_at: Option<DateTime<Utc>>,
    receipt_key: Option<String>,
    error: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
}

fn sanitize_job(mut job: JobSummary) -> JobSummary {
    if job.kind == "deployment" {
        if let Some(payload) = job.payload.as_object_mut() {
            payload.remove("env");
        }
        if let Some(result) = job.result.as_mut().and_then(Value::as_object_mut) {
            for key in ["stdout", "stderr", "logs"] {
                result.remove(key);
            }
        }
        if job.error.is_some() {
            job.error = Some("部署执行未成功，请在部署记录中查看已脱敏日志".to_owned());
        }
    }
    job
}

async fn job_by_id(tx: &mut Tx, id: Uuid) -> Result<Option<JobSummary>> {
    Ok(sqlx::query_as(
        "SELECT j.id,j.project_id,j.pool_id,j.runner_id,r.name runner_name,j.kind,j.status,
           j.payload,j.result,j.attempts,j.max_attempts,j.lease_expires_at,j.receipt_key,j.error,
           j.created_at,j.updated_at,j.started_at,j.completed_at
         FROM jobs j LEFT JOIN runners r ON r.id=j.runner_id WHERE j.id=$1",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .map(sanitize_job))
}

#[utoipa::path(get,path="/resource-pools/{id}/jobs",responses((status=200,body=[JobSummary]),(status=403),(status=404)))]
async fn jobs(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Vec<JobSummary>>> {
    a = a.require("resources").await?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM resource_pools WHERE id=$1)")
        .bind(id)
        .fetch_one(&mut *a.tx)
        .await?;
    if !exists {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "资源池不存在",
        ));
    }
    super::jobs::expire(&mut a.tx, Some(id)).await?;
    Ok(Json(
        sqlx::query_as::<_, JobSummary>(
            "SELECT j.id,j.project_id,j.pool_id,j.runner_id,r.name runner_name,j.kind,j.status,
               j.payload,j.result,j.attempts,j.max_attempts,j.lease_expires_at,j.receipt_key,j.error,
               j.created_at,j.updated_at,j.started_at,j.completed_at
             FROM jobs j LEFT JOIN runners r ON r.id=j.runner_id
             WHERE j.pool_id=$1 ORDER BY j.created_at DESC LIMIT 200",
        )
        .bind(id)
        .fetch_all(&mut *a.tx)
        .await?
        .into_iter()
        .map(sanitize_job)
        .collect::<Vec<_>>(),
    ))
}

#[derive(Deserialize, ToSchema)]
struct JobInput {
    #[serde(default)]
    project_id: Option<Uuid>,
    kind: String,
    #[serde(default)]
    payload: Option<Value>,
    #[serde(default)]
    max_attempts: Option<i32>,
}

#[derive(Serialize, ToSchema)]
struct JobMutation {
    request_id: Uuid,
    job_id: Uuid,
}

#[utoipa::path(post,path="/resource-pools/{id}/jobs",request_body=JobInput,responses((status=200,body=JobMutation),(status=403),(status=404),(status=422)))]
async fn job_create(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<JobInput>,
) -> Result<Json<JobMutation>> {
    a = a.require("resources").await?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM resource_pools WHERE id=$1)")
        .bind(id)
        .fetch_one(&mut *a.tx)
        .await?;
    if !exists {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "资源池不存在",
        ));
    }
    if let Some(project_id) = input.project_id
        && load(&mut a.tx, a.member, a.admin, project_id)
            .await?
            .is_none()
    {
        return a.deny("resources.job", &project_id.to_string()).await;
    }
    let kind = label(&input.kind, "任务类型应为 1 到 80 个字符")?;
    let payload = input.payload.unwrap_or_else(|| json!({}));
    if !payload.is_object() {
        return Err(Error::invalid("任务参数必须是 JSON 对象"));
    }
    let max_attempts = input.max_attempts.unwrap_or(3);
    if !(1..=10).contains(&max_attempts) {
        return Err(Error::invalid("最大尝试次数应为 1 到 10"));
    }
    let job_id: Uuid = super::jobs::enqueue(
        &mut a.tx,
        input.project_id,
        id,
        kind,
        &payload,
        max_attempts,
    )
    .await?;
    sqlx::query(
        "INSERT INTO job_logs(tenant_id,job_id,message) VALUES(current_tenant(),$1,'任务进入执行队列')",
    )
    .bind(job_id)
    .execute(&mut *a.tx)
    .await?;
    let request_id = a.finish_id("resources.job.create", job_id).await?;
    Ok(Json(JobMutation { request_id, job_id }))
}

#[derive(Deserialize, ToSchema)]
struct LeaseInput {
    runner_id: Uuid,
}

#[derive(Serialize, ToSchema)]
struct JobLeaseResult {
    request_id: Uuid,
    lease_token: Uuid,
    lease_expires_at: DateTime<Utc>,
    job: JobSummary,
}

#[utoipa::path(post,path="/jobs/{id}/lease",request_body=LeaseInput,responses((status=200,body=JobLeaseResult),(status=403),(status=404),(status=409),(status=422)))]
async fn job_lease(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<LeaseInput>,
) -> Result<Json<JobLeaseResult>> {
    a = a.require("resources").await?;
    let job: Option<(Uuid, String)> = sqlx::query_as("SELECT pool_id,status FROM jobs WHERE id=$1")
        .bind(id)
        .fetch_optional(&mut *a.tx)
        .await?;
    let Some((pool_id, _)) = job else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "执行任务不存在",
        ));
    };
    super::jobs::expire(&mut a.tx, Some(pool_id)).await?;
    let pool: Option<(bool, i32)> =
        sqlx::query_as("SELECT active,max_concurrent FROM resource_pools WHERE id=$1 FOR UPDATE")
            .bind(pool_id)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some((active, max_concurrent)) = pool else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "资源池不存在",
        ));
    };
    if !active {
        return Err(Error::invalid("资源池已停用"));
    }
    let runner: Option<(String, bool, Option<i32>)> = sqlx::query_as(
        "SELECT status,last_heartbeat_at IS NOT NULL AND last_heartbeat_at > now() - interval '120 seconds' fresh,
           capacity_memory_mb
         FROM runners WHERE id=$1 AND pool_id=$2",
    )
    .bind(input.runner_id)
    .bind(pool_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((runner_status, fresh, _)) = runner else {
        return Err(Error::invalid("执行节点不属于该资源池"));
    };
    if runner_status == "offline" || !fresh {
        return Err(Error::invalid("执行节点离线或心跳超时"));
    }
    let active_jobs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE pool_id=$1 AND status IN ('leased','running')",
    )
    .bind(pool_id)
    .fetch_one(&mut *a.tx)
    .await?;
    if active_jobs >= i64::from(max_concurrent) {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "conflict",
            "资源池并发额度已满",
            json!({"active_jobs":active_jobs,"max_concurrent":max_concurrent}),
        ));
    }
    let token = Uuid::new_v4();
    let lease_expires_at: Option<DateTime<Utc>> =
        super::jobs::claim(&mut a.tx, id, input.runner_id, token).await?;
    let Some(lease_expires_at) = lease_expires_at else {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "任务已被领取或已结束",
        ));
    };
    sqlx::query("INSERT INTO job_logs(tenant_id,job_id,message) VALUES(current_tenant(),$1,$2)")
        .bind(id)
        .bind(format!("任务由执行节点 {} 领取", input.runner_id))
        .execute(&mut *a.tx)
        .await?;
    let job = job_by_id(&mut a.tx, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "执行任务不存在"))?;
    let request_id = a.finish_id("resources.job.lease", id).await?;
    Ok(Json(JobLeaseResult {
        request_id,
        lease_token: token,
        lease_expires_at,
        job,
    }))
}

#[derive(Deserialize, ToSchema)]
struct JobHeartbeatInput {
    runner_id: Uuid,
    lease_token: Uuid,
}

#[derive(Serialize, ToSchema)]
struct JobHeartbeatResult {
    request_id: Uuid,
    job_id: Uuid,
    lease_expires_at: DateTime<Utc>,
}

#[utoipa::path(post,path="/jobs/{id}/heartbeat",request_body=JobHeartbeatInput,responses((status=200,body=JobHeartbeatResult),(status=403),(status=404),(status=409)))]
async fn job_heartbeat(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<JobHeartbeatInput>,
) -> Result<Json<JobHeartbeatResult>> {
    a = a.require("resources").await?;
    let job: Option<JobLeaseTuple> =
        sqlx::query_as("SELECT pool_id,status,lease_token,lease_expires_at FROM jobs WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some((pool_id, _, _, _)) = job else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "执行任务不存在",
        ));
    };
    super::jobs::expire(&mut a.tx, Some(pool_id)).await?;
    let lease_expires_at: Option<DateTime<Utc>> =
        super::jobs::heartbeat(&mut a.tx, id, input.runner_id, input.lease_token).await?;
    let Some(lease_expires_at) = lease_expires_at else {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "租约已失效或任务已结束",
        ));
    };
    let request_id = a.finish_id("resources.job.heartbeat", id).await?;
    Ok(Json(JobHeartbeatResult {
        request_id,
        job_id: id,
        lease_expires_at,
    }))
}

#[derive(Deserialize, ToSchema)]
struct JobCompleteInput {
    runner_id: Uuid,
    lease_token: Uuid,
    result: Value,
    #[serde(default)]
    receipt_key: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct JobCompleteResult {
    request_id: Uuid,
    job: JobSummary,
}

#[utoipa::path(post,path="/jobs/{id}/complete",request_body=JobCompleteInput,responses((status=200,body=JobCompleteResult),(status=403),(status=404),(status=409),(status=422)))]
async fn job_complete(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<JobCompleteInput>,
) -> Result<Json<JobCompleteResult>> {
    a = a.require("resources").await?;
    let job: Option<(Uuid, String)> = sqlx::query_as("SELECT pool_id,status FROM jobs WHERE id=$1")
        .bind(id)
        .fetch_optional(&mut *a.tx)
        .await?;
    let Some((pool_id, current_status)) = job else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "执行任务不存在",
        ));
    };
    if current_status == "completed" {
        let job = job_by_id(&mut a.tx, id)
            .await?
            .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "执行任务不存在"))?;
        let request_id = a.finish_id("resources.job.complete", id).await?;
        return Ok(Json(JobCompleteResult { request_id, job }));
    }
    let receipt_key = input
        .receipt_key
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty());
    if receipt_key.is_some_and(|key| key.chars().count() > 200) {
        return Err(Error::invalid("回执标识不能超过 200 个字符"));
    }
    super::jobs::expire(&mut a.tx, Some(pool_id)).await?;
    let updated: Option<Uuid> = super::jobs::complete(
        &mut a.tx,
        id,
        input.runner_id,
        input.lease_token,
        &input.result,
        receipt_key,
    )
    .await?;
    if updated.is_none() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "租约已失效、任务已结束或回执冲突",
        ));
    }
    sqlx::query(
        "INSERT INTO job_logs(tenant_id,job_id,message) VALUES(current_tenant(),$1,'执行节点回传结果')",
    )
    .bind(id)
    .execute(&mut *a.tx)
    .await?;
    let job = job_by_id(&mut a.tx, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "执行任务不存在"))?;
    let request_id = a.finish_id("resources.job.complete", id).await?;
    Ok(Json(JobCompleteResult { request_id, job }))
}

#[derive(Deserialize, ToSchema)]
struct JobFailInput {
    runner_id: Uuid,
    lease_token: Uuid,
    error: String,
}

#[derive(Serialize, ToSchema)]
struct JobActionResult {
    request_id: Uuid,
    job: JobSummary,
}

#[utoipa::path(post,path="/jobs/{id}/fail",request_body=JobFailInput,responses((status=200,body=JobActionResult),(status=403),(status=404),(status=409)))]
async fn job_fail(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<JobFailInput>,
) -> Result<Json<JobActionResult>> {
    a = a.require("resources").await?;
    let job: Option<Uuid> = sqlx::query_scalar("SELECT pool_id FROM jobs WHERE id=$1")
        .bind(id)
        .fetch_optional(&mut *a.tx)
        .await?;
    let Some(pool_id) = job else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "执行任务不存在",
        ));
    };
    super::jobs::expire(&mut a.tx, Some(pool_id)).await?;
    let error = input.error.trim();
    if error.is_empty() || error.chars().count() > 500 {
        return Err(Error::invalid("失败原因应为 1 到 500 个字符"));
    }
    let updated: Option<Uuid> =
        super::jobs::fail(&mut a.tx, id, input.runner_id, input.lease_token, error).await?;
    if updated.is_none() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "租约已失效或任务已结束",
        ));
    }
    sqlx::query(
        "INSERT INTO job_logs(tenant_id,job_id,level,message) VALUES(current_tenant(),$1,'error',$2)",
    )
    .bind(id)
    .bind(format!("执行失败：{error}"))
    .execute(&mut *a.tx)
    .await?;
    let job = job_by_id(&mut a.tx, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "执行任务不存在"))?;
    let request_id = a.finish_id("resources.job.fail", id).await?;
    Ok(Json(JobActionResult { request_id, job }))
}

#[utoipa::path(post,path="/jobs/{id}/cancel",responses((status=200,body=JobActionResult),(status=403),(status=404),(status=409)))]
async fn job_cancel(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<JobActionResult>> {
    a = a.require("resources").await?;
    let job: Option<(Uuid, String)> = sqlx::query_as("SELECT pool_id,status FROM jobs WHERE id=$1")
        .bind(id)
        .fetch_optional(&mut *a.tx)
        .await?;
    let Some((pool_id, _)) = job else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "执行任务不存在",
        ));
    };
    super::jobs::expire(&mut a.tx, Some(pool_id)).await?;
    let updated: Option<Uuid> = super::jobs::cancel(&mut a.tx, id).await?;
    if updated.is_none() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "任务已结束，不能取消",
        ));
    }
    sqlx::query(
        "INSERT INTO job_logs(tenant_id,job_id,level,message) VALUES(current_tenant(),$1,'warn','任务已取消')",
    )
    .bind(id)
    .execute(&mut *a.tx)
    .await?;
    let job = job_by_id(&mut a.tx, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "执行任务不存在"))?;
    let request_id = a.finish_id("resources.job.cancel", id).await?;
    Ok(Json(JobActionResult { request_id, job }))
}

#[derive(Deserialize, IntoParams, Default)]
#[into_params(parameter_in=Query)]
struct JobRetryQuery {
    #[serde(default)]
    confirmed_no_execution: bool,
    #[serde(default)]
    idempotent: bool,
}

#[utoipa::path(post,path="/jobs/{id}/retry",params(JobRetryQuery),responses((status=200,body=JobActionResult),(status=403),(status=404),(status=409)))]
async fn job_retry(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Query(input): Query<JobRetryQuery>,
) -> Result<Json<JobActionResult>> {
    a = a.require("resources").await?;
    let pool_id: Option<Uuid> = sqlx::query_scalar("SELECT pool_id FROM jobs WHERE id=$1")
        .bind(id)
        .fetch_optional(&mut *a.tx)
        .await?;
    let Some(pool_id) = pool_id else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "执行任务不存在",
        ));
    };
    super::jobs::expire(&mut a.tx, Some(pool_id)).await?;
    let job: Option<(String, i32, i32, String)> =
        sqlx::query_as("SELECT status,attempts,max_attempts,kind FROM jobs WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some((status, attempts, max_attempts, kind)) = job else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "执行任务不存在",
        ));
    };
    if !matches!(status.as_str(), "failed" | "uncertain") {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "只有失败或待核对任务可以重试",
        ));
    }
    if status == "uncertain" && kind == "deployment" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "部署执行超时后必须先核对目标环境，禁止自动重试",
        ));
    }
    if attempts >= max_attempts {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "conflict",
            "已达到最大尝试次数",
            json!({"attempts":attempts,"max_attempts":max_attempts}),
        ));
    }
    if status == "uncertain" && !(input.confirmed_no_execution || input.idempotent) {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "待核对任务重试前需确认未执行或目标支持幂等",
        ));
    }
    let updated: Option<Uuid> = super::jobs::retry(&mut a.tx, id).await?;
    if updated.is_none() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "任务状态已变化，不能重试",
        ));
    }
    sqlx::query(
        "INSERT INTO job_logs(tenant_id,job_id,level,message)
         VALUES(current_tenant(),$1,'warn','任务重新进入执行队列')",
    )
    .bind(id)
    .execute(&mut *a.tx)
    .await?;
    let job = job_by_id(&mut a.tx, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "执行任务不存在"))?;
    let request_id = a.finish_id("resources.job.retry", id).await?;
    Ok(Json(JobActionResult { request_id, job }))
}

#[derive(Serialize, ToSchema, FromRow)]
struct JobLog {
    id: Uuid,
    job_id: Uuid,
    level: String,
    message: String,
    created_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/jobs/{id}/logs",responses((status=200,body=[JobLog]),(status=403),(status=404)))]
async fn job_logs(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Vec<JobLog>>> {
    a = a.require("resources").await?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM jobs WHERE id=$1)")
        .bind(id)
        .fetch_one(&mut *a.tx)
        .await?;
    if !exists {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "执行任务不存在",
        ));
    }
    Ok(Json(
        sqlx::query_as(
            "SELECT id,job_id,level,message,created_at FROM job_logs
             WHERE job_id=$1 ORDER BY created_at,id LIMIT 500",
        )
        .bind(id)
        .fetch_all(&mut *a.tx)
        .await?,
    ))
}
