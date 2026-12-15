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
async fn agent_concurrency_limit_fails_task_and_retry_recovers() {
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
    let code = format!("ac{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"并发测试租户","administrator":{"name":"并发管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    call(
        &app,
        &admin,
        "POST",
        "providers",
        json!({"name":"并发供应商","kind":"mock"}),
        200,
    )
    .await;
    let provider_id = get(&app, &admin, "providers").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "POST",
        "models",
        json!({"provider_id":provider_id,"name":"并发模型","identifier":"concurrency-model"}),
        200,
    )
    .await;
    let model_id = get(&app, &admin, "models").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "POST",
        "agents",
        json!({"name":"并发受限助手"}),
        200,
    )
    .await;
    let agent_id = get(&app, &admin, "agents").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "PATCH",
        &format!("agents/{agent_id}"),
        json!({"definition":{"model_id":model_id,"prompt":"并发测试","tools":[],
            "knowledge_base_ids":[],"limits":{"max_tokens":100000,"max_cost":100.0,
            "currency":"CNY","max_concurrent":1},"output_schema":null}}),
        200,
    )
    .await;
    let templates = get(&app, &admin, "templates").await;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let mut draft = get(&app, &admin, &format!("templates/{template_id}")).await["draft"].clone();
    draft["flows"].as_array_mut().unwrap().push(json!({
        "key":"busy_flow","name":"并发受限流程","start":"busy_node",
        "input":{"view":"activity","required":true,"multiple":false},
        "nodes":[{"key":"busy_node","name":"并发智能体","mode":"direct","terminal":true,
             "executor":{"type":"agent","agent":agent_id},
             "views":[{"view":"activity","actions":["view","submit"],"scope":"input"}]}],
        "edges":[]
    }));
    draft["triggers"].as_array_mut().unwrap().push(json!({
        "key":"manual_busy_flow","name":"手动发起并发流程","type":"manual",
        "target_flow":"busy_flow","enabled":true,"roles":["owner","editor"],"views":["activity"]
    }));
    call(
        &app,
        &admin,
        "PUT",
        &format!("templates/{template_id}/draft"),
        json!({"draft":draft}),
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":"并发项目","template_id":template_id}),
        200,
    )
    .await;
    let project_id = get(&app, &admin, "projects").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (_, record) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"并发活动","data":{}}),
        200,
    )
    .await;
    let record_id = record["record_id"].as_str().unwrap().to_string();

    // A queued model job for the same agent occupies the only concurrency slot.
    let pool = call(
        &app,
        &admin,
        "POST",
        "resource-pools",
        json!({"name":"并发资源池","kind":"docker"}),
        200,
    )
    .await
    .1;
    let pool_id = pool["pool_id"].as_str().unwrap().to_string();
    let tenant_id: Uuid = sqlx::query_scalar("SELECT tenant_id FROM projects WHERE id=$1")
        .bind(Uuid::parse_str(&project_id).unwrap())
        .fetch_one(&owner)
        .await
        .unwrap();
    let job_id: Uuid = sqlx::query_scalar(
        "INSERT INTO jobs(tenant_id,project_id,pool_id,kind,payload)
         VALUES ($1,$2,$3,'agent_model',jsonb_build_object('agent_id',$4::text))
         RETURNING id",
    )
    .bind(tenant_id)
    .bind(Uuid::parse_str(&project_id).unwrap())
    .bind(Uuid::parse_str(&pool_id).unwrap())
    .bind(&agent_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/busy_flow/instances"),
        json!({"record_ids":[record_id],"inputs":{}}),
        200,
    )
    .await
    .1;
    let inbox = get(&app, &admin, "inbox").await;
    let failed = inbox["pending"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["task"]["flow_key"] == "busy_flow")
        .expect("busy agent should produce a failed task");
    assert_eq!(failed["task"]["status"], "failed");
    assert_eq!(failed["task"]["failure_reason"], "智能体并发额度已满");
    assert!(
        failed["task"]["allowed_actions"]
            .as_array()
            .unwrap()
            .contains(&json!("retry"))
    );
    let task_id = failed["task"]["id"].as_str().unwrap().to_string();
    sqlx::query("UPDATE jobs SET status='completed' WHERE id=$1")
        .bind(job_id)
        .execute(&owner)
        .await
        .unwrap();
    let retried = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{task_id}/actions"),
        json!({"action":"retry","expected_task_version":failed["task"]["version"]}),
        200,
    )
    .await
    .1;
    assert_eq!(retried["instance_status"], "completed");
    let instance = get(
        &app,
        &admin,
        &format!(
            "projects/{project_id}/instances/{}",
            started["instance_id"].as_str().unwrap()
        ),
    )
    .await;
    assert_eq!(instance["status"], "completed");
}
