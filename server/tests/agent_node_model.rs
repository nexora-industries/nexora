use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode, header},
    routing::post,
};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgConnectOptions};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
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

#[tokio::test]
async fn agent_node_model_job_is_processed_by_worker_and_resumes_flow() {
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
    let code = format!("an{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"节点模型测试租户","administrator":{"name":"节点模型管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let fail = Arc::new(AtomicBool::new(false));
    let fail_for_server = fail.clone();
    let mock = Router::new().route(
        "/v1/chat/completions",
        post(move |headers: HeaderMap| {
            let fail = fail_for_server.clone();
            async move {
                if fail.load(Ordering::Relaxed) {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        axum::Json(json!({"error":"model failed"})),
                    );
                }
                if headers
                    .get(header::AUTHORIZATION)
                    .and_then(|value| value.to_str().ok())
                    == Some("Bearer node-key")
                {
                    (
                        StatusCode::OK,
                        axum::Json(json!({
                            "choices":[{"message":{"content":"节点模型结果"}}]
                        })),
                    )
                } else {
                    (
                        StatusCode::UNAUTHORIZED,
                        axum::Json(json!({"error":"unauthorized"})),
                    )
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, mock).await.unwrap();
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    unsafe {
        std::env::set_var("NEXORA_TEST_NODE_KEY", "node-key");
    }
    call(
        &app,
        &admin,
        "POST",
        "providers",
        json!({"name":"节点模型供应商","kind":"openai","base_url":format!("http://{address}/v1"),"credential_ref":"NEXORA_TEST_NODE_KEY"}),
        200,
    )
    .await;
    let provider_id = call(&app, &admin, "GET", "providers", Value::Null, 200)
        .await
        .1[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "POST",
        "models",
        json!({"provider_id":provider_id,"name":"节点模型","identifier":"node-model"}),
        200,
    )
    .await;
    let model_id = call(&app, &admin, "GET", "models", Value::Null, 200)
        .await
        .1[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "POST",
        "agents",
        json!({"name":"节点模型助手"}),
        200,
    )
    .await;
    let agent_id = call(&app, &admin, "GET", "agents", Value::Null, 200)
        .await
        .1[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "PATCH",
        &format!("agents/{agent_id}"),
        json!({"definition":{"model_id":model_id,"prompt":"处理活动","tools":[],
            "knowledge_base_ids":[],"limits":{"max_tokens":1000,"max_cost":100.0,"currency":"CNY"},"output_schema":null}}),
        200,
    )
    .await;
    let templates = call(&app, &admin, "GET", "templates", Value::Null, 200)
        .await
        .1;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let mut draft = call(
        &app,
        &admin,
        "GET",
        &format!("templates/{template_id}"),
        Value::Null,
        200,
    )
    .await
    .1["draft"]
        .clone();
    draft["flows"].as_array_mut().unwrap().push(json!({
        "key":"agent_model_flow","name":"智能体模型调用流程","start":"agent_model_node",
        "input":{"view":"activity","required":true,"multiple":false},
        "nodes":[{"key":"agent_model_node","name":"智能体模型调用","mode":"direct","terminal":true,
             "executor":{"type":"agent","agent":agent_id},
             "views":[{"view":"activity","actions":["view","submit"],"scope":"input"}]}],
        "edges":[]
    }));
    draft["triggers"].as_array_mut().unwrap().push(json!({
        "key":"manual_agent_model","name":"手动发起智能体模型调用","type":"manual",
        "target_flow":"agent_model_flow","enabled":true,"roles":["owner","editor"],"views":["activity"]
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
        json!({"name":"节点模型项目","template_id":template_id}),
        200,
    )
    .await;
    let project_id = call(&app, &admin, "GET", "projects", Value::Null, 200)
        .await
        .1[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let record = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"节点模型活动","data":{}}),
        200,
    )
    .await
    .1;
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/agent_model_flow/instances"),
        json!({"record_ids":[record["record_id"]],"inputs":{}}),
        200,
    )
    .await
    .1;
    let instance_id = started["instance_id"].as_str().unwrap().to_string();
    let before = call(
        &app,
        &admin,
        "GET",
        &format!("projects/{project_id}/instances/{instance_id}"),
        Value::Null,
        200,
    )
    .await
    .1;
    assert_eq!(before["status"], "running");
    let tenant_id: Uuid = sqlx::query_scalar("SELECT id FROM tenants WHERE code=$1")
        .bind(&code)
        .fetch_one(&owner)
        .await
        .unwrap();
    let report = nexora::worker::tick_tenant(&app_pool, tenant_id)
        .await
        .unwrap();
    assert_eq!(report.model_calls, 1);
    assert_eq!(report.resumed_agents, 1);
    let after = call(
        &app,
        &admin,
        "GET",
        &format!("projects/{project_id}/instances/{instance_id}"),
        Value::Null,
        200,
    )
    .await
    .1;
    assert_eq!(after["status"], "completed");
    let runs = call(
        &app,
        &admin,
        "GET",
        &format!("agents/{agent_id}/runs"),
        Value::Null,
        200,
    )
    .await
    .1;
    let completed = runs
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["status"] == "completed")
        .expect("resumed agent run should complete");
    assert_eq!(completed["output"]["text"], "节点模型结果");

    fail.store(true, Ordering::Relaxed);
    let second_record = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"节点模型失败活动","data":{}}),
        200,
    )
    .await
    .1;
    let second_started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/agent_model_flow/instances"),
        json!({"record_ids":[second_record["record_id"]],"inputs":{}}),
        200,
    )
    .await
    .1;
    let second_instance = second_started["instance_id"].as_str().unwrap().to_string();
    let before_second = call(
        &app,
        &admin,
        "GET",
        &format!("projects/{project_id}/instances/{second_instance}"),
        Value::Null,
        200,
    )
    .await
    .1;
    assert_eq!(before_second["status"], "running");
    let report = nexora::worker::tick_tenant(&app_pool, tenant_id)
        .await
        .unwrap();
    assert_eq!(report.model_calls, 1);
    assert_eq!(report.resumed_agents, 1);
    let after_second = call(
        &app,
        &admin,
        "GET",
        &format!("projects/{project_id}/instances/{second_instance}"),
        Value::Null,
        200,
    )
    .await
    .1;
    assert_eq!(after_second["status"], "running");
    let inbox = call(&app, &admin, "GET", "inbox", Value::Null, 200).await.1;
    let failed = inbox["pending"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| {
            entry["task"]["failure_reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("模型服务返回 HTTP 500"))
        })
        .expect("failed model call should surface on the task");
    assert_eq!(failed["task"]["status"], "failed");
    let retry_task_id = failed["task"]["id"].as_str().unwrap().to_string();
    let retry_task_version = failed["task"]["version"].as_i64().unwrap() as i32;
    fail.store(false, Ordering::Relaxed);
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{retry_task_id}/actions"),
        json!({"action":"retry","expected_task_version":retry_task_version}),
        200,
    )
    .await;
    let report = nexora::worker::tick_tenant(&app_pool, tenant_id)
        .await
        .unwrap();
    assert_eq!(report.model_calls, 1);
    assert_eq!(report.resumed_agents, 1);
    let retried = call(
        &app,
        &admin,
        "GET",
        &format!("projects/{project_id}/instances/{second_instance}"),
        Value::Null,
        200,
    )
    .await
    .1;
    assert_eq!(retried["status"], "completed");
}
