use futures_util::StreamExt;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Default, Clone)]
pub struct WorkerReport {
    pub tenant: Uuid,
    pub offline_runners: usize,
    pub uncertain_jobs: usize,
    pub resumed_agents: usize,
    pub reminders: usize,
}

async fn set_tenant(
    tx: &mut sqlx::Transaction<'static, sqlx::Postgres>,
    tenant: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT set_config('nexora.tenant_id',$1,true),pg_advisory_xact_lock_shared(824617289045617293)")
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

async fn maintain_tenant(
    pool: &PgPool,
    tenant: Uuid,
) -> Result<(usize, usize), Box<dyn std::error::Error>> {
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
    let uncertain = crate::modules::jobs::expire(&mut tx, None).await?;
    crate::modules::mcp::expire_stale_invocations(&mut tx).await?;
    tx.commit().await?;
    Ok((offline.len(), uncertain.len()))
}

pub async fn tick_tenant(
    pool: &PgPool,
    tenant: Uuid,
) -> Result<WorkerReport, Box<dyn std::error::Error>> {
    tick_tenant_with_git_root(pool, tenant, &crate::git_root_dir()).await
}

pub async fn tick_tenant_with_git_root(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &std::path::Path,
) -> Result<WorkerReport, Box<dyn std::error::Error>> {
    let (offline_runners, uncertain_jobs) = maintain_tenant(pool, tenant).await?;
    let reminders = emit_reminders(pool, tenant).await?;
    let _pipeline_jobs = crate::modules::pipeline::process_jobs(pool, tenant, git_root).await?;
    let _deployments = crate::modules::deploy::process_deployments(pool, tenant, git_root).await?;
    let _imports = crate::modules::import::process_imports(pool, tenant, git_root).await?;
    let _exports = crate::modules::export::process_exports(pool, tenant, git_root).await?;
    let _auto_merge = crate::modules::pull::process_auto_merge(pool, tenant, git_root).await?;
    let _artifacts =
        crate::modules::pipeline::process_artifact_retention(pool, tenant, git_root).await?;
    let _ref_operations = crate::modules::ref_operation::recover_operations(pool, tenant, git_root)
        .await
        .unwrap_or_else(|error| {
            tracing::error!("Git reference recovery failed for tenant {tenant}: {error}");
            0
        });
    let _mirrors = crate::modules::mirror::process_mirrors(pool, tenant, git_root).await?;
    let _trash = crate::modules::recycle::process_trash(pool, tenant, git_root).await?;
    let _workspace_trash = crate::modules::workspace::process_expired_trash(pool, tenant).await?;
    let _webhooks = crate::modules::webhook::process_webhooks(pool, tenant, git_root).await?;
    let _runtime_runs = crate::modules::agent_runtime::tick(pool, tenant)
        .await
        .unwrap_or_else(|error| {
            tracing::error!("agent-runtime tick failed: {error}");
            0
        });
    let _agent_tests = crate::modules::agent_runtime::deliver_agent_tests(pool, tenant)
        .await
        .unwrap_or_else(|error| {
            tracing::error!("agent-test delivery failed: {error}");
            0
        });
    let _task_delegations = crate::modules::task_delegation::deliver(pool, tenant)
        .await
        .unwrap_or_else(|error| {
            tracing::error!("task-delegation delivery failed: {error}");
            0
        });
    let _cost_ledger = crate::modules::cost::process_tenant(pool, tenant)
        .await
        .unwrap_or_else(|error| {
            tracing::error!("cost ledger tick failed: {error}");
            0
        });
    let _cost_notifications = crate::modules::cost::dispatch_tenant(pool, tenant)
        .await
        .unwrap_or_else(|error| {
            tracing::error!("cost notification tick failed: {error}");
            0
        });
    let _portrait_facts = crate::modules::portrait::process_tenant_guarded(pool, tenant).await;
    let _portrait_notifications = crate::modules::portrait::dispatch_tenant(pool, tenant)
        .await
        .unwrap_or_else(|error| {
            tracing::error!("portrait notification tick failed: {}", error.message());
            0
        });
    let resumed_agents = crate::modules::resume_agent_tasks(pool, tenant, git_root)
        .await
        .map_err(|error| std::io::Error::other(error.2))?;
    Ok(WorkerReport {
        tenant,
        offline_runners,
        uncertain_jobs,
        resumed_agents,
        reminders,
    })
}

pub async fn tick_all(pool: &PgPool) -> Result<Vec<WorkerReport>, Box<dyn std::error::Error>> {
    tick_all_with_git_root(pool, &crate::git_root_dir()).await
}

pub async fn tick_all_with_git_root(
    pool: &PgPool,
    git_root: &std::path::Path,
) -> Result<Vec<WorkerReport>, Box<dyn std::error::Error>> {
    let tenants: Vec<Uuid> = sqlx::query_scalar("SELECT worker_tenant_ids()")
        .fetch_all(pool)
        .await?;
    let mut reports = Vec::with_capacity(tenants.len());
    for tenant in tenants {
        reports.push(tick_tenant_with_git_root(pool, tenant, git_root).await?);
    }
    Ok(reports)
}

#[derive(Debug, Clone, Copy)]
pub enum WorkerGroup {
    Maintenance,
    Pipelines,
    Deployments,
    Imports,
    Mirrors,
    Agents,
    Costs,
    Portraits,
    Housekeeping,
    Webhooks,
}

pub const WORKER_GROUPS: [WorkerGroup; 10] = [
    WorkerGroup::Maintenance,
    WorkerGroup::Pipelines,
    WorkerGroup::Deployments,
    WorkerGroup::Imports,
    WorkerGroup::Mirrors,
    WorkerGroup::Agents,
    WorkerGroup::Costs,
    WorkerGroup::Portraits,
    WorkerGroup::Housekeeping,
    WorkerGroup::Webhooks,
];

async fn tick_group_tenant(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &std::path::Path,
    group: WorkerGroup,
) -> Result<usize, Box<dyn std::error::Error>> {
    match group {
        WorkerGroup::Maintenance => {
            let (offline, uncertain) = maintain_tenant(pool, tenant).await?;
            Ok(offline + uncertain + emit_reminders(pool, tenant).await?)
        }
        WorkerGroup::Pipelines => {
            let merged = crate::modules::pull::process_auto_merge(pool, tenant, git_root).await?;
            Ok(merged + crate::modules::pipeline::process_jobs(pool, tenant, git_root).await?)
        }
        WorkerGroup::Deployments => {
            crate::modules::deploy::process_deployments(pool, tenant, git_root).await
        }
        WorkerGroup::Imports => {
            let imported = crate::modules::import::process_imports(pool, tenant, git_root).await?;
            Ok(imported + crate::modules::export::process_exports(pool, tenant, git_root).await?)
        }
        WorkerGroup::Mirrors => {
            let recovered =
                crate::modules::ref_operation::recover_operations(pool, tenant, git_root)
                    .await
                    .map_err(std::io::Error::other)?;
            Ok(recovered + crate::modules::mirror::process_mirrors(pool, tenant, git_root).await?)
        }
        WorkerGroup::Agents => {
            let mut count = crate::modules::agent_runtime::tick(pool, tenant).await?;
            count += crate::modules::agent_runtime::deliver_agent_tests(pool, tenant).await?;
            count += crate::modules::task_delegation::deliver(pool, tenant).await?;
            count += crate::modules::resume_agent_tasks(pool, tenant, git_root)
                .await
                .map_err(|error| std::io::Error::other(error.2))?;
            Ok(count)
        }
        WorkerGroup::Costs => {
            let inserted = crate::modules::cost::process_tenant(pool, tenant).await?;
            Ok(inserted + crate::modules::cost::dispatch_tenant(pool, tenant).await?)
        }
        WorkerGroup::Portraits => {
            let inserted = crate::modules::portrait::process_tenant_guarded(pool, tenant).await;
            Ok(inserted
                + crate::modules::portrait::dispatch_tenant(pool, tenant)
                    .await
                    .map_err(|error| std::io::Error::other(error.message()))?)
        }
        WorkerGroup::Housekeeping => {
            let mut count =
                crate::modules::pipeline::process_artifact_retention(pool, tenant, git_root)
                    .await?;
            count += crate::modules::recycle::process_trash(pool, tenant, git_root).await?;
            count += crate::modules::workspace::process_expired_trash(pool, tenant).await?;
            Ok(count)
        }
        WorkerGroup::Webhooks => {
            crate::modules::webhook::process_webhooks(pool, tenant, git_root).await
        }
    }
}

/// Run one consumer category across tenants with bounded concurrency. A slow
/// build, import or cost scan cannot delay the other categories' next tick.
pub async fn tick_group_all(
    pool: &PgPool,
    group: WorkerGroup,
) -> Result<(), Box<dyn std::error::Error>> {
    let tenants: Vec<Uuid> = sqlx::query_scalar("SELECT worker_tenant_ids()")
        .fetch_all(pool)
        .await?;
    let git_root = crate::git_root_dir();
    let limit = std::env::var("NEXORA_WORKER_TENANT_CONCURRENCY")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(4)
        .clamp(1, 32);
    futures_util::stream::iter(tenants)
        .for_each_concurrent(limit, |tenant| {
            let git_root = git_root.clone();
            async move {
                if let Err(error) = tick_group_tenant(pool, tenant, &git_root, group).await {
                    tracing::error!("worker {group:?} failed for tenant {tenant}: {error}");
                }
            }
        })
        .await;
    Ok(())
}

/// 只驱动流水线任务，供运维脚本或测试在隔离环境执行。
pub async fn tick_deployments_tenant(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &std::path::Path,
) -> Result<usize, Box<dyn std::error::Error>> {
    crate::modules::deploy::process_deployments(pool, tenant, git_root).await
}

/// 只驱动单个租户的降本增效增量归集（供运维脚本和隔离测试使用）。
pub async fn tick_cost_tenant(
    pool: &PgPool,
    tenant: Uuid,
) -> Result<usize, Box<dyn std::error::Error>> {
    let inserted = crate::modules::cost::process_tenant(pool, tenant).await?;
    let notified = crate::modules::cost::dispatch_tenant(pool, tenant).await?;
    Ok(inserted + notified)
}

pub async fn tick_pipelines(
    pool: &PgPool,
    git_root: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let tenants: Vec<Uuid> = sqlx::query_scalar("SELECT worker_tenant_ids()")
        .fetch_all(pool)
        .await?;
    for tenant in tenants {
        crate::modules::pipeline::process_jobs(pool, tenant, git_root).await?;
        crate::modules::webhook::process_webhooks(pool, tenant, git_root).await?;
    }
    Ok(())
}

/// 只驱动单个租户的流水线任务。
pub async fn tick_pipelines_tenant(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    crate::modules::pipeline::process_jobs(pool, tenant, git_root).await?;
    Ok(())
}

/// 只驱动单个租户的临时制品保留期清理。
pub async fn tick_artifacts_tenant(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    crate::modules::pipeline::process_artifact_retention(pool, tenant, git_root).await?;
    Ok(())
}

/// 只驱动单个租户的合并请求自动合并。
pub async fn tick_auto_merge_tenant(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    crate::modules::pull::process_auto_merge(pool, tenant, git_root).await?;
    Ok(())
}

/// 只驱动单个租户的仓库回收站清理。
pub async fn tick_trash_tenant(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    crate::modules::recycle::process_trash(pool, tenant, git_root).await?;
    Ok(())
}

/// 只恢复单个租户已经持久化、但结果尚未落账的 Git 引用操作。
pub async fn recover_git_refs_tenant(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &std::path::Path,
) -> Result<usize, Box<dyn std::error::Error>> {
    crate::modules::ref_operation::recover_operations(pool, tenant, git_root)
        .await
        .map_err(std::io::Error::other)
        .map_err(Into::into)
}

/// 只驱动单个租户的仓库镜像同步。
pub async fn tick_mirrors_tenant(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    crate::modules::mirror::process_mirrors(pool, tenant, git_root).await?;
    Ok(())
}

/// 只驱动单个租户的仓库导出。
pub async fn tick_exports_tenant(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    crate::modules::export::process_exports(pool, tenant, git_root).await?;
    Ok(())
}

/// 只驱动单个租户的仓库导入。
pub async fn tick_imports_tenant(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    crate::modules::import::process_imports(pool, tenant, git_root).await?;
    Ok(())
}

/// 只驱动单个租户的 Webhook 投递。
pub async fn tick_webhooks_tenant(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    crate::modules::webhook::process_webhooks(pool, tenant, git_root).await?;
    Ok(())
}
