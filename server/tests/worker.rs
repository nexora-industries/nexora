use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgConnectOptions};
use tower::ServiceExt;
use uuid::Uuid;

async fn call(
    app: &Router,
    cookie: &str,
    method: &str,
    path: &str,
    body: Value,
    status: u16,
) -> (String, Value) {
    let request = Request::builder()
        .method(method)
        .uri(format!("/api/v1/{path}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie)
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    let actual = res.status();
    let token = res
        .headers()
        .get(header::SET_COOKIE)
        .map(|h| h.to_str().unwrap().split(';').next().unwrap().to_owned())
        .unwrap_or_else(|| res.headers()["x-request-id"].to_str().unwrap().to_owned());
    let bytes = to_bytes(res.into_body(), 1024 * 1024).await.unwrap();
    assert_eq!(
        actual,
        status,
        "{method} {path} {}",
        String::from_utf8_lossy(&bytes)
    );
    (token, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn login(app: &Router, tenant: &str, user: &str) -> String {
    call(
        app,
        "",
        "POST",
        "sessions",
        json!({"tenant":tenant,"username":user,"password":"Nexora-demo-42"}),
        200,
    )
    .await
    .0
}

async fn get(app: &Router, cookie: &str, path: &str) -> Value {
    call(app, cookie, "GET", path, Value::Null, 200).await.1
}

#[tokio::test]
async fn worker_marks_offline_runners_and_expired_jobs() {
    let url = std::env::var("NEXORA_TEST_DATABASE_URL")
        .expect("set NEXORA_TEST_DATABASE_URL to an isolated *_test database");
    let options = url.parse::<PgConnectOptions>().unwrap();
    assert!(
        matches!(options.get_host(), "127.0.0.1" | "localhost" | "postgres")
            && options.get_database().unwrap().ends_with("_test")
    );
    let pool = nexora::connect(&url, None).await.unwrap();
    let app_pool = pool.clone();
    let owner = PgPool::connect(&url).await.unwrap();
    sqlx::raw_sql(include_str!("../seed.sql"))
        .execute(&owner)
        .await
        .unwrap();
    let app = nexora::app(pool, false);
    let platform = login(&app, "atlas", "lin").await;
    let code = format!("wk{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"后台任务测试租户","administrator":{"name":"后台任务管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let created = call(
        &app,
        &admin,
        "POST",
        "resource-pools",
        json!({"name":"后台任务资源池","kind":"docker","max_concurrent":1}),
        200,
    )
    .await
    .1;
    let pool_id = created["pool_id"].as_str().unwrap().to_string();
    let runner = call(
        &app,
        &admin,
        "POST",
        &format!("resource-pools/{pool_id}/runners"),
        json!({"name":"后台任务节点"}),
        200,
    )
    .await
    .1;
    let runner_id = runner["runner_id"].as_str().unwrap().to_string();
    call(
        &app,
        &admin,
        "POST",
        &format!("runners/{runner_id}/heartbeat"),
        json!({"status":"online"}),
        200,
    )
    .await;
    let job = call(
        &app,
        &admin,
        "POST",
        &format!("resource-pools/{pool_id}/jobs"),
        json!({"kind":"shell","payload":{"cmd":"echo worker"}}),
        200,
    )
    .await
    .1;
    let job_id = job["job_id"].as_str().unwrap().to_string();
    call(
        &app,
        &admin,
        "POST",
        &format!("jobs/{job_id}/lease"),
        json!({"runner_id":runner_id}),
        200,
    )
    .await;
    let tenant_id: Uuid = sqlx::query_scalar("SELECT id FROM tenants WHERE code=$1")
        .bind(&code)
        .fetch_one(&owner)
        .await
        .unwrap();
    sqlx::query("UPDATE runners SET last_heartbeat_at=now() - interval '10 minutes' WHERE id=$1")
        .bind(Uuid::parse_str(&runner_id).unwrap())
        .execute(&owner)
        .await
        .unwrap();
    sqlx::query("UPDATE jobs SET lease_expires_at=now() - interval '1 second' WHERE id=$1")
        .bind(Uuid::parse_str(&job_id).unwrap())
        .execute(&owner)
        .await
        .unwrap();

    let report = nexora::worker::tick_tenant(&app_pool, tenant_id)
        .await
        .unwrap();
    assert_eq!(report.offline_runners, 1);
    assert_eq!(report.uncertain_jobs, 1);
    let jobs = get(&app, &admin, &format!("resource-pools/{pool_id}/jobs")).await;
    assert_eq!(jobs[0]["status"], "uncertain");
    let runners = get(&app, &admin, &format!("resource-pools/{pool_id}/runners")).await;
    assert_eq!(runners[0]["status"], "offline");
    let logs = get(&app, &admin, &format!("jobs/{job_id}/logs")).await;
    assert!(
        logs.as_array()
            .unwrap()
            .iter()
            .any(|log| log["message"].as_str().unwrap().contains("后台任务检查"))
    );
    let runner_events: i64 =
        sqlx::query_scalar("SELECT count(*) FROM events WHERE tenant_id=$1 AND kind='runner'")
            .bind(tenant_id)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert!(runner_events >= 1);
}
