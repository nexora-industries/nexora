use std::{env, time::Duration};
use uuid::Uuid;

async fn run_adapter_job(
    pool: &sqlx::PgPool,
    tenant: Uuid,
    runner_id: Uuid,
    adapter: &str,
) -> Result<Option<Uuid>, Box<dyn std::error::Error>> {
    let Some(mut job) = nexora::runner::lease(pool, tenant, runner_id).await? else {
        return Ok(None);
    };
    let git_root = env::var("NEXORA_GIT_ROOT").unwrap_or_else(|_| "/data/nexora-git".to_owned());
    let heartbeat_pool = pool.clone();
    let job_id = job.id;
    let token = job.lease_token;
    let heartbeat = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(10)).await;
            match nexora::runner::heartbeat(&heartbeat_pool, tenant, runner_id, job_id, token).await
            {
                Ok(true) => {}
                _ => break,
            }
        }
    });
    let execution = async {
        nexora::runner::inject_deployment_secrets(
            pool,
            tenant,
            std::path::Path::new(&git_root),
            runner_id,
            adapter,
            &mut job,
        )
        .await?;
        match adapter {
            "docker" => nexora::runner::execute_docker(&job).await,
            "k8s" => nexora::runner::execute_k8s(&job).await,
            "vm" => nexora::runner::execute_vm(&job).await,
            _ => Err("未知执行适配器".to_owned()),
        }
    }
    .await
    .and_then(|result| nexora::runner::attest_result(&job, runner_id, result));
    heartbeat.abort();
    match execution {
        Ok(result) => {
            nexora::runner::complete(pool, tenant, runner_id, job.id, job.lease_token, result)
                .await?;
        }
        Err(error) => {
            nexora::runner::fail(pool, tenant, runner_id, job.id, job.lease_token, &error).await?;
        }
    }
    Ok(Some(job.id))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let _log_guard = nexora::logging::init("nexora-runner");
    let runtime = env::var("NEXORA_APP_DATABASE_URL").ok();
    let database = env::var("DATABASE_URL")
        .ok()
        .or_else(|| runtime.clone())
        .ok_or("DATABASE_URL or NEXORA_APP_DATABASE_URL is required")?;
    let pool = nexora::connect(&database, runtime.as_deref()).await?;
    let tenant_code = env::var("NEXORA_TENANT_CODE")?;
    let runner_id = Uuid::parse_str(&env::var("NEXORA_RUNNER_ID")?)?;
    let production = env::var("NEXORA_ENV").is_ok_and(|value| value == "production");
    let adapter = env::var("NEXORA_RUNNER_ADAPTER").unwrap_or_else(|_| {
        if production {
            "docker".into()
        } else {
            "simulate".into()
        }
    });
    if !["simulate", "docker", "k8s", "vm"].contains(&adapter.as_str()) {
        return Err("NEXORA_RUNNER_ADAPTER must be simulate, docker, k8s or vm".into());
    }
    if production && adapter == "simulate" {
        return Err("生产环境禁止使用 simulate 执行适配器".into());
    }
    let tenant: Option<Uuid> = sqlx::query_scalar("SELECT tenant_by_code($1)")
        .bind(&tenant_code)
        .fetch_one(&pool)
        .await?;
    let tenant = tenant.ok_or("tenant not found")?;
    let poll_ms = env::var("NEXORA_RUNNER_POLL_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(1000)
        .max(100);
    tracing::info!(
        "nexora-runner {runner_id} polling tenant {tenant_code} ({adapter}) every {poll_ms}ms"
    );
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            result = async {
                if adapter == "simulate" {
                    nexora::runner::tick(&pool, tenant, runner_id).await.map_err(|error| error.to_string())
                } else {
                    run_adapter_job(&pool, tenant, runner_id, &adapter).await.map_err(|error| error.to_string())
                }
            } => {
                match result {
                    Ok(Some(job)) => tracing::info!("runner {runner_id} processed job {job}"),
                    Ok(None) => {}
                    Err(error) => tracing::error!("runner tick failed: {error}"),
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(poll_ms)).await;
    }
    Ok(())
}
