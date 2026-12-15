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
    let id = res.headers()["x-request-id"].to_str().unwrap().to_owned();
    let token = res
        .headers()
        .get(header::SET_COOKIE)
        .map(|h| {
            let h = h.to_str().unwrap();
            assert!(h.contains("HttpOnly") && h.contains("SameSite=Strict"));
            h.split(';').next().unwrap().to_owned()
        })
        .unwrap_or(id);
    let bytes = to_bytes(res.into_body(), 1024 * 1024).await.unwrap();
    assert_eq!(
        actual,
        status,
        "{method} {path} {}",
        String::from_utf8_lossy(&bytes)
    );
    (token, serde_json::from_slice(&bytes).unwrap())
}
async fn login(app: &Router, tenant: &str, user: &str, status: u16) -> String {
    call(
        app,
        "",
        "POST",
        "sessions",
        json!({"tenant":tenant,"username":user,"password":"Nexora-demo-42"}),
        status,
    )
    .await
    .0
}
async fn get(app: &Router, cookie: &str, path: &str) -> Value {
    call(app, cookie, "GET", path, Value::Null, 200).await.1
}

#[tokio::test]
async fn isolation_authorization_and_revocation() {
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
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM memberships")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    assert!(
        sqlx::query("SELECT password_hash FROM users")
            .execute(&pool)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("DELETE FROM audit_logs")
            .execute(&pool)
            .await
            .is_err()
    );
    let app = nexora::app(pool, false);
    login(&app, "pine", "lin", 401).await;
    let lin = login(&app, "atlas", "lin", 200).await;
    let zhou = login(&app, "pine", "zhou", 200).await;
    let chen = login(&app, "atlas", "chen", 200).await;
    let other = login(&app, "pine", "chen", 200).await;
    assert_eq!(
        get(&app, &zhou, "tenants").await.as_array().unwrap().len(),
        1
    );
    let foreign = get(&app, &other, "me").await;
    let me = get(&app, &chen, "me").await;
    assert_ne!(me["membership_id"], foreign["membership_id"]);
    let path = format!(
        "memberships/{}/roles",
        foreign["membership_id"].as_str().unwrap()
    );
    let (denied, _) = call(&app, &lin, "PUT", &path, json!({"role_ids":[]}), 403).await;
    let logs = get(
        &app,
        &lin,
        "audit-logs?result=denied&actor=lin&action=users.assign",
    )
    .await;
    assert_eq!(logs[0]["request_id"], denied);
    assert_eq!(logs[0]["target"], foreign["membership_id"]);
    assert!(
        !get(&app, &zhou, "audit-logs")
            .await
            .to_string()
            .contains(&denied)
    );
    let roles = get(&app, &lin, "roles").await;
    let role = roles
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "协作成员")
        .unwrap();
    let path = format!("roles/{}/grants", role["id"].as_str().unwrap());
    call(&app, &chen, "GET", "users", Value::Null, 403).await;
    call(
        &app,
        &lin,
        "PUT",
        &path,
        json!({"permissions":["users"]}),
        422,
    )
    .await;
    call(
        &app,
        &lin,
        "PUT",
        &path,
        json!({"permissions":["home","admin","users"]}),
        200,
    )
    .await;
    assert!(
        get(&app, &chen, "users")
            .await
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["username"] != "zhou")
    );
    call(&app, &other, "GET", "users", Value::Null, 403).await;
    call(
        &app,
        &chen,
        "POST",
        "users",
        json!({"username":"no","name":"No"}),
        403,
    )
    .await;
    call(
        &app,
        &lin,
        "PUT",
        &path,
        json!({"permissions":["home"]}),
        200,
    )
    .await;
    call(&app, &chen, "GET", "users", Value::Null, 403).await;

    let member_path = format!(
        "memberships/{}/roles",
        me["membership_id"].as_str().unwrap()
    );
    let foreign_role = get(&app, &zhou, "roles").await;
    call(
        &app,
        &lin,
        "PUT",
        &member_path,
        json!({"role_ids":[foreign_role[0]["id"]]}),
        403,
    )
    .await;
    assert_eq!(get(&app, &chen, "me").await["permissions"], json!(["home"]));
    call(&app, &lin, "PUT", &member_path, json!({"role_ids":[]}), 200).await;
    assert_eq!(get(&app, &chen, "me").await["permissions"], json!([]));
    call(
        &app,
        &lin,
        "PUT",
        &member_path,
        json!({"role_ids":[role["id"]]}),
        200,
    )
    .await;
    call(
        &app,
        &lin,
        "PUT",
        &path,
        json!({"permissions":["admin","menus","menus.grant"]}),
        200,
    )
    .await;
    // A grant editor cannot bootstrap more privileges or modify a built-in role.
    call(
        &app,
        &chen,
        "PUT",
        &path,
        json!({"permissions":["admin","menus","menus.grant","audit"]}),
        403,
    )
    .await;
    let admin_path = format!("roles/{}/grants", roles[0]["id"].as_str().unwrap());
    call(
        &app,
        &chen,
        "PUT",
        &admin_path,
        json!({"permissions":[]}),
        403,
    )
    .await;
    call(
        &app,
        &lin,
        "PUT",
        &path,
        json!({"permissions":["home"]}),
        200,
    )
    .await;
    let unique = format!("test{}", Uuid::new_v4().simple());
    call(&app,&lin,"POST","tenants",json!({"code":unique,"name":"测试租户","administrator":{"name":"测试管理员","username":"chen"}}),200).await;
    let new_admin = login(&app, &unique, "chen", 200).await;
    let profile = get(&app, &new_admin, "me").await;
    assert_eq!(profile["admin"], true);
    let tenant_path = format!("tenants/{}", profile["tenant_id"].as_str().unwrap());
    call(
        &app,
        &new_admin,
        "PATCH",
        &tenant_path,
        json!({"active":false}),
        403,
    )
    .await;
    call(
        &app,
        &lin,
        "PATCH",
        &tenant_path,
        json!({"active":false}),
        200,
    )
    .await;
    login(&app, &unique, "chen", 401).await;
    call(
        &app,
        &lin,
        "PATCH",
        &tenant_path,
        json!({"active":true}),
        200,
    )
    .await;
    call(&app, &new_admin, "GET", "me", Value::Null, 401).await;
    call(&app, &chen, "DELETE", "sessions", Value::Null, 200).await;
    call(&app, &chen, "GET", "me", Value::Null, 401).await;
    get(&app, &other, "me").await;
}

#[tokio::test]
#[ignore]
async fn postgres_runner_dispatch_executes_real_container_and_applies_receipt() {
    let url = std::env::var("NEXORA_TEST_DATABASE_URL")
        .expect("set NEXORA_TEST_DATABASE_URL to an isolated *_test database");
    let options = url.parse::<PgConnectOptions>().unwrap();
    let database = options.get_database().unwrap();
    assert!(
        matches!(options.get_host(), "127.0.0.1" | "localhost" | "postgres")
            && (database.ends_with("_test") || database.ends_with("_containers"))
    );
    let pool = nexora::connect(&url, None).await.unwrap();
    let app_pool = pool.clone();
    let owner = PgPool::connect(&url).await.unwrap();
    sqlx::raw_sql(include_str!("../seed.sql"))
        .execute(&owner)
        .await
        .unwrap();
    let app = nexora::app(pool, false);
    let platform = login(&app, "atlas", "lin", 200).await;
    let code = format!("rc{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"容器执行测试租户","administrator":{"name":"容器管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen", 200).await;
    let created = call(
        &app,
        &admin,
        "POST",
        "resource-pools",
        json!({"name":"容器执行池","kind":"docker","quota_cpu":0.5,"quota_memory_mb":128,"max_concurrent":1}),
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
        json!({"name":"容器执行节点"}),
        200,
    )
    .await
    .1;
    let runner_id = runner["runner_id"].as_str().unwrap().to_string();
    let job = call(
        &app,
        &admin,
        "POST",
        &format!("resource-pools/{pool_id}/jobs"),
        json!({
            "kind":"shell",
            "payload":{
                "image":"pgvector/pgvector:pg17",
                "command":["sh","-c","echo container-ok"]
            }
        }),
        200,
    )
    .await
    .1;
    let job_id = job["job_id"].as_str().unwrap().to_string();
    let tenant_id: Uuid = sqlx::query_scalar("SELECT id FROM tenants WHERE code=$1")
        .bind(&code)
        .fetch_one(&owner)
        .await
        .unwrap();
    let runner_uuid = Uuid::parse_str(&runner_id).unwrap();
    let leased = nexora::runner::lease(&app_pool, tenant_id, runner_uuid)
        .await
        .unwrap()
        .expect("queued job should be leased");
    assert_eq!(leased.id, Uuid::parse_str(&job_id).unwrap());
    let result = nexora::runner::execute_docker(&leased)
        .await
        .expect("docker container should execute");
    assert!(result["stdout"].as_str().unwrap().contains("container-ok"));
    let completed = nexora::runner::complete(
        &app_pool,
        tenant_id,
        runner_uuid,
        leased.id,
        leased.lease_token,
        result,
    )
    .await
    .unwrap();
    assert!(completed);
    let duplicate = nexora::runner::complete(
        &app_pool,
        tenant_id,
        runner_uuid,
        leased.id,
        leased.lease_token,
        json!({"duplicate":true}),
    )
    .await
    .unwrap();
    assert!(!duplicate);
    let (status, stdout): (String, Option<String>) =
        sqlx::query_as("SELECT status,result->>'stdout' FROM jobs WHERE id=$1")
            .bind(leased.id)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(status, "completed");
    assert!(stdout.unwrap().contains("container-ok"));
    let receipts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM job_logs WHERE job_id=$1 AND message='执行节点回传结果'",
    )
    .bind(leased.id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(receipts, 1);
}
