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
async fn resource_pool_runner_queue_lease_and_recovery() {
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
    let code = format!("r{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"资源测试租户","administrator":{"name":"资源管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let created = call(
        &app,
        &admin,
        "POST",
        "resource-pools",
        json!({"name":"本地 Docker 池","kind":"docker","endpoint":"unix:///var/run/docker.sock",
            "quota_cpu":8,"quota_memory_mb":16384,"quota_disk_mb":102400,"max_concurrent":1}),
        200,
    )
    .await
    .1;
    let pool_id = created["pool_id"].as_str().unwrap().to_string();
    let pools = get(&app, &admin, "resource-pools").await;
    assert_eq!(pools[0]["name"], "本地 Docker 池");
    assert_eq!(pools[0]["kind"], "docker");
    assert_eq!(pools[0]["max_concurrent"], 1);

    let runner = call(
        &app,
        &admin,
        "POST",
        &format!("resource-pools/{pool_id}/runners"),
        json!({"name":"节点-1","labels":{"zone":"local"},"capacity_cpu":4,"capacity_memory_mb":8192}),
        200,
    )
    .await
    .1;
    let runner_id = runner["runner_id"].as_str().unwrap().to_string();
    let runners = get(&app, &admin, &format!("resource-pools/{pool_id}/runners")).await;
    assert_eq!(runners[0]["status"], "offline");
    assert_eq!(runners[0]["labels"], json!({"zone":"local"}));

    let job1 = call(
        &app,
        &admin,
        "POST",
        &format!("resource-pools/{pool_id}/jobs"),
        json!({"kind":"shell","payload":{"cmd":"echo hi"}}),
        200,
    )
    .await
    .1;
    let job1_id = job1["job_id"].as_str().unwrap().to_string();
    let job2 = call(
        &app,
        &admin,
        "POST",
        &format!("resource-pools/{pool_id}/jobs"),
        json!({"kind":"shell","payload":{"cmd":"echo second"}}),
        200,
    )
    .await
    .1;
    let job2_id = job2["job_id"].as_str().unwrap().to_string();
    // A runner that never sent a heartbeat cannot lease work.
    call(
        &app,
        &admin,
        "POST",
        &format!("jobs/{job1_id}/lease"),
        json!({"runner_id":runner_id}),
        422,
    )
    .await;
    let beat = call(
        &app,
        &admin,
        "POST",
        &format!("runners/{runner_id}/heartbeat"),
        json!({"status":"online"}),
        200,
    )
    .await
    .1;
    assert_eq!(beat["status"], "online");
    let leased = call(
        &app,
        &admin,
        "POST",
        &format!("jobs/{job1_id}/lease"),
        json!({"runner_id":runner_id}),
        200,
    )
    .await
    .1;
    assert_eq!(leased["job"]["status"], "leased");
    assert_eq!(leased["job"]["attempts"], 1);
    let token = leased["lease_token"].as_str().unwrap().to_string();
    // Pool concurrency quota blocks a second active job.
    call(
        &app,
        &admin,
        "POST",
        &format!("jobs/{job2_id}/lease"),
        json!({"runner_id":runner_id}),
        409,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        &format!("jobs/{job1_id}/heartbeat"),
        json!({"runner_id":runner_id,"lease_token":token}),
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        &format!("jobs/{job1_id}/complete"),
        json!({"runner_id":runner_id,"lease_token":Uuid::new_v4(),"result":{}}),
        409,
    )
    .await;
    let completed = call(
        &app,
        &admin,
        "POST",
        &format!("jobs/{job1_id}/complete"),
        json!({"runner_id":runner_id,"lease_token":token,"result":{"stdout":"hi"},"receipt_key":"receipt-1"}),
        200,
    )
    .await
    .1;
    assert_eq!(completed["job"]["status"], "completed");
    assert_eq!(completed["job"]["result"], json!({"stdout":"hi"}));
    // Repeating the same completion is idempotent.
    call(
        &app,
        &admin,
        "POST",
        &format!("jobs/{job1_id}/complete"),
        json!({"runner_id":runner_id,"lease_token":token,"result":{"stdout":"hi"},"receipt_key":"receipt-1"}),
        200,
    )
    .await;
    let receipt_check: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT FROM jobs WHERE receipt_key='receipt-1')")
            .fetch_one(&owner)
            .await
            .unwrap();
    assert!(receipt_check);

    // The next queued job can be leased, then cancelled; an old lease cannot write back.
    let leased2 = call(
        &app,
        &admin,
        "POST",
        &format!("jobs/{job2_id}/lease"),
        json!({"runner_id":runner_id}),
        200,
    )
    .await
    .1;
    let token2 = leased2["lease_token"].as_str().unwrap().to_string();
    let cancelled = call(
        &app,
        &admin,
        "POST",
        &format!("jobs/{job2_id}/cancel"),
        Value::Null,
        200,
    )
    .await
    .1;
    assert_eq!(cancelled["job"]["status"], "cancelled");
    call(
        &app,
        &admin,
        "POST",
        &format!("jobs/{job2_id}/complete"),
        json!({"runner_id":runner_id,"lease_token":token2,"result":{}}),
        409,
    )
    .await;

    // Expired leases become uncertain instead of silently succeeding.
    let job3 = call(
        &app,
        &admin,
        "POST",
        &format!("resource-pools/{pool_id}/jobs"),
        json!({"kind":"shell","payload":{"cmd":"echo third"}}),
        200,
    )
    .await
    .1;
    let job3_id = job3["job_id"].as_str().unwrap().to_string();
    let leased3 = call(
        &app,
        &admin,
        "POST",
        &format!("jobs/{job3_id}/lease"),
        json!({"runner_id":runner_id}),
        200,
    )
    .await
    .1;
    let token3 = leased3["lease_token"].as_str().unwrap().to_string();
    sqlx::query("UPDATE jobs SET lease_expires_at=now() - interval '1 second' WHERE id=$1")
        .bind(Uuid::parse_str(&job3_id).unwrap())
        .execute(&owner)
        .await
        .unwrap();
    let jobs = get(&app, &admin, &format!("resource-pools/{pool_id}/jobs")).await;
    let recovered = jobs
        .as_array()
        .unwrap()
        .iter()
        .find(|job| job["id"] == job3_id.as_str())
        .unwrap();
    assert_eq!(recovered["status"], "uncertain");
    call(
        &app,
        &admin,
        "POST",
        &format!("jobs/{job3_id}/complete"),
        json!({"runner_id":runner_id,"lease_token":token3,"result":{}}),
        409,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        &format!("jobs/{job3_id}/retry"),
        Value::Null,
        409,
    )
    .await;
    let retried = call(
        &app,
        &admin,
        "POST",
        &format!("jobs/{job3_id}/retry?confirmed_no_execution=true"),
        Value::Null,
        200,
    )
    .await
    .1;
    assert_eq!(retried["job"]["status"], "queued");
    assert_eq!(retried["job"]["attempts"], 1);
    let logs3 = get(&app, &admin, &format!("jobs/{job3_id}/logs")).await;
    assert!(logs3.as_array().unwrap().iter().any(|log| {
        log["message"]
            .as_str()
            .unwrap()
            .contains("重新进入执行队列")
    }));

    let logs = get(&app, &admin, &format!("jobs/{job1_id}/logs")).await;
    let messages: Vec<&str> = logs
        .as_array()
        .unwrap()
        .iter()
        .map(|log| log["message"].as_str().unwrap())
        .collect();
    assert!(
        messages
            .iter()
            .any(|message| message.contains("进入执行队列"))
    );
    assert!(messages.iter().any(|message| message.contains("领取")));
    assert!(messages.iter().any(|message| message.contains("回传结果")));
}
