use std::{env, time::Duration};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let owner = env::var("DATABASE_URL")?;
    let runtime = env::var("NEXORA_APP_DATABASE_URL").ok();
    let pool = nexora::connect(&owner, runtime.as_deref()).await?;
    let poll_ms = env::var("NEXORA_WORKER_POLL_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(5000)
        .max(100);
    println!("nexora-worker polling tenants every {poll_ms}ms");
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            result = nexora::worker::tick_all(&pool) => {
                match result {
                    Ok(reports) => {
                        let offline: usize = reports.iter().map(|r| r.offline_runners).sum();
                        let uncertain: usize = reports.iter().map(|r| r.uncertain_jobs).sum();
                        let resumed: usize = reports.iter().map(|r| r.resumed_agents).sum();
                        let model_calls: usize = reports.iter().map(|r| r.model_calls).sum();
                        let reminders: usize = reports.iter().map(|r| r.reminders).sum();
                        if offline > 0 || uncertain > 0 || resumed > 0 || model_calls > 0 || reminders > 0 {
                            println!(
                                "worker marked {offline} runner(s) offline, {uncertain} job(s) uncertain, processed {model_calls} model call(s), emitted {reminders} reminder(s) and resumed {resumed} agent task(s)"
                            );
                        }
                    }
                    Err(error) => eprintln!("worker tick failed: {error}"),
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(poll_ms)).await;
    }
    Ok(())
}
