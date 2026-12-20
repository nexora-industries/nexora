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
async fn runner_leases_completes_and_fails_simulated_jobs() {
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
    let code = format!("rn{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"执行器测试租户","administrator":{"name":"执行器管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let package = call(
        &app,
        &admin,
        "POST",
        "resource-pools",
        json!({"name":"执行器资源池","kind":"docker","max_concurrent":1}),
        200,
    )
    .await
    .1;
    let pool_id = package["pool_id"].as_str().unwrap().to_string();
    let runner = call(
        &app,
        &admin,
        "POST",
        &format!("resource-pools/{pool_id}/runners"),
        json!({"name":"执行器节点"}),
        200,
    )
    .await
    .1;
    let runner_id = runner["runner_id"].as_str().unwrap().to_string();
    let tenant_id: Uuid = sqlx::query_scalar("SELECT id FROM tenants WHERE code=$1")
        .bind(&code)
        .fetch_one(&owner)
        .await
        .unwrap();
    let runner_uuid = Uuid::parse_str(&runner_id).unwrap();

    // An older pipeline step must be left untouched for a real adapter.
    let pipeline: Uuid = sqlx::query_scalar("INSERT INTO jobs(tenant_id,pool_id,kind,payload) VALUES ($1,$2,'pipeline_step','{}') RETURNING id")
        .bind(tenant_id).bind(Uuid::parse_str(&pool_id).unwrap()).fetch_one(&owner).await.unwrap();
    let success = call(
        &app,
        &admin,
        "POST",
        &format!("resource-pools/{pool_id}/jobs"),
        json!({"kind":"agent_tool","payload":{"result":{"stdout":"ok"}}}),
        200,
    )
    .await
    .1;
    let success_id = success["job_id"].as_str().unwrap().to_string();
    let processed = nexora::runner::tick(&app_pool, tenant_id, runner_uuid)
        .await
        .unwrap();
    assert_eq!(processed, Some(Uuid::parse_str(&success_id).unwrap()));
    let jobs = get(&app, &admin, &format!("resource-pools/{pool_id}/jobs")).await;
    assert!(
        jobs.as_array()
            .unwrap()
            .iter()
            .any(|job| job["id"] == json!(pipeline)
                && job["status"] == "queued"
                && job["attempts"] == 0)
    );
    let done = jobs
        .as_array()
        .unwrap()
        .iter()
        .find(|job| job["id"] == success_id.as_str())
        .unwrap();
    assert_eq!(done["status"], "completed");
    assert_eq!(done["result"], json!({"stdout":"ok"}));
    assert_eq!(done["attempts"], 1);
    assert_eq!(done["runner_id"], runner_id.as_str());
    let logs = get(&app, &admin, &format!("jobs/{success_id}/logs")).await;
    assert!(
        logs.as_array()
            .unwrap()
            .iter()
            .any(|log| log["message"].as_str().unwrap().contains("领取任务"))
    );
    assert!(
        logs.as_array()
            .unwrap()
            .iter()
            .any(|log| log["message"].as_str().unwrap().contains("回传结果"))
    );

    let failure = call(
        &app,
        &admin,
        "POST",
        &format!("resource-pools/{pool_id}/jobs"),
        json!({"kind":"shell","payload":{"fail":true}}),
        200,
    )
    .await
    .1;
    let failure_id = failure["job_id"].as_str().unwrap().to_string();
    let processed = nexora::runner::tick(&app_pool, tenant_id, runner_uuid)
        .await
        .unwrap();
    assert_eq!(processed, Some(Uuid::parse_str(&failure_id).unwrap()));
    let jobs = get(&app, &admin, &format!("resource-pools/{pool_id}/jobs")).await;
    let failed = jobs
        .as_array()
        .unwrap()
        .iter()
        .find(|job| job["id"] == failure_id.as_str())
        .unwrap();
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["error"], "模拟执行失败");
    let logs = get(&app, &admin, &format!("jobs/{failure_id}/logs")).await;
    assert!(
        logs.as_array()
            .unwrap()
            .iter()
            .any(|log| log["message"].as_str().unwrap().contains("执行失败"))
    );
}
