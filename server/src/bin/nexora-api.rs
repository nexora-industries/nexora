use std::env;
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let _log_guard = nexora::logging::init("nexora-api");
    if env::args().nth(1).as_deref() == Some("git-runtime-pre-receive") {
        nexora::git::runtime_pre_receive_from_env()
            .await
            .map_err(|error| format!("智能体提交未通过运行时校验：{error}"))?;
        return Ok(());
    }
    let development = env::var("NEXORA_ENV").as_deref() == Ok("development");
    let app_url = env::var("NEXORA_APP_DATABASE_URL").ok();
    if !development && app_url.is_none() {
        return Err("NEXORA_APP_DATABASE_URL is required outside development".into());
    }
    let database = env::var("DATABASE_URL")
        .ok()
        .or_else(|| app_url.clone())
        .ok_or("DATABASE_URL or NEXORA_APP_DATABASE_URL is required")?;
    let pool = nexora::connect(&database, app_url.as_deref()).await?;
    if env::var("NEXORA_MIGRATE_ONLY")
        .is_ok_and(|value| matches!(value.as_str(), "1" | "true" | "yes"))
    {
        tracing::info!("nexora-api migrations complete");
        return Ok(());
    }
    let addr = env::var("NEXORA_HTTP_ADDR").unwrap_or_else(|_| "127.0.0.1:3000".into());
    let listener = TcpListener::bind(&addr).await?;
    tracing::info!("nexora-api listening on {addr}");
    if let Some(ssh_addr) = env::var("NEXORA_SSH_ADDR")
        .ok()
        .filter(|value| !value.trim().is_empty())
    {
        let ssh_pool = pool.clone();
        let git_root = nexora::git_root_dir();
        let host_key = env::var("NEXORA_GIT_SSH_HOST_KEY")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .map(std::path::PathBuf::from);
        tokio::spawn(async move {
            if let Err(error) =
                nexora::git_ssh::serve(ssh_pool, git_root, &ssh_addr, host_key).await
            {
                tracing::error!("nexora-ssh: {error}");
            }
        });
    }
    axum::serve(listener, nexora::app(pool, !development))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
