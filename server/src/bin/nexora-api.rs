use std::env;
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let development = env::var("NEXORA_ENV").as_deref() == Ok("development");
    let app_url = env::var("NEXORA_APP_DATABASE_URL").ok();
    if !development && app_url.is_none() {
        return Err("NEXORA_APP_DATABASE_URL is required outside development".into());
    }
    let pool = nexora::connect(&env::var("DATABASE_URL")?, app_url.as_deref()).await?;
    let addr = env::var("NEXORA_HTTP_ADDR").unwrap_or_else(|_| "127.0.0.1:3000".into());
    let listener = TcpListener::bind(&addr).await?;
    println!("nexora-api listening on {addr}");
    axum::serve(listener, nexora::app(pool, !development))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
