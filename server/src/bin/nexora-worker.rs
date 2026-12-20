use std::{env, time::Duration};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let _log_guard = nexora::logging::init("nexora-worker");
    let runtime = env::var("NEXORA_APP_DATABASE_URL").ok();
    let database = env::var("DATABASE_URL")
        .ok()
        .or_else(|| runtime.clone())
        .ok_or("DATABASE_URL or NEXORA_APP_DATABASE_URL is required")?;
    let pool = nexora::connect(&database, runtime.as_deref()).await?;
    let poll_ms = env::var("NEXORA_WORKER_POLL_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(5000)
        .max(100);
    tracing::info!(
        "nexora-worker polling {} independent consumer groups every {poll_ms}ms",
        nexora::worker::WORKER_GROUPS.len()
    );
    let local = tokio::task::LocalSet::new();
    let mut handles = Vec::new();
    for group in nexora::worker::WORKER_GROUPS {
        let worker_pool = pool.clone();
        handles.push(local.spawn_local(async move {
            loop {
                if let Err(error) = nexora::worker::tick_group_all(&worker_pool, group).await {
                    tracing::error!("worker {group:?} tick failed: {error}");
                }
                tokio::time::sleep(Duration::from_millis(poll_ms)).await;
            }
        }));
    }
    let _ = local.run_until(tokio::signal::ctrl_c()).await;
    for handle in handles {
        handle.abort();
    }
    Ok(())
}
