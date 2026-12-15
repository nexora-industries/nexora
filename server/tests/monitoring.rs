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
async fn metrics_and_backup_results() {
    let url = std::env::var("NEXORA_TEST_DATABASE_URL")
        .expect("set NEXORA_TEST_DATABASE_URL to an isolated *_test database");
    let options = url.parse::<PgConnectOptions>().unwrap();
    assert!(
        matches!(options.get_host(), "127.0.0.1" | "localhost" | "postgres")
            && options.get_database().unwrap().ends_with("_test")
    );
    let pool = nexora::connect(&url, None).await.unwrap();
    let owner = PgPool::connect(&url).await.unwrap();
    sqlx::raw_sql(include_str!("../seed.sql"))
        .execute(&owner)
        .await
        .unwrap();
    let app = nexora::app(pool, false);
    let platform = login(&app, "atlas", "lin").await;
    let code = format!("m{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"监控测试租户","administrator":{"name":"监控管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let templates = get(&app, &admin, "templates").await;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":"监控项目","template_id":template_id}),
        200,
    )
    .await;
    let project_id = get(&app, &admin, "projects").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"活动","data":{"prepare_materials":true}}),
        200,
    )
    .await;

    let created = call(
        &app,
        &admin,
        "POST",
        "resource-pools",
        json!({"name":"监控资源池","kind":"docker","max_concurrent":1}),
        200,
    )
    .await
    .1;
    let pool_id = created["pool_id"].as_str().unwrap().to_string();
    call(
        &app,
        &admin,
        "POST",
        &format!("resource-pools/{pool_id}/runners"),
        json!({"name":"离线节点"}),
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        &format!("resource-pools/{pool_id}/jobs"),
        json!({"kind":"shell","payload":{"cmd":"echo monitor"}}),
        200,
    )
    .await;

    call(
        &app,
        &admin,
        "POST",
        "backup-runs",
        json!({"status":"success","location":"s3://nexora/backups/2026-12-15","note":"基线备份"}),
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        "backup-runs",
        json!({"status":"failed","note":"模拟失败"}),
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        "backup-runs",
        json!({"status":"unknown"}),
        422,
    )
    .await;
    let backups = get(&app, &admin, "backup-runs").await;
    assert_eq!(backups.as_array().unwrap().len(), 2);

    let metrics = get(&app, &admin, "metrics").await;
    assert!(metrics["pending_tasks"].as_i64().unwrap() >= 1);
    assert_eq!(metrics["queued_jobs"], 1);
    assert_eq!(metrics["offline_runners"], 1);
    assert!(metrics["backup_last_success_at"].is_string());
    assert!(metrics["backup_last_failure_at"].is_string());
    assert!(metrics["model_cost_30d"].is_array());
    assert!(metrics["integration_events_24h"].as_i64().unwrap() >= 0);
}
