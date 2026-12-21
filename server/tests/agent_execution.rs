//! docs/16 第 4、5 节的授权与版本验收：绑定、升级、暂停、撤销、资源授权、
//! 范围隔离与并发修订号。

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgConnectOptions};
use tower::ServiceExt;
use uuid::Uuid;

async fn request(
    app: &Router,
    cookie: Option<&str>,
    method: &str,
    path: &str,
    body: Value,
    expected: u16,
) -> Value {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(
        status,
        expected,
        "{method} {path}: {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

async fn api(
    app: &Router,
    cookie: &str,
    method: &str,
    path: &str,
    body: Value,
    expected: u16,
) -> Value {
    request(
        app,
        Some(cookie),
        method,
        &format!("/api/v1/{path}"),
        body,
        expected,
    )
    .await
}

async fn login(app: &Router, tenant: &str, username: &str) -> String {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/sessions")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"tenant":tenant,"username":username,"password":"Nexora-demo-42"})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

async fn test_database() -> (PgPool, PgPool) {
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
    (pool, owner)
}

struct Fixture {
    app: Router,
    pool: PgPool,
    owner: PgPool,
    tenant_code: String,
    admin: String,
    tenant: Uuid,
    admin_member: Uuid,
    project: Uuid,
    agent: Uuid,
    version: i32,
}

/// Creates a fresh tenant, its administrator, a project and an agent with an
/// explicitly declared capability set. Each test owns its tenant so the
/// existing seed data can be shared.
async fn fixture() -> Fixture {
    let (pool, owner) = test_database().await;
    let app = nexora::app(pool.clone(), false);
    let platform = login(&app, "atlas", "lin").await;
    let code = format!("ub{}", &Uuid::new_v4().simple().to_string()[..10]);
    let username = "chen".to_owned();
    api(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"统一授权测试","administrator":{"name":"授权管理员","username":username}}),
        200,
    )
    .await;
    let admin = login(&app, &code, &username).await;
    let templates = api(&app, &admin, "GET", "templates", Value::Null, 200).await;
    let template = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|value| value["name"] == "活动筹备")
        .expect("活动筹备模板")["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":"统一授权项目","template_id":template}),
        200,
    )
    .await;
    let project: Uuid = api(&app, &admin, "GET", "projects", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    api(
        &app,
        &admin,
        "POST",
        "agents",
        json!({"name":"研发工程师","description":"统一授权测试"}),
        200,
    )
    .await;
    let agent: Uuid = api(&app, &admin, "GET", "agents", Value::Null, 200)
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|value| value["name"] == "研发工程师")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    api(
        &app,
        &admin,
        "PATCH",
        &format!("agents/{agent}"),
        json!({"definition":{
            "prompt":"你是研发工程师",
            "tools":[],
            "capabilities":["record.read","git.work_branch.write"]
        }}),
        200,
    )
    .await;
    let version = api(
        &app,
        &admin,
        "GET",
        &format!("agents/{agent}"),
        Value::Null,
        200,
    )
    .await["version"]
        .as_i64()
        .unwrap() as i32;
    let (tenant, admin_member): (Uuid, Uuid) = sqlx::query_as(
        "SELECT t.id,m.id FROM tenants t
         JOIN memberships m ON m.tenant_id=t.id
         JOIN users u ON u.id=m.user_id
         WHERE t.code=$1 AND u.username=$2",
    )
    .bind(&code)
    .bind(&username)
    .fetch_one(&owner)
    .await
    .unwrap();
    Fixture {
        app,
        pool,
        owner,
        tenant_code: code,
        admin,
        tenant,
        admin_member,
        project,
        agent,
        version,
    }
}

async fn create_repository(f: &Fixture) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO repositories(tenant_id,namespace,path,name,created_by,visibility)
         VALUES($1,'reports','api','reports-api',$2,'private') RETURNING id",
    )
    .bind(f.tenant)
    .bind(f.admin_member)
    .fetch_one(&f.owner)
    .await
    .unwrap()
}

fn binding_body(version: i32, purposes: &[&str], resources: Value, lock: i64) -> Value {
    json!({
        "expected_lock_version": lock,
        "agent_version": version,
        "purposes": purposes,
        "audience": {"project_roles":["owner","editor"]},
        "resources": resources,
        "limits": {"max_concurrent": 2},
        "reason": "承担需求实现和研发答疑"
    })
}

async fn raw_api(
    app: &Router,
    cookie: &str,
    method: &str,
    path: &str,
    body: Value,
) -> (u16, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(format!("/api/v1/{path}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, cookie)
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn chat_fixture() -> (Fixture, String, String) {
    let f = fixture().await;
    api(
        &f.app,
        &f.admin,
        "POST",
        "providers",
        json!({"name":"执行测试供应商","kind":"mock"}),
        200,
    )
    .await;
    let provider = api(&f.app, &f.admin, "GET", "providers", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &f.app,
        &f.admin,
        "POST",
        "models",
        json!({"provider_id":provider,"name":"执行测试模型","identifier":"exec-model"}),
        200,
    )
    .await;
    let model = api(&f.app, &f.admin, "GET", "models", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &f.app,
        &f.admin,
        "PATCH",
        &format!("agents/{}", f.agent),
        json!({"definition":{
            "model_id":model,"prompt":"执行测试提示词","tools":[],
            "capabilities":["record.read"],
            "limits":{"max_tokens":1000,"max_cost":100.0,"currency":"CNY"}
        }}),
        200,
    )
    .await;
    let version: i32 = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("agents/{}", f.agent),
        Value::Null,
        200,
    )
    .await["version"]
        .as_i64()
        .unwrap() as i32;
    let created = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("projects/{}/agent-bindings/{}", f.project, f.agent),
        binding_body(version, &["chat"], json!({}), 0),
        200,
    )
    .await;
    let binding = created["binding_id"].as_str().unwrap().to_owned();
    let workspace = api(
        &f.app,
        &f.admin,
        "POST",
        "agent-workspaces",
        json!({"name":"执行测试空间"}),
        200,
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let session = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{workspace}/sessions"),
        json!({"title":"执行测试会话","binding_id":binding}),
        200,
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let _ = version;
    (f, workspace, session)
}

#[tokio::test]
async fn resume_twice_keeps_the_same_run_and_revocation_stops_it() {
    let (f, workspace, session) = chat_fixture().await;
    let sent = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{workspace}/sessions/{session}/messages"),
        json!({"content":"可恢复的运行"}),
        202,
    )
    .await;
    let run: Uuid = sent["run"]["id"].as_str().unwrap().parse().unwrap();
    let runs_before: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agent_runs WHERE requested_by=$1 AND project_id=$2",
    )
    .bind(f.admin_member)
    .bind(f.project)
    .fetch_one(&f.owner)
    .await
    .unwrap();

    api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-runtime/runs/{run}/cancel"),
        Value::Null,
        200,
    )
    .await;
    let (status, _) = sqlx::query_as::<_, (String,)>("SELECT status FROM agent_runs WHERE id=$1")
        .bind(run)
        .fetch_one(&f.owner)
        .await
        .map(|(status,)| (status, ()))
        .unwrap();
    assert_eq!(status, "cancelled");

    // 恢复一次：还是同一条 Run，不新建运行。
    api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-runtime/runs/{run}/resume"),
        Value::Null,
        200,
    )
    .await;
    let (state, attempt): (String, i32) =
        sqlx::query_as("SELECT status,attempt FROM agent_runs WHERE id=$1")
            .bind(run)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(state, "queued");
    assert_eq!(attempt, 0);
    // 第二次恢复同一 Run 被 409 拒绝（仍为同一 Run）。
    api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-runtime/runs/{run}/resume"),
        Value::Null,
        409,
    )
    .await;
    let runs_after: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agent_runs WHERE requested_by=$1 AND project_id=$2",
    )
    .bind(f.admin_member)
    .bind(f.project)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(runs_before, runs_after, "恢复不得产生新的 Run");

    // 撤权后中断的 Run 不能借恢复重新生效。
    let binding_id: Uuid = sqlx::query_scalar("SELECT binding_id FROM agent_runs WHERE id=$1")
        .bind(run)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("projects/{}/agent-bindings/{}", f.project, f.agent),
        json!({"expected_lock_version":1,"status":"revoked"}),
        200,
    )
    .await;
    sqlx::query("UPDATE agent_runs SET status='interrupted',cancel_requested=false WHERE id=$1")
        .bind(run)
        .execute(&f.owner)
        .await
        .unwrap();
    let denied = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-runtime/runs/{run}/resume"),
        Value::Null,
        403,
    )
    .await;
    assert_eq!(denied["code"], "permission_revoked");
    let _ = binding_id;
}

#[tokio::test]
async fn concurrent_binding_updates_only_one_wins_and_stale_gets_409() {
    let f = fixture().await;
    let path = format!("projects/{}/agent-bindings/{}", f.project, f.agent);
    let first = binding_body(f.version, &["chat"], json!({}), 0);
    let second = binding_body(f.version, &["chat", "delegation"], json!({}), 0);
    let (left, right) = tokio::join!(
        raw_api(&f.app, &f.admin, "PUT", &path, first),
        raw_api(&f.app, &f.admin, "PUT", &path, second),
    );
    let mut statuses = vec![left.0, right.0];
    statuses.sort_unstable();
    assert_eq!(statuses, vec![200, 409], "并发修改只能有一个成功");
    let loser = if left.0 == 409 { &left.1 } else { &right.1 };
    assert_eq!(loser["code"], "conflict", "{loser}");
    let listed = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("projects/{}/agent-bindings", f.project),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(listed[0]["lock_version"], 1);
    assert_eq!(listed[0]["current_revision"], 1);
    // 宽松并发下修订只前进一次。
    let revisions: i64 =
        sqlx::query_scalar("SELECT count(*) FROM agent_binding_revisions WHERE binding_id=$1")
            .bind(Uuid::parse_str(listed[0]["id"].as_str().unwrap()).unwrap())
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(revisions, 1);
}

#[tokio::test]
async fn error_responses_carry_the_same_request_id_in_header_and_body() {
    let f = fixture().await;
    let missing = Uuid::new_v4();
    let response = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/agent-runs/{missing}"))
                .header(header::COOKIE, &f.admin)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 404);
    let header_id = response
        .headers()
        .get("x-request-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["code"], "not_found");
    assert_eq!(body["request_id"], header_id);
}
